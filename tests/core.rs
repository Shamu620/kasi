use kasi::buffer::*;
use kasi::complete::*;
use kasi::syntax::*;
use kasi::{lsp, store, toolchain};
use std::collections::HashMap;

fn at(text: &str) -> Buffer {
    // '|' marks the caret
    let p = text.chars().position(|c| c == '|').unwrap();
    let mut b = Buffer::new(&text.replacen('|', "", 1));
    b.set_sel(Sel::at(p));
    b
}
fn show(b: &Buffer) -> String {
    let t = b.text();
    let mut c: Vec<char> = t.chars().collect();
    c.insert(b.sel.head, '|');
    c.into_iter().collect()
}
struct Rng(u64);
impl Rng {
    fn n(&mut self, m: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % m.max(1) as u64) as usize
    }
}

/// Every command, in random order: changes must replay exactly (this is what clangd sees),
/// undo must return to the start and redo to the end.
#[test]
fn random_commands_never_corrupt_text() {
    let seed_text = "int main() {\n\tif (x) {\n        y(\"é\", 'a');\n    }\n\n    // héllo 日本\n    return 0;\n}\n";
    for seed in 1..400u64 {
        let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let mut b = Buffer::new(seed_text);
        let mut mirror = Buffer::new(seed_text);
        for _ in 0..120 {
            let n = b.len();
            match r.n(26) {
                0..=5 => b.type_text(["a", "(", ")", "{", "}", "\"", "'", " ", "é", ";", "[", "]"][r.n(12)], r.n(3) > 0),
                6 => b.newline(true),
                7 | 8 => b.backspace(r.n(4) == 0),
                9 => b.delete(r.n(4) == 0),
                10 => b.tab(),
                11 => b.outdent(),
                12 => b.toggle_comment(),
                13 => b.duplicate(),
                14 => b.delete_line(),
                15 => b.move_lines(r.n(2) == 0),
                16 => b.insert(["foo\nbar", "x\r\ny", "", "日本"][r.n(4)]),
                17 => { b.cut(); }
                18 => { b.undo(); }
                19 => { b.redo(); }
                20 => b.vertical(r.n(5) as isize - 2, r.n(2) == 0),
                21 => b.left(r.n(2) == 0, r.n(2) == 0),
                22 => b.right(r.n(2) == 0, r.n(2) == 0),
                23 => b.home(r.n(2) == 0),
                24 => b.end(r.n(2) == 0),
                _ => b.set_sel(Sel { anchor: r.n(n + 1), head: r.n(n + 1) }),
            }
            assert!(b.sel.anchor <= b.len() && b.sel.head <= b.len());
            for c in b.changes.drain(..) {
                let (s, e) = (mirror.pos(c.start_lc.0, c.start_lc.1), mirror.pos(c.end_lc.0, c.end_lc.1));
                assert_eq!((s, e), (c.start, c.old_end));
                mirror.rope.remove(s..e);
                mirror.rope.insert(s, &c.text);
            }
            assert_eq!(mirror.text(), b.text(), "seed {seed}");
            assert!(!b.text().contains('\r'));
        }
        let end = b.text();
        let mut k = 0;
        while b.undo() { k += 1 }
        assert_eq!(b.text(), seed_text, "undo, seed {seed}");
        assert!(!b.dirty());
        while k > 0 && b.redo() { k -= 1 }
        assert_eq!(b.text(), end, "redo, seed {seed}");
    }
}

#[test]
fn brackets() {
    let mut b = at("|");
    for c in "f(a[0])".chars() { b.type_text(&c.to_string(), true) }
    assert_eq!(show(&b), "f(a[0])|");
    let mut b = at("|");
    b.type_text("(", true);
    b.backspace(false);
    assert_eq!(show(&b), "|");
    // Text right after the caret: do not add a closer.
    let mut b = at("|x");
    b.type_text("(", true);
    assert_eq!(show(&b), "(|x");
    // An existing ")" we did not add is not swallowed.
    let mut b = at("(a|)");
    b.type_text(")", true);
    assert_eq!(show(&b), "(a)|)");
    // Apostrophes in words and text.
    let mut b = at("don|");
    b.type_text("'", true);
    assert_eq!(show(&b), "don'|");
    let mut b = at("// it|");
    b.type_text("(", false);
    assert_eq!(show(&b), "// it(|");
    // Wrap a selection.
    let mut b = Buffer::new("a + b");
    b.select_all();
    b.type_text("(", true);
    assert_eq!(b.text(), "(a + b)");
    assert_eq!(b.selected(), "a + b");
}
#[test]
fn enter_and_indent() {
    let mut b = at("int main() {|}");
    b.newline(true);
    assert_eq!(show(&b), "int main() {\n    |\n}");
    let mut b = at("    if (x)|");
    b.newline(true);
    assert_eq!(show(&b), "    if (x)\n    |");
    let mut b = at("{\n    if (x) {\n        a;\n        |");
    b.type_text("}", true);
    assert_eq!(show(&b), "{\n    if (x) {\n        a;\n    }|");
    let mut b = at("switch (x) {\n    case 1:|\n}");
    b.newline(true);
    assert_eq!(show(&b), "switch (x) {\n    case 1:\n        |\n}");
    let mut b = at("x ? a :|");
    b.newline(true);
    assert_eq!(show(&b), "x ? a :\n|");
    let mut b = at("        |x");
    b.backspace(false);
    assert_eq!(show(&b), "    |x");
    let mut b = at("ab|");
    b.tab();
    assert_eq!(show(&b), "ab  |");
}
#[test]
fn line_commands() {
    let mut b = at("a|\n\n  b");
    b.select_all();
    b.toggle_comment();
    assert_eq!(b.text(), "// a\n\n//   b");
    b.toggle_comment();
    assert_eq!(b.text(), "a\n\n  b");
    let mut b = at("one\ntw|o\nthree");
    b.move_lines(true);
    assert_eq!(show(&b), "one\nthree\ntw|o");
    b.move_lines(false);
    b.move_lines(false);
    assert_eq!(show(&b), "tw|o\none\nthree");
    b.duplicate();
    assert_eq!(show(&b), "two\ntw|o\none\nthree");
    b.delete_line();
    assert_eq!(b.text(), "two\none\nthree");
}
#[test]
fn undo_steps_and_dirty() {
    let mut b = at("|");
    for c in "hello world".chars() { b.type_text(&c.to_string(), true) }
    assert!(b.dirty());
    b.undo();
    assert_eq!(b.text(), "hello ");
    b.undo();
    assert_eq!(b.text(), "");
    assert!(!b.dirty());
    b.redo();
    b.mark_saved();
    assert!(!b.dirty());
    b.type_text("x", true);
    assert!(b.dirty());
    b.undo();
    assert!(!b.dirty(), "undoing back to the saved text is clean");
    b.undo();
    assert!(b.dirty());
}
#[test]
fn files_round_trip() {
    for t in ["a\r\nb\r\n", "a\nb", "\u{feff}x\r\n", "", "é\n"] {
        assert_eq!(Buffer::new(t).disk_text(), t);
    }
    let d = std::env::temp_dir().join(format!("kasi t é {}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let f = d.join("a b.c");
    store::write_atomic(&f, b"one").unwrap();
    store::write_atomic(&f, b"two").unwrap();
    assert_eq!(store::read_text(&f).unwrap(), ("two".into(), false));
    assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1, "no temp files left");
    std::fs::write(&f, [b'a', 0xE9, b'\n']).unwrap();
    let (t, l) = store::read_text(&f).unwrap();
    assert_eq!((t.as_str(), l), ("aé\n", true));
    assert_eq!(store::encode(&t, l), [b'a', 0xE9, b'\n']);
    std::fs::remove_dir_all(d).unwrap();
}
#[test]
fn find() {
    let b = Buffer::new("Foo foo food aaaa");
    assert_eq!(b.find_all("foo", false, false).len(), 3);
    assert_eq!(b.find_all("foo", true, true), [(4, 7)]);
    assert_eq!(b.find_all("aa", true, false).len(), 2);
    assert!(b.find_all("", true, false).is_empty());
}

fn toks(l: &str, cpp: bool) -> Vec<(String, Tok)> {
    let c: Vec<char> = l.chars().collect();
    lex(&c, &State::Code, cpp).0.iter().filter(|s| s.tok != Tok::Op).map(|s| (c[s.start..s.end].iter().collect(), s.tok)).collect()
}
#[test]
fn lexer() {
    use Tok::*;
    assert_eq!(toks("#include <stdio.h> // x", false).iter().map(|t| t.1).collect::<Vec<_>>(), [Preproc, Str, Comment]);
    assert_eq!(toks("0x1Fu 1'000 1e-5 .5f a-1", true).iter().filter(|t| t.1 == Number).count(), 5);
    assert_eq!(toks(r#""a\"b" 'x' "/*""#, true).iter().map(|t| t.1).collect::<Vec<_>>(), [Str; 3]);
    assert_eq!(toks("class x", false)[0].1, Plain);
    assert_eq!(toks("class x", true)[0].1, Keyword);
    let mut b = Buffer::new("/* a\nb */ int x;\nR\"q(\n)\"\n)q\" int\n#define A \\\n  1\nint y;");
    let mut l = Lexer::default();
    assert_eq!(l.line(&b, 0, true)[0].tok, Comment);
    assert_eq!(l.line(&b, 1, true)[1].tok, Type);
    assert_eq!(l.line(&b, 3, true)[0].tok, Str);
    assert_eq!(l.line(&b, 4, true)[1].tok, Type);
    assert_eq!(l.line(&b, 7, true)[0].tok, Type);
    b.edit(0, 2, "");
    l.invalidate(0);
    assert_eq!(l.line(&b, 1, true)[0].tok, Plain);
}
/// Lines re-read after edits must equal a fresh read of the whole file.
#[test]
fn lexer_incremental() {
    let mut r = Rng(77);
    let mut b = Buffer::new("int a; /* x\n y */ \"s\"\n#define Q \\\n 1\nR\"(\n)\" 'c'\n");
    let mut l = Lexer::default();
    for _ in 0..3000 {
        let p = r.n(b.len() + 1);
        let e = (p + r.n(3)).min(b.len());
        b.edit(p, e, ["/*", "*/", "\"", "\n", "\\\n", "R\"(", ")\"", "x", "//", "'", "#include <"][r.n(11)]);
        for c in b.changes.drain(..) { l.invalidate(c.start_lc.0) }
        let mut fresh = Lexer::default();
        for k in 0..b.lines() { assert_eq!(l.line(&b, k, true), fresh.line(&b, k, true)) }
        let q = r.n(b.len() + 1);
        l.context(&b, q, true);
        l.matching(&b, q, true);
        let pl = place(&b, &mut l, q, true);
        instant(&b, &mut l, q, true, &pl);
        if b.len() > 400 { b.edit(0, 300, "") }
    }
}
#[test]
fn context_and_matching() {
    let mut l = Lexer::default();
    let mut ctx = |t: &str| { let b = at(t); l.invalidate(0); l = Lexer::default(); l.context(&b, b.sel.head, true) };
    assert_eq!(ctx("// a|"), Tok::Comment);
    assert_eq!(ctx("\"a|\""), Tok::Str);
    assert_eq!(ctx("\"a\"|"), Tok::Plain);
    assert_eq!(ctx("\"a|"), Tok::Str);
    assert_eq!(ctx("/* a */|"), Tok::Plain);
    assert_eq!(ctx("/* a|"), Tok::Comment);
    assert_eq!(ctx("/* a\n b|\n*/"), Tok::Comment);
    let b = at("f(\")\", (a), b)|");
    assert_eq!(Lexer::default().matching(&b, b.sel.head, true), Some((13, 1)));
    let b = at("|{\n // }\n '}' \n}");
    assert_eq!(Lexer::default().matching(&b, 0, true).unwrap().1, b.len() - 1);
}

#[test]
fn fuzzy_rules() {
    let ok = |p: &str, c: &str| fuzzy(p, c).map(|x| x.0);
    assert!(ok("pf", "printf").is_some());
    assert!(ok("pb", "push_back").unwrap() > ok("pb", "cpp_blob").unwrap_or(0.0));
    assert!(ok("rint", "printf").is_none(), "must start at the start of a word");
    assert!(ok("back", "push_back").is_some());
    assert!(ok("gn", "getName").is_some());
    assert!(ok("pri", "printf").unwrap() > ok("pri", "perror_init").unwrap_or(0.0));
    assert!(ok("size", "size").unwrap() > ok("size", "size_t").unwrap());
    assert!(ok("str", "string").unwrap() > ok("str", "ostream").unwrap_or(0.0));
    assert_eq!(fuzzy("pb", "push_back").unwrap().1, [0, 5]);
    assert!(ok("xyz", "x").is_none());
}
fn complete(t: &str, cpp: bool) -> (Buffer, Place, Vec<Ranked>) {
    let b = at(t);
    let mut l = Lexer::default();
    let pl = place(&b, &mut l, b.sel.head, cpp);
    let its = instant(&b, &mut l, b.sel.head, cpp, &pl);
    let s = match pl { Place::Word(s) | Place::Member(s) | Place::Include(s) | Place::Directive(s) => s, Place::No => b.sel.head };
    let r = rank(&its, &b.slice(s, b.sel.head), &HashMap::new());
    (b, pl, r)
}
#[test]
fn places() {
    let p = |t: &str| complete(t, true).1;
    assert_eq!(p("ab|"), Place::Word(0));
    assert!(matches!(p("a.b|"), Place::Member(2)));
    assert!(matches!(p("a->|"), Place::Member(3)));
    assert!(matches!(p("std::ve|"), Place::Member(5)));
    assert!(matches!(p("#include <sys/ti|"), Place::Include(14)));
    assert!(matches!(p("#include \"my|\""), Place::Include(10)));
    assert!(matches!(p("#inc|"), Place::Directive(1)));
    for t in ["// ab|", "\"ab|\"", "3.|", "0x1f|", "f(...|", "12|", "#include <a>|"] { assert_eq!(p(t), Place::No, "{t}") }
}
fn pick(t: &str, name: &str, source: Source, cpp: bool) -> (Buffer, Applied) {
    let (mut b, pl, r) = complete(t, cpp);
    let it = r.iter().find(|r| r.item.name == name && r.item.source == source).unwrap_or_else(|| panic!("{name} missing for {t}")).item.clone();
    let s = match pl { Place::Word(s) | Place::Member(s) | Place::Include(s) | Place::Directive(s) => s, Place::No => 0 };
    let a = accept(&mut b, &it, s, false);
    (b, a)
}
#[test]
fn snippets_and_postfix() {
    let (b, a) = pick("void f() {\n    fori|\n}", "fori", Source::Snippet, true);
    assert_eq!(b.text(), "void f() {\n    for (int i = 0; i < n; i++) {\n        \n    }\n}");
    assert_eq!(b.selected(), "n");
    assert_eq!(a.stops.len(), 2);
    assert_eq!(b.lc(a.stops[1][0].0), (2, 8));
    let pf = |t, n, c| show(&pick(t, n, Source::Postfix, c).0);
    assert_eq!(pf("    x > 0 && ok.not|", "not", true), "    x > 0 && !ok|");
    assert_eq!(pf("    (a > b).if|", "if", true), "    if (a > b) {\n        |\n    }");
    assert_eq!(pf("    v.size().fori|", "fori", true), "    for (int i = 0; i < v.size(); i++) {\n        |\n    }");
    assert_eq!(pf("    p->a[i].return|", "return", true), "    return p->a[i];|");
    let (b, _) = pick("    n.printf|", "printf", Source::Postfix, false);
    assert_eq!(b.text(), "    printf(\"%d\\n\", n);");
    assert_eq!(b.selected(), "%d");
    let (mut b, _) = pick("    arr.for|", "for", Source::Postfix, false);
    assert!(b.text().starts_with("    for (size_t i = 0; i < sizeof(arr) / sizeof(arr[0]); i++) {"));
    b.undo();
    assert_eq!(b.text(), "    arr.for", "one undo takes the whole thing back");
    let (_, a) = pick("cla|", "class", Source::Snippet, true);
    assert_eq!(a.stops[0].len(), 2, "class name and constructor");
}
#[test]
fn server_items() {
    let v = serde_json::json!({"items":[
        {"label":"push_back(const int &x)","filterText":"push_back","insertTextFormat":2,"kind":2,"score":0.94,"detail":"void",
         "textEdit":{"newText":"push_back($0)","range":{"start":{"line":0,"character":2},"end":{"line":0,"character":3}}}},
        {"label":"push_back(int &&x)","filterText":"push_back","insertTextFormat":2,"kind":2,"score":0.94,"detail":"void",
         "textEdit":{"newText":"push_back($0)","range":{"start":{"line":0,"character":2},"end":{"line":0,"character":3}}}},
        {"label":"pointer","filterText":"pointer","kind":7,"score":0.94,"detail":"x",
         "textEdit":{"newText":"pointer","range":{"start":{"line":0,"character":2},"end":{"line":0,"character":3}}}}]});
    let its = from_server(&v);
    let r = rank(&its, "p", &HashMap::new());
    assert_eq!((r[0].item.name.as_str(), r[0].overloads, r[0].item.sig.as_str()), ("push_back", 1, "(const int &x)"));
    // Letters typed since the request are replaced too.
    let mut b = at("v.pus|");
    accept(&mut b, &r[0].item, 2, false);
    assert_eq!(show(&b), "v.push_back(|)");
    // "." becomes "->" with an extra edit on the same line; an include lands above.
    let mut it = its[2].clone();
    it.range = Some([1, 2, 1, 2]);
    it.extra = vec![([1, 1, 1, 2], "->".into()), ([0, 0, 0, 0], "#include <x>\n".into())];
    let mut b = at("int a;\np.|");
    accept(&mut b, &it, 9, false);
    assert_eq!(show(&b), "#include <x>\nint a;\np->pointer|");
    b.undo();
    assert_eq!(show(&b), "int a;\np.|");
}
#[test]
fn uris() {
    for (p, u) in [("C:\\My Code\\a+b#1.cpp", "file:///C:/My%20Code/a%2Bb%231.cpp"), ("/tmp/é x/100%.c", "file:///tmp/%C3%A9%20x/100%25.c")] {
        assert_eq!(lsp::to_uri(p), u);
        assert_eq!(lsp::from_uri(u).unwrap(), p);
    }
    assert_eq!(lsp::from_uri("file:///c%3A/x.c").unwrap(), "c:\\x.c");
    assert!(lsp::same_path("C:\\X\\a.c", "c:/x/A.c"));
}
#[test]
fn compiler_messages() {
    let p = toolchain::parse_problems("C:\\a b\\m.c: In function 'main':\nC:\\a b\\m.c:3:5: error: 'x' undeclared\n/t/a.cpp:10:2: warning: unused\ncollect2.exe: error: ld returned 1\n");
    assert_eq!(p.len(), 2);
    assert_eq!((p[0].file.as_str(), p[0].line, p[0].col, p[0].error), ("C:\\a b\\m.c", 3, 5, true));
    assert!(!p[1].error);
}
#[test]
fn backups() {
    let d = std::env::temp_dir().join(format!("kasi-b-{}", std::process::id()));
    std::fs::create_dir_all(d.join("backup")).unwrap();
    let b = store::Backup { pid: 1, id: 2, path: None, cpp: true, text: "x".into() };
    b.save(&d);
    assert!(store::Backup::recover(&d, |_| true).is_empty());
    assert_eq!(store::Backup::recover(&d, |_| false), [b]);
    store::Backup::remove(&d, 1, 2);
    assert!(store::Backup::recover(&d, |_| false).is_empty());
    std::fs::remove_dir_all(d).unwrap();
}
#[test]
fn big_file_is_quick() {
    let text = "static int value_name(int a) { return a + 1; } // note\n".repeat(100_000);
    let mut b = Buffer::new(&text);
    let mut l = Lexer::default();
    let t = std::time::Instant::now();
    l.line(&b, 99_000, true);
    let first = t.elapsed();
    let p = b.pos(50_000, 30);
    b.set_sel(Sel::at(p));
    let t = std::time::Instant::now();
    for _ in 0..200 {
        b.type_text("q", true);
        l.invalidate(50_000);
        for k in 49_980..50_040 { l.line(&b, k, true); }
    }
    let key = t.elapsed() / 200;
    let t = std::time::Instant::now();
    let pl = place(&b, &mut l, b.sel.head, true);
    let its = instant(&b, &mut l, b.sel.head, true, &pl);
    rank(&its, "q", &HashMap::new());
    println!("100k lines: first full read {first:?}, per key {key:?}, instant suggestions {:?}", t.elapsed());
    assert!(key.as_millis() < 20);
}

#[test]
fn std_names_bring_their_header() {
    let (b, _) = pick("#include <vector>\nint main() {\n    so|\n}", "sort", Source::Std, true);
    assert_eq!(show(&b), "#include <vector>\n#include <algorithm>\nint main() {\n    std::sort(|)\n}");
    let (b, _) = pick("int main() {\n    co|\n}", "cout", Source::Std, true);
    assert_eq!(show(&b), "#include <iostream>\n\nint main() {\n    std::cout|\n}");
    let (b, _) = pick("#include <iostream>\nusing namespace std;\nint main() {\n    co|\n}", "cout", Source::Std, true);
    assert_eq!(show(&b), "#include <iostream>\nusing namespace std;\nint main() {\n    cout|\n}");
    assert_eq!(complete("int main() {\n    pb|", true).2.iter().filter(|r| r.item.source == Source::Std).count(), 0);
}
#[test]
fn short_patterns_do_not_match_by_accident() {
    let v = serde_json::json!({"items":[{"label":"SCNo8","kind":21,"score":0.9},{"label":"printf","kind":3,"score":0.5},{"label":"pop_back","kind":2,"score":0.9},{"label":"push_back","kind":2,"score":0.9}]});
    let it = from_server(&v);
    let names = |p: &str| rank(&it, p, &HashMap::new()).iter().map(|r| r.item.name.clone()).collect::<Vec<_>>();
    assert_eq!(names("pf"), ["printf"]);
    assert_eq!(names("pb"), ["push_back", "pop_back"]);
    assert_eq!(names("so"), Vec::<String>::new());
}

#[test]
fn undo_history_is_bounded() {
    let mut b = Buffer::new("x");
    for _ in 0..25_000 { b.insert("y"); b.changes.clear() }
    let mut n = 0;
    while b.undo() { n += 1; b.changes.clear() }
    assert!(n <= 10_000);
    assert!(b.dirty(), "history was cut, so this is not the saved text");
}

#[test]
fn names_for_new_files() {
    assert_eq!(store::with_ext("sum", "c"), "sum.c");
    assert_eq!(store::with_ext(" sum.cpp ", "c"), "sum.cpp");
    assert_eq!(store::with_ext("v1.2", "c"), "v1.2.c");
    assert_eq!(store::with_ext("sum.", "txt"), "sum.txt");
    assert!(store::name_problem(&store::with_ext("a.h", "c")).is_some(), "not a.h.c");
    for bad in ["", "a/b.c", "..\\x.c", "CON.c", "com1.cpp", "a?.c", ".c", "a:b.c"] { assert!(store::name_problem(bad).is_some(), "{bad}") }
    for ok in ["sum.c", "my file.cpp", "arrays_task3.c", "console.c", "é.txt", "v1.2.c"] { assert!(store::name_problem(ok).is_none(), "{ok}") }
}
#[test]
fn leftover_databases_are_ignored() {
    let d = std::env::temp_dir().join(format!("kasi-db-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let f = d.join("a.c");
    let put = |file: &str, gcc: &str| std::fs::write(d.join("compile_commands.json"), serde_json::json!([{"directory": d.to_string_lossy(), "file": file, "arguments": [gcc, "a.c"]}]).to_string()).unwrap();
    assert!(!toolchain::has_database(&f));
    put("other.c", "gcc");
    assert!(!toolchain::has_database(&f), "does not mention this file");
    put("a.c", "gcc");
    assert!(toolchain::has_database(&f));
    put("a.c", d.join("gone").join("gcc").to_str().unwrap());
    assert!(!toolchain::has_database(&f), "its compiler is gone");
    std::fs::write(d.join("compile_commands.json"), "not json").unwrap();
    assert!(!toolchain::has_database(&f));
    std::fs::remove_dir_all(d).unwrap();
}

#[test]
fn only_c_cpp_and_text() {
    let d = std::env::temp_dir().join(format!("kasi-only-{}", std::process::id()));
    std::fs::create_dir_all(d.join("obj/Debug")).unwrap();
    std::fs::create_dir_all(d.join("notes/deep")).unwrap();
    std::fs::write(d.join("obj/Debug/a.o"), "").unwrap();
    std::fs::write(d.join("notes/deep/n.TXT"), "").unwrap();
    for (n, ok) in [("a.c", true), ("a.CPP", true), ("a.txt", true), ("a.h", false), ("a.exe", false), ("a", false), ("a.json", false), ("a.c.bak", false)] {
        assert_eq!(store::allowed(std::path::Path::new(n)), ok, "{n}");
    }
    assert!(!store::worth_showing(&d.join("obj"), &mut 3000));
    assert!(store::worth_showing(&d.join("notes"), &mut 3000));
    std::fs::remove_dir_all(d).unwrap();
}

#[test]
fn formatting_keeps_four_spaces() {
    let two = "int f(int a) {\n  if (a) {\n    return 1;\n  }\n  if (a)\n    g();\n  int x = first +\n          second;\n  call(one,\n       two);\n  switch (a) {\n  case 1:\n    break;\n  }\n  int t[] = {\n      1,\n      2,\n  };\n  /* a\n     b */\n}\n#define A \\\n  1\n\nenum E {\n  P,\n  Q\n};";
    let four = "int f(int a) {\n    if (a) {\n        return 1;\n    }\n    if (a)\n        g();\n    int x = first +\n            second;\n    call(one,\n         two);\n    switch (a) {\n    case 1:\n        break;\n    }\n    int t[] = {\n        1,\n        2,\n    };\n    /* a\n       b */\n}\n#define A \\\n  1\n\nenum E {\n    P,\n    Q\n};";
    assert_eq!(widen(two, false, false), four);
    assert!(widen("{\n  a;\n}", false, true).contains("\n\ta;"));
    let mut b = at("int main(void){\nint a=1;\nreturn a|;}");
    b.replace_middle("int main(void) {\n    int a = 1;\n    return a;\n}");
    assert_eq!(show(&b), "int main(void) {\n    int a = 1;\n    return a|;\n}");
    b.undo();
    assert_eq!(show(&b), "int main(void){\nint a=1;\nreturn a|;}");
}
#[test]
fn replacing_the_middle_never_corrupts() {
    let mut r = Rng(41);
    for _ in 0..3000 {
        let mut mk = |n: usize| (0..r.n(n)).map(|_| ['a', 'b', ' ', '\n', 'é'][r.n(5)]).collect::<String>();
        let (x, y) = (mk(12), mk(12));
        let mut b = Buffer::new(&x);
        b.set_sel(Sel::at(r.n(b.len() + 1)));
        b.replace_middle(&y);
        assert_eq!(b.text(), y);
        b.undo();
        assert_eq!(b.text(), x);
    }
}
