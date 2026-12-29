//! Edits as JSON, `{"op": "split", "clip": "video-1", "at": 40}`: the one way in for the CLI's
//! commands, `karka edit` (one edit or a list) and the Studio. Each is checked against `EDITS`,
//! made by `project::ops` or `project::timeline`, and saved with the old project kept for undo.

use super::Failure;
use super::project::{coerce, load, problems_json, problems, save};
use crate::project::media::{frames_in, probe, save_frame};
use crate::project::page::locate;
use crate::project::{self as p, Mode, Move};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

/// Every edit: its name, its arguments (`name:kind`, `!` when needed) and what it does.
const EDITS: [(&str, &str, &str); 23] = [
    ("add", "track:id! fields:object mode:mode all:flag", "A new clip from fields. No start: after the track's last clip. No duration for video or audio: the rest of the file"),
    ("set", "target:id! fields:object", "Change fields of a clip, a track or \"project\"; null removes one"),
    ("move", "clip:id! start:frame by:frames track:id mode:mode ripple:flag all:flag", "Move a clip to a start frame or by frames, to another track, or both. ripple closes the hole it leaves"),
    ("shift", "clips:ids from:frame track:id by:frames!", "Move the given clips together by frames, or every clip that starts at from or later (on one track or all)"),
    ("trim", "clip:id! start:frame end:frame ripple:flag all:flag", "Move a clip's start or end edge to a video frame. ripple keeps the clip's place and moves later clips"),
    ("roll", "clip:id! at:frame!", "Move the cut between a clip and the one right after it to a frame"),
    ("slip", "clip:id! by:frames!", "Play a part of the source by frames later, in the same place"),
    ("slide", "clip:id! by:frames!", "Move a clip by frames; the clips touching it get longer or shorter to fit"),
    ("split", "clip:id! at:frame! id:id", "Cut a clip in two at a video frame"),
    ("cut", "at:frame! track:id", "Cut every clip that plays across a frame, on one track or all"),
    ("join", "clips:ids!", "Make touching parts of one clip a single clip again"),
    ("remove", "id:id! ripple:flag all:flag", "Remove a clip or a track. ripple closes the hole a clip leaves"),
    ("lift", "from:frame! to:frame! track:id", "Empty the frames from..to on one track or all; the hole stays"),
    ("extract", "from:frame! to:frame! track:id", "Take out the frames from..to on one track or all, and close the hole"),
    ("insert-gap", "at:frame! frames:frame! track:id", "Open empty frames at a frame, on one track or all"),
    ("close-gaps", "track:id! at:frame", "Close the track's gap at a frame, or every gap"),
    ("copy", "clip:id! start:frame track:id mode:mode all:flag id:id", "A copy of a clip. No start: after the track's last clip"),
    ("detach-audio", "clip:id! track:id id:id", "Split a video clip's sound off into an audio clip, and silence the video"),
    ("freeze", "clip:id! at:frame! frames:frame! all:flag id:id", "Hold a frame of a video clip for some frames, then play on"),
    ("add-track", "id:id name:text index:frame", "A new track, on top unless index says where"),
    ("move-track", "track:id! index:frame!", "Move a track to another layer; 0 is the bottom"),
    ("undo", "", "Go back to before the last change"),
    ("redo", "", "Take back the last undo"),
];
/// How many changes can be undone.
const HISTORY: usize = 50;

/// `EDITS` as JSON, for `karka fields`.
pub fn list() -> Value {
    let describe = |args: &str| -> Map<String, Value> {
        let kind = |k: &str| match k {
            "id" => "id",
            "ids" => "list of clip ids",
            "frame" => "whole number, 0 or more",
            "frames" => "whole number of frames; negative is earlier",
            "flag" => "true or false",
            "mode" => "\"insert\" (later clips move right) or \"overwrite\" (what is under it is cut away); without it an overlap is refused",
            other => if other == "object" { "object" } else { "text" },
        };
        arguments(args).map(|(name, k, needed)| (name.to_string(), json!(format!("{}{}", kind(k), if needed { " (needed)" } else { "" })))).collect()
    };
    Value::Object(EDITS.iter().map(|&(op, args, does)| (op.to_string(), json!({ "does": does, "arguments": describe(args) }))).collect())
}

fn arguments(spec: &str) -> impl Iterator<Item = (&str, &str, bool)> {
    spec.split_whitespace().map(|arg| {
        let (name, kind) = arg.split_once(':').expect("EDITS gives every argument a kind");
        (name, kind.trim_end_matches('!'), kind.ends_with('!'))
    })
}

/// Refuse an unknown edit, and arguments that are missing, unknown or of the wrong kind.
fn check(edit: &Value) -> Result<&'static str, String> {
    let given = edit.as_object().ok_or("an edit is a JSON object: {\"op\": \"split\", \"clip\": \"video-1\", \"at\": 40}")?;
    let name = edit["op"].as_str().unwrap_or("");
    let Some(&(op, spec, _)) = EDITS.iter().find(|(op, ..)| *op == name) else {
        return Err(format!("no edit \"{name}\" ({})", EDITS.map(|(op, ..)| op).join(", ")));
    };
    for (key, kind, needed) in arguments(spec) {
        let value = &edit[key];
        if value.is_null() {
            if needed {
                return Err(format!("this edit needs \"{key}\""));
            }
            continue;
        }
        let (ok, what) = match kind {
            "id" => (value.as_str().is_some_and(|s| !s.is_empty()), "an id"),
            "text" => (value.is_string(), "text"),
            "ids" => (value.as_array().is_some_and(|a| !a.is_empty() && a.iter().all(Value::is_string)), "a list of clip ids"),
            "frame" => (p::int(value, 0).is_some(), "a whole number, 0 or more"),
            "frames" => (signed(value).is_some(), "a whole number of frames"),
            "flag" => (value.is_boolean(), "true or false"),
            "mode" => (value == "insert" || value == "overwrite", "\"insert\" or \"overwrite\""),
            _ => (value.is_object(), "an object"),
        };
        if !ok {
            return Err(format!("\"{key}\" must be {what} (got {value})"));
        }
    }
    if let Some(key) = given.keys().find(|k| *k != "op" && !arguments(spec).any(|(name, ..)| name == k.as_str())) {
        let names: Vec<&str> = arguments(spec).map(|(name, ..)| name).collect();
        return Err(format!("\"{key}\" is not an argument of \"{op}\" ({})", names.join(", ")));
    }
    Ok(op)
}

fn signed(v: &Value) -> Option<i64> {
    v.as_f64().filter(|n| n.fract() == 0.0 && n.abs() < 9e15).map(|n| n as i64)
}

/// Make one edit, or every edit of a list, and save. A list is all or nothing: if one is refused,
/// the file is left alone. Later edits of a list see what earlier ones did.
pub fn edit(path: &Path, edits: &Value) -> Result<Value, Failure> {
    let (file, before) = load(path)?;
    let dir = file.parent().unwrap_or(Path::new(""));
    if edits["op"] == "undo" || edits["op"] == "redo" {
        check(edits)?;
        return travel(&file, before, edits["op"] == "undo");
    }
    let (after, mut out) = match edits.as_array() {
        None => {
            let (after, result) = apply(dir, &before, edits)?;
            (after, result.as_object().cloned().unwrap_or_default())
        }
        Some(list) => {
            let (mut project, mut results) = (before.clone(), Vec::new());
            for (i, one) in list.iter().enumerate() {
                let (next, result) = apply(dir, &project, one).map_err(|f| Failure {
                    error: format!("edit {} of {} ({}): {}; nothing was saved", i + 1, list.len(), one["op"].as_str().unwrap_or("?"), f.error),
                    problems: f.problems,
                })?;
                project = next;
                results.push(result);
            }
            (project, Map::from_iter([("results".to_string(), json!(results))]))
        }
    };
    commit(&file, &before, &after)?;
    out.insert("changes".into(), p::changes(&before, &after));
    Ok(described(&file, &after, out))
}

/// `out` with the project's length and remaining problems.
fn described(file: &Path, project: &Value, mut out: Map<String, Value>) -> Value {
    out.insert("duration".into(), json!(p::duration_of(project)));
    out.insert("problems".into(), problems_json(&problems(file, project)));
    Value::Object(out)
}

/// One edit on a project in memory; the new project and what to tell about it.
fn apply(dir: &Path, project: &Value, edit: &Value) -> Result<(Value, Value), Failure> {
    let op = check(edit)?;
    // `check` has seen that needed arguments are there and that every one is of its kind.
    let s = |k: &str| edit[k].as_str();
    let id = |k: &str| edit[k].as_str().unwrap_or("");
    let n = |k: &str| p::int(&edit[k], 0);
    let frame = |k: &str| n(k).unwrap_or(0);
    let by = signed(&edit["by"]);
    let ids: Vec<&str> = edit["clips"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let (ripple, all) = (edit["ripple"] == true, edit["all"] == true);
    let mode = s("mode").map(|m| if m == "insert" { Mode::Insert } else { Mode::Overwrite });
    let place = Move { start: n("start"), by, track: s("track"), mode, ripple, all };
    let fields = || edit["fields"].as_object().cloned().unwrap_or_default();
    let clip = |(project, clip): (Value, Value)| (project, json!({ "clip": clip }));
    let quiet = |(project, ()): (Value, ())| (project, json!({}));
    Ok(match op {
        "add" => clip(add(dir, project, id("track"), fields(), mode, all)?),
        "set" => set(project, id("target"), fields())?,
        "move" => {
            if place.start.is_some() && by.is_some() {
                return Err("give \"start\" or \"by\", not both".to_string().into());
            }
            clip(p::move_clip(project, id("clip"), place)?)
        }
        "shift" => match (ids.is_empty(), n("from")) {
            (false, None) if s("track").is_none() => quiet(p::shift_clips(project, &ids, by.unwrap_or(0))?),
            (true, Some(from)) => quiet(p::shift_from(project, from, s("track"), by.unwrap_or(0))?),
            _ => return Err("shift needs \"clips\", or \"from\" (with or without \"track\")".to_string().into()),
        },
        "trim" => {
            if n("start").is_none() && n("end").is_none() {
                return Err("trim needs \"start\", \"end\" or both".to_string().into());
            }
            clip(within_sources(dir, project, p::trim_clip(project, id("clip"), n("start"), n("end"), ripple, all)?)?)
        }
        "roll" => {
            let (project, (a, b)) = within_sources(dir, project, p::roll(project, id("clip"), frame("at"))?)?;
            (project, json!({ "clips": [a, b] }))
        }
        "slip" => clip(within_sources(dir, project, p::slip(project, id("clip"), by.unwrap_or(0))?)?),
        "slide" => clip(within_sources(dir, project, p::slide(project, id("clip"), by.unwrap_or(0))?)?),
        "split" => {
            let (project, (a, b)) = p::split_clip(project, id("clip"), frame("at"), s("id"))?;
            (project, json!({ "clips": [a, b] }))
        }
        "cut" => {
            let (project, made) = p::cut_all(project, frame("at"), s("track"))?;
            (project, json!({ "clips": made }))
        }
        "join" => clip(p::join(project, &ids)?),
        "remove" => (p::remove(project, id("id"), ripple, all)?, json!({ "removed": id("id") })),
        "lift" | "extract" => quiet(p::take_out(project, frame("from"), frame("to"), s("track"), op == "extract")?),
        "insert-gap" => quiet(p::insert_gap(project, frame("at"), frame("frames"), s("track"))?),
        "close-gaps" => {
            let (project, closed) = p::close_gaps(project, id("track"), n("at"))?;
            (project, json!({ "closed": closed }))
        }
        "copy" => clip(p::copy_clip(project, id("clip"), s("id"), place)?),
        "detach-audio" => {
            let detached = p::detach_audio(project, id("clip"), s("track"), s("id"))?;
            let src = dir.join(detached.1["src"].as_str().unwrap_or(""));
            if !probe(&src)?.audio {
                return Err(format!("{} has no sound to detach", src.display()).into());
            }
            clip(detached)
        }
        "freeze" => {
            let at = p::source_frame(project, id("clip"), frame("at"))?;
            let (t, c) = p::find(project, id("clip"))?;
            let src = project["tracks"][t]["clips"][c]["src"].as_str().unwrap_or("");
            let fps = p::int(&project["fps"], 1).unwrap_or(30);
            // Next to the video and named after it, so two videos never share a picture.
            let picture = format!("{src}.frame-{at}-at-{fps}fps.png");
            let frozen = p::freeze(project, id("clip"), frame("at"), frame("frames"), &picture, s("id"), all)?;
            if src.contains("://") {
                return Err(format!("cannot save a frame next to {src}; download it into the project first").into());
            }
            save_frame(&dir.join(src), at, fps, &dir.join(&picture))?;
            clip(frozen)
        }
        "add-track" => {
            let (project, track) = p::add_track(project, s("id"), s("name"), n("index").map(|i| i as usize))?;
            (project, json!({ "track": track }))
        }
        "move-track" => quiet(p::move_track(project, id("track"), frame("index") as usize)?),
        _ => return Err(format!("\"{op}\" cannot be part of a list; send it alone").into()),
    })
}

/// Add a clip. Video and audio with no duration get the rest of their file.
fn add(dir: &Path, project: &Value, track: &str, mut fields: Map<String, Value>, mode: Option<Mode>, all: bool) -> Result<(Value, Value), Failure> {
    let kind = fields.get("type").and_then(Value::as_str).filter(|k| p::CLIP_TYPES.contains(k)).map(str::to_string);
    let kind = kind.ok_or_else(|| format!("add needs type=<{}>", p::CLIP_TYPES.join("|")))?;
    coerce(&kind, &mut fields);
    if !fields.contains_key("duration")
        && (kind == "video" || kind == "audio")
        && let Some(src) = fields.get("src").and_then(Value::as_str)
        && let Some(seconds) = probe(&dir.join(src))?.seconds
    {
        let fps = p::int(&project["fps"], 1).unwrap_or(30);
        let trim = fields.get("trim").and_then(|t| p::int(t, 0)).unwrap_or(0);
        fields.insert("duration".into(), json!(frames_in(seconds, fps).saturating_sub(trim)));
    }
    if !fields.contains_key("duration") {
        return Err(format!("add needs duration=<frames> for a {kind} clip").into());
    }
    Ok(p::place_clip(project, track, &fields, mode, all)?)
}

/// Change a clip, a track, or the project (`target` "project").
fn set(project: &Value, target: &str, mut fields: Map<String, Value>) -> Result<(Value, Value), Failure> {
    if target == "project" {
        return Ok((p::update_project(project, &fields)?, json!({ "project": "updated" })));
    }
    if p::tracks(project).iter().any(|t| t["id"] == json!(target)) {
        let (project, track) = p::update_track(project, target, &fields)?;
        return Ok((project, json!({ "track": track })));
    }
    let (t, c) = p::find(project, target)?;
    coerce(project["tracks"][t]["clips"][c]["type"].as_str().unwrap_or(""), &mut fields);
    let (project, clip) = p::update_clip(project, target, &fields)?;
    Ok((project, json!({ "clip": clip })))
}

/// Refuse an edit that makes a clip play past the end of its file, where the picture would hang and
/// the sound stop. Missing files are reported as problems anyway, and URLs are not fetched.
fn within_sources<T>(dir: &Path, before: &Value, edited: (Value, T)) -> Result<(Value, T), Failure> {
    let source = |c: &Value| Some((c["src"].as_str()?.to_string(), p::int(&c["trim"], 0).unwrap_or(0) + p::int(&c["duration"], 1)?));
    let fps = p::int(&before["fps"], 1).unwrap_or(30);
    for (_, clip) in p::clips(&edited.0).filter(|(_, c)| c["type"] == "video" || c["type"] == "audio") {
        let Some((src, end)) = source(clip) else { continue };
        let was = p::clips(before).find(|(_, c)| c["id"] == clip["id"]).and_then(|(_, c)| source(c));
        let file = dir.join(&src);
        if was.is_some_and(|(_, old)| end <= old) || !file.is_file() {
            continue;
        }
        if let Some(frames) = probe(&file)?.seconds.map(|s| frames_in(s, fps)).filter(|&frames| end > frames) {
            return Err(format!("clip {} would play to source frame {end}, but {src} has only {frames} frames at {fps} fps", clip["id"]).into());
        }
    }
    Ok(edited)
}

/// `.karka/history/<project file>`: {"undo": [older..newer], "redo": [...]}, whole projects.
fn history_file(file: &Path) -> PathBuf {
    let name = file.file_name().unwrap_or_default();
    locate(file).1.join(".karka/history").join(name)
}

/// Two stacks of projects. A history that cannot be read is a history with nothing in it.
fn history(file: &Path) -> [Vec<Value>; 2] {
    let read: Value = std::fs::read_to_string(history_file(file)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    ["undo", "redo"].map(|k| read[k].as_array().cloned().unwrap_or_default())
}

fn write_history(file: &Path, [mut undo, redo]: [Vec<Value>; 2]) -> Result<(), String> {
    undo.drain(..undo.len().saturating_sub(HISTORY));
    let path = history_file(file);
    crate::files::create_dir(path.parent().expect("the history is in a folder"))?;
    crate::files::write(&path, json!({ "undo": undo, "redo": redo }).to_string().as_bytes())
}

/// Save a changed project, keeping the one before it for undo.
pub fn commit(file: &Path, before: &Value, after: &Value) -> Result<(), String> {
    if before != after {
        let [mut undo, _] = history(file);
        undo.push(before.clone());
        write_history(file, [undo, Vec::new()])?;
    }
    save(file, after)
}

/// Undo or redo one change.
fn travel(file: &Path, now: Value, back: bool) -> Result<Value, Failure> {
    let [mut undo, mut redo] = history(file);
    let (from, to) = if back { (&mut undo, &mut redo) } else { (&mut redo, &mut undo) };
    // A project equal to this one is from a save that failed after its history was written.
    let Some(target) = std::iter::from_fn(|| from.pop()).find(|p| *p != now) else {
        return Err(format!("nothing to {}", if back { "undo" } else { "redo" }).into());
    };
    to.push(now.clone());
    let left = json!({ "undo": undo.len(), "redo": redo.len() });
    write_history(file, [undo, redo])?;
    save(file, &target)?;
    Ok(described(file, &target, Map::from_iter([("changes".to_string(), p::changes(&now, &target)), ("left".to_string(), left)])))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A project folder with 2 s of video with sound (60 frames), a silent video, and three tracks:
    /// V1 has `v`, source frames 10–40 at 0–30; T1 and A1 are empty.
    fn project(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("karka-edit-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("media")).unwrap();
        let ffmpeg = |args: &[&str], out: &str| {
            assert!(std::process::Command::new("ffmpeg").args(["-v", "error", "-y"]).args(args).arg(dir.join("media").join(out)).status().unwrap().success());
        };
        ffmpeg(&["-f", "lavfi", "-i", "testsrc2=size=64x48:rate=30:duration=2", "-f", "lavfi", "-i", "sine=duration=2", "-shortest"], "talk.mp4");
        ffmpeg(&["-f", "lavfi", "-i", "testsrc2=size=64x48:rate=30:duration=2"], "silent.mp4");
        let clip = json!({ "id": "v", "type": "video", "src": "media/talk.mp4", "start": 0, "duration": 30, "trim": 10 });
        save(&dir.join("project.json"), &json!({ "version": 1, "width": 640, "height": 360, "fps": 30, "tracks": [{ "id": "V1", "clips": [clip] }, { "id": "T1", "clips": [] }, { "id": "A1", "clips": [] }] })).unwrap();
        dir
    }
    fn now(dir: &Path) -> Value {
        load(dir).unwrap().1
    }
    fn why(dir: &Path, edits: Value) -> String {
        let before = std::fs::read(dir.join("project.json")).unwrap();
        let error = edit(dir, &edits).unwrap_err().error;
        assert_eq!(std::fs::read(dir.join("project.json")).unwrap(), before, "a refused edit leaves the file alone: {edits}");
        error
    }

    #[test]
    fn every_edit_in_the_list_works_as_json() {
        let dir = project("all");
        let title = |start: u64| json!({ "type": "text", "text": "Hi", "start": start, "duration": 20 });
        let edits = json!([
            { "op": "add", "track": "T1", "fields": title(0) },
            { "op": "add", "track": "T1", "fields": title(10), "mode": "insert", "all": false },
            { "op": "add", "track": "V1", "fields": { "type": "video", "src": "media/talk.mp4" } },
            { "op": "set", "target": "text-1", "fields": { "text": "Hello" } },
            { "op": "set", "target": "T1", "fields": { "name": "Titles" } },
            { "op": "set", "target": "project", "fields": { "background": "#111" } },
            { "op": "move", "clip": "text-2", "by": 40, "mode": "overwrite", "ripple": false },
            { "op": "shift", "clips": ["text-2"], "by": -2 },
            { "op": "shift", "from": 30, "track": "V1", "by": 5 },
            { "op": "trim", "clip": "v", "end": 25, "ripple": true },
            { "op": "slip", "clip": "v", "by": -3 },
            { "op": "split", "clip": "v", "at": 12, "id": "w" },
            { "op": "roll", "clip": "v", "at": 14 },
            { "op": "slide", "clip": "w", "by": 1 },
            { "op": "cut", "at": 20, "track": "V1" },
            { "op": "join", "clips": ["w", "video-2"] },
            { "op": "copy", "clip": "w", "track": "V1", "id": "again" },
            { "op": "detach-audio", "clip": "w", "track": "A1", "id": "sound" },
            { "op": "freeze", "clip": "w", "at": 18, "frames": 9, "id": "hold" },
            { "op": "insert-gap", "at": 40, "frames": 6 },
            { "op": "close-gaps", "track": "V1" },
            { "op": "lift", "from": 0, "to": 3 },
            { "op": "extract", "from": 0, "to": 3 },
            { "op": "remove", "id": "again", "ripple": true, "all": false },
            { "op": "add-track", "id": "X", "name": "Extra", "index": 0 },
            { "op": "move-track", "track": "X", "index": 3 },
        ]);
        let done = edit(&dir, &edits).unwrap();
        assert_eq!(done["results"].as_array().unwrap().len(), edits.as_array().unwrap().len());
        assert_eq!(done["problems"], json!([]));
        assert_eq!(now(&dir)["tracks"][3]["id"], "X");
        // The list covers every edit there is, but undo and redo, which stand alone.
        let used: Vec<&str> = edits.as_array().unwrap().iter().map(|e| e["op"].as_str().unwrap()).collect();
        for (op, ..) in EDITS {
            assert_eq!(used.contains(&op), op != "undo" && op != "redo", "{op}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn one_edit_tells_what_it_did() {
        let dir = project("one");
        let done = edit(&dir, &json!({ "op": "split", "clip": "v", "at": 10 })).unwrap();
        assert_eq!((done["clips"][1]["trim"].clone(), done["duration"].clone()), (json!(20), json!(30)));
        assert_eq!((done["changes"]["added"][0]["clip"].clone(), done["changes"]["changed"][0]["clip"].clone()), (json!("video-1"), json!("v")));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_list_is_all_or_nothing_and_one_undo() {
        let dir = project("list");
        let before = now(&dir);
        let error = why(&dir, json!([{ "op": "split", "clip": "v", "at": 10 }, { "op": "remove", "id": "nope" }]));
        assert_eq!(error, "edit 2 of 2 (remove): no clip \"nope\" (clips: v, video-1); nothing was saved");
        assert!(why(&dir, json!([{ "op": "undo" }])).contains("cannot be part of a list"));
        assert!(why(&dir, json!([3])).starts_with("edit 1 of 1 (?): an edit is a JSON object"));
        // Problems the refused edit would add come along.
        let failed = edit(&dir, &json!([{ "op": "copy", "clip": "v", "start": 5 }])).unwrap_err();
        assert_eq!(failed.problems[0].path, "tracks[0]");
        edit(&dir, &json!([{ "op": "split", "clip": "v", "at": 10 }, { "op": "remove", "id": "v" }])).unwrap();
        edit(&dir, &json!({ "op": "undo" })).unwrap();
        assert_eq!(now(&dir), before);
        assert_eq!(edit(&dir, &json!([])).unwrap()["results"], json!([]));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn wrong_arguments_are_refused_by_name() {
        let dir = project("arguments");
        for (edits, error) in [
            (json!({ "op": "fly" }), "no edit \"fly\" (add, set, move,"),
            (json!("split"), "an edit is a JSON object"),
            (json!({ "op": "split", "clip": "v" }), "this edit needs \"at\""),
            (json!({ "op": "split", "clip": "v", "at": null }), "this edit needs \"at\""),
            (json!({ "op": "split", "clip": "v", "at": -1 }), "\"at\" must be a whole number, 0 or more (got -1)"),
            (json!({ "op": "split", "clip": "v", "at": 1.5 }), "\"at\" must be a whole number, 0 or more (got 1.5)"),
            (json!({ "op": "split", "clip": "v", "at": 10, "frame": 3 }), "\"frame\" is not an argument of \"split\" (clip, at, id)"),
            (json!({ "op": "split", "clip": "", "at": 10 }), "\"clip\" must be an id (got \"\")"),
            (json!({ "op": "slip", "clip": "v", "by": "2" }), "\"by\" must be a whole number of frames (got \"2\")"),
            (json!({ "op": "slip", "clip": "v", "by": 0.5 }), "\"by\" must be a whole number of frames"),
            (json!({ "op": "join", "clips": [] }), "\"clips\" must be a list of clip ids (got [])"),
            (json!({ "op": "join", "clips": [1, 2] }), "\"clips\" must be a list of clip ids"),
            (json!({ "op": "remove", "id": "v", "ripple": "yes" }), "\"ripple\" must be true or false"),
            (json!({ "op": "move", "clip": "v", "mode": "push" }), "\"mode\" must be \"insert\" or \"overwrite\" (got \"push\")"),
            (json!({ "op": "add-track", "name": 3 }), "\"name\" must be text"),
            (json!({ "op": "set", "target": "v", "fields": [] }), "\"fields\" must be an object"),
            (json!({ "op": "undo", "steps": 2 }), "\"steps\" is not an argument of \"undo\" ()"),
            (json!({ "op": "move", "clip": "v", "start": 1, "by": 1 }), "give \"start\" or \"by\", not both"),
            (json!({ "op": "trim", "clip": "v" }), "trim needs \"start\", \"end\" or both"),
            (json!({ "op": "shift", "by": 1 }), "shift needs \"clips\", or \"from\""),
            (json!({ "op": "shift", "by": 1, "from": 0, "clips": ["v"] }), "shift needs \"clips\", or \"from\""),
            (json!({ "op": "shift", "by": 1, "track": "V1", "clips": ["v"] }), "shift needs \"clips\", or \"from\""),
            (json!({ "op": "add", "track": "V1", "fields": { "text": "x" } }), "add needs type="),
            (json!({ "op": "add", "track": "V1", "fields": { "type": "text", "text": "x" } }), "add needs duration=<frames> for a text clip"),
        ] {
            let got = why(&dir, edits.clone());
            assert!(got.starts_with(error), "{edits}: {got}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn clips_cannot_be_made_to_play_past_the_end_of_their_file() {
        let dir = project("sources");
        // 60 source frames, from 10: at most 50 long.
        assert_eq!(why(&dir, json!({ "op": "trim", "clip": "v", "end": 51 })), "clip \"v\" would play to source frame 61, but media/talk.mp4 has only 60 frames at 30 fps");
        assert!(why(&dir, json!({ "op": "slip", "clip": "v", "by": 21 })).contains("source frame 61"));
        edit(&dir, &json!({ "op": "slip", "clip": "v", "by": 20 })).unwrap();
        edit(&dir, &json!([{ "op": "slip", "clip": "v", "by": -20 }, { "op": "trim", "clip": "v", "end": 50 }])).unwrap();
        // Rolling and sliding make clips longer too.
        edit(&dir, &json!({ "op": "copy", "clip": "v", "id": "w" })).unwrap();
        assert!(why(&dir, json!({ "op": "roll", "clip": "v", "at": 55 })).contains("\"v\" would play to source frame 65"));
        assert!(why(&dir, json!({ "op": "slide", "clip": "w", "by": 1 })).contains("\"v\" would play to source frame 61"));
        // A clip that was too long already can still be shortened, and a missing file is not looked into.
        edit(&dir, &json!({ "op": "set", "target": "w", "fields": { "duration": 90 } })).unwrap();
        edit(&dir, &json!({ "op": "trim", "clip": "w", "end": 120 })).unwrap();
        edit(&dir, &json!({ "op": "set", "target": "w", "fields": { "src": "media/gone.mp4" } })).unwrap();
        edit(&dir, &json!({ "op": "trim", "clip": "w", "end": 500 })).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn detached_audio_needs_a_file_with_sound() {
        let dir = project("detach");
        let done = edit(&dir, &json!({ "op": "detach-audio", "clip": "v" })).unwrap();
        assert_eq!((done["clip"]["src"].clone(), now(&dir)["tracks"][0]["name"].clone()), (json!("media/talk.mp4"), json!("Audio")));
        edit(&dir, &json!({ "op": "add", "track": "V1", "fields": { "type": "video", "src": "media/silent.mp4", "id": "s" } })).unwrap();
        assert!(why(&dir, json!({ "op": "detach-audio", "clip": "s" })).ends_with("silent.mp4 has no sound to detach"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn freeze_saves_the_frame_the_video_shows() {
        let dir = project("freeze");
        let done = edit(&dir, &json!({ "op": "freeze", "clip": "v", "at": 12, "frames": 15 })).unwrap();
        assert_eq!((done["clip"]["src"].clone(), done["duration"].clone(), done["problems"].clone()), (json!("media/talk.mp4.frame-22-at-30fps.png"), json!(45), json!([])));
        assert!(probe(&dir.join("media/talk.mp4.frame-22-at-30fps.png")).unwrap().image);
        assert!(why(&dir, json!({ "op": "freeze", "clip": "v", "at": 40, "frames": 5 })).starts_with("the frame must be one of the clip's"));
        assert!(why(&dir, json!({ "op": "freeze", "clip": "v", "at": 5, "frames": 0 })).contains("duration"));
        edit(&dir, &json!({ "op": "set", "target": "v", "fields": { "trim": 200 } })).unwrap();
        assert!(why(&dir, json!({ "op": "freeze", "clip": "v", "at": 5, "frames": 5 })).ends_with("has no frame 205"));
        edit(&dir, &json!({ "op": "set", "target": "v", "fields": { "src": "https://x/a.mp4" } })).unwrap();
        assert!(why(&dir, json!({ "op": "freeze", "clip": "v", "at": 5, "frames": 5 })).contains("download it into the project first"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn undo_and_redo_walk_through_the_changes() {
        let dir = project("undo");
        assert_eq!(why(&dir, json!({ "op": "undo" })), "nothing to undo");
        let mut states = vec![now(&dir)];
        for at in [20, 10, 5] {
            edit(&dir, &json!({ "op": "split", "clip": "v", "at": at })).unwrap();
            states.push(now(&dir));
        }
        for (i, left) in [(2, 2), (1, 1), (0, 0)] {
            assert_eq!(edit(&dir, &json!({ "op": "undo" })).unwrap()["left"]["undo"], left);
            assert_eq!(now(&dir), states[i]);
        }
        assert_eq!(why(&dir, json!({ "op": "undo" })), "nothing to undo");
        let redone = edit(&dir, &json!({ "op": "redo" })).unwrap();
        assert_eq!((now(&dir), redone["left"]["redo"].clone()), (states[1].clone(), json!(2)));
        // An edit that changes nothing is not a step; a real one ends the redo.
        edit(&dir, &json!({ "op": "move", "clip": "v", "start": 0 })).unwrap();
        assert_eq!(edit(&dir, &json!({ "op": "redo" })).unwrap()["left"]["redo"], 1);
        edit(&dir, &json!({ "op": "move", "clip": "v", "start": 0, "track": "T1" })).unwrap();
        assert_eq!(why(&dir, json!({ "op": "redo" })), "nothing to redo");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn undo_keeps_the_last_changes_and_survives_a_broken_history() {
        let dir = project("history");
        let file = dir.join("project.json");
        for name in 0..HISTORY + 5 {
            edit(&dir, &json!({ "op": "set", "target": "T1", "fields": { "name": format!("{name}") } })).unwrap();
        }
        assert_eq!(history(&file)[0].len(), HISTORY);
        std::fs::write(history_file(&file), "{").unwrap();
        assert_eq!(why(&dir, json!({ "op": "undo" })), "nothing to undo");
        edit(&dir, &json!({ "op": "remove", "id": "v" })).unwrap();
        edit(&dir, &json!({ "op": "undo" })).unwrap();
        assert_eq!(now(&dir)["tracks"][0]["clips"][0]["id"], "v");
        // No history can be written: nothing is changed.
        std::fs::remove_dir_all(dir.join(".karka")).unwrap();
        std::fs::write(dir.join(".karka"), "").unwrap();
        assert!(why(&dir, json!({ "op": "remove", "id": "v" })).starts_with("cannot create"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_edits_are_listed_for_agents() {
        let all = list();
        assert_eq!(all.as_object().unwrap().len(), EDITS.len());
        assert_eq!(all["split"]["arguments"], json!({ "clip": "id (needed)", "at": "whole number, 0 or more (needed)", "id": "id" }));
        for (op, edit) in all.as_object().unwrap() {
            assert!(edit["does"].as_str().is_some_and(|d| !d.is_empty()), "{op}");
        }
    }
}
