"""Signs a draft release and publishes it.

    python scripts/sign_release.py v0.3.0

The release workflow leaves a draft once rdm has a release key. This
downloads the draft's SHA256SUMS.txt and every file it lists, checks them,
signs the sums with the private key on this computer (it asks for the
key's password), uploads the signature and publishes the release.

Needs the GitHub CLI (`gh`), logged in to the account that owns rdm.
"""
import hashlib
import os
import subprocess
import sys
import tempfile

if len(sys.argv) != 2 or not sys.argv[1].startswith("v"):
    sys.exit(__doc__)
tag = sys.argv[1]
root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
gh = os.environ.get("GH", "gh")


def run(*args):
    subprocess.run(args, cwd=root, check=True)


with tempfile.TemporaryDirectory(prefix="rdm-sign-") as work:
    run(gh, "release", "download", tag, "--dir", work)
    sums = os.path.join(work, "SHA256SUMS.txt")
    with open(sums, encoding="utf-8") as f:
        listed = [line.split(maxsplit=1) for line in f if line.strip()]
    if not listed:
        sys.exit("SHA256SUMS.txt is empty")
    for digest, name in listed:
        name = name.strip().lstrip("*")
        with open(os.path.join(work, os.path.basename(name)), "rb") as f:
            if hashlib.sha256(f.read()).hexdigest() != digest:
                sys.exit(f"{name} doesn't match its checksum; not signing")
        print(f"ok  {name}")
    with open(os.path.join(work, "version.txt"), encoding="utf-8") as f:
        if f.read().strip() != tag[1:]:
            sys.exit("version.txt doesn't match the tag; not signing")
    run("cargo", "run", "--quiet", "-p", "rdm-sign", "--", "sign", sums, tag[1:])
    run(gh, "release", "upload", tag, sums + ".minisig", "--clobber")
    run(gh, "release", "edit", tag, "--draft=false")
    print(f"{tag} is signed and published")
