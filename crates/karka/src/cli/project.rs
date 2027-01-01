//! The project commands: create, edit, check, look at and render projects.

use super::Failure;
use crate::project::media::{frames_in, probe};
use crate::project::page::{locate, prepare};
use crate::project::{self as p, EditError, Problem, clip_fields, duration_of, project_fields, validate};
use crate::render;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

impl From<EditError> for Failure {
    fn from(e: EditError) -> Self {
        Failure { error: e.message, problems: e.problems }
    }
}

pub fn load(path: &Path) -> Result<(PathBuf, Value), Failure> {
    let (file, _) = locate(path);
    let text = std::fs::read_to_string(&file).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
    let project = serde_json::from_str(&text).map_err(|e| format!("{} is not valid JSON: {e}", file.display()))?;
    Ok((file, project))
}

/// Problems with the project, files included.
pub fn problems(file: &Path, project: &Value) -> Vec<Problem> {
    let dir = file.parent().unwrap_or(Path::new(""));
    let exists = |p: &str| dir.join(p).exists();
    validate(project, Some(&exists))
}

pub fn problems_json(problems: &[Problem]) -> Value {
    Value::Array(problems.iter().map(Problem::to_json).collect())
}

/// Write the project as readable JSON, through a temporary file so a crash never leaves half a project.
pub fn save(file: &Path, project: &Value) -> Result<(), String> {
    let tmp = file.with_extension(format!("json.{}.tmp", std::process::id()));
    let text = serde_json::to_string_pretty(project).expect("a JSON value prints") + "\n";
    crate::files::write(&tmp, text.as_bytes())?;
    crate::files::rename(&tmp, file)
}

/// `a=1 b.c="x"` as {a: 1, b: {c: "x"}}. Values are JSON when they parse, else text.
pub fn assignments(pairs: &[String]) -> Result<Map<String, Value>, String> {
    let mut out = Map::new();
    for pair in pairs {
        let Some((keys, text)) = pair.split_once('=').filter(|(k, _)| !k.is_empty()) else {
            return Err(format!("expected key=value, got \"{pair}\""));
        };
        let value = serde_json::from_str(text).unwrap_or_else(|_| json!(text));
        let keys: Vec<&str> = keys.split('.').collect();
        let mut target = &mut out;
        for key in &keys[..keys.len() - 1] {
            let entry = target.entry(key.to_string()).or_insert_with(|| json!({}));
            if !entry.is_object() {
                *entry = json!({});
            }
            target = entry.as_object_mut().expect("just made an object");
        }
        target.insert(keys[keys.len() - 1].to_string(), value);
    }
    Ok(out)
}

/// Text fields keep what was typed: `text=2024` stays the text "2024", not the number.
pub fn coerce(kind: &str, fields: &mut Map<String, Value>) {
    for (key, schema) in clip_fields()[kind].as_object().into_iter().flatten() {
        if schema["type"] == "string"
            && let Some(v) = fields.get_mut(key)
            && !v.is_string()
            && !v.is_null()
        {
            *v = json!(v.to_string());
        }
    }
}

pub fn show(path: &Path) -> Result<Value, Failure> {
    let (file, project) = load(path)?;
    Ok(json!({ "file": file, "duration": duration_of(&project), "problems": problems_json(&problems(&file, &project)), "project": project }))
}

pub fn check(path: &Path) -> Result<Value, Failure> {
    let (file, project) = load(path)?;
    let problems = problems(&file, &project);
    if problems.is_empty() {
        return Ok(json!({ "problems": [] }));
    }
    let n = problems.len();
    Err(Failure { error: format!("the project has {n} problem{}", if n == 1 { "" } else { "s" }), problems })
}

pub fn fields(kind: Option<&str>) -> Result<Value, Failure> {
    match kind {
        None => Ok(json!({ "project": project_fields(), "clips": clip_fields(), "every_clip": { "id": "unique; given or made", "type": p::CLIP_TYPES.join(" | ") }, "edits": super::edit::list() })),
        Some(k) if p::CLIP_TYPES.contains(&k) => Ok(json!({ k: clip_fields()[k] })),
        Some(k) => Err(format!("no clip type \"{k}\" (types: {})", p::CLIP_TYPES.join(", ")).into()),
    }
}

pub fn probe_media(media: &Path, fps: u64) -> Result<Value, Failure> {
    let info = probe(media)?;
    let mut out = info.to_json();
    if let Some(seconds) = info.seconds {
        out["frames"] = json!(frames_in(seconds, fps));
        out["at_fps"] = json!(fps);
    }
    Ok(out)
}

/// What is on the timeline, or what plays at frame `at`.
pub fn timeline(path: &Path, at: Option<u64>) -> Result<Value, Failure> {
    let (_, project) = load(path)?;
    Ok(p::timeline(&project, at))
}

/// Where renders and stills go by default: `out/` next to the project, named after it.
pub fn out_dir(path: &Path) -> (PathBuf, String) {
    let (file, dir) = locate(path);
    let name = if file.file_name().is_some_and(|n| n == "project.json") { dir.file_name() } else { file.file_stem() };
    (dir.join("out"), name.map_or(String::from("video"), |n| n.to_string_lossy().into_owned()))
}

/// The prepared project's page, rendered with `run`; the page is removed afterwards.
pub(super) fn with_page<T>(prepared: &crate::project::page::Prepared, run: impl FnOnce(render::Page) -> Result<T, String>) -> Result<T, String> {
    let project = &prepared.project;
    let size = |k: &str| p::int(&project[k], 0).unwrap_or(0) as u32;
    let page = render::Page { path: &prepared.page, frames: prepared.duration as u32, props: "{}", width: size("width"), height: size("height"), fps: size("fps") };
    let result = run(page);
    let _ = std::fs::remove_file(&prepared.page);
    result
}

pub fn stills(path: &Path, frames: &[u32], out: &dyn Fn(u32) -> PathBuf, gpu: bool, scale: f64) -> Result<Vec<Value>, Failure> {
    let (_, project) = load(path)?;
    let duration = duration_of(&project);
    if let Some(frame) = frames.iter().find(|f| duration > 0 && u64::from(**f) >= duration) {
        return Err(format!("frame must be from 0 to {} (got {frame})", duration - 1).into());
    }
    // A video clip's frames are cut from its file for the whole range of one page.
    let footage = p::clips(&project).any(|(_, c)| c["type"] == "video");
    let mut done = Vec::new();
    for near in frames.chunk_by(|a, b| !footage || a.abs_diff(*b) <= FOOTAGE_GAP) {
        let (from, to) = (near.iter().min().expect("a chunk is not empty"), near.iter().max().expect("a chunk is not empty"));
        let prepared = prepare(path, |_| Ok((u64::from(*from), u64::from(*to) + 1)))?;
        done.extend(with_page(&prepared, |page| render::stills(&page, near, out, gpu, scale))?);
    }
    Ok(done)
}

/// Stills of a project with video clips share a page when they are at most this many frames apart:
/// cutting the frames between them must cost less than opening another page.
const FOOTAGE_GAP: u32 = 30;

pub struct RenderArgs<'a> {
    pub out: Option<&'a Path>,
    pub progress: bool,
    pub encoder: Option<&'a str>,
    pub tuning: crate::encode::Tuning,
    /// Picks the worker count for the project's length, and says why.
    pub workers: &'a dyn Fn(u32) -> Result<(u32, String), String>,
    /// `None`: try both, take the faster (see `render::Options::gpu`).
    pub gpu: Option<bool>,
    /// The video's size as a multiple of the project's.
    pub scale: f64,
    /// Paint a scale below 1 at its own size (see `render::Scaling::small`).
    pub small_paint: bool,
    /// Draw every frame, also those an earlier render kept.
    pub fresh: bool,
}

pub fn render_project(path: &Path, args: RenderArgs) -> Result<Value, Failure> {
    let prepared = prepare(path, |duration| Ok((0, duration)))?;
    let (dir, name) = out_dir(path);
    let out = args.out.map_or_else(|| dir.join(format!("{name}.mp4")), Path::to_path_buf);
    let out = std::path::absolute(&out).unwrap_or(out);
    Ok(with_page(&prepared, |page| {
        // An encoder whose video cannot be joined draws every frame anyway.
        let joins = crate::encode::joins(args.encoder.unwrap_or(crate::encode::default_h264_encoder()));
        let pieces = joins.then(|| crate::project::pieces::plan(&prepared, &out, args.fresh, |frames| render::walk(&page, frames))).transpose()?;
        render::run(render::Options { page, out: &out, progress: args.progress, encoder: args.encoder, tuning: args.tuning, workers: args.workers, gpu: args.gpu, scale: args.scale, small_paint: args.small_paint, pieces: pieces.as_ref() })
    })?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assignments_are_json_or_text_and_dotted_keys_nest() {
        let pairs: Vec<String> = ["a=1", "b=true", "c=null", "d=hello world", r#"e={"x":1}"#, "f.g.h=2", "f.g.i=x", "j=", "k=1", "k.l=2"].map(String::from).to_vec();
        assert_eq!(
            Value::Object(assignments(&pairs).unwrap()),
            json!({ "a": 1, "b": true, "c": null, "d": "hello world", "e": { "x": 1 }, "f": { "g": { "h": 2, "i": "x" } }, "j": "", "k": { "l": 2 } })
        );
        assert_eq!(assignments(&["nokey".into()]).unwrap_err(), "expected key=value, got \"nokey\"");
        assert!(assignments(&["=1".into()]).is_err());
    }

    #[test]
    fn text_fields_keep_what_was_typed() {
        let mut fields = assignments(&["text=2024".into(), "duration=30".into(), "style.fontSize=9".into()]).unwrap();
        coerce("text", &mut fields);
        assert_eq!(Value::Object(fields), json!({ "text": "2024", "duration": 30, "style": { "fontSize": 9 } }));
    }

    #[test]
    fn renders_go_next_to_the_project_named_after_it() {
        let dir = std::env::temp_dir().join(format!("karka-out-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("trailer")).unwrap();
        assert_eq!(out_dir(&dir.join("trailer")), (dir.join("trailer/out"), "trailer".into()));
        assert_eq!(out_dir(&dir.join("cut.json")), (dir.join("out"), "cut".into()));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
