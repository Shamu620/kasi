//! The text of one file: a rope, a selection, undo/redo and every editing command.
//! All positions are char indices. Line endings are always '\n' in memory.
use ropey::Rope;

pub const TAB: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Sel {
    pub anchor: usize,
    pub head: usize,
}
impl Sel {
    pub fn at(p: usize) -> Self {
        Sel { anchor: p, head: p }
    }
    pub fn start(&self) -> usize {
        self.anchor.min(self.head)
    }
    pub fn end(&self) -> usize {
        self.anchor.max(self.head)
    }
    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }
}

/// One change, with the line/column it had *before* it was applied (what a language server needs).
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub start: usize,
    pub old_end: usize,
    pub new_end: usize,
    pub start_lc: (usize, usize),
    pub end_lc: (usize, usize),
    pub text: String,
}
impl Change {
    /// Where a position lands after this change. `right`: stick to the end of text inserted exactly there.
    pub fn map(&self, p: usize, right: bool) -> usize {
        if p < self.start || (p == self.start && !(right && self.start == self.old_end)) {
            p
        } else if p >= self.old_end {
            p - self.old_end + self.new_end
        } else {
            self.new_end
        }
    }
}

#[derive(Clone, Debug)]
struct Edit {
    start: usize,
    removed: String,
    inserted: String,
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Typing,
    Erasing,
    Other,
}
#[derive(Clone, Debug)]
struct Group {
    id: u64,
    kind: Kind,
    edits: Vec<Edit>,
    before: Sel,
    after: Sel,
}

pub struct Buffer {
    pub rope: Rope,
    pub sel: Sel,
    pub crlf: bool,
    pub bom: bool,
    /// Bumped on every change.
    pub version: i32,
    /// Changes not yet collected by the owner.
    pub changes: Vec<Change>,
    undo: Vec<Group>,
    redo: Vec<Group>,
    depth: usize,
    merge_ok: bool,
    next_id: u64,
    saved_id: Option<u64>,
    goal: Option<usize>,
    undo_bytes: usize,
    /// Old history was dropped, so an empty undo list is no longer the file as opened.
    floor: bool,
    /// Closing brackets/quotes this editor inserted itself; typing them again steps over them.
    pub auto_closed: Vec<usize>,
}

pub fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}
fn class(c: char) -> u8 {
    if c == '\n' {
        3
    } else if c.is_whitespace() {
        0
    } else if is_word(c) {
        1
    } else {
        2
    }
}
fn closer(c: char) -> Option<char> {
    Some(match c {
        '(' => ')',
        '[' => ']',
        '{' => '}',
        '"' => '"',
        '\'' => '\'',
        _ => return None,
    })
}

impl Buffer {
    pub fn new(text: &str) -> Self {
        let bom = text.starts_with('\u{feff}');
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let crlf = text.contains("\r\n");
        let rope = if crlf { Rope::from_str(&text.replace("\r\n", "\n")) } else { Rope::from_str(text) };
        Buffer {
            rope,
            sel: Sel::default(),
            crlf,
            bom,
            version: 1,
            changes: vec![],
            undo: vec![],
            redo: vec![],
            depth: 0,
            merge_ok: false,
            next_id: 1,
            saved_id: Some(0),
            goal: None,
            undo_bytes: 0,
            floor: false,
            auto_closed: vec![],
        }
    }

    // ---- reading ----
    pub fn len(&self) -> usize {
        self.rope.len_chars()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn lines(&self) -> usize {
        self.rope.len_lines()
    }
    pub fn char(&self, p: usize) -> Option<char> {
        self.rope.get_char(p)
    }
    pub fn before(&self, p: usize) -> Option<char> {
        if p == 0 { None } else { self.char(p - 1) }
    }
    pub fn text(&self) -> String {
        self.rope.to_string()
    }
    pub fn slice(&self, a: usize, b: usize) -> String {
        let b = b.min(self.len());
        self.rope.slice(a.min(b)..b).to_string()
    }
    /// The text as it should be written to disk.
    pub fn disk_text(&self) -> String {
        let t = self.text();
        let t = if self.crlf { t.replace('\n', "\r\n") } else { t };
        if self.bom { format!("\u{feff}{t}") } else { t }
    }
    pub fn line_of(&self, p: usize) -> usize {
        self.rope.char_to_line(p.min(self.len()))
    }
    pub fn line_start(&self, line: usize) -> usize {
        self.rope.line_to_char(line.min(self.lines()))
    }
    /// End of a line, not counting its newline.
    pub fn line_end(&self, line: usize) -> usize {
        if line + 1 < self.lines() { self.line_start(line + 1) - 1 } else { self.len() }
    }
    pub fn line_text(&self, line: usize) -> String {
        self.slice(self.line_start(line), self.line_end(line))
    }
    pub fn lc(&self, p: usize) -> (usize, usize) {
        let l = self.line_of(p);
        (l, p.min(self.len()) - self.line_start(l))
    }
    pub fn pos(&self, line: usize, col: usize) -> usize {
        if line >= self.lines() {
            return self.len();
        }
        (self.line_start(line) + col).min(self.line_end(line))
    }
    pub fn word_at(&self, p: usize) -> (usize, usize) {
        let (mut a, mut b) = (p.min(self.len()), p.min(self.len()));
        while self.before(a).is_some_and(is_word) {
            a -= 1;
        }
        while self.char(b).is_some_and(is_word) {
            b += 1;
        }
        (a, b)
    }
    pub fn selected(&self) -> String {
        self.slice(self.sel.start(), self.sel.end())
    }
    /// Column on screen, with tabs expanded.
    pub fn visual_col(&self, p: usize) -> usize {
        let s = self.line_start(self.line_of(p));
        self.rope.slice(s..p.min(self.len())).chars().fold(0, |v, c| if c == '\t' { v / TAB * TAB + TAB } else { v + 1 })
    }
    pub fn from_visual(&self, line: usize, vcol: usize) -> usize {
        let (s, e) = (self.line_start(line), self.line_end(line));
        let mut v = 0;
        for (i, c) in self.rope.slice(s..e).chars().enumerate() {
            let w = if c == '\t' { TAB - v % TAB } else { 1 };
            if v + w > vcol {
                return if (vcol - v) * 2 >= w && w > 1 { s + i + 1 } else { s + i };
            }
            v += w;
        }
        e
    }

    // ---- saved state ----
    fn current_id(&self) -> u64 {
        self.undo.last().map_or(if self.floor { u64::MAX } else { 0 }, |g| g.id)
    }
    pub fn dirty(&self) -> bool {
        self.saved_id != Some(self.current_id())
    }
    pub fn mark_saved(&mut self) {
        self.saved_id = Some(self.current_id());
        self.merge_ok = false;
    }
    pub fn mark_unsaved(&mut self) {
        self.saved_id = None;
    }

    // ---- the one place text changes ----
    fn raw(&mut self, start: usize, end: usize, text: &str) -> String {
        let removed = self.slice(start, end);
        let ch = Change {
            start,
            old_end: end,
            new_end: start + text.chars().count(),
            start_lc: self.lc(start),
            end_lc: self.lc(end),
            text: text.to_string(),
        };
        if end > start {
            self.rope.remove(start..end);
        }
        if !text.is_empty() {
            self.rope.insert(start, text);
        }
        self.auto_closed.retain(|&p| p < start || p >= end);
        for p in &mut self.auto_closed {
            *p = ch.map(*p, true);
        }
        self.version += 1;
        self.changes.push(ch);
        removed
    }

    fn edit_kind(&mut self, start: usize, end: usize, text: &str, kind: Kind) {
        let end = end.min(self.len());
        let start = start.min(end);
        // Rope lines are '\n' only; anything pasted is normalised here.
        let norm;
        let text = if text.contains('\r') {
            norm = text.replace("\r\n", "\n").replace('\r', "\n");
            &norm
        } else {
            text
        };
        if start == end && text.is_empty() {
            return;
        }
        let before = self.sel;
        let removed = self.raw(start, end, text);
        self.redo.clear();
        self.goal = None;
        let id = self.next_id;
        self.next_id += 1;
        let edit = Edit { start, removed, inserted: text.to_string() };
        let head = start + text.chars().count();
        let after = Sel::at(head);
        let saved = self.saved_id;
        let merge = self.merge_ok
            && self.undo.last().is_some_and(|g| {
                saved != Some(g.id)
                    && (self.depth > 0
                        || (kind != Kind::Other && g.kind == kind && g.after == before && {
                            let last = g.edits.last().unwrap();
                            // A new word after a space starts a new undo step.
                            !(kind == Kind::Typing
                                && (last.inserted.ends_with(char::is_whitespace) && !text.starts_with(char::is_whitespace)
                                    || text.contains('\n')))
                        }))
            });
        if merge {
            let g = self.undo.last_mut().unwrap();
            g.edits.push(edit);
            g.after = after;
            g.id = id;
        } else {
            self.undo.push(Group { id, kind, edits: vec![edit], before, after });
            // Keep undo history from growing without end in a long session.
            self.undo_bytes += self.undo.last().map_or(0, |g| g.edits.iter().map(|e| e.removed.len() + e.inserted.len() + 64).sum::<usize>());
            if self.undo.len() > 10_000 || (self.undo_bytes > 32 << 20 && self.undo.len() > 50) {
                self.undo.drain(..self.undo.len() / 4);
                self.undo_bytes = self.undo.iter().flat_map(|g| &g.edits).map(|e| e.removed.len() + e.inserted.len() + 64).sum();
                self.floor = true;
            }
        }
        self.merge_ok = true;
        self.sel = after;
    }

    /// Replace a range. The caret ends after the new text.
    pub fn edit(&mut self, start: usize, end: usize, text: &str) {
        self.edit_kind(start, end, text, Kind::Other)
    }
    /// Replace a range without disturbing the caret (it moves with the text around it).
    pub fn edit_keep(&mut self, start: usize, end: usize, text: &str) {
        let s = self.sel;
        let n = self.changes.len();
        self.edit(start, end, text);
        if let Some(c) = self.changes.get(n).cloned() {
            self.set_sel_raw(Sel { anchor: c.map(s.anchor, true), head: c.map(s.head, true) });
        }
    }
    /// Run several edits as a single undo step.
    pub fn group<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        if self.depth == 0 {
            self.merge_ok = false;
        }
        self.depth += 1;
        let r = f(self);
        self.depth -= 1;
        if self.depth == 0 {
            self.merge_ok = false;
        }
        r
    }
    fn set_sel_raw(&mut self, s: Sel) {
        let n = self.len();
        self.sel = Sel { anchor: s.anchor.min(n), head: s.head.min(n) };
        if self.depth > 0 {
            if let Some(g) = self.undo.last_mut() {
                g.after = self.sel;
            }
        }
    }
    pub fn undo(&mut self) -> bool {
        let Some(g) = self.undo.pop() else { return false };
        for e in g.edits.iter().rev() {
            self.raw(e.start, e.start + e.inserted.chars().count(), &e.removed);
        }
        self.sel = g.before;
        self.redo.push(g);
        self.merge_ok = false;
        self.goal = None;
        self.auto_closed.clear();
        true
    }
    pub fn redo(&mut self) -> bool {
        let Some(g) = self.redo.pop() else { return false };
        for e in &g.edits {
            self.raw(e.start, e.start + e.removed.chars().count(), &e.inserted);
        }
        self.sel = g.after;
        self.undo.push(g);
        self.merge_ok = false;
        self.goal = None;
        self.auto_closed.clear();
        true
    }

    // ---- moving ----
    pub fn set_sel(&mut self, s: Sel) {
        self.set_sel_raw(s);
        if self.depth == 0 {
            self.merge_ok = false;
        }
        self.goal = None;
    }
    pub fn move_to(&mut self, p: usize, extend: bool) {
        let p = p.min(self.len());
        self.set_sel(Sel { anchor: if extend { self.sel.anchor } else { p }, head: p });
    }
    pub fn left(&mut self, extend: bool, word: bool) {
        let p = if !extend && !self.sel.is_empty() && !word {
            self.sel.start()
        } else if word {
            self.word_left(self.sel.head)
        } else {
            self.sel.head.saturating_sub(1)
        };
        self.move_to(p, extend)
    }
    pub fn right(&mut self, extend: bool, word: bool) {
        let p = if !extend && !self.sel.is_empty() && !word {
            self.sel.end()
        } else if word {
            self.word_right(self.sel.head)
        } else {
            self.sel.head + 1
        };
        self.move_to(p, extend)
    }
    pub fn word_left(&self, mut p: usize) -> usize {
        while self.before(p).is_some_and(|c| class(c) == 0) {
            p -= 1;
        }
        if let Some(c) = self.before(p) {
            let k = class(c);
            if k == 3 {
                return p - 1;
            }
            while self.before(p).is_some_and(|c| class(c) == k) {
                p -= 1;
            }
        }
        p
    }
    pub fn word_right(&self, mut p: usize) -> usize {
        if let Some(c) = self.char(p) {
            let k = class(c);
            if k == 3 {
                return p + 1;
            }
            while self.char(p).is_some_and(|c| class(c) == k) {
                p += 1;
            }
        }
        while self.char(p).is_some_and(|c| class(c) == 0) {
            p += 1;
        }
        p
    }
    pub fn vertical(&mut self, lines: isize, extend: bool) {
        let from = if !extend && !self.sel.is_empty() {
            if lines < 0 { self.sel.start() } else { self.sel.end() }
        } else {
            self.sel.head
        };
        let goal = self.goal.unwrap_or_else(|| self.visual_col(from));
        let line = self.line_of(from) as isize + lines;
        let p = if line < 0 {
            0
        } else if line as usize >= self.lines() {
            self.len()
        } else {
            self.from_visual(line as usize, goal)
        };
        self.move_to(p, extend);
        self.goal = Some(goal);
    }
    pub fn home(&mut self, extend: bool) {
        let l = self.line_of(self.sel.head);
        let s = self.line_start(l);
        let first = s + self.indent_of(l).chars().count();
        let p = if self.sel.head == first { s } else { first };
        self.move_to(p, extend)
    }
    pub fn end(&mut self, extend: bool) {
        self.move_to(self.line_end(self.line_of(self.sel.head)), extend)
    }
    pub fn select_word(&mut self, p: usize) {
        let (a, b) = self.word_at(p);
        let (a, b) = if a == b { (p, (p + 1).min(self.line_end(self.line_of(p)))) } else { (a, b) };
        self.set_sel(Sel { anchor: a, head: b });
    }
    pub fn select_line(&mut self, line: usize) {
        self.set_sel(Sel { anchor: self.line_start(line), head: self.line_start(line + 1).min(self.len()) });
    }
    pub fn select_all(&mut self) {
        self.set_sel(Sel { anchor: 0, head: self.len() });
    }

    // ---- editing commands ----
    pub fn indent_of(&self, line: usize) -> String {
        self.rope.slice(self.line_start(line)..self.line_end(line)).chars().take_while(|c| *c == ' ' || *c == '\t').collect()
    }
    fn unit(&self) -> &'static str {
        // Follow the file's own style: tabs if its first indented line uses one.
        for l in 0..self.lines().min(400) {
            match self.char(self.line_start(l)) {
                Some('\t') => return "\t",
                Some(' ') if self.char(self.line_start(l) + 1) == Some(' ') => return "    ",
                _ => {}
            }
        }
        "    "
    }

    /// Text typed on the keyboard. `in_code` is false inside strings and comments.
    pub fn type_text(&mut self, t: &str, in_code: bool) {
        let mut it = t.chars();
        let (Some(c), None) = (it.next(), it.next()) else {
            return self.insert(t);
        };
        let p = self.sel.head;
        let next = self.char(p);
        if self.sel.is_empty() && next == Some(c) && self.auto_closed.contains(&p) {
            self.auto_closed.retain(|&q| q != p);
            // Moving, not editing: the undo step before stays as it is.
            self.set_sel(Sel::at(p + 1));
            return;
        }
        if let Some(cl) = closer(c) {
            if !self.sel.is_empty() && in_code {
                let (a, b) = (self.sel.start(), self.sel.end());
                let s = self.selected();
                self.group(|me| {
                    me.edit(a, b, &format!("{c}{s}{cl}"));
                    me.set_sel(Sel { anchor: a + 1, head: b + 1 });
                });
                return;
            }
            let next_ok = next.is_none_or(|n| n.is_whitespace() || ")]};,".contains(n));
            let quote = c == '"' || c == '\'';
            let prev_ok = !quote || self.before(p).is_none_or(|b| !is_word(b) && b != c && b != '\\')
                || (c == '"' && matches!(self.word_before(p).as_str(), "L" | "R" | "u" | "U" | "u8"));
            if in_code && self.sel.is_empty() && next_ok && prev_ok {
                self.edit_kind(p, p, &format!("{c}{cl}"), Kind::Typing);
                self.set_sel_typing(p + 1);
                self.auto_closed.push(p + 1);
                return;
            }
        }
        if c == '}' && self.sel.is_empty() && in_code {
            let l = self.line_of(p);
            let ls = self.line_start(l);
            if p > ls && self.slice(ls, p).chars().all(|c| c == ' ' || c == '\t') {
                if let Some(open) = self.enclosing_open(p) {
                    let ind = self.indent_of(self.line_of(open));
                    self.group(|me| me.edit(ls, p, &format!("{ind}}}")));
                    return;
                }
            }
        }
        self.insert_typed(t);
    }
    fn word_before(&self, p: usize) -> String {
        self.slice(self.word_at(p).0, p)
    }
    fn set_sel_typing(&mut self, p: usize) {
        self.sel = Sel::at(p);
        if let Some(g) = self.undo.last_mut() {
            g.after = self.sel;
        }
    }
    fn insert_typed(&mut self, t: &str) {
        self.edit_kind(self.sel.start(), self.sel.end(), t, Kind::Typing);
    }
    /// Nearest unmatched '{' before `p` (a plain scan; braces inside strings are rare enough here).
    fn enclosing_open(&self, p: usize) -> Option<usize> {
        let mut depth = 0;
        let mut i = p;
        let mut chars = self.rope.chars_at(p);
        while let Some(c) = chars.prev() {
            i -= 1;
            match c {
                '}' => depth += 1,
                '{' if depth == 0 => return Some(i),
                '{' => depth -= 1,
                _ => {}
            }
        }
        None
    }
    /// Insert (paste) text over the selection.
    pub fn insert(&mut self, t: &str) {
        self.edit(self.sel.start(), self.sel.end(), t);
        self.merge_ok = false;
    }
    pub fn newline(&mut self, in_code: bool) {
        let (a, b) = (self.sel.start(), self.sel.end());
        let l = self.line_of(a);
        let head = self.slice(self.line_start(l), a);
        let ind: String = head.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
        let code = head.trim();
        let unit = self.unit();
        let label = code.ends_with(':')
            && (code.starts_with("case ") || matches!(code, "default:" | "public:" | "private:" | "protected:"));
        let opens = in_code && (code.ends_with('{') || label);
        self.group(|me| {
            if opens {
                let deeper = format!("\n{ind}{unit}");
                let caret = a + deeper.chars().count();
                if code.ends_with('{') && me.char(b) == Some('}') {
                    me.edit(a, b, &format!("{deeper}\n{ind}"));
                    me.set_sel(Sel::at(caret));
                } else {
                    me.edit(a, b, &deeper);
                }
            } else {
                me.edit(a, b, &format!("\n{ind}"));
            }
        });
    }
    pub fn backspace(&mut self, word: bool) {
        if !self.sel.is_empty() {
            return self.edit(self.sel.start(), self.sel.end(), "");
        }
        let p = self.sel.head;
        if p == 0 {
            return;
        }
        if word {
            return self.edit(self.word_left(p), p, "");
        }
        // An empty pair we made goes away together.
        if self.auto_closed.contains(&p) && self.before(p).and_then(closer) == self.char(p) {
            return self.edit(p - 1, p + 1, "");
        }
        let ls = self.line_start(self.line_of(p));
        let col = p - ls;
        let n = if col > 0 && self.slice(ls, p).chars().all(|c| c == ' ') { (col - 1) % TAB + 1 } else { 1 };
        self.edit_kind(p - n, p, "", Kind::Erasing);
    }
    pub fn delete(&mut self, word: bool) {
        if !self.sel.is_empty() {
            return self.edit(self.sel.start(), self.sel.end(), "");
        }
        let p = self.sel.head;
        let e = if word { self.word_right(p) } else { (p + 1).min(self.len()) };
        self.edit_kind(p, e, "", Kind::Erasing);
    }
    /// Lines touched by the selection; a selection ending at column 0 does not include that last line.
    pub fn sel_lines(&self) -> (usize, usize) {
        let (a, b) = (self.line_of(self.sel.start()), self.line_of(self.sel.end()));
        if b > a && self.sel.end() == self.line_start(b) { (a, b - 1) } else { (a, b) }
    }
    pub fn tab(&mut self) {
        let unit = self.unit();
        let (a, b) = self.sel_lines();
        if self.line_of(self.sel.start()) == self.line_of(self.sel.end()) {
            let t = if unit == "\t" { "\t".into() } else { " ".repeat(TAB - self.visual_col(self.sel.start()) % TAB) };
            return self.insert_typed(&t);
        }
        self.group(|me| {
            for l in a..=b {
                let s = me.line_start(l);
                if me.line_end(l) > s {
                    me.edit_keep(s, s, unit);
                }
            }
        });
    }
    pub fn outdent(&mut self) {
        let (a, b) = self.sel_lines();
        self.group(|me| {
            for l in a..=b {
                let s = me.line_start(l);
                let n = if me.char(s) == Some('\t') { 1 } else { me.indent_of(l).chars().take(TAB).take_while(|c| *c == ' ').count() };
                me.edit_keep(s, s + n, "");
            }
        });
    }
    pub fn toggle_comment(&mut self) {
        let (a, b) = self.sel_lines();
        let lines: Vec<usize> = (a..=b).filter(|&l| !self.line_text(l).trim().is_empty()).collect();
        if lines.is_empty() {
            return;
        }
        let all = lines.iter().all(|&l| self.line_text(l).trim_start().starts_with("//"));
        let col = lines.iter().map(|&l| self.indent_of(l).chars().count()).min().unwrap_or(0);
        self.group(|me| {
            for &l in &lines {
                if all {
                    let s = me.line_start(l) + me.indent_of(l).chars().count();
                    let n = if me.char(s + 2) == Some(' ') { 3 } else { 2 };
                    me.edit_keep(s, s + n, "");
                } else {
                    let s = me.line_start(l) + col;
                    me.edit_keep(s, s, "// ");
                }
            }
        });
    }
    pub fn duplicate(&mut self) {
        if !self.sel.is_empty() {
            let (e, t) = (self.sel.end(), self.selected());
            let n = t.chars().count();
            self.group(|me| {
                me.edit(e, e, &t);
                me.set_sel(Sel { anchor: e, head: e + n });
            });
            return;
        }
        let (l, c) = self.lc(self.sel.head);
        let (t, e) = (self.line_text(l), self.line_end(l));
        self.group(|me| {
            me.edit(e, e, &format!("\n{t}"));
            me.set_sel(Sel::at(e + 1 + c));
        });
    }
    pub fn delete_line(&mut self) {
        let (a, b) = self.sel_lines();
        let (mut s, mut e) = (self.line_start(a), self.line_end(b));
        if b + 1 < self.lines() {
            e += 1
        } else if a > 0 {
            s -= 1
        }
        self.group(|me| me.edit(s, e, ""));
    }
    pub fn move_lines(&mut self, down: bool) {
        let (a, b) = self.sel_lines();
        if (down && b + 1 >= self.lines()) || (!down && a == 0) {
            return;
        }
        let sel = self.sel;
        let (first, last) = if down { (a, b + 1) } else { (a - 1, b) };
        let (s, e) = (self.line_start(first), self.line_end(last));
        let mut ls: Vec<String> = (first..=last).map(|l| self.line_text(l)).collect();
        let shift = if down {
            let t = ls.pop().unwrap();
            let n = t.chars().count() + 1;
            ls.insert(0, t);
            n as isize
        } else {
            let t = ls.remove(0);
            let n = t.chars().count() + 1;
            ls.push(t);
            -(n as isize)
        };
        self.group(|me| {
            me.edit(s, e, &ls.join("\n"));
            me.set_sel(Sel {
                anchor: (sel.anchor as isize + shift).max(0) as usize,
                head: (sel.head as isize + shift).max(0) as usize,
            });
        });
    }
    /// What Ctrl+C / Ctrl+X takes: the selection, or the whole line if there is none.
    pub fn copy(&self) -> String {
        if self.sel.is_empty() { format!("{}\n", self.line_text(self.line_of(self.sel.head))) } else { self.selected() }
    }
    pub fn cut(&mut self) -> String {
        let t = self.copy();
        if self.sel.is_empty() { self.delete_line() } else { self.insert("") }
        t
    }
    /// Replace the whole text (reload from disk), keeping the caret near where it was.
    pub fn replace_all(&mut self, text: &str) {
        let fresh = Buffer::new(text);
        let (l, c) = self.lc(self.sel.head);
        (self.crlf, self.bom) = (fresh.crlf, fresh.bom);
        let t = fresh.text();
        self.group(|me| {
            me.edit(0, me.len(), &t);
            me.set_sel(Sel::at(me.pos(l, c)));
        });
    }

    pub fn uses_tabs(&self) -> bool {
        self.unit() == "\t"
    }
    /// Change the text to `new` by replacing only the part that differs. The caret keeps its line.
    pub fn replace_middle(&mut self, new: &str) {
        let (old, new): (Vec<char>, Vec<char>) = (self.rope.chars().collect(), new.chars().collect());
        let a = old.iter().zip(&new).take_while(|(x, y)| x == y).count();
        let room = old.len().min(new.len()) - a;
        let z = old.iter().rev().zip(new.iter().rev()).take(room).take_while(|(x, y)| x == y).count();
        // Count what is written before the caret, spaces aside, and find that same spot again.
        let head = self.sel.head;
        let n = old[..head].iter().filter(|c| !c.is_whitespace()).count();
        self.group(|me| {
            me.edit(a, old.len() - z, &new[a..new.len() - z].iter().collect::<String>());
            let mut left = n;
            let mut p = 0;
            while left > 0 && p < new.len() {
                left -= usize::from(!new[p].is_whitespace());
                p += 1;
            }
            me.set_sel(Sel::at(p));
        });
    }

    // ---- find ----
    pub fn find_all(&self, needle: &str, case: bool, word: bool) -> Vec<(usize, usize)> {
        if needle.is_empty() {
            return vec![];
        }
        let fold = |c: char| if case { c } else { c.to_lowercase().next().unwrap_or(c) };
        let pat: Vec<char> = needle.chars().map(fold).collect();
        let hay: Vec<char> = self.rope.chars().map(fold).collect();
        let mut out = vec![];
        let mut i = 0;
        while i + pat.len() <= hay.len() {
            if hay[i] == pat[0] && hay[i..i + pat.len()] == pat[..] {
                let e = i + pat.len();
                if !word || ((i == 0 || !is_word(hay[i - 1])) && (e == hay.len() || !is_word(hay[e]))) {
                    out.push((i, e));
                    i = e;
                    continue;
                }
            }
            i += 1;
        }
        out
    }
}
