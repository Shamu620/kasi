//! Completion: fuzzy matching, ranking, instant local suggestions, snippets and postfix templates.
use crate::buffer::{Buffer, is_word};
use crate::clib;
use crate::syntax::{KEYWORDS_C, KEYWORDS_CPP, Lexer, TYPES_C, Tok};
use serde_json::Value;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Server,
    Word,
    Keyword,
    Snippet,
    Postfix,
    /// A standard library name we know, with its header.
    Std,
}
#[derive(Clone, Debug)]
pub struct Item {
    /// What fuzzy matching runs against, and what the list shows in the main colour.
    pub name: String,
    /// Shown dimmed right after the name: a signature.
    pub sig: String,
    /// Shown at the right: a type or a short note.
    pub detail: String,
    pub kind: Kind,
    pub source: Source,
    /// Snippet syntax if `snippet`, otherwise plain.
    pub insert: String,
    pub snippet: bool,
    /// Range to replace, as (line, col) pairs, if the server gave one.
    pub range: Option<[usize; 4]>,
    /// More edits that come with it, such as an added #include.
    pub extra: Vec<([usize; 4], String)>,
    pub include: Option<String>,
    pub base: f32,
    pub deprecated: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Func,
    Var,
    Field,
    Type,
    Keyword,
    Macro,
    File,
    Const,
    Snippet,
    Module,
    Word,
}

#[derive(Clone, Debug)]
pub struct Ranked {
    pub item: Item,
    /// Char positions of `item.name` that matched.
    pub hits: Vec<usize>,
    pub score: f32,
    pub overloads: usize,
}

/// Fuzzy match. The first typed letter must begin a word in the candidate, so junk never matches.
/// Returns 0..=1 (1 = exact start, same case) and the matched positions.
pub fn fuzzy(pat: &str, cand: &str) -> Option<(f32, Vec<usize>)> {
    if pat.is_empty() {
        return Some((0.6, vec![]));
    }
    let p: Vec<char> = pat.chars().collect();
    let c: Vec<char> = cand.chars().take(96).collect();
    if p.len() > c.len() || p.len() > 64 {
        return None;
    }
    let low = |x: char| x.to_lowercase().next().unwrap_or(x);
    let starts: Vec<bool> = (0..c.len())
        .map(|i| {
            i == 0
                || (is_word(c[i]) && c[i] != '_' && !(is_word(c[i - 1]) && c[i - 1] != '_'))
                || (c[i].is_uppercase() && c[i - 1].is_lowercase())
                || (c[i].is_ascii_digit() && !c[i - 1].is_ascii_digit())
        })
        .collect();
    const NO: f32 = -1e9;
    let (n, m) = (p.len(), c.len());
    // best[i][j]: best score with p[i] matched at c[j]
    let mut best = vec![vec![NO; m]; n];
    let mut from = vec![vec![usize::MAX; m]; n];
    for i in 0..n {
        let mut carry = (NO, usize::MAX);
        for j in i..m {
            if i > 0 && j >= 2 && best[i - 1][j - 2] > carry.0 {
                carry = (best[i - 1][j - 2], j - 2);
            }
            if low(p[i]) != low(c[j]) {
                continue;
            }
            let unit = 1.0 + if starts[j] { 0.9 } else { 0.0 } + if p[i] == c[j] { 0.1 } else { 0.0 };
            if i == 0 {
                if starts[j] {
                    best[0][j] = unit + if j == 0 { 1.0 } else { -0.3 };
                }
                continue;
            }
            let run = if j > 0 { best[i - 1][j - 1] } else { NO };
            let consecutive = if run > NO / 2.0 { run + unit + 0.8 } else { NO };
            // A jump that lands mid-word is weak.
            let jump = if carry.0 > NO / 2.0 { carry.0 + unit - if starts[j] { 0.2 } else { 1.0 } } else { NO };
            if consecutive >= jump && consecutive > NO / 2.0 {
                best[i][j] = consecutive;
                from[i][j] = j - 1;
            } else if jump > NO / 2.0 {
                best[i][j] = jump;
                from[i][j] = carry.1;
            }
        }
    }
    let (mut j, s) = best[n - 1].iter().copied().enumerate().max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)))?;
    if s < NO / 2.0 {
        return None;
    }
    let mut hits = vec![j];
    for i in (1..n).rev() {
        j = from[i][j];
        hits.push(j);
    }
    hits.reverse();
    // The best possible: a same-case prefix.
    let max = 3.0 + (n as f32 - 1.0) * 1.9;
    let mut q = (s / max).clamp(0.05, 1.0);
    let prefix = hits.iter().enumerate().all(|(i, &h)| i == h);
    if prefix {
        q = q.max(0.9);
        if n == cand.chars().count() {
            q += 0.35;
        }
    }
    // Slightly prefer shorter names.
    q -= (m as f32 - n as f32).min(40.0) * 0.0015;
    Some((q.max(0.02), hits))
}

/// Whether a match skips to a letter that does not start a word.
fn scattered(name: &str, hits: &[usize]) -> bool {
    let c: Vec<char> = name.chars().collect();
    hits.windows(2).any(|w| {
        let j = w[1];
        j != w[0] + 1 && is_word(c[j - 1]) && c[j - 1] != '_' && !(c[j].is_uppercase() && c[j - 1].is_lowercase())
    })
}

/// How often things get used in ordinary C and C++. clangd scores all members of a class
/// about the same, which other editors then show alphabetically.
fn popularity(name: &str) -> f32 {
    const TOP: &[&str] = &[
        "push_back", "size", "printf", "cout", "begin", "end", "empty", "clear", "insert", "find", "endl", "cin", "scanf", "emplace_back", "c_str", "length", "back",
        "front", "pop_back", "push", "pop", "top", "first", "second", "substr", "count", "append", "get", "at", "reserve",
        "resize", "erase", "malloc", "free", "strlen", "strcmp", "strcpy", "string",
        "vector", "std", "return", "int", "for", "if", "while", "main", "fgets", "iostream", "stdio.h", "stdlib.h", "string.h",
    ];
    const GOOD: &[&str] = &[
        "map", "unordered_map", "set", "pair", "sort", "getline", "to_string", "stoi", "max", "min", "swap", "move",
        "make_unique", "make_shared", "unique_ptr", "shared_ptr", "calloc", "realloc", "fopen", "fclose", "fprintf", "fscanf",
        "snprintf", "sprintf", "memset", "memcpy", "strcat", "strncpy", "strtol", "atoi", "puts", "putchar", "getchar", "exit",
        "abs", "sqrt", "pow", "rand", "srand", "time", "perror", "FILE", "NULL", "size_t", "stdout", "stdin", "stderr", "data",
        "assign", "reverse", "accumulate", "cerr", "ifstream", "ofstream", "stringstream", "algorithm", "vector", "math.h",
        "ctype.h", "stdbool.h", "stdint.h", "time.h", "cstdio", "cstdlib", "cstring", "cmath", "memory", "array", "function",
        "else", "switch", "struct", "class", "const", "void", "char", "double", "float", "bool", "auto", "include", "define",
        "nullptr", "true", "false", "isdigit", "isalpha", "isspace", "toupper", "tolower", "emplace", "contains", "open",
        "close", "is_open", "ignore", "what", "value", "has_value", "reset", "rbegin", "rend", "assert", "public", "private",
        "namespace", "using", "break", "continue", "sizeof", "typedef",
    ];
    let name = name.trim_end_matches(['>', '"']);
    if let Some(i) = TOP.iter().position(|t| *t == name) {
        // Earlier in the list is more common, which settles ties such as push_back over pop_back.
        1.5 - 0.2 * i as f32 / TOP.len() as f32
    } else if GOOD.contains(&name) {
        1.18
    } else if name.starts_with("operator") || name.starts_with('~') {
        0.35
    } else if matches!(name, "iomanip" | "fstream" | "sstream" | "utility" | "tuple") {
        1.05
    } else {
        1.0
    }
}

/// Filter, collapse overloads and sort. `recent` maps a name to how many picks ago it was last chosen.
pub fn rank(items: &[Item], pat: &str, recent: &HashMap<String, u32>) -> Vec<Ranked> {
    let mut out: Vec<Ranked> = vec![];
    let mut seen: HashMap<(String, u8), usize> = HashMap::new();
    for it in items {
        // Library internals only show when asked for.
        if it.source == Source::Server && it.name.starts_with('_') && !pat.starts_with('_') && it.kind != Kind::Keyword
            && (it.name.starts_with("__") || it.name.chars().nth(1).is_some_and(|c| c.is_uppercase()))
        {
            continue;
        }
        let Some((f, hits)) = fuzzy(pat, &it.name) else { continue };
        let pop = popularity(&it.name);
        // A short pattern that jumps into the middle of a word is a coincidence, except for household names (pf = printf).
        if pat.chars().count() < 4 && pop <= 1.0 && scattered(&it.name, &hits) {
            continue;
        }
        let group = match it.source {
            Source::Snippet => 1,
            Source::Postfix => 2,
            _ => 0,
        };
        let key = (it.name.clone(), group);
        if let Some(&i) = seen.get(&key) {
            let prev: &mut Ranked = &mut out[i];
            if prev.item.source == Source::Server && it.source == Source::Server {
                prev.overloads += 1;
            }
            continue;
        }
        let used = recent.get(&it.name).map_or(1.0, |&ago| 1.0 + 0.45 / (1.0 + ago as f32 * 0.15));
        let mut score = it.base * pop * used * f * f;
        // Header macros in capitals are rarely wanted when typing in small letters.
        if it.kind == Kind::Macro && pop <= 1.0 && it.source == Source::Server && !pat.chars().any(char::is_uppercase) {
            score *= 0.45;
        }
        if far_away(it) {
            score *= 0.2;
        } else if it.source == Source::Server && pop <= 1.0 && it.insert.starts_with("std::") {
            score *= 0.65;
        }
        if it.deprecated {
            score *= 0.4;
        }
        seen.insert(key, out.len());
        out.push(Ranked { item: it.clone(), hits, score, overloads: 0 });
    }
    out.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.item.name.len().cmp(&b.item.name.len())).then_with(|| a.item.name.cmp(&b.item.name)));
    out.truncate(200);
    out
}

/// Drop annotations from system headers that only add noise.
pub fn tidy(s: &str) -> String {
    let mut t = s.to_string();
    for w in ["_Nonnull", "_Nullable", "__restrict", "restrict"] {
        if t.contains(w) {
            t = t.replace(&format!(" {w}"), "").replace(w, "");
        }
    }
    while t.contains("  ") {
        t = t.replace("  ", " ");
    }
    t
}
/// Names already reachable here, or directly in std::. The rest (std::pmr::vector) are seldom meant.
pub fn far_away(it: &Item) -> bool {
    let q = it.insert.split(['(', '<']).next().unwrap_or("");
    let q = q.strip_prefix("std::").unwrap_or(q);
    it.source == Source::Server && q.contains("::") && !it.name.contains("::")
}

/// Read the server's answer.
pub fn from_server(v: &Value) -> Vec<Item> {
    let items = v.get("items").unwrap_or(v).as_array().cloned().unwrap_or_default();
    items
        .iter()
        .filter_map(|x| {
            let s = |k: &str| x.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            let label = s("label").trim().to_string();
            let mut name = s("filterText");
            if name.is_empty() {
                name = label.clone();
            }
            let sig = label.strip_prefix(&name).unwrap_or("").to_string();
            let edit = x.get("textEdit");
            let insert = edit.and_then(|e| e["newText"].as_str()).map(String::from).unwrap_or_else(|| s("insertText"));
            let insert = if insert.is_empty() { name.clone() } else { insert };
            // "vector<$0>": people type the "<" themselves, so leave it to them.
            let insert = insert.strip_suffix("<$0>").map(String::from).unwrap_or(insert);
            let extra: Vec<_> = x["additionalTextEdits"]
                .as_array()
                .map(|a| a.iter().filter_map(|e| Some((range(&e["range"])?, e["newText"].as_str()?.to_string()))).collect())
                .unwrap_or_default();
            let include = extra.iter().find_map(|(_, t): &([usize; 4], String)| t.trim().strip_prefix("#include ").map(|h| h.trim().to_string()));
            let kind = match x["kind"].as_i64().unwrap_or(1) {
                2..=4 => Kind::Func,
                5 | 10 => Kind::Field,
                6 | 18 => Kind::Var,
                7 | 8 | 13 | 22 | 25 => Kind::Type,
                9 => Kind::Module,
                14 => Kind::Keyword,
                15 => Kind::Snippet,
                17 | 19 => Kind::File,
                20 | 21 | 12 => Kind::Const,
                1 => if x.get("documentation").is_some() || !s("detail").is_empty() { Kind::Macro } else { Kind::Word },
                _ => Kind::Word,
            };
            let text = x["insertTextFormat"].as_i64() == Some(2);
            Some(Item {
                sig: tidy(&sig),
                // Types from inside the library's machinery tell nobody anything.
                detail: Some(tidy(&s("detail"))).filter(|d| !d.contains("__")).unwrap_or_default(),
                kind,
                source: Source::Server,
                snippet: text,
                insert,
                range: edit.and_then(|e| range(&e["range"])),
                extra,
                include,
                base: x["score"].as_f64().unwrap_or(0.8) as f32,
                deprecated: x["deprecated"].as_bool().unwrap_or(false)
                    || x["tags"].as_array().is_some_and(|t| t.iter().any(|t| t.as_i64() == Some(1))),
                name,
            })
        })
        .collect()
}
pub fn range(r: &Value) -> Option<[usize; 4]> {
    let g = |a: &str, b: &str| r[a][b].as_u64().map(|x| x as usize);
    Some([g("start", "line")?, g("start", "character")?, g("end", "line")?, g("end", "character")?])
}
/// Before a file is parsed clangd guesses from words alone. Those answers have only plain, "deprecated" text items.
pub fn is_guess(items: &[Item]) -> bool {
    !items.is_empty() && items.iter().all(|i| i.kind == Kind::Word && i.detail.is_empty())
}

fn local(name: &str, kind: Kind, source: Source, insert: &str, detail: &str, base: f32) -> Item {
    Item {
        name: name.into(),
        sig: String::new(),
        detail: detail.into(),
        kind,
        source,
        insert: insert.into(),
        snippet: matches!(source, Source::Snippet | Source::Postfix),
        range: None,
        extra: vec![],
        include: None,
        base,
        deprecated: false,
    }
}

/// Where completion is being asked for.
#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    /// Ordinary code; the word being typed starts at `.0`.
    Word(usize),
    /// After `.`, `->` or `::`.
    Member(usize),
    /// Inside #include <...> or "..."
    Include(usize),
    /// After a # at the start of a line.
    Directive(usize),
    No,
}
pub fn place(b: &Buffer, lx: &mut Lexer, p: usize, cpp: bool) -> Place {
    let (l, _) = b.lc(p);
    let ls = b.line_start(l);
    let head = b.slice(ls, p);
    let t = head.trim_start();
    if let Some(rest) = t.strip_prefix('#') {
        let rest = rest.trim_start();
        if let Some(inc) = rest.strip_prefix("include") {
            let inc = inc.trim_start();
            if (inc.starts_with('<') && !inc.contains('>')) || (inc.starts_with('"') && inc.matches('"').count() == 1) {
                let tail = inc[1..].rsplit('/').next().unwrap_or("");
                return Place::Include(p - tail.chars().count());
            }
            return Place::No;
        }
        if rest.chars().all(is_word) {
            return Place::Directive(p - rest.chars().count());
        }
    }
    if lx.context(b, p, cpp) != Tok::Plain {
        return Place::No;
    }
    let start = b.word_at(p).0;
    let word = b.slice(start, p);
    // Not while typing a number such as 0x1F or 3.
    if word.starts_with(|c: char| c.is_ascii_digit()) {
        return Place::No;
    }
    let mut q = start;
    while q > ls && b.before(q) == Some(' ') {
        q -= 1;
    }
    let two = if q >= ls + 2 { b.slice(q - 2, q) } else { String::new() };
    if two == "->" || two == "::" {
        return Place::Member(start);
    }
    if b.before(q) == Some('.') {
        let mut k = q - 1;
        while k > ls && b.char(k - 1).is_some_and(|c| c.is_alphanumeric() || c == '.' || c == '_') {
            k -= 1;
        }
        // `3.` is a number, `...` is a pack.
        return if b.char(k).is_some_and(|c| c.is_ascii_digit()) || two == ".." { Place::No } else { Place::Member(start) };
    }
    Place::Word(start)
}

/// Suggestions that need no server, so they can appear in the same frame as the key press.
pub fn instant(b: &Buffer, lx: &mut Lexer, p: usize, cpp: bool, place: &Place) -> Vec<Item> {
    let mut out = vec![];
    match place {
        Place::No => {}
        Place::Member(start) => out.extend(postfix(b, *start, cpp)),
        Place::Include(start) => {
            let ls = b.line_start(b.line_of(p));
            let angle = b.slice(ls, *start).contains('<');
            if angle && b.before(*start) == Some('<') {
                let c;
                let heads: &[&str] = if cpp {
                    &["iostream", "vector", "string", "algorithm", "map", "set", "unordered_map", "fstream", "sstream", "memory",
                      "iomanip", "cmath", "cstdio", "cstdlib", "cstring", "queue", "stack", "array", "utility", "functional",
                      "numeric", "chrono", "thread", "random", "limits", "stdexcept"]
                } else {
                    c = clib::headers().collect::<Vec<_>>();
                    &c
                };
                let close = if b.char(p) == Some('>') { "" } else { ">" };
                out.extend(heads.iter().map(|h| local(h, Kind::File, Source::Keyword, &format!("{h}{close}"), "", 0.8)));
            }
        }
        Place::Directive(_) => {
            let q = if cpp { "include <$0" } else { "include <$0" };
            out.push(local("include", Kind::Keyword, Source::Snippet, q, "<...>", 1.0));
            for d in ["define", "ifdef", "ifndef", "endif", "if", "else", "elif", "undef", "pragma once", "error"] {
                out.push(local(d, Kind::Keyword, Source::Keyword, d, "", 0.8));
            }
        }
        Place::Word(start) => {
            let ls = b.line_start(b.line_of(p));
            let first = b.slice(ls, *start).trim().is_empty();
            let at_top = first && b.char(ls).is_none_or(|c| !c.is_whitespace()) && ls == *start;
            let mut kws: Vec<&str> = if cpp { KEYWORDS_CPP.to_vec() } else { KEYWORDS_C.to_vec() };
            kws.extend(TYPES_C.iter().filter(|t| !cpp || **t != "_Bool"));
            out.extend(kws.iter().map(|k| local(k, Kind::Keyword, Source::Keyword, k, "", 0.62)));
            out.extend(words(b, lx, *start, cpp));
            if cpp {
                out.extend(std_names(b));
            } else {
                // These come with their header instead.
                out.retain(|i| i.source != Source::Keyword || !clib::names().any(|n| n.1 == i.name));
                out.extend(c_names(b));
            }
            if first {
                out.extend(snippets(cpp, at_top));
            }
        }
    }
    out
}

const STD: &[(&str, &str)] = &[
    ("iostream", "cout cin cerr clog endl"),
    ("string", "string to_string stoi stol stod getline"),
    ("vector", "vector"), ("map", "map multimap"), ("set", "set multiset"), ("unordered_map", "unordered_map"), ("unordered_set", "unordered_set"),
    ("array", "array"), ("deque", "deque"), ("list", "list"), ("queue", "queue priority_queue"), ("stack", "stack"), ("tuple", "tuple make_tuple tie"),
    ("utility", "pair make_pair move swap forward"), ("optional", "optional nullopt"), ("variant", "variant"), ("string_view", "string_view"),
    ("algorithm", "sort stable_sort reverse find find_if count count_if max min max_element min_element binary_search lower_bound upper_bound unique remove_if transform for_each any_of all_of none_of fill copy next_permutation"),
    ("numeric", "accumulate iota gcd lcm"), ("memory", "unique_ptr shared_ptr weak_ptr make_unique make_shared"),
    ("functional", "function greater less hash bind"), ("fstream", "ifstream ofstream fstream"), ("sstream", "stringstream istringstream ostringstream"),
    ("iomanip", "setw setprecision setfill"), ("ios", "fixed"), ("stdexcept", "runtime_error invalid_argument out_of_range logic_error"), ("exception", "exception"),
    ("thread", "thread"), ("mutex", "mutex lock_guard unique_lock"), ("chrono", "chrono"), ("random", "mt19937 random_device uniform_int_distribution"),
    ("limits", "numeric_limits"), ("cmath", "sqrt pow"), ("bitset", "bitset"),
];
/// The header of a name in std::.
pub fn std_header(name: &str) -> Option<&'static str> {
    STD.iter().find(|(_, n)| n.split(' ').any(|n| n == name)).map(|s| s.0)
}
/// C library names, each with the header it needs, even before the header is there.
fn c_names(b: &Buffer) -> Vec<Item> {
    let inc = clib::includes(b);
    clib::names()
        .map(|(h, n, kind)| {
            let call = kind == Kind::Func;
            let mut it = local(n, kind, Source::Std, &format!("{n}{}", if call { "($0)" } else { "" }), h, if n.len() < 3 { 0.6 } else { 0.7 });
            it.snippet = call;
            if !clib::covered(&inc.have, h, n) {
                let (at, text) = clib::add(b, &inc, h);
                let (l, c) = b.lc(at);
                it.extra = vec![([l, c, l, c], text)];
                it.include = Some(format!("<{h}>"));
            }
            it
        })
        .collect()
}
/// `so` offers std::sort and adds <algorithm>, even before the header is there.
fn std_names(b: &Buffer) -> Vec<Item> {
    let inc = clib::includes(b);
    let (have, using) = (&inc.have, inc.using);
    let mut out = vec![];
    for (h, names) in STD {
        let missing = !have.iter().any(|x| x == h || x == "bits/stdc++.h");
        for n in names.split(' ') {
            let kind = match n {
                "cout" | "cin" | "cerr" | "clog" | "nullopt" => Kind::Var,
                "chrono" => Kind::Module,
                "endl" | "fixed" | "getline" | "tie" => Kind::Func,
                _ if "string to_string stoi stol stod".contains(n) && n != "string" => Kind::Func,
                _ if matches!(*h, "algorithm" | "numeric" | "iomanip" | "cmath") || n.starts_with("make_") || matches!(n, "move" | "swap" | "forward" | "bind") => Kind::Func,
                _ => Kind::Type,
            };
            let call = kind == Kind::Func && !matches!(n, "endl" | "fixed");
            let q = if using { "" } else { "std::" };
            let mut it = local(n, kind, Source::Std, &format!("{q}{n}{}", if call { "($0)" } else { "" }), if using { "" } else { "std::" }, 0.72);
            it.snippet = call;
            if missing {
                let (at, text) = clib::add(b, &inc, h);
                let (l, c) = b.lc(at);
                it.extra = vec![([l, c, l, c], text)];
                it.include = Some(format!("<{h}>"));
            }
            out.push(it);
        }
    }
    out
}

/// Names used elsewhere in this file, nearest first.
fn words(b: &Buffer, lx: &mut Lexer, start: usize, cpp: bool) -> Vec<Item> {
    let here = b.line_of(start);
    let (lo, hi) = (here.saturating_sub(3000), (here + 3000).min(b.lines()));
    let mut best: HashMap<String, (usize, Kind)> = HashMap::new();
    for l in lo..hi {
        let spans = lx.line(b, l, cpp);
        if spans.is_empty() {
            continue;
        }
        let text: Vec<char> = b.line_text(l).chars().collect();
        let ls = b.line_start(l);
        for s in spans {
            let kind = match s.tok {
                Tok::Plain => Kind::Word,
                Tok::Func => Kind::Func,
                Tok::Macro => Kind::Macro,
                Tok::Type => Kind::Type,
                _ => continue,
            };
            if s.end - s.start < 2 || ls + s.start == start {
                continue;
            }
            let w: String = text[s.start..s.end].iter().collect();
            let d = here.abs_diff(l);
            let e = best.entry(w).or_insert((d, kind));
            e.0 = e.0.min(d);
        }
    }
    best.into_iter().map(|(w, (d, k))| local(&w, k, Source::Word, &w, "", 0.7 + 0.2 / (1.0 + d as f32 / 20.0))).collect()
}

fn snippets(cpp: bool, top: bool) -> Vec<Item> {
    let mut v: Vec<(&str, &str, &str)> = vec![];
    if top {
        v.push(("main", "int main(void) {\n    $0\n    return 0;\n}", "int main(void)"));
        v.push(("mainargs", "int main(int argc, char *argv[]) {\n    $0\n    return 0;\n}", "int main(argc, argv)"));
        v.push(("struct", if cpp { "struct ${1:Name} {\n    $0\n};" } else { "typedef struct {\n    $0\n} ${1:Name};" }, "struct { ... }"));
        if cpp {
            v.push(("class", "class ${1:Name} {\npublic:\n    ${1:Name}() = default;\n    $0\n\nprivate:\n};", "class { ... }"));
        }
    } else {
        v.push(("fori", "for (int i = 0; i < ${1:n}; i++) {\n    $0\n}", "for (int i = 0; ...)"));
        v.push(("for", "for (${1:int i = 0}; ${2:i < n}; ${3:i++}) {\n    $0\n}", "for (...) { ... }"));
        v.push(("while", "while (${1:condition}) {\n    $0\n}", "while (...) { ... }"));
        v.push(("if", "if (${1:condition}) {\n    $0\n}", "if (...) { ... }"));
        v.push(("ifelse", "if (${1:condition}) {\n    $0\n} else {\n    \n}", "if ... else ..."));
        v.push(("switch", "switch (${1:value}) {\n    case ${2:0}:\n        $0\n        break;\n    default:\n        break;\n}", "switch (...) { ... }"));
        v.push(("do", "do {\n    $0\n} while (${1:condition});", "do { ... } while"));
        if cpp {
            v.push(("foreach", "for (const auto& ${1:item} : ${2:items}) {\n    $0\n}", "for (auto& x : xs)"));
            v.push(("try", "try {\n    $0\n} catch (const std::exception& e) {\n    \n}", "try ... catch"));
        }
    }
    v.into_iter().map(|(n, body, d)| local(n, Kind::Snippet, Source::Snippet, body, d, 0.6)).collect()
}

/// The expression that ends just before `end`: names, member access, calls and indexing.
fn expression(b: &Buffer, end: usize) -> Option<usize> {
    let mut i = end;
    loop {
        match b.before(i)? {
            c if c == ')' || c == ']' => {
                let open = if c == ')' { '(' } else { '[' };
                let mut depth = 0;
                loop {
                    let x = b.before(i)?;
                    i -= 1;
                    if x == c {
                        depth += 1
                    } else if x == open {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    } else if x == '\n' {
                        return None;
                    }
                }
                // `(a + b)` alone is a whole expression; `f(x)` continues to the name.
                if !b.before(i).is_some_and(|c| is_word(c) || c == ')' || c == ']') {
                    break;
                }
            }
            c if is_word(c) => {
                i = b.word_at(i).0;
                let two = if i >= 2 { b.slice(i - 2, i) } else { String::new() };
                if two == "->" || two == "::" {
                    i -= 2;
                } else if b.before(i) == Some('.') {
                    i -= 1;
                } else {
                    break;
                }
            }
            _ => return None,
        }
        if i == 0 {
            break;
        }
    }
    (i < end).then_some(i)
}

/// `value.if` turns into `if (value) { }`, and so on.
fn postfix(b: &Buffer, start: usize, cpp: bool) -> Vec<Item> {
    if b.before(start) != Some('.') {
        return vec![];
    }
    let dot = start - 1;
    let Some(s) = expression(b, dot) else { return vec![] };
    let raw = b.slice(s, dot);
    let ls = b.line_start(b.line_of(s));
    let statement = b.slice(ls, s).trim().is_empty();
    let e = raw.replace('\\', "\\\\").replace('$', "\\$").replace('}', "\\}");
    let bare = raw.strip_prefix('(').and_then(|r| r.strip_suffix(')')).filter(|r| !r.contains(['(', ')'])).map(|r| r.to_string());
    let cond = bare.unwrap_or_else(|| e.clone());
    let mut v: Vec<(&str, String, &str)> = vec![];
    if statement {
        v.push(("if", format!("if ({cond}) {{\n    $0\n}}"), "if (expr)"));
        v.push(("while", format!("while ({cond}) {{\n    $0\n}}"), "while (expr)"));
        v.push(("fori", format!("for (int i = 0; i < {e}; i++) {{\n    $0\n}}"), "for (i < expr)"));
        if cpp {
            v.push(("for", format!("for (auto& ${{1:item}} : {e}) {{\n    $0\n}}"), "for (auto& x : expr)"));
            v.push(("cout", format!("std::cout << {e} << std::endl;$0"), "std::cout << expr"));
        } else {
            v.push(("for", format!("for (size_t i = 0; i < sizeof({e}) / sizeof({e}[0]); i++) {{\n    $0\n}}"), "loop over an array"));
        }
        v.push(("printf", format!("printf(\"${{1:%d}}\\\\n\", {e});$0"), "printf(expr)"));
        v.push(("return", format!("return {e};$0"), "return expr"));
        v.push(("switch", format!("switch ({cond}) {{\n    case ${{1:0}}:\n        $0\n        break;\n    default:\n        break;\n}}"), "switch (expr)"));
    }
    v.push(("not", format!("!{e}$0"), "!expr"));
    v.push(("par", format!("({e})$0"), "(expr)"));
    v.push(("sizeof", format!("sizeof({e})$0"), "sizeof(expr)"));
    let (l1, c1) = b.lc(s);
    let (l2, c2) = b.lc(start);
    v.into_iter()
        .map(|(n, body, d)| {
            let mut it = local(n, Kind::Snippet, Source::Postfix, &body, d, 0.5);
            it.range = Some([l1, c1, l2, c2]);
            it
        })
        .collect()
}

/// A snippet turned into text plus its stops, as (number, start, end) in chars. Stop 0 comes last.
pub fn expand(snippet: &str) -> (String, Vec<(u32, usize, usize)>) {
    let c: Vec<char> = snippet.chars().collect();
    let (mut out, mut stops): (Vec<char>, Vec<(u32, usize, usize)>) = (vec![], vec![]);
    let mut i = 0;
    while i < c.len() {
        match c[i] {
            '\\' if i + 1 < c.len() => {
                out.push(c[i + 1]);
                i += 2;
            }
            '$' if c.get(i + 1).is_some_and(|d| d.is_ascii_digit()) => {
                i += 1;
                let mut n = 0;
                while let Some(d) = c.get(i).and_then(|d| d.to_digit(10)) {
                    n = n * 10 + d;
                    i += 1;
                }
                stops.push((n, out.len(), out.len()));
            }
            '$' if c.get(i + 1) == Some(&'{') && c.get(i + 2).is_some_and(|d| d.is_ascii_digit()) => {
                i += 2;
                let mut n = 0;
                while let Some(d) = c.get(i).and_then(|d| d.to_digit(10)) {
                    n = n * 10 + d;
                    i += 1;
                }
                if c.get(i) == Some(&':') {
                    i += 1
                }
                let s = out.len();
                while i < c.len() && c[i] != '}' {
                    if c[i] == '\\' && i + 1 < c.len() {
                        i += 1
                    }
                    out.push(c[i]);
                    i += 1;
                }
                i += 1;
                stops.push((n, s, out.len()));
            }
            x => {
                out.push(x);
                i += 1;
            }
        }
    }
    stops.sort_by_key(|s| if s.0 == 0 { u32::MAX } else { s.0 });
    (out.into_iter().collect(), stops)
}

/// What accepting an item leaves behind for the editor to follow.
pub struct Applied {
    /// Groups of ranges to Tab through; ranges in one group hold the same text.
    pub stops: Vec<Vec<(usize, usize)>>,
}

/// Put an item into the buffer. `start` is where the typed word begins; `whole` also replaces the rest of the word.
pub fn accept(b: &mut Buffer, it: &Item, start: usize, whole: bool) -> Applied {
    let caret = b.sel.head;
    let line = b.line_of(caret);
    let (mut s, mut e) = (start.min(caret), caret);
    if let Some([l1, c1, ..]) = it.range {
        if l1 == line {
            s = b.pos(l1, c1).min(caret);
        }
    }
    let tail = b.word_at(caret).1;
    if whole {
        e = tail;
    }
    let ind = b.indent_of(line);
    let (mut text, mut stops) = if it.snippet { expand(&it.insert) } else { (it.insert.clone(), vec![]) };
    // Do not double a bracket that is already there.
    if text.ends_with("()") && b.char(e) == Some('(') {
        text.truncate(text.len() - 2);
        stops.clear();
    }
    if it.kind == Kind::File && text.ends_with(['>', '"']) && b.char(e) == text.chars().last() {
        e += 1;
    }
    if text.contains('\n') && !ind.is_empty() {
        // Line up the snippet's later lines with this one.
        let w = ind.chars().count();
        let chars: Vec<char> = text.chars().collect();
        let added = |p: usize| chars[..p].iter().filter(|c| **c == '\n').count() * w;
        for st in &mut stops {
            (st.1, st.2) = (st.1 + added(st.1), st.2 + added(st.2));
        }
        text = text.replace('\n', &format!("\n{ind}"));
    }
    let call = text.ends_with("()") && it.kind == Kind::Func;
    let mut extra: Vec<(usize, usize, String)> =
        it.extra.iter().map(|(r, t)| (b.pos(r[0], r[1]), b.pos(r[2], r[3]), t.clone())).filter(|x| x.1 <= s).collect();
    extra.sort_by(|a, b| b.0.cmp(&a.0));
    let mut at = s;
    b.group(|b| {
        b.edit(s, e, &text);
        for (x, y, t) in &extra {
            b.edit_keep(*x, *y, t);
            at = at + t.chars().count() - (y - x);
        }
    });
    let mut groups: Vec<(u32, Vec<(usize, usize)>)> = vec![];
    for (n, x, y) in stops {
        match groups.iter_mut().find(|g| g.0 == n) {
            Some(g) => g.1.push((at + x, at + y)),
            None => groups.push((n, vec![(at + x, at + y)])),
        }
    }
    if let Some(g) = groups.first() {
        let (x, y) = g.1[0];
        b.set_sel(crate::buffer::Sel { anchor: x, head: y });
        if call && x == y && b.char(x) == Some(')') {
            // Typing ")" steps over the one just inserted.
            b.auto_closed.push(x);
        }
    }
    let mut stops: Vec<_> = groups.into_iter().map(|g| g.1).collect();
    if stops.len() == 1 {
        stops.clear();
    }
    Applied { stops }
}
