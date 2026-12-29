//! `karka map`: the timeline, with what is inside each scene: the components it shows and when, the
//! sounds it plays, and the files it is made of. The page finds out by going through every frame
//! once (packages/runtime/src/map.ts); nothing is rendered.

use super::Failure;
use super::project::with_page;
use crate::project::{self as p, page::prepare};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::path::Path;

/// `at`: only what is on screen at that frame. `depth`: how many levels of components to list.
pub fn map(path: &Path, at: Option<u64>, depth: usize) -> Result<Value, Failure> {
    let prepared = prepare(path, |duration| match at {
        Some(at) if at >= duration => Err(format!("--at must be from 0 to {} (got {at})", duration - 1)),
        _ => Ok((0, 1)),
    })?;
    let spans: Map<String, Value> = p::clips(&prepared.project)
        .filter(|(_, c)| c["type"] == "component")
        .map(|(_, c)| (c["id"].as_str().unwrap_or_default().to_string(), json!([c["start"], p::int(&c["start"], 0).unwrap_or(0) + p::int(&c["duration"], 0).unwrap_or(0)])))
        .collect();
    let report = with_page(&prepared, |page| crate::render::map(&page, &spans))?;
    let mut out = p::timeline(&prepared.project, at);
    for item in out["tracks"].as_array_mut().into_iter().flatten().flat_map(|t| t["items"].as_array_mut().into_iter().flatten()) {
        if item["type"] != "component" {
            continue;
        }
        let found = &report["map"][item["clip"].as_str().unwrap_or_default()];
        item["parts"] = parts(&found["parts"], at, depth);
        // The sounds that start here; at one frame, the last to have started.
        let mut sounds = found["sounds"].as_array().cloned().unwrap_or_default();
        if let Some(at) = at {
            sounds.retain(|s| s["start"].as_u64().is_some_and(|start| start <= at));
            sounds = sounds.pop().into_iter().collect();
        }
        item["sounds"] = json!(sounds);
        item["files"] = json!(files(&report["uses"], item["content"].as_str().unwrap_or_default()));
    }
    Ok(out)
}

/// The page's parts, cut to `depth` levels: `{name, start, end, file, line, frames?, parts?}`, where
/// `frames` lists the ranges when the part goes away and comes back.
fn parts(found: &Value, at: Option<u64>, depth: usize) -> Value {
    let list = found.as_array().into_iter().flatten().filter_map(|part| {
        let frames: Vec<[u64; 2]> = serde_json::from_value(part["frames"].clone()).ok()?;
        if at.is_some_and(|at| !frames.iter().any(|&[from, to]| (from..to).contains(&at))) {
            return None;
        }
        let mut out = json!({ "name": part["name"], "start": frames.first()?[0], "end": frames.last()?[1], "file": part["file"], "line": part["line"] });
        if frames.len() > 1 {
            out["frames"] = json!(frames);
        }
        let inside = if depth > 1 { parts(&part["parts"], at, depth - 1) } else { json!([]) };
        if inside != json!([]) {
            out["parts"] = inside;
        }
        Some(out)
    });
    json!(list.collect::<Vec<_>>())
}

/// `scene` and all the project's files it leads to.
fn files(uses: &Value, scene: &str) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut queue = vec![scene.trim_start_matches("./").to_string()];
    while let Some(file) = queue.pop() {
        if seen.insert(file.clone()) {
            queue.extend(uses[&file].as_array().into_iter().flatten().filter_map(|f| Some(f.as_str()?.to_string())));
        }
    }
    seen
}

const WIDTH: u64 = 48;

/// The map as a chart for a terminal: a bar over the video's length for every clip and part.
pub fn text(map: &Value) -> String {
    let (duration, fps) = (map["duration"].as_u64().unwrap_or(1).max(1), map["fps"].as_f64().unwrap_or(30.0));
    let time = |frame: u64| {
        let seconds = frame as f64 / fps;
        format!("{}:{:04.1}", (seconds / 60.0) as u64, seconds % 60.0)
    };
    let mut rows: Vec<[String; 4]> = Vec::new();
    let mut row = |depth: usize, name: &str, item: &Value, place: String| {
        let range = [item["start"].as_u64().unwrap_or(0), item["end"].as_u64().unwrap_or(0)];
        let ranges: Vec<[u64; 2]> = serde_json::from_value(item["frames"].clone()).unwrap_or_else(|_| vec![range]);
        // A cell is filled when any of its frames is in a range.
        let bar = (0..WIDTH).map(|c| (c * duration / WIDTH, ((c + 1) * duration).div_ceil(WIDTH))).map(|(a, b)| if ranges.iter().any(|&[from, to]| from < b && to > a) { '█' } else { '·' });
        rows.push([format!("{}{name}", "  ".repeat(depth)), bar.collect(), format!("{}-{}", range[0], range[1]), place]);
    };
    fn walk(parts: &Value, depth: usize, row: &mut impl FnMut(usize, &str, &Value, String)) {
        for part in parts.as_array().into_iter().flatten() {
            row(depth, part["name"].as_str().unwrap_or(""), part, format!("{}:{}", part["file"].as_str().unwrap_or(""), part["line"]));
            walk(&part["parts"], depth + 1, row);
        }
    }
    let mut notes = Vec::new();
    for track in map["tracks"].as_array().into_iter().flatten().rev() {
        for item in track["items"].as_array().into_iter().flatten().filter(|i| i["gap"] != true) {
            let id = item["clip"].as_str().unwrap_or("");
            let content = item["content"].as_str().unwrap_or("").lines().next().unwrap_or("").to_string();
            row(0, &format!("{} {id}", track["track"].as_str().unwrap_or("")), item, content);
            walk(&item["parts"], 1, &mut row);
            let count = |key: &str| item[key].as_array().map_or(0, Vec::len);
            if count("files") > 0 {
                notes.push(format!("{id}: {} files, {} sounds (listed with --json)", count("files"), count("sounds")));
            }
        }
    }
    let widest = |i: usize| rows.iter().map(|r| r[i].chars().count()).max().unwrap_or(0);
    let (name, frames) = (widest(0), widest(2));
    let half = time(duration / 2);
    let mut out = format!("{duration} frames, {} at {fps} fps\n\n{:name$}  0:00.0{half:^w$}{}\n", time(duration), "", time(duration), w = WIDTH as usize - 6 - time(duration).len());
    for [title, bar, range, place] in &rows {
        out += format!("{title:name$}  {bar}  {range:>frames$}  {place}").trim_end();
        out.push('\n');
    }
    for note in notes {
        out += &format!("\n{note}");
    }
    out.trim_end().to_string() + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found() -> Value {
        json!([
            { "name": "Hook", "file": "s.tsx", "line": 3, "frames": [[0, 40]], "parts": [{ "name": "Title", "file": "lib.tsx", "line": 9, "frames": [[5, 10], [20, 30]], "parts": [] }] },
            { "name": "Answer", "file": "s.tsx", "line": 7, "frames": [[40, 100]], "parts": [] },
        ])
    }

    #[test]
    fn parts_go_as_deep_as_asked_and_can_be_those_at_one_frame() {
        let hook = json!({ "name": "Hook", "start": 0, "end": 40, "file": "s.tsx", "line": 3 });
        let answer = json!({ "name": "Answer", "start": 40, "end": 100, "file": "s.tsx", "line": 7 });
        assert_eq!(parts(&found(), None, 1), json!([hook, answer]));
        let deep = parts(&found(), None, 2);
        assert_eq!(deep[0]["parts"], json!([{ "name": "Title", "start": 5, "end": 30, "frames": [[5, 10], [20, 30]], "file": "lib.tsx", "line": 9 }]));
        assert_eq!(parts(&found(), Some(39), 1), json!([hook]));
        assert_eq!(parts(&found(), Some(40), 1), json!([answer]), "an end is not included");
        assert_eq!(parts(&found(), Some(15), 2), json!([hook]), "between the title's ranges");
    }

    #[test]
    fn files_are_all_a_scene_leads_to() {
        let uses = json!({ "a.tsx": ["lib.tsx", "logo.png"], "lib.tsx": ["a.tsx", "data.json"], "other.tsx": ["x.ts"] });
        assert_eq!(files(&uses, "./a.tsx").into_iter().collect::<Vec<_>>(), ["a.tsx", "data.json", "lib.tsx", "logo.png"]);
    }

    #[test]
    fn the_chart_lines_up() {
        let map = json!({ "fps": 10, "duration": 96, "tracks": [
            { "track": "V1", "items": [{ "clip": "main", "type": "component", "start": 0, "end": 96, "content": "s.tsx", "parts": parts(&found(), None, 2), "files": ["s.tsx"], "sounds": [] }] },
            { "track": "T1", "items": [{ "gap": true, "start": 0, "end": 48 }, { "clip": "t", "type": "text", "start": 48, "end": 96, "content": "Hi\nyou" }] },
        ]});
        let text = text(&map);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "96 frames, 0:09.6 at 10 fps");
        assert!(lines[2].contains("0:00.0") && lines[2].contains("0:04.8") && lines[2].ends_with("0:09.6"));
        assert_eq!(lines[3], format!("T1 t       {}{}   48-96  Hi", "·".repeat(24), "█".repeat(24)), "the top layer first");
        assert_eq!(lines[5], format!("  Hook     {}{}    0-40  s.tsx:3", "█".repeat(20), "·".repeat(28)));
        assert_eq!(lines[6], format!("    Title  ··███·····█████{}    5-30  lib.tsx:9", "·".repeat(33)));
        assert_eq!(lines.last(), Some(&"main: 1 files, 0 sounds (listed with --json)"));
    }
}
