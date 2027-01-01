---
name: karka-dev
description: Change karka itself (the Rust crate, CEF engine, runtime, compiler, player, Studio). Use when editing code in crates/ or packages/ of the karkataka repo, or when running its tests or benchmarks. Has the layout, the rebuild steps and the test commands.
---

# Working on karka

## Layout

- `crates/karka/src/`: `cli/` (commands, `new.rs`, plus scene templates `scene.tsx` and `scene-phone.tsx`), `project/` (project.json model; edits in `ops.rs` and `timeline.rs`; `cli/edit.rs` is their JSON API, used by every edit command), `engine/` (CEF off-screen render; `browser.rs` paints, `probe.rs` picks the worker count).
- `crates/karka/assets/`: the built JS the binary carries. It is generated, so never edit it by hand.
- `packages/`: `runtime` (the `@karkataka/runtime` scene API; `map.ts` is for `karka map` only), `compiler` (Babel + Solid, in-browser), `player`, `studio`.
- `next-action-item.md`: exactly one next action, then TBD, Blocked and Cancelled. Keep it current.

## After a change

```bash
cargo test -p karka                     # ~10 s
pnpm test && pnpm typecheck             # JS packages
pnpm assets                             # after ANY change in packages/: rebuilds crates/karka/assets/, commit it
```

Run the slower checks only when the change touches the engine or rendering:

```bash
cargo run -p karka --bin bundle-karka -- --release     # rebuild target/bundle/karka.app (deletes the old one first)
MODES="gpu software" FRAMES=60 tests/scenes/run.sh <scene>   # quick; the full run is ~5 min
tests/examples/edit.sh; tests/examples/timeline.sh; tests/examples/c-quiz.sh; tests/examples/reuse.sh; tests/examples/map.sh; tests/examples/stills.sh   # end to end, ~2 min
```

`render` reuses pieces of earlier renders. What a frame depends on is listed in `project/pieces.rs` (`looks`): when the player (`packages/player`) draws something new, or draws it from somewhere new, add it there, or old frames stay in the video. A scene's frames are known by the page's HTML (`project/walk.js`): when a scene can show something the HTML does not tell, make `walk.js` give `null` for that frame. `reuse.sh` checks both.

## Speed changes

Compare with Remotion every time: `bench/run.sh "karka:--software" "karka:--gpu" "remotion:--hardware-acceleration=if-possible"`.
- The Remotion copy lives in `~/Test/my-video/src/karka-bench/`. Leave the rest of that project alone.
- Remotion renders on `--port=3917`.
- The machine is an M1 with 8 GB, so check `sysctl vm.swapusage` before trusting a slow run.

## Rules

- karka is a general-purpose, AI-controlled editor, not a quiz tool. Keep brand looks (fonts, palettes, hooks) out of the runtime.
- Phone safe zone: the runtime's `<SafeArea>` and the Studio's overlay (`packages/studio/src/app/App.tsx`) must agree. Both scale from 250/200/440/96 at 1080 wide.
