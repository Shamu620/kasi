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
    let mut t = Term::for_programs();
    t.fit(10, 80);
    t.print(&crlf("> gcc\nBuilt\n\n"));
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

/// Critical mistakes are found by the real compiler too, and ordinary warnings are not called critical.
#[test]
fn critical_mistakes_are_found_when_building() {
    let Some(tc) = toolchain::find(None) else {
        assert!(!must(), "no compiler");
        return;
    };
    let d = dir("critical");
    let titles = |name: &str, src: &str| {
        let f = d.join(name);
        std::fs::write(&f, src).unwrap();
        let b = toolchain::build(&f, &tc, toolchain::is_cpp(&f), Mode::Fast);
        assert!(b.ok, "{}", b.output);
        b.critical.iter().map(|c| (c.line + 1, c.title.clone())).collect::<Vec<_>>()
    };
    let head = "#include <stdio.h>\n#include <stdlib.h>\n";
    // Ordinary warnings only.
    assert_eq!(titles("calm.c", &format!("{head}int main(void) {{\n    int unused = 3;\n    unsigned u = 1;\n    if (u > -1) puts(\"x\");\n    return 0;\n}}\n")), []);
    let clean = format!("{head}int main(void) {{\r\n    int *p = malloc(8);\r\n    if (p == NULL) return 1;\r\n    p[0] = 1;\r\n    printf(\"%d\", p[0]);\r\n    free(p);\r\n    return 0;\r\n}}\r\n");
    assert_eq!(titles("clean.c", &clean), []);
    assert_eq!(titles("clean.cpp", "#include <iostream>\n#include <vector>\n#include <string>\nint main() {\n    std::vector<std::string> v{\"a\", \"b\"};\n    v.erase(v.begin());\n    for (auto &s : v) std::cout << s;\n}\n"), []);
    // Kasi and GCC both see this one; it is said once.
    assert_eq!(titles("leak.c", &format!("{head}int first(const char *n) {{\n    FILE *f = fopen(n, \"r\");\n    if (!f) return -1;\n    int c = fgetc(f);\n    if (c == EOF) return 0;\n    fclose(f);\n    return c;\n}}\nint main(void) {{ return first(\"a\"); }}\n")), [(4, "f is not closed when the function returns on line 7".to_string())]);
    let scan = titles("scan.c", &format!("{head}int main(void) {{\n    int n = 0;\n    scanf(\"%d\", n);\n    printf(\"%d\", n);\n    return 0;\n}}\n"));
    assert_eq!(scan, [(5, "scanf or printf gets the wrong kind of value here".to_string())]);
    let none = titles("ret.cpp", "int f(int a) {\n    if (a) return 1;\n}\nint main() { return f(1); }\n");
    assert_eq!(none.len(), 1, "{none:?}");
    assert_eq!(titles("said.c", &format!("{head}int main(void) {{\n    int n = 0;\n    scanf(\"%d\", n); // kasi: ok\n    printf(\"%d\", n);\n    return 0;\n}}\n")), []);
    // A list grown inside a function: one message, on the line that causes it, wherever GCC notices.
    let grow = titles("grow.c", &format!("{head}void add(int list[], size_t *n, int x) {{\n    int *more = realloc(list, (*n + 1) * sizeof(int));\n    if (more == NULL) return;\n    more[(*n)++] = x;\n    list = more;\n}}\nint main(void) {{\n    int *all = NULL;\n    size_t n = 0;\n    for (int i = 0; i < 3; i++) add(all, &n, i);\n    printf(\"%zu\", n);\n    return 0;\n}}\n"));
    assert!(grow.contains(&(7, "The caller of add never gets this new list".to_string())), "{grow:?}");
    assert!(grow.iter().all(|g| g.0 == 7 || g.0 == 4), "{grow:?}");
    // Only GCC's analyzer can see this one: memory for 2 numbers, 3 used, in two functions.
    let deep = titles("deep.c", &format!("{head}static void fill(int *p) {{\n    p[2] = 5;\n}}\nint main(void) {{\n    int *p = malloc(2 * sizeof(int));\n    if (p == NULL) return 1;\n    fill(p);\n    printf(\"%d\", p[0]);\n    free(p);\n    return 0;\n}}\n"));
    if !deep.iter().any(|x| x.1.contains("past the end")) {
        // Kasi's own checks work with every compiler; GCC's analyzer is a bonus that some versions lack.
        println!("::warning::GCC's analyzer did not report the overflow on this system: {deep:?}");
        assert!(cfg!(windows) || !must(), "{deep:?}");
    }
    let _ = std::fs::remove_dir_all(d);
}

/// Deleting goes through the system's own Recycle Bin, and never takes a folder.
#[test]
fn deleted_files_go_to_the_recycle_bin() {
    let d = dir("bin");
    let (f, keep) = (d.join("old é work.c"), d.join("keep.c"));
    std::fs::write(&f, "int x;\n").unwrap();
    std::fs::write(&keep, "int y;\n").unwrap();
    kasi::store::recycle(&f).unwrap();
    assert!(!f.exists() && keep.exists());
    assert!(kasi::store::recycle(&f).is_err());
    assert!(kasi::store::recycle(&d).is_err() && keep.exists());
    let _ = std::fs::remove_dir_all(d);
}

/// The prompt must stay where it is while its answer is typed, in a window much smaller than the output.
#[test]
fn the_prompt_stays_in_sight() {
    let Some(tc) = toolchain::find(None) else {
        assert!(!must(), "no compiler");
        return;
    };
    let d = dir("prompt");
    let f = d.join("menu.c");
    std::fs::write(&f, "#include <stdio.h>\nint main(void) {\n    int n, m;\n    for (int i = 1; i <= 30; i++) printf(\"line %d\\n\", i);\n    printf(\"First number: \");\n    fflush(stdout);\n    if (scanf(\"%d\", &n) != 1) return 1;\n    printf(\"Second number: \");\n    fflush(stdout);\n    if (scanf(\"%d\", &m) != 1) return 1;\n    printf(\"Sum: %d\\n\", n + m);\n    return 0;\n}\n").unwrap();
    let b = toolchain::build(&f, &tc, false, Mode::Fast);
    assert!(b.ok, "{}", b.output);
    let mut t = Term::for_programs();
    t.fit(6, 60);
    t.print(&crlf("> gcc menu.c\nBuilt in 0.4 s\n\n"));
    t.start(&b.exe, &[], &d, &toolchain::path_with(&tc), || {}).unwrap();
    let ctx = egui::Context::default();
    fn wait(t: &mut Term, ctx: &egui::Context, last: &str) -> Vec<String> {
        let t0 = Instant::now();
        loop {
            assert!(t.poll(ctx).is_none(), "it ended early: {:?}", t.text());
            let v = t.visible();
            if v.last().is_some_and(|l| l == last) {
                // Anything still on its way must not move it either.
                std::thread::sleep(Duration::from_millis(150));
                t.poll(ctx);
                return t.visible();
            }
            assert!(t0.elapsed() < Duration::from_secs(60), "waiting for {last:?}, shown: {v:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    let above = ["line 26", "line 27", "line 28", "line 29", "line 30"];
    let v = wait(&mut t, &ctx, "First number:");
    assert_eq!(v[..5], above);
    for (key, shown) in [("1", "First number: 1"), ("2", "First number: 12"), ("5", "First number: 125"), ("\x7f", "First number: 12")] {
        t.send(key.as_bytes());
        let v = wait(&mut t, &ctx, shown);
        assert_eq!(v[..5], above, "after typing {key:?}");
    }
    // The window changes size in the middle of an answer.
    t.fit(3, 9);
    assert_eq!(t.visible(), ["line 30", "First num", "ber: 12"]);
    t.fit(4, 100);
    assert_eq!(t.visible(), ["line 28", "line 29", "line 30", "First number: 12"]);
    t.send(b"\r");
    let v = wait(&mut t, &ctx, "Second number:");
    assert_eq!(v, ["line 29", "line 30", "First number: 12", "Second number:"]);
    t.send(b"30\r");
    let t0 = Instant::now();
    while t.poll(&ctx).is_none() {
        assert!(t0.elapsed() < Duration::from_secs(60));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(t.visible(), ["line 30", "First number: 12", "Second number: 30", "Sum: 42"]);
    let _ = std::fs::remove_dir_all(d);
}
/// Input typed between pressing Run and the program's start is not lost, and stopping a flood is instant.
#[test]
fn early_input_and_stopping() {
    let Some(tc) = toolchain::find(None) else { return };
    let d = dir("early");
    let ctx = egui::Context::default();
    let make = |n: &str, src: &str| {
        let f = d.join(n);
        std::fs::write(&f, src).unwrap();
        let b = toolchain::build(&f, &tc, false, Mode::Fast);
        assert!(b.ok, "{}", b.output);
        b.exe
    };
    let ask = make("ask.c", "#include <stdio.h>\nint main(void) { int n = 0; scanf(\"%d\", &n); printf(\"got %d\\n\", n * 2); return 0; }\n");
    let mut t = Term::for_programs();
    t.send(b"99");
    t.waiting = true;
    t.send(b"21\r");
    t.start(&ask, &[], &d, &toolchain::path_with(&tc), || {}).unwrap();
    let t0 = Instant::now();
    while t.poll(&ctx).is_none() {
        assert!(t0.elapsed() < Duration::from_secs(60), "{:?}", t.text());
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(t.text().contains("got 42"), "{:?}", t.text());
    let flood = make("flood.c", "#include <stdio.h>\nint main(void) { for (;;) puts(\"again and again\"); }\n");
    for _ in 0..5 {
        t.clear();
        t.start(&flood, &[], &d, &toolchain::path_with(&tc), || {}).unwrap();
        for _ in 0..20 {
            t.poll(&ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        let t0 = Instant::now();
        t.stop();
        assert!(t0.elapsed() < Duration::from_millis(500), "stopping took {:?}", t0.elapsed());
    }
    let _ = std::fs::remove_dir_all(d);
}
