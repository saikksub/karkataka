//! A browser kept open between commands, so a still does not wait for Chromium to start.
//!
//! The first still starts a copy of this executable in the background. It starts Chromium once,
//! listens on a socket in `~/.karka/run/`, and answers one job at a time, as a render worker does
//! (see `worker`), each in a new page with a profile of its own. It quits after some idle minutes.
//!
//! It is only ever a shortcut: when it is busy, gone or cannot start, `render` gives `None` and the
//! caller starts a browser of its own.

use super::{Job, browser, worker};
use std::fs::File;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Write;
use std::net::Shutdown;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::sync_channel;
use std::time::{Duration, Instant};

/// How long an unused browser stays open. `KARKA_KEEP_BROWSER_SECS` changes it; 0 keeps none.
const IDLE: Duration = Duration::from_secs(300);
/// How long to wait for a new one to start.
const START_TIMEOUT: Duration = Duration::from_secs(10);
/// An open browser that sends nothing for this long is stuck: a frame fails after 10 s by itself.
const SILENCE: Duration = Duration::from_secs(30);

const GPU: &str = "browser-gpu";
const CPU: &str = "browser-cpu";

/// Is this process (its `WORKER_ENV`) a kept browser, and does it paint on the GPU?
pub(super) fn role(value: &str) -> Option<bool> {
    match value {
        GPU => Some(true),
        CPU => Some(false),
        _ => None,
    }
}

fn idle() -> Duration {
    std::env::var("KARKA_KEEP_BROWSER_SECS").ok().and_then(|s| s.parse().ok()).map_or(IDLE, Duration::from_secs)
}

/// The socket of the browser that paints this way, for this very build of karka: a new build must
/// not get pictures from an old one.
fn socket(gpu: bool) -> Option<PathBuf> {
    let exe = std::env::current_exe().and_then(std::fs::canonicalize).ok()?;
    let mut hasher = DefaultHasher::new();
    (&exe, std::fs::metadata(&exe).and_then(|m| m.modified()).ok()?, gpu).hash(&mut hasher);
    let home = std::env::var_os("KARKA_HOME").map(PathBuf::from).or_else(|| Some(std::env::home_dir()?.join(".karka")))?;
    let dir = home.join("run");
    // For this user only: whoever can open the socket can have any file drawn.
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir).ok()?;
    Some(dir.join(format!("{:016x}", hasher.finish())))
}

/// Render `job` in the kept browser, starting one if there is none. `None`: it could not be used.
pub(super) fn render(job: &Job, mut on_frame: impl FnMut(u32, &[u8]) -> Result<(), String>) -> Option<Result<(), String>> {
    if idle().is_zero() {
        return None;
    }
    let socket = socket(job.gpu)?;
    let mut stream = UnixStream::connect(&socket).ok().or_else(|| start(job.gpu, &socket))?;
    stream.set_read_timeout(Some(SILENCE)).ok()?;
    worker::write_job(&mut stream, job, 0, 1).ok()?;
    stream.shutdown(Shutdown::Write).ok()?;
    let inbox = worker::read_records(stream, job);
    for due in 0..job.frames {
        match inbox.recv() {
            Ok(Ok((n, pixels))) if n == due => {
                if let Err(e) = on_frame(n, &pixels) {
                    return Some(Err(e));
                }
            }
            Ok(Err(error)) => return Some(Err(error)), // the page's own error
            _ => return None,
        }
    }
    Some(Ok(()))
}

/// Start a browser that outlives this command, and connect to it.
fn start(gpu: bool, socket: &PathBuf) -> Option<UnixStream> {
    let mut child = Command::new(std::env::current_exe().ok()?)
        .env(worker::WORKER_ENV, if gpu { GPU } else { CPU })
        // Nothing of this command's: a caller waiting for its output to end must not wait for the browser.
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .current_dir("/")
        .process_group(0)
        .spawn()
        .ok()?;
    let started = Instant::now();
    while started.elapsed() < START_TIMEOUT {
        if let Ok(stream) = UnixStream::connect(socket) {
            return Some(stream);
        }
        if !matches!(child.try_wait(), Ok(None)) {
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = child.kill();
    None
}

/// Close the kept browsers that are not at work.
pub(super) fn close() {
    for socket in [true, false].into_iter().filter_map(socket) {
        if let Ok(mut stream) = UnixStream::connect(socket) {
            let _ = stream.write_all(QUIT.as_bytes());
        }
    }
}

/// Sent in place of a job.
const QUIT: &str = "quit\n";

/// The kept browser's side: answer jobs until none comes for a while.
pub(super) fn serve(gpu: bool) -> i32 {
    let Some(socket) = socket(gpu) else { return 1 };
    // One per socket. The lock goes with the process, so a socket file without one is a dead browser's.
    let Ok(lock) = File::create(socket.with_extension("lock")) else { return 1 };
    if lock.try_lock().is_err() {
        return 1;
    }
    let _ = std::fs::remove_file(&socket);
    let served = browser::with_chromium(gpu, || -> std::io::Result<()> {
        let listener = UnixListener::bind(&socket)?;
        let busy = Arc::new(AtomicBool::new(false));
        let (tx, rx) = sync_channel::<UnixStream>(1);
        let taken = busy.clone();
        std::thread::spawn(move || {
            // Whoever comes while a job runs is hung up on, and starts a browser of its own.
            for stream in listener.incoming().flatten() {
                if !taken.swap(true, Ordering::SeqCst) && tx.send(stream).is_err() {
                    return;
                }
            }
        });
        loop {
            match rx.recv_timeout(idle()) {
                Ok(stream) => {
                    if !answer(&stream)? {
                        break;
                    }
                    busy.store(false, Ordering::SeqCst);
                }
                // Unless a job came in this very moment.
                Err(_) if !busy.swap(true, Ordering::SeqCst) => break,
                Err(_) => {}
            }
        }
        Ok(())
    });
    let _ = std::fs::remove_file(&socket);
    i32::from(!matches!(served, Ok(Ok(()))))
}

/// Answer one connection. `false`: it asked to quit.
fn answer(stream: &UnixStream) -> std::io::Result<bool> {
    let mut start = [0; QUIT.len()];
    stream.set_read_timeout(Some(SILENCE))?;
    let mut from = stream;
    // A job is longer than this; one that is not is nobody's.
    if std::io::Read::read_exact(&mut from, &mut start).is_err() {
        return Ok(true);
    }
    if start == QUIT.as_bytes() {
        return Ok(false);
    }
    worker::answer(std::io::Read::chain(&start[..], from), stream, |job, first, step, send| browser::render_page(job, first, step, send));
    Ok(true)
}
