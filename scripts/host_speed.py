"""Drives rdm-host.exe over Native Messaging like Chrome does and measures how a
speed change during a download takes effect."""
import json
import os
import struct
import subprocess
import sys
import tempfile
import threading
import time
import queue

root = sys.argv[1] if len(sys.argv) > 1 else os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
host_exe = os.path.join(root, "target", "release", "rdm-host.exe")
srv_exe = os.path.join(root, "target", "release", "rdm-testserver.exe")

work = tempfile.mkdtemp(prefix="rdm-nm-")
dl = os.path.join(work, "dl")
os.makedirs(dl)
cfg = os.path.join(work, "host.json")
json.dump({"downloadDir": dl, "allowPrivate": True}, open(cfg, "w"))

srv = subprocess.Popen([srv_exe, "--port", "18733", "--size", "64M"], stdout=subprocess.PIPE, text=True)
line = srv.stdout.readline().strip()
print("server:", line)
url = line.split()[1]

env = dict(os.environ, RDM_NO_NOTIFY="1", RDM_HOST_CONFIG=cfg, RDM_HOME=os.path.join(work, "home"))
host = subprocess.Popen([host_exe, "chrome-extension://pknafknpfgklbjopbclhcoadpjdkpngi/"],
                        stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=env)


def send(msg):
    b = json.dumps(msg).encode()
    host.stdin.write(struct.pack("=I", len(b)) + b)
    host.stdin.flush()


msgs = queue.Queue()


def reader():
    while True:
        h = host.stdout.read(4)
        if len(h) < 4:
            msgs.put(None)
            return
        n = struct.unpack("=I", h)[0]
        msgs.put(json.loads(host.stdout.read(n)))


threading.Thread(target=reader, daemon=True).start()


def rate_for(secs):
    """Average download rate seen in progress messages over `secs`."""
    end = time.time() + secs
    first = last = None
    while time.time() < end:
        try:
            m = msgs.get(timeout=0.2)
        except queue.Empty:
            continue
        if m is None:
            break
        t = m.get("type")
        if t == "progress":
            p = (time.time(), m["downloaded"])
            first = first or p
            last = p
        elif t != "progress":
            print("  <-", {k: v for k, v in m.items() if k != "id"})
            if t == "finished":
                break
    if not first or last[0] == first[0]:
        return 0.0, last[1] if last else 0
    return (last[1] - first[1]) / (last[0] - first[0]) / 2**20, last[1]


send({"type": "ping"})
send({"type": "download", "id": "t1", "url": url, "rateLimit": 1 << 20})
r, got = rate_for(3)
print(f"limit 1 MiB/s   -> measured {r:.2f} MiB/s (at {got / 2**20:.1f} MiB)")
send({"type": "setLimit", "id": "t1", "rateLimit": 4 << 20})
r, got = rate_for(3)
print(f"limit 4 MiB/s   -> measured {r:.2f} MiB/s (at {got / 2**20:.1f} MiB)")
send({"type": "setLimit", "id": "t1", "rateLimit": 512 << 10})
r, got = rate_for(3)
print(f"limit 0.5 MiB/s -> measured {r:.2f} MiB/s (at {got / 2**20:.1f} MiB)")
send({"type": "setLimit", "id": "t1", "rateLimit": None})
r, got = rate_for(5)
print(f"full speed      -> measured {r:.2f} MiB/s (at {got / 2**20:.1f} MiB)")
host.stdin.close()
host.wait(timeout=30)
srv.kill()
print("files:", os.listdir(dl))
