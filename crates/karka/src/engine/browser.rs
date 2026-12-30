//! One offscreen CEF browser in this process, stepped frame by frame.
//!
//! The frame loop is driven by CEF callbacks inside `run_message_loop`, on the main thread; polling with
//! `do_message_loop_work` instead costs ~15 ms per wait on macOS. Every frame is: run
//! `__karkaFrame(n)` in the page, send begin frames until a paint's marker row shows `n`
//! (see `page`), hand the pixels on, start the next frame.

use super::{Job, page};
use cef::{args::Args, *};
use std::cell::RefCell;
use std::os::raw::c_int;
use std::rc::Rc;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Fail when no frame completes for this long (page never draws it, or Chromium never paints).
const STALL_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the page may take to make its report before frame 0. It shows every frame once to list
/// its audio, so the time grows with the length of the video and the weight of the scene: a
/// 10 minute video of a light scene takes about 10 seconds. `KARKA_REPORT_TIMEOUT_SECS` changes it.
const REPORT_TIMEOUT: Duration = Duration::from_secs(600);

fn report_timeout() -> Duration {
    std::env::var("KARKA_REPORT_TIMEOUT_SECS").ok().and_then(|s| s.parse().ok()).map_or(REPORT_TIMEOUT, Duration::from_secs)
}
/// If a begin frame brings no paint at all, send another after this long. Only affects speed,
/// never which frame is accepted: that is decided by the marker.
const RETRY_AFTER_MS: i64 = 100;
/// A page says when a frame is ready (`page::READY_PREFIX`) and the engine paints then. If it has
/// not said so after this long, paint anyway: a page may wait for requestAnimationFrame, which
/// only runs when a frame is drawn.
const READY_FALLBACK_MS: i64 = 30;
/// Pause before redrawing after a paint that showed an older frame. Redrawing at once starves
/// the page, which then never applies the frame.
const REDRAW_AFTER_MS: i64 = 2;

/// Run a CEF subprocess (GPU, renderer, utility). `None` when this is not one.
pub(crate) fn run_cef_subprocess() -> Option<i32> {
    let _ = api_hash(sys::CEF_API_VERSION_LAST, 0);
    let args = Args::new();
    let code = execute_process(Some(args.as_main_args()), Some(&mut KarkaApp::new(true)), std::ptr::null_mut());
    (code >= 0).then_some(code)
}

/// Render frames `first, first+step, ...` below `job.frames` with one browser in this process.
/// Returns the page's report, if it made one (see `page::REPORT_SCRIPT`).
pub(crate) fn render_in_process<F>(job: &Job, first: u32, step: u32, on_frame: F) -> Result<Option<String>, String>
where
    F: FnMut(u32, &[u8]) -> Result<(), String> + Send,
{
    with_chromium(job.gpu, || render_page(job, first, step, on_frame))?
}

/// Run `work` with Chromium started. A process can start it, and run its message loop, only once:
/// the loop runs here while `work`, on a thread of its own, calls `render_page` any number of times.
pub(crate) fn with_chromium<T: Send>(gpu: bool, work: impl FnOnce() -> T + Send) -> Result<T, String> {
    #[cfg(target_os = "macos")]
    let _loader = {
        // The framework sits in the .app bundle, next to the executable (see `bundle-karka`).
        // Resolved, so a symlink on PATH (`karka install`) still finds the bundle.
        let exe = std::env::current_exe().and_then(std::fs::canonicalize).ok().ok_or("cannot find the karka executable")?;
        // The cef crate's loader panics when the framework is missing, so look for it first.
        let framework = exe.with_file_name("../Frameworks/Chromium Embedded Framework.framework/Chromium Embedded Framework");
        ensure(framework.exists(), "cannot find the CEF framework; run karka from its .app bundle")?;
        let loader = library_loader::LibraryLoader::new(&exe, false);
        ensure(loader.load(), "cannot load the CEF framework; rebuild the app with bundle-karka")?;
        loader
    };
    let _ = api_hash(sys::CEF_API_VERSION_LAST, 0);

    // CEF allows one process per profile folder, so each process gets its own temporary one.
    // It must be absolute: CEF ignores a relative one and falls back to a profile all processes share.
    let profile = std::env::temp_dir().join(format!("karka-cef-{}", std::process::id()));
    let profile = std::path::absolute(&profile).unwrap_or(profile);
    let args = Args::new();
    let settings = Settings {
        windowless_rendering_enabled: 1,
        no_sandbox: 1,
        log_severity: LogSeverity::ERROR,
        root_cache_path: profile.to_string_lossy().as_ref().into(),
        ..Default::default()
    };
    let mut app = KarkaApp::new(gpu);
    let started = initialize(Some(args.as_main_args()), Some(&settings), Some(&mut app), std::ptr::null_mut());
    ensure(started == 1, "CEF failed to initialize")?;
    // Also when `work` panics; the scope then passes the panic on to our caller.
    struct Quit;
    impl Drop for Quit {
        fn drop(&mut self) {
            on_ui(quit_message_loop);
        }
    }
    let result = std::thread::scope(|scope| {
        let working = scope.spawn(|| {
            let _quit = Quit;
            work()
        });
        run_message_loop();
        working.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    });
    shutdown();
    let _ = std::fs::remove_dir_all(&profile);
    Ok(result)
}

/// `render_in_process` once Chromium runs (see `with_chromium`): a new browser for this page.
pub(crate) fn render_page<F>(job: &Job, first: u32, step: u32, mut on_frame: F) -> Result<Option<String>, String>
where
    F: FnMut(u32, &[u8]) -> Result<(), String>,
{
    // A few frames of buffer, so a slow consumer pauses rendering instead of filling memory.
    let (tx, rx) = sync_channel::<Frame>(4);
    let (done, closed) = sync_channel(1);
    let state = State {
        frames: job.frames,
        step,
        n: first,
        started: false,
        begin_frames: 0,
        painted_at: 0,
        redraw_pending: false,
        last_progress: Instant::now(),
        drawn_for: None,
        geometry: super::Geometry::new(job.width, job.height, job.scale),
        report_wanted: job.report,
        reporting: false,
        tx: Some(tx),
        done,
        error: None,
        report: None,
    };
    let url = job.url.to_string();
    on_ui(move || open(&url, state));
    // Taking `rx` along: when `on_frame` fails, the browser finds nobody listening and closes.
    let consumed = rx.into_iter().try_for_each(|(n, pixels)| on_frame(n, &pixels));
    let rendered = closed.recv().unwrap_or_else(|_| Err("Chromium stopped".into()));
    // A consumer error explains why rendering stopped, so report it first.
    consumed.and(rendered)
}

/// Run `work` on Chromium's UI thread, the one in `run_message_loop`.
fn on_ui(work: impl FnOnce() + Send + 'static) {
    let mut task = KarkaCall::new(Arc::new(Mutex::new(Some(Box::new(work)))));
    post_task(ThreadId::UI, Some(&mut task));
}

type Call = Arc<Mutex<Option<Box<dyn FnOnce() + Send>>>>;

wrap_task! {
    struct KarkaCall {
        work: Call,
    }

    impl Task {
        fn execute(&self) {
            let work = self.work.lock().ok().and_then(|mut work| work.take());
            if let Some(work) = work {
                work();
            }
        }
    }
}

type Frame = (u32, Vec<u8>);

/// `Err(error)` unless `ok`.
fn ensure(ok: bool, error: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(error.into()) }
}

struct State {
    frames: u32,
    step: u32,
    /// Frame currently being produced.
    n: u32,
    started: bool,
    /// Begin frames sent; also lets a retry timer tell whether its begin frame is still the latest.
    begin_frames: u64,
    /// `begin_frames` at the most recent paint.
    painted_at: u64,
    /// A redraw after a stale paint is already posted. CPU painting can paint several times per
    /// begin frame; without this each stale paint posts its own redraw and they multiply.
    redraw_pending: bool,
    last_progress: Instant,
    /// The frame whose first paint has been asked for (see `set_frame`).
    drawn_for: Option<u32>,
    /// Where the video and the marker row are in a paint.
    geometry: super::Geometry,
    /// Ask the page for its report once it has loaded (see `page::REPORT_SCRIPT`).
    report_wanted: bool,
    /// The page is making its report: it can take longer than a frame.
    reporting: bool,
    tx: Option<SyncSender<Frame>>,
    /// Gets the outcome when the browser has closed.
    done: SyncSender<Result<Option<String>, String>>,
    error: Option<String>,
    report: Option<String>,
}

type Shared = Rc<RefCell<State>>;

/// Open a browser on `url`; it closes itself after the last frame or an error.
fn open(url: &str, state: State) {
    let g = state.geometry;
    let state: Shared = Rc::new(RefCell::new(state));
    let window_info = WindowInfo {
        windowless_rendering_enabled: 1,
        external_begin_frame_enabled: 1,
        ..Default::default()
    };
    let browser_settings = BrowserSettings { windowless_frame_rate: 60, ..Default::default() };
    let mut client = KarkaClient::new(
        // The view has `zoom` px per CSS px of the page, which is zoomed to fill it, and extra rows
        // below the video for the frame marker (see `Geometry`).
        KarkaRender::new(state.clone(), g.width as c_int, g.view_height as c_int),
        KarkaLoad::new(state.clone(), g),
        KarkaLifeSpan::new(state.clone()),
        KarkaDisplay::new(state.clone()),
    );
    // A profile of its own, in memory: nothing cached from an earlier page of this process.
    let mut profile = request_context_create_context(Some(&RequestContextSettings::default()), None);
    let browser = browser_host_create_browser_sync(
        Some(&window_info),
        Some(&mut client),
        Some(&url.into()),
        Some(&browser_settings),
        None,
        profile.as_mut(),
    );
    match browser {
        Some(browser) => watchdog(state, browser),
        None => {
            state.borrow_mut().error = Some("CEF could not create the browser".into());
            finish(&state);
        }
    }
}

/// The browser has closed: end the frames and say how it went.
fn finish(state: &Shared) {
    let mut state = state.borrow_mut();
    state.tx = None; // ends the consumer
    if std::env::var_os("KARKA_DEBUG").is_some() {
        eprintln!("debug: {} begin frames, stopped at frame {}", state.begin_frames, state.n);
    }
    let outcome = match state.error.take() {
        Some(error) => Err(error),
        None if state.n < state.frames => Err(format!("stopped at frame {} of {}", state.n, state.frames)),
        None => Ok(state.report.take()),
    };
    let _ = state.done.send(outcome);
}

fn run_script(browser: &Browser, script: &str) {
    if let Some(frame) = browser.main_frame() {
        frame.execute_java_script(Some(&script.into()), None, 0);
    }
}

/// Start frame `n`: apply it in the page, then draw until a paint's marker shows it. The first
/// paint waits for the page to say the frame is ready (`page_ready`), or `READY_FALLBACK_MS`.
fn set_frame(state: &Shared, browser: &Browser, n: u32) {
    state.borrow_mut().drawn_for = None;
    run_script(browser, &page::frame_script(n));
    let mut task = KarkaFirstDraw::new(state.clone(), browser.clone(), n);
    post_delayed_task(ThreadId::UI, Some(&mut task), READY_FALLBACK_MS);
}

/// The first paint of frame `n`, once (the page's ready message or the fallback, whichever is first).
fn first_draw(state: &Shared, browser: &Browser, n: u32) {
    let go = {
        let mut s = state.borrow_mut();
        let go = s.n == n && s.drawn_for != Some(n) && s.n < s.frames && s.error.is_none();
        if go {
            s.drawn_for = Some(n);
        }
        go
    };
    if go {
        begin_frame(state, browser);
    }
}

/// Record `error` (the first one wins) and close the browser, which ends the message loop.
fn fail(state: &Shared, browser: &Browser, error: String) {
    state.borrow_mut().error.get_or_insert(error);
    close(browser);
}

fn close(browser: &Browser) {
    if let Some(host) = browser.host() {
        host.close_browser(1);
    }
}

/// Send one begin frame. The view is invalidated so it paints even when nothing changed; if no
/// paint comes back within `RETRY_AFTER_MS` anyway, another begin frame is sent.
fn begin_frame(state: &Shared, browser: &Browser) {
    let seq = {
        let mut s = state.borrow_mut();
        s.begin_frames += 1;
        s.begin_frames
    };
    if let Some(host) = browser.host() {
        host.invalidate(PaintElementType::default());
        host.send_external_begin_frame();
    }
    let mut task = KarkaRetry::new(state.clone(), browser.clone(), seq);
    post_delayed_task(ThreadId::UI, Some(&mut task), RETRY_AFTER_MS);
}

/// Hand frame `n` to the consumer and move on to this worker's next frame (or close when done).
fn emit(state: &Shared, browser: &Browser, pixels: Vec<u8>) {
    let (n, tx) = {
        let s = state.borrow();
        (s.n, s.tx.clone())
    };
    if tx.is_none_or(|tx| tx.send((n, pixels)).is_err()) {
        // The consumer stopped; its own error is reported by render_in_process.
        return close(browser);
    }
    let next = {
        let mut s = state.borrow_mut();
        s.n += s.step;
        s.last_progress = Instant::now();
        (s.n < s.frames).then_some(s.n)
    };
    match next {
        Some(next) => set_frame(state, browser, next),
        None => close(browser),
    }
}

/// Every second, fail the render if no frame has completed within `STALL_TIMEOUT`.
fn watchdog(state: Shared, browser: Browser) {
    let mut task = KarkaWatchdog::new(state, browser);
    post_delayed_task(ThreadId::UI, Some(&mut task), 1000);
}

wrap_task! {
    struct KarkaRetry {
        state: Shared,
        browser: Browser,
        seq: u64,
    }

    impl Task {
        fn execute(&self) {
            let retry = {
                let s = self.state.borrow();
                s.begin_frames == self.seq && s.painted_at < self.seq && s.n < s.frames && s.error.is_none()
            };
            if retry {
                begin_frame(&self.state, &self.browser);
            }
        }
    }
}

wrap_task! {
    struct KarkaFirstDraw {
        state: Shared,
        browser: Browser,
        n: u32,
    }

    impl Task {
        fn execute(&self) {
            first_draw(&self.state, &self.browser, self.n);
        }
    }
}

wrap_task! {
    struct KarkaBeginFrame {
        state: Shared,
        browser: Browser,
    }

    impl Task {
        fn execute(&self) {
            let active = {
                let mut s = self.state.borrow_mut();
                s.redraw_pending = false;
                s.n < s.frames && s.error.is_none()
            };
            if active {
                begin_frame(&self.state, &self.browser);
            }
        }
    }
}

wrap_task! {
    struct KarkaWatchdog {
        state: Shared,
        browser: Browser,
    }

    impl Task {
        fn execute(&self) {
            let (stalled, finished, n, reporting) = {
                let s = self.state.borrow();
                let limit = if s.reporting { report_timeout() } else { STALL_TIMEOUT };
                (s.last_progress.elapsed() > limit, s.error.is_some() || s.n >= s.frames, s.n, s.reporting)
            };
            if finished {
                return;
            }
            if stalled {
                let error = if reporting {
                    format!("the page took more than {:?} to list its audio over every frame (a scene that is slow to build each frame makes this long; set KARKA_REPORT_TIMEOUT_SECS to wait longer, or skip work while runtime isReporting() is true)", report_timeout())
                } else {
                    format!("frame {n}: no paint showing it within {STALL_TIMEOUT:?} (does the page define __setFrame?)")
                };
                fail(&self.state, &self.browser, error);
            } else {
                watchdog(self.state.clone(), self.browser.clone());
            }
        }
    }
}

wrap_app! {
    struct KarkaApp {
        gpu: bool,
    }

    impl App {
        fn on_before_command_line_processing(
            &self,
            _process_type: Option<&CefString>,
            command_line: Option<&mut CommandLine>,
        ) {
            let Some(command_line) = command_line else { return };
            // The offscreen page counts as hidden, so Chromium would throttle it like a background tab.
            for switch in [
                "no-startup-window",
                "noerrdialogs",
                "use-mock-keychain",
                "mute-audio",
                "disable-renderer-backgrounding",
                "disable-background-timer-throttling",
                "disable-backgrounding-occluded-windows",
                "disable-frame-rate-limit",
                "disable-gpu-vsync",
                // Draw each begin frame only after the page's commit for it.
                "run-all-compositor-stages-before-draw",
                // Same pixels on every machine, whatever the display's color profile.
                "force-color-profile=srgb",
            ] {
                command_line.append_switch(Some(&switch.into()));
            }
            // 1 CSS px = 1 px at zoom 1, whatever the host display is.
            command_line.append_switch_with_value(Some(&"force-device-scale-factor".into()), Some(&"1".into()));
            if !self.gpu {
                // Not `disable-gpu`: that also turns WebGL off, and painting is just as fast without it.
                command_line.append_switch(Some(&"disable-gpu-compositing".into()));
            }
        }
    }
}

wrap_render_handler! {
    struct KarkaRender {
        state: Shared,
        width: c_int,
        height: c_int,
    }

    impl RenderHandler {
        fn view_rect(&self, _browser: Option<&mut Browser>, rect: Option<&mut Rect>) {
            if let Some(rect) = rect {
                rect.width = self.width;
                rect.height = self.height;
            }
        }

        fn screen_info(&self, _browser: Option<&mut Browser>, screen_info: Option<&mut ScreenInfo>) -> c_int {
            let Some(screen_info) = screen_info else { return 0 };
            // The host display's scale must not matter. A bigger picture comes from zooming the page
            // (see `zoom_level`), not from this factor: offscreen Chromium paints a view of
            // `width x height` px whatever the factor is.
            screen_info.device_scale_factor = 1.0;
            1
        }

        fn on_paint(
            &self,
            browser: Option<&mut Browser>,
            type_: PaintElementType,
            _dirty_rects: Option<&[Rect]>,
            buffer: *const u8,
            width: c_int,
            height: c_int,
        ) {
            let Some(browser) = browser else { return };
            if type_ != PaintElementType::default() || buffer.is_null() {
                return;
            }
            // The paint is in device pixels: the video, then the marker row (see `Geometry`).
            let (n, g, active) = {
                let s = self.state.borrow();
                (s.n, s.geometry, s.started && s.n < s.frames && s.error.is_none())
            };
            let (w, h, view_h) = (g.width, g.height, g.view_height);
            // Paints before the first frame starts or after the last one (while closing) are not ours.
            if !active {
                return;
            }
            if (width as usize, height as usize) != (w, view_h) {
                return fail(&self.state, browser, format!("frame {n}: paint is {width}x{height}, expected {w}x{view_h}"));
            }
            {
                let mut s = self.state.borrow_mut();
                s.painted_at = s.begin_frames;
            }
            // SAFETY: CEF passes a BGRA buffer of width*height*4 bytes, valid for this call.
            let pixels = unsafe { std::slice::from_raw_parts(buffer, w * view_h * 4) };
            if page::read_marker_at(pixels, w, g.sample_y, g.cell_px) == Some(n) {
                emit(&self.state, browser, pixels[..w * h * 4].to_vec());
            } else if !std::mem::replace(&mut self.state.borrow_mut().redraw_pending, true) {
                // An older frame (or nothing yet): draw again, a little later and from a fresh
                // task. Calling begin_frame here would recurse when CEF paints synchronously.
                let mut task = KarkaBeginFrame::new(self.state.clone(), browser.clone());
                post_delayed_task(ThreadId::UI, Some(&mut task), REDRAW_AFTER_MS);
            }
        }
    }
}

/// The browser zoom level that makes the page `scale` times as big: Chromium's zoom steps are
/// 1.2 to the power of the level. The view is `scale` times as many px, so the page still lays out
/// at its own width and height in CSS px, and text and vectors are drawn sharp at the new size.
/// Below 1 (painted small) the level is negative and the page is drawn smaller, still sharp.
fn zoom_level(scale: f64) -> f64 {
    scale.ln() / 1.2f64.ln()
}

wrap_load_handler! {
    struct KarkaLoad {
        state: Shared,
        geometry: super::Geometry,
    }

    impl LoadHandler {
        fn on_loading_state_change(
            &self,
            browser: Option<&mut Browser>,
            is_loading: c_int,
            _can_go_back: c_int,
            _can_go_forward: c_int,
        ) {
            let Some(browser) = browser else { return };
            let start = is_loading == 0 && !std::mem::replace(&mut self.state.borrow_mut().started, true);
            if start {
                self.state.borrow_mut().last_progress = Instant::now();
                if let Some(host) = browser.host() {
                    host.set_zoom_level(zoom_level(self.geometry.zoom));
                }
                let g = self.geometry;
                run_script(browser, &page::marker_script_at(g.top_css, g.row_css, g.cell_css));
                if self.state.borrow().report_wanted {
                    run_script(browser, page::REPORT_SCRIPT);
                }
                let first = self.state.borrow().n;
                set_frame(&self.state, browser, first);
            }
        }
    }
}

wrap_life_span_handler! {
    struct KarkaLifeSpan {
        state: Shared,
    }

    impl LifeSpanHandler {
        fn on_before_close(&self, _browser: Option<&mut Browser>) {
            finish(&self.state);
        }
    }
}

wrap_display_handler! {
    struct KarkaDisplay {
        state: Shared,
    }

    impl DisplayHandler {
        /// Picks the page's report and errors out of its console messages; other messages are left alone.
        fn on_console_message(
            &self,
            browser: Option<&mut Browser>,
            _level: LogSeverity,
            message: Option<&CefString>,
            _source: Option<&CefString>,
            _line: c_int,
        ) -> c_int {
            let message = message.map(CefString::to_string).unwrap_or_default();
            if let Some(n) = message.strip_prefix(page::READY_PREFIX) {
                if let (Ok(n), Some(browser)) = (n.parse::<u32>(), browser) {
                    first_draw(&self.state, browser, n);
                }
                return 1;
            }
            if message.starts_with(page::REPORTING_PREFIX) {
                let mut state = self.state.borrow_mut();
                state.reporting = true;
                state.last_progress = Instant::now();
                return 1;
            }
            if let Some(report) = message.strip_prefix(page::REPORT_PREFIX) {
                let mut state = self.state.borrow_mut();
                state.report = Some(report.to_string());
                state.reporting = false;
                state.last_progress = Instant::now();
                return 1;
            }
            match (message.strip_prefix(page::ERROR_PREFIX), browser) {
                (Some(error), Some(browser)) => {
                    fail(&self.state, browser, error.to_string());
                    1
                }
                _ => 0,
            }
        }
    }
}

wrap_client! {
    struct KarkaClient {
        render: RenderHandler,
        load: LoadHandler,
        life_span: LifeSpanHandler,
        display: DisplayHandler,
    }

    impl Client {
        fn render_handler(&self) -> Option<RenderHandler> {
            Some(self.render.clone())
        }
        fn load_handler(&self) -> Option<LoadHandler> {
            Some(self.load.clone())
        }
        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(self.life_span.clone())
        }
        fn display_handler(&self) -> Option<DisplayHandler> {
            Some(self.display.clone())
        }
    }
}
