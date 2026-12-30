(function (BRIDGE_EVENT, INITIAL_CLEAN_PROMOS, INITIAL_ECO_ANIMATIONS, DEVTOOLS_MODE) {
  "use strict";

  // SECURITY QUARANTINE: Execute ONLY in the top-level frame of `https://*.zvuk.com`.
  // Zero custom JavaScript ever runs on Sber ID (`id.sber.ru`), VK ID, or payment pages!
  const host = (window.location && window.location.hostname ? window.location.hostname : "").toLowerCase();
  if (
    window !== window.top ||
    window.location.protocol !== "https:" ||
    (host !== "zvuk.com" && !host.endsWith(".zvuk.com"))
  ) {
    return;
  }

  // Prevent duplicate injection in the same document without exposing any public `window.*` API
  const GUARD_SYM = Symbol.for("__zvuk_desktop_guard_v2");
  if (window[GUARD_SYM]) {
    return;
  }
  Object.defineProperty(window, GUARD_SYM, {
    value: true,
    configurable: false,
    enumerable: false,
    writable: false,
  });

  const sendIpc = (payload) => {
    try {
      if (window.ipc && typeof window.ipc.postMessage === "function") {
        window.ipc.postMessage(JSON.stringify(payload));
      }
    } catch (_) {}
  };

  const savedActionHandlers = Object.create(null);
  const trackedMedia = new Set();
  let lastPlayingState = null;
  let lastMetaKey = "";

  // 0. Smart Frame-Rate Governor for high-refresh monitors (144/165/240 Hz) & background windows.
  const origRAF = window.requestAnimationFrame.bind(window);
  const origCAF = window.cancelAnimationFrame.bind(window);
  let ecoAnimations = Boolean(INITIAL_ECO_ANIMATIONS);
  let nextRafId = 1;
  const pendingRafCallbacks = new Map();
  let rafTimerScheduled = false;
  let lastRafFlushTime = 0;

  const isWindowActivelyFocused = () =>
    document.visibilityState !== "hidden" && document.hasFocus();

  const syncFocusVisualState = () => {
    const active = isWindowActivelyFocused();
    const root = document.documentElement;
    if (root) {
      if (!active && ecoAnimations) {
        root.classList.add("__zvuk_bg_unfocused");
      } else {
        root.classList.remove("__zvuk_bg_unfocused");
      }
    }
    const videos = document.querySelectorAll("video");
    for (const v of videos) {
      if (v.muted && v.loop) {
        if (!active && !v.paused) {
          v.dataset.zvukPausedBg = "1";
          v.pause();
        } else if (active && v.dataset.zvukPausedBg === "1") {
          delete v.dataset.zvukPausedBg;
          v.play().catch(() => {});
        }
      }
    }
  };

  const setEcoAnimations = (enabled) => {
    ecoAnimations = Boolean(enabled);
    syncFocusVisualState();
  };

  window.addEventListener("focus", syncFocusVisualState, false);
  window.addEventListener("blur", syncFocusVisualState, false);
  document.addEventListener("visibilitychange", syncFocusVisualState, false);

  const flushRafBatch = (timestamp) => {
    rafTimerScheduled = false;
    lastRafFlushTime = timestamp || performance.now();
    const callbacks = Array.from(pendingRafCallbacks.values());
    pendingRafCallbacks.clear();
    for (let i = 0; i < callbacks.length; i++) {
      try {
        callbacks[i](lastRafFlushTime);
      } catch (err) {
        setTimeout(() => {
          throw err;
        }, 0);
      }
    }
  };

  window.requestAnimationFrame = function (callback) {
    if (typeof callback !== "function") {
      return origRAF(callback);
    }
    if (document.visibilityState === "hidden") {
      return origRAF(callback);
    }
    const activeFocus = document.hasFocus();
    if (activeFocus && !ecoAnimations) {
      return origRAF(callback);
    }

    const targetIntervalMs = activeFocus ? 41 : 2500;
    const id = nextRafId++;
    pendingRafCallbacks.set(id, callback);

    if (!rafTimerScheduled) {
      rafTimerScheduled = true;
      const elapsed = performance.now() - lastRafFlushTime;
      const delay = Math.max(0, targetIntervalMs - elapsed);
      if (delay <= 4 && activeFocus) {
        origRAF(flushRafBatch);
      } else {
        setTimeout(() => {
          origRAF(flushRafBatch);
        }, delay);
      }
    }
    return id;
  };

  window.cancelAnimationFrame = function (id) {
    if (pendingRafCallbacks.delete(id)) {
      return;
    }
    return origCAF(id);
  };

  // 1. Hook navigator.mediaSession.setActionHandler
  if ("mediaSession" in navigator && navigator.mediaSession) {
    const ms = navigator.mediaSession;
    const origSetActionHandler = ms.setActionHandler.bind(ms);
    ms.setActionHandler = function (action, handler) {
      if (typeof handler === "function") {
        savedActionHandlers[action] = handler;
      } else if (handler === null) {
        delete savedActionHandlers[action];
      }
      return origSetActionHandler(action, handler);
    };
  }

  const findFallbackCoverArt = () => {
    const player =
      document.querySelector(
        '[data-testid*="player"], [class*="PlayerBar"], [class*="playerBar"], [class*="BottomBar"], footer'
      ) || document;
    const imgs = player.querySelectorAll("img[src]");
    for (const img of imgs) {
      const s = img.currentSrc || img.src || "";
      if (s.startsWith("https://") && !s.endsWith(".svg")) {
        return s;
      }
    }
    return "";
  };

  const reportMetadata = (metaLike) => {
    const m =
      metaLike ||
      ("mediaSession" in navigator && navigator.mediaSession
        ? navigator.mediaSession.metadata
        : null);
    if (!m) return;
    const title = String(m.title || "").trim();
    const artist = String(m.artist || "").trim();
    const album = String(m.album || "").trim();
    if (!title && !artist) return;

    let artwork = "";
    if (Array.isArray(m.artwork) && m.artwork.length > 0) {
      const best = m.artwork[m.artwork.length - 1];
      if (best && typeof best.src === "string" && best.src) {
        try {
          const resolved = new URL(best.src, window.location.origin).href;
          if (resolved.startsWith("https://")) {
            artwork = resolved;
          }
        } catch (_) {}
      }
    }
    if (!artwork) {
      artwork = findFallbackCoverArt();
    }

    const key = `${title}\u0000${artist}\u0000${album}\u0000${artwork}`;
    if (key !== lastMetaKey) {
      lastMetaKey = key;
      sendIpc({
        type: "metadata",
        title,
        artist,
        album,
        artwork,
      });
    }
  };

  // 2. Zero-polling hook on window.MediaMetadata
  if (typeof window.MediaMetadata === "function") {
    const OrigMediaMetadata = window.MediaMetadata;
    window.MediaMetadata = new Proxy(OrigMediaMetadata, {
      construct(target, args, newTarget) {
        const instance = Reflect.construct(target, args, newTarget);
        if (args && args[0]) {
          setTimeout(() => reportMetadata(args[0]), 0);
        }
        return instance;
      },
    });
  }

  // 3. Track all <audio> / <video> elements
  const isMediaPlaying = (el) =>
    Boolean(el && !el.paused && !el.ended && el.readyState > 1);

  const evaluatePlaybackState = () => {
    let anyPlaying = false;
    for (const el of trackedMedia) {
      if (isMediaPlaying(el)) {
        anyPlaying = true;
        break;
      }
    }
    if (anyPlaying !== lastPlayingState) {
      lastPlayingState = anyPlaying;
      sendIpc({
        type: "playback",
        playing: anyPlaying,
      });
    }
    reportMetadata(null);
  };

  const registerMediaElement = (el) => {
    if (!(el instanceof HTMLMediaElement) || trackedMedia.has(el)) return;
    trackedMedia.add(el);
    for (const ev of ["play", "playing", "pause", "ended", "emptied", "loadedmetadata"]) {
      el.addEventListener(ev, evaluatePlaybackState, { passive: true });
    }
  };

  const origPlay = HTMLMediaElement.prototype.play;
  HTMLMediaElement.prototype.play = function (...args) {
    registerMediaElement(this);
    const res = origPlay.apply(this, args);
    if (res && typeof res.then === "function") {
      res.then(evaluatePlaybackState).catch(() => {});
    }
    return res;
  };

  for (const ev of ["play", "playing", "pause", "ended", "loadedmetadata"]) {
    document.addEventListener(
      ev,
      (e) => {
        if (e.target instanceof HTMLMediaElement) {
          registerMediaElement(e.target);
          evaluatePlaybackState();
        }
      },
      true
    );
  }

  // 4. Clean desktop styling
  const STYLE_BASE_ID = "__zvuk_desktop_base_css";
  const STYLE_CLEAN_ID = "__zvuk_desktop_clean_css";

  const setCleanPromos = (enabled) => {
    const existing = document.getElementById(STYLE_CLEAN_ID);
    if (!enabled) {
      if (existing) existing.remove();
      return;
    }
    if (existing) return;
    const style = document.createElement("style");
    style.id = STYLE_CLEAN_ID;
    style.textContent = `
      [data-testid*="mobile-banner"],
      [data-testid*="app-banner"],
      [class*="MobileAppBanner"],
      [class*="DownloadAppBanner"],
      [class*="SmartBanner"] {
        display: none !important;
      }
    `;
    (document.head || document.documentElement).appendChild(style);
  };

  const ensureBaseStyles = () => {
    if (!document.getElementById(STYLE_BASE_ID)) {
      const style = document.createElement("style");
      style.id = STYLE_BASE_ID;
      style.textContent = `
        :root {
          color-scheme: dark;
        }
        ::-webkit-scrollbar {
          width: 8px;
          height: 8px;
        }
        ::-webkit-scrollbar-track {
          background: transparent;
        }
        ::-webkit-scrollbar-thumb {
          background: rgba(255, 255, 255, 0.16);
          border-radius: 4px;
        }
        ::-webkit-scrollbar-thumb:hover {
          background: rgba(255, 255, 255, 0.28);
        }
        html.__zvuk_bg_unfocused *,
        html.__zvuk_bg_unfocused *::before,
        html.__zvuk_bg_unfocused *::after {
          animation-play-state: paused !important;
          transition-duration: 0s !important;
        }
      `;
      (document.head || document.documentElement).appendChild(style);
    }
    setCleanPromos(INITIAL_CLEAN_PROMOS);
    syncFocusVisualState();
  };

  if (document.documentElement) {
    ensureBaseStyles();
  } else {
    document.addEventListener("DOMContentLoaded", ensureBaseStyles, { once: true });
  }

  // 5. Suppress default Edge context menu outside text inputs
  window.addEventListener(
    "contextmenu",
    (e) => {
      if (DEVTOOLS_MODE) return;
      const t = e.target;
      const isEditable =
        t &&
        typeof t.closest === "function" &&
        t.closest('input, textarea, [contenteditable="true"], [contenteditable=""]');
      if (!isEditable) {
        e.preventDefault();
      }
    },
    false
  );

  // 6. Semantic DOM fallbacks
  const findPlayerContainer = () =>
    document.querySelector(
      '[data-testid*="player"], [class*="PlayerBar"], [class*="playerBar"], [class*="BottomBar"], footer'
    ) || document.body;

  const clickByPatterns = (root, patterns) => {
    const buttons = root.querySelectorAll("button, [role='button']");
    for (const btn of buttons) {
      const label = [
        btn.getAttribute("aria-label") || "",
        btn.getAttribute("title") || "",
        btn.getAttribute("data-testid") || "",
      ]
        .join(" ")
        .toLowerCase();
      if (patterns.some((rx) => rx.test(label))) {
        btn.click();
        return true;
      }
    }
    return false;
  };

  const getActiveMedia = () => {
    for (const el of trackedMedia) {
      if (isMediaPlaying(el)) return el;
    }
    for (const el of trackedMedia) {
      if (el.src || el.currentSrc) return el;
    }
    return document.querySelector("audio, video");
  };

  const execCommand = (cmd) => {
    switch (cmd) {
      case "play": {
        if (savedActionHandlers.play) {
          savedActionHandlers.play({ action: "play" });
        } else {
          const active = getActiveMedia();
          if (active && active.paused) {
            active.play().catch(() => {});
          } else {
            clickByPatterns(findPlayerContainer(), [/воспроизв|играть|play/i]);
          }
        }
        setTimeout(evaluatePlaybackState, 60);
        break;
      }
      case "pause": {
        if (savedActionHandlers.pause) {
          savedActionHandlers.pause({ action: "pause" });
        } else {
          const active = getActiveMedia();
          if (active && !active.paused) {
            active.pause();
          } else {
            clickByPatterns(findPlayerContainer(), [/пауз|pause/i]);
          }
        }
        setTimeout(evaluatePlaybackState, 60);
        break;
      }
      case "play_pause": {
        const active = getActiveMedia();
        const currentlyPlaying = active ? isMediaPlaying(active) : Boolean(lastPlayingState);
        if (currentlyPlaying) {
          if (savedActionHandlers.pause) {
            savedActionHandlers.pause({ action: "pause" });
          } else if (active) {
            active.pause();
          } else {
            clickByPatterns(findPlayerContainer(), [/пауз|pause/i]);
          }
        } else {
          if (savedActionHandlers.play) {
            savedActionHandlers.play({ action: "play" });
          } else if (active) {
            active.play().catch(() => {});
          } else {
            clickByPatterns(findPlayerContainer(), [/воспроизв|играть|play/i]);
          }
        }
        setTimeout(evaluatePlaybackState, 60);
        break;
      }
      case "next": {
        if (savedActionHandlers.nexttrack) {
          savedActionHandlers.nexttrack({ action: "nexttrack" });
        } else {
          clickByPatterns(findPlayerContainer(), [/следующ|вперед|вперёд|next/i]);
        }
        break;
      }
      case "prev": {
        if (savedActionHandlers.previoustrack) {
          savedActionHandlers.previoustrack({ action: "previoustrack" });
        } else {
          clickByPatterns(findPlayerContainer(), [/предыдущ|назад|prev/i]);
        }
        break;
      }
      case "like": {
        clickByPatterns(findPlayerContainer(), [
          /нравится|избранн|коллекци|любим|like|favorite|heart/i,
        ]);
        break;
      }
      case "mute": {
        for (const el of trackedMedia) {
          el.muted = !el.muted;
        }
        break;
      }
      default:
        break;
    }
  };

  // Private per-session capability event channel (invisible to page globals)
  window.addEventListener(BRIDGE_EVENT, (e) => {
    const d = e && e.detail;
    if (!d || typeof d !== "object") return;
    if (d.op === "exec" && typeof d.cmd === "string") {
      execCommand(d.cmd);
    } else if (d.op === "clean_promos") {
      setCleanPromos(Boolean(d.value));
    } else if (d.op === "eco_animations") {
      setEcoAnimations(Boolean(d.value));
    } else if (d.op === "focus") {
      setTimeout(syncFocusVisualState, 0);
    }
  });

  sendIpc({ type: "bridge_ready" });
})
