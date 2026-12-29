#!/usr/bin/env bash
# End to end, `karka map`: a scene with parts at known frames, checked against the map and against
# the pictures (each part is a colour of its own).
#
#   tests/examples/map.sh        exit code 0 when everything passes
set -euo pipefail
cd "$(dirname "$0")/../.."
if [[ -z ${KARKA:-} ]]; then
  if [[ $(uname -s) == Darwin ]]; then KARKA=$PWD/target/bundle/karka.app/Contents/MacOS/karka; else KARKA=$PWD/target/release/karka; fi
fi
k() { "$KARKA" --json "$@"; }
dir=out/examples/map
rm -rf "$dir" && mkdir -p "$dir"
p=$dir/project
k new "$p" --width 320 --height 180 --empty >/dev/null
mkdir -p "$p/lib" && ffmpeg -v error -f lavfi -i sine=d=1 "$p/media/ding.wav"
cat >"$p/lib/parts.tsx" <<'TSX'
export const Fill = (p: { color: string; children?: any }) => <div style={{ position: "absolute", inset: "0", background: p.color }}>{p.children}</div>;
export function Answer() { return <Fill color="#00f" />; }
TSX
cat >"$p/scenes/Quiz.tsx" <<'TSX'
import { Audio, Sequence, useFrame } from "@karkataka/runtime";
import { Show } from "solid-js";
import { Answer, Fill } from "../lib/parts";
const Question = () => <Fill color="#f00"><Hint /></Fill>;
const Hint = () => { const f = useFrame(); return <Show when={f() >= 12}><b>hint</b></Show>; };
export default function Quiz() {
  return <Fill color="#0f0"><Sequence from={0} duration={25}><Question /></Sequence><Sequence from={40}><Answer /><Audio src="media/ding.wav" start={3} /></Sequence></Fill>;
}
TSX
k scene "$p" Quiz --duration 60 >/dev/null
k edit "$p" '{"op":"add","track":"V1","mode":"insert","fields":{"type":"color","color":"black","start":0,"duration":10}}' >/dev/null

failed=0
check() { # check <what> <got> <expected>
  if [[ $2 == "$3" ]]; then echo "ok      $1"; else echo "FAILED  $1: got $2, expected $3"; failed=$((failed + 1)); fi
}
json() { node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{const v=JSON.parse(s);const clip=v.result?.tracks?.[0].items.find(i=>i.parts);const row=l=>(l??[]).map(p=>`${p.name} ${p.start}-${p.end} ${p.file}:${p.line}${p.parts?` (${row(p.parts)})`:""}`).join(", ");console.log(eval(process.argv[1]))})' "$1"; }
colour() { k still "$p" --software --frame "$1" --out "$dir/$1.png" >/dev/null; ffmpeg -v error -i "$dir/$1.png" -vf "crop=4:4:300:160,scale=1:1,format=rgb24" -f rawvideo - | xxd -p; }

k map "$p" --depth 2 >"$dir/map.json"
check "the parts, 10 frames in" "$(json 'row(clip.parts)' <"$dir/map.json")" "Question 10-35 scenes/Quiz.tsx:4 (Hint 22-35 scenes/Quiz.tsx:5), Answer 50-70 lib/parts.tsx:2"
check "the sound" "$(json 'JSON.stringify(clip.sounds)' <"$dir/map.json")" '[{"src":"media/ding.wav","start":53}]'
check "the files" "$(json 'clip.files.join(" ")' <"$dir/map.json")" "lib/parts.tsx scenes/Quiz.tsx"
check "one frame" "$(k map "$p" --at 34 | json 'row(clip.parts)')" "Question 10-35 scenes/Quiz.tsx:4"
check "between parts" "$(k map "$p" --at 35 | json 'row(clip.parts)')" ""
check "past the end is refused" "$(k map "$p" --at 70 | json 'v.ok+" "+v.error')" "false --at must be from 0 to 69 (got 70)"
check "the pictures agree" "$(colour 34) $(colour 35) $(colour 49) $(colour 50)" "ff0000 00ff00 00ff00 0000ff"
check "the chart" "$("$KARKA" map "$p" | grep -c '█')" 4
check "nothing left behind" "$(ls -A "$p/.karka/build" | wc -l | tr -d ' ')" 0
echo 'export default () => { throw new Error("broken on purpose"); };' >"$p/scenes/Quiz.tsx"
check "a scene that fails says why" "$(k map "$p" | json 'v.ok+" "+v.error.includes("broken on purpose")')" "false true"
echo "$failed failed"
exit "$failed"
