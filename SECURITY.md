# Security

## Reporting a vulnerability

Please report security problems privately, not in a public issue:

1. Open the repository's **Security** tab on GitHub.
2. Click **Report a vulnerability** and describe the problem.

Include what an attacker can do, how to reproduce it, and the rdm version.
We aim to answer within a week. Please give us a chance to release a fix
before you publish details.

Only the latest release gets security fixes.

## What rdm defends against

rdm downloads files chosen by the user, but a web page can make a browser
start a download, and a server can send anything. So servers, links and web
pages are untrusted:

- **Local network.** Loopback and private addresses are refused unless the
  user allows them. The check runs on the address actually connected to, on
  every redirect, so a DNS answer that changes can't get around it.
- **File names and folders.** Names from servers are sanitized and can't
  leave the target folder. The browser extension can save only into the
  download folder or a folder the user picked in the system folder window.
- **Credentials.** Cookies and `Authorization` go only to the origin they
  were given for, never to a host a redirect points at. They are never
  written to disk. Resume state stores a hash of the link, not the link.
- **The background service.** `rdm-host` reaches it over a named pipe with a
  random name that only the user can write to (a socket with owner-only
  permissions on Linux). It opens no network port.
- **Updates.** Everything `rdm update` installs is checked against the
  release's SHA-256 sums. Once the project has a release key, the sums must
  also be signed with it, for a version newer than the installed one. The
  private key is never on GitHub, so access to the GitHub account isn't
  enough to hand out a changed rdm. Until then
  (`crates/rdm-library/release-key.pub` holds no key), updates are as safe as
  that account.
- **Who can start downloads.** Only the extension ID in the installed
  manifest can start `rdm-host`; the browser enforces this.
- **Data integrity.** A file that changed on the server is never mixed with
  an earlier partial download, and two jobs can't write one partial file.

## What it does not defend against

- Malware in a file you chose to download. rdm doesn't scan files.
- Other programs running as your user. They can read the download list in
  your settings folder, which holds full links.
- A server sending the wrong file, unless you pass `--sha256`.
