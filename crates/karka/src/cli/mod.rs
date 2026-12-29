mod edit;
mod map;
mod new;
pub(crate) mod project;
mod smoke;
mod studio;
pub(crate) mod types;

use crate::engine::probe;
use crate::project::Problem;
use crate::render;
use clap::{Parser, Subcommand, ValueEnum};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Video editing from the command line. A project is a folder with project.json (tracks and
/// clips) and scenes/ (SolidJS components you write). Every command prints JSON with --json.
#[derive(Parser)]
#[command(name = "karka", version)]
struct Cli {
    /// Print results and errors as JSON on stdout, for scripts and AI agents
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Make a project folder: project.json, scenes/Hello.tsx, media/, types for code editors
    New {
        dir: PathBuf,
        /// A common size [default: landscape]. --width and --height set any other size
        #[arg(long, value_enum, conflicts_with_all = ["width", "height"])]
        size: Option<Size>,
        #[arg(long)]
        width: Option<u64>,
        #[arg(long)]
        height: Option<u64>,
        #[arg(long)]
        fps: Option<u64>,
        /// CSS color behind everything
        #[arg(long)]
        background: Option<String>,
        /// Replace an existing project.json
        #[arg(long)]
        force: bool,
        /// No starter scene and no tracks
        #[arg(long)]
        empty: bool,
    },
    /// Add a scene: scenes/<Name>.tsx from a template (unless it exists) and a clip that shows it
    Scene {
        project: PathBuf,
        /// Component name, e.g. Intro
        name: String,
        /// Track to put it on [default: the top track]
        #[arg(long)]
        track: Option<String>,
        /// Length in frames [default: 3 seconds]
        #[arg(long)]
        duration: Option<u64>,
    },
    /// The project, its length and its problems
    Show { project: PathBuf },
    /// Fail with every problem of the project, if there are any
    Validate { project: PathBuf },
    /// The fields of each clip type and of the project
    Fields {
        /// A clip type: video, image, audio, text, color, component
        r#type: Option<String>,
    },
    /// Length, size and streams of a media file
    Probe {
        media: PathBuf,
        /// Frame rate to count its length in
        #[arg(long, default_value_t = 30)]
        fps: u64,
    },
    /// Add a track (on top, unless --index says where; track 0 is the bottom layer)
    AddTrack {
        project: PathBuf,
        #[arg(long)]
        id: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        index: Option<usize>,
    },
    /// Add a clip: --track <id> type=<type> key=value... (no start: after the track's last clip;
    /// no duration for video/audio: the rest of the file)
    Add {
        project: PathBuf,
        #[arg(long)]
        track: String,
        #[command(flatten)]
        room: Room,
        /// key=value pairs; values are JSON when they parse, else text; dotted keys nest (style.fontSize=96)
        fields: Vec<String>,
    },
    /// Change a clip, a track or the project ("project"): key=value... (key=null removes)
    Set {
        project: PathBuf,
        target: String,
        fields: Vec<String>,
    },
    /// What is on the timeline: each track's clips and gaps, or what plays at one frame
    Timeline {
        project: PathBuf,
        /// Only the clips that play at this frame
        #[arg(long)]
        at: Option<u64>,
    },
    /// The timeline with what is inside each scene: its components, when each is on screen and where
    /// its code is, its sounds and its files. A chart; everything with --json
    Map {
        project: PathBuf,
        /// Only what is on screen at this frame
        #[arg(long)]
        at: Option<u64>,
        /// Levels of components inside components to list
        #[arg(long, default_value_t = 1)]
        depth: usize,
    },
    /// Make edits given as JSON: one object or a list, all or nothing ("karka fields" lists them)
    Edit {
        project: PathBuf,
        /// e.g. '[{"op":"split","clip":"video-1","at":40}]', or - to read it from stdin
        edits: String,
    },
    /// Move a clip to another start frame, another track, or both
    Move {
        project: PathBuf,
        clip: String,
        #[arg(long)]
        start: Option<u64>,
        /// Frames to move it by; negative is earlier
        #[arg(long, allow_negative_numbers = true, conflicts_with = "start")]
        by: Option<i64>,
        #[arg(long)]
        track: Option<String>,
        #[command(flatten)]
        room: Room,
        /// Close the hole it leaves
        #[arg(long)]
        ripple: bool,
    },
    /// Move clips together: the ones named, or every clip that starts at --from or later
    Shift {
        project: PathBuf,
        #[arg(conflicts_with_all = ["from", "track"], required_unless_present = "from")]
        clips: Vec<String>,
        /// Frames to move them by; negative is earlier
        #[arg(long, allow_negative_numbers = true)]
        by: i64,
        #[arg(long)]
        from: Option<u64>,
        /// Only this track [default: all]
        #[arg(long)]
        track: Option<String>,
    },
    /// Move a clip's start or end edge to a video frame (longer or shorter)
    Trim {
        project: PathBuf,
        clip: String,
        /// The new first frame
        #[arg(long, required_unless_present = "end")]
        start: Option<u64>,
        /// The new end: the frame after the last one
        #[arg(long)]
        end: Option<u64>,
        #[command(flatten)]
        ripple: Ripple,
    },
    /// Move the cut between a clip and the one right after it
    Roll {
        project: PathBuf,
        clip: String,
        #[arg(long)]
        at: u64,
    },
    /// Play another part of the source in the same place: --by frames later (negative: earlier)
    Slip {
        project: PathBuf,
        clip: String,
        #[arg(long, allow_negative_numbers = true)]
        by: i64,
    },
    /// Move a clip between its neighbours, which get longer or shorter to fit
    Slide {
        project: PathBuf,
        clip: String,
        #[arg(long, allow_negative_numbers = true)]
        by: i64,
    },
    /// Cut a clip in two at a frame; the second part carries on in the source
    Split {
        project: PathBuf,
        clip: String,
        #[arg(long)]
        at: u64,
        /// Id of the second part [default: made]
        #[arg(long)]
        id: Option<String>,
    },
    /// Cut every clip that plays across a frame
    Cut {
        project: PathBuf,
        #[arg(long)]
        at: u64,
        /// Only this track [default: all]
        #[arg(long)]
        track: Option<String>,
    },
    /// Make touching parts of one clip a single clip again (undoes a split)
    Join {
        project: PathBuf,
        #[arg(required = true, num_args = 2..)]
        clips: Vec<String>,
    },
    /// Remove a clip, or a track with its clips
    Remove {
        project: PathBuf,
        id: String,
        #[command(flatten)]
        ripple: Ripple,
    },
    /// Empty the frames --from up to --to, cutting clips at both ends; the hole stays
    Lift {
        project: PathBuf,
        #[command(flatten)]
        range: Range,
    },
    /// Take out the frames --from up to --to and close the hole
    Extract {
        project: PathBuf,
        #[command(flatten)]
        range: Range,
    },
    /// Open empty frames; clips playing across are cut and later ones move right
    InsertGap {
        project: PathBuf,
        #[arg(long)]
        at: u64,
        #[arg(long)]
        frames: u64,
        /// Only this track [default: all]
        #[arg(long)]
        track: Option<String>,
    },
    /// Close a track's gaps, or only the one at --at
    CloseGaps {
        project: PathBuf,
        #[arg(long)]
        track: String,
        #[arg(long)]
        at: Option<u64>,
    },
    /// Copy a clip (no --start: after the track's last clip)
    Copy {
        project: PathBuf,
        clip: String,
        #[arg(long)]
        start: Option<u64>,
        /// Track for the copy [default: the clip's own]
        #[arg(long)]
        track: Option<String>,
        #[command(flatten)]
        room: Room,
        /// Id of the copy [default: made]
        #[arg(long)]
        id: Option<String>,
    },
    /// Split a video clip's sound off into an audio clip, and silence the video
    DetachAudio {
        project: PathBuf,
        clip: String,
        /// Track for the sound [default: an audio track with room, else a new one]
        #[arg(long)]
        track: Option<String>,
        /// Id of the audio clip [default: made]
        #[arg(long)]
        id: Option<String>,
    },
    /// Hold a frame of a video clip for some frames, then play on
    Freeze {
        project: PathBuf,
        clip: String,
        /// The video frame to hold
        #[arg(long)]
        at: u64,
        #[arg(long)]
        frames: u64,
        /// Move later clips on every track, not only the clip's
        #[arg(long)]
        all: bool,
        /// Id of the picture clip [default: made]
        #[arg(long)]
        id: Option<String>,
    },
    /// Move a track to another layer; 0 is the bottom
    MoveTrack {
        project: PathBuf,
        track: String,
        #[arg(long)]
        index: usize,
    },
    /// Go back to before the last change
    Undo { project: PathBuf },
    /// Take back the last undo
    Redo { project: PathBuf },
    /// One frame as PNG, of a project (folder or .json) or of an .html page
    Still {
        target: PathBuf,
        /// Frame to render (0 is the first), or several: 0,45,90. Several at once are much faster
        #[arg(long, value_delimiter = ',', default_value = "0")]
        frame: Vec<u32>,
        /// PNG file; {frame} in it stands for the frame [default: out/<project>-{frame}.png next to the project]
        #[arg(long)]
        out: Option<PathBuf>,
        /// Paint on the CPU instead of the GPU
        #[arg(long)]
        software: bool,
        /// Picture size as a multiple of the page's: 2 gives 2160x3840 from 1080x1920, 0.5 a half-size preview
        #[arg(long, default_value_t = 1.0)]
        scale: f64,
        #[command(flatten)]
        page: PageArgs,
    },
    /// Render a project (folder or .json) or an .html page to MP4, with sound
    Render {
        target: PathBuf,
        /// Video file [default: out/<project>.mp4 next to the project]
        #[arg(long)]
        out: Option<PathBuf>,
        /// Print a JSON line to stderr as each frame is done: {"frame": <frames done>, "frames": <total>}
        #[arg(long)]
        progress: bool,
        /// Draw every frame again, also those an earlier render of the project kept
        #[arg(long)]
        fresh: bool,
        /// Video size as a multiple of the page's: 2 gives 4K from 1080p (drawn sharp, not stretched), 0.5 a half-size preview
        #[arg(long, default_value_t = 1.0)]
        scale: f64,
        #[command(flatten)]
        page: PageArgs,
        #[command(flatten)]
        engine: EngineArgs,
    },
    /// Open the Studio for a project: preview, timeline and inspector in the browser
    Studio {
        project: PathBuf,
        #[arg(long, default_value_t = 4000)]
        port: u16,
    },
    /// Engine smoke test: render a built-in 1080x1920 page, check every frame, write frame0.png and smoke.mp4
    Smoke {
        /// Output directory
        #[arg(long, default_value = "out")]
        out: PathBuf,
        #[arg(long, default_value_t = 300)]
        frames: u32,
        /// HTML page to render instead of the built-in one. It must define `__setFrame(n)`
        /// and draw the same frame-number cells (see crates/karka/src/cli/smoke.html)
        #[arg(long)]
        page: Option<PathBuf>,
        #[command(flatten)]
        engine: EngineArgs,
    },
}

/// What to do with clips already where one is put.
#[derive(clap::Args)]
struct Room {
    /// insert: later clips move right; overwrite: what is under it is cut away [default: refuse]
    #[arg(long, value_parser = ["insert", "overwrite"])]
    mode: Option<String>,
    /// Insert (and ripple) on every track, not only the clip's
    #[arg(long)]
    all: bool,
}

#[derive(clap::Args)]
struct Ripple {
    /// Move later clips on the track so no hole or overlap is left
    #[arg(long)]
    ripple: bool,
    /// With --ripple: move later clips on every track
    #[arg(long, requires = "ripple")]
    all: bool,
}

#[derive(clap::Args)]
struct Range {
    #[arg(long)]
    from: u64,
    /// The frame after the last one
    #[arg(long)]
    to: u64,
    /// Only this track [default: all]
    #[arg(long)]
    track: Option<String>,
}

/// For an .html page only (a project has its own): what the page is told in `window.__karka`.
#[derive(clap::Args)]
struct PageArgs {
    /// Length in frames (pages only)
    #[arg(long)]
    frames: Option<u32>,
    /// Props as a JSON object (pages only)
    #[arg(long)]
    props: Option<String>,
    /// (pages only) [default: 1920]
    #[arg(long)]
    width: Option<u32>,
    /// (pages only) [default: 1080]
    #[arg(long)]
    height: Option<u32>,
    /// (pages only) [default: 30]
    #[arg(long)]
    fps: Option<u32>,
}

impl PageArgs {
    fn page<'a>(&'a self, path: &'a Path) -> Result<render::Page<'a>, String> {
        let fps = self.fps.unwrap_or(30);
        if fps == 0 {
            return Err("--fps must be at least 1".into());
        }
        Ok(render::Page {
            path,
            frames: self.frames.unwrap_or(300),
            props: self.props.as_deref().unwrap_or("{}"),
            width: self.width.unwrap_or(1920),
            height: self.height.unwrap_or(1080),
            fps,
        })
    }

    /// A project sets these itself.
    fn none_for_project(&self) -> Result<(), String> {
        let given = [self.frames.is_some(), self.props.is_some(), self.width.is_some(), self.height.is_some(), self.fps.is_some()];
        if given.contains(&true) {
            return Err("--frames, --props, --width, --height and --fps are for .html pages; a project sets them in project.json (karka set <project> project width=...)".into());
        }
        Ok(())
    }
}

/// How to run the browser and encoder, shared by `smoke` and `render`.
#[derive(clap::Args)]
struct EngineArgs {
    /// ffmpeg video encoder [default: h264_nvenc, h264_videotoolbox on macOS]
    #[arg(long)]
    encoder: Option<String>,
    /// Target bitrate, such as 20M or 8000k. Replaces the constant-quality default
    #[arg(long, conflicts_with = "quality")]
    bitrate: Option<String>,
    /// Constant quality, 0 (best) to 51 (worst) [default: 18]
    #[arg(long, value_parser = clap::value_parser!(u32).range(0..=51))]
    quality: Option<u32>,
    /// The encoder's preset, such as slow or p7 (nvenc)
    #[arg(long)]
    preset: Option<String>,
    /// auto: probe cores and free memory and pick single or multi before starting.
    /// single: one browser in this process. multi: several browsers, one process each
    #[arg(long, value_enum, default_value = "auto")]
    mode: Mode,
    /// Worker count for multi mode [default: what the probe allows, at least 2]
    #[arg(long)]
    workers: Option<u32>,
    /// Paint on the CPU. Without --software or --gpu, render times both on a few frames first
    /// (videos of 600 frames or more) and takes the faster
    #[arg(long, conflicts_with = "gpu")]
    software: bool,
    /// With a --scale below 1 (from 0.25), paint at that small size instead of at 1x and shrinking:
    /// faster previews (0.4444 gives 852x480 from 1080p). 1 and up are unchanged
    #[arg(long)]
    small_paint: bool,
    /// Paint on the GPU, without the trial
    #[arg(long)]
    gpu: bool,
}

/// `karka new --size`.
#[derive(Clone, Copy, ValueEnum)]
enum Size {
    /// 1920x1080 (16:9): YouTube, desktop
    Landscape,
    /// 1080x1920 (9:16): Reels, Shorts, TikTok
    Phone,
    /// 1080x1080: feed posts
    Square,
    /// 1080x1350 (4:5): Instagram portrait posts
    Portrait,
}

impl Size {
    fn pixels(self) -> (u64, u64) {
        match self {
            Size::Landscape => (1920, 1080),
            Size::Phone => (1080, 1920),
            Size::Square => (1080, 1080),
            Size::Portrait => (1080, 1350),
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum Mode {
    Auto,
    Single,
    Multi,
}

/// Why a command failed, and the project's problems when there are any.
#[derive(Debug)]
pub struct Failure {
    pub error: String,
    pub problems: Vec<Problem>,
}

impl From<String> for Failure {
    fn from(error: String) -> Self {
        Failure { error, problems: Vec::new() }
    }
}

const PAGE: &str = "html";
fn is_page(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == PAGE)
}

pub fn main() -> ExitCode {
    // CEF subprocesses (Linux, Windows) and render workers re-run this binary.
    if let Some(code) = crate::engine::run_subprocess() {
        return ExitCode::from(code as u8);
    }
    let cli = Cli::parse();
    let chart = matches!(cli.command, Command::Map { .. });
    let result = run(cli.command);
    match result {
        Ok(value) => {
            if cli.json {
                println!("{}", json!({ "ok": true, "result": value }));
            } else if chart {
                print!("{}", map::text(&value));
            } else {
                println!("{}", serde_json::to_string_pretty(&value).unwrap());
            }
            ExitCode::SUCCESS
        }
        Err(failure) => {
            let problems: Vec<Value> = failure.problems.iter().map(Problem::to_json).collect();
            if cli.json {
                let mut out = json!({ "ok": false, "error": failure.error });
                if !problems.is_empty() {
                    out["problems"] = json!(problems);
                }
                println!("{out}");
            } else {
                eprintln!("error: {}", failure.error);
                for p in &failure.problems {
                    eprintln!("  {p}");
                }
            }
            ExitCode::FAILURE
        }
    }
}

fn run(command: Command) -> Result<Value, Failure> {
    let settings = |pairs: [(&str, Option<Value>); 4]| pairs.into_iter().filter_map(|(k, v)| Some((k.to_string(), v?))).collect();
    match command {
        Command::New { dir, size, width, height, fps, background, force, empty } => {
            let (width, height) = match size.map(Size::pixels) {
                Some((w, h)) => (Some(w), Some(h)),
                None => (width, height),
            };
            new::new(&dir, &settings([("width", width.map(Value::from)), ("height", height.map(Value::from)), ("fps", fps.map(Value::from)), ("background", background.map(Value::from))]), force, empty)
        }
        Command::Scene { project, name, track, duration } => new::scene(&project, &name, track.as_deref(), duration),
        Command::Show { project } => project::show(&project),
        Command::Validate { project } => project::check(&project),
        Command::Fields { r#type } => project::fields(r#type.as_deref()),
        Command::Probe { media, fps } => project::probe_media(&media, fps),
        Command::Timeline { project, at } => project::timeline(&project, at),
        Command::Map { project, at, depth } => map::map(&project, at, depth),
        Command::Edit { project, edits } => {
            let edits = if edits == "-" { std::io::read_to_string(std::io::stdin()).map_err(|e| format!("cannot read stdin: {e}"))? } else { edits };
            edit::edit(&project, &serde_json::from_str(&edits).map_err(|e| format!("the edits are not JSON: {e}"))?)
        }
        Command::AddTrack { project, id, name, index } => edit::edit(&project, &json!({ "op": "add-track", "id": id, "name": name, "index": index })),
        Command::Add { project, track, room, fields } => edit::edit(&project, &json!({ "op": "add", "track": track, "fields": project::assignments(&fields)?, "mode": room.mode, "all": room.all })),
        Command::Set { project, target, fields } => edit::edit(&project, &json!({ "op": "set", "target": target, "fields": project::assignments(&fields)? })),
        Command::Move { project, clip, start, by, track, room, ripple } => edit::edit(&project, &json!({ "op": "move", "clip": clip, "start": start, "by": by, "track": track, "mode": room.mode, "ripple": ripple, "all": room.all })),
        Command::Shift { project, clips, by, from, track } => edit::edit(&project, &json!({ "op": "shift", "clips": (!clips.is_empty()).then_some(clips), "by": by, "from": from, "track": track })),
        Command::Trim { project, clip, start, end, ripple } => edit::edit(&project, &json!({ "op": "trim", "clip": clip, "start": start, "end": end, "ripple": ripple.ripple, "all": ripple.all })),
        Command::Roll { project, clip, at } => edit::edit(&project, &json!({ "op": "roll", "clip": clip, "at": at })),
        Command::Slip { project, clip, by } => edit::edit(&project, &json!({ "op": "slip", "clip": clip, "by": by })),
        Command::Slide { project, clip, by } => edit::edit(&project, &json!({ "op": "slide", "clip": clip, "by": by })),
        Command::Split { project, clip, at, id } => edit::edit(&project, &json!({ "op": "split", "clip": clip, "at": at, "id": id })),
        Command::Cut { project, at, track } => edit::edit(&project, &json!({ "op": "cut", "at": at, "track": track })),
        Command::Join { project, clips } => edit::edit(&project, &json!({ "op": "join", "clips": clips })),
        Command::Remove { project, id, ripple } => edit::edit(&project, &json!({ "op": "remove", "id": id, "ripple": ripple.ripple, "all": ripple.all })),
        Command::Lift { project, range } => edit::edit(&project, &json!({ "op": "lift", "from": range.from, "to": range.to, "track": range.track })),
        Command::Extract { project, range } => edit::edit(&project, &json!({ "op": "extract", "from": range.from, "to": range.to, "track": range.track })),
        Command::InsertGap { project, at, frames, track } => edit::edit(&project, &json!({ "op": "insert-gap", "at": at, "frames": frames, "track": track })),
        Command::CloseGaps { project, track, at } => edit::edit(&project, &json!({ "op": "close-gaps", "track": track, "at": at })),
        Command::Copy { project, clip, start, track, room, id } => edit::edit(&project, &json!({ "op": "copy", "clip": clip, "start": start, "track": track, "mode": room.mode, "all": room.all, "id": id })),
        Command::DetachAudio { project, clip, track, id } => edit::edit(&project, &json!({ "op": "detach-audio", "clip": clip, "track": track, "id": id })),
        Command::Freeze { project, clip, at, frames, all, id } => edit::edit(&project, &json!({ "op": "freeze", "clip": clip, "at": at, "frames": frames, "all": all, "id": id })),
        Command::MoveTrack { project, track, index } => edit::edit(&project, &json!({ "op": "move-track", "track": track, "index": index })),
        Command::Undo { project } => edit::edit(&project, &json!({ "op": "undo" })),
        Command::Redo { project } => edit::edit(&project, &json!({ "op": "redo" })),
        Command::Still { target, frame: frames, out, software, scale, page } => {
            let several = frames.len() > 1;
            let out = out.unwrap_or_else(|| match is_page(&target) {
                true => PathBuf::from(if several { "out/still-{frame}.png" } else { "out/still.png" }),
                false => {
                    let (dir, name) = project::out_dir(&target);
                    dir.join(format!("{name}-{{frame}}.png"))
                }
            });
            let file = still_file(&out, several)?;
            let mut stills = if is_page(&target) {
                render::stills(&page.page(&target)?, &frames, &file, !software, scale)?
            } else {
                page.none_for_project()?;
                types::ensure(&crate::project::page::locate(&target).1)?;
                project::stills(&target, &frames, &file, !software, scale)?
            };
            Ok(if several { json!({ "stills": stills }) } else { stills.remove(0) })
        }
        Command::Render { target, out, progress, fresh, scale, page, engine } => {
            // The bar is for people: JSON progress lines replace it, and pipes never get it.
            crate::progress::show(!progress && std::io::IsTerminal::is_terminal(&std::io::stderr()));
            let (started, clock) = (std::time::SystemTime::now(), std::time::Instant::now());
            let mut result = if is_page(&target) {
                let out = out.unwrap_or(PathBuf::from("out/render.mp4"));
                let page = page.page(&target)?;
                let workers = |frames| engine.workers(frames);
                render::run(render::Options { page, out: &out, progress, encoder: engine.encoder.as_deref(), tuning: engine.tuning(), workers: &workers, gpu: engine.paint(), scale, small_paint: engine.small_paint, pieces: None })?
            } else {
                page.none_for_project()?;
                types::ensure(&crate::project::page::locate(&target).1)?;
                let workers = |frames| engine.workers(frames);
                project::render_project(&target, project::RenderArgs { out: out.as_deref(), progress, encoder: engine.encoder.as_deref(), tuning: engine.tuning(), workers: &workers, gpu: engine.paint(), scale, small_paint: engine.small_paint, fresh })?
            };
            // The whole command: cutting video frames, rendering, encoding and mixing audio.
            result["started_at"] = json!(crate::progress::utc(started));
            result["finished_at"] = json!(crate::progress::utc(std::time::SystemTime::now()));
            result["elapsed_secs"] = json!((clock.elapsed().as_secs_f64() * 100.0).round() / 100.0);
            Ok(result)
        }
        Command::Studio { project, port } => {
            types::ensure(&crate::project::page::locate(&project).1)?;
            studio::serve(&project, port)
        }
        Command::Smoke { out, frames, page, engine } => {
            let (workers, why) = engine.workers(frames)?;
            Ok(smoke::run(smoke::Options { out: &out, frames, encoder: engine.encoder.as_deref(), tuning: engine.tuning(), page: page.as_deref(), workers, workers_why: why, gpu: engine.paint().unwrap_or(true) })?)
        }
    }
}

impl EngineArgs {
    fn tuning(&self) -> crate::encode::Tuning {
        crate::encode::Tuning { bitrate: self.bitrate.clone(), quality: self.quality, preset: self.preset.clone() }
    }

    /// GPU or CPU painting as asked, or `None` to let the render choose.
    fn paint(&self) -> Option<bool> {
        (self.software || self.gpu).then_some(self.gpu)
    }

    fn workers(&self, frames: u32) -> Result<(u32, String), String> {
        choose_workers(self.mode, self.workers, frames, || probe::plan(&probe::probe(), frames))
    }
}

/// Decide the worker count before the render starts, and say why. `plan` probes the machine,
/// so it only runs when the mode needs it.
fn choose_workers(mode: Mode, workers: Option<u32>, frames: u32, plan: impl FnOnce() -> probe::Plan) -> Result<(u32, String), String> {
    match (mode, workers) {
        (Mode::Single | Mode::Auto, Some(_)) => Err("--workers needs --mode multi".into()),
        (Mode::Single, None) => Ok((1, "single mode".into())),
        (Mode::Multi, Some(0)) => Err("--workers must be at least 1".into()),
        (Mode::Multi, Some(n)) => Ok((n.min(frames.max(1)), "multi mode, --workers".into())),
        (Mode::Multi, None) => {
            let plan = plan();
            Ok((plan.workers.max(2), format!("multi mode; probe: {}", plan.reason)))
        }
        (Mode::Auto, None) => {
            let plan = plan();
            Ok((plan.workers, format!("auto; probe: {}", plan.reason)))
        }
    }
}

/// Each still's file: `out` with the frame's number for `{frame}` in its name.
fn still_file(out: &Path, several: bool) -> Result<impl Fn(u32) -> PathBuf, String> {
    let name = out.file_name().unwrap_or_default().to_string_lossy().into_owned();
    if several && !name.contains("{frame}") {
        return Err(format!("several frames need {{frame}} in the file name of --out, for example still-{{frame}}.png (got \"{name}\")"));
    }
    Ok(move |frame: u32| if name.contains("{frame}") { out.with_file_name(name.replace("{frame}", &frame.to_string())) } else { out.to_path_buf() })
}

#[test]
fn stills_have_a_file_each() {
    let file = |out: &str, several| still_file(Path::new(out), several).map(|f| f(45));
    assert_eq!(file("a/b.png", false).unwrap(), Path::new("a/b.png"));
    assert_eq!(file("a/f{frame}.png", false).unwrap(), Path::new("a/f45.png"));
    assert_eq!(file("a/f{frame}.png", true).unwrap(), Path::new("a/f45.png"));
    assert!(file("a/b.png", true).unwrap_err().contains("{frame}"));
    let still = |frame: &str| Cli::try_parse_from(["karka", "still", "p", "--frame", frame]);
    assert!(matches!(still("3,1,2"), Ok(Cli { command: Command::Still { frame, .. }, .. }) if frame == [3, 1, 2]));
    assert!(still("1,").is_err());
}

#[test]
fn cli_definition_is_valid() {
    use clap::CommandFactory;
    Cli::command().debug_assert();
}

#[test]
fn size_presets_and_scale_parse() {
    let new = |args: &[&str]| Cli::try_parse_from([&["karka", "new", "p"], args].concat());
    let Ok(Cli { command: Command::New { size: Some(size), .. }, .. }) = new(&["--size", "phone"]) else { panic!("--size phone") };
    assert_eq!(size.pixels(), (1080, 1920));
    assert_eq!([Size::Landscape, Size::Square, Size::Portrait].map(Size::pixels), [(1920, 1080), (1080, 1080), (1080, 1350)]);
    assert!(new(&["--size", "phone", "--width", "720"]).is_err(), "a preset or a size, not both");
    let render = Cli::try_parse_from(["karka", "render", "p", "--scale", "2"]);
    assert!(matches!(render, Ok(Cli { command: Command::Render { scale, .. }, .. }) if scale == 2.0));
}

#[test]
fn timeline_commands_parse_and_refuse_flags_that_do_not_go_together() {
    let parse = |line: &str| Cli::try_parse_from(line.split(' ')).map(|cli| cli.command);
    assert!(matches!(parse("karka move p c --by -10"), Ok(Command::Move { by: Some(-10), .. })));
    assert!(matches!(parse("karka slip p c --by -3"), Ok(Command::Slip { by: -3, .. })));
    assert!(matches!(parse("karka shift p --from 30 --by -5"), Ok(Command::Shift { from: Some(30), by: -5, .. })));
    assert!(matches!(parse("karka shift p a b --by 5"), Ok(Command::Shift { clips, .. }) if clips == ["a", "b"]));
    assert!(matches!(parse("karka join p a b c"), Ok(Command::Join { clips, .. }) if clips.len() == 3));
    for bad in ["move p c --start 1 --by 1", "move p c --mode push", "shift p --by 5", "shift p a --from 3 --by 5", "trim p c", "trim p c --end 9 --all", "join p a", "lift p --from 3", "remove p c --all"] {
        assert!(parse(&format!("karka {bad}")).is_err(), "{bad}");
    }
}

#[test]
fn chooses_workers_per_mode() {
    // Counts probes, so the test can check that only auto and multi without --workers probe.
    let probes = std::cell::Cell::new(0);
    let plan = |workers| {
        let probes = &probes;
        move || {
            probes.set(probes.get() + 1);
            probe::Plan { workers, reason: "test".into() }
        }
    };
    assert_eq!(choose_workers(Mode::Auto, None, 300, plan(3)).unwrap().0, 3);
    assert_eq!(choose_workers(Mode::Multi, None, 300, plan(1)).unwrap().0, 2);
    assert_eq!(probes.get(), 2);
    assert_eq!(choose_workers(Mode::Multi, Some(4), 300, plan(1)).unwrap().0, 4);
    assert_eq!(choose_workers(Mode::Multi, Some(400), 300, plan(1)).unwrap().0, 300, "capped at the frame count");
    assert_eq!(choose_workers(Mode::Single, None, 300, plan(1)).unwrap().0, 1);
    assert!(choose_workers(Mode::Single, Some(3), 300, plan(1)).is_err());
    assert!(choose_workers(Mode::Auto, Some(2), 300, plan(1)).is_err());
    assert!(choose_workers(Mode::Multi, Some(0), 300, plan(1)).is_err());
    assert_eq!(probes.get(), 2, "single mode and explicit --workers must not probe");
}
