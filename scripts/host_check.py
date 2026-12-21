"""Checks the new host features with the real rdm-host.exe over Native
Messaging: ping features, folder rules, the shared download list, openTui."""
import json, os, queue, struct, subprocess, sys, tempfile, threading, time

root = sys.argv[1] if len(sys.argv) > 1 else os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
rel = os.path.join(root, "target", "release")
work = tempfile.mkdtemp(prefix="rdm-nmf-")
dl = os.path.join(work, "dl"); os.makedirs(dl)
other = os.path.join(work, "other"); os.makedirs(other)
home = os.path.join(work, "home")
cfg = os.path.join(work, "host.json")
json.dump({"downloadDir": dl, "allowPrivate": True}, open(cfg, "w"))

srv = subprocess.Popen([os.path.join(rel, "rdm-testserver.exe"), "--port", "18755", "--size", "64M", "--throttle", "256K"],
                       stdout=subprocess.PIPE, text=True)
url = srv.stdout.readline().split()[1]
env = dict(os.environ, RDM_NO_NOTIFY="1", RDM_HOST_CONFIG=cfg, RDM_HOME=home)
host = subprocess.Popen([os.path.join(rel, "rdm-host.exe"), "chrome-extension://pknafknpfgklbjopbclhcoadpjdkpngi/"],
                        stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=env)
msgs = queue.Queue()

def reader():
    while True:
        h = host.stdout.read(4)
        if len(h) < 4:
            return msgs.put(None)
        msgs.put(json.loads(host.stdout.read(struct.unpack("=I", h)[0])))

threading.Thread(target=reader, daemon=True).start()

def send(m):
    b = json.dumps(m).encode()
    host.stdin.write(struct.pack("=I", len(b)) + b); host.stdin.flush()

def until(pred, secs=20):
    end = time.time() + secs
    while time.time() < end:
        try:
            m = msgs.get(timeout=0.5)
        except queue.Empty:
            continue
        if m is None or pred(m):
            return m
    return None

fails = 0
def check(c, what):
    global fails
    print(("ok   " if c else "FAIL ") + what)
    fails += not c

send({"type": "ping"})
p = until(lambda m: m["type"] == "pong")
check(p and {"setLimit", "folders", "openTui"} <= set(p["features"]), f"pong lists features: {p and p['features']}")
check(p and p["folders"] == [dl], "pong lists the download folder")

send({"type": "download", "id": "bad", "url": url, "dir": other})
m = until(lambda m: m.get("id") == "bad" and m["type"] in ("failed", "started"))
check(m and m["type"] == "failed" and "allowed" in m["error"], f"unpicked folder refused: {m}")
check(os.listdir(other) == [], "nothing written to the unpicked folder")

send({"type": "download", "id": "v", "url": url})
until(lambda m: m.get("id") == "v" and m["type"] == "progress" and m["downloaded"] > 0)
lst = json.load(open(os.path.join(home, "downloads.json")))["downloads"]
check(len(lst) == 1 and lst[0]["source"] == "browser" and lst[0]["fileName"] == "file",
      f"download recorded for the TUI: {[(e['source'], e['fileName'], e['status']) for e in lst]}")

def windows():
    """Process ids of rdm windows from this build: no arguments, so not a
    background service or another check's rdm, nor an installed rdm."""
    ps = "Get-CimInstance Win32_Process -Filter \"Name='rdm.exe'\" | ForEach-Object { \"$($_.ProcessId)|$($_.ExecutablePath)|$($_.CommandLine)\" }"
    out = subprocess.run(["powershell", "-NoProfile", "-Command", ps], capture_output=True, text=True).stdout
    exe = os.path.normcase(os.path.join(rel, "rdm.exe"))
    rows = [l.strip().split("|", 2) for l in out.splitlines() if l.count("|") >= 2]
    return {pid for pid, path, line in rows
            if os.path.normcase(path) == exe and os.path.normcase(line.replace('"', "").strip()) == exe}


before = windows()
send({"type": "openTui"})
m = until(lambda m: m["type"] in ("tuiOpened", "error"))
check(m and m["type"] == "tuiOpened" and not m["alreadyOpen"], f"openTui answered: {m}")
time.sleep(2.5)
new = windows() - before
check(len(new) == 1, f"an rdm window started: {new}")
send({"type": "openTui"})
m = until(lambda m: m["type"] in ("tuiOpened", "error"))
check(m and m.get("alreadyOpen") is True, f"second openTui doesn't start another: {m}")
for pid in new:
    subprocess.run(["taskkill", "/pid", pid, "/f"], capture_output=True)

send({"type": "pause", "id": "v"})
until(lambda m: m.get("id") == "v" and m["type"] == "paused")
lst = json.load(open(os.path.join(home, "downloads.json")))["downloads"]
check(lst[0]["status"] == "paused", "pause recorded in the list")
host.stdin.close(); host.wait(timeout=30); srv.kill()
print("all host checks passed" if not fails else f"{fails} FAILED")
