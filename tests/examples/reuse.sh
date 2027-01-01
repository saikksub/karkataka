#!/usr/bin/env bash
# End to end, rendering only what changed: edit a project step by step, render it after each step,
# and check that the video is the one a copy of the project with nothing kept renders, pixel by
# pixel (lossless x264) and sample by sample, while only the frames the edit touched were drawn.
#
#   tests/examples/reuse.sh        exit code 0 when everything passes
#   PAINT=--gpu tests/examples/reuse.sh    the same on the GPU (slower at this size)
set -euo pipefail
cd "$(dirname "$0")/../.."
if [[ -z ${KARKA:-} ]]; then
  if [[ $(uname -s) == Darwin ]]; then KARKA=$PWD/target/bundle/karka.app/Contents/MacOS/karka; else KARKA=$PWD/target/release/karka; fi
fi
k() { "$KARKA" --json "$@"; }
dir=out/examples/reuse
rm -rf "$dir" && mkdir -p "$dir"
p=$dir/project
k new "$p" --width 320 --height 180 >/dev/null # the starter scene, animated
# Every frame differs, at a frame rate that is not the project's: a frame out of place shows.
footage() { ffmpeg -v error -y -f lavfi -i "$1=size=320x180:rate=25:duration=4" -f lavfi -i "sine=frequency=330:duration=4" -c:v libx264 -pix_fmt yuv420p -c:a aac "$p/media/clip.mp4"; }
mkdir -p "$p/media" && footage testsrc2

failed=0
json() { node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{const v=JSON.parse(s);console.log(eval(process.argv[1]))})' "$1"; }
sums() { ffmpeg -v error -i "$1" -map 0 -f framemd5 - | grep -v '^#' | awk -F, '{ print $1, $2, $3, $NF }'; }
render() { k render "$1" --encoder libx264 --quality 0 --mode single ${PAINT:---software} --out "$2" 2>"$2.log" || cat "$2.log"; }
# The same video? On the GPU, two full renders of one project already differ by a rounding error in
# a frame or two (about 60 dB), so there every frame has to be within 50 dB; a wrong one is not.
same() {
  if [[ ${PAINT:-} != --gpu ]]; then diff <(sums "$1") <(sums "$2") >"$dir/diff.txt"; return; fi
  diff <(sums "$1" | awk '$1 == "1"') <(sums "$2" | awk '$1 == "1"') >"$dir/diff.txt" || return 1
  [[ $(sums "$1" | wc -l) == $(sums "$2" | wc -l) ]] || return 1
  ffmpeg -v error -i "$1" -i "$2" -lavfi "psnr=stats_file=$dir/psnr.txt" -f null - || return 1
  awk '{ split($6, a, ":"); if (a[2] != "inf" && a[2] < 50) { print "< " $0; bad = 1 } } END { exit bad }' "$dir/psnr.txt" >"$dir/diff.txt"
}
# step <what> <fewest frames drawn> <most>: render, and compare with a render from nothing.
step() {
  rm -rf "$dir/clean" && mkdir "$dir/clean" && cp -Rp "$p/." "$dir/clean/" && rm -rf "$dir/clean/.karka/pieces" "$dir/clean/.karka/frames"
  local got clean
  # Side by side: they share nothing.
  render "$dir/clean" "$dir/clean.mp4" >"$dir/clean.json" &
  got=$(render "$p" "$dir/got.mp4")
  wait
  clean=$(<"$dir/clean.json")
  read -r ok frames drawn <<<"$(json 'v.ok+" "+v.result?.frames+" "+v.result?.frames_drawn' <<<"$got")"
  if [[ $ok != true || $(json 'v.result.frames_reused' <<<"$clean") != 0 ]]; then
    echo "FAILED  $1: $got $clean"; failed=$((failed + 1))
  elif ((drawn < $2 || drawn > $3)); then
    echo "FAILED  $1: drew $drawn of $frames frames, expected $2 to $3"; failed=$((failed + 1))
  elif ! same "$dir/got.mp4" "$dir/clean.mp4"; then
    echo "FAILED  $1: not the video a full render makes ($(grep -c '^<' "$dir/diff.txt") lines differ)"; failed=$((failed + 1))
  else
    echo "ok      $1: drew $drawn of $frames frames"
  fi
}

k add-track "$p" --id F --index 0 >/dev/null
k add-track "$p" --id T1 >/dev/null
scene=$(k show "$p" | json 'v.result.project.tracks.flatMap(t=>t.clips).find(c=>c.type=="component").id')
k set "$p" "$scene" start=120 duration=150 >/dev/null
k add "$p" --track F type=video src=media/clip.mp4 id=shot start=0 >/dev/null
k add "$p" --track T1 type=text text=Title start=160 duration=50 fadeIn=10 fadeOut=10 id=title >/dev/null
step "the first render" 270 270
step "nothing changed" 0 0
k set "$p" shot volume=0.3 >/dev/null
step "only the sound" 0 0
k add "$p" --track F type=video src=media/clip.mp4 trim=60 start=270 duration=40 id=outro >/dev/null
step "a video at the end" 40 51
k add "$p" --track F --mode insert --all type=video src=media/clip.mp4 trim=17 start=120 duration=30 id=middle >/dev/null
step "a video in the middle, the rest moved" 30 60
k set "$p" title text=Changed >/dev/null
step "a title's text" 50 200
k split "$p" shot --at 50 >/dev/null
step "a split that changes nothing" 0 0
k trim "$p" shot --start 7 --ripple --all >/dev/null
step "a trimmed start" 1 200
# The file behind a clip, replaced: the clip, and the scenes, which might load any file.
footage testsrc
step "a replaced media file" 150 333
# A scene's code: its frames, not the video before it or after it.
sed -i.bak 's/"120px"/"60px"/' "$p/scenes/Hello.tsx" && rm "$p/scenes/Hello.tsx.bak"
step "a scene's code" 150 250
k undo "$p" >/dev/null && k redo "$p" >/dev/null
step "undone and redone" 0 0

# One long scene, edited inside: only the frames that look different, though all its code is new.
p=$dir/long
k new "$p" --width 320 --height 180 >/dev/null
scene=$(k show "$p" | json 'v.result.project.tracks.flatMap(t=>t.clips).find(c=>c.type=="component").id')
k set "$p" "$scene" duration=700 >/dev/null
cat >"$p/scenes/Hello.tsx" <<'TSX'
import { useFrame, waitFor } from "@karkataka/runtime";
import { Show } from "solid-js";

const paint = (el: HTMLCanvasElement) => {
  const c = el.getContext("2d")!;
  c.fillStyle = "red";
  c.fillRect(0, 0, 60, 60);
};
const scroll = (el: HTMLElement) => queueMicrotask(() => (el.scrollTop = 0));

export default function Hello() {
  const f = useFrame();
  return (
    <div style={{ position: "absolute", inset: "0", background: "#123", color: "#fff", "font-size": "40px" }}>
      <span>{(f(), waitFor(new Promise((r) => requestAnimationFrame(r))), f())}</span>
      <Show when={f() < 200}><canvas width="60" height="60" ref={paint} /></Show>
      <Show when={f() >= 400 && f() < 440}><b>label</b></Show>
      {/* scroller */}
    </div>
  );
}
TSX
change() { sed -i.bak "$1" "$p/scenes/Hello.tsx" && rm "$p/scenes/Hello.tsx.bak"; }
step "a long scene" 700 700
change 's/>label</>other</'
step "a word in a long scene, and its canvas" 240 500
change 's/>other</>label</'
step "the word back" 0 0
change 's/"red"/"lime"/'
step "what a canvas shows" 200 440
change 's|{/\* scroller \*/}|<div ref={scroll} style={{ height: "40px", overflow: "hidden" }}><p>one</p><p>two</p></div>|'
step "a scrolled box" 700 700
change 's/scrollTop = 0/scrollTop = 60/'
step "how far it is scrolled" 700 700
echo "$failed failed"
exit "$failed"
