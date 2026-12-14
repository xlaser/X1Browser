// X1Browser 页内自动化引擎 v1（可移植 JS，零平台代码）。
// 设计：docs/automation-design.md（审定稿 v2）。分层：clock / trace / locator / ops / flow。
// 由桥接层装配注入：bundle + LB.boot(meta, (function(){ "use strict"; <清单body> })())。
// 时钟可注入：测试在 DocumentStart 置 window.__lbClockShim 接管节奏（离屏 WebKit 挂起 DOM timer）。
(function () {
  "use strict";
  if (window.__lbAutoEngine) return; // 每文档一份
  window.__lbAutoEngine = 1;
  var ENGINE_VERSION = 1;
  var LB = {};
  window.LB = LB;

  // ---- clock：只负责引擎节奏；页面状态永远实时读 DOM ----
  LB.clock = window.__lbClockShim || {
    now: function () { return Date.now(); },
    setTimeout: function (fn, ms) { return setTimeout(fn, ms); },
    setInterval: function (fn, ms) { return setInterval(fn, ms); },
    clear: function (id) { clearTimeout(id); clearInterval(id); }
  };

  // ---- trace：扁平 JSON 经消息回传 native 环缓 ----
  function post(obj) {
    try {
      var s = JSON.stringify(obj);
      if (window.webkit && window.webkit.messageHandlers && window.webkit.messageHandlers.lbAutoMsg) {
        window.webkit.messageHandlers.lbAutoMsg.postMessage(s);
      } else if (window.chrome && window.chrome.webview) {
        window.chrome.webview.postMessage(s);
      }
    } catch (e) { /* 回传失败不拖死引擎 */ }
  }
  var META = null;
  function trace(e) {
    var base = { ch: "trace", tMs: LB.clock.now(), engine: ENGINE_VERSION, origin: location.origin };
    if (META) { base.manifest = META.id; base.version = META.version; }
    for (var k in e) base[k] = e[k];
    post(base);
  }
  LB.trace = trace;

  function Err(kind, msg) { var e = new Error(msg || kind); e.lbKind = kind; return e; }
  function kindOf(e) { return (e && e.lbKind) || "EngineFault"; }

  // ---- 域名匹配（与 native 白名单同语义：*.base 含本身与子域）----
  function hostAllowed(host, rules) {
    host = (host || "").toLowerCase();
    for (var i = 0; i < rules.length; i++) {
      var r = rules[i];
      if (r.indexOf("*.") === 0) {
        var b = r.slice(2);
        if (host === b || host.endsWith("." + b)) return true;
      } else if (host === r) return true;
    }
    return false;
  }

  // ---- locator：fallback≤3 + frame 作用域；快照仅决策/trace ----
  function frameDoc(spec) {
    var doc = document;
    var chain = (spec && spec.frame && spec.frame !== "top") ? spec.frame : [];
    for (var i = 0; i < chain.length; i++) {
      var f = doc.querySelector(chain[i]);
      if (!f) throw Err("FrameGone", "iframe missing: " + chain[i]);
      var d = null;
      try { d = f.contentDocument; } catch (e) { throw Err("FrameGone", "cross-origin: " + chain[i]); }
      if (!d) throw Err("FrameGone", "cross-origin or unloaded: " + chain[i]);
      doc = d;
    }
    return doc;
  }
  function queryOne(doc, spec) {
    if (spec.css) return doc.querySelector(spec.css);
    if (spec.text) {
      var els = doc.querySelectorAll("button, a, [role=button], span, div");
      for (var i = 0; i < els.length; i++) {
        var t = (els[i].textContent || "").trim();
        if (t && t.length <= 40 && t.indexOf(spec.text) >= 0) return els[i];
      }
    }
    return null;
  }
  function visible(el) { return !!(el.offsetParent || el.getClientRects().length); }
  LB.locator = {
    resolve: function (spec) {
      var chain = [spec].concat(spec.fallback || []);
      if (chain.length > 4) throw Err("ManifestInvalid", "fallback>3");
      var last = null;
      for (var i = 0; i < chain.length; i++) {
        var s = i === 0 ? spec : Object.assign({}, chain[i], { frame: chain[i].frame || spec.frame });
        var doc;
        try { doc = frameDoc(s); } catch (e) { last = e; continue; }
        var el = queryOne(doc, s);
        if (el) return { el: el, doc: doc, via: i };
        last = Err("LocatorMiss", "no match: " + (s.css || s.text || "?"));
      }
      throw last || Err("LocatorMiss", "empty spec");
    },
    snapshot: function (specs) {
      var out = {};
      for (var k in specs) {
        try {
          var r = LB.locator.resolve(specs[k]);
          var o = { found: true, visible: visible(r.el), text: (r.el.textContent || "").trim().slice(0, 80) };
          if (r.el.tagName === "VIDEO") {
            o.video = { ended: !!r.el.ended, paused: !!r.el.paused, t: r.el.currentTime, d: r.el.duration };
          }
          out[k] = o;
        } catch (e) { out[k] = { found: false, error: kindOf(e) }; }
      }
      return out;
    }
  };

  // ---- ops：原子 check-and-act（定位→前置校验→动作→后置断言，同一次执行闭环）----
  LB.ops = {
    act: function (spec, action, payload) {
      if (window.__lbAutoStop) throw Err("PolicyDenied", "stopped");
      var t0 = LB.clock.now();
      var r = LB.locator.resolve(spec);
      var el = r.el;
      if (action !== "playIfPaused" && !visible(el)) throw Err("ActFailed", "not visible");
      if (action === "click") {
        el.click();
      } else if (action === "check") {
        el.checked = true;
        el.dispatchEvent(new Event("change", { bubbles: true }));
        if (!el.checked) throw Err("ActFailed", "check not applied");
      } else if (action === "type") {
        el.value = payload == null ? "" : String(payload);
        el.dispatchEvent(new Event("input", { bubbles: true }));
        if (el.value !== (payload == null ? "" : String(payload))) throw Err("ActFailed", "type not applied");
      } else if (action === "playIfPaused") {
        if (el.paused && !el.ended) {
          el.muted = true;
          var p = el.play();
          if (p && p.catch) p.catch(function () {});
        }
      } else {
        throw Err("ActFailed", "unknown action: " + action);
      }
      return { ok: true, via: r.via, durMs: LB.clock.now() - t0 };
    },
    ls: {
      get: function (k) { try { return localStorage.getItem(k); } catch (e) { return null; } },
      set: function (k, v) { try { localStorage.setItem(k, v); } catch (e) {} },
      all: function () {
        var o = {};
        try { for (var i = 0; i < localStorage.length; i++) { var k = localStorage.key(i); o[k] = localStorage.getItem(k); } } catch (e) {}
        return o;
      }
    }
  };

  // ---- flow：tick 驱动的步骤状态机（六节点固定语义，无表达式引擎）----
  var DEFAULT_RETRY = { LocatorMiss: 2, WaitTimeout: 2, ActFailed: 1, HookFailed: 1 };
  var M = null, PARAMS = null, STACK = [], TIMER = null, LAST_ACT = 0, STOPPED = false;

  function pathStr() {
    return STACK.map(function (f) { return f.i; }).join(".");
  }
  function cur() { return STACK[STACK.length - 1]; }
  function advance() {
    var f = cur();
    if (!f) return;
    f.i++;
    f.retry = 0;
    f.wait = null;
    while (STACK.length && cur().i >= cur().steps.length) {
      STACK.pop();
      if (STACK.length) { cur().i++; cur().retry = 0; cur().wait = null; }
    }
  }
  function resetStack(note) {
    STACK = [{ steps: M.steps, i: 0, retry: 0, wait: null }];
    if (note) trace({ step: "-", action: "reset", note: note });
  }
  function stopEngine() {
    STOPPED = true;
    if (TIMER != null) LB.clock.clear(TIMER);
  }
  function specOf(target) {
    if (typeof target === "string") {
      var s = M.locators[target];
      if (!s) throw Err("ManifestInvalid", "unknown locator: " + target);
      return s;
    }
    return target;
  }
  // 内联定位器 {var} 占位插值（css/text 取自 ctx；设计 §5.3 v2.1）
  function expandSpec(spec) {
    var out = Object.assign({}, spec);
    ["css", "text"].forEach(function (k) {
      if (typeof out[k] === "string") {
        out[k] = out[k].replace(/\{([A-Za-z_][A-Za-z0-9_]*)\}/g, function (_, name) {
          var v = CTX[name];
          return v == null ? "" : String(v);
        });
      }
    });
    return out;
  }
  function onceKey(key) { return "__lbOnce_" + META.id + "_" + key; }
  function onceDone(key) {
    try { return sessionStorage.getItem(onceKey(key)) === "1"; } catch (e) { return false; }
  }
  function onceMark(key) {
    try { sessionStorage.setItem(onceKey(key), "1"); } catch (e) {}
  }
  function callHook(name, args) {
    var fn = M.hooks && M.hooks[name];
    if (typeof fn !== "function") throw Err("HookFailed", "no hook: " + name);
    var resolved = (args || []).map(function (a) {
      if (a && typeof a === "object") {
        if (a.snapshotText) {
          var s = LB.locator.snapshot({ x: specOf(a.snapshotText) }).x;
          return s.found ? s.text : "";
        }
        if (a.var) return CTX[a.var];
      }
      return a;
    });
    return fn.apply(null, resolved);
  }
  var CTX = {};
  function condTrue(cond) {
    if (!cond) return true;
    if (cond.present) {
      var s = LB.locator.snapshot({ x: specOf(cond.present) }).x;
      return !!s.found;
    }
    if (cond.videoEnded) {
      var v = LB.locator.snapshot({ x: specOf(cond.videoEnded) }).x;
      return !!(v.video && v.video.ended);
    }
    if (cond.hook) return !!callHook(cond.hook, cond.args);
    return false;
  }
  function failOrRetry(node, e) {
    var kind = kindOf(e);
    var f = cur();
    var limit = (node && node.retry != null) ? node.retry : (DEFAULT_RETRY[kind] || 0);
    trace({ step: pathStr(), action: node ? node.do : "?", error: kind, note: String(e.message || "").slice(0, 120), durMs: 0 });
    if (kind === "PolicyDenied" || kind === "ManifestInvalid") { stopEngine(); return; }
    if (kind === "FrameGone") { advance(); return; }
    if (f.retry < limit) { f.retry++; return; } // 下一拍重试
    advance(); // 预算尽：跳过本步
  }
  function tick() {
    if (STOPPED || window.__lbAutoStop) { stopEngine(); return; }
    if (!hostAllowed(location.hostname, META.matches)) { stopEngine(); trace({ step: "-", action: "stop", note: "origin-left" }); return; }
    try {
      var f = cur();
      if (!f) { resetStack(); return; } // loop 跑完一圈：重新开始
      var node = f.steps[f.i];
      if (!node) { advance(); return; }
      if (node.do === "loop") {
        STACK.push({ steps: node.body || [], i: 0, retry: 0, wait: null });
        return;
      }
      if (node.do === "branch") {
        var yes = false;
        try { yes = condTrue(node.if); } catch (e) { failOrRetry(node, e); return; }
        if (yes && node.then) STACK.push({ steps: node.then, i: 0, retry: 0, wait: null });
        else advance();
        return;
      }
      if (node.do === "wait") {
        if (!f.wait) {
          f.wait = { deadline: LB.clock.now() + (node.ms || 0) };
        }
        var ok = false;
        if (node.ms != null && !node.present && !node.videoEnded) ok = LB.clock.now() >= f.wait.deadline;
        else {
          try { ok = condTrue(node); } catch (e) { failOrRetry(node, e); return; }
        }
        if (ok) { advance(); return; }
        if (LB.clock.now() >= f.wait.deadline + (node.ms ? 0 : (PARAMS.waitTimeoutMs || 8000))) {
          failOrRetry(node, Err("WaitTimeout", "wait expired"));
        }
        return;
      }
      if (node.do === "hook") {
        try {
          var v = callHook(node.call, node.args);
          if (node.into) CTX[node.into] = v;
          trace({ step: pathStr(), action: "hook:" + node.call, durMs: 0 });
          advance();
        } catch (e) { failOrRetry(node, e); }
        return;
      }
      if (node.do === "act") {
        if (node.once && onceDone(node.once)) { advance(); return; }
        var now = LB.clock.now();
        if (now - LAST_ACT < (PARAMS.minActIntervalMs || 0)) return; // 限速：下一拍再试
        try {
          var payload = node.valueFrom ? CTX[node.valueFrom] : node.value;
          var r = LB.ops.act(expandSpec(specOf(node.target)), node.action || "click", payload);
          LAST_ACT = now;
          if (node.once) onceMark(node.once);
          trace({ step: pathStr(), action: node.action || "click", locatorVia: r.via, durMs: r.durMs });
          advance();
        } catch (e) { failOrRetry(node, e); }
        return;
      }
      // 未知节点：清单问题，trace 后跳过
      trace({ step: pathStr(), action: String(node.do), error: "ManifestInvalid", note: "unknown node" });
      advance();
    } catch (e) {
      trace({ step: pathStr(), action: "tick", error: "EngineFault", note: String(e && e.message || e).slice(0, 120) });
      stopEngine();
    }
  }

  // ---- SPA 同域路由：取消在飞 wait、重置相位；once 保留（sessionStorage）----
  function hookHistory() {
    ["pushState", "replaceState"].forEach(function (m) {
      var orig = history[m];
      if (typeof orig !== "function") return;
      history[m] = function () {
        var r = orig.apply(this, arguments);
        resetStack("route-change");
        return r;
      };
    });
    window.addEventListener("popstate", function () { resetStack("route-change"); });
    window.addEventListener("hashchange", function () { resetStack("route-change"); });
  }

  LB.boot = function (meta, manifest) {
    META = meta || { id: 0, version: 0, matches: [] };
    var bad = null;
    if (!manifest || typeof manifest !== "object") bad = "not an object";
    else if (!manifest.locators || typeof manifest.locators !== "object") bad = "missing locators";
    else if (!Array.isArray(manifest.steps)) bad = "missing steps";
    if (bad) { trace({ step: "-", action: "boot", error: "ManifestInvalid", note: bad }); return; }
    M = manifest;
    PARAMS = M.params || {};
    CTX = {};
    resetStack();
    hookHistory();
    // hooks.custom 整体接管（一等公民代码钩子）
    if (M.hooks && typeof M.hooks.custom === "function") {
      try {
        M.hooks.custom({ snapshot: LB.locator.snapshot, act: LB.ops.act, ls: LB.ops.ls, ctx: CTX, trace: trace, stop: stopEngine, clock: LB.clock });
      } catch (e) { trace({ step: "-", action: "hooks.custom", error: "HookFailed", note: String(e.message || "").slice(0, 120) }); }
      return;
    }
    TIMER = LB.clock.setInterval(tick, PARAMS.tickMs || 1000);
    trace({ step: "-", action: "boot", note: "engine v" + ENGINE_VERSION });
  };
  LB.stop = stopEngine;
})();