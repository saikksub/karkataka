//! Rendering a page: to MP4 (with the audio clips it reports) or one frame to PNG, with props,
//! size and frame rate. Projects are rendered by building their page (`project::page`) first.

use crate::audio::Clip;
use serde_json::{Value, json};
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
    pub workers: u32,
    pub workers_why: String,
    /// GPU or CPU painting; `None` runs a short trial of both and takes the faster.
    pub gpu: Option<bool>,
    /// The video's size as a multiple of the page's (see `Scaling`).
    pub scale: f64,
    /// Below 1, paint at the small size itself rather than at 1x and shrink (see `Scaling::small`).
    pub small_paint: bool,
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

pub fn run(opts: Options) -> Result<Value, String> {
    let page = &opts.page;
    // yuv420p video, which every player supports, needs even sizes.
    if page.width % 2 == 1 || page.height % 2 == 1 {
        return Err(format!("video width and height must be even (got {}x{})", page.width, page.height));
    }
    let scaling = if opts.small_paint { Scaling::small(page.width, page.height, opts.scale)? } else { Scaling::new(page.width, page.height, opts.scale)? };
    if scaling.width % 2 == 1 || scaling.height % 2 == 1 {
        return Err(format!("video width and height must be even (--scale {} makes it {}x{})", opts.scale, scaling.width, scaling.height));
    }
    let loaded = load(page)?;
    let job = crate::engine::Job { url: &loaded.url, width: page.width, height: page.height, frames: page.frames, workers: opts.workers, gpu: opts.gpu.unwrap_or(true), scale: scaling.device, report: true };
    let (gpu, gpu_why) = match opts.gpu {
        Some(gpu) => (gpu, if gpu { "--gpu" } else { "--software" }.to_string()),
        None => {
            crate::progress::stage("Timing GPU and CPU painting on a few frames");
            crate::engine::choose_gpu(&job)?
        }
    };
    let job = crate::engine::Job { gpu, ..job };
    crate::progress::stage(&format!("Painting on the {} ({gpu_why})", if gpu { "GPU" } else { "CPU" }));
    create_parent(opts.out)?;
    let encoder = opts.encoder.unwrap_or(crate::encode::default_h264_encoder());
    let (painted_w, painted_h) = scaling.painted(page.width, page.height);
    let resize = scaling.resizes(page.width, page.height).then_some((scaling.width, scaling.height));
    let mut video = crate::encode::Encoder::spawn(opts.out, painted_w, painted_h, page.fps, encoder, resize, &opts.tuning)?;
    crate::progress::stage(&format!("Starting Chromium and loading the page ({}x{}, {} frames, {} worker{})", scaling.width, scaling.height, page.frames, opts.workers, if opts.workers == 1 { "" } else { "s" }));
    let started = std::time::Instant::now();
    let mut first_done = None;
    let report = crate::engine::render(&job, |n, bgra| {
        video.write_frame(bgra)?;
        if opts.progress {
            eprintln!(r#"{{"frame":{},"frames":{}}}"#, n + 1, page.frames);
        }
        let first = *first_done.get_or_insert_with(std::time::Instant::now);
        crate::progress::frames(n + 1, page.frames, first.elapsed());
        Ok(())
    })?;
    let render_secs = started.elapsed().as_secs_f64();
    video.finish()?;
    let clips = audio_clips(report.as_deref(), page.path, page.frames, page.fps)?;
    if !clips.is_empty() {
        crate::progress::stage(&format!("Mixing audio ({} clip{})", clips.len(), if clips.len() == 1 { "" } else { "s" }));
    }
    crate::audio::add_audio(opts.out, &clips)?;
    crate::progress::stage(&format!("Wrote {}", opts.out.display()));
    Ok(json!({
        "frames": page.frames,
        "width": scaling.width,
        "height": scaling.height,
        "scale": opts.scale,
        "fps": page.fps,
        "audio_clips": clips.len(),
        "mp4": opts.out,
        "encoder": encoder,
        "workers": opts.workers,
        "workers_why": opts.workers_why,
        "gpu": gpu,
        "gpu_why": gpu_why,
        "render_fps": (page.frames as f64 / render_secs * 10.0).round() / 10.0,
    }))
}

/// `karka still`: frame `frame` of the page as a PNG.
pub fn still(page: &Page, frame: u32, out: &Path, gpu: bool, scale: f64) -> Result<Value, String> {
    let scaling = Scaling::new(page.width, page.height, scale)?;
    let loaded = load(page)?;
    let job = crate::engine::Job { url: &loaded.url, width: page.width, height: page.height, frames: page.frames, workers: 1, gpu, scale: scaling.device, report: false };
    let mut pixels = crate::engine::render_frame(&job, frame)?;
    if scaling.resizes(page.width, page.height) {
        pixels = shrink(&pixels, scaling.painted(page.width, page.height), (scaling.width, scaling.height));
    }
    create_parent(out)?;
    write_png(out, scaling.width, scaling.height, &pixels)?;
    Ok(json!({ "png": out, "frame": frame, "width": scaling.width, "height": scaling.height, "scale": scale }))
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

fn load(page: &Page) -> Result<Loaded, String> {
    let html = std::fs::read_to_string(page.path).map_err(|e| format!("cannot read {}: {e}", page.path.display()))?;
    let html = with_config(&html, page)?;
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
