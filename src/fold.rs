//! Collapsing blocks: which lines open one, and which are hidden.
use crate::buffer::{Buffer, Change};
use crate::syntax::{Lexer, Span, Tok};

/// A collapsed block. The lines between its brackets are hidden; the one with the "}" stays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fold {
    /// Positions of the brackets.
    pub open: usize,
    pub close: usize,
    /// The line of the opening one.
    pub line: usize,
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
    for l in 0..b.lines() {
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
                            out.push(Fold { open, close: ls + s.start, line });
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
    let mut v: Vec<(usize, usize)> = folds.iter().map(|f| (f.line + 1, b.line_of(f.close) - 1)).collect();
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
        if c.start > f.open && c.start <= f.close && (c.end_lc.0 > c.start_lc.0 || lines > 0) {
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
        b.char(f.open) == Some('{') && b.char(f.close) == Some('}') && b.line_of(f.open) == f.line && {
            let last = b.line_of(f.close);
            last > f.line + 1 && !at.iter().any(|l| (f.line + 1..last).contains(l))
        }
    });
}
