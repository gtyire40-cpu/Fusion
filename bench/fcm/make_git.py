"""A git fast-import stream for a synthetic repository, the same bytes on
every run: python3 make_git.py SEED COMMITS | git fast-import"""
import random
import sys

seed, commits = int(sys.argv[1]), int(sys.argv[2])
rng = random.Random(seed)
words = [f"w{n}" for n in range(500)]
files = {f"src/f{n:02d}.txt": [] for n in range(40)}
out = sys.stdout.buffer
for n in range(commits):
    name = rng.choice(sorted(files))
    lines = files[name]
    lines.insert(rng.randrange(len(lines) + 1), " ".join(rng.choice(words) for _ in range(12)))
    if len(lines) > 60 and rng.random() < 0.3:
        del lines[rng.randrange(len(lines))]
    body = ("\n".join(lines) + "\n").encode()
    message = f"change {n} in {name}\n".encode()
    when = 1700000000 + n * 60
    out.write(b"commit refs/heads/main\n")
    out.write(f"committer Battery <battery@example.org> {when} +0000\n".encode())
    out.write(f"data {len(message)}\n".encode() + message)
    out.write(f"M 100644 inline {name}\ndata {len(body)}\n".encode() + body + b"\n")
