//! Reading and writing files, settings, and backups of unsaved work.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub fn config_dir() -> PathBuf {
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
    };
    let d = base.unwrap_or_else(std::env::temp_dir).join("Kasi");
    let _ = std::fs::create_dir_all(d.join("backup"));
    d
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub font_size: f32,
    pub theme: String,
    pub font: String,
    pub clangd: bool,
    pub compiler_dir: String,
    pub open: Vec<PathBuf>,
    pub active: usize,
    /// Files shown side by side when Kasi closed, and how wide each was.
    pub panes: Vec<PathBuf>,
    pub shares: Vec<f32>,
    pub debug: bool,
    /// Stop before running a program with a critical mistake.
    pub guard: bool,
    /// Last choice in the New file box: 0 C, 1 C++, 2 text.
    pub kind: usize,
    pub sidebar: bool,
    pub folder: Option<PathBuf>,
    pub files: Vec<PathBuf>,
    /// Window size when not maximized, and whether it was maximized.
    pub size: [f32; 2],
    pub maximized: bool,
    /// Look for a newer Kasi once after starting.
    pub updates: bool,
    /// The version that ran last, and the one an update was started for.
    pub version: String,
    pub updating: String,
    /// The Kasi that closed itself for that update; its unsaved text is taken over at once.
    pub left: u32,
    /// The version already announced with a card; after that only the button at the bottom stays.
    pub announced: String,
}
impl Default for Settings {
    fn default() -> Self {
        Settings { font_size: 15.0, theme: "Kasi Dark".into(), font: "JetBrains Mono".into(), clangd: true, compiler_dir: String::new(), open: vec![], active: 0, panes: vec![], shares: vec![], debug: false, guard: true, kind: 0, sidebar: true, folder: None, files: vec![], size: [1180.0, 760.0], maximized: false, updates: true, version: String::new(), updating: String::new(), left: 0, announced: String::new() }
    }
}
impl Settings {
    pub fn load(dir: &Path) -> Settings {
        let mut s: Settings = std::fs::read(dir.join("settings.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        s.font_size = if s.font_size.is_finite() { s.font_size.clamp(8.0, 40.0) } else { 15.0 };
        s.size = [(s.size[0], 520.0, 7680.0), (s.size[1], 320.0, 4320.0)].map(|(v, a, b)| if v.is_finite() { v.clamp(a, b) } else { 900.0 });
        s
    }
    pub fn save(&self, dir: &Path) {
        if let Ok(t) = serde_json::to_string_pretty(self) {
            let _ = write_atomic(&dir.join("settings.json"), t.as_bytes());
        }
    }
}

/// Move a file to the Recycle Bin. Slow at times, so call it from a thread.
pub fn recycle(path: &Path) -> Result<(), String> {
    // A folder can hold files that Kasi does not show, so never one of those.
    if std::fs::symlink_metadata(path).map_err(|e| e.to_string())?.is_dir() {
        return Err("it is a folder".into());
    }
    trash::delete(path).map_err(|e| e.to_string())?;
    // The user can say no when Windows asks about a file too big for the bin.
    if path.symlink_metadata().is_ok() { Err("it is still there".into()) } else { Ok(()) }
}
/// Write to a temporary file first, then swap it in, so a crash mid-save cannot destroy the original.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    // Follow links, so saving through one does not replace it.
    let target = if path.is_symlink() { std::fs::canonicalize(path)? } else { path.to_path_buf() };
    let name = target.file_name().ok_or_else(|| std::io::Error::other("not a file name"))?.to_string_lossy().to_string();
    let tmp = target.with_file_name(format!(".{name}.kasi-tmp"));
    let r = (|| {
        use std::io::Write;
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        if let Ok(m) = std::fs::metadata(&target) {
            if m.permissions().readonly() {
                return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "the file is read-only"));
            }
            #[cfg(not(windows))]
            std::fs::set_permissions(&tmp, m.permissions())?;
        }
        std::fs::rename(&tmp, &target)
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

/// What is wrong with a file name, in words, or None if it is fine on Windows and elsewhere.
pub fn name_problem(name: &str) -> Option<&'static str> {
    let stem = name.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.as_bytes()[3].is_ascii_digit());
    if name.trim().is_empty() || name.starts_with('.') {
        Some("Type a name first")
    } else if name.chars().any(|c| c.is_control() || "<>:\"/\\|?*".contains(c)) {
        Some("A name cannot contain < > : \" / \\ | ? *")
    } else if name.split('.').rev().nth(1).is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "h" | "hpp" | "cc" | "cxx" | "py" | "js" | "java" | "rs" | "md" | "json" | "exe")) {
        Some(ONLY)
    } else if reserved {
        Some("Windows keeps that name for itself")
    } else if name.len() > 200 {
        Some("That name is too long")
    } else {
        None
    }
}
/// The file name for what was typed: "sum" as C becomes sum.c, and "sum.txt" stays as it is.
pub fn with_ext(typed: &str, ext: &str) -> String {
    let t = typed.trim().trim_end_matches('.');
    match t.rsplit_once('.') {
        Some((_, e)) if KINDS.contains(&e.to_ascii_lowercase().as_str()) => t.to_string(),
        _ => format!("{t}.{ext}"),
    }
}
/// Everything Kasi shows and opens: C, C++ and plain text. Nothing else appears in it.
pub const KINDS: [&str; 3] = ["c", "cpp", "txt"];
pub const ONLY: &str = "Kasi works with .c, .cpp and .txt files";
fn ext(p: &Path) -> String {
    p.extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase()
}
pub fn allowed(p: &Path) -> bool {
    KINDS.contains(&ext(p).as_str())
}
pub fn is_text(p: &Path) -> bool {
    ext(p) == "txt"
}
/// Whether a folder holds anything Kasi can show, at any depth. Gives up, and says yes, after a lot of looking.
pub fn worth_showing(dir: &Path, budget: &mut usize) -> bool {
    let mut inner = vec![];
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if *budget == 0 {
            return true;
        }
        *budget -= 1;
        // Links are not followed: they may lead in circles.
        let Ok(t) = e.file_type() else { continue };
        if t.is_dir() {
            if !e.file_name().to_string_lossy().starts_with('.') {
                inner.push(e.path());
            }
        } else if allowed(&e.path()) {
            return true;
        }
    }
    inner.iter().any(|d| worth_showing(d, budget))
}

/// Text plus whether it had to be read as Latin-1 (not valid UTF-8).
pub fn read_text(path: &Path) -> Result<(String, bool), String> {
    let m = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if m.is_dir() {
        return Err("that is a folder".into());
    }
    if m.len() > 64 * 1024 * 1024 {
        return Err("the file is larger than 64 MB".into());
    }
    let b = std::fs::read(path).map_err(|e| e.to_string())?;
    if b.iter().take(8000).any(|x| *x == 0) {
        return Err("it is not a text file".into());
    }
    match String::from_utf8(b) {
        Ok(s) => Ok((s, false)),
        Err(e) => Ok((e.into_bytes().iter().map(|&b| b as char).collect(), true)),
    }
}
/// Bytes to write back; Latin-1 files stay Latin-1 unless a character no longer fits.
pub fn encode(text: &str, latin1: bool) -> Vec<u8> {
    if latin1 && text.chars().all(|c| (c as u32) < 256) {
        text.chars().map(|c| c as u8).collect()
    } else {
        text.as_bytes().to_vec()
    }
}

/// Unsaved work kept aside in case the program or computer dies.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Backup {
    pub pid: u32,
    pub id: u64,
    pub path: Option<PathBuf>,
    pub cpp: bool,
    pub text: String,
}
impl Backup {
    fn file(dir: &Path, pid: u32, id: u64) -> PathBuf {
        dir.join("backup").join(format!("{pid}-{id}.json"))
    }
    pub fn save(&self, dir: &Path) {
        if let Ok(t) = serde_json::to_vec(self) {
            let _ = write_atomic(&Self::file(dir, self.pid, self.id), &t);
        }
    }
    pub fn remove(dir: &Path, pid: u32, id: u64) {
        let _ = std::fs::remove_file(Self::file(dir, pid, id));
    }
    /// Take back what a dead session left behind.
    pub fn recover(dir: &Path, mut alive: impl FnMut(u32) -> bool) -> Vec<Backup> {
        let mut v = vec![];
        for e in std::fs::read_dir(dir.join("backup")).into_iter().flatten().flatten() {
            let Some(b) = std::fs::read(e.path()).ok().and_then(|b| serde_json::from_slice::<Backup>(&b).ok()) else { continue };
            if !alive(b.pid) {
                v.push((e.path(), b));
            }
        }
        v.sort_by_key(|(_, b)| b.id);
        v.into_iter().map(|(_, b)| b).collect()
    }
}
