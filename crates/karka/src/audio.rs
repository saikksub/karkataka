//! Audio for rendered videos: mix clips with FFmpeg and mux them into the video file.

use std::path::Path;
use std::process::Command;

/// One sound in the video. Times are in seconds.
#[derive(Debug, Clone, PartialEq)]
pub struct Clip {
    /// File path or URL, anything `ffmpeg -i` opens.
    pub src: String,
    /// When it starts in the video.
    pub at: f64,
    /// Seconds cut from the start of the source.
    pub skip: f64,
    /// How long it plays.
    pub duration: f64,
    /// 1 is unchanged.
    pub volume: f64,
}

/// Mix `clips` and mux them into `video` as AAC, replacing the file. The video stream is copied,
/// not re-encoded. Clips play over each other at their own volumes (no automatic lowering).
pub fn add_audio(video: &Path, clips: &[Clip]) -> Result<(), String> {
    mux(&crate::encode::ffmpeg(), video, clips)
}

/// From this many clips on, the mix is made in time windows (`mux_windowed`).
const WINDOWED_FROM: usize = 64;
/// Length of one window, in seconds.
const WINDOW_SECS: f64 = 30.0;
/// Sample rate of the windowed mix.
const RATE: f64 = 48000.0;

/// `add_audio` with `ffmpeg` as the program to run, so tests can make it fail.
fn mux(ffmpeg: &Path, video: &Path, clips: &[Clip]) -> Result<(), String> {
    if clips.is_empty() {
        return Ok(());
    }
    if clips.len() >= WINDOWED_FROM {
        return mux_windowed(ffmpeg, video, clips, WINDOW_SECS);
    }
    mux_single(ffmpeg, video, clips)
}

/// Mix every clip in one ffmpeg pass. Each clip is delayed to its start with silence, so a clip at
/// minute 40 is a 40-minute stream: fine for a few clips, very slow for hundreds in a long video.
fn mux_single(ffmpeg: &Path, video: &Path, clips: &[Clip]) -> Result<(), String> {
    let name = video.file_name().unwrap_or_default().to_string_lossy();
    // A sibling, so the rename stays on one filesystem; it keeps the extension, which ffmpeg reads.
    let tmp = video.with_file_name(format!(".mux-{name}"));
    let mut ffmpeg = Command::new(ffmpeg);
    ffmpeg.args(["-y", "-hide_banner", "-loglevel", "error", "-i"]).arg(video);
    for clip in clips {
        ffmpeg.args(["-i", &clip.src]);
    }
    ffmpeg.args(["-filter_complex", &filter(clips), "-map", "0:v", "-map", "[mix]", "-c:v", "copy", "-c:a", "aac", "-b:a", "192k"]);
    let output = ffmpeg.arg(&tmp).output().map_err(|e| format!("cannot start ffmpeg ({e}); install it and put it on PATH"))?;
    if !output.status.success() {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("ffmpeg could not add the audio: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    std::fs::rename(&tmp, video).map_err(|e| format!("cannot replace {}: {e}", video.display()))
}

/// Seconds to a sample count at `RATE`. Every cut uses this one rounding, so a clip split between
/// two windows continues on the very next sample.
fn samples(secs: f64) -> u64 {
    (secs.max(0.0) * RATE).round() as u64
}

/// Mix in windows of `window` seconds, several at a time, then join them. A window only holds the
/// clips that sound in it, each delayed from the window's start, so the work grows with the video's
/// length, not with its length times its number of clips. Windows are 48 kHz stereo float WAVs
/// (no clipping between the steps), cut on exact sample counts, and joined end to end.
fn mux_windowed(ffmpeg: &Path, video: &Path, clips: &[Clip], window: f64) -> Result<(), String> {
    let name = video.file_name().unwrap_or_default().to_string_lossy();
    let dir = video.with_file_name(format!(".mix-{name}"));
    let tmp = video.with_file_name(format!(".mux-{name}"));
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let result = (|| {
        let total = clips.iter().map(|c| samples(c.at + c.duration)).max().unwrap_or(0).max(1);
        let step = samples(window).max(1);
        let count = total.div_ceil(step);
        let parts: Vec<std::path::PathBuf> = (0..count).map(|k| dir.join(format!("{k:06}.wav"))).collect();
        let next = std::sync::atomic::AtomicU64::new(0);
        let failed = std::sync::Mutex::new(None::<String>);
        let threads = std::thread::available_parallelism().map_or(2, |n| n.get() as u64).min(count);
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| loop {
                    let k = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if k >= count || failed.lock().unwrap().is_some() {
                        break;
                    }
                    let from = k * step;
                    if let Err(e) = mix_window(ffmpeg, clips, from, (from + step).min(total), &parts[k as usize]) {
                        failed.lock().unwrap().get_or_insert(e);
                    }
                });
            }
        });
        if let Some(e) = failed.into_inner().unwrap() {
            return Err(e);
        }
        let list = dir.join("parts.txt");
        let text: String = parts.iter().map(|p| format!("file '{}'\n", p.file_name().unwrap().to_string_lossy().replace('\'', "'\\''"))).collect();
        std::fs::write(&list, text).map_err(|e| format!("cannot write {}: {e}", list.display()))?;
        let output = Command::new(ffmpeg)
            .args(["-y", "-hide_banner", "-loglevel", "error", "-i"])
            .arg(video)
            .args(["-f", "concat", "-safe", "0", "-i"])
            .arg(&list)
            .args(["-map", "0:v", "-map", "1:a", "-c:v", "copy", "-c:a", "aac", "-b:a", "192k"])
            .arg(&tmp)
            .output()
            .map_err(|e| format!("cannot start ffmpeg ({e}); install it and put it on PATH"))?;
        if !output.status.success() {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("ffmpeg could not add the audio: {}", String::from_utf8_lossy(&output.stderr).trim()));
        }
        std::fs::rename(&tmp, video).map_err(|e| format!("cannot replace {}: {e}", video.display()))
    })();
    let _ = std::fs::remove_dir_all(&dir);
    result
}

/// Mix samples `[from, to)` of the video into `out`: silence of exactly that length, plus the part of
/// each clip that sounds in it. `pan` makes every clip stereo: a mono clip plays at its full level in
/// both channels (ffmpeg's own mono to stereo lowers each channel by 3 dB), a stereo clip is unchanged.
fn mix_window(ffmpeg: &Path, clips: &[Clip], from: u64, to: u64, out: &Path) -> Result<(), String> {
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-y", "-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo"]);
    let mut graph = format!("[0:a]atrim=end_sample={}[base];", to - from);
    let mut inputs = String::from("[base]");
    let mut n = 0;
    for c in clips {
        let (start, stop) = (samples(c.at), samples(c.at + c.duration));
        if stop <= from || start >= to {
            continue;
        }
        let (a, b) = (start.max(from), stop.min(to));
        // Positions in the clip's own samples, counted from the start of its source.
        let first = samples(c.skip) + (a - start);
        let last = first + (b - a);
        cmd.args(["-i", &c.src]);
        n += 1;
        graph += &format!(
            "[{n}:a]aresample=48000,pan=stereo|FL=FL+FC|FR=FR+FC,aformat=sample_fmts=fltp,atrim=start_sample={first}:end_sample={last},asetpts=PTS-STARTPTS,volume={},adelay=delays={}S:all=1[c{n}];",
            c.volume,
            a - from,
        );
        inputs += &format!("[c{n}]");
    }
    graph += &format!("{inputs}amix=inputs={}:normalize=0:duration=first,asetpts=N/SR/TB[mix]", n + 1);
    let output = cmd
        .args(["-filter_complex", &graph, "-map", "[mix]", "-c:a", "pcm_f32le"])
        .arg(out)
        .output()
        .map_err(|e| format!("cannot start ffmpeg ({e}); install it and put it on PATH"))?;
    if !output.status.success() {
        return Err(format!("ffmpeg could not add the audio: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    Ok(())
}

/// Input `i + 1` is clip `i` (input 0 is the video): cut, set its volume, delay it to its start,
/// then mix them all into `[mix]`.
fn filter(clips: &[Clip]) -> String {
    let mut graph = String::new();
    for (i, c) in clips.iter().enumerate() {
        graph += &format!(
            "[{}:a]atrim=start={}:duration={},asetpts=PTS-STARTPTS,volume={},adelay=delays={}:all=1[a{i}];",
            i + 1,
            c.skip,
            c.duration,
            c.volume,
            c.at * 1000.0,
        );
    }
    let inputs: String = (0..clips.len()).map(|i| format!("[a{i}]")).collect();
    // normalize=0: amix would otherwise divide every clip's volume by the number of clips.
    // asetpts: a clip cut mid-buffer (skip > 0) leaves amix stamping its output a sample apart,
    // which the MP4 reads as a track a few ms long; number the samples afresh from 0 instead.
    graph + &format!("{inputs}amix=inputs={}:normalize=0,asetpts=N/SR/TB[mix]", clips.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn clip(src: &str, at: f64, skip: f64, duration: f64, volume: f64) -> Clip {
        Clip { src: src.into(), at, skip, duration, volume }
    }

    fn tmp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("karka-media-test-{}-{name}", std::process::id()))
    }

    /// Make a test file with ffmpeg's built-in sources.
    fn lavfi(source: &str, out: &Path) {
        let ok = Command::new("ffmpeg")
            .args(["-y", "-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", source])
            .arg(out)
            .status()
            .unwrap()
            .success();
        assert!(ok, "{source}");
    }

    /// `codec_type,duration` of each stream.
    fn streams(path: &Path) -> Vec<(String, f64)> {
        let out = Command::new("ffprobe")
            .args(["-v", "error", "-show_entries", "stream=codec_type,duration", "-of", "csv=p=0"])
            .arg(path)
            .output()
            .unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        text.lines()
            .map(|l| {
                let (kind, secs) = l.split_once(',').unwrap();
                (kind.to_string(), secs.parse().unwrap())
            })
            .collect()
    }

    #[test]
    fn builds_one_filter_for_all_clips() {
        let clips = [clip("a.wav", 1.5, 0.0, 2.0, 1.0), clip("b.wav", 0.0, 0.25, 0.5, 0.3)];
        assert_eq!(
            filter(&clips),
            "[1:a]atrim=start=0:duration=2,asetpts=PTS-STARTPTS,volume=1,adelay=delays=1500:all=1[a0];\
             [2:a]atrim=start=0.25:duration=0.5,asetpts=PTS-STARTPTS,volume=0.3,adelay=delays=0:all=1[a1];\
             [a0][a1]amix=inputs=2:normalize=0,asetpts=N/SR/TB[mix]"
        );
    }

    #[test]
    fn muxes_mixed_clips_into_the_video() {
        let (video, tone) = (tmp("v.mp4"), tmp("tone.wav"));
        lavfi("testsrc=size=64x64:rate=30:duration=3", &video);
        lavfi("sine=frequency=440:duration=1", &tone);
        let src = tone.to_string_lossy();
        // The later clip ends at 2.5 s: the audio track is that long, the video keeps its 3 s.
        add_audio(&video, &[clip(&src, 0.0, 0.0, 1.0, 1.0), clip(&src, 2.0, 0.5, 0.5, 0.5)]).unwrap();
        let got = streams(&video);
        assert_eq!(got.iter().map(|s| s.0.as_str()).collect::<Vec<_>>(), ["video", "audio"]);
        assert!((got[0].1 - 3.0).abs() < 0.05, "{got:?}");
        assert!((got[1].1 - 2.5).abs() < 0.05, "{got:?}");
        // No clips: the file is left alone.
        add_audio(&video, &[]).unwrap();
        assert_eq!(streams(&video).len(), 2);
        std::fs::remove_file(video).unwrap();
        std::fs::remove_file(tone).unwrap();
    }

    /// Seconds where sound starts after silence, and the peak level in dB.
    fn listen(path: &Path) -> (Vec<f64>, f64) {
        let out = Command::new("ffmpeg")
            .args(["-hide_banner", "-i"])
            .arg(path)
            .args(["-af", "silencedetect=noise=-40dB:d=0.05,volumedetect", "-f", "null", "-"])
            .output()
            .unwrap();
        let log = String::from_utf8(out.stderr).unwrap();
        let after = |key: &str| -> Vec<f64> {
            log.split(key).skip(1).map(|t| t.trim().split([' ', '\n', '|']).next().unwrap().parse().unwrap()).collect()
        };
        (after("silence_end:"), after("max_volume:")[0])
    }

    #[test]
    fn places_clips_at_their_time_with_their_volume() {
        let (video, beep) = (tmp("t.mp4"), tmp("beep.wav"));
        lavfi("testsrc=size=64x64:rate=30:duration=4", &video);
        // 0.5 s of silence, then 0.5 s of tone: skipping 0.5 s starts a clip right on the tone.
        lavfi("sine=frequency=440:duration=1,volume=enable='lt(t,0.5)':volume=0", &beep);
        let src = beep.to_string_lossy();
        add_audio(&video, &[clip(&src, 1.0, 0.5, 0.25, 1.0), clip(&src, 2.0, 0.0, 1.0, 1.0)]).unwrap();
        // Before amix's output was renumbered, a first clip with a skip made this track 0.008 s long.
        let audio_secs = streams(&video)[1].1;
        assert!((audio_secs - 3.0).abs() < 0.05, "audio track is {audio_secs} s");
        let (starts, _) = listen(&video);
        // Clip 1 starts on the tone at 1.0 s; clip 2 plays its silent half first, so its tone starts at 2.5 s.
        // (The test tone becomes audible ~10 ms after 0.5 s.)
        assert_eq!(starts.len(), 2, "{starts:?}");
        assert!((starts[0] - 1.0).abs() < 0.02 && (starts[1] - 2.5).abs() < 0.02, "{starts:?}");

        // The same clip at volume 0.5 peaks 6 dB lower than at 1.
        let peak = |volume| {
            let out = tmp(&format!("vol-{volume}.mp4"));
            lavfi("testsrc=size=64x64:rate=30:duration=2", &out);
            add_audio(&out, &[clip(&src, 0.0, 0.0, 1.0, volume)]).unwrap();
            let db = listen(&out).1;
            std::fs::remove_file(out).unwrap();
            db
        };
        let (loud, soft) = (peak(1.0), peak(0.5));
        assert!((loud - soft - 6.0).abs() < 0.5, "loud {loud} dB, soft {soft} dB");
        std::fs::remove_file(video).unwrap();
        std::fs::remove_file(beep).unwrap();
    }

    /// The audio track's first channel as f32 samples at 48 kHz (not a downmix, which would hide a
    /// level change between a mono and a stereo track).
    fn pcm(path: &Path) -> Vec<f32> {
        let out = Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-i"])
            .arg(path)
            .args(["-vn", "-af", "pan=mono|c0=c0", "-ar", "48000", "-f", "f32le", "-"])
            .output()
            .unwrap();
        out.stdout.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect()
    }

    #[test]
    fn windowed_mix_matches_one_pass() {
        // The windowed video uses a relative path, as `karka render --out out/x.mp4` does.
        let win = PathBuf::from(format!(".karka-media-test-{}-win.mp4", std::process::id()));
        let (one, tone, beep) = (tmp("one.mp4"), tmp("wtone.wav"), tmp("wbeep.wav"));
        lavfi("testsrc=size=64x64:rate=30:duration=5", &one);
        std::fs::copy(&one, &win).unwrap();
        lavfi("sine=frequency=330:duration=2,aformat=channel_layouts=mono", &tone);
        lavfi("sine=frequency=880:duration=0.3", &beep);
        let (t, b) = (tone.to_string_lossy(), beep.to_string_lossy());
        // Clips that cross the 1 s window edges, one with a skip, overlapping, at different volumes.
        let clips = [
            clip(&t, 0.3, 0.0, 1.5, 0.8),
            clip(&b, 0.9, 0.0, 0.3, 0.5),
            clip(&t, 1.95, 0.4, 1.2, 1.0),
            clip(&b, 2.99, 0.05, 0.2, 0.7),
            clip(&t, 3.2, 0.0, 1.3, 0.3),
        ];
        mux_single(Path::new("ffmpeg"), &one, &clips).unwrap();
        mux_windowed(Path::new("ffmpeg"), &win, &clips, 1.0).unwrap();
        let (a, b) = (pcm(&one), pcm(&win));
        assert!((a.len() as i64 - b.len() as i64).abs() < 2048, "{} vs {} samples", a.len(), b.len());
        // Same sound to within AAC noise: the error is far below the signal.
        let n = a.len().min(b.len());
        let err: f64 = (0..n).map(|i| f64::from(a[i] - b[i]).powi(2)).sum::<f64>() / n as f64;
        let sig: f64 = (0..n).map(|i| f64::from(a[i]).powi(2)).sum::<f64>() / n as f64;
        assert!(10.0 * (sig / err).log10() > 30.0, "signal to error {} dB", 10.0 * (sig / err).log10());
        assert!(!win.with_file_name(format!(".mix-{}", win.file_name().unwrap().to_string_lossy())).exists());
        for f in [one, win, tone, beep] {
            std::fs::remove_file(f).unwrap();
        }
    }

    #[test]
    fn reports_ffmpeg_failures_and_leaves_the_video() {
        let video = tmp("keep.mp4");
        lavfi("testsrc=size=64x64:rate=30:duration=1", &video);
        let error = add_audio(&video, &[clip("/nonexistent.wav", 0.0, 0.0, 1.0, 1.0)]).unwrap_err();
        assert!(error.starts_with("ffmpeg could not add the audio:") && error.contains("nonexistent"), "{error}");
        assert_eq!(streams(&video).len(), 1, "video untouched");
        assert!(!video.with_file_name(format!(".mux-{}", video.file_name().unwrap().to_string_lossy())).exists());
        std::fs::remove_file(video).unwrap();
    }

    #[test]
    fn reports_a_missing_ffmpeg_and_a_missing_output() {
        let clips = [clip("a.wav", 0.0, 0.0, 1.0, 1.0)];
        let error = mux(Path::new("/nonexistent/ffmpeg"), Path::new("v.mp4"), &clips).unwrap_err();
        assert!(error.starts_with("cannot start ffmpeg"), "{error}");
        // `true` exits 0 without writing the muxed file, so there is nothing to put in place.
        let error = mux(Path::new("true"), &tmp("never.mp4"), &clips).unwrap_err();
        assert!(error.starts_with("cannot replace"), "{error}");
    }
}

/// Time a mix of a clip list: `KARKA_BENCH_CLIPS` is a file of `src<TAB>at<TAB>skip<TAB>duration<TAB>volume`
/// lines, `KARKA_BENCH_VIDEO` the video to add them to, `KARKA_BENCH_SINGLE=1` for the one-pass mix.
/// `cargo test --release -p karka --lib bench_mix -- --ignored --nocapture`
#[cfg(test)]
#[test]
#[ignore]
fn bench_mix() {
    let list = std::fs::read_to_string(std::env::var("KARKA_BENCH_CLIPS").unwrap()).unwrap();
    let clips: Vec<Clip> = list
        .lines()
        .map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            Clip { src: f[0].into(), at: f[1].parse().unwrap(), skip: f[2].parse().unwrap(), duration: f[3].parse().unwrap(), volume: f[4].parse().unwrap() }
        })
        .collect();
    let video = std::path::PathBuf::from(std::env::var("KARKA_BENCH_VIDEO").unwrap());
    let started = std::time::Instant::now();
    if std::env::var("KARKA_BENCH_SINGLE").is_ok() {
        mux_single(&crate::encode::ffmpeg(), &video, &clips).unwrap();
    } else {
        mux_windowed(&crate::encode::ffmpeg(), &video, &clips, WINDOW_SECS).unwrap();
    }
    eprintln!("{} clips mixed in {:.1} s", clips.len(), started.elapsed().as_secs_f64());
}
