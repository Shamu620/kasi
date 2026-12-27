//! Finds a C/C++ compiler and clangd without any setup, and compiles and runs a file.
use crate::checks;
use crate::lsp::hidden;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const EXE: &str = if cfg!(windows) { ".exe" } else { "" };

#[derive(Clone, Debug, PartialEq)]
pub struct Toolchain {
    pub gcc: PathBuf,
    pub gxx: PathBuf,
}
impl Toolchain {
    pub fn in_dir(dir: &Path) -> Option<Toolchain> {
        for (c, cc) in [("gcc", "g++"), ("clang", "clang++")] {
            let t = Toolchain { gcc: dir.join(format!("{c}{EXE}")), gxx: dir.join(format!("{cc}{EXE}")) };
            if t.gcc.is_file() && t.gxx.is_file() {
                return Some(t);
            }
        }
        None
    }
    pub fn driver(&self, cpp: bool) -> &Path {
        if cpp { &self.gxx } else { &self.gcc }
    }
}
fn path_dirs() -> Vec<PathBuf> {
    std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default()
}
/// Look where C/C++ compilers usually live, starting with a folder the user chose.
pub fn find(custom: Option<&str>) -> Option<Toolchain> {
    let mut dirs: Vec<PathBuf> = vec![];
    if let Some(c) = custom.filter(|c| !c.is_empty()) {
        dirs.push(c.into());
        dirs.push(Path::new(c).join("bin"));
    }
    dirs.extend(path_dirs());
    if cfg!(windows) {
        for v in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
            let Some(base) = std::env::var_os(v).map(PathBuf::from) else { continue };
            dirs.push(base.join("CodeBlocks/MinGW/bin"));
            // CLion ships its own MinGW.
            for parent in [base.join("JetBrains"), base.join("Programs")] {
                for e in std::fs::read_dir(parent).into_iter().flatten().flatten() {
                    dirs.push(e.path().join("bin/mingw/bin"));
                }
            }
        }
        for d in ["C:/msys64/ucrt64/bin", "C:/msys64/mingw64/bin", "C:/mingw64/bin", "C:/MinGW/bin", "C:/TDM-GCC-64/bin",
                  "C:/CodeBlocks/MinGW/bin", "C:/w64devkit/bin", "C:/Program Files/LLVM/bin"] {
            dirs.push(d.into());
        }
    }
    dirs.iter().filter(|d| d.is_absolute()).find_map(|d| {
        // One spelling everywhere, so clangd recognises the compiler we name to it.
        let d = if cfg!(windows) { PathBuf::from(d.to_string_lossy().replace('/', "\\")) } else { d.clone() };
        Toolchain::in_dir(&d)
    })
}
/// The clangd shipped next to the program, else one that is installed.
pub fn find_clangd() -> Option<PathBuf> {
    let name = format!("clangd{EXE}");
    let mut c = vec![];
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(PathBuf::from)) {
        c.push(dir.join("clangd/bin").join(&name));
    }
    c.extend(path_dirs().into_iter().map(|d| d.join(&name)));
    if cfg!(windows) {
        c.push(format!("C:/Program Files/LLVM/bin/{name}").into());
    }
    // Absolute folders only: never a clangd planted in the current folder.
    c.into_iter().find(|p| p.is_absolute() && p.is_file())
}

pub fn is_cpp(path: &Path) -> bool {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "c" => false,
        "h" => {
            // A header is C only when it sits among C files.
            let (mut c, mut cpp) = (false, false);
            for e in path.parent().and_then(|d| std::fs::read_dir(d).ok()).into_iter().flatten().flatten().take(2000) {
                match e.path().extension().and_then(|x| x.to_str()).unwrap_or("") {
                    "c" => c = true,
                    "cpp" | "cc" | "cxx" | "hpp" => cpp = true,
                    _ => {}
                }
            }
            cpp || !c
        }
        _ => true,
    }
}
pub fn is_header(path: &Path) -> bool {
    matches!(path.extension().and_then(|e| e.to_str()).unwrap_or(""), "h" | "hpp" | "hh" | "hxx")
}
pub fn flags(cpp: bool) -> Vec<String> {
    [if cpp { "-std=c++17" } else { "-std=c17" }, "-Wall", "-Wextra"].map(String::from).to_vec()
}
/// The project brings its own build settings for this file; ours should stay out of the way.
/// A leftover compile_commands.json that does not mention the file (Code::Blocks writes them) does not count.
pub fn has_database(path: &Path) -> bool {
    let me = path.to_string_lossy().to_string();
    path.ancestors().skip(1).any(|d| {
        d.join("compile_flags.txt").is_file()
            || [d.join("compile_commands.json"), d.join("build").join("compile_commands.json")].iter().any(|f| {
                let small = std::fs::metadata(f).is_ok_and(|m| m.is_file() && m.len() < 32 << 20);
                let list = || serde_json::from_slice::<Vec<serde_json::Value>>(&std::fs::read(f).ok()?).ok();
                small
                    && list().unwrap_or_default().iter().any(|e| {
                        let file = Path::new(e["file"].as_str().unwrap_or(""));
                        let full = if file.is_absolute() { file.to_path_buf() } else { Path::new(e["directory"].as_str().unwrap_or("")).join(file) };
                        // Settings that name a compiler which is gone would break completion.
                        let first = e["arguments"][0].as_str().or_else(|| e["command"].as_str().and_then(|c| if let Some(q) = c.strip_prefix('"') { q.split('"').next() } else { c.split(' ').next() }));
                        let alive = first.is_none_or(|c| !Path::new(c).is_absolute() || Path::new(c).exists() || Path::new(&format!("{c}.exe")).exists());
                        alive && crate::lsp::same_path(&full.to_string_lossy(), &me)
                    })
            })
    })
}
/// The command clangd should imagine this file is compiled with.
pub fn command_for(path: &Path, cpp: bool, tc: Option<&Toolchain>) -> Vec<String> {
    let mut v = vec![tc.map_or(if cpp { "clang++".into() } else { "clang".into() }, |t| t.driver(cpp).to_string_lossy().to_string())];
    v.extend(flags(cpp));
    if is_header(path) {
        v.push(if cpp { "-xc++-header" } else { "-xc-header" }.into());
    }
    v.push(path.to_string_lossy().to_string());
    v
}

#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    pub file: String,
    pub line: usize,
    pub col: usize,
    pub error: bool,
    pub text: String,
}
/// Read gcc's messages: "C:\a\b.c:3:5: error: ..." (the drive colon needs care).
pub fn parse_problems(out: &str) -> Vec<Problem> {
    out.lines()
        .filter_map(|l| {
            for (tag, error) in [(": fatal error: ", true), (": error: ", true), (": warning: ", false)] {
                if let Some(k) = l.find(tag) {
                    let mut it = l[..k].rsplitn(3, ':');
                    let (c, ln, f) = (it.next()?, it.next()?, it.next()?);
                    return Some(Problem {
                        file: f.to_string(),
                        line: ln.parse().ok()?,
                        col: c.parse().ok()?,
                        error,
                        text: l[k + tag.len()..].to_string(),
                    });
                }
            }
            None
        })
        .collect()
}

/// How programs are compiled when they are run.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Mode {
    /// Everything the optimizer has, tuned for this computer.
    Fast,
    /// No optimizing, so a debugger can follow every line.
    Debug,
}
pub fn build_flags(mode: Mode) -> Vec<&'static str> {
    match mode {
        Mode::Debug => vec!["-O0", "-g"],
        // -ffast-math is left out on purpose: it changes the results of floating-point sums.
        Mode::Fast if cfg!(windows) => {
            // GCC on Windows does not keep the stack aligned for AVX (GCC bug 54412), so AVX can crash programs.
            vec!["-O3", "-march=native", "-mno-avx"]
        }
        Mode::Fast => vec!["-O3", "-march=native"],
    }
}

pub struct Built {
    pub ok: bool,
    pub exe: PathBuf,
    /// With the compiler's own colours.
    pub output: String,
    pub problems: Vec<Problem>,
    pub ms: u128,
    /// Mistakes that compile but can crash, leak or lose data.
    pub critical: Vec<checks::Critical>,
}
pub fn exe_for(path: &Path) -> PathBuf {
    path.with_extension(if cfg!(windows) { "exe" } else { "out" })
}
/// Compile one source file next to itself. Slow, so call it from a thread.
pub fn build(path: &Path, tc: &Toolchain, cpp: bool, mode: Mode) -> Built {
    let t0 = std::time::Instant::now();
    let exe = exe_for(path);
    let source = std::fs::read(path).map(|b| String::from_utf8_lossy(&b).replace("\r\n", "\n")).unwrap_or_default();
    let deeper = if cpp { None } else { analyze(path, tc, &source) };
    let once = || {
        let mut cmd = Command::new(tc.driver(cpp));
        cmd.args(flags(cpp)).args(build_flags(mode)).arg("-fdiagnostics-color=always").arg(path).arg("-o").arg(&exe).arg("-lm");
        if let Some(d) = path.parent() {
            cmd.current_dir(d);
        }
        // Plain English messages, so they can be read back.
        cmd.env("LC_ALL", "C").env("PATH", path_with(tc)).stdin(Stdio::null());
        match hidden(&mut cmd).output() {
            Ok(o) => (o.status.success(), String::from_utf8_lossy(&o.stderr).to_string() + &String::from_utf8_lossy(&o.stdout)),
            Err(e) => (false, format!("Could not start {}: {e}\n", tc.driver(cpp).display())),
        }
    };
    let (mut ok, mut output) = once();
    if !ok && (output.contains("cannot open output file") || output.contains("Permission denied")) {
        // The last run was only just stopped; Windows needs a moment to let go of the file.
        std::thread::sleep(std::time::Duration::from_millis(400));
        (ok, output) = once();
    }
    let output = output.replace("\r\n", "\n");
    let problems = parse_problems(&strip_ansi(&output));
    let ms = t0.elapsed().as_millis();
    let mut critical = vec![];
    if ok {
        let mut found = problems.clone();
        // It started first, so it is normally done by now. The program never waits long for it.
        found.extend(deeper.and_then(|rx| rx.recv_timeout(std::time::Duration::from_secs(3)).ok()).unwrap_or_default());
        let me = path.file_name();
        let more = found.iter().filter(|p| !p.error && Path::new(&p.file).file_name() == me).filter(|p| !source.lines().nth(p.line.max(1) - 1).is_some_and(checks::allowed));
        let more = more.filter_map(|p| checks::from_compiler(p.line.max(1) - 1, p.col.max(1) - 1, &p.text)).collect();
        critical = checks::combine(checks::check(&source, cpp), more);
    }
    Built { ok, exe, output, problems, ms, critical }
}
/// GCC's own path-following check. It runs beside the build, so neither the program nor its speed is touched.
fn analyze(path: &Path, tc: &Toolchain, source: &str) -> Option<std::sync::mpsc::Receiver<Vec<Problem>>> {
    // Very long files can take it a while.
    if source.lines().count() > 4000 || gcc_version(&tc.gcc) < 12 {
        return None;
    }
    let mut cmd = Command::new(&tc.gcc);
    cmd.args(flags(false)).args(["-O0", "-fanalyzer", "-fdiagnostics-plain-output", "-fanalyzer-verbosity=0", "-S", "-o", "-"]).arg(path);
    if let Some(d) = path.parent() {
        cmd.current_dir(d);
    }
    cmd.env("LC_ALL", "C").env("PATH", path_with(tc)).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    let child = hidden(&mut cmd).spawn().ok()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        if let Ok(o) = child.wait_with_output() {
            let _ = tx.send(parse_analysis(&String::from_utf8_lossy(&o.stderr).replace("\r\n", "\n")));
        }
    });
    Some(rx)
}
/// Read what GCC's analyzer says. It reports a leak at the point where it notices it, which can be the end of
/// an unrelated function. Its notes tell where the memory or file came from, and that is the line to show.
pub fn parse_analysis(out: &str) -> Vec<Problem> {
    let lines: Vec<&str> = out.lines().collect();
    let mut all = vec![];
    for (i, l) in lines.iter().enumerate() {
        // Everything else is in the normal build already.
        let Some(mut p) = parse_problems(l).pop().filter(|p| p.text.contains("[-Wanalyzer-")) else { continue };
        if p.text.contains("[-Wanalyzer-malloc-leak]") || p.text.contains("[-Wanalyzer-file-leak]") {
            let notes = || lines[i + 1..].iter().take_while(|l| !l.contains(": warning: ") && !l.contains(": error: ")).filter(|l| l.contains(": note: ("));
            // "'p' leaks here; was allocated at (2)"
            let number = notes().find_map(|l| l.split_once(" leaks here; was ")?.1.split_once(" at (")?.1.split(')').next());
            let from = notes().filter(|l| l.ends_with(" allocated here") || l.ends_with(" opened here") || l.ends_with(" acquired here"));
            let from = from.filter(|l| number.is_none_or(|n| l.contains(&format!(": note: ({n}) ")))).last();
            // Without that, any line would be a guess.
            let Some(q) = from.and_then(|l| parse_problems(&l.replacen(": note: ", ": warning: ", 1)).pop()) else { continue };
            (p.file, p.line, p.col) = (q.file, q.line, q.col);
        }
        all.push(p);
    }
    all
}
/// GCC's main version, or 0 for clang and anything that will not say. Asked once per compiler.
fn gcc_version(gcc: &Path) -> u32 {
    static KNOWN: std::sync::Mutex<Option<(PathBuf, u32)>> = std::sync::Mutex::new(None);
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, v)) = known.as_ref().filter(|k| k.0 == gcc) {
        return *v;
    }
    let mut v = 0;
    if gcc.file_stem().is_some_and(|n| n == "gcc") {
        let mut cmd = Command::new(gcc);
        cmd.arg("-dumpversion").stdin(Stdio::null());
        if let Ok(o) = hidden(&mut cmd).output() {
            v = String::from_utf8_lossy(&o.stdout).trim().split('.').next().and_then(|n| n.parse().ok()).unwrap_or(0);
        }
    }
    *known = Some((gcc.into(), v));
    v
}
/// Remove colour codes such as ESC[01;31m and links (ESC]8;;...ESC\\).
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('[') => {
                for c in it.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') => {
                while let Some(c) = it.next() {
                    if c == '\u{7}' {
                        break;
                    }
                    if c == '\u{1b}' {
                        it.next();
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}
/// PATH with the compiler's folder first, so MinGW programs find their DLLs.
pub fn path_with(tc: &Toolchain) -> std::ffi::OsString {
    path_plus(tc.gcc.parent())
}
pub fn path_plus(first: Option<&Path>) -> std::ffi::OsString {
    let mut d = path_dirs();
    if let Some(p) = first {
        d.insert(0, p.into());
    }
    std::env::join_paths(d).unwrap_or_else(|_| std::env::var_os("PATH").unwrap_or_default())
}
/// The shell for the terminal, by full path: PowerShell on Windows (the newer one if installed), with cmd as a last resort.
pub fn shell() -> (PathBuf, &'static [&'static str]) {
    if cfg!(windows) {
        let sys = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into())).join("System32");
        let new = std::env::var_os("ProgramFiles").map(|p| PathBuf::from(p).join("PowerShell").join("7").join("pwsh.exe"));
        let old = sys.join("WindowsPowerShell").join("v1.0").join("powershell.exe");
        for p in new.into_iter().chain([old]) {
            if p.is_file() {
                return (p, &["-NoLogo"]);
            }
        }
        (sys.join("cmd.exe"), &[])
    } else {
        (std::env::var_os("SHELL").map(PathBuf::from).filter(|p| p.is_file()).unwrap_or_else(|| "/bin/sh".into()), &[])
    }
}
/// What an exit code means, for the ones beginners meet.
pub fn explain_exit(code: u32, signal: Option<&str>) -> Option<&'static str> {
    if let Some(s) = signal {
        return Some(match s {
            s if s.contains("Segmentation") => "it used memory it does not own (segmentation fault). Check pointers and array indexes",
            s if s.contains("Floating") => "it divided an integer by zero",
            s if s.contains("Abort") => "it aborted, often an uncaught exception or a double free",
            _ => return None,
        });
    }
    Some(match code {
        0xC000_0005 => "it used memory it does not own (access violation). Check pointers and array indexes",
        0xC000_0094 => "it divided an integer by zero",
        0xC000_00FD => "the stack overflowed. Look for recursion that never ends or a very large local array",
        0xC000_0374 => "the heap was corrupted. Something wrote past the end of allocated memory",
        0xC000_0135 => "a DLL it needs was not found",
        0xC000_001D => "it used an instruction this processor does not have",
        _ => return None,
    })
}
