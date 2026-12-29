import { createComponent as e, insert as t, memo as n, setStyleProperty as r, template as i } from "solid-js/web";
import { Show as a, createContext as o, createSignal as s, useContext as c } from "solid-js";
// ../runtime/src/math.ts
function l(e, t, n, { easing: r = (e) => e, clamp: i = !0 } = {}) {
	if (t.length < 2 || t.length !== n.length) throw Error("interpolate: inputRange and outputRange need the same length, at least 2");
	for (let e = 1; e < t.length; e++) if (!(t[e] > t[e - 1])) throw Error("interpolate: inputRange must increase");
	let a = 0;
	for (; a < t.length - 2 && e >= t[a + 1];) a++;
	let o = (e - t[a]) / (t[a + 1] - t[a]);
	return i && (o = Math.min(1, Math.max(0, o))), n[a] + (n[a + 1] - n[a]) * r(o);
}
function u({ frame: e, fps: t = 30, from: n = 0, to: r = 1, stiffness: i = 100, damping: a = 10, mass: o = 1 }) {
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
var d = /*#__PURE__*/ i("<div style=position:absolute>");
function f() {
	try {
		return JSON.parse(new URLSearchParams(location.search).get("karka") ?? "{}");
	} catch {
		return {};
	}
}
var p = window.__karka ?? {
	props: {},
	frames: 300,
	fps: 30,
	width: 1920,
	height: 1080,
	...f()
};
function m(e, t) {
	return window.__karkaScene = {
		defaults: e,
		schema: t
	}, {
		...e,
		...p.props
	};
}
var [h, g] = s(0), _ = [], v = !1;
function y(e) {
	_.push(e.catch((e) => console.error("karka: a frame waited for something that failed:", e)));
}
function b() {
	return v;
}
window.__setFrame = (e) => {
	if (g(e), _.length === 0) return;
	let t = _;
	return _ = [], Promise.all(t).then(() => void 0);
};
var x = o({
	start: 0,
	end: Infinity
});
function S() {
	let { start: e } = c(x);
	return () => h() - e;
}
function C() {
	let { start: e, end: t } = c(x);
	return (Number.isFinite(t) ? t : p.frames) - e;
}
function w(t) {
	let r = c(x), i = r.start + t.from, o = Math.min(r.end, i + (t.duration ?? Infinity));
	return e(x.Provider, {
		value: {
			start: i,
			end: o
		},
		get children() {
			return e(a, {
				get when() {
					return n(() => h() >= i)() && h() < o;
				},
				get children() {
					return t.children;
				}
			});
		}
	});
}
var T = o(""), E = /* @__PURE__ */ new Map();
function D(e) {
	let t = c(x), n = c(T), r = n && !e.src.startsWith("/") && !e.src.includes("://") ? n + e.src : e.src, i = t.start + (e.start ?? 0), [a = 0, o] = e.trim ?? [], s = Math.min(t.end, o === void 0 ? Infinity : i + o - a), l = {
		src: r,
		from: i,
		to: Number.isFinite(s) ? s : null,
		skip: a,
		volume: e.volume ?? 1
	};
	return E.set(JSON.stringify(l), l), null;
}
window.__karkaReport = () => {
	v = !0;
	try {
		for (let e = 0; e < p.frames; e++) g(e);
	} finally {
		v = !1, _ = [];
	}
	return g(0), JSON.stringify({ audio: [...E.values()] });
};
function O(e) {
	let n = p.width / 1080;
	return (() => {
		var i = d();
		return r(i, "top", `${250 * n}px`), r(i, "right", `${200 * n}px`), r(i, "bottom", `${440 * n}px`), r(i, "left", `${96 * n}px`), t(i, () => e.children), i;
	})();
}
export { T as AssetBase, D as Audio, O as SafeArea, w as Sequence, p as config, m as getProps, l as interpolate, b as isReporting, u as spring, C as useDuration, S as useFrame, y as waitFor };
