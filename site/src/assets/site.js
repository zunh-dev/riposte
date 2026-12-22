(function () {
  "use strict";

  var themeApi = window.__riposteTheme;
  var darkQuery = window.matchMedia ? window.matchMedia("(prefers-color-scheme: dark)") : null;
  var wideQuery = window.matchMedia ? window.matchMedia("(min-width: 768px)") : null;
  var reducedMotionQuery = window.matchMedia
    ? window.matchMedia("(prefers-reduced-motion: reduce)")
    : null;

  function resolvedPolarity() {
    var attr = document.documentElement.getAttribute("data-resolved-theme");
    if (attr === "dark" || attr === "light") return attr;
    return darkQuery && darkQuery.matches ? "dark" : "light";
  }

  function isWideViewport() {
    return wideQuery ? wideQuery.matches : window.innerWidth >= 768;
  }

  function isReducedMotion() {
    return Boolean(reducedMotionQuery && reducedMotionQuery.matches);
  }

  /* Polite live announcement region */
  var liveRegion = document.createElement("div");
  liveRegion.className = "live-status-region";
  liveRegion.setAttribute("role", "status");
  liveRegion.setAttribute("aria-live", "polite");
  liveRegion.setAttribute("aria-atomic", "true");
  document.body.appendChild(liveRegion);

  function announce(message) {
    liveRegion.textContent = "";
    window.setTimeout(function () {
      liveRegion.textContent = message;
    }, 20);
  }

  /* Sync theme-aware <picture> elements & full-size links */
  function syncMediaForTheme(choice, polarity) {
    var pictures = document.querySelectorAll("picture[data-theme-picture]");
    for (var i = 0; i < pictures.length; i++) {
      var pic = pictures[i];
      var wideDark = pic.getAttribute("data-wide-dark");
      var wideLight = pic.getAttribute("data-wide-light");
      var narrowDark = pic.getAttribute("data-narrow-dark");
      var narrowLight = pic.getAttribute("data-narrow-light");
      var sources = pic.querySelectorAll("source");
      var img = pic.querySelector("img");

      if (narrowDark && narrowLight) {
        for (var j = 0; j < sources.length; j++) {
          var src = sources[j];
          var role = src.getAttribute("data-source-role");
          if (choice === "system") {
            if (role === "wide-dark") {
              src.media = "(min-width: 768px) and (prefers-color-scheme: dark)";
              src.srcset = wideDark;
            } else if (role === "wide-light") {
              src.media = "(min-width: 768px)";
              src.srcset = wideLight;
            } else if (role === "narrow-dark") {
              src.media = "(prefers-color-scheme: dark)";
              src.srcset = narrowDark;
            }
          } else {
            var isDark = polarity === "dark";
            if (role === "wide-dark") {
              src.media = "(min-width: 768px)";
              src.srcset = isDark ? wideDark : wideLight;
            } else if (role === "wide-light") {
              src.media = "not all";
            } else if (role === "narrow-dark") {
              src.media = "all";
              src.srcset = isDark ? narrowDark : narrowLight;
            }
          }
        }
        if (img) {
          img.src = choice === "dark" ? narrowDark : narrowLight;
        }
      } else if (wideDark && wideLight) {
        if (sources.length > 0) {
          if (choice === "system") {
            sources[0].media = "(prefers-color-scheme: dark)";
            sources[0].srcset = wideDark;
          } else {
            sources[0].media = "all";
            sources[0].srcset = polarity === "dark" ? wideDark : wideLight;
          }
        }
        if (img) {
          img.src = choice === "dark" ? wideDark : wideLight;
        }
      }
    }

    var wide = isWideViewport();
    var links = document.querySelectorAll("a[data-fullsize-link]");
    for (var k = 0; k < links.length; k++) {
      var link = links[k];
      var wideHref = polarity === "dark" ? link.getAttribute("data-href-dark") : link.getAttribute("data-href-light");
      var narrowHref = polarity === "dark" ? link.getAttribute("data-narrow-href-dark") : link.getAttribute("data-narrow-href-light");
      var targetHref = !wide && narrowHref ? narrowHref : wideHref;
      if (targetHref) link.setAttribute("href", targetHref);
    }

    var videoLinks = document.querySelectorAll("a[data-video-link]");
    for (var m = 0; m < videoLinks.length; m++) {
      var vlink = videoLinks[m];
      var vhref = polarity === "dark" ? vlink.getAttribute("data-href-dark") : vlink.getAttribute("data-href-light");
      if (vhref) vlink.setAttribute("href", vhref);
    }
  }

  /* 1. Theme selector */
  var themeListeners = [];
  (function initThemeControl() {
    var selects = document.querySelectorAll("[data-theme-select]");
    if (!selects.length || !themeApi) return;

    var currentChoice = themeApi.choice || "system";

    function updateChoice(nextChoice, persist) {
      currentChoice = nextChoice === "dark" || nextChoice === "light" ? nextChoice : "system";
      themeApi.choice = currentChoice;
      if (persist) {
        try {
          if (currentChoice === "system") {
            window.localStorage.removeItem(themeApi.key);
          } else {
            window.localStorage.setItem(themeApi.key, currentChoice);
          }
        } catch (_) {
          /* Storage denied: retain choice in memory */
        }
      }
      var polarity = themeApi.apply(currentChoice);
      for (var i = 0; i < selects.length; i++) {
        selects[i].value = currentChoice;
      }
      syncMediaForTheme(currentChoice, polarity);
      for (var j = 0; j < themeListeners.length; j++) {
        themeListeners[j](currentChoice, polarity);
      }
    }

    for (var i = 0; i < selects.length; i++) {
      var select = selects[i];
      var wrapper = select.closest(".theme-control");
      if (wrapper) wrapper.hidden = false;
      select.value = currentChoice;
      select.addEventListener("change", function (event) {
        updateChoice(event.target.value, true);
      });
    }

    if (darkQuery && typeof darkQuery.addEventListener === "function") {
      darkQuery.addEventListener("change", function () {
        if (currentChoice === "system") {
          updateChoice("system", false);
        }
      });
    }

    if (wideQuery && typeof wideQuery.addEventListener === "function") {
      wideQuery.addEventListener("change", function () {
        syncMediaForTheme(currentChoice, resolvedPolarity());
      });
    }

    syncMediaForTheme(currentChoice, resolvedPolarity());
  })();

  /* 2. Mobile menu disclosure */
  (function initMobileMenu() {
    var menu = document.querySelector("[data-mobile-menu]");
    if (!menu) return;
    var summary = menu.querySelector("summary");

    menu.addEventListener("keydown", function (event) {
      if (event.key === "Escape" && menu.open) {
        event.preventDefault();
        menu.open = false;
        if (summary) summary.focus();
      }
    });

    menu.addEventListener("click", function (event) {
      var anchor = event.target.closest("a");
      if (anchor && menu.open) {
        menu.open = false;
      }
    });
  })();

  /* 3. HTTPS-gated Copy buttons */
  (function initCopyButtons() {
    var canWrite = Boolean(
      window.isSecureContext &&
      navigator.clipboard &&
      typeof navigator.clipboard.writeText === "function"
    );
    if (!canWrite) return;

    var scopes = document.querySelectorAll("[data-copy-scope]");
    for (var i = 0; i < scopes.length; i++) {
      (function (scope) {
        var btn = scope.querySelector("[data-copy-btn]");
        var code = scope.querySelector("[data-copy-text]");
        if (!btn || !code) return;
        btn.hidden = false;
        var timer = null;

        btn.addEventListener("click", function () {
          var text = code.textContent || "";
          navigator.clipboard.writeText(text).then(
            function () {
              if (timer) window.clearTimeout(timer);
              btn.textContent = "Copied";
              btn.setAttribute("data-copied", "true");
              announce("Copied");
              timer = window.setTimeout(function () {
                btn.textContent = "Copy";
                btn.removeAttribute("data-copied");
              }, 2000);
            },
            function () {
              if (window.getSelection && document.createRange) {
                var range = document.createRange();
                range.selectNodeContents(code);
                var sel = window.getSelection();
                if (sel) {
                  sel.removeAllRanges();
                  sel.addRange(range);
                }
              }
              announce("Copy unavailable. Select and copy the command.");
            }
          );
        });
      })(scopes[i]);
    }
  })();

  /* Shared helper for ARIA manual-activation tablist keyboard navigation */
  function attachManualTabKeyboard(tabs, onActivate) {
    for (var i = 0; i < tabs.length; i++) {
      (function (index) {
        tabs[index].addEventListener("keydown", function (event) {
          var next = -1;
          if (event.key === "ArrowRight") {
            next = (index + 1) % tabs.length;
          } else if (event.key === "ArrowLeft") {
            next = (index - 1 + tabs.length) % tabs.length;
          } else if (event.key === "Home") {
            next = 0;
          } else if (event.key === "End") {
            next = tabs.length - 1;
          } else if (event.key === "Enter" || event.key === " ") {
            event.preventDefault();
            onActivate(index);
            return;
          }
          if (next !== -1) {
            event.preventDefault();
            tabs[next].focus();
          }
        });
      })(i);
    }
  }

  /* 4. Install method tabs with fragment & Back/Forward history contract */
  var installTabsApi = null;
  (function initInstallTabs() {
    var root = document.querySelector("[data-install-tabs]");
    if (!root) return;
    var spread = root.closest(".opening-spread");
    var nav = root.querySelector("[data-tab-list]");
    var links = Array.prototype.slice.call(nav.querySelectorAll("[data-tab-for]"));
    var panels = Array.prototype.slice.call(root.querySelectorAll("[data-tab-panel]"));
    var methodIds = links.map(function (el) {
      return el.getAttribute("data-tab-for");
    });

    nav.setAttribute("role", "tablist");
    var tabButtons = [];
    for (var i = 0; i < links.length; i++) {
      var id = methodIds[i];
      var btn = document.createElement("button");
      btn.type = "button";
      btn.className = "method-tab";
      btn.id = "tab-" + id;
      btn.setAttribute("role", "tab");
      btn.setAttribute("aria-controls", id);
      btn.setAttribute("data-tab-for", id);
      btn.textContent = links[i].textContent;
      nav.replaceChild(btn, links[i]);
      tabButtons.push(btn);

      var panel = root.querySelector('[data-tab-panel="' + id + '"]');
      if (panel) {
        panel.setAttribute("role", "tabpanel");
        panel.setAttribute("aria-labelledby", btn.id);
      }
    }

    var activeId = "installer";
    var initialized = false;

    function selectMethod(id, pushHistory) {
      if (methodIds.indexOf(id) === -1) return;
      var changed = initialized && id !== activeId;
      var navTop = pushHistory && spread ? nav.getBoundingClientRect().top : null;
      activeId = id;
      if (changed) {
        root.setAttribute("data-tabs-ready", "true");
      }
      if (spread) spread.toggleAttribute("data-compact-install", id !== "manual");
      for (var j = 0; j < tabButtons.length; j++) {
        var tid = methodIds[j];
        var selected = tid === activeId;
        tabButtons[j].setAttribute("aria-selected", selected ? "true" : "false");
        tabButtons[j].setAttribute("tabindex", selected ? "0" : "-1");
      }
      for (var k = 0; k < panels.length; k++) {
        var pid = panels[k].getAttribute("data-tab-panel");
        panels[k].hidden = pid !== activeId;
      }
      if (pushHistory) {
        var targetHash = "#" + activeId;
        if (window.location.hash !== targetHash && window.history && window.history.pushState) {
          window.history.pushState({ installMethod: activeId }, "", targetHash);
        }
        /* Keep the tab row anchored immediately even when smooth anchor scrolling is enabled. */
        if (navTop !== null) {
          var delta = nav.getBoundingClientRect().top - navTop;
          if (Math.abs(delta) > 1) {
            try {
              window.scrollBy({ top: delta, behavior: "instant" });
            } catch (_) {
              window.scrollBy(0, delta);
            }
          }
        }
      }
    }

    function methodForHash(rawHash) {
      var clean = (rawHash || "").replace(/^#/, "");
      if (clean === "" || clean === "install") return "installer";
      if (methodIds.indexOf(clean) !== -1) return clean;
      var target = document.getElementById(clean);
      if (target) {
        var insidePanel = target.closest("[data-tab-panel]");
        if (insidePanel) return insidePanel.getAttribute("data-tab-panel");
      }
      return null;
    }

    function syncFromHash(scrollIfTargeted) {
      var rawHash = window.location.hash || "";
      var resolved = methodForHash(rawHash);
      if (resolved) {
        selectMethod(resolved, false);
        if (scrollIfTargeted && rawHash && rawHash !== "#") {
          var target = document.getElementById(rawHash.slice(1));
          if (target && typeof target.scrollIntoView === "function") {
            target.scrollIntoView();
          }
        }
      }
    }

    for (var m = 0; m < tabButtons.length; m++) {
      (function (index) {
        tabButtons[index].addEventListener("click", function () {
          selectMethod(methodIds[index], true);
        });
      })(m);
    }

    attachManualTabKeyboard(tabButtons, function (index) {
      selectMethod(methodIds[index], true);
    });

    window.addEventListener("hashchange", function () {
      syncFromHash(true);
    });

    window.addEventListener("popstate", function () {
      var hash = (window.location.hash || "").replace(/^#/, "");
      var shouldScroll = hash !== "" && hash !== "install";
      syncFromHash(shouldScroll);
    });

    var initialHash = (window.location.hash || "").replace(/^#/, "");
    var initial = methodForHash(window.location.hash) || "installer";
    selectMethod(initial, false);
    initialized = true;
    if (initialHash && initialHash !== "install" && methodForHash(window.location.hash)) {
      var initialTarget = document.getElementById(initialHash);
      if (initialTarget && typeof initialTarget.scrollIntoView === "function") {
        initialTarget.scrollIntoView();
      }
    }

    installTabsApi = {
      revealForTarget: function (element) {
        if (!element) return;
        var panel = element.closest("[data-tab-panel]");
        if (panel) {
          selectMethod(panel.getAttribute("data-tab-panel"), false);
        }
      }
    };
    window.__riposteInstallTabs = installTabsApi;
  })();

  /* 5. Phone step switcher (P1 -> P2 -> P3, no URL changes) */
  (function initPhoneSteppers() {
    var steppers = document.querySelectorAll("[data-phone-stepper]");
    for (var s = 0; s < steppers.length; s++) {
      (function (stepper) {
        var tablist = stepper.querySelector("[data-step-tablist]");
        var tabs = Array.prototype.slice.call(stepper.querySelectorAll("[data-step-tab]"));
        var panels = Array.prototype.slice.call(stepper.querySelectorAll("[data-step-panel]"));
        if (!tablist || tabs.length !== panels.length || !tabs.length) return;

        stepper.setAttribute("data-enhanced", "true");
        tablist.hidden = false;
        tablist.setAttribute("role", "tablist");

        for (var i = 0; i < tabs.length; i++) {
          var stepName = tabs[i].getAttribute("data-step-tab");
          var tabId = "phone-step-tab-" + s + "-" + stepName;
          var panelId = "phone-step-panel-" + s + "-" + stepName;
          tabs[i].id = tabId;
          tabs[i].setAttribute("role", "tab");
          tabs[i].setAttribute("aria-controls", panelId);
          panels[i].id = panelId;
          panels[i].setAttribute("role", "tabpanel");
          panels[i].setAttribute("aria-labelledby", tabId);
        }

        var activeIndex = -1;
        var initialized = false;

        function selectStep(index) {
          if (index === activeIndex) return;
          if (initialized) {
            stepper.setAttribute("data-stepper-ready", "true");
          }
          activeIndex = index;
          for (var j = 0; j < tabs.length; j++) {
            var active = j === index;
            tabs[j].setAttribute("aria-selected", active ? "true" : "false");
            tabs[j].setAttribute("tabindex", active ? "0" : "-1");
            panels[j].hidden = !active;
          }
        }

        for (var k = 0; k < tabs.length; k++) {
          (function (index) {
            tabs[index].addEventListener("click", function () {
              selectStep(index);
            });
          })(k);
        }

        attachManualTabKeyboard(tabs, selectStep);
        selectStep(0);
        initialized = true;
      })(steppers[s]);
    }
  })();

  /* 6. User-initiated 12-second Board Walkthrough video */
  (function initBoardFilm() {
    var container = document.querySelector("[data-board-film]");
    if (!container) return;

    var stage = container.querySelector("[data-film-stage]");
    var picture = stage ? stage.querySelector("picture") : null;
    var trigger = container.querySelector("[data-film-trigger]");
    var closeBtn = container.querySelector("[data-film-close]");
    var statusText = container.querySelector("[data-film-status]");
    var transcriptId = container.getAttribute("data-transcript-id") || "";
    var probe = document.createElement("video");
    var supportsH264 = Boolean(
      probe &&
      typeof probe.canPlayType === "function" &&
      probe.canPlayType('video/mp4; codecs="avc1.640032"') !== ""
    );

    if (!stage || !picture || !trigger || !closeBtn || !supportsH264) return;

    var activeVideo = null;

    function updateTriggerVisibility() {
      var allowed = isWideViewport() && !isReducedMotion();
      trigger.hidden = !allowed || Boolean(activeVideo);
    }

    function stopFilm(returnFocus, message) {
      if (activeVideo) {
        try {
          activeVideo.pause();
        } catch (_) {
          /* ignore */
        }
        activeVideo.removeAttribute("src");
        activeVideo.load();
        if (activeVideo.parentNode) activeVideo.parentNode.removeChild(activeVideo);
        activeVideo = null;
      }
      picture.hidden = false;
      closeBtn.hidden = true;
      updateTriggerVisibility();
      if (statusText) {
        statusText.textContent = message || "";
        statusText.hidden = !message;
      }
      if (returnFocus && !trigger.hidden) {
        trigger.focus();
      }
    }

    function startFilm() {
      if (!isWideViewport() || isReducedMotion()) return;
      if (statusText) {
        statusText.textContent = "";
        statusText.hidden = true;
      }
      var polarity = resolvedPolarity();
      var src = polarity === "dark" ? "/assets/answer-dark.mp4" : "/assets/answer-light.mp4";
      var poster = polarity === "dark" ? "/assets/board-dark.png" : "/assets/board-light.png";

      var video = document.createElement("video");
      video.className = "shot-video";
      video.controls = true;
      video.muted = true;
      video.playsInline = true;
      video.preload = "none";
      video.width = 2256;
      video.height = 1436;
      video.poster = poster;
      video.setAttribute(
        "aria-label",
        "12-second terminal walkthrough showing a reply to Antigravity moving API-408 out of Needs you."
      );
      if (transcriptId) {
        video.setAttribute("aria-describedby", transcriptId);
      }

      video.addEventListener("error", function () {
        stopFilm(true, "Walkthrough video could not load. Read the walkthrough below.");
      });

      video.src = src;
      picture.hidden = true;
      stage.appendChild(video);
      activeVideo = video;
      trigger.hidden = true;
      closeBtn.hidden = false;
      video.focus();

      var playPromise = video.play();
      if (playPromise && typeof playPromise.catch === "function") {
        playPromise.catch(function () {
          /* Playback denied: retain native controls */
        });
      }
    }

    trigger.addEventListener("click", startFilm);
    closeBtn.addEventListener("click", function () {
      stopFilm(true, "");
    });

    document.addEventListener("visibilitychange", function () {
      if (document.hidden && activeVideo) {
        stopFilm(false, "");
      }
    });

    themeListeners.push(function () {
      if (activeVideo) stopFilm(false, "");
    });

    if (wideQuery && typeof wideQuery.addEventListener === "function") {
      wideQuery.addEventListener("change", function () {
        if (activeVideo && !isWideViewport()) {
          stopFilm(false, "");
        }
        updateTriggerVisibility();
      });
    }

    if (reducedMotionQuery && typeof reducedMotionQuery.addEventListener === "function") {
      reducedMotionQuery.addEventListener("change", function () {
        if (activeVideo && isReducedMotion()) {
          stopFilm(false, "");
        }
        updateTriggerVisibility();
      });
    }

    updateTriggerVisibility();
  })();
})();
