import { extractSupportedUrl } from "./url_match.js";

const statusBox = document.getElementById("status-box");
const statusText = document.getElementById("status-text");
const setupHelp = document.getElementById("setup-help");
const btnRetry = document.getElementById("btn-retry");
const videoBadge = document.getElementById("video-badge");
const videoHint = document.getElementById("video-hint");
const btnOpen = document.getElementById("btn-open");
const btnOpenNew = document.getElementById("btn-open-new");
const actionMsg = document.getElementById("action-msg");
const optAutoPause = document.getElementById("opt-autopause");

let activeTabId = -1;
let matchedInfo = null;
let nativeReady = false;

function updateButtons() {
  const canOpen = Boolean(matchedInfo) && nativeReady;
  btnOpen.disabled = !canOpen;
  btnOpenNew.disabled = !canOpen;
}

function showActionMsg(text, isError = false) {
  actionMsg.textContent = text;
  actionMsg.classList.toggle("err", isError);
  actionMsg.classList.remove("hidden");
}

async function checkConnection() {
  statusBox.className = "card status loading";
  statusText.textContent = "正在檢查簡易播放器連線…";
  setupHelp.classList.add("hidden");

  const resp = await chrome.runtime.sendMessage({ type: "ping" });
  if (resp && resp.ok) {
    nativeReady = true;
    statusBox.className = "card status ok";
    const ver = resp.version ? ` v${resp.version}` : "";
    statusText.textContent = `已連線至簡易播放器${ver}`;
    setupHelp.classList.add("hidden");
  } else {
    nativeReady = false;
    statusBox.className = "card status err";
    statusText.textContent = "無法連線至簡易播放器";
    setupHelp.classList.remove("hidden");
  }
  updateButtons();
}

async function detectActiveTab() {
  const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
  activeTabId = tab?.id ?? -1;
  const info = tab?.url ? extractSupportedUrl(tab.url) : null;
  matchedInfo = info;

  if (info) {
    videoBadge.textContent = info.kind === "playlist" ? `${info.site} 播放清單` : info.site;
    videoBadge.classList.remove("hidden");
    videoHint.textContent = tab.title || info.url;
  } else {
    videoBadge.classList.add("hidden");
    videoHint.textContent = "目前分頁不是支援的影片頁面(YouTube、Bilibili、Twitch、Niconico)。";
  }
  updateButtons();
}

async function triggerOpen(newWindow) {
  if (!matchedInfo) return;
  btnOpen.disabled = true;
  btnOpenNew.disabled = true;

  const resp = await chrome.runtime.sendMessage({
    type: "open-url",
    url: matchedInfo.url,
    newWindow,
    tabId: activeTabId,
    showToast: false
  });

  if (resp && resp.ok) {
    showActionMsg("已送出至簡易播放器！");
    setTimeout(() => window.close(), 650);
  } else {
    showActionMsg(resp?.error || "開啟失敗", true);
    updateButtons();
  }
}

async function init() {
  const stored = await chrome.storage.local.get({ autoPause: true });
  optAutoPause.checked = stored.autoPause !== false;
  optAutoPause.addEventListener("change", () => {
    chrome.storage.local.set({ autoPause: optAutoPause.checked });
  });

  btnRetry.addEventListener("click", checkConnection);
  btnOpen.addEventListener("click", () => triggerOpen(false));
  btnOpenNew.addEventListener("click", () => triggerOpen(true));

  await Promise.all([checkConnection(), detectActiveTab()]);
}

init();
