//! Rendering a page: to MP4 (with the audio clips it reports) or one frame to PNG, with props,
//! size and frame rate. Projects are rendered by building their page (`project::page`) first.

use crate::audio::Clip;
use crate::project::pieces::{self, Pieces, Walked};
use serde_json::{Map, Value, json};
use std::ops::Range;
use std::path::{Path, PathBuf};

/// The page to render and what it is told in `window.__karka`.
pub struct Page<'a> {
    pub path: &'a Path,
    pub frames: u32,
    /// JSON from `--props`.
    pub props: &'a str,
    /// The page's size in CSS px; `--scale` makes the video a multiple of it (see `Scaling`).
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

pub struct Options<'a> {
    pub page: Page<'a>,
    pub out: &'a Path,
    /// Print `{"frame": done, "frames": total}` to stderr after each frame.
    pub progress: bool,
    pub encoder: Option<&'a str>,
    pub tuning: crate::encode::Tuning,
    /// How many workers draw this many frames, and why.
    pub workers: &'a dyn Fn(u32) -> Result<(u32, String), String>,
    /// GPU or CPU painting; `None` runs a short trial of both and takes the faster.
    pub gpu: Option<bool>,
    /// The video's size as a multiple of the page's (see `Scaling`).
    pub scale: f64,
    /// Below 1, paint at the small size itself rather than at 1x and shrink (see `Scaling::small`).
    pub small_paint: bool,
    /// Keep the video in these pieces, and draw only those not kept from an earlier render. `None`
    /// (and always with an encoder whose video cannot be joined): draw every frame.
    pub pieces: Option<&'a Pieces>,
}

/// The smallest and largest `--scale`.
pub const SCALES: std::ops::RangeInclusive<f64> = 0.1..=crate::engine::MAX_SCALE as f64;

/// How a render at some scale is done. The browser paints at a whole device scale factor, so
/// text and vectors are drawn sharp at the new size (as 2160x3840 from a 1080x1920 page); when the
/// scale is not whole (0.5, 1.5) that picture is then resized to the size asked for.
#[derive(Debug, PartialEq)]
pub struct Scaling {
    /// Pixels the browser paints per CSS pixel: the scale rounded up, or (painted small) the
    /// scale itself, below 1.
    pub device: f64,
    /// The output size.
    pub width: u32,
    pub height: u32,
}

impl Scaling {
    pub fn new(width: u32, height: u32, scale: f64) -> Result<Scaling, String> {
        if !SCALES.contains(&scale) {
            return Err(format!("--scale must be from {} to {} (got {scale})", SCALES.start(), SCALES.end()));
        }
        let size = |n: u32| ((f64::from(n) * scale).round() as u32).max(1);
        Ok(Scaling { device: scale.ceil(), width: size(width), height: size(height) })
    }

    /// `--small-paint`: a scale below 1 painted at its own size, so the browser draws only those
    /// pixels (faster previews; text a little softer than painting at 1x and shrinking). Each side
    /// is rounded down to even (see `engine::small_size`). Scales of 1 and up are as in `new`.
    pub fn small(width: u32, height: u32, scale: f64) -> Result<Scaling, String> {
        if !(1.0..).contains(&scale) && !(crate::engine::MIN_SMALL_SCALE..1.0).contains(&scale) {
            return Err(format!("--small-paint needs a --scale from {} to below 1 (got {scale})", crate::engine::MIN_SMALL_SCALE));
        }
        if scale >= 1.0 {
            return Scaling::new(width, height, scale);
        }
        let (w, h) = crate::engine::small_size(width, height, scale);
        Ok(Scaling { device: scale, width: w, height: h })
    }

    /// Size of what the browser paints.
    pub fn painted(&self, width: u32, height: u32) -> (u32, u32) {
        if self.device < 1.0 {
            return (self.width, self.height);
        }
        (width * self.device as u32, height * self.device as u32)
    }

    /// Does the painted picture need resizing to the output size?
    pub fn resizes(&self, width: u32, height: u32) -> bool {
        self.painted(width, height) != (self.width, self.height)
    }
}

/// `bgra` (`from` wide and tall) shrunk to `to` by averaging the pixels each new pixel covers.
pub fn shrink(bgra: &[u8], from: (u32, u32), to: (u32, u32)) -> Vec<u8> {
    let (fw, fh, tw, th) = (from.0 as usize, from.1 as usize, to.0 as usize, to.1 as usize);
    // For each new pixel along one axis: the old pixels it covers and how much of each.
    let spans = |old: usize, new: usize| -> Vec<Vec<(usize, f64)>> {
        let step = old as f64 / new as f64;
        (0..new)
            .map(|i| {
                let (a, b) = (i as f64 * step, (i + 1) as f64 * step);
                (a.floor() as usize..(b.ceil() as usize).min(old)).map(|j| (j, (b.min(j as f64 + 1.0) - a.max(j as f64)) / step)).collect()
            })
            .collect()
    };
    let (xs, ys) = (spans(fw, tw), spans(fh, th));
    // Across first, into rows of floats, then down.
    let mut rows = vec![0f64; fh * tw * 4];
    for y in 0..fh {
        for (x, span) in xs.iter().enumerate() {
            for c in 0..4 {
                rows[(y * tw + x) * 4 + c] = span.iter().map(|&(j, w)| f64::from(bgra[(y * fw + j) * 4 + c]) * w).sum();
            }
        }
    }
    let mut out = vec![0u8; tw * th * 4];
    for (y, span) in ys.iter().enumerate() {
        for x in 0..tw {
            for c in 0..4 {
                let v: f64 = span.iter().map(|&(j, w)| rows[(j * tw + x) * 4 + c] * w).sum();
                out[(y * tw + x) * 4 + c] = v.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

#[allow(clippy::single_range_in_vec_init)] // one range of frames, not a list of numbers
pub fn run(opts: Options) -> Result<Value, String> {
    crate::engine::close_kept();
    let page = &opts.page;
    // yuv420p video, which every player supports, needs even sizes.
    if page.width % 2 == 1 || page.height % 2 == 1 {
        return Err(format!("video width and height must be even (got {}x{})", page.width, page.height));
    }
    let scaling = if opts.small_paint { Scaling::small(page.width, page.height, opts.scale)? } else { Scaling::new(page.width, page.height, opts.scale)? };
    if scaling.width % 2 == 1 || scaling.height % 2 == 1 {
        return Err(format!("video width and height must be even (--scale {} makes it {}x{})", opts.scale, scaling.width, scaling.height));
    }
    let encoder = opts.encoder.unwrap_or(crate::encode::default_h264_encoder());
    let mut kept = opts.pieces.filter(|_| crate::encode::joins(encoder)).map(|p| Kept::find(p, &opts, encoder)).transpose()?;
    let draw = kept.as_ref().map_or_else(|| vec![0..page.frames], Kept::missing);
    let drawn: u32 = draw.iter().map(|r| r.end - r.start).sum();
    let reused = page.frames - drawn;
    if reused > 0 {
        crate::progress::stage(&format!("Reusing {reused} of {} frames from earlier renders", page.frames));
    }
    let (workers, workers_why) = (opts.workers)(drawn.max(1))?;
    create_parent(opts.out)?;
    let (mut gpu, mut gpu_why) = (kept.as_ref().and_then(|k| k.gpu).unwrap_or(true), String::from("every frame reused"));
    let mut render_secs = 0.0;
    let known = kept.as_ref().and_then(|k| k.report.clone().or_else(|| k.pieces.page_report.clone().map(Some)));
    let report = if let (0, Some(report)) = (drawn, &known) {
        report.clone()
    } else {
        // With only the report to get, the engine still has to show a frame; it is not used.
        let ranges = if drawn == 0 { vec![0..1] } else { draw };
        let loaded = load(page, Some(&ranges))?;
        let paint = opts.gpu.or(kept.as_ref().and_then(|k| k.gpu));
        let job = crate::engine::Job { url: &loaded.url, width: page.width, height: page.height, frames: drawn.max(1), workers, gpu: paint.unwrap_or(true), scale: scaling.device, report: known.is_none() };
        (gpu, gpu_why) = match (opts.gpu, paint) {
            (Some(gpu), _) => (gpu, if gpu { "--gpu" } else { "--software" }.to_string()),
            (None, Some(gpu)) => (gpu, "auto: as the reused frames were painted".to_string()),
            (None, None) => {
                crate::progress::stage("Timing GPU and CPU painting on a few frames");
                crate::engine::choose_gpu(&job)?
            }
        };
        let job = crate::engine::Job { gpu, ..job };
        crate::progress::stage(&format!("Painting on the {} ({gpu_why})", if gpu { "GPU" } else { "CPU" }));
        let (painted_w, painted_h) = scaling.painted(page.width, page.height);
        let resize = scaling.resizes(page.width, page.height).then_some((scaling.width, scaling.height));
        let mut video = match &kept {
            _ if drawn == 0 => None,
            None => Some(crate::encode::Encoder::spawn(opts.out, painted_w, painted_h, page.fps, encoder, resize, &opts.tuning)?),
            Some(k) => {
                let lengths: Vec<u32> = ranges.iter().map(|r| r.end - r.start).collect();
                crate::files::create_dir(&k.tmp)?;
                Some(crate::encode::Encoder::spawn_pieces(&k.tmp, &lengths, painted_w, painted_h, page.fps, encoder, resize, &opts.tuning)?)
            }
        };
        crate::progress::stage(&format!("Starting Chromium and loading the page ({}x{}, {drawn} frames, {workers} worker{})", scaling.width, scaling.height, if workers == 1 { "" } else { "s" }));
        let started = std::time::Instant::now();
        let mut first_done = None;
        let report = crate::engine::render(&job, |n, bgra| {
            let Some(video) = &mut video else { return Ok(()) };
            video.write_frame(bgra)?;
            if opts.progress {
                eprintln!(r#"{{"frame":{},"frames":{}}}"#, reused + n + 1, page.frames);
            }
            let first = *first_done.get_or_insert_with(std::time::Instant::now);
            crate::progress::frames(n + 1, drawn, first.elapsed());
            Ok(())
        })
        // The engine counts the frames it draws, which are not the video's when some are reused.
        .map_err(|e| if reused > 0 { format!("{e} (counting only the {drawn} frames drawn again)") } else { e })?;
        render_secs = started.elapsed().as_secs_f64();
        if let Some(video) = video {
            video.finish()?;
        }
        known.unwrap_or(report)
    };
    if drawn == 0 && opts.progress {
        eprintln!(r#"{{"frame":{0},"frames":{0}}}"#, page.frames);
    }
    if let Some(kept) = &mut kept {
        kept.finish(gpu, page, opts.out, report.as_deref())?;
    }
    let clips = audio_clips(report.as_deref(), page.path, page.frames, page.fps)?;
    if !clips.is_empty() {
        crate::progress::stage(&format!("Mixing audio ({} clip{})", clips.len(), if clips.len() == 1 { "" } else { "s" }));
    }
    crate::audio::add_audio(opts.out, &clips)?;
    crate::progress::stage(&format!("Wrote {}", opts.out.display()));
    Ok(json!({
        "frames": page.frames,
        "frames_drawn": drawn,
        "frames_reused": reused,
        "width": scaling.width,
        "height": scaling.height,
        "scale": opts.scale,
        "fps": page.fps,
        "audio_clips": clips.len(),
        "mp4": opts.out,
        "encoder": encoder,
        "workers": workers,
        "workers_why": workers_why,
        "gpu": gpu,
        "gpu_why": gpu_why,
        "render_fps": if render_secs > 0.0 { (f64::from(drawn) / render_secs * 10.0).round() / 10.0 } else { 0.0 },
    }))
}

/// A project's pieces, and which of them earlier renders left (see `project::pieces`).
struct Kept<'a> {
    pieces: &'a Pieces,
    /// The hash of how the video is painted and encoded.
    how: u64,
    /// How the kept pieces were painted; `None` when there are none and it is still to choose.
    gpu: Option<bool>,
    /// Was the choice left to karka? Then the next render is painted the same way.
    auto: bool,
    /// The pieces to draw: their places in `pieces.list`.
    missing: Vec<usize>,
    /// The page's report, if an earlier render had the same.
    report: Option<Option<String>>,
    tmp: PathBuf,
}

impl<'a> Kept<'a> {
    fn find(pieces: &'a Pieces, opts: &Options, encoder: &str) -> Result<Self, String> {
        // karka itself (with the player inside it) and FFmpeg count too: another build may draw or
        // encode differently.
        let exe = std::env::current_exe().and_then(std::fs::metadata).ok().map(|m| (m.len(), m.modified().ok()));
        let ffmpeg = crate::encode::ffmpeg();
        let version = std::process::Command::new(&ffmpeg).arg("-version").output().map_err(|e| format!("cannot start ffmpeg ({e}); install it and put it on PATH"))?;
        let how = pieces::hash((exe, ffmpeg, version.stdout, encoder, format!("{:?}", opts.tuning), opts.scale.to_bits(), opts.small_paint));
        let mut kept = Kept { pieces, how, gpu: opts.gpu, auto: opts.gpu.is_none(), missing: (0..pieces.list.len()).collect(), report: None, tmp: pieces.dir.join(format!("tmp-{}", std::process::id())) };
        if pieces.fresh {
            return Ok(kept);
        }
        let last = std::fs::read_to_string(pieces.dir.join("paint")).ok().map(|p| p == "gpu");
        if let Some(gpu) = opts.gpu.or(last) {
            let missing: Vec<usize> = (0..pieces.list.len()).filter(|&i| !kept.file(i, gpu).is_file()).collect();
            if missing.len() < pieces.list.len() {
                (kept.gpu, kept.missing) = (Some(gpu), missing);
            }
        }
        kept.report = std::fs::read_to_string(kept.report_file()).ok().and_then(|r| serde_json::from_str(&r).ok());
        Ok(kept)
    }

    /// The frames to draw, one range for each piece.
    fn missing(&self) -> Vec<Range<u32>> {
        self.missing.iter().map(|&i| self.pieces.list[i].1.clone()).collect()
    }

    fn file(&self, i: usize, gpu: bool) -> PathBuf {
        self.pieces.dir.join(format!("{:016x}.mp4", pieces::hash((self.pieces.list[i].0, self.how, gpu))))
    }

    fn report_file(&self) -> PathBuf {
        self.pieces.dir.join(format!("{:016x}.json", pieces::hash((self.pieces.report, self.how))))
    }

    /// Keep the pieces just drawn, and join all of them into `out`.
    fn finish(&self, gpu: bool, page: &Page, out: &Path, report: Option<&str>) -> Result<(), String> {
        crate::files::create_dir(&self.tmp)?;
        let gpu = self.gpu.unwrap_or(gpu);
        let lengths: Vec<u32> = self.missing().iter().map(|r| r.end - r.start).collect();
        let list = self.tmp.join("join.txt");
        if !lengths.is_empty() && !crate::encode::cut_right(&self.tmp, &lengths, page.fps)? {
            // An encoder that cuts elsewhere: its pieces are still the whole video when all were
            // drawn, but none of them can be kept.
            if self.missing.len() < self.pieces.list.len() {
                return Err("the encoder did not cut the video where it was asked to; render again with --fresh".into());
            }
            let mut files: Vec<PathBuf> = crate::files::read_dir(&self.tmp)?.flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e == "mp4")).collect();
            files.sort();
            return crate::encode::join(&files, &list, out, page.frames);
        }
        for (k, &i) in self.missing.iter().enumerate() {
            crate::files::rename(&self.tmp.join(crate::encode::piece_name(k)), &self.file(i, gpu))?;
        }
        let files: Vec<PathBuf> = (0..self.pieces.list.len()).map(|i| self.file(i, gpu)).collect();
        crate::encode::join(&files, &list, out, page.frames)?;
        pieces::write_whole(&self.report_file(), json!(report).to_string().as_bytes())?;
        if self.auto {
            pieces::write_whole(&self.pieces.dir.join("paint"), if gpu { b"gpu" } else { b"cpu" })?;
        }
        pieces::tidy(&self.pieces.dir, &files);
        Ok(())
    }
}

impl Drop for Kept<'_> {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.tmp);
    }
}

/// `karka still`: frames of the page as PNGs. `out` gives each frame's file.
pub fn stills(page: &Page, frames: &[u32], out: &dyn Fn(u32) -> PathBuf, gpu: bool, scale: f64) -> Result<Vec<Value>, String> {
    if let Some(frame) = frames.iter().find(|f| **f >= page.frames) {
        return Err(format!("frame {frame} is past the last frame ({})", page.frames.saturating_sub(1)));
    }
    let scaling = Scaling::new(page.width, page.height, scale)?;
    let loaded = load(page, Some(&frames.iter().map(|f| *f..f + 1).collect::<Vec<_>>()))?;
    let job = crate::engine::Job { url: &loaded.url, width: page.width, height: page.height, frames: frames.len() as u32, workers: 1, gpu, scale: scaling.device, report: false };
    let mut done = 0;
    let rendered = crate::engine::render_kept(&job, |n, pixels| {
        let out = out(frames[n as usize]);
        create_parent(&out)?;
        if scaling.resizes(page.width, page.height) {
            let pixels = shrink(pixels, scaling.painted(page.width, page.height), (scaling.width, scaling.height));
            write_png(&out, scaling.width, scaling.height, &pixels)?;
        } else {
            write_png(&out, scaling.width, scaling.height, pixels)?;
        }
        done = n as usize + 1;
        Ok(())
    });
    // The engine counts the frames of this job; say which of the video's it was.
    rendered.map_err(|e| match (e.strip_prefix(&format!("frame {done}: ")), frames.get(done)) {
        (Some(e), Some(frame)) => format!("frame {frame}: {e}"),
        (None, Some(frame)) if done > 0 => format!("frame {frame}: {e}"),
        _ => e,
    })?;
    Ok(frames.iter().map(|f| json!({ "png": out(*f), "frame": f, "width": scaling.width, "height": scaling.height, "scale": scale })).collect())
}

/// What the page holds at each frame of `frames`, without painting it (see project/walk.js). `None`
/// when that fails: then those frames are drawn, which shows what is wrong.
pub fn walk(page: &Page, frames: &[Range<u32>]) -> Option<Walked> {
    let count: u32 = frames.iter().map(|r| r.end - r.start).sum();
    crate::progress::stage(&format!("Looking for what changed in {count} frames"));
    let loaded = load(page, None).ok()?;
    let ranges = json!(frames.iter().map(|r| [r.start, r.end]).collect::<Vec<_>>()).to_string();
    let script = include_str!("project/walk.js").replacen("= FRAMES", &format!("= {ranges}"), 1);
    let html = std::fs::read_to_string(&loaded.file).ok()? + "\n<script>" + &script + "</script>";
    crate::files::write(&loaded.file, html.as_bytes()).ok()?;
    let job = crate::engine::Job { url: &loaded.url, width: page.width, height: page.height, frames: 1, workers: 1, gpu: false, scale: 1.0, report: true };
    let found: Value = serde_json::from_str(&crate::engine::report(&job).ok()??).ok()?;
    let looks = found["looks"].as_array()?.iter().map(|l| l.as_str().map(str::to_string)).collect();
    Some(Walked { looks, report: found["report"].as_str().map(str::to_string) })
}

/// `karka map`: the page's report after it noted what each project clip (`spans`: its frames) shows.
pub fn map(page: &Page, spans: &Map<String, Value>) -> Result<Value, String> {
    let loaded = load(page, None)?;
    // Before the page's own scripts, which look for it.
    let html = std::fs::read_to_string(&loaded.file).map_err(|e| format!("cannot read {}: {e}", loaded.file.display()))?;
    let spans = json!(spans).to_string().replace('<', "\\u003c");
    crate::files::write(&loaded.file, html.replacen("<head>", &format!("<head><script>window.__karkaMap = {spans};</script>"), 1).as_bytes())?;
    // One frame, not used: the report comes before it.
    let job = crate::engine::Job { url: &loaded.url, width: page.width, height: page.height, frames: 1, workers: 1, gpu: false, scale: 1.0, report: true };
    let report = crate::engine::render(&job, |_, _| Ok(()))?.unwrap_or_default();
    let report: Value = serde_json::from_str(&report).map_err(|e| format!("the page's report is not JSON: {e}"))?;
    match report.get("error") {
        Some(error) => Err(format!("the page's report failed: {error}")),
        None => Ok(report),
    }
}

fn create_parent(out: &Path) -> Result<(), String> {
    // `parent()` is `None` only for "/" or "", which writing the file then rejects.
    let dir = out.parent().unwrap_or(out);
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))
}

/// The page with its config, written next to the original so its relative links (images, other
/// files) still work, and removed when dropped. It is loaded as a file, so it can load local files.
struct Loaded {
    file: PathBuf,
    url: String,
}

impl Drop for Loaded {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.file);
    }
}

/// With `draw`, the engine's frames 0, 1, 2... are the page's frames in those ranges, in order.
#[allow(clippy::single_range_in_vec_init)]
fn load(page: &Page, draw: Option<&[Range<u32>]>) -> Result<Loaded, String> {
    let html = std::fs::read_to_string(page.path).map_err(|e| format!("cannot read {}: {e}", page.path.display()))?;
    let mut html = with_config(&html, page)?;
    if let Some(draw) = draw.filter(|d| **d != [0..page.frames]) {
        html += &only(draw);
    }
    let name = page.path.file_name().unwrap_or_default().to_string_lossy();
    let file = page.path.with_file_name(format!(".karka-{}-{name}", std::process::id()));
    std::fs::write(&file, html).map_err(|e| format!("cannot write {}: {e}", file.display()))?;
    let url = crate::engine::file_url(&file);
    Ok(Loaded { file, url })
}

/// The page with `window.__karka` (props, frames, fps, size) set before its module scripts run.
/// It is appended: classic scripts run while the page parses, module scripts only after.
fn with_config(html: &str, page: &Page) -> Result<String, String> {
    let props: Value = serde_json::from_str(page.props).map_err(|e| format!("--props is not valid JSON: {e}"))?;
    if !props.is_object() {
        return Err("--props must be a JSON object".into());
    }
    let config = json!({ "props": props, "frames": page.frames, "fps": page.fps, "width": page.width, "height": page.height });
    // Escaping `<` keeps a "</script>" inside the props from ending the script.
    Ok(format!("{html}\n<script>window.__karka = {};</script>", config.to_string().replace('<', "\\u003c")))
}

/// A script that turns the frames the engine asks for into the frames of `draw`. The page defines
/// `__setFrame` later, in a module.
fn only(draw: &[Range<u32>]) -> String {
    let ranges = json!(draw.iter().map(|r| [r.start, r.end]).collect::<Vec<_>>());
    format!(r#"
<script>(() => {{
  const at = {ranges}.flatMap(([from, to]) => Array.from({{ length: to - from }}, (_, i) => from + i));
  let set = window.__setFrame;
  Object.defineProperty(window, "__setFrame", {{ get: () => set && ((n) => set(at[n])), set: (f) => (set = f) }});
}})();</script>"#)
}

/// The audio clips in the page's report (`{"audio": [{src, from, to, skip, volume}]}`, times in
/// frames, `to: null` meaning the end), in seconds and cut to the video. A relative `src` is a
/// file next to the page.
fn audio_clips(report: Option<&str>, page: &Path, frames: u32, fps: u32) -> Result<Vec<Clip>, String> {
    let Some(report) = report else { return Ok(Vec::new()) };
    let report: Value = serde_json::from_str(report).map_err(|e| format!("the page's report is not JSON: {e}"))?;
    if let Some(error) = report.get("error") {
        return Err(format!("the page's report failed: {error}"));
    }
    let fps = f64::from(fps);
    let end = f64::from(frames);
    let mut clips = Vec::new();
    for c in report["audio"].as_array().map_or(&[][..], Vec::as_slice) {
        let bad = || format!("bad audio clip in the page's report: {c}");
        let src = c["src"].as_str().ok_or_else(bad)?;
        let from = c["from"].as_f64().ok_or_else(bad)?;
        let to = if c["to"].is_null() { end } else { c["to"].as_f64().ok_or_else(bad)?.min(end) };
        let skip = c["skip"].as_f64().filter(|s| *s >= 0.0).ok_or_else(bad)?;
        let volume = c["volume"].as_f64().filter(|v| *v >= 0.0).ok_or_else(bad)?;
        if from < 0.0 {
            return Err(bad());
        }
        if to <= from {
            continue; // starts after the video ends, or plays for no time
        }
        let src = if src.contains("://") {
            src.to_string()
        } else {
            let path = page.parent().unwrap_or(Path::new("")).join(src);
            if !path.is_file() {
                return Err(format!("audio file not found: {}", path.display()));
            }
            path.to_string_lossy().into_owned()
        };
        clips.push(Clip { src, at: from / fps, skip: skip / fps, duration: (to - from) / fps, volume });
    }
    Ok(clips)
}

pub fn write_png(path: &Path, width: u32, height: u32, bgra: &[u8]) -> Result<(), String> {
    let rgba: Vec<u8> = bgra.as_chunks::<4>().0.iter().flat_map(|&[b, g, r, a]| [r, g, b, a]).collect();
    // Encode in memory, where only wrong sizes could fail, then write the file in one go.
    let mut bytes = Vec::new();
    let mut png = png::Encoder::new(&mut bytes, width, height);
    png.set_color(png::ColorType::Rgba);
    png.write_header()
        .and_then(|mut w| w.write_image_data(&rgba))
        .expect("a full-size RGBA frame encodes");
    std::fs::write(path, bytes).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

#[test]
fn reads_audio_clips_from_the_report() {
    let dir = std::env::temp_dir().join(format!("karka-audio-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("tick.wav"), b"").unwrap();
    let page = dir.join("index.html");
    let clips = |report: &str| audio_clips(Some(report), &page, 90, 30);
    let clip = |src: &str, at, skip, duration, volume| Clip { src: src.into(), at, skip, duration, volume };
    let tick = dir.join("tick.wav").to_string_lossy().into_owned();

    assert_eq!(audio_clips(None, &page, 90, 30), Ok(vec![]));
    assert_eq!(clips(r#"{"audio":[]}"#), Ok(vec![]));
    assert_eq!(
        clips(
            r#"{"audio":[
            {"src":"tick.wav","from":30,"to":45,"skip":15,"volume":0.5},
            {"src":"https://x/a.mp3","from":60,"to":null,"skip":0,"volume":1},
            {"src":"tick.wav","from":75,"to":200,"skip":0,"volume":1},
            {"src":"tick.wav","from":90,"to":null,"skip":0,"volume":1}]}"#
        ),
        Ok(vec![
            clip(&tick, 1.0, 0.5, 0.5, 0.5),
            clip("https://x/a.mp3", 2.0, 0.0, 1.0, 1.0),
            // Cut at the video's end; the clip that starts there is dropped.
            clip(&tick, 2.5, 0.0, 0.5, 1.0),
        ])
    );
    assert!(clips("nope").unwrap_err().contains("not JSON"));
    assert!(clips(r#"{"error":"boom"}"#).unwrap_err().contains("boom"));
    assert!(clips(r#"{"audio":[{"src":"missing.wav","from":0,"to":null,"skip":0,"volume":1}]}"#).unwrap_err().contains("not found"));
    for bad in [
        r#"{"src":1,"from":0,"to":null,"skip":0,"volume":1}"#,
        r#"{"src":"tick.wav","from":-1,"to":null,"skip":0,"volume":1}"#,
        r#"{"src":"tick.wav","from":0,"to":"x","skip":0,"volume":1}"#,
        r#"{"src":"tick.wav","from":0,"to":null,"skip":-1,"volume":1}"#,
        r#"{"src":"tick.wav","from":0,"to":null,"skip":0,"volume":-1}"#,
        r#"{"src":"tick.wav","to":null,"skip":0,"volume":1}"#,
    ] {
        assert!(clips(&format!(r#"{{"audio":[{bad}]}}"#)).unwrap_err().starts_with("bad audio clip"), "{bad}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn injects_props_as_config() {
    let page = |props| Page { path: Path::new("x.html"), frames: 90, props, width: 1920, height: 1080, fps: 25 };
    let html = with_config("<p>", &page(r#"{"code":"</script>"}"#)).unwrap();
    assert_eq!(
        html,
        r#"<p>
<script>window.__karka = {"props":{"code":"\u003c/script>"},"frames":90,"fps":25,"width":1920,"height":1080};</script>"#
    );
    assert!(with_config("", &page("{")).unwrap_err().contains("not valid JSON"));
    assert!(with_config("", &page("[1]")).unwrap_err().contains("JSON object"));
}

#[test]
fn scaling_paints_at_a_whole_factor_and_resizes_the_rest() {
    let s = |scale| Scaling::new(1080, 1920, scale).unwrap();
    assert_eq!(s(1.0), Scaling { device: 1.0, width: 1080, height: 1920 });
    assert_eq!(s(2.0), Scaling { device: 2.0, width: 2160, height: 3840 });
    // A half-size preview is painted at 1x and shrunk; 1.5x is painted at 2x and shrunk.
    assert_eq!(s(0.5), Scaling { device: 1.0, width: 540, height: 960 });
    assert_eq!(s(1.5), Scaling { device: 2.0, width: 1620, height: 2880 });
    assert!(!s(2.0).resizes(1080, 1920) && s(0.5).resizes(1080, 1920) && s(1.5).resizes(1080, 1920));
    assert_eq!(s(2.0).painted(1080, 1920), (2160, 3840));
    assert!(Scaling::new(1080, 1920, 0.0).unwrap_err().contains("from 0.1 to 4"));
    assert!(Scaling::new(1080, 1920, 4.5).is_err());
    assert!(Scaling::new(1080, 1920, f64::NAN).is_err());
}

#[test]
fn small_paint_paints_at_the_small_size() {
    // 480p from 1080p: painted at 852x480 itself, nothing to resize.
    let s = Scaling::small(1920, 1080, 0.4444).unwrap();
    assert_eq!((s.width, s.height), (852, 480));
    assert_eq!(s.painted(1920, 1080), (852, 480));
    assert!(!s.resizes(1920, 1080));
    // 1x and up are exactly as without it.
    assert_eq!(Scaling::small(1920, 1080, 1.0).unwrap(), Scaling::new(1920, 1080, 1.0).unwrap());
    assert_eq!(Scaling::small(1920, 1080, 2.0).unwrap(), Scaling::new(1920, 1080, 2.0).unwrap());
    assert!(Scaling::small(1920, 1080, 0.2).unwrap_err().contains("--small-paint"));
}

#[test]
fn shrinking_averages_the_pixels_each_new_pixel_covers() {
    // 4x2: black, white, black, white on both rows. Half the width: every pixel is grey.
    let px = |v: u8| [v, v, v, 255];
    let src: Vec<u8> = (0..2).flat_map(|_| [0u8, 255, 0, 255].into_iter().flat_map(px)).collect();
    let half = shrink(&src, (4, 2), (2, 1));
    assert_eq!(half, [128, 128, 128, 255, 128, 128, 128, 255]);
    // Same size in, same pixels out.
    assert_eq!(shrink(&src, (4, 2), (4, 2)), src);
    // A third of the size: each new pixel averages 1.5 old ones, weighted by how much it covers.
    let line: Vec<u8> = [0u8, 0, 90, 90, 180, 180].into_iter().flat_map(px).collect();
    let thirds = shrink(&line, (6, 1), (4, 1));
    assert_eq!(thirds.chunks(4).map(|p| p[0]).collect::<Vec<_>>(), [0, 60, 120, 180]);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An encoder that cuts elsewhere: a whole render still gives the video and keeps nothing, and
    /// a partial one fails rather than show wrong frames.
    #[test]
    fn pieces_cut_in_the_wrong_place_are_never_reused() {
        let dir = std::env::temp_dir().join(format!("karka-render-test-{}", std::process::id()));
        let tmp = dir.join("tmp");
        std::fs::create_dir_all(&tmp).unwrap();
        let encoder = crate::encode::default_h264_encoder();
        let mut video = crate::encode::Encoder::spawn_pieces(&tmp, &[12, 28], 128, 128, 30, encoder, None, &Default::default()).unwrap();
        for _ in 0..40 {
            video.write_frame(&[99; 128 * 128 * 4]).unwrap();
        }
        video.finish().unwrap();

        let pieces = Pieces { dir: dir.clone(), list: vec![(1, 0..20), (2, 20..40)], report: 0, page_report: None, fresh: false };
        let page = Page { path: &dir, frames: 40, props: "{}", width: 128, height: 128, fps: 30 };
        let out = dir.join("out.mp4");
        let mut kept = Kept { pieces: &pieces, how: 0, gpu: None, auto: true, missing: vec![1], report: None, tmp: tmp.clone() };
        assert!(kept.finish(true, &page, &out, None).unwrap_err().contains("--fresh"));
        assert!(!out.exists());
        kept.missing = vec![0, 1];
        kept.finish(true, &page, &out, None).unwrap();
        assert!(out.exists() && (0..2).all(|i| !kept.file(i, true).exists()));
        drop(kept);
        assert!(!tmp.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
