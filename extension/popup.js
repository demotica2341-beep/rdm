// Renders the job list from storage. Never uses innerHTML: file names and
// URLs come from web servers.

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

function command(cmd, id) {
  return chrome.runtime.sendMessage({ cmd, id });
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
  li.append(row);
  return li;
}

async function render() {
  const { jobs = {}, capture } = await chrome.storage.local.get(["jobs", "capture"]);
  const { host } = await chrome.storage.session.get("host");

  $("capture").checked = capture !== false;
  const status = $("status");
  const hint = $("hint");
  if (host?.connected) {
    status.textContent = `engine ${host.info.version} · saving to ${host.info.downloadDir}`;
    status.classList.remove("bad");
    hint.hidden = true;
  } else {
    status.textContent = "engine not connected";
    status.classList.add("bad");
    hint.hidden = false;
    hint.replaceChildren(
      "Downloads stay in the browser until the engine is installed. Run ",
      el("code", null, "rdm-host install"),
      " once, then ",
    );
    const retry = el("a", null, "retry");
    retry.href = "#";
    retry.addEventListener("click", (e) => {
      e.preventDefault();
      command("reconnect");
    });
    hint.append(retry, ".");
    if (host?.error) hint.append(el("div", "err", host.error));
  }

  const list = Object.values(jobs).sort((a, b) => (b.added || 0) - (a.added || 0));
  $("jobs").replaceChildren(...list.map(renderJob));
  $("empty").hidden = list.length > 0;
}

$("capture").addEventListener("change", (e) => {
  chrome.storage.local.set({ capture: e.target.checked });
});
$("clear").addEventListener("click", () => command("clear"));
chrome.storage.onChanged.addListener(render);
render();
