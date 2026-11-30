import { LINK_URL_PATTERNS, PAGE_URL_PATTERNS, extractSupportedUrl } from "./url_match.js";

const NATIVE_HOST = "com.simpleplayer.bridge";
const MENU_LINK_ID = "sp-open-link";
const MENU_PAGE_ID = "sp-open-page";

// 記錄 content script 在右鍵當下偵測到的影片卡片網址 (對應 hover 預覽等非標準 <a> 情況)
const lastCardByTab = new Map();

function setupContextMenus() {
  chrome.contextMenus.removeAll(() => {
    chrome.contextMenus.create({
      id: MENU_LINK_ID,
      title: "在簡易播放器中開啟",
      contexts: ["link"],
      targetUrlPatterns: LINK_URL_PATTERNS
    });

    chrome.contextMenus.create({
      id: MENU_PAGE_ID,
      title: "在簡易播放器中開啟",
      contexts: ["page", "video"],
      documentUrlPatterns: PAGE_URL_PATTERNS
    });
  });
}

chrome.runtime.onInstalled.addListener(setupContextMenus);
chrome.runtime.onStartup.addListener(setupContextMenus);

chrome.tabs.onRemoved.addListener((tabId) => {
  lastCardByTab.delete(tabId);
});

async function getSettings() {
  const res = await chrome.storage.local.get({ autoPause: true });
  return { autoPause: res.autoPause !== false };
}

function flashBadge(text, color, durationMs) {
  chrome.action.setBadgeText({ text });
  chrome.action.setBadgeBackgroundColor({ color });
  setTimeout(() => {
    chrome.action.setBadgeText({ text: "" });
  }, durationMs);
}

function notifyTabToast(tabId, text, isError = false) {
  if (typeof tabId !== "number" || tabId < 0) return;
  chrome.tabs.sendMessage(tabId, { type: "toast", text, isError }).catch(() => {});
}

function pauseTabVideo(tabId) {
  if (typeof tabId !== "number" || tabId < 0) return;
  chrome.tabs.sendMessage(tabId, { type: "pause-video" }).catch(() => {});
}

function sendNative(payload) {
  return new Promise((resolve) => {
    chrome.runtime.sendNativeMessage(NATIVE_HOST, payload, (response) => {
      const err = chrome.runtime.lastError;
      if (err) {
        resolve({ ok: false, error: err.message || "無法連線至簡易播放器", nativeMissing: true });
        return;
      }
      resolve(response || { ok: false, error: "未收到播放器回應" });
    });
  });
}

async function openUrlInSimplePlayer(rawUrl, { newWindow = false, tabId = -1, showSuccessToast = false } = {}) {
  const matched = extractSupportedUrl(rawUrl);
  if (!matched) {
    const msg = "這不是支援的影片網址(YouTube、Bilibili、Twitch、Niconico)";
    notifyTabToast(tabId, msg, true);
    return { ok: false, error: msg };
  }

  const { autoPause } = await getSettings();
  const resp = await sendNative({
    action: "open",
    url: matched.url,
    new_window: Boolean(newWindow)
  });

  if (resp.ok) {
    if (autoPause) {
      pauseTabVideo(tabId);
    }
    flashBadge("✓", "#22c55e", 1500);
    if (showSuccessToast) {
      notifyTabToast(tabId, "已在簡易播放器中開啟", false);
    }
    return { ok: true, mode: resp.mode, url: matched.url };
  }

  flashBadge("!", "#ef4444", 5000);
  const friendly = resp.nativeMissing
    ? "尚未連結簡易播放器：請在簡易播放器「設定 → 進階」啟用瀏覽器擴充功能連結"
    : resp.error || "開啟失敗";
  notifyTabToast(tabId, friendly, true);
  return { ok: false, error: friendly, nativeMissing: Boolean(resp.nativeMissing) };
}

chrome.contextMenus.onClicked.addListener(async (info, tab) => {
  const tabId = tab?.id ?? -1;
  let candidate = null;

  if (info.menuItemId === MENU_LINK_ID && info.linkUrl) {
    candidate = info.linkUrl;
  } else if (info.menuItemId === MENU_PAGE_ID) {
    const card = lastCardByTab.get(tabId);
    if (card && Date.now() - card.at < 5000) {
      candidate = card.url;
    } else {
      candidate = info.pageUrl || tab?.url || null;
    }
  }

  if (candidate) {
    await openUrlInSimplePlayer(candidate, { tabId, showSuccessToast: true });
  }
});

chrome.runtime.onMessage.addListener((msg, sender, sendResponse) => {
  if (!msg || typeof msg !== "object") return false;

  if (msg.type === "context-card-url") {
    const tabId = sender.tab?.id;
    if (typeof tabId === "number") {
      if (msg.url) {
        lastCardByTab.set(tabId, { url: msg.url, at: Date.now() });
      } else {
        lastCardByTab.delete(tabId);
      }
    }
    return false;
  }

  if (msg.type === "open-url") {
    const tabId = typeof msg.tabId === "number" ? msg.tabId : sender.tab?.id ?? -1;
    openUrlInSimplePlayer(msg.url, {
      newWindow: Boolean(msg.newWindow),
      tabId,
      showSuccessToast: Boolean(msg.showToast)
    }).then(sendResponse);
    return true;
  }

  if (msg.type === "ping") {
    sendNative({ action: "ping" }).then(sendResponse);
    return true;
  }

  return false;
});
