import { createSignal, For, Show, untrack, type Component, type JSX } from "solid-js";
import { render } from "solid-js/web";
import { beforeAll, expect, test, vi } from "vitest";

// As the compiler does for `karka map`: components say where they are, and are made with `make`.
type Any = Record<string, unknown>;
let runtime: typeof import("./index.tsx");
let clips = 0;
const make = (c: unknown, props: Any = {}) => window.__karkaPart!.make(c as Component<Any>, props);
const define = (all: Record<string, unknown>) => Object.entries(all).forEach(([name, c], i) => window.__karkaPart!.at(c, name, "s.tsx", i + 1));
const map = (scene: () => JSX.Element) => {
  const id = `clip${clips++}`;
  const stop = render(() => <runtime.MapClip id={id}>{scene()}</runtime.MapClip>, document.createElement("div"));
  const report = JSON.parse(window.__karkaReport!());
  stop();
  const clip = report.map[id];
  const brief = (parts: { name: string; frames: number[][]; parts: [] }[]): unknown[] => parts.map((p) => [p.name, ...p.frames.map((f) => f.join("-")), ...(p.parts.length ? [brief(p.parts)] : [])]);
  return { parts: brief(clip.parts), sounds: clip.sounds, raw: clip.parts };
};

// Loaded once: the runtime and this file must share one Solid.
beforeAll(async () => {
  window.__karka = { props: {}, frames: 100, fps: 30, width: 100, height: 100 };
  window.__karkaMap = {};
  runtime = await import("./index.tsx");
});

test("components in Sequences and Shows are listed with their frames and place", () => {
  const { Sequence, useFrame } = runtime;
  const Title = () => <b>title</b>;
  const Intro = () => <div>{make(Title)}</div>;
  const Flash = () => <i />;
  define({ Title, Intro, Flash, DATA: [1, 2] });
  const { parts, raw } = map(() => {
    const f = useFrame();
    return (
      <>
        <Sequence from={0} duration={40}>{make(Intro)}</Sequence>
        <Show when={(f() >= 10 && f() < 20) || f() >= 90}>{make(Flash)}</Show>
      </>
    );
  });
  // Title is there as long as Intro: nothing to add. Flash comes back.
  expect(parts).toEqual([["Intro", "0-40"], ["Flash", "10-20", "90-100"]]);
  expect(raw[0]).toMatchObject({ file: "s.tsx", line: 2 });
});

test("a scene built anew every frame gives the same map as one that is not", () => {
  const { useFrame, Audio } = runtime;
  const Word = (p: Any) => <b>{p.text as string}</b>;
  const Hook = (p: Any) => <div>{(p.t as number) >= 5 ? make(Word, { text: "a" }) : null}</div>;
  const Answer = () => <div><Audio src="ding.mp3" start={60} /></div>;
  const Never = () => null;
  const Whole = () => <div />;
  const Scene = (p: Any) => (
    <div>
      {make(Whole)}
      <For each={[Hook, Answer]}>{(X, i) => ((p.t as number) < 50 ? i() === 0 : i() === 1) && make(X, { t: p.t })}</For>
      {make(Never)}
    </div>
  );
  define({ Word, Hook, Answer, Never, Whole, Scene });
  const { parts, sounds } = map(() => {
    const f = useFrame();
    return <>{() => { const t = f(); return untrack(() => make(Scene, { t })); }}</>;
  });
  expect(parts).toEqual([["Hook", "0-50", [["Word", "5-50"]]], ["Answer", "50-100"]]);
  expect(sounds).toEqual([{ src: "ding.mp3", start: 60 }]);
});

test("a component that is there but draws nothing is not on screen", () => {
  const { useFrame } = runtime;
  const Late = () => { const f = useFrame(); return <Show when={f() >= 30}><i /></Show>; };
  const Sequence = (p: Any) => <runtime.Sequence from={20} duration={60}>{p.children as JSX.Element}</runtime.Sequence>;
  const [on] = createSignal(true);
  define({ Late, Sequence, Late2: Late });
  const { parts } = map(() => <Show when={on()}>{make(Sequence, { get children() { return make(Late); } })}</Show>);
  // Its frame 30 is the video's 50. The project's own Sequence is left out; a second name for Late does not replace the first.
  expect(parts).toEqual([["Late", "50-80"]]);
});

test("without karka map, nothing is noted", async () => {
  vi.resetModules();
  delete window.__karkaMap;
  delete window.__karkaPart;
  const { MapClip } = await import("./index.tsx");
  const root = document.createElement("div");
  render(() => <MapClip id="c"><b /></MapClip>, root);
  expect([root.innerHTML, window.__karkaPart]).toEqual(["<b></b>", undefined]);
  expect(JSON.parse(window.__karkaReport!())).toEqual({ audio: [] });
});
