// The extension has two manifests: manifest.json for Chrome, Edge and Brave,
// and manifest.firefox.json, which the installer and the release workflow
// copy over it to make the Firefox build. This checks they stay in step and
// that every file they name exists.
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const ext = path.join(path.dirname(fileURLToPath(import.meta.url)), "..", "..", "extension");
const read = (f) => JSON.parse(fs.readFileSync(path.join(ext, f), "utf8"));
const chrome = read("manifest.json");
const firefox = read("manifest.firefox.json");

let failures = 0;
const check = (cond, what) => {
  console.log(`${cond ? "ok  " : "FAIL"} ${what}`);
  if (!cond) failures++;
};
const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);

for (const key of ["manifest_version", "name", "version", "description", "permissions", "host_permissions", "action"]) {
  check(same(chrome[key], firefox[key]), `${key} is the same in both manifests`);
}
check(chrome.background.service_worker === "background.js", "Chrome runs background.js as a service worker");
check(same(firefox.background.scripts, ["background.js"]), "Firefox runs background.js as a background script");
check(chrome.background.type === "module" && firefox.background.type === "module", "both load it as a module");
check(!("key" in firefox), "the Chrome key is not in the Firefox manifest");
check(firefox.browser_specific_settings?.gecko?.id === "rdm@rdm-downloader", "the Firefox ID is the one rdm-host allows");
check(!("browser_specific_settings" in chrome), "Chrome's manifest has no Firefox settings (Chrome would warn)");

// The ID must match what `rdm-host install` writes into Firefox's manifest.
const install = fs.readFileSync(path.join(ext, "..", "crates", "rdm-host", "src", "install.rs"), "utf8");
const id = /FIREFOX_EXTENSION_ID: &str = "([^"]+)"/.exec(install)?.[1];
check(id === firefox.browser_specific_settings.gecko.id, `rdm-host allows the same Firefox ID (${id})`);

for (const f of ["background.js", chrome.action.default_popup, "popup.js", "popup.css", "speeds.js", "posts.js", "setup.html", "setup.js", "setup.css"]) {
  check(fs.existsSync(path.join(ext, f)), `${f} exists`);
}

console.log(failures ? `${failures} FAILED` : "all manifest checks passed");
process.exit(failures ? 1 : 0);
