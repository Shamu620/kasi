//! What the box says when the pointer rests on a name.
//! clangd takes any comment above a function for its description, also switched-off code with an empty line in between.
//! So the text around the name is looked at here, and only a real description is shown.

/// clangd's answer, taken apart.
#[derive(Default, Debug, PartialEq, Clone)]
pub struct Card {
    /// "function", "variable", "macro" and so on.
    pub kind: String,
    /// How it is declared.
    pub code: String,
    pub doc: String,
    pub value: String,
    /// The library header it comes from.
    pub from: String,
}
/// Markdown marks away: `a\_b` is a_b again.
fn plain(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\\' if it.peek().is_some_and(|n| n.is_ascii_punctuation()) => out.extend(it.next()),
            '`' => {}
            _ => out.push(c),
        }
    }
    out.lines().map(str::trim_end).collect::<Vec<_>>().join("\n").trim().to_string()
}
pub fn parse(md: &str) -> Card {
    let (head, rest) = md.split_once("\n\n---\n").unwrap_or((md, ""));
    let mut lines = head.lines().filter(|l| !l.trim().is_empty());
    let title = plain(lines.next().unwrap_or("").trim_start_matches(['#', ' ']));
    let mut c = Card { kind: title.split(' ').next().unwrap_or("").to_string(), ..Default::default() };
    c.from = lines.find_map(|l| l.strip_prefix("provided by ")).map(plain).unwrap_or_default();
    let Some(k) = rest.rfind("```cpp\n") else {
        // Such as an #include: its name and where it is.
        c.code = title;
        c.doc = plain(if rest.is_empty() { head.split_once('\n').map_or("", |x| x.1) } else { rest });
        return c;
    };
    let code = rest[k + 7..].trim_end().trim_end_matches("```");
    let code: Vec<&str> = code.trim().lines().map(|l| ["public: ", "private: ", "protected: "].iter().find_map(|p| l.strip_prefix(p)).unwrap_or(l)).filter(|l| !l.contains("(anonymous")).collect();
    c.code = code.join("\n");
    let mid = rest[..k].trim_end().trim_end_matches("---");
    let mut doc = vec![];
    for p in mid.split("\n\n").map(str::trim_end).filter(|p| !p.trim().is_empty()) {
        let t = p.trim();
        // The declaration says all of this already.
        let known = ["→ ", "Type: ", "Parameters:", "- `", "Size: ", "Offset: ", "Alignment: ", "Passed "].iter().any(|k| t.starts_with(k));
        match t.strip_prefix("Value = ") {
            Some(v) if doc.is_empty() => c.value = plain(v),
            _ if doc.is_empty() && known => {}
            _ => doc.push(plain(p)),
        }
    }
    c.doc = doc.join("\n\n");
    c
}

/// Where a comment starts on this line, if any; text in quotes does not count.
fn comment_at(s: &str) -> Option<usize> {
    let mut quote = None;
    let mut it = s.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        match (quote, c) {
            (Some(_), '\\') => { it.next(); }
            (Some(q), _) => if c == q { quote = None },
            (None, '"' | '\'') => quote = Some(c),
            (None, '/') if matches!(it.peek(), Some((_, '/' | '*'))) => return Some(i),
            _ => {}
        }
    }
    None
}
/// Words instead of switched-off code.
fn words(lines: &[String]) -> Option<String> {
    let full: Vec<&str> = lines.iter().map(|l| l.trim()).filter(|l| l.chars().any(char::is_alphanumeric) || matches!(*l, "{" | "}")).collect();
    let code = |l: &&&str| l.ends_with([';', '{', '}']) || l.starts_with(['#', '}']) || (l.ends_with(')') && l.contains('(') && !l.split('(').next().unwrap_or("").trim().contains(' '));
    if full.is_empty() || full.iter().filter(code).count() * 2 >= full.len() {
        return None;
    }
    Some(full.join("\n"))
}
fn bare(l: &str) -> String {
    let t = l.trim();
    let t = ["///<", "///", "//!", "//", "/**<", "/**", "/*!", "/*"].iter().find_map(|p| t.strip_prefix(p)).unwrap_or(t);
    let t = t.trim_end().strip_suffix("*/").unwrap_or(t);
    let u = t.trim_start();
    // The star that decorates each line of a long comment.
    if u.starts_with("* ") || u == "*" || u.starts_with("**") { u.trim_start_matches('*').to_string() } else { t.to_string() }
}
/// The comment right above a declaration whose name is on line `at`. Nothing if an empty line lies between.
pub fn above(line: &dyn Fn(usize) -> Option<String>, at: usize) -> Option<String> {
    // The declaration may have begun higher up, with its type or "template <...>".
    let mut top = at;
    while top > 0 && at - top < 12 {
        let l = line(top - 1)?;
        let cut = comment_at(&l).unwrap_or(l.len());
        let t = l[..cut].trim();
        if t.is_empty() || t.starts_with(['#', '*']) || l.trim_end().ends_with("*/") || t.ends_with([';', '{', '}', ':', ',']) {
            break;
        }
        top -= 1;
    }
    let mut got = vec![];
    let mut k = top;
    if k > 0 && line(k - 1)?.trim_end().ends_with("*/") && !line(k - 1)?.trim_start().starts_with("//") {
        loop {
            if k == 0 || got.len() > 200 {
                return None;
            }
            k -= 1;
            let l = line(k)?;
            got.push(bare(&l));
            if let Some(p) = l.find("/*") {
                // Behind code on the same line it belongs to that code.
                if !l[..p].trim().is_empty() {
                    return None;
                }
                break;
            }
        }
    } else {
        while k > 0 && got.len() <= 200 {
            let l = line(k - 1)?;
            if !l.trim_start().starts_with("//") {
                break;
            }
            got.push(bare(&l));
            k -= 1;
        }
    }
    got.reverse();
    words(&got)
}
/// The comment behind a declaration on the same line, as in "int id; // number on the card".
pub fn behind(l: &str) -> Option<String> {
    let p = comment_at(l)?;
    if l[..p].trim().is_empty() { None } else { words(&[bare(&l[p..])]) }
}
/// Whether what is declared here has its code here, rather than only being announced.
pub fn has_body(line: &dyn Fn(usize) -> Option<String>, at: usize) -> bool {
    for k in at..at + 40 {
        let Some(l) = line(k) else { return false };
        let cut = comment_at(&l).unwrap_or(l.len());
        if let Some(c) = l[..cut].chars().find(|c| matches!(c, '{' | ';')) {
            return c == '{';
        }
    }
    false
}
/// Other places in the same file where this function is announced: "int add(int, int);" at the left edge.
pub fn announced(text: impl Iterator<Item = String>, name: &str) -> Vec<usize> {
    text.enumerate()
        .filter(|(_, l)| {
            l.starts_with(|c: char| c.is_alphabetic() || c == '_') && l.match_indices(name).any(|(i, _)| {
                l[i + name.len()..].trim_start().starts_with('(') && i > 0 && !l[..i].ends_with(|c: char| c.is_alphanumeric() || c == '_')
            })
        })
        .map(|x| x.0)
        .take(20)
        .collect()
}
