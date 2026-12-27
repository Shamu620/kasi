//! Finds the mistakes that hurt but still compile: files never closed, memory never freed, and use after either.
//! It follows each path through a function. When code is too clever to follow, it says nothing:
//! a warning that is often wrong soon gets ignored, along with the right ones.
use crate::syntax::{State as LexState, Tok, lex};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    FileLeak,
    MemoryLeak,
    UseAfter,
    Twice,
    Mismatch,
    Lost,
    Unchecked,
    /// Reported by the compiler or clangd.
    Compiler,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Critical {
    pub line: usize,
    /// Columns to underline, in chars.
    pub cols: (usize, usize),
    pub kind: Kind,
    pub var: String,
    /// Another name for the same memory, as the compiler may call it.
    pub was: String,
    /// One short line.
    pub title: String,
    /// Why it matters and what to do.
    pub help: String,
}

#[derive(Clone, Debug)]
struct T {
    s: String,
    line: usize,
    col: usize,
    /// A name (not a keyword, number or string).
    name: bool,
}

/// What each "#define" in the file mentions.
type Macros = HashMap<String, Vec<String>>;

fn tokens(text: &str, cpp: bool) -> (Vec<T>, Macros) {
    let mut out: Vec<T> = vec![];
    let mut st = LexState::Code;
    let mut macros = Macros::new();
    let mut defining = String::new();
    for (l, line) in text.split('\n').enumerate() {
        let c: Vec<char> = line.chars().collect();
        let directive = st == LexState::Preproc || (st == LexState::Code && line.trim_start().starts_with('#'));
        let (spans, next) = lex(&c, &st, cpp);
        if directive {
            let t = line.trim_start().trim_start_matches('#').trim_start();
            let mut words = line.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| !w.is_empty());
            if st == LexState::Code {
                defining = if words.next() == Some("define") { words.next().unwrap_or_default().into() } else { String::new() };
            }
            if !defining.is_empty() {
                macros.entry(defining.clone()).or_default().extend(words.map(String::from));
            }
            // Marks the spot, so a function with #if inside is only judged as a whole.
            if ["if", "el", "endif"].iter().any(|k| t.starts_with(k)) && st == LexState::Code {
                out.push(T { s: "#if".into(), line: l, col: 0, name: false });
            }
        } else {
            for s in spans {
                let w: String = c[s.start..s.end].iter().collect();
                match s.tok {
                    Tok::Comment | Tok::Preproc => {}
                    Tok::Op => {
                        const TWO: &[&str] = &["==", "!=", "->", "&&", "||", "::", "<<", ">=", "<=", "++", "--", "+=", "-=", "*=", "/=", "|=", "&=", "^=", "%="];
                        if let Some(p) = out.last_mut().filter(|p| p.line == l && p.col + p.s.chars().count() == s.start) {
                            let two = format!("{}{w}", p.s);
                            if TWO.contains(&two.as_str()) {
                                p.s = two;
                                continue;
                            }
                        }
                        out.push(T { s: w, line: l, col: s.start, name: false });
                    }
                    Tok::Number | Tok::Str => out.push(T { s: w, line: l, col: s.start, name: false }),
                    Tok::Keyword => out.push(T { s: w, line: l, col: s.start, name: false }),
                    _ => out.push(T { s: w, line: l, col: s.start, name: true }),
                }
            }
        }
        st = next;
    }
    (out, macros)
}

type R = (usize, usize);
#[derive(Debug)]
enum St {
    Block(Vec<St>, usize),
    If(R, Box<St>, Option<Box<St>>),
    /// init, condition, step, body, body runs before the condition
    Loop(R, R, R, Box<St>, bool),
    Switch(R, Box<St>),
    Case,
    Return(R),
    Break,
    Continue,
    Expr(R),
    Try(Vec<St>),
}

struct Func {
    name: String,
    params: Vec<String>,
    /// Parameters passed by reference: assigning to them reaches the caller.
    refs: BTreeSet<String>,
    /// Parameters that are a plain copy of an address, such as "int *p" or "int list[]".
    copies: BTreeSet<String>,
    body: R,
}

const NULLS: &[&str] = &["NULL", "nullptr", "0"];
const FILE_OPEN: &[&str] = &["fopen", "tmpfile", "fdopen", "_wfopen"];
const MEM_OPEN: &[&str] = &["malloc", "calloc", "realloc", "strdup", "strndup", "_strdup", "aligned_alloc"];
/// Library functions that use a stream or memory without keeping, closing or freeing it.
const SAFE: &[&str] = &[
    "fgetc", "getc", "fgets", "fputc", "putc", "fputs", "fread", "fwrite", "fprintf", "vfprintf", "fscanf", "fseek", "ftell", "rewind", "feof",
    "ferror", "clearerr", "fflush", "ungetc", "fgetpos", "fsetpos", "fileno", "getline", "getdelim", "printf", "puts", "sprintf", "snprintf",
    "scanf", "sscanf", "strlen", "strcpy", "strncpy", "strcat", "strncat", "strcmp", "strncmp", "strcasecmp", "strncasecmp", "stricmp",
    "_stricmp", "memcpy", "memmove", "memset", "memcmp", "atoi", "atof", "atol", "strspn", "strcspn", "qsort", "gets", "assert", "sizeof",
    "isdigit", "isalpha", "isspace", "toupper", "tolower", "perror", "scanf_s", "fscanf_s", "printf_s", "strcpy_s", "strcat_s", "wcslen",
];
const STREAM_USE: &[&str] = &["fgetc", "getc", "fgets", "fputc", "putc", "fputs", "fread", "fwrite", "fprintf", "fscanf", "fseek", "ftell", "rewind", "feof", "fclose", "getline"];
const NO_RETURN: &[&str] = &["exit", "_Exit", "_exit", "abort", "quick_exit", "terminate", "longjmp"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Res {
    File,
    Mem,
    New,
    NewArray,
    Pipe,
    Dir,
}
impl Res {
    fn close(self) -> &'static str {
        match self {
            Res::File => "fclose",
            Res::Mem => "free",
            Res::New => "delete",
            Res::NewArray => "delete[]",
            Res::Pipe => "pclose",
            Res::Dir => "closedir",
        }
    }
    fn stream(self) -> bool {
        matches!(self, Res::File | Res::Pipe | Res::Dir)
    }
    fn fix(self, v: &str) -> String {
        match self {
            Res::New | Res::NewArray => format!("{} {v};", self.close()),
            _ => format!("{}({v});", self.close()),
        }
    }
}
const NULL: u8 = 1;
const OPEN: u8 = 2;
const CLOSED: u8 = 4;
/// Someone else may be responsible for it now, or we lost track.
const AWAY: u8 = 8;
/// On some path here it is known to be NULL, so "still open" is not certain.
const TESTED: u8 = 16;
#[derive(Clone, Debug, PartialEq)]
struct Var {
    bits: u8,
    at: usize,
    res: Res,
    /// The name it had before it was handed to this one.
    was: String,
}
type Vars = BTreeMap<String, Var>;

fn merge(a: Option<Vars>, b: Option<Vars>) -> Option<Vars> {
    match (a, b) {
        (Some(mut a), Some(b)) => {
            for (k, v) in b {
                a.entry(k).and_modify(|x| x.bits |= v.bits).or_insert(v);
            }
            Some(a)
        }
        (a, b) => a.or(b),
    }
}

struct File<'a> {
    t: &'a [T],
    /// The matching bracket of every bracket.
    pair: &'a [usize],
    funcs: &'a [Func],
    macros: &'a Macros,
    cpp: bool,
}
struct Check<'a> {
    file: &'a File<'a>,
    f: usize,
    out: BTreeMap<(usize, Kind), Critical>,
    /// Names closed somewhere in this function.
    closed: BTreeSet<String>,
    /// Names handed to someone else somewhere in this function.
    gave: BTreeSet<String>,
    /// Names declared again further in: two variables that look the same from here.
    twice: BTreeSet<String>,
    tested: BTreeSet<String>,
    declared: Vec<BTreeSet<String>>,
    breaks: Vec<Option<Vars>>,
    /// Names whose fate is being asked about for a caller; nothing is reported then.
    probe: bool,
    depth: usize,
}

/// Look through a whole file.
pub fn check(text: &str, cpp: bool) -> Vec<Critical> {
    look(text, cpp).unwrap_or_default()
}
/// None while the brackets do not match up: the code is still being typed.
pub fn look(text: &str, cpp: bool) -> Option<Vec<Critical>> {
    let (t, macros) = tokens(text, cpp);
    let pair = pairs(&t)?;
    let funcs = functions(&t, &pair);
    let lines: Vec<&str> = text.split('\n').collect();
    let mut all = vec![];
    for f in 0..funcs.len() {
        let (_, found) = run(&File { t: &t, pair: &pair, funcs: &funcs, macros: &macros, cpp }, f, None, 0);
        all.extend(found);
    }
    all.retain(|c| !lines.get(c.line).is_some_and(|l| allowed(l)));
    all.sort_by_key(|c| (c.line, c.cols.0));
    all.dedup_by(|a, b| a.line == b.line && a.var == b.var && a.kind == b.kind);
    Some(all)
}
/// The author says this line is meant to be like this.
pub fn allowed(line: &str) -> bool {
    line.contains("kasi: ok")
}

fn pairs(t: &[T]) -> Option<Vec<usize>> {
    let mut p = vec![usize::MAX; t.len()];
    let mut st: Vec<usize> = vec![];
    for (i, x) in t.iter().enumerate() {
        match x.s.as_str() {
            "(" | "[" | "{" => st.push(i),
            ")" | "]" | "}" => {
                let o = st.pop()?;
                if !matches!((t[o].s.as_str(), x.s.as_str()), ("(", ")") | ("[", "]") | ("{", "}")) {
                    return None;
                }
                p[o] = i;
                p[i] = o;
            }
            _ => {}
        }
    }
    // Half-typed code: wait until it is whole again.
    st.is_empty().then_some(p)
}

fn functions(t: &[T], pair: &[usize]) -> Vec<Func> {
    let mut out = vec![];
    let mut i = 0;
    while i < t.len() {
        if t[i].s != "{" {
            i += 1;
            continue;
        }
        // Walk back over "const", "noexcept", "override" and "-> type" to a parameter list.
        let mut j = i;
        while j > 0 && (matches!(t[j - 1].s.as_str(), "const" | "noexcept" | "override" | "final" | "->" | "::" | "*" | "&") || (t[j - 1].name && j > 1 && t[j - 2].s == "->")) {
            j -= 1;
        }
        let sig = j > 1 && t[j - 1].s == ")";
        let open = if sig { pair[j - 1] } else { 0 };
        if sig && open > 0 && t[open - 1].name {
            let mut name = open - 1;
            let mut close = j - 1;
            // A constructor's initializer list: go back to the real parameters.
            let mut k = name;
            while k > 0 && (matches!(t[k - 1].s.as_str(), "," | ":")) {
                let colon = t[k - 1].s == ":";
                if k < 2 || t[k - 2].s != ")" || pair[k - 2] == 0 {
                    break;
                }
                close = k - 2;
                name = pair[k - 2] - 1;
                k = name;
                if colon {
                    break;
                }
            }
            let (mut params, mut refs, mut copies) = (vec![], BTreeSet::new(), BTreeSet::new());
            let mut address = false;
            let mut last: Option<usize> = None;
            let mut byref = false;
            let mut k = pair[close] + 1;
            while k <= close {
                match t[k].s.as_str() {
                    "," | ")" if k == close || t[k].s == "," => {
                        let n = last.take().map_or(String::new(), |l| t[l].s.clone());
                        if byref {
                            refs.insert(n.clone());
                        } else if address {
                            copies.insert(n.clone());
                        }
                        address = false;
                        params.push(n);
                        byref = false;
                    }
                    "(" => k = pair[k],
                    "[" => {
                        address = true;
                        k = pair[k];
                    }
                    "*" => address = true,
                    "&" | "&&" => byref = true,
                    _ if t[k].name => last = Some(k),
                    _ => {}
                }
                k += 1;
            }
            out.push(Func { name: t[name].s.clone(), params, refs, copies, body: (i, pair[i]) });
            i = pair[i] + 1;
        } else {
            // struct, class, namespace, array of values: look inside for methods.
            i += 1;
        }
    }
    out
}

/// Check one function. With `probe`, only answer whether that parameter is left alone.
fn run(file: &File, f: usize, probe: Option<&str>, depth: usize) -> (bool, Vec<Critical>) {
    let t = file.t;
    let body = file.funcs[f].body;
    let inside = &t[body.0..=body.1];
    let mut c = Check {
        file,
        f,
        out: BTreeMap::new(),
        closed: BTreeSet::new(),
        gave: BTreeSet::new(),
        twice: BTreeSet::new(),
        tested: BTreeSet::new(),
        declared: vec![],
        breaks: vec![],
        probe: probe.is_some(),
        depth,
    };
    let mut vars = Vars::new();
    if let Some(p) = probe {
        vars.insert(p.into(), Var { bits: OPEN, at: body.0, res: Res::File, was: String::new() });
        // Order does not matter for this question, so read it straight through.
        let mut v = Some(vars);
        let mut i = body.0 + 1;
        while i < body.1 {
            let mut e = i;
            while e < body.1 && !matches!(t[e].s.as_str(), ";" | "{" | "}") {
                e += 1;
            }
            if let Some(v) = &mut v {
                c.eval((i, e), v);
                if t[i].s == "return" {
                    c.leave_by_return((i + 1, e), v);
                }
                if v.get(p).is_none_or(|x| x.bits != OPEN) {
                    return (false, vec![]);
                }
            }
            i = e + 1;
        }
        return (true, vec![]);
    }
    // Jumps and #if make the order of things uncertain: then only "never closed at all" is said.
    let loose = inside.iter().any(|x| matches!(x.s.as_str(), "goto" | "#if" | "asm" | "setjmp" | "co_await" | "co_yield"));
    let Some((tree, _)) = c.block(body.0) else { return (false, vec![]) };
    c.scan_tests(body);
    let end = c.walk(&tree, Some(vars));
    let _ = end;
    let (closed, gave, twice) = (c.closed.clone(), c.gave.clone(), c.twice.clone());
    let mut found: Vec<Critical> = c.out.into_values().collect();
    // Kept by someone else on one path: then this function is probably not the one to release it.
    found.retain(|x| !matches!(x.kind, Kind::FileLeak | Kind::MemoryLeak | Kind::Lost) || !gave.contains(&x.var));
    found.retain(|x| !twice.contains(x.var.trim_end_matches("[]")));
    if loose {
        found.retain(|x| matches!(x.kind, Kind::FileLeak | Kind::MemoryLeak) && !closed.contains(&x.var));
    }
    (false, found)
}

impl<'a> std::ops::Deref for Check<'a> {
    type Target = File<'a>;
    fn deref(&self) -> &File<'a> {
        self.file
    }
}
impl Check<'_> {
    fn s(&self, i: usize) -> &str {
        self.t.get(i).map_or("", |t| t.s.as_str())
    }

    // ---- reading statements ----
    fn block(&self, open: usize) -> Option<(St, usize)> {
        let end = self.pair[open];
        let mut v = vec![];
        let mut i = open + 1;
        while i < end {
            let (s, n) = self.statement(i, end)?;
            v.push(s);
            i = n;
        }
        Some((St::Block(v, end), end + 1))
    }
    fn paren(&self, i: usize) -> Option<R> {
        (self.s(i) == "(").then(|| (i + 1, self.pair[i]))
    }
    fn statement(&self, i: usize, end: usize) -> Option<(St, usize)> {
        match self.s(i) {
            "{" => self.block(i),
            ";" | "#if" => Some((St::Expr((i, i)), i + 1)),
            "if" => {
                let p = if matches!(self.s(i + 1), "constexpr") { i + 2 } else { i + 1 };
                let c = self.paren(p)?;
                let (a, n) = self.statement(c.1 + 1, end)?;
                if n < end && self.s(n) == "else" {
                    let (b, n) = self.statement(n + 1, end)?;
                    return Some((St::If(c, Box::new(a), Some(Box::new(b))), n));
                }
                Some((St::If(c, Box::new(a), None), n))
            }
            "while" => {
                let c = self.paren(i + 1)?;
                let (b, n) = self.statement(c.1 + 1, end)?;
                Some((St::Loop((i, i), c, (i, i), Box::new(b), false), n))
            }
            "do" => {
                let (b, n) = self.statement(i + 1, end)?;
                if self.s(n) != "while" {
                    return None;
                }
                let c = self.paren(n + 1)?;
                Some((St::Loop((i, i), c, (i, i), Box::new(b), true), (c.1 + 2).min(end)))
            }
            "for" => {
                let c = self.paren(i + 1)?;
                let mut semi = vec![];
                let mut k = c.0;
                while k < c.1 {
                    match self.s(k) {
                        "(" | "[" | "{" => k = self.pair[k],
                        ";" => semi.push(k),
                        _ => {}
                    }
                    k += 1;
                }
                let (b, n) = self.statement(c.1 + 1, end)?;
                Some((
                    match semi[..] {
                        [a, b2] => St::Loop((c.0, a), (a + 1, b2), (b2 + 1, c.1), Box::new(b), false),
                        _ => St::Loop(c, (i, i), (i, i), Box::new(b), false),
                    },
                    n,
                ))
            }
            "switch" => {
                let c = self.paren(i + 1)?;
                let (b, n) = self.statement(c.1 + 1, end)?;
                Some((St::Switch(c, Box::new(b)), n))
            }
            "case" | "default" => {
                let mut k = i + 1;
                while k < end && self.s(k) != ":" {
                    k += 1;
                }
                Some((St::Case, k + 1))
            }
            "try" => {
                let (b, mut n) = self.statement(i + 1, end)?;
                let mut v = vec![b];
                while n < end && self.s(n) == "catch" {
                    let c = self.paren(n + 1)?;
                    let (b, m) = self.statement(c.1 + 1, end)?;
                    v.push(b);
                    n = m;
                }
                Some((St::Try(v), n))
            }
            _ => {
                let mut k = i;
                while k < end && self.s(k) != ";" {
                    if matches!(self.s(k), "(" | "[" | "{") {
                        k = self.pair[k];
                    }
                    // "label:" ends a statement of its own.
                    if k == i && self.s(k + 1) == ":" && self.t[k].name {
                        return Some((St::Expr((i, i)), k + 2));
                    }
                    k += 1;
                }
                let r = (i, k);
                let n = (k + 1).min(end);
                Some((
                    match self.s(i) {
                        "return" | "co_return" | "throw" => St::Return((i + 1, k)),
                        "break" => St::Break,
                        "continue" => St::Continue,
                        _ => St::Expr(r),
                    },
                    n,
                ))
            }
        }
    }

    // ---- following the paths ----
    /// None means "this point is never reached".
    fn walk(&mut self, s: &St, v: Option<Vars>) -> Option<Vars> {
        let mut v = v?;
        match s {
            St::Block(list, end) => {
                self.declared.push(BTreeSet::new());
                let mut cur = Some(v);
                for s in list {
                    cur = self.walk(s, cur);
                }
                let gone = self.declared.pop().unwrap_or_default();
                if let Some(v) = &mut cur {
                    let func = self.declared.is_empty();
                    for k in v.keys().cloned().collect::<Vec<_>>() {
                        let base = k.trim_end_matches("[]");
                        if func || gone.contains(base) {
                            self.leak(&k, &v[&k], *end, func);
                            v.remove(&k);
                        }
                    }
                }
                cur
            }
            St::Expr(r) => {
                self.declare(*r);
                self.eval(*r, &mut v);
                let stop = (r.0..r.1).any(|i| NO_RETURN.contains(&self.s(i)) && self.s(i + 1) == "(");
                (!stop).then_some(v)
            }
            St::If(c, a, b) => {
                self.declare(*c);
                self.eval(*c, &mut v);
                let (mut yes, mut no) = (v.clone(), v);
                self.assume(*c, &mut yes, true);
                self.assume(*c, &mut no, false);
                let yes = self.walk(a, Some(yes));
                let no = match b {
                    Some(b) => self.walk(b, Some(no)),
                    None => Some(no),
                };
                merge(yes, no)
            }
            St::Loop(init, cond, step, body, first) => {
                self.declare(*init);
                self.eval(*init, &mut v);
                let before = v.clone();
                self.breaks.push(None);
                let mut cur = Some(v);
                // Twice, so that what one round leaves behind is seen by the next.
                for round in 0..2 {
                    if let Some(v) = &mut cur {
                        if !*first || round > 0 {
                            self.eval(*cond, v);
                            self.assume(*cond, v, true);
                        }
                    }
                    let start = cur.clone();
                    cur = self.walk(body, cur);
                    if cur.is_none() {
                        cur = if round == 0 && !*first { Some(before.clone()) } else { start.filter(|_| false) };
                        break;
                    }
                    if let Some(v) = &mut cur {
                        self.eval(*step, v);
                    }
                }
                if let Some(v) = &mut cur {
                    self.eval(*cond, v);
                    self.assume(*cond, v, false);
                }
                // "while (1)" only ends by break.
                let forever = cond.1 == cond.0 + 1 && matches!(self.s(cond.0), "1" | "true") || (cond.0 == cond.1 && self.s(cond.0) == ";" );
                let out = self.breaks.pop().flatten();
                if forever { out } else { merge(cur, out) }
            }
            St::Switch(c, b) => {
                self.eval(*c, &mut v);
                self.breaks.push(None);
                let mut cur: Option<Vars> = None;
                let mut end = None;
                let mut has_default = false;
                if let St::Block(list, _) = &**b {
                    self.declared.push(BTreeSet::new());
                    for s in list {
                        if matches!(s, St::Case) {
                            cur = merge(cur, Some(v.clone()));
                            has_default = true;
                        } else {
                            cur = self.walk(s, cur);
                        }
                    }
                    self.declared.pop();
                    end = cur;
                }
                let out = self.breaks.pop().flatten();
                let r = merge(end, out);
                // No case may match; if every case closes it, that is taken as good enough.
                if has_default { r } else { merge(r, Some(v)) }
            }
            St::Case => Some(v),
            St::Try(list) => {
                let mut out = self.walk(&list[0], Some(v.clone()));
                // What happened before the exception is unknown.
                let mut hurt = v;
                hurt.values_mut().for_each(|x| x.bits |= AWAY);
                for s in &list[1..] {
                    let r = self.walk(s, Some(hurt.clone()));
                    out = merge(out, r);
                }
                out
            }
            St::Return(r) => {
                self.eval(*r, &mut v);
                self.leave_by_return(*r, &mut v);
                for (k, x) in &v {
                    self.leak(k, x, r.0 - 1, false);
                }
                None
            }
            St::Break | St::Continue => {
                if let Some(b) = self.breaks.last_mut() {
                    *b = merge(b.take(), Some(v));
                }
                None
            }
        }
    }
    /// "return p" hands p to the caller. Names inside a call were already judged by what the call does.
    fn leave_by_return(&mut self, r: R, v: &mut Vars) {
        let mut i = r.0;
        while i < r.1 {
            let call = self.t[i].name && self.s(i + 1) == "(";
            if call {
                i = self.pair[i + 1];
            } else if self.t[i].name
                && !matches!(self.s(i + 1), "[" | "->" | "." | "==" | "!=" | "&&" | "||" | "?")
                && !(i > r.0 && matches!(self.s(i - 1), "!" | "==" | "!=" | "&&" | "||" | "sizeof"))
                && !self.derefs(i, r.0)
            {
                let n = self.t[i].s.clone();
                self.away(&n, v);
            }
            i += 1;
        }
    }
    /// "*p" that reads through p, not "int *p" or "a * p".
    fn derefs(&self, i: usize, from: usize) -> bool {
        let mut k = i;
        while k > from && self.s(k - 1) == "*" {
            k -= 1;
        }
        if k == i {
            return false;
        }
        if k == from {
            return true;
        }
        let b = self.s(k - 1);
        if b == ")" {
            return self.cast(self.pair[k - 1]);
        }
        b == "return" || !(b == "]" || b == ">" && i - k == 1 || b.ends_with(|c: char| c.is_alphanumeric() || c == '_'))
    }

    fn report(&mut self, at: usize, kind: Kind, var: &str, title: String, help: String) {
        if self.probe {
            return;
        }
        let t = &self.t[at];
        let cols = (t.col, t.col + t.s.chars().count());
        self.out.entry((at, kind)).or_insert(Critical { line: t.line, cols, kind, var: var.into(), was: String::new(), title, help });
    }
    fn leak(&mut self, k: &str, x: &Var, at: usize, end: bool) {
        if x.bits & OPEN == 0 || x.bits & (CLOSED | AWAY) != 0 {
            return;
        }
        let main = self.funcs[self.f].name == "main";
        let ever = self.closed.contains(k);
        // Leaving main early on an error ends the program anyway; do not nag about it.
        if main && (ever || self.closes_later(k, at)) {
            return;
        }
        if x.bits & TESTED != 0 && (ever || self.closes_later(k, at)) {
            return;
        }
        let name = k.replace("[]", "[i]");
        let fix = x.res.fix(&name);
        let line = self.t[at].line + 1;
        let (kind, title, why) = if x.res.stream() {
            (Kind::FileLeak, format!("{name} is opened but never closed"), if self.reads_only(x.at) { "Each one left open stays with the program, and after enough of them no file will open at all." } else { "What you wrote may never reach the file, and the program can run out of files to open." })
        } else {
            (Kind::MemoryLeak, format!("The memory in {name} is never freed"), "Your program keeps using more memory the longer it runs, and can slow down or crash.")
        };
        let (title, todo) = if ever || !end && self.closes_later(k, at) {
            let what = if x.res.stream() { "closed" } else { "freed" };
            (format!("{name} is not {what} when the function returns on line {line}"), format!("Add {fix} before the return on line {line}."))
        } else if k.ends_with("[]") {
            (title, format!("Free each one in a loop with {fix} before freeing the array itself."))
        } else {
            (title, format!("Add {fix} when you are done with it."))
        };
        if self.funcs[self.f].copies.contains(k) && !ever && !x.res.stream() {
            // The usual surprise with lists that grow inside a function.
            let f = self.funcs[self.f].name.clone();
            self.report(x.at, kind, k, format!("The caller of {f} never gets this new {k}"),
                format!("{k} is {f}'s own copy of the address, so changing it here changes nothing for the caller. When {f} ends, the new address is lost and its memory can never be freed. Return the new address, or have {f} take the address of the caller's pointer."));
        } else {
            self.report(x.at, kind, k, title, format!("{why} {todo}"));
        }
        if let Some(c) = self.out.get_mut(&(x.at, kind)) {
            c.was = x.was.clone();
        }
    }
    /// Closed further down in the same function, just not on this path.
    fn closes_later(&self, k: &str, at: usize) -> bool {
        let base = k.trim_end_matches("[]");
        let end = self.funcs[self.f].body.1;
        (at..end).any(|i| matches!(self.s(i), "fclose" | "free" | "pclose" | "closedir" | "delete") && (i..(i + 5).min(end)).any(|j| self.s(j) == base))
    }

    /// Note names declared here, so only this function's own variables are followed.
    fn declare(&mut self, r: R) {
        if r.0 >= r.1 || matches!(self.s(r.0), "static" | "extern" | "return" | "delete" | "using" | "typedef" | "goto") {
            return;
        }
        let mut names = vec![];
        let mut i = r.0;
        let mut words = 0;
        let mut byref = false;
        // The type: words, "::", "<...>" and stars, up to the first name that something follows.
        while i < r.1 {
            let s = self.s(i);
            let word = s.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_');
            let next = self.s(i + 1);
            if word {
                if words > 0 && self.t[i].name && (i + 1 >= r.1 || matches!(next, "=" | "," | "[" | ";" | ":" | "{" | "(")) {
                    break;
                }
                words += 1;
            } else if s == "<" {
                let mut d = 0;
                while i < r.1 {
                    match self.s(i) {
                        "<" => d += 1,
                        ">" => d -= 1,
                        "<<" | ";" => return,
                        _ => {}
                    }
                    if d == 0 {
                        break;
                    }
                    i += 1;
                }
            } else if s == "&" || s == "&&" {
                byref = true;
            } else if !matches!(s, "*" | "::") {
                return;
            }
            i += 1;
        }
        if words == 0 || byref {
            return;
        }
        // Then "a = 1, *b, c[3]".
        while i < r.1 {
            if self.t[i].name {
                names.push(self.s(i).to_string());
            }
            while i < r.1 && self.s(i) != "," {
                if matches!(self.s(i), "(" | "[" | "{") {
                    i = self.pair[i];
                }
                i += 1;
            }
            i += 1;
            while i < r.1 && matches!(self.s(i), "*" | "const") {
                i += 1;
            }
        }
        let outer = self.declared.len().saturating_sub(1);
        for n in &names {
            if self.declared[..outer].iter().any(|d| d.contains(n)) || self.funcs[self.f].params.contains(n) {
                self.twice.insert(n.clone());
            }
        }
        if let Some(d) = self.declared.last_mut() {
            d.extend(names);
        }
    }
    fn mine(&self, n: &str) -> bool {
        let f = &self.funcs[self.f];
        self.declared.iter().any(|d| d.contains(n)) || (f.params.iter().any(|p| p == n) && !f.refs.contains(n))
    }

    fn away(&mut self, n: &str, v: &mut Vars) {
        for k in [n.to_string(), format!("{n}[]")] {
            if let Some(x) = v.get_mut(&k) {
                x.bits = AWAY;
                self.gave.insert(k);
            }
        }
    }
    /// The variable (or "name[]") written in a stretch of tokens, ignoring brackets and casts around it.
    fn names(&self, r: R) -> Option<String> {
        let (mut a, mut b) = r;
        loop {
            if a < b && self.s(a) == "(" && self.pair[a] == b - 1 {
                a += 1;
                b -= 1;
            } else if a < b && self.s(a) == "(" && self.cast(a) {
                a = self.pair[a] + 1;
            } else {
                break;
            }
        }
        if a >= b || !self.t[a].name {
            return None;
        }
        let n = self.s(a);
        if a + 1 == b || self.s(a + 1) == "=" {
            Some(n.into())
        } else if self.s(a + 1) == "[" && (self.pair[a + 1] + 1 == b || self.s(self.pair[a + 1] + 1) == "=") {
            Some(format!("{n}[]"))
        } else {
            None
        }
    }
    /// "(char *)" rather than a bracketed value.
    fn cast(&self, i: usize) -> bool {
        let e = self.pair[i];
        e > i + 1
            && (i + 1..e).all(|k| self.s(k) == "*" || self.s(k) == "::" || self.s(k).chars().all(|c| c.is_alphanumeric() || c == '_'))
            && (self.s(e - 1) == "*" || !self.t[e - 1].name)
            && !self.s(i + 1).starts_with(|c: char| c.is_ascii_digit())
    }

    /// Every name that is compared with NULL anywhere in the function.
    fn scan_tests(&mut self, r: R) {
        for i in r.0..r.1 {
            if !self.t[i].name {
                continue;
            }
            let (p, n) = (self.s(i.wrapping_sub(1)), self.s(i + 1));
            let direct = matches!(n, "==" | "!=" | "&&" | "||" | "?") || matches!(p, "==" | "!=" | "!" | "&&" | "||")
                || (p == "(" && n == ")" && i > 1 && matches!(self.s(i - 2), "if" | "while" | "assert" | "for"));
            // (f = fopen(...)) == NULL, !(f = fopen(...)), if ((f = fopen(...)))
            let within = p == "(" && n == "=" && {
                let e = self.pair[i - 1];
                matches!(self.s(e + 1), "==" | "!=" | "&&" | "||" | ")" | "?") || (i > 1 && matches!(self.s(i - 2), "!" | "==" | "!=" | "if" | "while" | "&&" | "||"))
            };
            if direct || within {
                self.tested.insert(self.t[i].s.clone());
            }
        }
    }

    /// What a condition being true (or false) says about each pointer.
    fn assume(&mut self, r: R, v: &mut Vars, truth: bool) {
        let (mut a, mut b) = r;
        while a < b && self.s(a) == "(" && self.pair[a] == b - 1 && self.names((a, b)).is_none() {
            a += 1;
            b -= 1;
        }
        let mut parts = vec![];
        let (mut and, mut or) = (false, false);
        let mut from = a;
        let mut i = a;
        while i < b {
            match self.s(i) {
                "(" | "[" | "{" => i = self.pair[i],
                "&&" | "||" => {
                    and |= self.s(i) == "&&";
                    or |= self.s(i) == "||";
                    parts.push((from, i));
                    from = i + 1;
                }
                _ => {}
            }
            i += 1;
        }
        parts.push((from, b));
        for p in parts {
            // (variable, the test holds when it is NULL)
            let Some((n, null)) = self.test(p) else { continue };
            let Some(x) = v.get_mut(&n) else { continue };
            let is_null = null == truth;
            let sure = if and && or { false } else if and { truth || !null } else if or { !truth || null } else { true };
            if !sure {
                continue;
            }
            if is_null {
                // On the "it failed" side there is nothing to close.
                x.bits = NULL | TESTED;
            } else if x.bits & (OPEN | CLOSED | AWAY) != 0 {
                x.bits &= !NULL;
            }
        }
    }
    fn test(&self, r: R) -> Option<(String, bool)> {
        let (mut a, mut b) = r;
        while a < b && self.s(a) == "(" && self.pair[a] == b - 1 {
            a += 1;
            b -= 1;
        }
        if self.s(a) == "!" {
            let (n, null) = self.test((a + 1, b))?;
            return Some((n, !null));
        }
        let mut i = a;
        while i < b {
            match self.s(i) {
                "(" | "[" | "{" => i = self.pair[i],
                "==" | "!=" => {
                    let eq = self.s(i) == "==";
                    let nil = |x: R| x.1 == x.0 + 1 && NULLS.contains(&self.s(x.0));
                    let n = if nil((i + 1, b)) { self.names((a, i)) } else if nil((a, i)) { self.names((i + 1, b)) } else { None };
                    return n.map(|n| (n, eq));
                }
                "<" | ">" | "<=" | ">=" => return None,
                _ => {}
            }
            i += 1;
        }
        self.names((a, b)).map(|n| (n, false))
    }

    // ---- reading expressions ----
    fn eval(&mut self, r: R, v: &mut Vars) {
        // "[&](int x) { ... }": brackets that do not follow a name or a type.
        let word = |i: usize| self.s(i).ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | ')' | ']' | '>' | '*'));
        let lambda = self.cpp && (r.0..r.1).any(|i| self.s(i) == "[" && (i == r.0 || !word(i - 1)) && (self.pair[i]..r.1).any(|k| self.s(k) == "{"));
        if lambda {
            for i in r.0..r.1 {
                let n = self.s(i).to_string();
                self.away(&n, v);
            }
            return;
        }
        let mut later: Vec<(usize, String, Var)> = vec![];
        let mut i = r.0;
        while i < r.1 {
            // An opening takes effect after its arguments are read.
            while let Some(k) = later.iter().position(|l| l.0 <= i) {
                let (_, n, x) = later.remove(k);
                self.open(n, x, v);
            }
            let word = self.s(i).to_string();
            let call = self.s(i + 1) == "(";
            if let Some(m) = self.file.macros.get(&word) {
                // Whatever a macro touches is out of sight.
                m.iter().for_each(|n| self.away(n, v));
            }
            if self.cpp && word == "delete" {
                let arr = self.s(i + 1) == "[";
                let from = if arr { i + 3 } else { i + 1 };
                if let Some(n) = self.names((from, r.1)) {
                    self.close(&n, if arr { Res::NewArray } else { Res::New }, i, v);
                }
                i = r.1;
                continue;
            }
            let res = if call && FILE_OPEN.contains(&word.as_str()) { Some(Res::File) }
                else if call && MEM_OPEN.contains(&word.as_str()) { Some(Res::Mem) }
                else if call && matches!(word.as_str(), "popen" | "_popen") { Some(Res::Pipe) }
                else if call && word == "opendir" { Some(Res::Dir) }
                else if self.cpp && word == "new" && self.s(i + 1) != "(" { Some(if self.array_new(i, r.1) { Res::NewArray } else { Res::New }) }
                else { None };
            if let Some(res) = res {
                let after = if call { self.pair[i + 1] } else { i };
                match self.target(i, r.0) {
                    Some(n) => {
                        let base = n.trim_end_matches("[]").to_string();
                        if self.mine(&base) {
                            if word == "realloc" {
                                // p = realloc(p, n) goes on being the same memory.
                                let mut e = i + 2;
                                while e < after && self.s(e) != "," {
                                    if matches!(self.s(e), "(" | "[") { e = self.pair[e]; }
                                    e += 1;
                                }
                                if let Some(old) = self.names((i + 2, e)) {
                                    if old == n {
                                        // Still the same owner. But a parameter is only a copy: the caller keeps the old address.
                                        if v.contains_key(&n) || !self.funcs[self.f].copies.contains(&n) {
                                            i += 1;
                                            continue;
                                        }
                                    } else {
                                        self.away(&old, v);
                                    }
                                }
                            }
                            later.push((after, n, Var { bits: OPEN | NULL, at: self.owner(i, r.0), res, was: String::new() }));
                        }
                    }
                    None if self.starts(i, r.0) && self.s(r.0.wrapping_sub(1)) != "return" => {
                        let (k, t) = if res.stream() { (Kind::FileLeak, "This file is opened and lost at once") } else { (Kind::MemoryLeak, "This memory is lost at once") };
                        if word != "new" && word != "realloc" {
                            self.report(i, k, "", t.into(), format!("Nothing keeps what {word} returns, so it can never be used or released. Store it in a variable."));
                        }
                    }
                    None => {}
                }
                i += 1;
                continue;
            }
            let closing = match word.as_str() {
                "fclose" => Some(Res::File),
                "free" | "cfree" => Some(Res::Mem),
                "pclose" | "_pclose" => Some(Res::Pipe),
                "closedir" => Some(Res::Dir),
                _ => None,
            };
            if let (Some(res), true) = (closing, call) {
                let e = self.pair[i + 1];
                if let Some(n) = self.names((i + 2, e)) {
                    if res == Res::File { self.unchecked(&n, "fclose", v); }
                    self.close(&n, res, i, v);
                    i = e + 1;
                    continue;
                }
            }
            if self.t[i].name && !call && !matches!(self.s(i.wrapping_sub(1)), "." | "->" | "::") && (i == 0 || i == r.0 || self.s(i - 1) != "." ) {
                self.usage(i, r, v);
            }
            i += 1;
        }
        for (_, n, x) in later {
            self.open(n, x, v);
        }
    }
    fn array_new(&self, i: usize, end: usize) -> bool {
        let mut k = i + 1;
        while k < end {
            match self.s(k) {
                "[" => return true,
                "(" | "{" | ";" | "," | ")" => return false,
                _ => k += 1,
            }
        }
        false
    }
    /// Nothing but a cast to void before it: the result is thrown away.
    fn starts(&self, i: usize, from: usize) -> bool {
        i == from || (self.s(from) == "(" && self.pair[from] + 1 == i)
    }
    /// The "=" a value is stored with, skipping casts and brackets.
    fn assign(&self, mut i: usize, from: usize) -> Option<usize> {
        while i > from {
            match self.s(i - 1) {
                "=" => return Some(i - 1),
                "(" if i >= from + 2 && !self.t[i - 2].name => i -= 1,
                ")" if self.cast(self.pair[i - 1]) => i = self.pair[i - 1],
                "(" if i >= from + 2 && self.s(i - 2) == ">" => {
                    // static_cast<char *>(malloc(...))
                    let mut k = i - 2;
                    while k > from && self.s(k) != "<" {
                        k -= 1;
                    }
                    if k <= from || !self.s(k - 1).ends_with("_cast") {
                        return None;
                    }
                    i = k - 1;
                }
                _ => return None,
            }
        }
        None
    }
    fn owner(&self, i: usize, from: usize) -> usize {
        let Some(e) = self.assign(i, from) else { return i };
        let mut k = e - 1;
        if self.s(k) == "]" { k = self.pair[k] - 1; }
        k
    }
    fn target(&self, i: usize, from: usize) -> Option<String> {
        let e = self.assign(i, from)?;
        if e == from {
            return None;
        }
        let mut k = e - 1;
        let mut arr = false;
        if self.s(k) == "]" {
            k = self.pair[k].checked_sub(1)?;
            arr = true;
        }
        // "*p = malloc", "s->data = malloc" and "a[i][j] = malloc" belong to someone else.
        if !self.t[k].name || (k > from && matches!(self.s(k - 1), "." | "->" | "]" | "::")) {
            return None;
        }
        if k > from && self.s(k - 1) == "*" {
            // "int *p = ..." declares; "*p = ..." stores through p.
            let mut q = k - 1;
            while q > from && self.s(q) == "*" { q -= 1; }
            let list = self.s(q) == "," && !self.t[from].s.starts_with(['*', '(']) && !matches!(self.s(from + 1), "=" | "(" | "[");
            if list {
                return Some(self.s(k).into());
            }
            if self.s(q) == "*" || !self.s(q).chars().all(|c| c.is_alphanumeric() || c == '_' || c == '>') || self.s(q) == "return" {
                return None;
            }
        }
        let n = self.s(k);
        Some(if arr { format!("{n}[]") } else { n.into() })
    }

    fn open(&mut self, n: String, x: Var, v: &mut Vars) {
        if let Some(old) = v.get(&n).cloned() {
            // Elements of an array are different memory each time round.
            if !n.ends_with("[]") && old.bits & OPEN != 0 && old.bits & (CLOSED | AWAY) == 0 {
                self.lost(&n, &old);
            }
        }
        v.insert(n, x);
    }
    fn lost(&mut self, n: &str, old: &Var) {
        let what = if old.res.stream() { "file" } else { "memory" };
        let done = if old.res.stream() { "closed" } else { "freed" };
        self.report(old.at, Kind::Lost, n, format!("{n} is given a new value before its {what} is {done}"),
            format!("The old {what} can never be {done} after that. Add {} before {n} is used again.", old.res.fix(n)));
    }
    fn close(&mut self, n: &str, res: Res, at: usize, v: &mut Vars) {
        self.closed.insert(n.into());
        let Some(x) = v.get_mut(n) else { return };
        let old = x.clone();
        x.bits = CLOSED;
        if old.bits == CLOSED && !n.ends_with("[]") {
            let done = if old.res.stream() { "closed" } else { "freed" };
            self.report(at, Kind::Twice, n, format!("{n} is {done} twice"), "The second time can crash the program or corrupt its memory. Remove one of them.".to_string());
        } else if old.bits & OPEN != 0 && old.res != res {
            self.report(at, Kind::Mismatch, n, format!("{n} is released the wrong way"),
                format!("It was made to be released with {}, not {}. Use {}", old.res.close(), res.close(), old.res.fix(n)));
        }
    }
    /// Opened at this place with a mode such as "r" or "rb".
    fn reads_only(&self, at: usize) -> bool {
        let mut k = at;
        while k < self.t.len() && self.s(k) != "fopen" && self.s(k) != ";" {
            k += 1;
        }
        if self.s(k) != "fopen" || self.s(k + 1) != "(" {
            return false;
        }
        let mode = self.s(self.pair[k + 1] - 1);
        mode.starts_with("\"r") && !mode.contains('+')
    }
    fn unchecked(&mut self, n: &str, by: &str, v: &Vars) {
        let Some(x) = v.get(n) else { return };
        if x.res != Res::File || self.tested.contains(n) || x.bits & OPEN == 0 {
            return;
        }
        // Only for reading: that fails as soon as the file is not there.
        if !self.reads_only(x.at) {
            return;
        }
        let at = x.at;
        self.report(at, Kind::Unchecked, n, format!("{n} is used without checking that the file opened"),
            format!("If the file is missing, {n} is NULL and {by} crashes the program. Add if ({n} == NULL) {{ ... }} right after opening it."));
    }

    /// A mention of a followed variable that neither opens nor closes it.
    fn usage(&mut self, i: usize, r: R, v: &mut Vars) {
        let n = self.t[i].s.clone();
        let elems = format!("{n}[]");
        if !v.contains_key(&n) && !v.contains_key(&elems) {
            return;
        }
        // "list = bigger;" where list is a parameter: list looks after it from here on.
        if i == r.0 + 2 && i + 1 == r.1 && self.s(r.0 + 1) == "=" && self.funcs[self.f].copies.contains(self.s(r.0)) && self.last_use(&n, i) {
            let to = self.s(r.0).to_string();
            if self.mine(&to) && !self.declared.iter().any(|d| d.contains(&to)) {
                if let Some(x) = v.get(&n).cloned().filter(|x| x.bits & OPEN != 0 && x.bits & (CLOSED | AWAY) == 0) {
                    v.remove(&n);
                    v.insert(to, Var { at: r.0, was: n, ..x });
                    return;
                }
            }
        }
        let next = self.s(i + 1).to_string();
        let prev = if i > r.0 { self.s(i - 1).to_string() } else { String::new() };
        // Which call's brackets is it in, if any?
        let mut call: Option<(usize, usize)> = None;
        let mut group = None;
        let mut k = i;
        let mut arg = 0;
        while k > r.0 {
            k -= 1;
            match self.s(k) {
                ")" | "]" | "}" => k = self.pair[k],
                "," => arg += 1,
                "(" => {
                    if k > r.0 && (self.t[k - 1].name || matches!(self.s(k - 1), "sizeof" | ">" | "assert")) {
                        call = Some((k - 1, arg));
                        break;
                    }
                    group.get_or_insert(k);
                }
                "[" => return, // an index
                "{" => return self.away(&n, v),
                _ => {}
            }
        }
        if call.is_some_and(|c| self.s(c.0) == "sizeof") || prev == "sizeof" {
            return;
        }
        let unary = |s: &str| s.is_empty() || matches!(s, "(" | "," | "=" | "return" | "+" | "-" | "*" | "/" | "<" | ">" | "==" | "!=" | "&&" | "||" | "!" | "+=" | "-=" | "?" | ":" | "<<" | "[" | "%" | "++" | "--" | ")");
        let before = if i > r.0 + 1 { self.s(i - 2).to_string() } else { String::new() };
        // "&p->part" or "&p[2]" points into it, and may be how it lives on.
        if prev == "&" && unary(&before) && matches!(next.as_str(), "[" | "->" | ".") && !call.is_some_and(|(c, a)| self.leaves_alone(c, a)) {
            return self.away(&n, v);
        }
        // An element such as rows[i] being handed on.
        if next == "[" {
            let e = self.pair[i + 1];
            let after = self.s(e + 1);
            let stored = after == "=";
            if stored {
                // rows[i] = something else
                if !v.contains_key(&elems) || self.assigned_open(e + 1, r.1) { self.touch(&n, i, v); return }
                if let Some(x) = v.get_mut(&elems) { if !NULLS.contains(&self.s(e + 2)) { x.bits = AWAY } }
                return;
            }
            if v.contains_key(&elems) && !matches!(after, "[" | "->" | "." | "==" | "!=") && prev != "*" && prev != "!" {
                let fine = match call { Some((c, a)) => self.leaves_alone(c, a), None => !matches!(prev.as_str(), "=" | "return" | "{") };
                if !fine { if let Some(x) = v.get_mut(&elems) { x.bits = AWAY } }
            }
            return self.touch(&n, i, v);
        }
        if matches!(next.as_str(), "->" | ".") {
            return self.touch(&n, i, v);
        }
        if prev == "&" && unary(&before) {
            return self.away(&n, v);
        }
        if self.derefs(i, r.0) {
            return self.touch(&n, i, v);
        }
        if next == "=" {
            if self.assigned_open(i + 1, r.1) {
                return;
            }
            let Some(x) = v.get(&n).cloned() else { return };
            let reads = (i + 2..r.1).any(|k| self.s(k) == n);
            // "int *p = ..." in a loop is a new variable, not the old one being lost.
            let fresh = matches!(prev.as_str(), "*" | "auto") || i > r.0 && self.t[i - 1].name;
            if !reads && !fresh && x.bits & OPEN != 0 && x.bits & (CLOSED | AWAY) == 0 {
                self.lost(&n, &x);
            }
            v.remove(&n);
            return;
        }
        if matches!(next.as_str(), "++" | "--" | "+=" | "-=") || matches!(prev.as_str(), "++" | "--") {
            return self.away(&n, v);
        }
        if let Some((c, a)) = call {
            if self.leaves_alone(c, a) {
                let f = self.s(c).to_string();
                if STREAM_USE.contains(&f.as_str()) {
                    self.unchecked(&n, &f, v);
                }
                if !f.contains("printf") || a == 0 {
                    self.touch(&n, i, v);
                }
            } else if !matches!(next.as_str(), "==" | "!=") {
                self.away(&n, v);
            }
            return;
        }
        let compared = matches!(next.as_str(), "==" | "!=" | "&&" | "||" | "?" | "<" | ">") || matches!(prev.as_str(), "==" | "!=" | "&&" | "||" | "!");
        let alone = i == r.0 && i + 1 == r.1 || prev == "(" && next == ")" || prev == "<<" || next.is_empty();
        let math = matches!(next.as_str(), "+" | "-") || matches!(prev.as_str(), "+" | "-");
        let mut set = false;
        let mut k = r.0;
        while k < i {
            match self.s(k) {
                "(" | "[" | "{" => k = self.pair[k],
                "=" => set = true,
                _ => {}
            }
            k += 1;
        }
        if compared && !set {
            return;
        }
        if math && group.is_some_and(|g| g > r.0 && self.s(g - 1) == "*") {
            return self.touch(&n, i, v);
        }
        let given = (r.0..i).any(|k| self.s(k) == "=") || prev == "return";
        if given || !(alone || prev == "<<" || self.t[i].line == self.t[r.0].line && i + 1 == r.1 && r.0 + 1 >= i) {
            self.away(&n, v);
        }
    }
    /// The name is never freed here, nor handed on after this point.
    fn last_use(&self, n: &str, at: usize) -> bool {
        let (a, b) = self.funcs[self.f].body;
        !self.closes_later(n, a) && (at + 1..b).all(|k| self.s(k) != n || matches!(self.s(k + 1), "[" | "->" | "."))
    }
    /// The value after this "=" is a fresh fopen, malloc or new.
    fn assigned_open(&self, eq: usize, end: usize) -> bool {
        (eq + 1..end).any(|k| (FILE_OPEN.contains(&self.s(k)) || MEM_OPEN.contains(&self.s(k)) || (self.cpp && self.s(k) == "new" || matches!(self.s(k), "popen" | "_popen" | "opendir"))) && self.assign(k, eq.saturating_sub(1)) == Some(eq))
    }
    fn touch(&mut self, n: &str, i: usize, v: &Vars) {
        let Some(x) = v.get(n) else { return };
        if x.bits != CLOSED {
            return;
        }
        let done = if x.res.stream() { "closed" } else { "freed" };
        self.report(i, Kind::UseAfter, n, format!("{n} is used after it was {done}"), format!("It no longer belongs to your program, so this can crash or give wrong results. Move this before {}", x.res.fix(n)));
    }
    /// Whether a function only uses what it is given, without closing or keeping it.
    fn leaves_alone(&self, call: usize, arg: usize) -> bool {
        let n = self.s(call);
        if call > 0 && matches!(self.s(call - 1), "." | "->") {
            return false;
        }
        if let Some(f) = self.funcs.iter().position(|f| f.name == n) {
            if f == self.f || self.depth > 3 {
                return f == self.f;
            }
            // Read the function itself to find out.
            return match self.funcs[f].params.get(arg) {
                Some(p) if !p.is_empty() && !self.funcs[f].refs.contains(p) => run(self.file, f, Some(p), self.depth + 1).0,
                _ => false,
            };
        }
        SAFE.contains(&n)
    }
}

/// What the compiler's own critical warnings mean, in plain words. `flag` is its name without "-W".
pub fn explain(flag: &str, text: &str) -> Option<(&'static str, &'static str)> {
    // "expects argument of type 'int *', but argument 2 has type 'int'": an address was needed.
    let pointer = ["expects argument of type", "format specifies type"].iter().find_map(|k| text.split_once(k)).is_some_and(|(_, t)| {
        let (want, got) = t.split_once(" but ").unwrap_or((t, "*"));
        want.contains('*') && !got.contains('*')
    });
    Some(match flag.trim_start_matches("analyzer-") {
        "double-free" => ("This memory is freed twice", "The second time can crash the program or corrupt its memory. Free it only once."),
        "double-fclose" => ("This file is closed twice", "The second time can crash the program. Close it only once."),
        "use-after-free" => ("This memory is used after it was freed", "It no longer belongs to your program. Use it first, and free it last."),
        "file-leak" => ("This file is never closed", "On at least one path the program loses track of it while it is still open. Call fclose before that happens."),
        "malloc-leak" => ("This memory is never freed", "On at least one path the program loses its address before calling free, so it can never be given back."),
        "nonnull" => ("A NULL pointer is used here", "Nothing is stored behind NULL, so the program will crash. Give it a real address first, and check it."),
        "out-of-bounds" | "array-bounds" | "array-bounds-pointer-arithmetic" => ("This goes past the end of an array", "An array of n items ends at index n - 1. Anything beyond belongs to something else."),
        "stringop-overflow" | "format-overflow" | "fortify-source" => ("This writes more than fits", "The extra characters overwrite other memory. Make the array bigger, and remember the ending '\\0'."),
        "uninitialized" | "sometimes-uninitialized" => ("A variable is used before it has a value", "It holds whatever was in memory before, so results are random. Give it a value when you declare it."),
        "free-of-non-heap" | "free-nonheap-object" => ("This was not made with malloc, so it cannot be freed", "Freeing it can crash the program. Remove the free."),
        "mismatching-deallocation" | "mismatched-dealloc" | "mismatched-new-delete" => ("This is released the wrong way", "malloc goes with free, new with delete, new[] with delete[], and fopen with fclose."),
        "return-local-addr" | "return-stack-address" | "dangling-pointer" | "use-of-pointer-in-stale-stack-frame" | "dangling" => ("This points to a variable that no longer exists", "Local variables disappear when their function ends. Return a value, or use memory from malloc."),
        "infinite-recursion" => ("This function calls itself forever", "It never reaches an end, so the program runs out of stack and crashes. Add a case that stops."),
        "div-by-zero" | "division-by-zero" => ("This divides by zero", "Dividing an integer by zero crashes the program."),
        "return-type" if text.contains("no return") || text.contains("control reaches end") || text.contains("does not return a value") => ("This function can end without returning a value", "The caller then gets a random value. Add a return on every path."),
        "write-to-string-literal" | "write-to-const" => ("This changes text that cannot be changed", "Text in quotes is read-only and writing to it crashes. Copy it into an array first: char s[] = \"...\";"),
        "format=" | "format" if pointer => ("scanf or printf gets the wrong kind of value here", "With scanf, numbers need an & in front, as in &n. Otherwise it writes to a random place and crashes."),
        _ => return None,
    })
}
/// Turn one compiler message into a critical finding, if it is one.
pub fn from_compiler(line: usize, col: usize, message: &str) -> Option<Critical> {
    // A thing the compiler cannot even name is too vague to stop anyone for.
    if message.contains("<unknown>") {
        return None;
    }
    let (title, help) = explain(flag_of(message)?, message)?;
    let plain = message.rfind(" [-W").map_or(message, |k| &message[..k]);
    let plain = plain.rfind(" [CWE").map_or(plain, |k| &plain[..k]);
    Some(Critical { line, cols: (col, col + 1), kind: Kind::Compiler, var: String::new(), was: String::new(), title: title.into(), help: format!("{help}\nCompiler: {plain}") })
}
/// Add the compiler's findings to ours, without saying the same thing twice.
pub fn combine(own: Vec<Critical>, more: Vec<Critical>) -> Vec<Critical> {
    let mut all = own;
    for m in more {
        let same = |c: &Critical| {
            let base = c.var.trim_end_matches("[]");
            // GCC reports a leak where the function ends, we report it where it began.
            (c.kind != Kind::Compiler && !base.is_empty() && (m.help.contains(&format!("'{base}'")) || !c.was.is_empty() && m.help.contains(&format!("'{}'", c.was)))) || (c.line == m.line && (c.kind == Kind::Compiler || c.cols.0 == m.cols.0))
        };
        if !all.iter().any(same) {
            all.push(m);
        }
    }
    all.sort_by_key(|c| (c.line, c.cols.0));
    all
}

/// The name in "... [-Wuse-after-free]" at the end of a compiler message.
pub fn flag_of(text: &str) -> Option<&str> {
    let a = text.rfind("[-W")?;
    let s = &text[a + 3..];
    Some(s[..s.find(']')?].trim_start_matches("error="))
}
