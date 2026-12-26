//! Tests against the real clangd, the real compiler and a real terminal.
//! They run on every system the editor is built for. Set KASI_LIVE=1 to fail when a tool is missing.
use kasi::complete;
use kasi::lsp::{Lsp, Msg, to_uri};
use kasi::term::{Exit, Term, crlf};
use kasi::toolchain::{self, Mode};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn must() -> bool {
    std::env::var_os("KASI_LIVE").is_some()
}
fn dir(n: &str) -> PathBuf {
    // A space and an accent, as real folders have.
    let d = std::env::temp_dir().join(format!("kasi live é {n} {}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn clangd_knows_the_standard_library() {
    let clangd = std::env::var_os("KASI_CLANGD").map(PathBuf::from).or_else(toolchain::find_clangd);
    let (Some(clangd), Some(tc)) = (clangd, toolchain::find(None)) else {
        assert!(!must(), "clangd or a compiler is missing");
        return;
    };
    let d = dir("lsp");
    let f = d.join("a b.cpp");
    let text = "#include <vector>\nint main() {\n    std::vector<int> v;\n    v.pu\n}\n";
    std::fs::write(&f, text).unwrap();
    let path = f.to_string_lossy().to_string();
    let cmd = toolchain::command_for(&f, true, Some(&tc));
    let mut l = Lsp::start(&clangd, &[tc.gcc.clone(), tc.gxx.clone()], json!({}), || {}).unwrap();
    l.notify("workspace/didChangeConfiguration", json!({"settings": {"compilationDatabaseChanges": {path.clone(): {"workingDirectory": d.to_string_lossy(), "compilationCommand": cmd}}}}));
    let uri = to_uri(&path);
    l.notify("textDocument/didOpen", json!({"textDocument": {"uri": uri, "languageId": "cpp", "version": 1, "text": text}}));
    let (t0, mut ask) = (Instant::now(), None);
    loop {
        assert!(t0.elapsed() < Duration::from_secs(90), "no answer from clangd");
        match l.rx.recv_timeout(Duration::from_secs(90)).unwrap() {
            Msg::Gone => panic!("clangd stopped"),
            Msg::Json(m) if m["id"] == 0 => {
                assert_eq!(m["result"]["capabilities"]["positionEncoding"], "utf-32");
                l.initialized();
            }
            Msg::Diagnostics(p) => {
                for x in &p.diagnostics {
                    assert!(!x.message.contains("file not found"), "clangd cannot see {}'s headers: {}", tc.gxx.display(), x.message);
                }
                if ask.is_none() {
                    ask = Some(l.request("textDocument/completion", json!({"textDocument": {"uri": uri}, "position": {"line": 3, "character": 8}})));
                }
            }
            Msg::Json(m) if ask.is_some() && m["id"].as_i64() == ask => {
                let r = complete::rank(&complete::from_server(&m["result"]), "pu", &Default::default());
                assert_eq!(r[0].item.name, "push_back");
                break;
            }
            _ => {}
        }
    }
    drop(l);
    let _ = std::fs::remove_dir_all(d);
}

/// Build a file, run it in the terminal, type `input`, and return everything shown.
fn run(name: &str, file: &str, src: &str, input: &str, mode: Mode) -> Option<(String, Exit)> {
    let Some(tc) = toolchain::find(None) else {
        assert!(!must(), "no compiler");
        return None;
    };
    let d = dir(name);
    let f = d.join(file);
    std::fs::write(&f, src).unwrap();
    let b = toolchain::build(&f, &tc, toolchain::is_cpp(&f), mode);
    assert!(b.ok, "{}", b.output);
    let mut t = Term::default();
    t.start(&b.exe, &[], &d, &toolchain::path_with(&tc), || {}).unwrap();
    let ctx = egui::Context::default();
    let t0 = Instant::now();
    let mut sent = input.is_empty();
    let exit = loop {
        if let Some(x) = t.poll(&ctx) {
            break x;
        }
        if !sent && t.text().contains('?') {
            t.send(input.as_bytes());
            sent = true;
        }
        assert!(t0.elapsed() < Duration::from_secs(60), "never finished; shown so far: {:?}", t.text());
        std::thread::sleep(Duration::from_millis(5));
    };
    let _ = std::fs::remove_dir_all(d);
    Some((t.text(), exit))
}
#[test]
fn programs_read_what_is_typed() {
    let c = "#include <stdio.h>\n#include <math.h>\nint main(void) { int n; printf(\"n? \"); if (scanf(\"%d\", &n) != 1) return 9; printf(\"root %.1f\\n\", sqrt(n)); return 3; }\n";
    for m in [Mode::Fast, Mode::Debug] {
        let Some((text, x)) = run("c", "in.c", c, "16\r", m) else { return };
        assert!(text.contains("root 4.0"), "{text:?}");
        assert_eq!(x.code, 3);
    }
}
#[test]
fn optimized_vectors_do_not_crash() {
    // Loops that -O3 turns into vector code, with arrays on the stack.
    let cpp = "#include <iostream>\n#include <vector>\nstruct alignas(32) V { double d[4]; };\n__attribute__((noinline)) V add(V a, V b) { V r; for (int i = 0; i < 4; i++) r.d[i] = a.d[i] + b.d[i]; return r; }\nint main() { V a{{1,2,3,4}}, s{{0,0,0,0}}; for (int i = 0; i < 100000; i++) s = add(s, a); std::vector<float> f(1000, 1.5f); float t = 0; for (float x : f) t += x; std::cout << \"sum \" << s.d[3] << \" \" << t << std::endl; }\n";
    let Some((text, x)) = run("vec", "v.cpp", cpp, "", Mode::Fast) else { return };
    assert!(text.contains("sum 400000 1500"), "{text:?}");
    assert_eq!(x.code, 0);
}
#[test]
fn crashes_are_explained() {
    let c = "#include <stdio.h>\nint main(void) { int *volatile p = 0; printf(\"here\\n\"); fflush(stdout); return *p; }\n";
    let Some((text, x)) = run("crash", "x.c", c, "", Mode::Fast) else { return };
    assert!(text.contains("here"), "{text:?}");
    assert!(toolchain::explain_exit(x.code, x.signal.as_deref()).is_some(), "code {:#x} signal {:?}", x.code, x.signal);
}
#[test]
fn all_output_arrives() {
    let c = "#include <stdio.h>\nint main(void) { for (int i = 0; i < 20000; i++) printf(\"row %d\\n\", i); printf(\"the end\\n\"); return 0; }\n";
    let Some((text, _)) = run("out", "o.c", c, "", Mode::Fast) else { return };
    assert!(text.contains("the end") && text.contains("row 19999"), "{text:?}");
}
#[test]
fn build_errors_are_found() {
    let Some(tc) = toolchain::find(None) else { return };
    let d = dir("err");
    let f = d.join("e e.c");
    std::fs::write(&f, "int main(void) {\n    return x;\n}\n").unwrap();
    let b = toolchain::build(&f, &tc, false, Mode::Fast);
    assert!(!b.ok);
    assert_eq!((b.problems[0].line, b.problems[0].col, b.problems[0].error), (2, 12, true));
    assert_eq!(Path::new(&b.problems[0].file), f);
    let mut t = Term::default();
    t.print(&crlf(&b.output));
    assert!(t.text().contains("undeclared"));
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn the_shell_answers() {
    let (exe, args) = toolchain::shell();
    if cfg!(windows) {
        assert!(exe.to_string_lossy().to_lowercase().contains("powershell"), "{}", exe.display());
    }
    let d = dir("shell");
    let mut t = Term::default();
    t.start(&exe, args, &d, &toolchain::path_plus(None), || {}).unwrap();
    let ctx = egui::Context::default();
    let t0 = Instant::now();
    let mut sent = false;
    while !t.text().contains("answer 42") {
        assert!(t.poll(&ctx).is_none(), "the shell closed: {:?}", t.text());
        assert!(t0.elapsed() < Duration::from_secs(60), "no answer: {:?}", t.text());
        if !sent && !t.text().trim().is_empty() {
            // Means the same in PowerShell and in sh.
            t.send(b"echo \"answer $((6*7))\"\r");
            sent = true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    t.stop();
    let _ = std::fs::remove_dir_all(d);
}
