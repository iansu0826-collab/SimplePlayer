import { LINK_URL_PATTERNS, PAGE_URL_PATTERNS, extractSupportedUrl } from "./url_match.js";

const NATIVE_HOST = "com.simpleplayer.bridge";
const MENU_LINK_ID = "sp-open-link";
const MENU_PAGE_ID = "sp-open-page";

// 記錄 content script 在右鍵當下偵測到的影片卡片網址 (對應 hover 預覽等非標準 <a> 情況)
const lastCardByTab = new Map();
// 記錄同一網址最近一次預解析時間(10 秒內不重複送)與最近一次 Bilibili __playinfo__
const MAX_CACHE = 64;
const lastPrefetchAt = new Map();
const lastBiliPlayinfo = new Map();
const biliInFlight = new Map();

function setCapped(map, key, val) {
  if (map.has(key)) map.delete(key);
  map.set(key, val);
  if (map.size > MAX_CACHE) map.delete(map.keys().next().value);
}

function parseBiliPlayinfoFromHtml(html) {
  const marker = "window.__playinfo__=";
  const idx = html.indexOf(marker);
  if (idx < 0) return null;
  const rest = html.slice(idx + marker.length);
  const end = rest.indexOf("</script>");
  if (end < 0) return null;
  let parsed;
  try {
    parsed = JSON.parse(rest.slice(0, end));
  } catch {
    return null;
  }
  const dash = parsed?.data?.dash;
  if (!dash || !Array.isArray(dash.video) || !Array.isArray(dash.audio)) return null;
  const pick = (arr) =>
    arr
      .slice(0, 16)
      .map((it) => ({
        url: it.baseUrl || it.base_url || (Array.isArray(it.backupUrl) ? it.backupUrl[0] : "") || "",
        codecs: typeof it.codecs === "string" ? it.codecs : "",
        width: Number(it.width) || 0,
        height: Number(it.height) || 0,
        bandwidth: Number(it.bandwidth) || 0
      }))
      .filter((it) => it.url.startsWith("https://"));
  const video = pick(dash.video);
  const audio = pick(dash.audio);
  if (!video.length || !audio.length) return null;
  const tm = html.match(/<title[^>]*>([\s\S]*?)<\/title>/i);
  const title = tm ? tm[1].replace(/_哔哩哔哩_bilibili$|_嗶哩哔哩_bilibili$/, "").trim() : "";
  return { title, duration: Number(dash.duration) || 0, video, audio };
}

function fetchBiliPlayinfoForUrl(matchedUrl) {
  let u;
  try {
    u = new URL(matchedUrl);
  } catch {
    return Promise.resolve(null);
  }
  const m = u.pathname.match(/^\/video\/(BV[A-Za-z0-9]{10})/i);
  if (!m) return Promise.resolve(null);
  const cached = lastBiliPlayinfo.get(matchedUrl);
  if (cached && Date.now() - cached.at < 20000) return Promise.resolve(cached.data);
  if (biliInFlight.has(matchedUrl)) return biliInFlight.get(matchedUrl);
  const p = u.searchParams.get("p");
  const fetchUrl =
    p && /^\d+$/.test(p) && Number(p) > 1
      ? `https://www.bilibili.com/video/${m[1]}/?p=${p}`
      : `https://www.bilibili.com/video/${m[1]}/`;
  const req = (async () => {
    try {
      const resp = await fetch(fetchUrl, { credentials: "include" });
      if (!resp.ok) return null;
      const html = await resp.text();
      const data = parseBiliPlayinfoFromHtml(html);
      if (data) setCapped(lastBiliPlayinfo, matchedUrl, { data, at: Date.now() });
      return data;
    } catch {
      return null;
    } finally {
      biliInFlight.delete(matchedUrl);
    }
  })();
  biliInFlight.set(matchedUrl, req);
  return req;
}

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

async function openUrlInSimplePlayer(rawUrl, { newWindow = false, tabId = -1, showSuccessToast = false, biliPlayinfo = null } = {}) {
  const matched = extractSupportedUrl(rawUrl);
  if (!matched) {
    const msg = "這不是支援的影片網址(YouTube、Bilibili、Twitch、Niconico)";
    notifyTabToast(tabId, msg, true);
    return { ok: false, error: msg };
  }

  const cachedPi = lastBiliPlayinfo.get(matched.url);
  let pi = biliPlayinfo || (cachedPi && Date.now() - cachedPi.at < 20000 ? cachedPi.data : null);
  if (!pi && matched.site === "Bilibili" && /\/video\/BV[A-Za-z0-9]{10}/i.test(matched.url)) {
    // 跨頁(搜尋/空間/外部網站)或快速點擊時，由 background 帶瀏覽器已登入 Cookie 承接或抓取 __playinfo__
    pi = await Promise.race([
      fetchBiliPlayinfoForUrl(matched.url),
      new Promise((r) => setTimeout(() => r(null), 1200))
    ]);
  }
  const { autoPause } = await getSettings();
  const payload = {
    action: "open",
    url: matched.url,
    new_window: Boolean(newWindow)
  };
  if (pi) payload.bili_playinfo = pi;
  const resp = await sendNative(payload);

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

function isBilibiliSender(sender) {
  const tabUrl = sender?.tab?.url;
  if (!tabUrl) return false;
  try {
    const host = new URL(tabUrl).hostname.toLowerCase();
    return host === "bilibili.com" || host.endsWith(".bilibili.com") || host === "b23.tv";
  } catch {
    return false;
  }
}

  if (msg.type === "prefetch-url") {
    const matched = extractSupportedUrl(msg.url);
    if (!matched) return false;
    const biliPi = msg.biliPlayinfo && isBilibiliSender(sender) ? msg.biliPlayinfo : null;
    const now = Date.now();
    const hadPi = lastBiliPlayinfo.has(matched.url) && now - lastBiliPlayinfo.get(matched.url).at < 10000;
    if (biliPi) {
      setCapped(lastBiliPlayinfo, matched.url, { data: biliPi, at: now });
    }
    const prev = lastPrefetchAt.get(matched.url) || 0;
    if (now - prev < 10000 && (!biliPi || hadPi)) return false;
    setCapped(lastPrefetchAt, matched.url, now);
    if (!biliPi && matched.site === "Bilibili" && /\/video\/BV[A-Za-z0-9]{10}/i.test(matched.url)) {
      // 跨任意分頁背景預取已登入 __playinfo__，完成後再交給播放器
      fetchBiliPlayinfoForUrl(matched.url).then((pi) => {
        const payload = { action: "prefetch", url: matched.url };
        if (pi) payload.bili_playinfo = pi;
        sendNative(payload);
      });
      return false;
    }
    const payload = { action: "prefetch", url: matched.url };
    if (biliPi) payload.bili_playinfo = biliPi;
    sendNative(payload);
    return false;
  }

  if (msg.type === "open-url") {
    const tabId = typeof msg.tabId === "number" ? msg.tabId : sender.tab?.id ?? -1;
    const biliPi = msg.biliPlayinfo && isBilibiliSender(sender) ? msg.biliPlayinfo : null;
    openUrlInSimplePlayer(msg.url, {
      newWindow: Boolean(msg.newWindow),
      tabId,
      showSuccessToast: Boolean(msg.showToast),
      biliPlayinfo: biliPi
    }).then(sendResponse);
    return true;
  }

  if (msg.type === "ping") {
    sendNative({ action: "ping" }).then(sendResponse);
    return true;
  }

  return false;
});
