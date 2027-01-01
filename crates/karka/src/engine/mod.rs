//! Render a web page frame by frame in offscreen CEF (Chromium) and hand back raw BGRA pixels.
//!
//! - `browser`: one offscreen browser in this process, stepped frame by frame.
//! - `page`: the data URL loaded and the hidden marker row that says which frame a paint shows.
//! - `worker`: parallel rendering with worker processes, one browser each.
//! - `kept`: a browser kept open between commands, for stills.
//! - `probe`: how many workers this machine can run.

mod browser;
#[cfg(unix)]
mod kept;
mod page;
pub mod probe;
mod worker;

pub use page::{data_url, file_url};

/// The marker row holds 24 bits of frame number (see `page`): 6 days at 30 fps.
const MAX_FRAMES: u32 = 1 << page::MARKER_BITS;
/// The most pixels per CSS pixel: 4 turns 1080x1920 into 4320x7680 (130 MB a frame).
pub const MAX_SCALE: u32 = 4;
/// The marker row is 26 cells of 4 px.
const MIN_WIDTH: u32 = page::MARKER_WIDTH as u32;
/// The smallest scale painted small (see `Geometry`): below it the marker's cells (one CSS px
/// widened to cover at least one device px) would not fit in a narrow video.
pub const MIN_SMALL_SCALE: f64 = 0.25;

/// The size of a scale below 1 painted small: each side scaled, rounded, and then down to an even
/// number of px if odd (yuv420p video needs even sizes): 0.4444 of 1920x1080 is 852x480.
pub fn small_size(width: u32, height: u32, scale: f64) -> (u32, u32) {
    let even = |n: u32| (((f64::from(n) * scale).round() as u32) & !1).max(2);
    (even(width), even(height))
}

/// Where the pixels of a paint are. At a whole scale (1 to `MAX_SCALE`) the view is `scale` px
/// per CSS px and the marker row is 1 CSS px tall with 4 CSS px cells, as it always was. Below 1
/// ("painted small", for fast previews) the view is the small video size and the page is zoomed
/// down to fill it, so Chromium paints only those pixels; the marker row and its cells are made
/// taller and wider in CSS px so each still covers whole device px and reads back exactly.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Geometry {
    /// Browser zoom: device px per CSS px.
    pub zoom: f64,
    /// The video's pixels (the marker row below them is cropped off).
    pub width: usize,
    pub height: usize,
    /// The view's height: the video plus the marker row.
    pub view_height: usize,
    /// The marker row: its top and height, and each cell's width, in CSS px.
    pub top_css: f64,
    pub row_css: u32,
    pub cell_css: u32,
    /// The device px row the marker is read from, and each cell's width in device px.
    pub sample_y: usize,
    pub cell_px: f64,
}

impl Geometry {
    pub(crate) fn new(width: u32, height: u32, scale: f64) -> Geometry {
        let cell = page::MARKER_CELL as u32;
        if scale >= 1.0 {
            let s = scale as usize;
            let (w, h) = (width as usize, height as usize);
            return Geometry { zoom: scale, width: w * s, height: h * s, view_height: (h + 1) * s, top_css: f64::from(height), row_css: 1, cell_css: cell, sample_y: h * s + s / 2, cell_px: (cell as usize * s) as f64 };
        }
        let (w, h) = small_size(width, height, scale);
        // The larger of the two ratios: the page fills the view, and the rounding down cuts off
        // at most a px or two of its right or bottom edge rather than showing past it.
        let zoom = (f64::from(w) / f64::from(width)).max(f64::from(h) / f64::from(height));
        let widen = (1.0 / zoom).ceil() as u32;
        let row_css = (3.0 / zoom).ceil() as u32;
        let row_px = (f64::from(row_css) * zoom).ceil() as usize;
        Geometry {
            zoom,
            width: w as usize,
            height: h as usize,
            view_height: h as usize + row_px,
            // The row starts exactly at the video's bottom edge in device px.
            top_css: f64::from(h) / zoom,
            row_css,
            cell_css: cell * widen,
            // At least 3 device px tall: the middle one is fully inside the row.
            sample_y: h as usize + 1,
            cell_px: f64::from(cell * widen) * zoom,
        }
    }
}

/// What to render.
#[derive(Clone, Copy)]
pub struct Job<'a> {
    /// The page's URL (see `data_url` and `file_url`). The page must define
    /// `window.__setFrame(n)`, which draws frame `n` (the same `n` always gives the same picture),
    /// either right away or by returning a promise.
    pub url: &'a str,
    /// The page's size in CSS px.
    pub width: u32,
    pub height: u32,
    pub frames: u32,
    /// Processes rendering in parallel, each with its own browser.
    pub workers: u32,
    /// GPU raster and compositing. `false` uses Chromium's CPU (software) compositing.
    pub gpu: bool,
    /// Device scale factor: pixels painted per CSS pixel. The page still lays out at `width` x
    /// `height`, but frames come back `scale` times as wide and tall (1 to `MAX_SCALE`), sharp
    /// rather than stretched: a 1080x1920 video with scale 2 is a 2160x3840 picture.
    /// A whole number, or (painted small, see `Geometry`) from `MIN_SMALL_SCALE` to below 1.
    pub scale: f64,
    /// Ask the page for its report (its audio clips) before frame 0. That makes the page show
    /// every frame once, so a still, which has no use for audio, leaves it out.
    pub report: bool,
}

/// Run this first in `main`, before parsing arguments. CEF relaunches the executable for its
/// GPU, renderer and utility processes, and `render` relaunches it as render workers; for those
/// it returns `Some(exit_code)` and the caller must exit with it.
pub fn run_subprocess() -> Option<i32> {
    // CEF's own processes carry --type=... (and inherit KARKA_WORKER, so check --type first).
    if !std::env::args().any(|a| a.starts_with("--type=")) {
        let role = std::env::var(worker::WORKER_ENV).ok()?;
        #[cfg(unix)]
        if let Some(gpu) = kept::role(&role) {
            return Some(kept::serve(gpu));
        }
        let _ = role;
        return Some(worker::run_worker());
    }
    browser::run_cef_subprocess()
}

/// Render frames `0..job.frames` and call `on_frame(n, bgra_pixels)` for each, in order.
///
/// Returns the page's report: if the page defines `window.__karkaReport()`, the engine calls it
/// once after load, before frame 0, and returns the string it gives (@karkataka/runtime lists
/// its audio clips there).
pub fn render<F>(job: &Job, on_frame: F) -> Result<Option<String>, String>
where
    F: FnMut(u32, &[u8]) -> Result<(), String> + Send,
{
    check(job)?;
    match job.workers.clamp(1, job.frames.max(1)) {
        1 => browser::render_in_process(job, 0, 1, on_frame),
        workers => worker::render_parallel(job, workers, on_frame),
    }
}

/// The report of `job`'s page alone. In a process of its own, because Chromium can start only once in
/// each and a render usually follows.
pub fn report(job: &Job) -> Result<Option<String>, String> {
    check(job)?;
    worker::render_parallel(&Job { frames: 1, workers: 1, report: true, ..*job }, 1, |_, _| Ok(()))
}

/// Frames each paint mode renders in the trial before timing starts, then frames timed.
const TRIAL_WARMUP: u32 = 10;
const TRIAL_FRAMES: u32 = 30;
/// Shorter videos skip the trial and paint on the GPU: two extra Chromium starts cost more than
/// the faster mode could save.
// shortcut: calibrated on one 8 GB M1, where the trial costs ~3 s; re-measure on other machines.
const MIN_TRIAL_VIDEO: u32 = 600;

/// Paint on the GPU or the CPU, whichever renders `job` faster, and say why. Neither wins
/// everywhere: the GPU is faster for 3D transforms and filters, the CPU for most other scenes.
pub fn choose_gpu(job: &Job) -> Result<(bool, String), String> {
    check(job)?;
    if job.frames < MIN_TRIAL_VIDEO {
        return Ok((true, format!("auto: under {MIN_TRIAL_VIDEO} frames, so no trial; GPU")));
    }
    let gpu = worker::trial_fps(&Job { gpu: true, ..*job }, TRIAL_WARMUP, TRIAL_FRAMES)?;
    let cpu = worker::trial_fps(&Job { gpu: false, ..*job }, TRIAL_WARMUP, TRIAL_FRAMES)?;
    Ok(faster(gpu, cpu))
}

fn faster(gpu_fps: f64, cpu_fps: f64) -> (bool, String) {
    let gpu = gpu_fps >= cpu_fps;
    (gpu, format!("auto: trial of {TRIAL_FRAMES} frames: GPU {gpu_fps:.0} fps, CPU {cpu_fps:.0} fps; {}", if gpu { "GPU" } else { "CPU" }))
}

#[test]
fn the_faster_paint_mode_wins() {
    assert!(faster(64.0, 47.0).0);
    let (gpu, why) = faster(22.0, 39.0);
    assert!(!gpu && why.ends_with("GPU 22 fps, CPU 39 fps; CPU"), "{why}");
    let short = Job { url: "", width: 1920, height: 1080, frames: MIN_TRIAL_VIDEO - 1, workers: 1, gpu: false, scale: 1.0, report: false };
    assert!(choose_gpu(&short).unwrap().0, "short videos skip the trial and use the GPU");
}

/// Render only frame `n` of `job`, in this process, and return its BGRA pixels.
pub fn render_frame(job: &Job, n: u32) -> Result<Vec<u8>, String> {
    check(job)?;
    if n >= job.frames {
        return Err(format!("frame {n} is past the last frame ({})", job.frames.saturating_sub(1)));
    }
    let mut pixels = Vec::new();
    // Frames n..n+1 only: the page draws any frame on its own.
    browser::render_in_process(&Job { frames: n + 1, report: false, ..*job }, n, 1, |_, bgra| {
        pixels = bgra.to_vec();
        Ok(())
    })?;
    Ok(pixels)
}

/// Render `job` for a few pictures: like `render` with one worker, but in a browser that stays open
/// for the next call, also one from another process (see `kept`). `on_frame` may be called again
/// from frame 0, when that browser goes away halfway.
pub fn render_kept(job: &Job, mut on_frame: impl FnMut(u32, &[u8]) -> Result<(), String>) -> Result<(), String> {
    check(job)?;
    #[cfg(unix)]
    if let Some(result) = kept::render(job, &mut on_frame) {
        return result;
    }
    worker::render_apart(job, on_frame)
}

/// Close the browsers kept open for stills, if any: a render wants the memory.
pub fn close_kept() {
    #[cfg(unix)]
    kept::close();
}

/// Sizes and lengths the engine can render.
fn check(job: &Job) -> Result<(), String> {
    if job.width < MIN_WIDTH || job.height == 0 {
        return Err(format!("the video must be at least {MIN_WIDTH} px wide and 1 px tall (got {}x{})", job.width, job.height));
    }
    let whole = job.scale.fract() == 0.0 && (1.0..=f64::from(MAX_SCALE)).contains(&job.scale);
    let small = (MIN_SMALL_SCALE..1.0).contains(&job.scale);
    if !(whole || small) {
        return Err(format!("the scale must be from 1 to {MAX_SCALE} (whole), or from {MIN_SMALL_SCALE} to below 1 (got {})", job.scale));
    }
    if job.frames > MAX_FRAMES {
        return Err(format!("at most {MAX_FRAMES} frames per render (got {})", job.frames));
    }
    Ok(())
}

#[test]
fn rejects_sizes_and_lengths_it_cannot_render() {
    let job = Job { url: "", width: 1920, height: 1080, frames: 10, workers: 1, gpu: true, scale: 1.0, report: true };
    assert!(check(&job).is_ok());
    assert!(check(&Job { scale: 0.0, ..job }).unwrap_err().contains("from 1 to 4"));
    assert!(check(&Job { scale: 5.0, ..job }).is_err());
    assert!(check(&Job { scale: 1.5, ..job }).is_err());
    assert!(check(&Job { scale: 0.2, ..job }).is_err());
    assert!(check(&Job { scale: 0.4444, ..job }).is_ok());
    assert!(check(&Job { width: 103, ..job }).unwrap_err().contains("104 px"));
    assert!(check(&Job { height: 0, ..job }).is_err());
    assert!(check(&Job { frames: MAX_FRAMES + 1, ..job }).unwrap_err().contains("16777216"));
    assert!(render_frame(&Job { width: 10, ..job }, 0).is_err());
    assert!(render_frame(&job, 10).unwrap_err().contains("past the last frame (9)"));
}

#[test]
fn geometry_at_whole_scales_is_what_it_always_was() {
    let g = Geometry::new(1080, 1920, 2.0);
    assert_eq!((g.width, g.height, g.view_height, g.sample_y, g.row_css, g.cell_css), (2160, 3840, 3842, 3841, 1, 4));
    assert_eq!((g.top_css, g.cell_px, g.zoom), (1920.0, 8.0, 2.0));
    let g = Geometry::new(1920, 1080, 1.0);
    assert_eq!((g.width, g.height, g.view_height, g.sample_y), (1920, 1080, 1081, 1080));
}

#[test]
fn geometry_painted_small() {
    // 480p from 1080p: 852x480 (853.3 rounded down to even), zoomed by 480 / 1080.
    let g = Geometry::new(1920, 1080, 0.4444);
    assert_eq!((g.width, g.height), (852, 480));
    assert!((g.zoom - 480.0 / 1080.0).abs() < 1e-9);
    assert!((g.top_css * g.zoom - 480.0).abs() < 1e-9, "the marker row starts at the video's bottom edge");
    assert!(g.view_height >= g.height + 3 && g.sample_y == g.height + 1);
    assert!(g.cell_px >= 2.0, "a cell covers whole device px around its middle");
    assert!(26.0 * f64::from(g.cell_css) <= 1920.0 && (26.0 * g.cell_px) as usize <= g.width);
    // A phone video at a quarter: 270x480, and the marker still fits its width.
    let g = Geometry::new(1080, 1920, 0.25);
    assert_eq!((g.width, g.height), (270, 480));
    assert!(26.0 * f64::from(g.cell_css) <= 1080.0);
    assert_eq!(small_size(1920, 1080, 0.5), (960, 540));
}
