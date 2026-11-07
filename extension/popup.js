// Renders the job list from storage. Never uses innerHTML: file names and
// URLs come from web servers.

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

function button(label, cmd, id) {
  const b = el("button", null, label);
  b.type = "button";
  b.addEventListener("click", () => command(cmd, id));
  return b;
}

const LABEL = {
  starting: "Starting",
  queued: "Queued",
  downloading: "Downloading",
  paused: "Paused",
  done: "Done",
  failed: "Failed",
};

/**
 * Wires a speed <select> and its "custom" text box. `apply(limit)` is called
 * with the chosen limit (bytes per second or null). Returns a function that
 * gives the current choice, or { error } for a bad custom value.
 */
function speedPicker(select, customBox, current, apply) {
  fillSpeedSelect(select, current);
  const read = () => {
    if (select.value !== "custom") return { value: selectValue(select) };
    return parseSpeed(customBox.value);
  };
  select.addEventListener("change", () => {
    customBox.hidden = select.value !== "custom";
    if (select.value === "custom") customBox.focus();
    else apply?.(selectValue(select));
  });
  customBox.addEventListener("keydown", (e) => {
    if (e.key !== "Enter" || !apply) return;
    e.preventDefault();
    const r = parseSpeed(customBox.value);
    customBox.setCustomValidity(r.error || "");
    customBox.reportValidity();
    if (!r.error) apply(r.value);
  });
  return read;
}

function renderJob(j) {
  const li = el("li");
  li.append(el("div", "name", j.fileName || j.url));
  li.title = j.url;

  const bar = el("progress");
  bar.max = 1;
  if (j.total) bar.value = Math.min(1, (j.downloaded || 0) / j.total);
  else if (j.status !== "downloading") bar.value = 0;
  // No value = indeterminate while downloading an unknown size.
  li.append(bar);

  const parts = [LABEL[j.status] || j.status];
  parts.push(`${bytes(j.downloaded || 0)} / ${bytes(j.total)}`);
  if (j.status === "downloading") {
    if (j.speed) parts.push(`${bytes(j.speed)}/s`);
    if (j.connections) parts.push(`${j.connections} conn`);
  }
  if (j.rateLimit && j.status !== "done") parts.push(`limit ${speedLabel(j.rateLimit)}`);
  li.append(el("div", "meta", parts.join(" · ")));
  if (j.status === "done" && j.path) li.append(el("div", "meta", j.path));
  if (j.error) li.append(el("div", "err", j.error));

  const row = el("div", "row");
  if (j.status === "downloading" || j.status === "queued" || j.status === "starting") {
    row.append(button("Pause", "pause", j.id));
  }
  if (j.status === "paused" || j.status === "failed") {
    row.append(button("Resume", "resume", j.id));
  }
  row.append(button(j.status === "done" ? "Remove" : "Cancel", "cancel", j.id));
  if (j.status !== "done") {
    // Change the speed of this download, even while it runs.
    const sel = el("select", "job-speed");
    sel.title = "Speed for this download";
    const custom = el("input", "job-custom");
    custom.type = "text";
    custom.placeholder = "750K";
    custom.hidden = true;
    speedPicker(sel, custom, j.rateLimit || null, (limit) => command("setLimit", j.id, { rateLimit: limit }));
    row.append(sel, custom);
  }
  li.append(row);
  return li;
}

// The popup re-renders on every storage change; don't rebuild the list while
// the user is choosing a speed in it.
function busyInList() {
  const a = document.activeElement;
  return a && $("jobs").contains(a) && (a.tagName === "SELECT" || a.tagName === "INPUT");
}

async function render() {
  const { jobs = {}, capture } = await chrome.storage.local.get(["jobs", "capture"]);
  const { host } = await chrome.storage.session.get("host");

  $("capture").checked = capture !== false;
  const status = $("status");
  const hint = $("hint");
  const connected = !!host?.connected;
  $("go").disabled = !connected;
  if (connected) {
    status.textContent = `engine ${host.info.version} · saving to ${host.info.downloadDir}`;
    status.classList.remove("bad");
    hint.hidden = true;
  } else {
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

  if (busyInList()) return;
  const list = Object.values(jobs).sort((a, b) => (b.added || 0) - (a.added || 0));
  $("jobs").replaceChildren(...list.map(renderJob));
  $("empty").hidden = list.length > 0;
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
    showSendMessage("");
    const r = await command("send", null, { url, rateLimit: speed.value });
    if (r?.ok) {
      $("url").value = "";
      showSendMessage(`Sent at ${speedLabel(speed.value).toLowerCase()}.`, true);
      setTimeout(() => showSendMessage(""), 2500);
    } else {
      showSendMessage(r?.error || "Couldn't send it.");
    }
  });

  speedPicker($("default-speed"), $("default-custom"), defaultLimit, (limit) => {
    chrome.storage.local.set({ defaultLimit: limit });
    // New sends start at the default too.
    fillSpeedSelect($("speed"), limit);
    $("custom").hidden = true;
  });

  // Ready for Ctrl-V as soon as the popup opens.
  $("url").focus();

  $("capture").addEventListener("change", (e) => {
    chrome.storage.local.set({ capture: e.target.checked });
  });
  $("clear").addEventListener("click", () => command("clear"));
  chrome.storage.onChanged.addListener(render);
  render();
}

setUp();
