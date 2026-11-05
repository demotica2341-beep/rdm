// idm extension service worker.
//
// Keeps one Native Messaging port open to `idm-host`. An open port also keeps
// this service worker alive (Chrome 105+), so progress keeps flowing.
//
// Job list lives in chrome.storage.local so the popup can render it and it
// survives restarts. The host owns the real state; this is a mirror.

const HOST = "com.idm.host";
const ACTIVE = new Set(["queued", "downloading", "starting"]);

let port = null;
let hostInfo = null; // { version, downloadDir } once the host answered ping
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
  }).catch((e) => console.error("idm: storage", e));
  return chain;
}

function patch(id, fields) {
  return updateJobs((jobs) => {
    if (jobs[id]) Object.assign(jobs[id], fields);
  });
}

async function settings() {
  const { capture } = await chrome.storage.local.get("capture");
  return { capture: capture !== false };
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
      hostInfo = { version: m.version, downloadDir: m.downloadDir };
      lastError = null;
      retryMs = 2000;
      publishStatus();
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
        error: null,
      });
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
      patch(id, { status: "paused", downloaded: m.downloaded, speed: 0, connections: 0 });
      break;
    case "finished":
      patch(id, { status: "done", path: m.path, downloaded: m.bytes, total: m.bytes, speed: 0 });
      break;
    case "failed":
      patch(id, { status: "failed", error: m.error, speed: 0, connections: 0 });
      break;
    case "cancelled":
      updateJobs((jobs) => delete jobs[id]);
      break;
    case "error":
      console.warn("idm host:", m.message, id ? `(${id})` : "");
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

/** Sends a download to the host and records it. Returns false if no host. */
async function handOff({ id, url, fileName, referrer }) {
  if (!port || !hostInfo || !isWebUrl(url)) return false;
  id = id || crypto.randomUUID();
  const msg = {
    type: "download",
    id,
    url,
    fileName: fileName || null,
    referrer: isWebUrl(referrer) ? referrer : null,
    cookies: (await cookieHeader(url)) || null,
    userAgent: navigator.userAgent,
  };
  await updateJobs((jobs) => {
    jobs[id] = Object.assign(jobs[id] || { downloaded: 0, total: null }, {
      id,
      url,
      referrer: msg.referrer,
      fileName: jobs[id]?.fileName || fileName || url.split(/[?#]/)[0].split("/").pop() || url,
      status: "starting",
      error: null,
      added: jobs[id]?.added || Date.now(),
    });
  });
  return send(msg);
}

function baseName(path) {
  return path ? path.split(/[\\/]/).pop() : "";
}

chrome.downloads.onCreated.addListener(async (item) => {
  if (!(await settings()).capture) return;
  if (!port || !hostInfo) return; // no host: let the browser download it
  if (item.incognito || item.state !== "in_progress") return;
  const url = item.finalUrl || item.url;
  if (!isWebUrl(url)) return; // blob:, data:, file: stay with the browser
  if (bypass.delete(item.url) || bypass.delete(url)) return;
  try {
    await chrome.downloads.cancel(item.id);
    await chrome.downloads.erase({ id: item.id });
  } catch (e) {
    console.warn("idm: could not take over download", e);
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

chrome.runtime.onInstalled.addListener(() => {
  chrome.contextMenus.create({
    id: "idm-download",
    title: "Download with idm",
    contexts: ["link", "video", "audio", "image"],
  });
});

chrome.contextMenus.onClicked.addListener((info, tab) => {
  if (info.menuItemId !== "idm-download") return;
  handOff({
    url: info.linkUrl || info.srcUrl,
    referrer: info.pageUrl || tab?.url,
  });
});

// ---- popup commands ------------------------------------------------------

chrome.runtime.onMessage.addListener((msg, sender, reply) => {
  if (sender.id !== chrome.runtime.id) return;
  (async () => {
    const jobs = await getJobs();
    const j = msg.id ? jobs[msg.id] : null;
    switch (msg.cmd) {
      case "pause":
        if (j) send({ type: "pause", id: j.id });
        break;
      case "resume":
        // A full request works across host sessions and refreshes cookies.
        if (j) await handOff({ id: j.id, url: j.url, fileName: j.fileName, referrer: j.referrer });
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
