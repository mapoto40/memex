//! SentencePiece-style Unigram tokenizer, read from a Hugging Face
//! `tokenizer.json`.
//!
//! This is the one tokenizer pipeline multilingual Model2Vec models use:
//! added tokens cut out of the raw text, a chain of normalizers, the
//! Metaspace pre-tokenizer, then Viterbi segmentation over a scored
//! vocabulary. It follows the `tokenizers` library step by step (the test
//! suite compares the two on the same inputs), but keeps the half-million
//! token vocabulary in a flat byte trie of a few tens of megabytes where the
//! library needs several hundred. A `tokenizer.json` that uses anything else
//! is refused when the model is loaded rather than tokenized approximately.

use crate::{Error, Result};
use serde::Deserialize;
use unicode_segmentation::UnicodeSegmentation;

/// Penalty of the unknown token relative to the worst vocabulary score, as
/// in SentencePiece.
const UNK_PENALTY: f64 = 10.0;
/// More added tokens than this is not a pooling tokenizer's configuration,
/// and matching them is linear in their number.
const MAX_ADDED_TOKENS: usize = 64;
/// Marks "no token ends here" in the trie.
const NO_TOKEN: u32 = u32::MAX;

fn unsupported(what: impl std::fmt::Display) -> Error {
    Error::Model(format!("tokenizer.json: {what}"))
}

// ----- file format ------------------------------------------------------

#[derive(Deserialize)]
struct TokenizerFile {
    #[serde(default)]
    added_tokens: Vec<AddedTokenSpec>,
    #[serde(default)]
    normalizer: Option<NormalizerSpec>,
    #[serde(default)]
    pre_tokenizer: Option<PreTokenizerSpec>,
    model: ModelSpec,
}

#[derive(Deserialize)]
struct AddedTokenSpec {
    id: u32,
    content: String,
    #[serde(default)]
    single_word: bool,
    #[serde(default)]
    lstrip: bool,
    #[serde(default)]
    rstrip: bool,
    #[serde(default)]
    normalized: bool,
}

#[derive(Deserialize)]
#[serde(tag = "type")]
enum NormalizerSpec {
    Sequence { normalizers: Vec<NormalizerSpec> },
    Precompiled { precompiled_charsmap: String },
    Replace { pattern: PatternSpec, content: String },
    Strip { strip_left: bool, strip_right: bool },
    Lowercase,
}

#[derive(Deserialize)]
enum PatternSpec {
    String(String),
    Regex(String),
}

#[derive(Deserialize)]
#[serde(tag = "type")]
enum PreTokenizerSpec {
    Metaspace {
        replacement: char,
        #[serde(default)]
        prepend_scheme: Option<String>,
        #[serde(default)]
        add_prefix_space: Option<bool>,
        #[serde(default)]
        split: Option<bool>,
    },
}

#[derive(Deserialize)]
#[serde(tag = "type")]
enum ModelSpec {
    Unigram {
        #[serde(default)]
        unk_id: Option<usize>,
        vocab: Vec<(String, f64)>,
        #[serde(default)]
        byte_fallback: bool,
    },
}

// ----- normalizers ------------------------------------------------------

/// One step of the normalization chain.
enum Normalizer {
    Precompiled(Charsmap),
    /// Literal substring replacement.
    Replace(String, String),
    /// The regex ` {2,}`: runs of two or more spaces become `content`.
    CollapseSpaces(String),
    /// The regex `\s+`: runs of whitespace become `content`.
    CollapseWhitespace(String),
    Strip {
        left: bool,
        right: bool,
    },
    Lowercase,
}

impl Normalizer {
    fn build(spec: NormalizerSpec, out: &mut Vec<Normalizer>) -> Result<()> {
        match spec {
            NormalizerSpec::Sequence { normalizers } => {
                for inner in normalizers {
                    Normalizer::build(inner, out)?;
                }
            }
            NormalizerSpec::Precompiled { precompiled_charsmap } => {
                out.push(Normalizer::Precompiled(Charsmap::parse(&precompiled_charsmap)?));
            }
            NormalizerSpec::Replace { pattern: PatternSpec::String(pattern), content } => {
                if pattern.is_empty() {
                    return Err(unsupported("a Replace normalizer has an empty pattern"));
                }
                out.push(Normalizer::Replace(pattern, content));
            }
            // No regex engine here: the two expressions these tokenizers
            // actually use are implemented by hand.
            NormalizerSpec::Replace { pattern: PatternSpec::Regex(regex), content } => match regex.as_str() {
                " {2,}" => out.push(Normalizer::CollapseSpaces(content)),
                r"\s+" => out.push(Normalizer::CollapseWhitespace(content)),
                other => {
                    return Err(unsupported(format!("the regular expression {other:?} is not supported")))
                }
            },
            NormalizerSpec::Strip { strip_left, strip_right } => {
                out.push(Normalizer::Strip { left: strip_left, right: strip_right });
            }
            NormalizerSpec::Lowercase => out.push(Normalizer::Lowercase),
        }
        Ok(())
    }

    fn apply(&self, text: String) -> String {
        match self {
            Normalizer::Precompiled(charsmap) => charsmap.normalize(&text),
            Normalizer::Replace(pattern, content) => {
                if text.contains(pattern.as_str()) {
                    text.replace(pattern.as_str(), content)
                } else {
                    text
                }
            }
            Normalizer::CollapseSpaces(content) => collapse_runs(&text, |c| c == ' ', 2, content),
            Normalizer::CollapseWhitespace(content) => collapse_runs(&text, char::is_whitespace, 1, content),
            Normalizer::Strip { left, right } => {
                let mut slice = text.as_str();
                if *left {
                    slice = slice.trim_start();
                }
                if *right {
                    slice = slice.trim_end();
                }
                if slice.len() == text.len() {
                    text
                } else {
                    slice.to_string()
                }
            }
            // Character by character, like the reference: no special case
            // for a final sigma.
            Normalizer::Lowercase => text.chars().flat_map(char::to_lowercase).collect(),
        }
    }
}

/// Replaces every run of at least `min` characters matching `is_member` by
/// `content`; shorter runs are kept as they are.
fn collapse_runs(text: &str, is_member: impl Fn(char) -> bool, min: usize, content: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut run_start: Option<usize> = None;
    let mut run_len = 0usize;
    let flush = |out: &mut String, start: usize, end: usize, len: usize| {
        if len >= min {
            out.push_str(content);
        } else {
            out.push_str(&text[start..end]);
        }
    };
    for (i, c) in text.char_indices() {
        if is_member(c) {
            if run_start.is_none() {
                run_start = Some(i);
                run_len = 0;
            }
            run_len += 1;
        } else {
            if let Some(start) = run_start.take() {
                flush(&mut out, start, i, run_len);
            }
            out.push(c);
        }
    }
    if let Some(start) = run_start {
        flush(&mut out, start, text.len(), run_len);
    }
    out
}

/// SentencePiece's `precompiled_charsmap`: a double-array trie mapping byte
/// sequences to replacement strings (NFKC and friends, precomputed).
///
/// Layout: a little-endian `u32` giving the byte size of the trie, the trie
/// as little-endian `u32` units, then the replacement strings, each
/// terminated by a NUL byte.
struct Charsmap {
    trie: Vec<u32>,
    replacements: Vec<u8>,
}

impl Charsmap {
    fn parse(base64_blob: &str) -> Result<Charsmap> {
        let bad = || unsupported("the precompiled character map is malformed");
        let blob = decode_base64(base64_blob).ok_or_else(bad)?;
        let trie_bytes = blob
            .get(..4)
            .and_then(|b| <[u8; 4]>::try_from(b).ok())
            .map(|b| u32::from_le_bytes(b) as usize)
            .ok_or_else(bad)?;
        let trie_end = trie_bytes.checked_add(4).filter(|end| *end <= blob.len()).ok_or_else(bad)?;
        let trie =
            blob[4..trie_end].chunks_exact(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
        Ok(Charsmap { trie, replacements: blob[trie_end..].to_vec() })
    }

    /// The replacement for `chunk`, if the map has one for a prefix of it.
    /// When several prefixes match, the shortest one decides, as in the
    /// reference implementation.
    fn transform(&self, chunk: &str) -> Option<&str> {
        let unit = |pos: usize| self.trie.get(pos).copied();
        // Bit layout of a unit, from the Darts-clone double array.
        let offset = |unit: u32| ((unit >> 10) << ((unit & (1 << 9)) >> 6)) as usize;
        let mut pos = offset(unit(0)?);
        let mut found = None;
        for &byte in chunk.as_bytes() {
            if byte == 0 {
                break;
            }
            pos ^= byte as usize;
            let here = unit(pos)?;
            if here & ((1 << 31) | 0xff) != u32::from(byte) {
                break;
            }
            pos ^= offset(here);
            if (here >> 8) & 1 == 1 {
                found = Some((unit(pos)? & ((1 << 31) - 1)) as usize);
                break;
            }
        }
        let start = found?;
        let tail = self.replacements.get(start..)?;
        let end = tail.iter().position(|b| *b == 0).unwrap_or(tail.len());
        std::str::from_utf8(&tail[..end]).ok()
    }

    /// Applies the map the way SentencePiece does: to whole grapheme
    /// clusters when they are short, else character by character.
    fn normalize(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        for grapheme in text.graphemes(true) {
            if grapheme.len() < 6 {
                if let Some(replacement) = self.transform(grapheme) {
                    out.push_str(replacement);
                    continue;
                }
            }
            for (i, c) in grapheme.char_indices() {
                match self.transform(&grapheme[i..i + c.len_utf8()]) {
                    Some(replacement) => out.push_str(replacement),
                    None => out.push(c),
                }
            }
        }
        out
    }
}

/// Decodes standard base64 (with or without padding). `None` on any
/// character outside the alphabet.
fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut buffer, mut bits) = (0u32, 0u32);
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            _ => return None,
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    Some(out)
}

// ----- vocabulary -------------------------------------------------------

/// The vocabulary as a byte-level trie stored in flat arrays.
///
/// Nodes are numbered breadth-first, so the children of a node are
/// consecutive and sorted by the byte that leads to them: a node only needs
/// the index of its first child and their number.
struct VocabTrie {
    first_child: Vec<u32>,
    child_count: Vec<u16>,
    /// Byte on the edge from the parent to this node.
    label: Vec<u8>,
    /// Id of the token ending at this node, or [`NO_TOKEN`].
    token: Vec<u32>,
}

impl VocabTrie {
    /// Builds the trie. When a token occurs twice in the vocabulary, the
    /// last id is the one it tokenizes to, like the reference's map.
    fn build(vocab: &[(String, f64)]) -> VocabTrie {
        let mut order: Vec<u32> = (0..vocab.len() as u32).collect();
        // Stable sort by bytes: equal tokens stay in id order.
        order.sort_by(|a, b| vocab[*a as usize].0.as_bytes().cmp(vocab[*b as usize].0.as_bytes()));
        let key = |slot: usize| vocab[order[slot] as usize].0.as_bytes();

        let mut trie =
            VocabTrie { first_child: vec![0], child_count: vec![0], label: vec![0], token: vec![NO_TOKEN] };
        // Work list: (node, first slot, one past the last slot, depth). All
        // tokens in the slot range share their first `depth` bytes.
        let mut queue = std::collections::VecDeque::from([(0usize, 0usize, order.len(), 0usize)]);
        while let Some((node, mut low, high, depth)) = queue.pop_front() {
            while low < high && key(low).len() == depth {
                // The empty string is not a token one can match.
                if depth > 0 {
                    trie.token[node] = order[low];
                }
                low += 1;
            }
            trie.first_child[node] = trie.label.len() as u32;
            let mut start = low;
            while start < high {
                let byte = key(start)[depth];
                let mut end = start + 1;
                while end < high && key(end)[depth] == byte {
                    end += 1;
                }
                let child = trie.label.len();
                trie.label.push(byte);
                trie.first_child.push(0);
                trie.child_count.push(0);
                trie.token.push(NO_TOKEN);
                trie.child_count[node] += 1;
                queue.push_back((child, start, end, depth + 1));
                start = end;
            }
        }
        trie
    }

    fn child(&self, node: usize, byte: u8) -> Option<usize> {
        let first = self.first_child[node] as usize;
        let labels = &self.label[first..first + self.child_count[node] as usize];
        labels.binary_search(&byte).ok().map(|i| first + i)
    }
}

/// One cell of the Viterbi table: the best segmentation ending at a byte.
#[derive(Clone, Copy)]
struct Best {
    score: f64,
    /// Where the last token of that segmentation starts; `usize::MAX`
    /// while no segmentation reaches this byte.
    start: usize,
    /// The last token, or `None` for the unknown token.
    token: Option<u32>,
}

/// A loaded tokenizer.
pub(crate) struct UnigramTokenizer {
    /// `(text, id)` of the tokens matched literally in the raw text.
    added: Vec<(String, u32)>,
    normalizers: Vec<Normalizer>,
    /// The Metaspace replacement character.
    replacement: char,
    /// Put the replacement in front of every piece that lacks it.
    prepend: bool,
    /// Segment each word separately rather than the whole piece.
    split: bool,
    trie: VocabTrie,
    scores: Vec<f64>,
    unk_id: u32,
    unk_score: f64,
}

impl UnigramTokenizer {
    /// Parses a `tokenizer.json`.
    pub(crate) fn from_json(json: &[u8]) -> Result<UnigramTokenizer> {
        let file: TokenizerFile = serde_json::from_slice(json)
            .map_err(|e| unsupported(format!("not a Unigram tokenizer this version can read ({e})")))?;

        if file.added_tokens.len() > MAX_ADDED_TOKENS {
            return Err(unsupported("too many added tokens"));
        }
        let mut added = Vec::new();
        for token in file.added_tokens {
            if token.single_word
                || token.lstrip
                || token.rstrip
                || token.normalized
                || token.content.is_empty()
            {
                return Err(unsupported(format!(
                    "the options of added token {:?} are not supported",
                    token.content
                )));
            }
            added.push((token.content, token.id));
        }

        let mut normalizers = Vec::new();
        if let Some(spec) = file.normalizer {
            Normalizer::build(spec, &mut normalizers)?;
        }

        let Some(PreTokenizerSpec::Metaspace { replacement, prepend_scheme, add_prefix_space, split }) =
            file.pre_tokenizer
        else {
            return Err(unsupported("a Metaspace pre-tokenizer is required"));
        };
        // Older files say `add_prefix_space`, newer ones `prepend_scheme`.
        let prepend = match (prepend_scheme.as_deref(), add_prefix_space) {
            (Some("always"), _) | (None, Some(true)) | (None, None) => true,
            (Some("never"), _) | (None, Some(false)) => false,
            (Some(other), _) => {
                return Err(unsupported(format!("prepend scheme {other:?} is not supported")))
            }
        };

        let ModelSpec::Unigram { unk_id, vocab, byte_fallback } = file.model;
        if byte_fallback {
            return Err(unsupported("byte fallback is not supported"));
        }
        let unk_id = unk_id
            .filter(|id| *id < vocab.len())
            .and_then(|id| u32::try_from(id).ok())
            .ok_or_else(|| unsupported("the vocabulary has no unknown token"))?;
        if vocab.len() >= NO_TOKEN as usize {
            return Err(unsupported("the vocabulary is too large"));
        }
        let min_score = vocab.iter().map(|(_, score)| *score).fold(f64::INFINITY, f64::min);
        let trie = VocabTrie::build(&vocab);
        let scores = vocab.iter().map(|(_, score)| *score).collect();
        Ok(UnigramTokenizer {
            added,
            normalizers,
            replacement,
            prepend,
            split: split.unwrap_or(true),
            trie,
            scores,
            unk_id,
            unk_score: min_score - UNK_PENALTY,
        })
    }

    /// Id of the unknown token.
    pub(crate) fn unk_id(&self) -> u32 {
        self.unk_id
    }

    /// Token ids of `text`. Each run of characters outside the vocabulary
    /// yields one unknown token.
    pub(crate) fn encode(&self, text: &str) -> Vec<u32> {
        let mut ids = Vec::new();
        let mut plain_start = 0;
        let mut pos = 0;
        while pos < text.len() {
            // Leftmost match, longest first among the tokens starting there.
            let matched = self
                .added
                .iter()
                .filter(|(content, _)| text[pos..].starts_with(content.as_str()))
                .max_by_key(|(content, _)| content.len());
            match matched {
                Some((content, id)) => {
                    self.encode_plain(&text[plain_start..pos], &mut ids);
                    ids.push(*id);
                    pos += content.len();
                    plain_start = pos;
                }
                None => pos += text[pos..].chars().next().map_or(1, char::len_utf8),
            }
        }
        self.encode_plain(&text[plain_start..], &mut ids);
        ids
    }

    /// Normalizes and segments a stretch of text free of added tokens.
    fn encode_plain(&self, text: &str, ids: &mut Vec<u32>) {
        if text.is_empty() {
            return;
        }
        let mut normalized = text.to_string();
        for normalizer in &self.normalizers {
            normalized = normalizer.apply(normalized);
        }
        // What normalization reduces to nothing yields no token at all.
        if normalized.is_empty() {
            return;
        }
        let mut piece = String::with_capacity(normalized.len() + self.replacement.len_utf8());
        if self.prepend && !normalized.starts_with(' ') && !normalized.starts_with(self.replacement) {
            piece.push(self.replacement);
        }
        for c in normalized.chars() {
            piece.push(if c == ' ' { self.replacement } else { c });
        }
        if !self.split {
            self.segment(&piece, ids);
            return;
        }
        // Each word starts at a replacement character and keeps it.
        let mut word_start = 0;
        for (i, c) in piece.char_indices() {
            if c == self.replacement && i > word_start {
                self.segment(&piece[word_start..i], ids);
                word_start = i;
            }
        }
        self.segment(&piece[word_start..], ids);
    }

    /// Viterbi search for the highest-scoring segmentation of `piece`.
    fn segment(&self, piece: &str, ids: &mut Vec<u32>) {
        let bytes = piece.as_bytes();
        if bytes.is_empty() {
            return;
        }
        let unreached = Best { score: 0.0, start: usize::MAX, token: None };
        let mut best = vec![unreached; bytes.len() + 1];
        let relax = |best: &mut Vec<Best>, end: usize, start: usize, score: f64, token: Option<u32>| {
            let cell = &mut best[end];
            if cell.start == usize::MAX || score > cell.score {
                *cell = Best { score, start, token };
            }
        };
        let mut start = 0;
        while start < bytes.len() {
            let score_here = best[start].score;
            let char_len = piece[start..].chars().next().map_or(1, char::len_utf8);
            let mut covers_char = false;
            let mut node = 0;
            for (offset, byte) in bytes[start..].iter().enumerate() {
                let Some(child) = self.trie.child(node, *byte) else { break };
                node = child;
                let token = self.trie.token[node];
                if token != NO_TOKEN {
                    let length = offset + 1;
                    relax(
                        &mut best,
                        start + length,
                        start,
                        score_here + self.scores[token as usize],
                        Some(token),
                    );
                    covers_char |= length == char_len;
                }
            }
            // No token is exactly this character: the unknown token covers
            // it, so that every position stays reachable.
            if !covers_char {
                relax(&mut best, start + char_len, start, score_here + self.unk_score, None);
            }
            start += char_len;
        }
        // Walk the best path backwards, merging consecutive unknowns.
        let first = ids.len();
        let mut end = bytes.len();
        let mut last_was_unknown = false;
        while end > 0 {
            let cell = best[end];
            match cell.token {
                Some(token) if token != self.unk_id => {
                    ids.push(token);
                    last_was_unknown = false;
                }
                _ => {
                    if !last_was_unknown {
                        ids.push(self.unk_id);
                    }
                    last_was_unknown = true;
                }
            }
            // Every reached cell has a start before it; the guard only
            // protects against an endless loop if that were ever untrue.
            if cell.start >= end {
                break;
            }
            end = cell.start;
        }
        ids[first..].reverse();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;

    fn reference(json: &str) -> tokenizers::Tokenizer {
        json.parse().unwrap()
    }

    #[test]
    fn matches_the_reference_library_on_a_synthetic_tokenizer() {
        let json = testing::unigram_tokenizer_json(
            &[
                ("[PAD]", 0.0),
                ("[UNK]", 0.0),
                ("▁", -3.0),
                ("▁the", -2.0),
                ("▁zebra", -6.0),
                ("▁zeb", -5.5),
                ("ra", -4.0),
                ("s", -3.5),
                ("▁bud", -6.5),
                ("get", -5.0),
                ("▁budget", -7.0),
                ("é", -6.0),
                ("▁caf", -7.0),
                ("▁été", -8.0),
                ("t", -4.0),
                ("e", -3.9),
                ("▁日本", -8.0),
                ("語", -7.5),
                (",", -3.0),
                ("▁,", -3.2),
                (".", -3.0),
                ("▁.", -3.1),
                ("a", -4.5),
                ("b", -6.0),
                ("ab", -9.0),
                ("▁a", -5.0),
                ("zebra", -9.5),
                ("▁!", -4.0),
                // A duplicate: the later id wins.
                ("s", -3.4),
            ],
            true,
        );
        let ours = UnigramTokenizer::from_json(json.as_bytes()).unwrap();
        let theirs = reference(&json);
        assert_eq!(ours.unk_id(), 1);
        for text in [
            "",
            " ",
            "   \t\n ",
            "the zebra",
            "The Zebras, the BUDGET.",
            "zebras  zebras   zebras",
            "zebrazebra",
            "the café en été",
            "日本語 the 日本",
            "unknown wörds ça et là",
            "x",
            "xyz the xyz",
            "a,b.ab abab!",
            "the [PAD] zebra[UNK]s [PAD][PAD]",
            "[PAD",
            "[PADDING] the",
            "tab\tand\nnewline\r\nthe\u{a0}zebra",
            "emoji 🙂 the 👩‍👩‍👧‍👦 zebra",
            "▁the▁zebra",
            "  leading and trailing  ",
            "!!! ... ,,,",
        ] {
            let expected = theirs.encode_fast(text, false).unwrap().get_ids().to_vec();
            assert_eq!(ours.encode(text), expected, "{text:?}");
        }
    }

    #[test]
    fn whole_piece_and_per_word_segmentation_both_follow_the_reference() {
        // With `split: false` a token may span a word boundary.
        let vocab = [
            ("[UNK]", 0.0),
            ("▁a", -2.0),
            ("▁b", -2.0),
            ("▁a▁b", -1.0),
            ("▁", -5.0),
            ("a", -3.0),
            ("b", -3.0),
        ];
        for split in [true, false] {
            let json =
                testing::unigram_tokenizer_json(&vocab, split).replace(r#""unk_id":1"#, r#""unk_id":0"#);
            // The helper lists `[PAD]` and `[UNK]` as added tokens; this
            // vocabulary has neither at those ids.
            let json = json.replace(testing::ADDED_TOKENS_JSON, "[]");
            let ours = UnigramTokenizer::from_json(json.as_bytes()).unwrap();
            let theirs = reference(&json);
            for text in ["a b", "a b a b", "b a", "a  b", "ab ba", "c a b", "a▁▁b", "▁▁a▁"] {
                let expected = theirs.encode_fast(text, false).unwrap().get_ids().to_vec();
                assert_eq!(ours.encode(text), expected, "split {split}: {text:?}");
            }
        }
    }

    #[test]
    fn unsupported_tokenizers_are_refused() {
        let good = testing::unigram_tokenizer_json(&[("[PAD]", 0.0), ("[UNK]", 0.0), ("▁a", -1.0)], true);
        assert!(UnigramTokenizer::from_json(good.as_bytes()).is_ok());
        let refused = |from: &str, to: &str| {
            assert!(good.contains(from), "{from}");
            let json = good.replace(from, to);
            match UnigramTokenizer::from_json(json.as_bytes()) {
                Err(Error::Model(message)) => message,
                Err(other) => panic!("unexpected error {other}"),
                Ok(_) => panic!("accepted {to}"),
            }
        };
        assert!(refused(r#""type":"Unigram""#, r#""type":"WordPiece""#).contains("Unigram"));
        assert!(refused(r#""type":"Metaspace""#, r#""type":"Whitespace""#).contains("Unigram"));
        assert!(refused(r#""byte_fallback":false"#, r#""byte_fallback":true"#).contains("byte fallback"));
        assert!(refused(r#""unk_id":1"#, r#""unk_id":99"#).contains("unknown token"));
        assert!(refused(r#""Regex":" {2,}""#, r#""Regex":"a|b""#).contains("regular expression"));
        assert!(refused(r#""type":"Lowercase""#, r#""type":"NFKC""#).contains("Unigram"));
        assert!(refused(r#""normalized":false"#, r#""normalized":true"#).contains("added token"));
        assert!(UnigramTokenizer::from_json(b"{}").is_err());
        assert!(UnigramTokenizer::from_json(b"not json").is_err());
    }

    #[test]
    fn malformed_character_maps_never_panic() {
        assert!(Charsmap::parse("").is_err());
        assert!(Charsmap::parse("!!!").is_err());
        // Announces more trie bytes than the blob holds.
        assert!(Charsmap::parse("/////w==").is_err());
        // A trie of garbage units: lookups run off the array and give up.
        let mut blob = 16u32.to_le_bytes().to_vec();
        blob.extend([0xff; 16]);
        blob.extend(b"x\0");
        let encoded = {
            const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            let mut out = String::new();
            for chunk in blob.chunks(3) {
                let n =
                    chunk.iter().fold(0u32, |acc, b| (acc << 8) | u32::from(*b)) << (8 * (3 - chunk.len()));
                for i in 0..=chunk.len() {
                    out.push(ALPHABET[(n >> (18 - 6 * i)) as usize & 63] as char);
                }
            }
            out
        };
        assert_eq!(decode_base64(&encoded).unwrap(), blob);
        let map = Charsmap::parse(&encoded).unwrap();
        assert_eq!(map.normalize("any text é 日本"), "any text é 日本");
    }

    #[test]
    fn runs_are_collapsed_like_the_two_regular_expressions() {
        let spaces = |text: &str| collapse_runs(text, |c| c == ' ', 2, " ");
        assert_eq!(spaces("a  b   c d"), "a b c d");
        assert_eq!(spaces("  a "), " a ");
        assert_eq!(spaces("a\t\tb"), "a\t\tb");
        let whitespace = |text: &str| collapse_runs(text, char::is_whitespace, 1, " ");
        assert_eq!(whitespace("a \t\n b\u{a0}c\u{3000}"), "a b c ");
        assert_eq!(whitespace(""), "");
    }
}
