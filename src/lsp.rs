//! Talks to clangd. Reading and writing happen on their own threads, so the window never waits for it.
use serde::Deserialize;
use serde::de::{Deserializer, IgnoredAny, SeqAccess, Visitor};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};

pub enum Msg {
    Json(Value),
    Diagnostics(Diagnostics),
    Gone,
}
pub struct Lsp {
    tx: Sender<Vec<u8>>,
    pub rx: Receiver<Msg>,
    child: Child,
    next: i64,
    pub ready: bool,
    /// Held back until the server has introduced itself.
    queue: Vec<Value>,
}

/// Stop Windows from flashing a console for every helper program.
pub fn hidden(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd
}

impl Lsp {
    /// `wake` is called (from another thread) whenever a message has arrived.
    pub fn start(clangd: &Path, drivers: &[PathBuf], commands: Value, wake: impl Fn() + Send + 'static) -> std::io::Result<Lsp> {
        // Both slash styles, since either may be compared on Windows.
        let mut globs: Vec<String> = drivers.iter().map(|p| p.to_string_lossy().to_string()).collect();
        if cfg!(windows) {
            globs.extend(drivers.iter().map(|p| p.to_string_lossy().replace('\\', "/")));
        }
        let mut cmd = Command::new(clangd);
        cmd.args([
            "--log=error",
            "--completion-style=detailed",
            "--function-arg-placeholders=0",
            "--header-insertion=iwyu",
            "--header-insertion-decorators=0",
            "--limit-results=300",
            "--background-index=false",
            "--pch-storage=disk",
            "-j=2",
        ]);
        if !globs.is_empty() {
            cmd.arg(format!("--query-driver={}", globs.join(",")));
        }
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        let mut child = hidden(&mut cmd).spawn()?;
        let mut stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, wrx) = channel::<Vec<u8>>();
        std::thread::spawn(move || {
            for m in wrx {
                if stdin.write_all(&m).and_then(|_| stdin.flush()).is_err() {
                    break;
                }
            }
        });
        let (mtx, rx) = channel();
        std::thread::spawn(move || {
            let mut r = BufReader::new(stdout);
            while let Some(v) = read_message(&mut r) {
                if mtx.send(v).is_err() {
                    return;
                }
                wake();
            }
            let _ = mtx.send(Msg::Gone);
            wake();
        });
        let me = Lsp { tx, rx, child, next: 1, ready: false, queue: vec![] };
        let params = json!({
            "processId": std::process::id(),
            "rootUri": null,
            "capabilities": {
                "general": {"positionEncodings": ["utf-32"]},
                "textDocument": {
                    "completion": {"completionItem": {"snippetSupport": true, "deprecatedSupport": true}, "contextSupport": true},
                    "signatureHelp": {"signatureInformation": {"parameterInformation": {"labelOffsetSupport": true}}},
                    "hover": {"contentFormat": ["plaintext"]},
                    "publishDiagnostics": {"relatedInformation": false}
                }
            },
            "initializationOptions": {"compilationDatabaseChanges": commands}
        });
        me.write(&json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": params}));
        Ok(me)
    }
    pub fn pid(&self) -> u32 {
        self.child.id()
    }
    fn write(&self, v: &Value) {
        let body = v.to_string();
        let _ = self.tx.send(format!("Content-Length: {}\r\n\r\n{body}", body.len()).into_bytes());
    }
    fn send(&mut self, v: Value) {
        if self.ready { self.write(&v) } else { self.queue.push(v) }
    }
    /// Call when the answer to "initialize" (id 0) arrives.
    pub fn initialized(&mut self) {
        self.write(&json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}));
        self.ready = true;
        for m in std::mem::take(&mut self.queue) {
            self.write(&m);
        }
    }
    pub fn notify(&mut self, method: &str, params: Value) {
        self.send(json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }
    pub fn request(&mut self, method: &str, params: Value) -> i64 {
        let id = self.next;
        self.next += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        id
    }
    pub fn cancel(&mut self, id: i64) {
        self.notify("$/cancelRequest", json!({"id": id}));
    }
    pub fn reply_null(&mut self, id: &Value) {
        self.send(json!({"jsonrpc": "2.0", "id": id, "result": null}));
    }
}
impl Drop for Lsp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Deserialize, Default, Debug, Clone, Copy)]
pub struct Pos {
    pub line: usize,
    pub character: usize,
}
#[derive(Deserialize, Default, Debug, Clone, Copy)]
pub struct Range {
    pub start: Pos,
    pub end: Pos,
}
#[derive(Deserialize, Debug)]
pub struct Problem {
    pub range: Range,
    #[serde(default)]
    pub severity: Option<i64>,
    #[serde(default)]
    pub code: Value,
    #[serde(default)]
    pub message: String,
}
#[derive(Deserialize, Debug)]
pub struct Diagnostics {
    pub uri: String,
    #[serde(default)]
    pub version: Option<i64>,
    #[serde(deserialize_with = "some")]
    pub diagnostics: Vec<Problem>,
}
/// Nobody reads more problems than this; a file with 60,000 warnings must not cost 400 MB.
pub const MAX_PROBLEMS: usize = 1000;
fn some<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Problem>, D::Error> {
    struct V;
    impl<'de> Visitor<'de> for V {
        type Value = Vec<Problem>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a list")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<Vec<Problem>, A::Error> {
            let mut v = vec![];
            while v.len() < MAX_PROBLEMS {
                match a.next_element()? {
                    Some(p) => v.push(p),
                    None => return Ok(v),
                }
            }
            while a.next_element::<IgnoredAny>()?.is_some() {}
            Ok(v)
        }
    }
    d.deserialize_seq(V)
}

fn read_message(r: &mut impl BufRead) -> Option<Msg> {
    loop {
        let mut len = 0usize;
        loop {
            let mut line = String::new();
            if r.read_line(&mut line).ok()? == 0 {
                return None;
            }
            let line = line.trim();
            if line.is_empty() {
                break;
            }
            if let Some((k, v)) = line.split_once(':') {
                if k.eq_ignore_ascii_case("content-length") {
                    len = v.trim().parse().ok()?;
                }
            }
        }
        // A length no real answer has means the stream is broken; do not try to allocate it.
        if len > 512 << 20 {
            return None;
        }
        let mut body = vec![0; len];
        r.read_exact(&mut body).ok()?;
        #[derive(Deserialize)]
        struct Head<'a> {
            #[serde(default, borrow)]
            method: Option<std::borrow::Cow<'a, str>>,
        }
        #[derive(Deserialize)]
        struct Full {
            params: Diagnostics,
        }
        let head: Option<Head> = serde_json::from_slice(&body).ok();
        if head.is_some_and(|h| h.method.as_deref() == Some("textDocument/publishDiagnostics")) {
            if let Ok(f) = serde_json::from_slice::<Full>(&body) {
                return Some(Msg::Diagnostics(f.params));
            }
        } else if let Ok(v) = serde_json::from_slice(&body) {
            return Some(Msg::Json(v));
        }
    }
}

/// A file path as clangd wants it: file:///C:/a%20b.c on Windows, file:///a%20b.c elsewhere.
pub fn to_uri(path: &str) -> String {
    // Only Windows paths (C:\... or \\server\...) use backslashes as separators.
    let win = path.as_bytes().get(1) == Some(&b':') || path.starts_with("\\\\");
    let p = if win { path.replace('\\', "/") } else { path.to_string() };
    let mut s = String::from("file://");
    if !p.starts_with('/') {
        s.push('/');
    }
    for b in p.bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) || (win && b == b':') {
            s.push(b as char)
        } else {
            s.push_str(&format!("%{b:02X}"))
        }
    }
    s
}
pub fn from_uri(uri: &str) -> Option<String> {
    let rest = uri.strip_prefix("file://")?.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < rest.len() {
        if rest[i] == b'%' && i + 2 < rest.len() {
            if let Some(b) = std::str::from_utf8(&rest[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(rest[i]);
        i += 1;
    }
    let s = String::from_utf8(out).ok()?;
    let drive = s.len() > 2 && s.as_bytes()[0] == b'/' && s.as_bytes()[2] == b':';
    Some(if drive { s[1..].replace('/', "\\") } else { s })
}
/// Compare paths the way Windows does: ignoring case and slash direction.
pub fn same_path(a: &str, b: &str) -> bool {
    if cfg!(windows) || (a.get(1..2) == Some(":") && b.get(1..2) == Some(":")) {
        a.replace('\\', "/").to_lowercase() == b.replace('\\', "/").to_lowercase()
    } else {
        a == b
    }
}
