// For `karka map`: which of the project's components are on screen, and when. Only the pages that
// command loads use it: there the compiler (see its `map` option) has scene files say where their
// components are (`at`) and create them through `make`. Other renders do not run any of this.

import { children, createComponent, createContext, createRenderEffect, onCleanup, useContext, type Component, type JSX } from "solid-js";

type Range = [from: number, to: number];

/** A component on screen in `frames` (the ends are not included), and the ones inside it. */
export interface Part {
  name: string;
  file: string;
  line: number;
  frames: Range[];
  parts: Part[];
}

/** While collecting. One node for all copies of a component in the same place. */
interface Node extends Omit<Part, "parts"> {
  parts: Map<string, Node>;
  sounds: Map<string, { src: string; start: number }>;
}

/** The frame being drawn. */
export const clock = { now: 0 };
const clips = new Map<string, Node>();
const places = new WeakMap<Component, { name: string; file: string; line: number }>();
const showing = new Set<() => void>();
const Inside = createContext<Node>();

const node = (name: string, file = "", line = 0, sounds: Node["sounds"] = new Map()): Node => ({ name, file, line, frames: [], parts: new Map(), sounds });

/** Add `from` to `to`, in order, joined to what it touches. */
function add(frames: Range[], from: number, to: number) {
  frames.push([from, to]);
  frames.sort((a, b) => a[0] - b[0]);
  for (let i = 1; i < frames.length; ) {
    if (frames[i][0] > frames[i - 1][1]) i++;
    else frames[i - 1][1] = Math.max(frames[i - 1][1], frames.splice(i, 1)[0][1]);
  }
}

const visible = (v: unknown): boolean => (Array.isArray(v) ? v.some(visible) : v != null && typeof v !== "boolean" && v !== "");

/** What a project clip's scene shows and plays is listed under the clip's id. */
export function MapClip(props: { id: string; children: JSX.Element }): JSX.Element {
  if (!window.__karkaMap) return props.children;
  if (!clips.has(props.id)) clips.set(props.id, node(props.id));
  return createComponent(Inside.Provider, { value: clips.get(props.id), get children() { return props.children; } });
}

export function heard(src: string, start: number) {
  useContext(Inside)?.sounds.set(`${start} ${src}`, { src, start });
}

/** Create a component as Solid does, noting the frames in which it draws something. */
function make<P extends Record<string, unknown>>(component: Component<P>, props: P): JSX.Element {
  const place = places.get(component as Component);
  const parent = useContext(Inside);
  if (!place || !parent) return createComponent(component, props);
  const key = `${place.name} ${place.file}:${place.line}`;
  if (!parent.parts.has(key)) parent.parts.set(key, node(place.name, place.file, place.line, parent.sounds));
  const self = parent.parts.get(key)!;
  return createComponent(Inside.Provider, {
    value: self,
    get children() {
      const drawn = children(() => createComponent(component, props));
      let from = -1;
      const stop = () => {
        if (from >= 0 && clock.now > from) add(self.frames, from, clock.now);
        from = -1;
        showing.delete(stop);
      };
      createRenderEffect(() => {
        if (!visible(drawn())) return stop();
        if (from < 0) from = clock.now;
        showing.add(stop);
      });
      onCleanup(stop);
      return drawn as unknown as JSX.Element;
    },
  });
}

/** Where a component of the project is defined. A second name for one keeps the first. */
function at(component: unknown, name: string, file: string, line: number) {
  if (typeof component === "function" && !places.has(component as Component)) places.set(component as Component, { name, file, line });
}

/**
 * The parts of `n`. One that is there exactly as long as what it is in says nothing about time (a
 * wrapper, a background), and neither does a project's own `Sequence` around the runtime's: the
 * parts inside take its place.
 */
function partsOf(n: Node, during: Range[]): Part[] {
  const parts = [...n.parts.values()].flatMap((p): Part[] => {
    if (p.frames.length === 0) return [];
    const parts = partsOf(p, p.frames);
    if (String(p.frames) === String(during)) return parts;
    if (p.name === "Sequence" && p.parts.size > 0) return parts.length > 0 ? parts : partsOf(p, []);
    return [{ name: p.name, file: p.file, line: p.line, frames: p.frames, parts }];
  });
  return parts.sort((a, b) => a.frames[0][0] - b.frames[0][0]);
}

/** By clip id, after every frame was shown once. `spans` are the clips' own frames. */
export function mapped(frames: number, spans: Record<string, Range>) {
  clock.now = frames;
  for (const stop of [...showing]) stop();
  clock.now = 0;
  return Object.fromEntries([...clips].map(([id, n]) => [id, { parts: partsOf(n, [spans[id] ?? [0, frames]]), sounds: [...n.sounds.values()].sort((a, b) => a.start - b.start) }]));
}

declare global {
  interface Window {
    /** Set by `karka map` before the page's scripts: the frames of each clip, by its id. */
    __karkaMap?: Record<string, Range>;
    __karkaPart?: { make: typeof make; at: typeof at };
  }
}

if (window.__karkaMap) window.__karkaPart = { make, at };
