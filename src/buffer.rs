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

/// One of several carets. The main one lives in `Buffer::sel`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Caret {
    pub sel: Sel,
    goal: Option<usize>,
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
    /// The other carets, when there were several.
    before_more: Vec<Caret>,
    after_more: Vec<Caret>,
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
    /// Carets besides the main one, in no particular order. Any plain move of the main one drops them.
    pub more: Vec<Caret>,
    /// The version right after typing at several places, so the next letter joins the same undo step.
    typing_many: Option<(i32, bool)>,
    /// Lines hidden in collapsed blocks, as sorted ranges (first, last). Set by the owner.
    pub hidden: Vec<(usize, usize)>,
    /// How many lines are hidden before each range.
    gone: Vec<usize>,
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
            more: vec![],
            typing_many: None,
            hidden: vec![],
            gone: vec![],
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
        for m in &mut self.more {
            m.sel = Sel { anchor: ch.map(m.sel.anchor, true), head: ch.map(m.sel.head, true) };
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
            self.undo.push(Group { id, kind, edits: vec![edit], before, after, before_more: vec![], after_more: vec![] });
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
        self.more = g.before_more.clone();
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
        self.more = g.after_more.clone();
        self.undo.push(g);
        self.merge_ok = false;
        self.goal = None;
        self.auto_closed.clear();
        true
    }

    // ---- several carets ----
    /// Every caret, the main one included, from top to bottom.
    pub fn carets(&self) -> Vec<Sel> {
        let mut v: Vec<Sel> = self.more.iter().map(|m| m.sel).chain([self.sel]).collect();
        v.sort_by_key(|s| (s.start(), s.end()));
        v
    }
    pub fn add_caret(&mut self, s: Sel) {
        let n = self.len();
        let s = Sel { anchor: s.anchor.min(n), head: s.head.min(n) };
        self.more.push(Caret { sel: self.sel, goal: self.goal });
        (self.sel, self.goal) = (s, None);
        self.merge_ok = false;
        self.tidy();
    }
    /// Add a caret, or take it away if one is there already.
    pub fn toggle_caret(&mut self, p: usize) {
        if let Some(i) = self.more.iter().position(|m| m.sel.start() <= p && p <= m.sel.end()) {
            self.more.remove(i);
        } else if self.sel.start() <= p && p <= self.sel.end() {
            if let Some(m) = self.more.pop() { (self.sel, self.goal) = (m.sel, m.goal) }
        } else {
            self.add_caret(Sel::at(p));
        }
    }
    /// One more caret on the line above the highest or below the lowest.
    pub fn add_line_caret(&mut self, down: bool) {
        let all = self.carets();
        let Some(from) = (if down { all.last() } else { all.first() }).copied() else { return };
        let goal = self.goal.filter(|_| !self.more.is_empty()).unwrap_or_else(|| self.visual_col(from.head));
        let l = self.line_of(from.head);
        let Some(to) = self.next_line(l, if down { 1 } else { -1 }).filter(|t| *t != l) else { return };
        self.add_caret(Sel::at(self.from_visual(to, goal)));
        self.goal = Some(goal);
    }
    /// A column of carets (or selections) between two corners, given as line and screen column.
    pub fn select_box(&mut self, a: (usize, usize), b: (usize, usize)) {
        let (top, end) = (a.0.min(b.0), a.0.max(b.0).min(self.lines() - 1));
        self.more.clear();
        let mut all = vec![];
        for l in (top..=end).filter(|l| !self.is_hidden(*l)) {
            let w = self.visual_col(self.line_end(l));
            // Lines too short to reach the box are left out, unless they are all that short.
            if w >= a.1.min(b.1) || top == end {
                all.push(Sel { anchor: self.from_visual(l, a.1), head: self.from_visual(l, b.1) });
            }
        }
        if a.0 > b.0 { all.reverse() }
        let Some(main) = all.pop() else { return };
        self.set_sel(main);
        self.more = all.into_iter().map(|sel| Caret { sel, goal: None }).collect();
    }
    /// Select the word at the caret, or, once selected, its next occurrence as well.
    pub fn add_next(&mut self) {
        if self.sel.is_empty() {
            let (a, b) = self.word_at(self.sel.head);
            if a < b {
                let more = std::mem::take(&mut self.more);
                self.set_sel(Sel { anchor: a, head: b });
                self.more = more;
            }
            return;
        }
        let hits = self.same_as_selected();
        let taken: Vec<usize> = self.carets().iter().map(|s| s.start()).collect();
        let free = |h: &&(usize, usize)| !taken.contains(&h.0);
        let from = self.sel.end();
        let next = hits.iter().filter(|h| h.0 >= from).find(free).or_else(|| hits.iter().find(free)).copied();
        if let Some((a, b)) = next {
            self.add_caret(Sel { anchor: a, head: b });
        }
    }
    pub fn add_all(&mut self) {
        if self.sel.is_empty() { self.add_next() }
        let main = self.sel;
        let hits = self.same_as_selected();
        self.more = hits.into_iter().filter(|h| h.0 != main.start()).map(|(a, b)| Caret { sel: Sel { anchor: a, head: b }, goal: None }).collect();
        self.tidy();
    }
    fn same_as_selected(&self) -> Vec<(usize, usize)> {
        let t = self.selected();
        // A whole word looks for whole words, so "i" does not match inside "int".
        let word = t.chars().all(is_word) && self.word_at(self.sel.start()) == (self.sel.start(), self.sel.end());
        self.find_all(&t, true, word)
    }
    /// Do something at every caret, as one undo step.
    pub fn each(&mut self, f: impl FnMut(&mut Self)) {
        self.each_kind(false, false, f)
    }
    /// `typing`: joins the letters typed just before into one undo step.
    fn each_kind(&mut self, typing: bool, space: bool, mut f: impl FnMut(&mut Self)) {
        if self.more.is_empty() {
            return f(self);
        }
        let before = (self.sel, self.more.clone());
        let mut all = std::mem::take(&mut self.more);
        all.push(Caret { sel: self.sel, goal: self.goal });
        let main = all.len() - 1;
        let mut order: Vec<usize> = (0..all.len()).collect();
        order.sort_by_key(|&i| (all[i].sel.start(), all[i].sel.end()));
        let join = typing && self.typing_many.is_some_and(|(v, spaced)| v == self.version && !(spaced && !space)) && self.saved_id != Some(self.current_id());
        if !join {
            self.merge_ok = false;
        }
        let v = self.version;
        let last_after = self.undo.last().map(|g| g.after);
        self.depth += 1;
        for &i in &order {
            let n = self.changes.len();
            (self.sel, self.goal) = (all[i].sel, all[i].goal);
            f(self);
            all[i] = Caret { sel: self.sel, goal: self.goal };
            for c in self.changes[n..].iter() {
                for (_, o) in all.iter_mut().enumerate().filter(|(k, _)| *k != i) {
                    o.sel = Sel { anchor: c.map(o.sel.anchor, true), head: c.map(o.sel.head, true) };
                }
            }
        }
        self.depth -= 1;
        (self.sel, self.goal) = (all[main].sel, all[main].goal);
        all.truncate(main);
        self.more = all;
        self.tidy();
        if self.version != v {
            let after = (self.sel, self.more.clone());
            if let Some(g) = self.undo.last_mut() {
                if !join {
                    (g.before, g.before_more) = before;
                }
                (g.after, g.after_more) = after;
            }
            self.typing_many = typing.then_some((self.version, space));
        } else {
            // Only moved: the step before stays as it was.
            if let (Some(g), Some(a)) = (self.undo.last_mut(), last_after) { g.after = a }
            if !typing { self.typing_many = None }
        }
        self.merge_ok = false;
        if typing && self.typing_many.is_some() {
            self.merge_ok = true;
        }
    }
    /// Carets that met become one.
    fn tidy(&mut self) {
        let mut all: Vec<(Caret, bool)> = self.more.drain(..).map(|m| (m, false)).chain([(Caret { sel: self.sel, goal: self.goal }, true)]).collect();
        all.sort_by_key(|c| (c.0.sel.start(), c.0.sel.end()));
        let mut out: Vec<(Caret, bool)> = vec![];
        for (c, main) in all {
            if let Some(l) = out.last_mut() {
                let (x, y) = (l.0.sel, c.sel);
                if y.start() < x.end() || (y.start() == x.end() && (x.is_empty() || y.is_empty())) {
                    let (a, b) = (x.start().min(y.start()), x.end().max(y.end()));
                    let back = if x.is_empty() { y.head < y.anchor } else { x.head < x.anchor };
                    l.0.sel = if back { Sel { anchor: b, head: a } } else { Sel { anchor: a, head: b } };
                    l.1 |= main;
                    continue;
                }
            }
            out.push((c, main));
        }
        for (c, main) in out {
            if main { (self.sel, self.goal) = (c.sel, c.goal) } else { self.more.push(c) }
        }
    }
    /// Keep one caret per line, for commands that work on whole lines.
    pub fn one_per_line(&mut self) {
        let mut seen = vec![self.line_of(self.sel.head)];
        let more = std::mem::take(&mut self.more);
        for m in more {
            let l = self.line_of(m.sel.head);
            if !seen.contains(&l) {
                seen.push(l);
                self.more.push(m);
            }
        }
    }

    // ---- collapsed blocks ----
    pub fn hide(&mut self, ranges: Vec<(usize, usize)>) {
        let mut n = 0;
        self.gone = ranges.iter().map(|h| { let was = n; n += h.1 + 1 - h.0; was }).collect();
        self.hidden = ranges;
    }
    pub fn is_hidden(&self, line: usize) -> bool {
        let i = self.hidden.partition_point(|h| h.1 < line);
        self.hidden.get(i).is_some_and(|h| h.0 <= line)
    }
    /// The row a line is drawn on; hidden lines count as the row of their heading.
    pub fn row_of(&self, line: usize) -> usize {
        let i = self.hidden.partition_point(|h| h.0 <= line);
        let Some(k) = i.checked_sub(1) else { return line };
        let h = self.hidden[k];
        line - self.gone[k] - (line.min(h.1) + 1 - h.0)
    }
    pub fn rows(&self) -> usize {
        self.row_of(self.lines() - 1) + 1
    }
    pub fn line_at_row(&self, row: usize) -> usize {
        // The last hidden range that starts at or above this row.
        let (mut lo, mut hi) = (0, self.hidden.len());
        while lo < hi {
            let k = (lo + hi) / 2;
            if self.hidden[k].0 - self.gone[k] <= row { lo = k + 1 } else { hi = k }
        }
        let gone = if lo == 0 { 0 } else { self.gone[lo - 1] + self.hidden[lo - 1].1 + 1 - self.hidden[lo - 1].0 };
        (row + gone).min(self.lines() - 1)
    }
    /// The line `by` rows further, or None past the first or last.
    fn next_line(&self, line: usize, by: isize) -> Option<usize> {
        let r = self.row_of(line) as isize + by;
        (r >= 0 && (r as usize) < self.rows()).then(|| self.line_at_row(r as usize))
    }
    /// A place inside a hidden block moves to the nearest one in sight, in the direction of travel.
    fn in_sight(&self, p: usize, forward: bool) -> usize {
        let l = self.line_of(p);
        let i = self.hidden.partition_point(|h| h.1 < l);
        match self.hidden.get(i).filter(|h| h.0 <= l) {
            Some(h) if forward && h.1 + 1 < self.lines() => self.line_start(h.1 + 1),
            Some(h) => self.line_end(h.0.saturating_sub(1)),
            None => p,
        }
    }

    // ---- moving ----
    pub fn set_sel(&mut self, s: Sel) {
        self.more.clear();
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
        self.move_to(self.in_sight(p, false), extend)
    }
    pub fn right(&mut self, extend: bool, word: bool) {
        let p = if !extend && !self.sel.is_empty() && !word {
            self.sel.end()
        } else if word {
            self.word_right(self.sel.head)
        } else {
            self.sel.head + 1
        };
        self.move_to(self.in_sight(p, true), extend)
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
        let line = self.line_of(from);
        let p = match self.next_line(line, lines) {
            Some(l) => self.from_visual(l, goal),
            None if lines < 0 => 0,
            None => self.len(),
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
        if self.depth == 0 {
            self.merge_ok = false;
        }
    }
    /// Type at every caret. `in_code` says whether a place is code rather than a string or comment.
    pub fn type_all(&mut self, t: &str, mut in_code: impl FnMut(&Self) -> bool) {
        let space = t.starts_with(char::is_whitespace);
        self.each_kind(true, space, |b| {
            let code = in_code(b);
            b.type_text(t, code)
        });
    }
    /// Paste at every caret: one line each if the numbers match, otherwise all of it everywhere.
    pub fn paste(&mut self, t: &str) {
        let n = self.more.len() + 1;
        let clean = t.replace("\r\n", "\n");
        let lines: Vec<&str> = clean.strip_suffix('\n').unwrap_or(&clean).split('\n').collect();
        if n > 1 && lines.len() == n {
            let mut it = lines.into_iter();
            self.each(|b| b.insert(it.next().unwrap_or("")));
        } else {
            self.each(|b| b.insert(&clean));
        }
    }
    /// What Enter does by itself after "break;" in a switch: a new line, lined up for the next case.
    /// Returns whether it did.
    pub fn after_break(&mut self) -> bool {
        let p = self.sel.head;
        if !self.sel.is_empty() || !self.more.is_empty() {
            return false;
        }
        let l = self.line_of(p);
        if p != self.line_end(l) {
            return false;
        }
        let t = self.line_text(l);
        let Some(head) = t.trim().strip_suffix("break;").map(str::trim_end) else { return false };
        // "case 1: f(); break;" counts, "if (x) break;" does not.
        if !(head.is_empty() || head.ends_with([';', '}']) || head.ends_with(':') && (head.starts_with("case ") || head == "default:")) || head.contains("//") {
            return false;
        }
        let Some(open) = self.enclosing_open(p) else { return false };
        if !self.is_switch(open) {
            return false;
        }
        let first = self.line_of(open);
        if head.is_empty() {
            // Under an "if (...)" or "else" without braces, more of this case may follow.
            let Some(prev) = (first..l).rev().map(|k| self.line_text(k)).find(|t| !t.trim().is_empty()) else { return false };
            let prev = prev.split("//").next().unwrap_or("").trim_end().to_string();
            if prev.ends_with(')') || prev.trim() == "else" || prev.ends_with("} else") {
                return false;
            }
        }
        // The next case is there already.
        let next = (l + 1..self.lines()).map(|k| self.line_text(k)).find(|t| !t.trim().is_empty()).unwrap_or_default();
        if next.trim_start().starts_with("case ") || next.trim_start().starts_with("default") {
            return false;
        }
        let Some(ind) = self.case_indent(open, l + 1) else { return false };
        // "default" comes last, so nothing follows it.
        let label = (first + 1..=l).rev().map(|k| self.line_text(k)).find(|t| t.trim_start().starts_with("case ") || t.trim_start().starts_with("default"));
        if label.is_some_and(|t| t.trim_start().starts_with("default")) {
            return false;
        }
        // An empty line waiting there is used rather than adding another.
        let free = l + 2 < self.lines() && self.line_text(l + 1).trim().is_empty();
        self.group(|b| {
            if free {
                let (a, z) = (b.line_start(l + 1), b.line_end(l + 1));
                b.edit(a, z, &ind);
            } else {
                b.edit(p, p, &format!("\n{ind}"));
            }
        });
        // An empty edit leaves the caret behind.
        let to = self.line_end(l + 1);
        self.set_sel(Sel::at(to));
        true
    }
    /// Line up "case 2:" or "default:" with the cases before it, once its colon is typed.
    pub fn align_case(&mut self) {
        let p = self.sel.head;
        let l = self.line_of(p);
        let t = self.slice(self.line_start(l), p);
        let w = t.trim_start();
        if !self.more.is_empty() || !w.ends_with(':') || w.ends_with("::") || !(w.starts_with("case ") || w == "default:") || w.contains(['"', '{']) {
            return;
        }
        let Some(open) = self.enclosing_open(p).filter(|o| self.is_switch(*o)) else { return };
        let (Some(want), have) = (self.case_indent(open, l), self.indent_of(l)) else { return };
        if want != have {
            let s = self.line_start(l);
            self.group(|b| b.edit_keep(s, s + have.chars().count(), &want));
        }
    }
    /// Whether this "{" opens a switch.
    fn is_switch(&self, open: usize) -> bool {
        let mut i = open;
        let mut depth = 0;
        let mut chars = self.rope.chars_at(open);
        while let Some(c) = chars.prev() {
            i -= 1;
            match c {
                c if c.is_whitespace() && depth == 0 => {}
                ')' => depth += 1,
                '(' => {
                    depth -= 1;
                    if depth == 0 {
                        while self.before(i).is_some_and(char::is_whitespace) { i -= 1 }
                        return self.word_before(i) == "switch";
                    }
                }
                _ if depth > 0 => {}
                _ => return false,
            }
        }
        false
    }
    /// The indent of the cases of a switch, from the last one above `line` that belongs to it.
    fn case_indent(&self, open: usize, line: usize) -> Option<String> {
        let first = self.line_of(open);
        (first + 1..line).rev().find_map(|k| {
            let t = self.line_text(k);
            let w = t.trim_start();
            let label = w.starts_with("case ") || w.starts_with("default:") || w.starts_with("default :");
            (label && self.enclosing_open(self.line_start(k)) == Some(open)).then(|| self.indent_of(k))
        })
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
        if !self.more.is_empty() {
            let all = self.carets();
            let whole = all.iter().all(|s| s.is_empty());
            let parts: Vec<String> = all.iter().filter(|s| whole || !s.is_empty())
                .map(|s| if whole { self.line_text(self.line_of(s.head)) } else { self.slice(s.start(), s.end()) }).collect();
            return parts.join("\n") + if whole { "\n" } else { "" };
        }
        if self.sel.is_empty() { format!("{}\n", self.line_text(self.line_of(self.sel.head))) } else { self.selected() }
    }
    pub fn cut(&mut self) -> String {
        let t = self.copy();
        if !self.more.is_empty() {
            if self.carets().iter().all(|s| s.is_empty()) {
                self.one_per_line();
                self.each(|b| b.delete_line());
            } else {
                self.each(|b| if !b.sel.is_empty() { b.insert("") });
            }
            return t;
        }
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
