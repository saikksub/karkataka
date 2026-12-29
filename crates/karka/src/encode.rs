//! Encode raw BGRA frames to video by piping them into an `ffmpeg` process.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};

/// The `ffmpeg` to run: `$KARKA_FFMPEG` when set, else `ffmpeg` from `PATH`. Set it to use a
/// build other than the system one, such as one made for an older NVIDIA driver's NVENC.
pub fn ffmpeg() -> PathBuf {
    tool(std::env::var_os("KARKA_FFMPEG").map(PathBuf::from), "ffmpeg")
}

/// The `ffprobe` next to `ffmpeg()` when `$KARKA_FFMPEG` points at a build that has one, else
/// `ffprobe` from `PATH`.
pub fn ffprobe() -> PathBuf {
    tool(std::env::var_os("KARKA_FFMPEG").map(PathBuf::from), "ffprobe")
}

/// `name` in the folder of `ffmpeg` (a custom ffmpeg) if it is there, else `name` from `PATH`.
fn tool(ffmpeg: Option<PathBuf>, name: &str) -> PathBuf {
    match ffmpeg {
        Some(path) if name == "ffmpeg" => path,
        Some(path) => path.with_file_name(name).is_file().then(|| path.with_file_name(name)).unwrap_or_else(|| name.into()),
        None => name.into(),
    }
}

/// The hardware H.264 encoder for this platform. VideoToolbox is the macOS hardware encoder.
#[cfg(target_os = "macos")]
pub fn default_h264_encoder() -> &'static str {
    "h264_videotoolbox"
}

/// The hardware H.264 encoder for this platform. NVENC needs an NVIDIA GPU.
#[cfg(not(target_os = "macos"))]
pub fn default_h264_encoder() -> &'static str {
    "h264_nvenc"
}

/// Encoders that take BGRA frames and convert them to YUV 4:2:0 themselves, on the GPU.
fn gpu_converts(encoder: &str) -> bool {
    encoder.ends_with("_nvenc")
}

/// The ffmpeg filter that resizes frames to `size` (Lanczos, the sharpest for shrinking).
fn scale_filter(size: Option<(u32, u32)>) -> Option<String> {
    size.map(|(w, h)| format!("scale={w}:{h}:flags=lanczos"))
}

/// How much to spend on each frame: a target bitrate, or a constant quality (the default).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tuning {
    /// A target bitrate such as `20M` or `8000k`. Excludes `quality`.
    pub bitrate: Option<String>,
    /// Constant quality, 0 (best) to 51 (worst), like x264's CRF. Default 18.
    pub quality: Option<u32>,
    /// The encoder's own preset (`slow`, `medium`, `p5`...), passed through as `-preset`.
    pub preset: Option<String>,
}

pub const DEFAULT_QUALITY: u32 = 18;
pub const MAX_QUALITY: u32 = 51;

impl Tuning {
    /// The ffmpeg arguments that set the rate for `encoder`.
    fn args(&self, encoder: &str) -> Result<Vec<String>, String> {
        let mut args: Vec<String> = Vec::new();
        if let Some(bitrate) = &self.bitrate {
            if self.quality.is_some() {
                return Err("--bitrate and --quality cannot be used together".into());
            }
            args.extend(["-b:v".into(), bitrate.clone()]);
        } else {
            let q = self.quality.unwrap_or(DEFAULT_QUALITY);
            if q > MAX_QUALITY {
                return Err(format!("--quality must be 0 to {MAX_QUALITY} (got {q})"));
            }
            let strs = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
            args.extend(if encoder.ends_with("_nvenc") {
                strs(&["-rc", "vbr", "-cq", &q.to_string(), "-b:v", "0"])
            } else if encoder == "libx264" || encoder == "libx265" {
                strs(&["-crf", &q.to_string()])
            } else if encoder.ends_with("_videotoolbox") {
                // VideoToolbox takes 1 (worst) to 100 (best).
                strs(&["-q:v", &(100 - q * 99 / MAX_QUALITY).to_string()])
            } else {
                // Other encoders (mpeg4 and so on) use qscale, 1 (best) to 31.
                strs(&["-q:v", &(q * 30 / MAX_QUALITY + 1).to_string()])
            });
        }
        if let Some(preset) = &self.preset {
            args.extend(["-preset".into(), preset.clone()]);
        }
        Ok(args)
    }
}

pub struct Encoder {
    child: Child,
    stdin: ChildStdin,
}

impl Encoder {
    /// Start `ffmpeg -f rawvideo -pix_fmt bgra ... -c:v <encoder> <out>`. The frames are `width` x
    /// `height`; with `scale_to` the video is that size instead (ffmpeg resizes each frame).
    pub fn spawn(out: &Path, width: u32, height: u32, fps: u32, encoder: &str, scale_to: Option<(u32, u32)>, tuning: &Tuning) -> Result<Self, String> {
        let mut command = Self::command(width, height, fps, encoder, scale_to, tuning)?;
        command.arg(out);
        Self::start(command)
    }

    /// Like `spawn`, but the video goes to the folder `dir` in pieces of `lengths` frames
    /// (`piece_name`), each starting with a keyframe so that `join` can put them together. Check
    /// `cut_right` when it has finished.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_pieces(dir: &Path, lengths: &[u32], width: u32, height: u32, fps: u32, encoder: &str, scale_to: Option<(u32, u32)>, tuning: &Tuning) -> Result<Self, String> {
        let mut command = Self::command(width, height, fps, encoder, scale_to, tuning)?;
        let ends: Vec<u32> = lengths.iter().scan(0, |end, n| { *end += n; Some(*end) }).collect();
        let list = |f: &dyn Fn(u32) -> String| ends.iter().map(|&n| f(n)).collect::<Vec<_>>().join(",");
        // Half a frame early: the exact time, rounded up, would miss the frame and take the next.
        command.args(["-force_key_frames", &list(&|n| format!("{:.6}", (f64::from(n) - 0.5) / f64::from(fps)))]);
        // VideoToolbox makes every forced keyframe a full restart (IDR) without being told.
        if gpu_converts(encoder) || encoder.starts_with("lib") {
            command.args(["-forced-idr", "1"]);
        }
        command.args(["-f", "segment", "-segment_frames", &list(&|n| n.to_string()), "-segment_format", "mp4", "-reset_timestamps", "1", "-segment_list", PIECES, "%06d.mp4"]);
        // Run there, so that a `%` in the folder's name is not read as part of the pattern.
        command.current_dir(dir);
        Self::start(command)
    }

    fn command(width: u32, height: u32, fps: u32, encoder: &str, scale_to: Option<(u32, u32)>, tuning: &Tuning) -> Result<Command, String> {
        let mut command = Command::new(ffmpeg());
        command
            .args(["-y", "-hide_banner", "-loglevel", "error"])
            .args(["-f", "rawvideo", "-pix_fmt", "bgra", "-s", &format!("{width}x{height}")])
            .args(["-r", &fps.to_string(), "-i", "-"]);
        if let Some(filter) = scale_filter(scale_to) {
            command.args(["-vf", &filter]);
        }
        command.args(["-c:v", encoder]).args(tuning.args(encoder)?);
        // NVENC takes the BGRA frames as they are and converts them to YUV on the GPU. Asking
        // ffmpeg for yuv420p instead converts every frame on the CPU first, which at 4K is the
        // slowest step of a render. Other encoders get yuv420p from ffmpeg.
        if !gpu_converts(encoder) {
            command.args(["-pix_fmt", "yuv420p"]);
        }
        Ok(command)
    }

    fn start(mut command: Command) -> Result<Self, String> {
        let mut child = command
            .stdin(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot start ffmpeg ({e}); install it and put it on PATH"))?;
        let stdin = child.stdin.take().expect("stdin is piped");
        Ok(Self { child, stdin })
    }

    pub fn write_frame(&mut self, bgra: &[u8]) -> Result<(), String> {
        self.stdin.write_all(bgra).map_err(|e| format!("ffmpeg stopped reading frames: {e}"))
    }

    /// Close the pipe and wait for ffmpeg to write the file.
    pub fn finish(self) -> Result<(), String> {
        let Self { mut child, stdin } = self;
        drop(stdin);
        let status = child.wait().ok().ok_or("cannot wait for ffmpeg")?;
        if status.success() { Ok(()) } else { Err(format!("ffmpeg exited with {status}")) }
    }
}

/// FFmpeg's list of the pieces it wrote: name, start and end time.
const PIECES: &str = "pieces.csv";

/// The file of piece `i` of `spawn_pieces`.
pub fn piece_name(i: usize) -> String {
    format!("{i:06}.mp4")
}

/// Can this encoder's video be cut in pieces and joined again? (H.264 and H.265.)
pub fn joins(encoder: &str) -> bool {
    encoder == "libx264" || encoder == "libx265" || ["_nvenc", "_videotoolbox"].iter().any(|e| encoder.strip_suffix(e).is_some_and(|codec| codec == "h264" || codec == "hevc"))
}

/// Did the encoder cut the pieces in `dir` exactly where it was asked to?
pub fn cut_right(dir: &Path, lengths: &[u32], fps: u32) -> Result<bool, String> {
    let list = crate::files::read(&dir.join(PIECES))?;
    let ends: Vec<f64> = list.lines().filter_map(|l| l.rsplit(',').next()?.parse().ok()).collect();
    let total: u32 = lengths.iter().sum();
    // All times are late by the same bit when the encoder reorders frames.
    let late = ends.last().map_or(0.0, |end| end * f64::from(fps) - f64::from(total));
    let mut due = 0;
    Ok(ends.len() == lengths.len()
        && lengths.iter().zip(&ends).all(|(n, end)| {
            due += n;
            (end * f64::from(fps) - late - f64::from(due)).abs() < 0.1
        }))
}

/// Join `pieces` into `out` as they are, without encoding again. `list` is a file to write their
/// names to. Fails unless the result has `frames` frames.
pub fn join(pieces: &[PathBuf], list: &Path, out: &Path, frames: u32) -> Result<(), String> {
    let text: String = pieces.iter().map(|p| format!("file '{}'\n", p.to_string_lossy().replace('\'', "'\\''"))).collect();
    crate::files::write(list, text.as_bytes())?;
    let run = |command: &mut Command| command.output().map_err(|e| format!("cannot start ffmpeg ({e}); install it and put it on PATH"));
    let joined = run(Command::new(ffmpeg()).args(["-y", "-hide_banner", "-loglevel", "error", "-f", "concat", "-safe", "0", "-i"]).arg(list).args(["-map", "0:v", "-c", "copy"]).arg(out))?;
    if !joined.status.success() {
        return Err(format!("ffmpeg could not join the video's pieces: {}", String::from_utf8_lossy(&joined.stderr).trim()));
    }
    // FFmpeg only warns about a piece it cannot read, so count what arrived.
    let counted = run(Command::new(ffprobe()).args(["-v", "error", "-select_streams", "v", "-count_packets", "-show_entries", "stream=nb_read_packets", "-of", "csv=p=0"]).arg(out))?;
    let counted = String::from_utf8_lossy(&counted.stdout).trim().trim_end_matches(',').to_string();
    if counted == frames.to_string() { Ok(()) } else { Err(format!("the joined video has {counted} frames instead of {frames}; render again with --fresh")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn karka_ffmpeg_picks_the_tools() {
        assert_eq!(tool(None, "ffmpeg"), PathBuf::from("ffmpeg"));
        assert_eq!(tool(None, "ffprobe"), PathBuf::from("ffprobe"));
        let dir = out("tools");
        std::fs::create_dir_all(&dir).unwrap();
        let custom = dir.join("ffmpeg");
        assert_eq!(tool(Some(custom.clone()), "ffmpeg"), custom);
        // No ffprobe beside the custom ffmpeg: the one on PATH.
        assert_eq!(tool(Some(custom.clone()), "ffprobe"), PathBuf::from("ffprobe"));
        std::fs::write(dir.join("ffprobe"), "").unwrap();
        assert_eq!(tool(Some(custom), "ffprobe"), dir.join("ffprobe"));
    }

    fn out(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("karka-encode-test-{}-{name}", std::process::id()))
    }

    #[test]
    fn encodes_frames_to_a_file() {
        let path = out("ok.mp4");
        // mpeg4 is built into every FFmpeg, so this runs without a hardware encoder.
        let mut video = Encoder::spawn(&path, 16, 16, 30, "mpeg4", None, &Tuning::default()).unwrap();
        for v in 0..3u8 {
            video.write_frame(&[v * 80; 16 * 16 * 4]).unwrap();
        }
        video.finish().unwrap();
        assert!(std::fs::metadata(&path).unwrap().len() > 0);
        std::fs::remove_file(path).unwrap();
    }

    /// Every encoder this machine has: pieces from two encodes, joined, are the video frame by frame.
    #[test]
    fn pieces_of_different_encodes_join_frame_by_frame() {
        let size = 128u32;
        // Each frame a different grey, so a frame too many, too few or out of place shows.
        let grey = |n: u32| (40 + n * 2) as u8;
        let encode = |dir: &Path, encoder: &str, lengths: &[u32], first: u32| {
            std::fs::create_dir_all(dir).unwrap();
            let mut video = Encoder::spawn_pieces(dir, lengths, size, size, 30, encoder, None, &Tuning::default())?;
            for n in first..first + lengths.iter().sum::<u32>() {
                video.write_frame(&vec![grey(n); (size * size * 4) as usize])?;
            }
            video.finish()
        };
        let mut tried = 0;
        for encoder in ["libx264", "libx265", default_h264_encoder()] {
            assert!(joins(encoder));
            let dir = out(&format!("100% of 'it' {encoder}"));
            let lengths = [31, 7, 30, 12];
            if encode(&dir, encoder, &lengths, 0).is_err() {
                continue; // not in this FFmpeg, or no such hardware
            }
            tried += 1;
            assert!(cut_right(&dir, &lengths, 30).unwrap(), "{encoder}");
            assert!(!cut_right(&dir, &[30, 8, 30, 12], 30).unwrap() && !cut_right(&dir, &[38, 42], 30).unwrap());
            // Piece 1 again, on its own.
            encode(&dir.join("again"), encoder, &[7], 31).unwrap();
            let mut files: Vec<PathBuf> = (0..4).map(|i| dir.join(piece_name(i))).collect();
            files[1] = dir.join("again").join(piece_name(0));
            let whole = dir.join("whole.mp4");
            join(&files, &dir.join("list.txt"), &whole, 80).unwrap();
            let raw = Command::new("ffmpeg").args(["-v", "error", "-i"]).arg(&whole).args(["-vf", "scale=1:1,format=rgb24", "-f", "rawvideo", "-"]).output().unwrap().stdout;
            let got: Vec<u8> = raw.chunks(3).map(|p| p[0]).collect();
            assert_eq!(got.len(), 80, "{encoder}");
            assert!(got.iter().enumerate().all(|(n, &v)| v.abs_diff(grey(n as u32)) < 2 + u8::from(encoder.ends_with("toolbox"))), "{encoder}: {got:?}");
            // A piece gone: an error, not a shorter video.
            files.remove(2);
            assert!(join(&files, &dir.join("list.txt"), &whole, 80).unwrap_err().contains("50 frames instead of 80"));
            files.push(dir.join("gone.mp4"));
            assert!(join(&files, &dir.join("list.txt"), &whole, 80).is_err());
            std::fs::remove_dir_all(dir).unwrap();
        }
        assert!(tried > 0, "no H.264 encoder to test with");
        assert!(!joins("mpeg4") && !joins("prores_videotoolbox") && !joins("libvpx-vp9"));
    }

    #[test]
    fn nvenc_converts_colours_itself() {
        assert!(gpu_converts("h264_nvenc") && gpu_converts("hevc_nvenc"));
        assert!(!gpu_converts("libx264") && !gpu_converts("mpeg4") && !gpu_converts("h264_videotoolbox"));
    }

    #[test]
    fn resizes_frames_to_the_video_size() {
        assert_eq!(scale_filter(None), None);
        assert_eq!(scale_filter(Some((540, 960))).as_deref(), Some("scale=540:960:flags=lanczos"));
        let path = out("scaled.mp4");
        // 32x32 frames in, a 16x16 video out.
        let mut video = Encoder::spawn(&path, 32, 32, 30, "mpeg4", Some((16, 16)), &Tuning::default()).unwrap();
        for v in 0..3u8 {
            video.write_frame(&[v * 80; 32 * 32 * 4]).unwrap();
        }
        video.finish().unwrap();
        let size = Command::new("ffprobe").args(["-v", "error", "-show_entries", "stream=width,height", "-of", "csv=p=0"]).arg(&path).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&size.stdout).trim(), "16,16");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn reports_ffmpeg_failures() {
        // ffmpeg rejects the encoder and exits; finish reports its exit status. (The small write
        // may or may not land before it exits, so its result is not checked.)
        let mut video = Encoder::spawn(&out("bad.mp4"), 16, 16, 30, "no-such-encoder", None, &Tuning::default()).unwrap();
        let _ = video.write_frame(&[0; 16 * 16 * 4]);
        assert!(video.finish().unwrap_err().starts_with("ffmpeg exited with"));
        // ffmpeg may read some input before it gives up, but once it has exited writing fails.
        let mut video = Encoder::spawn(&out("bad.mp4"), 1024, 1024, 30, "no-such-encoder", None, &Tuning::default()).unwrap();
        let frame = vec![0; 1024 * 1024 * 4];
        let error = (0..100).find_map(|_| video.write_frame(&frame).err()).expect("writing never failed");
        assert!(error.starts_with("ffmpeg stopped reading frames"), "{error}");
    }

    #[test]
    fn tuning_picks_rate_arguments() {
        let t = Tuning::default();
        assert_eq!(t.args("libx264").unwrap(), ["-crf", "18"]);
        assert_eq!(t.args("h264_nvenc").unwrap(), ["-rc", "vbr", "-cq", "18", "-b:v", "0"]);
        let rate = Tuning { bitrate: Some("40M".into()), preset: Some("slow".into()), ..Tuning::default() };
        assert_eq!(rate.args("h264_nvenc").unwrap(), ["-b:v", "40M", "-preset", "slow"]);
        assert!(Tuning { bitrate: Some("1M".into()), quality: Some(20), ..Tuning::default() }.args("libx264").is_err());
        assert!(Tuning { quality: Some(52), ..Tuning::default() }.args("libx264").is_err());
    }

    #[test]
    fn default_encoder_is_hardware() {
        assert!(["h264_videotoolbox", "h264_nvenc"].contains(&default_h264_encoder()));
    }
}
