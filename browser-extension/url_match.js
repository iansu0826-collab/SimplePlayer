// YouTube 與 Bilibili 影片網址比對與清理工具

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
  "*://live.bilibili.com/*"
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
  "*://live.bilibili.com/*"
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
 * 解析並清理 YouTube / Bilibili 網址。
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
