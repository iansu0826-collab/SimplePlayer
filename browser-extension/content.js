(() => {
  "use strict";

  const HOST = location.hostname.toLowerCase();
  const IS_YT = HOST === "youtube.com" || HOST.endsWith(".youtube.com");
  const IS_BILI = HOST === "bilibili.com" || HOST.endsWith(".bilibili.com");

  const SP_ICON_SVG =
    '<svg viewBox="0 0 64 64" width="18" height="18" aria-hidden="true" style="display:block;flex-shrink:0">' +
    '<rect x="2" y="2" width="60" height="60" rx="12" fill="#222630"/>' +
    '<polygon points="24,18 24,46 47,32" fill="#ff4545"/>' +
    "</svg>";

  // ==========================================================================
  // 1. 頁面角落輕量提示 (Toast)
  // ==========================================================================

  let toastTimer = null;

  function showToast(text, isError) {
    let el = document.getElementById("sp-ext-toast");
    if (!el) {
      el = document.createElement("div");
      el.id = "sp-ext-toast";
      Object.assign(el.style, {
        position: "fixed",
        right: "20px",
        bottom: "24px",
        zIndex: "2147483647",
        maxWidth: "380px",
        padding: "10px 14px",
        borderRadius: "8px",
        fontFamily: '"Microsoft JhengHei UI", "Segoe UI", system-ui, sans-serif',
        fontSize: "13px",
        lineHeight: "1.45",
        color: "#f3f4f6",
        background: "rgba(26, 29, 36, 0.95)",
        border: "1px solid rgba(255, 255, 255, 0.14)",
        boxShadow: "0 8px 24px rgba(0, 0, 0, 0.45)",
        display: "flex",
        alignItems: "center",
        gap: "10px",
        pointerEvents: "none",
        opacity: "0",
        transition: "opacity 160ms ease"
      });
      document.documentElement.appendChild(el);
    }

    el.style.borderColor = isError ? "rgba(239, 68, 68, 0.7)" : "rgba(255, 255, 255, 0.16)";
    el.innerHTML = "";
    const iconWrap = document.createElement("span");
    iconWrap.innerHTML = SP_ICON_SVG;
    const span = document.createElement("span");
    span.textContent = text;
    el.appendChild(iconWrap);
    el.appendChild(span);

    requestAnimationFrame(() => {
      el.style.opacity = "1";
    });

    if (toastTimer) clearTimeout(toastTimer);
    toastTimer = setTimeout(() => {
      el.style.opacity = "0";
    }, isError ? 5500 : 2200);
  }

  // ==========================================================================
  // 2. 暫停目前頁面播放中的影片 (含 Shadow DOM)
  // ==========================================================================

  function pauseVideosInRoot(root) {
    if (!root) return;
    const videos = root.querySelectorAll("video");
    for (const v of videos) {
      try {
        if (!v.paused) v.pause();
      } catch {
        // ignore
      }
    }
    // Bilibili 偶爾會把播放器元件放在 open ShadowRoot 裡
    const hosts = root.querySelectorAll("bwp-video, bilibili-player");
    for (const h of hosts) {
      if (h.shadowRoot) pauseVideosInRoot(h.shadowRoot);
    }
  }

  chrome.runtime.onMessage.addListener((msg) => {
    if (!msg || typeof msg !== "object") return;
    if (msg.type === "pause-video") {
      pauseVideosInRoot(document);
    } else if (msg.type === "toast" && typeof msg.text === "string") {
      showToast(msg.text, Boolean(msg.isError));
    }
  });

  // ==========================================================================
  // 3. 輔助：偵測右鍵點擊位置所屬的影片卡片連結
  // ==========================================================================

  function findCardVideoUrl(target) {
    if (!(target instanceof Element)) return null;
    const directA = target.closest("a[href]");
    if (directA) return null; // 原生 contexts: ["link"] 已處理

    const cardSelectors = IS_YT
      ? "ytd-video-preview, ytd-rich-item-renderer, ytd-video-renderer, ytd-compact-video-renderer, ytd-grid-video-renderer, ytd-reel-item-renderer, ytm-shorts-lockup-view-model"
      : ".bili-video-card, .video-page-card-small, .feed-card, .bili-dyn-card-video, .video-card";

    const card = target.closest(cardSelectors);
    if (!card) return null;

    const link = card.querySelector(
      IS_YT
        ? 'a[href*="/watch?"], a[href*="/shorts/"], a[href*="/live/"], a[href*="/playlist?"]'
        : 'a[href*="/video/"], a[href*="/bangumi/play/"]'
    );
    return link ? link.href : null;
  }

  // ==========================================================================
  // 4. 整合 YouTube / Bilibili 播放器自訂右鍵選單
  //    (在播放器畫面上單擊右鍵時，網站會攔截原生選單改顯示自訂選單；
  //     直接把「在簡易播放器中開啟」無縫加入其中！)
  // ==========================================================================

  function readBiliPlayinfo() {
    if (!IS_BILI || !location.pathname.startsWith("/video/")) return null;
    let res = null;
    const onRes = (ev) => {
      res = ev.detail || null;
    };
    window.addEventListener("sp-res-bili-playinfo", onRes, { once: true });
    window.dispatchEvent(new Event("sp-req-bili-playinfo"));
    window.removeEventListener("sp-res-bili-playinfo", onRes);
    return res;
  }

  function openCurrentInPlayer(url) {
    const biliPlayinfo = url === location.href ? readBiliPlayinfo() : null;
    chrome.runtime.sendMessage({
      type: "open-url",
      url,
      biliPlayinfo,
      showToast: true
    });
  }

  function injectYouTubeMenu(targetUrl) {
    const menus = document.querySelectorAll(".ytp-contextmenu .ytp-panel-menu");
    for (const panel of menus) {
      const container = panel.closest(".ytp-contextmenu");
      if (!container) continue;

      let item = panel.querySelector('[data-sp-menu-item="1"]');
      if (!item) {
        item = document.createElement("div");
        item.className = "ytp-menuitem";
        item.setAttribute("role", "menuitem");
        item.setAttribute("tabindex", "0");
        item.setAttribute("data-sp-menu-item", "1");

        const icon = document.createElement("div");
        icon.className = "ytp-menuitem-icon";
        icon.style.display = "flex";
        icon.style.alignItems = "center";
        icon.style.justifyContent = "center";
        icon.innerHTML = SP_ICON_SVG;

        const label = document.createElement("div");
        label.className = "ytp-menuitem-label";
        label.textContent = "在簡易播放器中開啟";

        const content = document.createElement("div");
        content.className = "ytp-menuitem-content";

        item.appendChild(icon);
        item.appendChild(label);
        item.appendChild(content);

        item.addEventListener("click", (ev) => {
          ev.preventDefault();
          ev.stopPropagation();
          container.style.display = "none";
          const url = item.dataset.spUrl || location.href;
          openCurrentInPlayer(url);
        });

        panel.insertBefore(item, panel.firstChild);
      }

      item.dataset.spUrl = targetUrl || location.href;
    }
  }

  function injectBilibiliMenu(targetUrl) {
    const menus = document.querySelectorAll(
      ".bpx-player-contextmenu, .bilibili-player-context-menu-container ul"
    );
    for (const ul of menus) {
      let item = ul.querySelector('[data-sp-menu-item="1"]');
      if (!item) {
        item = document.createElement("li");
        item.className = "bpx-player-contextmenu-item";
        item.setAttribute("data-sp-menu-item", "1");
        Object.assign(item.style, {
          display: "flex",
          alignItems: "center",
          gap: "8px",
          padding: "8px 16px",
          cursor: "pointer",
          color: "#fff",
          fontSize: "13px",
          lineHeight: "1.4",
          borderBottom: "1px solid rgba(255, 255, 255, 0.1)"
        });
        item.addEventListener("mouseenter", () => {
          item.style.background = "rgba(255, 255, 255, 0.12)";
        });
        item.addEventListener("mouseleave", () => {
          item.style.background = "";
        });

        const iconWrap = document.createElement("span");
        iconWrap.style.display = "inline-flex";
        iconWrap.innerHTML = SP_ICON_SVG;

        const textSpan = document.createElement("span");
        textSpan.textContent = "在簡易播放器中開啟";

        item.appendChild(iconWrap);
        item.appendChild(textSpan);

        // 用 mousedown + click 避免 Bilibili 在 mousedown 時先關閉選單導致 click 沒觸發
        const trigger = (ev) => {
          ev.preventDefault();
          ev.stopPropagation();
          ul.classList.remove("bpx-state-active");
          ul.style.display = "none";
          const url = item.dataset.spUrl || location.href;
          openCurrentInPlayer(url);
        };
        item.addEventListener("mousedown", trigger);

        ul.insertBefore(item, ul.firstChild);
      }

      item.dataset.spUrl = targetUrl || location.href;
    }
  }

  document.addEventListener(
    "contextmenu",
    (e) => {
      // 1. 回報卡片網址給 background.js (供原生右鍵選單 fallback 使用)
      const target = e.target;
      const directLink = target instanceof Element ? target.closest("a[href]")?.href || null : null;
      const cardUrl = findCardVideoUrl(target);
      chrome.runtime.sendMessage({ type: "context-card-url", url: cardUrl }).catch(() => {});

      // 2. 右鍵彈出選單當下立即通知背景預解析(不搶焦點、不另開視窗；跨頁 Bilibili 由 background 帶 Cookie 預取)
      const prefetchUrl = directLink || cardUrl || location.href;
      if (prefetchUrl) {
        const biliPlayinfo = prefetchUrl === location.href ? readBiliPlayinfo() : null;
        chrome.runtime.sendMessage({ type: "prefetch-url", url: prefetchUrl, biliPlayinfo }).catch(() => {});
      }

      // 3. 若右鍵落在播放器區域且未按 Shift，排程注入到網站自訂右鍵選單
      if (e.shiftKey) return;
      if (!(target instanceof Element)) return;

      if (IS_YT) {
        const inPlayer = target.closest("#movie_player, .html5-video-player, ytd-player");
        if (inPlayer) {
          const url = directLink || cardUrl || location.href;
          requestAnimationFrame(() => injectYouTubeMenu(url));
          setTimeout(() => injectYouTubeMenu(url), 40);
        }
      } else if (IS_BILI) {
        const inPlayer = target.closest(
          ".bpx-player-video-area, .bpx-player-container, #bilibili-player, .bilibili-player-area"
        );
        if (inPlayer) {
          const url = directLink || cardUrl || location.href;
          requestAnimationFrame(() => injectBilibiliMenu(url));
          setTimeout(() => injectBilibiliMenu(url), 40);
        }
      }
    },
    true
  );
})();
