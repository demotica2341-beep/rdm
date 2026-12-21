"""End-to-end check of `rdm update` without a real release.

Lays out a fake "latest release" the way the release workflow does
(programs under fixed names, the extension zips, version.txt,
SHA256SUMS.txt), serves it from this machine, points an installed copy of
rdm at it with RDM_UPDATE_BASE, and checks that `rdm update` verifies and
swaps the programs and the extension folder. Then it starts a real
rdm-host the way a browser does, with automatic updates on, and checks
that it updates itself and tells the extension.

    cargo build --release
    python scripts/update_check.py

Windows only (it uses the .exe names).
"""
import hashlib
import http.server
import os
import shutil
import subprocess
import sys
import tempfile
import json
import struct
import threading
import time
import zipfile

root = sys.argv[1] if len(sys.argv) > 1 else os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
rel = os.path.join(root, "target", "release")
work = tempfile.mkdtemp(prefix="rdm-update-check-")
release = os.path.join(work, "release")
install = os.path.join(work, "install", "bin")
extension = os.path.join(work, "install", "extension")
os.makedirs(release)
os.makedirs(install)
os.makedirs(extension)
with open(os.path.join(extension, "manifest.json"), "w") as f:
    f.write('{"version": "0.0.1"}')
with open(os.path.join(extension, "old.js"), "w") as f:
    f.write("// removed in the new version")

# The "installed" programs: the real rdm, and a stand-in host.
shutil.copy(os.path.join(rel, "rdm.exe"), os.path.join(install, "rdm.exe"))
with open(os.path.join(install, "rdm-host.exe"), "wb") as f:
    f.write(b"old host")

# The "release": distinguishable stand-ins for the new programs.
new_rdm = b"new rdm program " * 4096
new_host = b"new host program " * 4096
files = {"rdm-windows-x64.exe": new_rdm, "rdm-host-windows-x64.exe": new_host}
for name, data in files.items():
    with open(os.path.join(release, name), "wb") as f:
        f.write(data)
new_manifest = b'{"version": "99.0.0"}'
with zipfile.ZipFile(os.path.join(release, "rdm-extension.zip"), "w", zipfile.ZIP_DEFLATED) as z:
    z.writestr("manifest.json", new_manifest)
    z.writestr("icons/icon.png", b"png")
with open(os.path.join(release, "rdm-extension.zip"), "rb") as f:
    files["rdm-extension.zip"] = f.read()


def write_release(version, sums=None):
    with open(os.path.join(release, "version.txt"), "w") as f:
        f.write(version + "\n")
    with open(os.path.join(release, "SHA256SUMS.txt"), "w") as f:
        for name, data in files.items():
            digest = (sums or {}).get(name) or hashlib.sha256(data).hexdigest()
            f.write(f"{digest}  {name}\n")


class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *a):
        pass


os.chdir(release)
srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Quiet)
threading.Thread(target=srv.serve_forever, daemon=True).start()
env = dict(os.environ, RDM_NO_NOTIFY="1", RDM_UPDATE_BASE=f"http://127.0.0.1:{srv.server_address[1]}", RDM_HOME=os.path.join(work, "home"))
rdm = os.path.join(install, "rdm.exe")


def run(*args):
    r = subprocess.run([rdm, *args], env=env, capture_output=True, text=True)
    return r.returncode, (r.stdout + r.stderr).strip()


def read(name):
    with open(os.path.join(install, name), "rb") as f:
        return f.read()


fails = 0


def check(cond, what, detail=""):
    global fails
    print(("ok   " if cond else "FAIL ") + what + (f"\n       {detail}" if detail and not cond else ""))
    fails += not cond


original = read("rdm.exe")

write_release("0.0.1")
code, out = run("update")
check(code == 0 and "latest version" in out, "an older release is not installed", out)
check(read("rdm.exe") == original, "  and nothing was changed")

write_release("99.0.0")
code, out = run("update", "--check")
check(code == 0 and "99.0.0 is available" in out, "--check reports the newer version", out)
check(read("rdm.exe") == original, "  and installs nothing")

write_release("99.0.0", sums={"rdm-host-windows-x64.exe": "0" * 64})
code, out = run("update")
check(code != 0 and "checksum mismatch" in out, "a download that fails its checksum is refused", out)
check(read("rdm.exe") == original and read("rdm-host.exe") == b"old host", "  and nothing was replaced, not even the program that did verify")

# With a release key, a release must be signed with it, for a newer version.
sign = os.path.join(rel, "rdm-sign.exe")
pub = os.path.join(work, "key.pub")
sign_env = dict(os.environ, RDM_SIGN_KEY=os.path.join(work, "key"), RDM_SIGN_PUB=pub, RDM_SIGN_PASSWORD="test")
subprocess.run([sign, "keygen"], env=sign_env, check=True, capture_output=True)
with open(pub) as f:
    env["RDM_UPDATE_KEY"] = f.read().split("\n")[1].strip()
sums_file = os.path.join(release, "SHA256SUMS.txt")
write_release("99.0.0")
code, out = run("update")
check(code != 0 and "no signature" in out, "an unsigned release is refused once there is a key", out)
subprocess.run([sign, "sign", sums_file, "0.0.1"], env=sign_env, check=True, capture_output=True)
code, out = run("update")
check(code != 0 and "not newer" in out, "an old signed release under a new number is refused", out)
subprocess.run([sign, "sign", sums_file, "99.0.0"], env=sign_env, check=True, capture_output=True)
with open(sums_file, "a") as f:
    f.write("0" * 64 + "  extra\n")
code, out = run("update")
check(code != 0 and "not signed" in out, "sums changed after signing are refused", out)
check(read("rdm.exe") == original, "  and nothing was replaced by any of these")

write_release("99.0.0")
subprocess.run([sign, "sign", sums_file, "99.0.0"], env=sign_env, check=True, capture_output=True)
code, out = run("update")
check(code == 0 and "rdm is now 99.0.0" in out, "a properly signed update installs", out)
check(read("rdm.exe") == new_rdm, "  rdm.exe is the new program")
check(read("rdm-host.exe") == new_host, "  rdm-host.exe is the new program")
# The old rdm.exe was the running program, which Windows won't let delete
# itself; rdm removes it the next time it starts (update::clean_up).
left = sorted(n for n in os.listdir(install) if n != "rdm.exe.old")
check(left == ["rdm-host.exe", "rdm.exe"], f"  no other leftovers in the install folder: {left}")
ext_files = sorted(os.path.relpath(os.path.join(d, n), extension).replace(os.sep, "/") for d, _, ns in os.walk(extension) for n in ns)
check(ext_files == ["icons/icon.png", "manifest.json"], f"  the extension folder holds exactly the new files: {ext_files}")
with open(os.path.join(extension, "manifest.json"), "rb") as f:
    check(f.read() == new_manifest, "  and its manifest is the new one")
siblings = sorted(os.listdir(os.path.dirname(extension)))
check(siblings == ["bin", "extension"], f"  no extension leftovers: {siblings}")

# ---- rdm-host updates itself, as the browser starts it -------------------
host_dir = os.path.join(work, "host-install", "bin")
host_ext = os.path.join(work, "host-install", "extension")
os.makedirs(host_dir)
os.makedirs(host_ext)
with open(os.path.join(host_ext, "manifest.json"), "w") as f:
    f.write('{"version": "0.0.1"}')
shutil.copy(os.path.join(rel, "rdm-host.exe"), os.path.join(host_dir, "rdm-host.exe"))
with open(os.path.join(host_dir, "rdm.exe"), "wb") as f:
    f.write(b"old rdm")
home = os.path.join(work, "host-home")
os.makedirs(home)
with open(os.path.join(home, "prefs.json"), "w") as f:
    json.dump({"autoUpdate": True}, f)
host_env = dict(env, RDM_HOME=home, APPDATA=os.path.join(work, "appdata"), RDM_LOG="info")
os.makedirs(host_env["APPDATA"])


def frame(msg):
    data = json.dumps(msg).encode()
    return struct.pack("<I", len(data)) + data


p = subprocess.Popen([os.path.join(host_dir, "rdm-host.exe"), "chrome-extension://pknafknpfgklbjopbclhcoadpjdkpngi/"],
                     stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=host_env)
p.stdin.write(frame({"type": "ping"}))
p.stdin.flush()
messages = []


def reader():
    while True:
        head = p.stdout.read(4)
        if len(head) < 4:
            return
        (n,) = struct.unpack("<I", head)
        messages.append(json.loads(p.stdout.read(n)))


threading.Thread(target=reader, daemon=True).start()
deadline = time.time() + 30
while time.time() < deadline and not any(m.get("type") == "updated" for m in messages):
    time.sleep(0.2)
p.stdin.close()
p.wait(timeout=30)
err = p.stderr.read().decode(errors="replace")
updated = [m for m in messages if m.get("type") == "updated"]
check(any(m.get("type") == "pong" for m in messages), "rdm-host answers the browser as usual", str(messages))
check(updated == [{"type": "updated", "version": "99.0.0", "extension": True}],
      "with automatic updates on, rdm-host installs the update and tells the extension", f"{messages}\n{err[-2000:]}")
with open(os.path.join(host_dir, "rdm-host.exe"), "rb") as f:
    check(f.read() == new_host, "  rdm-host.exe is the new program (replaced while it ran)")
with open(os.path.join(host_dir, "rdm.exe"), "rb") as f:
    check(f.read() == new_rdm, "  rdm.exe next to it too")
with open(os.path.join(host_ext, "manifest.json"), "rb") as f:
    check(f.read() == new_manifest, "  and the extension folder")
with open(os.path.join(home, "prefs.json")) as f:
    check(json.load(f).get("updateChecked"), "  and the look is noted, so it happens once a day")

# Automatic updates off: the daily look finds it but installs nothing.
shutil.copy(os.path.join(rel, "rdm-host.exe"), os.path.join(host_dir, "rdm-host.exe"))
with open(os.path.join(host_dir, "rdm.exe"), "wb") as f:
    f.write(b"old rdm")
with open(os.path.join(home, "prefs.json"), "w") as f:
    json.dump({"autoUpdate": False}, f)
p = subprocess.Popen([os.path.join(host_dir, "rdm-host.exe"), "chrome-extension://pknafknpfgklbjopbclhcoadpjdkpngi/"],
                     stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=host_env)
deadline = time.time() + 15
while time.time() < deadline and "updateChecked" not in open(os.path.join(home, "prefs.json")).read():
    time.sleep(0.2)
time.sleep(2)
p.stdin.close()
p.wait(timeout=30)
with open(os.path.join(home, "prefs.json")) as f:
    check(json.load(f).get("updateAvailable") == "99.0.0", "with automatic updates off, the newer version is remembered for the popup")
with open(os.path.join(host_dir, "rdm.exe"), "rb") as f:
    check(f.read() == b"old rdm", "with automatic updates off, rdm-host looks but installs nothing")

# The popup offers it on the next connection, and Install installs it.
p = subprocess.Popen([os.path.join(host_dir, "rdm-host.exe"), "chrome-extension://pknafknpfgklbjopbclhcoadpjdkpngi/"],
                     stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, env=host_env)
messages = []
threading.Thread(target=reader, daemon=True).start()


def wait_for(kind):
    end = time.time() + 20
    while time.time() < end and not any(m.get("type") == kind for m in messages):
        time.sleep(0.1)
    return any(m.get("type") == kind for m in messages)


p.stdin.write(frame({"type": "ping"}))
p.stdin.flush()
check(wait_for("updateAvailable"), "the browser popup hears about the newer version", str(messages))
p.stdin.write(frame({"type": "installUpdate"}))
p.stdin.flush()
check(wait_for("updated"), "  and its Install button installs it", str(messages))
p.stdin.close()
p.wait(timeout=30)
with open(os.path.join(host_dir, "rdm.exe"), "rb") as f:
    check(f.read() == new_rdm, "  rdm.exe is the new program")

srv.shutdown()
os.chdir(root)
shutil.rmtree(work, ignore_errors=True)
print("all update checks passed" if not fails else f"{fails} FAILED")
sys.exit(1 if fails else 0)
