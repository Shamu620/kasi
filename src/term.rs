//! An embedded terminal: runs a program or shell in a real pseudo-terminal and draws its screen.
use crate::theme::Theme;
use egui::{self, Color32, Event, FontId, Id, Key, Rect, Sense, Stroke, pos2, text::LayoutJob, vec2};
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

enum Ev {
    Data(Vec<u8>),
    /// The program ended (true) or its output closed (false).
    End,
}
/// Answers the questions programs may ask a terminal. Windows asks for the cursor before it starts anything.
#[derive(Default)]
struct Replies {
    out: Vec<u8>,
    /// Rows that fell out of the history. With the history's length this gives every row a lasting number.
    dropped: i64,
}
impl vt100::Callbacks for Replies {
    fn on_scroll(&mut self, _: vt100::capture::RowContents<'_>, alternate: bool) {
        self.dropped += i64::from(!alternate);
    }
    fn unhandled_csi(&mut self, s: &mut vt100::Screen, i1: Option<u8>, _: Option<u8>, params: &[&[u16]], c: char) {
        let first = params.first().and_then(|p| p.first()).copied().unwrap_or(0);
        match (i1, c, first) {
            (None, 'n', 6) => {
                let (r, c) = s.cursor_position();
                self.out.extend(format!("\x1b[{};{}R", r + 1, c + 1).bytes());
            }
            (None, 'n', 5) => self.out.extend(b"\x1b[0n"),
            (None, 'c', 0) => self.out.extend(b"\x1b[?6c"),
            _ => {}
        }
    }
}
type Master = Arc<Mutex<Option<Box<dyn MasterPty + Send>>>>;

struct Proc {
    rx: Receiver<Ev>,
    tx: Sender<Vec<u8>>,
    master: Master,
    killer: Box<dyn ChildKiller + Send + Sync>,
    code: Arc<Mutex<Option<(u32, Option<String>)>>>,
    started: Instant,
    /// All output has arrived; only the exit code is missing.
    ended: bool,
}
impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.killer.kill();
    }
}

pub struct Exit {
    pub code: u32,
    pub signal: Option<String>,
    pub time: Duration,
}
/// A row by its lasting number, and a column.
type Spot = (i64, u16);
/// One line as drawn: a piece of a row. Rows wider than the window take several.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Piece {
    row: i64,
    from: u16,
    to: u16,
}

/// A program's screen and our picture of it.
///
/// On Windows the system keeps its own copy of the screen and says where to draw by exact row, so
/// the two copies must never differ. A program started with Run therefore gets a tall screen of its
/// own that starts empty and keeps its size until the program ends, whatever happens to the window.
/// What came before (the compiler's output) waits above it, in the history. The window shows the end
/// of all that, so a prompt stays where it is while its answer is typed.
pub struct Term {
    parser: vt100::Parser<Replies>,
    proc: Option<Proc>,
    /// The program's screen.
    rows: u16,
    cols: u16,
    /// What fits in the window.
    view: (u16, u16),
    /// Made for Run: a tall screen of fixed size.
    tall: bool,
    /// The program cleared its screen, so do not show older lines above it.
    cleared: bool,
    /// Scrolled up: the first line shown. None follows the output.
    hold: Option<(i64, u16)>,
    /// A new size waits here until the window stops changing.
    pending: Option<((u16, u16), Instant)>,
    sel: Option<(Spot, Spot)>,
    /// Typed after Run was pressed, before the program was ready.
    early: Vec<u8>,
    /// The program is still being built, so keep what is typed.
    pub waiting: bool,
    pub title: String,
    /// Something was typed into the running program.
    pub used: bool,
    /// Esc was pressed with nothing running: back to the code.
    pub leave: bool,
    /// The menu's Paste was chosen; the window delivers the text.
    pub paste: bool,
}

const HISTORY: usize = 2000;
/// Rows of a Run screen. Longer output scrolls into the history as usual.
const TALL: u16 = 120;

impl Default for Term {
    fn default() -> Self {
        Term {
            parser: fresh(24, 100), proc: None, rows: 24, cols: 100, view: (24, 100), tall: false, cleared: false, hold: None, pending: None, sel: None,
            early: vec![], waiting: false, title: String::new(), used: false, leave: false, paste: false,
        }
    }
}
fn fresh(rows: u16, cols: u16) -> vt100::Parser<Replies> {
    let n = |x: u16| std::num::NonZeroU16::new(x.max(1)).unwrap();
    vt100::Parser::new_with_callbacks(n(rows), n(cols), HISTORY, Replies::default())
}
/// Plain text from a compiler, made ready for a terminal.
pub fn crlf(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\n', "\r\n")
}

impl Term {
    /// The kind of terminal the Run button uses.
    pub fn for_programs() -> Self {
        Term { parser: fresh(TALL, 100), rows: TALL, tall: true, ..Default::default() }
    }
    pub fn running(&self) -> bool {
        self.proc.is_some()
    }
    pub fn clear(&mut self) {
        self.stop();
        self.cols = self.view.1;
        self.rows = if self.tall { TALL } else { self.view.0 };
        self.parser = fresh(self.rows, self.cols);
        self.sel = None;
        self.hold = None;
        self.pending = None;
        self.cleared = false;
        self.early.clear();
    }
    pub fn stop(&mut self) {
        self.proc = None;
        self.waiting = false;
    }
    /// Show text of our own.
    pub fn print(&mut self, s: &str) {
        self.parser.process(s.as_bytes());
        self.parser.callbacks_mut().out.clear();
    }
    pub fn text(&self) -> String {
        self.parser.screen().contents()
    }
    pub fn is_blank(&self) -> bool {
        self.proc.is_none() && self.parser.screen().scrollback_len() == 0 && self.last_used().is_none()
    }

    // ---- rows ----
    /// The lasting number of the screen's first row.
    fn base(&self) -> i64 {
        self.parser.callbacks().dropped + self.parser.screen().scrollback_len() as i64
    }
    fn oldest(&self) -> i64 {
        self.base() - self.parser.screen().scrollback_len() as i64
    }
    /// Make a row readable, and say under which number. Call `rest()` when done.
    fn reach(&mut self, row: i64) -> Option<u16> {
        let r = row - self.base();
        let up = (-r).max(0) as usize;
        if up > self.parser.screen().scrollback_len() || r >= self.rows as i64 {
            return None;
        }
        self.parser.screen_mut().set_scrollback(up);
        Some(r.max(0) as u16)
    }
    fn rest(&mut self) {
        self.parser.screen_mut().set_scrollback(0);
    }
    /// How many columns of a (reached) row hold something.
    fn width(&self, i: u16) -> u16 {
        let s = self.parser.screen();
        (0..self.cols).rev().find(|&c| s.cell(i, c).is_some_and(|x| x.has_contents() || x.is_wide_continuation() || x.bgcolor() != vt100::Color::Default || x.inverse())).map_or(0, |c| c + 1)
    }
    /// The last row of the screen with anything on it.
    fn last_used(&self) -> Option<u16> {
        (0..self.rows).rev().find(|&r| self.width(r) > 0)
    }
    /// The caret's place, if the program shows one.
    fn caret(&self) -> Option<Spot> {
        let s = self.parser.screen();
        let (r, c) = s.cursor_position();
        (self.proc.is_some() && !s.hide_cursor()).then(|| (self.base() + r as i64, c.min(self.cols - 1)))
    }
    /// How many lines a row takes in the window.
    fn pieces(&mut self, row: i64) -> u16 {
        if self.cols <= self.view.1 {
            return 1;
        }
        let Some(i) = self.reach(row) else { return 1 };
        let used = self.width(i).max(self.caret().filter(|c| c.0 == row).map_or(0, |c| c.1 + 1));
        used.div_ceil(self.view.1).max(1)
    }
    fn piece(&self, (row, k): (i64, u16)) -> Piece {
        let w = self.view.1;
        Piece { row, from: k * w, to: if self.cols <= w { self.cols } else { ((k + 1) * w).min(self.cols) } }
    }
    fn step_up(&mut self, at: (i64, u16), floor: i64) -> Option<(i64, u16)> {
        if at.1 > 0 { Some((at.0, at.1 - 1)) } else if at.0 > floor { Some((at.0 - 1, self.pieces(at.0 - 1) - 1)) } else { None }
    }
    fn step_down(&mut self, at: (i64, u16), last: (i64, u16)) -> Option<(i64, u16)> {
        if at >= last { None } else if at.1 + 1 < self.pieces(at.0) { Some((at.0, at.1 + 1)) } else { Some((at.0 + 1, 0)) }
    }
    /// The last line worth showing.
    fn bottom(&mut self) -> (i64, u16) {
        let base = self.base();
        let end = if self.tall || self.rows > self.view.0 {
            let used = self.last_used().map_or(base, |r| base + r as i64);
            let (r, _) = self.parser.screen().cursor_position();
            if self.proc.is_some() { used.max(base + r as i64) } else { used }
        } else {
            base + self.rows as i64 - 1
        };
        let k = self.pieces(end) - 1;
        self.rest();
        (end, k)
    }
    /// The lines to draw, first to last.
    fn layout(&mut self) -> Vec<Piece> {
        let n = self.view.0 as usize;
        let last = self.bottom();
        let (base, oldest) = (self.base(), self.oldest());
        if let Some(h) = self.hold {
            let mut at = if h.0 < oldest { (oldest, 0) } else { (h.0, h.1.min(self.pieces(h.0) - 1)) };
            self.hold = Some(at);
            let mut out = vec![at];
            while out.len() < n {
                let Some(x) = self.step_down(at, last) else { break };
                at = x;
                out.push(at);
            }
            // Back at the end: follow the output again.
            if out.len() == n && at < last {
                self.rest();
                return out.into_iter().map(|p| self.piece(p)).collect();
            }
            self.hold = None;
        }
        let floor = if !self.tall || self.cleared || self.parser.screen().alternate_screen() { base } else { oldest };
        let mut at = last;
        let mut out = vec![at];
        while out.len() < n {
            let Some(x) = self.step_up(at, floor) else { break };
            at = x;
            out.push(at);
        }
        out.reverse();
        // The place where input goes always stays in sight, even when the program moved up to it.
        if let Some((row, c)) = self.caret() {
            let k = if self.cols <= self.view.1 { 0 } else { c / self.view.1 };
            if (row, k) < out[0] {
                let mut at = (row, k);
                for _ in 0..n / 3 {
                    let Some(x) = self.step_up(at, floor) else { break };
                    at = x;
                }
                out = vec![at];
                while out.len() < n {
                    let Some(x) = self.step_down(at, last) else { break };
                    at = x;
                    out.push(at);
                }
            }
        }
        self.rest();
        out.into_iter().map(|p| self.piece(p)).collect()
    }
    /// Move the view by some lines; up is positive.
    fn scroll(&mut self, by: i32) {
        let first = self.layout().first().map_or((self.base(), 0), |p| (p.row, p.from / self.view.1.max(1)));
        let (oldest, last) = (self.oldest(), self.bottom());
        let mut at = first;
        for _ in 0..by.abs() {
            let next = if by > 0 { self.step_up(at, oldest) } else { self.step_down(at, last) };
            let Some(x) = next else { break };
            at = x;
        }
        self.rest();
        if self.parser.screen().alternate_screen() {
            return;
        }
        self.hold = Some(at);
        // Settles at once whether this is the end again.
        self.layout();
    }
    /// The lines in the window as plain text.
    pub fn visible(&mut self) -> Vec<String> {
        let l = self.layout();
        let mut out = vec![];
        for p in l {
            let mut t = String::new();
            if let Some(i) = self.reach(p.row) {
                let s = self.parser.screen();
                for c in p.from..p.to {
                    if let Some(x) = s.cell(i, c).filter(|x| !x.is_wide_continuation()) {
                        t.push_str(if x.has_contents() { x.contents() } else { " " });
                    }
                }
            }
            out.push(t.trim_end().to_string());
        }
        self.rest();
        out
    }

    // ---- size ----
    /// The window now fits this much.
    pub fn fit(&mut self, rows: u16, cols: u16) {
        self.view = (rows, cols);
        // A program's own screen never changes under it.
        if self.tall && self.proc.is_some() {
            return;
        }
        let want = (if self.tall { TALL } else { rows }, cols);
        if want == (self.rows, self.cols) {
            self.pending = None;
        } else if self.pending.is_none_or(|p| p.0 != want) {
            self.pending = Some((want, Instant::now()));
        }
    }
    /// Take on the new size once it has settled. Returns how long to wait if it has not.
    fn settle(&mut self, now: bool) -> Option<Duration> {
        let (want, since) = self.pending?;
        // Dragging an edge gives dozens of sizes; the program hears only of the last.
        let wait = Duration::from_millis(120).saturating_sub(since.elapsed());
        if !now && !wait.is_zero() && !self.is_blank() {
            return Some(wait);
        }
        self.pending = None;
        if let Some(p) = &self.proc {
            let size = PtySize { rows: want.0, cols: want.1, pixel_width: 0, pixel_height: 0 };
            if let Some(m) = p.master.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                let _ = m.resize(size);
            }
        }
        self.reshape(want.0, want.1);
        None
    }
    /// For tests: take a size at once, and scroll.
    pub fn reshape_now(&mut self, rows: u16, cols: u16) {
        self.fit(rows, cols);
        self.settle(true);
    }
    pub fn look(&mut self, by: i32) {
        self.scroll(by);
    }
    /// Change the screen's size the way Windows does it: long lines are wrapped again from the
    /// top, and what no longer fits moves up into the history.
    fn reshape(&mut self, rows: u16, cols: u16) {
        self.sel = None;
        self.hold = None;
        let n = |x: u16| std::num::NonZeroU16::new(x.max(1)).unwrap();
        if self.parser.screen().alternate_screen() {
            (self.rows, self.cols) = (rows, cols);
            self.parser.screen_mut().set_size(n(rows), n(cols));
            return;
        }
        let s = self.parser.screen();
        let keep = s.input_mode_formatted() + &s.attributes_formatted();
        let hidden = s.hide_cursor();
        let (cr, cc) = s.cursor_position();
        let (base, oldest) = (self.base(), self.oldest());
        let end = base + self.last_used().unwrap_or(0).max(cr) as i64;
        let mut new = fresh(rows, cols);
        // Past lines first, and out of sight.
        for r in oldest..base {
            let (t, wrapped) = self.styled(r, None);
            new.process(t.as_bytes());
            if !wrapped {
                new.process(b"\x1b[0m\r\n");
            }
        }
        if base > oldest {
            if new.screen().cursor_position().1 > 0 {
                new.process(b"\x1b[0m\r\n");
            }
            push_up(&mut new, rows);
        }
        // Then the screen, noting where the caret lands.
        let mut caret = None;
        for r in base..=end {
            let here = r == base + cr as i64;
            if here {
                let (t, _) = self.styled(r, Some((0, cc)));
                new.process(t.as_bytes());
                caret = Some((lasting(&new), new.screen().cursor_position().1));
            }
            let (t, wrapped) = self.styled(r, here.then_some((cc, self.cols)));
            new.process(t.as_bytes());
            if !wrapped && r < end {
                new.process(b"\x1b[0m\r\n");
            }
        }
        if let Some((row, col)) = caret {
            let top = lasting(&new) - new.screen().cursor_position().0 as i64;
            let r = (row - top).clamp(0, rows as i64 - 1);
            new.process(format!("\x1b[{};{}H", r + 1, col.min(cols - 1) + 1).as_bytes());
        }
        new.process(b"\x1b[0m");
        new.process(keep.as_bytes());
        if hidden {
            new.process(b"\x1b[?25l");
        }
        self.rest();
        self.parser = new;
        (self.rows, self.cols) = (rows, cols);
    }
    /// A row as text with its colours, and whether it runs on into the next.
    /// With a range, only those columns, blanks included.
    fn styled(&mut self, row: i64, part: Option<(u16, u16)>) -> (String, bool) {
        let Some(i) = self.reach(row) else { return (String::new(), false) };
        let s = self.parser.screen();
        let wrapped = s.row_wrapped(i);
        let w = if wrapped { self.cols } else { self.width(i) };
        let (a, b) = part.map_or((0, w), |(a, b)| (a, if b == self.cols { w } else { b }));
        let mut out = String::new();
        let mut last = None;
        for c in a..b {
            let Some(x) = s.cell(i, c).filter(|x| !x.is_wide_continuation()) else { continue };
            let style = (x.fgcolor(), x.bgcolor(), x.bold(), x.dim(), x.italic(), x.underline(), x.inverse());
            if last != Some(style) {
                out.push_str("\x1b[0");
                for (on, k) in [(style.2, ";1"), (style.3, ";2"), (style.4, ";3"), (style.5, ";4"), (style.6, ";7")] {
                    if on { out.push_str(k) }
                }
                for (c, k) in [(style.0, 38), (style.1, 48)] {
                    match c {
                        vt100::Color::Default => {}
                        vt100::Color::Idx(n) => out.push_str(&format!(";{k};5;{n}")),
                        vt100::Color::Rgb(r, g, b) => out.push_str(&format!(";{k};2;{r};{g};{b}")),
                    }
                }
                out.push('m');
                last = Some(style);
            }
            out.push_str(if x.has_contents() { x.contents() } else { " " });
        }
        (out, wrapped)
    }
    /// New output from the program.
    fn feed(&mut self, d: &[u8]) {
        const WIPE: &[u8] = b"\x1b[2J";
        if self.tall {
            if let Some(k) = d.windows(WIPE.len()).position(|w| w == WIPE) {
                self.parser.process(&d[..k]);
                // "cls" in a program really clears: older lines stay reachable by scrolling up.
                self.cleared |= self.last_used().is_some();
                return self.parser.process(&d[k..]);
            }
        }
        self.parser.process(d);
    }

    pub fn start(&mut self, exe: &Path, args: &[&str], dir: &Path, path: &std::ffi::OsStr, wake: impl Fn() + Send + Clone + 'static) -> Result<(), String> {
        self.proc = None;
        self.waiting = false;
        self.settle(true);
        self.sel = None;
        self.hold = None;
        self.used = false;
        self.cleared = false;
        if self.tall {
            // An empty screen with the caret at its top, as the system expects it.
            if self.parser.screen().cursor_position().1 > 0 {
                self.parser.process(b"\r\n");
            }
            push_up(&mut self.parser, self.rows);
        }
        let size = PtySize { rows: self.rows, cols: self.cols, pixel_width: 0, pixel_height: 0 };
        let pair = native_pty_system().openpty(size).map_err(|e| e.to_string())?;
        let mut cmd = CommandBuilder::new(exe);
        cmd.args(args);
        cmd.cwd(dir);
        cmd.env("PATH", path);
        cmd.env("TERM", "xterm-256color");
        let mut child = pair.slave.spawn_command(cmd).map_err(|e| e.to_string())?;
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
        let mut writer = pair.master.take_writer().map_err(|e| e.to_string())?;
        let killer = child.clone_killer();
        let master: Master = Arc::new(Mutex::new(Some(pair.master)));
        // A small queue: a program that prints forever waits for us instead of filling memory.
        let (etx, rx): (SyncSender<Ev>, _) = sync_channel(32);
        let (tx, wrx) = channel::<Vec<u8>>();
        std::thread::spawn(move || {
            for b in wrx {
                if writer.write_all(&b).and_then(|_| writer.flush()).is_err() {
                    break;
                }
            }
        });
        let (tx2, wake2) = (etx.clone(), wake.clone());
        std::thread::spawn(move || {
            let mut buf = vec![0u8; 16 * 1024];
            let mut open = true;
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        // Stopped: keep emptying it anyway, or Windows would wait for that forever.
                        if open && tx2.send(Ev::Data(buf[..n].to_vec())).is_err() {
                            open = false;
                        }
                        if open { wake2() }
                    }
                }
            }
            let _ = tx2.send(Ev::End);
            wake2();
        });
        let code = Arc::new(Mutex::new(None));
        let (code2, master2) = (code.clone(), master.clone());
        std::thread::spawn(move || {
            let st = child.wait();
            *code2.lock().unwrap() = Some(match &st {
                Ok(s) => (s.exit_code(), s.signal().map(String::from)),
                Err(_) => (1, None),
            });
            // Closing our end is what makes Windows hand over the last output.
            let m = master2.lock().unwrap().take();
            drop(m);
            // If something it started still holds the terminal open, do not wait forever.
            std::thread::sleep(Duration::from_millis(1500));
            let _ = etx.send(Ev::End);
            wake();
        });
        self.proc = Some(Proc { rx, tx, master, killer, code, started: Instant::now(), ended: false });
        let early = std::mem::take(&mut self.early);
        if !early.is_empty() {
            self.send(&early);
        }
        Ok(())
    }
    pub fn send(&mut self, b: &[u8]) {
        if let Some(p) = &self.proc {
            let _ = p.tx.send(b.to_vec());
            self.used = true;
            self.hold = None;
        } else if self.waiting && self.early.len() < 4096 {
            self.early.extend_from_slice(b);
        }
    }
    /// Take in new output. Returns how the program ended, once.
    pub fn poll(&mut self, ctx: &egui::Context) -> Option<Exit> {
        self.proc.as_ref()?;
        let t0 = Instant::now();
        loop {
            if t0.elapsed() > Duration::from_millis(6) {
                ctx.request_repaint();
                break;
            }
            let p = self.proc.as_mut()?;
            match p.rx.try_recv() {
                Ok(Ev::Data(d)) => {
                    self.feed(&d);
                    let r = std::mem::take(&mut self.parser.callbacks_mut().out);
                    if !r.is_empty() {
                        let _ = self.proc.as_ref()?.tx.send(r);
                    }
                }
                Ok(Ev::End) => {
                    p.ended = true;
                    break;
                }
                Err(_) => break,
            }
        }
        let p = self.proc.as_ref().filter(|p| p.ended)?;
        let Some((code, signal)) = p.code.lock().unwrap_or_else(|e| e.into_inner()).clone() else {
            // Its output is closed but it still runs, or the exit code is a moment behind.
            ctx.request_repaint_after(Duration::from_millis(15));
            return None;
        };
        let time = p.started.elapsed();
        self.proc = None;
        Some(Exit { code, signal, time })
    }
    fn selected(&mut self) -> Option<String> {
        let (a, b) = self.sel?;
        let (a, b) = if a <= b { (a, b) } else { (b, a) };
        let mut out = String::new();
        for row in a.0..=b.0 {
            let Some(i) = self.reach(row) else { continue };
            let s = self.parser.screen();
            let from = if row == a.0 { a.1 } else { 0 };
            let to = if row == b.0 { b.1 } else { self.cols };
            let mut line = String::new();
            for c in from..to {
                if let Some(x) = s.cell(i, c).filter(|x| !x.is_wide_continuation()) {
                    line.push_str(if x.has_contents() { x.contents() } else { " " });
                }
            }
            if s.row_wrapped(i) && row < b.0 {
                out.push_str(&line);
            } else {
                out.push_str(line.trim_end());
                if row < b.0 { out.push('\n') }
            }
        }
        self.rest();
        (!out.is_empty()).then_some(out)
    }
    /// The whole logical line at a row, following wraps.
    fn line_at(&mut self, row: i64) -> String {
        let mut a = row;
        while self.reach(a - 1).is_some_and(|i| self.parser.screen().row_wrapped(i)) {
            a -= 1;
        }
        let mut out = String::new();
        while let Some(i) = self.reach(a) {
            let s = self.parser.screen();
            for c in 0..self.cols {
                if let Some(x) = s.cell(i, c).filter(|x| !x.is_wide_continuation()) {
                    out.push_str(if x.has_contents() { x.contents() } else { " " });
                }
            }
            if !s.row_wrapped(i) {
                break;
            }
            a += 1;
        }
        self.rest();
        out.trim_end().to_string()
    }

    /// Draw it and handle its input. Returns the text of a line that was clicked.
    pub fn show(&mut self, ui: &mut egui::Ui, id: Id, th: &Theme, size: f32, focus: bool) -> Option<String> {
        let rect = ui.available_rect_before_wrap();
        let resp = ui.interact(rect, id, Sense::click_and_drag());
        let ctx = ui.ctx().clone();
        if focus || resp.is_pointer_button_down_on() {
            resp.request_focus();
        }
        ctx.memory_mut(|m| m.set_focus_lock_filter(id, egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true }));
        let font = FontId::monospace(size);
        let (cw, lh) = ui.fonts_mut(|f| (f.layout_no_wrap("0".repeat(100), font.clone(), Color32::WHITE).size().x / 100.0, (f.row_height(&font) * 1.12).round()));
        let area = rect.shrink2(vec2(10.0, 4.0));
        let cols = ((area.width() / cw) as u16).clamp(10, 500);
        let rows = ((area.height() / lh) as u16).clamp(2, 300);
        self.fit(rows, cols);
        if let Some(d) = self.settle(false) {
            ctx.request_repaint_after(d);
        }

        if resp.has_focus() {
            for e in ctx.input(|i| i.events.clone()) {
                self.input(&ctx, e);
            }
        }
        if resp.hovered() {
            let d = ctx.input(|i| i.smooth_scroll_delta().y);
            if d != 0.0 {
                // Small wheel steps add up until they are worth a row.
                let acc = ctx.data_mut(|m| {
                    let a = m.get_temp_mut_or::<f32>(id.with("wheel"), 0.0);
                    *a += d / lh;
                    let whole = a.trunc();
                    *a -= whole;
                    whole
                });
                if acc != 0.0 {
                    self.scroll(acc as i32);
                }
            }
            ctx.set_cursor_icon(egui::CursorIcon::Text);
        }
        let lines = self.layout();
        // Which row and column is at a point.
        let spot = |p: egui::Pos2| -> Spot {
            let k = (((p.y - area.top()) / lh).max(0.0) as usize).min(lines.len() - 1);
            let l = lines[k];
            (l.row, (l.from + ((p.x - area.left()) / cw + 0.5).clamp(0.0, cols as f32) as u16).min(l.to))
        };
        let at = ctx.input(|i| i.pointer.interact_pos());
        let mut clicked = None;
        if let Some(p) = at {
            if resp.drag_started_by(egui::PointerButton::Primary) {
                let from = ctx.input(|i| i.pointer.press_origin()).unwrap_or(p);
                self.sel = Some((spot(from), spot(p)));
            } else if resp.dragged_by(egui::PointerButton::Primary) {
                if let Some(s) = &mut self.sel {
                    s.1 = spot(p)
                }
                // Held past an edge: keep going.
                let by = if p.y < area.top() { 1 } else if p.y > area.bottom() { -1 } else { 0 };
                if by != 0 {
                    self.scroll(by);
                    ctx.request_repaint_after(Duration::from_millis(40));
                }
            } else if resp.double_clicked() {
                let (row, c) = spot(p);
                self.sel = self.word(row, c);
            } else if resp.clicked() {
                self.sel = None;
                if p.y < area.top() + lines.len() as f32 * lh {
                    clicked = Some(self.line_at(spot(p).0));
                }
            }
        }
        let some = self.sel.is_some_and(|(a, b)| a != b);
        resp.context_menu(|ui| {
            ui.set_min_width(150.0);
            if ui.add_enabled(some, egui::Button::new("Copy").shortcut_text("Ctrl+C")).clicked() {
                if let Some(t) = self.selected() { ui.ctx().copy_text(t) }
                ui.close();
            }
            if ui.add_enabled(self.proc.is_some(), egui::Button::new("Paste").shortcut_text("Ctrl+V")).clicked() {
                self.paste = true;
                ui.close();
            }
            if ui.button("Copy everything").clicked() {
                let keep = self.sel.replace(((self.oldest(), 0), (self.base() + self.rows as i64 - 1, self.cols)));
                if let Some(t) = self.selected() { ui.ctx().copy_text(t.trim_end().to_string()) }
                self.sel = keep;
                ui.close();
            }
        });
        if self.paste {
            resp.request_focus();
        }

        let p = ui.painter_at(rect);
        let caret = self.caret();
        let sel = self.sel.map(|(a, b)| if a <= b { (a, b) } else { (b, a) });
        for (k, l) in lines.iter().enumerate() {
            let y = area.top() + k as f32 * lh;
            let at = |c: u16| area.left() + (c - l.from) as f32 * cw;
            if let Some((a, b)) = sel.filter(|(a, b)| a.0 <= l.row && l.row <= b.0) {
                let x0 = if l.row == a.0 { a.1.clamp(l.from, l.to) } else { l.from };
                let x1 = if l.row == b.0 { b.1.clamp(l.from, l.to) } else { l.to };
                p.rect_filled(Rect::from_min_max(pos2(at(x0), y), pos2(at(x1), y + lh)), 2.0, th.sel);
            }
            let Some(r) = self.reach(l.row) else { continue };
            let s = self.parser.screen();
            let mut c = l.from;
            while c < l.to {
                let Some(first) = s.cell(r, c) else { break };
                if !first.has_contents() && first.bgcolor() == vt100::Color::Default && !first.inverse() {
                    c += 1;
                    continue;
                }
                let key = |x: &vt100::Cell| (x.fgcolor(), x.bgcolor(), x.bold(), x.dim(), x.inverse(), x.underline());
                let k = key(first);
                let start = c;
                let mut run = String::new();
                // Wide or unusual characters get their own run, so columns never drift.
                while let Some(x) = s.cell(r, c).filter(|x| c < l.to && key(x) == k) {
                    let t = x.contents();
                    if !t.is_ascii() && c > start {
                        break;
                    }
                    run.push_str(if t.is_empty() { " " } else { t });
                    c += if x.is_wide() { 2 } else { 1 };
                    if !t.is_ascii() {
                        break;
                    }
                }
                let (mut fg, mut bg) = (colour(k.0, th, k.2).unwrap_or(th.text), colour(k.1, th, false));
                if k.4 {
                    (fg, bg) = (bg.unwrap_or(th.bg), Some(fg));
                }
                if k.3 {
                    fg = th.dim;
                }
                let x = at(start);
                if let Some(b) = bg {
                    p.rect_filled(Rect::from_min_size(pos2(x, y), vec2((c - start) as f32 * cw, lh)), 0.0, b);
                }
                let mut j = LayoutJob::default();
                j.wrap.max_width = f32::INFINITY;
                j.append(&run, 0.0, egui::TextFormat {
                    font_id: font.clone(), color: fg,
                    underline: if k.5 { Stroke::new(1.0, fg) } else { Stroke::NONE },
                    ..Default::default()
                });
                let g = p.layout_job(j);
                p.galley(pos2(x, y + (lh - g.size().y) * 0.5), g, fg);
            }
            if let Some((_, c)) = caret.filter(|c| c.0 == l.row && (l.from..l.to).contains(&c.1)) {
                let b = Rect::from_min_size(pos2(at(c), y + 1.0), vec2(cw, lh - 2.0));
                if resp.has_focus() {
                    p.rect_filled(b, 1.0, th.accent.gamma_multiply(0.6));
                } else {
                    p.rect_stroke(b, 1.0, Stroke::new(1.0, th.dim), egui::StrokeKind::Inside);
                }
            }
        }
        self.rest();
        if self.hold.is_some() {
            // Click it, scroll down or type to get back to the end.
            let g = p.layout_no_wrap("Scrolled up   Go to the end".into(), FontId::proportional(12.0), th.text);
            let r = Rect::from_min_size(rect.right_top() + vec2(-g.size().x - 30.0, 4.0), g.size() + vec2(18.0, 8.0));
            let b = ui.interact(r, id.with("end"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            p.rect(r, 6.0, if b.hovered() { th.sel } else { th.panel }, Stroke::new(1.0, th.border), egui::StrokeKind::Inside);
            p.galley(r.min + vec2(9.0, 4.0), g, th.text);
            if b.clicked() {
                self.hold = None;
                clicked = None;
            }
        }
        clicked
    }
    /// The word at a place, for a double click.
    fn word(&mut self, row: i64, c: u16) -> Option<(Spot, Spot)> {
        let i = self.reach(row)?;
        let s = self.parser.screen();
        let part = |c: u16| s.cell(i, c).is_some_and(|x| x.has_contents() && !x.contents().starts_with(|c: char| c.is_whitespace() || "()[]{}<>\"',;".contains(c)));
        // The nearest gap may be after the letter that was clicked.
        let c = if part(c) { c } else { c.saturating_sub(1) };
        if !part(c) {
            self.rest();
            return None;
        }
        let (mut a, mut b) = (c, c + 1);
        while a > 0 && part(a - 1) { a -= 1 }
        while b < self.cols && part(b) { b += 1 }
        self.rest();
        Some(((row, a), (row, b)))
    }
    fn input(&mut self, ctx: &egui::Context, e: Event) {
        if self.proc.is_none() && matches!(e, Event::Key { key: Key::Escape, pressed: true, .. }) {
            self.leave = true;
            return;
        }
        let app = self.parser.screen().application_cursor();
        match e {
            Event::Text(t) | Event::Ime(egui::ImeEvent::Commit(t)) => self.send(t.as_bytes()),
            Event::Paste(t) => {
                let t = t.replace("\r\n", "\n").replace('\n', "\r").replace('\x1b', "");
                if self.parser.screen().bracketed_paste() {
                    self.send(format!("\x1b[200~{t}\x1b[201~").as_bytes())
                } else {
                    self.send(t.as_bytes())
                }
            }
            Event::Copy => match self.selected() {
                Some(t) => {
                    ctx.copy_text(t);
                    self.sel = None;
                }
                None => self.send(b"\x03"),
            },
            Event::Cut => self.send(b"\x18"),
            Event::Key { key, pressed: true, modifiers: m, .. } => {
                if (m.ctrl && m.alt) || m.alt {
                    return;
                }
                if m.ctrl {
                    let n = key.name();
                    if n.len() == 1 && n.as_bytes()[0].is_ascii_uppercase() && !matches!(key, Key::C | Key::X | Key::V) {
                        self.send(&[n.as_bytes()[0] - b'@']);
                    }
                    return;
                }
                let arrow = |c: char| if app { format!("\x1bO{c}") } else { format!("\x1b[{c}") };
                let s: String = match key {
                    Key::Enter => "\r".into(),
                    Key::Backspace => "\x7f".into(),
                    Key::Tab => if m.shift { "\x1b[Z".into() } else { "\t".into() },
                    Key::Escape => "\x1b".into(),
                    Key::ArrowUp => arrow('A'),
                    Key::ArrowDown => arrow('B'),
                    Key::ArrowRight => arrow('C'),
                    Key::ArrowLeft => arrow('D'),
                    Key::Home => arrow('H'),
                    Key::End => arrow('F'),
                    Key::Delete => "\x1b[3~".into(),
                    Key::PageUp | Key::PageDown => {
                        let page = self.view.0.max(2) as i32 - 1;
                        self.scroll(if key == Key::PageUp { page } else { -page });
                        return;
                    }
                    _ => return,
                };
                self.send(s.as_bytes());
            }
            _ => {}
        }
    }
}

fn colour(c: vt100::Color, th: &Theme, bold: bool) -> Option<Color32> {
    let mix = |a: Color32, b: Color32| Color32::from_rgb(((a.r() as u16 + b.r() as u16) / 2) as u8, ((a.g() as u16 + b.g() as u16) / 2) as u8, ((a.b() as u16 + b.b() as u16) / 2) as u8);
    Some(match c {
        vt100::Color::Default => {
            return if bold && !th.dark { Some(Color32::BLACK) } else if bold { Some(mix(th.text, Color32::WHITE)) } else { None };
        }
        // The 16 basic colours follow the theme, so compiler messages always match.
        vt100::Color::Idx(i) => match i {
            0 => if th.dark { th.border } else { th.text },
            1 | 9 => th.error,
            2 | 10 => th.string,
            3 | 11 => th.warn,
            4 | 12 => th.keyword,
            5 | 13 => th.macros,
            6 | 14 => th.types,
            7 => th.dim,
            8 => th.comment,
            15 => th.text,
            16..=231 => {
                let i = i - 16;
                let f = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
                Color32::from_rgb(f(i / 36), f(i / 6 % 6), f(i % 6))
            }
            _ => Color32::from_gray(8 + (i - 232) * 10),
        },
        vt100::Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
    })
}
/// Move everything on the screen into the history and put the caret at the top.
fn push_up(p: &mut vt100::Parser<Replies>, rows: u16) {
    let n = p.screen().cursor_position().0 as usize;
    p.process(format!("\x1b[0m\x1b[{rows};1H{}\x1b[H", "\n".repeat(n)).as_bytes());
}
/// The lasting number of the row the caret is on.
fn lasting(p: &vt100::Parser<Replies>) -> i64 {
    p.callbacks().dropped + p.screen().scrollback_len() as i64 + p.screen().cursor_position().0 as i64
}
