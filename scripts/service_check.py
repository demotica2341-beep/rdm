"""End-to-end check of the queue, link files and the background service,
with the real programs.

    cargo build --release
    python scripts/service_check.py

Runs rdm, rdm-host and rdm-testserver from target/release with settings in
a temporary folder, so your own downloads and service aren't touched. It
kills only programs it started itself.
"""
import hashlib
import json
import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import threading
import time

root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
rel = os.path.join(root, "target", "release")
exe = ".exe" if os.name == "nt" else ""
rdm, host, testserver = (os.path.join(rel, n + exe) for n in ("rdm", "rdm-host", "rdm-testserver"))
work = tempfile.mkdtemp(prefix="rdm-service-check-")
home = os.path.join(work, "home")
dl = os.path.join(work, "dl")
os.makedirs(home)
os.makedirs(dl)
with open(os.path.join(work, "host.json"), "w") as f:
    json.dump({"downloadDir": dl, "allowPrivate": True}, f)
env = dict(os.environ, RDM_NO_NOTIFY="1", RDM_HOME=home, RDM_HOST_CONFIG=os.path.join(work, "host.json"), RDM_LOG="info")
prefs_path = os.path.join(home, "prefs.json")


def set_prefs(**changes):
    prefs = {}
    if os.path.exists(prefs_path):
        with open(prefs_path) as f:
            prefs = json.load(f)
    prefs.update(changes)
    with open(prefs_path, "w") as f:
        json.dump(prefs, f)


# No popups from a test, and no look on the internet for updates.
set_prefs(notify=False, updates=False)
fails = 0


def check(cond, what, detail=""):
    global fails
    print(("ok   " if cond else "FAIL ") + what + (f"\n       {detail}" if detail and not cond else ""), flush=True)
    fails += not cond


def wait(cond, seconds=30):
    end = time.time() + seconds
    while time.time() < end:
        try:
            if cond():
                return True
        except (OSError, ValueError, KeyError, StopIteration):
            pass  # a file being replaced this instant
        time.sleep(0.1)
    return False


def server(*args):
    p = subprocess.Popen([testserver, *args], stdout=subprocess.PIPE, text=True)
    text = ""
    while not (re.search(r"https?://\S+", text) and re.search(r"\b[0-9a-f]{64}\b", text)):
        line = p.stdout.readline()
        if not line:
            sys.exit("rdm-testserver ended: " + text)
        text += line
    threading.Thread(target=p.stdout.read, daemon=True).start()
    return p, re.search(r"https?://\S+", text).group(), re.search(r"\b[0-9a-f]{64}\b", text).group()


def sha(path):
    with open(path, "rb") as f:
        return hashlib.sha256(f.read()).hexdigest()


def entry(name):
    with open(os.path.join(home, "downloads.json"), encoding="utf-8") as f:
        return next(e for e in json.load(f)["downloads"] if e.get("fileName") == name or name in e["url"])


def frame(msg):
    data = json.dumps(msg).encode()
    return struct.pack("<I", len(data)) + data


class Browser:
    """rdm-host, started the way a browser starts it."""

    def __init__(self):
        self.p = subprocess.Popen([host, "chrome-extension://pknafknpfgklbjopbclhcoadpjdkpngi/"],
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, env=env)
        self.got = []
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        while len(head := self.p.stdout.read(4)) == 4:
            self.got.append(json.loads(self.p.stdout.read(struct.unpack("<I", head)[0])))

    def send(self, **msg):
        self.p.stdin.write(frame(msg))
        self.p.stdin.flush()

    def saw(self, kind, **fields):
        return any(m["type"] == kind and all(m.get(k) == v for k, v in fields.items()) for m in self.got)

    def close(self):
        self.p.stdin.close()
        return self.p.wait(timeout=20)


started = []
try:
    fast, fast_url, fast_sha = server("--port", "0", "--size", "2M")
    slow, slow_url, slow_sha = server("--port", "0", "--size", "24M", "--throttle", "512K")
    started += [fast, slow]

    # ---- 20 links from a file ------------------------------------------------
    links = os.path.join(work, "my links.txt")
    with open(links, "w", encoding="utf-8") as f:
        f.write("# twenty files\n\n" + "".join(f"{fast_url}/{i:02}.bin\n" for i in range(20)))
    many = os.path.join(work, "many")
    r = subprocess.run([rdm, "-i", links, "-o", many, "--allow-private", "-j", "5"], env=env, capture_output=True, text=True, timeout=120)
    names = sorted(os.listdir(many)) if os.path.isdir(many) else []
    check(r.returncode == 0 and "20 of 20 downloaded" in r.stderr, "rdm -i downloads 20 links from a file", r.stderr[-800:])
    check(len(names) == 20 and all(sha(os.path.join(many, n)) == fast_sha for n in names), "  and every file is right", str(names))

    # ---- the service: a browser download outlives the browser ------------------
    r = subprocess.run([rdm, "daemon", "start"], env=env, capture_output=True, text=True, timeout=30)
    status = lambda: subprocess.run([rdm, "daemon", "status"], env=env, capture_output=True, text=True).stdout
    check(r.returncode == 0 and "service:  running" in status(), "rdm daemon starts the service", r.stdout + r.stderr)
    b = Browser()
    b.send(type="ping")
    b.send(type="download", id="web", url=slow_url + "/web.bin", cookies="session=top-secret")
    check(wait(lambda: any(m["type"] == "progress" and m["downloaded"] > 1 << 20 for m in b.got)), "a browser download runs in it", str(b.got[-3:]))
    b.close()
    time.sleep(1)
    check(not os.path.exists(os.path.join(dl, "web.bin")), "  the browser closes before it is done")
    check(wait(lambda: os.path.exists(os.path.join(dl, "web.bin"))), "  and it finishes with the browser closed")
    check(sha(os.path.join(dl, "web.bin")) == slow_sha, "  with a matching SHA-256")
    b = Browser()
    b.send(type="ping")
    check(wait(lambda: b.saw("finished", id="web")), "  the browser hears about it when it is back", str(b.got))
    b.close()
    # Lock files are empty, and Windows refuses to read them while held.
    leaked = [n for n in os.listdir(home) if n.endswith(".json") and b"top-secret" in open(os.path.join(home, n), "rb").read()]
    check(not leaked, "  its cookies were never written to disk", str(leaked))

    # ---- the queue survives the service being killed ------------------------
    set_prefs(maxActive=1)
    r = subprocess.run([rdm, "-b", slow_url + "/q1.bin", slow_url + "/q2.bin", "-o", dl], env=env, capture_output=True, text=True, timeout=30)
    check(r.returncode == 0 and "2 link(s) handed" in r.stdout, "rdm -b hands links to the service", r.stdout + r.stderr)
    part = os.path.join(dl, "q1.bin.part.rdm")
    check(wait(lambda: os.path.exists(part)), "  which runs the first")
    time.sleep(2)
    check(entry("q2.bin").get("queue") is not None and not os.path.exists(os.path.join(dl, "q2.bin.part")), "  while the second waits")
    # The service this script started, found by the settings folder's lock.
    if os.name == "nt":
        ps = "Get-CimInstance Win32_Process -Filter \"Name='rdm.exe'\" | Where-Object { $_.CommandLine -like '*daemon run*' -and $_.ExecutablePath -eq '%s' } | ForEach-Object { $_.ProcessId }" % rdm
        pids = subprocess.run(["powershell", "-NoProfile", "-Command", ps], capture_output=True, text=True).stdout.split()
    else:
        pids = subprocess.run(["pgrep", "-f", rdm + " daemon run"], capture_output=True, text=True).stdout.split()
    if len(pids) == 1:
        os.kill(int(pids[0]), 9)
        check(wait(lambda: "not running" in status(), 5), "  it is killed, as by a power cut")
        subprocess.run([rdm, "daemon", "start"], env=env, capture_output=True, timeout=30)
    else:
        print(f"skip   killing the service: {len(pids)} services run from this folder")
    for n in ("q1.bin", "q2.bin"):
        check(wait(lambda: os.path.exists(os.path.join(dl, n)), 60) and sha(os.path.join(dl, n)) == slow_sha, f"  {n} finishes with a matching SHA-256")
    check(wait(lambda: entry("q2.bin")["status"] == "done" and entry("q2.bin").get("queue") is None, 5), "  and the queue is empty")

    # ---- stopping --------------------------------------------------------------
    subprocess.run([rdm, "-b", slow_url + "/last.bin", "-o", dl], env=env, capture_output=True, timeout=30)
    wait(lambda: os.path.exists(os.path.join(dl, "last.bin.part.rdm")))
    subprocess.run([rdm, "daemon", "stop"], env=env, capture_output=True, timeout=30)
    check(wait(lambda: "not running" in status(), 20), "rdm daemon stop ends it")
    check(entry("last.bin")["status"] == "paused" and entry("last.bin").get("queue") is not None, "  and its download keeps its place", str(entry("last.bin")))
    b = Browser()
    b.send(type="ping")
    check(wait(lambda: b.saw("pong"), 10) and "not running" in status(), "  after that rdm-host works on its own again")
    b.close()
finally:
    subprocess.run([rdm, "daemon", "stop"], env=env, capture_output=True, timeout=30)
    wait(lambda: "not running" in subprocess.run([rdm, "daemon", "status"], env=env, capture_output=True, text=True).stdout, 20)
    for p in started:
        p.kill()
    shutil.rmtree(work, ignore_errors=True)
print("all service checks passed" if not fails else f"{fails} FAILED")
sys.exit(1 if fails else 0)
