// Reloading the extension after rdm updated it.
//
// When rdm installs an update it also replaces the extension's folder (the
// one loaded with "Load unpacked"). The browser keeps running the old files
// until the extension reloads, so the background worker reloads it itself
// once the host reports a newer version, but only when:
//  - the extension was loaded from a folder (a store copy updates itself),
//  - no download is running (reloading closes the connection to rdm-host,
//    which pauses downloads),
//  - it hasn't already reloaded for that version (if the folder wasn't
//    updated, reloading again would change nothing).

/** Whether version `a` ("1.2.3") is later than `b`. */
export function isNewer(a, b) {
  const parse = (v) => String(v ?? "").trim().replace(/^v/, "").split("-")[0].split(".").map(Number);
  const x = parse(a);
  const y = parse(b);
  if (x.length !== 3 || y.length !== 3 || [...x, ...y].some((n) => !Number.isInteger(n) || n < 0)) {
    return false;
  }
  for (let i = 0; i < 3; i++) {
    if (x[i] !== y[i]) return x[i] > y[i];
  }
  return false;
}

/**
 * Whether to reload now.
 * @param {object} s
 * @param {string|null} s.target       the version rdm now is
 * @param {string} s.ownVersion        this extension's manifest version
 * @param {string|undefined} s.installType  from management.getSelf()
 * @param {string|undefined} s.reloadedFor  the version last reloaded for
 * @param {number} s.active            downloads running now
 */
export function shouldReload({ target, ownVersion, installType, reloadedFor, active }) {
  return (
    installType === "development" &&
    isNewer(target, ownVersion) &&
    reloadedFor !== target &&
    active === 0
  );
}
