//! Small drawn parts of the interface: icons, buttons and the file tree.
use crate::store;
use crate::theme::Theme;
use egui::{self, Align2, Color32, FontId, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq)]
pub enum Icon {
    Side, New, Open, Save, Search, Gear, Play, Stop, Terminal, Close, Folder, FolderOpen, Palette, Clear, Problems, Refresh, Left, Right, Down, Update, Beside,
}
/// Icons are drawn from lines, so they stay sharp at every size and follow the theme.
pub fn icon(p: &egui::Painter, i: Icon, c: Pos2, s: f32, col: Color32) {
    let st = Stroke::new((s * 0.1).max(1.3), col);
    let at = |x: f32, y: f32| pos2(c.x + x * s, c.y + y * s);
    let l = |pts: &[(f32, f32)]| {
        p.line(pts.iter().map(|q| at(q.0, q.1)).collect(), st);
    };
    let r = |a: (f32, f32), b: (f32, f32), k: f32| Rect::from_min_max(at(a.0, a.1), at(b.0, b.1)).expand(k);
    match i {
        Icon::Side => {
            p.rect_stroke(r((-0.45, -0.38), (0.45, 0.38), 0.0), 2.5, st, StrokeKind::Middle);
            l(&[(-0.14, -0.38), (-0.14, 0.38)]);
        }
        Icon::Beside => {
            p.rect_stroke(r((-0.45, -0.38), (0.45, 0.38), 0.0), 2.5, st, StrokeKind::Middle);
            l(&[(0.0, -0.38), (0.0, 0.38)]);
        }
        Icon::New => {
            l(&[(0.0, -0.4), (0.0, 0.4)]);
            l(&[(-0.4, 0.0), (0.4, 0.0)]);
        }
        Icon::Open | Icon::Folder | Icon::FolderOpen => {
            l(&[(-0.45, 0.35), (-0.45, -0.33), (-0.12, -0.33), (0.0, -0.18), (0.45, -0.18), (0.45, 0.35), (-0.45, 0.35)]);
            if i == Icon::FolderOpen {
                l(&[(-0.45, 0.02), (0.45, 0.02)]);
            }
        }
        Icon::Save => {
            l(&[(-0.4, -0.4), (0.22, -0.4), (0.4, -0.22), (0.4, 0.4), (-0.4, 0.4), (-0.4, -0.4)]);
            l(&[(-0.2, 0.4), (-0.2, 0.06), (0.2, 0.06), (0.2, 0.4)]);
            l(&[(-0.16, -0.4), (-0.16, -0.18), (0.12, -0.18), (0.12, -0.4)]);
        }
        Icon::Search => {
            p.circle_stroke(at(-0.08, -0.08), s * 0.3, st);
            l(&[(0.15, 0.15), (0.42, 0.42)]);
        }
        Icon::Gear => {
            for (y, x) in [(-0.28, 0.15), (0.0, -0.18), (0.28, 0.08)] {
                l(&[(-0.42, y), (0.42, y)]);
                p.circle_filled(at(x, y), s * 0.12, col);
            }
        }
        Icon::Play => {
            p.add(egui::Shape::convex_polygon(vec![at(-0.28, -0.4), at(0.42, 0.0), at(-0.28, 0.4)], col, Stroke::NONE));
        }
        Icon::Stop => {
            p.rect_filled(r((-0.32, -0.32), (0.32, 0.32), 0.0), 2.0, col);
        }
        Icon::Terminal => {
            l(&[(-0.42, -0.3), (-0.12, 0.0), (-0.42, 0.3)]);
            l(&[(0.02, 0.32), (0.42, 0.32)]);
        }
        Icon::Close => {
            l(&[(-0.28, -0.28), (0.28, 0.28)]);
            l(&[(-0.28, 0.28), (0.28, -0.28)]);
        }
        Icon::Palette => {
            for (x, y) in [(-0.22, -0.22), (0.22, -0.22), (-0.22, 0.22), (0.22, 0.22)] {
                p.rect_stroke(Rect::from_center_size(at(x, y), vec2(s * 0.28, s * 0.28)), 1.5, st, StrokeKind::Middle);
            }
        }
        Icon::Clear => {
            l(&[(-0.4, -0.26), (0.4, -0.26)]);
            l(&[(-0.28, -0.26), (-0.22, 0.4), (0.22, 0.4), (0.28, -0.26)]);
            l(&[(-0.12, -0.4), (0.12, -0.4)]);
        }
        Icon::Problems => {
            l(&[(0.0, -0.4), (0.44, 0.36), (-0.44, 0.36), (0.0, -0.4)]);
            l(&[(0.0, -0.1), (0.0, 0.12)]);
            p.circle_filled(at(0.0, 0.24), s * 0.06, col);
        }
        Icon::Left => l(&[(0.14, -0.3), (-0.16, 0.0), (0.14, 0.3)]),
        Icon::Right => l(&[(-0.14, -0.3), (0.16, 0.0), (-0.14, 0.3)]),
        Icon::Down => l(&[(-0.3, -0.14), (0.0, 0.16), (0.3, -0.14)]),
        Icon::Update => {
            l(&[(0.0, -0.42), (0.0, 0.16)]);
            l(&[(-0.24, -0.06), (0.0, 0.18), (0.24, -0.06)]);
            l(&[(-0.38, 0.4), (0.38, 0.4)]);
        }
        Icon::Refresh => {
            let pts = (0..=20).map(|k| { let a = -0.5 + k as f32 * 0.27; at(0.34 * a.cos(), 0.34 * a.sin()) }).collect();
            p.line(pts, st);
            l(&[(0.36, -0.42), (0.32, -0.14), (0.06, -0.2)]);
        }
    }
}
pub fn icon_button(ui: &mut Ui, i: Icon, on: bool, th: &Theme, tip: &str) -> Response {
    let (r, resp) = ui.allocate_exact_size(vec2(32.0, 30.0), Sense::click());
    if on || resp.hovered() {
        ui.painter().rect_filled(r, 7.0, if on { th.sel } else { th.line });
    }
    let c = if on || resp.hovered() { th.text } else { th.dim };
    icon(ui.painter(), i, r.center(), 15.0, c);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip)
}
/// The filled Run / Stop button.
pub fn run_button(ui: &mut Ui, running: bool, busy: bool, th: &Theme) -> Response {
    let label = if running { "Stop" } else if busy { "Building" } else { "Run" };
    let (r, resp) = ui.allocate_exact_size(vec2(if busy && !running { 104.0 } else { 84.0 }, 30.0), Sense::click());
    let base = if running { th.error } else { th.accent };
    let fill = if busy && !running { base.gamma_multiply(0.75) } else if resp.is_pointer_button_down_on() { base.gamma_multiply(0.85) } else { base };
    let p = ui.painter();
    p.rect_filled(r, 8.0, fill);
    if resp.hovered() {
        p.rect_stroke(r, 8.0, Stroke::new(1.5, th.text.gamma_multiply(0.55)), StrokeKind::Outside);
    }
    icon(p, if running { Icon::Stop } else { Icon::Play }, r.left_center() + vec2(21.0, 0.0), 13.0, th.bg);
    p.text(r.left_center() + vec2(36.0, 0.0), Align2::LEFT_CENTER, label, FontId::proportional(14.0), th.bg);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}
/// Text shortened with "..." until it fits.
pub fn fit(p: &egui::Painter, s: &str, f: &FontId, w: f32) -> String {
    let width = |t: &str| p.layout_no_wrap(t.into(), f.clone(), Color32::WHITE).size().x;
    if width(s) <= w {
        return s.into();
    }
    let c: Vec<char> = s.chars().collect();
    let (mut lo, mut hi) = (0, c.len());
    while lo < hi {
        let m = (lo + hi).div_ceil(2);
        let t: String = c[..m].iter().collect::<String>() + "...";
        if width(&t) <= w { lo = m } else { hi = m - 1 }
    }
    c[..lo].iter().collect::<String>() + "..."
}
pub fn badge(name: &str, th: &Theme) -> (&'static str, Color32) {
    match name.rsplit_once('.').map(|x| x.1.to_ascii_lowercase()).as_deref() {
        Some("c") => ("C", th.keyword),
        Some("cpp") => ("C+", th.types),
        Some("txt") => ("T", th.string),
        _ => ("-", th.dim),
    }
}

pub enum Pick {
    Open(PathBuf),
    /// "New file" was chosen for this folder.
    NewIn(PathBuf),
    Delete(PathBuf),
    Rename(PathBuf),
    /// Show it next to the file in front.
    Beside(PathBuf),
}
/// The files of one folder, read only when a level is opened.
#[derive(Default)]
pub struct Tree {
    pub root: Option<PathBuf>,
    open: HashSet<PathBuf>,
    cache: HashMap<PathBuf, Vec<(PathBuf, String, bool)>>,
}
impl Tree {
    pub fn set(&mut self, root: Option<PathBuf>) {
        if self.root != root {
            self.open.clear();
            self.cache.clear();
            self.root = root;
        }
    }
    /// Open the levels above a file, so it can be seen.
    pub fn reveal(&mut self, file: &Path) {
        if let Some(r) = self.root.clone() {
            self.open.extend(file.ancestors().skip(1).take_while(|d| *d != r && d.starts_with(&r)).map(Path::to_path_buf));
        }
    }
    pub fn refresh(&mut self) {
        self.cache.clear();
    }
    fn list(&mut self, dir: &Path) -> &Vec<(PathBuf, String, bool)> {
        self.cache.entry(dir.to_path_buf()).or_insert_with(|| {
            // Shared by all folders on this level, so even a huge disk is listed at once.
            let mut budget = 6000;
            let mut v: Vec<_> = std::fs::read_dir(dir)
                .into_iter()
                .flatten()
                .flatten()
                .take(3000)
                .filter_map(|e| {
                    let n = e.file_name().to_string_lossy().to_string();
                    let d = e.path().is_dir();
                    // Only files Kasi opens, and folders that hold some.
                    let show = !n.starts_with('.') && if d { store::worth_showing(&e.path(), &mut budget) } else { store::allowed(&e.path()) };
                    show.then(|| (e.path(), n, d))
                })
                .collect();
            v.sort_by_key(|x| (!x.2, x.1.to_lowercase()));
            v
        })
    }
    fn rows(&mut self, dir: &Path, depth: usize, out: &mut Vec<(PathBuf, String, bool, usize)>) {
        for (p, n, d) in self.list(dir).clone() {
            let open = d && self.open.contains(&p);
            out.push((p.clone(), n, d, depth));
            if open && depth < 24 {
                self.rows(&p, depth + 1, out);
            }
        }
    }
    pub fn show(&mut self, ui: &mut Ui, th: &Theme, active: Option<&Path>) -> Option<Pick> {
        let root = self.root.clone()?;
        let mut rows = vec![];
        self.rows(&root, 0, &mut rows);
        let mut pick = None;
        ui.spacing_mut().item_spacing.y = 1.0;
        egui::ScrollArea::vertical().auto_shrink(false).show_rows(ui, 25.0, rows.len(), |ui, range| {
            for (path, name, dir, depth) in &rows[range] {
                let sense = if *dir { Sense::click() } else { Sense::click_and_drag() };
                let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 25.0), sense);
                if !*dir {
                    // Can be dropped on the text or the tabs.
                    resp.dnd_set_drag_payload(path.clone());
                }
                let on = active == Some(path);
                let p = ui.painter();
                if on || resp.hovered() {
                    p.rect_filled(r, 6.0, if on { th.sel } else { th.line });
                }
                let x = r.left() + 10.0 + *depth as f32 * 14.0;
                let c = if on { th.text } else { th.text.gamma_multiply(0.88) };
                if *dir {
                    icon(p, if self.open.contains(path) { Icon::FolderOpen } else { Icon::Folder }, pos2(x + 7.0, r.center().y), 13.0, th.dim);
                } else {
                    let (b, bc) = badge(name, th);
                    p.text(pos2(x + 7.0, r.center().y), Align2::CENTER_CENTER, b, FontId::monospace(11.5), bc);
                }
                let f = FontId::proportional(13.0);
                let t = fit(p, name, &f, r.right() - x - 28.0);
                p.text(pos2(x + 22.0, r.center().y), Align2::LEFT_CENTER, t, f, c);
                let place = if *dir { path.clone() } else { path.parent().unwrap_or(&root).to_path_buf() };
                resp.context_menu(|ui| {
                    if !*dir && ui.button("Open beside").clicked() {
                        pick = Some(Pick::Beside(path.clone()));
                        ui.close();
                    }
                    if ui.button("New file here").clicked() {
                        pick = Some(Pick::NewIn(place));
                        ui.close();
                    }
                    if !*dir && ui.button("Rename").clicked() {
                        pick = Some(Pick::Rename(path.clone()));
                        ui.close();
                    }
                    if !*dir && ui.button("Delete").clicked() {
                        pick = Some(Pick::Delete(path.clone()));
                        ui.close();
                    }
                });
                if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    if *dir {
                        if !self.open.remove(path) {
                            self.open.insert(path.clone());
                        }
                    } else {
                        pick = Some(Pick::Open(path.clone()));
                    }
                }
            }
        });
        pick
    }
}
