//! Text diff for the history view: line-level (Myers), with word-level
//! highlighting inside changed lines, collapsible unchanged regions and a
//! side-by-side pairing.
//!
//! Notes are small, so the classic O(ND) algorithm with its full trace is
//! enough; a cap on the edit distance keeps pathological inputs (two
//! unrelated large files) from costing quadratic memory.

use super::frontmatter;
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tag {
    Equal,
    Delete,
    Insert,
}

/// A piece of a changed line: `changed` parts are highlighted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub changed: bool,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub tag: Tag,
    /// 1-based line number in the old text (absent for insertions).
    pub old_no: Option<usize>,
    /// 1-based line number in the new text (absent for deletions).
    pub new_no: Option<usize>,
    pub text: String,
    /// Word-level detail when the line was paired with its counterpart;
    /// empty when the whole line is to be shown as changed.
    pub segments: Vec<Segment>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Diff {
    pub lines: Vec<Line>,
    pub added: usize,
    pub removed: usize,
    /// Only the final newline differs between the two texts.
    pub newline_changed: bool,
}

impl Diff {
    pub fn is_unchanged(&self) -> bool {
        self.added == 0 && self.removed == 0 && !self.newline_changed
    }
}

/// Beyond this edit distance the middle is reported as one big replacement.
const MAX_DISTANCE: usize = 4000;

/// Shortest edit script between two sequences of comparable ids.
/// Returns the operations in order.
fn myers(a: &[u32], b: &[u32]) -> Vec<Tag> {
    let (n, m) = (a.len(), b.len());
    if n == 0 {
        return vec![Tag::Insert; m];
    }
    if m == 0 {
        return vec![Tag::Delete; n];
    }
    let max = (n + m).min(MAX_DISTANCE);
    let offset = max as isize;
    let width = 2 * max + 2;
    let mut v = vec![0usize; width];
    let mut trace: Vec<Vec<usize>> = Vec::new();
    let mut found = None;
    'outer: for d in 0..=max as isize {
        trace.push(v.clone());
        let mut k = -d;
        while k <= d {
            let idx = (k + offset) as usize;
            let mut x =
                if k == -d || (k != d && v[idx - 1] < v[idx + 1]) { v[idx + 1] } else { v[idx - 1] + 1 };
            let mut y = (x as isize - k) as usize;
            while x < n && y < m && a[x] == b[y] {
                x += 1;
                y += 1;
            }
            v[idx] = x;
            if x >= n && y >= m {
                found = Some(d);
                break 'outer;
            }
            k += 2;
        }
    }
    let Some(d_final) = found else {
        // Too different: one block of deletions then insertions.
        let mut ops = vec![Tag::Delete; n];
        ops.extend(vec![Tag::Insert; m]);
        return ops;
    };

    // Walk the trace backwards from the end.
    let mut ops = Vec::with_capacity(n + m);
    let (mut x, mut y) = (n as isize, m as isize);
    for d in (0..=d_final).rev() {
        let v = &trace[d as usize];
        let k = x - y;
        let prev_k = if k == -d || (k != d && v[(k - 1 + offset) as usize] < v[(k + 1 + offset) as usize]) {
            k + 1
        } else {
            k - 1
        };
        let prev_x = v[(prev_k + offset) as usize] as isize;
        let prev_y = prev_x - prev_k;
        while x > prev_x && y > prev_y {
            ops.push(Tag::Equal);
            x -= 1;
            y -= 1;
        }
        if d > 0 {
            ops.push(if x == prev_x { Tag::Insert } else { Tag::Delete });
        }
        x = prev_x;
        y = prev_y;
    }
    ops.reverse();
    ops
}

/// Edit script with the common prefix and suffix handled up front: most
/// edits to a note touch a few lines, whatever its size.
fn edit_script(a: &[u32], b: &[u32]) -> Vec<Tag> {
    let prefix = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let suffix = a[prefix..].iter().rev().zip(b[prefix..].iter().rev()).take_while(|(x, y)| x == y).count();
    let mut ops = vec![Tag::Equal; prefix];
    ops.extend(myers(&a[prefix..a.len() - suffix], &b[prefix..b.len() - suffix]));
    ops.extend(vec![Tag::Equal; suffix]);
    ops
}

/// Lines without their terminator; `\r\n` and `\n` are treated alike.
fn split_lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    let body = text.strip_suffix('\n').unwrap_or(text);
    body.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect()
}

fn intern<'a>(items: &[&'a str], table: &mut HashMap<&'a str, u32>) -> Vec<u32> {
    items
        .iter()
        .map(|s| {
            let next = table.len() as u32;
            *table.entry(s).or_insert(next)
        })
        .collect()
}

/// Splits a line into words, runs of spaces and single punctuation marks.
/// Anything that is not ASCII punctuation or whitespace stays inside its
/// word, so combining marks and joined emoji are never cut apart.
fn tokens(line: &str) -> Vec<&str> {
    #[derive(PartialEq, Clone, Copy)]
    enum Kind {
        Word,
        Space,
        Punct,
    }
    let kind = |c: char| {
        if c.is_whitespace() {
            Kind::Space
        } else if c.is_ascii_punctuation() {
            Kind::Punct
        } else {
            Kind::Word
        }
    };
    let mut out = Vec::new();
    let mut start = 0;
    let mut current: Option<Kind> = None;
    for (i, c) in line.char_indices() {
        let k = kind(c);
        let boundary = match current {
            None => false,
            Some(prev) => prev != k || k == Kind::Punct,
        };
        if boundary {
            out.push(&line[start..i]);
            start = i;
        }
        current = Some(k);
    }
    if start < line.len() {
        out.push(&line[start..]);
    }
    out
}

/// Word-level segments of a replaced line pair; `None` when the two lines
/// have too little in common for the detail to help.
fn inline(old: &str, new: &str) -> Option<(Vec<Segment>, Vec<Segment>)> {
    const MAX_TOKENS: usize = 600;
    let (ta, tb) = (tokens(old), tokens(new));
    if ta.is_empty() || tb.is_empty() || ta.len() > MAX_TOKENS || tb.len() > MAX_TOKENS {
        return None;
    }
    let mut table = HashMap::new();
    let (ia, ib) = (intern(&ta, &mut table), intern(&tb, &mut table));
    let ops = edit_script(&ia, &ib);
    let mut common = 0usize;
    let (mut left, mut right): (Vec<Segment>, Vec<Segment>) = (Vec::new(), Vec::new());
    let push = |list: &mut Vec<Segment>, changed: bool, text: &str| match list.last_mut() {
        Some(last) if last.changed == changed => last.text.push_str(text),
        _ => list.push(Segment { changed, text: text.to_string() }),
    };
    let (mut i, mut j) = (0, 0);
    for op in ops {
        match op {
            Tag::Equal => {
                if !ta[i].trim().is_empty() {
                    common += ta[i].len();
                }
                push(&mut left, false, ta[i]);
                push(&mut right, false, tb[j]);
                i += 1;
                j += 1;
            }
            Tag::Delete => {
                push(&mut left, true, ta[i]);
                i += 1;
            }
            Tag::Insert => {
                push(&mut right, true, tb[j]);
                j += 1;
            }
        }
    }
    let longest = old.trim().len().max(new.trim().len()).max(1);
    (common * 10 >= longest * 3).then_some((left, right))
}

/// Line diff of two texts.
pub fn diff(old: &str, new: &str) -> Diff {
    let (a, b) = (split_lines(old), split_lines(new));
    let mut table = HashMap::new();
    let (ia, ib) = (intern(&a, &mut table), intern(&b, &mut table));
    let ops = edit_script(&ia, &ib);

    let mut lines: Vec<Line> = Vec::with_capacity(ops.len());
    let (mut i, mut j) = (0usize, 0usize);
    let (mut added, mut removed) = (0, 0);
    for op in ops {
        match op {
            Tag::Equal => {
                lines.push(Line {
                    tag: Tag::Equal,
                    old_no: Some(i + 1),
                    new_no: Some(j + 1),
                    text: a[i].to_string(),
                    segments: Vec::new(),
                });
                i += 1;
                j += 1;
            }
            Tag::Delete => {
                lines.push(Line {
                    tag: Tag::Delete,
                    old_no: Some(i + 1),
                    new_no: None,
                    text: a[i].to_string(),
                    segments: Vec::new(),
                });
                removed += 1;
                i += 1;
            }
            Tag::Insert => {
                lines.push(Line {
                    tag: Tag::Insert,
                    old_no: None,
                    new_no: Some(j + 1),
                    text: b[j].to_string(),
                    segments: Vec::new(),
                });
                added += 1;
                j += 1;
            }
        }
    }
    normalize_and_pair(&mut lines);
    let newline_changed =
        added == 0 && removed == 0 && old != new && old.replace("\r\n", "\n") != new.replace("\r\n", "\n");
    Diff { lines, added, removed, newline_changed }
}

/// Puts deletions before insertions inside every changed run, then gives
/// the k-th deleted line and the k-th inserted line of a run their
/// word-level segments.
fn normalize_and_pair(lines: &mut [Line]) {
    let mut start = 0;
    while start < lines.len() {
        if lines[start].tag == Tag::Equal {
            start += 1;
            continue;
        }
        let mut end = start;
        while end < lines.len() && lines[end].tag != Tag::Equal {
            end += 1;
        }
        lines[start..end].sort_by_key(|l| l.tag == Tag::Insert);
        let deletes = lines[start..end].iter().filter(|l| l.tag == Tag::Delete).count();
        let inserts = end - start - deletes;
        for k in 0..deletes.min(inserts) {
            let (d, i) = (start + k, start + deletes + k);
            if let Some((left, right)) = inline(&lines[d].text, &lines[i].text) {
                lines[d].segments = left;
                lines[i].segments = right;
            }
        }
        start = end;
    }
}

/// A stretch of the diff as displayed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Block {
    /// Lines `start..end` are shown.
    Shown { start: usize, end: usize },
    /// Unchanged lines `start..end` are folded behind "show N unchanged lines".
    Folded { start: usize, end: usize },
}

/// Folds long unchanged regions, keeping `context` lines around changes.
/// Regions shorter than `min_fold` are not worth a fold.
pub fn fold(lines: &[Line], context: usize, min_fold: usize) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut shown_from = 0;
    let mut i = 0;
    while i < lines.len() {
        if lines[i].tag != Tag::Equal {
            i += 1;
            continue;
        }
        let run_start = i;
        while i < lines.len() && lines[i].tag == Tag::Equal {
            i += 1;
        }
        let run_end = i;
        // Context is kept on the sides that touch a change.
        let fold_start = if run_start == 0 { 0 } else { run_start + context };
        let fold_end = if run_end == lines.len() { lines.len() } else { run_end.saturating_sub(context) };
        if fold_end > fold_start && fold_end - fold_start >= min_fold {
            if fold_start > shown_from {
                blocks.push(Block::Shown { start: shown_from, end: fold_start });
            }
            blocks.push(Block::Folded { start: fold_start, end: fold_end });
            shown_from = fold_end;
        }
    }
    if shown_from < lines.len() {
        blocks.push(Block::Shown { start: shown_from, end: lines.len() });
    }
    blocks
}

/// Rows of the side-by-side view: indices into the diff lines for the left
/// (old) and right (new) columns. Deletions and insertions of a changed run
/// face each other.
pub fn side_by_side(lines: &[Line], start: usize, end: usize) -> Vec<(Option<usize>, Option<usize>)> {
    let mut rows = Vec::new();
    let mut i = start;
    let end = end.min(lines.len());
    while i < end {
        if lines[i].tag == Tag::Equal {
            rows.push((Some(i), Some(i)));
            i += 1;
            continue;
        }
        let run_start = i;
        while i < end && lines[i].tag != Tag::Equal {
            i += 1;
        }
        let deletes: Vec<usize> = (run_start..i).filter(|k| lines[*k].tag == Tag::Delete).collect();
        let inserts: Vec<usize> = (run_start..i).filter(|k| lines[*k].tag == Tag::Insert).collect();
        for k in 0..deletes.len().max(inserts.len()) {
            rows.push((deletes.get(k).copied(), inserts.get(k).copied()));
        }
    }
    rows
}

/// A note compared in two parts, so a change in the properties does not
/// drown in the text and the reverse.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NoteDiff {
    /// Front matter (`None` when neither version has one).
    pub properties: Option<Diff>,
    pub body: Diff,
}

impl NoteDiff {
    pub fn added(&self) -> usize {
        self.body.added + self.properties.as_ref().map_or(0, |p| p.added)
    }

    pub fn removed(&self) -> usize {
        self.body.removed + self.properties.as_ref().map_or(0, |p| p.removed)
    }

    pub fn is_unchanged(&self) -> bool {
        self.body.is_unchanged() && self.properties.as_ref().is_none_or(Diff::is_unchanged)
    }
}

/// Number of lines in `text[..offset]`.
fn lines_before(text: &str, offset: usize) -> usize {
    text[..offset].matches('\n').count()
}

/// Diff of two versions of a Markdown note: front matter and body apart,
/// with line numbers that still refer to the whole file.
pub fn diff_note(old: &str, new: &str) -> NoteDiff {
    let (old_fm, old_at) = frontmatter::split(old);
    let (new_fm, new_at) = frontmatter::split(new);
    if old_fm.is_none() && new_fm.is_none() {
        return NoteDiff { properties: None, body: diff(old, new) };
    }
    let properties = diff(&old[..old_at], &new[..new_at]);
    let mut body = diff(&old[old_at..], &new[new_at..]);
    let (old_shift, new_shift) = (lines_before(old, old_at), lines_before(new, new_at));
    for line in &mut body.lines {
        line.old_no = line.old_no.map(|n| n + old_shift);
        line.new_no = line.new_no.map(|n| n + new_shift);
    }
    NoteDiff { properties: Some(properties), body }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(d: &Diff) -> String {
        d.lines
            .iter()
            .map(|l| {
                let sign = match l.tag {
                    Tag::Equal => ' ',
                    Tag::Delete => '-',
                    Tag::Insert => '+',
                };
                format!("{sign}{}", l.text)
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Applying the diff to the old text gives the new one.
    fn check_round_trip(old: &str, new: &str) {
        let d = diff(old, new);
        let rebuilt_old: Vec<&str> =
            d.lines.iter().filter(|l| l.tag != Tag::Insert).map(|l| l.text.as_str()).collect();
        let rebuilt_new: Vec<&str> =
            d.lines.iter().filter(|l| l.tag != Tag::Delete).map(|l| l.text.as_str()).collect();
        assert_eq!(rebuilt_old, split_lines(old), "old side of {old:?} -> {new:?}");
        assert_eq!(rebuilt_new, split_lines(new), "new side of {old:?} -> {new:?}");
        assert_eq!(d.added, d.lines.iter().filter(|l| l.tag == Tag::Insert).count());
        assert_eq!(d.removed, d.lines.iter().filter(|l| l.tag == Tag::Delete).count());
        // Line numbers are consecutive on each side.
        let olds: Vec<usize> = d.lines.iter().filter_map(|l| l.old_no).collect();
        let news: Vec<usize> = d.lines.iter().filter_map(|l| l.new_no).collect();
        assert!(olds.iter().enumerate().all(|(i, n)| *n == i + 1));
        assert!(news.iter().enumerate().all(|(i, n)| *n == i + 1));
        // Segments spell the line.
        for l in &d.lines {
            if !l.segments.is_empty() {
                assert_eq!(l.segments.iter().map(|s| s.text.as_str()).collect::<String>(), l.text);
            }
        }
    }

    #[test]
    fn simple_changes() {
        let d = diff("a\nb\nc\n", "a\nB\nc\nd\n");
        assert_eq!(shape(&d), " a\n-b\n+B\n c\n+d");
        assert_eq!((d.added, d.removed), (2, 1));
        assert!(!d.is_unchanged());
        assert!(diff("same\n", "same\n").is_unchanged());
    }

    #[test]
    fn empty_sides() {
        assert!(diff("", "").lines.is_empty());
        assert!(diff("", "").is_unchanged());
        let d = diff("", "a\nb\n");
        assert_eq!(shape(&d), "+a\n+b");
        assert_eq!((d.added, d.removed), (2, 0));
        let d = diff("a\nb", "");
        assert_eq!(shape(&d), "-a\n-b");
        for (a, b) in [("", "x"), ("x", ""), ("\n", ""), ("", "\n\n")] {
            check_round_trip(a, b);
        }
    }

    #[test]
    fn trailing_newline_and_crlf() {
        // Same lines, only the final newline differs.
        let d = diff("a\nb", "a\nb\n");
        assert_eq!((d.added, d.removed), (0, 0));
        assert!(d.newline_changed && !d.is_unchanged());
        // CRLF and LF versions of the same text are not a change.
        let d = diff("a\r\nb\r\n", "a\nb\n");
        assert_eq!((d.added, d.removed), (0, 0));
        assert!(d.is_unchanged());
        // A real change is found through CRLF.
        let d = diff("a\r\nb\r\nc\r\n", "a\nx\nc\n");
        assert_eq!(shape(&d), " a\n-b\n+x\n c");
        // Blank lines at the end count.
        assert_eq!(diff("a\n", "a\n\n").added, 1);
    }

    #[test]
    fn round_trips() {
        let cases = [
            ("a\nb\nc\nd\ne", "a\nc\ne\nf"),
            ("one\ntwo\nthree", "three\ntwo\none"),
            ("x\nx\nx\nx", "x\nx"),
            ("a\nb\na\nb\na", "b\na\nb"),
            ("# T\n\ntext\n", "# T\n\nmore\ntext\n\nend\n"),
            ("k: v\n", "totally\ndifferent\ncontent\n"),
        ];
        for (a, b) in cases {
            check_round_trip(a, b);
            check_round_trip(b, a);
        }
    }

    #[test]
    fn deletions_come_before_insertions_in_a_run() {
        let d = diff("a\nold 1\nold 2\nz", "a\nnew 1\nnew 2\nnew 3\nz");
        let tags: Vec<Tag> = d.lines.iter().map(|l| l.tag).collect();
        assert_eq!(
            tags,
            [Tag::Equal, Tag::Delete, Tag::Delete, Tag::Insert, Tag::Insert, Tag::Insert, Tag::Equal]
        );
    }

    #[test]
    fn word_level_highlighting() {
        let d = diff("The quick brown fox jumps\n", "The quick red fox jumps high\n");
        assert_eq!(d.lines.len(), 2);
        let changed =
            |l: &Line| l.segments.iter().filter(|s| s.changed).map(|s| s.text.clone()).collect::<Vec<_>>();
        assert_eq!(changed(&d.lines[0]), ["brown"]);
        assert_eq!(changed(&d.lines[1]), ["red", " high"]);
        // Unrelated lines are not paired word by word.
        let d = diff("alpha beta gamma\n", "12345 67890 !!!\n");
        assert!(d.lines.iter().all(|l| l.segments.is_empty()));
        // Task toggles highlight just the mark.
        let d = diff("- [ ] Module de commande\n", "- [x] Module de commande\n");
        assert_eq!(changed(&d.lines[1]), ["x"]);
    }

    #[test]
    fn unicode_is_never_cut_inside_a_word() {
        // Combining accent (e + U+0301), a ZWJ family emoji, CJK.
        let old = "Le Cafe\u{301} du coin est ouvert 👨\u{200d}👩\u{200d}👧 日本語 tous les jours\n";
        let new = "Le Cafe\u{301} du coin est fermé 👨\u{200d}👩\u{200d}👦 日本 tous les jours\n";
        check_round_trip(old, new);
        let d = diff(old, new);
        for l in &d.lines {
            for s in &l.segments {
                // No segment starts with a combining mark or a joiner.
                let first = s.text.chars().next().unwrap();
                assert!(first != '\u{301}' && first != '\u{200d}', "{:?}", s.text);
            }
        }
        let changed: Vec<String> =
            d.lines[1].segments.iter().filter(|s| s.changed).map(|s| s.text.clone()).collect();
        assert_eq!(changed, ["fermé", "👨\u{200d}👩\u{200d}👦", "日本"]);
        assert_eq!(tokens("a, b"), ["a", ",", " ", "b"]);
        assert_eq!(tokens("  x"), ["  ", "x"]);
        assert!(tokens("").is_empty());
    }

    #[test]
    fn long_lines_are_handled() {
        let old = format!("{}\n", "word ".repeat(5000));
        let new = format!("{}\n", "word ".repeat(4999) + "other ");
        let d = diff(&old, &new);
        assert_eq!((d.added, d.removed), (1, 1));
        // Too many tokens: no word-level detail, but still a correct diff.
        assert!(d.lines.iter().all(|l| l.segments.is_empty()));
        check_round_trip(&old, &new);
    }

    #[test]
    fn large_files_stay_fast() {
        let old: String = (0..20_000).map(|i| format!("line {i}\n")).collect();
        let mut new_lines: Vec<String> = (0..20_000).map(|i| format!("line {i}")).collect();
        new_lines[10] = "changed near the top".into();
        new_lines.insert(10_000, "inserted in the middle".into());
        new_lines.remove(19_990);
        let new = new_lines.join("\n") + "\n";
        let start = std::time::Instant::now();
        let d = diff(&old, &new);
        assert!(start.elapsed().as_millis() < 1500, "{:?}", start.elapsed());
        assert_eq!((d.added, d.removed), (2, 2));
        // Two unrelated large files: the cap keeps this bounded.
        let other: String = (0..6000).map(|i| format!("other {i}\n")).collect();
        let start = std::time::Instant::now();
        let d = diff(&old, &other);
        assert!(start.elapsed().as_millis() < 3000, "{:?}", start.elapsed());
        assert_eq!((d.added, d.removed), (6000, 20_000));
    }

    #[test]
    fn folding_keeps_context() {
        let old: String = (1..=40).map(|i| format!("l{i}\n")).collect();
        let new = old.replace("l20\n", "L20\n");
        let d = diff(&old, &new);
        let blocks = fold(&d.lines, 3, 4);
        assert_eq!(
            blocks,
            [
                Block::Folded { start: 0, end: 16 },
                Block::Shown { start: 16, end: 24 },
                Block::Folded { start: 24, end: 41 },
            ]
        );
        // Nothing to fold in a short diff; an unchanged text folds entirely.
        let d = diff("a\nb\nc\n", "a\nB\nc\n");
        assert_eq!(fold(&d.lines, 3, 4), [Block::Shown { start: 0, end: 4 }]);
        let same = diff(&old, &old);
        assert_eq!(fold(&same.lines, 3, 4), [Block::Folded { start: 0, end: 40 }]);
        assert!(fold(&[], 3, 4).is_empty());
        // Blocks cover every line exactly once.
        let covered: usize = blocks
            .iter()
            .map(|b| match b {
                Block::Shown { start, end } | Block::Folded { start, end } => end - start,
            })
            .sum();
        assert_eq!(covered, 41);
    }

    #[test]
    fn side_by_side_pairs_changes() {
        let d = diff("a\nold 1\nold 2\nz\n", "a\nnew 1\nz\nend\n");
        let rows = side_by_side(&d.lines, 0, d.lines.len());
        let text = |i: Option<usize>| i.map(|i| d.lines[i].text.as_str()).unwrap_or("·");
        let shown: Vec<(&str, &str)> = rows.iter().map(|(l, r)| (text(*l), text(*r))).collect();
        assert_eq!(shown, [("a", "a"), ("old 1", "new 1"), ("old 2", "·"), ("z", "z"), ("·", "end")]);
        assert!(side_by_side(&d.lines, 2, 2).is_empty());
        assert_eq!(side_by_side(&d.lines, 0, 999).len(), rows.len());
    }

    #[test]
    fn notes_are_compared_in_two_parts() {
        let old = "---\nstatus: draft\ntags: [a]\n---\n# Title\n\nBody\n";
        let new = "---\nstatus: done\ntags: [a]\n---\n# Title\n\nBody changed\n";
        let d = diff_note(old, new);
        let props = d.properties.as_ref().unwrap();
        assert_eq!(shape(props), " ---\n-status: draft\n+status: done\n tags: [a]\n ---");
        assert_eq!(shape(&d.body), " # Title\n \n-Body\n+Body changed");
        // Body line numbers continue after the front matter.
        assert_eq!(d.body.lines[0].old_no, Some(5));
        assert_eq!(d.body.lines.last().unwrap().new_no, Some(7));
        assert_eq!((d.added(), d.removed()), (2, 2));
        // Front matter added to a note that had none.
        let d = diff_note("Body\n", "---\na: 1\n---\nBody\n");
        assert_eq!(d.properties.as_ref().unwrap().added, 3);
        assert!(d.body.is_unchanged());
        assert_eq!(d.body.lines[0].new_no, Some(4));
        // No front matter at all: a single part.
        let d = diff_note("a\n", "b\n");
        assert!(d.properties.is_none() && !d.is_unchanged());
        assert!(diff_note("x", "x").is_unchanged());
    }
}
