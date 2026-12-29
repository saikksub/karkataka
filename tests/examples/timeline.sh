#!/usr/bin/env bash
# End to end, the timeline edits: cut footage up with `karka` commands and `karka edit`, render it,
# and check the pictures and the sound of the result.
#
#   tests/examples/timeline.sh        exit code 0 when everything passes
#
# The footage is red for source frames 0-59 and green for 60-119, with a tone throughout
# (examples/edit/make-media.sh), so a pixel or a silence says which part is playing.
set -euo pipefail
cd "$(dirname "$0")/../.."
if [[ -z ${KARKA:-} ]]; then
  if [[ $(uname -s) == Darwin ]]; then KARKA=$PWD/target/bundle/karka.app/Contents/MacOS/karka; else KARKA=$PWD/target/release/karka; fi
fi
k() { "$KARKA" --json "$@"; }
dir=out/examples/timeline
rm -rf "$dir" && mkdir -p "$dir"
p=$dir/project
k new "$p" --width 320 --height 180 --empty >/dev/null
examples/edit/make-media.sh "$p/media" >/dev/null

failed=0
check() { # check <what> <got> <expected>
  if [[ $2 == "$3" ]]; then echo "ok      $1"; else echo "FAILED  $1: got $2, expected $3"; failed=$((failed + 1)); fi
}
json() { node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{const v=JSON.parse(s);console.log(eval(process.argv[1]))})' "$1"; }
# A track as "start-end:type ...", gaps as "start-end:gap".
row() { k timeline "$p" | json "v.result.tracks.find(t=>t.track=='$1').items.map(i=>i.start+'-'+i.end+':'+(i.gap?'gap':i.type)).join(' ')"; }

k add-track "$p" --id V1 >/dev/null
k add "$p" --track V1 type=video src=media/clip.mp4 id=shot >/dev/null
check "the whole file" "$(row V1)" "0-120:video"

# As one list of JSON edits, from stdin: take out source frames 30-59, and hold a red frame.
printf '[{"op":"extract","from":30,"to":60},{"op":"freeze","clip":"shot","at":10,"frames":20,"id":"hold"}]' | k edit "$p" - >"$dir/edit.json"
check "a list of edits" "$(json 'v.ok+" "+v.result.results.length' <"$dir/edit.json")" "true 2"
check "extract, then freeze" "$(row V1)" "0-10:video 10-30:image 30-50:video 50-110:video"
# A second of blue before the green part, then moved to the front with the rest following.
k add "$p" --track V1 --mode insert type=color color=blue start=50 duration=10 id=blue >/dev/null
check "insert pushes the rest" "$(row V1)" "0-10:video 10-30:image 30-50:video 50-60:color 60-120:video"
k move "$p" blue --start 0 --mode insert --ripple >/dev/null
check "move closes the hole" "$(row V1)" "0-10:color 10-20:video 20-40:image 40-60:video 60-120:video"
# The green part's sound on its own, stopping a second before the picture does.
green=$(k timeline "$p" --at 80 | json 'v.result.tracks[0].items[0].clip')
k detach-audio "$p" "$green" --id sound >/dev/null
k trim "$p" sound --end 90 >/dev/null
check "detached and trimmed sound" "$(k timeline "$p" | json 'v.result.tracks[0].items.map(i=>i.start+"-"+i.end).join(" ")')" "0-60 60-90"
# A mistake, taken back.
k remove "$p" "$green" --ripple >/dev/null
k undo "$p" >/dev/null
check "undo brings the clip back" "$(row V1)" "0-10:color 10-20:video 20-40:image 40-60:video 60-120:video"
check "past the end of the file is refused" "$(k trim "$p" "$green" --end 121 | json 'v.ok+" "+/only 120 frames/.test(v.error)')" "false true"
check "project is valid" "$(k validate "$p" | json v.ok)" true

check "render ok" "$(k render "$p" --out "$dir/timeline.mp4" 2>/dev/null | json 'v.ok+" "+v.result.frames')" "true 120"
# The colour of every frame, as runs: "blue x10 red x50 green x60".
runs=$(ffmpeg -loglevel error -i "$dir/timeline.mp4" -vf "scale=1:1,format=rgb24" -f rawvideo - | od -An -v -tu1 | xargs -n3)
runs=$(awk 'NF == 3 { c = ($1 > 200 && $2 < 80) ? "red" : ($3 > 200 && $1 < 80) ? "blue" : ($2 > 90 && $1 < 80) ? "green" : "rgb(" $1 "," $2 "," $3 ")"; print c }' <<<"$runs" | uniq -c | awk '{ printf "%s%s x%s", (NR > 1 ? " " : ""), $2, $1 }')
check "every frame of the picture" "$runs" "blue x10 red x50 green x60"
# Sound: none under the blue (0-10) and the held frame (20-40), and none after 90.
sound=$(ffmpeg -hide_banner -i "$dir/timeline.mp4" -af silencedetect=noise=-40dB:d=0.1 -f null - 2>&1 | grep -oE 'silence_(start|end): [0-9.]+' | awk '{ printf "%s%s%.0f", (NR > 1 ? " " : ""), ($1 ~ /start/ ? "off@" : "on@"), $2 * 30 }')
check "every change of the sound" "${sound% on@120}" "off@0 on@10 off@20 on@40 off@90"
echo "$failed failed"
exit "$failed"
