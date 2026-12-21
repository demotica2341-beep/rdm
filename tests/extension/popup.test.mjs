// Runs extension/popup.js in jsdom with a fake chrome API and checks what the
// popup does: speed changes while a download runs, the list updating without
// destroying its controls, folders, and the outdated-engine warning.
//
//   cd tests/extension && npm install && npm test
import { JSDOM } from "jsdom";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

// Node treats a bare .js file as CommonJS, and the extension's scripts are
// ES modules. Copy them to a temporary folder marked as a module package
// instead of adding Node files to the extension itself.
const src = path.join(path.dirname(fileURLToPath(import.meta.url)), "..", "..", "extension");
const ext = fs.mkdtempSync(path.join(os.tmpdir(), "rdm-popup-test-"));
for (const f of fs.readdirSync(src)) {
  if (/\.(js|html|css|json)$/.test(f)) fs.copyFileSync(path.join(src, f), path.join(ext, f));
}
fs.writeFileSync(path.join(ext, "package.json"), '{"type":"module"}');

const html = fs.readFileSync(path.join(ext, "popup.html"), "utf8").replace(/<script[^>]*><\/script>/, "");
const dom = new JSDOM(html, { url: "chrome-extension://test/popup.html", pretendToBeVisual: true });
const { window } = dom;
globalThis.window = window;
globalThis.document = window.document;

// ---- fake chrome ----------------------------------------------------------
const local = {
  jobs: {
    j1: { id: "j1", url: "https://x/big.iso", fileName: "big.iso", status: "downloading", downloaded: 1 << 20, total: 8 << 20, speed: 1 << 20, connections: 8, rateLimit: 2 << 20, dir: "C:\\Users\\PC\\Downloads", added: 2 },
    j2: { id: "j2", url: "https://x/a.zip", fileName: "a.zip", status: "paused", downloaded: 0, total: 100, rateLimit: null, added: 1 },
  },
  capture: true,
};
const session = {
  host: { connected: true, info: { version: "0.1.0", downloadDir: "C:\\Users\\PC\\Downloads", folders: ["C:\\Users\\PC\\Downloads", "D:\\Games"], features: ["setLimit", "folders", "openTui"] } },
};
const listeners = [];
const sent = [];
const area = (store, name) => ({
  get: async (keys) => {
    const ks = Array.isArray(keys) ? keys : [keys];
    return Object.fromEntries(ks.filter((k) => k in store).map((k) => [k, structuredClone(store[k])]));
  },
  set: async (obj) => {
    const changes = {};
    for (const [k, v] of Object.entries(obj)) {
      changes[k] = { newValue: v };
      store[k] = v;
    }
    listeners.forEach((l) => l(changes, name));
  },
});
globalThis.chrome = window.chrome = {
  storage: { local: area(local, "local"), session: area(session, "session"), onChanged: { addListener: (f) => listeners.push(f) } },
  runtime: { sendMessage: async (m) => (sent.push(m), { ok: true }) },
};

const tick = () => new Promise((r) => setTimeout(r, 20));
let failures = 0;
const check = (cond, what) => {
  console.log(`${cond ? "ok  " : "FAIL"} ${what}`);
  if (!cond) failures++;
};

await import(pathToFileURL(path.join(ext, "popup.js")).href);
await tick();
const $ = (s) => document.querySelector(s);
const row = () => document.querySelectorAll("#jobs li")[0];

check(document.querySelectorAll("#jobs li").length === 2, "both downloads listed");
check(row().querySelector(".name").textContent === "big.iso", "newest first");
const sel = row().querySelector(".job-speed");
check(sel && !sel.hidden, "running download has a speed list");
check(sel.value === String(2 << 20), "speed list shows the current 2 MiB/s limit");
check($("#send-dir").options.length === 3, "Save to lists both folders + Choose…");

// Progress ticks arrive while the user opens the speed list.
sel.focus();
for (let i = 0; i < 5; i++) {
  local.jobs.j1.downloaded += 1 << 20;
  await chrome.storage.local.set({ jobs: local.jobs });
  await tick();
}
check(row().querySelector(".job-speed") === sel, "speed list is not replaced while progress updates");
check(document.activeElement === sel, "speed list keeps focus while progress updates");
check(row().querySelector(".meta").textContent.includes("6.0 MiB"), "progress text keeps updating meanwhile");

// Choose 5 MiB/s while it downloads.
sel.value = String(5 << 20);
sel.dispatchEvent(new window.Event("change"));
await tick();
const msg = sent.find((m) => m.cmd === "setLimit");
check(msg && msg.id === "j1" && msg.rateLimit === 5 << 20, "choosing a speed sends setLimit for that download");
check(document.activeElement !== sel, "focus is released so the list keeps refreshing");

// The host confirms; the row follows.
local.jobs.j1.rateLimit = 5 << 20;
await chrome.storage.local.set({ jobs: local.jobs });
await tick();
check(row().querySelector(".meta").textContent.includes("limit 5 MiB/s"), "row shows the new limit");

// Custom speed on the paused download.
const r2 = document.querySelectorAll("#jobs li")[1];
const sel2 = r2.querySelector(".job-speed");
sel2.value = "custom";
sel2.dispatchEvent(new window.Event("change"));
const box = r2.querySelector(".job-custom");
check(!box.hidden, "Custom… shows a text box");
box.value = "750K";
box.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Enter" }));
await tick();
const m2 = sent.filter((m) => m.cmd === "setLimit").pop();
check(m2.id === "j2" && m2.rateLimit === 750 * 1024, "custom 750K applies to the paused download");

// Send a link into the picked folder at 1 MiB/s.
$("#url").value = "https://x/new.bin";
$("#speed").value = String(1 << 20);
$("#send-dir").value = "D:\\Games";
$("#send").dispatchEvent(new window.Event("submit", { cancelable: true }));
await tick();
const s = sent.find((m) => m.cmd === "send");
check(s && s.rateLimit === 1 << 20 && s.dir === "D:\\Games", "send carries the speed and the picked folder");

// Download folder change asks the host for the folder window.
$("#change-dir").click();
await tick();
check(sent.some((m) => m.cmd === "chooseFolder" && m.purpose === "default"), "Change… opens the folder window");
$("#open-rdm").click();
await tick();
check(sent.some((m) => m.cmd === "openTui"), "Open rdm asks the host to open the TUI");

// An outdated host is called out.
session.host.info.features = [];
await chrome.storage.session.set({ host: session.host });
await tick();
check(!$("#hint").hidden && $("#hint").textContent.includes("outdated"), "outdated engine is called out");


// A newer rdm: a notice with an Install button, until it is installed.
check($("#update").hidden, "no update notice without an update");
await chrome.storage.session.set({ update: { version: "9.0.0", installing: false } });
await tick();
check(!$("#update").hidden && $("#update-text").textContent.includes("9.0.0"), "a newer rdm is offered");
$("#install-update").click();
await tick();
check(sent.some((m) => m.cmd === "installUpdate"), "Install asks the engine to update");
await chrome.storage.session.set({ update: { version: "9.0.0", installing: true } });
await tick();
check($("#install-update").disabled, "Install can't be pressed twice");
await chrome.storage.session.set({ update: null });
await tick();
check($("#update").hidden, "the notice goes away once installed");

console.log(failures ? `${failures} FAILED` : "all popup checks passed");
fs.rmSync(ext, { recursive: true, force: true });
process.exit(failures ? 1 : 0);
