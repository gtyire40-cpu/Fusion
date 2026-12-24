#!/usr/bin/env python3
"""Reproduces two problems of the Master's queue with a temporary Master and
Workers of its own, on this machine. Never touches a real Master.

    python3 bench/master_queue.py forget            # does a finished batch survive forgetting a Worker?
    python3 bench/master_queue.py speed [FILES...]  # how long small jobs wait behind one with FILES files

FUSION: the fusion binary (default: fusion). HISTORY: finished jobs in the
database for `speed` (default 30000). WITH_FILES: how many of 100 of them had
an input file (default 45, as in the lab's database on 24-12-2026).
"""
import json, os, re, signal, socket, sqlite3, statistics, subprocess, sys, tempfile, time, uuid

FUSION = os.path.abspath(os.environ.get("FUSION") or
                         subprocess.check_output(["which", "fusion"], text=True).strip())
ENV = dict(os.environ, FUSION_LANG="en")
TYPES = {
    "quick": {"program": "/bin/true"},
    "piece": {"program": "/bin/sh", "allow_args": True, "files": True,
              "fixed_args": ["-c", "sleep 0.3; echo \"$1\" > \"out/part_$1\"", "piece"]},
}


class Lab:
    def __init__(self, root):
        self.children = []
        self.root, self.data = root, f"{root}/master"

    def open(self):
        held = [socket.socket() for _ in range(4)]
        for s in held:
            s.bind(("127.0.0.1", 0))
        self.ports = [str(s.getsockname()[1]) for s in held]
        for s in held:
            s.close()
        p = self.ports
        self.master, out = self.start("master", [
            "master", "start", "--no-mdns", "--pairing-bind", f"127.0.0.1:{p[0]}",
            "--node-bind", f"127.0.0.1:{p[1]}", "--ca-bind", f"127.0.0.1:{p[2]}",
            "--pairing-code-bind", f"127.0.0.1:{p[3]}", "--data-dir", self.data])
        self.fingerprint = self.wait(out, r"CA SHA-256 fingerprint: (\S+)")

    def start(self, name, args):
        log = f"{self.root}/{name}.log"
        with open(log, "wb") as out:
            child = subprocess.Popen([FUSION, *args], stdout=out, stderr=out,
                                     env=dict(ENV, FUSION_MACHINE_ID=f"bench-{name}-{self.ports[1]}"))
        self.children.append(child)
        return child, log

    def wait(self, log, pattern, secs=30):
        end = time.time() + secs
        while time.time() < end:
            text = open(log, errors="replace").read()
            if found := re.search(pattern, text):
                return found[found.lastindex or 0]
            if any(child.poll() is not None for child in self.children):
                break
            time.sleep(0.05)
        sys.exit(f"{log}: no {pattern!r}:\n{text[-2000:]}")

    def worker(self, name):
        dir = f"{self.root}/{name}"
        os.makedirs(dir)
        json.dump(TYPES, open(f"{dir}/job-types.json", "w"))
        _, log = self.start(name, [
            "worker", "join", "--no-mdns", "127.0.0.1", "--fingerprint", self.fingerprint,
            "--pairing-port", self.ports[0], "--node-port", self.ports[1], "--ca-port", self.ports[2],
            "--name", name, "--data-dir", dir, "--allow-unlimited", "--no-systemd-scope", "--share-cpu"])
        self.fusion("master", "approve", self.wait(log, r"Worker ID: (\S+)"))
        self.wait(log, r"Job channel open")

    def fusion(self, *args, ok=True):
        # Right after the subcommand: behind a job's arguments it would be one of them. And a HOME of
        # its own, so that nothing falls back to the user's real Master.
        command = [FUSION, *args[:2], "--data-dir", self.data, *args[2:]]
        done = subprocess.run(command, env=dict(ENV, HOME=self.root, XDG_DATA_HOME=self.root), text=True,
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        if ok and done.returncode:
            sys.exit(f"fusion {' '.join(args)[:200]}:\n{done.stdout}")
        return done

    def sql(self, query, *args):
        db = sqlite3.connect(f"{self.data}/fusion.sqlite3", timeout=30)
        try:
            return db.execute(query, args).fetchall()
        finally:
            db.close()

    def stop(self):
        for child in reversed(self.children):
            child.send_signal(signal.SIGINT)
        for child in self.children:
            try:
                child.wait(10)
            except subprocess.TimeoutExpired:
                child.kill()


def job_id(done):
    return re.search(r"[0-9a-f]{8}-[0-9a-f-]{27}", done.stdout)[0]


def forget(lab):
    for name in ("one", "two"):
        lab.worker(name)
    batch = job_id(lab.fusion("job", "submit", "--range", "1-8", "piece", "{first}"))
    end = time.time() + 60
    while lab.sql("SELECT COUNT(*) FROM jobs WHERE batch_id = ? AND copy_of IS NULL AND state != 'completed'",
                  batch)[0][0]:
        if time.time() > end:
            sys.exit(lab.fusion("batch", "show", batch).stdout)
        time.sleep(0.1)
    owners = lab.sql("SELECT n.node_name, COUNT(*) FROM jobs j JOIN nodes n USING (node_id) "
                     "WHERE batch_id = ? AND state = 'completed' GROUP BY 1", batch)
    # The Worker with the last piece: losing the end leaves no gap to notice.
    last = lab.sql("SELECT n.node_name FROM jobs j JOIN nodes n USING (node_id) "
                   "WHERE batch_id = ? AND state = 'completed' ORDER BY batch_first DESC LIMIT 1", batch)[0][0]
    print(f"8 pieces done by {dict(owners)}; now {last} is revoked and forgotten")
    lab.fusion("master", "revoke", last)
    forgot = lab.fusion("master", "forget", last, ok=False)
    print(forgot.stdout.strip())
    shown = lab.fusion("batch", "show", batch, ok=False).stdout
    print(next((line for line in shown.splitlines() if line.startswith("Done:")), shown))
    fetched = lab.fusion("batch", "fetch", batch, f"{lab.root}/out", ok=False)
    parts = len(os.listdir(f"{lab.root}/out")) if os.path.isdir(f"{lab.root}/out") else 0
    print(f"batch fetch: exit {fetched.returncode}, {parts} of 8 results; {fetched.stdout.strip()}")
    # Every piece ended before its Worker was forgotten: nothing may be missing.
    wrong = fetched.returncode != 0 or parts < 8
    print("PROBLEM: a finished batch lost results" if wrong else "OK: all the results are there")
    return wrong


def speed(lab, counts):
    history, share = int(os.environ.get("HISTORY", 30000)), int(os.environ.get("WITH_FILES", 45))
    for name in ("one", "two", "three"):
        lab.worker(name)
    nodes = [row[0] for row in lab.sql("SELECT node_id FROM nodes")]
    now = int(time.time() * 1000)
    db = sqlite3.connect(f"{lab.data}/fusion.sqlite3", timeout=30)
    with db:
        db.executemany(
            "INSERT INTO jobs (job_id, node_id, job_type, args_json, timeout_secs, state, attempts, created_ms,"
            " started_ms, finished_ms, inputs_json) VALUES (?, ?, 'old', '[]', 60, 'completed', 1, ?, ?, ?, ?)",
            ((str(uuid.uuid4()), nodes[i % 3], now - 9 * 10**8, now - 9 * 10**8, now - 9 * 10**8 + 1000,
              json.dumps([{"path": "in", "sha256": f"{i:064x}", "size": 1000, "executable": False}])
              if i % 100 < share else None) for i in range(history)))
    db.close()
    tick = os.sysconf("SC_CLK_TCK")
    cpu = lambda: sum(map(int, open(f"/proc/{lab.master.pid}/stat").read().rsplit(")", 1)[1].split()[11:13])) / tick
    print(f"{history} finished jobs, {share} % with a file, 3 Workers")
    for count in counts:
        big = None
        if count:
            files = []
            os.makedirs(f"{lab.root}/files{count}")
            for i in range(count):
                path = f"{lab.root}/files{count}/frame_{i:06d}"
                open(path, "w").write(f"{count} {i}")
                files += ["--file", path]
            # No Worker has this type: it waits, as behind a busy Worker.
            big = job_id(lab.fusion("job", "submit", *files, "nobody"))
            time.sleep(1)
        before, start, waits = cpu(), time.time(), []
        while len(waits) < 5 and time.time() - start < 25:
            job = job_id(lab.fusion("job", "submit", "quick"))
            row = [(None, None)]
            end = time.time() + 90
            while row[0][0] is None and time.time() < end:
                time.sleep(0.02)
                row = lab.sql("SELECT started_ms, created_ms FROM jobs WHERE job_id = ?", job)
            waits.append((row[0][0] - row[0][1]) / 1000 if row[0][0] else float("inf"))
        busy = 100 * (cpu() - before) / (time.time() - start)
        print(f"  {count:5} files waiting: a small job starts after {statistics.median(waits):6.2f} s"
              f" (median of {len(waits)}, worst {max(waits):.2f}); Master CPU {busy:.0f} %", flush=True)
        if big:
            lab.fusion("job", "cancel", big)


if __name__ == "__main__":
    mode = sys.argv[1] if len(sys.argv) > 1 else ""
    if mode not in ("forget", "speed"):
        sys.exit(__doc__)
    with tempfile.TemporaryDirectory(prefix="fusion-queue-") as root:
        lab = Lab(root)
        try:
            lab.open()
            code = forget(lab) if mode == "forget" else speed(lab, [int(n) for n in sys.argv[2:]] or [0, 240, 2000])
        finally:
            lab.stop()
    sys.exit(int(bool(code)))
