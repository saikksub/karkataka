#!/usr/bin/env bash
# End to end, `karka still`: several frames at once, and the browser kept open between commands.
# Each frame of the scene is a grey of its own, so a picture says which frame it shows.
#
#   tests/examples/stills.sh        exit code 0 when everything passes
set -euo pipefail
cd "$(dirname "$0")/../.."
if [[ -z ${KARKA:-} ]]; then
  if [[ $(uname -s) == Darwin ]]; then KARKA=$PWD/target/bundle/karka.app/Contents/MacOS/karka; else KARKA=$PWD/target/release/karka; fi
fi
dir=out/examples/stills
rm -rf "$dir" && mkdir -p "$dir"
# A home of its own: the user's open browser is left alone. Short, as a socket's path must be.
export KARKA_HOME=$(mktemp -d /tmp/karka-stills.XXXXXX) KARKA_KEEP_BROWSER_SECS=30
trap 'rm -rf "$KARKA_HOME"' EXIT
k() { "$KARKA" --json "$@" --software; }
p=$dir/project
"$KARKA" new "$p" --width 320 --height 180 --empty >/dev/null
scene() { # scene <red> [extra code]
  cat >"$p/scenes/Grey.tsx" <<TSX
import { useFrame, waitFor } from "@karkataka/runtime";
import dot from "../media/dot.png";
export default function Grey() {
  const f = useFrame();
  return <div style={{ position: "absolute", inset: "0", background: \`rgb($1, \${f()}, \${f()})\` }}>{(() => { $2 })()}<img src={dot} ref={(img) => waitFor(img.decode())} style={{ position: "absolute", left: "0", top: "0" }} /></div>;
}
TSX
}
dot() { ffmpeg -v error -y -f lavfi -i "color=$1:s=40x40" -frames:v 1 "$p/media/dot.png"; }
dot blue; scene 0 ""
"$KARKA" scene "$p" Grey --duration 200 >/dev/null

failed=0
check() { # check <what> <got> <expected>
  if [[ $2 == "$3" ]]; then echo "ok      $1"; else echo "FAILED  $1: got $2, expected $3"; failed=$((failed + 1)); fi
}
json() { node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{const v=JSON.parse(s);console.log(eval(process.argv[1]))})' "$1"; }
colour() { ffmpeg -v error -i "$1" -vf "crop=4:4:${2:-300}:${3:-100},scale=1:1,format=rgb24" -f rawvideo - | xxd -p; }
sockets() { find "$KARKA_HOME/run" -type s 2>/dev/null | wc -l | tr -d ' '; }

check "one still has one result" "$(k still "$p" --frame 16 | json 'v.result.frame+" "+v.result.png.endsWith("out/project-16.png")')" "16 true"
check "it shows its frame" "$(colour "$p/out/project-16.png")" "001010"
check "its browser is still open" "$(sockets)" 1
check "several, in any order" "$(k still "$p" --frame 150,3,64 --out "$dir/f{frame}.png" | json 'v.result.stills.map(s=>s.frame).join()')" "150,3,64"
check "each shows its own frame" "$(colour "$dir/f3.png") $(colour "$dir/f64.png") $(colour "$dir/f150.png")" "000303 004040 009696"
check "several need {frame}" "$(k still "$p" --frame 1,2 --out "$dir/x.png" | json 'v.error.includes("{frame}")')" true
check "past the end is refused" "$(k still "$p" --frame 1,200 | json 'v.error')" "frame must be from 0 to 199 (got 200)"

dot red; scene 9 ""
k still "$p" --frame 64 --out "$dir/new.png" >/dev/null
check "an open browser shows new code and a new picture" "$(colour "$dir/new.png") $(colour "$dir/new.png" 10 10 | cut -c1)" "094040 f"

k still "$p" --frame 1,50,100 --out "$dir/a{frame}.png" >/dev/null & a=$!
k still "$p" --frame 2,51,101 --out "$dir/b{frame}.png" >/dev/null & b=$!
wait $a; wait $b
check "two at the same time" "$(colour "$dir/a100.png") $(colour "$dir/b101.png")" "096464 096565"

scene 9 'if (f() === 50) throw new Error("broken on purpose");'
check "a frame that fails is named" "$(k still "$p" --frame 10,50,60 --out "$dir/e{frame}.png" | json 'v.ok+" "+v.error.startsWith("frame 50: ")+" "+v.error.includes("broken on purpose")')" "false true true"
check "the ones before it are there" "$(ls "$dir" | grep -c '^e')" 1
scene 9 ""
check "and the browser still works" "$(k still "$p" --frame 60 --out "$dir/after.png" | json v.ok) $(colour "$dir/after.png")" "true 093c3c"

ffmpeg -v error -f lavfi -i "color=lime:s=320x180:r=30:d=4" -pix_fmt yuv420p "$p/media/v.mp4"
"$KARKA" edit "$p" '{"op":"add","track":"V1","fields":{"type":"video","src":"media/v.mp4","duration":120}}' >/dev/null
k still "$p" --frame 10,210,310 --out "$dir/v{frame}.png" >/dev/null
check "with footage" "$(colour "$dir/v10.png") $(colour "$dir/v210.png" | cut -c3-4) $(colour "$dir/v310.png" | cut -c3-4)" "090a0a ff ff"
check "only the footage around the stills is cut" "$(find "$p/.karka/frames" -name '*.jpg' | wc -l | tr -d ' ')" 2

check "a browser is open" "$(sockets)" 1
k render "$p" --scale 0.5 --out "$dir/v.mp4" >/dev/null
for _ in 1 2 3 4 5 6 7 8 9 10; do [[ $(sockets) == 0 ]] && break; sleep 0.3; done
check "a render closes it" "$(sockets)" 0
KARKA_KEEP_BROWSER_SECS=0 k still "$p" --frame 5 --out "$dir/own.png" >/dev/null
check "none is kept with 0 seconds" "$(sockets) $(colour "$dir/own.png")" "0 090505"
KARKA_KEEP_BROWSER_SECS=1 k still "$p" --frame 6 --out "$dir/idle.png" >/dev/null
for _ in $(seq 20); do [[ $(sockets) == 0 ]] && break; sleep 0.3; done
check "an unused one closes itself" "$(sockets)" 0
check "nothing left behind" "$(ls -A "$p/.karka/build" | wc -l | tr -d ' ')" 0
echo "$failed failed"
exit "$failed"
