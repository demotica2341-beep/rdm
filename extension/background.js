// rdm extension service worker.
//
// Keeps one Native Messaging port open to `rdm-host`. An open port also keeps
// this service worker alive (Chrome 105+), so progress keeps flowing.
//
// Job list lives in chrome.storage.local so the popup can render it and it
// survives restarts. The host owns the real state; this is a mirror.

import { RecentPosts } from "./posts.js";
import { PRESETS, speedLabel } from "./speeds.js";
import { shouldReload } from "./update.js";

const HOST = "com.rdm.host";
const ACTIVE = new Set(["queued", "downloading", "starting"]);

let port = null;
// { version, downloadDir, folders, features } once the host answered ping.
let hostInfo = null;
let lastError = null;
let retryMs = 2000;
let retryTimer = null;
// URLs given back to the browser, which must not be captured again.
const bypass = new Set();

// ---- storage -------------------------------------------------------------

async function getJobs() {
  const { jobs } = await chrome.storage.local.get("jobs");
  return jobs || {};
}

// Serialize read-modify-write so concurrent messages do not lose updates.
let chain = Promise.resolve();
function updateJobs(fn) {
  chain = chain.then(async () => {
    const jobs = await getJobs();
    fn(jobs);
    await chrome.storage.local.set({ jobs });
    updateBadge(jobs);
  }).catch((e) => console.error("rdm: storage", e));
  return chain;
}

// The version rdm reported, once it is newer than this extension: the
// folder this extension loads from may hold the new files (see update.js).
let reloadTarget = null;

async function maybeReload() {
  if (!reloadTarget) return;
  const self = await chrome.management?.getSelf?.().catch(() => null);
  const { reloadedFor, jobs = {} } = await chrome.storage.local.get(["reloadedFor", "jobs"]);
  const active = Object.values(jobs).filter((j) => ACTIVE.has(j.status)).length;
  const reload = shouldReload({
    target: reloadTarget,
    ownVersion: chrome.runtime.getManifest().version,
    installType: self?.installType,
    reloadedFor,
    active,
  });
  if (!reload) return;
  await chrome.storage.local.set({ reloadedFor: reloadTarget });
  console.info(`rdm: reloading to pick up extension ${reloadTarget}`);
  chrome.runtime.reload();
}

function patch(id, fields) {
  return updateJobs((jobs) => {
    if (jobs[id]) Object.assign(jobs[id], fields);
  });
}

async function settings() {
  const { capture, defaultLimit, openTui } = await chrome.storage.local.get(["capture", "defaultLimit", "openTui"]);
  return { capture: capture !== false, defaultLimit: defaultLimit || null, openTui: openTui === true };
}

/** A short message for the popup and setup page: { text, error, at }. */
function notice(text, error = false) {
  chrome.storage.session.set({ notice: { text, error, at: Date.now() } });
}

function updateBadge(jobs) {
  const n = Object.values(jobs).filter((j) => ACTIVE.has(j.status)).length;
  chrome.action.setBadgeText({ text: n ? String(n) : "" });
  chrome.action.setBadgeBackgroundColor({ color: "#2563eb" });
}

async function publishStatus() {
  await chrome.storage.session.set({
    host: { connected: !!hostInfo, info: hostInfo, error: lastError },
  });
}

// ---- native port ---------------------------------------------------------

function connect() {
  clearTimeout(retryTimer);
  if (port) return;
  try {
    port = chrome.runtime.connectNative(HOST);
  } catch (e) {
    onDisconnect(String(e));
    return;
  }
  port.onMessage.addListener(onHostMessage);
  port.onDisconnect.addListener(() => onDisconnect(chrome.runtime.lastError?.message));
  port.postMessage({ type: "ping" });
}

function onDisconnect(reason) {
  port = null;
  hostInfo = null;
  lastError = reason || "disconnected";
  publishStatus();
  // The host pauses everything when the pipe closes.
  updateJobs((jobs) => {
    for (const j of Object.values(jobs)) {
      if (ACTIVE.has(j.status)) j.status = "paused";
    }
  });
  retryTimer = setTimeout(connect, retryMs);
  retryMs = Math.min(retryMs * 2, 60000);
}

function send(msg) {
  if (!port) return false;
  port.postMessage(msg);
  return true;
}

function onHostMessage(m) {
  const id = m.id;
  switch (m.type) {
    case "pong":
      hostInfo = {
        version: m.version,
        downloadDir: m.downloadDir,
        folders: m.folders || [m.downloadDir],
        // An older host sends none; the popup then asks to reinstall.
        features: m.features || [],
      };
      lastError = null;
      retryMs = 2000;
      publishStatus();
      // The engine says again if there is still a newer one.
      chrome.storage.session.set({ update: null });
      reloadTarget = m.version;
      maybeReload();
      break;
    case "updated":
      // rdm installed a newer version. Reloading picks up the new
      // extension files and starts the new rdm-host.
      chrome.storage.session.set({ update: null });
      notice(`rdm ${m.version} is installed. The browser uses it from its next start.`);
      if (m.extension) {
        reloadTarget = m.version;
        maybeReload();
      }
      break;
    case "updateAvailable":
      // Shown in the popup until it is installed or the engine is newer.
      chrome.storage.session.set({ update: { version: m.version, installing: false } });
      break;
    case "folders":
      if (hostInfo) {
        hostInfo.downloadDir = m.downloadDir;
        hostInfo.folders = m.folders;
        publishStatus();
      }
      if (m.purpose === "pick" && m.chosen) {
        // The popup closed while the folder window was open; it preselects
        // this folder next time.
        chrome.storage.local.set({ sendDir: m.chosen });
      }
      if (m.chosen) {
        notice(m.purpose === "default" ? `Downloads now go to ${m.downloadDir}` : `Chosen: ${m.chosen}`);
      }
      break;
    case "tuiOpened":
      notice(m.alreadyOpen ? "rdm is already open in a terminal window." : "Opened rdm in a terminal window.");
      break;
    case "queued":
      patch(id, { status: "queued" });
      break;
    case "started":
      patch(id, {
        status: "downloading",
        fileName: m.fileName,
        total: m.total,
        downloaded: m.resumedFrom,
        rateLimit: m.rateLimit ?? null,
        error: null,
      });
      break;
    case "limit":
      patch(id, { rateLimit: m.rateLimit ?? null });
      break;
    case "progress":
      patch(id, {
        status: "downloading",
        downloaded: m.downloaded,
        total: m.total,
        speed: m.bytesPerSec,
        connections: m.connections,
      });
      break;
    case "paused":
      patch(id, { status: "paused", downloaded: m.downloaded, speed: 0, connections: 0 }).then(maybeReload);
      break;
    case "finished":
      patch(id, { status: "done", path: m.path, downloaded: m.bytes, total: m.bytes, speed: 0 }).then(maybeReload);
      break;
    case "failed":
      patch(id, { status: "failed", error: m.error, speed: 0, connections: 0 }).then(maybeReload);
      break;
    case "cancelled":
      updateJobs((jobs) => delete jobs[id]).then(maybeReload);
      break;
    case "error":
      console.warn("rdm host:", m.message, id ? `(${id})` : "");
      if (!id) {
        notice(m.message, true);
        // If that was the update failing, let the user try again.
        chrome.storage.session.get("update").then(({ update }) => {
          if (update?.installing) chrome.storage.session.set({ update: { ...update, installing: false } });
        });
      }
      if (id) {
        updateJobs((jobs) => {
          const j = jobs[id];
          if (!j || j.status !== "starting") return;
          if (m.message === "already running") j.status = "downloading";
          else Object.assign(j, { status: "failed", error: m.message });
        });
      }
      break;
  }
}

// ---- hand-off ------------------------------------------------------------

async function cookieHeader(url) {
  try {
    const list = await chrome.cookies.getAll({ url });
    return list.map((c) => `${c.name}=${c.value}`).join("; ");
  } catch {
    return "";
  }
}

function isWebUrl(u) {
  return typeof u === "string" && /^https?:\/\//i.test(u);
}

/**
 * Sends a download to the host and records it. Returns false if no host.
 * `rateLimit` is bytes per second; null is full speed, undefined is the
 * default speed from the popup. `dir` is a folder the user picked, or
 * null for the download folder. `fresh` marks a new download the user just
 * started (not a resume), which may open the rdm window.
 */
async function handOff({ id, url, fileName, referrer, rateLimit, dir, fresh = true }) {
  if (!port || !hostInfo || !isWebUrl(url)) return false;
  id = id || crypto.randomUUID();
  const s = await settings();
  if (rateLimit === undefined) rateLimit = s.defaultLimit;
  const msg = {
    type: "download",
    id,
    url,
    fileName: fileName || null,
    referrer: isWebUrl(referrer) ? referrer : null,
    cookies: (await cookieHeader(url)) || null,
    userAgent: navigator.userAgent,
    rateLimit: rateLimit || null,
    dir: dir || null,
  };
  await updateJobs((jobs) => {
    jobs[id] = Object.assign(jobs[id] || { downloaded: 0, total: null }, {
      id,
      url,
      referrer: msg.referrer,
      fileName: jobs[id]?.fileName || fileName || url.split(/[?#]/)[0].split("/").pop() || url,
      rateLimit: msg.rateLimit,
      dir: msg.dir,
      status: "starting",
      error: null,
      added: jobs[id]?.added || Date.now(),
    });
  });
  const ok = send(msg);
  // "Open rdm when a download starts": show it in the download manager.
  if (ok && fresh && s.openTui && hostInfo.features.includes("openTui")) send({ type: "openTui" });
  return ok;
}

function baseName(path) {
  return path ? path.split(/[\\/]/).pop() : "";
}

// Addresses requested with POST in the last minute. A download answering a
// submitted form can't be repeated by rdm (it would send GET, without the
// form's data), so those stay with the browser.
const posts = new RecentPosts();
chrome.webRequest?.onBeforeRequest.addListener(
  (details) => {
    if (details.method === "POST") posts.add(details.url);
  },
  { urls: ["http://*/*", "https://*/*"], types: ["main_frame", "sub_frame", "other"] },
);

chrome.downloads.onCreated.addListener(async (item) => {
  if (!(await settings()).capture) return;
  if (!port || !hostInfo) return; // no host: let the browser download it
  if (item.incognito || item.state !== "in_progress") return;
  const url = item.finalUrl || item.url;
  if (!isWebUrl(url)) return; // blob:, data:, file: stay with the browser
  if (bypass.delete(item.url) || bypass.delete(url)) return;
  if (posts.has(url)) {
    notice("That download came from a form, so the browser is handling it.");
    return;
  }
  try {
    await chrome.downloads.cancel(item.id);
    await chrome.downloads.erase({ id: item.id });
  } catch (e) {
    console.warn("rdm: could not take over download", e);
    return;
  }
  const ok = await handOff({
    url,
    fileName: baseName(item.filename),
    referrer: item.referrer,
  });
  if (!ok) {
    // Lost the host between the check and now: give it back to the browser.
    bypass.add(url);
    chrome.downloads.download({ url });
  }
});

// ---- context menu --------------------------------------------------------

// Right-click a link: Download with rdm ▸ (default speed) / Full speed / 5 MiB/s …
const MENU_CONTEXTS = ["link", "video", "audio", "image"];

async function buildMenu() {
  await chrome.contextMenus.removeAll();
  const { defaultLimit } = await settings();
  chrome.contextMenus.create({ id: "rdm", title: "Download with rdm", contexts: MENU_CONTEXTS });
  chrome.contextMenus.create({
    id: "rdm:default",
    parentId: "rdm",
    title: `Download (${speedLabel(defaultLimit)})`,
    contexts: MENU_CONTEXTS,
  });
  chrome.contextMenus.create({ id: "rdm:sep", parentId: "rdm", type: "separator", contexts: MENU_CONTEXTS });
  for (const p of PRESETS) {
    chrome.contextMenus.create({
      id: `rdm:${p.value ?? "full"}`,
      parentId: "rdm",
      title: p.value ? `Limit to ${p.label}` : "At full speed",
      contexts: MENU_CONTEXTS,
    });
  }
}

chrome.runtime.onInstalled.addListener((details) => {
  buildMenu();
  // First install: show what is needed to connect the engine.
  if (details.reason === "install") chrome.tabs.create({ url: "setup.html" });
});
chrome.runtime.onStartup.addListener(buildMenu);
chrome.storage.onChanged.addListener((changes, area) => {
  // The first entry names the default speed.
  if (area === "local" && changes.defaultLimit) buildMenu();
});

chrome.contextMenus.onClicked.addListener((info, tab) => {
  const id = String(info.menuItemId);
  if (!id.startsWith("rdm:")) return;
  const which = id.slice(4);
  const rateLimit = which === "default" ? undefined : which === "full" ? null : Number(which);
  handOff({
    url: info.linkUrl || info.srcUrl,
    referrer: info.pageUrl || tab?.url,
    rateLimit,
  });
});

// ---- popup commands ------------------------------------------------------

chrome.runtime.onMessage.addListener((msg, sender, reply) => {
  if (sender.id !== chrome.runtime.id) return;
  (async () => {
    const jobs = await getJobs();
    const j = msg.id ? jobs[msg.id] : null;
    switch (msg.cmd) {
      case "send": {
        // A link pasted into the popup, with the speed and folder chosen there.
        if (!isWebUrl(msg.url)) return reply({ ok: false, error: "The link must start with http:// or https://" });
        if (!port || !hostInfo) return reply({ ok: false, error: "The rdm engine isn't connected." });
        const ok = await handOff({ url: msg.url, rateLimit: msg.rateLimit ?? null, dir: msg.dir || null });
        return reply(ok ? { ok: true } : { ok: false, error: "Couldn't reach the rdm engine." });
      }
      case "setLimit": {
        if (!j) break;
        const rateLimit = msg.rateLimit ?? null;
        await patch(j.id, { rateLimit });
        if (!hostInfo?.features.includes("setLimit")) {
          return reply({ ok: false, error: "The rdm engine is outdated. Run install.cmd again." });
        }
        // Running, queued or paused in this host session: the host applies
        // it now. Otherwise the new speed is used when it is resumed.
        if (ACTIVE.has(j.status) || j.status === "paused") {
          send({ type: "setLimit", id: j.id, rateLimit });
        }
        break;
      }
      case "chooseFolder":
        // The system folder window opens in front of the browser. The popup
        // closes when it loses focus; the answer arrives as "folders".
        if (!send({ type: "chooseFolder", purpose: msg.purpose === "pick" ? "pick" : "default" })) {
          return reply({ ok: false, error: "The rdm engine isn't connected." });
        }
        break;
      case "setDefaultDir":
        send({ type: "setDefaultDir", dir: msg.dir });
        break;
      case "openTui":
        if (!send({ type: "openTui" })) return reply({ ok: false, error: "The rdm engine isn't connected." });
        break;
      case "installUpdate": {
        const { update } = await chrome.storage.session.get("update");
        if (!update || !send({ type: "installUpdate" })) {
          return reply({ ok: false, error: "The rdm engine isn't connected." });
        }
        await chrome.storage.session.set({ update: { ...update, installing: true } });
        break;
      }
      case "pause":
        if (j) send({ type: "pause", id: j.id });
        break;
      case "resume":
        // A full request works across host sessions and refreshes cookies.
        if (j) {
          await handOff({
            id: j.id,
            url: j.url,
            fileName: j.fileName,
            referrer: j.referrer,
            rateLimit: j.rateLimit ?? null,
            dir: j.dir || null,
            fresh: false,
          });
        }
        break;
      case "cancel":
        if (!j) break;
        // Finished, or failed before any file existed: nothing on disk to clean.
        if (j.status === "done" || (j.status === "failed" && !j.fileName)) {
          await updateJobs((all) => delete all[j.id]);
        } else if (!send({ type: "cancel", id: j.id, fileName: j.fileName || null })) {
          await updateJobs((all) => delete all[j.id]);
        }
        break;
      case "clear":
        await updateJobs((all) => {
          for (const [k, v] of Object.entries(all)) if (v.status === "done") delete all[k];
        });
        break;
      case "reconnect":
        retryMs = 2000;
        connect();
        break;
    }
    reply({ ok: true });
  })();
  return true;
});

connect();
getJobs().then(updateBadge);
