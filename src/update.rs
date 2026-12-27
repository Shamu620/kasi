//! Finds out whether a newer Kasi has been released, fetches it and hands over to its installer.
//! Uses the curl that comes with Windows, so nothing is added to Kasi itself. Everything slow runs on a thread.
//! Nothing is run unless it came from Kasi's own releases and matches the fingerprint GitHub gives for it.
use crate::lsp::hidden;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

pub const NOW: &str = env!("CARGO_PKG_VERSION");
/// Answers with a link to the newest release. Unlike the API it has no hourly limit, which a whole class shares.
const LATEST: &str = "https://github.com/Shamu620/kasi/releases/latest";
const API: &str = "https://api.github.com/repos/Shamu620/kasi/releases/latest";
const TAGS: &str = "https://github.com/Shamu620/kasi/releases/tag/";
const FILES: &str = "https://github.com/Shamu620/kasi/releases/download/";
/// Far more than Kasi will ever need, and still small enough not to fill a disk.
const MOST: u64 = 300 << 20;

pub type Version = (u32, u32, u32);
/// "v0.6.0" or "0.6". Anything else, such as "0.6-test", is not a version to offer.
pub fn version(s: &str) -> Option<Version> {
    let mut v = [0; 3];
    let mut n = 0;
    for p in s.trim().trim_start_matches(['v', 'V']).split('.') {
        if p.is_empty() || p.len() > 6 || !p.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *v.get_mut(n)? = p.parse().ok()?;
        n += 1;
    }
    (n >= 2).then_some((v[0], v[1], v[2]))
}
/// 0.6.0 is said as "0.6".
pub fn short(v: Version) -> String {
    if v.2 == 0 { format!("{}.{}", v.0, v.1) } else { format!("{}.{}.{}", v.0, v.1, v.2) }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: Version,
    /// A few words on each new thing, from the release notes.
    pub news: Vec<String>,
    pub url: String,
    pub size: u64,
    pub sha: String,
}
/// Read GitHub's description of a release. None unless it has an installer that can be checked.
pub fn parse(json: &[u8]) -> Option<Release> {
    let j: serde_json::Value = serde_json::from_slice(json).ok()?;
    if j["draft"].as_bool() == Some(true) || j["prerelease"].as_bool() == Some(true) {
        return None;
    }
    let v = version(j["tag_name"].as_str()?)?;
    j["assets"].as_array()?.iter().find_map(|a| {
        let name = a["name"].as_str()?;
        let url = a["browser_download_url"].as_str()?;
        let sha = a["digest"].as_str()?.strip_prefix("sha256:")?.to_ascii_lowercase();
        let size = a["size"].as_u64()?;
        let fine = name.starts_with("Kasi-Setup") && name.ends_with(".exe") && a["state"].as_str().is_none_or(|s| s == "uploaded")
            && ours(url) && sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit()) && (1..=MOST).contains(&size);
        fine.then(|| Release { version: v, news: news(j["body"].as_str().unwrap_or("")), url: url.into(), size, sha })
    })
}
/// An address inside Kasi's own releases, with nothing odd in it.
fn ours(url: &str) -> bool {
    url.strip_prefix(FILES).is_some_and(|r| !r.contains("..") && r.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-/".contains(&b)))
}
/// The first few "- **Something new:** what it does" lines, without the marks.
pub fn news(body: &str) -> Vec<String> {
    let mut v = vec![];
    for l in body.lines() {
        let Some(l) = l.trim().strip_prefix("- ").or_else(|| l.trim().strip_prefix("* ")) else { continue };
        let s = match l.strip_prefix("**").and_then(|r| r.split_once("**")) {
            Some((bold, _)) => bold.to_string(),
            None => l.replace(['*', '`'], ""),
        };
        let s: String = s.trim().trim_end_matches([':', '.']).chars().filter(|c| !c.is_control()).collect();
        // A long line is an explanation, not a headline.
        if !s.is_empty() && s.chars().count() <= 60 {
            v.push(s);
        }
        if v.len() == 3 {
            break;
        }
    }
    v
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Trouble {
    /// No connection, or GitHub did not answer.
    Offline,
    /// What arrived is not what was published. It has been deleted.
    Damaged,
    /// It could not be written to the disk.
    Disk,
    /// Windows would not start the installer.
    Blocked,
    /// Another window of Kasi is open.
    Twice,
}
impl Trouble {
    pub fn words(self) -> &'static str {
        match self {
            Trouble::Offline => "The connection was lost. What has arrived is kept, so trying again carries on from there.",
            Trouble::Damaged => "The update did not arrive in one piece, so it was thrown away. Please try again.",
            Trouble::Disk => "The update could not be saved. Is the disk full?",
            Trouble::Twice => "You have another Kasi window open. Close that one, then try again.",
            Trouble::Blocked => "Windows did not let the update start. You can get it from Kasi's page instead.",
        }
    }
}

fn curl() -> PathBuf {
    if cfg!(windows) {
        // By full path, so no other program with that name is ever run.
        PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into())).join("System32").join("curl.exe")
    } else {
        "curl".into()
    }
}
fn ask() -> Command {
    let mut c = Command::new(curl());
    // -q: a settings file for curl on this computer changes nothing here.
    c.args(["-q", "--silent", "--fail", "--proto", "=https", "--tlsv1.2", "--connect-timeout", "15", "--user-agent", concat!("Kasi/", env!("CARGO_PKG_VERSION"))]);
    c.stdin(Stdio::null()).stderr(Stdio::null());
    hidden(&mut c);
    c
}
/// The newest release if it is newer than `than`. Ok(None) means this one is the newest.
pub fn check(than: Version) -> Result<Option<Release>, Trouble> {
    let nowhere = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let o = ask().args(["--max-time", "30", "--output", nowhere, "--write-out", "%{redirect_url}", LATEST]).output().map_err(|_| Trouble::Offline)?;
    if !o.status.success() {
        return Err(Trouble::Offline);
    }
    let to = String::from_utf8_lossy(&o.stdout).trim().to_string();
    let Some(tag) = to.strip_prefix(TAGS) else {
        // Not GitHub's answer, such as the sign-in page of a public network. Or nothing was ever released.
        return if to == LATEST.trim_end_matches("/latest") { Ok(None) } else { Err(Trouble::Offline) };
    };
    let Some(v) = version(tag) else { return Ok(None) };
    if v <= than {
        return Ok(None);
    }
    let o = ask().args(["--max-time", "30", "--max-filesize", "4000000", "--header", "Accept: application/vnd.github+json", API]).output().map_err(|_| Trouble::Offline)?;
    if !o.status.success() {
        return Err(Trouble::Offline);
    }
    Ok(parse(&o.stdout).filter(|r| r.version > than))
}

fn folder(dir: &Path) -> PathBuf {
    dir.join("update")
}
fn file(dir: &Path, r: &Release) -> PathBuf {
    folder(dir).join(format!("Kasi-Setup-{}.{}.{}.exe", r.version.0, r.version.1, r.version.2))
}
/// Whether the file is exactly the one that was published.
pub fn genuine(path: &Path, r: &Release) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.len() == r.size) && std::fs::File::open(path).ok().and_then(|f| sha256(f).ok()) == Some(r.sha.clone())
}
/// Delete what earlier updates left behind.
pub fn tidy(dir: &Path) {
    let _ = std::fs::remove_dir_all(folder(dir));
}

/// A download under way. Dropping it stops it; what has arrived is kept for next time.
pub struct Fetch {
    /// Out of 1000.
    pub done: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
    pub rx: Receiver<Result<PathBuf, Trouble>>,
}
impl Fetch {
    /// Stop and wait until curl is gone too, for when Kasi itself closes.
    pub fn end(self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.rx.recv_timeout(Duration::from_secs(1));
    }
}
impl Drop for Fetch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}
pub fn fetch(dir: &Path, r: &Release, wake: impl Fn() + Send + 'static) -> Fetch {
    let (tx, rx) = channel();
    let (done, stop) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicBool::new(false)));
    let (dir, r, d, s) = (dir.to_path_buf(), r.clone(), done.clone(), stop.clone());
    std::thread::spawn(move || {
        let _ = tx.send(get(&dir, &r, &d, &s, &wake));
        wake();
    });
    Fetch { done, stop, rx }
}
fn get(dir: &Path, r: &Release, done: &AtomicU32, stop: &AtomicBool, wake: &impl Fn()) -> Result<PathBuf, Trouble> {
    let to = file(dir, r);
    if genuine(&to, r) {
        return Ok(to);
    }
    let part = to.with_extension("part");
    let len = || std::fs::metadata(&part).map_or(0, |m| m.len());
    std::fs::create_dir_all(folder(dir)).map_err(|_| Trouble::Disk)?;
    // An older download is of no use any more.
    for e in std::fs::read_dir(folder(dir)).into_iter().flatten().flatten() {
        if e.path().file_stem() != to.file_stem() {
            let _ = std::fs::remove_file(e.path());
        }
    }
    let mut fresh = false;
    for _ in 0..4 {
        if len() > r.size {
            let _ = std::fs::remove_file(&part);
        }
        if len() < r.size {
            let mut c = ask();
            // Only ever over https, also after GitHub sends us on to where the files are kept.
            c.args(["--location", "--max-redirs", "5", "--proto-redir", "=https", "--speed-limit", "200", "--speed-time", "30"]);
            c.args(["--max-filesize", &MOST.to_string(), "--continue-at", "-", "--output"]).arg(&part).arg(&r.url).stdout(Stdio::null());
            let mut child = c.spawn().map_err(|_| Trouble::Offline)?;
            let status = loop {
                match child.try_wait() {
                    Ok(None) => {}
                    Ok(Some(s)) => break s,
                    Err(_) => return Err(Trouble::Offline),
                }
                let now = (len().min(r.size) * 1000 / r.size) as u32;
                if done.swap(now, Ordering::Relaxed) != now {
                    wake();
                }
                if stop.load(Ordering::Relaxed) || len() > r.size {
                    let _ = child.kill();
                    let _ = child.wait();
                    if stop.load(Ordering::Relaxed) {
                        return Err(Trouble::Offline);
                    }
                }
                std::thread::sleep(Duration::from_millis(100));
            };
            // 23: curl could not write.
            if status.code() == Some(23) {
                return Err(Trouble::Disk);
            }
        }
        if len() == r.size {
            done.store(1000, Ordering::Relaxed);
            wake();
            if genuine(&part, r) {
                std::fs::rename(&part, &to).map_err(|_| Trouble::Disk)?;
                return Ok(to);
            }
            let _ = std::fs::remove_file(&part);
            // Perhaps an old piece was mixed in: once more from the beginning.
            if std::mem::replace(&mut fresh, true) {
                return Err(Trouble::Damaged);
            }
            continue;
        }
        // Try again after a short wait; it goes on from where it stopped.
        for _ in 0..20 {
            if stop.load(Ordering::Relaxed) {
                return Err(Trouble::Offline);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    Err(Trouble::Offline)
}

/// Whether this Kasi was put here by its installer. A copy from the portable folder is not, and is left alone.
pub fn installed() -> bool {
    std::env::current_exe().is_ok_and(|e| e.with_file_name("unins000.exe").is_file())
}
/// Another window of this same Kasi: its files cannot be replaced while it is open.
pub fn others() -> bool {
    let (Ok(me), Ok(mut s)) = (std::env::current_exe(), sysinfo::System::new()) else { return false };
    s.refresh_processes_specifics(sysinfo::ProcessesToUpdate::All, true, sysinfo::ProcessRefreshKind::nothing().with_exe(sysinfo::UpdateKind::Always));
    let id = std::process::id();
    s.processes().values().any(|p| p.pid().as_u32() != id && p.thread_kind().is_none() && p.exe() == Some(&me))
}
/// Start the installer. It waits for Kasi to close, replaces it and opens the new one.
pub fn install(setup: &Path, r: &Release) -> Result<(), Trouble> {
    // Looked at again right before it runs.
    if !genuine(setup, r) {
        let _ = std::fs::remove_file(setup);
        return Err(Trouble::Damaged);
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(setup, std::fs::Permissions::from_mode(0o700));
    }
    let mut c = Command::new(setup);
    c.args(["/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/CURRENTUSER", "/KASIUPDATE=yes"]);
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Some(d) = setup.parent() {
        c.current_dir(d);
    }
    c.spawn().map(|_| ()).map_err(|_| Trouble::Blocked)
}
/// Open one of Kasi's own pages in the browser.
pub fn browse(url: &str) {
    let mut c = if cfg!(windows) {
        Command::new(PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into())).join("explorer.exe"))
    } else {
        Command::new("xdg-open")
    };
    let _ = c.arg(url).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
}
pub fn page() -> &'static str {
    LATEST
}

/// SHA-256 as written in FIPS 180-4, in hex.
pub fn sha256(mut from: impl Read) -> std::io::Result<String> {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74,
        0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d,
        0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e,
        0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5,
        0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let mut block = |b: &[u8]| {
        let mut w = [0u32; 64];
        for (x, c) in w.iter_mut().zip(b.chunks_exact(4)) {
            *x = u32::from_be_bytes([c[0], c[1], c[2], c[3]]);
        }
        for i in 16..64 {
            let (a, b) = (w[i - 15], w[i - 2]);
            let s0 = a.rotate_right(7) ^ a.rotate_right(18) ^ (a >> 3);
            let s1 = b.rotate_right(17) ^ b.rotate_right(19) ^ (b >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let t2 = s0.wrapping_add((v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]));
            v = [t1.wrapping_add(t2), v[0], v[1], v[2], v[3].wrapping_add(t1), v[4], v[5], v[6]];
        }
        for (a, b) in h.iter_mut().zip(v) {
            *a = a.wrapping_add(b);
        }
    };
    let mut buf = vec![0u8; 1 << 16];
    let (mut have, mut total) = (0, 0u64);
    loop {
        let n = match from.read(&mut buf[have..]) {
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        have += n;
        total += n as u64;
        if n == 0 {
            break;
        }
        let whole = have / 64 * 64;
        buf[..whole].chunks_exact(64).for_each(&mut block);
        buf.copy_within(whole..have, 0);
        have -= whole;
    }
    let mut end = buf[..have].to_vec();
    end.push(0x80);
    while end.len() % 64 != 56 {
        end.push(0);
    }
    end.extend((total * 8).to_be_bytes());
    end.chunks_exact(64).for_each(&mut block);
    Ok(h.iter().map(|x| format!("{x:08x}")).collect())
}
