# Karkataka

Video editing from the command line, for people and AI agents. A video is a **project folder**:
- `project.json` holds the tracks and clips (video, images, audio, text, colors, and your scenes);
- `scenes/*.tsx` are SolidJS components you write in any code editor.

`karka` makes projects, edits them, checks them, shows single frames, and renders MP4s with sound. It also serves the **Studio**, a browser editor with a preview and a timeline.

**AI agents:** start with [CLAUDE.md](CLAUDE.md), a one-page guide to editing a video and rendering only what changed. To use it with videos kept elsewhere, copy it into that folder.

`karka` is one Rust binary. It renders with offscreen Chromium and encodes on the GPU, about 2x faster than Remotion on our benchmark. Your scenes compile inside that Chromium, so using karka needs no Node.js, npm or build step. You need FFmpeg.

> **Status: early development.** Projects, scenes, stills, rendering (any size and frame rate, with sound) and the Studio work on macOS. Linux has never run. The crate is [on crates.io](https://crates.io/crates/karka) for [use as a library](#use-the-engine-as-a-library), but to use the `karka` command, install it from source with `scripts/install.sh` (below): `cargo install karka` gives a binary that cannot start Chromium on macOS, because CEF only runs from inside an `.app`. See [Roadmap](#roadmap).

## Getting started

On macOS, with [Homebrew](https://brew.sh). Homebrew builds karka from source: a few minutes, plus Homebrew's Rust (about 2 GB with LLVM) the first time if you do not have it, and Chromium (about 135 MB):

```bash
brew tap saikksub/karkataka https://github.com/saikksub/karkataka
brew install --HEAD karka                     # also installs FFmpeg

karka new ~/my-video                          # a 1920x1080 project with one scene (--size phone for 9:16)
karka render ~/my-video                       # ~/my-video/out/my-video.mp4, with a progress bar
karka render ~/my-video --scale 2             # the same video in 4K
karka studio ~/my-video                       # edit it at http://127.0.0.1:4000/
```

Update with `brew upgrade --fetch-HEAD karka`. Without Homebrew, or to work on karka itself, install from a clone instead: see [Setup](#setup).

Then edit `scenes/Hello.tsx` in your code editor and watch the Studio update. [Setup](#setup) explains each step, and [Quick start](#quick-start) shows what to do next.

## Contents

1. [Setup](#setup)
2. [Quick start](#quick-start)
3. [Projects](#projects)
4. [Scenes](#scenes)
5. [The karka command](#the-karka-command)
6. [Editing the timeline](#editing-the-timeline)
7. [Studio](#studio)
8. [Build and test](#build-and-test)
9. [Benchmark against Remotion](#benchmark-against-remotion)
10. [How it works](#how-it-works)
11. [Use the engine as a library](#use-the-engine-as-a-library)
12. [Project layout](#project-layout)
13. [Roadmap](#roadmap)

## Setup

Installing from a clone, without Homebrew ([Getting started](#getting-started) has the Homebrew way). Do this once. You need Rust (stable), FFmpeg, and CMake and Ninja (`brew install cmake ninja`) to build CEF's C++ wrapper. Node.js and pnpm are needed only to work on Karkataka itself (see [Build and test](#build-and-test)).

**1. Install FFmpeg.** Karkataka does not ship it. Every frame is piped into the `ffmpeg` command, so it must be on your `PATH`.

```bash
brew install ffmpeg        # macOS
sudo apt install ffmpeg    # Debian / Ubuntu
```

**2. Get the code and CEF** (Chromium, about 135 MB, version pinned in `cef.lock`):

```bash
git clone https://github.com/saikksub/karkataka
cd karkataka
./scripts/fetch-cef.sh
```

**3. Install the `karka` command**, so it works from any folder:

```bash
scripts/install.sh
```

On macOS this builds a release `karka.app` into `~/.karka` (CEF only runs from inside an `.app`) and links `~/.local/bin/karka` to the binary inside it. On Linux it builds a release `karka` and writes `~/.local/bin/karka`, a small script that runs it with CEF's libraries. Set `KARKA_HOME` or `KARKA_BIN` to install somewhere else. If `~/.local/bin` is not on your PATH, the installer prints the line to add to `~/.zshrc`. Run it again after a `git pull` to update.

**4. Check that it works.** This renders a built-in test page for 300 frames, checks every frame, and writes `out/frame0.png` and `out/smoke.mp4`:

```bash
karka smoke --out out
```

## Quick start

```bash
karka new my-video                 # project.json, scenes/Hello.tsx, media/, types for your editor
cd my-video
karka still . --frame 30           # look at frame 30: out/my-video-30.png
karka render .                     # out/my-video.mp4
karka studio .                     # open http://127.0.0.1:4000/ in a browser
```

Open the folder in your editor (VS Code, Zed, Cursor, ...). `scenes/Hello.tsx` is a SolidJS component: change it, and the Studio's preview updates. `karka new` also writes a `tsconfig.json` and type declarations in `.karka/types/`, so the editor completes and checks scene code without an `npm install`.

Add more:

```bash
karka scene . Intro                                     # scenes/Intro.tsx and a clip after Hello
karka add-track . --id V0 --index 0                     # a track under the others
karka add . --track V0 type=video src=media/clip.mp4    # your footage; no duration: the rest of the file
karka add-track . --id T1                               # a track on top
karka add . --track T1 type=text text="Hello" start=30 duration=60 style.fontSize=96 fadeIn=10
karka validate .
```

Every command takes `--json` and then prints one JSON object, which is how agents use karka. A mistake is refused with the reason, and the file is left alone:

```json
{"ok":false,"error":"tracks[1] clips \"image-1\" (frames 20–59) and \"color-1\" (from 50) overlap; move one or put it on another track","problems":[...]}
```

Examples: `examples/edit/` is a 16:9 edit of footage, a logo, a title and music (`./make-media.sh` makes its media). `examples/c-quiz/` is a 9:16 quiz short, made of one scene clip.

## Projects

A project folder holds `project.json`; its paths are relative to that folder. Times are in frames at the project's fps.

```json
{
  "version": 1,
  "width": 1920, "height": 1080, "fps": 30,
  "duration": 300,
  "background": "#000",
  "tracks": [
    { "id": "V1", "name": "Video", "clips": [
      { "id": "video-1", "type": "video", "src": "media/clip.mp4", "start": 0, "duration": 120, "trim": 30, "volume": 1 }
    ] },
    { "id": "T1", "hidden": false, "muted": false, "clips": [
      { "id": "intro", "type": "component", "component": "scenes/Intro.tsx", "start": 0, "duration": 90, "props": { "title": "Hello" } }
    ] }
  ]
}
```

- **Size and frame rate:** `width` and `height` are even, and the width is at least 104 px; `fps` is 1 to 240. Any aspect ratio works.
- **Length:** `duration` in frames. Leave it out to end where the last clip ends. At most 16,777,216 frames per render (6 days at 30 fps).
- **Tracks:** track 0 is the bottom layer, and later tracks draw over it. Clips on one track must not overlap: put overlapping clips on another track. `hidden` hides a track's pictures, and `muted` silences its sound.

**Clips.** Every clip has an `id` (unique; made for you when you leave it out), a `type`, `start` (first frame) and `duration` (frames). Pictures also take:
- `box`: `{x, y, width, height}` in px; the default is the whole frame;
- `opacity`, from 0 to 1;
- `fadeIn` and `fadeOut`, in frames.

| Type | Fields | Notes |
|---|---|---|
| `video` | `src`, `trim`, `volume`, `fit` | `trim` skips that many source frames. Its sound plays unless the track is muted. Any format FFmpeg reads. |
| `image` | `src`, `fit` | `fit` is `cover` (default), `contain` or `fill`. |
| `audio` | `src`, `trim`, `volume` | Draws nothing. |
| `text` | `text`, `style` | `style` takes `fontSize`, `fontFamily`, `fontWeight`, `color`, `background`, `align`, `verticalAlign`, `padding` and `lineHeight`. |
| `color` | `color` | Any CSS color or gradient. |
| `component` | `component`, `props` | A scene file and its props. See [Scenes](#scenes). |

`karka fields` prints this list as JSON. `karka validate` lists every problem with its place, for example `tracks[0].clips[2] ("video-1").src file not found: ...`. Edits that would add a problem are refused.

## Scenes

A scene is a SolidJS component in a `.tsx` file: anything a web page can draw, animated frame by frame. A `component` clip shows it, with the clip's `props`, inside the clip's box, for the clip's duration. `karka scene <project> <Name>` writes one from a template.

```tsx
import { interpolate, useDuration, useFrame } from "@karkataka/runtime";

/** Optional: how the Studio edits the props. */
export const schema = { title: { type: "string", title: "Title" } };

export default function Title(props: { title: string }) {
  const f = useFrame(); // 0 at the clip's start
  const length = useDuration(); // the clip's length in frames
  return <h1 style={{ opacity: `${interpolate(f(), [0, 15, length - 15, length], [0, 1, 1, 0])}` }}>{props.title}</h1>;
}
```

- **Imports:** a scene can import `solid-js`, `solid-js/web`, `solid-js/store`, `@karkataka/runtime`, npm packages, and files in the project:
  - other `.ts`/`.tsx`/`.js`/`.json` files are compiled with it;
  - any other file imports as its URL (`import logo from "../media/logo.png"`);
  - npm packages: see below.
- **npm packages:** run `npm install three` (or `pnpm add`, or `yarn add`) in the project folder, then `import * as THREE from "three"` in a scene. Nothing else to set up, and karka itself still needs no Node:
  - karka finds the package in the project's `node_modules` the way Node does (the nearest `node_modules` going up, the package's `exports`, `module` or `main`), reads its ES modules and everything they import, and puts them in the page. Subpaths work too (`three/addons/controls/OrbitControls.js`).
  - Only packages that ship **ES modules** work. A package that is CommonJS only is refused with a message saying so; look for an ESM build.
  - Only packages the scenes use are read, and a package is one module however many files import it (so its state is shared, as in Node). Packages for Node (`fs`, `path`, ...) do not run in a page.
  - In the Studio, restart `karka studio` after installing a package.
- **Only what is used is compiled:** the scene files on the timeline and what they import. Other code in the folder (tests, tool configs) is left alone.
- **Errors:** a scene that does not compile, or that throws, stops `still` and `render` at once, with the compiler's message, file and line.
- **The same picture every time:** draw only from the frame and the props. No `Date.now()`, `Math.random()` or timers.

| `@karkataka/runtime` | What it does |
|---|---|
| `useFrame()` | The current frame, as a Solid accessor, counted from the start of the clip or enclosing `Sequence`. |
| `useDuration()` | The length of the clip or enclosing `Sequence`, in frames. |
| `<Sequence from duration>` | Shows its children from frame `from` for `duration` frames. Inside it, `useFrame()` starts at 0. Sequences nest. |
| `interpolate(x, [0, 10], [0, 1], { easing, clamp })` | Piecewise linear mapping. It holds the end values unless `clamp: false`. |
| `spring({ frame, fps, from, to, stiffness, damping, mass })` | A spring released at rest at frame 0. It is computed exactly, so any frame renders on its own. Before frame 0 it stays at `from`, so `frame: f() - 20` delays it 20 frames. |
| `<Audio src start trim volume>` | Plays a sound from frame `start` until the clip or Sequence ends. `trim={[a, b]}` plays source frames `a` to `b`. A relative `src` is a file in the project folder. |
| `waitFor(promise)` | Makes the current frame wait for an image, font or data before it is captured. |
| `config` | `fps`, `width`, `height` and `frames` of the video. |
| `<SafeArea>` | For 9:16 phone video: the Instagram Reels safe zone (top 250, right 200, bottom 440, left 96 on 1080x1920, scaled to the frame width). Put what the viewer must read inside it; only full-bleed backgrounds go outside. |

## The karka command

Paths can be a project folder or its `.json` file. Add `--json` to any command to get `{"ok": true, "result": ...}` or `{"ok": false, "error": "...", "problems"?: [...]}`; the exit code is 1 on failure.

| Command | What it does |
|---|---|
| `new <dir> [--size \| --width --height] [--fps --background] [--empty] [--force]` | A project folder: `project.json` with a starter scene clip (none with `--empty`), `scenes/Hello.tsx`, `media/`, and editor types. `--size` is `landscape` (1920x1080, the default), `phone` (1080x1920), `square` (1080x1080) or `portrait` (1080x1350); `--width` and `--height` set any other size. 30 fps by default. In a 9:16 project, new scenes put their text inside `<SafeArea>`. |
| `scene <project> <Name> [--track] [--duration]` | `scenes/<Name>.tsx` from a template (kept if it exists) and a clip that shows it, after the track's last clip. |
| `show <project>` | The project, its length and its problems. |
| `validate <project>` | Fails with every problem, if there are any. |
| `fields [type]` | The fields of each clip type and of the project, and every edit `karka edit` takes. |
| `probe <media> [--fps 30]` | Length (in seconds, and in frames at that fps), size, frame rate, and whether there is video, audio or a still image. |
| `add-track <project> [--id] [--name] [--index]` | A new track, on top unless `--index` says where. |
| `add <project> --track <id> [--mode insert\|overwrite] [--all] type=<type> key=value...` | A new clip. With no `start`, it goes after the track's last clip. A video or audio clip with no `duration` gets the rest of the file. |
| `set <project> <clip\|track\|project> key=value...` | Change fields. Objects (`style`, `box`, `props`) are merged; `key=null` removes a field. |
| `timeline <project> [--at <frame>]` | Each track's clips and gaps in order, or only what plays at a frame. |
| `map <project> [--at <frame>] [--depth 1]` | The timeline with what is inside each scene. See [What is inside a scene](#what-is-inside-a-scene). |
| `move`, `trim`, `split`, `join`, `remove` and the rest | See [Editing the timeline](#editing-the-timeline). |
| `edit <project> '<json>'` | Any edits as JSON, one or a list, all or nothing. `-` reads them from stdin. |
| `undo <project>`, `redo <project>` | Walk back and forth through the last 50 changes, whether the CLI, an agent or the Studio made them. |
| `still <project> [--frame 0] [--out] [--scale 1]` | One frame as PNG (default `out/<name>-<frame>.png` in the project), or several: `--frame 0,45,90`. Ask for all the frames you want at once: they are drawn on one page, about 25 a second. The result is then `{"stills": [...]}`, and `--out` needs `{frame}` in its file name (`checks/f{frame}.png`). See [The open browser](#the-open-browser). |
| `render <project> [--out] [--scale 1] [--progress] [--fresh]` | The MP4, with sound (default `out/<name>.mp4`). Only what changed since the last render is drawn (see below). In a terminal it shows what it is doing and a progress bar (frames, elapsed time, speed, time left) on stderr. `--progress` prints `{"frame": n, "frames": total}` lines to stderr instead, for programs. The result includes `started_at` and `finished_at` (UTC, ISO 8601) and `elapsed_secs` for the whole command. |
| `studio <project> [--port 4000]` | The Studio, at `http://127.0.0.1:4000/`. |
| `smoke [--page] [--frames] [--out]` | The engine self-test: renders a 1080x1920 page, checks every frame, and writes `frame0.png` and `smoke.mp4`. |

Values in `key=value` are JSON when they parse as JSON (`30`, `true`, `null`, `{"x":0}`), and text otherwise. A text field keeps what was typed, so `text=2024` stays text. Dotted keys set nested fields: `style.fontSize=96`, `props.title="..."`.

**Rendering only what changed.** `render` keeps a project's video in pieces of a second or so, in `.karka/pieces/`. The next render draws only the pieces whose picture changed, and joins the others as they are, without encoding them again. The result's `frames_drawn` and `frames_reused` say how much that was.
- **Moving is free.** A piece is known by what it shows, not by when. Insert a clip in the middle and only the clip is drawn, with the parts of a second its edges cut; what moved later is reused. A change of sound only mixes the audio again.
- **What counts as a change:** the clips showing, their fields and files, a scene's own code and the files and npm packages it imports, and the size, frame rate, `--scale`, encoder and quality settings. A scene that uses `config.frames` is drawn again when the video's length changes.
- **An edit inside a scene** draws only the frames that look different, also when the whole video is one scene. When 600 frames or more have new code, karka first goes through them without painting, and compares the page's HTML at each frame with the one of earlier renders (a first render does this too, to have something to compare with).
  - Frames with a `<canvas>` (2D or WebGL), `<video>`, `<iframe>` or form field are drawn again after any edit of their scene's code, because the HTML does not tell what those show. So is everything after a scene scrolls an element, uses a shadow root, or animates with `element.animate()`.
  - Changing the timing redraws whatever moves by the whole video's clock. Movement counted from the start of its own `Sequence` is reused.
- **Files a scene loads:** karka does not know which ones a scene uses, so a changed or deleted file in the project folder draws every scene again. A new file does not. Nor do notes and programs (`.md`, `.txt`, `.c`, `.h`, `.cpp`, `.py`, `.sh`, `.mjs`, `.csv`), unless the video's scenes load the file by name or make names with its extension (`` `notes/${id}.txt` ``).
- **`--fresh`** draws every frame again. Use it when a scene shows something karka cannot see change: a page or picture from the web, a file outside the project folder, a system font, a `.json` file it fetches instead of importing, or a file that was missing in the last render.
- It works with H.264 and H.265 encoders; others draw every frame each time. Old pieces are deleted when they pass 4 GB. Deleting `.karka/pieces/` is always safe.

### The open browser

`karka still` leaves its browser open in the background, so the next still does not wait for Chromium to start. It never shows anything old: every still opens a new page with an empty cache.

- It closes after 5 unused minutes, and when `karka render` starts. `KARKA_KEEP_BROWSER_SECS` changes the time; `0` keeps none open.
- There is one for each paint mode (GPU, `--software`) and each build of karka. It listens on a socket in `~/.karka/run/` that only you can open.
- When it is busy or gone, `still` starts a browser of its own, as it does on Windows.

### What is inside a scene

`karka timeline` shows a scene as one block. `karka map` looks inside: it goes through every frame without painting it (a few seconds) and lists the scene's components, the frames each is on screen, and the file and line of its code.

```
10403 frames, 2:53.4 at 60 fps

                0:00.0               1:26.7               2:53.4
V1 component-1  ████████████████████████████████████████████████    0-10403  scenes/Circuits.tsx
  Hook          ███·············································      0-646  scenes/Circuits.tsx:17
  Welcome       ··████··········································   646-1158  scenes/Circuits.tsx:35
  Outro         ··············································██  10130-10403  lib/Outro.tsx:8
```

With `--json`, each scene clip of the timeline has `parts` (`{name, start, end, file, line}`, in the video's frames, `end` not included; `frames` lists the ranges of a part that goes away and comes back), `sounds` (`{src, start}`) and `files`, every project file the scene is made of. `--at <frame>` gives only what is on screen then, and the last sound to have started. `--depth 2` adds the components inside those, and so on.

- **What is listed:** components defined at the top level of the project's files, used as `<Name />`. Nothing has to be marked, so give each screen of a scene a component with a name that says what it is.
- **What is left out:** a part that is there exactly as long as what it is in (a wrapper, a background), and one that draws nothing. A part that is only transparent or outside the picture counts as on screen.

**GPU or CPU painting.** Neither is faster everywhere: the GPU wins on 3D transforms and filters, the CPU on most other scenes. So `render` picks for each video. For a video of 600 frames or more, it first paints 40 frames from the middle with each (about 3 s), and renders with the faster. Shorter videos paint on the GPU, because the trial would cost more than it saves. The result's `gpu_why` says what happened. While parts of a project's video are reused, the new parts are painted the way those were. `--gpu` or `--software` skips the trial; `still` and `smoke` use the GPU unless given `--software`. `render` and `smoke` also take:
- `--mode auto|single|multi`: `auto` (default) picks the number of browser processes from the CPU cores and free memory;
- `--workers N`: the number of processes in `multi` mode;
- `--encoder <name>`: the FFmpeg encoder. The default is `h264_videotoolbox` on macOS and `h264_nvenc` elsewhere; `libx264` encodes on the CPU. Set `KARKA_FFMPEG=/path/to/ffmpeg` to run an FFmpeg other than the one on `PATH` (its `ffprobe` is used too, if it sits beside it). This helps when the system FFmpeg needs a newer NVIDIA driver than your GPU has: build FFmpeg against the [nv-codec-headers](https://github.com/FFmpeg/nv-codec-headers) version your driver supports.
- `--quality <0-51>`: constant quality, lower is better (default 18, like x264's CRF; NVENC uses `-cq`, VideoToolbox maps it to `-q:v`). The file size follows the picture, with no bitrate cap.
- `--bitrate <rate>`: a target bitrate instead, such as `40M` or `8000k`. It cannot be combined with `--quality`.
- `--preset <name>`: the encoder's own preset, such as `slow` (libx264) or `p7` (NVENC).

`still` and `render` take `--scale <n>` (0.1 to 4, default 1): the size of the picture as a multiple of the project's. The scenes still lay out at the project's width and height, so nothing moves:
- `--scale 2` makes 2160x3840 from a 1080x1920 project (4K for 1080p). It is drawn sharp at the new size, text and vectors included (the page is zoomed, as a browser zoom is), not stretched. Code that draws its own pixels, such as a canvas or WebGL, can read `devicePixelRatio` (the scale) to match.
- Images and video clips are scaled up, not redrawn. To make a project 4K for good instead, set its size: `karka set . project width=3840 height=2160`, and size the scenes for it.
- `--scale 0.5` makes a half-size preview, 540x960. A scale that is not a whole number is drawn at the next whole one and shrunk (Lanczos in FFmpeg for video).
- A video's width and height must be even: `--scale 0.425` of 360x640 is refused for that reason.
- Bigger pictures cost time and memory: a frame at `--scale 4` of 1080x1920 is 130 MB.

**Plain web pages.** `still` and `render` also take an `.html` page instead of a project, with `--frames`, `--props <json>`, `--width`, `--height` and `--fps`. karka adds `window.__karka = {props, frames, fps, width, height}` to the page. The page must define `window.__setFrame(n)`, which draws frame `n` and returns a promise if it has to wait.

## Editing the timeline

The edits of a video editor, as commands. They change only `project.json`, and an edit that cannot be made is refused with the reason. Frames are the video's, and a range runs up to, not including, its end. `cut`, `lift`, `extract`, `insert-gap` and `shift --from` work on every track unless `--track` names one.

| Command (after `karka`, before the project) | What it does |
|---|---|
| `move <clip> --start <frame>` or `--by <n>` `[--track] [--mode] [--ripple]` | Move a clip in time, to another track, or both. `--ripple` closes the hole it leaves; with `--mode insert` that reorders clips. |
| `shift <clips...> --by <n>`, `shift --from <frame> --by <n> [--track]` | Move several clips together, or everything from a frame on. |
| `trim <clip> [--start <frame>] [--end <frame>] [--ripple]` | Move a clip's edges. The source stays in step. |
| `roll <clip> --at <frame>` | Move the cut between a clip and the next. |
| `slip <clip> --by <n>` | Play another part of the source in the same place. |
| `slide <clip> --by <n>` | Move a clip between its neighbours, which get longer or shorter to fit. |
| `split <clip> --at <frame>`, `cut --at <frame> [--track]` | Cut one clip in two, or every clip across a frame. The second part carries on in the source. |
| `join <clip> <clip>...` | Make touching parts of one clip a single clip again. |
| `remove <clip\|track> [--ripple]` | Remove a clip, or a track with its clips. |
| `lift --from --to [--track]`, `extract --from --to [--track]` | Take out a range of frames; `extract` closes the hole. |
| `insert-gap --at --frames [--track]`, `close-gaps --track [--at]` | Open or close empty frames. |
| `copy <clip> [--start] [--track] [--mode]` | A copy of a clip. |
| `detach-audio <clip> [--track]` | Split a video's sound off into an audio clip, to cut and move on its own. |
| `freeze <clip> --at <frame> --frames <n>` | Hold a frame of a video, then play on. The picture is saved next to the video. |
| `move-track <track> --index <n>` | Move a track to another layer. |

- **Where a clip lands on others** (`add`, `move`, `copy`): refused by default. `--mode insert` moves later clips right, cutting one that is in the way. `--mode overwrite` cuts away what is underneath.
- **Other tracks** stay as they are when an edit ripples or inserts. `--all` moves later clips on every track too, so titles and sound stay in step.
- **The end of the file:** `trim`, `roll`, `slip` and `slide` refuse to play a clip past the end of its source.
- **Scene clips** count frames from their own start, so the second part of a split scene starts its animation again.

**For agents: `karka edit`.** Every edit is also JSON, with the same names: `{"op": "<command>", ...}`. A list is saved only if all of it works, later edits see what earlier ones did, and one `undo` takes it all back. Give new clips an `id` to use them later in the list. `karka fields --json` lists every edit with its arguments.

```bash
karka edit . --json '[
  {"op": "split", "clip": "video-1", "at": 90, "id": "answer"},
  {"op": "extract", "from": 60, "to": 90},
  {"op": "add", "track": "V1", "mode": "insert", "fields": {"type": "color", "color": "black", "start": 60, "duration": 15}}
]'
```

The result's `changes` lists the clips that were added, changed (with their new place) and removed. While `karka studio` runs, `POST /api/edit` takes the same JSON. In Rust, the same edits are functions from one project to the next in `karka::project`.

## Studio

`karka studio <project>` serves the Studio for a project from the binary. Open the address it prints. It edits the same `project.json`, through the same rules as the CLI.

- **Preview.** It draws the project with the same player that renders it, and compiles your scenes the same way. Save a scene file in your editor and the preview reloads, staying on the same frame. The preview seeks the video files; a render uses exact frames cut by FFmpeg.
- **Timeline.**
  - Tracks are shown top layer first, with hide (👁) and mute (♪) per track.
  - Click or drag the ruler to seek. Click a clip to select it, and drag it to move it.
  - Play/pause (Space), loop, step one or ten frames (← →, Shift), first/last frame (Home/End).
  - Split the selected clip at the playhead (S) or delete it (⌫).
  - Undo and redo (⌘Z, ⇧⌘Z).
  - "Safe zone" (9:16 projects) outlines the Instagram Reels safe zone.
- **Inspector.**
  - With a clip selected: its fields. A scene's props get their own fields when it exports a `schema` (JSON Schema keywords: `type`, `title`, `description`, `enum`, `minimum`/`maximum`, plus `multiline`).
  - With nothing selected: the project's settings, and buttons to add a track or a clip at the playhead.
  - A refused edit says why. The project's problems (a missing file) are listed at the top.
- **Live.** When something else changes `project.json`, such as an agent running `karka`, the Studio shows the change at once.
- **Render.** The button renders with a progress bar, then plays `out/<name>.mp4`.

`POST /api/quit` stops the Studio (as Ctrl+C does), for scripts.

## Build and test

Do this after every code change. Working on Karkataka needs Node.js and pnpm as well: run `pnpm install` once.

**1. Run the unit tests** (a few seconds):

```bash
cargo test
pnpm test        # runtime, compiler, Studio and the c-quiz scene (Vitest)
pnpm typecheck
```

**JavaScript built into karka.** The binary carries five pieces of JavaScript, built from `packages/`:
- the compiler (Babel with the Solid preset);
- solid-js;
- the runtime;
- the player;
- the Studio.

After changing any of them, rebuild with `pnpm assets` and commit `crates/karka/assets/`. That is what lets `cargo install` work without Node.

**2. Build a release app** (macOS), which the scene tests and benchmarks run. It replaces `target/bundle/karka.app`:

```bash
cargo run -p karka --bin bundle-karka -- --release    # Linux: cargo build --release -p karka
```

**3. Run the scene tests** (about 5 minutes):

```bash
tests/scenes/run.sh
```

This renders 12 animation scenes, each in 4 modes (GPU and CPU painting, each with one browser and with 2 worker processes): 48 renders. It prints one line per render and ends with `N failed`; the exit code is the number of failures. A render fails when:

- any frame does not show its own frame number (a frame is missing, stale or out of order),
- the scene cannot run (no WebGL, a JavaScript error): its frame-number cells turn red,
- the engine sends more than 30 redraw requests per frame (healthy is 1–15).

For a quicker run while working:

```bash
MODES="gpu software" FRAMES=60 tests/scenes/run.sh layout webgl
```

When a render fails, look in `out/scenes/<scene>/<mode>/`: `stderr.log` has the errors, and `frame0.png` and `smoke.mp4` show the picture.

| Scene | Covers |
|---|---|
| `css-3d` | perspective, `preserve-3d`, `backface-visibility` |
| `filters` | `blur`, `drop-shadow`, `hue-rotate`, `backdrop-filter`, `mix-blend-mode` |
| `gradients-masks` | conic and radial gradients, `clip-path`, `mask-image`, border-radius morphing |
| `svg` | per-frame path data, stroke drawing, `feTurbulence`, SMIL animations |
| `canvas2d` | 3000 particles, additive blending, shadows, text |
| `webgl` | a fragment shader |
| `text` | gradient text, variable weight, typewriter, non-Latin scripts, emoji |
| `images` | SVG and PNG images, `object-fit`, tiling, a new image decoded every frame |
| `async` | frames that wait on timers, `fetch`, `requestAnimationFrame` and fonts |
| `css-animations` | `@keyframes` and `element.animate()` |
| `dom-stress` | 2500 elements restyled every frame |
| `layout` | grid and flex reflow, scrolling with sticky headers |

**4. Optional: code coverage** (about 2 minutes). Install the tool once with `brew install cargo-llvm-cov` and `rustup component add llvm-tools-preview`, then:

```bash
scripts/coverage.sh          # summary table
scripts/coverage.sh --html   # also writes target/coverage/html/index.html
```

It runs the unit tests, real renders in every mode, and every error path it can trigger (bad options, missing or failing ffmpeg, broken pages, a damaged CEF framework, workers that fail), using an instrumented build in `target/coverage`, so your normal build and app are not touched. It fails unless every line ran at least once (in a unit test or a real run) and every function ran, closures included. The real runs cover projects (every command, a scene that does not compile, a project with problems) and a `karka studio` session.

**5. End-to-end tests** (about two minutes). `edit.sh` works as an agent would. It builds a 16:9 edit from media using only `karka` commands, and checks that a mistake is refused. Then it looks at stills and renders. Its media are solid colours, so pixel checks prove frame-exact trimming, splitting, layering, boxes and the title. It also checks the size, length and sound of the MP4. `c-quiz.sh` renders the quiz project (its scene compiled inside karka's Chromium) with `--gpu` and with `--software`, and checks that each of its 11 sounds starts within 30 ms of its time. `timeline.sh` checks the timeline edits. `reuse.sh` edits a project step by step, and checks that each render draws only what changed and is, pixel by pixel, the video a render from nothing makes. `map.sh` checks `karka map` against the pictures.

```bash
tests/examples/edit.sh
tests/examples/c-quiz.sh
tests/examples/timeline.sh
tests/examples/reuse.sh
tests/examples/map.sh
tests/examples/stills.sh
```

To add a scene, add `tests/scenes/<name>.html`. It defines `window.scene = (n) => { ... }`, which draws frame `n` into `#stage` (it may return a promise), and calls `fail("why")` if it cannot run. The harness (`_head.html`, `_tail.html`) adds the frame-number cells.

## Benchmark against Remotion

`bench/scene.html` is a 300-frame, 1080x1920 scene. A Remotion copy draws the same picture in `~/Test/my-video/src/karka-bench/` (set `REMOTION_DIR` if yours is elsewhere). Build and refresh the app first (step 2 above), then:

```bash
bench/run.sh "karka:--software" "karka:--gpu" "remotion:--hardware-acceleration=if-possible"
```

Each setup runs 3 times. Results on an Apple M1 with 8 GB:

| Renderer | Setup | Time |
|---|---|---|
| Karkataka | CPU painting (`--software`) | **4.2–4.3 s** |
| Karkataka | GPU painting | 6.5 s |
| Karkataka | CPU painting, 2 processes (`--mode multi`) | 6.1–6.8 s |
| Remotion 4.0.537 | hardware encoding | 9.6–10.3 s |
| Remotion 4.0.537 | default (libx264) | 11.5–11.8 s |

## How it works

For `still` and `render`, karka first checks the project, and cuts each video clip into JPEG frames with FFmpeg (cached in `.karka/frames/`). It then writes one HTML page. That page holds:
- the compiler, solid-js, the runtime and the player;
- the project;
- the project's scene files as source text.

In the browser, the page compiles the scenes used by the project with Babel and points an import map at the compiled modules. Then the engine:

1. Loads the page in an offscreen Chromium (CEF) browser, at the project's size, and waits for the scenes to compile. A compile error stops the render with the compiler's message. The page already holds the npm packages the scenes import (see Scenes).
2. For each frame, calls `window.__setFrame(n)` in the page, and waits if that returns a promise.
3. Asks Chromium to paint, and takes the pixels Chromium hands back (`OnPaint`). No screenshots, no PNG per frame.
4. Chromium sometimes paints an older frame. So the engine draws the frame number into a hidden extra pixel row, and only accepts a paint whose row shows the frame it asked for.
5. Pipes the pixels into FFmpeg, which encodes on the hardware encoder.
6. Before frame 0, the page lists its audio clips: video and audio clips, and `<Audio>` in scenes. To find them it shows every frame once, which takes a while on a long video: the engine allows 10 minutes for it (`KARKA_REPORT_TIMEOUT_SECS` changes that), `still` skips it, and a scene can skip slow work meanwhile (`isReporting()` from `@karkataka/runtime`: draw nothing heavy, such as WebGL, while it is true). After the frames, a second FFmpeg run trims, delays and mixes them and adds them to the file. The video stream is copied, not encoded again.

The player draws a video clip's frame as the matching JPEG, and waits until it has decoded. Every frame is therefore exact, and any format FFmpeg reads works, even ones Chromium cannot play.

## Use the engine as a library

Add it with `cargo add karka` (see **Building it** below for CEF). It is one crate, [`karka`](https://crates.io/crates/karka), with the `karka` binary and these modules: `engine` (page in, raw frames out), `encode` (frames into FFmpeg), `audio` (mixing), `project` (the project format, its checks and edits), and `render`.

```rust
use karka::encode::{Encoder, default_h264_encoder};

fn main() -> Result<(), String> {
    // CEF and the render workers relaunch this executable. Handle that first.
    if let Some(code) = karka::engine::run_subprocess() {
        std::process::exit(code);
    }

    let html = r#"<div id="n" style="font-size:200px"></div>
<script>window.__setFrame = (n) => { document.getElementById("n").textContent = n; };</script>"#;
    // A page with local files (images, video frames) is loaded with karka::engine::file_url instead.
    let url = karka::engine::data_url(html);

    let mut video = Encoder::spawn("out.mp4".as_ref(), 1080, 1920, 30, default_h264_encoder())?;
    // Let the engine pick how many browser processes this machine can run.
    let workers = karka::engine::probe::plan(&karka::engine::probe::probe(), 300).workers;
    let job = karka::engine::Job { url: &url, width: 1080, height: 1920, frames: 300, workers, gpu: true, scale: 1.0, report: true };
    karka::engine::render(&job, |_frame, bgra| video.write_frame(bgra))?;
    video.finish()
}
```

Frames arrive in order, as raw BGRA pixels, on a separate thread. `render` returns the page's audio report, if it made one. `karka::engine::render_frame(&job, n)` renders only frame `n`. A program can start Chromium only once, so it can call `render` with one worker, or `render_frame`, once; `render_kept` uses a browser in another process and has no such limit.

**Building it:** set `CEF_PATH` to a CEF folder from `scripts/fetch-cef.sh`. The `cef` crate's own download is broken right now. On Linux, also add that folder to `LD_LIBRARY_PATH`. On macOS your program must run from an `.app` bundle with a helper binary; copy `crates/karka/src/bin/karka_helper.rs`, `bundle-karka.rs` and the `[package.metadata.cef.bundle]` section of `crates/karka/Cargo.toml`.

**Publishing (maintainers):** run `pnpm assets` and commit the result, bump `version` in the root `Cargo.toml`, then with `CEF_PATH` set run `cargo publish -p karka`.

## Project layout

```
crates/karka/            The karka crate: one library and the karka binary
  src/engine/              Renders a page frame by frame (browser, page, worker, probe)
  src/encode.rs            Pipes frames into FFmpeg
  src/audio.rs             Mixes audio clips into the video
  src/project/             The project format (model), edits (ops), media (probe, frames), its page (page), what to draw again (pieces)
  src/render.rs            Renders a page to MP4 or PNG
  src/files.rs             File access with clear errors
  src/cli/                 The commands: mod.rs (options), project.rs, new.rs, types.rs, studio.rs, smoke.rs
  assets/                  JavaScript built into the binary (pnpm assets)
packages/                For the built-in JavaScript (needs Node only to build)
  runtime/                 @karkataka/runtime: useFrame, Sequence, Audio, waitFor, interpolate, spring, SafeArea
  player/                  The SolidJS app that draws a project
  compiler/                Compiles scenes in the page (Babel + Solid), and build-assets.ts
  studio/                  The Studio app
examples/
  edit/                    A 16:9 edit: footage, logo, title, music (make-media.sh makes the media)
  c-quiz/                  A 9:16 quiz short: one scene clip (scenes/Quiz.tsx)
tests/scenes/            Animation pages rendered in every mode
tests/examples/          End-to-end tests: edit.sh (an agent's workflow), timeline.sh, reuse.sh, map.sh, stills.sh and c-quiz.sh
bench/                   Benchmark against Remotion
scripts/                 install.sh, fetch-cef.sh, coverage.sh
next-action-item.md      What we are doing next, and what is blocked
```

## Roadmap

- [x] Engine: render a page frame by frame and encode to MP4, in one or several browser processes
- [x] Projects: tracks and clips (video, image, audio, text, color, scene), any size and frame rate
- [x] One `karka` binary for people and agents: new, scene, edit, validate, probe, still, render, studio; JSON output
- [x] Scenes in SolidJS, compiled inside karka (no Node), with editor types
- [x] Audio mixed into the MP4: video sound, audio clips, `<Audio>` in scenes
- [x] Studio: preview, multi-track timeline with drag, split and undo, inspector, live reload of scenes and of agent edits, render with progress
- [x] On crates.io as `karka` (library)
- [x] Timeline edits for agents: insert, overwrite, ripple, trim, roll, slip, slide, lift, extract, join, detached audio, freeze frames, undo; as commands and as JSON lists
- [x] Rendering only what changed: the rest of the video is reused, also when it moved
- [ ] Install without building: a prebuilt `karka.app` with CEF inside, then Homebrew
- [ ] Keyframes: values that change over a clip (position, scale, volume) beyond fades
- [ ] Transitions between clips, speed changes, trimming by dragging clip edges in the Studio
- [x] npm packages in scenes (ES modules from the project's `node_modules`, no bundler)
- [ ] GPU texture path (`OnAcceleratedPaint`), so frames skip the CPU copy

**Known limits:**
- Studio previews have no sound.
- Video clips are cut into JPEG frames before a render. This takes disk space (about 0.1–0.3 MB per 1080p frame, cached in `.karka/`).
- NVENC (`h264_nvenc`, the Linux default) and the whole Linux build have not run yet.
- Each CEF upgrade can break frame capture, so the CEF version is pinned.

## License

[MIT](LICENSE). You can use, change and share it for free, including in commercial products. Videos you render with Karkataka are yours.

## Name

Karkataka is the Telugu and Kannada name for the zodiac sign Cancer, the crab. The crab points to Ferris, the Rust mascot.

---

Built by [Xploray](https://xploray.com).
