(() => {
  "use strict";
  // 僅在 Bilibili 影片頁主世界執行:回應 content.js 同步請求,回傳精簡後的 DASH 串流資訊
  window.addEventListener("sp-req-bili-playinfo", () => {
    let detail = null;
    try {
      // SPA 切換影片或分 P 後 window.__playinfo__ 可能是舊影片,先核對路徑上的 BV 號與 ?p=
      const pathBv = location.pathname.match(/\/video\/(BV[A-Za-z0-9]{10})/i)?.[1];
      const stateBv = window.__INITIAL_STATE__?.bvid;
      const bvOk = !pathBv || !stateBv || pathBv.toLowerCase() === String(stateBv).toLowerCase();
      const urlP = Number(new URLSearchParams(location.search).get("p") || 1);
      const stateP = window.__INITIAL_STATE__?.p;
      const pOk = stateP == null || Number(stateP) === urlP;
      const dash = bvOk && pOk ? window.__playinfo__?.data?.dash : null;
      if (dash && Array.isArray(dash.video) && Array.isArray(dash.audio)) {
        const pick = (arr) =>
          arr.slice(0, 16).map((it) => ({
            url: it.baseUrl || it.base_url || (Array.isArray(it.backupUrl) ? it.backupUrl[0] : "") || "",
            codecs: typeof it.codecs === "string" ? it.codecs : "",
            width: Number(it.width) || 0,
            height: Number(it.height) || 0,
            bandwidth: Number(it.bandwidth) || 0
          })).filter((it) => it.url.startsWith("https://"));
        const video = pick(dash.video);
        const audio = pick(dash.audio);
        if (video.length && audio.length) {
          const title =
            window.__INITIAL_STATE__?.videoData?.title ||
            document.title.replace(/_哔哩哔哩_bilibili$|_嗶哩嗶哩_bilibili$/, "").trim();
          detail = {
            title: typeof title === "string" ? title : "",
            duration: Number(dash.duration) || 0,
            video,
            audio
          };
        }
      }
    } catch {
      detail = null;
    }
    window.dispatchEvent(new CustomEvent("sp-res-bili-playinfo", { detail }));
  });
})();
