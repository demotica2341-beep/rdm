// Checks extension/update.js: when the extension reloads itself after rdm
// updated its folder.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const src = path.join(path.dirname(fileURLToPath(import.meta.url)), "..", "..", "extension");
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "rdm-update-test-"));
fs.copyFileSync(path.join(src, "update.js"), path.join(tmp, "update.mjs"));
const { isNewer, shouldReload } = await import(pathToFileURL(path.join(tmp, "update.mjs")).href);

let failures = 0;
const check = (cond, what) => {
  console.log(`${cond ? "ok  " : "FAIL"} ${what}`);
  if (!cond) failures++;
};

check(isNewer("0.2.5", "0.2.4"), "0.2.5 is newer than 0.2.4");
check(isNewer("0.10.0", "0.9.9"), "versions compare as numbers");
check(!isNewer("0.2.4", "0.2.4") && !isNewer("0.2.3", "0.2.4"), "the same or older is not newer");
check(!isNewer("latest", "0.2.4") && !isNewer(undefined, "0.2.4") && !isNewer("1.2", "0.2.4"), "unreadable versions are never newer");

const base = { target: "0.2.5", ownVersion: "0.2.4", installType: "development", reloadedFor: undefined, active: 0 };
check(shouldReload(base), "an unpacked extension reloads for a newer rdm when idle");
check(!shouldReload({ ...base, active: 1 }), "  not while a download runs");
check(!shouldReload({ ...base, reloadedFor: "0.2.5" }), "  not twice for the same version");
check(shouldReload({ ...base, reloadedFor: "0.2.4" }), "  but again for a later one");
check(!shouldReload({ ...base, installType: "normal" }), "  not when installed from a store");
check(!shouldReload({ ...base, installType: undefined }), "  not when the install type is unknown");
check(!shouldReload({ ...base, target: "0.2.4" }), "  not when rdm is the same version");
check(!shouldReload({ ...base, target: null }), "  not before rdm answered");

fs.rmSync(tmp, { recursive: true, force: true });
if (failures) {
  console.log(`${failures} update check(s) FAILED`);
  process.exit(1);
}
console.log("all update checks passed");
