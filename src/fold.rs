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
