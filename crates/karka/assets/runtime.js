import { createComponent as e, insert as t, memo as n, setStyleProperty as r, template as i } from "solid-js/web";
import { Show as a, children as o, createComponent as s, createContext as c, createRenderEffect as l, createSignal as u, onCleanup as d, useContext as f } from "solid-js";
// ../runtime/src/map.ts
var p = { now: 0 }, m = /* @__PURE__ */ new Map(), h = /* @__PURE__ */ new WeakMap(), g = /* @__PURE__ */ new Set(), _ = c(), v = (e, t = "", n = 0, r = /* @__PURE__ */ new Map()) => ({
	name: e,
	file: t,
	line: n,
	frames: [],
	parts: /* @__PURE__ */ new Map(),
	sounds: r
});
function y(e, t, n) {
	e.push([t, n]), e.sort((e, t) => e[0] - t[0]);
	for (let t = 1; t < e.length;) e[t][0] > e[t - 1][1] ? t++ : e[t - 1][1] = Math.max(e[t - 1][1], e.splice(t, 1)[0][1]);
}
var b = (e) => Array.isArray(e) ? e.some(b) : e != null && typeof e != "boolean" && e !== "";
function x(e) {
	return window.__karkaMap ? (m.has(e.id) || m.set(e.id, v(e.id)), s(_.Provider, {
		value: m.get(e.id),
		get children() {
			return e.children;
		}
	})) : e.children;
}
function S(e, t) {
	f(_)?.sounds.set(`${t} ${e}`, {
		src: e,
		start: t
	});
}
function C(e, t) {
	let n = h.get(e), r = f(_);
	if (!n || !r) return s(e, t);
	let i = `${n.name} ${n.file}:${n.line}`;
	r.parts.has(i) || r.parts.set(i, v(n.name, n.file, n.line, r.sounds));
	let a = r.parts.get(i);
	return s(_.Provider, {
		value: a,
		get children() {
			let n = o(() => s(e, t)), r = -1, i = () => {
				r >= 0 && p.now > r && y(a.frames, r, p.now), r = -1, g.delete(i);
			};
			return l(() => {
				if (!b(n())) return i();
				r < 0 && (r = p.now), g.add(i);
			}), d(i), n;
		}
	});
}
function w(e, t, n, r) {
	typeof e == "function" && !h.has(e) && h.set(e, {
		name: t,
		file: n,
		line: r
	});
}
function T(e, t) {
	return [...e.parts.values()].flatMap((e) => {
		if (e.frames.length === 0) return [];
		let n = T(e, e.frames);
		return String(e.frames) === String(t) ? n : e.name === "Sequence" && e.parts.size > 0 ? n.length > 0 ? n : T(e, []) : [{
			name: e.name,
			file: e.file,
			line: e.line,
			frames: e.frames,
			parts: n
		}];
	}).sort((e, t) => e.frames[0][0] - t.frames[0][0]);
}
function E(e, t) {
	p.now = e;
	for (let e of [...g]) e();
	return p.now = 0, Object.fromEntries([...m].map(([n, r]) => [n, {
		parts: T(r, [t[n] ?? [0, e]]),
		sounds: [...r.sounds.values()].sort((e, t) => e.start - t.start)
	}]));
}
window.__karkaMap && (window.__karkaPart = {
	make: C,
	at: w
});
// ../runtime/src/math.ts
function D(e, t, n, { easing: r = (e) => e, clamp: i = !0 } = {}) {
	if (t.length < 2 || t.length !== n.length) throw Error("interpolate: inputRange and outputRange need the same length, at least 2");
	for (let e = 1; e < t.length; e++) if (!(t[e] > t[e - 1])) throw Error("interpolate: inputRange must increase");
	let a = 0;
	for (; a < t.length - 2 && e >= t[a + 1];) a++;
	let o = (e - t[a]) / (t[a + 1] - t[a]);
	return i && (o = Math.min(1, Math.max(0, o))), n[a] + (n[a + 1] - n[a]) * r(o);
}
function O({ frame: e, fps: t = 30, from: n = 0, to: r = 1, stiffness: i = 100, damping: a = 10, mass: o = 1 }) {
	if (e <= 0) return n;
	let s = e / t, c = Math.sqrt(i / o), l = a / (2 * Math.sqrt(i * o)), u;
	if (l < 1) {
		let e = c * Math.sqrt(1 - l * l);
		u = -Math.exp(-l * c * s) * (Math.cos(e * s) + l * c / e * Math.sin(e * s));
	} else if (l === 1) u = -Math.exp(-c * s) * (1 + c * s);
	else {
		let e = c * Math.sqrt(l * l - 1), t = -l * c + e, n = -l * c - e, r = t / (n - t);
		u = (-1 - r) * Math.exp(t * s) + r * Math.exp(n * s);
	}
	return n + (r - n) * (1 + u);
}
// ../runtime/src/index.tsx
var k = /*#__PURE__*/ i("<div style=position:absolute>");
function A() {
	try {
		return JSON.parse(new URLSearchParams(location.search).get("karka") ?? "{}");
	} catch {
		return {};
	}
}
var j = window.__karka ?? {
	props: {},
	frames: 300,
	fps: 30,
	width: 1920,
	height: 1080,
	...A()
};
function M(e, t) {
	return window.__karkaScene = {
		defaults: e,
		schema: t
	}, {
		...e,
		...j.props
	};
}
var [N, P] = u(0), F = [], I = !1;
function L(e) {
	F.push(e.catch((e) => console.error("karka: a frame waited for something that failed:", e)));
}
function R() {
	return I;
}
window.__setFrame = (e) => {
	if (p.now = e, P(e), F.length === 0) return;
	let t = F;
	return F = [], Promise.all(t).then(() => void 0);
};
var z = c({
	start: 0,
	end: Infinity
});
function B() {
	let { start: e } = f(z);
	return () => N() - e;
}
function V() {
	let { start: e, end: t } = f(z);
	return (Number.isFinite(t) ? t : j.frames) - e;
}
function H(t) {
	let r = f(z), i = r.start + t.from, o = Math.min(r.end, i + (t.duration ?? Infinity));
	return e(z.Provider, {
		value: {
			start: i,
			end: o
		},
		get children() {
			return e(a, {
				get when() {
					return n(() => N() >= i)() && N() < o;
				},
				get children() {
					return t.children;
				}
			});
		}
	});
}
var U = c(""), W = /* @__PURE__ */ new Map();
function G(e) {
	let t = f(z), n = f(U), r = n && !e.src.startsWith("/") && !e.src.includes("://") ? n + e.src : e.src, i = t.start + (e.start ?? 0), [a = 0, o] = e.trim ?? [], s = Math.min(t.end, o === void 0 ? Infinity : i + o - a), c = {
		src: r,
		from: i,
		to: Number.isFinite(s) ? s : null,
		skip: a,
		volume: e.volume ?? 1
	};
	return W.set(JSON.stringify(c), c), window.__karkaMap && S(e.src, i), null;
}
window.__karkaReport = () => {
	I = !0;
	try {
		for (let e = 0; e < j.frames; e++) p.now = e, P(e);
	} finally {
		I = !1, F = [];
	}
	let e = window.__karkaMap && E(j.frames, window.__karkaMap);
	return P(0), JSON.stringify({
		audio: [...W.values()],
		map: e,
		uses: window.__karkaUses
	});
};
function K(e) {
	let n = j.width / 1080;
	return (() => {
		var i = k();
		return r(i, "top", `${250 * n}px`), r(i, "right", `${200 * n}px`), r(i, "bottom", `${440 * n}px`), r(i, "left", `${96 * n}px`), t(i, () => e.children), i;
	})();
}
export { U as AssetBase, G as Audio, x as MapClip, K as SafeArea, H as Sequence, j as config, M as getProps, D as interpolate, R as isReporting, O as spring, V as useDuration, B as useFrame, L as waitFor };
