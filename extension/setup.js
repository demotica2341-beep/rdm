// The first-run page: shows whether the engine answers, and how to install it.

const $ = (id) => document.getElementById(id);
const DEFAULT_ID = "pknafknpfgklbjopbclhcoadpjdkpngi";

function check() {
  return chrome.runtime.sendMessage({ cmd: "reconnect" });
}

async function render() {
  const { host } = await chrome.storage.session.get("host");
  const ok = !!host?.connected;
  const state = $("state");
  state.classList.toggle("good", ok);
  state.classList.toggle("bad", !ok);
  if (ok) {
    $("state-title").textContent = `Connected to rdm ${host.info.version}`;
    $("state-detail").textContent = `Downloads are saved to ${host.info.downloadDir}`;
  } else {
    $("state-title").textContent = "The rdm engine isn't connected yet";
    $("state-detail").textContent = host?.error ? `Browser says: ${host.error}` : "Follow the steps below.";
  }
  $("steps").hidden = ok;
  $("done").hidden = !ok;
  if (ok) {
    $("folder").textContent = host.info.downloadDir;
    $("change-dir").disabled = !(host.info.features || []).includes("folders");
  }

  // The engine allows one extension ID. A copy loaded with another ID needs it added.
  // (Firefox has its own fixed ID, which the installer registers as well.)
  const id = chrome.runtime.id;
  const firefox = chrome.runtime.getURL("").startsWith("moz-extension:");
  $("other-id").hidden = ok || firefox || id === DEFAULT_ID;
  $("id-cmd").textContent = `rdm-host install --extension-id ${id}`;
}

for (const b of document.querySelectorAll("[data-copy]")) {
  b.addEventListener("click", async () => {
    await navigator.clipboard.writeText($(b.dataset.copy).textContent);
    const was = b.textContent;
    b.textContent = "Copied";
    setTimeout(() => (b.textContent = was), 1500);
  });
}

$("check").addEventListener("click", check);
$("change-dir").addEventListener("click", () => {
  $("folder-msg").textContent = "Choose a folder in the window that opened.";
  chrome.runtime.sendMessage({ cmd: "chooseFolder", purpose: "default" });
});
chrome.storage.onChanged.addListener((changes, area) => {
  if (area !== "session") return;
  if (changes.notice?.newValue) $("folder-msg").textContent = changes.notice.newValue.text;
  render();
});

// Keep trying while the page is open, so installing is all it takes.
setInterval(async () => {
  const { host } = await chrome.storage.session.get("host");
  if (!host?.connected) check();
}, 3000);

check();
render();
