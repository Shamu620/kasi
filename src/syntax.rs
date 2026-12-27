//! A C/C++ lexer that works line by line and remembers the state each line starts in,
//! so an edit only re-reads from the edited line down to what is on screen.
use crate::buffer::Buffer;

#[derive(Clone, Debug, PartialEq, Default)]
pub enum State {
    #[default]
    Code,
    Block,
    LineComment,
    Preproc,
    Str(char),
    Raw(String),
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tok {
    Plain,
    Keyword,
    Type,
    Func,
    Macro,
    Number,
    Str,
    Comment,
    Preproc,
    Op,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub tok: Tok,
}

pub const KEYWORDS_C: &[&str] = &[
    "auto", "break", "case", "const", "continue", "default", "do", "else", "enum", "extern", "for", "goto", "if", "inline",
    "register", "restrict", "return", "sizeof", "static", "struct", "switch", "typedef", "union", "volatile", "while",
    "_Alignas", "_Alignof", "_Atomic", "_Generic", "_Noreturn", "_Static_assert", "_Thread_local", "true", "false",
];
pub const KEYWORDS_CPP: &[&str] = &[
    "alignas", "alignof", "asm", "auto", "break", "case", "catch", "class", "co_await", "co_return", "co_yield", "concept",
    "const", "const_cast", "consteval", "constexpr", "constinit", "continue", "decltype", "default", "delete", "do",
    "dynamic_cast", "else", "enum", "explicit", "export", "extern", "false", "final", "for", "friend", "goto", "if", "inline",
    "mutable", "namespace", "new", "noexcept", "nullptr", "operator", "override", "private", "protected", "public", "register",
    "reinterpret_cast", "requires", "return", "sizeof", "static", "static_assert", "static_cast", "struct", "switch",
    "template", "this", "thread_local", "throw", "true", "try", "typedef", "typeid", "typename", "union", "using", "virtual",
    "volatile", "while",
];
pub const TYPES_C: &[&str] = &[
    "char", "double", "float", "int", "long", "short", "signed", "unsigned", "void", "_Bool", "bool", "size_t", "ssize_t",
    "ptrdiff_t", "int8_t", "int16_t", "int32_t", "int64_t", "uint8_t", "uint16_t", "uint32_t", "uint64_t", "intptr_t",
    "uintptr_t", "wchar_t", "FILE", "va_list", "time_t", "clock_t", "intmax_t", "uintmax_t", "jmp_buf", "sig_atomic_t",
];
const TYPES_CPP: &[&str] = &[
    "char8_t", "char16_t", "char32_t", "string", "string_view", "vector", "map", "set", "unordered_map", "unordered_set",
    "pair", "tuple", "array", "deque", "list", "queue", "stack", "priority_queue", "optional", "variant", "function",
    "unique_ptr", "shared_ptr", "weak_ptr", "ostream", "istream", "ifstream", "ofstream", "stringstream", "thread", "mutex",
];

/// Lex one line. Returns the spans and the state the next line starts in.
pub fn lex(line: &[char], state: &State, cpp: bool) -> (Vec<Span>, State) {
    let n = line.len();
    let cont = n > 0 && line[n - 1] == '\\';
    let mut out: Vec<Span> = vec![];
    let mut i = 0;
    let mut preproc = false;
    let push = |out: &mut Vec<Span>, start: usize, end: usize, tok: Tok| {
        if end > start {
            out.push(Span { start, end, tok })
        }
    };
    let find = |from: usize, pat: &str| -> Option<usize> {
        let p: Vec<char> = pat.chars().collect();
        (from..(n + 1).saturating_sub(p.len())).find(|&k| line[k..k + p.len()] == p[..])
    };
    // Finish whatever the previous line left open.
    match state {
        State::Block => match find(0, "*/") {
            Some(k) => {
                push(&mut out, 0, k + 2, Tok::Comment);
                i = k + 2;
            }
            None => {
                push(&mut out, 0, n, Tok::Comment);
                return (out, State::Block);
            }
        },
        State::LineComment => {
            push(&mut out, 0, n, Tok::Comment);
            return (out, if cont { State::LineComment } else { State::Code });
        }
        State::Raw(d) => {
            let end = format!("){d}\"");
            match find(0, &end) {
                Some(k) => {
                    i = k + end.chars().count();
                    push(&mut out, 0, i, Tok::Str);
                }
                None => {
                    push(&mut out, 0, n, Tok::Str);
                    return (out, state.clone());
                }
            }
        }
        State::Str(q) => {
            let (e, closed) = string_end(line, 0, *q);
            push(&mut out, 0, e, Tok::Str);
            if !closed {
                return (out, if cont { state.clone() } else { State::Code });
            }
            i = e;
        }
        State::Preproc => preproc = true,
        State::Code => {}
    }
    let mut only_space = line[..i].iter().all(|c| c.is_whitespace());
    while i < n {
        let c = line[i];
        let next = line.get(i + 1).copied();
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == '/' && next == Some('/') {
            push(&mut out, i, n, Tok::Comment);
            return (out, if cont { State::LineComment } else { State::Code });
        }
        if c == '/' && next == Some('*') {
            match find(i + 2, "*/") {
                Some(k) => {
                    push(&mut out, i, k + 2, Tok::Comment);
                    i = k + 2;
                    continue;
                }
                None => {
                    push(&mut out, i, n, Tok::Comment);
                    return (out, State::Block);
                }
            }
        }
        if c == '#' && only_space {
            preproc = true;
            let mut j = i + 1;
            while j < n && line[j] == ' ' {
                j += 1
            }
            let w = j;
            while j < n && line[j].is_alphanumeric() {
                j += 1
            }
            push(&mut out, i, j, Tok::Preproc);
            let word: String = line[w..j].iter().collect();
            i = j;
            if word == "include" || word == "import" {
                while i < n && line[i] == ' ' {
                    i += 1
                }
                if i < n && line[i] == '<' {
                    let e = find(i, ">").map_or(n, |k| k + 1);
                    push(&mut out, i, e, Tok::Str);
                    i = e;
                }
            }
            only_space = false;
            continue;
        }
        only_space = false;
        if c == '"' || c == '\'' {
            let (e, closed) = string_end(line, i + 1, c);
            push(&mut out, i, e, Tok::Str);
            if !closed && cont {
                return (out, State::Str(c));
            }
            i = e;
            continue;
        }
        if c.is_ascii_digit() || (c == '.' && next.is_some_and(|d| d.is_ascii_digit())) {
            let s = i;
            i += 1;
            while i < n {
                let d = line[i];
                let sep = d == '\'' && line.get(i + 1).is_some_and(|x| x.is_ascii_alphanumeric());
                let sign = (d == '+' || d == '-') && {
                    let p = line[i - 1].to_ascii_lowercase();
                    let hex = i > s + 1 && line[s + 1].eq_ignore_ascii_case(&'x');
                    (p == 'e' && !hex) || (p == 'p' && hex)
                };
                if d.is_alphanumeric() || d == '.' || sep || sign { i += 1 } else { break }
            }
            push(&mut out, s, i, Tok::Number);
            continue;
        }
        if c.is_alphabetic() || c == '_' {
            let s = i;
            while i < n && (line[i].is_alphanumeric() || line[i] == '_') {
                i += 1
            }
            let w: String = line[s..i].iter().collect();
            if i < n && (line[i] == '"' || line[i] == '\'') && matches!(w.as_str(), "L" | "u" | "U" | "u8" | "R" | "LR" | "uR" | "UR" | "u8R") {
                if w.ends_with('R') && line[i] == '"' && cpp {
                    let mut j = i + 1;
                    while j < n && line[j] != '(' && j - i <= 17 {
                        j += 1
                    }
                    if j < n && line[j] == '(' {
                        let d: String = line[i + 1..j].iter().collect();
                        let end = format!("){d}\"");
                        match find(j + 1, &end) {
                            Some(k) => {
                                i = k + end.chars().count();
                                push(&mut out, s, i, Tok::Str);
                                continue;
                            }
                            None => {
                                push(&mut out, s, n, Tok::Str);
                                return (out, State::Raw(d));
                            }
                        }
                    }
                }
                let q = line[i];
                let (e, closed) = string_end(line, i + 1, q);
                push(&mut out, s, e, Tok::Str);
                if !closed && cont {
                    return (out, State::Str(q));
                }
                i = e;
                continue;
            }
            let kw = if cpp { KEYWORDS_CPP } else { KEYWORDS_C };
            let mut k = i;
            while k < n && line[k] == ' ' {
                k += 1
            }
            let call = k < n && line[k] == '(';
            let upper = w.len() > 1 && w.chars().any(|c| c.is_ascii_uppercase()) && !w.chars().any(|c| c.is_lowercase());
            let tok = if kw.contains(&w.as_str()) {
                Tok::Keyword
            } else if TYPES_C.contains(&w.as_str()) || (cpp && !call && TYPES_CPP.contains(&w.as_str())) {
                Tok::Type
            } else if upper {
                Tok::Macro
            } else if call {
                Tok::Func
            } else {
                Tok::Plain
            };
            push(&mut out, s, i, tok);
            continue;
        }
        push(&mut out, i, i + 1, Tok::Op);
        i += 1;
    }
    (out, if preproc && cont { State::Preproc } else { State::Code })
}

fn string_end(line: &[char], mut i: usize, q: char) -> (usize, bool) {
    while i < line.len() {
        match line[i] {
            '\\' => i += 2,
            c if c == q => return (i + 1, true),
            _ => i += 1,
        }
    }
    (line.len(), false)
}

/// Turn clang-format's 2-space levels into 4 spaces (or tabs), keeping lines that are
/// lined up under an opening bracket lined up.
pub fn widen(text: &str, cpp: bool, tabs: bool) -> String {
    let mut out: Vec<String> = vec![];
    let mut state = State::Code;
    // Indent of the line the current statement began on, how much it moved, and open round/square brackets.
    let (mut begin, mut shift, mut depth) = (0usize, 0usize, 0i32);
    for line in text.split('\n') {
        let chars: Vec<char> = line.chars().collect();
        let (spans, next) = lex(&chars, &state, cpp);
        let ind = chars.iter().take_while(|c| **c == ' ').count();
        let rest: String = chars[ind..].iter().collect();
        let fixed = matches!(state, State::Raw(_) | State::Str(_) | State::Preproc) || rest.starts_with('#');
        if rest.is_empty() || fixed {
            out.push(if fixed { line.to_string() } else { String::new() });
        } else {
            let inside = matches!(state, State::Block | State::LineComment);
            // A new statement is at most one level deeper than the last; anything further is a continuation.
            if !inside && depth == 0 && ind <= begin + 2 {
                begin = ind;
                shift = ind;
            }
            let n = ind + shift;
            out.push(if tabs { "\t".repeat(n / 4) + &" ".repeat(n % 4) } else { " ".repeat(n) } + &rest);
        }
        if !fixed {
            for s in spans.iter().filter(|s| s.tok == Tok::Op) {
                depth += match chars[s.start] {
                    '(' | '[' => 1,
                    ')' | ']' => -1,
                    _ => 0,
                };
            }
            depth = depth.max(0);
        }
        state = next;
    }
    out.join("\n")
}

/// Remembers the starting state of every line read so far.
#[derive(Default)]
pub struct Lexer {
    states: Vec<State>,
}
impl Lexer {
    /// Forget everything after `line` (it was edited).
    pub fn invalidate(&mut self, line: usize) {
        self.states.truncate(line + 1);
    }
    /// Whether a line begins inside a "/* ... */" that was opened above it.
    pub fn in_comment(&mut self, b: &Buffer, line: usize, cpp: bool) -> bool {
        self.line(b, line, cpp);
        self.states[line] == State::Block
    }
    pub fn line(&mut self, b: &Buffer, line: usize, cpp: bool) -> Vec<Span> {
        if self.states.is_empty() {
            self.states.push(State::Code);
        }
        while self.states.len() <= line {
            let l = self.states.len() - 1;
            let chars: Vec<char> = b.line_text(l).chars().collect();
            let next = lex(&chars, &self.states[l], cpp).1;
            self.states.push(next);
        }
        let chars: Vec<char> = b.line_text(line).chars().collect();
        lex(&chars, &self.states[line], cpp).0
    }
    /// What the caret is inside of: a token that contains `p`, or a comment/string left open before it.
    pub fn context(&mut self, b: &Buffer, p: usize, cpp: bool) -> Tok {
        let (l, c) = b.lc(p);
        let spans = self.line(b, l, cpp);
        let line = b.line_text(l);
        let n = line.chars().count();
        for s in spans {
            let open_ended = match s.tok {
                // A line comment, or anything unterminated, still holds the caret at its very end.
                Tok::Comment => s.end == n && (!line.ends_with("*/") || line[..].trim_start().starts_with("//")),
                Tok::Str => {
                    let t: Vec<char> = line.chars().skip(s.start).take(s.end - s.start).collect();
                    let q = t.iter().copied().find(|c| "\"'<".contains(*c));
                    s.end == n && match q {
                        Some('<') => t.last() != Some(&'>'),
                        Some(q) => !string_end(&t, t.iter().position(|c| *c == q).unwrap() + 1, q).1,
                        None => true,
                    }
                }
                _ => false,
            };
            if s.start < c && (c < s.end || (c == s.end && open_ended)) && matches!(s.tok, Tok::Comment | Tok::Str) {
                return s.tok;
            }
        }
        if c == 0 && matches!(self.states[l], State::Block | State::Raw(_)) {
            return if self.states[l] == State::Block { Tok::Comment } else { Tok::Str };
        }
        Tok::Plain
    }
    /// The bracket matching the one next to the caret, as (this, other).
    pub fn matching(&mut self, b: &Buffer, caret: usize, cpp: bool) -> Option<(usize, usize)> {
        let at = [Some(caret), caret.checked_sub(1)].into_iter().flatten().find(|&p| {
            b.char(p).is_some_and(|c| "()[]{}".contains(c)) && {
                let (l, c) = b.lc(p);
                self.line(b, l, cpp).iter().any(|s| s.start == c && s.tok == Tok::Op)
            }
        })?;
        let open = b.char(at)?;
        let (want, fwd) = match open {
            '(' => (')', true),
            '[' => (']', true),
            '{' => ('}', true),
            ')' => ('(', false),
            ']' => ('[', false),
            _ => ('{', false),
        };
        let (l0, c0) = b.lc(at);
        let mut depth = 0i32;
        let last = b.lines() - 1;
        let mut l = l0;
        for _ in 0..4000 {
            let text: Vec<char> = b.line_text(l).chars().collect();
            let mut ops: Vec<usize> = self.line(b, l, cpp).iter().filter(|s| s.tok == Tok::Op).map(|s| s.start).collect();
            if !fwd {
                ops.reverse();
            }
            for c in ops {
                if l == l0 && (if fwd { c < c0 } else { c > c0 }) {
                    continue;
                }
                if text[c] == open {
                    depth += 1
                } else if text[c] == want {
                    depth -= 1;
                    if depth == 0 {
                        return Some((at, b.line_start(l) + c));
                    }
                }
            }
            if fwd {
                if l == last {
                    return None;
                }
                l += 1
            } else {
                if l == 0 {
                    return None;
                }
                l -= 1
            }
        }
        None
    }
}
