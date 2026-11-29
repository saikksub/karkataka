---
name: karka-video
description: Make or edit a video with karka (projects, scenes, clips, stills, renders). Use when asked to create a video, short, reel, scene or animation with karka, or to edit a karka project. Has the commands, the scene API and the phone safe-zone rule, so there is no need to re-read the README.
---

# Making videos with karka

`karka` is on PATH (`~/.local/bin/karka`). A video is a folder: `project.json` (tracks and clips), `scenes/*.tsx` (SolidJS components), `media/`. Add `--json` to any command for `{"ok", "result" | "error", "problems"?}`.

## Fast path

```bash
karka new <dir> --size phone          # 1080x1920 (landscape | phone | square | portrait), 30 fps
karka scene <dir> Intro --duration 90 # scenes/Intro.tsx from the template + a clip after the last one
# edit scenes/Intro.tsx
karka still <dir> --frame 45 --json   # PNG in <dir>/out/; Read the PNG to check it
karka render <dir> --json             # <dir>/out/<name>.mp4; --scale 2 for 2160x3840 / 4K
```

Check 2–3 stills (start, middle, end of each scene) before a full render. Leave out `--gpu`/`--software`: `render` times both on videos of 600+ frames and takes the faster (`gpu_why` in the result).

## Editing the timeline

- `add <p> --track V1 type=<video|audio|image|text|component> key=value...`: with no `start`, the clip goes after the track's last one.
- `set <p> <clip|track|project> key=value...`: objects merge, and `key=null` removes a field. Dotted keys work (`props.title="Hi"`, `style.fontSize=96`).
- `move`, `split --at`, `remove`, `add-track`.
- `show`, `validate`, `fields [type]` (lists the fields of each clip type), `probe <media>`.
- Values are JSON when they parse as JSON, and text otherwise.

## Scene rules

```tsx
import { SafeArea, Sequence, Audio, config, interpolate, spring, useDuration, useFrame } from "@karkataka/runtime";
export const schema = { title: { type: "string", title: "Title" } }; // optional: Studio props panel
export default function Intro(props: { title?: string }) {
  const f = useFrame();                       // accessor: call f(); 0 at clip/Sequence start
  const len = useDuration();
  const enter = () => spring({ frame: f() - 10, fps: config.fps, damping: 14 });
  const out = () => interpolate(f(), [len - 15, len], [1, 0]);
  return (
    <div style={{ position: "absolute", inset: "0", background: "#111", color: "#fff" }}>
      <SafeArea>
        <h1 style={{ "font-size": "120px", opacity: `${out()}`, transform: `translateY(${(1 - enter()) * 60}px)` }}>{props.title}</h1>
      </SafeArea>
    </div>
  );
}
```

- This is SolidJS, not React. Style keys are CSS names (`"font-size"`), values are strings (`"120px"`, `` `${x}` ``), and reactive values are functions (`f()`).
- Imports allowed: `solid-js`, `solid-js/web`, `solid-js/store`, `@karkataka/runtime`, and project files. A non-code file imports as its URL. No other npm packages.
- Deterministic: draw only from the frame and the props. No `Date.now()`, `Math.random()` or timers. Use `waitFor(promise)` for images, fonts or data.
- `<Sequence from duration>` times its parts, and `useFrame()` restarts at 0 inside it.
- `<Audio src start trim={[a, b]} volume>` plays a sound. A relative `src` is a file in the project.
- `interpolate` clamps by default.

## Phone video (9:16): always

- Everything the viewer must read (text, code, diagrams, zoomed panels) goes inside the runtime's one `<SafeArea>`, laid out relative to it (`height: "100%"`, flex or grid).
- Only full-bleed backgrounds sit outside it.
- Never pad elements by hand to dodge the UI, and never position text against the full frame.
- `<SafeArea>` is the Reels zone: top 250, right 200, bottom 440, left 96 on 1080x1920. It scales with `config.width`, so it is also right at 2160x3840.

## AI judgments in scenes or tooling

Use TypeSafe's Jev (load the `typesafe-ai` skill), not an LLM prompt-and-parse call.

## Reference

`examples/c-quiz/` is a full 9:16 quiz scene: Sequences, Audio, a schema, and props from JSON. The README's "Scenes" and "The karka command" sections have every flag.
