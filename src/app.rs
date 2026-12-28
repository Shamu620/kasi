//! The program: open files, clangd, menus, panels and dialogs. The text area itself is in `view`.
use crate::checks;
use crate::buffer::{Buffer, Change, Sel};
use crate::complete::{self, Item, Place, Ranked};
use crate::lsp::{self, Lsp, Msg};
use crate::store::{self, Backup, Settings};
use crate::syntax::{self, Lexer};
use crate::theme::{self, Theme};
use crate::term::{self, Term};
use crate::hover::{self, Card};
use crate::toolchain::{self, Built, Mode, Toolchain};
use crate::update::{self, Fetch, Release, Trouble};
use crate::ui::{self, Icon, Tree};
use egui::{self, Key, Modifiers, RichText};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

#[derive(Clone, Debug)]
pub struct Diag {
    pub start: usize,
    pub end: usize,
    pub error: bool,
    pub text: String,
    /// It compiles, but can crash, leak or lose data.
    pub critical: bool,
    /// Why it matters and what to do.
    pub help: String,
    /// The name it is about, for the ones Kasi finds itself.
    about: Option<(checks::Kind, String)>,
}
#[derive(Clone, Copy, PartialEq)]
pub enum Reveal {
    No,
    Near,
    Center,
}
pub struct Tab {
    pub id: u64,
    pub path: Option<PathBuf>,
    /// The path clangd knows this file by; unsaved files get a made-up one.
    lsp_path: PathBuf,
    pub uri: String,
    pub cpp: bool,
    /// A .txt file: no suggestions, colours or checking.
    pub plain: bool,
    latin1: bool,
    pub buf: Buffer,
    pub lx: Lexer,
    pub diags: Vec<Diag>,
    /// Critical mistakes found by Kasi or by the last build.
    own: Vec<Diag>,
    /// The versions of the text last checked in full, and last checked for mistakes that are gone.
    checked: (Option<i32>, i32),
    /// clangd has fully read this file at least once.
    parsed: bool,
    pub scroll: egui::Vec2,
    pub reveal: Reveal,
    opened: bool,
    mtime: Option<SystemTime>,
    backed_up: i32,
    changed_at: Instant,
    pub stops: Vec<Vec<(usize, usize)>>,
    /// Collapsed blocks.
    pub folds: Vec<crate::fold::Fold>,
    pub stop: usize,
}
impl Tab {
    pub fn name(&self) -> String {
        match &self.path {
            Some(p) => p.file_name().unwrap_or_default().to_string_lossy().to_string(),
            None => self.lsp_path.file_name().unwrap_or_default().to_string_lossy().to_string(),
        }
    }
    /// Everything to underline or list, the critical ones first, each said once.
    pub fn problems(&self) -> impl Iterator<Item = &Diag> {
        let line = |d: &Diag| self.buf.line_of(d.start);
        self.own.iter().chain(self.diags.iter().filter(move |d| !(d.critical && self.own.iter().any(|o| o.start == d.start || (o.text == d.text && line(o) == line(d))))))
    }
    fn mark(&mut self, list: Vec<checks::Critical>) {
        self.own = list
            .into_iter()
            .filter(|c| c.line < self.buf.lines())
            .map(|c| Diag { start: self.buf.pos(c.line, c.cols.0), end: self.buf.pos(c.line, c.cols.1), error: false, text: c.title, critical: true, help: c.help, about: Some((c.kind, c.var)) })
            .collect();
    }
    /// Look for critical mistakes: new ones once typing pauses, but fixed ones disappear at once.
    fn check(&mut self) {
        const BIG: usize = 400_000;
        let v = self.buf.version;
        if self.plain || self.checked.0 == Some(v) || self.buf.len() > BIG {
            return;
        }
        let full = self.checked.0.is_none() || self.changed_at.elapsed() >= Duration::from_millis(1500);
        if !full && (self.own.is_empty() || self.checked.1 == v) {
            return;
        }
        self.checked.1 = v;
        if full {
            self.checked.0 = Some(v);
        }
        let Some(mut found) = checks::look(&self.buf.text(), self.cpp) else { return };
        if !full {
            found.retain(|c| self.own.iter().any(|o| o.about.as_ref().is_some_and(|a| (a.0, &a.1) == (c.kind, &c.var))));
        }
        self.mark(found);
    }
}

pub struct Popup {
    pub place: Place,
    pub start: usize,
    local: Vec<Item>,
    server: Vec<Item>,
    pub list: Vec<Ranked>,
    pub sel: usize,
    /// The user moved through the list, so Enter means "take this one".
    pub chosen: bool,
    /// Weak guesses only: Enter stays a new line, Tab accepts.
    pub soft: bool,
    req: Option<i64>,
    asked: Option<usize>,
    complete: bool,
    guess: bool,
    want: bool,
}
pub struct Sig {
    /// Before, inside and after the current parameter.
    pub parts: [String; 3],
    pub more: usize,
    pub line: usize,
}
pub struct Hover {
    pub tab: u64,
    pub pos: usize,
    pub at: egui::Pos2,
    pub since: Instant,
    pub asked: bool,
    /// clangd's two answers: what it is, and where. Shown once both are in.
    said: Option<Card>,
    place: Option<Option<(PathBuf, [usize; 2])>>,
    pub card: Option<Card>,
    /// Where its code is, if that is a file Kasi opens, and the words on the button.
    pub to: Option<(PathBuf, [usize; 2], &'static str)>,
    /// Where the box was drawn, so the pointer can go there.
    pub rect: Option<egui::Rect>,
}
impl Hover {
    pub fn new(tab: u64, pos: usize, at: egui::Pos2, asked: bool) -> Hover {
        Hover { tab, pos, at, since: Instant::now(), asked, said: None, place: None, card: None, to: None, rect: None }
    }
}
/// The most files side by side.
pub const PANES: usize = 3;
/// Where a dragged file would go in the text area.
#[derive(Clone, Copy, PartialEq)]
enum Side {
    Left,
    On,
    Right,
}
/// The box for a file's new name.
struct NewName {
    path: PathBuf,
    name: String,
    error: Option<String>,
    fresh: bool,
}
enum Ask {
    Complete(u64),
    Sig(u64),
    Hover(u64, usize),
    /// Where the thing under the pointer is.
    Place(u64, usize),
    Goto,
    /// Tab and the version the edits were made for.
    Format(u64, i32),
    Rename(u64, i32, String),
}
/// The New file box.
struct Making {
    name: String,
    kind: usize,
    dir: Option<PathBuf>,
    error: Option<String>,
    fresh: bool,
}
#[derive(PartialEq, Clone, Copy)]
enum Panel {
    Closed,
    Problems,
    Run,
    Shell,
}
/// Where an update stands.
enum Update {
    None,
    /// Asked GitHub; true if the user is waiting for the answer.
    Looking(Receiver<Result<Option<Release>, Trouble>>, bool),
    Found(Release),
    Getting(Fetch, Release),
    Ready(PathBuf, Release),
    Trouble(Trouble, Release),
    /// The installer is waiting for this window to close.
    Going,
}
#[derive(Clone)]
enum Modal {
    CloseTab(u64),
    Quit,
    Changed(u64),
    Delete(PathBuf),
    /// The program is built, but has mistakes worth stopping for: where, what, and what to start.
    Critical(u64, Arc<Vec<(checks::Critical, String)>>, PathBuf),
    Message(String),
}
#[derive(Default)]
pub struct Find {
    pub open: bool,
    replace: bool,
    pub text: String,
    with: String,
    case: bool,
    word: bool,
    pub hits: Vec<(usize, usize)>,
    key: (u64, i32, String, bool, bool),
    focus: bool,
}
enum Job {
    Save(Backup),
    Remove(u32, u64),
    Settings(Box<Settings>),
}

pub struct App {
    pub tabs: Vec<Tab>,
    pub active: usize,
    /// The files on screen from left to right, by id. The active one is always among them, none is there twice.
    pub panes: Vec<u64>,
    /// How wide each is, compared to the others.
    pub shares: Vec<f32>,
    /// The place of the active one, so another file takes that same place.
    slot: usize,
    pub pane_rects: Vec<(u64, egui::Rect)>,
    /// A tab being dragged over the text.
    tab_drag: Option<u64>,
    new_name: Option<NewName>,
    pub settings: Settings,
    pub theme: &'static Theme,
    dir: PathBuf,
    next_id: u64,
    pub tc: Option<Toolchain>,
    clangd: Option<PathBuf>,
    lsp: Option<Lsp>,
    asks: HashMap<i64, Ask>,
    crashes: u32,
    restart_at: Option<Instant>,
    pub popup: Option<Popup>,
    pub sig: Option<Sig>,
    pub want_sig: bool,
    pub hover: Option<Hover>,
    pub find: Find,
    goto: Option<String>,
    recent: Vec<String>,
    panel: Panel,
    problems: Vec<toolchain::Problem>,
    /// The answer to come, whether to run it, and the tab and version it is for.
    building: Option<(Receiver<Built>, bool, u64, i32)>,
    /// A file on its way to the Recycle Bin.
    deleting: Option<(Receiver<Result<(), String>>, PathBuf)>,
    run: Term,
    shell: Term,
    focus_term: bool,
    tree: Tree,
    palette: Option<(String, usize)>,
    /// A list that opened this frame ignores the click that opened it.
    palette_new: bool,
    making: Option<Making>,
    modal: Option<Modal>,
    show_settings: bool,
    status: (String, Instant),
    stored: Settings,
    stored_at: Instant,
    /// The pointer moved since the last key press, so hovering is meant.
    pub pointing: bool,
    /// Where a column selection began (Alt+drag), as line and column.
    pub boxed: Option<(usize, usize)>,
    /// Collapsed-block labels as last drawn, and their lines.
    pub chips: Vec<(egui::Rect, usize)>,
    /// The button went down on an arrow, so moving on selects nothing.
    pub skip_drag: bool,
    jobs: Option<Sender<Job>>,
    worker: Option<std::thread::JoinHandle<()>>,
    mem: Arc<(AtomicU64, AtomicU64, AtomicU32)>,
    quitting: bool,
    update: Update,
    /// The card about it is open; otherwise there is only a button at the bottom.
    update_card: bool,
    /// Something was typed or clicked since "Update now", so ask before restarting.
    touched: bool,
    /// When to look for a new version, and how often there was no internet so far.
    look_at: Option<(Instant, u32)>,
    pub ctx: egui::Context,
    title: String,
    pub back: Vec<(PathBuf, usize)>,
    /// Text sizes passed through while zooming leave glyphs behind; drop them once it settles.
    zoomed: Option<Instant>,
    was_focused: bool,
    away_since: Option<Instant>,
    asleep: bool,
    pub focus_editor: bool,
    tab_scroll: f32,
    /// Where the tabs and the text are, for files dropped on them.
    strip: egui::Rect,
    pub text_rect: egui::Rect,
    tab_shown: (u64, usize, i32),
    /// New name being typed for the symbol under the caret.
    rename: Option<String>,
    started: Instant,
    /// Set when the editor's menu asks for the clipboard; the window delivers it.
    pub paste: bool,
}

/// A name C and C++ accept, and not one of their own words.
fn is_name(s: &str) -> bool {
    let mut c = s.chars();
    c.next().is_some_and(|c| c.is_alphabetic() || c == '_')
        && c.all(crate::buffer::is_word)
        && !syntax::KEYWORDS_CPP.contains(&s)
        && !syntax::KEYWORDS_C.contains(&s)
}
fn mtime(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

impl App {
    pub fn new(ctx: &egui::Context, files: Vec<PathBuf>) -> App {
        let dir = store::config_dir();
        let settings = Settings::load(&dir);
        let th = theme::by_name(&settings.theme);
        theme::apply_font(ctx, &settings.font);
        theme::apply(ctx, th);
        ctx.options_mut(|o| o.zoom_with_keyboard = false);

        // One background thread writes backups in order, so typing never waits for the disk.
        let (jtx, jrx) = channel::<Job>();
        let jdir = dir.clone();
        let worker = std::thread::spawn(move || {
            for j in jrx {
                match j {
                    Job::Save(b) => b.save(&jdir),
                    Job::Remove(pid, id) => Backup::remove(&jdir, pid, id),
                    Job::Settings(s) => s.save(&jdir),
                }
            }
        });
        let mem: Arc<(AtomicU64, AtomicU64, AtomicU32)> = Default::default();
        {
            let (mem, ctx) = (Arc::downgrade(&mem), ctx.clone());
            std::thread::spawn(move || {
                let me = sysinfo::Pid::from_u32(std::process::id());
                let Ok(mut s) = sysinfo::System::new() else { return };
                while let Some(m) = mem.upgrade() {
                    let c = m.2.load(Ordering::Relaxed);
                    let ids = [me, sysinfo::Pid::from_u32(c)];
                    s.refresh_processes(sysinfo::ProcessesToUpdate::Some(if c == 0 { &ids[..1] } else { &ids }), true);
                    let get = |p| s.process(p).map_or(0, |p| p.memory());
                    let (a, b) = (get(me), if c == 0 { 0 } else { get(ids[1]) });
                    let old = m.0.swap(a, Ordering::Relaxed) + m.1.swap(b, Ordering::Relaxed);
                    if old.abs_diff(a + b) > 1 << 20 {
                        ctx.request_repaint();
                    }
                    drop(m);
                    std::thread::sleep(Duration::from_secs(2));
                }
            });
        }
        let tc = toolchain::find(Some(&settings.compiler_dir));
        let mut app = App {
            tabs: vec![],
            active: 0,
            panes: vec![],
            shares: vec![],
            slot: 0,
            pane_rects: vec![],
            tab_drag: None,
            new_name: None,
            theme: th,
            dir: dir.clone(),
            next_id: 1,
            tc,
            clangd: toolchain::find_clangd(),
            lsp: None,
            asks: HashMap::new(),
            crashes: 0,
            restart_at: None,
            popup: None,
            sig: None,
            want_sig: false,
            hover: None,
            find: Find::default(),
            goto: None,
            recent: vec![],
            panel: Panel::Closed,
            problems: vec![],
            building: None,
            deleting: None,
            run: Term::for_programs(),
            shell: Term::default(),
            focus_term: false,
            tree: Tree::default(),
            palette: None,
            palette_new: false,
            making: None,
            modal: None,
            show_settings: false,
            status: (String::new(), Instant::now()),
            stored: settings.clone(),
            stored_at: Instant::now(),
            pointing: false,
            boxed: None,
            chips: vec![],
            skip_drag: false,
            jobs: Some(jtx),
            worker: Some(worker),
            mem,
            quitting: false,
            update: Update::None,
            update_card: false,
            touched: false,
            look_at: None,
            ctx: ctx.clone(),
            title: String::new(),
            back: vec![],
            zoomed: None,
            was_focused: true,
            away_since: None,
            asleep: false,
            focus_editor: true,
            tab_scroll: 0.0,
            strip: egui::Rect::NOTHING,
            text_rect: egui::Rect::NOTHING,
            tab_shown: (0, 0, 0),
            rename: None,
            started: Instant::now(),
            paste: false,
            settings,
        };
        app.tree.set(app.settings.folder.clone().filter(|d| d.is_dir()));
        app.start_clangd();
        let (open, seen) = (app.settings.open.clone(), app.settings.files.clone());
        for p in open {
            if p.is_file() && store::allowed(&p) {
                app.open(&p);
            }
        }
        // Files may have gone missing meanwhile, so find the last one by name rather than by number.
        let front = app.settings.open.get(app.settings.active).cloned();
        app.active = app.tabs.iter().position(|t| t.path == front).unwrap_or(0);
        app.settings.files = seen;
        app.recover();
        if !app.settings.updating.is_empty() {
            // After an update the same tab is in front, also when others had unsaved text to bring back.
            if let Some(i) = app.tabs.iter().position(|t| t.path.is_some() && t.path == front) { app.active = i }
        }
        app.restore_panes();
        for f in files {
            app.open(&std::path::absolute(&f).unwrap_or(f));
        }
        if app.tabs.is_empty() {
            app.new_file(true);
        }
        app.after_update();
        app
    }
    fn recover(&mut self) {
        let mut sys = sysinfo::System::new().ok();
        let me = std::process::id();
        let dir = self.dir.clone();
        let left = std::mem::take(&mut self.settings.left);
        let list = Backup::recover(&dir, |pid| {
            if pid == me || pid == left {
                return false;
            }
            let p = sysinfo::Pid::from_u32(pid);
            // If we cannot tell, leave the backup alone.
            sys.as_mut().is_none_or(|s| sys_alive(s, p))
        });
        for b in &list {
            // Reopen the saved file, then put the unsaved text on top as one undoable change.
            match &b.path {
                // Never put recovered text into some other tab because its own file would not open.
                Some(p) if p.is_file() && store::allowed(p) && self.open(p) => {}
                _ => {
                    self.new_file(b.cpp);
                    let id = self.tabs[self.active].id;
                    if let Some(p) = b.path.as_ref().filter(|p| store::allowed(p) && !p.exists()) {
                        self.set_path(id, p.clone());
                    }
                }
            }
            let i = self.active;
            if self.tabs[i].buf.text() != b.text {
                self.tabs[i].buf.replace_all(&b.text);
                self.tabs[i].buf.mark_unsaved();
                self.sync(i);
            }
            let copy = Backup { pid: me, id: self.tabs[i].id, ..b.clone() };
            self.job(Job::Save(copy));
            if b.pid != me {
                self.job(Job::Remove(b.pid, b.id));
            }
        }
        if !list.is_empty() {
            self.say(format!("Recovered unsaved work from last time ({} file{})", list.len(), if list.len() == 1 { "" } else { "s" }));
        }
    }
    fn job(&self, j: Job) {
        if let Some(t) = &self.jobs {
            let _ = t.send(j);
        }
    }
    pub fn say(&mut self, s: impl Into<String>) {
        self.status = (s.into(), Instant::now());
    }

    // ---- files ----
    fn add(&mut self, path: Option<PathBuf>, text: &str, latin1: bool, cpp: bool) -> usize {
        let id = self.next_id;
        self.next_id += 1;
        let lsp_path = path.clone().unwrap_or_else(|| {
            let ext = if cpp { "cpp" } else { "c" };
            let n = (1..).find(|n| !self.tabs.iter().any(|t| t.name().starts_with(&format!("untitled-{n}.")))).unwrap();
            self.dir.join(format!("untitled-{n}.{ext}"))
        });
        self.tabs.push(Tab {
            id,
            mtime: path.as_deref().and_then(mtime),
            path,
            uri: lsp::to_uri(&lsp_path.to_string_lossy()),
            plain: store::is_text(&lsp_path),
            lsp_path,
            cpp,
            latin1,
            buf: Buffer::new(text),
            lx: Lexer::default(),
            diags: vec![],
            own: vec![],
            checked: (None, 0),
            parsed: false,
            scroll: egui::Vec2::ZERO,
            reveal: Reveal::No,
            opened: false,
            backed_up: 1,
            changed_at: Instant::now(),
            stops: vec![],
            folds: vec![],
            stop: 0,
        });
        self.active = self.tabs.len() - 1;
        self.close_popups();
        self.lsp_open(self.active);
        self.focus_editor = true;
        self.active
    }
    pub fn new_file(&mut self, cpp: bool) {
        self.add(None, "", false, cpp);
    }
    pub fn open(&mut self, path: &Path) -> bool {
        let s = path.to_string_lossy();
        if let Some(i) = self.tabs.iter().position(|t| t.path.as_ref().is_some_and(|p| lsp::same_path(&p.to_string_lossy(), &s))) {
            self.switch(i);
            return true;
        }
        if !store::allowed(path) {
            self.modal = Some(Modal::Message(format!("{}, so {} was not opened.", store::ONLY, path.file_name().unwrap_or_default().to_string_lossy())));
            return false;
        }
        match store::read_text(path) {
            Ok((text, latin1)) => {
                // The empty file shown at start gives way to the first real one.
                let blank = self.tabs.len() == 1 && self.tabs[0].path.is_none() && self.tabs[0].buf.is_empty() && !self.tabs[0].buf.dirty();
                let cpp = toolchain::is_cpp(path);
                self.add(Some(path.to_path_buf()), &text, latin1, cpp);
                if blank {
                    self.drop_tab(0);
                }
                self.remember(path);
                true
            }
            Err(e) => {
                self.modal = Some(Modal::Message(format!("Could not open {}: {e}.", path.display())));
                false
            }
        }
    }
    fn remember(&mut self, p: &Path) {
        self.settings.files.retain(|q| q != p);
        self.settings.files.insert(0, p.to_path_buf());
        self.settings.files.truncate(12);
        if self.tree.root.is_none() {
            self.tree.set(p.parent().map(Path::to_path_buf));
        }
    }
    fn set_folder(&mut self, d: PathBuf) {
        self.settings.folder = Some(d.clone());
        self.settings.sidebar = true;
        self.tree.set(Some(d));
    }
    pub fn switch(&mut self, i: usize) {
        if i < self.tabs.len() && i != self.active {
            self.active = i;
            self.arrange();
            self.close_popups();
            // Something in the terminal may have changed it.
            self.check_disk();
        }
        self.focus_editor = true;
    }
    fn close_popups(&mut self) {
        self.popup = None;
        self.sig = None;
        self.want_sig = false;
        self.hover = None;
    }
    pub fn tab_by(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }
    fn set_path(&mut self, id: u64, p: PathBuf) {
        let Some(i) = self.tab_by(id) else { return };
        self.lsp_close(i);
        let t = &mut self.tabs[i];
        t.cpp = toolchain::is_cpp(&p);
        t.plain = store::is_text(&p);
        t.uri = lsp::to_uri(&p.to_string_lossy());
        t.lsp_path = p.clone();
        t.path = Some(p);
        t.lx = Lexer::default();
        self.lsp_open(i);
    }
    /// Save; asks for a name if the file has none. False if it was not saved.
    fn save(&mut self, i: usize, ask: bool) -> bool {
        let id = self.tabs[i].id;
        let path = match self.tabs[i].path.clone().filter(|_| !ask) {
            Some(p) => p,
            None => {
                let mut d = rfd::FileDialog::new().set_title("Save as").set_file_name(self.tabs[i].name());
                let order: [usize; 3] = if self.tabs[i].plain { [2, 0, 1] } else if self.tabs[i].cpp { [1, 0, 2] } else { [0, 1, 2] };
                for k in order {
                    d = d.add_filter(["C file", "C++ file", "Text file"][k], &[store::KINDS[k]]);
                }
                if let Some(dir) = self.tabs[i].path.as_ref().and_then(|p| p.parent()) {
                    d = d.set_directory(dir);
                }
                let Some(mut p) = d.save_file() else { return false };
                if p.extension().is_none() {
                    p.set_extension(store::KINDS[order[0]]);
                }
                if !store::allowed(&p) {
                    // "v1.2" means v1.2.c; "a.h" is refused.
                    let name = store::with_ext(&p.file_name().unwrap_or_default().to_string_lossy(), store::KINDS[order[0]]);
                    p.set_file_name(&name);
                    let why = store::name_problem(&name).map(String::from).or_else(|| p.exists().then(|| format!("{name} already exists")));
                    if let Some(why) = why {
                        self.modal = Some(Modal::Message(format!("{why}. Nothing was saved yet.")));
                        return false;
                    }
                }
                if self.tabs.iter().any(|t| t.id != id && t.path.as_ref().is_some_and(|q| lsp::same_path(&q.to_string_lossy(), &p.to_string_lossy()))) {
                    self.modal = Some(Modal::Message("That file is already open in another tab.".into()));
                    return false;
                }
                p
            }
        };
        let text = self.tabs[i].buf.disk_text();
        // Never write over a change another program made since this file was read.
        if self.tabs[i].path.as_ref() == Some(&path) && self.tabs[i].mtime.is_some() {
            let now = mtime(&path);
            if now.is_some() && now != self.tabs[i].mtime {
                self.tabs[i].mtime = now;
                if store::read_text(&path).is_ok_and(|(t, _)| t != text) {
                    self.modal = Some(Modal::Changed(id));
                    return false;
                }
            }
        }
        let bytes = store::encode(&text, self.tabs[i].latin1);
        if let Err(e) = store::write_atomic(&path, &bytes) {
            self.modal = Some(Modal::Message(format!("Could not save {}: {e}. Your text is still here.", path.display())));
            return false;
        }
        if self.tabs[i].path.as_ref() != Some(&path) {
            self.set_path(id, path.clone());
        }
        let t = &mut self.tabs[i];
        t.latin1 = t.latin1 && text.chars().all(|c| (c as u32) < 256);
        t.buf.mark_saved();
        t.mtime = mtime(&path);
        let uri = t.uri.clone();
        self.job(Job::Remove(std::process::id(), id));
        self.tabs[i].backed_up = self.tabs[i].buf.version;
        if let Some(l) = &mut self.lsp {
            l.notify("textDocument/didSave", json!({"textDocument": {"uri": uri}}));
        }
        self.remember(&path);
        self.tree.refresh();
        self.say(format!("Saved {}", path.display()));
        true
    }
    fn open_dialog(&mut self) {
        let mut d = rfd::FileDialog::new()
            .set_title("Open")
            .add_filter("C, C++ and text", &store::KINDS);
        if let Some(p) = self.tabs.get(self.active).and_then(|t| t.path.as_ref()).and_then(|p| p.parent()) {
            d = d.set_directory(p);
        }
        for p in d.pick_files().unwrap_or_default() {
            self.open(&p);
        }
    }
    fn close(&mut self, i: usize) {
        if self.tabs[i].buf.dirty() && !(self.tabs[i].path.is_none() && self.tabs[i].buf.is_empty()) {
            self.switch(i);
            // Coming to the front may have found that the file changed on disk: that question goes first.
            if self.modal.is_none() { self.modal = Some(Modal::CloseTab(self.tabs[i].id)) }
        } else {
            self.drop_tab(i);
        }
    }
    fn drop_tab(&mut self, i: usize) {
        self.lsp_close(i);
        self.job(Job::Remove(std::process::id(), self.tabs[i].id));
        let front = self.tabs[self.active].id;
        let gone = self.tabs.remove(i).id;
        if self.active > i || self.active >= self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
        if let (true, Some(k)) = (self.panes.len() > 1, self.panes.iter().position(|p| *p == gone)) {
            // Its place goes to the others; one of those comes to the front.
            self.forget_pane(k);
            if front == gone {
                self.active = self.tab_by(self.panes[k.min(self.panes.len() - 1)]).unwrap_or(self.active);
            }
        }
        self.close_popups();
        if self.tabs.is_empty() {
            self.new_file(true);
        }
        self.focus_editor = true;
    }
    fn delete(&mut self, path: PathBuf) {
        if self.deleting.is_some() {
            return self.say("Still deleting the last file");
        }
        let (tx, rx) = channel();
        let (p, ctx) = (path.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(store::recycle(&p));
            ctx.request_repaint();
        });
        self.deleting = Some((rx, path));
    }
    fn poll_delete(&mut self) {
        let Some((rx, path)) = &self.deleting else { return };
        let r = match rx.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(_) => Err("something went wrong".into()),
        };
        let path = path.clone();
        self.deleting = None;
        self.tree.refresh();
        let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
        match r {
            Ok(()) => {
                // Its tab closes only now, so a failed delete loses nothing.
                let same = |t: &Tab| t.path.as_ref().is_some_and(|p| lsp::same_path(&p.to_string_lossy(), &path.to_string_lossy()));
                if let Some(i) = self.tabs.iter().position(same) { self.drop_tab(i) }
                self.say(format!("Moved {name} to the Recycle Bin"));
            }
            Err(e) => self.modal = Some(Modal::Message(format!("Could not delete {name}: {e}"))),
        }
    }
    /// Another program may have changed files while we were in the background.
    fn check_disk(&mut self) {
        for i in 0..self.tabs.len() {
            let Some(p) = self.tabs[i].path.clone() else { continue };
            let now = mtime(&p);
            if now == self.tabs[i].mtime {
                continue;
            }
            if now.is_none() {
                // Deleted or moved: the only copy is the one in this tab.
                let t = &mut self.tabs[i];
                t.mtime = None;
                t.buf.mark_unsaved();
                t.backed_up = -1;
                let n = t.name();
                self.say(format!("{n} is no longer on disk. Save to keep it"));
                continue;
            }
            let Ok((text, latin1)) = store::read_text(&p) else { continue };
            if text == self.tabs[i].buf.disk_text() {
                self.tabs[i].mtime = now;
                self.tabs[i].buf.mark_saved();
            } else if self.tabs[i].buf.dirty() {
                // One question at a time; the next file is asked about after this one.
                if self.modal.is_none() {
                    self.tabs[i].mtime = now;
                    self.modal = Some(Modal::Changed(self.tabs[i].id));
                }
            } else {
                self.tabs[i].mtime = now;
                self.reload(i, &text, latin1);
            }
        }
    }
    fn reload(&mut self, i: usize, text: &str, latin1: bool) {
        self.tabs[i].latin1 = latin1;
        self.tabs[i].buf.replace_all(text);
        self.sync(i);
        self.tabs[i].buf.mark_saved();
        self.tabs[i].backed_up = self.tabs[i].buf.version;
        self.job(Job::Remove(std::process::id(), self.tabs[i].id));
        self.close_popups();
        let n = self.tabs[i].name();
        self.say(format!("{n} changed on disk and was reloaded"));
    }

    // ---- clangd ----
    fn start_clangd(&mut self) {
        self.lsp = None;
        self.asks.clear();
        self.mem.2.store(0, Ordering::Relaxed);
        for t in &mut self.tabs {
            t.opened = false;
            t.parsed = false;
            t.diags.clear();
        }
        if !self.settings.clangd {
            return;
        }
        let Some(exe) = &self.clangd else { return };
        // clangd may only run this one compiler, never one named by a downloaded project.
        let drivers = self.tc.as_ref().map(|t| vec![t.gcc.clone(), t.gxx.clone()]).unwrap_or_default();
        let ctx = self.ctx.clone();
        match Lsp::start(exe, &drivers, json!({}), move || ctx.request_repaint()) {
            Ok(l) => {
                self.mem.2.store(l.pid(), Ordering::Relaxed);
                self.lsp = Some(l);
                self.started = Instant::now();
                for i in 0..self.tabs.len() {
                    self.lsp_open(i);
                }
            }
            Err(e) => self.say(format!("Could not start clangd: {e}")),
        }
    }
    fn lsp_open(&mut self, i: usize) {
        let Some(l) = &mut self.lsp else { return };
        let t = &mut self.tabs[i];
        if t.opened || t.plain {
            return;
        }
        t.opened = true;
        t.parsed = false;
        t.buf.changes.clear();
        if !toolchain::has_database(&t.lsp_path) {
            let p = t.lsp_path.to_string_lossy().to_string();
            let dir = t.lsp_path.parent().unwrap_or(Path::new(".")).to_string_lossy().to_string();
            let cmd = toolchain::command_for(&t.lsp_path, t.cpp, self.tc.as_ref());
            l.notify("workspace/didChangeConfiguration",
                json!({"settings": {"compilationDatabaseChanges": {p: {"workingDirectory": dir, "compilationCommand": cmd}}}}));
        }
        l.notify("textDocument/didOpen", json!({"textDocument": {
            "uri": t.uri, "languageId": if t.cpp { "cpp" } else { "c" }, "version": t.buf.version, "text": t.buf.text()}}));
    }
    fn lsp_close(&mut self, i: usize) {
        let t = &mut self.tabs[i];
        t.diags.clear();
        if std::mem::take(&mut t.opened) {
            if let Some(l) = &mut self.lsp {
                l.notify("textDocument/didClose", json!({"textDocument": {"uri": t.uri}}));
            }
        }
    }
    /// Pass edits on to everything that tracks positions. Must run after every edit.
    pub fn sync(&mut self, i: usize) {
        let t = &mut self.tabs[i];
        let ch: Vec<Change> = std::mem::take(&mut t.buf.changes);
        if ch.is_empty() {
            return;
        }
        t.changed_at = Instant::now();
        for c in &ch {
            t.lx.invalidate(c.start_lc.0);
            t.diags.retain(|d| !(d.start >= c.start && d.end <= c.old_end && c.old_end > c.start && d.end > d.start));
            t.own.retain(|d| d.about.as_ref().is_none_or(|a| a.0 != checks::Kind::Compiler));
            for d in t.diags.iter_mut().chain(&mut t.own) {
                (d.start, d.end) = (c.map(d.start, true), c.map(d.end, false));
                d.end = d.end.max(d.start);
            }
            crate::fold::follow(&mut t.folds, c);
            for (k, g) in t.stops.iter_mut().enumerate() {
                for r in g {
                    // The stop being typed in grows; the others only move.
                    let grow = k == t.stop;
                    r.0 = c.map(r.0, !grow);
                    r.1 = c.map(r.1, true).max(r.0);
                }
            }
        }
        if t.opened {
            if let Some(l) = &mut self.lsp {
                let list: Vec<Value> = ch
                    .iter()
                    .map(|c| json!({"range": {"start": {"line": c.start_lc.0, "character": c.start_lc.1},
                                               "end": {"line": c.end_lc.0, "character": c.end_lc.1}}, "text": c.text}))
                    .collect();
                l.notify("textDocument/didChange", json!({"textDocument": {"uri": t.uri, "version": t.buf.version}, "contentChanges": list}));
            }
        }
        self.hover = None;
        self.refold(i);
        self.ctx.request_repaint_after(Duration::from_millis(1600));
    }
    /// Bring the hidden lines up to date. A block opens when a caret lands in it.
    pub fn refold(&mut self, i: usize) {
        let t = &mut self.tabs[i];
        if t.folds.is_empty() && t.buf.hidden.is_empty() {
            return;
        }
        crate::fold::check(&mut t.folds, &t.buf);
        t.buf.hide(crate::fold::hidden(&t.folds, &t.buf));
    }
    /// Collapse or expand. `line` is where a block opens; None means the block around the caret.
    pub fn fold(&mut self, line: Option<usize>, close: Option<bool>) {
        let t = &mut self.tabs[self.active];
        if t.plain {
            return;
        }
        let head = t.buf.sel.head;
        let here = line.unwrap_or(t.buf.line_of(head));
        if let Some(k) = t.folds.iter().position(|f| f.line == here) {
            if close != Some(true) {
                t.folds.remove(k);
            }
            t.buf.hide(crate::fold::hidden(&t.folds, &t.buf));
            return;
        }
        if close == Some(false) {
            return;
        }
        let all = crate::fold::blocks(&t.buf, &mut t.lx, t.cpp);
        let f = all.iter().find(|f| f.line == here).or_else(|| if line.is_none() { all.iter().rev().find(|f| f.open < head && head <= f.close + usize::from(f.note)) } else { None });
        let Some(f) = f.copied() else { return };
        t.folds.push(f);
        self.leave_hidden(&[f]);
    }
    /// A caret inside a block that is being collapsed goes to the end of its heading.
    fn leave_hidden(&mut self, folds: &[crate::fold::Fold]) {
        let i = self.active;
        let t = &mut self.tabs[i];
        for f in folds {
            let last = f.last(&t.buf);
            let inside = |p: usize| (f.line + 1..=last).contains(&t.buf.line_of(p));
            if t.buf.carets().iter().any(|s| inside(s.head) || inside(s.anchor)) {
                let to = t.buf.line_end(f.line);
                t.buf.set_sel(Sel::at(to));
                t.reveal = Reveal::Near;
            }
        }
        self.close_popups();
        self.refold(i);
    }
    /// Every block of comments; what else is collapsed stays so.
    fn fold_notes(&mut self) {
        let t = &mut self.tabs[self.active];
        if t.plain {
            return;
        }
        let all: Vec<_> = crate::fold::blocks(&t.buf, &mut t.lx, t.cpp).into_iter().filter(|f| f.note && !t.folds.iter().any(|g| g.line == f.line)).collect();
        if all.is_empty() {
            return self.say("There are no comments of three lines or more to collapse");
        }
        t.folds.extend(&all);
        self.leave_hidden(&all);
        self.tabs[self.active].reveal = Reveal::Near;
    }
    fn fold_all(&mut self, close: bool) {
        let t = &mut self.tabs[self.active];
        t.folds.clear();
        if close && !t.plain {
            // The outermost blocks: whole functions and structs.
            let mut end = 0;
            for f in crate::fold::blocks(&t.buf, &mut t.lx, t.cpp) {
                if f.open >= end && !f.note {
                    end = f.close;
                    t.folds.push(f);
                }
            }
            let all = t.folds.clone();
            self.leave_hidden(&all);
        }
        self.refold(self.active);
        self.tabs[self.active].reveal = Reveal::Near;
    }
    /// A library name was just finished: write the #include it still needs.
    pub fn add_header(&mut self, end: usize, next: Option<char>) {
        let i = self.active;
        let t = &mut self.tabs[i];
        if t.plain || !t.buf.before(end).is_some_and(crate::buffer::is_word) || t.lx.context(&t.buf, end, t.cpp) != crate::syntax::Tok::Plain {
            return;
        }
        let Some(h) = crate::clib::missing(&t.buf, end, next, t.cpp) else { return };
        let inc = crate::clib::includes(&t.buf);
        let (at, text) = crate::clib::add(&t.buf, &inc, h);
        // Its own undo step, for anyone who does not want it.
        t.buf.group(|b| b.edit_keep(at, at, &text));
        self.sync(i);
        self.say(format!("Added #include <{h}>"));
    }
    fn at(&self, i: usize, p: usize) -> Value {
        let (l, c) = self.tabs[i].buf.lc(p);
        json!({"textDocument": {"uri": self.tabs[i].uri}, "position": {"line": l, "character": c}})
    }
    fn poll(&mut self) {
        let mut gone = false;
        let mut msgs = vec![];
        let mut diags = vec![];
        if let Some(l) = &self.lsp {
            while let Ok(m) = l.rx.try_recv() {
                match m {
                    Msg::Json(v) => msgs.push(v),
                    Msg::Diagnostics(d) => diags.push(d),
                    Msg::Gone => gone = true,
                }
            }
        }
        for d in diags {
            self.diagnostics(d);
        }
        for m in msgs {
            self.message(m);
        }
        if gone {
            // Only a run of quick failures counts; one crash an hour is just restarted.
            self.crashes = if self.started.elapsed() > Duration::from_secs(120) { 1 } else { self.crashes + 1 };
            self.start_none();
            if self.crashes <= 5 {
                self.restart_at = Some(Instant::now() + Duration::from_millis(400 * self.crashes as u64));
                self.say("clangd stopped; restarting it");
            } else {
                self.say("clangd keeps stopping. Simple suggestions still work; restart it from Settings");
            }
        }
        if let Some(t) = self.restart_at {
            if Instant::now() >= t {
                self.restart_at = None;
                self.start_clangd();
            } else {
                self.ctx.request_repaint_after(Duration::from_millis(100));
            }
        }
    }
    fn start_none(&mut self) {
        self.lsp = None;
        self.asks.clear();
        self.mem.2.store(0, Ordering::Relaxed);
        for t in &mut self.tabs {
            t.opened = false;
        }
        if let Some(p) = &mut self.popup {
            p.req = None;
        }
    }
    fn message(&mut self, m: Value) {
        if let Some(method) = m["method"].as_str() {
            if m.get("id").is_some() && !method.is_empty() {
                if let Some(l) = &mut self.lsp {
                    l.reply_null(&m["id"]);
                }
            }
            return;
        }
        let Some(id) = m["id"].as_i64() else { return };
        if id == 0 {
            if let Some(l) = &mut self.lsp {
                l.initialized();
            }
            return;
        }
        let ok = m.get("error").is_none();
        let r = &m["result"];
        match self.asks.remove(&id) {
            Some(Ask::Complete(tab)) => {
                let here = self.tabs.get(self.active).is_some_and(|t| t.id == tab);
                let parsed = self.tabs.get(self.active).is_some_and(|t| t.parsed);
                let Some(p) = self.popup.as_mut().filter(|p| here && p.req == Some(id)) else { return };
                p.req = None;
                if !ok {
                    return;
                }
                let items = complete::from_server(r);
                p.guess = !parsed && (items.is_empty() || complete::is_guess(&items));
                // Asked for members but offered namespaces and keywords: clangd did not know the type.
                let t = &self.tabs[self.active];
                let lost = matches!(p.place, Place::Member(s) if t.buf.before(s) != Some(':'))
                    && items.iter().any(|i| matches!(i.kind, complete::Kind::Module | complete::Kind::Keyword));
                p.server = if lost || complete::is_guess(&items) { vec![] } else { items };
                p.complete = !r["isIncomplete"].as_bool().unwrap_or(false);
                self.refilter();
            }
            Some(Ask::Sig(tab)) => {
                if !ok || self.tabs[self.active].id != tab {
                    return;
                }
                self.sig = None;
                let sigs = r["signatures"].as_array().cloned().unwrap_or_default();
                if sigs.is_empty() {
                    return;
                }
                let k = (r["activeSignature"].as_u64().unwrap_or(0) as usize).min(sigs.len() - 1);
                let arg = r["activeParameter"].as_u64().unwrap_or(0) as usize;
                let active = sigs[k]["parameters"][arg]["label"].as_array().and_then(|a| Some((a.first()?.as_u64()? as usize, a.get(1)?.as_u64()? as usize)));
                let t = &self.tabs[self.active];
                let label: Vec<char> = sigs[k]["label"].as_str().unwrap_or("").chars().collect();
                let (a, b) = active.unwrap_or((0, 0));
                let cut = |x: usize, y: usize| complete::tidy(&label[x.min(label.len())..y.min(label.len()).max(x.min(label.len()))].iter().collect::<String>());
                self.sig = Some(Sig {
                    parts: [cut(0, a), cut(a, b), cut(b, usize::MAX)],
                    more: sigs.len() - 1,
                    line: t.buf.line_of(t.buf.sel.head),
                });
            }
            Some(Ask::Hover(tab, pos)) => {
                let text = r["contents"]["value"].as_str().unwrap_or("").trim();
                if ok && !text.is_empty() {
                    if let Some(h) = self.hover.as_mut().filter(|h| (h.tab, h.pos) == (tab, pos)) {
                        h.said = Some(hover::parse(text));
                    }
                    self.describe();
                }
            }
            Some(Ask::Place(tab, pos)) => {
                let loc = if r.is_array() { &r[0] } else { r };
                let to = loc["uri"].as_str().and_then(lsp::from_uri).zip(complete::range(&loc["range"]));
                if let Some(h) = self.hover.as_mut().filter(|h| (h.tab, h.pos) == (tab, pos)) {
                    h.place = Some(to.map(|(p, r)| (PathBuf::from(p), [r[0], r[1]])));
                }
                self.describe();
            }
            Some(Ask::Goto) => {
                let loc = if r.is_array() { &r[0] } else { r };
                let to = loc["uri"].as_str().and_then(lsp::from_uri).zip(complete::range(&loc["range"]));
                match to {
                    Some((path, _)) if !store::allowed(Path::new(&path)) => {
                        let n = Path::new(&path).file_name().unwrap_or_default().to_string_lossy().to_string();
                        self.say(format!("Defined in the library header {n}"));
                    }
                    Some((path, rg)) => {
                        let t = &self.tabs[self.active];
                        let from = (t.lsp_path.clone(), t.buf.sel.head);
                        self.go_to(Path::new(&path), rg[0], rg[1], from);
                    }
                    None => self.say("No definition found"),
                }
            }
            Some(Ask::Format(tab, version)) => {
                let Some(i) = self.tab_by(tab).filter(|i| self.tabs[*i].buf.version == version) else { return };
                if !ok {
                    return self.say("This code could not be formatted");
                }
                let old = self.tabs[i].buf.text();
                let mut b = Buffer::new(&old);
                self.apply_edits(&mut b, r);
                let own = self.tabs[i].lsp_path.ancestors().skip(1).any(|d| d.join(".clang-format").is_file());
                let new = if own { b.text() } else { syntax::widen(&b.text(), self.tabs[i].cpp, self.tabs[i].buf.uses_tabs()) };
                if new == old {
                    return self.say("Already tidy");
                }
                self.tabs[i].buf.replace_middle(&new);
                self.sync(i);
                self.close_popups();
                self.say("Formatted. Ctrl+Z undoes it");
            }
            Some(Ask::Rename(tab, version, name)) => {
                let Some(i) = self.tab_by(tab).filter(|i| self.tabs[*i].buf.version == version) else { return };
                if !ok {
                    let why = m["error"]["message"].as_str().unwrap_or("").trim_start_matches("Cannot rename symbol: ").to_string();
                    return self.say(format!("Not renamed: {why}"));
                }
                // Either a map from file to edits, or a list of files with edits.
                let mut files: Vec<(String, Value)> = r["changes"].as_object().into_iter().flatten().map(|(k, v)| (k.clone(), v.clone())).collect();
                files.extend(r["documentChanges"].as_array().into_iter().flatten().map(|d| (d["textDocument"]["uri"].as_str().unwrap_or("").to_string(), d["edits"].clone())));
                let mine = |u: &str| lsp::from_uri(u).is_some_and(|p| lsp::same_path(&p, &self.tabs[i].lsp_path.to_string_lossy()));
                if files.len() != 1 || !mine(&files[0].0) {
                    return self.say("Not renamed: it is also used in other files");
                }
                let edits = files.remove(0).1;
                let n = edits.as_array().map_or(0, Vec::len);
                let mut b = std::mem::replace(&mut self.tabs[i].buf, Buffer::new(""));
                self.apply_edits(&mut b, &edits);
                self.tabs[i].buf = b;
                self.sync(i);
                self.say(format!("Renamed to {name} in {n} place{}", if n == 1 { "" } else { "s" }));
            }
            None => {}
        }
    }
    /// Apply a server's list of edits as one undo step, last first so positions stay right.
    fn apply_edits(&self, b: &mut Buffer, list: &Value) {
        let mut e: Vec<(usize, usize, String)> = list
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|x| {
                let r = complete::range(&x["range"])?;
                Some((b.pos(r[0], r[1]), b.pos(r[2], r[3]), x["newText"].as_str()?.to_string()))
            })
            .collect();
        e.sort_by_key(|x| x.0);
        b.group(|b| {
            for (s, t, n) in e.iter().rev() {
                b.edit_keep(*s, *t, n);
            }
        });
    }
    fn format(&mut self) {
        let t = &self.tabs[self.active];
        if t.plain {
            return;
        }
        let (id, v, params) = (t.id, t.buf.version, json!({"textDocument": {"uri": t.uri}, "options": {"tabSize": 4, "insertSpaces": true}}));
        match &mut self.lsp {
            Some(l) if t.opened => {
                let r = l.request("textDocument/formatting", params);
                self.asks.insert(r, Ask::Format(id, v));
            }
            _ => self.say("Formatting needs clangd"),
        }
    }
    fn ask_rename(&mut self) {
        let t = &self.tabs[self.active];
        let (a, b) = t.buf.word_at(t.buf.sel.head);
        let w = t.buf.slice(a, b);
        if t.plain || !is_name(&w) {
            return self.say("Put the caret on a name first");
        }
        if self.lsp.is_none() {
            return self.say("Renaming needs clangd");
        }
        self.close_popups();
        self.rename = Some(w);
    }
    fn rename_window(&mut self, ctx: &egui::Context) {
        let Some(mut s) = self.rename.take() else { return };
        let th = self.theme;
        let (mut go, mut close) = (false, false);
        let r = egui::Modal::new(egui::Id::unique("rename")).frame(card(th).fill(th.panel).shadow(shadow()).inner_margin(egui::Margin::same(18))).show(ctx, |ui| {
            ui.set_width(300.0);
            ui.label(RichText::new("Rename everywhere in this file").size(16.0));
            ui.add_space(6.0);
            let e = ui.add(egui::TextEdit::singleline(&mut s).font(egui::FontId::monospace(15.0)).desired_width(f32::INFINITY).margin(egui::Margin::symmetric(10, 8)));
            if e.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) { go = true }
            e.request_focus();
            ui.add_space(6.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                go |= ui.add_enabled(is_name(&s), egui::Button::new(RichText::new("Rename").color(th.bg)).fill(th.accent)).clicked();
                close |= ui.button("Cancel").clicked();
            });
        });
        if close || r.should_close() {
            self.focus_editor = true;
            return;
        }
        if !go || !is_name(&s) {
            self.rename = Some(s);
            return;
        }
        self.focus_editor = true;
        let i = self.active;
        let mut params = self.at(i, self.tabs[i].buf.sel.head);
        params["newName"] = json!(s);
        let (id, v) = (self.tabs[i].id, self.tabs[i].buf.version);
        if let Some(l) = &mut self.lsp {
            let r = l.request("textDocument/rename", params);
            self.asks.insert(r, Ask::Rename(id, v, s));
        }
    }
    fn diagnostics(&mut self, p: lsp::Diagnostics) {
        let path = lsp::from_uri(&p.uri).unwrap_or_default();
        let Some(i) = self.tabs.iter().position(|t| t.uri == p.uri || lsp::same_path(&t.lsp_path.to_string_lossy(), &path)) else { return };
        let t = &mut self.tabs[i];
        // Out of date: a newer answer is on its way.
        if p.version.is_some_and(|v| v != t.buf.version as i64) {
            t.parsed = true;
            return;
        }
        t.diags = p
            .diagnostics
            .into_iter()
            .filter(|d| d.severity.unwrap_or(1) <= 2)
            // Often wrong for <iostream> and friends, and never a real problem.
            .filter(|d| d.code.as_str() != Some("unused-includes"))
            .map(|d| {
                let (a, b) = (t.buf.pos(d.range.start.line, d.range.start.character), t.buf.pos(d.range.end.line, d.range.end.character));
                // Keep only the message itself; clangd appends notes after a blank line.
                let text = d.message.split("\n\n").next().unwrap_or("");
                // clangd advertises fixes that Kasi has no button for.
                let text = text.replace(" (fix available)", "").replace(" (fixes available)", "");
                let error = d.severity.unwrap_or(1) == 1;
                let flag = d.code.as_str().unwrap_or("").trim_start_matches("-W");
                let ok = checks::allowed(&t.buf.line_text(d.range.start.line));
                match checks::explain(flag, &text).filter(|_| !error && !ok) {
                    Some((title, help)) => Diag { start: a, end: b.max(a), error, text: title.into(), critical: true, help: format!("{help}\nCompiler: {text}"), about: None },
                    None => Diag { start: a, end: b.max(a), error, text, critical: false, help: String::new(), about: None },
                }
            })
            .collect();
        t.diags.sort_by_key(|d| d.start);
        let first = !std::mem::replace(&mut t.parsed, true);
        if first && i == self.active {
            if let Some(p) = self.popup.as_mut().filter(|p| p.guess || p.server.is_empty()) {
                p.want = true;
            }
        }
    }

    // ---- completion ----
    /// Text or caret changed: open, narrow or close the list. `typed` is the character just typed, if any.
    pub fn update_popup(&mut self, typed: Option<char>, manual: bool) {
        let t = &mut self.tabs[self.active];
        let p = t.buf.sel.head;
        if !t.buf.sel.is_empty() || t.plain {
            self.popup = None;
            return;
        }
        let place = complete::place(&t.buf, &mut t.lx, p, t.cpp);
        let (start, member) = match place {
            Place::Word(s) | Place::Directive(s) => (s, false),
            Place::Member(s) | Place::Include(s) => (s, true),
            Place::No => {
                self.popup = None;
                return;
            }
        };
        let same = self.popup.as_ref().is_some_and(|q| q.start == start && std::mem::discriminant(&q.place) == std::mem::discriminant(&place));
        if !manual {
            let word = typed.is_some_and(crate::buffer::is_word);
            let trigger = member && typed.is_some_and(|c| ".>:<\"/".contains(c)) || (matches!(place, Place::Directive(_)) && typed == Some('#'));
            if !(word || trigger || same) || (p == start && !member && !trigger) {
                self.popup = None;
                return;
            }
        }
        if same && !manual {
            let len = p - start;
            let q = self.popup.as_mut().unwrap();
            if q.asked.is_none_or(|a| len < a) || (!q.complete && q.req.is_none()) {
                q.want = true;
            }
            self.refilter();
        } else {
            let local = complete::instant(&t.buf, &mut t.lx, p, t.cpp, &place);
            self.popup = Some(Popup {
                place, start, local, server: vec![], list: vec![], sel: 0, chosen: false, soft: false,
                req: None, asked: None, complete: false, guess: false, want: true,
            });
            self.refilter();
        }
    }
    fn refilter(&mut self) {
        let t = &self.tabs[self.active];
        let Some(p) = &mut self.popup else { return };
        let word = t.buf.slice(p.start, t.buf.sel.head);
        let recent: HashMap<String, u32> = self.recent.iter().enumerate().rev().map(|(i, n)| (n.clone(), i as u32)).collect();
        use complete::{Kind, Source};
        let from_server = p.server.iter().any(|i| complete::fuzzy(&word, &i.name).is_some());
        let include = matches!(p.place, Place::Include(_));
        // Our std:: names go first, unless something in reach has the same name (your own `count`).
        let near = |n: &str| p.server.iter().any(|i| i.name == n && !i.insert.contains("::"));
        let mut all: Vec<Item> = p.local.iter().filter(|i| i.source == Source::Std && !near(&i.name)).cloned().collect();
        all.extend(p
            .server
            .iter()
            // We bring our own, better-behaved templates for if, for, while...
            .filter(|i| !(i.snippet && matches!(i.kind, Kind::Snippet | Kind::Keyword)))
            .cloned());
        all.extend(p.local.iter().filter(|i| i.source != Source::Std).filter(|i| !from_server || matches!(i.source, Source::Snippet | Source::Postfix) || (i.source == Source::Keyword && !include)).cloned());
        let keep = p.list.get(p.sel).filter(|_| p.chosen).map(|r| (r.item.name.clone(), r.item.source));
        p.list = complete::rank(&all, &word, &recent);
        p.sel = keep.and_then(|k| p.list.iter().position(|r| (r.item.name.clone(), r.item.source) == k)).unwrap_or(0);
        // The server had its say and knows none of these: they are only words from the file.
        p.soft = !from_server && p.req.is_none() && !p.want && p.asked.is_some() && !p.guess
            && p.list.first().is_none_or(|r| r.item.source == Source::Word);
        if p.list.len() == 1 && p.list[0].item.insert == word {
            p.list.clear();
        }
    }
    /// Send the questions gathered while handling this frame's input.
    pub fn ask(&mut self) {
        let i = self.active;
        if !self.tabs[i].opened {
            self.want_sig = false;
        }
        let id = self.tabs[i].id;
        let head = self.tabs[i].buf.sel.head;
        if self.popup.as_ref().is_some_and(|p| p.want) {
            let params = self.at(i, head);
            let p = self.popup.as_mut().unwrap();
            p.want = false;
            if let (Some(l), true) = (&mut self.lsp, self.tabs[i].opened) {
                if let Some(old) = p.req.take() {
                    l.cancel(old);
                }
                let r = l.request("textDocument/completion", params);
                p.req = Some(r);
                p.asked = Some(head - p.start);
                self.asks.insert(r, Ask::Complete(id));
            }
        }
        if std::mem::take(&mut self.want_sig) {
            let params = self.at(i, head);
            if let Some(l) = &mut self.lsp {
                let r = l.request("textDocument/signatureHelp", params);
                self.asks.retain(|_, a| !matches!(a, Ask::Sig(_)));
                self.asks.insert(r, Ask::Sig(id));
            }
        }
        if let Some(h) = self.hover.as_mut().filter(|h| !h.asked && h.since.elapsed() >= Duration::from_millis(450)) {
            h.asked = true;
            let (id, pos) = (h.tab, h.pos);
            let Some(i) = self.tab_by(id).filter(|i| self.tabs[*i].opened) else { return };
            let params = self.at(i, pos);
            if let Some(l) = &mut self.lsp {
                let r = l.request("textDocument/hover", params.clone());
                self.asks.insert(r, Ask::Hover(id, pos));
                let r = l.request("textDocument/definition", params);
                self.asks.insert(r, Ask::Place(id, pos));
            }
        }
    }
    pub fn accept(&mut self, whole: bool) {
        let Some(p) = self.popup.take() else { return };
        let Some(r) = p.list.get(p.sel) else { return };
        let it = r.item.clone();
        let i = self.active;
        self.end_stops();
        if !self.tabs[i].buf.more.is_empty() {
            return self.accept_everywhere(&it, p.start);
        }
        let a = complete::accept(&mut self.tabs[i].buf, &it, p.start, whole);
        self.sync(i);
        self.tabs[i].stops = a.stops;
        self.tabs[i].stop = 0;
        self.recent.retain(|n| *n != it.name);
        self.recent.insert(0, it.name.clone());
        self.recent.truncate(60);
        self.tabs[i].reveal = Reveal::Near;
        let b = &self.tabs[i].buf;
        let caret = b.sel.head;
        if b.before(caret) == Some('(') {
            self.want_sig = true;
        }
        // "#include <" and "std::" lead straight into the next choice.
        if it.insert.ends_with("<$0") {
            self.update_popup(Some('<'), false);
        }
    }
    /// With several carets, the chosen name replaces the letters typed at each of them.
    fn accept_everywhere(&mut self, it: &Item, start: usize) {
        let i = self.active;
        let b = &mut self.tabs[i].buf;
        let typed = b.slice(start, b.sel.head);
        let n = typed.chars().count();
        let (full, _) = if it.snippet { complete::expand(&it.insert) } else { (it.insert.clone(), vec![]) };
        let text = if full.contains('\n') || it.source == complete::Source::Postfix { it.name.clone() } else { full };
        b.each(|b| {
            let h = b.sel.head;
            if h >= n && b.slice(h - n, h) == typed {
                b.edit(h - n, h, &text);
                if text.ends_with("()") { b.left(false, false) }
            }
        });
        let extra: Vec<_> = it.extra.iter().map(|(r, t)| (b.pos(r[0], r[1]), b.pos(r[2], r[3]), t.clone())).collect();
        for (x, y, t) in extra {
            if y <= start { b.edit_keep(x, y, &t) }
        }
        self.sync(i);
        self.tabs[i].reveal = Reveal::Near;
    }
    /// Move to the next (or previous) gap in an inserted template. False if there is none.
    pub fn next_stop(&mut self, back: bool) -> bool {
        self.mirror();
        let t = &mut self.tabs[self.active];
        if t.stops.is_empty() {
            return false;
        }
        let k = if back { t.stop.checked_sub(1) } else { Some(t.stop + 1) };
        let Some(k) = k.filter(|k| *k < t.stops.len()) else {
            t.stops.clear();
            return false;
        };
        t.stop = k;
        let (a, b) = t.stops[k][0];
        t.buf.set_sel(Sel { anchor: a, head: b });
        t.reveal = Reveal::Near;
        if k + 1 == t.stops.len() {
            t.stops.clear();
        }
        self.popup = None;
        true
    }
    /// Copy the text of a gap to its twins (a class name into its constructor).
    fn mirror(&mut self) {
        let i = self.active;
        let t = &mut self.tabs[i];
        let Some(g) = t.stops.get(t.stop).filter(|g| g.len() > 1).cloned() else { return };
        let text = t.buf.slice(g[0].0, g[0].1);
        t.buf.group(|b| {
            for r in g[1..].iter().rev() {
                if b.slice(r.0, r.1) != text {
                    b.edit_keep(r.0, r.1, &text);
                }
            }
        });
        self.sync(i);
    }
    pub fn end_stops(&mut self) {
        self.mirror();
        self.tabs[self.active].stops.clear();
    }
    /// The caret left the template by some other way.
    pub fn check_stops(&mut self) {
        let t = &self.tabs[self.active];
        if let Some(r) = t.stops.get(t.stop).map(|g| g[0]) {
            let h = t.buf.sel.head;
            if h < r.0 || h > r.1 || !t.buf.more.is_empty() {
                self.end_stops();
            }
        }
    }

    /// The right-click menu of the text area.
    pub fn edit_menu(&mut self, ui: &mut egui::Ui) {
        let i = self.active;
        let (some, plain) = (self.tabs[i].buf.carets().iter().any(|s| !s.is_empty()), self.tabs[i].plain);
        let item = |ui: &mut egui::Ui, on: bool, name: &str, key: &str| ui.add_enabled(on, egui::Button::new(name).shortcut_text(key)).clicked();
        ui.set_min_width(210.0);
        let mut hit = true;
        if item(ui, some, "Cut", "Ctrl+X") {
            let t = self.tabs[i].buf.cut();
            ui.ctx().copy_text(t);
            self.sync(i);
        } else if item(ui, some, "Copy", "Ctrl+C") {
            ui.ctx().copy_text(self.tabs[i].buf.copy());
        } else if item(ui, true, "Paste", "Ctrl+V") {
            self.paste = true;
        } else if item(ui, true, "Select all", "Ctrl+A") {
            self.tabs[i].buf.select_all();
        } else if !plain && { ui.separator(); item(ui, true, "Go to definition", "F12") } {
            self.exec(Cmd::Definition);
        } else if !plain && item(ui, true, "Rename", "F2") {
            self.exec(Cmd::Rename);
        } else if !plain && item(ui, true, "Comment or uncomment", "Ctrl+/") {
            self.exec(Cmd::Comment);
        } else if !plain && item(ui, true, "Format code", "Ctrl+Shift+I") {
            self.exec(Cmd::Format);
        } else if !plain && item(ui, true, "Collapse or expand block", "Ctrl+Shift+[") {
            self.exec(Cmd::Fold);
        } else if item(ui, true, "Select next same word", "Alt+J") {
            self.exec(Cmd::NextSame);
        } else {
            hit = false;
        }
        if hit {
            self.focus_editor = true;
            ui.close();
        }
    }

    /// Both answers are in: decide what the box says.
    fn describe(&mut self) {
        let Some(h) = &self.hover else { return };
        let (Some(said), Some(place)) = (&h.said, &h.place) else { return };
        let (mut card, tab, pos) = (said.clone(), h.tab, h.pos);
        let mut to = None;
        if let Some((path, at)) = place.clone() {
            let open = self.tabs.iter().position(|t| lsp::same_path(&t.lsp_path.to_string_lossy(), &path.to_string_lossy()));
            // A file that is not open is read just for this.
            let text: Vec<String> = match open {
                Some(_) => vec![],
                None if std::fs::metadata(&path).is_ok_and(|m| m.len() < 4 << 20) => std::fs::read(&path).map(|b| String::from_utf8_lossy(&b).lines().map(String::from).collect()).unwrap_or_default(),
                None => vec![],
            };
            let line = |l: usize| match open {
                Some(i) => (l < self.tabs[i].buf.lines()).then(|| self.tabs[i].buf.line_text(l)),
                None => text.get(l).cloned(),
            };
            let func = matches!(card.kind.as_str(), "function" | "instance-method" | "static-method" | "constructor" | "method");
            let mine = open.is_some() || store::allowed(&path);
            let name = line(at[0]).map(|l| l.chars().skip(at[1]).take_while(|c| crate::buffer::is_word(*c)).collect::<String>()).unwrap_or_default();
            let found = hover::above(&line, at[0]).or_else(|| if func { None } else { line(at[0]).and_then(|l| hover::behind(&l)) }).or_else(|| {
                // The words may stand where the function is announced rather than where its code is.
                let i = open.filter(|_| func && !name.is_empty())?;
                let b = &self.tabs[i].buf;
                hover::announced((0..b.lines()).map(|l| b.line_text(l)), &name).into_iter().find_map(|l| hover::above(&line, l))
            });
            card.doc = match found {
                Some(d) if mine => d,
                // Library headers have their own ways of writing; clangd reads those better.
                Some(_) => card.doc,
                None => String::new(),
            };
            let here = self.tab_by(tab).is_some_and(|i| Some(i) == open && self.tabs[i].buf.line_of(pos) == at[0]);
            if mine && !here {
                to = Some((path, at, if func && hover::has_body(&line, at[0]) { "See its code" } else { "Go to where it is declared" }));
            }
        }
        card.doc = card.doc.chars().take(1500).collect();
        if let Some(h) = &mut self.hover {
            h.card = Some(card);
            h.to = to;
        }
    }
    /// Show this place, and remember `from` for Go back.
    fn go_to(&mut self, path: &Path, line: usize, col: usize, from: (PathBuf, usize)) {
        let found = match self.tabs.iter().position(|t| lsp::same_path(&t.lsp_path.to_string_lossy(), &path.to_string_lossy())) {
            Some(i) => {
                self.switch(i);
                true
            }
            None => self.open(path),
        };
        if found {
            self.back.push(from);
            if self.back.len() > 100 { self.back.remove(0); }
            self.jump(line, col);
            self.say("Alt+Left takes you back");
        }
    }
    /// The button in the box was pressed.
    pub fn follow_hover(&mut self) {
        let Some(h) = self.hover.take() else { return };
        let (Some((path, at, _)), Some(i)) = (h.to, self.tab_by(h.tab)) else { return };
        let from = (self.tabs[i].lsp_path.clone(), h.pos);
        self.switch(i);
        self.go_to(&path, at[0], at[1], from);
    }
    pub fn toggle_comment(&mut self) {
        let i = self.active;
        let t = &mut self.tabs[i];
        if t.plain {
            return;
        }
        if t.buf.more.is_empty() {
            crate::fold::toggle_comment(&mut t.buf, &mut t.lx, t.cpp);
        } else {
            t.buf.one_per_line();
            t.buf.each(|b| b.toggle_comment());
        }
        self.sync(i);
    }

    // ---- files side by side ----
    /// Make the list of files on screen agree with the open tabs, whatever happened since the last frame.
    pub fn arrange(&mut self) {
        let front = self.tabs[self.active].id;
        if !self.panes.contains(&front) {
            // Another file came to the front: it takes the place of the last one.
            match self.panes.get_mut(self.slot) {
                Some(p) => *p = front,
                None => self.panes.push(front),
            }
        }
        while let Some(k) = (0..self.panes.len()).find(|&k| self.tab_by(self.panes[k]).is_none() || self.panes[..k].contains(&self.panes[k])) {
            self.forget_pane(k);
        }
        while self.panes.len() > PANES {
            let k = if self.panes[PANES] == front { 0 } else { PANES };
            self.forget_pane(k);
        }
        self.slot = self.panes.iter().position(|p| *p == front).unwrap_or(0);
        if self.shares.len() != self.panes.len() || self.shares.iter().any(|s| !s.is_finite() || *s < 0.05) {
            self.shares = vec![1.0; self.panes.len()];
        }
    }
    fn forget_pane(&mut self, k: usize) {
        self.panes.remove(k);
        if k < self.shares.len() { self.shares.remove(k); }
        if self.slot > k { self.slot -= 1 }
    }
    /// Put an open file next to `target`, or in its place.
    fn place(&mut self, id: u64, target: u64, side: Side) {
        self.arrange();
        let Some(mut at) = self.panes.iter().position(|p| *p == target) else { return };
        let was = self.panes.iter().position(|p| *p == id);
        if side == Side::On {
            match was {
                Some(k) => self.panes.swap(k, at),
                None => self.panes[at] = id,
            }
        } else if id == target {
            // The only file on screen, dragged to one side: its neighbour fills the other.
            if self.panes.len() > 1 { return }
            let Some(other) = self.next_hidden() else { return self.say("Open another file, and the two can sit side by side") };
            self.panes = if side == Side::Left { vec![id, other] } else { vec![other, id] };
        } else {
            if was.is_none() && self.panes.len() >= PANES {
                return self.say("Three files side by side is the most. Close one with its x first");
            }
            if let Some(k) = was {
                self.panes.remove(k);
                if k < at { at -= 1 }
            }
            self.panes.insert(at + usize::from(side == Side::Right), id);
            if was.is_none() { self.shares.clear() }
        }
        if let Some(i) = self.tab_by(id) {
            self.slot = self.panes.iter().position(|p| *p == id).unwrap_or(0);
            self.switch(i);
        }
        self.arrange();
    }
    /// The next open file that is not on screen.
    fn next_hidden(&self) -> Option<u64> {
        let n = self.tabs.len();
        (1..n).map(|k| self.tabs[(self.active + k) % n].id).find(|id| !self.panes.contains(id))
    }
    fn beside(&mut self) {
        self.arrange();
        if self.panes.len() >= PANES {
            return self.say("Three files side by side is the most. Close one with its x first");
        }
        let front = self.tabs[self.active].id;
        if let Some(id) = self.next_hidden() {
            return self.place(id, front, Side::Right);
        }
        self.beside_file();
    }
    fn beside_file(&mut self) {
        let front = self.tabs[self.active].id;
        let mut d = rfd::FileDialog::new().set_title("File to open beside this one").add_filter("C, C++ and text", &store::KINDS);
        if let Some(p) = self.tabs[self.active].path.as_ref().and_then(|p| p.parent()) { d = d.set_directory(p) }
        if let Some(p) = d.pick_file() { self.open_at(&p, front, Side::Right) }
    }
    fn open_at(&mut self, p: &Path, target: u64, side: Side) {
        self.arrange();
        let shown = (self.panes.clone(), self.slot, self.active, self.tabs.len());
        if !self.open(p) { return }
        let id = self.tabs[self.active].id;
        // Opening alone puts it in front; what was on screen stays there.
        if self.tab_by(target).is_some() && id != target {
            (self.panes, self.slot) = (shown.0, shown.1);
            if let Some(i) = self.tab_by(target) { self.active = i }
            self.place(id, target, side);
            if !self.panes.contains(&id) && self.tabs.len() > shown.3 {
                // No room for it: it is still open in its tab.
                self.focus_editor = true;
            }
        } else {
            self.arrange();
        }
    }
    /// Take a file off the screen; it stays open in its tab.
    pub fn unplace(&mut self, id: u64) {
        if self.panes.len() < 2 { return }
        let Some(k) = self.panes.iter().position(|p| *p == id) else { return };
        self.forget_pane(k);
        if self.tabs[self.active].id == id {
            let next = self.panes[k.min(self.panes.len() - 1)];
            if let Some(i) = self.tab_by(next) { self.switch(i) }
        }
        self.arrange();
        self.focus_editor = true;
    }
    fn remember_view(&mut self) {
        self.settings.open = self.tabs.iter().filter_map(|t| t.path.clone()).collect();
        // By name: files without one are not opened again, so counting tabs would point at the wrong one.
        let front = &self.tabs[self.active].path;
        self.settings.active = self.settings.open.iter().position(|p| Some(p) == front.as_ref()).unwrap_or(0);
        let shown: Vec<_> = self.panes.iter().filter_map(|p| self.tabs.iter().find(|t| t.id == *p)?.path.clone()).collect();
        let whole = shown.len() == self.panes.len() && shown.len() > 1;
        self.settings.panes = if shown.len() > 1 { shown } else { vec![] };
        self.settings.shares = if whole { self.shares.iter().map(|s| (s * 1000.0).round() / 1000.0).collect() } else { vec![] };
    }
    fn restore_panes(&mut self) {
        let ids: Vec<u64> = self.settings.panes.iter().filter_map(|p| self.tabs.iter().find(|t| t.path.as_ref() == Some(p)).map(|t| t.id)).collect();
        if ids.len() < 2 || self.tabs.is_empty() { return }
        self.slot = ids.iter().position(|p| *p == self.tabs[self.active].id).unwrap_or(0);
        self.panes = ids;
        self.shares = self.settings.shares.clone();
        self.arrange();
    }

    // ---- a new name for a file ----
    fn rename_file(&mut self, old: &Path, typed: &str) -> Result<(), String> {
        let ext = old.extension().unwrap_or_default().to_string_lossy().to_string();
        let name = store::with_ext(typed, &ext);
        if let Some(p) = store::name_problem(&name) {
            return Err(p.into());
        }
        let new = old.with_file_name(&name);
        let same = |a: &Path, b: &Path| lsp::same_path(&a.to_string_lossy(), &b.to_string_lossy());
        if new == old {
            return Ok(());
        }
        // Only the size of its letters changes: on Windows that is the same file.
        if new.exists() && !(cfg!(windows) && same(&new, old)) {
            return Err(format!("{name} already exists here"));
        }
        std::fs::rename(old, &new).map_err(|e| format!("Could not rename it: {e}"))?;
        if let Some(i) = self.tabs.iter().position(|t| t.path.as_ref().is_some_and(|p| same(p, old))) {
            let id = self.tabs[i].id;
            self.set_path(id, new.clone());
            let t = &mut self.tabs[i];
            t.mtime = mtime(&new);
            // The safety copy must know the new name.
            t.backed_up = -1;
            t.checked = (None, 0);
        }
        for p in self.settings.files.iter_mut().chain(self.back.iter_mut().map(|b| &mut b.0)) {
            if same(p, old) { *p = new.clone() }
        }
        self.tree.refresh();
        self.say(format!("Renamed to {name}"));
        Ok(())
    }
    fn new_name_window(&mut self, ctx: &egui::Context) {
        let Some(mut m) = self.new_name.take() else { return };
        let th = self.theme;
        let (mut go, mut close) = (false, false);
        let r = egui::Modal::new(egui::Id::unique("new-name")).frame(card(th).fill(th.panel).shadow(shadow()).inner_margin(egui::Margin::same(20))).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.label(RichText::new("Rename file").size(20.0));
            ui.add_space(8.0);
            let out = egui::TextEdit::singleline(&mut m.name).font(egui::FontId::proportional(15.0)).desired_width(f32::INFINITY).margin(egui::Margin::symmetric(10, 8)).show(ui);
            let e = &out.response.response;
            if e.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) { go = true; e.request_focus() }
            if std::mem::take(&mut m.fresh) {
                e.request_focus();
                // The name without its extension is selected, ready to type over.
                let n = m.name.rsplit_once('.').map_or(m.name.as_str(), |x| x.0).chars().count();
                let mut s = out.state.clone();
                s.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(n))));
                s.store(ui.ctx(), e.id);
            }
            if e.changed() { m.error = None }
            if let Some(e) = &m.error { ui.label(RichText::new(e).color(th.error)); }
            ui.add_space(12.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let b = egui::Button::new(RichText::new("Rename").color(th.bg)).fill(th.accent).min_size(egui::vec2(84.0, 30.0));
                go |= ui.add_enabled(!m.name.trim().is_empty(), b).clicked();
                close |= ui.add(egui::Button::new("Cancel").min_size(egui::vec2(84.0, 30.0))).clicked();
            });
        });
        if go && !m.name.trim().is_empty() {
            match self.rename_file(&m.path.clone(), &m.name) {
                Ok(()) => close = true,
                Err(e) => m.error = Some(e),
            }
        }
        if close || r.should_close() {
            self.focus_editor = true;
            return;
        }
        self.new_name = Some(m);
    }

    // ---- moving about ----
    pub fn jump(&mut self, line: usize, col: usize) {
        let t = &mut self.tabs[self.active];
        let p = t.buf.pos(line, col);
        t.buf.set_sel(Sel::at(p));
        t.reveal = Reveal::Center;
        self.close_popups();
        self.focus_editor = true;
    }
    pub fn goto_definition(&mut self) {
        let i = self.active;
        if self.tabs[i].plain {
            return;
        }
        let params = self.at(i, self.tabs[i].buf.sel.head);
        match &mut self.lsp {
            Some(l) => {
                let r = l.request("textDocument/definition", params);
                self.asks.insert(r, Ask::Goto);
            }
            None => self.say("Go to definition needs clangd"),
        }
    }
    fn go_back(&mut self) {
        if let Some((path, pos)) = self.back.pop() {
            let s = path.to_string_lossy();
            let i = self.tabs.iter().position(|t| lsp::same_path(&t.lsp_path.to_string_lossy(), &s));
            let ok = match i {
                Some(i) => {
                    self.switch(i);
                    true
                }
                None => path.is_file() && self.open(&path),
            };
            if ok {
                let (l, c) = self.tabs[self.active].buf.lc(pos);
                self.jump(l, c);
            }
        }
    }

    // ---- build and run ----
    fn mode(&self) -> Mode {
        if self.settings.debug { Mode::Debug } else { Mode::Fast }
    }
    /// The one button: save, compile, run.
    fn build(&mut self, run: bool) {
        if self.building.is_some() {
            return self.say("Still building");
        }
        let i = self.active;
        let Some(tc) = self.tc.clone() else {
            self.modal = Some(Modal::Message(
                "No C or C++ compiler was found. If you have Code::Blocks with MinGW, choose its MinGW folder in Settings.".into(),
            ));
            return;
        };
        if self.tabs[i].plain {
            return self.say("This is a text file. Switch to a .c or .cpp file to run");
        }
        if (self.tabs[i].buf.dirty() || self.tabs[i].path.is_none()) && !self.save(i, false) {
            return;
        }
        let (path, cpp, mode) = (self.tabs[i].path.clone().unwrap(), self.tabs[i].cpp, self.mode());
        self.close_popups();
        self.run.clear();
        self.run.title = path.file_name().unwrap_or_default().to_string_lossy().to_string();
        let name = tc.driver(cpp).file_stem().unwrap_or_default().to_string_lossy().to_string();
        self.run.print(&format!("\x1b[2m> {name} {} {} {}\x1b[0m\r\n", toolchain::flags(cpp).join(" "), toolchain::build_flags(mode).join(" "), self.run.title));
        self.panel = Panel::Run;
        if run {
            // Input typed right after pressing Run belongs to the program, not in the code.
            self.run.waiting = true;
            self.focus_term = true;
        }
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(toolchain::build(&path, &tc, cpp, mode));
            ctx.request_repaint();
        });
        self.building = Some((rx, run, self.tabs[i].id, self.tabs[i].buf.version));
    }
    fn poll_build(&mut self) {
        let ctx = self.ctx.clone();
        if let Some(x) = self.run.poll(&ctx) {
            let secs = x.time.as_secs_f64();
            let t = if secs < 1.0 { format!("{:.0} ms", secs * 1000.0) } else { format!("{secs:.2} s") };
            let how = match &x.signal {
                Some(s) => s.clone(),
                None if x.code > 0xFFFF => format!("exit code 0x{:X}", x.code),
                None => format!("exit code {}", x.code),
            };
            let c = if x.code == 0 && x.signal.is_none() { 32 } else { 31 };
            self.run.print(&format!("\x1b[0m\r\n\x1b[{c}mFinished in {t}, {how}\x1b[0m\r\n"));
            if let Some(why) = toolchain::explain_exit(x.code, x.signal.as_deref()) {
                self.run.print(&format!("\x1b[33mThe program stopped because {why}.\x1b[0m\r\n"));
            }
            // It may have written files that are listed or open here.
            self.tree.refresh();
            self.check_disk();
            // If the user was typing input, a last Enter must not land in the code. Esc or a click goes back.
            if self.run.used {
                self.run.print("\x1b[2mPress Esc to go back to your code.\x1b[0m\r\n");
            } else if self.panel == Panel::Run {
                self.focus_editor = true;
            }
        }
        if self.shell.poll(&ctx).is_some() {
            // "exit" closes the panel, as elsewhere.
            self.shell = Term::default();
            if self.panel == Panel::Shell {
                self.panel = Panel::Closed;
                self.focus_editor = true;
            }
        }
        let Some((rx, run, id, version)) = &self.building else { return };
        let Ok(b) = rx.try_recv() else { return };
        let (run, id, version) = (*run, *id, *version);
        self.building = None;
        self.tree.refresh();
        self.run.print(&term::crlf(&b.output));
        self.problems = b.problems;
        let plural = |n: usize, w: &str| format!("{n} {w}{}", if n == 1 { "" } else { "s" });
        let errors = self.problems.iter().filter(|p| p.error).count();
        let warnings = self.problems.len() - errors;
        if !b.ok {
            let n = if errors > 0 { format!(": {}", plural(errors, "error")) } else { String::new() };
            self.run.print(&format!("\x1b[31mBuild failed{n}\x1b[0m\r\n\x1b[2mClick a line such as file.c:3:5 to go there.\x1b[0m\r\n"));
            self.run.waiting = false;
            if run && self.panel == Panel::Run { self.focus_editor = true }
            return self.say(format!("Build failed{n}"));
        }
        let w = if warnings > 0 { format!(", {}", plural(warnings, "warning")) } else { String::new() };
        self.run.print(&format!("\x1b[2mBuilt in {:.2} s{w}\x1b[0m\r\n\r\n", b.ms as f64 / 1000.0));
        self.say(format!("Built{w}"));
        if b.critical.is_empty() {
            if run { self.start_program(&b.exe) }
            return;
        }
        let n = plural(b.critical.len(), "critical mistake");
        self.say(format!("Built, with {n}"));
        self.run.print(&format!("\x1b[1;31m{n} in this program:\x1b[0m\r\n"));
        for c in &b.critical {
            self.run.print(&format!("\x1b[31m  line {}: {}\x1b[0m\r\n", c.line + 1, c.title));
        }
        self.run.print("\r\n");
        let mut code = vec![];
        if let Some(i) = self.tab_by(id) {
            let t = &mut self.tabs[i];
            code = b.critical.iter().map(|c| if c.line < t.buf.lines() { t.buf.line_text(c.line).trim().to_string() } else { String::new() }).collect();
            // Typed on since: the lines may have moved, and a new check is on its way.
            if t.buf.version == version { t.mark(b.critical.clone()) }
        }
        code.resize(b.critical.len(), String::new());
        if !run {
            self.panel = Panel::Problems;
            self.focus_editor = true;
        } else if !self.settings.guard {
            self.start_program(&b.exe);
        } else if self.modal.is_none() {
            self.close_popups();
            self.run.waiting = false;
            self.modal = Some(Modal::Critical(id, Arc::new(b.critical.into_iter().zip(code).collect()), b.exe));
        }
    }
    fn start_program(&mut self, exe: &Path) {
        {
            let ctx = self.ctx.clone();
            let wake = move || ctx.request_repaint();
            let path = self.tc.as_ref().map(toolchain::path_with).unwrap_or_default();
            let dir = exe.parent().unwrap_or(Path::new(".")).to_path_buf();
            match self.run.start(exe, &[], &dir, &path, wake) {
                Ok(()) => self.focus_term = true,
                Err(e) => self.run.print(&format!("\x1b[31mCould not start it: {}\x1b[0m\r\n", term::crlf(&e))),
            }
        }
    }
    fn open_shell(&mut self) {
        self.panel = Panel::Shell;
        self.focus_term = true;
        if self.shell.running() {
            return;
        }
        let here = self.tabs[self.active].path.as_ref().and_then(|p| p.parent()).map(Path::to_path_buf);
        let dir = here.or(self.tree.root.clone()).or_else(|| std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from)).unwrap_or(".".into());
        let ctx = self.ctx.clone();
        // The compiler we found is on PATH here, so "g++ file.cpp" simply works.
        let path = toolchain::path_plus(self.tc.as_ref().and_then(|t| t.gcc.parent()));
        self.shell.clear();
        let (exe, args) = toolchain::shell();
        if let Err(e) = self.shell.start(&exe, args, &dir, &path, move || ctx.request_repaint()) {
            self.shell.print(&format!("Could not start a terminal: {}\r\n", term::crlf(&e)));
        }
    }
    fn toggle_panel(&mut self, p: Panel) {
        if self.panel == p {
            self.panel = Panel::Closed;
            self.focus_editor = true;
        } else if p == Panel::Shell {
            self.open_shell();
        } else {
            self.panel = p;
        }
    }

    // ---- new file ----
    fn ask_new(&mut self, dir: Option<PathBuf>) {
        self.close_popups();
        let here = self.tabs[self.active].path.as_ref().and_then(|p| p.parent()).map(Path::to_path_buf);
        let dir = dir.or(self.tree.root.clone()).or(here).filter(|d| d.is_dir());
        self.making = Some(Making { name: String::new(), kind: self.settings.kind.min(2), dir, error: None, fresh: true });
    }
    fn make_file(&mut self, dir: &Path, typed: &str, kind: usize) -> Result<(), String> {
        let name = store::with_ext(typed, store::KINDS[kind]);
        if let Some(p) = store::name_problem(&name) {
            return Err(p.into());
        }
        let path = dir.join(&name);
        // create_new never touches a file that already exists.
        match std::fs::File::create_new(&path) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Err(format!("{name} already exists here")),
            Err(e) => return Err(format!("Could not create it: {e}")),
        }
        self.settings.kind = kind;
        if self.tree.root.is_none() {
            self.set_folder(dir.to_path_buf());
        }
        self.tree.reveal(&path);
        self.tree.refresh();
        self.open(&path);
        let b = &mut self.tabs[self.active].buf;
        b.move_to(b.len(), false);
        self.say(format!("Created {name}"));
        Ok(())
    }
    fn making_window(&mut self, ctx: &egui::Context) {
        let Some(mut m) = self.making.take() else { return };
        let th = self.theme;
        let (mut create, mut close) = (false, false);
        let r = egui::Modal::new(egui::Id::unique("making")).frame(card(th).fill(th.panel).shadow(shadow()).inner_margin(egui::Margin::same(20))).show(ctx, |ui| {
            ui.set_width(400.0);
            ui.label(RichText::new("New file").size(20.0));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                for (k, (b, name)) in [("C", "C file"), ("C+", "C++ file"), ("T", "Text file")].into_iter().enumerate() {
                    let (r, resp) = ui.allocate_exact_size(egui::vec2(128.0, 40.0), egui::Sense::click());
                    let on = m.kind == k;
                    let p = ui.painter();
                    p.rect(r, 8.0, if on { th.sel } else { th.bg }, egui::Stroke::new(if on { 1.5 } else { 1.0 }, if on || resp.hovered() { th.accent } else { th.border }), egui::StrokeKind::Inside);
                    let bc = [th.keyword, th.types, th.string][k];
                    p.text(r.left_center() + egui::vec2(22.0, 0.0), egui::Align2::CENTER_CENTER, b, egui::FontId::monospace(14.0), bc);
                    p.text(r.left_center() + egui::vec2(42.0, 0.0), egui::Align2::LEFT_CENTER, name, egui::FontId::proportional(14.0), th.text);
                    if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        m.kind = k;
                        // Keep a typed extension in step with the choice.
                        if let Some((stem, e)) = m.name.clone().rsplit_once('.') {
                            if store::KINDS.contains(&e) { m.name = format!("{stem}.{}", store::KINDS[k]) }
                        }
                        m.fresh = true;
                    }
                }
            });
            ui.add_space(8.0);
            let hint = ["Name, for example sum", "Name, for example sum", "Name, for example notes"][m.kind];
            let e = ui.add(egui::TextEdit::singleline(&mut m.name).hint_text(hint).font(egui::FontId::proportional(15.0)).desired_width(f32::INFINITY).margin(egui::Margin::symmetric(10, 8)));
            if e.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) { create = true; e.request_focus() }
            if std::mem::take(&mut m.fresh) { e.request_focus() }
            if e.changed() {
                m.error = None;
                // Typing "sum.cpp" picks C++ by itself.
                if let Some((_, x)) = m.name.rsplit_once('.') {
                    if let Some(k) = store::KINDS.iter().position(|k| *k == x.to_ascii_lowercase()) { m.kind = k }
                }
            }
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                let f = egui::FontId::proportional(13.0);
                let place = match &m.dir {
                    Some(d) if m.name.trim().is_empty() => format!("In {}", d.display()),
                    Some(d) => d.join(store::with_ext(&m.name, store::KINDS[m.kind])).display().to_string(),
                    None => "Choose a folder to put it in".into(),
                };
                let short = ui::fit(ui.painter(), &place, &f, 290.0);
                ui.label(RichText::new(short).font(f).color(th.dim)).on_hover_text(place);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Change").on_hover_text("Choose another folder").clicked() {
                        let mut d = rfd::FileDialog::new().set_title("Folder for the new file");
                        if let Some(x) = &m.dir { d = d.set_directory(x) }
                        if let Some(x) = d.pick_folder() { m.dir = Some(x); m.error = None }
                    }
                });
            });
            if let Some(e) = &m.error { ui.label(RichText::new(e).color(th.error)); }
            ui.add_space(10.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let b = egui::Button::new(RichText::new("Create").color(th.bg)).fill(th.accent).min_size(egui::vec2(84.0, 30.0));
                create |= ui.add_enabled(!m.name.trim().is_empty(), b).clicked();
                close |= ui.add(egui::Button::new("Cancel").min_size(egui::vec2(84.0, 30.0))).clicked();
            });
        });
        if close || r.should_close() {
            self.focus_editor = true;
            return;
        }
        if create {
            let Some(d) = m.dir.clone() else {
                m.error = Some("Choose a folder first".into());
                self.making = Some(m);
                return;
            };
            match self.make_file(&d, &m.name, m.kind) {
                Ok(()) => return self.focus_editor = true,
                Err(e) => m.error = Some(e),
            }
        }
        self.making = Some(m);
    }

    // ---- commands ----
    fn carets(&mut self, f: impl FnOnce(&mut Buffer)) {
        self.close_popups();
        self.end_stops();
        let t = &mut self.tabs[self.active];
        f(&mut t.buf);
        t.reveal = Reveal::Near;
        self.focus_editor = true;
    }
    fn exec(&mut self, c: Cmd) {
        match c {
            Cmd::New => self.ask_new(None),
            Cmd::ScratchCpp => self.new_file(true),
            Cmd::ScratchC => self.new_file(false),
            Cmd::Open => self.open_dialog(),
            Cmd::OpenFolder => {
                if let Some(d) = rfd::FileDialog::new().set_title("Open folder").pick_folder() { self.set_folder(d) }
            }
            Cmd::Save => { self.save(self.active, false); }
            Cmd::SaveAs => { self.save(self.active, true); }
            Cmd::Close => self.close(self.active),
            Cmd::Run => if self.building.is_some() { self.say("Still building") } else { self.run.stop(); self.build(true) },
            Cmd::Stop => {
                if self.run.running() {
                    self.run.stop();
                    self.run.print("\x1b[0m\r\n\x1b[33mStopped\x1b[0m\r\n");
                    self.focus_editor = true;
                }
            }
            Cmd::Build => { self.run.stop(); self.build(false) }
            Cmd::Mode => {
                self.settings.debug = !self.settings.debug;
                self.say(if self.settings.debug { "Debug build: no optimizing, easy to step through" } else { "Fast build: -O3, tuned for this computer" });
            }
            Cmd::Format => self.format(),
            Cmd::Rename => self.ask_rename(),
            Cmd::Fold => self.fold(None, None),
            Cmd::Unfold => self.fold(None, Some(false)),
            Cmd::FoldAll => self.fold_all(true),
            Cmd::FoldNotes => self.fold_notes(),
            Cmd::UnfoldAll => self.fold_all(false),
            Cmd::CaretUp => self.carets(|b| b.add_line_caret(false)),
            Cmd::CaretDown => self.carets(|b| b.add_line_caret(true)),
            Cmd::NextSame => self.carets(|b| b.add_next()),
            Cmd::AllSame => self.carets(|b| b.add_all()),
            Cmd::Definition => self.goto_definition(),
            Cmd::Back => self.go_back(),
            Cmd::Find => self.open_find(false),
            Cmd::Replace => self.open_find(true),
            Cmd::Line => { self.goto = Some(String::new()); self.close_popups() }
            Cmd::Terminal => self.toggle_panel(Panel::Shell),
            Cmd::Problems => self.toggle_panel(Panel::Problems),
            Cmd::Sidebar => self.settings.sidebar = !self.settings.sidebar,
            Cmd::Settings => self.show_settings = !self.show_settings,
            Cmd::Palette => { self.palette = Some(Default::default()); self.palette_new = true; self.close_popups() }
            Cmd::Update => self.look(true),
            Cmd::News => update::browse(update::page()),
            Cmd::Bigger => self.zoom(1.0),
            Cmd::Smaller => self.zoom(-1.0),
            Cmd::NextTheme => {
                let k = theme::THEMES.iter().position(|t| t.name == self.theme.name).unwrap_or(0);
                self.set_theme(&theme::THEMES[(k + 1) % theme::THEMES.len()]);
            }
            Cmd::Comment => self.toggle_comment(),
            Cmd::Beside => self.beside(),
            Cmd::BesideFile => self.beside_file(),
            Cmd::Single => { let id = self.tabs[self.active].id; self.panes = vec![id]; self.shares.clear(); self.slot = 0; self.focus_editor = true }
        }
    }
    fn set_theme(&mut self, t: &'static Theme) {
        self.theme = t;
        self.settings.theme = t.name.into();
        theme::apply(&self.ctx, t);
        self.say(format!("Theme: {}", t.name));
    }
    fn palette_window(&mut self, ctx: &egui::Context) {
        let Some((mut q, mut sel)) = self.palette.take() else { return };
        let th = self.theme;
        let mut hits: Vec<(f32, Result<&(&str, &str, Cmd), PathBuf>)> = COMMANDS.iter().filter_map(|c| complete::fuzzy(&q, c.0).map(|f| (f.0, Ok(c)))).collect();
        for p in self.settings.files.iter().filter(|p| store::allowed(p)) {
            let n = p.file_name().unwrap_or_default().to_string_lossy();
            if let Some(f) = complete::fuzzy(&q, &n).filter(|_| !q.is_empty()) { hits.push((f.0, Err(p.clone()))) }
        }
        if !q.is_empty() { hits.sort_by(|a, b| b.0.total_cmp(&a.0)) }
        let (mut run, mut close) = (None, false);
        ctx.input_mut(|i| {
            if i.consume_key(Modifiers::NONE, Key::ArrowDown) { sel += 1 }
            if i.consume_key(Modifiers::NONE, Key::ArrowUp) { sel = sel.saturating_sub(1) }
            if i.consume_key(Modifiers::NONE, Key::Escape) { close = true }
        });
        sel = sel.min(hits.len().saturating_sub(1));
        let w = 520.0;
        let x = ctx.content_rect().center().x - w * 0.5;
        let r = egui::Area::new(egui::Id::unique("palette")).order(egui::Order::Foreground).fixed_pos([x, 64.0]).show(ctx, |ui| {
            card(th).fill(th.panel).stroke(egui::Stroke::new(1.0, th.border)).shadow(shadow()).inner_margin(egui::Margin::same(8)).show(ui, |ui| {
                ui.set_width(w);
                let e = ui.add(egui::TextEdit::singleline(&mut q).hint_text("Type a command or a recent file").desired_width(f32::INFINITY).margin(egui::Margin::symmetric(10, 8)));
                if e.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) { run = Some(sel) }
                e.request_focus();
                if e.changed() { sel = 0 }
                ui.add_space(4.0);
                ui.spacing_mut().item_spacing.y = 1.0;
                let from = (sel + 1).saturating_sub(11);
                for (k, h) in hits.iter().enumerate().skip(from).take(11) {
                    let (r, resp) = ui.allocate_exact_size(egui::vec2(w, 28.0), egui::Sense::click());
                    let p = ui.painter();
                    if k == sel || resp.hovered() { p.rect_filled(r, 6.0, if k == sel { th.sel } else { th.line }) ; }
                    let f = egui::FontId::proportional(14.0);
                    let (name, key) = match &h.1 { Ok(c) => (c.0.to_string(), c.1.to_string()), Err(f) => (f.file_name().unwrap_or_default().to_string_lossy().to_string(), "recent file".into()) };
                    p.text(r.left_center() + egui::vec2(10.0, 0.0), egui::Align2::LEFT_CENTER, name, f, th.text);
                    p.text(r.right_center() - egui::vec2(10.0, 0.0), egui::Align2::RIGHT_CENTER, key, egui::FontId::proportional(12.0), th.dim);
                    if resp.clicked() { run = Some(k) }
                }
                if hits.is_empty() { ui.label(RichText::new("Nothing matches").color(th.dim)); }
            });
        });
        if !std::mem::take(&mut self.palette_new) && r.response.clicked_elsewhere() { close = true }
        if let Some(k) = run {
            self.focus_editor = true;
            match hits.into_iter().nth(k).map(|h| h.1) {
                Some(Ok(c)) => self.exec(c.2),
                Some(Err(p)) => { self.open(&p); }
                None => {}
            }
        } else if close {
            self.focus_editor = true;
        } else {
            self.palette = Some((q, sel));
        }
    }

    // ---- window ----
    fn shortcuts(&mut self, ctx: &egui::Context) {
        // Alt+J is a command, not a letter. AltGr arrives as Ctrl+Alt and does type.
        ctx.input_mut(|i| {
            let mut alt = false;
            i.events.retain(|e| match e {
                egui::Event::Key { pressed: true, modifiers: m, .. } => { alt = m.alt && !m.ctrl; true }
                egui::Event::Text(_) => !std::mem::take(&mut alt),
                _ => true,
            });
        });
        if self.modal.is_some() {
            return;
        }
        let ctrl = Modifiers::CTRL;
        let shift = Modifiers::CTRL | Modifiers::SHIFT;
        // Judge each key by the modifiers held when it was pressed, not by those held now.
        // AltGr arrives as Ctrl+Alt and types characters, so it never equals a shortcut here.
        let hit = |m: Modifiers, k: Key| {
            ctx.input_mut(|i| {
                let n = i.events.len();
                i.events.retain(|e| {
                    !matches!(e, egui::Event::Key { key, pressed: true, modifiers: h, .. }
                        if *key == k && (h.ctrl, h.alt, h.shift) == (m.ctrl, m.alt, m.shift))
                });
                i.events.len() != n
            })
        };
        let none = Modifiers::NONE;
        if self.palette.is_some() || self.making.is_some() || self.rename.is_some() || self.new_name.is_some() {
            return;
        }
        let alt = Modifiers::ALT;
        let mut run = None;
        for (m, k, c) in [
            (ctrl, Key::N, Cmd::New), (ctrl, Key::O, Cmd::Open), (shift, Key::O, Cmd::OpenFolder),
            (ctrl, Key::S, Cmd::Save), (shift, Key::S, Cmd::SaveAs), (ctrl, Key::W, Cmd::Close),
            (none, Key::F5, Cmd::Run), (none, Key::F9, Cmd::Run), (Modifiers::SHIFT, Key::F5, Cmd::Stop), (ctrl, Key::F9, Cmd::Build),
            (none, Key::F12, Cmd::Definition), (none, Key::F2, Cmd::Rename), (shift, Key::OpenBracket, Cmd::Fold), (shift, Key::OpenCurlyBracket, Cmd::Fold), (shift, Key::CloseBracket, Cmd::Unfold), (shift, Key::CloseCurlyBracket, Cmd::Unfold),
            (alt, Key::J, Cmd::NextSame), (shift, Key::L, Cmd::AllSame), (shift, Key::I, Cmd::Format), (alt, Key::ArrowLeft, Cmd::Back), (ctrl, Key::F, Cmd::Find), (ctrl, Key::H, Cmd::Replace),
            (ctrl, Key::G, Cmd::Line), (ctrl, Key::Backtick, Cmd::Terminal), (shift, Key::M, Cmd::Problems), (ctrl, Key::B, Cmd::Sidebar),
            (ctrl, Key::Backslash, Cmd::Beside), (shift, Key::Backslash, Cmd::Single), (shift, Key::Pipe, Cmd::Single),
            (ctrl, Key::Comma, Cmd::Settings), (shift, Key::P, Cmd::Palette), (ctrl, Key::Plus, Cmd::Bigger), (ctrl, Key::Equals, Cmd::Bigger),
            (shift, Key::Plus, Cmd::Bigger), (ctrl, Key::Minus, Cmd::Smaller),
        ] {
            if hit(m, k) { run = Some(c) }
        }
        if let Some(c) = run { return self.exec(c) }
        if hit(ctrl, Key::Tab) { self.switch((self.active + 1) % self.tabs.len()) }
        if hit(shift, Key::Tab) { self.switch((self.active + self.tabs.len() - 1) % self.tabs.len()) }
        for (k, key) in [Key::Num1, Key::Num2, Key::Num3].into_iter().enumerate() {
            if hit(ctrl, key) {
                if let Some(i) = self.panes.get(k).and_then(|p| self.tab_by(*p)) { self.switch(i) }
            }
        }
        if hit(none, Key::F3) { self.find_next(false) }
        if hit(Modifiers::SHIFT, Key::F3) { self.find_next(true) }
        if hit(ctrl, Key::Num0) { self.zoom(15.0 - self.settings.font_size) }
    }
    pub fn zoom(&mut self, d: f32) {
        self.settings.font_size = (self.settings.font_size + d).clamp(8.0, 40.0);
        self.zoomed = Some(Instant::now());
        self.ctx.request_repaint_after(Duration::from_millis(750));
    }
    fn open_find(&mut self, replace: bool) {
        let b = &self.tabs[self.active].buf;
        let s = b.selected();
        if !s.is_empty() && !s.contains('\n') {
            self.find.text = s;
        }
        self.find.open = true;
        self.find.replace = replace;
        self.find.focus = true;
        self.close_popups();
    }
    fn refresh_find(&mut self) {
        let t = &self.tabs[self.active];
        let key = (t.id, t.buf.version, self.find.text.clone(), self.find.case, self.find.word);
        if self.find.key != key {
            self.find.hits = t.buf.find_all(&self.find.text, self.find.case, self.find.word);
            self.find.key = key;
        }
    }
    fn find_next(&mut self, back: bool) {
        self.refresh_find();
        let sel = self.tabs[self.active].buf.sel;
        let h = &self.find.hits;
        let k = if back { h.iter().rev().find(|x| x.1 <= sel.start()).or(h.last()) } else { h.iter().find(|x| x.0 >= sel.end()).or(h.first()) };
        match k.copied() {
            Some((a, b)) => {
                let t = &mut self.tabs[self.active];
                t.buf.set_sel(Sel { anchor: a, head: b });
                t.reveal = Reveal::Center;
            }
            None if !self.find.text.is_empty() => self.say("Not found"),
            None => {}
        }
    }
    fn replace(&mut self, all: bool) {
        self.refresh_find();
        let with = self.find.with.clone();
        let hits = self.find.hits.clone();
        let i = self.active;
        if all {
            self.tabs[i].buf.group(|b| {
                for (s, e) in hits.iter().rev() {
                    b.edit_keep(*s, *e, &with);
                }
            });
            self.sync(i);
            return self.say(format!("Replaced {}", hits.len()));
        }
        let sel = self.tabs[i].buf.sel;
        if hits.contains(&(sel.start(), sel.end())) {
            self.tabs[i].buf.insert(&with);
            self.sync(i);
        }
        self.find_next(false);
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        let th = self.theme;
        let cmd = std::cell::Cell::new(None);
        let put = std::cell::Cell::new(None);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let b = |ui: &mut egui::Ui, i: Icon, on: bool, tip: &str, c: Cmd| if ui::icon_button(ui, i, on, th, tip).clicked() { cmd.set(Some(c)) };
            b(ui, Icon::Side, self.settings.sidebar, "Files (Ctrl+B)", Cmd::Sidebar);
            b(ui, Icon::New, false, "New file (Ctrl+N)", Cmd::New);
            b(ui, Icon::Open, false, "Open a file (Ctrl+O)\nOpen a folder: Ctrl+Shift+O", Cmd::Open);
            b(ui, Icon::Save, false, "Save (Ctrl+S)", Cmd::Save);
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                b(ui, Icon::Gear, self.show_settings, "Settings: themes, fonts, compiler (Ctrl+,)", Cmd::Settings);
                b(ui, Icon::Palette, false, "All commands (Ctrl+Shift+P)", Cmd::Palette);
                b(ui, Icon::Terminal, self.panel == Panel::Shell, "Terminal (Ctrl+`)", Cmd::Terminal);
                let side = ui::icon_button(ui, Icon::Beside, self.panes.len() > 1, th, "Files side by side, up to three (Ctrl+\\)");
                egui::Popup::menu(&side).show(|ui| {
                    ui.set_min_width(190.0);
                    if self.panes.len() < PANES {
                        ui.label(RichText::new("Show beside this one").size(12.5).color(th.dim));
                        egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                            for t in self.tabs.iter().filter(|t| !self.panes.contains(&t.id)) {
                                if ui.button(t.name()).clicked() { put.set(Some(t.id)); ui.close() }
                            }
                        });
                        if ui.button("Another file...").clicked() { cmd.set(Some(Cmd::BesideFile)); ui.close() }
                    }
                    if self.panes.len() > 1 {
                        if self.panes.len() < PANES { ui.separator(); }
                        if ui.add(egui::Button::new("Only this file").shortcut_text("Ctrl+Shift+\\")).clicked() { cmd.set(Some(Cmd::Single)); ui.close() }
                    }
                });
                b(ui, Icon::Search, self.find.open, "Find (Ctrl+F)\nReplace: Ctrl+H", Cmd::Find);
                ui.add_space(8.0);
                let running = self.run.running();
                let tip = if running { "Stop the program (Shift+F5)" } else { "Save, compile and run this file (F5)" };
                if ui::run_button(ui, running, self.building.is_some(), th).on_hover_text(tip).clicked() {
                    cmd.set(Some(if running { Cmd::Stop } else { Cmd::Run }));
                }
                ui.add_space(6.0);
                let fast = !self.settings.debug;
                let chip = egui::Button::new(RichText::new(if fast { "Fast -O3" } else { "Debug" }).size(12.5).color(if fast { th.string } else { th.warn }))
                    .corner_radius(8.0).min_size(egui::vec2(0.0, 28.0)).fill(th.bg);
                if ui.add(chip).on_hover_text("How programs are compiled. Click to switch.\nFast: -O3, tuned for this computer\nDebug: not optimized, easier to debug").clicked() {
                    cmd.set(Some(Cmd::Mode));
                }
                ui.add_space(8.0);
                // Exactly the buttons' height, so tabs and buttons share one line.
                let room = ui.available_rect_before_wrap();
                let strip = egui::Rect::from_center_size(room.center(), egui::vec2(room.width(), 30.0));
                ui.scope_builder(egui::UiBuilder::new().max_rect(strip).layout(egui::Layout::left_to_right(egui::Align::Min)), |ui| self.tab_strip(ui));
            });
        });
        if let Some(id) = put.get() { let front = self.tabs[self.active].id; self.place(id, front, Side::Right) }
        if let Some(c) = cmd.get() { self.exec(c) }
    }
    fn tab_strip(&mut self, ui: &mut egui::Ui) {
        const GAP: f32 = 4.0;
        let th = self.theme;
        let ctx = ui.ctx().clone();
        let room = ui.max_rect();
        let names: Vec<_> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(i, t)| ui.painter().layout_no_wrap(t.name(), egui::FontId::proportional(13.5), if i == self.active { th.text } else { th.dim }))
            .collect();
        let widths: Vec<f32> = names.iter().map(|g| g.size().x + 62.0).collect();
        let total = widths.iter().sum::<f32>() + GAP * (widths.len() - 1) as f32;
        let over = total > room.width();
        // Arrows and a list of every open file appear once the tabs no longer fit.
        let view = if over { egui::Rect::from_min_max(room.min, room.max - egui::vec2(100.0, 0.0)) } else { room };
        let max = (total - view.width()).max(0.0);
        if ui.rect_contains_pointer(room) {
            // An ordinary mouse wheel moves the tabs too.
            let d = ctx.input(|i| i.smooth_scroll_delta());
            self.tab_scroll -= if d.x.abs() > d.y.abs() { d.x } else { d.y };
        }
        let now = (self.tabs[self.active].id, self.tabs.len(), view.width() as i32);
        if self.tab_shown != now {
            // Another file came to the front: bring its tab into view.
            self.tab_shown = now;
            let left = widths[..self.active].iter().map(|w| w + GAP).sum::<f32>();
            self.tab_scroll = self.tab_scroll.min((left - 24.0).max(0.0)).max(left + widths[self.active] + 24.0 - view.width());
        }
        self.tab_scroll = self.tab_scroll.clamp(0.0, max);

        let (mut go, mut close, mut only, mut beside) = (None, None, None, None);
        // Where a dragged tab should move to.
        let mut shift: Option<(usize, usize)> = None;
        let mut x = view.left() - self.tab_scroll;
        for (i, (g, w)) in names.into_iter().zip(&widths).enumerate() {
            let r = egui::Rect::from_min_size(egui::pos2(x, view.top()), egui::vec2(*w, 30.0));
            x += w + GAP;
            let seen = r.intersect(view);
            if seen.width() < 2.0 {
                continue;
            }
            let t = &self.tabs[i];
            let on = i == self.active;
            let resp = ui.interact(seen, egui::Id::unique(("tab", t.id)), egui::Sense::click_and_drag());
            let held = resp.dragged_by(egui::PointerButton::Primary);
            if held && ctx.input(|i| i.pointer.interact_pos()).is_some_and(|at| at.y > room.bottom() + 12.0) {
                // Pulled out of the row of tabs: it can be dropped on the text.
                self.tab_drag = Some(t.id);
            } else if let (true, Some(at)) = (held, ctx.input(|i| i.pointer.interact_pos())) {
                self.tab_drag = None;
                ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                // Swap once the pointer is past the middle of the neighbour, so uneven tabs never flicker.
                if i + 1 < widths.len() && at.x > r.right() + GAP + widths[i + 1] * 0.5 {
                    shift = Some((i, i + 1));
                } else if i > 0 && at.x < r.left() - GAP - widths[i - 1] * 0.5 {
                    shift = Some((i, i - 1));
                }
                if over && (at.x > view.right() - 24.0 || at.x < view.left() + 24.0) {
                    // Held at an edge: keep going.
                    self.tab_scroll = (self.tab_scroll + if at.x < view.center().x { -8.0 } else { 8.0 }).clamp(0.0, max);
                    ctx.request_repaint();
                }
            }
            let xr = egui::Rect::from_center_size(r.right_center() - egui::vec2(17.0, 0.0), egui::vec2(20.0, 20.0));
            let xs = xr.intersect(view);
            let cross = (xs.width() > 8.0).then(|| ui.interact(xs, egui::Id::unique(("tab-x", t.id)), egui::Sense::click()));
            let near = cross.as_ref().is_some_and(|c| c.hovered());
            let p = ui.painter().with_clip_rect(view);
            if on {
                p.rect(r, 8.0, th.bg, egui::Stroke::new(1.0, th.border), egui::StrokeKind::Inside);
                p.hline(r.left() + 12.0..=r.right() - 12.0, r.bottom() - 1.5, egui::Stroke::new(2.0, th.accent));
            } else if self.panes.len() > 1 && self.panes.contains(&t.id) {
                // On screen too, but not the one being typed in.
                p.rect_filled(r, 8.0, if held || resp.hovered() || near { th.line } else { th.bg });
                p.hline(r.left() + 12.0..=r.right() - 12.0, r.bottom() - 1.5, egui::Stroke::new(2.0, th.dim.gamma_multiply(0.6)));
            } else if held || resp.hovered() || near {
                p.rect_filled(r, 8.0, if held { th.sel } else { th.line });
            }
            let (b, bc) = ui::badge(&t.name(), th);
            p.text(r.left_center() + egui::vec2(17.0, 0.0), egui::Align2::CENTER_CENTER, b, egui::FontId::monospace(11.5), bc);
            let h = g.size().y;
            p.galley(r.left_center() + egui::vec2(30.0, -h * 0.5), g, th.text);
            if near { p.rect_filled(xr, 5.0, th.sel); }
            // A dot means unsaved; it turns into a cross under the pointer.
            if t.buf.dirty() && !near {
                p.circle_filled(xr.center(), 4.0, th.accent);
            } else if on || resp.hovered() || near {
                ui::icon(&p, Icon::Close, xr.center(), 12.0, th.dim);
            }
            if cross.is_some_and(|c| c.on_hover_text("Close (Ctrl+W)").clicked()) { close = Some(i) } else if resp.clicked() { go = Some(i) }
            if resp.middle_clicked() { close = Some(i) }
            resp.context_menu(|ui| {
                if ui.button("Close").clicked() { close = Some(i); ui.close() }
                if !self.panes.contains(&t.id) && ui.button("Open beside").clicked() { beside = Some(t.id); ui.close() }
                if self.tabs.len() > 1 && ui.button("Close the others").clicked() { only = Some(t.id); ui.close() }
                if let Some(p) = &t.path {
                    if ui.button("Copy its path").clicked() { ui.ctx().copy_text(p.display().to_string()); ui.close() }
                }
            });
            if let Some(p) = &t.path { resp.on_hover_text(p.display().to_string()); }
        }
        if over {
            let bar = egui::Rect::from_min_max(egui::pos2(view.right() + 4.0, room.top()), room.max);
            ui.scope_builder(egui::UiBuilder::new().max_rect(bar).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let page = view.width() * 0.7;
                if ui::icon_button(ui, Icon::Left, false, th, "Earlier files").clicked() { self.tab_scroll = (self.tab_scroll - page).max(0.0) }
                if ui::icon_button(ui, Icon::Right, false, th, "Later files").clicked() { self.tab_scroll = (self.tab_scroll + page).min(max) }
                let all = ui::icon_button(ui, Icon::Down, false, th, "All open files");
                egui::Popup::menu(&all).show(|ui| {
                    egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                        for (i, t) in self.tabs.iter().enumerate() {
                            let name = format!("{}{}", t.name(), if t.buf.dirty() { "  (unsaved)" } else { "" });
                            if ui.selectable_label(i == self.active, name).clicked() { go = Some(i); ui.close() }
                        }
                    });
                });
            });
        }
        if let Some((a, b)) = shift {
            let front = self.tabs[self.active].id;
            self.tabs.swap(a, b);
            self.active = self.tab_by(front).unwrap_or(0);
            ctx.request_repaint();
        }
        self.strip = room;
        if let Some(id) = beside { let front = self.tabs[self.active].id; self.place(id, front, Side::Right) }
        if let Some(i) = go { self.switch(i) }
        if let Some(i) = close { self.close(i) }
        if let Some(id) = only { self.close_others(id) }
    }
    /// Close every other tab; ones with unsaved work stay.
    fn close_others(&mut self, id: u64) {
        let ids: Vec<u64> = self.tabs.iter().filter(|t| t.id != id && !t.buf.dirty()).map(|t| t.id).collect();
        for x in ids {
            if let Some(i) = self.tab_by(x) { self.drop_tab(i) }
        }
        if let Some(i) = self.tab_by(id) { self.switch(i) }
        if self.tabs.len() > 1 { self.say("Files with unsaved changes were left open") }
    }
    fn side_bar(&mut self, ui: &mut egui::Ui) {
        let th = self.theme;
        let mut cmd = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.set_height(30.0);
            let name = self.tree.root.as_ref().map_or("Files".into(), |r| r.file_name().unwrap_or(r.as_os_str()).to_string_lossy().to_string());
            let f = egui::FontId::proportional(14.0);
            let t = ui::fit(ui.painter(), &name, &f, ui.available_width() - 110.0);
            ui.add_space(8.0);
            ui.label(RichText::new(t).font(f).color(th.text)).on_hover_text(self.tree.root.as_ref().map_or(String::new(), |r| r.display().to_string()));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui::icon_button(ui, Icon::Open, false, th, "Open folder (Ctrl+Shift+O)").clicked() { cmd = Some(Cmd::OpenFolder) }
                if ui::icon_button(ui, Icon::Refresh, false, th, "Refresh").clicked() { self.tree.refresh() }
                if ui::icon_button(ui, Icon::New, false, th, "New file in this folder (Ctrl+N)").clicked() { cmd = Some(Cmd::New) }
            });
        });
        ui.add_space(2.0);
        if self.tree.root.is_none() {
            ui.vertical_centered(|ui| {
                ui.add_space(24.0);
                ui.label(RichText::new("Open a folder to see its files here.").color(th.dim));
                ui.add_space(6.0);
                if ui.button("Open folder").clicked() { cmd = Some(Cmd::OpenFolder) }
            });
        } else {
            let active = self.tabs[self.active].path.clone();
            match self.tree.show(ui, th, active.as_deref()) {
                Some(ui::Pick::Open(p)) => { self.open(&p); }
                Some(ui::Pick::Beside(p)) => { let front = self.tabs[self.active].id; self.open_at(&p, front, Side::Right) }
                Some(ui::Pick::Rename(p)) => {
                    self.close_popups();
                    let name = p.file_name().unwrap_or_default().to_string_lossy().to_string();
                    self.new_name = Some(NewName { path: p, name, error: None, fresh: true });
                }
                Some(ui::Pick::NewIn(d)) => self.ask_new(Some(d)),
                Some(ui::Pick::Delete(p)) => { self.close_popups(); self.modal = Some(Modal::Delete(p)) }
                None => {}
            }
        }
        if let Some(c) = cmd { self.exec(c) }
    }
    /// Where a file dropped here would go: beside the file under the pointer near its sides, otherwise in its place.
    fn zone(&self, at: egui::Pos2) -> Option<(u64, Side, egui::Rect)> {
        let (id, r) = self.pane_rects.iter().copied().find(|x| x.1.contains(at))?;
        let k = (at.x - r.left()) / r.width();
        let half = egui::vec2(r.width() * 0.5, r.height());
        Some(match k {
            _ if self.panes.len() >= PANES => (id, Side::On, r),
            k if k > 0.65 => (id, Side::Right, egui::Rect::from_min_size(egui::pos2(r.center().x, r.top()), half)),
            k if k < 0.3 => (id, Side::Left, egui::Rect::from_min_size(r.min, half)),
            _ => (id, Side::On, r),
        })
    }
    /// A file dragged out of the tree or the tabs: show it under the pointer and open it where it is dropped.
    fn dragging(&mut self, ctx: &egui::Context) {
        let tab = self.tab_drag.filter(|id| self.tab_by(*id).is_some());
        let file = egui::DragAndDrop::payload::<PathBuf>(ctx);
        if tab.is_none() && file.is_none() {
            return;
        }
        let Some(at) = ctx.input(|i| i.pointer.interact_pos()) else { return };
        let th = self.theme;
        let zone = self.zone(at);
        let strip = tab.is_none() && self.strip.contains(at);
        // Released, or the release happened outside the window.
        if ctx.input(|i| i.pointer.any_released() || !i.pointer.any_down()) {
            egui::DragAndDrop::clear_payload(ctx);
            self.tab_drag = None;
            if self.covered() {
                return;
            }
            match (tab, file, zone) {
                (Some(id), _, Some((target, side, _))) => self.place(id, target, side),
                (None, Some(p), Some((target, Side::On, _))) => {
                    if let Some(i) = self.tab_by(target) { self.switch(i) }
                    self.open(&p);
                }
                (None, Some(p), Some((target, side, _))) => self.open_at(&p, target, side),
                (None, Some(p), None) if strip => { self.open(&p); }
                _ => {}
            }
            return;
        }
        let over = zone.is_some() || strip;
        ctx.set_cursor_icon(if over { egui::CursorIcon::Copy } else { egui::CursorIcon::Grabbing });
        let top = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("dragging")));
        let mut what = "";
        if over {
            let r = zone.map_or(self.strip, |z| z.2);
            top.rect(r.shrink(1.0), 10.0, th.accent.gamma_multiply(0.12), egui::Stroke::new(2.0, th.accent), egui::StrokeKind::Inside);
            if zone.is_some_and(|z| z.1 != Side::On) { what = "   beside" }
        }
        let name = match (tab.and_then(|id| self.tab_by(id)), &file) {
            (Some(i), _) => self.tabs[i].name(),
            (_, Some(p)) => p.file_name().unwrap_or_default().to_string_lossy().to_string(),
            _ => String::new(),
        };
        let g = top.layout_no_wrap(format!("{name}{what}"), egui::FontId::proportional(13.5), th.text);
        let r = egui::Rect::from_min_size(at + egui::vec2(14.0, 10.0), g.size() + egui::vec2(20.0, 10.0));
        top.rect(r, 6.0, th.panel, egui::Stroke::new(1.0, th.border), egui::StrokeKind::Inside);
        top.galley(r.min + egui::vec2(10.0, 5.0), g, th.text);
    }
    /// What an empty new file shows until something is typed.
    pub fn start_screen(&mut self, ui: &mut egui::Ui, rect: egui::Rect) {
        let th = self.theme;
        let size = egui::vec2(430.0, 392.0);
        if rect.width() < size.x + 120.0 || rect.height() < size.y {
            return;
        }
        let r = egui::Rect::from_center_size(rect.center(), size);
        let mut cmd = None;
        let mut file = None;
        ui.scope_builder(egui::UiBuilder::new().max_rect(r), |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.label(RichText::new("Kasi").size(38.0).color(th.accent));
            ui.label(RichText::new("C and C++, nothing in the way. Start typing, or:").size(14.5).color(th.dim));
            ui.add_space(12.0);
            let row = |ui: &mut egui::Ui, i: Icon, name: &str, key: &str| {
                let (r, resp) = ui.allocate_exact_size(egui::vec2(size.x, 34.0), egui::Sense::click());
                let p = ui.painter();
                if resp.hovered() { p.rect_filled(r, 8.0, th.line); }
                ui::icon(p, i, r.left_center() + egui::vec2(19.0, 0.0), 14.0, th.accent);
                let f = egui::FontId::proportional(14.5);
                p.text(r.left_center() + egui::vec2(42.0, 0.0), egui::Align2::LEFT_CENTER, ui::fit(p, name, &f, size.x - 180.0), f, th.text);
                p.text(r.right_center() - egui::vec2(12.0, 0.0), egui::Align2::RIGHT_CENTER, key, egui::FontId::proportional(12.5), th.dim);
                resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
            };
            for (i, n, k, c) in [(Icon::Open, "Open a file", "Ctrl+O", Cmd::Open), (Icon::Folder, "Open a folder", "Ctrl+Shift+O", Cmd::OpenFolder),
                (Icon::New, "New file", "Ctrl+N", Cmd::New), (Icon::Palette, "All commands", "Ctrl+Shift+P", Cmd::Palette)] {
                if row(ui, i, n, k) { cmd = Some(c) }
            }
            let recent: Vec<_> = self.settings.files.iter().filter(|p| store::allowed(p) && !self.tabs.iter().any(|t| t.path.as_ref() == Some(p))).take(3).cloned().collect();
            if !recent.is_empty() {
                ui.add_space(10.0);
                ui.label(RichText::new("Recent").size(12.5).color(th.dim));
                for p in recent {
                    let dir = p.parent().and_then(|d| d.file_name()).unwrap_or_default().to_string_lossy().to_string();
                    if row(ui, Icon::Play, &p.file_name().unwrap_or_default().to_string_lossy(), &dir) { file = Some(p) }
                }
            }
        });
        if let Some(c) = cmd { self.exec(c) }
        if let Some(p) = file { self.open(&p); }
    }
    fn find_bar(&mut self, ui: &mut egui::Ui) {
        self.refresh_find();
        let (mut next, mut prev, mut one, mut all) = (false, false, false, false);
        ui.horizontal_wrapped(|ui| {
            let r = ui.add(egui::TextEdit::singleline(&mut self.find.text).hint_text("Find").desired_width(220.0));
            if std::mem::take(&mut self.find.focus) {
                r.request_focus();
            }
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if enter {
                if ui.input(|i| i.modifiers.shift) { prev = true } else { next = true }
                r.request_focus();
            }
            if self.find.replace {
                ui.add(egui::TextEdit::singleline(&mut self.find.with).hint_text("Replace with").desired_width(180.0));
                one = ui.button("Replace").clicked();
                all = ui.button("Replace all").clicked();
            }
            prev |= ui.button("Previous").on_hover_text("Shift+F3").clicked();
            next |= ui.button("Next").on_hover_text("F3").clicked();
            ui.checkbox(&mut self.find.case, "Match case");
            ui.checkbox(&mut self.find.word, "Whole word");
            ui.label(RichText::new(format!("{} found", self.find.hits.len())).color(self.theme.dim));
            if ui.button("Close").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                self.find.open = false;
                self.focus_editor = true;
            }
        });
        if next { self.find_next(false) }
        if prev { self.find_next(true) }
        if one { self.replace(false) }
        if all { self.replace(true) }
    }
    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let th = self.theme;
        let t = &self.tabs[self.active];
        let (l, _) = t.buf.lc(t.buf.sel.head);
        let col = t.buf.visual_col(t.buf.sel.head);
        let (mut errors, mut warns, mut crit) = (0, 0, 0);
        for d in t.problems() {
            *(if d.critical { &mut crit } else if d.error { &mut errors } else { &mut warns }) += 1;
        }
        let (server, sc) = match (&self.lsp, self.settings.clangd, &self.clangd) {
            _ if t.plain => ("Plain text", th.dim),
            (Some(l), ..) if !l.ready => ("Starting clangd", th.warn),
            (Some(_), ..) if !t.parsed => ("Reading file", th.warn),
            (Some(_), ..) => ("Ready", th.string),
            (None, false, _) => ("Light mode", th.dim),
            _ if self.asleep => ("clangd asleep", th.dim),
            (None, true, None) => ("clangd not found", th.error),
            _ => ("clangd stopped", th.error),
        };
        let sel = t.buf.sel.end() - t.buf.sel.start();
        let many = t.buf.more.len() + 1;
        let lang = if t.plain { "Text" } else if t.cpp { "C++17" } else { "C17" };
        let eol = if t.buf.crlf { "CRLF" } else { "LF" };
        let mb = |x: &AtomicU64| x.load(Ordering::Relaxed) / (1 << 20);
        let (a, b) = (mb(&self.mem.0), mb(&self.mem.1));
        let mem = if self.lsp.is_some() { format!("{a} MB + {b} MB") } else { format!("{a} MB") };
        ui.horizontal(|ui| {
            ui.set_height(20.0);
            ui.add_space(4.0);
            let text = match (errors, warns) {
                _ if crit > 0 => format!("{crit} critical{}", if errors + warns > 0 { format!(", {errors} error{}, {warns} warning{}", if errors == 1 { "" } else { "s" }, if warns == 1 { "" } else { "s" }) } else { String::new() }),
                (0, 0) => "No problems".into(),
                _ => format!("{errors} error{}, {warns} warning{}", if errors == 1 { "" } else { "s" }, if warns == 1 { "" } else { "s" }),
            };
            let c = if errors + crit > 0 { th.error } else if warns > 0 { th.warn } else { th.dim };
            if ui.add(egui::Label::new(RichText::new(text).color(c).size(12.5)).selectable(false).sense(egui::Sense::click()))
                .on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Show problems (Ctrl+Shift+M)").clicked() {
                self.toggle_panel(Panel::Problems);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 16.0;
                ui.add_space(4.0);
                let s = |ui: &mut egui::Ui, t: &str| ui.add(egui::Label::new(RichText::new(t).color(th.dim).size(12.5)).selectable(false));
                s(ui, &mem).on_hover_text("Memory: the editor + clangd");
                let r = s(ui, server);
                ui.painter().circle_filled(r.rect.left_center() - egui::vec2(8.0, 0.0), 3.0, sc);
                ui.add_space(2.0);
                s(ui, &format!("{lang}  {eol}"));
                s(ui, &format!("Line {}, column {}{}", l + 1, col + 1, if many > 1 { format!("   {many} cursors, Esc for one") } else if sel > 0 { format!(" ({sel} selected)") } else { String::new() }));
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add_space(16.0);
                    if !self.status.0.is_empty() && self.status.1.elapsed() < Duration::from_secs(8) {
                        ui.add(egui::Label::new(RichText::new(&self.status.0).size(12.5)).truncate());
                    } else if self.update_button(ui) {
                    } else if self.tc.is_none() {
                        ui.add(egui::Label::new(RichText::new("No compiler found. Choose one in Settings").color(th.warn).size(12.5)).truncate());
                    }
                });
            });
        });
    }
    fn bottom(&mut self, ui: &mut egui::Ui) {
        let th = self.theme;
        let mut to: Option<(Option<String>, usize, usize)> = None;
        let mut cmd = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.add_space(4.0);
            let n = self.tabs[self.active].problems().count();
            for (p, name) in [(Panel::Run, "Run".to_string()), (Panel::Shell, "Terminal".into()), (Panel::Problems, if n > 0 { format!("Problems  {n}") } else { "Problems".into() })] {
                let on = self.panel == p;
                let g = ui.painter().layout_no_wrap(name, egui::FontId::proportional(13.0), if on { th.text } else { th.dim });
                let (r, resp) = ui.allocate_exact_size(egui::vec2(g.size().x + 22.0, 28.0), egui::Sense::click());
                if on || resp.hovered() { ui.painter().rect_filled(r, 7.0, if on { th.sel } else { th.line }); }
                let h = g.size().y;
                ui.painter().galley(r.left_center() + egui::vec2(11.0, -h * 0.5), g, th.text);
                if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && !on {
                    if p == Panel::Shell { self.open_shell() } else { self.panel = p }
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui::icon_button(ui, Icon::Close, false, th, "Hide").clicked() { self.panel = Panel::Closed; self.focus_editor = true }
                if self.panel == Panel::Run && self.run.running() && ui::icon_button(ui, Icon::Stop, false, th, "Stop (Shift+F5)").clicked() { cmd = Some(Cmd::Stop) }
                if self.panel == Panel::Shell && ui::icon_button(ui, Icon::Clear, false, th, "Restart the terminal").clicked() { self.shell.clear(); self.open_shell() }
            });
        });
        let size = (self.settings.font_size * 0.92).max(9.0);
        let focus = std::mem::take(&mut self.focus_term) && !self.modal_open();
        match self.panel {
            Panel::Run | Panel::Shell => {
                let run = self.panel == Panel::Run;
                let t = if run { &mut self.run } else { &mut self.shell };
                if run && t.is_blank() {
                    ui.add_space(12.0);
                    ui.horizontal(|ui| { ui.add_space(12.0); ui.label(RichText::new("Press Run or F5. Your program's output appears here, and you can type its input here too.").color(th.dim)) });
                    return;
                }
                let shown = t.show(ui, egui::Id::unique(if run { "run-term" } else { "shell-term" }), th, size, focus);
                if std::mem::take(&mut t.leave) { self.focus_editor = true }
                if std::mem::take(&mut t.paste) { self.paste = true }
                if let Some(line) = shown {
                    // A click on "file.c:3:5: error: ..." goes to that place.
                    if let Some(p) = toolchain::parse_problems(&line).pop() {
                        to = Some((Some(p.file), p.line.max(1) - 1, p.col.saturating_sub(1)));
                    }
                }
            }
            _ => {
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    let t = &self.tabs[self.active];
                    let mut rows: Vec<(u8, Option<String>, usize, usize, &str, &str)> = t.problems().map(|d| { let (l, c) = t.buf.lc(d.start); (if d.critical { 0 } else if d.error { 1 } else { 2 }, None, l, c, d.text.as_str(), d.help.as_str()) }).collect();
                    if self.lsp.is_none() {
                        // Without clangd, the last build is what we know.
                        rows.extend(self.problems.iter().filter(|p| p.error || checks::from_compiler(0, 0, &p.text).is_none()).map(|p| (if p.error { 1 } else { 2 }, Some(p.file.clone()), p.line.max(1) - 1, p.col.saturating_sub(1), p.text.as_str(), "")));
                    }
                    if rows.is_empty() {
                        ui.horizontal(|ui| { ui.add_space(12.0); ui.label(RichText::new("No problems found in this file.").color(th.dim)) });
                    }
                    rows.sort_by_key(|r| (r.0, r.2));
                    for (rank, file, l, c, text, help) in rows {
                        let (r, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 26.0), egui::Sense::click());
                        let p = ui.painter();
                        if rank == 0 || resp.hovered() { p.rect_filled(r.shrink2(egui::vec2(6.0, 1.0)), 6.0, if rank == 0 { th.error.gamma_multiply(if resp.hovered() { 0.26 } else { 0.15 }) } else { th.line }); }
                        ui::icon(p, Icon::Problems, r.left_center() + egui::vec2(20.0, 0.0), 13.0, if rank < 2 { th.error } else { th.warn });
                        let f = egui::FontId::proportional(13.0);
                        p.text(r.left_center() + egui::vec2(36.0, 0.0), egui::Align2::LEFT_CENTER, ui::fit(p, text.lines().next().unwrap_or(""), &f, r.width() - 130.0), f.clone(), th.text);
                        p.text(r.right_center() - egui::vec2(16.0, 0.0), egui::Align2::RIGHT_CENTER, format!("line {}", l + 1), f, th.dim);
                        let tip = if help.is_empty() { text.to_string() } else { format!("{text}\n{help}") };
                        if resp.on_hover_text(tip).clicked() { to = Some((file, l, c)) }
                    }
                });
            }
        }
        if let Some(c) = cmd { self.exec(c) }
        if let Some((file, l, c)) = to {
            if file.is_none_or(|f| self.open(Path::new(&f))) { self.jump(l, c) }
        }
    }
    fn settings_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_settings && !ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        let mut restart = false;
        egui::Window::new("Settings").open(&mut open).collapsible(false).resizable(false).default_width(460.0).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            ui.label(RichText::new("Theme").color(self.theme.accent));
            egui::Grid::new("themes").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
                for (k, t) in theme::THEMES.iter().enumerate() {
                    let on = t.name == self.theme.name;
                    let (r, resp) = ui.allocate_exact_size(egui::vec2(216.0, 34.0), egui::Sense::click());
                    let p = ui.painter();
                    let edge = if on || resp.hovered() { self.theme.accent } else { t.border };
                    p.rect(r, 5.0, t.bg, egui::Stroke::new(if on { 2.0 } else { 1.0 }, edge), egui::StrokeKind::Inside);
                    p.text(r.left_center() + egui::vec2(10.0, 0.0), egui::Align2::LEFT_CENTER, t.name, egui::FontId::proportional(13.0), t.text);
                    for (j, c) in [t.keyword, t.types, t.func, t.string, t.number].into_iter().enumerate() {
                        p.circle_filled(r.right_center() - egui::vec2(12.0 + 13.0 * j as f32, 0.0), 4.0, c);
                    }
                    if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        self.set_theme(t);
                    }
                    if k % 2 == 1 { ui.end_row() }
                }
            });
            ui.add_space(6.0);
            ui.label(RichText::new("Font").color(self.theme.accent));
            ui.horizontal(|ui| {
                let before = self.settings.font.clone();
                egui::ComboBox::from_id_salt("font").width(200.0).selected_text(before.clone()).show_ui(ui, |ui| {
                    for (n, _) in theme::FONTS {
                        ui.selectable_value(&mut self.settings.font, n.to_string(), *n);
                    }
                });
                if self.settings.font != before { theme::apply_font(ctx, &self.settings.font) }
                ui.add(egui::Slider::new(&mut self.settings.font_size, 8.0..=40.0).step_by(1.0).suffix(" pt")).changed().then(|| self.zoomed = Some(Instant::now()));
            });
            ui.label(RichText::new("int main(void) { return 0Oo1lI; } // -> != ==").monospace().size(self.settings.font_size.min(20.0)));
            ui.add_space(6.0);
            ui.label(RichText::new("Compiler").color(self.theme.accent));
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.settings.debug, false, "Fast (-O3)").on_hover_text("Every optimization, tuned for this computer");
                ui.selectable_value(&mut self.settings.debug, true, "Debug").on_hover_text("No optimization, easier to debug");
            });
            ui.checkbox(&mut self.settings.guard, "Stop me before I run a program with a critical mistake").on_hover_text("Such as a file that is never closed, memory that is never freed, or an array used past its end");
            ui.label(match &self.tc { Some(t) => t.gxx.display().to_string(), None => "None found".into() });
            ui.horizontal(|ui| {
                if ui.button("Choose folder").on_hover_text("The folder that holds g++, such as CodeBlocks\\MinGW").clicked() {
                    if let Some(d) = rfd::FileDialog::new().set_title("Folder with g++").pick_folder() {
                        self.settings.compiler_dir = d.display().to_string();
                        restart = true;
                    }
                }
                if !self.settings.compiler_dir.is_empty() && ui.button("Find automatically").clicked() {
                    self.settings.compiler_dir.clear();
                    restart = true;
                }
            });
            ui.add_space(6.0);
            ui.label(RichText::new("Smart completion").color(self.theme.accent));
            restart |= ui.checkbox(&mut self.settings.clangd, "Use clangd (off = light mode, least memory)").changed();
            if self.settings.clangd && ui.button("Restart clangd").clicked() { restart = true }
            ui.add_space(6.0);
            ui.label(RichText::new("Updates").color(self.theme.accent));
            ui.checkbox(&mut self.settings.updates, "Tell me when there is a new Kasi").on_hover_text("Kasi asks GitHub once after it starts. Nothing about you or your code is sent");
            ui.horizontal(|ui| {
                if ui.button("Check now").clicked() { self.look(true) }
                ui.label(RichText::new(match &self.update {
                    Update::Looking(..) => "Looking...".into(),
                    Update::Found(r) => format!("Kasi {} is here", update::short(r.version)),
                    _ => format!("This is Kasi {}", update::NOW),
                }).color(self.theme.dim));
            });
        });
        self.show_settings = open;
        if !open { self.focus_editor = true }
        if restart {
            self.tc = toolchain::find(Some(&self.settings.compiler_dir));
            self.clangd = toolchain::find_clangd();
            self.crashes = 0;
            self.start_clangd();
        }
    }
    fn modals(&mut self, ctx: &egui::Context) {
        if let Some(s) = &mut self.goto {
            let mut done = false;
            let mut line = None;
            let n = self.tabs[self.active].buf.lines();
            egui::Window::new("Go to line").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_TOP, [0.0, 90.0]).show(ctx, |ui| {
                let r = ui.add(egui::TextEdit::singleline(s).hint_text(format!("1 to {n}")).desired_width(180.0));
                if r.lost_focus() {
                    done = true;
                    if ui.input(|i| i.key_pressed(Key::Enter)) { line = s.trim().parse::<usize>().ok() }
                } else {
                    r.request_focus();
                }
            });
            if done {
                self.goto = None;
                self.focus_editor = true;
            }
            if let Some(l) = line { self.jump(l.clamp(1, n) - 1, 0) }
        }
        let Some(m) = self.modal.clone() else { return };
        let mut done = false;
        let mut recheck = false;
        let mut start = None;
        let r = egui::Modal::new(egui::Id::unique("modal")).frame(card(self.theme).fill(self.theme.panel).shadow(shadow()).inner_margin(egui::Margin::same(18))).show(ctx, |ui| {
            ui.set_max_width(440.0);
            match &m {
                Modal::Message(t) => {
                    ui.label(t);
                    ui.add_space(8.0);
                    done = ui.button("OK").clicked() || ui.input(|i| i.key_pressed(Key::Enter));
                }
                Modal::Critical(id, list, exe) => {
                    let th = self.theme;
                    ui.set_width(540.0);
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(egui::vec2(30.0, 30.0), egui::Sense::hover());
                        ui.painter().circle_filled(r.center(), 15.0, th.error);
                        ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, "!", egui::FontId::proportional(20.0), th.panel);
                        ui.add_space(4.0);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.label(RichText::new(if list.len() == 1 { "Stop: 1 critical mistake".into() } else { format!("Stop: {} critical mistakes", list.len()) }).size(18.0).color(th.error));
                            ui.label(RichText::new("It compiles, but it can crash, lose data or waste memory. It has not run yet.").color(th.dim));
                        });
                    });
                    ui.add_space(8.0);
                    let mut go = None;
                    egui::ScrollArea::vertical().max_height(330.0).auto_shrink([false, true]).show(ui, |ui| {
                        for (c, code) in list.iter() {
                            let f = egui::Frame::new().fill(th.error.gamma_multiply(0.10)).stroke(egui::Stroke::new(1.0, th.error.gamma_multiply(0.45))).corner_radius(8.0).inner_margin(egui::Margin::same(10)).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.spacing_mut().item_spacing.y = 5.0;
                                ui.label(RichText::new(&c.title).size(15.0).color(th.text));
                                let g = egui::FontId::monospace(13.0);
                                let line = ui::fit(ui.painter(), &format!("{:>3}  {code}", c.line + 1), &g, ui.available_width());
                                ui.label(RichText::new(line).font(g).color(th.accent));
                                ui.label(RichText::new(&c.help).color(th.dim));
                            });
                            if f.response.interact(egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() { go = Some(c) }
                        }
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        let fix = egui::Button::new(RichText::new("Fix it now").color(th.panel)).fill(th.accent);
                        if ui.add(fix).on_hover_text("Enter").clicked() || ui.input(|i| i.key_pressed(Key::Enter)) { go = Some(&list[0].0) }
                        if ui.button("Run anyway").clicked() { done = true; start = Some(exe.clone()) }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(RichText::new("Sure a line is right? Add // kasi: ok to it.").color(th.dim).size(12.0)));
                    });
                    if let Some(c) = go {
                        done = true;
                        self.panel = Panel::Problems;
                        if let Some(i) = self.tab_by(*id) {
                            if i != self.active { self.switch(i) }
                            self.jump(c.line, c.cols.0);
                        }
                    }
                }
                Modal::CloseTab(id) => {
                    let Some(i) = self.tab_by(*id) else { done = true; return };
                    ui.label(format!("Save changes to {}?", self.tabs[i].name()));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Save").clicked() {
                            done = true;
                            self.modal = None;
                            if self.save(i, false) { self.drop_tab(i) }
                        }
                        if ui.button("Don't save").clicked() { done = true; self.drop_tab(i) }
                        if ui.button("Cancel").clicked() { done = true }
                    });
                }
                Modal::Quit => {
                    let names: Vec<String> = self.tabs.iter().filter(|t| t.buf.dirty()).map(|t| t.name()).collect();
                    ui.label(format!("Save changes before closing? Unsaved: {}", names.join(", ")));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Save all").clicked() {
                            done = true;
                            self.modal = None;
                            if (0..self.tabs.len()).all(|i| !self.tabs[i].buf.dirty() || self.save(i, false)) { self.quit(ctx) }
                        }
                        if ui.button("Don't save").clicked() { done = true; self.quit(ctx) }
                        if ui.button("Cancel").clicked() { done = true }
                    });
                }
                Modal::Delete(p) => {
                    let unsaved = self.tabs.iter().any(|t| t.buf.dirty() && t.path.as_ref().is_some_and(|q| lsp::same_path(&q.to_string_lossy(), &p.to_string_lossy())));
                    ui.label(format!("Move {} to the Recycle Bin?", p.file_name().unwrap_or_default().to_string_lossy()));
                    if unsaved { ui.label(RichText::new("It is open with unsaved changes, and those will be lost.").color(self.theme.error)); }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Delete").clicked() { done = true; self.delete(p.clone()) }
                        if ui.button("Cancel").clicked() { done = true }
                    });
                }
                Modal::Changed(id) => {
                    let Some(i) = self.tab_by(*id) else { done = true; return };
                    ui.label(format!("{} was changed by another program, and you have unsaved changes here.", self.tabs[i].name()));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Keep mine").on_hover_text("Save again to replace the other version").clicked() { done = true; recheck = true }
                        if ui.button("Load the other version").clicked() {
                            done = true;
                            recheck = true;
                            if let Some(Ok((t, l))) = self.tabs[i].path.as_deref().map(store::read_text) { self.reload(i, &t, l) }
                        }
                    });
                }
            }
        });
        if r.should_close() { done = true }
        if done {
            // The answer may have put up another question, such as "changed on disk"; leave that one.
            let new = match (&self.modal, &m) {
                (Some(Modal::Message(a)), Modal::Message(b)) => a != b,
                (Some(a), b) => std::mem::discriminant(a) != std::mem::discriminant(b),
                _ => false,
            };
            if !new {
                self.modal = None;
            }
            if recheck { self.check_disk() }
            self.focus_editor = true;
            if let Some(exe) = start { self.panel = Panel::Run; self.start_program(&exe) }
        }
    }
    pub fn covered(&self) -> bool {
        self.modal_open() || self.show_settings
    }
    pub fn modal_open(&self) -> bool {
        self.modal.is_some() || self.goto.is_some() || self.palette.is_some() || self.making.is_some() || self.rename.is_some() || self.new_name.is_some()
    }
    // ---- updates ----
    /// Right after starting: say how the last update went, then plan the look for the next.
    fn after_update(&mut self) {
        let was = std::mem::replace(&mut self.settings.version, update::NOW.into());
        let now = update::version(update::NOW);
        let wanted = update::version(&std::mem::take(&mut self.settings.updating));
        if wanted.is_some() && wanted > now {
            self.say("The update did not finish, so nothing has changed. You can try it again");
        } else if update::version(&was).is_some_and(|w| Some(w) < now) {
            self.say(format!("Welcome to Kasi {}! Everything is where you left it", now.map(update::short).unwrap_or_default()));
        }
        if update::version(&was) != now {
            let dir = self.dir.clone();
            std::thread::spawn(move || update::tidy(&dir));
        }
        if self.settings.updates && update::installed() {
            // Opening files and starting clangd come first.
            self.look_at = Some((Instant::now() + Duration::from_secs(4), 0));
            self.ctx.request_repaint_after(Duration::from_millis(4050));
        }
    }
    /// Ask GitHub for the newest version. `asked`: the user wants an answer either way.
    fn look(&mut self, asked: bool) {
        match self.update {
            Update::None | Update::Trouble(..) => {}
            Update::Looking(..) => return,
            _ => return self.update_card = true,
        }
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(update::check(update::version(update::NOW).unwrap_or_default()));
            ctx.request_repaint();
        });
        self.update = Update::Looking(rx, asked);
        if asked { self.say("Looking for a new version") }
    }
    fn poll_update(&mut self) {
        if let Some((at, _)) = self.look_at {
            let left = at.saturating_duration_since(Instant::now());
            if !left.is_zero() {
                self.ctx.request_repaint_after(left + Duration::from_millis(20));
            } else if self.settings.updates && matches!(self.update, Update::None) {
                self.look(false);
            }
        }
        match &self.update {
            Update::Looking(rx, asked) => {
                let asked = *asked;
                let r = match rx.try_recv() {
                    Ok(r) => r,
                    Err(std::sync::mpsc::TryRecvError::Empty) => return,
                    Err(_) => Err(Trouble::Offline),
                };
                let tries = self.look_at.take().map(|l| l.1);
                self.update = Update::None;
                match r {
                    Ok(Some(r)) => {
                        let v = update::short(r.version);
                        // The card comes up by itself once for each version. After that the button is enough.
                        if asked || self.settings.announced != v { self.update_card = true }
                        self.settings.announced = v;
                        self.update = Update::Found(r);
                    }
                    Ok(None) => {
                        if asked { self.say(format!("You have the newest Kasi, {}", update::NOW)) }
                        let dir = self.dir.clone();
                        std::thread::spawn(move || update::tidy(&dir));
                    }
                    Err(_) => {
                        if asked { self.say("Kasi could not reach GitHub. Is the internet on?") }
                        // Not connected yet: look again after 1, 5 and then every 15 minutes, until it works once.
                        if let Some(n) = tries {
                            let wait = [60, 300, 900][(n as usize).min(2)];
                            self.look_at = Some((Instant::now() + Duration::from_secs(wait), n + 1));
                        }
                    }
                }
            }
            Update::Getting(f, r) => {
                let (r, got) = match f.rx.try_recv() {
                    Ok(x) => (r.clone(), x),
                    Err(std::sync::mpsc::TryRecvError::Empty) => return,
                    Err(_) => (r.clone(), Err(Trouble::Offline)),
                };
                match got {
                    Ok(p) => {
                        self.update = Update::Ready(p, r);
                        // Nothing was going on, so carry straight on. Otherwise the user picks the moment.
                        if !self.touched && !self.busy() { self.restart_into() } else { self.update_card = true }
                    }
                    Err(t) => { self.update = Update::Trouble(t, r); self.update_card = true }
                }
            }
            _ => {}
        }
    }
    /// Closing now would get in the way of something.
    fn busy(&self) -> bool {
        self.run.running() || self.building.is_some() || self.deleting.is_some() || self.modal_open()
    }
    fn start_update(&mut self, r: Release) {
        self.focus_editor = true;
        if !update::installed() {
            self.update = Update::Found(r);
            self.update_card = false;
            return update::browse(update::page());
        }
        let ctx = self.ctx.clone();
        self.touched = false;
        self.update_card = true;
        self.update = Update::Getting(update::fetch(&self.dir, &r, move || ctx.request_repaint()), r);
    }
    /// Hand over to the installer, which waits for this window to close.
    fn restart_into(&mut self) {
        let Update::Ready(p, r) = &self.update else { return };
        let (p, r) = (p.clone(), r.clone());
        if update::others() {
            self.update = Update::Trouble(Trouble::Twice, r);
            return self.update_card = true;
        }
        if let Err(t) = update::install(&p, &r) {
            self.update = Update::Trouble(t, r);
            self.update_card = true;
            return;
        }
        self.settings.updating = update::short(r.version);
        self.settings.left = std::process::id();
        self.update = Update::Going;
        let ctx = self.ctx.clone();
        self.quit(&ctx);
    }
    /// The small button in the bottom bar, for when the card was put away.
    fn update_button(&mut self, ui: &mut egui::Ui) -> bool {
        let th = self.theme;
        let text = match &self.update {
            _ if self.update_card => return false,
            Update::Found(r) => format!("Kasi {} is here", update::short(r.version)),
            Update::Getting(f, _) => format!("Getting the new Kasi, {}%", f.done.load(Ordering::Relaxed) / 10),
            Update::Ready(..) => "The new Kasi is ready".into(),
            _ => return false,
        };
        let g = ui.painter().layout_no_wrap(text, egui::FontId::proportional(12.5), th.bg);
        let (r, resp) = ui.allocate_exact_size(egui::vec2(g.size().x + 34.0, 20.0), egui::Sense::click());
        ui.painter().rect_filled(r, 10.0, if resp.hovered() { th.accent.gamma_multiply(0.85) } else { th.accent });
        ui::icon(ui.painter(), Icon::Update, r.left_center() + egui::vec2(14.0, 0.0), 10.0, th.bg);
        ui.painter().galley(egui::pos2(r.left() + 24.0, r.center().y - g.size().y * 0.5), g, th.bg);
        if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() { self.update_card = true; self.focus_editor = true }
        true
    }
    /// A card in the corner. The editor stays usable beside it.
    fn update_window(&mut self, ctx: &egui::Context) {
        if !self.update_card || self.covered() {
            return;
        }
        let th = self.theme;
        #[derive(PartialEq)]
        enum Do { Start, Restart, Hide, Page }
        let mut todo = None;
        let main = |ui: &mut egui::Ui, t: &str| ui.add(egui::Button::new(RichText::new(t).size(14.0).color(th.bg)).fill(th.accent).corner_radius(8.0).min_size(egui::vec2(0.0, 32.0))).on_hover_cursor(egui::CursorIcon::PointingHand).clicked();
        let quiet = |ui: &mut egui::Ui, t: &str| ui.add(egui::Button::new(RichText::new(t).size(14.0).color(th.dim)).fill(egui::Color32::TRANSPARENT).corner_radius(8.0).min_size(egui::vec2(0.0, 32.0))).on_hover_cursor(egui::CursorIcon::PointingHand).clicked();
        egui::Area::new(egui::Id::unique("update")).order(egui::Order::Foreground).anchor(egui::Align2::RIGHT_BOTTOM, [-22.0, -44.0]).show(ctx, |ui| {
            card(th).fill(th.panel).stroke(egui::Stroke::new(1.0, th.accent)).shadow(shadow()).inner_margin(egui::Margin::same(18)).show(ui, |ui| {
                ui.set_width(320.0);
                ui.spacing_mut().button_padding.x = 14.0;
                let head = |ui: &mut egui::Ui, t: String| { ui.label(RichText::new(t).size(18.0).color(th.text)); ui.add_space(4.0) };
                let say = |ui: &mut egui::Ui, t: &str| { ui.label(RichText::new(t).size(13.5).color(th.dim)); ui.add_space(10.0) };
                match &self.update {
                    Update::Found(r) => {
                        head(ui, format!("Kasi {} is here!", update::short(r.version)));
                        if r.news.is_empty() {
                            say(ui, "It is better than the one you have.");
                        } else {
                            for n in &r.news {
                                ui.horizontal(|ui| {
                                    let (dot, _) = ui.allocate_exact_size(egui::vec2(8.0, 16.0), egui::Sense::hover());
                                    ui.painter().circle_filled(dot.center(), 3.0, th.accent);
                                    ui.add(egui::Label::new(RichText::new(n).size(13.5).color(th.text)).wrap());
                                });
                            }
                            ui.add_space(6.0);
                        }
                        say(ui, "One click and it's yours. Your files, tabs and settings will be right where you left them.");
                        ui.horizontal(|ui| {
                            if main(ui, "Update now") { todo = Some(Do::Start) }
                            if quiet(ui, "Later") { todo = Some(Do::Hide) }
                        });
                    }
                    Update::Getting(f, r) => {
                        head(ui, format!("Getting Kasi {} for you", update::short(r.version)));
                        say(ui, "Keep coding if you like.");
                        let part = f.done.load(Ordering::Relaxed) as f32 / 1000.0;
                        let (b, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 6.0), egui::Sense::hover());
                        ui.painter().rect_filled(b, 3.0, th.line);
                        ui.painter().rect_filled(egui::Rect::from_min_size(b.min, egui::vec2(b.width() * part.max(0.02), b.height())), 3.0, th.accent);
                        ui.add_space(10.0);
                        if quiet(ui, "Hide") { todo = Some(Do::Hide) }
                    }
                    Update::Ready(_, r) => {
                        head(ui, format!("Kasi {} is ready", update::short(r.version)));
                        say(ui, if self.run.running() || self.shell.running() { "Kasi restarts and brings back your files, also the unsaved ones. A program or terminal that is running here will stop." } else { "Kasi restarts and brings back your files, also the unsaved ones." });
                        ui.horizontal(|ui| {
                            if main(ui, "Restart now") { todo = Some(Do::Restart) }
                            if quiet(ui, "When I'm done") { todo = Some(Do::Hide) }
                        });
                    }
                    Update::Trouble(t, _) => {
                        head(ui, "The update has to wait".into());
                        say(ui, t.words());
                        ui.horizontal(|ui| {
                            if *t == Trouble::Blocked { if main(ui, "Open Kasi's page") { todo = Some(Do::Page) } } else if main(ui, "Try again") { todo = Some(Do::Start) }
                            if quiet(ui, "Later") { todo = Some(Do::Hide) }
                        });
                    }
                    _ => {}
                }
            });
        });
        if todo.is_some() { self.focus_editor = true }
        match todo {
            Some(Do::Start) => match std::mem::replace(&mut self.update, Update::None) {
                Update::Found(r) | Update::Trouble(_, r) => self.start_update(r),
                u => self.update = u,
            },
            Some(Do::Restart) => self.restart_into(),
            Some(Do::Hide | Do::Page) => {
                self.update_card = false;
                if todo == Some(Do::Page) { update::browse(update::page()) }
                if let Update::Trouble(_, r) = &self.update { self.update = Update::Found(r.clone()) }
            }
            None => {}
        }
        if matches!(self.update, Update::None | Update::Looking(..) | Update::Going) { self.update_card = false }
    }
    fn quit(&mut self, ctx: &egui::Context) {
        self.quitting = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
    fn keep_settings(&mut self) {
        if self.stored_at.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.stored_at = Instant::now();
        self.remember_view();
        if self.settings != self.stored {
            self.stored = self.settings.clone();
            self.job(Job::Settings(Box::new(self.stored.clone())));
        }
    }
    fn backups(&mut self) {
        let pid = std::process::id();
        for i in 0..self.tabs.len() {
            let t = &self.tabs[i];
            if t.backed_up == t.buf.version || t.changed_at.elapsed() < Duration::from_millis(1500) {
                continue;
            }
            let (v, id) = (t.buf.version, t.id);
            if t.buf.dirty() {
                self.job(Job::Save(Backup { pid, id, path: t.path.clone(), cpp: t.cpp, text: t.buf.disk_text() }));
            } else {
                self.job(Job::Remove(pid, id));
            }
            self.tabs[i].backed_up = v;
        }
    }
}

/// Five minutes; shorter only for tests.
fn sleep_after() -> Duration {
    Duration::from_secs(std::env::var("KASI_SLEEP").ok().and_then(|v| v.parse().ok()).unwrap_or(300))
}
fn sys_alive(sys: &mut sysinfo::System, p: sysinfo::Pid) -> bool {
    sys.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[p]), true);
    // The number may have been reused by an unrelated program.
    sys.process(p).is_some_and(|p| p.name().to_string_lossy().to_lowercase().contains("kasi"))
}

pub fn card(th: &Theme) -> egui::Frame {
    egui::Frame::new().fill(th.bg).corner_radius(10.0).stroke(egui::Stroke::new(1.0, th.border))
}
pub fn shadow() -> egui::Shadow {
    egui::Shadow { offset: [0, 6], blur: 18, spread: 0, color: egui::Color32::from_black_alpha(70) }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Cmd {
    New, ScratchC, ScratchCpp, Open, OpenFolder, Save, SaveAs, Close, Run, Stop, Build, Mode, Format, Rename, Fold, Unfold, FoldAll, FoldNotes, UnfoldAll, CaretUp, CaretDown, NextSame, AllSame, Definition, Back, Find, Replace, Line,
    Terminal, Problems, Sidebar, Settings, Palette, Bigger, Smaller, NextTheme, Comment, Update, News, Beside, BesideFile, Single,
}
const COMMANDS: &[(&str, &str, Cmd)] = &[
    ("Run", "F5", Cmd::Run),
    ("Stop", "Shift+F5", Cmd::Stop),
    ("Build only", "Ctrl+F9", Cmd::Build),
    ("Switch between Fast (-O3) and Debug", "", Cmd::Mode),
    ("Open terminal", "Ctrl+`", Cmd::Terminal),
    ("Show problems", "Ctrl+Shift+M", Cmd::Problems),
    ("Format code", "Ctrl+Shift+I", Cmd::Format),
    ("Rename a variable or function", "F2", Cmd::Rename),
    ("Go to definition", "F12", Cmd::Definition),
    ("Collapse or expand block", "Ctrl+Shift+[", Cmd::Fold),
    ("Expand block", "Ctrl+Shift+]", Cmd::Unfold),
    ("Collapse all functions", "", Cmd::FoldAll),
    ("Collapse all comments", "", Cmd::FoldNotes),
    ("Expand everything", "", Cmd::UnfoldAll),
    ("Add a cursor above", "Ctrl+Alt+Up", Cmd::CaretUp),
    ("Add a cursor below", "Ctrl+Alt+Down", Cmd::CaretDown),
    ("Select next same word", "Alt+J", Cmd::NextSame),
    ("Select all same words", "Ctrl+Shift+L", Cmd::AllSame),
    ("Go back", "Alt+Left", Cmd::Back),
    ("Go to line", "Ctrl+G", Cmd::Line),
    ("Find", "Ctrl+F", Cmd::Find),
    ("Replace", "Ctrl+H", Cmd::Replace),
    ("Comment or uncomment", "Ctrl+/", Cmd::Comment),
    ("Open a file beside this one", "Ctrl+\\", Cmd::Beside),
    ("Show only this file", "Ctrl+Shift+\\", Cmd::Single),
    ("New file", "Ctrl+N", Cmd::New),
    ("Quick C file without a name", "", Cmd::ScratchC),
    ("Quick C++ file without a name", "", Cmd::ScratchCpp),
    ("Open file", "Ctrl+O", Cmd::Open),
    ("Open folder", "Ctrl+Shift+O", Cmd::OpenFolder),
    ("Save", "Ctrl+S", Cmd::Save),
    ("Save as", "Ctrl+Shift+S", Cmd::SaveAs),
    ("Close file", "Ctrl+W", Cmd::Close),
    ("Next theme", "", Cmd::NextTheme),
    ("Settings", "Ctrl+,", Cmd::Settings),
    ("Show or hide files", "Ctrl+B", Cmd::Sidebar),
    ("Bigger text", "Ctrl++", Cmd::Bigger),
    ("Smaller text", "Ctrl+-", Cmd::Smaller),
    ("Check for updates", "", Cmd::Update),
    ("What's new in Kasi", "", Cmd::News),
];

impl App {
    /// One frame of the whole interface.
    pub fn frame(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.poll();
        self.poll_build();
        self.poll_delete();
        self.poll_update();
        self.arrange();
        for k in 0..self.tabs.len() {
            if self.panes.contains(&self.tabs[k].id) { self.tabs[k].check() }
        }
        self.backups();
        self.keep_settings();
        if self.zoomed.is_some_and(|t| t.elapsed() > Duration::from_millis(700)) {
            self.zoomed = None;
            theme::apply_font(&ctx, &self.settings.font);
        }
        let (focused, dropped, closing) = ctx.input(|i| (i.focused, i.raw.dropped_files.clone(), i.viewport().close_requested()));
        if focused && !self.was_focused {
            self.check_disk();
            self.tree.refresh();
        }
        self.was_focused = focused;
        // Nobody is typing: give clangd's memory back until the window is used again.
        if focused {
            self.away_since = None;
            if std::mem::take(&mut self.asleep) {
                self.start_clangd();
            }
        } else if self.lsp.is_some() {
            let since = *self.away_since.get_or_insert_with(Instant::now);
            if since.elapsed() >= sleep_after() {
                self.start_none();
                self.asleep = true;
            } else {
                ctx.request_repaint_after(sleep_after() - since.elapsed() + Duration::from_millis(50));
            }
        }
        for f in dropped {
            let p = f.path().to_path_buf();
            if p.is_dir() {
                self.set_folder(p);
            } else if p.is_absolute() {
                self.open(&p);
            }
        }
        if closing && !self.quitting && self.tabs.iter().any(|t| t.buf.dirty() && !(t.path.is_none() && t.buf.is_empty())) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.modal = Some(Modal::Quit);
        }
        if let Update::Getting(..) = self.update {
            // Presses on the card itself do not count.
            let card = self.update_card.then(|| egui::AreaState::load(&ctx, egui::Id::unique("update")).map(|a| a.rect())).flatten();
            self.touched |= ctx.input(|i| i.events.iter().any(|e| match e {
                egui::Event::Text(_) | egui::Event::Paste(_) | egui::Event::Key { pressed: true, .. } => true,
                egui::Event::PointerButton { pressed: true, pos, .. } => card.is_none_or(|c| !c.contains(*pos)),
                _ => false,
            }));
        }
        self.shortcuts(&ctx);

        let th = self.theme;
        let bare = |l, r, t, b| egui::Frame::new().fill(th.panel).inner_margin(egui::Margin { left: l, right: r, top: t, bottom: b });
        egui::Panel::top("top").show_separator_line(false).frame(bare(10, 10, 8, 8)).show(ui, |ui| self.top_bar(ui));
        egui::Panel::bottom("status").show_separator_line(false).frame(bare(12, 12, 4, 6)).show(ui, |ui| self.status_bar(ui));
        if self.settings.sidebar {
            egui::Panel::left("side").resizable(true).default_size(224.0).size_range(150.0..=460.0).show_separator_line(false).frame(bare(10, 4, 0, 0)).show(ui, |ui| {
                card(th).inner_margin(egui::Margin::same(6)).show(ui, |ui| {
                    ui.set_min_size(ui.available_size());
                    self.side_bar(ui)
                });
            });
        }
        if self.panel != Panel::Closed {
            egui::Panel::bottom("panel").resizable(true).default_size(230.0).size_range(110.0..=ui.available_height().max(260.0) - 120.0).show_separator_line(false).frame(bare(4, 10, 6, 0)).show(ui, |ui| {
                card(th).inner_margin(egui::Margin::same(6)).show(ui, |ui| {
                    ui.set_min_size(ui.available_size());
                    self.bottom(ui)
                });
            });
        }
        if self.find.open {
            egui::Panel::top("find").show_separator_line(false).frame(bare(10, 10, 0, 6)).show(ui, |ui| self.find_bar(ui));
        }
        egui::CentralPanel::no_frame().frame(bare(4, 10, 0, 0)).show(ui, |ui| self.editor(ui));
        self.dragging(&ctx);
        self.ask();
        if self.show_settings {
            self.settings_window(&ctx);
        }
        self.update_window(&ctx);
        self.modals(&ctx);
        self.palette_window(&ctx);
        self.making_window(&ctx);
        self.rename_window(&ctx);
        self.new_name_window(&ctx);

        let t = &self.tabs[self.active];
        let title = format!("{}{} - Kasi", if t.buf.dirty() { "• " } else { "" }, t.name());
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }
    /// Save what must survive and stop everything we started.
    pub fn exit(&mut self) {
        if let Update::Getting(f, _) = std::mem::replace(&mut self.update, Update::None) {
            f.end();
        } else if self.settings.left == std::process::id() {
            self.update = Update::Going;
        }
        self.remember_view();
        let pid = std::process::id();
        for t in &self.tabs {
            // For an update, unsaved text is kept aside and put back by the new version.
            // Otherwise everything was saved or knowingly discarded.
            if matches!(self.update, Update::Going) && t.buf.dirty() && !(t.path.is_none() && t.buf.is_empty()) {
                self.job(Job::Save(Backup { pid, id: t.id, path: t.path.clone(), cpp: t.cpp, text: t.buf.disk_text() }));
            } else {
                self.job(Job::Remove(pid, t.id));
            }
        }
        self.job(Job::Settings(Box::new(self.settings.clone())));
        self.jobs = None;
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
        self.lsp = None;
        self.run.stop();
        self.shell.stop();
    }
}
