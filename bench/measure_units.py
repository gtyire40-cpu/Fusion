#!/usr/bin/env python3
"""Measures what distributed compilation costs on this machine, on a real C
code base: AWS-LC, which Cargo already downloads as a dependency of Fusion
(aws-lc-sys). It calls gcc directly on each file; it never runs the
project's own build scripts.

Usage:
    python3 bench/measure_units.py ~/.cargo/registry/src/*/aws-lc-sys-0.42.0 /tmp/fusion-measure

Prints: per-file preprocessing and compilation costs, sizes before and after
compression, the parallel build time (16 processes), and the cost of a
cache lookup. Figures quoted in docs/compilacion-distribuida.md, section 1.
"""
import concurrent.futures as cf
import hashlib
import os
import statistics
import subprocess
import sys
import time

src, work = sys.argv[1], sys.argv[2]
os.makedirs(work, exist_ok=True)
JOBS = 16
FLAGS = ["-O2", "-g", "-w", "-DBORINGSSL_IMPLEMENTATION", "-DOPENSSL_NO_ASM",
         "-D_GNU_SOURCE",
         "-I", f"{src}/aws-lc/include", "-I", f"{src}/generated-include",
         "-I", f"{src}/aws-lc", "-I", f"{src}/aws-lc/crypto"]

sources = []
for root, _, files in os.walk(f"{src}/aws-lc"):
    if "/tests" in root or "/fuzz" in root or "/test" in root:
        continue
    sources += [os.path.join(root, f) for f in files if f.endswith(".c")]
sources.sort()


def out(path, ext):
    return os.path.join(work, path.replace("/", "_") + ext)


def run(cmd):
    start = time.perf_counter()
    ok = subprocess.run(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0
    return ok, time.perf_counter() - start


# 1. Keep the files that compile at all with these flags.
def direct(path):
    return run(["gcc", *FLAGS, "-c", path, "-o", out(path, ".direct.o")])


with cf.ThreadPoolExecutor(JOBS) as pool:
    results = list(pool.map(direct, sources))
units = [s for s, (ok, _) in zip(sources, results) if ok]
print(f"files: {len(sources)}, compile: {len(units)}")

# 2. Sequential per-file costs (one at a time: no contention).
rows = []
for path in units:
    i = out(path, ".i")
    _, t_full = run(["gcc", *FLAGS, "-c", path, "-o", out(path, ".full.o")])
    _, t_pp = run(["gcc", *FLAGS, "-E", path, "-o", i, "-MD", "-MF", out(path, ".d")])
    _, t_cc = run(["gcc", "-O2", "-g", "-w", "-c", i, "-o", out(path, ".o")])
    data = open(i, "rb").read()
    start = time.perf_counter()
    hashlib.sha256(data).digest()
    t_hash = time.perf_counter() - start
    zst = subprocess.run(["zstd", "-1", "-c", i], capture_output=True).stdout
    obj = open(out(path, ".o"), "rb").read()
    zobj = subprocess.run(["zstd", "-1", "-c", out(path, ".o")], capture_output=True).stdout
    rows.append((t_full, t_pp, t_cc, t_hash, len(data), len(zst), len(obj), len(zobj)))

tot = [sum(col) for col in zip(*rows)]
t_full, t_pp, t_cc, t_hash, i_b, zi_b, o_b, zo_b = tot
print(f"sequential: full={t_full:.1f}s preprocess={t_pp:.1f}s compile.i={t_cc:.1f}s "
      f"hash={t_hash:.3f}s")
print(f"preprocess / full compile = {t_pp / t_full:.1%}")
print(f"(preprocess + compile.i) / full = {(t_pp + t_cc) / t_full:.1%}")
print(f".i total {i_b / 1e6:.1f} MB -> zstd -1 {zi_b / 1e6:.1f} MB ({i_b / zi_b:.1f}x); "
      f".o total {o_b / 1e6:.1f} MB -> zstd {zo_b / 1e6:.1f} MB")
per_unit = [r[0] for r in rows]
print(f"per unit full compile: median {statistics.median(per_unit) * 1000:.0f} ms, "
      f"max {max(per_unit):.2f} s, mean {statistics.mean(per_unit) * 1000:.0f} ms")
big = sorted(rows, key=lambda r: -r[0])[:5]
print("5 slowest units (s):", [round(r[0], 2) for r in big])


# 3. Parallel wall times (what make -j16 sees).
def wall(fn):
    start = time.perf_counter()
    with cf.ThreadPoolExecutor(JOBS) as pool:
        list(pool.map(fn, units))
    return time.perf_counter() - start


w_full = wall(lambda p: run(["gcc", *FLAGS, "-c", p, "-o", out(p, ".full.o")]))
w_pp = wall(lambda p: run(["gcc", *FLAGS, "-E", p, "-o", out(p, ".i")]))
w_cc = wall(lambda p: run(["gcc", "-O2", "-g", "-w", "-c", out(p, ".i"), "-o", out(p, ".o")]))


# Cache hit, "direct mode": hash the source and every header it read
# (from the -MD dependency file), without running the preprocessor.
def deps(p):
    text = open(out(p, ".d")).read().replace("\\\n", " ")
    return text.split(":", 1)[1].split()


def direct_hit(p):
    h = hashlib.sha256()
    for f in deps(p):
        with open(f, "rb") as fh:
            h.update(fh.read())
    return h.digest()


w_hit = wall(direct_hit)
print(f"parallel -j{JOBS}: full={w_full:.2f}s preprocess={w_pp:.2f}s compile.i={w_cc:.2f}s "
      f"direct-mode cache lookup={w_hit:.2f}s")
print(f"parallel preprocess / full = {w_pp / w_full:.1%}; cache lookup / full = {w_hit / w_full:.1%}")
headers = statistics.mean(len(deps(p)) for p in units)
print(f"headers per unit: mean {headers:.0f}")
