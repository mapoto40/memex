//! Markdown-aware splitting of a note into passages to embed.
//!
//! A chunk is a contiguous byte range of the note, so that the passage can be
//! read back from the file with nothing but two offsets. The text handed to
//! the model is that range with the note's title, heading path and tags in
//! front: a short paragraph deep in a note is hard to place without them.

use std::ops::Range;

/// Size limits of the chunker, in estimated tokens (see [`estimate_tokens`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChunkOptions {
    /// Size a chunk grows to before a new one starts.
    pub target_tokens: usize,
    /// Hard limit for a single piece of prose; longer sentences are cut.
    pub max_tokens: usize,
    /// How much of the end of a chunk is repeated at the start of the next
    /// one in the same section, so that a sentence cut off from its lead-in
    /// still has it.
    pub overlap_tokens: usize,
}

impl Default for ChunkOptions {
    fn default() -> Self {
        ChunkOptions { target_tokens: 256, max_tokens: 320, overlap_tokens: 32 }
    }
}

/// What is known about a note besides its text.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoteContext<'a> {
    /// Display title of the note.
    pub title: &'a str,
    /// Tags of the note, without `#`.
    pub tags: &'a [String],
}

/// One passage of a note.
#[derive(Debug, Clone, PartialEq)]
pub struct Chunk {
    /// Position of the chunk in the note, starting at 0.
    pub index: u32,
    /// Byte range of the passage in the note. Always on character boundaries.
    pub range: Range<usize>,
    /// Headings above the passage, outermost first.
    pub headings: Vec<String>,
    /// What gets embedded: title, heading path and tags, then the passage.
    pub text: String,
}

/// Rough number of model tokens in `text`, without running a tokenizer.
///
/// Subword vocabularies cut a word of a Latin-script language into about 1.3
/// pieces, and scripts written without spaces into about one piece per
/// character. Being off by a third only moves chunk boundaries a little.
pub fn estimate_tokens(text: &str) -> usize {
    let (mut words, mut wide, mut in_word) = (0usize, 0usize, false);
    for c in text.chars() {
        if is_wide(c) {
            wide += 1;
            in_word = false;
        } else if c.is_alphanumeric() {
            if !in_word {
                words += 1;
            }
            in_word = true;
        } else {
            in_word = false;
        }
    }
    (words * 4).div_ceil(3) + wide
}

/// Characters of scripts that do not separate words with spaces.
fn is_wide(c: char) -> bool {
    matches!(c as u32,
        0x0E00..=0x0EFF      // Thai, Lao
        | 0x3040..=0x30FF    // Hiragana, Katakana
        | 0x3400..=0x4DBF    // CJK extension A
        | 0x4E00..=0x9FFF    // CJK unified ideographs
        | 0xAC00..=0xD7AF    // Hangul syllables
        | 0xF900..=0xFAFF    // CJK compatibility ideographs
        | 0x20000..=0x2FA1F  // CJK extensions B and later
    )
}

/// Byte offset where the body starts: after a UTF-8 byte order mark and a
/// YAML front matter block (`---` on the very first line up to the next
/// `---` or `...` line). Front matter is metadata, not prose: its useful
/// parts (title, tags) reach the model through [`NoteContext`].
pub fn body_start(text: &str) -> usize {
    let bom = if text.starts_with('\u{feff}') { '\u{feff}'.len_utf8() } else { 0 };
    let rest = &text[bom..];
    let Some(first_end) = rest.find('\n') else { return bom };
    if rest[..first_end].trim_end() != "---" {
        return bom;
    }
    let mut pos = first_end + 1;
    while pos <= rest.len() {
        let line_end = rest[pos..].find('\n').map_or(rest.len(), |i| pos + i);
        let line = rest[pos..line_end].trim_end();
        if line == "---" || line == "..." {
            return bom + (line_end + 1).min(rest.len());
        }
        if line_end >= rest.len() {
            break;
        }
        pos = line_end + 1;
    }
    bom
}

/// A span of the note that is never split further when packing chunks.
#[derive(Debug, Clone)]
struct Atom {
    range: Range<usize>,
    tokens: usize,
}

/// Consecutive atoms under one heading path.
#[derive(Debug, Default)]
struct Section {
    headings: Vec<String>,
    atoms: Vec<Atom>,
}

/// `(level, title)` of an ATX heading line (`## Title`), if `line` is one.
fn heading(line: &str) -> Option<(usize, &str)> {
    let trimmed = line.trim_start();
    // Four or more leading spaces make an indented code block, not a heading.
    if line.len() - trimmed.len() > 3 {
        return None;
    }
    let level = trimmed.bytes().take_while(|b| *b == b'#').count();
    let rest = &trimmed[level..];
    if !(1..=6).contains(&level) || !(rest.is_empty() || rest.starts_with([' ', '\t'])) {
        return None;
    }
    Some((level, rest.trim().trim_end_matches('#').trim_end()))
}

/// The fence opened by `line` (``` or ~~~, three or more), if any.
fn fence_open(line: &str) -> Option<(u8, usize)> {
    let trimmed = line.trim_start();
    b"`~".iter().copied().find_map(|ch| {
        let run = trimmed.bytes().take_while(|b| *b == ch).count();
        // A backtick fence cannot have backticks in its info string.
        (run >= 3 && !(ch == b'`' && trimmed[run..].contains('`'))).then_some((ch, run))
    })
}

fn fence_close(line: &str, (ch, len): (u8, usize)) -> bool {
    let trimmed = line.trim_start();
    let run = trimmed.bytes().take_while(|b| *b == ch).count();
    run >= len && trimmed[run..].trim().is_empty()
}

/// Largest index `<= index` that is a character boundary of `text`.
fn floor_boundary(text: &str, index: usize) -> usize {
    let mut index = index.min(text.len());
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

/// Cuts `range` into pieces of at most `limit` tokens, preferring to cut at
/// whitespace and never inside a character.
fn hard_split(text: &str, range: Range<usize>, limit: usize, out: &mut Vec<Atom>) {
    let limit = limit.max(1);
    let mut start = range.start;
    while start < range.end {
        let rest = &text[start..range.end];
        if estimate_tokens(rest) <= limit {
            out.push(Atom { range: start..range.end, tokens: estimate_tokens(rest) });
            return;
        }
        // Grow the piece one character at a time, remembering the last
        // whitespace seen: the estimate is monotonic, so this stops at the
        // longest prefix within the limit.
        let (mut words, mut wide, mut in_word) = (0usize, 0usize, false);
        let (mut cut, mut last_space) = (rest.len(), None);
        for (i, c) in rest.char_indices() {
            if is_wide(c) {
                wide += 1;
                in_word = false;
            } else if c.is_alphanumeric() {
                if !in_word {
                    words += 1;
                }
                in_word = true;
            } else {
                in_word = false;
            }
            if (words * 4).div_ceil(3) + wide > limit {
                cut = i;
                break;
            }
            if c.is_whitespace() {
                last_space = Some(i + c.len_utf8());
            }
        }
        // A cut at offset 0 would loop forever: always take one character.
        let first_char = rest.chars().next().map_or(1, char::len_utf8);
        let cut = match last_space {
            Some(space) if space > 0 && space <= cut => space,
            _ => cut.max(first_char),
        };
        let piece = &rest[..cut];
        if !piece.trim().is_empty() {
            out.push(Atom { range: start..start + cut, tokens: estimate_tokens(piece) });
        }
        start += cut;
    }
}

/// Splits a paragraph into sentence-sized atoms.
fn split_prose(text: &str, range: Range<usize>, opts: &ChunkOptions, out: &mut Vec<Atom>) {
    let para = &text[range.clone()];
    let mut start = 0;
    let mut chars = para.char_indices().peekable();
    let push = |from: usize, to: usize, out: &mut Vec<Atom>| {
        if para[from..to].trim().is_empty() {
            return;
        }
        let span = range.start + from..range.start + to;
        let tokens = estimate_tokens(&para[from..to]);
        if tokens > opts.max_tokens {
            hard_split(text, span, opts.target_tokens, out);
        } else {
            out.push(Atom { range: span, tokens });
        }
    };
    while let Some((i, c)) = chars.next() {
        let end = i + c.len_utf8();
        let boundary = match c {
            '\n' => true,
            // Full-width punctuation ends a sentence without a following space.
            '。' | '！' | '？' => true,
            '.' | '!' | '?' | '…' => chars.peek().is_none_or(|(_, next)| next.is_whitespace()),
            _ => false,
        };
        if boundary {
            push(start, end, out);
            start = end;
        }
    }
    push(start, para.len(), out);
}

/// Reads the body into sections of atoms.
fn parse(text: &str, body: usize, opts: &ChunkOptions) -> Vec<Section> {
    let mut sections = vec![Section::default()];
    let mut stack: Vec<(usize, String)> = Vec::new();
    let mut paragraph: Option<Range<usize>> = None;
    let mut code: Option<(Range<usize>, (u8, usize))> = None;

    let flush_paragraph = |paragraph: &mut Option<Range<usize>>, sections: &mut Vec<Section>| {
        if let (Some(range), Some(section)) = (paragraph.take(), sections.last_mut()) {
            split_prose(text, range, opts, &mut section.atoms);
        }
    };
    let push_code = |range: Range<usize>, sections: &mut Vec<Section>| {
        let Some(section) = sections.last_mut() else { return };
        let tokens = estimate_tokens(&text[range.clone()]);
        // A code block is worth more whole than cut in two, up to a point.
        if tokens <= opts.max_tokens * 2 {
            section.atoms.push(Atom { range, tokens });
            return;
        }
        let mut line_start = range.start;
        for line in text[range.clone()].split_inclusive('\n') {
            let span = line_start..line_start + line.len();
            line_start = span.end;
            if line.trim().is_empty() {
                continue;
            }
            let tokens = estimate_tokens(line);
            if tokens > opts.max_tokens {
                hard_split(text, span, opts.target_tokens, &mut section.atoms);
            } else {
                section.atoms.push(Atom { range: span, tokens });
            }
        }
    };

    let mut pos = body;
    for line in text[body..].split_inclusive('\n') {
        let span = pos..pos + line.len();
        pos = span.end;
        if let Some((range, fence)) = code.as_mut() {
            range.end = span.end;
            if fence_close(line, *fence) {
                if let Some((range, _)) = code.take() {
                    push_code(range, &mut sections);
                }
            }
            continue;
        }
        if let Some(fence) = fence_open(line) {
            flush_paragraph(&mut paragraph, &mut sections);
            code = Some((span, fence));
            continue;
        }
        if let Some((level, title)) = heading(line) {
            flush_paragraph(&mut paragraph, &mut sections);
            stack.retain(|(l, _)| *l < level);
            if !title.is_empty() {
                stack.push((level, title.to_string()));
            }
            sections.push(Section {
                headings: stack.iter().map(|(_, t)| t.clone()).collect(),
                atoms: Vec::new(),
            });
            continue;
        }
        if line.trim().is_empty() {
            flush_paragraph(&mut paragraph, &mut sections);
            continue;
        }
        match paragraph.as_mut() {
            Some(range) => range.end = span.end,
            None => paragraph = Some(span),
        }
    }
    flush_paragraph(&mut paragraph, &mut sections);
    // An unclosed fence runs to the end of the note.
    if let Some((range, _)) = code.take() {
        push_code(range, &mut sections);
    }
    sections
}

/// One heading of a note and the part of the note it covers.
#[derive(Debug, Clone, PartialEq)]
pub struct Heading {
    /// 1 for `#` to 6 for `######`.
    pub level: usize,
    /// Titles from the outermost heading down to this one.
    pub path: Vec<String>,
    /// Byte range from the heading line to the next heading of the same or
    /// a higher level (or the end of the note): the heading, its text and
    /// its sub-headings.
    pub range: Range<usize>,
}

/// The headings of a note, in order, recognized exactly as the chunker
/// does: the `path` of a heading is the `headings` of the chunks under it.
pub fn outline(text: &str) -> Vec<Heading> {
    let mut out: Vec<Heading> = Vec::new();
    // Level and position in `out` of the headings still open.
    let mut open: Vec<(usize, usize)> = Vec::new();
    let mut code: Option<(u8, usize)> = None;
    let mut pos = body_start(text);
    for line in text[pos..].split_inclusive('\n') {
        let start = pos;
        pos += line.len();
        if let Some(fence) = code {
            if fence_close(line, fence) {
                code = None;
            }
            continue;
        }
        if let Some(fence) = fence_open(line) {
            code = Some(fence);
            continue;
        }
        let Some((level, title)) = heading(line) else { continue };
        while let Some((_, index)) = open.pop_if(|(l, _)| *l >= level) {
            out[index].range.end = start;
        }
        if title.is_empty() {
            continue;
        }
        let mut path = open.last().map(|(_, index)| out[*index].path.clone()).unwrap_or_default();
        path.push(title.to_string());
        open.push((level, out.len()));
        out.push(Heading { level, path, range: start..text.len() });
    }
    out
}

/// The lines put in front of a passage before it is embedded.
fn preamble(ctx: &NoteContext<'_>, headings: &[String]) -> String {
    let mut out = String::new();
    let title = ctx.title.trim();
    if !title.is_empty() {
        out.push_str(title);
        out.push('\n');
    }
    // The first heading is usually the title itself.
    let path: Vec<&str> = headings
        .iter()
        .map(|h| h.trim())
        .enumerate()
        .filter(|(i, h)| !(*i == 0 && h.eq_ignore_ascii_case(title)))
        .map(|(_, h)| h)
        .collect();
    if !path.is_empty() {
        out.push_str(&path.join(" > "));
        out.push('\n');
    }
    if !ctx.tags.is_empty() {
        let tags: Vec<String> = ctx.tags.iter().map(|t| format!("#{t}")).collect();
        out.push_str(&tags.join(" "));
        out.push('\n');
    }
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

/// Splits a note into chunks.
///
/// Chunks never cross a heading, grow to about `target_tokens`, and repeat a
/// little of the previous chunk of the same section. Every note yields at
/// least one chunk, even an empty one: its title and tags are still worth
/// finding, and callers can rely on "has chunks" meaning "was processed".
pub fn chunk_markdown(text: &str, ctx: &NoteContext<'_>, opts: &ChunkOptions) -> Vec<Chunk> {
    let body = body_start(text);
    let mut chunks = Vec::new();
    for section in parse(text, body, opts) {
        let atoms = &section.atoms;
        let lead = preamble(ctx, &section.headings);
        let mut first = 0;
        while first < atoms.len() {
            let mut last = first;
            let mut tokens = atoms[first].tokens;
            while last + 1 < atoms.len() && tokens + atoms[last + 1].tokens <= opts.target_tokens {
                last += 1;
                tokens += atoms[last].tokens;
            }
            let span = &text[atoms[first].range.start..atoms[last].range.end];
            let passage = span.trim();
            let start = atoms[first].range.start + (span.len() - span.trim_start().len());
            let range = start..start + passage.len();
            chunks.push(Chunk {
                index: chunks.len() as u32,
                range,
                headings: section.headings.clone(),
                text: format!("{lead}{passage}"),
            });
            if last + 1 >= atoms.len() {
                break;
            }
            // Start the next chunk a little before the end of this one, but
            // always after its first atom so that progress is guaranteed.
            let mut next = last + 1;
            let mut overlap = 0;
            while next - 1 > first && overlap + atoms[next - 1].tokens <= opts.overlap_tokens {
                next -= 1;
                overlap += atoms[next].tokens;
            }
            first = next;
        }
    }
    if chunks.is_empty() {
        let end = floor_boundary(text, text.len());
        chunks.push(Chunk {
            index: 0,
            range: body.min(end)..body.min(end),
            headings: Vec::new(),
            text: preamble(ctx, &[]).trim_end().to_string(),
        });
    }
    chunks
}

#[cfg(test)]
mod tests {
    use super::*;

    const OPTS: ChunkOptions = ChunkOptions { target_tokens: 40, max_tokens: 60, overlap_tokens: 8 };

    fn ctx<'a>(title: &'a str, tags: &'a [String]) -> NoteContext<'a> {
        NoteContext { title, tags }
    }

    fn passages<'a>(text: &'a str, chunks: &[Chunk]) -> Vec<&'a str> {
        chunks.iter().map(|c| &text[c.range.clone()]).collect()
    }

    fn sentence(n: usize) -> String {
        format!("Sentence number {n} talks about topic {n} at some length.")
    }

    #[test]
    fn token_estimate() {
        assert_eq!(estimate_tokens(""), 0);
        assert_eq!(estimate_tokens("one two three"), 4);
        assert_eq!(estimate_tokens("l'été à Paris"), 6);
        assert_eq!(estimate_tokens("日本語のテキスト"), 8);
        assert_eq!(estimate_tokens("--- ... !!!"), 0);
    }

    #[test]
    fn sections_follow_headings_and_carry_their_path() {
        let text = "# Project\n\nIntro line.\n\n## Goals\n\nShip it.\n\n### Details\n\nFine print.\n\n## Risks\n\nNone.\n";
        let chunks = chunk_markdown(text, &ctx("Project", &[]), &OPTS);
        assert_eq!(passages(text, &chunks), ["Intro line.", "Ship it.", "Fine print.", "None."]);
        assert_eq!(chunks[0].headings, ["Project"]);
        assert_eq!(chunks[2].headings, ["Project", "Goals", "Details"]);
        assert_eq!(chunks[3].headings, ["Project", "Risks"]);
        // The title is not repeated when the first heading says the same.
        assert_eq!(chunks[0].text, "Project\n\nIntro line.");
        assert_eq!(chunks[2].text, "Project\nGoals > Details\n\nFine print.");
        assert_eq!(chunks.iter().map(|c| c.index).collect::<Vec<_>>(), [0, 1, 2, 3]);
    }

    #[test]
    fn title_and_tags_are_prepended() {
        let tags = vec!["client".to_string(), "urgent".to_string()];
        let text = "## Budget\n\nTen thousand.\n";
        let chunks = chunk_markdown(text, &ctx("Martin brief", &tags), &OPTS);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].text, "Martin brief\nBudget\n#client #urgent\n\nTen thousand.");
    }

    #[test]
    fn long_sections_are_split_with_overlap() {
        let body: Vec<String> = (0..12).map(sentence).collect();
        let text = format!("# Long\n\n{}\n", body.join(" "));
        let opts = ChunkOptions { overlap_tokens: 16, ..OPTS };
        let chunks = chunk_markdown(&text, &ctx("Long", &[]), &opts);
        assert!(chunks.len() >= 3, "{}", chunks.len());
        for chunk in &chunks {
            let passage = &text[chunk.range.clone()];
            assert!(estimate_tokens(passage) <= OPTS.target_tokens, "{passage}");
            assert!(passage.starts_with("Sentence") && passage.ends_with('.'), "{passage:?}");
        }
        // Consecutive chunks share exactly one sentence, and every sentence is covered.
        for pair in chunks.windows(2) {
            assert!(pair[1].range.start < pair[0].range.end, "no overlap");
            assert!(pair[1].range.start > pair[0].range.start, "no progress");
            let shared = &text[pair[1].range.start..pair[0].range.end];
            assert_eq!(shared.matches("Sentence").count(), 1, "{shared:?}");
        }
        for s in &body {
            assert!(chunks.iter().any(|c| text[c.range.clone()].contains(s.as_str())), "{s}");
        }
    }

    #[test]
    fn a_paragraph_without_sentences_is_cut_at_whitespace() {
        let words: Vec<String> = (0..300).map(|i| format!("word{i}")).collect();
        let text = words.join(" ");
        let chunks = chunk_markdown(&text, &ctx("", &[]), &OPTS);
        assert!(chunks.len() > 5);
        for chunk in &chunks {
            let passage = &text[chunk.range.clone()];
            assert!(estimate_tokens(passage) <= OPTS.target_tokens, "{passage}");
            assert!(passage.starts_with("word") && !passage.ends_with(' '), "{passage:?}");
            assert!(passage.split(' ').all(|w| words.iter().any(|x| x == w)), "a word was cut: {passage}");
        }
        assert!(text[chunks.last().unwrap().range.clone()].ends_with("word299"));
    }

    #[test]
    fn code_blocks_stay_whole_when_reasonable() {
        let code =
            "```rust\nfn main() {\n    let answer = compute(1, 2, 3);\n\n    println!(\"{answer}\");\n}\n```";
        let filler: Vec<String> = (0..6).map(sentence).collect();
        let text = format!("# Code\n\n{}\n\n{code}\n\nAfter the code.\n", filler.join(" "));
        let chunks = chunk_markdown(&text, &ctx("Code", &[]), &OPTS);
        let holder: Vec<&Chunk> =
            chunks.iter().filter(|c| text[c.range.clone()].contains("fn main")).collect();
        assert_eq!(holder.len(), 1, "the code block was split or duplicated");
        assert!(text[holder[0].range.clone()].contains(code));
        // A heading-looking line inside a fence is code, not structure.
        let text = "# A\n\n```\n# not a heading\n```\n\nTail.\n";
        let chunks = chunk_markdown(text, &ctx("A", &[]), &OPTS);
        assert!(chunks.iter().all(|c| c.headings == ["A"]));
        assert!(text[chunks[0].range.clone()].contains("# not a heading"));
    }

    #[test]
    fn huge_code_blocks_are_split_by_line() {
        let lines: Vec<String> = (0..200).map(|i| format!("let value_{i} = compute(input_{i});")).collect();
        let text = format!("```\n{}\n```\n", lines.join("\n"));
        let chunks = chunk_markdown(&text, &ctx("", &[]), &OPTS);
        assert!(chunks.len() > 10);
        for chunk in &chunks {
            let passage = &text[chunk.range.clone()];
            assert!(estimate_tokens(passage) <= OPTS.target_tokens, "{passage}");
            for line in passage.lines() {
                assert!(
                    line.starts_with("```") || (line.starts_with("let value_") && line.ends_with(';')),
                    "{line:?}"
                );
            }
        }
        // Unclosed fences do not swallow or lose the text.
        let text = "Intro.\n\n```\nlet a = 1;\n";
        let chunks = chunk_markdown(text, &ctx("", &[]), &OPTS);
        assert!(passages(text, &chunks).concat().contains("let a = 1;"));
    }

    #[test]
    fn front_matter_is_not_embedded() {
        let text = "---\ntitle: Secret plan\ntags: [a, b]\n---\n# Heading\n\nBody text.\n";
        assert_eq!(&text[body_start(text)..], "# Heading\n\nBody text.\n");
        let chunks = chunk_markdown(text, &ctx("Secret plan", &["a".to_string()]), &OPTS);
        assert_eq!(passages(text, &chunks), ["Body text."]);
        assert_eq!(chunks[0].text, "Secret plan\nHeading\n#a\n\nBody text.");
        // With a byte order mark, with `...` as the closing line, and unterminated.
        assert_eq!(&"\u{feff}---\na: 1\n...\nBody"[body_start("\u{feff}---\na: 1\n...\nBody")..], "Body");
        assert_eq!(body_start("---\nnever closed\n"), 0);
        assert_eq!(body_start("no front matter"), 0);
        assert_eq!(body_start("--- not a fence\n---\n"), 0);
    }

    #[test]
    fn tiny_and_empty_notes_yield_one_chunk() {
        for text in ["", "\n\n", "# Only a title\n", "---\ntitle: x\n---\n"] {
            let chunks = chunk_markdown(text, &ctx("Shopping list", &[]), &OPTS);
            assert_eq!(chunks.len(), 1, "{text:?}");
            assert!(chunks[0].range.is_empty());
            assert!(chunks[0].range.end <= text.len());
            assert!(chunks[0].text.starts_with("Shopping list"), "{:?}", chunks[0].text);
        }
        let chunks = chunk_markdown("ok", &ctx("", &[]), &OPTS);
        assert_eq!((chunks.len(), chunks[0].text.as_str(), chunks[0].range.clone()), (1, "ok", 0..2));
        assert_eq!(chunk_markdown("", &ctx("", &[]), &OPTS)[0].text, "");
    }

    #[test]
    fn unicode_is_never_split_inside_a_character() {
        let french = "Élève à l'école, l'été dernier, où ça ? Déjà vu : cœur, naïveté, façade. ".repeat(40);
        let cjk = "知識は力なり。".repeat(60) + &"永".repeat(500);
        let emoji = "👩‍👩‍👧‍👦🏳️‍🌈".repeat(120);
        let mixed = format!("# Notes d'été\n\n{french}\n\n## 日本語\n\n{cjk}\n\n{emoji}\n");
        for text in [french.as_str(), cjk.as_str(), mixed.as_str()] {
            let chunks = chunk_markdown(text, &ctx("Titre accentué", &[]), &OPTS);
            assert!(chunks.len() > 1);
            for chunk in &chunks {
                assert!(text.is_char_boundary(chunk.range.start) && text.is_char_boundary(chunk.range.end));
                // Slicing panics on a split character; the size limit holds too.
                let passage = &text[chunk.range.clone()];
                assert!(estimate_tokens(passage) <= OPTS.max_tokens, "{}", estimate_tokens(passage));
                assert!(chunk.text.ends_with(passage));
            }
        }
        // Text with no cut point at all still makes progress.
        let blob = "é".repeat(5000);
        let tiny = ChunkOptions { target_tokens: 1, max_tokens: 1, overlap_tokens: 0 };
        assert!(!chunk_markdown(&blob, &ctx("", &[]), &tiny).is_empty());
    }

    #[test]
    fn outline_matches_the_chunker() {
        let text = "---\ntitle: x\n---\nIntro.\n\n# Title\n\nLead.\n\n## Alpha\n\nA text.\n\n### Deep\n\nD text.\n\n```\n# not a heading\n```\n\n## Beta\n\nB text.\n\n# \n\nLoose.\n";
        let headings = outline(text);
        let paths: Vec<String> = headings.iter().map(|h| h.path.join(" > ")).collect();
        assert_eq!(paths, ["Title", "Title > Alpha", "Title > Alpha > Deep", "Title > Beta"]);
        assert_eq!(headings.iter().map(|h| h.level).collect::<Vec<_>>(), [1, 2, 3, 2]);
        let section = |i: usize| &text[headings[i].range.clone()];
        assert!(section(1).starts_with("## Alpha\n") && section(1).ends_with("```\n\n"));
        assert!(section(1).contains("### Deep") && !section(1).contains("Beta"));
        assert_eq!(section(2), "### Deep\n\nD text.\n\n```\n# not a heading\n```\n\n");
        // An empty heading closes what is open without being listed.
        assert_eq!(section(3), "## Beta\n\nB text.\n\n");
        assert!(section(0).ends_with("B text.\n\n"));
        // Every heading path is the heading path of a chunk, and conversely.
        let chunks = chunk_markdown(text, &ctx("x", &[]), &OPTS);
        for chunk in chunks.iter().filter(|c| !c.headings.is_empty()) {
            assert!(headings.iter().any(|h| h.path == chunk.headings), "{:?}", chunk.headings);
        }
        assert!(outline("no heading at all").is_empty());
        assert!(outline("").is_empty());
    }

    #[test]
    fn headings_are_recognized_strictly() {
        assert_eq!(heading("## Title ##"), Some((2, "Title")));
        assert_eq!(heading("#"), Some((1, "")));
        assert_eq!(heading("#hashtag"), None);
        assert_eq!(heading("####### seven"), None);
        assert_eq!(heading("    # indented code"), None);
        let text = "#tag at the start\n\nBody.\n";
        assert!(chunk_markdown(text, &ctx("T", &[]), &OPTS)[0].headings.is_empty());
    }
}
