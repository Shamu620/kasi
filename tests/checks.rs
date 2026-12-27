//! Each case is a small program and what must be said about it. "Nothing" matters as much as the rest.
use kasi::checks::{Kind::*, Kind, check};

fn got(src: &str, cpp: bool) -> Vec<(usize, Kind)> {
    check(src, cpp).iter().map(|c| (c.line + 1, c.kind)).collect()
}
#[track_caller]
fn body(b: &str, want: &[(usize, Kind)]) {
    // Line 1 is the line after the opening brace.
    let g: Vec<_> = got(&format!("int work(int n, const char *name) {{\n{b}\n}}"), false).iter().map(|x| (x.0 - 1, x.1)).collect();
    assert_eq!(g, want, "\n{b}");
}
#[track_caller]
fn quiet(src: &str, cpp: bool) {
    let c = check(src, cpp);
    assert!(c.is_empty(), "{c:#?}\n{src}");
}

#[test]
fn files_left_open() {
    body("FILE *f = fopen(name, \"w\");\nif (f == NULL) return 1;\nfprintf(f, \"x\");\nreturn 0;", &[(1, FileLeak)]);
    body("FILE *f;\nf = fopen(name, \"w\");\nif (!f) return 1;\nfputs(\"x\", f);", &[(2, FileLeak)]);
    body("FILE *f = fopen(name, \"r\");\nif (!f) return -1;\nint c = fgetc(f);\nif (c == EOF) return 0;\nfclose(f);\nreturn 1;", &[(1, FileLeak)]);
    body("FILE *f;\nif ((f = fopen(name, \"r\")) == NULL) return 1;\nreturn fgetc(f);", &[(2, FileLeak)]);
    body("FILE *a = fopen(name, \"r\"), *b = fopen(\"o\", \"w\");\nif (!a || !b) return 1;\nfputc(fgetc(a), b);\nfclose(a);\nreturn 0;", &[(1, FileLeak)]);
    body("FILE *f = fopen(name, \"r\");\nif (f != NULL) {\n  fgetc(f);\n}\nreturn 0;", &[(1, FileLeak)]);
    body("for (int i = 0; i < n; i++) {\n  FILE *f = fopen(name, \"a\");\n  if (f) fputc('x', f);\n}\nreturn 0;", &[(2, FileLeak)]);
    body("fopen(name, \"w\");\nreturn 0;", &[(1, FileLeak)]);
    let main = "#include <stdio.h>\nint main(void) {\n    FILE *f = fopen(\"notes.txt\", \"r\");\n    if (f == NULL) return 1;\n    char line[100];\n    while (fgets(line, sizeof line, f)) printf(\"%s\", line);\n    return 0;\n}\n";
    let c = check(main, false);
    assert_eq!((c.len(), c[0].line, c[0].cols), (1, 2, (10, 11)));
    assert_eq!(c[0].title, "f is opened but never closed");
    assert!(c[0].help.contains("fclose(f);"));
}
#[test]
fn memory_never_freed() {
    body("int *p = malloc(n * sizeof(int));\nif (p == NULL) return 1;\np[0] = 1;\nreturn p[0];", &[(1, MemoryLeak)]);
    body("int *p = (int *)calloc(n, sizeof *p);\nif (!p) return 1;\nif (n > 5) return 2;\nfree(p);\nreturn 0;", &[(1, MemoryLeak)]);
    body("char *s = strdup(name);\nprintf(\"%s\", s);\nreturn 0;", &[(1, MemoryLeak)]);
    body("int **m = malloc(n * sizeof(int *));\nfor (int i = 0; i < n; i++) m[i] = malloc(4);\nm[0][0] = 1;\nfree(m);\nreturn 0;", &[(2, MemoryLeak)]);
    body("int *p = malloc(4);\np = malloc(8);\nfree(p);\nreturn 0;", &[(1, Lost)]);
    body("int *p = malloc(4);\nif (!p) return 1;\np = NULL;\nreturn 0;", &[(1, Lost)]);
    body("while (n--) {\n  int *p = malloc(4);\n  *p = n;\n}\nreturn 0;", &[(2, MemoryLeak)]);
    body("int *p = malloc(8);\nif (!p) return 1;\nscanf(\"%d\", &p[1]);\nreturn p[1];", &[(1, MemoryLeak)]);
    // Storing into a parameter never reaches the caller.
    assert_eq!(got("void make(int *p) {\n    p = malloc(4);\n}", false), [(2, MemoryLeak)]);
}
#[test]
fn used_or_released_wrongly() {
    body("int *p = malloc(4);\nif (!p) return 1;\nfree(p);\nreturn p[0];", &[(4, UseAfter)]);
    body("int *p = malloc(4);\nfree(p);\nfree(p);\nreturn 0;", &[(3, Twice)]);
    body("FILE *f = fopen(name, \"r\");\nif (!f) return 1;\nfclose(f);\nfgetc(f);\nreturn 0;", &[(4, UseAfter)]);
    body("FILE *f = fopen(name, \"r\");\nif (!f) return 1;\nfree(f);\nreturn 0;", &[(3, Mismatch)]);
    body("FILE *f = fopen(name, \"r\");\nint c = fgetc(f);\nfclose(f);\nreturn c;", &[(1, Unchecked)]);
    assert_eq!(got("int main() {\n  int *p = new int[4];\n  p[0] = 1;\n  delete p;\n}", true), [(4, Mismatch)]);
    assert_eq!(got("int main() {\n  int *p = new int[3]{1, 2, 3};\n  std::cout << p[0];\n}", true), [(2, MemoryLeak)]);
    assert_eq!(got("int main() {\n  char **p = new char *[3]{};\n  std::cout << p[0];\n}", true), [(2, MemoryLeak)]);
    assert_eq!(got("int main() {\n  auto *p = new int(4);\n  std::cout << *p;\n}", true), [(2, MemoryLeak)]);
}
#[test]
fn correct_programs_are_left_alone() {
    let bodies = [
        "FILE *f = fopen(name, \"r\");\nif (f == NULL) { perror(\"x\"); return 1; }\nfgetc(f);\nfclose(f);\nreturn 0;",
        "FILE *f = fopen(name, \"r\");\nif (f) { fgetc(f); fclose(f); }\nreturn 0;",
        "FILE *f = fopen(name, \"r\");\nif (f == NULL) return 1;\nif (n) { fclose(f); return 2; }\nfclose(f);\nreturn 0;",
        "FILE *f = NULL;\nif (n) f = fopen(name, \"r\");\nif (f != NULL) fclose(f);\nreturn 0;",
        "FILE *a = fopen(name, \"r\");\nif (!a) return 1;\nFILE *b = fopen(name, \"w\");\nif (!b) { fclose(a); return 1; }\nint c;\nwhile ((c = fgetc(a)) != EOF) fputc(c, b);\nfclose(a);\nfclose(b);\nreturn 0;",
        "FILE *f = fopen(name, \"r\");\nif (!f) return 1;\nregister_file(f);\nreturn 0;",
        "FILE *f = fopen(name, \"r\");\nif (!f) return 1;\nif (n == 1) fclose(f);\nelse if (n == 2) fclose(f);\nelse { fclose(f); }\nreturn 0;",
        "FILE *f = fopen(name, \"r\");\nif (!f) return 1;\nswitch (n) { case 1: fgetc(f); break; default: break; }\nfclose(f);\nreturn 0;",
        "FILE *f = fopen(name, \"r\");\nif (!f) goto end;\nfgetc(f);\nfclose(f);\nend:\nreturn 0;",
        "FILE *f = fopen(name, \"r\");\nif (!f) exit(1);\nif (n) exit(2);\nfclose(f);\nreturn 0;",
        "FILE *f = fopen(name, \"r\");\nint ok = f != NULL;\nif (ok) { fgetc(f); fclose(f); }\nreturn 0;",
        "FILE *f;\ndo { f = fopen(name, \"r\"); } while (f == NULL);\nfclose(f);\nreturn 0;",
        "FILE *f;\nwhile ((f = fopen(name, \"r\")) == NULL) { printf(\"again\"); }\nfclose(f);\nreturn 0;",
        "while (1) {\n FILE *f = fopen(name, \"r\");\n if (!f) break;\n fgetc(f);\n fclose(f);\n}\nreturn 0;",
        "for (int i = 0; i < n; i++) {\n FILE *f = fopen(name, \"r\");\n if (f == NULL) continue;\n fclose(f);\n}\nreturn 0;",
        "static FILE *log;\nlog = fopen(name, \"w\");\nreturn 0;",
        "log_file = fopen(name, \"w\");\nreturn 0;",
        "int *p = malloc(4);\nif (p == NULL) return 1;\nint *q = realloc(p, 8);\nif (q == NULL) { free(p); return 1; }\np = q;\nfree(p);\nreturn 0;",
        "int *p = malloc(4);\np = realloc(p, 8);\nfree(p);\nreturn 0;",
        "int *p = malloc(4), *q = malloc(4);\nif (p == NULL || q == NULL) { free(p); free(q); return 1; }\nfree(p);\nfree(q);\nreturn 0;",
        "int **m = malloc(n * sizeof(int *));\nfor (int i = 0; i < n; i++) { m[i] = malloc(4); if (!m[i]) exit(1); }\nfor (int i = 0; i < n; i++) { free(m[i]); }\nfree(m);\nreturn 0;",
        "char *names[10];\nfor (int i = 0; i < 10; i++) names[i] = strdup(name);\nfor (int i = 0; i < 10; i++) free(names[i]);\nreturn 0;",
        "struct Node *a = malloc(sizeof(struct Node));\na->next = head;\nhead = a;\nreturn 0;",
        "struct Node *a = malloc(sizeof *a);\nlist->first = a;\nreturn 0;",
        "struct P s;\ns.name = malloc(n);\nfree(s.name);\nreturn 0;",
        "int *p = malloc(4);\nint *all[] = {p};\nuse(all);\nreturn 0;",
        "int *p = malloc(4);\nkeep(&p);\nreturn 0;",
        "int *p = n ? malloc(4) : NULL;\nfree(p);\nreturn 0;",
        "int *p = malloc(4);\nfree(p);\np = malloc(8);\nfree(p);\nreturn 0;",
        "int *p = malloc(4);\nif (p) { free(p); p = NULL; }\nif (p) p[0] = 1;\nreturn 0;",
        "#ifdef A\nFILE *f = fopen(name, \"r\");\n#else\nFILE *f = fopen(name, \"rb\");\n#endif\nif (!f) return 1;\nfclose(f);\nreturn 0;",
        "FILE *f = fopen(name, \"r\"); // kasi: ok\nif (!f) return 1;\nreturn 0;",
        "struct box *b = malloc(sizeof *b);\nif (!b) return 1;\n*out = &b->inside;\nreturn 0;",
        "int *p = malloc(8);\nif (!p) return 1;\nlast = &p[1];\nreturn 0;",
        "FILE *f = fopen(name, \"w\");\nif (!f) return 1;\nfor (int i = 0; i < n; i++) {\n FILE *f = popen(\"ls\", \"r\");\n if (f) pclose(f);\n}\nfclose(f);\nreturn 0;",
        "FILE *f = fopen(name, \"r\");\nassert(f);\nfgetc(f);\nfclose(f);\nreturn 0;",
        "FILE *f = fopen(name, \"r\");\nint bad = f == NULL;\nif (bad) return 1;\nfclose(f);\nreturn 0;",
        "int ok = 1;\nFILE *f = fopen(name, \"r\");\nif (!f) ok = 0;\nif (!ok) return 1;\nfclose(f);\nreturn 0;",
        "node *a = malloc(8);\nwhile (n) {\n if (n == 3) { head->next = a; return 0; }\n n--;\n}\nreturn 0;",
        "printf(\"fopen(\\\"x\\\")\"); // f = fopen(name)\nreturn 0;",
        "return fclose(fopen(name, \"w\"));",
        "FILE *in = n > 1 ? fopen(name, \"r\") : stdin;\nif (!in) return 1;\nfgetc(in);\nif (in != stdin) fclose(in);\nreturn 0;",
    ];
    for b in bodies {
        quiet(&format!("int work(int n, const char *name) {{\n{b}\n}}"), false);
        quiet(&format!("int work(int n, const char *name) {{\n{b}\n}}"), true);
    }
    quiet("int *make(int n) {\n int *p = malloc(n);\n if (!p) return NULL;\n p[0] = 1;\n return p;\n}", false);
    quiet("int *make(int n) {\n int *p = malloc(n);\n return (int *)p;\n}", false);
    quiet("void make(int **out) {\n *out = malloc(4);\n}", false);
    quiet("void make(int **out) {\n int *p = malloc(4);\n *out = p;\n}", false);
    quiet("int main() {\n std::unique_ptr<int> p(new int(3));\n auto q = std::make_unique<int>(4);\n std::ifstream f(\"x\");\n}", true);
    quiet("struct A { int *d; A() : d(new int[4]) { d[0] = 1; } ~A() { delete[] d; } void set() { d = new int[2]; } };", true);
    quiet("void make(int *&p) {\n p = new int(3);\n}", true);
    quiet("int main() {\n Node *n = new Node();\n tree.insert(n);\n Button *b = new Button(parent);\n show(b);\n}", true);
    quiet("int main() {\n int *p = new int(3);\n auto f = [&]() { delete p; };\n f();\n}", true);
    quiet("int main() {\n int *p = new int(3);\n std::thread t([p] { delete p; });\n t.join();\n}", true);
    // main stops early on an error: the system cleans up.
    quiet("int main(void) {\n int *p = malloc(4);\n if (!p) return 1;\n FILE *f = fopen(\"x\", \"r\");\n if (!f) return 1;\n fclose(f);\n free(p);\n return 0;\n}", false);
}
/// A list that grows inside a function: the caller's pointer never changes.
#[test]
fn lists_grown_in_a_function() {
    let add = |sig: &str, end: &str| format!("{sig} {{\n    int *more = realloc(list, (*n + 1) * sizeof(int));\n    if (more == NULL) {{\n        return{};\n    }} else {{\n        more[*n] = x;\n        (*n)++;\n    }}\n    {end}\n}}", if sig.starts_with("int") { " 0" } else { "" });
    for sig in ["void add(int list[], size_t *n, int x)", "void add(int *list, size_t *n, int x)"] {
        for end in ["list = more;", "list = more;\n    printf(\"%d\", list[0]);"] {
            let c = check(&add(sig, end), false);
            assert_eq!(c.iter().map(|c| (c.line + 1, c.cols, c.kind)).collect::<Vec<_>>(), [(9, (4, 8), MemoryLeak)], "{c:#?}");
            assert_eq!((c[0].title.as_str(), c[0].was.as_str()), ("The caller of add never gets this new list", "more"));
        }
    }
    assert_eq!(got("void grow(int *p, int n) {\n    p = realloc(p, n);\n}", false), [(2, MemoryLeak)]);
    // The right ways to do it, and a list that belongs to the function after all.
    quiet(&add("int *add(int *list, size_t *n, int x)", "list = more;\n    return list;"), false);
    quiet(&add("int *add(int *list, size_t *n, int x)", "return more;"), false);
    quiet(&add("void add(int *list, size_t *n, int x)", "list = more;\n    free(list);"), false);
    quiet(&add("void add(int *list, size_t *n, int x)", "list = more;\n    free(more);"), false);
    quiet(&add("void add(int *list, size_t *n, int x)", "list = more;\n    keep(more);"), false);
    quiet(&add("void add(int *list, size_t *n, int x)", "list = more;\n    all.list = list;"), false);
    quiet(&add("void add(int *&list, size_t *n, int x)", "list = more;"), true);
    quiet("void add(int **list, size_t *n, int x) {\n    int *more = realloc(*list, (*n + 1) * sizeof(int));\n    if (more == NULL) return;\n    more[(*n)++] = x;\n    *list = more;\n}", false);
    quiet("int *grow(int *p, int n) {\n    p = realloc(p, n);\n    return p;\n}", false);
    quiet("void name(std::string s) {\n    char *b = strdup(\"x\");\n    s = b;\n    free(b);\n}", true);
}
/// GCC may notice a leak at the end of a function that has nothing to do with it.
#[test]
fn gccs_leaks_are_shown_where_the_memory_came_from() {
    use kasi::toolchain::parse_analysis;
    let far = "C:\\w\\a.c: In function 'read_number':\nC:\\w\\a.c:62:1: warning: leak of 's.scores' [CWE-401] [-Wanalyzer-malloc-leak]\nC:\\w\\a.c:118:13: note: (1) calling 'add_student' from 'main'\nC:\\w\\a.c:70:23: note: (2) allocated here\nC:\\w\\a.c:82:25: note: (3) allocated here\nC:\\w\\a.c:62:1: note: (4) 's.scores' leaks here; was allocated at (2)\nC:\\w\\a.c:9:5: warning: double-'free' of 'p' [CWE-415] [-Wanalyzer-double-free]\nC:\\w\\a.c:8:5: note: (1) first 'free' here\n";
    let p = parse_analysis(far);
    assert_eq!(p.iter().map(|p| (p.file.as_str(), p.line, p.col)).collect::<Vec<_>>(), [("C:\\w\\a.c", 70, 23), ("C:\\w\\a.c", 9, 5)]);
    // Nothing says where it came from: better quiet than wrong.
    assert!(parse_analysis("a.c:62:1: warning: leak of 'p' [CWE-401] [-Wanalyzer-malloc-leak]\na.c:62:1: note: (1) 'p' leaks here\n").is_empty());
}
#[test]
fn helper_functions_are_read_too() {
    let show = "void show(FILE *f) {\n    int c;\n    while ((c = fgetc(f)) != EOF) putchar(c);\n}\n";
    let end = "void finish(FILE *f) {\n    fclose(f);\n}\n";
    let main = |h: &str| format!("int main(void) {{\n    FILE *f = fopen(\"a\", \"r\");\n    if (!f) return 1;\n    {h}(f);\n    return 0;\n}}\n");
    assert_eq!(got(&format!("{show}{}", main("show")), false), [(6, FileLeak)]);
    quiet(&format!("{end}{}", main("finish")), false);
    quiet(&main("unknown"), false);
}
#[test]
fn unfinished_code_is_not_judged() {
    quiet("int main(void) {\n    FILE *f = fopen(\"a\", \"r\");\n    if (!f) {\n", false);
    quiet("int main(void) {\n    FILE *f = fopen(\"a\", ", false);
}
/// Any text at all: never panic, never hang.
#[test]
fn survives_anything() {
    let bits = ["FILE *f = ", "fopen(\"a\", \"r\")", "malloc(4)", ";", "{", "}", "(", ")", "[", "]", "if", "else", "while", "do", "for", "switch", "case 1:", "return", "f", "p", "p = ", "free(p)", "fclose(f)", "\n", "*", "&", "=", "==", "NULL", "int x() ", "->", ",", "new int", "delete ", "#if\n", "try", "catch", "break;", "goto a;", "a:", "\"", "'", "//", "/*", "*/", "<", ">", "::", "!", "&&", "||", "~", "é"];
    let mut r = 88172645463325252u64;
    let mut n = |m: usize| { r ^= r << 13; r ^= r >> 7; r ^= r << 17; (r % m as u64) as usize };
    for _ in 0..60_000 {
        let k = n(40);
        let mut s = String::from("int f(int *p) {");
        // Mostly balanced, so the deeper parts are reached.
        let mut open = vec![];
        for _ in 0..k {
            let b = bits[n(bits.len())];
            match b {
                "{" => open.push("}"), "(" => open.push(")"), "[" => open.push("]"),
                "}" | ")" | "]" => { if let Some(c) = open.pop() { s.push_str(c); } continue }
                _ => {}
            }
            s.push_str(b);
            s.push(' ');
        }
        while let Some(c) = open.pop() { s.push_str(c) }
        s.push('}');
        check(&s, n(2) == 0);
    }
}
