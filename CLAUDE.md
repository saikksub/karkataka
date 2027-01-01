# Karkataka

`karka` is a video editor controlled from the command line, made for AI agents first. A video is a folder with a `project.json` (tracks and clips), `scenes/*.tsx` and `media/`. The full reference is the README of https://github.com/saikksub/karkataka. To change karka itself, use that repo's `karka-dev` skill.

## Editing a video

Use karka's edit commands. Do not write `project.json` by hand, cut media with FFmpeg, or start a new project to change an old one: karka checks each edit, can undo it, and then renders only what changed.

1. **Look:** `karka timeline <project> --json` (clips and gaps; `--at <frame>` for one moment). `karka map <project> --json` shows what is inside each scene: its components, their frames, and the file and line of each, so you can go straight to the code of a moment (`--at <frame>`). `karka fields --json` lists every clip field and every edit with its arguments.
2. **Edit:** `karka edit <project> --json '[...]'` takes several edits, all or nothing. One `karka undo <project>` takes the whole list back. Each edit is also a command of its own (`karka split`, `karka trim`, ...).
3. **Check:** `karka still <project> --frame <n>` makes one frame as a PNG; `--frame 0,45,90` makes several, much faster than one command each. Look at them before rendering.
4. **Render:** `karka render <project> --json`.

If `karka edit` is an "unrecognized subcommand", the installed karka is old: run `scripts/install.sh` in the karkataka repo.

Times are in frames, not seconds. A range runs up to, not including, its end.

| To | Edit |
|---|---|
| Put a video in the middle, the rest moves later | `{"op":"add","track":"V1","mode":"insert","all":true,"fields":{"type":"video","src":"media/b.mp4","start":90}}` |
| Put a video at the end | the same without `start`, `mode` and `all` |
| Cut out a part and close the hole | `{"op":"extract","from":60,"to":90}` |
| Split, move, remove | `split`, `move`, `remove` (`"ripple":true` closes the hole) |
| Join the parts of a split | `join` |
| Edit a video's sound on its own | `detach-audio` |
| Change text, volume, size, props | `{"op":"set","target":"title-1","fields":{"text":"New"}}` |

`"all": true` moves later clips on every track, so titles and sound stay in step.

## Rendering only what changed

`karka render` does this by itself: it draws only the frames that changed and reuses the rest from `.karka/pieces/`. `frames_drawn` and `frames_reused` in the result say how much.

- Render the same project folder again after each edit. A copy without `.karka/`, or another `--scale`, `--encoder` or `--quality`, draws everything.
- Do not delete `.karka/` between renders.
- An edit inside a scene draws only the frames that look different, even if the whole video is one scene. Frames with a canvas, WebGL or a scrolled element are drawn again after any edit of that scene's code.
- Moving clips and changing sound draw little or nothing. Changing or deleting an existing picture, sound or video in the folder draws every scene again, so add new media under a new name. Notes (`.md`, `.txt`) and programs that no scene loads do not count.
- Use `--fresh` only when something karka cannot see has changed: a web page or picture, a file outside the folder, a font, or a file that was missing in the last render.
