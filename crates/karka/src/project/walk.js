// Goes through the frames in FRAMES without painting, and reports a hash of what the page holds at
// each (see project/pieces.rs). Two frames with one hash are one picture, so a frame whose page has
// something its HTML does not tell (a canvas, a scrolled element) gets null instead.
// It runs before the scenes' modules, so it sees what they do.
(() => {
  const frames = FRAMES.flatMap(([from, to]) => Array.from({ length: to - from }, (_, i) => from + i));

  // Once one of these is used, no later frame's HTML is the whole picture.
  let hidden = false;
  const watch = (on, names, kinds = ["value", "set"]) => {
    for (const name of names) {
      const was = on && Object.getOwnPropertyDescriptor(on, name);
      if (!was?.configurable) continue;
      const now = { ...was };
      for (const kind of kinds) {
        if (typeof was[kind] !== "function") continue;
        now[kind] = function (...args) {
          hidden = true;
          return was[kind].apply(this, args);
        };
      }
      Object.defineProperty(on, name, now);
    }
  };
  watch(Element.prototype, ["animate", "getAnimations", "attachShadow", "setHTMLUnsafe", "scrollTop", "scrollLeft", "scroll", "scrollTo", "scrollBy", "scrollIntoView"]);
  watch(window, ["scroll", "scrollTo", "scrollBy"]);
  watch(Document.prototype, ["getAnimations", "startViewTransition"]);
  watch(HTMLElement.prototype, ["focus"]);
  watch(SVGElement.prototype, ["focus"]);
  watch(Selection.prototype, ["addRange", "setBaseAndExtent", "selectAllChildren", "collapse", "setPosition", "extend"]);
  watch(Animation.prototype, ["play", "pause", "currentTime", "startTime"]);
  watch(CSSStyleSheet.prototype, ["insertRule", "deleteRule", "addRule", "removeRule", "replace", "replaceSync", "cssRules", "rules"], ["value", "get"]);
  watch(Document.prototype, ["adoptedStyleSheets"], ["get", "set"]);
  watch(CSS, ["highlights", "paintWorklet"], ["get"]);
  const TAGS = /<(?:canvas|video|iframe|frame|object|embed|input|textarea|select|dialog|animate\w*|set)[\s>/]|\spopover[\s=>]/i;

  // Not in the HTML either, but easy to add to it.
  const noted = [];
  const Face = window.FontFace;
  window.FontFace = class FontFace extends Face {
    constructor(family, source, descriptors) {
      super(family, source, descriptors);
      if (typeof source === "string") noted.push([family, source, descriptors]);
      else hidden = true;
    }
  };
  const register = CSS.registerProperty;
  CSS.registerProperty = (property) => {
    noted.push(property);
    return register.call(CSS, property);
  };

  // Nothing is painted here, so Chromium gives no animation frames: run their callbacks while a
  // frame waits, or a scene that waits for one would never be ready.
  const native = { request: window.requestAnimationFrame, cancel: window.cancelAnimationFrame };
  let queue = new Map();
  let id = 0;
  window.requestAnimationFrame = (f) => (queue.set(++id, f), id);
  window.cancelAnimationFrame = (i) => void queue.delete(i);
  const channel = new MessageChannel();
  const turn = () => new Promise((resolve) => {
    channel.port1.onmessage = resolve;
    channel.port2.postMessage(0);
  });
  /** Did what the frame waits for arrive soon? */
  const settled = async (wait) => {
    let state = "waiting";
    wait.then(() => (state = "done"), () => (state = "failed"));
    for (const until = performance.now() + 200; performance.now() < until; await turn()) {
      if (state !== "waiting") break;
      const now = queue;
      queue = new Map();
      for (const f of now.values()) f(performance.now());
    }
    return state === "done";
  };

  /** 64 bits, as two halves that mix each other at the end. */
  const hash = (s) => {
    let a = 0xdeadbeef;
    let b = 0x41c6ce57;
    for (let i = 0; i < s.length; i++) {
      const c = s.charCodeAt(i);
      a = Math.imul(a ^ c, 2654435761);
      b = Math.imul(b ^ c, 1597334677);
    }
    const mix = (x, y) => Math.imul(x ^ (x >>> 16), 2246822507) ^ Math.imul(y ^ (y >>> 13), 3266489909);
    a = mix(a, b);
    b = mix(b, a);
    return (a >>> 0).toString(16).padStart(8, "0") + (b >>> 0).toString(16).padStart(8, "0");
  };
  const html = () => {
    const parts = [JSON.stringify(noted)];
    for (const root of [document.documentElement, document.head, document.body]) {
      parts.push(root.cloneNode(false).outerHTML);
      if (root !== document.documentElement) for (const el of root.children) if (el.tagName !== "SCRIPT") parts.push(el.outerHTML);
    }
    return parts.join("\n");
  };

  const walk = async () => {
    console.log("__karka_reporting:"); // the engine waits longer
    let result;
    try {
      const report = window.__karkaReport?.() ?? null;
      const looks = [];
      const start = performance.now();
      for (const n of frames) {
        // Drawing costs about 10 ms a frame: a scene this slow to walk through is better drawn.
        // shortcut: calibrated on one M1, re-measure on other machines.
        const spent = performance.now() - start;
        if (hidden || (spent > 3000 && spent / looks.length > 4)) break;
        const wait = window.__setFrame(n);
        const page = wait?.then && !(await settled(wait)) ? null : html();
        looks.push(page === null || hidden || TAGS.test(page) ? null : hash(page));
      }
      result = { report, looks };
    } catch (e) {
      result = { error: String(e) }; // the render shows it
    }
    window.requestAnimationFrame = native.request;
    window.cancelAnimationFrame = native.cancel;
    for (const f of queue.values()) requestAnimationFrame(f);
    window.__karkaReport = () => JSON.stringify(result);
  };
  window.__karkaReady = Promise.resolve(window.__karkaReady).then(walk);
})();
