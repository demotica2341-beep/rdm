"""End-to-end check of `rdm update` without a real release.

Lays out a fake "latest release" the way the release workflow does
(programs under fixed names, version.txt, SHA256SUMS.txt), serves it from
this machine, points an installed copy of rdm at it with RDM_UPDATE_BASE,
and checks that `rdm update` verifies and swaps the programs.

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
import threading

root = sys.argv[1] if len(sys.argv) > 1 else os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
rel = os.path.join(root, "target", "release")
work = tempfile.mkdtemp(prefix="rdm-update-check-")
release = os.path.join(work, "release")
install = os.path.join(work, "install", "bin")
os.makedirs(release)
os.makedirs(install)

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
env = dict(os.environ, RDM_UPDATE_BASE=f"http://127.0.0.1:{srv.server_address[1]}", RDM_HOME=os.path.join(work, "home"))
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

write_release("99.0.0")
code, out = run("update")
check(code == 0 and "rdm is now 99.0.0" in out, "the update installs", out)
check(read("rdm.exe") == new_rdm, "  rdm.exe is the new program")
check(read("rdm-host.exe") == new_host, "  rdm-host.exe is the new program")
# The old rdm.exe was the running program, which Windows won't let delete
# itself; rdm removes it the next time it starts (update::clean_up).
left = sorted(n for n in os.listdir(install) if n != "rdm.exe.old")
check(left == ["rdm-host.exe", "rdm.exe"], f"  no other leftovers in the install folder: {left}")

srv.shutdown()
os.chdir(root)
shutil.rmtree(work, ignore_errors=True)
print("all update checks passed" if not fails else f"{fails} FAILED")
sys.exit(1 if fails else 0)
