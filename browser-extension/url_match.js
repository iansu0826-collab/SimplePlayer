// 支援網站(YouTube、Bilibili、Twitch、Niconico)的影片網址比對與清理工具
// 加網站時也要同步播放器的 src/sites.rs(Native Messaging 白名單)

export const LINK_URL_PATTERNS = [
  "*://*.youtube.com/watch*",
  "*://*.youtube.com/shorts/*",
  "*://*.youtube.com/live/*",
  "*://*.youtube.com/playlist*",
  "*://*.youtube.com/embed/*",
  "*://*.youtube.com/v/*",
  "*://youtu.be/*",
  "*://*.youtube-nocookie.com/embed/*",
  "*://*.bilibili.com/video/*",
  "*://*.bilibili.com/bangumi/play/*",
  "*://*.bilibili.com/list/*",
  "*://b23.tv/*",
  "*://live.bilibili.com/*",
  "*://*.twitch.tv/*",
  "*://twitch.tv/*",
  "*://*.nicovideo.jp/watch/*",
  "*://nico.ms/*"
];

export const PAGE_URL_PATTERNS = [
  "*://*.youtube.com/watch*",
  "*://*.youtube.com/shorts/*",
  "*://*.youtube.com/live/*",
  "*://*.youtube.com/playlist*",
  "*://*.youtube.com/embed/*",
  "*://*.bilibili.com/video/*",
  "*://*.bilibili.com/bangumi/play/*",
  "*://*.bilibili.com/list/*",
  "*://live.bilibili.com/*",
  "*://*.twitch.tv/*",
  "*://twitch.tv/*",
  "*://*.nicovideo.jp/watch/*"
];

const YT_HOSTS = new Set([
  "youtube.com",
  "www.youtube.com",
  "m.youtube.com",
  "music.youtube.com",
  "youtube-nocookie.com",
  "www.youtube-nocookie.com"
]);

const BILI_HOSTS = new Set([
  "bilibili.com",
  "www.bilibili.com",
  "m.bilibili.com"
]);

const TWITCH_HOSTS = new Set(["twitch.tv", "www.twitch.tv", "m.twitch.tv"]);
// twitch.tv/<第一層> 不是頻道名稱的路徑
const TWITCH_RESERVED = new Set([
  "videos", "directory", "settings", "search", "downloads", "jobs", "turbo", "p", "subscriptions", "inventory", "wallet", "friends",
  "messages", "payments", "prime", "store", "drops", "login", "signup", "u", "moderator", "popout", "embed"
]);
const TWITCH_CHANNEL_RE = /^[A-Za-z0-9_]{3,25}$/;
const TWITCH_VOD_RE = /^\d{1,12}$/;
const TWITCH_CLIP_RE = /^[A-Za-z0-9_-]{1,100}$/;
const NICO_HOSTS = new Set(["nicovideo.jp", "www.nicovideo.jp", "sp.nicovideo.jp"]);
const NICO_ID_RE = /^(?:sm|so|nm)\d{1,12}$/;
const NICO_LIVE_RE = /^lv\d{1,12}$/;

const YT_ID_RE = /^[A-Za-z0-9_-]{11}$/;
const YT_LIST_RE = /^[A-Za-z0-9_-]{2,64}$/;
const BILI_BV_RE = /^BV[A-Za-z0-9]{10}$/;
const BILI_AV_RE = /^av\d+$/i;
const BILI_BANGUMI_RE = /^(?:ep|ss)\d+$/i;
const B23_CODE_RE = /^[A-Za-z0-9]{1,20}$/;

function parseSafeHttpUrl(raw) {
  if (typeof raw !== "string") return null;
  const trimmed = raw.trim();
  if (!trimmed || trimmed.length > 2048) return null;
  try {
    const u = new URL(trimmed);
    if (u.protocol !== "http:" && u.protocol !== "https:") return null;
    if (u.username || u.password || u.port) return null;
    return u;
  } catch {
    return null;
  }
}

/**
 * 解析並清理支援網站的網址。
 * 回傳 `{ url, site, kind }`，不支援時回傳 `null`。
 */
export function extractSupportedUrl(raw) {
  let u = parseSafeHttpUrl(raw);
  if (!u) return null;

  const hostLower = u.hostname.toLowerCase();

  // 解開 YouTube 說明欄的跳轉連結 (youtube.com/redirect?...&q=...)
  if (YT_HOSTS.has(hostLower) && u.pathname === "/redirect") {
    const q = u.searchParams.get("q");
    if (q) {
      return extractSupportedUrl(q);
    }
    return null;
  }

  // youtu.be/<id>
  if (hostLower === "youtu.be") {
    const id = u.pathname.replace(/^\/+|\/+$/g, "").split("/")[0] || "";
    if (!YT_ID_RE.test(id)) return null;
    const out = new URL("https://www.youtube.com/watch");
    out.searchParams.set("v", id);
    const list = u.searchParams.get("list");
    if (list && YT_LIST_RE.test(list)) out.searchParams.set("list", list);
    const t = u.searchParams.get("t");
    if (t && /^[0-9hms]+$/i.test(t)) out.searchParams.set("t", t);
    return { url: out.toString(), site: "YouTube", kind: list ? "playlist" : "video" };
  }

  // youtube.com / music.youtube.com / m.youtube.com / youtube-nocookie.com
  if (YT_HOSTS.has(hostLower)) {
    const path = u.pathname.replace(/\/+$/, "");

    if (path === "/watch") {
      const v = u.searchParams.get("v");
      if (!v || !YT_ID_RE.test(v)) return null;
      const baseHost = hostLower === "music.youtube.com" ? "music.youtube.com" : "www.youtube.com";
      const out = new URL(`https://${baseHost}/watch`);
      out.searchParams.set("v", v);
      const list = u.searchParams.get("list");
      if (list && YT_LIST_RE.test(list)) out.searchParams.set("list", list);
      const t = u.searchParams.get("t");
      if (t && /^[0-9hms]+$/i.test(t)) out.searchParams.set("t", t);
      return {
        url: out.toString(),
        site: hostLower === "music.youtube.com" ? "YouTube Music" : "YouTube",
        kind: list ? "playlist" : "video"
      };
    }

    if (path === "/playlist") {
      const list = u.searchParams.get("list");
      if (!list || !YT_LIST_RE.test(list)) return null;
      return {
        url: `https://www.youtube.com/playlist?list=${list}`,
        site: "YouTube",
        kind: "playlist"
      };
    }

    const m = path.match(/^\/(shorts|live|embed|v)\/([A-Za-z0-9_-]{11})(?:\/|$)/);
    if (m) {
      const prefix = m[1];
      const id = m[2];
      const url =
        prefix === "shorts"
          ? `https://www.youtube.com/shorts/${id}`
          : prefix === "live"
            ? `https://www.youtube.com/live/${id}`
            : `https://www.youtube.com/watch?v=${id}`;
      return { url, site: "YouTube", kind: "video" };
    }

    return null;
  }

  // b23.tv/<code or BV>
  if (hostLower === "b23.tv") {
    const seg = u.pathname.replace(/^\/+|\/+$/g, "").split("/")[0] || "";
    if (!B23_CODE_RE.test(seg)) return null;
    const out = new URL(`https://b23.tv/${seg}`);
    const p = u.searchParams.get("p");
    if (p && /^\d+$/.test(p) && Number(p) > 1) out.searchParams.set("p", p);
    return { url: out.toString(), site: "Bilibili", kind: "video" };
  }

  // live.bilibili.com/<room>
  if (hostLower === "live.bilibili.com") {
    const seg = u.pathname.replace(/^\/+|\/+$/g, "").split("/")[0] || "";
    if (!/^\d+$/.test(seg)) return null;
    return { url: `https://live.bilibili.com/${seg}`, site: "Bilibili 直播", kind: "video" };
  }

  // clips.twitch.tv/<slug>
  if (hostLower === "clips.twitch.tv") {
    const slug = u.pathname.replace(/^\/+|\/+$/g, "").split("/")[0] || "";
    if (!TWITCH_CLIP_RE.test(slug)) return null;
    return { url: `https://clips.twitch.tv/${slug}`, site: "Twitch 剪輯", kind: "video" };
  }

  // twitch.tv/videos/<id>、/<頻道>/clip/<slug>、/<頻道>(直播)
  if (TWITCH_HOSTS.has(hostLower)) {
    const seg = u.pathname.replace(/^\/+|\/+$/g, "").split("/");
    if (seg[0] === "videos" && TWITCH_VOD_RE.test(seg[1] || "")) {
      const out = new URL(`https://www.twitch.tv/videos/${seg[1]}`);
      const t = u.searchParams.get("t");
      if (t && /^[0-9hms]+$/i.test(t)) out.searchParams.set("t", t);
      return { url: out.toString(), site: "Twitch", kind: "video" };
    }
    if (TWITCH_CHANNEL_RE.test(seg[0] || "") && !TWITCH_RESERVED.has(seg[0].toLowerCase())) {
      if (seg[1] === "clip" && TWITCH_CLIP_RE.test(seg[2] || "")) {
        return { url: `https://clips.twitch.tv/${seg[2]}`, site: "Twitch 剪輯", kind: "video" };
      }
      if (seg.length === 1) {
        return { url: `https://www.twitch.tv/${seg[0].toLowerCase()}`, site: "Twitch 直播", kind: "live" };
      }
    }
    return null;
  }

  // nico.ms/<id>
  if (hostLower === "nico.ms") {
    const id = u.pathname.replace(/^\/+|\/+$/g, "").split("/")[0] || "";
    if (NICO_ID_RE.test(id)) return { url: `https://www.nicovideo.jp/watch/${id}`, site: "Niconico", kind: "video" };
    if (NICO_LIVE_RE.test(id)) return { url: `https://live.nicovideo.jp/watch/${id}`, site: "Niconico 直播", kind: "live" };
    return null;
  }

  // nicovideo.jp/watch/<id>、live.nicovideo.jp/watch/lv<id>
  if (NICO_HOSTS.has(hostLower) || hostLower === "live.nicovideo.jp") {
    const m = u.pathname.match(/^\/watch\/([A-Za-z0-9]+)\/?$/);
    if (!m) return null;
    if (hostLower === "live.nicovideo.jp") {
      return NICO_LIVE_RE.test(m[1]) ? { url: `https://live.nicovideo.jp/watch/${m[1]}`, site: "Niconico 直播", kind: "live" } : null;
    }
    if (!NICO_ID_RE.test(m[1])) return null;
    const out = new URL(`https://www.nicovideo.jp/watch/${m[1]}`);
    const from = u.searchParams.get("from");
    if (from && /^\d{1,6}$/.test(from)) out.searchParams.set("from", from);
    return { url: out.toString(), site: "Niconico", kind: "video" };
  }

  // bilibili.com
  if (BILI_HOSTS.has(hostLower)) {
    const path = u.pathname.replace(/\/+$/, "");

    // /video/BV... 或 /video/av...
    const vm = path.match(/^\/video\/(BV[A-Za-z0-9]{10}|av\d+)(?:\/|$)/i);
    if (vm) {
      const id = vm[1];
      if (!BILI_BV_RE.test(id) && !BILI_AV_RE.test(id)) return null;
      const out = new URL(`https://www.bilibili.com/video/${id}`);
      const p = u.searchParams.get("p");
      if (p && /^\d+$/.test(p) && Number(p) > 1) out.searchParams.set("p", p);
      const t = u.searchParams.get("t");
      if (t && /^\d+(?:\.\d+)?$/.test(t)) out.searchParams.set("t", t);
      return { url: out.toString(), site: "Bilibili", kind: "video" };
    }

    // /bangumi/play/ep... 或 ss...
    const bm = path.match(/^\/bangumi\/play\/((?:ep|ss)\d+)(?:\/|$)/i);
    if (bm && BILI_BANGUMI_RE.test(bm[1])) {
      return {
        url: `https://www.bilibili.com/bangumi/play/${bm[1]}`,
        site: "Bilibili 番劇",
        kind: "video"
      };
    }

    // /list/... 或 /festival/... 帶 bvid=BV... (例如稍後再看 / 合集 / 活動頁)
    if (path.startsWith("/list/") || path.startsWith("/festival/")) {
      const bvid = u.searchParams.get("bvid");
      if (bvid && BILI_BV_RE.test(bvid)) {
        const out = new URL(`https://www.bilibili.com/video/${bvid}`);
        const p = u.searchParams.get("p");
        if (p && /^\d+$/.test(p) && Number(p) > 1) out.searchParams.set("p", p);
        return { url: out.toString(), site: "Bilibili", kind: "video" };
      }
    }
  }

  return null;
}
