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
struct Replies(Vec<u8>);
impl vt100::Callbacks for Replies {
    fn unhandled_csi(&mut self, s: &mut vt100::Screen, i1: Option<u8>, _: Option<u8>, params: &[&[u16]], c: char) {
        let first = params.first().and_then(|p| p.first()).copied().unwrap_or(0);
        match (i1, c, first) {
            (None, 'n', 6) => {
                let (r, c) = s.cursor_position();
                self.0.extend(format!("\x1b[{};{}R", r + 1, c + 1).bytes());
            }
            (None, 'n', 5) => self.0.extend(b"\x1b[0n"),
            (None, 'c', 0) => self.0.extend(b"\x1b[?6c"),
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
pub struct Term {
    parser: vt100::Parser<Replies>,
    proc: Option<Proc>,
    rows: u16,
    cols: u16,
    sel: Option<((u16, u16), (u16, u16))>,
    pub title: String,
    /// Something was typed into the running program.
    pub used: bool,
    /// Esc was pressed with nothing running: back to the code.
    pub leave: bool,
}

const HISTORY: usize = 2000;

impl Default for Term {
    fn default() -> Self {
        Term { parser: fresh(24, 100), proc: None, rows: 24, cols: 100, sel: None, title: String::new(), used: false, leave: false }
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
    pub fn running(&self) -> bool {
        self.proc.is_some()
    }
    pub fn clear(&mut self) {
        self.stop();
        self.parser = fresh(self.rows, self.cols);
        self.sel = None;
    }
    pub fn stop(&mut self) {
        self.proc = None;
    }
    /// Show text of our own.
    pub fn print(&mut self, s: &str) {
        self.parser.process(s.as_bytes());
        self.parser.callbacks_mut().0.clear();
    }
    pub fn text(&self) -> String {
        self.parser.screen().contents()
    }
    pub fn start(&mut self, exe: &Path, args: &[&str], dir: &Path, path: &std::ffi::OsStr, wake: impl Fn() + Send + Clone + 'static) -> Result<(), String> {
        self.stop();
        self.sel = None;
        self.used = false;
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
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if tx2.send(Ev::Data(buf[..n].to_vec())).is_err() {
                            return;
                        }
                        wake2();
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
        self.proc = Some(Proc { rx, tx, master, killer, code, started: Instant::now() });
        Ok(())
    }
    pub fn send(&mut self, b: &[u8]) {
        if let Some(p) = &self.proc {
            let _ = p.tx.send(b.to_vec());
            self.used = true;
            self.parser.screen_mut().set_scrollback(0);
        }
    }
    /// Take in new output. Returns how the program ended, once.
    pub fn poll(&mut self, ctx: &egui::Context) -> Option<Exit> {
        let p = self.proc.as_ref()?;
        let t0 = Instant::now();
        let mut end = false;
        loop {
            if t0.elapsed() > Duration::from_millis(6) {
                ctx.request_repaint();
                break;
            }
            match p.rx.try_recv() {
                Ok(Ev::Data(d)) => {
                    self.parser.process(&d);
                    let r = std::mem::take(&mut self.parser.callbacks_mut().0);
                    if !r.is_empty() {
                        let _ = p.tx.send(r);
                    }
                }
                Ok(Ev::End) => {
                    end = true;
                    break;
                }
                Err(_) => break,
            }
        }
        if !end {
            return None;
        }
        let code = p.code.lock().unwrap().clone();
        let Some((code, signal)) = code else {
            // Output closed a moment before the exit code is known.
            ctx.request_repaint_after(Duration::from_millis(20));
            let tx = p.code.clone();
            for _ in 0..50 {
                if tx.lock().unwrap().is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            let (code, signal) = tx.lock().unwrap().clone().unwrap_or((0, None));
            let time = p.started.elapsed();
            self.proc = None;
            return Some(Exit { code, signal, time });
        };
        let time = p.started.elapsed();
        self.proc = None;
        Some(Exit { code, signal, time })
    }
    fn resize(&mut self, rows: u16, cols: u16) {
        if (rows, cols) == (self.rows, self.cols) {
            return;
        }
        if let Some(p) = &self.proc {
            let Ok(m) = p.master.try_lock() else { return };
            if let Some(m) = m.as_ref() {
                let _ = m.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 });
            }
        }
        (self.rows, self.cols) = (rows, cols);
        let n = |x: u16| std::num::NonZeroU16::new(x).unwrap();
        self.parser.screen_mut().set_size(n(rows), n(cols));
        self.sel = None;
    }
    fn selected(&self) -> Option<String> {
        let (a, b) = self.sel?;
        let (a, b) = if a <= b { (a, b) } else { (b, a) };
        let s = self.parser.screen().contents_between(a.0, a.1, b.0, b.1);
        (!s.is_empty()).then_some(s)
    }
    /// The whole logical line at a screen row, following wraps.
    fn line_at(&self, row: u16) -> String {
        let s = self.parser.screen();
        let mut a = row;
        while a > 0 && s.row_wrapped(a - 1) {
            a -= 1
        }
        let mut b = row;
        while b + 1 < self.rows && s.row_wrapped(b) {
            b += 1
        }
        (a..=b).filter_map(|r| s.rows(0, self.cols).nth(r as usize)).collect()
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
        self.resize(rows, cols);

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
                let s = self.parser.screen_mut();
                let now = s.scrollback() as f32 + acc;
                s.set_scrollback(now.max(0.0) as usize);
                if acc != 0.0 {
                    self.sel = None;
                }
            }
            ctx.set_cursor_icon(egui::CursorIcon::Text);
        }
        let cell = |p: egui::Pos2| {
            (((p.y - area.top()) / lh).clamp(0.0, rows as f32 - 1.0) as u16, ((p.x - area.left()) / cw + 0.5).clamp(0.0, cols as f32) as u16)
        };
        let at = ctx.input(|i| i.pointer.interact_pos());
        let mut clicked = None;
        if let Some(p) = at {
            if resp.drag_started() {
                let from = ctx.input(|i| i.pointer.press_origin()).unwrap_or(p);
                self.sel = Some((cell(from), cell(p)));
            } else if resp.dragged() {
                if let Some(s) = &mut self.sel {
                    s.1 = cell(p)
                }
            } else if resp.clicked() {
                self.sel = None;
                clicked = Some(self.line_at(cell(p).0));
            }
        }

        let p = ui.painter_at(rect);
        let s = self.parser.screen();
        if let Some((a, b)) = self.sel {
            let (a, b) = if a <= b { (a, b) } else { (b, a) };
            for r in a.0..=b.0 {
                let x0 = if r == a.0 { a.1 } else { 0 };
                let x1 = if r == b.0 { b.1 } else { cols };
                let y = area.top() + r as f32 * lh;
                p.rect_filled(Rect::from_min_max(pos2(area.left() + x0 as f32 * cw, y), pos2(area.left() + x1 as f32 * cw, y + lh)), 2.0, th.sel);
            }
        }
        for r in 0..rows {
            let y = area.top() + r as f32 * lh;
            let mut c = 0;
            while c < cols {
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
                while let Some(x) = s.cell(r, c).filter(|x| key(x) == k) {
                    let t = x.contents();
                    if !t.is_ascii() && c > start {
                        break;
                    }
                    run.push_str(if t.is_empty() { " " } else { t });
                    c += if x.is_wide() { 2 } else { 1 };
                    if !t.is_ascii() || c >= cols {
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
                let x = area.left() + start as f32 * cw;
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
        }
        if self.proc.is_some() && !s.hide_cursor() && s.scrollback() == 0 {
            let (r, c) = s.cursor_position();
            let b = Rect::from_min_size(pos2(area.left() + c as f32 * cw, area.top() + r as f32 * lh + 1.0), vec2(cw, lh - 2.0));
            if resp.has_focus() {
                p.rect_filled(b, 1.0, th.accent.gamma_multiply(0.6));
            } else {
                p.rect_stroke(b, 1.0, Stroke::new(1.0, th.dim), egui::StrokeKind::Inside);
            }
        }
        if s.scrollback() > 0 {
            p.text(rect.right_top() + vec2(-12.0, 6.0), egui::Align2::RIGHT_TOP, format!("{} lines up", s.scrollback()), FontId::proportional(11.0), th.dim);
        }
        clicked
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
                        let page = self.rows as usize - 1;
                        let s = self.parser.screen_mut();
                        let now = s.scrollback();
                        s.set_scrollback(if key == Key::PageUp { now + page } else { now.saturating_sub(page) });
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
