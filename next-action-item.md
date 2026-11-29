# Next action item

Rules for this file:

- Exactly one item under **Next action** at any time.
- When it is done, delete it and promote one item from **TBD**.
- When it cannot go ahead, move it to **Blocked** (with what it waits on) or **Cancelled** (with why), with the date, and promote the next item.
- Everything else we might do lives in **TBD**, most important first.

## Next action

**Keyframes for clip fields** (position, scale, rotation, opacity, volume over time), so agents can animate without writing a component. Fades are the only change over a clip today (2026-11-16). This also gives audio fades and ducking.

## TBD

1. **Transitions and speed.** Cross-fades and wipes between clips on one track, and video speed (slow motion, fast forward). An agent can only cut or fade today.
2. **Studio editing by hand:** trim by dragging clip edges, drag clips between tracks, zoom the timeline, and add media by dropping files. Today you move clips only within their track, and other changes go through the inspector.
3. **Video frames without the JPEG cache.** Every video clip is cut into JPEGs before a render (0.1–0.3 MB per 1080p frame, in `.karka/frames/`, never cleaned). Stream decoded frames to the page instead, or at least clean old cache folders.
4. **Profile the per-frame cost.** Find how much time goes to the ~3 copies per frame and ffmpeg's CPU BGRA-to-YUV conversion before optimising them.
5. **Fix the cef crate's CEF download upstream.** Its index download fails because the CDN's index.json is over the 10 MB limit. A fix in tauri-apps/cef-rs would let us drop `scripts/fetch-cef.sh` and the `CEF_VERSION` install step.
6. **CI on Linux and macOS** running `cargo test` and `tests/scenes/run.sh`. The Linux path has never run.
7. **JSON progress lines on stdout with `--json`.** `karka render --progress` prints them to stderr since 2026-11-15 (the Studio uses it); `smoke` has none.
8. **`OnAcceleratedPaint` GPU path.** Frames go from Chromium to the encoder without a CPU copy. Only worth it after item 4 (profiling).
9. **npm packages in scenes.** Scenes compile inside karka's Chromium with no bundler, so they can import only solid-js, the runtime and project files (2026-11-16). Option: let a project vendor ES modules into a folder that the import map serves.
10. **Studio: audio in the preview, and cancelling a render.** The preview is silent, and a render stops only when the Studio tab closes (2026-11-15).
11. **Install without building.** `scripts/install.sh` and the Homebrew formula (`Formula/karka.rb`, HEAD only; 2026-11-16) both build from source, so people still wait for a build and Homebrew pulls its own Rust (~2 GB). `cargo install karka` (0.0.0 on crates.io) cannot run on macOS: CEF needs an .app, and `bundle-karka` runs `cargo build` in the checkout. Ship a prebuilt release `karka.app` (zip on GitHub Releases) and a cask, or a bottle. First: tag a release and give the formula a `url` and `sha256`, so `brew install karka` works without `--HEAD`.
12. **Remember the paint choice.** `render` now times GPU and CPU on videos of 600+ frames (2026-11-29), which costs ~3 s on the M1 every render. Cache the winner per scene (keyed by the page and size) so only the first render pays, and then the trial could run on shorter videos too.

## Bench

Every speed change is compared with Remotion on the same scene.

- **Scene:** `bench/scene.html` here (300 frames, 1080x1920). The Remotion copy, with the same pixels, is in `~/Test/my-video/src/karka-bench/`, with its own entry point `index.ts` and composition `KarkaBench`. That project is real video work: leave its own scenes and `Root.tsx` alone.
- **Run both:** `bench/run.sh "karka:--software" "karka:" "remotion:--hardware-acceleration=if-possible"` (3 runs each; `RUNS=n` to change, `REMOTION_DIR` if the project moves).
- **Port:** Remotion renders on `--port=3917`, because port 3000 on this Mac is taken by an unrelated Nuxt dev server.
- **Release binaries:** `cargo run -p karka --bin bundle-karka -- --release` rebuilds `target/bundle/karka.app` (since 2026-11-16). It deletes the old app first: copying over a binary that already ran makes macOS kill it on launch (exit code 137).
- **Machine:** Apple M1, 8 GB. Memory is tight: check swap (`sysctl vm.swapusage`) before trusting a slow run.
- **Latest (2026-11-15, after the redraw fix):** karka `--software` 4.2–4.3 s, karka `--software --mode multi` (2 workers) 6.1–6.8 s, karka GPU 6.5 s, Remotion hardware encoding 9.6–10.3 s, Remotion default 11.5–11.8 s.
- **Redraw count:** `KARKA_DEBUG=1` prints begin frames sent. Healthy is a few per frame (bench scene: GPU 306, software 1973 for 300 frames). Thousands per frame means redraws are multiplying again.

## Blocked

- **Parallel rendering speed-up.** 2026-11-15. Waits on: a machine with more cores and memory than the 8 GB M1. `--mode auto|single|multi` is built: auto probes cores and free memory before the render and picks 1 on the M1. On a bigger machine, check that auto's choice is actually the fastest and recalibrate the constants in `crates/engine/src/probe.rs`. `--mode multi` is correct (separate processes, each with its own browser; frames still arrive in order and pass every check), but on the M1 it is slower: 2 workers 8–8.3 s and 3 workers 31–34 s, against 4.5–6.2 s for one. Even two fully independent karka processes run at 22 fps each, against 65 fps alone, so one render already uses the whole machine. (Several browsers in one process stalled each other's rendering, which is why workers are processes.)
- **Verify NVENC (`h264_nvenc`).** 2026-11-15. Waits on: a machine with an NVIDIA GPU. The code path exists and is the default on Linux and Windows, but has never run.

## Cancelled

- **Rewrite scenes or the renderer in WebAssembly.** 2026-11-15. Profiling showed scene JavaScript is near-zero cost; the time is Chromium painting, pixel copies and encoding. Dropping Chromium for a WASM 2D renderer would end "scenes are web pages", the core idea of the project.
