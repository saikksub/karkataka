//! Timeline edits, as in any video editor: move, trim, roll, slip, slide, cut, join, lift, extract,
//! gaps, copies, detached audio and freeze frames. Like `ops`, each returns a new project and
//! leaves the old one alone, or says why not. Pure JSON in and out: no files, no rendering.
//!
//! Frames are the video's. A range or a clip runs from its first frame up to, not including, its
//! `end`. To "ripple" is to move everything later so that no hole or overlap is left.

use super::model::{int, tracks};
use super::ops::{EditError, Edited, clips_mut, edit, end_of, find, new_id, place_clip, sort, start_of, track_index};
use serde_json::{Map, Value, json};

/// How a clip takes a place where other clips are. Without a mode, an overlap is refused.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    /// Later clips move right by its length; a clip in the way is cut there and its rest moves too.
    Insert,
    /// Whatever it covers is cut away; nothing moves.
    Overwrite,
}

/// Where `move_clip` puts a clip. The default leaves it where it is.
#[derive(Clone, Copy, Debug, Default)]
pub struct Move<'a> {
    /// The new start frame, counted before anything moves.
    pub start: Option<u64>,
    /// Or: frames to move it by, negative for earlier.
    pub by: Option<i64>,
    pub track: Option<&'a str>,
    pub mode: Option<Mode>,
    /// Close the hole it leaves.
    pub ripple: bool,
    /// Insert and ripple on every track, not only the clip's.
    pub all: bool,
}

fn refuse<T>(message: impl Into<String>) -> Result<T, EditError> {
    Err(EditError::new(message))
}

fn name(clip: &Value) -> &str {
    clip["id"].as_str().unwrap_or("?")
}

/// Video and audio play a source file from `trim` on.
fn has_source(clip: &Value) -> bool {
    clip["type"] == "video" || clip["type"] == "audio"
}

fn trim_of(clip: &Value) -> u64 {
    int(&clip["trim"], 0).unwrap_or(0)
}

pub(super) fn every_track(project: &Value) -> Vec<usize> {
    (0..tracks(project).len()).collect()
}

/// The named track, or every track.
fn chosen(project: &Value, track: Option<&str>) -> Result<Vec<usize>, EditError> {
    track.map_or_else(|| Ok(every_track(project)), |id| Ok(vec![track_index(project, id)?]))
}

/// Move a clip's edges to `start` and `end`. Video and audio stay in step with their source, so
/// frames that remain show what they showed. Fades longer than what is left are shortened.
fn set_edges(clip: &mut Value, start: u64, end: u64) -> Result<(), EditError> {
    let old = start_of(clip);
    if start >= end {
        return refuse(format!("clip \"{}\" would have no frames left (it would run from {start} to {end})", name(clip)));
    }
    if has_source(clip) && start != old {
        let trim = trim_of(clip);
        let Some(moved) = (trim + start).checked_sub(old) else {
            return refuse(format!("clip \"{}\" cannot start before frame {}: its source has only {trim} frames before the cut", name(clip), old - trim));
        };
        clip["trim"] = json!(moved);
    }
    clip["start"] = json!(start);
    clip["duration"] = json!(end - start);
    for fade in ["fadeIn", "fadeOut"] {
        if int(&clip[fade], 0).is_some_and(|f| f > end - start) {
            clip[fade] = json!(end - start);
        }
    }
    Ok(())
}

/// Cut clip `c` of track `t` at `at`, a frame inside it; the second part, with id `new` or a made one.
pub(super) fn cut(p: &mut Value, t: usize, c: usize, at: u64, new: Option<&str>) -> Value {
    let mut head = p["tracks"][t]["clips"][c].clone();
    let mut tail = head.clone();
    let (start, end) = (start_of(&head), end_of(&head));
    tail["id"] = json!(new.map_or_else(|| new_id(p, head["type"].as_str().unwrap_or("clip")), str::to_string));
    set_edges(&mut head, start, at).and_then(|()| set_edges(&mut tail, at, end)).expect("a cut inside a clip leaves both parts frames");
    // The fades stay at the outer ends.
    head.as_object_mut().expect("clips are objects").remove("fadeOut");
    tail.as_object_mut().expect("clips are objects").remove("fadeIn");
    let clips = clips_mut(p, t);
    clips[c] = head;
    clips.insert(c + 1, tail.clone());
    tail
}

/// Cut the clip of track `t` that plays across `at`, if there is one.
fn cut_across(p: &mut Value, t: usize, at: u64) -> Option<Value> {
    let c = clips_mut(p, t).iter().position(|c| start_of(c) < at && at < end_of(c))?;
    Some(cut(p, t, c, at, None))
}

/// Move the clips that start at `from` or later by `by` frames.
pub(super) fn shift_later(p: &mut Value, tracks: &[usize], from: u64, by: i64) -> Result<(), EditError> {
    for &t in tracks {
        for clip in clips_mut(p, t).iter_mut().filter(|c| start_of(c) >= from) {
            nudge(clip, by)?;
        }
    }
    Ok(())
}

fn nudge(clip: &mut Value, by: i64) -> Result<(), EditError> {
    let start = start_of(clip);
    let Some(moved) = start.checked_add_signed(by) else {
        return refuse(format!("clip \"{}\" starts at frame {start}; it cannot move {} frames earlier", name(clip), by.unsigned_abs()));
    };
    clip["start"] = json!(moved);
    Ok(())
}

/// Open `frames` empty frames at `at`: a clip playing across it is cut, and what is later moves right.
fn open(p: &mut Value, tracks: &[usize], at: u64, frames: u64) {
    for &t in tracks {
        cut_across(p, t, at);
    }
    shift_later(p, tracks, at, frames as i64).expect("moving right never passes frame 0");
}

/// Empty the range `from..to` of track `t`.
fn carve(p: &mut Value, t: usize, from: u64, to: u64) {
    // The far end first, so the made id goes to the part that stays.
    cut_across(p, t, to);
    cut_across(p, t, from);
    clips_mut(p, t).retain(|c| start_of(c) >= to || end_of(c) <= from);
}

/// Make room on track `t` for `clip`, which is not in the project yet, as `mode` says.
pub(super) fn make_room(p: &mut Value, t: usize, clip: &Value, mode: Option<Mode>, all: bool) {
    let (at, frames) = (start_of(clip), end_of(clip) - start_of(clip));
    if frames == 0 {
        return;
    }
    // An empty track holds the clip's id meanwhile, so no part cut here is given the same one.
    p["tracks"].as_array_mut().expect("the caller found a track").push(json!({ "id": clip["id"], "clips": [] }));
    match mode {
        None => {}
        Some(Mode::Insert) => {
            let tracks = if all { every_track(p) } else { vec![t] };
            open(p, &tracks, at, frames);
        }
        Some(Mode::Overwrite) => carve(p, t, at, at + frames),
    }
    p["tracks"].as_array_mut().expect("the caller found a track").pop();
}

/// Move a clip in time, to another track, or both.
pub fn move_clip(project: &Value, id: &str, to: Move) -> Edited<Value> {
    edit(project, |p| {
        let (t, c) = find(p, id)?;
        let target = to.track.map_or(Ok(t), |track| track_index(p, track))?;
        let mut clip = clips_mut(p, t).remove(c);
        let (old_start, old_end) = (start_of(&clip), end_of(&clip));
        let length = old_end - old_start;
        if let Some(by) = to.by {
            nudge(&mut clip, by)?;
        }
        let mut start = to.start.unwrap_or(start_of(&clip));
        if to.ripple {
            let tracks = if to.all { every_track(p) } else { vec![t] };
            shift_later(p, &tracks, old_end, -(length as i64))?;
            // The place asked for moved too, if it was after the hole.
            if tracks.contains(&target) && start > old_start {
                start = start.saturating_sub(length).max(old_start);
            }
        }
        clip["start"] = json!(start);
        make_room(p, target, &clip, to.mode, to.all);
        clips_mut(p, target).push(clip.clone());
        sort(p);
        Ok(clip)
    })
}

/// Move several clips together by `by` frames, keeping the distances between them.
pub fn shift_clips(project: &Value, ids: &[&str], by: i64) -> Edited<()> {
    edit(project, |p| {
        // Each once, however often it is named.
        for id in ids.iter().collect::<std::collections::BTreeSet<_>>() {
            let (t, c) = find(p, id)?;
            nudge(&mut p["tracks"][t]["clips"][c], by)?;
        }
        sort(p);
        Ok(())
    })
}

/// Move every clip that starts at `from` or later by `by` frames, on one track or on all.
pub fn shift_from(project: &Value, from: u64, track: Option<&str>, by: i64) -> Edited<()> {
    edit(project, |p| {
        let tracks = chosen(p, track)?;
        shift_later(p, &tracks, from, by)
    })
}

/// Move a clip's start or end edge, or both, to a video frame. With `ripple` the clip keeps its
/// place, and later clips on the track (on every track with `all`) follow its end.
pub fn trim_clip(project: &Value, id: &str, start: Option<u64>, end: Option<u64>, ripple: bool, all: bool) -> Edited<Value> {
    edit(project, |p| {
        let (t, c) = find(p, id)?;
        let mut clip = p["tracks"][t]["clips"][c].clone();
        let (old_start, old_end) = (start_of(&clip), end_of(&clip));
        let (start, end) = (start.unwrap_or(old_start), end.unwrap_or(old_end));
        set_edges(&mut clip, start, end)?;
        if ripple {
            let tracks = if all { every_track(p) } else { vec![t] };
            shift_later(p, &tracks, old_end, (end - start) as i64 - (old_end - old_start) as i64)?;
            clip["start"] = json!(old_start);
        }
        p["tracks"][t]["clips"][c] = clip.clone();
        sort(p);
        Ok(clip)
    })
}

/// The clip of track `t` that ends (`before`) or starts at `frame`.
fn neighbour(p: &Value, t: usize, frame: u64, before: bool) -> Option<usize> {
    let clips = p["tracks"][t]["clips"].as_array()?;
    clips.iter().position(|c| if before { end_of(c) == frame } else { start_of(c) == frame })
}

/// Move the cut between clip `id` and the one right after it to frame `at`: one gets longer, the
/// other shorter, and nothing else moves.
pub fn roll(project: &Value, id: &str, at: u64) -> Edited<(Value, Value)> {
    edit(project, |p| {
        let (t, c) = find(p, id)?;
        let (start, end) = (start_of(&p["tracks"][t]["clips"][c]), end_of(&p["tracks"][t]["clips"][c]));
        let Some(next) = neighbour(p, t, end, false) else {
            return refuse(format!("no clip starts where \"{id}\" ends (frame {end}), so there is no cut to roll"));
        };
        let clips = clips_mut(p, t);
        let next_end = end_of(&clips[next]);
        set_edges(&mut clips[c], start, at)?;
        set_edges(&mut clips[next], at, next_end)?;
        Ok((clips[c].clone(), clips[next].clone()))
    })
}

/// Play another part of the source, `by` frames later (or earlier), in the same place on the timeline.
pub fn slip(project: &Value, id: &str, by: i64) -> Edited<Value> {
    edit(project, |p| {
        let (t, c) = find(p, id)?;
        let clip = &mut p["tracks"][t]["clips"][c];
        if !has_source(clip) {
            return refuse(format!("only video and audio clips can slip; \"{id}\" is a {} clip", clip["type"].as_str().unwrap_or("")));
        }
        let trim = trim_of(clip);
        let Some(moved) = trim.checked_add_signed(by) else {
            return refuse(format!("clip \"{id}\" has {trim} source frames before it; it cannot slip {} back", by.unsigned_abs()));
        };
        clip["trim"] = json!(moved);
        Ok(clip.clone())
    })
}

/// Move a clip by `by` frames between its neighbours: the one touching its start and the one
/// touching its end get longer or shorter to fit.
pub fn slide(project: &Value, id: &str, by: i64) -> Edited<Value> {
    edit(project, |p| {
        let (t, c) = find(p, id)?;
        let mut clip = p["tracks"][t]["clips"][c].clone();
        let (old_start, old_end) = (start_of(&clip), end_of(&clip));
        nudge(&mut clip, by)?;
        let (before, after) = (neighbour(p, t, old_start, true), neighbour(p, t, old_end, false));
        let clips = clips_mut(p, t);
        if let Some(b) = before {
            let start = start_of(&clips[b]);
            set_edges(&mut clips[b], start, start_of(&clip))?;
        }
        if let Some(a) = after {
            let end = end_of(&clips[a]);
            set_edges(&mut clips[a], end_of(&clip), end)?;
        }
        clips[c] = clip.clone();
        sort(p);
        Ok(clip)
    })
}

/// Cut every clip that plays across frame `at`, on one track or on all. The new second parts.
pub fn cut_all(project: &Value, at: u64, track: Option<&str>) -> Edited<Vec<Value>> {
    edit(project, |p| {
        let made: Vec<Value> = chosen(p, track)?.into_iter().filter_map(|t| cut_across(p, t, at)).collect();
        if made.is_empty() {
            return refuse(format!("no clip plays across frame {at}, so there is nothing to cut"));
        }
        Ok(made)
    })
}

/// Undo cuts: make touching parts of one clip a single clip again, under the first one's id. The
/// fades at the cuts go; the outer ones stay.
pub fn join(project: &Value, ids: &[&str]) -> Edited<Value> {
    edit(project, |p| {
        sort(p);
        let mut found = ids.iter().map(|id| find(p, id)).collect::<Result<Vec<_>, _>>()?;
        found.sort_unstable();
        found.dedup();
        let &[(t, first), .., (last_track, _)] = found.as_slice() else { return refuse("join needs two clips or more") };
        if t != last_track {
            return refuse("clips to join must be on one track");
        }
        let content = |clip: &Value| {
            let mut fields = clip.as_object().cloned().unwrap_or_default();
            fields.retain(|k, _| !["id", "start", "duration", "trim", "fadeIn", "fadeOut"].contains(&k.as_str()));
            fields
        };
        let clips = clips_mut(p, t);
        for pair in found.windows(2) {
            let (a, b) = (&clips[pair[0].1], &clips[pair[1].1]);
            let (one, two) = (name(a), name(b));
            if end_of(a) != start_of(b) {
                return refuse(format!("\"{one}\" ends at frame {} and \"{two}\" starts at {}; clips to join must touch", end_of(a), start_of(b)));
            }
            if content(a) != content(b) {
                return refuse(format!("\"{one}\" and \"{two}\" differ in more than their times, so they cannot be one clip"));
            }
            if has_source(a) && trim_of(a) + end_of(a) - start_of(a) != trim_of(b) {
                return refuse(format!("\"{two}\" does not carry on in the source where \"{one}\" stops (source frame {}, not {})", trim_of(b), trim_of(a) + end_of(a) - start_of(a)));
            }
        }
        // They touch, so they are next to each other in the sorted list.
        let last = clips.drain(first + 1..first + found.len()).next_back().expect("two clips or more");
        let joined = clips[first].as_object_mut().expect("clips are objects");
        joined.insert("duration".into(), json!(end_of(&last) - int(&joined["start"], 0).unwrap_or(0)));
        joined.remove("fadeOut");
        if let Some(fade) = last.get("fadeOut") {
            joined.insert("fadeOut".into(), fade.clone());
        }
        Ok(clips[first].clone())
    })
}

/// Take the frames `from..to` out of one track or of all, cutting the clips at both ends. With
/// `close`, what is later moves back to close the hole ("extract"); without, it stays ("lift").
pub fn take_out(project: &Value, from: u64, to: u64, track: Option<&str>, close: bool) -> Edited<()> {
    edit(project, |p| {
        if from >= to {
            return refuse(format!("the range must end after it starts (got {from} to {to})"));
        }
        let tracks = chosen(p, track)?;
        for &t in &tracks {
            carve(p, t, from, to);
        }
        if close {
            shift_later(p, &tracks, to, from as i64 - to as i64)?;
        }
        Ok(())
    })
}

/// Open `frames` empty frames at `at`, on one track or on all.
pub fn insert_gap(project: &Value, at: u64, frames: u64, track: Option<&str>) -> Edited<()> {
    edit(project, |p| {
        if frames == 0 {
            return refuse("a gap needs at least 1 frame");
        }
        let tracks = chosen(p, track)?;
        open(p, &tracks, at, frames);
        Ok(())
    })
}

/// Close the track's gap at frame `at`, or every gap (also one before the first clip). How many
/// frames went.
pub fn close_gaps(project: &Value, track: &str, at: Option<u64>) -> Edited<u64> {
    edit(project, |p| {
        let t = track_index(p, track)?;
        sort(p);
        let (mut end, mut closed) = (0, 0);
        for clip in clips_mut(p, t) {
            let start = start_of(clip);
            if at.is_none_or(|at| (end..start).contains(&at)) {
                closed += start - end;
            }
            end = end_of(clip);
            clip["start"] = json!(start - closed);
        }
        match at {
            Some(at) if closed == 0 => refuse(format!("track \"{track}\" has no gap with a clip after it at frame {at}")),
            _ => Ok(closed),
        }
    })
}

/// A copy of a clip: at `start` (default: after the track's last clip), on `track` (default: its own).
pub fn copy_clip(project: &Value, id: &str, new: Option<&str>, to: Move) -> Edited<Value> {
    let (t, c) = find(project, id)?;
    let mut clip: Map<String, Value> = project["tracks"][t]["clips"][c].as_object().cloned().unwrap_or_default();
    for (key, value) in [("id", new.map(Value::from)), ("start", to.start.map(Value::from))] {
        clip.remove(key);
        clip.extend(value.map(|v| (key.to_string(), v)));
    }
    let track = to.track.or(project["tracks"][t]["id"].as_str()).unwrap_or("");
    place_clip(project, track, &clip, to.mode, to.all)
}

/// Split a video clip's sound off into an audio clip of its own, in the same place, and silence
/// the video. It goes on `track`, else on a track of audio clips with room there, else on a new
/// track at the bottom. (Whether the file has sound is for the caller to check.)
pub fn detach_audio(project: &Value, id: &str, track: Option<&str>, new: Option<&str>) -> Edited<Value> {
    edit(project, |p| {
        let (t, c) = find(p, id)?;
        let clip = &p["tracks"][t]["clips"][c];
        if clip["type"] != "video" {
            return refuse(format!("only a video clip has sound to detach; \"{id}\" is a {} clip", clip["type"].as_str().unwrap_or("")));
        }
        if clip["volume"].as_f64() == Some(0.0) {
            return refuse(format!("clip \"{id}\" is silent already (volume 0)"));
        }
        if p["tracks"][t]["muted"] == true {
            return refuse(format!("clip \"{id}\" is on a muted track; its detached sound would be heard. Unmute the track first"));
        }
        let mut audio = json!({ "id": new.map_or_else(|| new_id(p, "audio"), str::to_string), "type": "audio" });
        for key in ["src", "start", "duration", "trim", "volume"] {
            if let Some(value) = clip.get(key) {
                audio[key] = value.clone();
            }
        }
        let (start, end) = (start_of(clip), end_of(clip));
        p["tracks"][t]["clips"][c]["volume"] = json!(0);
        let room = |t: &Value| {
            let clips = t["clips"].as_array().map(Vec::as_slice).unwrap_or_default();
            t["muted"] != true && !clips.is_empty() && clips.iter().all(|c| c["type"] == "audio" && (end_of(c) <= start || start_of(c) >= end))
        };
        let target = match track {
            Some(id) => track_index(p, id)?,
            None => tracks(p).iter().position(room).unwrap_or_else(|| {
                let made = json!({ "id": new_id(p, "track"), "name": "Audio", "clips": [] });
                p["tracks"].as_array_mut().expect("find found a list").insert(0, made);
                0
            }),
        };
        clips_mut(p, target).push(audio.clone());
        sort(p);
        Ok(audio)
    })
}

/// The source frame a video clip shows at video frame `at`.
pub fn source_frame(project: &Value, id: &str, at: u64) -> Result<u64, EditError> {
    let (t, c) = find(project, id)?;
    let clip = &project["tracks"][t]["clips"][c];
    if clip["type"] != "video" {
        return refuse(format!("only a video clip can freeze; \"{id}\" is a {} clip", clip["type"].as_str().unwrap_or("")));
    }
    if at < start_of(clip) || at >= end_of(clip) {
        return refuse(format!("the frame must be one of the clip's, from {} to {} (got {at})", start_of(clip), end_of(clip).saturating_sub(1)));
    }
    Ok(trim_of(clip) + at - start_of(clip))
}

/// Hold frame `at` of a video clip for `frames` frames, then play on: `picture` (the image file of
/// that frame) goes in at `at`, and later clips move right (on every track with `all`).
pub fn freeze(project: &Value, id: &str, at: u64, frames: u64, picture: &str, new: Option<&str>, all: bool) -> Edited<Value> {
    source_frame(project, id, at)?;
    let (t, c) = find(project, id)?;
    let clip = &project["tracks"][t]["clips"][c];
    let mut still = json!({ "type": "image", "src": picture, "start": at, "duration": frames });
    for key in ["fit", "box", "opacity"] {
        if let Some(value) = clip.get(key) {
            still[key] = value.clone();
        }
    }
    if let Some(new) = new {
        still["id"] = json!(new);
    }
    let track = project["tracks"][t]["id"].as_str().unwrap_or("");
    place_clip(project, track, still.as_object().expect("made as an object"), Some(Mode::Insert), all)
}

/// Move a track to another layer; 0 is the bottom.
pub fn move_track(project: &Value, id: &str, index: usize) -> Edited<()> {
    edit(project, |p| {
        let t = track_index(p, id)?;
        let tracks = p["tracks"].as_array_mut().expect("track_index found a list");
        let track = tracks.remove(t);
        tracks.insert(index.min(tracks.len()), track);
        Ok(())
    })
}

fn summary(clip: &Value) -> Value {
    let what = ["src", "text", "color", "component"].iter().find_map(|k| clip.get(k)).unwrap_or(&Value::Null);
    let mut out = json!({ "clip": clip["id"], "type": clip["type"], "start": start_of(clip), "end": end_of(clip), "duration": end_of(clip) - start_of(clip), "content": what });
    if has_source(clip) {
        out["source"] = json!([trim_of(clip), trim_of(clip) + end_of(clip) - start_of(clip)]);
    }
    out
}

/// What is on the timeline: each track's clips in order with the gaps between them, or only the
/// clips that play at frame `at`. `end` and the end of `source` are not included in the range.
pub fn timeline(project: &Value, at: Option<u64>) -> Value {
    let rows = tracks(project).iter().map(|track| {
        let mut clips: Vec<&Value> = track["clips"].as_array().into_iter().flatten().collect();
        clips.sort_by_key(|c| start_of(c));
        let (mut end, mut items) = (0, Vec::new());
        for clip in clips {
            match at {
                Some(at) if at < start_of(clip) || at >= end_of(clip) => {}
                Some(at) => {
                    let mut item = summary(clip);
                    item["clip_frame"] = json!(at - start_of(clip));
                    items.push(item);
                }
                None => {
                    if start_of(clip) > end {
                        items.push(json!({ "gap": true, "start": end, "end": start_of(clip), "duration": start_of(clip) - end }));
                    }
                    items.push(summary(clip));
                }
            }
            end = end_of(clip);
        }
        let mut row = json!({ "track": track["id"] });
        for key in ["name", "hidden", "muted"] {
            if let Some(value) = track.get(key) {
                row[key] = value.clone();
            }
        }
        row["items"] = json!(items);
        row
    });
    json!({ "fps": project["fps"], "duration": super::duration_of(project), "tracks": rows.collect::<Vec<_>>() })
}

/// Which clips differ between two versions of a project: added, changed (with their new place) and
/// removed.
pub fn changes(before: &Value, after: &Value) -> Value {
    let list = |p: &Value| -> Vec<(Value, Value)> { super::clips(p).map(|(t, c)| (t["id"].clone(), c.clone())).collect() };
    let (old, new) = (list(before), list(after));
    let same_id = |id: &Value, all: &[(Value, Value)]| all.iter().find(|(_, c)| c["id"] == *id).cloned();
    let (mut added, mut changed) = (Vec::new(), Vec::new());
    for (track, clip) in &new {
        let mut place = json!({ "clip": clip["id"], "track": track, "start": clip["start"], "duration": clip["duration"] });
        if let Some(trim) = clip.get("trim") {
            place["trim"] = trim.clone();
        }
        match same_id(&clip["id"], &old) {
            None => added.push(place),
            Some(was) if was != (track.clone(), clip.clone()) => changed.push(place),
            Some(_) => {}
        }
    }
    let removed: Vec<Value> = old.iter().map(|(_, c)| c["id"].clone()).filter(|id| same_id(id, &new).is_none()).collect();
    json!({ "added": added, "changed": changed, "removed": removed })
}

#[cfg(test)]
mod tests {
    use super::super::model::{object, validate};
    use super::super::ops::{add_track, remove, split_clip};
    use super::*;

    /// V1: a (0–30, source 10–40), b (30–60, source 40–70), c (70–90); T1: title (20–40); A1: music (0–120).
    fn base() -> Value {
        json!({ "version": 1, "width": 1920, "height": 1080, "fps": 30, "tracks": [
            { "id": "V1", "clips": [
                { "id": "a", "type": "video", "src": "a.mp4", "start": 0, "duration": 30, "trim": 10, "fadeIn": 5 },
                { "id": "b", "type": "video", "src": "a.mp4", "start": 30, "duration": 30, "trim": 40, "fadeOut": 8 },
                { "id": "c", "type": "color", "color": "red", "start": 70, "duration": 20 },
            ] },
            { "id": "T1", "name": "Titles", "clips": [{ "id": "title", "type": "text", "text": "Hi", "start": 20, "duration": 20 }] },
            { "id": "A1", "clips": [{ "id": "music", "type": "audio", "src": "m.wav", "start": 0, "duration": 120, "volume": 0.5 }] },
        ] })
    }
    fn clip<'a>(p: &'a Value, id: &str) -> &'a Value {
        let (t, c) = find(p, id).unwrap();
        &p["tracks"][t]["clips"][c]
    }
    /// `id start-end` of a track's clips, with `@trim` for media.
    fn row(p: &Value, t: usize) -> Vec<String> {
        let show = |c: &Value| format!("{} {}-{}{}", name(c), start_of(c), end_of(c), if has_source(c) { format!("@{}", trim_of(c)) } else { String::new() });
        p["tracks"][t]["clips"].as_array().unwrap().iter().map(show).collect()
    }
    fn why<T: std::fmt::Debug>(r: Edited<T>) -> String {
        r.unwrap_err().message
    }
    fn red(start: u64, duration: u64) -> Map<String, Value> {
        object([("type", json!("color")), ("color", json!("red")), ("id", json!("new")), ("start", json!(start)), ("duration", json!(duration))]).as_object().unwrap().clone()
    }

    // Move

    #[test]
    fn move_changes_start_and_track() {
        let (p, moved) = move_clip(&base(), "c", Move { start: Some(100), ..Move::default() }).unwrap();
        assert_eq!((moved["start"].clone(), row(&p, 0)), (json!(100), vec!["a 0-30@10".into(), "b 30-60@40".into(), "c 100-120".into()]));
        let (p, _) = move_clip(&base(), "c", Move { start: Some(0), track: Some("T1"), ..Move::default() }).unwrap();
        assert_eq!((row(&p, 0).len(), row(&p, 1)), (2, vec!["c 0-20".into(), "title 20-40".into()]));
        // Nothing asked, or the same track: nothing moves.
        assert_eq!(move_clip(&base(), "c", Move::default()).unwrap().0, base());
        assert_eq!(move_clip(&base(), "c", Move { track: Some("V1"), ..Move::default() }).unwrap().0, base());
        assert!(why(move_clip(&base(), "c", Move { track: Some("nope"), ..Move::default() })).starts_with("no track \"nope\""));
        assert!(why(move_clip(&base(), "nope", Move::default())).starts_with("no clip \"nope\""));
    }

    #[test]
    fn move_by_frames_goes_both_ways_but_not_before_frame_0() {
        assert_eq!(row(&move_clip(&base(), "c", Move { by: Some(5), ..Move::default() }).unwrap().0, 0)[2], "c 75-95");
        assert_eq!(row(&move_clip(&base(), "c", Move { by: Some(-10), ..Move::default() }).unwrap().0, 0)[2], "c 60-80");
        assert_eq!(why(move_clip(&base(), "title", Move { by: Some(-21), ..Move::default() })), "clip \"title\" starts at frame 20; it cannot move 21 frames earlier");
    }

    #[test]
    fn a_move_onto_another_clip_is_refused_without_a_mode() {
        assert!(why(move_clip(&base(), "c", Move { start: Some(50), ..Move::default() })).contains("overlap"));
        // Touching is not overlapping.
        assert!(move_clip(&base(), "c", Move { start: Some(60), ..Move::default() }).is_ok());
    }

    #[test]
    fn move_insert_cuts_the_clip_in_the_way_and_pushes_the_rest() {
        let (p, _) = move_clip(&base(), "c", Move { start: Some(10), mode: Some(Mode::Insert), ..Move::default() }).unwrap();
        assert_eq!(row(&p, 0), ["a 0-10@10", "c 10-30", "video-1 30-50@20", "b 50-80@40"]);
        assert_eq!((row(&p, 1), row(&p, 2)), (vec!["title 20-40".to_string()], vec!["music 0-120@0".to_string()]));
        // On every track: the title moves, and the music is cut.
        let (p, _) = move_clip(&base(), "c", Move { start: Some(10), mode: Some(Mode::Insert), all: true, ..Move::default() }).unwrap();
        assert_eq!((row(&p, 1), row(&p, 2)), (vec!["title 40-60".to_string()], vec!["music 0-10@0".to_string(), "audio-1 30-140@10".to_string()]));
    }

    #[test]
    fn move_overwrite_cuts_away_only_what_it_covers() {
        let (p, _) = move_clip(&base(), "c", Move { start: Some(20), mode: Some(Mode::Overwrite), ..Move::default() }).unwrap();
        assert_eq!(row(&p, 0), ["a 0-20@10", "c 20-40", "b2 40-60@50".replace("b2", "video-1").as_str()]);
        // Dropped over a clip's own old place, it does not cut itself.
        let (p, _) = move_clip(&base(), "c", Move { start: Some(75), mode: Some(Mode::Overwrite), ..Move::default() }).unwrap();
        assert_eq!(row(&p, 0)[2], "c 75-95");
    }

    #[test]
    fn move_ripple_closes_the_hole_and_reorders() {
        // Swap a and b: b goes to the front, and a follows.
        let (p, _) = move_clip(&base(), "b", Move { start: Some(0), mode: Some(Mode::Insert), ripple: true, ..Move::default() }).unwrap();
        assert_eq!(row(&p, 0), ["b 0-30@40", "a 30-60@10", "c 70-90"]);
        // Forwards: frame 60 is counted before the hole closes, so a lands right after b.
        let (p, _) = move_clip(&base(), "a", Move { start: Some(60), mode: Some(Mode::Insert), ripple: true, ..Move::default() }).unwrap();
        assert_eq!(row(&p, 0), ["b 0-30@40", "a 30-60@10", "c 70-90"]);
        // To another track: only the old track closes up.
        let (p, _) = move_clip(&base(), "a", Move { start: Some(40), track: Some("T1"), ripple: true, ..Move::default() }).unwrap();
        assert_eq!((row(&p, 0), row(&p, 1)), (vec!["b 0-30@40".to_string(), "c 40-60".to_string()], vec!["title 20-40".to_string(), "a 40-70@10".to_string()]));
        // On every track, others that start later move back too.
        let mut q = base();
        q["tracks"][1]["clips"][0]["start"] = json!(100);
        let (p, _) = move_clip(&q, "a", Move { start: Some(200), track: Some("T1"), ripple: true, all: true, ..Move::default() }).unwrap();
        assert_eq!((row(&p, 0)[0].as_str(), row(&p, 1)), ("b 0-30@40", vec!["title 70-90".to_string(), "a 170-200@10".to_string()]));
    }

    // Shift

    #[test]
    fn shift_moves_clips_together_and_past_each_others_old_places() {
        // a's new place overlaps b's old one: they move as one, so that is fine.
        let (p, ()) = shift_clips(&base(), &["a", "b"], 10).unwrap();
        assert_eq!(row(&p, 0), ["a 10-40@10", "b 40-70@40", "c 70-90"]);
        assert_eq!(row(&shift_clips(&base(), &["c", "title", "c"], -5).unwrap().0, 0)[2], "c 65-85", "named twice, moved once");
        assert!(why(shift_clips(&base(), &["a", "b"], 11)).contains("overlap"));
        assert!(why(shift_clips(&base(), &["b", "a"], -1)).contains("cannot move 1 frames earlier"));
        assert!(why(shift_clips(&base(), &["a", "x"], 1)).starts_with("no clip \"x\""));
    }

    #[test]
    fn shift_from_moves_what_starts_there_or_later() {
        let (p, ()) = shift_from(&base(), 30, Some("V1"), 15).unwrap();
        assert_eq!((row(&p, 0), row(&p, 1)), (vec!["a 0-30@10".to_string(), "b 45-75@40".into(), "c 85-105".into()], vec!["title 20-40".to_string()]));
        let (p, ()) = shift_from(&base(), 20, None, 5).unwrap();
        assert_eq!((row(&p, 1)[0].as_str(), row(&p, 2)[0].as_str()), ("title 25-45", "music 0-120@0"));
        assert!(why(shift_from(&base(), 30, Some("V1"), -1)).contains("overlap"));
        assert!(why(shift_from(&base(), 30, Some("V9"), 1)).starts_with("no track"));
        assert_eq!(shift_from(&base(), 500, None, 5).unwrap().0, base());
    }

    // Trim

    #[test]
    fn trim_moves_an_edge_and_keeps_the_source_in_step() {
        assert_eq!(row(&trim_clip(&base(), "a", Some(12), None, false, false).unwrap().0, 0)[0], "a 12-30@22");
        assert_eq!(row(&trim_clip(&base(), "a", None, Some(20), false, false).unwrap().0, 0)[0], "a 0-20@10");
        assert_eq!(row(&trim_clip(&base(), "b", Some(35), Some(65), false, false).unwrap().0, 0)[1], "b 35-65@45");
        // A clip with no trim of its own gets none from its end, and one from its start.
        let (p, _) = trim_clip(&base(), "music", None, Some(50), false, false).unwrap();
        assert!(clip(&p, "music").get("trim").is_none());
        assert_eq!(clip(&trim_clip(&base(), "music", Some(50), None, false, false).unwrap().0, "music")["trim"], 50);
        // Text and colours have no source, so they stretch freely.
        let (p, _) = trim_clip(&base(), "title", Some(0), Some(500), false, false).unwrap();
        assert!(row(&p, 1) == ["title 0-500"] && clip(&p, "title").get("trim").is_none());
    }

    #[test]
    fn trim_refuses_what_cannot_be() {
        assert_eq!(why(trim_clip(&base(), "b", Some(60), None, false, false)), "clip \"b\" would have no frames left (it would run from 60 to 60)");
        assert!(why(trim_clip(&base(), "b", None, Some(10), false, false)).contains("no frames left"));
        assert!(why(trim_clip(&base(), "b", None, Some(71), false, false)).contains("overlap"));
        let mut p = base();
        p["tracks"][0]["clips"][0]["start"] = json!(20);
        p["tracks"][0]["clips"].as_array_mut().unwrap().truncate(1);
        assert_eq!(why(trim_clip(&p, "a", Some(5), None, false, false)), "clip \"a\" cannot start before frame 10: its source has only 10 frames before the cut");
        assert_eq!(row(&trim_clip(&p, "a", Some(10), None, false, false).unwrap().0, 0), ["a 10-50@0"]);
    }

    #[test]
    fn trim_shortens_fades_that_no_longer_fit() {
        let (p, _) = trim_clip(&base(), "a", None, Some(3), false, false).unwrap();
        assert_eq!(clip(&p, "a")["fadeIn"], 3);
        assert_eq!(validate(&p, None), vec![]);
    }

    #[test]
    fn trim_ripple_moves_later_clips_with_the_end() {
        assert_eq!(row(&trim_clip(&base(), "a", None, Some(20), true, false).unwrap().0, 0), ["a 0-20@10", "b 20-50@40", "c 60-80"]);
        // Off the start: the clip keeps its place and starts later in its source.
        assert_eq!(row(&trim_clip(&base(), "b", Some(40), None, true, false).unwrap().0, 0), ["a 0-30@10", "b 30-50@50", "c 60-80"]);
        // Longer: later clips make way.
        assert_eq!(row(&trim_clip(&base(), "a", None, Some(45), true, false).unwrap().0, 0), ["a 0-45@10", "b 45-75@40", "c 85-105"]);
        assert_eq!(row(&trim_clip(&base(), "b", Some(20), None, true, false).unwrap().0, 0), ["a 0-30@10", "b 30-70@30", "c 80-100"]);
        let mut p = base();
        p["tracks"][1]["clips"][0]["start"] = json!(60);
        assert_eq!(row(&trim_clip(&p, "a", None, Some(20), true, true).unwrap().0, 1), ["title 50-70"]);
        assert_eq!(row(&trim_clip(&p, "a", None, Some(20), true, false).unwrap().0, 1), ["title 60-80"]);
    }

    // Roll, slip, slide

    #[test]
    fn roll_moves_a_cut_and_nothing_else() {
        assert_eq!(row(&roll(&base(), "a", 40).unwrap().0, 0), ["a 0-40@10", "b 40-60@50", "c 70-90"]);
        assert_eq!(row(&roll(&base(), "a", 25).unwrap().0, 0), ["a 0-25@10", "b 25-60@35", "c 70-90"]);
        assert_eq!(why(roll(&base(), "b", 65)), "no clip starts where \"b\" ends (frame 60), so there is no cut to roll");
        assert!(why(roll(&base(), "a", 0)).contains("\"a\" would have no frames left"));
        assert!(why(roll(&base(), "a", 60)).contains("\"b\" would have no frames left"));
        // The second clip cannot reach before its source starts.
        let mut p = base();
        p["tracks"][0]["clips"][1]["trim"] = json!(3);
        assert!(why(roll(&p, "a", 20)).contains("cannot start before frame 27"));
    }

    #[test]
    fn slip_changes_only_the_source_part() {
        let (p, c) = slip(&base(), "a", 7).unwrap();
        assert_eq!((row(&p, 0)[0].as_str(), c["trim"].clone()), ("a 0-30@17", json!(17)));
        assert_eq!(slip(&base(), "a", -10).unwrap().1["trim"], 0);
        assert_eq!(slip(&base(), "music", 5).unwrap().1["trim"], 5);
        assert_eq!(why(slip(&base(), "a", -11)), "clip \"a\" has 10 source frames before it; it cannot slip 11 back");
        assert_eq!(why(slip(&base(), "title", 1)), "only video and audio clips can slip; \"title\" is a text clip");
    }

    #[test]
    fn slide_moves_a_clip_and_its_neighbours_fit() {
        let (p, _) = split_clip(&base(), "b", 40, Some("b2")).unwrap();
        // a | b | b2: b slides right, so a gets longer and b2 starts later in its source.
        assert_eq!(row(&slide(&p, "b", 5).unwrap().0, 0), ["a 0-35@10", "b 35-45@40", "b2 45-60@55", "c 70-90"]);
        assert_eq!(row(&slide(&p, "b", -5).unwrap().0, 0), ["a 0-25@10", "b 25-35@40", "b2 35-60@45", "c 70-90"]);
        assert!(why(slide(&p, "b", 20)).contains("\"b2\" would have no frames left"));
        assert!(why(slide(&p, "b", -30)).contains("\"a\" would have no frames left"));
        // Nothing touches c: it just moves, until it meets another clip.
        assert_eq!(row(&slide(&base(), "c", -10).unwrap().0, 0)[2], "c 60-80");
        assert!(why(slide(&base(), "c", -11)).contains("overlap"));
        assert!(why(slide(&base(), "a", -1)).contains("cannot move"));
    }

    // Cut and join

    #[test]
    fn cut_cuts_every_clip_across_a_frame() {
        let (p, made) = cut_all(&base(), 25, None).unwrap();
        assert_eq!(made.len(), 3);
        assert_eq!((row(&p, 0)[1].as_str(), row(&p, 1)[1].as_str(), row(&p, 2)[1].as_str()), ("video-1 25-30@35", "text-1 25-40", "audio-1 25-120@25"));
        assert_eq!(cut_all(&base(), 25, Some("T1")).unwrap().1.len(), 1);
        // A cut already there is not a clip to cut.
        assert_eq!(why(cut_all(&base(), 30, Some("V1"))), "no clip plays across frame 30, so there is nothing to cut");
        assert!(why(cut_all(&base(), 0, None)).contains("nothing to cut"));
    }

    #[test]
    fn split_keeps_fades_at_the_outer_ends_and_shortens_long_ones() {
        let (p, (head, tail)) = split_clip(&base(), "b", 55, Some("tail")).unwrap();
        assert!(head.get("fadeOut").is_none());
        assert_eq!((tail["fadeOut"].clone(), tail["id"].clone()), (json!(5), json!("tail")), "8 frames do not fit in 5");
        assert_eq!(validate(&p, None), vec![]);
        assert!(why(split_clip(&base(), "b", 45, Some("a"))).contains("used twice"));
    }

    #[test]
    fn join_undoes_splits_in_any_order() {
        let (p, _) = split_clip(&base(), "b", 40, Some("b2")).unwrap();
        let (p, _) = split_clip(&p, "b2", 50, Some("b3")).unwrap();
        let (joined, clip) = join(&p, &["b3", "b", "b2", "b"]).unwrap();
        assert_eq!((joined, clip["id"].clone()), (base(), json!("b")));
        // a and b were cut from one shot: they join too, keeping only the outer fades.
        let (p, clip) = join(&base(), &["a", "b"]).unwrap();
        assert_eq!((row(&p, 0)[0].as_str(), clip["fadeIn"].clone(), clip["fadeOut"].clone()), ("a 0-60@10", json!(5), json!(8)));
        // Clips with no source join as well.
        let (p, _) = split_clip(&base(), "title", 30, Some("t2")).unwrap();
        assert_eq!(join(&p, &["title", "t2"]).unwrap().0, base());
    }

    #[test]
    fn join_says_why_clips_are_not_one() {
        assert_eq!(why(join(&base(), &["a"])), "join needs two clips or more");
        assert_eq!(why(join(&base(), &["a", "a"])), "join needs two clips or more");
        assert_eq!(why(join(&base(), &["a", "title"])), "clips to join must be on one track");
        assert_eq!(why(join(&base(), &["b", "c"])), "\"b\" ends at frame 60 and \"c\" starts at 70; clips to join must touch");
        let mut p = base();
        p["tracks"][0]["clips"][2]["start"] = json!(60);
        assert!(why(join(&p, &["b", "c"])).contains("differ in more than their times"));
        let mut p = base();
        p["tracks"][0]["clips"][1]["trim"] = json!(45);
        assert_eq!(why(join(&p, &["a", "b"])), "\"b\" does not carry on in the source where \"a\" stops (source frame 45, not 40)");
        let mut p = base();
        p["tracks"][0]["clips"][1]["volume"] = json!(0.2);
        assert!(why(join(&p, &["a", "b"])).contains("differ"));
        // Skipping the clip in between is not touching.
        let (p, _) = split_clip(&base(), "b", 40, Some("b2")).unwrap();
        assert!(why(join(&p, &["a", "b2"])).contains("must touch"));
    }

    // Remove, lift, extract, gaps

    #[test]
    fn remove_ripple_closes_the_hole() {
        assert_eq!(row(&remove(&base(), "a", false, false).unwrap(), 0), ["b 30-60@40", "c 70-90"]);
        assert_eq!(row(&remove(&base(), "a", true, false).unwrap(), 0), ["b 0-30@40", "c 40-60"]);
        let mut p = base();
        p["tracks"][1]["clips"][0]["start"] = json!(30);
        let all = remove(&p, "a", true, true).unwrap();
        assert_eq!((row(&all, 1), row(&all, 2)), (vec!["title 0-20".to_string()], vec!["music 0-120@0".to_string()]));
        assert_eq!(remove(&base(), "V1", true, false).unwrap_err().message, "\"V1\" is a track; only removing a clip can ripple");
        // A clip that stays put on another track is never run over.
        let (p, _) = place_clip(&base(), "T1", &red(45, 10), None, false).unwrap();
        assert!(remove(&p, "a", true, true).unwrap_err().message.contains("overlap"));
    }

    #[test]
    fn lift_leaves_a_hole_and_extract_closes_it() {
        let (p, ()) = take_out(&base(), 20, 40, Some("V1"), false).unwrap();
        assert_eq!(row(&p, 0), ["a 0-20@10", "video-1 40-60@50", "c 70-90"]);
        let (p, ()) = take_out(&base(), 20, 40, Some("V1"), true).unwrap();
        assert_eq!((row(&p, 0), row(&p, 1).len()), (vec!["a 0-20@10".to_string(), "video-1 20-40@50".into(), "c 50-70".into()], 1));
        // On every track, inside one clip: it is cut in two and the middle goes.
        let (p, ()) = take_out(&base(), 20, 40, None, true).unwrap();
        assert_eq!((row(&p, 1).len(), row(&p, 2)), (0, vec!["music 0-20@0".to_string(), "audio-1 20-100@40".to_string()]));
        assert_eq!(take_out(&base(), 60, 70, Some("V1"), false).unwrap().0, base(), "an empty range lifts nothing");
        assert_eq!(why(take_out(&base(), 40, 40, None, true)), "the range must end after it starts (got 40 to 40)");
        assert!(why(take_out(&base(), 1, 2, Some("x"), true)).starts_with("no track"));
    }

    #[test]
    fn gaps_open_and_close() {
        let (p, ()) = insert_gap(&base(), 30, 10, Some("V1")).unwrap();
        assert_eq!((row(&p, 0), row(&p, 1)[0].as_str()), (vec!["a 0-30@10".to_string(), "b 40-70@40".into(), "c 80-100".into()], "title 20-40"));
        let (p, ()) = insert_gap(&base(), 30, 10, None).unwrap();
        assert_eq!((row(&p, 1), row(&p, 2)), (vec!["title 20-30".to_string(), "text-1 40-50".into()], vec!["music 0-30@0".to_string(), "audio-1 40-130@30".into()]));
        assert_eq!(why(insert_gap(&base(), 30, 0, None)), "a gap needs at least 1 frame");

        let (p, closed) = close_gaps(&base(), "V1", None).unwrap();
        assert_eq!((closed, row(&p, 0)[2].as_str()), (10, "c 60-80"));
        // The gap before the first clip counts; with --at only that gap closes.
        let (p, _) = remove(&base(), "a", false, false).map(|p| (p, ())).unwrap();
        assert_eq!(row(&close_gaps(&p, "V1", None).unwrap().0, 0), ["b 0-30@40", "c 30-50"]);
        assert_eq!(row(&close_gaps(&p, "V1", Some(0)).unwrap().0, 0), ["b 0-30@40", "c 40-60"]);
        assert_eq!(row(&close_gaps(&p, "V1", Some(69)).unwrap().0, 0), ["b 30-60@40", "c 60-80"]);
        for at in [30, 70, 95] {
            assert_eq!(why(close_gaps(&p, "V1", Some(at))), format!("track \"V1\" has no gap with a clip after it at frame {at}"));
        }
        assert_eq!(close_gaps(&base(), "A1", None).unwrap().1, 0);
    }

    #[test]
    fn a_part_cut_to_make_room_never_takes_the_id_of_the_clip_coming_in() {
        // "video-1" is free once the clip is lifted off, and is the first id a cut would make.
        let (p, _) = split_clip(&base(), "b", 45, None).unwrap();
        for mode in [Mode::Insert, Mode::Overwrite] {
            let (q, _) = move_clip(&p, "video-1", Move { start: Some(10), mode: Some(mode), ..Move::default() }).unwrap();
            assert_eq!(row(&q, 0)[1], "video-1 10-25@55");
            let mut new = red(10, 5);
            new.insert("id".into(), json!("video-1"));
            assert!(place_clip(&base(), "V1", &new, Some(mode), false).is_ok());
        }
    }

    // Add with a mode, copy

    #[test]
    fn adding_makes_room_as_the_mode_says() {
        assert!(why(place_clip(&base(), "V1", &red(10, 5), None, false)).contains("overlap"));
        assert_eq!(row(&place_clip(&base(), "V1", &red(30, 5), Some(Mode::Insert), false).unwrap().0, 0), ["a 0-30@10", "new 30-35", "b 35-65@40", "c 75-95"]);
        assert_eq!(row(&place_clip(&base(), "V1", &red(10, 5), Some(Mode::Overwrite), false).unwrap().0, 0), ["a 0-10@10", "new 10-15", "video-1 15-30@25", "b 30-60@40", "c 70-90"]);
        // Overwriting several clips removes the ones it covers whole.
        assert_eq!(row(&place_clip(&base(), "V1", &red(0, 80), Some(Mode::Overwrite), false).unwrap().0, 0), ["new 0-80", "c2 80-90".replace("c2", "color-1").as_str()]);
        assert!(why(place_clip(&base(), "V1", &red(10, 0), Some(Mode::Overwrite), false)).contains("duration"));
    }

    #[test]
    fn copy_takes_everything_but_the_id_and_place() {
        let (p, copy) = copy_clip(&base(), "a", None, Move::default()).unwrap();
        assert_eq!((row(&p, 0)[3].as_str(), copy["fadeIn"].clone(), copy["src"].clone()), ("video-1 90-120@10", json!(5), json!("a.mp4")));
        assert_eq!(clip(&p, "a"), clip(&base(), "a"));
        let (p, _) = copy_clip(&base(), "c", Some("c2"), Move { start: Some(0), track: Some("T1"), ..Move::default() }).unwrap();
        assert_eq!(row(&p, 1), ["c2 0-20", "title 20-40"]);
        assert_eq!(row(&copy_clip(&base(), "c", None, Move { start: Some(30), mode: Some(Mode::Insert), ..Move::default() }).unwrap().0, 0)[1], "color-1 30-50");
        assert!(why(copy_clip(&base(), "c", None, Move { start: Some(5), ..Move::default() })).contains("overlap"));
        assert!(why(copy_clip(&base(), "c", Some("a"), Move::default())).contains("used twice"));
    }

    // Sound, freeze frames, tracks

    #[test]
    fn detached_audio_plays_where_the_video_does() {
        let mut p = base();
        p["tracks"][0]["clips"][0]["volume"] = json!(0.7);
        // The music track is full, so the sound gets a track of its own at the bottom.
        let (q, audio) = detach_audio(&p, "a", None, None).unwrap();
        assert_eq!(audio, json!({ "id": "audio-1", "type": "audio", "src": "a.mp4", "start": 0, "duration": 30, "trim": 10, "volume": 0.7 }));
        assert_eq!((q["tracks"][0]["name"].clone(), row(&q, 0), clip(&q, "a")["volume"].clone()), (json!("Audio"), vec!["audio-1 0-30@10".to_string()], json!(0)));
        // The next one goes beside it.
        let (q, _) = detach_audio(&q, "b", None, Some("sound")).unwrap();
        assert_eq!((q["tracks"].as_array().unwrap().len(), row(&q, 0)), (4, vec!["audio-1 0-30@10".to_string(), "sound 30-60@40".into()]));
        // The two parts now move on their own.
        assert_eq!(row(&move_clip(&q, "sound", Move { by: Some(5), ..Move::default() }).unwrap().0, 1), row(&q, 1));
        assert_eq!(why(detach_audio(&q, "a", None, None)), "clip \"a\" is silent already (volume 0)");
        assert_eq!(why(detach_audio(&p, "music", None, None)), "only a video clip has sound to detach; \"music\" is a audio clip");
        assert!(why(detach_audio(&p, "a", Some("A1"), None)).contains("overlap"));
        assert!(why(detach_audio(&p, "a", Some("A9"), None)).starts_with("no track"));
        p["tracks"][0]["muted"] = json!(true);
        assert!(why(detach_audio(&p, "a", None, None)).contains("muted track"));
    }

    #[test]
    fn freeze_holds_a_frame_then_plays_on() {
        let mut p = base();
        p["tracks"][0]["clips"][0]["fit"] = json!("contain");
        let (q, still) = freeze(&p, "a", 12, 20, "f.png", Some("hold"), false).unwrap();
        assert_eq!(row(&q, 0), ["a 0-12@10", "hold 12-32", "video-1 32-50@22", "b 50-80@40", "c 90-110"]);
        assert_eq!(still, json!({ "type": "image", "src": "f.png", "start": 12, "duration": 20, "fit": "contain", "id": "hold" }));
        // At the first frame there is nothing to cut.
        assert_eq!(row(&freeze(&p, "a", 0, 5, "f.png", None, true).unwrap().0, 0)[..2], ["image-1 0-5", "a 5-35@10"]);
        assert_eq!(source_frame(&p, "a", 12).unwrap(), 22);
        assert_eq!(source_frame(&p, "a", 30).unwrap_err().message, "the frame must be one of the clip's, from 0 to 29 (got 30)");
        assert!(why(freeze(&p, "title", 25, 5, "f.png", None, false)).starts_with("only a video clip can freeze"));
        assert!(why(freeze(&p, "a", 5, 0, "f.png", None, false)).contains("duration"));
    }

    #[test]
    fn tracks_change_layers() {
        let order = |p: &Value| tracks(p).iter().map(|t| t["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(order(&move_track(&base(), "A1", 0).unwrap().0), ["A1", "V1", "T1"]);
        assert_eq!(order(&move_track(&base(), "V1", 99).unwrap().0), ["T1", "A1", "V1"]);
        assert!(why(move_track(&base(), "x", 0)).starts_with("no track"));
    }

    // Looking

    #[test]
    fn timeline_lists_clips_and_gaps_or_one_frame() {
        let mut p = base();
        p["tracks"][1]["muted"] = json!(true);
        let all = timeline(&p, None);
        assert_eq!((all["duration"].clone(), all["fps"].clone()), (json!(120), json!(30)));
        assert_eq!(all["tracks"][0]["items"][0], json!({ "clip": "a", "type": "video", "start": 0, "end": 30, "duration": 30, "content": "a.mp4", "source": [10, 40] }));
        assert_eq!(all["tracks"][0]["items"][2], json!({ "gap": true, "start": 60, "end": 70, "duration": 10 }));
        assert_eq!(all["tracks"][1]["items"][0], json!({ "gap": true, "start": 0, "end": 20, "duration": 20 }));
        assert_eq!((all["tracks"][1]["name"].clone(), all["tracks"][1]["muted"].clone()), (json!("Titles"), json!(true)));
        let one = timeline(&p, Some(65));
        assert_eq!(one["tracks"][0]["items"], json!([]));
        assert_eq!(one["tracks"][2]["items"][0]["clip_frame"], 65);
        assert_eq!(timeline(&json!({}), None)["tracks"], json!([]));
    }

    #[test]
    fn changes_name_what_an_edit_did() {
        let (p, _) = split_clip(&base(), "a", 10, None).unwrap();
        let p = remove(&p, "c", false, false).unwrap();
        assert_eq!(
            changes(&base(), &p),
            json!({ "added": [{ "clip": "video-1", "track": "V1", "start": 10, "duration": 20, "trim": 20 }], "changed": [{ "clip": "a", "track": "V1", "start": 0, "duration": 10, "trim": 10 }], "removed": ["c"] })
        );
        assert_eq!(changes(&p, &p), json!({ "added": [], "changed": [], "removed": [] }));
    }

    #[test]
    fn a_project_file_broken_by_hand_is_refused_not_a_crash() {
        for clips in [json!({}), json!([3])] {
            let mut p = base();
            p["tracks"][1]["clips"] = clips;
            assert_eq!(why(insert_gap(&p, 0, 5, None)), "tracks[1].clips must be a list of clip objects; fix the project file first");
        }
    }

    // Random timelines, checked frame by frame against what the edit should do to a plain list of frames.

    /// What each frame of a track shows: the content, and the source frame for media.
    fn film(p: &Value, t: usize) -> Vec<Option<(String, u64)>> {
        let mut out = Vec::new();
        for c in p["tracks"][t]["clips"].as_array().unwrap() {
            assert!(start_of(c) >= out.len() as u64, "clips are in order and do not overlap");
            out.resize(start_of(c) as usize, None);
            let what = c.get("src").or(c.get("text")).unwrap().as_str().unwrap();
            out.extend((0..end_of(c) - start_of(c)).map(|i| Some((what.to_string(), if has_source(c) { trim_of(c) + i } else { 0 }))));
        }
        out
    }
    /// Trailing empty frames are no different from the end.
    fn trimmed(mut film: Vec<Option<(String, u64)>>) -> Vec<Option<(String, u64)>> {
        while film.last().is_some_and(Option::is_none) {
            film.pop();
        }
        film
    }
    struct Dice(u64);
    impl Dice {
        /// 0 up to, not including, `n` (xorshift; the same every run).
        fn roll(&mut self, n: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % n
        }
    }
    fn random(d: &mut Dice) -> Value {
        let mut p = json!({ "version": 1, "width": 1920, "height": 1080, "fps": 30, "tracks": [] });
        for t in 0..3 {
            p = add_track(&p, Some(&format!("T{t}")), None, None).unwrap().0;
            let mut start = 0;
            for c in 0..1 + d.roll(5) {
                start += d.roll(3) * d.roll(8);
                let duration = 1 + d.roll(20);
                let mut clip = match d.roll(3) {
                    0 => json!({ "type": "text", "text": format!("text {t}.{c}") }),
                    1 => json!({ "type": "audio", "src": format!("{t}.{c}.wav"), "trim": d.roll(30) }),
                    _ => json!({ "type": "video", "src": format!("{t}.{c}.mp4"), "trim": d.roll(30), "fadeIn": d.roll(duration + 1), "fadeOut": d.roll(duration + 1) }),
                };
                (clip["start"], clip["duration"]) = (json!(start), json!(duration));
                p = place_clip(&p, &format!("T{t}"), clip.as_object().unwrap(), None, false).unwrap().0;
                start += duration;
            }
        }
        p
    }

    #[test]
    fn random_edits_do_to_the_frames_what_they_say() {
        let d = &mut Dice(0x9E37_79B9_7F4A_7C15);
        for round in 0..300 {
            let p = random(d);
            let films: Vec<_> = (0..3).map(|t| film(&p, t)).collect();
            let t = d.roll(3) as usize;
            let track = format!("T{t}");
            let one = (d.roll(2) == 0).then_some(track.as_str());
            let touched = |i: usize| one.is_none() || i == t;
            let (at, len) = (d.roll(70) as usize, 1 + d.roll(25) as usize);
            // The film, long enough to index anywhere below.
            let long = |i: usize| -> Vec<Option<(String, u64)>> {
                let mut f = films[i].clone();
                f.resize(400, None);
                f
            };
            let same = |q: &Value, expected: &dyn Fn(usize) -> Vec<Option<(String, u64)>>, what: &str| {
                assert_eq!(validate(q, None), vec![], "round {round}: {what}");
                for i in 0..3 {
                    assert_eq!(film(q, i), trimmed(expected(i)), "round {round}: {what} at {at}, {len} frames, track {i}, only {one:?}");
                }
            };
            if let Ok((q, _)) = cut_all(&p, at as u64, one) {
                same(&q, &long, "cut");
            }
            let (from, to) = (at as u64, (at + len) as u64);
            same(&take_out(&p, from, to, one, false).unwrap().0, &|i| {
                let mut f = long(i);
                if touched(i) {
                    f[at..at + len].fill(None);
                }
                f
            }, "lift");
            same(&take_out(&p, from, to, one, true).unwrap().0, &|i| {
                let mut f = long(i);
                if touched(i) {
                    f.drain(at..at + len);
                }
                f
            }, "extract");
            let gap = |i: usize| {
                let mut f = long(i);
                if touched(i) {
                    f.splice(at..at, vec![None; len]);
                }
                f
            };
            let opened = insert_gap(&p, from, len as u64, one).unwrap().0;
            same(&opened, &gap, "insert-gap");
            // Taking the gap out again gives back the same picture.
            same(&take_out(&opened, from, to, one, true).unwrap().0, &long, "insert-gap, then extract");
            same(&close_gaps(&p, &track, None).unwrap().0, &|i| if i == t { films[i].iter().filter(|f| f.is_some()).cloned().collect() } else { long(i) }, "close-gaps");

            let added = json!({ "type": "text", "text": "new", "start": at, "duration": len }).as_object().unwrap().clone();
            let new = vec![Some(("new".to_string(), 0)); len];
            for all in [false, true] {
                same(&place_clip(&p, &track, &added, Some(Mode::Insert), all).unwrap().0, &|i| {
                    let mut f = long(i);
                    if i == t {
                        f.splice(at..at, new.clone());
                    } else if all {
                        f.splice(at..at, vec![None; len]);
                    }
                    f
                }, "add, insert");
            }
            same(&place_clip(&p, &track, &added, Some(Mode::Overwrite), false).unwrap().0, &|i| {
                let mut f = long(i);
                if i == t {
                    f.splice(at..at + len, new.clone());
                }
                f
            }, "add, overwrite");

            // Edits of one clip.
            let clips = p["tracks"][t]["clips"].as_array().unwrap();
            let c = &clips[d.roll(clips.len() as u64) as usize];
            let (id, start, end) = (name(c), start_of(c), end_of(c));
            let (s, e) = (start as usize, end as usize);
            same(&remove(&p, id, true, false).unwrap(), &|i| {
                let mut f = long(i);
                if i == t {
                    f.drain(s..e);
                }
                f
            }, "remove, ripple");
            if end - start > 1 {
                let cut_at = start + 1 + d.roll(end - start - 1);
                let (q, (_, tail)) = split_clip(&p, id, cut_at, None).unwrap();
                same(&q, &long, "split");
                let joined = join(&q, &[id, name(&tail)]).unwrap().0;
                same(&joined, &long, "split, then join");
                let k = cut_at as usize;
                same(&trim_clip(&p, id, None, Some(cut_at), true, false).unwrap().0, &|i| {
                    let mut f = long(i);
                    if i == t {
                        f.drain(k..e);
                    }
                    f
                }, "trim the end, ripple");
                same(&trim_clip(&p, id, Some(cut_at), None, true, false).unwrap().0, &|i| {
                    let mut f = long(i);
                    if i == t {
                        f.drain(s..k);
                    }
                    f
                }, "trim the start, ripple");
                same(&trim_clip(&p, id, Some(cut_at), None, false, false).unwrap().0, &|i| {
                    let mut f = long(i);
                    if i == t {
                        f[s..k].fill(None);
                    }
                    f
                }, "trim the start");
            }
            // Taken out and put in elsewhere, `at` counted before anything moved.
            let moved = move_clip(&p, id, Move { start: Some(from), mode: Some(Mode::Insert), ripple: true, ..Move::default() }).unwrap().0;
            same(&moved, &|i| {
                let mut f = long(i);
                if i == t {
                    let shot: Vec<_> = f.drain(s..e).collect();
                    let to = if at <= s { at } else { at.saturating_sub(e - s).max(s) };
                    f.splice(to..to, shot);
                }
                f
            }, "move, insert and ripple");
        }
    }
}
