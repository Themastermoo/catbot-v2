// Embedded Catbot-managed Firefox Fences card (`🦊 Firefox`).
// Mirrors Studio V2's managed ComfyUI pattern: Catbot installs & boots its own
// isolated Mozilla Firefox inside `<home_dir>/firefox/`, renders live interactive
// frames inside this movable Fences card, and auto-opens whenever a bot calls `browser_open`.

import { h, fill } from "./dom.js";
import { state, watch, load } from "./store.js";
import { post } from "./api.js";
import { attempt, toast } from "./dialogs.js";

function mapCoords(img, ev, vpW, vpH) {
  const rect = img.getBoundingClientRect();
  if (!rect.width || !rect.height) return { x: 0, y: 0 };
  const rx = Math.max(0, Math.min(1, (ev.clientX - rect.left) / rect.width));
  const ry = Math.max(0, Math.min(1, (ev.clientY - rect.top) / rect.height));
  return {
    x: Math.round(rx * (vpW || img.naturalWidth || rect.width)),
    y: Math.round(ry * (vpH || img.naturalHeight || rect.height)),
  };
}

export const firefoxWidget = {
  id: "firefox",
  icon: "🦊",
  short: "Firefox",
  title: () => {
    const ff = state.firefox;
    if (ff?.running && ff.title) return `Firefox — ${ff.title.slice(0, 32)}`;
    return "Catbot Firefox";
  },
  badge: () => {
    const ff = state.firefox;
    if (!ff) return "";
    if (ff.running) return ff.last_actor && ff.last_actor !== "user" ? ff.last_actor : "LIVE";
    if (ff.install?.stage === "downloading" || ff.install?.stage === "extracting") {
      return ff.install.percent != null ? `${ff.install.percent}%` : "…";
    }
    return ff.runtime?.managed_installed ? "READY" : "";
  },

  mount(body) {
    const root = h("div", { class: "ff-root" });
    const chromeEl = h("div", { class: "ff-chrome" });
    const stageEl = h("div", { class: "ff-stage" });
    fill(root, chromeEl, stageEl);
    fill(body, root);

    // Persistent interactive canvas nodes (kept across state redraws so the image doesn't flicker)
    const img = h("img", {
      class: "ff-frame",
      alt: "Catbot Firefox live viewport",
      draggable: "false",
    });
    const ripple = h("div", { class: "ff-ripple" });
    const focusBadge = h("div", { class: "ff-focus-badge" }, "Keyboard active · Esc to release");
    const viewportWrap = h("div", {
      class: "ff-viewport",
      tabindex: "0",
      "aria-label": "Catbot Firefox viewport — click to interact and type",
    }, img, ripple, focusBadge);

    const urlInput = h("input", {
      class: "filter-input ff-url-input",
      placeholder: "Enter URL or search…",
      "aria-label": "Firefox URL or search",
      spellcheck: "false",
    });
    let urlEditing = false;
    urlInput.addEventListener("focus", () => { urlEditing = true; urlInput.select(); });
    urlInput.addEventListener("blur", () => { urlEditing = false; });

    let frameBusy = false;
    let frameTimer = 0;
    let lastBlobUrl = null;
    let lastSeq = 0;
    let burstUntil = 0;
    let resizeTimer = 0;
    let lastSentW = 0;
    let lastSentH = 0;

    function triggerBurst(ms = 2400) {
      burstUntil = Math.max(burstUntil, Date.now() + ms);
      scheduleFrame(60);
    }

    function showRipple(ev) {
      const rect = viewportWrap.getBoundingClientRect();
      ripple.style.left = `${ev.clientX - rect.left}px`;
      ripple.style.top = `${ev.clientY - rect.top}px`;
      ripple.classList.remove("pop");
      void ripple.offsetWidth;
      ripple.classList.add("pop");
    }

    async function fetchFrame(forceFresh = false) {
      const ff = state.firefox;
      if (!ff?.running || !document.body.contains(root) || root.offsetParent === null) return;
      if (frameBusy) return;
      frameBusy = true;
      try {
        const res = await fetch(`/rpc/v1/firefox/frame?fresh=${forceFresh ? "1" : "0"}&_=${Date.now()}`, {
          cache: "no-store",
        });
        if (res.status === 200) {
          const seq = Number(res.headers.get("x-firefox-seq") || 0);
          const remoteUrl = res.headers.get("x-firefox-url") || "";
          const blob = await res.blob();
          const nextUrl = URL.createObjectURL(blob);
          img.src = nextUrl;
          if (lastBlobUrl) URL.revokeObjectURL(lastBlobUrl);
          lastBlobUrl = nextUrl;
          lastSeq = seq || lastSeq + 1;
          if (remoteUrl && !urlEditing && urlInput.value !== remoteUrl) {
            urlInput.value = remoteUrl;
          }
        }
      } catch {
        /* ignore transient fetch errors while stopping */
      } finally {
        frameBusy = false;
      }
    }

    function scheduleFrame(delayMs) {
      clearTimeout(frameTimer);
      const ff = state.firefox;
      if (!ff?.running || !document.body.contains(root)) return;
      const wait = delayMs ?? (Date.now() < burstUntil ? 260 : 1200);
      frameTimer = setTimeout(async () => {
        await fetchFrame(Date.now() < burstUntil);
        scheduleFrame();
      }, wait);
    }

    async function sendInput(payload) {
      try {
        const r = await post("/rpc/v1/firefox/input", payload);
        if (r?.firefox) state.firefox = r.firefox;
        triggerBurst(2000);
        await fetchFrame(true);
      } catch (e) {
        toast(e.message || "Firefox input failed", "error");
      }
    }

    // Mouse clicks (left, middle, right) & double-click
    viewportWrap.addEventListener("pointerdown", (e) => {
      if (!state.firefox?.running) return;
      if (e.button === 0 || e.button === 1 || e.button === 2) {
        viewportWrap.focus();
        showRipple(e);
        const ff = state.firefox;
        const { x, y } = mapCoords(img, e, ff.viewport_width, ff.viewport_height);
        sendInput({ kind: "click", x, y, button: e.button, double: e.detail >= 2 });
      }
    });
    viewportWrap.addEventListener("contextmenu", (e) => {
      if (state.firefox?.running) e.preventDefault();
    });

    // Wheel scroll (debounced batching so trackpads feel smooth)
    let wheelDx = 0;
    let wheelDy = 0;
    let wheelPt = { x: 400, y: 300 };
    let wheelTimer = 0;
    viewportWrap.addEventListener("wheel", (e) => {
      if (!state.firefox?.running) return;
      e.preventDefault();
      const ff = state.firefox;
      wheelPt = mapCoords(img, e, ff.viewport_width, ff.viewport_height);
      wheelDx += Math.round(e.deltaX);
      wheelDy += Math.round(e.deltaY);
      if (!wheelTimer) {
        wheelTimer = setTimeout(() => {
          const dx = wheelDx;
          const dy = wheelDy;
          wheelDx = 0;
          wheelDy = 0;
          wheelTimer = 0;
          sendInput({ kind: "scroll", x: wheelPt.x, y: wheelPt.y, delta_x: dx, delta_y: dy });
        }, 70);
      }
    }, { passive: false });

    // Keyboard forwarding when viewport has focus
    viewportWrap.addEventListener("keydown", (e) => {
      if (!state.firefox?.running) return;
      if (e.key === "Escape") {
        viewportWrap.blur();
        return;
      }
      if (e.metaKey) return;
      if (["Shift", "Control", "Alt", "Meta"].includes(e.key)) return;
      e.preventDefault();
      e.stopPropagation();
      if (!e.ctrlKey && !e.altKey && e.key.length === 1) {
        sendInput({ kind: "type", text: e.key });
      } else {
        sendInput({
          kind: "key",
          key: e.key,
          ctrl: e.ctrlKey,
          alt: e.altKey,
          shift: e.shiftKey,
        });
      }
    });

    // Paste into focused Firefox field
    viewportWrap.addEventListener("paste", (e) => {
      if (!state.firefox?.running) return;
      const text = e.clipboardData?.getData("text/plain");
      if (text) {
        e.preventDefault();
        sendInput({ kind: "type", text });
      }
    });

    // Auto-resize Firefox viewport to match Fences card dimensions
    const ro = new ResizeObserver((entries) => {
      const ff = state.firefox;
      if (!ff?.running) return;
      const rect = entries[0]?.contentRect;
      if (!rect || rect.width < 280 || rect.height < 200) return;
      const w = Math.round(Math.max(480, Math.min(1920, rect.width)));
      const hPx = Math.round(Math.max(360, Math.min(1400, rect.height)));
      if (Math.abs(w - lastSentW) < 28 && Math.abs(hPx - lastSentH) < 28) return;
      clearTimeout(resizeTimer);
      resizeTimer = setTimeout(async () => {
        lastSentW = w;
        lastSentH = hPx;
        try {
          await post("/rpc/v1/firefox/viewport", { width: w, height: hPx });
          triggerBurst(1000);
        } catch { /* ignore */ }
      }, 360);
    });
    ro.observe(stageEl);

    async function doNavigate(raw) {
      const url = (raw || "").trim();
      if (!url) return;
      const r = await attempt(() => post("/rpc/v1/firefox/navigate", { url }), {
        failed: "Could not load page",
      });
      if (r?.firefox) {
        state.firefox = r.firefox;
        urlEditing = false;
        draw();
        triggerBurst(2600);
        fetchFrame(true);
      }
    }

    const navForm = h("form", {
      class: "ff-url-form",
      onsubmit: (e) => {
        e.preventDefault();
        doNavigate(urlInput.value);
      },
    }, urlInput);

    function drawSetup(ff) {
      clearTimeout(frameTimer);
      const rt = ff?.runtime || {};
      const inst = ff?.install || { stage: "idle" };
      const installing = inst.stage === "downloading" || inst.stage === "extracting";
      const pct = inst.percent ?? 0;

      const bootUrl = h("input", {
        class: "filter-input grow",
        placeholder: "Optional starting URL (e.g. https://github.com)",
        "aria-label": "Starting URL",
      });

      fill(chromeEl);
      fill(stageEl,
        h("div", { class: "ff-setup-card" },
          h("div", { class: "ff-setup-head" },
            h("span", { class: "ff-logo" }, "🦊"),
            h("div", { class: "stack", style: "gap:2px" },
              h("strong", null, "Catbot Embedded Firefox"),
              h("div", { class: "mono" },
                rt.managed_installed
                  ? `${rt.managed_version || "Mozilla Firefox (Managed)"} · Isolated Catbot runtime`
                  : "Catbot installs its own standalone Firefox inside Catbot's data folder — just like Studio V2's ComfyUI.")),
          ),

          installing ? h("div", { class: "ff-progress-box" },
            h("div", { class: "card-row" },
              h("span", { class: "mono" }, inst.message || "Installing Mozilla Firefox…"),
              h("span", { class: "pill pill-ok" }, inst.percent != null ? `${pct}%` : "Working…")),
            h("div", { class: "ff-progress-track" },
              h("div", { class: "ff-progress-fill", style: `width:${Math.max(4, pct)}%` })),
          ) : null,

          ff?.last_error ? h("div", { class: "ff-err mono" }, ff.last_error) : null,

          rt.managed_installed
            ? h("div", { class: "stack", style: "gap:8px" },
                h("div", { class: "card-row" },
                  bootUrl,
                  h("button", {
                    class: "btn btn-sm btn-accent",
                    onclick: (e) => attempt(async () => {
                      const r = await post("/rpc/v1/firefox/start", {
                        url: bootUrl.value.trim() || "https://duckduckgo.com",
                        allow_system_fallback: false,
                      });
                      if (r?.firefox) state.firefox = r.firefox;
                      await load("firefox");
                      triggerBurst(2600);
                    }, { button: e.currentTarget, failed: "Could not boot Firefox" }),
                  }, "▶ Boot Catbot Firefox")),
                h("div", { class: "card-row wrap" },
                  h("button", {
                    class: "btn btn-sm",
                    disabled: installing,
                    onclick: (e) => attempt(async () => {
                      await post("/rpc/v1/firefox/install");
                      await load("firefox");
                    }, { button: e.currentTarget, failed: "Update failed" }),
                  }, "↻ Update Managed Firefox"),
                  h("span", { class: "mono" }, "Bots auto-boot this card whenever they open a webpage.")),
              )
            : h("div", { class: "stack", style: "gap:8px" },
                h("div", { class: "card-row wrap" },
                  h("button", {
                    class: "btn btn-sm btn-accent",
                    disabled: installing,
                    onclick: (e) => attempt(async () => {
                      await post("/rpc/v1/firefox/install");
                      await load("firefox");
                    }, { button: e.currentTarget, failed: "Could not start Firefox download" }),
                  }, installing ? "Installing…" : "⬇ Install Catbot Firefox"),
                  rt.system_path && !rt.system_is_snap ? h("button", {
                    class: "btn btn-sm",
                    disabled: installing,
                    onclick: (e) => attempt(async () => {
                      await post("/rpc/v1/firefox/start", {
                        url: "https://duckduckgo.com",
                        allow_system_fallback: true,
                      });
                      await load("firefox");
                      triggerBurst(2600);
                    }, { button: e.currentTarget, failed: "Could not boot system Firefox" }),
                  }, "▶ Boot System Firefox") : null,
                ),
                h("div", { class: "mono" },
                  rt.system_is_snap
                    ? "Your Linux system Firefox is a Snap sandbox, so Catbot downloads its own standalone official Mozilla Firefox (~90 MB) into Catbot's folder with zero Snap conflicts."
                    : "Downloads official standalone Mozilla Firefox directly into Catbot's folder with an isolated profile (never touches your personal Firefox)."),
              ),

          rt.runtime_dir ? h("div", { class: "mono ff-meta-path" }, `Runtime: ${rt.runtime_dir}`) : null,
        ),
      );
    }

    function drawRunning(ff) {
      if (!urlEditing && ff.url && urlInput.value !== ff.url) {
        urlInput.value = ff.url;
      }

      const tabs = ff.tabs || [];
      const tabStrip = h("div", { class: "ff-tabs" },
        tabs.map((t) => h("div", {
          class: `ff-tab ${t.active ? "active" : ""}`,
          title: t.url || t.title,
          onclick: () => attempt(async () => {
            await post("/rpc/v1/firefox/tabs/switch", { handle: t.handle });
            await load("firefox");
            triggerBurst(1500);
          }, { failed: "Could not switch tab" }),
        },
          h("span", { class: "ff-tab-title" }, t.title || "New Tab"),
          tabs.length > 1 ? h("button", {
            class: "ff-tab-close",
            title: "Close tab",
            onclick: (e) => {
              e.stopPropagation();
              attempt(async () => {
                await post("/rpc/v1/firefox/tabs/close", { handle: t.handle });
                await load("firefox");
                triggerBurst(1500);
              }, { failed: "Could not close tab" });
            },
          }, "×") : null)),
        h("button", {
          class: "ff-tab-add",
          title: "New tab",
          onclick: () => attempt(async () => {
            await post("/rpc/v1/firefox/tabs/new", { url: "https://duckduckgo.com" });
            await load("firefox");
            triggerBurst(2000);
          }, { failed: "Could not open tab" }),
        }, "+"),
      );

      const toolbar = h("div", { class: "ff-toolbar" },
        h("button", {
          class: "icon-btn",
          title: "Back",
          onclick: () => attempt(async () => {
            await post("/rpc/v1/firefox/back");
            await load("firefox");
            triggerBurst(1800);
          }, { failed: "Back failed" }),
        }, "←"),
        h("button", {
          class: "icon-btn",
          title: "Forward",
          onclick: () => attempt(async () => {
            await post("/rpc/v1/firefox/forward");
            await load("firefox");
            triggerBurst(1800);
          }, { failed: "Forward failed" }),
        }, "→"),
        h("button", {
          class: "icon-btn",
          title: "Reload",
          onclick: () => attempt(async () => {
            await post("/rpc/v1/firefox/reload");
            await load("firefox");
            triggerBurst(2200);
          }, { failed: "Reload failed" }),
        }, "↻"),
        navForm,
        ff.last_actor && ff.last_actor !== "user"
          ? h("span", { class: "pill pill-ok ff-actor-pill", title: "Controlled by bot" }, ff.last_actor)
          : null,
        h("button", {
          class: "btn btn-sm",
          title: "Open current page in a full native Firefox window",
          onclick: (e) => attempt(() => post("/rpc/v1/firefox/popout", { url: ff.url }), {
            button: e.currentTarget,
            failed: "Pop-out failed",
            done: "Opened in Firefox window.",
          }),
        }, "↗"),
        h("button", {
          class: "btn btn-sm btn-danger",
          title: "Stop Catbot Firefox",
          onclick: (e) => attempt(async () => {
            await post("/rpc/v1/firefox/stop");
            await load("firefox");
          }, { button: e.currentTarget, failed: "Stop failed" }),
        }, "■"),
      );

      fill(chromeEl, tabStrip, toolbar);
      if (stageEl.firstChild !== viewportWrap) {
        fill(stageEl, viewportWrap);
      }
      scheduleFrame(120);
    }

    function draw() {
      const ff = state.firefox;
      if (ff?.running) drawRunning(ff);
      else drawSetup(ff);
    }

    watch("firefox", () => {
      draw();
      if (state.firefox?.running) {
        triggerBurst(1400);
      }
    });
    draw();
  },
};
