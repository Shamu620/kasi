//! Collapsing blocks: which lines open one, and which are hidden.
use crate::buffer::{Buffer, Change};
use crate::syntax::{Lexer, Span, Tok};

/// A collapsed block. The lines between its brackets are hidden; the one with the "}" stays.
/// Of a block of comments only the first line stays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fold {
    /// Positions of the brackets, or of the first and last character of the comments.
    pub open: usize,
    pub close: usize,
    /// The line of the opening one.
    pub line: usize,
    /// It is a block of comments.
    pub note: bool,
}
impl Fold {
    /// The last line it hides.
    pub fn last(&self, b: &Buffer) -> usize {
        b.line_of(self.close) - usize::from(!self.note)
    }
}

/// Nothing but comment on this line. An empty line counts inside "/* ... */".
fn only_comment(b: &Buffer, lx: &mut Lexer, line: usize, cpp: bool) -> bool {
    let spans = lx.line(b, line, cpp);
    let text = b.line_text(line);
    if text.trim().is_empty() {
        return lx.in_comment(b, line, cpp);
    }
    let mut k = 0;
    text.chars().enumerate().filter(|(_, c)| !c.is_whitespace()).all(|(i, _)| {
        while spans.get(k).is_some_and(|s| s.end <= i) {
            k += 1;
        }
        spans.get(k).is_some_and(|s| s.start <= i && s.tok == Tok::Comment)
    })
}
/// Whether at least three lines of comment start here. Two are not worth an arrow.
pub fn notes_open(b: &Buffer, lx: &mut Lexer, line: usize, cpp: bool) -> bool {
    line + 2 < b.lines() && !b.line_text(line).trim().is_empty() && (line..line + 3).all(|l| only_comment(b, lx, l, cpp)) && (line == 0 || !only_comment(b, lx, line - 1, cpp))
}

/// Column of the bracket that opens a block on this line and leaves it open.
pub fn opens(text: &[char], spans: &[Span]) -> Option<usize> {
    let mut st = vec![];
    for s in spans.iter().filter(|s| s.tok == Tok::Op) {
        match text.get(s.start) {
            Some('{') => st.push(s.start),
            Some('}') => { st.pop(); }
            _ => {}
        }
    }
    st.first().copied()
}
/// Every block of more than one hidden line, from top to bottom.
pub fn blocks(b: &Buffer, lx: &mut Lexer, cpp: bool) -> Vec<Fold> {
    let (mut st, mut out): (Vec<(usize, usize)>, Vec<Fold>) = (vec![], vec![]);
    // The first line of the comments being passed.
    let mut note: Option<usize> = None;
    for l in 0..=b.lines() {
        if l < b.lines() && only_comment(b, lx, l, cpp) {
            note.get_or_insert(l);
            continue;
        }
        if let Some(line) = note.take() {
            // Empty lines at the end belong to nobody (an unfinished comment has them).
            let last = (line..l).rev().find(|l| !b.line_text(*l).trim().is_empty()).unwrap_or(line);
            if last >= line + 2 {
                let open = b.line_start(line) + b.indent_of(line).chars().count();
                let end = b.line_text(last).trim_end().chars().count();
                out.push(Fold { open, close: b.line_start(last) + end - 1, line, note: true });
            }
        }
        if l == b.lines() {
            break;
        }
        let spans = lx.line(b, l, cpp);
        if spans.is_empty() {
            continue;
        }
        let text: Vec<char> = b.line_text(l).chars().collect();
        let ls = b.line_start(l);
        for s in spans.iter().filter(|s| s.tok == Tok::Op) {
            match text[s.start] {
                '{' => st.push((ls + s.start, l)),
                '}' => {
                    if let Some((open, line)) = st.pop() {
                        if l > line + 1 {
                            out.push(Fold { open, close: ls + s.start, line, note: false });
                        }
                    }
                }
                _ => {}
            }
        }
    }
    out.sort_by_key(|f| f.open);
    out
}
/// The lines hidden by some folds, as sorted ranges that do not overlap.
pub fn hidden(folds: &[Fold], b: &Buffer) -> Vec<(usize, usize)> {
    let mut v: Vec<(usize, usize)> = folds.iter().map(|f| (f.line + 1, f.last(b))).collect();
    v.sort();
    let mut out: Vec<(usize, usize)> = vec![];
    for (a, z) in v {
        match out.last_mut() {
            Some(l) if a <= l.1 + 1 => l.1 = l.1.max(z),
            _ => out.push((a, z)),
        }
    }
    out
}
/// Follow an edit. A block whose hidden lines are changed opens again, except for changes within
/// one line, such as renaming.
pub fn follow(folds: &mut Vec<Fold>, c: &Change) {
    folds.retain_mut(|f| {
        let touches = |p: usize| c.start <= p && p < c.old_end;
        if touches(f.open) || touches(f.close) {
            return false;
        }
        let lines = c.text.matches('\n').count();
        let one_line = c.end_lc.0 == c.start_lc.0 && lines == 0;
        // Of comments, only the line that is seen may change.
        if c.start > f.open && c.start <= f.close && !(one_line && (!f.note || c.start_lc.0 == f.line)) {
            return false;
        }
        if c.old_end <= f.open {
            f.line = f.line + lines - (c.end_lc.0 - c.start_lc.0);
        }
        (f.open, f.close) = (c.map(f.open, true), c.map(f.close, true));
        true
    });
}
/// Drop what no longer is a block (after an undo, say) and what hides a caret.
pub fn check(folds: &mut Vec<Fold>, b: &Buffer) {
    let at: Vec<usize> = b.carets().iter().flat_map(|s| [b.line_of(s.head), b.line_of(s.anchor)]).collect();
    folds.retain(|f| {
        let whole = if f.note { b.char(f.open) == Some('/') && matches!(b.char(f.open + 1), Some('/' | '*')) && f.close < b.len() } else { b.char(f.open) == Some('{') && b.char(f.close) == Some('}') };
        whole && b.line_of(f.open) == f.line && {
            let last = f.last(b);
            last > f.line && !at.iter().any(|l| (f.line + 1..=last).contains(l))
        }
    });
}

/// Ctrl+/. On lines that hold nothing but comment it takes the comment away, whether "//" or "/* ... */".
/// Other lines get "//" in front.
pub fn toggle_comment(b: &mut Buffer, lx: &mut Lexer, cpp: bool) {
    let (from, to) = b.sel_lines();
    let blank = |b: &Buffer, l: usize| b.line_text(l).trim().is_empty();
    let off = (from..=to).any(|l| !blank(b, l) || lx.in_comment(b, l, cpp)) && (from..=to).all(|l| blank(b, l) || only_comment(b, lx, l, cpp));
    // A "/* ... */" is taken as a whole, also when only a part of it is selected.
    let (mut a, mut z) = (from, to);
    while a > 0 && lx.in_comment(b, a, cpp) {
        a -= 1;
    }
    while z + 1 < b.lines() && lx.in_comment(b, z + 1, cpp) {
        z += 1;
    }
    if !off {
        let lines: Vec<usize> = (a..=z).filter(|l| !blank(b, *l)).collect();
        let col = lines.iter().map(|&l| b.indent_of(l).chars().count()).min().unwrap_or(0);
        return b.group(|b| {
            for &l in &lines {
                let s = b.line_start(l) + col;
                b.edit_keep(s, s, "// ");
            }
        });
    }
    // What to cut from each line, and whether a line that is empty afterwards should go too.
    let mut cuts: Vec<(usize, Vec<(usize, usize)>, bool)> = vec![];
    for l in a..=z {
        let text: Vec<char> = b.line_text(l).chars().collect();
        let mut inside = lx.in_comment(b, l, cpp);
        let goes_on = l + 1 < b.lines() && lx.in_comment(b, l + 1, cpp);
        let spans = lx.line(b, l, cpp);
        let two = |i: usize, x: char, y: char| text.get(i) == Some(&x) && text.get(i + 1) == Some(&y);
        let (mut cut, mut marks, mut i) = (vec![], false, 0);
        loop {
            if inside {
                let Some(e) = (i..text.len()).find(|k| two(*k, '*', '/')) else { break };
                let mut s = e;
                while s > i && text[s - 1] == '*' {
                    s -= 1;
                }
                if s > i && text[s - 1] == ' ' && !text[..s].iter().all(|c| c.is_whitespace()) {
                    s -= 1;
                }
                cut.push((s, e + 2));
                (inside, marks, i) = (false, true, e + 2);
                if l > to {
                    break;
                }
            }
            // The next comment on this line.
            let Some(s) = spans.iter().filter(|s| s.tok == Tok::Comment && s.end > i).map(|s| s.start.max(i)).next() else { break };
            let Some(s) = (s..text.len()).find(|k| !text[*k].is_whitespace()) else { break };
            if two(s, '/', '/') {
                if l >= from {
                    cut.push((s, s + 2 + usize::from(text.get(s + 2) == Some(&' '))));
                }
                break;
            }
            if !two(s, '/', '*') {
                break;
            }
            let closes = (s + 2..text.len()).any(|k| two(k, '*', '/'));
            let mut e = s + 2;
            while text.get(e) == Some(&'*') && text.get(e + 1) != Some(&'/') {
                e += 1;
            }
            if text.get(e) == Some(&' ') {
                e += 1;
            }
            // Above the selection only the comment that reaches into it counts.
            if l >= from || (!closes && goes_on) {
                cut.push((s, e));
                (inside, marks, i) = (true, true, e);
            } else {
                let Some(k) = (s + 2..text.len()).find(|k| two(*k, '*', '/')) else { break };
                i = k + 2;
            }
        }
        if !cut.is_empty() {
            cuts.push((l, cut, marks));
        }
    }
    b.group(|b| {
        for (l, cut, marks) in cuts.into_iter().rev() {
            let start = b.line_start(l);
            for (s, e) in cut.into_iter().rev() {
                b.edit_keep(start + s, start + e, "");
            }
            if marks && blank(b, l) && b.lines() > 1 {
                // The line held only "/*" or "*/".
                if l + 1 < b.lines() { b.edit_keep(start, b.line_start(l + 1), "") } else { b.edit_keep(start - 1, b.line_end(l), "") }
            }
        }
    });
}
