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
    pub debug: bool,
    pub sidebar: bool,
    pub folder: Option<PathBuf>,
    pub files: Vec<PathBuf>,
}
impl Default for Settings {
    fn default() -> Self {
        Settings { font_size: 15.0, theme: "Kasi Dark".into(), font: "JetBrains Mono".into(), clangd: true, compiler_dir: String::new(), open: vec![], active: 0, debug: false, sidebar: true, folder: None, files: vec![] }
    }
}
impl Settings {
    pub fn load(dir: &Path) -> Settings {
        let mut s: Settings = std::fs::read(dir.join("settings.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        s.font_size = if s.font_size.is_finite() { s.font_size.clamp(8.0, 40.0) } else { 15.0 };
        s
    }
    pub fn save(&self, dir: &Path) {
        if let Ok(t) = serde_json::to_string_pretty(self) {
            let _ = write_atomic(&dir.join("settings.json"), t.as_bytes());
        }
    }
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
