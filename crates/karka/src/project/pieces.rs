//! Rendering only what changed. A video is encoded in pieces of a second or so, each kept in
//! `.karka/pieces/` under a hash of everything its frames show. The next render draws the frames
//! of the pieces it cannot find and joins the rest as they are.
//!
//! Two things make a small edit cost little, also when it moves the rest of the video:
//! - A frame's hash (`Look`) says what is seen, not when: the clips showing, and how far into each
//!   one it is. A clip moved in time looks the same.
//! - Pieces are cut where the picture says so (a clip comes or goes, or the hash is a multiple of
//!   `EVERY`), not every N frames, so after an insert the cuts fall in the same places again.
//!
//! A scene's hash holds its code, so any edit of the code changes all its frames. Most of them still
//! show the same: the page is walked through without painting, and a frame is known by the page's
//! HTML instead (`settle`, walk.js).

use super::packages::reachable;
use super::page::Prepared;
use super::{int, tracks};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The shortest piece (only the last may be shorter), the usual gap between cuts, and the longest.
const MIN: u32 = 12;
const EVERY: u64 = 60;
const MAX: u32 = 240;
/// Pieces no recent render used are deleted, oldest first, when the folder is bigger than this.
const KEEP_BYTES: u64 = 4 << 30;
/// Walk through the page only for this many frames or more: fewer are drawn in the time it takes to
/// start Chromium once more.
// shortcut: calibrated on one 8 GB M1, re-measure on other machines.
const MIN_WALK: usize = 600;
/// How many frames' looks a project remembers, so that undoing an edit needs no walk.
const KEEP_LOOKS: usize = 30_000;

/// The pieces of a project's video, and where they are kept.
pub struct Pieces {
    pub dir: PathBuf,
    /// Each piece's frames, and the hash of what they show.
    pub list: Vec<(u64, Range<u32>)>,
    /// The hash of all the page's report (its audio) depends on.
    pub report: u64,
    /// The page's report, if planning already had to ask for it.
    pub page_report: Option<String>,
    /// Use nothing from earlier renders.
    pub fresh: bool,
}

/// What a frame shows.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Look {
    all: u64,
    /// The same for every frame showing the same clips.
    clips: u64,
    /// For a frame with a scene: what its picture depends on besides the page's HTML.
    beside: Option<u64>,
}

/// What walking through the page found (see walk.js).
pub struct Walked {
    /// For each frame asked for, a hash of the page; `None` (or missing, at the end) when its HTML
    /// does not tell all it shows.
    pub looks: Vec<Option<String>>,
    pub report: Option<String>,
}

pub(crate) fn hash(value: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

/// The pieces of `prepared`, to be rendered to `out`. `walk` goes through frames of its page.
pub fn plan(prepared: &Prepared, out: &Path, fresh: bool, walk: impl FnOnce(&[Range<u32>]) -> Option<Walked>) -> Result<Pieces, String> {
    let dir = prepared.dir.join(".karka/pieces");
    crate::files::create_dir(&dir)?;
    let project = &prepared.project;
    let used = reachable(&prepared.sources, &super::page::scene_files(Some(project))).0;
    let code: Vec<&str> = used.iter().filter_map(|f| prepared.sources.get(f)?.as_str()).collect();
    let assets = assets_version(&prepared.dir, &dir.join("files.json"), out, &code)?;
    let mut looks = looks(prepared, assets)?;
    let memory = dir.join(format!("looks-{:016x}", hash(super::page::scene_files(Some(project)))));
    let mut known = if fresh { Vec::new() } else { remembered(&memory) };
    let page_report = settle(&mut looks, &mut known, walk);
    if !known.is_empty() {
        remember(&memory, &known)?;
    }
    let base = hash([&project["width"], &project["height"], &project["fps"], &project["background"]].map(Value::to_string));
    let list = cut(&looks).into_iter().map(|r| (hash((base, looks[r.start as usize..r.end as usize].iter().map(|l| l.all).collect::<Vec<_>>())), r)).collect();
    let report = hash((project.to_string(), json!(prepared.sources).to_string(), &prepared.packages.modules, assets));
    Ok(Pieces { dir, list, report, page_report, fresh })
}

/// Know the frames with a scene by what the page holds, not by the scene's code. `known` has that for
/// frames seen before (a look from the code, and the one to use), and is brought up to date, this
/// video's first. Returns the page's report when it had to be walked through.
fn settle(looks: &mut [Look], known: &mut Vec<(u64, u64)>, walk: impl FnOnce(&[Range<u32>]) -> Option<Walked>) -> Option<String> {
    let mut map: HashMap<u64, u64> = known.iter().copied().collect();
    let unknown: Vec<u32> = (0..looks.len() as u32).filter(|&n| looks[n as usize].beside.is_some() && !map.contains_key(&looks[n as usize].all)).collect();
    let ranges: Vec<Range<u32>> = unknown.chunk_by(|a, b| a + 1 == *b).map(|r| r[0]..r[r.len() - 1] + 1).collect();
    let walked = (unknown.len() >= MIN_WALK).then(|| walk(&ranges)).flatten();
    for (i, &n) in unknown.iter().enumerate() {
        let look = looks[n as usize];
        let page = walked.as_ref().and_then(|w| w.looks.get(i)?.as_ref());
        map.entry(look.all).or_insert_with(|| page.map_or(look.all, |page| hash((page, look.beside))));
    }
    let mut used = HashSet::new();
    let mut now = Vec::new();
    for look in looks.iter_mut().filter(|l| l.beside.is_some()) {
        let to = map[&look.all];
        if used.insert(look.all) {
            now.push((look.all, to));
        }
        look.all = to;
    }
    let room = KEEP_LOOKS.saturating_sub(now.len());
    now.extend(known.iter().filter(|(from, _)| !used.contains(from)).take(room));
    *known = now;
    walked.and_then(|w| w.report)
}

/// This build of karka: another one may draw the same code differently.
pub(crate) fn build() -> u64 {
    hash(std::env::current_exe().ok().and_then(|exe| stamp(&exe)))
}

/// The looks an earlier render by this build left in `file`: pairs of numbers after the build's.
fn remembered(file: &Path) -> Vec<(u64, u64)> {
    let bytes = std::fs::read(file).unwrap_or_default();
    let mut numbers = bytes.as_chunks::<8>().0.iter().map(|b| u64::from_le_bytes(*b));
    if numbers.next() != Some(build()) {
        return Vec::new();
    }
    std::iter::from_fn(|| Some((numbers.next()?, numbers.next()?))).collect()
}

fn remember(file: &Path, known: &[(u64, u64)]) -> Result<(), String> {
    let numbers = std::iter::once(build()).chain(known.iter().flat_map(|&(from, to)| [from, to]));
    write_whole(file, &numbers.flat_map(u64::to_le_bytes).collect::<Vec<u8>>())
}

/// Where to cut a video of these frames.
fn cut(looks: &[Look]) -> Vec<Range<u32>> {
    let len = looks.len() as u32;
    // A clip comes or goes: where edits happen, so no other cut is made just before one, or just
    // before the end, which is one as soon as a clip is added there.
    let edge = |n: u32| looks[n as usize].clips != looks[n as usize - 1].clips;
    let mut found = Vec::new();
    let mut start = 0;
    for n in 1..len {
        let here = edge(n) || (looks[n as usize].all.is_multiple_of(EVERY) && n + MIN <= len && !(n + 1..n + MIN).any(edge));
        if (here && n - start >= MIN) || n - start == MAX {
            found.push(start..n);
            start = n;
        }
    }
    found.push(start..len);
    found
}

/// A clip that shows something, and what all its frames have in common.
struct Shown<'a> {
    clip: &'a Value,
    from: u64,
    duration: u64,
    scene: bool,
    /// Where its first frame (a video: its source's) would be: the two parts of a split video
    /// have the same, being one run of pictures. Always 0 for a clip that stands still.
    runs_from: i64,
    hash: u64,
}

/// The look of every frame. This mirrors what the player draws (packages/player/src/Player.tsx).
fn looks(prepared: &Prepared, assets: u64) -> Result<Vec<Look>, String> {
    let project = &prepared.project;
    let mut code = HashMap::new();
    let mut shown = Vec::new();
    for track in tracks(project).iter().filter(|t| t["hidden"] != true) {
        for clip in track["clips"].as_array().into_iter().flatten().filter(|c| c["type"] != "audio") {
            let scene = clip["type"] == "component";
            let mut fields = clip.as_object().cloned().unwrap_or_default();
            // Not seen, or counted per frame below. A field not listed here counts as seen.
            fields.retain(|key, _| !["id", "start", "trim", "volume", "audio", "path", "url", "frames"].contains(&key.as_str()) && (scene || !["duration", "fadeIn", "fadeOut"].contains(&key.as_str())));
            let source = match clip["type"].as_str() {
                Some("component") => {
                    let file = clip["module"].as_str().unwrap_or("").trim_start_matches("@project/");
                    *code.entry(file).or_insert_with(|| hash((code_of(prepared, file), assets)))
                }
                Some("image") => hash(clip["path"].as_str().and_then(|p| stamp(Path::new(p)))),
                _ => 0,
            };
            let (from, duration) = (int(&clip["start"], 0).unwrap_or(0), int(&clip["duration"], 0).unwrap_or(0));
            let runs_from = if scene || clip["type"] == "video" { from as i64 - int(&clip["trim"], 0).unwrap_or(0) as i64 } else { 0 };
            shown.push(Shown { clip, from, duration, scene, runs_from, hash: hash((Value::Object(fields).to_string(), source)) });
        }
    }
    let mut pictures = HashMap::new();
    (0..prepared.duration)
        .map(|n| {
            let (mut all, mut clips, mut beside) = (DefaultHasher::new(), DefaultHasher::new(), DefaultHasher::new());
            let mut scene = false;
            for s in shown.iter().filter(|s| (s.from..s.from + s.duration).contains(&n)) {
                let at = n - s.from;
                (s.hash, s.runs_from).hash(&mut clips);
                s.hash.hash(&mut all);
                if s.scene {
                    at.hash(&mut all);
                    // The HTML has the names of the files it shows, not what is in them.
                    assets.hash(&mut beside);
                    scene = true;
                } else {
                    let shows = (fade(s.clip, at, s.duration), picture(s.clip, at, &mut pictures)?);
                    shows.hash(&mut all);
                    (s.hash, shows).hash(&mut beside);
                }
            }
            Ok(Look { all: all.finish(), clips: clips.finish(), beside: scene.then(|| beside.finish()) })
        })
        .collect()
}

/// How far into its fades a clip is at its frame `at`: nothing outside them, where they do nothing.
fn fade(clip: &Value, at: u64, duration: u64) -> [Option<(u64, u64)>; 2] {
    let of = |key: &str, passed: u64| int(&clip[key], 0).filter(|&len| passed < len).map(|len| (passed, len));
    [of("fadeIn", at), of("fadeOut", duration - at)]
}

/// The picture a video clip shows at its frame `at`. Hashed from the extracted JPEG, not from the
/// source's name and time, so it is right however the source's frame rate falls on the project's.
fn picture(clip: &Value, at: u64, seen: &mut HashMap<String, u64>) -> Result<u64, String> {
    let frames = &clip["frames"];
    let (first, count) = (int(&frames["first"], 0).unwrap_or(0), int(&frames["count"], 0).unwrap_or(0));
    let Some(dir) = frames["dir"].as_str().filter(|_| count > 0) else { return Ok(0) };
    let file = format!("{dir}/{:06}.jpg", at.saturating_sub(first).min(count - 1) + 1);
    if let Some(&found) = seen.get(&file) {
        return Ok(found);
    }
    let found = hash(std::fs::read(&file).map_err(|e| format!("cannot read {file}: {e}"))?);
    seen.insert(file, found);
    Ok(found)
}

/// All the code the scene file `file` runs, and what it can read of the project around it.
fn code_of(prepared: &Prepared, file: &str) -> u64 {
    let (files, npm) = reachable(&prepared.sources, &[file.to_string()]);
    let code: Vec<(&String, &str)> = files.iter().filter_map(|f| Some((f, prepared.sources.get(f)?.as_str()?))).collect();
    let mentions = |word: &str| code.iter().any(|(_, text)| text.contains(word));
    let packages = (!npm.is_empty()).then_some((&prepared.packages.modules, &prepared.packages.aliases));
    // `config.frames` is the video's length; `window.__karkaProject` is all of it.
    let length = may_read_length(&code.iter().map(|(_, text)| *text).collect::<Vec<_>>().join("\n")).then_some(prepared.duration);
    let project = mentions("__karka").then(|| prepared.project.to_string());
    hash((code, packages, length, project))
}

/// Can this code (all of a scene's files) get at `config.frames`? Any use of `config` but its other
/// fields counts, also one under another name. A key or a field called `config`, as in
/// `spring({ config: { damping: 200 } })`, is something else, unless a file imports a whole module:
/// then `runtime.config` is possible.
fn may_read_length(code: &str) -> bool {
    static HARMLESS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bimport\s*\{[^}]*\}\s*from\b|\bconfig\s*\.\s*(?:fps|width|height|props)\b").expect("a valid pattern"));
    static OTHER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[{,;]\s*config\s*\??\s*:|[\w\])]\s*\??\.\s*config\b").expect("a valid pattern"));
    static RENAMED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bconfig\s+as\b").expect("a valid pattern"));
    static WHOLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\*\s*(?:as\s+[\w$]+\s*)?from\s*["'](?:@karkataka/|[./])|\bimport\s*\(\s*(?:["'`](?:@karkataka/|[./])|[^"'`\s])"#).expect("a valid pattern"));
    let mut rest = HARMLESS.replace_all(code, "").into_owned();
    if !WHOLE.is_match(code) {
        rest = OTHER.replace_all(&rest, "").into_owned();
    }
    RENAMED.is_match(code) || rest.contains("config")
}

/// A file's size and time of change.
fn stamp(path: &Path) -> Option<(u64, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.len(), nanos(meta.modified().ok()?)))
}

fn nanos(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos() as u64
}

/// Notes and programs kept beside a video: a scene can load one, but only counts as doing so when
/// the video's code has its name at the end of a string, or makes names with its extension.
const NOTES: [&str; 9] = ["md", "txt", "c", "h", "cpp", "py", "sh", "mjs", "csv"];

/// A number that changes when a file of the project that a scene may load (a picture, a font)
/// changes or goes. Which ones a scene loads is not known, so any of them counts; a new file does
/// not, or adding footage would draw every scene again. `known` is where the files are remembered.
// shortcut: a scene that showed a missing file keeps that picture once the file is there, use
// --fresh; track the files each scene loads if that turns out to happen.
fn assets_version(dir: &Path, known: &Path, out: &Path, code: &[&str]) -> Result<u64, String> {
    let in_code = |word: &str| code.iter().any(|text| text.contains(word));
    // Does code make names that end like this, as in `notes/${id}.txt` or id + ".txt"?
    let made: Vec<&str> = NOTES.into_iter().filter(|e| ["}", "\"", "'", "`"].iter().any(|before| in_code(&format!("{before}.{e}")))).collect();
    let mut files = Map::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(folder) = stack.pop() {
        for entry in crate::files::read_dir(&folder)?.filter_map(Result::ok) {
            let (path, name) = (entry.path(), entry.file_name().to_string_lossy().into_owned());
            // Code is compared by its text; `out` and this render's own file are not a scene's.
            let code = path.extension().is_some_and(|e| super::page::CODE.contains(&e.to_string_lossy().as_ref()));
            if name.starts_with('.') || ["node_modules", "out", "target"].contains(&name.as_str()) || code || path == out {
                continue;
            }
            if path.is_dir() {
                stack.push(path);
            } else if NOTES.iter().any(|e| path.extension().is_some_and(|x| x == *e) && !made.contains(e)) && !["\"", "'", "`", "?", "#"].iter().any(|after| in_code(&format!("{name}{after}"))) {
                continue;
            } else if let Some((len, time)) = stamp(&path) {
                files.insert(path.to_string_lossy().into_owned(), json!([len, time]));
            }
        }
    }
    let old: Value = std::fs::read_to_string(known).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let same = old["files"].as_object().is_some_and(|o| o.iter().all(|(path, stamp)| files.get(path) == Some(stamp) || Path::new(path) == out));
    let version = old["version"].as_u64().filter(|_| same).unwrap_or_else(|| nanos(SystemTime::now()));
    write_whole(known, json!({ "version": version, "files": files }).to_string().as_bytes())?;
    Ok(version)
}

/// Write a file so that another render never sees half of it.
pub(crate) fn write_whole(path: &Path, contents: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    crate::files::write(&tmp, contents)?;
    crate::files::rename(&tmp, path)
}

/// Mark the files in `used` as used now, and delete the oldest others while `dir` holds more than
/// `KEEP_BYTES`. What a stopped render left behind goes after a day.
pub(crate) fn tidy(dir: &Path, used: &[PathBuf]) {
    tidy_to(dir, used, KEEP_BYTES);
}

fn tidy_to(dir: &Path, used: &[PathBuf], keep: u64) {
    let now = SystemTime::now();
    for path in used {
        let _ = std::fs::File::options().append(true).open(path).and_then(|f| f.set_modified(now));
    }
    let mut total = 0;
    let mut others = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let (path, Ok(meta)) = (entry.path(), entry.metadata()) else { continue };
        let time = meta.modified().unwrap_or(now);
        if meta.is_dir() {
            if now.duration_since(time).is_ok_and(|age| age > Duration::from_secs(86_400)) {
                let _ = std::fs::remove_dir_all(path);
            }
            continue;
        }
        total += meta.len();
        if path.extension().is_some_and(|e| e == "mp4") && !used.contains(&path) {
            others.push((time, meta.len(), path));
        }
    }
    others.sort();
    for (_, len, path) in others {
        if total <= keep {
            break;
        }
        if std::fs::remove_file(path).is_ok() {
            total -= len;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::clips;
    use crate::project::packages::Packages;

    /// A project ready to render; `scenes` are its code files.
    fn prepared(tracks: Value, scenes: &[(&str, &str)]) -> Prepared {
        let mut project = json!({ "width": 320, "height": 180, "fps": 30, "tracks": tracks });
        project["duration"] = json!(clips(&project).map(|(_, c)| c["start"].as_u64().unwrap() + c["duration"].as_u64().unwrap()).max().unwrap_or(1));
        let duration = project["duration"].as_u64().unwrap();
        let sources = scenes.iter().map(|(k, v)| (k.to_string(), json!(v))).collect();
        Prepared { page: PathBuf::new(), dir: PathBuf::new(), project, duration, sources, packages: Packages::default() }
    }
    fn track(clips: Value) -> Value {
        json!({ "id": "V", "clips": clips })
    }
    fn scene(start: u64, duration: u64, name: &str) -> Value {
        json!({ "id": format!("{name}{start}"), "type": "component", "component": name, "module": format!("@project/{name}"), "start": start, "duration": duration })
    }
    fn text(start: u64, duration: u64, text: &str) -> Value {
        json!({ "id": format!("t{start}"), "type": "text", "text": text, "start": start, "duration": duration })
    }
    /// Each piece's hash and length.
    fn pieces(p: &Prepared) -> Vec<(u64, u32)> {
        let looks = looks(p, 0).unwrap();
        cut(&looks).into_iter().map(|r| (hash(looks[r.start as usize..r.end as usize].iter().map(|l| l.all).collect::<Vec<_>>()), r.end - r.start)).collect()
    }
    /// Frames of `after` in pieces `before` does not have.
    fn drawn(before: &Prepared, after: &Prepared) -> u32 {
        let had = pieces(before);
        pieces(after).iter().filter(|p| !had.contains(p)).map(|p| p.1).sum()
    }
    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("karka-pieces-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const CODE: [(&str, &str); 2] = [("a.tsx", "import './lib'; a"), ("lib.ts", "lib")];

    #[test]
    fn pieces_cover_every_frame_once_and_keep_to_their_sizes() {
        let p = prepared(json!([track(json!([scene(0, 1000, "a.tsx"), text(1000, 700, "still")])), track(json!([text(5, 12, "x"), text(400, 33, "y")]))]), &CODE);
        let cuts = cut(&looks(&p, 0).unwrap());
        assert_eq!(cuts.first().unwrap().start, 0);
        assert_eq!(cuts.last().unwrap().end, 1700);
        assert!(cuts.windows(2).all(|w| w[0].end == w[1].start));
        assert!(cuts[..cuts.len() - 1].iter().all(|r| (MIN..=MAX).contains(&(r.end - r.start))), "{cuts:?}");
        assert!(cuts.iter().any(|r| r.start == 1000), "a cut where one clip ends and the next starts");
        assert_eq!(cut(&[Look { all: 1, clips: 1, beside: None }]), vec![0..1]);
    }

    #[test]
    fn only_what_an_edit_touches_is_drawn_again() {
        let before = prepared(json!([track(json!([scene(0, 900, "a.tsx"), scene(900, 900, "a.tsx")]))]), &CODE);
        assert_eq!(drawn(&before, &before), 0);
        // At the end: the new clip. In front, and between: the new clip, the rest only moves.
        let end = prepared(json!([track(json!([scene(0, 900, "a.tsx"), scene(900, 900, "a.tsx"), text(1800, 100, "new")]))]), &CODE);
        assert_eq!(drawn(&before, &end), 100);
        let front = prepared(json!([track(json!([text(0, 100, "new"), scene(100, 900, "a.tsx"), scene(1000, 900, "a.tsx")]))]), &CODE);
        assert_eq!(drawn(&before, &front), 100);
        let middle = prepared(json!([track(json!([scene(0, 900, "a.tsx"), text(900, 100, "new"), scene(1000, 900, "a.tsx")]))]), &CODE);
        assert_eq!(drawn(&before, &middle), 100);
        // A title over 40 frames in the middle: the pieces it touches.
        let title = prepared(json!([track(json!([scene(0, 900, "a.tsx"), scene(900, 900, "a.tsx")])), track(json!([text(400, 40, "title")]))]), &CODE);
        let n = drawn(&before, &title);
        assert!((40..=40 + 2 * MAX).contains(&n), "{n}");
        // What does not show: ids, volume, a hidden track, sound.
        let mut same = before.project["tracks"].clone();
        same[0]["clips"][0]["id"] = json!("renamed");
        same.as_array_mut().unwrap().push(json!({ "id": "H", "hidden": true, "clips": [text(0, 50, "hidden")] }));
        same.as_array_mut().unwrap().push(track(json!([{ "id": "s", "type": "audio", "src": "a.wav", "start": 3, "duration": 50 }])));
        assert_eq!(drawn(&before, &prepared(same, &CODE)), 0);
    }

    #[test]
    fn everything_a_frame_shows_is_in_its_look() {
        let one = |clip: Value, code: &[(&str, &str)]| looks(&prepared(json!([track(json!([clip]))]), code), 0).unwrap();
        let with = |mut clip: Value, key: &str, v: Value| {
            clip[key] = v;
            clip
        };
        let plain = one(text(0, 60, "a"), &[]);
        assert!(plain.iter().all(|l| *l == plain[0]), "a still clip: every frame the same");
        for (key, v) in [("text", json!("b")), ("opacity", json!(0.5)), ("box", json!({ "x": 1 })), ("style", json!({ "color": "red" }))] {
            assert_ne!(one(with(text(0, 60, "a"), key, v), &[])[30], plain[30], "{key}");
        }
        // Fades change only the frames in them, and count from the end they belong to.
        let faded = one(with(with(text(0, 60, "a"), "fadeIn", json!(10)), "fadeOut", json!(10)), &[]);
        assert!(faded[..10].iter().chain(&faded[51..]).all(|l| l.all != plain[0].all));
        assert!(faded[10..=50].iter().all(|l| l.all == plain[0].all));
        assert_ne!(faded[1].all, faded[2].all);
        // Scenes: their frame, length and props, and all the code they run, but not other code.
        let base = one(scene(0, 60, "a.tsx"), &CODE);
        assert_ne!(base[1].all, base[2].all);
        assert_ne!(one(scene(0, 61, "a.tsx"), &CODE)[5], base[5], "useDuration");
        assert_ne!(one(with(scene(0, 60, "a.tsx"), "props", json!({ "x": 1 })), &CODE)[5], base[5]);
        assert_ne!(one(scene(0, 60, "a.tsx"), &[CODE[0], ("lib.ts", "changed")])[5], base[5], "a file it imports");
        assert_eq!(one(scene(0, 60, "a.tsx"), &[CODE[0], CODE[1], ("other.tsx", "new")])[5], base[5], "a file it does not");
        // Which clip is on top.
        let (a, b) = (track(json!([text(0, 9, "a")])), track(json!([text(0, 9, "b")])));
        assert_ne!(looks(&prepared(json!([a, b]), &[]), 0).unwrap()[0], looks(&prepared(json!([b, a]), &[]), 0).unwrap()[0]);
        // A changed picture file.
        let dir = tmp("image");
        let file = dir.join("p.png");
        let image = json!({ "id": "i", "type": "image", "src": "p.png", "path": file, "start": 0, "duration": 5 });
        std::fs::write(&file, "one").unwrap();
        let before = one(image.clone(), &[]);
        std::fs::write(&file, "three").unwrap();
        assert_ne!(one(image, &[])[0], before[0]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_scene_that_reads_the_video_around_it_depends_on_it() {
        let look = |code: &str, others: Value| looks(&prepared(json!([track(json!([scene(0, 60, "s.tsx")])), track(others)]), &[("s.tsx", code)]), 0).unwrap()[5].all;
        let (short, long) = (json!([]), json!([text(100, 50, "x")]));
        assert_eq!(look("plain", short.clone()), look("plain", long.clone()));
        assert_ne!(look("config.frames", short.clone()), look("config.frames", long.clone()));
        for code in ["config.frames", "const { frames } = config;", "config['frames']", "import { config as c } from 'x'; c.frames", "import * as k from '@karkataka/runtime'; k.config.frames", "export * from './rt'; k.config.frames", "(await import('./rt')).config.frames", "f(config)", "f({ config })", "f({ ...config })", "f({ a: 1, ...config })", "f({ config: config.frames })", "x ? config : y"] {
            assert!(may_read_length(code), "{code}");
        }
        for code in ["spring({ fps, config: { damping: 9 } })", "type O = { frame: number; config?: { damping?: number } }", "o.config ?? {}", "// from an import (`import a from 'x'`)\no.config", "import * as T from 'three'; o?.config", "import { config } from 'x'; config.fps"] {
            assert!(!may_read_length(code), "{code}");
        }
        assert!(!may_read_length(include_str!("../cli/scene.tsx")) && !may_read_length(include_str!("../cli/scene-phone.tsx")), "the templates");
        assert_ne!(look("window.__karkaProject", long), look("window.__karkaProject", json!([text(100, 50, "y")])));
    }

    #[test]
    fn video_frames_are_known_by_their_picture() {
        let dir = tmp("video");
        for i in 1..=60 {
            std::fs::write(dir.join(format!("{i:06}.jpg")), format!("picture {i}")).unwrap();
        }
        let clip = |id: &str, start: u64, duration: u64, first: u64, count: u64| json!({ "id": id, "type": "video", "src": "v.mp4", "start": start, "duration": duration, "trim": first, "frames": { "dir": dir, "first": 0, "count": count } });
        let whole = prepared(json!([track(json!([clip("a", 0, 50, 0, 50)]))]), &[]);
        let looks_of = |p: &Prepared| looks(p, 0).unwrap();
        assert_ne!(looks_of(&whole)[3], looks_of(&whole)[4]);
        // A split changes nothing, not even where the pieces are cut; a jump in the source is a cut.
        let mut second = clip("b", 20, 30, 20, 30);
        second["frames"]["first"] = json!(0);
        let same_run = looks_of(&prepared(json!([track(json!([clip("a", 0, 20, 0, 20), second]))]), &[]));
        assert_eq!(same_run[19].clips, same_run[20].clips);
        let jump = looks_of(&prepared(json!([track(json!([clip("a", 0, 20, 0, 20), clip("b", 20, 30, 5, 30)]))]), &[]));
        assert_ne!(jump[19].clips, jump[20].clips);
        // Past the source's end the last frame stays.
        let long = looks_of(&prepared(json!([track(json!([clip("a", 0, 80, 0, 60)]))]), &[]));
        assert_eq!(long[59], long[79]);
        assert_eq!(long[..50], looks_of(&whole)[..]);
        std::fs::remove_file(dir.join("000003.jpg")).unwrap();
        assert!(looks(&whole, 0).unwrap_err().contains("000003.jpg"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_changed_or_missing_asset_counts_and_a_new_one_does_not() {
        let dir = tmp("assets");
        std::fs::create_dir_all(dir.join("media")).unwrap();
        std::fs::create_dir_all(dir.join("out")).unwrap();
        let (known, out) = (dir.join(".files.json"), dir.join("final.mp4"));
        let write = |name: &str, text: &str| std::fs::write(dir.join(name), text).unwrap();
        let version = || assets_version(&dir, &known, &out, &[]).unwrap();
        write("media/logo.png", "one");
        let first = version();
        for (name, what) in [("media/new.mp4", "new footage"), ("out/x.mp4", "a render"), ("scene.tsx", "code"), ("final.mp4", "the output")] {
            write(name, "1");
            assert_eq!(version(), first, "{what}");
        }
        write("scene.tsx", "changed");
        write("final.mp4", "rendered again");
        assert_eq!(version(), first);
        write("media/logo.png", "changed");
        let second = version();
        assert_ne!(second, first);
        std::fs::remove_file(dir.join("media/new.mp4")).unwrap();
        assert_ne!(version(), second, "a file gone");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_clip_added_at_the_end_leaves_every_piece_before_it() {
        let whole = |looks: &[Look]| cut(looks).into_iter().map(|r| looks[r.start as usize..r.end as usize].iter().map(|l| l.all).collect::<Vec<_>>()).collect::<Vec<_>>();
        // Other assets, other cuts: some fall just before the end.
        for assets in 0..100 {
            let before = whole(&looks(&prepared(json!([track(json!([scene(0, 150, "a.tsx")]))]), &[("a.tsx", "x")]), assets).unwrap());
            let after = whole(&looks(&prepared(json!([track(json!([scene(0, 150, "a.tsx"), text(150, 40, "end")]))]), &[("a.tsx", "x")]), assets).unwrap());
            assert_eq!(after[..before.len()], before[..], "assets {assets}");
        }
    }

    #[test]
    fn notes_count_only_when_the_code_can_load_them() {
        let dir = tmp("notes");
        std::fs::create_dir_all(&dir).unwrap();
        // Does a change of notes.txt count, with this code in the project?
        let counts = |code: &str| {
            let version = || assets_version(&dir, &dir.join(".files.json"), &dir.join("o.mp4"), &[code]).unwrap();
            std::fs::write(dir.join("notes.txt"), "one").unwrap();
            let before = version();
            std::fs::write(dir.join("notes.txt"), "changed").unwrap();
            version() != before
        };
        for code in ["import notes from './notes.txt'", "fetch(`${name}.txt`)", "fetch(name + '.txt')", "fetch(`${folder}/notes.txt?v=1`)"] {
            assert!(counts(code), "{code}");
        }
        for code in ["", "import other from './other.txt'", "// see notes.txt (or not)", "fetch(`${name}.md`)"] {
            assert!(!counts(code), "{code}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_scene_is_known_by_its_page_when_that_tells_all() {
        let of = |code: &str, assets: u64| looks(&prepared(json!([track(json!([scene(0, 900, "a.tsx"), text(900, 50, "end")]))]), &[("a.tsx", code)]), assets).unwrap();
        let walked = |changed: Range<usize>, blind: Range<usize>| Walked { looks: (0..900).map(|n| (!blind.contains(&n)).then(|| format!("{n}{}", changed.contains(&n)))).collect(), report: Some("r".into()) };
        let all = |looks: &[Look]| looks.iter().map(|l| l.all).collect::<Vec<_>>();
        let differ = |a: &[Look], b: &[Look]| (0..a.len()).filter(|&n| a[n].all != b[n].all).collect::<Vec<_>>();

        let (mut first, mut known) = (of("one", 0), Vec::new());
        let report = settle(&mut first, &mut known, |ranges| {
            assert!(matches!(ranges, [Range { start: 0, end: 900 }]), "not the text after it");
            Some(walked(0..0, 0..0))
        });
        assert_eq!((report.as_deref(), known.len()), (Some("r"), 900));
        // The same again: no walk. Other code: only the frames whose page changed.
        let mut again = of("one", 0);
        assert_eq!(settle(&mut again, &mut known, |_| panic!("walked for nothing")), None);
        assert_eq!(all(&again), all(&first));
        let mut edited = of("two", 0);
        settle(&mut edited, &mut known, |_| Some(walked(300..340, 0..0)));
        assert_eq!(differ(&first, &edited), (300..340).collect::<Vec<_>>());
        assert_eq!(known.len(), 1800, "undoing it needs no walk");
        // Pages that do not tell all, a walk that fails or stops early: known by the code.
        let mut blind = of("three", 0);
        settle(&mut blind, &mut known.clone(), |_| Some(walked(0..0, 10..20)));
        assert_eq!(differ(&first, &blind), (10..20).collect::<Vec<_>>());
        for looks in [None, Some(Vec::new())] {
            let mut failed = of("three", 0);
            settle(&mut failed, &mut known.clone(), |_| looks.map(|looks| Walked { looks, report: None }));
            assert_eq!(all(&failed), all(&of("three", 0)));
        }
        // The same HTML with a changed file behind it is another picture.
        let mut file = of("one", 1);
        settle(&mut file, &mut known.clone(), |_| Some(walked(0..0, 0..0)));
        assert_eq!(differ(&first, &file).len(), 900);
        // A short scene is drawn rather than walked through.
        let mut short = looks(&prepared(json!([track(json!([scene(0, 60, "a.tsx")]))]), &CODE), 0).unwrap();
        settle(&mut short, &mut Vec::new(), |_| panic!("too short"));
    }

    #[test]
    fn looks_are_remembered_for_this_build_only() {
        let dir = tmp("looks");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("looks");
        assert_eq!(remembered(&file), []);
        remember(&file, &[(1, 2), (3, u64::MAX)]).unwrap();
        assert_eq!(remembered(&file), [(1, 2), (3, u64::MAX)]);
        let mut bytes = std::fs::read(&file).unwrap();
        bytes[0] ^= 1;
        std::fs::write(&file, bytes).unwrap();
        assert_eq!(remembered(&file), []);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn old_pieces_go_when_there_are_too_many() {
        let dir = tmp("tidy");
        let file = |name: &str, age: u64| {
            let path = dir.join(name);
            std::fs::write(&path, [0; 100]).unwrap();
            std::fs::File::options().append(true).open(&path).unwrap().set_modified(SystemTime::now() - Duration::from_secs(age)).unwrap();
            path
        };
        let (used, old, newer) = (file("used.mp4", 900), file("old.mp4", 800), file("newer.mp4", 10));
        file("files.json", 9999);
        tidy_to(&dir, std::slice::from_ref(&used), 1000);
        assert!(old.exists(), "under the limit: nothing goes");
        tidy_to(&dir, std::slice::from_ref(&used), 300);
        assert!(used.exists() && newer.exists() && !old.exists() && dir.join("files.json").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
