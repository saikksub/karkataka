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
        let mut child = command
            .arg(out)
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
