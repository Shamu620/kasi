//! The text area: input, drawing, and the completion, parameter and hover popups.
use crate::app::{App, Hover, Reveal};
use crate::buffer::{Buffer, TAB, is_word};
use crate::complete::{Kind, Source};
use crate::syntax::{Span, Tok};
use crate::theme::Theme;
use egui::{self, Align2, Color32, Event, FontId, Id, Key, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2, pos2, text::LayoutJob, vec2};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn colour(t: &Theme, k: Tok) -> Color32 {
    match k {
        Tok::Plain | Tok::Op => t.text,
        Tok::Keyword => t.keyword,
        Tok::Type => t.types,
        Tok::Func => t.func,
        Tok::Macro => t.macros,
        Tok::Number => t.number,
        Tok::Str => t.string,
        Tok::Comment => t.comment,
        Tok::Preproc => t.preproc,
    }
}
fn fmt(f: &FontId, c: Color32) -> egui::TextFormat {
    egui::TextFormat { font_id: f.clone(), color: c, ..Default::default() }
}
/// One line with tabs expanded, coloured. Long lines are cut to the columns on screen.
fn job(line: &str, spans: &[Span], font: &FontId, th: &Theme, cols: std::ops::Range<usize>) -> LayoutJob {
    let mut j = LayoutJob::default();
    j.wrap.max_width = f32::INFINITY;
    let (mut v, mut k) = (0, 0);
    let (mut run, mut col) = (String::new(), th.text);
    for (i, ch) in line.chars().enumerate() {
        while k < spans.len() && i >= spans[k].end {
            k += 1
        }
        let c = if k < spans.len() && i >= spans[k].start { colour(th, spans[k].tok) } else { th.text };
        if c != col && !run.is_empty() {
            j.append(&run, 0.0, fmt(font, col));
            run.clear();
        }
        col = c;
        let w = if ch == '\t' { TAB - v % TAB } else { 1 };
        for _ in 0..w {
            if cols.contains(&v) {
                // Control characters would vanish; show a box instead.
                run.push(if ch == '\t' { ' ' } else if ch.is_control() { '\u{25a1}' } else { ch });
            }
            v += 1;
        }
        if v >= cols.end {
            break;
        }
    }
    if !run.is_empty() {
        j.append(&run, 0.0, fmt(font, col));
    }
    j
}

/// Sizes that stay fixed while one frame is drawn.
struct Geo {
    font: FontId,
    cw: f32,
    lh: f32,
    text: Rect,
    scroll: Vec2,
}
const LONG: usize = 1000;
impl Geo {
    fn y(&self, line: usize) -> f32 {
        self.text.top() + (line as f64 * self.lh as f64 - self.scroll.y as f64) as f32
    }
    fn galley(&self, ui: &egui::Ui, b: &Buffer, line: usize) -> Arc<egui::Galley> {
        ui.painter().layout_job(job(&b.line_text(line), &[], &self.font, &crate::theme::THEMES[0], 0..LONG))
    }
    /// Screen x of a position. Plain ASCII lines are exact arithmetic; others ask the font.
    fn x(&self, ui: &egui::Ui, b: &Buffer, p: usize) -> f32 {
        let v = b.visual_col(p);
        let l = b.line_of(p);
        let head = b.rope.slice(b.line_start(l)..p);
        let dx = if v >= LONG || head.len_bytes() == head.len_chars() {
            v as f32 * self.cw
        } else {
            self.galley(ui, b, l).pos_from_cursor(egui::text::CCursor::new(v)).left()
        };
        self.text.left() + dx - self.scroll.x
    }
    fn pos(&self, ui: &egui::Ui, b: &Buffer, at: Pos2) -> usize {
        let line = (((at.y - self.text.top() + self.scroll.y) / self.lh).floor().max(0.0) as usize).min(b.lines() - 1);
        let x = at.x - self.text.left() + self.scroll.x;
        let s = b.rope.slice(b.line_start(line)..b.line_end(line));
        let v = if s.len_bytes() == s.len_chars() || s.len_chars() >= LONG {
            (x / self.cw + 0.5).max(0.0) as usize
        } else {
            usize::from(self.galley(ui, b, line).cursor_from_pos(vec2(x, 1.0)).index)
        };
        b.from_visual(line, v)
    }
}

impl App {
    pub fn editor(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let rect = ui.available_rect_before_wrap();
        let id = Id::unique("editor");
        self.text_rect = rect;
        let resp = ui.interact(rect, id, Sense::click_and_drag());
        // Settings count too: typing must not reach the code behind them.
        let blocked = self.covered();
        if std::mem::take(&mut self.focus_editor) && !blocked {
            resp.request_focus();
        }
        if ctx.memory(|m| m.focused().is_none()) && !blocked {
            resp.request_focus();
        }
        ctx.memory_mut(|m| {
            m.set_focus_lock_filter(id, egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true })
        });

        let font = FontId::monospace(self.settings.font_size);
        let (cw, rh) = ui.fonts_mut(|f| {
            let g = f.layout_no_wrap("0".repeat(100), font.clone(), Color32::WHITE);
            (g.size().x / 100.0, f.row_height(&font))
        });
        let lh = (rh * 1.28).round();
        let i = self.active;
        let digits = self.tabs[i].buf.lines().to_string().len().max(3);
        let gutter = (digits as f32 + 2.5) * cw;
        let bar = 12.0;
        let text = Rect::from_min_max(pos2(rect.left() + gutter, rect.top() + 8.0), pos2(rect.right() - bar, rect.bottom() - 6.0));
        let mut g = Geo { font, cw, lh, text, scroll: self.tabs[i].scroll };

        if resp.has_focus() && !blocked {
            self.keys(&ctx, (text.height() / lh) as usize);
        }
        if i != self.active || self.tabs[i].buf.line_of(self.tabs[i].buf.len()) + 1 != self.tabs[i].buf.lines() {
            ctx.request_repaint();
            return;
        }
        self.mouse(ui, &resp, &mut g, rect);
        resp.context_menu(|ui| self.edit_menu(ui));
        if i != self.active {
            ctx.request_repaint();
            return;
        }

        // Keep the caret in view when something moved it, then keep the scroll within the file.
        let t = &mut self.tabs[i];
        let head = t.buf.sel.head;
        let (line, max_y) = (t.buf.line_of(head), (t.buf.lines() as f32 * lh - text.height() * 0.5).max(0.0));
        if t.reveal != Reveal::No {
            let y = line as f32 * lh;
            if t.reveal == Reveal::Center && (y < g.scroll.y + lh || y > g.scroll.y + text.height() - 3.0 * lh) {
                g.scroll.y = y - text.height() * 0.4;
            }
            g.scroll.y = g.scroll.y.min(y - lh).max(y + 2.0 * lh - text.height());
            let x = g.x(ui, &t.buf, head) - text.left() + g.scroll.x;
            g.scroll.x = g.scroll.x.min((x - 4.0 * cw).max(0.0)).max(x + 6.0 * cw - text.width());
            t.reveal = Reveal::No;
        }
        g.scroll.y = g.scroll.y.clamp(0.0, max_y).round();
        g.scroll.x = g.scroll.x.max(0.0).round();
        t.scroll = g.scroll;

        self.paint(ui, &g, rect, resp.has_focus());
        self.popups(&ctx, ui, &g, rect);
        let t = &self.tabs[i];
        if t.path.is_none() && t.buf.is_empty() && !t.buf.dirty() && self.tabs.len() == 1 {
            self.start_screen(ui, rect);
        }
        if resp.has_focus() {
            let t = &self.tabs[i];
            let c = Rect::from_min_size(pos2(g.x(ui, &t.buf, head), g.y(line)), vec2(1.0, lh));
            ctx.output_mut(|o| {
                o.ime = Some(egui::output::IMEOutput { purpose: Default::default(), rect: text, cursor_rect: c, should_interrupt_composition: false })
            });
        }
    }

    fn keys(&mut self, ctx: &egui::Context, page: usize) {
        let events = ctx.input(|i| i.events.clone());
        for e in events {
            let i = self.active;
            if matches!(e, Event::Text(_) | Event::Paste(_) | Event::Key { pressed: true, .. }) {
                self.pointing = false;
                self.hover = None;
            }
            match e {
                Event::Text(s) | Event::Ime(egui::ImeEvent::Commit(s)) => {
                    let s: String = s.chars().filter(|c| !c.is_control()).collect();
                    if s.is_empty() {
                        continue;
                    }
                    let t = &mut self.tabs[i];
                    let p = t.buf.sel.start();
                    let code = !t.plain && !matches!(t.lx.context(&t.buf, p, t.cpp), Tok::Str | Tok::Comment);
                    t.buf.type_text(&s, code);
                    self.edited();
                    let c = s.chars().last();
                    if code && matches!(c, Some('(' | ',')) || self.sig.is_some() {
                        self.want_sig = true;
                    }
                    self.update_popup(c, false);
                }
                Event::Paste(s) => {
                    self.tabs[i].buf.insert(&s);
                    self.edited();
                    self.popup = None;
                }
                Event::Copy => ctx.copy_text(self.tabs[i].buf.copy()),
                Event::Cut => {
                    ctx.copy_text(self.tabs[i].buf.cut());
                    self.edited();
                    self.popup = None;
                }
                Event::Key { key, pressed: true, modifiers: m, .. } => self.key(key, m, page),
                _ => {}
            }
        }
    }
    fn edited(&mut self) {
        let i = self.active;
        self.sync(i);
        self.tabs[i].reveal = Reveal::Near;
        self.check_stops();
    }
    fn key(&mut self, key: Key, m: egui::Modifiers, page: usize) {
        let i = self.active;
        let (ctrl, shift, alt) = (m.command || m.ctrl, m.shift, m.alt);
        if ctrl && alt {
            return; // AltGr
        }
        if let Some(p) = self.popup.as_mut().filter(|p| !p.list.is_empty()) {
            let n = p.list.len();
            let plain = !ctrl && !alt && !shift;
            match key {
                Key::ArrowDown if plain => { p.sel = (p.sel + 1) % n; p.chosen = true; return }
                Key::ArrowUp if plain => { p.sel = (p.sel + n - 1) % n; p.chosen = true; return }
                Key::PageDown if plain => { p.sel = (p.sel + 8).min(n - 1); p.chosen = true; return }
                Key::PageUp if plain => { p.sel = p.sel.saturating_sub(8); p.chosen = true; return }
                Key::Escape => { self.popup = None; return }
                Key::Tab if plain => { self.accept(true); self.sync(i); return }
                Key::Enter if plain => {
                    let b = &self.tabs[i].buf;
                    let exact = p.list[p.sel].item.insert == b.slice(p.start, b.sel.head);
                    if p.chosen || !(exact || p.soft) {
                        self.accept(false);
                        return;
                    }
                }
                _ => {}
            }
        }
        let t = &mut self.tabs[i];
        let b = &mut t.buf;
        let v = b.version;
        let mut keep = false;
        match key {
            Key::ArrowLeft if !alt => b.left(shift, ctrl),
            Key::ArrowRight if !alt => b.right(shift, ctrl),
            Key::ArrowUp if alt => b.move_lines(false),
            Key::ArrowDown if alt => b.move_lines(true),
            Key::ArrowUp if ctrl => { t.scroll.y -= 20.0; return }
            Key::ArrowDown if ctrl => { t.scroll.y += 20.0; return }
            Key::ArrowUp => b.vertical(-1, shift),
            Key::ArrowDown => b.vertical(1, shift),
            Key::PageUp => b.vertical(-(page.max(2) as isize - 1), shift),
            Key::PageDown => b.vertical(page.max(2) as isize - 1, shift),
            Key::Home if ctrl => b.move_to(0, shift),
            Key::End if ctrl => b.move_to(b.len(), shift),
            Key::Home => b.home(shift),
            Key::End => b.end(shift),
            Key::Enter => {
                if ctrl {
                    b.end(false);
                }
                let p = b.sel.start();
                let code = !t.plain && !matches!(t.lx.context(b, p, t.cpp), Tok::Str | Tok::Comment);
                b.newline(code)
            }
            Key::Backspace => { b.backspace(ctrl); keep = true }
            Key::Delete => { b.delete(ctrl); keep = true }
            Key::Tab if ctrl || alt => return,
            Key::Tab if shift => {
                if !t.stops.is_empty() {
                    self.next_stop(true);
                    return;
                }
                b.outdent()
            }
            Key::Tab => {
                if self.next_stop(false) {
                    return;
                }
                self.tabs[i].buf.tab()
            }
            Key::Escape => {
                if self.sig.take().is_none() {
                    if !t.stops.is_empty() {
                        self.end_stops();
                    } else if self.find.open {
                        self.find.open = false;
                    } else {
                        let h = b.sel.head;
                        b.move_to(h, false);
                    }
                }
                self.hover = None;
                return;
            }
            Key::Space if ctrl => {
                self.update_popup(None, true);
                return;
            }
            Key::A if ctrl => b.select_all(),
            Key::Z if ctrl && !shift => { b.undo(); }
            Key::Y if ctrl => { b.redo(); }
            Key::Z if ctrl && shift => { b.redo(); }
            Key::D if ctrl => b.duplicate(),
            Key::K if ctrl && shift => b.delete_line(),
            Key::L if ctrl => { let l = b.line_of(b.sel.head); b.select_line(l) }
            Key::Slash if ctrl && !t.plain => b.toggle_comment(),
            _ => return,
        }
        if self.tabs[i].buf.version != v {
            self.edited();
        } else {
            self.tabs[i].reveal = Reveal::Near;
            self.check_stops();
        }
        if keep && self.popup.is_some() {
            self.update_popup(None, false);
        } else {
            self.popup = None;
        }
        if let Some(s) = &self.sig {
            let b = &self.tabs[i].buf;
            if b.line_of(b.sel.head) == s.line { self.want_sig = true } else { self.sig = None }
        }
    }

    fn mouse(&mut self, ui: &egui::Ui, resp: &egui::Response, g: &mut Geo, rect: Rect) {
        let i = self.active;
        let ctx = ui.ctx();
        let (at, mods, pressed, down) = ctx.input(|i| (i.pointer.interact_pos(), i.modifiers, i.pointer.primary_pressed(), i.pointer.primary_down()));
        // Vertical scroll bar.
        let lines = self.tabs[i].buf.lines() as f32;
        let track = Rect::from_min_max(pos2(rect.right() - 12.0, rect.top()), rect.max);
        let sb = ui.interact(track, Id::unique("vbar"), Sense::click_and_drag());
        if let (true, Some(p)) = (sb.is_pointer_button_down_on(), at) {
            let full = lines * g.lh + g.text.height() * 0.5;
            let thumb = (g.text.height() / full).clamp(0.05, 1.0) * track.height();
            let f = ((p.y - track.top() - thumb * 0.5) / (track.height() - thumb).max(1.0)).clamp(0.0, 1.0);
            g.scroll.y = f * (full - g.text.height()).max(0.0);
        }
        if resp.hovered() || resp.dragged() {
            let (d, z) = ctx.input(|i| (i.smooth_scroll_delta(), i.zoom_delta()));
            if z != 1.0 && mods.ctrl {
                self.zoom(if z > 1.0 { 0.5 } else { -0.5 });
            } else if d != Vec2::ZERO {
                g.scroll -= d;
                self.hover = None;
                if d.y.abs() > 1.0 {
                    self.popup = None;
                }
            }
            if at.is_some_and(|p| p.x < g.text.left()) {
                ctx.set_cursor_icon(egui::CursorIcon::Default)
            } else {
                ctx.set_cursor_icon(egui::CursorIcon::Text)
            }
        }
        let Some(at) = at else { return };
        let max = (lines * g.lh - g.text.height() * 0.5).max(0.0);
        g.scroll.y = g.scroll.y.clamp(0.0, max);
        let b = &mut self.tabs[i].buf;
        if resp.is_pointer_button_down_on() && pressed {
            resp.request_focus();
            let p = g.pos(ui, b, at);
            if at.x < g.text.left() {
                let l = b.line_of(p);
                b.select_line(l);
            } else {
                b.move_to(p, mods.shift);
            }
            self.popup = None;
            self.sig = None;
            self.hover = None;
            self.check_stops();
            if mods.ctrl {
                self.goto_definition();
            }
            return;
        }
        if resp.secondary_clicked() {
            // Right-click acts on the word under the pointer, unless it is on the selection.
            let p = g.pos(ui, b, at);
            if p < b.sel.start() || p > b.sel.end() || b.sel.is_empty() {
                b.move_to(p, false);
            }
            self.popup = None;
            self.sig = None;
            self.hover = None;
            self.check_stops();
            return;
        }
        if resp.triple_clicked() {
            let l = b.line_of(g.pos(ui, b, at));
            b.select_line(l);
        } else if resp.double_clicked() {
            let p = g.pos(ui, b, at);
            b.select_word(p);
        } else if down && resp.dragged_by(egui::PointerButton::Primary) && resp.drag_delta() != Vec2::ZERO && at.x >= g.text.left() - 40.0 {
            let p = g.pos(ui, b, at);
            if p != b.sel.head {
                b.move_to(p, true);
                self.tabs[i].reveal = Reveal::Near;
            }
        } else if resp.dragged() && !g.text.y_range().contains(at.y) {
            // Held past the edge: keep scrolling.
            let p = g.pos(ui, b, at);
            b.move_to(p, true);
            self.tabs[i].reveal = Reveal::Near;
            ctx.request_repaint_after(Duration::from_millis(30));
        }
        // Hover: rest the pointer on a word.
        let b = &self.tabs[i].buf;
        if ctx.input(|i| i.pointer.delta() != Vec2::ZERO) {
            self.pointing = true;
        }
        let inside = self.pointing && !self.covered() && resp.hovered() && g.text.contains(at) && !down && self.popup.is_none();
        let p = g.pos(ui, b, at);
        let line = b.line_of(p);
        let on_text = inside && at.y < g.y(line) + g.lh && at.x <= g.x(ui, b, b.line_end(line)) + 2.0;
        // The nearest gap may be after the letter pointed at.
        let p = if p > 0 && on_text && g.x(ui, b, p) > at.x { p - 1 } else { p };
        if self.covered() || !self.pointing || egui::Popup::is_any_open(ctx) || egui::DragAndDrop::has_any_payload(ctx) {
            self.hover = None;
        } else if !on_text {
            if self.hover.as_ref().is_some_and(|h| h.at.distance(at) > 14.0) {
                self.hover = None;
            }
        } else {
            let w = b.word_at(p);
            let same = self.hover.as_ref().is_some_and(|h| h.pos == p || (w.0 < w.1 && h.pos >= w.0 && h.pos < w.1));
            if !same {
                self.hover = Some(Hover { pos: p, at, since: Instant::now(), text: None, asked: !b.char(p).is_some_and(is_word) });
                ctx.request_repaint_after(Duration::from_millis(470));
            }
        }
    }

    fn paint(&mut self, ui: &egui::Ui, g: &Geo, rect: Rect, focus: bool) {
        let th = self.theme;
        let i = self.active;
        let head = self.tabs[i].buf.sel.head;
        let sel = self.tabs[i].buf.sel;
        let caret_line = self.tabs[i].buf.line_of(head);
        let first = (g.scroll.y / g.lh) as usize;
        let last = (first + (g.text.height() / g.lh) as usize + 2).min(self.tabs[i].buf.lines());
        let p = ui.painter_at(rect);
        let inner = p.with_clip_rect(g.text.expand2(vec2(2.0, 4.0)));
        p.rect(rect, 10.0, th.bg, Stroke::new(1.0, th.border), StrokeKind::Inside);
        if sel.is_empty() {
            p.rect_filled(Rect::from_min_size(pos2(rect.left() + 4.0, g.y(caret_line)), vec2(rect.width() - 8.0, g.lh)), 5.0, th.line);
        }
        let t = &mut self.tabs[i];
        let pair = if sel.is_empty() && !t.plain { t.lx.matching(&t.buf, head, t.cpp) } else { None };
        let b = &t.buf;
        // A highlighted range of text, across as many visible lines as it covers.
        let mark = |a: usize, z: usize, c: Color32, tail: bool| {
            let (la, lz) = (b.line_of(a), b.line_of(z));
            for l in la.max(first)..=lz.min(last.saturating_sub(1)) {
                let x0 = if l == la { g.x(ui, b, a) } else { g.text.left() - g.scroll.x };
                let mut x1 = if l == lz { g.x(ui, b, z) } else { g.x(ui, b, b.line_end(l)) };
                if l < lz && tail {
                    x1 += g.cw * 0.6;
                }
                inner.rect_filled(Rect::from_min_max(pos2(x0, g.y(l)), pos2(x1, g.y(l) + g.lh)), 2.0, c);
            }
        };
        if self.find.open {
            let (lo, hi) = (b.line_start(first), b.line_end(last.saturating_sub(1)));
            let from = self.find.hits.partition_point(|h| h.1 < lo);
            for h in self.find.hits[from..].iter().take_while(|h| h.0 <= hi && h.1 <= b.len()) {
                mark(h.0, h.1, th.accent.gamma_multiply(0.28), false);
            }
        }
        if !sel.is_empty() {
            mark(sel.start(), sel.end(), th.sel, true);
        }
        if let Some(gr) = t.stops.get(t.stop) {
            let (a, z) = gr[0];
            let r = Rect::from_min_max(pos2(g.x(ui, b, a), g.y(b.line_of(a))), pos2(g.x(ui, b, z).max(g.x(ui, b, a) + 2.0), g.y(b.line_of(a)) + g.lh));
            inner.rect_stroke(r, 2.0, Stroke::new(1.0, th.accent.gamma_multiply(0.7)), StrokeKind::Outside);
        }
        if let Some((x, y)) = pair {
            for q in [x, y] {
                let r = Rect::from_min_size(pos2(g.x(ui, b, q), g.y(b.line_of(q))), vec2(g.cw, g.lh));
                inner.rect(r, 2.0, th.sel, Stroke::new(1.0, th.accent.gamma_multiply(0.6)), StrokeKind::Inside);
            }
        }
        let red: Vec<usize> = t.problems().filter(|d| d.critical).map(|d| b.line_of(d.start)).collect();
        for l in first..last {
            let y = g.y(l);
            let bad = red.contains(&l);
            if bad {
                p.rect_filled(Rect::from_min_max(pos2(rect.left() + 4.0, y + 1.0), pos2(g.text.left() - g.cw, y + g.lh - 1.0)), 5.0, th.error);
            }
            p.text(pos2(g.text.left() - 1.5 * g.cw, y + g.lh * 0.5), Align2::RIGHT_CENTER, l + 1, FontId::monospace(g.font.size * 0.9),
                if bad { th.bg } else if l == caret_line { th.text } else { th.dim.gamma_multiply(0.8) });
            let text = b.line_text(l);
            if text.is_empty() {
                continue;
            }
            // Indent guides.
            let ind = b.visual_col(b.line_start(l) + b.indent_of(l).chars().count());
            for k in (TAB..ind).step_by(TAB) {
                let x = (g.text.left() + k as f32 * g.cw - g.scroll.x).round() + 0.5;
                inner.vline(x, y..=y + g.lh, Stroke::new(1.0, th.border.gamma_multiply(0.7)));
            }
            let spans = if t.plain { vec![] } else { t.lx.line(b, l, t.cpp) };
            let long = text.len() > LONG;
            let from = if long { (g.scroll.x / g.cw) as usize } else { 0 };
            let cols = if long { from..from + (g.text.width() / g.cw) as usize + 2 } else { 0..usize::MAX };
            let gal = inner.layout_job(job(&text, &spans, &g.font, th, cols));
            let dy = ((g.lh - gal.size().y) * 0.5).round();
            inner.galley(pos2(g.text.left() + from as f32 * g.cw - g.scroll.x, y + dy), gal, th.text);
        }
        // Squiggles.
        let mut said = vec![false; last - first];
        // The critical ones last, so nothing covers them.
        for d in t.problems().filter(|d| !d.critical).chain(t.problems().filter(|d| d.critical)) {
            let l = b.line_of(d.start);
            if l < first || l >= last {
                continue;
            }
            let c = if d.error || d.critical { th.error } else { th.warn };
            let x0 = g.x(ui, b, d.start);
            let end = d.end.min(b.line_end(l));
            let x1 = g.x(ui, b, end).max(x0 + g.cw);
            let y = g.y(l) + g.lh - 2.5;
            let n = (((x1 - x0) / 3.0).ceil() as usize).clamp(2, 600);
            let pts = (0..=n).map(|k| pos2((x0 + k as f32 * 3.0).min(x1), y + if k % 2 == 0 { 1.2 } else { -1.2 })).collect();
            inner.line(pts, Stroke::new(if d.critical { 1.8 } else { 1.2 }, c));
            if !d.critical {
                if red.contains(&l) {
                    continue;
                }
                p.circle_filled(pos2(rect.left() + g.cw * 0.6, g.y(l) + g.lh * 0.5), 3.0, c);
            } else if !std::mem::replace(&mut said[l - first], true) {
                // The message itself, right after the code.
                let x = g.x(ui, b, b.line_end(l)) + 2.0 * g.cw;
                let f = FontId::proportional(g.font.size * 0.88);
                let room = g.text.right() - x - 14.0;
                if room > 60.0 {
                    let gal = inner.layout_no_wrap(crate::ui::fit(&inner, &d.text, &f, room), f, th.error);
                    let r = Rect::from_min_size(pos2(x, g.y(l) + 1.0), vec2(gal.size().x + 14.0, g.lh - 2.0));
                    inner.rect_filled(r, 5.0, th.error.gamma_multiply(0.16));
                    inner.galley(pos2(x + 7.0, r.center().y - gal.size().y * 0.5), gal, th.error);
                }
            }
        }
        // No blinking, and so no work at all, while another window is in front.
        if focus && ui.input(|i| i.focused) {
            let now = ui.input(|i| i.time);
            let since = now - ui.data_mut(|d| {
                let s = d.get_temp_mut_or::<(usize, i32, f64)>(Id::unique("blink"), (usize::MAX, 0, now));
                if (s.0, s.1) != (head, b.version) {
                    *s = (head, b.version, now);
                }
                s.2
            });
            if (since / 0.53) as i64 % 2 == 0 {
                let x = g.x(ui, b, head).round();
                inner.rect_filled(Rect::from_min_size(pos2(x - 1.0, g.y(caret_line) + 1.0), vec2(2.0, g.lh - 2.0)), 0.0, th.accent);
            }
            ui.ctx().request_repaint_after(Duration::from_secs_f64(0.53 - since % 0.53 + 0.01));
        }
        // Scroll bar with marks for problems.
        let full = b.lines() as f32 * g.lh + g.text.height() * 0.5;
        let track = Rect::from_min_max(pos2(rect.right() - 12.0, rect.top()), rect.max);
        if full > g.text.height() * 1.5 {
            let h = (g.text.height() / full).clamp(0.05, 1.0) * track.height();
            let f = g.scroll.y / (full - g.text.height()).max(1.0);
            let r = Rect::from_min_size(pos2(track.left() + 3.0, track.top() + f * (track.height() - h)), vec2(7.0, h));
            p.rect_filled(r, 3.5, th.dim.gamma_multiply(0.35));
        }
        for d in t.problems() {
            let y = track.top() + b.line_of(d.start) as f32 / b.lines() as f32 * track.height();
            p.rect_filled(Rect::from_min_size(pos2(track.left() + 3.0, y), vec2(7.0, 2.5)), 0.0, if d.error || d.critical { th.error } else { th.warn });
        }
    }

    fn popups(&mut self, ctx: &egui::Context, ui: &egui::Ui, g: &Geo, rect: Rect) {
        let th = self.theme;
        let i = self.active;
        let frame = egui::Frame::new().fill(th.panel).stroke(Stroke::new(1.0, th.border)).corner_radius(8.0).shadow(crate::app::shadow()).inner_margin(egui::Margin::same(5));
        let caret_y = g.y(self.tabs[i].buf.line_of(self.tabs[i].buf.sel.head));
        let mut below = true;
        let mut clicked = false;
        if let Some(p) = self.popup.as_mut().filter(|p| !p.list.is_empty()) {
            let x = g.x(ui, &self.tabs[i].buf, p.start);
            let rows = p.list.len().min(10);
            let rh = (g.lh * 1.02).round();
            let fs = g.font.size * 0.94;
            let f = FontId::monospace(fs);
            let cw = g.cw * 0.94;
            let w_of = |r: &crate::complete::Ranked| (r.item.name.chars().count() + r.item.sig.chars().count().min(44) + r.item.detail.chars().count().min(30) + 7) as f32 * cw;
            let top = scroll_top(ctx, p.sel, p.list.len(), rows);
            let w = p.list[top..top + rows].iter().map(w_of).fold(cw * 34.0, f32::max).min((rect.width() - 20.0).min(760.0));
            let h = rows as f32 * rh + rh + 12.0;
            below = caret_y + g.lh + h < rect.bottom() || caret_y - rect.top() < h;
            let y = if below { caret_y + g.lh + 2.0 } else { caret_y - h - 2.0 };
            let x = (x - 30.0).min(rect.right() - w - 14.0).max(rect.left() + 4.0);
            let area = egui::Area::new(Id::unique("complete")).order(egui::Order::Foreground).fixed_pos(pos2(x, y)).constrain(false).show(ctx, |ui| {
                frame.show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for k in top..top + rows {
                        let r = &p.list[k];
                        let (rc, resp) = ui.allocate_exact_size(vec2(w, rh), Sense::click());
                        let pt = ui.painter().with_clip_rect(rc);
                        if k == p.sel {
                            if p.soft && !p.chosen {
                                pt.rect_stroke(rc, 3.0, Stroke::new(1.0, th.accent.gamma_multiply(0.6)), StrokeKind::Inside);
                            } else {
                                pt.rect_filled(rc, 3.0, th.sel);
                            }
                        } else if resp.hovered() {
                            pt.rect_filled(rc, 3.0, th.line);
                        }
                        let (tag, tc) = match r.item.kind {
                            Kind::Func => ("f", th.func),
                            Kind::Var => ("v", th.text),
                            Kind::Field => ("m", th.text),
                            Kind::Type => ("t", th.types),
                            Kind::Keyword => ("k", th.keyword),
                            Kind::Macro => ("#", th.macros),
                            Kind::File => ("h", th.string),
                            Kind::Const => ("c", th.number),
                            Kind::Snippet => ("{}", th.accent),
                            Kind::Module => ("n", th.types),
                            Kind::Word => ("w", th.dim),
                        };
                        let mid = rc.center().y;
                        pt.text(pos2(rc.left() + cw * 1.3, mid), Align2::CENTER_CENTER, tag, f.clone(), tc);
                        let mut j = LayoutJob::default();
                        j.wrap.max_width = f32::INFINITY;
                        for (n, ch) in r.item.name.chars().enumerate() {
                            j.append(&ch.to_string(), 0.0, fmt(&f, if r.hits.contains(&n) { th.accent } else { th.text }));
                        }
                        let sig: String = r.item.sig.chars().take(44).collect();
                        let more = if r.overloads > 0 { format!("  +{}", r.overloads) } else { String::new() };
                        let cut = if r.item.sig.chars().count() > 44 { "..." } else { "" };
                        j.append(&format!("{sig}{cut}{more}"), 0.0, fmt(&f, th.dim));
                        let gal = pt.layout_job(j);
                        let left = rc.left() + cw * 2.8;
                        let used = left + gal.size().x;
                        pt.galley(pos2(left, mid - gal.size().y * 0.5), gal, th.text);
                        let d: String = r.item.detail.chars().take(30).collect();
                        let dg = pt.layout_no_wrap(d, f.clone(), th.dim);
                        if used + dg.size().x + cw * 2.0 < rc.right() {
                            pt.galley(pos2(rc.right() - dg.size().x - cw * 0.6, mid - dg.size().y * 0.5), dg, th.dim);
                        }
                        if resp.clicked() {
                            p.sel = k;
                            p.chosen = true;
                            clicked = true;
                        }
                    }
                    let cur = &p.list[p.sel.min(p.list.len() - 1)].item;
                    let note = match (&cur.include, cur.source) {
                        (Some(h), _) => format!("Tab or Enter also adds #include {h}"),
                        (_, Source::Word) if p.soft => "Words from this file. Tab inserts, Enter is a new line".into(),
                        (_, Source::Postfix) => "Rewrites the expression before the dot".into(),
                        _ => format!("{} of {}", p.sel + 1, p.list.len()),
                    };
                    let (rc, _) = ui.allocate_exact_size(vec2(w, rh), Sense::hover());
                    ui.painter().with_clip_rect(rc).text(rc.left_center() + vec2(cw * 0.6, 1.0), Align2::LEFT_CENTER, note, FontId::proportional(fs * 0.86), th.dim);
                });
            });
            if ctx.rect_contains_pointer(area.response.layer_id, area.response.rect) {
                // The wheel walks through the list.
                let d = ctx.input(|i| i.smooth_scroll_delta().y) / rh;
                let steps = ctx.data_mut(|m| {
                    let a = m.get_temp_mut_or::<f32>(Id::unique("complete-wheel"), 0.0);
                    *a += d;
                    let w = a.trunc();
                    *a -= w;
                    w as isize
                });
                if steps != 0 {
                    p.sel = (p.sel as isize - steps).clamp(0, p.list.len() as isize - 1) as usize;
                    p.chosen = true;
                    ctx.request_repaint();
                }
            }
        }
        if clicked {
            self.accept(true);
            self.focus_editor = true;
        }
        if let Some(s) = &self.sig {
            let mut j = LayoutJob::default();
            let f = FontId::monospace(g.font.size * 0.94);
            j.wrap.max_width = (rect.width() * 0.8).max(200.0);
            for (k, t) in s.parts.iter().enumerate() {
                j.append(t, 0.0, fmt(&f, if k == 1 { th.accent } else { th.dim }));
            }
            if s.more > 0 {
                j.append(&format!("   +{} more", s.more), 0.0, fmt(&f, th.dim));
            }
            let gal = ui.painter().layout_job(j);
            let h = gal.size().y + 12.0;
            // On the side the completion list is not using.
            let up = caret_y - h - 3.0;
            let y = if (below && up >= rect.top()) || self.popup.as_ref().is_some_and(|p| !p.list.is_empty() && below) { up.max(0.0) } else { caret_y + g.lh + 3.0 };
            let x = g.x(ui, &self.tabs[i].buf, self.tabs[i].buf.sel.head).min(rect.right() - gal.size().x - 24.0).max(rect.left() + 4.0);
            egui::Area::new(Id::unique("sig")).order(egui::Order::Foreground).fixed_pos(pos2(x, y)).constrain(false).interactable(false).show(ctx, |ui| {
                frame.show(ui, |ui| {
                    ui.add(egui::Label::new(gal));
                });
            });
        }
        if let Some(h) = self.hover.as_ref().filter(|h| self.popup.is_none() && h.since.elapsed() >= Duration::from_millis(430)) {
            let probs: Vec<_> = self.tabs[i].problems().filter(|d| d.start <= h.pos && h.pos < d.end.max(d.start + 1)).collect();
            if probs.is_empty() && h.text.is_none() {
                return;
            }
            let line = self.tabs[i].buf.line_of(h.pos);
            let (y, piv) = if g.y(line) < rect.center().y { (g.y(line) + g.lh + 2.0, Align2::LEFT_TOP) } else { (g.y(line) - 2.0, Align2::LEFT_BOTTOM) };
            let x = h.at.x.min(rect.right() - 430.0).max(rect.left() + 4.0);
            egui::Area::new(Id::unique("hover")).order(egui::Order::Foreground).pivot(piv).fixed_pos(pos2(x, y)).interactable(false).show(ctx, |ui| {
                frame.inner_margin(egui::Margin::same(8)).show(ui, |ui| {
                    ui.set_max_width(520.0);
                    for d in probs {
                        ui.label(egui::RichText::new(&d.text).color(if d.error || d.critical { th.error } else { th.warn }));
                        if !d.help.is_empty() {
                            ui.label(egui::RichText::new(&d.help).color(th.text));
                        }
                    }
                    if let Some(t) = &h.text {
                        ui.label(egui::RichText::new(t).font(FontId::monospace(g.font.size * 0.88)));
                    }
                });
            });
        }
    }
}
/// First visible row of the list: moves only when the selection would leave the window.
fn scroll_top(ctx: &egui::Context, sel: usize, n: usize, rows: usize) -> usize {
    ctx.data_mut(|d| {
        let t = d.get_temp_mut_or::<usize>(Id::unique("complete-top"), 0);
        *t = (*t).min(sel).max((sel + 1).saturating_sub(rows)).min(n - rows);
        *t
    })
}
