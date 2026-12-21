// The toolbar popup. Never uses innerHTML: file names and URLs come from web
// servers.
//
// Rows are built once per download and then updated in place. Rebuilding the
// list on every progress tick (several times a second) would close a speed
// list the moment it opened.

import { fillSpeedSelect, parseSpeed, selectValue, speedLabel } from "./speeds.js";

const $ = (id) => document.getElementById(id);

function bytes(n) {
  if (n == null) return "?";
  const units = ["B", "KiB", "MiB", "GiB", "TiB"];
  let i = 0;
  while (n >= 1024 && i < units.length - 1) {
    n /= 1024;
    i++;
  }
  return `${n.toFixed(i ? 1 : 0)} ${units[i]}`;
}

function el(tag, cls, text) {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text != null) e.textContent = text;
  return e;
}

function command(cmd, id, extra = {}) {
  return chrome.runtime.sendMessage({ cmd, id, ...extra });
}

const LABEL = {
  starting: "Starting",
  queued: "Queued",
  downloading: "Downloading",
  paused: "Paused",
  done: "Done",
  failed: "Failed",
};

let host = null; // the host status from the background worker

function features() {
  return host?.info?.features || [];
}

/** Shows a short message under the header for a few seconds. */
let noticeTimer = null;
function showNotice(text, error = false) {
  const n = $("notice");
  n.textContent = text;
  n.className = error ? "notice err" : "notice";
  n.hidden = !text;
  clearTimeout(noticeTimer);
  if (text) noticeTimer = setTimeout(() => (n.hidden = true), 5000);
}

/**
 * Wires a speed <select> and its "custom" text box. `apply(limit)` is called
 * with the chosen limit (bytes per second or null), or not at all when
 * `apply` is null. Returns a function that gives the current choice, or
 * { error } for a bad custom value.
 */
function speedPicker(select, customBox, current, apply) {
  fillSpeedSelect(select, current);
  const read = () => {
    if (select.value !== "custom") return { value: selectValue(select) };
    return parseSpeed(customBox.value);
  };
  select.addEventListener("change", () => {
    customBox.hidden = select.value !== "custom";
    if (select.value === "custom") {
      customBox.focus();
    } else if (apply) {
      apply(selectValue(select));
      select.blur();
    }
  });
  customBox.addEventListener("keydown", (e) => {
    if (e.key !== "Enter" || !apply) return;
    e.preventDefault();
    const r = parseSpeed(customBox.value);
    customBox.setCustomValidity(r.error || "");
    customBox.reportValidity();
    if (r.error) return;
    apply(r.value);
    customBox.hidden = true;
    customBox.blur();
  });
  return read;
}

// ---- download rows -------------------------------------------------------

const rows = new Map(); // id -> { li, parts, status }

function setSpeed(id, limit) {
  command("setLimit", id, { rateLimit: limit }).then((r) => {
    if (r && r.ok === false) showNotice(r.error, true);
    else showNotice(`Speed: ${speedLabel(limit).toLowerCase()}`);
  });
}

function buildRow(j) {
  const li = el("li");
  const parts = {
    name: el("div", "name"),
    bar: el("progress"),
    meta: el("div", "meta"),
    path: el("div", "meta path"),
    err: el("div", "err"),
    buttons: el("span", "buttons"),
    speed: el("select", "job-speed"),
    custom: el("input", "job-custom"),
  };
  parts.bar.max = 1;
  parts.speed.title = "Speed for this download. Takes effect at once, even while it downloads.";
  parts.custom.type = "text";
  parts.custom.placeholder = "750K";
  parts.custom.hidden = true;
  speedPicker(parts.speed, parts.custom, j.rateLimit || null, (limit) => setSpeed(j.id, limit));
  const row = el("div", "row");
  row.append(parts.buttons, parts.speed, parts.custom);
  li.append(parts.name, parts.bar, parts.meta, parts.path, parts.err, row);
  return { li, parts, status: null, limit: j.rateLimit || null };
}

function button(label, cmd, id) {
  const b = el("button", null, label);
  b.type = "button";
  b.addEventListener("click", () => command(cmd, id));
  return b;
}

function updateRow(r, j) {
  const p = r.parts;
  p.name.textContent = j.fileName || j.url;
  r.li.title = j.url;

  if (j.total) p.bar.value = Math.min(1, (j.downloaded || 0) / j.total);
  else if (j.status !== "downloading") p.bar.value = 0;
  else p.bar.removeAttribute("value"); // indeterminate: unknown size

  const meta = [LABEL[j.status] || j.status, `${bytes(j.downloaded || 0)} / ${bytes(j.total)}`];
  if (j.status === "downloading") {
    if (j.speed) meta.push(`${bytes(j.speed)}/s`);
    if (j.connections) meta.push(`${j.connections} conn`);
  }
  if (j.rateLimit && j.status !== "done") meta.push(`limit ${speedLabel(j.rateLimit)}`);
  p.meta.textContent = meta.join(" · ");

  const where = j.status === "done" ? j.path : j.dir;
  p.path.textContent = where || "";
  p.path.hidden = !where;
  p.err.textContent = j.error || "";
  p.err.hidden = !j.error;

  // Buttons depend only on the status: rebuild them when it changes.
  if (r.status !== j.status) {
    r.status = j.status;
    const b = [];
    if (j.status === "downloading" || j.status === "queued" || j.status === "starting") {
      b.push(button("Pause", "pause", j.id));
    }
    if (j.status === "paused" || j.status === "failed") b.push(button("Resume", "resume", j.id));
    b.push(button(j.status === "done" ? "Remove" : "Cancel", "cancel", j.id));
    p.buttons.replaceChildren(...b);
    p.speed.hidden = j.status === "done";
  }

  // Follow the limit the host reports, unless the user is choosing one.
  const limit = j.rateLimit || null;
  const choosing = document.activeElement === p.speed || document.activeElement === p.custom;
  if (limit !== r.limit && !choosing) {
    r.limit = limit;
    fillSpeedSelect(p.speed, limit);
  }
}

function renderJobs(jobs) {
  const list = Object.values(jobs).sort((a, b) => (b.added || 0) - (a.added || 0));
  const ul = $("jobs");
  const keep = new Set(list.map((j) => j.id));
  for (const [id, r] of rows) {
    if (!keep.has(id)) {
      r.li.remove();
      rows.delete(id);
    }
  }
  list.forEach((j, i) => {
    let r = rows.get(j.id);
    if (!r) {
      r = buildRow(j);
      rows.set(j.id, r);
    }
    updateRow(r, j);
    // Keep the order without moving rows that are already in place, so a
    // focused speed list stays open.
    if (ul.children[i] !== r.li) ul.insertBefore(r.li, ul.children[i] || null);
  });
  $("empty").hidden = list.length > 0;
}

// ---- folders -------------------------------------------------------------

const CHOOSE = "__choose__";

/** Fills the "Save to" list: the download folder first, then picked ones. */
function renderFolders(preferred) {
  const sel = $("send-dir");
  if (document.activeElement === sel) return;
  const folders = host?.info?.folders || [];
  const def = host?.info?.downloadDir;
  const opts = folders.map((f) => {
    const o = el("option", null, f === def ? `${f} (download folder)` : f);
    o.value = f;
    return o;
  });
  const choose = el("option", null, "Choose another folder…");
  choose.value = CHOOSE;
  opts.push(choose);
  const keep = sel.value && sel.value !== CHOOSE ? sel.value : preferred;
  sel.replaceChildren(...opts);
  sel.value = folders.includes(keep) ? keep : def || "";
  sel.disabled = !features().includes("folders");
  $("dir").textContent = def || "";
  $("change-dir").disabled = !features().includes("folders");
}

// ---- status --------------------------------------------------------------

function renderStatus() {
  const status = $("status");
  const hint = $("hint");
  const connected = !!host?.connected;
  $("go").disabled = !connected;
  $("open-rdm").disabled = !connected || !features().includes("openTui");
  if (connected) {
    status.textContent = `engine ${host.info.version}`;
    status.title = `Saving to ${host.info.downloadDir}`;
    status.classList.remove("bad");
    // An engine from before speed changes and folders: say how to update.
    if (!features().includes("setLimit") || !features().includes("folders")) {
      hint.hidden = false;
      hint.replaceChildren(
        "The rdm engine is outdated, so speed changes and folders won't work. Run ",
        el("code", null, "install.cmd"),
        " again, then reload this extension.",
      );
    } else {
      hint.hidden = true;
    }
    return;
  }
  status.textContent = "engine not connected";
  status.classList.add("bad");
  hint.hidden = false;
  const setup = el("a", null, "Open setup");
  setup.href = "setup.html";
  setup.target = "_blank";
  const retry = el("a", null, "retry");
  retry.href = "#";
  retry.addEventListener("click", (e) => {
    e.preventDefault();
    command("reconnect");
  });
  hint.replaceChildren("Downloads stay in the browser until the rdm engine is installed. ", setup, " · ", retry);
  if (host?.error) hint.append(el("div", "err", host.error));
}

/** "rdm 0.4.0 is available" with an Install button. */
function renderUpdate(update) {
  $("update").hidden = !update || !host?.connected;
  if (!update) return;
  $("update-text").textContent = update.installing
    ? `Installing rdm ${update.version}…`
    : `rdm ${update.version} is available`;
  $("install-update").disabled = update.installing;
}

async function render() {
  const { jobs = {}, capture, openTui, sendDir } = await chrome.storage.local.get([
    "jobs",
    "capture",
    "openTui",
    "sendDir",
  ]);
  const session = await chrome.storage.session.get(["host", "update"]);
  host = session.host;
  $("capture").checked = capture !== false;
  $("open-tui").checked = openTui === true;
  renderStatus();
  renderUpdate(session.update);
  renderFolders(sendDir);
  renderJobs(jobs);
}

// ---- send a link ---------------------------------------------------------

function showSendMessage(text, ok = false) {
  const m = $("send-msg");
  m.textContent = text;
  m.className = ok ? "ok" : "err";
  m.hidden = !text;
}

async function setUp() {
  const { defaultLimit = null } = await chrome.storage.local.get("defaultLimit");

  const readSpeed = speedPicker($("speed"), $("custom"), defaultLimit, null);
  $("send").addEventListener("submit", async (e) => {
    e.preventDefault();
    const url = $("url").value.trim();
    const speed = readSpeed();
    if (speed.error) return showSendMessage(speed.error);
    const dir = $("send-dir").value;
    showSendMessage("");
    const r = await command("send", null, {
      url,
      rateLimit: speed.value,
      dir: dir && dir !== host?.info?.downloadDir ? dir : null,
    });
    if (r?.ok) {
      $("url").value = "";
      showSendMessage(`Sent at ${speedLabel(speed.value).toLowerCase()}.`, true);
      setTimeout(() => showSendMessage(""), 2500);
    } else {
      showSendMessage(r?.error || "Couldn't send it.");
    }
  });

  $("send-dir").addEventListener("change", (e) => {
    if (e.target.value !== CHOOSE) {
      chrome.storage.local.set({ sendDir: e.target.value });
      e.target.blur();
      return;
    }
    // The folder window takes focus, which closes this popup. The choice is
    // remembered and preselected next time.
    showSendMessage("Choose a folder in the window that opened. Then open rdm again.", true);
    command("chooseFolder", null, { purpose: "pick" });
  });
  $("change-dir").addEventListener("click", () => {
    showNotice("Choose a folder in the window that opened.");
    command("chooseFolder", null, { purpose: "default" });
  });

  speedPicker($("default-speed"), $("default-custom"), defaultLimit, (limit) => {
    chrome.storage.local.set({ defaultLimit: limit });
    // New sends start at the default too.
    fillSpeedSelect($("speed"), limit);
    $("custom").hidden = true;
  });

  $("capture").addEventListener("change", (e) => chrome.storage.local.set({ capture: e.target.checked }));
  $("open-tui").addEventListener("change", (e) => chrome.storage.local.set({ openTui: e.target.checked }));
  $("open-rdm").addEventListener("click", () => command("openTui"));
  $("install-update").addEventListener("click", async () => {
    const r = await command("installUpdate");
    if (r && r.ok === false) showNotice(r.error, true);
  });
  $("clear").addEventListener("click", () => command("clear"));

  // Ready for Ctrl-V as soon as the popup opens.
  $("url").focus();

  chrome.storage.onChanged.addListener((changes, area) => {
    if (area === "session" && changes.notice?.newValue) {
      const n = changes.notice.newValue;
      showNotice(n.text, n.error);
    }
    render();
  });
  render();
}

setUp();
