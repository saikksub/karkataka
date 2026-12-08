//! What the engine puts into the page and reads back out of it: the data URL it loads, and the
//! hidden marker row that tells which frame a paint shows.
//!
//! Chromium can paint an older frame, sometimes several begin frames late. So each paint says
//! which frame it shows: the view is one row taller than the video, and that hidden row holds
//! black/white marker cells with the frame number, set in the same JavaScript task as
//! `__setFrame(n)`. A paint is accepted only when its marker reads `n`; the row is cropped off.

/// Marker cells in the extra bottom row: 24 bits of frame number (16 million frames: days of
/// video), then a white and a black cell that confirm the row was drawn at all.
pub(crate) const MARKER_CELL: usize = 4;
pub(crate) const MARKER_BITS: usize = 24;
/// The row is `MARKER_BITS + 2` cells wide, so the video must be at least this many px wide.
pub(crate) const MARKER_WIDTH: usize = (MARKER_BITS + 2) * MARKER_CELL;

/// Creates the marker row and `__karkaFrame(n)`, which applies frame `n` (waiting for it when
/// `__setFrame` returns a promise) and then sets the marker. `{H}` is the video height. A page that
/// is not ready at load (it compiles its scenes first) sets `window.__karkaReady` to a promise.
const MARKER_SCRIPT: &str = r##"(() => {
  const row = document.createElement("div");
  row.style.cssText = "position:fixed;left:0;top:{H}px;height:{ROW}px;display:flex;z-index:2147483647;pointer-events:none";
  const cells = [];
  for (let i = 0; i < {CELLS}; i++) {
    const c = document.createElement("div");
    c.style.cssText = "width:{CELL}px;height:{ROW}px;background:" + (i === {CELLS} - 1 ? "#000" : "#fff");
    row.appendChild(c);
    cells.push(c);
  }
  document.documentElement.appendChild(row);
  window.__karkaFrame = (n) =>
    Promise.resolve(window.__karkaReady).then(() => window.__setFrame(n)).then(() => {
      for (let i = 0; i < {BITS}; i++) cells[i].style.background = (n >> i) & 1 ? "#fff" : "#000";
      console.log("__karka_ready:" + n);
    });
})();"##;

/// The script to run once the page has loaded, for a video `height` px tall.
#[cfg(test)]
pub(crate) fn marker_script(height: u32) -> String {
    marker_script_at(f64::from(height), 1, MARKER_CELL as u32)
}

/// The marker script with the row at `top` CSS px, `row` CSS px tall, with cells `cell` CSS px
/// wide (taller and wider when the page is zoomed below 1, see `Geometry`).
pub(crate) fn marker_script_at(top: f64, row: u32, cell: u32) -> String {
    MARKER_SCRIPT.replace("{H}", &top.to_string()).replace("{ROW}", &row.to_string()).replace("{CELLS}", &(MARKER_BITS + 2).to_string()).replace("{CELL}", &cell.to_string()).replace("{BITS}", &MARKER_BITS.to_string())
}

/// Logged when the page has drawn frame `n` into the DOM (and its marker): the engine asks
/// Chromium to paint only then, so the paint shows that frame and is not wasted on the last one.
pub(crate) const READY_PREFIX: &str = "__karka_ready:";
/// Console messages starting with this carry the page's report (see `report_script`).
pub(crate) const REPORT_PREFIX: &str = "__karka_report:";
/// Logged just before the page makes its report: the page is busy listing its audio over every
/// frame, which can take a while on a long video, so the engine waits longer (`REPORT_TIMEOUT`).
pub(crate) const REPORTING_PREFIX: &str = "__karka_reporting:";
/// A console message starting with this stops the render with the rest as the error (a scene
/// that does not compile, a module that throws).
pub(crate) const ERROR_PREFIX: &str = "__karka_error:";

/// Run once after load, before frame 0: logs `window.__karkaReport()` (a string the page builds,
/// such as its audio clips) for the engine to pick up. Pages without it log nothing.
pub(crate) const REPORT_SCRIPT: &str = r#"Promise.resolve(window.__karkaReady).then(() => {
  if (!window.__karkaReport) return;
  console.log("__karka_reporting:");
  let report;
  try { report = String(window.__karkaReport()); } catch (e) { report = JSON.stringify({ error: String(e) }); }
  console.log("__karka_report:" + report);
}, () => {});"#;

/// The script that starts frame `n`.
pub(crate) fn frame_script(n: u32) -> String {
    format!("window.__karkaFrame({n})")
}

/// Frame number in the marker row of a BGRA paint, if the row is drawn. The paint is `width` px
/// wide with `height` px of video above the marker row, which is `scale` px tall (a device scale
/// factor of `scale` paints each CSS px as `scale` x `scale` px, so the marker's 4 x 1 CSS px
/// cells are `4 * scale` x `scale`).
#[cfg(test)]
pub(crate) fn read_marker(pixels: &[u8], width: usize, height: usize, scale: usize) -> Option<u32> {
    read_marker_at(pixels, width, height + scale / 2, (MARKER_CELL * scale) as f64)
}

/// The marker read from device px row `y`, with cells `cell_px` device px wide (a fraction when
/// painted small): each cell is read at the px around its middle.
pub(crate) fn read_marker_at(pixels: &[u8], width: usize, y: usize, cell_px: f64) -> Option<u32> {
    let row = &pixels[y * width * 4..(y + 1) * width * 4];
    let cell = |i: usize| -> Option<bool> {
        let at = (((i as f64 + 0.5) * cell_px).floor() as usize) * 4;
        match row[at..at + 4] {
            [b, g, r, 255] if b < 16 && g < 16 && r < 16 => Some(false),
            [b, g, r, 255] if b > 239 && g > 239 && r > 239 => Some(true),
            _ => None,
        }
    };
    if !cell(MARKER_BITS)? || cell(MARKER_BITS + 1)? {
        return None;
    }
    (0..MARKER_BITS).try_fold(0, |n, i| Some(n | (u32::from(cell(i)?) << i)))
}

/// A `data:` URL holding `html`. Such a page cannot load local files; use `file_url` for that.
pub fn data_url(html: &str) -> String {
    escape("data:text/html;charset=utf-8,", html, b".-_~")
}

/// The `file://` URL of `path` (made absolute). A page loaded from a file can load other local
/// files, such as images and video frames.
pub fn file_url(path: &std::path::Path) -> String {
    // `absolute` fails only for an empty path, which no page has.
    let path = std::path::absolute(path).unwrap_or_default();
    escape("file://", &path.to_string_lossy(), b".-_~/")
}

/// `prefix` then `text`, percent-encoding every byte except ASCII letters, digits and `keep`.
fn escape(prefix: &str, text: &str, keep: &[u8]) -> String {
    let mut url = String::from(prefix);
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || keep.contains(&b) {
            url.push(b as char);
        } else {
            url.push_str(&format!("%{b:02X}"));
        }
    }
    url
}

#[test]
fn file_url_escapes_paths() {
    assert_eq!(file_url(std::path::Path::new("/a b/c#.html")), "file:///a%20b/c%23.html");
    assert!(file_url(std::path::Path::new("x.html")).starts_with("file:///"), "made absolute");
}

#[test]
fn data_url_escapes_markup() {
    assert_eq!(data_url("<b>a b#</b>"), "data:text/html;charset=utf-8,%3Cb%3Ea%20b%23%3C%2Fb%3E");
}

#[test]
fn reads_marker_row() {
    let (w, h) = (MARKER_WIDTH, 2);
    let mut px = vec![0u8; w * (h + 1) * 4];
    let set = |px: &mut Vec<u8>, i: usize, white: bool| {
        let v = if white { 255 } else { 0 };
        for x in i * MARKER_CELL..(i + 1) * MARKER_CELL {
            let at = (h * w + x) * 4;
            px[at..at + 4].copy_from_slice(&[v, v, v, 255]);
        }
    };
    // Not drawn yet (transparent): no frame.
    assert_eq!(read_marker(&px, w, h, 1), None);
    for i in 0..MARKER_BITS {
        set(&mut px, i, [1, 4].contains(&i));
    }
    // Sentinels swapped: the row is not trusted.
    set(&mut px, MARKER_BITS, false);
    set(&mut px, MARKER_BITS + 1, true);
    assert_eq!(read_marker(&px, w, h, 1), None);
    set(&mut px, MARKER_BITS, true);
    set(&mut px, MARKER_BITS + 1, false);
    assert_eq!(read_marker(&px, w, h, 1), Some(0b10010));
    // A frame number past what 16 bits could hold.
    for i in 0..MARKER_BITS {
        set(&mut px, i, [0, 20].contains(&i));
    }
    assert_eq!(read_marker(&px, w, h, 1), Some((1 << 20) | 1));
}

#[test]
fn reads_the_marker_row_at_a_device_scale_factor() {
    // At scale 3 each cell is 12 x 3 px, below 2 * 3 = 6 rows of video.
    let (scale, w, h) = (3, MARKER_WIDTH * 3, 6);
    let mut px = vec![0u8; w * (h + scale) * 4];
    let mut paint = |cell: usize, white: bool| {
        for row in h..h + scale {
            for x in cell * MARKER_CELL * scale..(cell + 1) * MARKER_CELL * scale {
                let at = (row * w + x) * 4;
                px[at..at + 4].copy_from_slice(&[if white { 255 } else { 0 }, if white { 255 } else { 0 }, if white { 255 } else { 0 }, 255]);
            }
        }
    };
    for i in 0..MARKER_BITS {
        paint(i, [0, 3, 22].contains(&i));
    }
    paint(MARKER_BITS, true);
    paint(MARKER_BITS + 1, false);
    assert_eq!(read_marker(&px, w, h, scale), Some(1 | 8 | (1 << 22)));
}

#[test]
fn half_drawn_marker_rows_are_not_trusted() {
    let (w, h) = (MARKER_WIDTH, 2);
    let paint = |cells: &[(usize, [u8; 4])]| {
        let mut px = vec![0u8; w * (h + 1) * 4];
        for &(i, color) in cells {
            for x in i * MARKER_CELL..(i + 1) * MARKER_CELL {
                px[(h * w + x) * 4..][..4].copy_from_slice(&color);
            }
        }
        px
    };
    let (white, black) = ([255; 4], [0, 0, 0, 255]);
    // Only the first check cell is drawn.
    assert_eq!(read_marker(&paint(&[(MARKER_BITS, white)]), w, h, 1), None);
    // Both check cells are drawn, but the bit cells are not.
    assert_eq!(read_marker(&paint(&[(MARKER_BITS, white), (MARKER_BITS + 1, black)]), w, h, 1), None);
}

#[test]
fn scripts_carry_height_and_frame() {
    assert!(marker_script(10).contains(&format!("console.log(\"{READY_PREFIX}\" + n)")), "the page says when a frame is ready");
    assert!(marker_script(1920).contains("top:1920px"));
    assert!(marker_script(10).contains("i < 26") && marker_script(10).contains("i < 24"), "bit and check cells");
    assert_eq!(frame_script(42), "window.__karkaFrame(42)");
}
