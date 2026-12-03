//! Tests against the real embedding model.
//!
//! They need the model directory (about 530 MB, see docs/semantic-search.md)
//! and are skipped when `MEMEX_TEST_MODEL_DIR` is not set:
//!
//! ```sh
//! packaging/package-model.sh /tmp/model
//! tar -xzf /tmp/model/memex-model-potion-multilingual-128M.tar.gz -C /tmp/model
//! MEMEX_TEST_MODEL_DIR=/tmp/model/memex-model-potion-multilingual-128M \
//!     cargo test -p memex-embed --release --test real_model -- --nocapture
//! ```

use memex_embed::{chunk_markdown, vector, ChunkOptions, Embedder, NoteContext, StaticModel};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Instant;

/// Minimum recall@5 over the whole set. The model scores 0.94 and the
/// transformer it was compared with 0.975; ranking 40 notes at random gives
/// 0.125. Anything under 0.90 means tokenization or pooling regressed.
const MIN_RECALL_ALL: f32 = 0.90;
/// Minimum recall@5 for each language direction (20 queries each, so one
/// query is 0.05). The weakest direction measures 0.90; the margin of one
/// query absorbs changes in the tokenizer library without hiding a real
/// loss of cross-lingual retrieval.
const MIN_RECALL_DIRECTION: f32 = 0.85;

fn model() -> Option<StaticModel> {
    let Some(dir) = std::env::var_os("MEMEX_TEST_MODEL_DIR").map(PathBuf::from) else {
        eprintln!("skipped: MEMEX_TEST_MODEL_DIR is not set");
        return None;
    };
    Some(StaticModel::load(&dir).unwrap_or_else(|e| panic!("cannot load {}: {e}", dir.display())))
}

fn title_of(text: &str) -> &str {
    text.lines().next().unwrap_or_default().trim_start_matches('#').trim()
}

/// One vector per note: these notes are far below the chunk size.
fn embed_notes(model: &StaticModel, notes: &[(String, String)]) -> Vec<Vec<f32>> {
    let chunks: Vec<String> = notes
        .iter()
        .map(|(_, text)| {
            let ctx = NoteContext { title: title_of(text), tags: &[] };
            let mut chunks = chunk_markdown(text, &ctx, &ChunkOptions::default());
            assert_eq!(chunks.len(), 1);
            chunks.remove(0).text
        })
        .collect();
    model.embed(&chunks.iter().map(String::as_str).collect::<Vec<_>>()).unwrap()
}

/// A note of the evaluation set: `(path, text)`.
type Note = (String, String);
/// A query of the evaluation set: `(text, language, path of the expected note)`.
type Query = (String, String, String);

fn dataset() -> (Vec<Note>, Vec<Query>) {
    let raw: serde_json::Value = serde_json::from_str(include_str!("data/retrieval.json")).unwrap();
    let text = |v: &serde_json::Value, key: &str| v[key].as_str().unwrap().to_string();
    let notes = raw["notes"].as_array().unwrap().iter().map(|n| (text(n, "path"), text(n, "text"))).collect();
    let queries = raw["queries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|q| (text(q, "q"), text(q, "lang"), text(q, "expect")))
        .collect();
    (notes, queries)
}

#[test]
fn french_and_english_paraphrases_retrieve_each_other() {
    let Some(model) = model() else { return };
    let (notes, queries) = dataset();
    assert!(notes.len() >= 40 && queries.len() >= 80);
    let note_vectors = embed_notes(&model, &notes);
    let matrix: Vec<f32> = note_vectors.concat();

    // direction → (queries, found in the top 5, found first, sum of 1/rank)
    let mut groups: BTreeMap<String, (usize, usize, usize, f32)> = BTreeMap::new();
    for (query, lang, expect) in &queries {
        let vector = model.embed(&[query.as_str()]).unwrap().remove(0);
        let scores = vector::scores(&matrix, model.dimensions(), &vector, &|_| true);
        let ranked = vector::top_k(&scores, notes.len());
        let rank = ranked.iter().position(|(i, _)| &notes[*i].0 == expect).unwrap();
        if rank >= 5 {
            println!("miss (rank {}): {query:?} -> {expect}, got {}", rank + 1, notes[ranked[0].0].0);
        }
        let note_lang = &expect[..2];
        let kind = if lang == note_lang { "same language" } else { "cross-lingual" };
        for key in [format!("{lang} query -> {note_lang} note"), kind.to_string(), "all".to_string()] {
            let group = groups.entry(key).or_default();
            group.0 += 1;
            group.1 += usize::from(rank < 5);
            group.2 += usize::from(rank == 0);
            group.3 += 1.0 / (rank as f32 + 1.0);
        }
    }
    for (name, (n, top5, top1, rr)) in &groups {
        let n_f = *n as f32;
        println!(
            "{name:22} n={n:2}  recall@5={:.3}  recall@1={:.3}  MRR={:.3}",
            *top5 as f32 / n_f,
            *top1 as f32 / n_f,
            rr / n_f
        );
    }
    for (name, (n, top5, _, _)) in &groups {
        let recall = *top5 as f32 / *n as f32;
        let minimum = if name == "all" { MIN_RECALL_ALL } else { MIN_RECALL_DIRECTION };
        assert!(recall >= minimum, "{name}: recall@5 {recall:.3} is below {minimum}");
    }
}

#[test]
fn a_thousand_notes_are_embedded_quickly() {
    let Some(model) = model() else { return };
    let (notes, _) = dataset();
    // 1,000 synthetic notes of about 600 words, chunked like real ones.
    let corpus: Vec<String> = (0..1000)
        .map(|i| {
            let parts: Vec<&str> =
                (0..12).map(|k| notes[(i * 7 + k * 13) % notes.len()].1.as_str()).collect();
            parts.join("\n\n")
        })
        .collect();
    let started = Instant::now();
    let mut chunk_texts = Vec::new();
    for note in &corpus {
        let ctx = NoteContext { title: title_of(note), tags: &[] };
        chunk_texts.extend(chunk_markdown(note, &ctx, &ChunkOptions::default()).into_iter().map(|c| c.text));
    }
    let chunked = started.elapsed();
    let refs: Vec<&str> = chunk_texts.iter().map(String::as_str).collect();
    let vectors = model.embed(&refs).unwrap();
    let total = started.elapsed();
    let tokens: usize = refs.iter().take(200).map(|t| model.token_ids(t).len()).sum::<usize>() / 200;
    println!(
        "1000 notes -> {} chunks (~{tokens} tokens each): chunking {chunked:?}, total {total:?} ({:.0} chunks/s)",
        vectors.len(),
        vectors.len() as f64 / (total - chunked).as_secs_f64()
    );
    assert!(vectors.len() > 3000);
    assert!(vectors.iter().all(|v| (vector::dot(v, v) - 1.0).abs() < 1e-3));
    // Generous: a debug build on a loaded machine still passes, a
    // transformer-speed regression (minutes) does not.
    assert!(total.as_secs() < 60, "embedding 1000 notes took {total:?}");
}

#[test]
fn long_input_is_truncated_and_odd_input_is_harmless() {
    let Some(model) = model() else { return };
    let limit = model.max_tokens();
    let long = "Le chat dort sur le canapé. The cat sleeps on the sofa. ".repeat(400);
    assert_eq!(model.token_ids(&long).len(), limit);
    let vectors = model.embed(&["", "   ", "\u{0}\u{1}", "🙂🙃", "日本語のテキスト", long.as_str()]).unwrap();
    assert!(vectors.iter().all(|v| v.len() == model.dimensions() && v.iter().all(|x| x.is_finite())));
    assert!(vectors[0].iter().all(|x| *x == 0.0));
    // The same sentence in two languages is closer than two unrelated ones.
    let v = model
        .embed(&[
            "Le chat dort sur le canapé.",
            "The cat sleeps on the sofa.",
            "Quarterly tax returns are due.",
        ])
        .unwrap();
    assert!(vector::dot(&v[0], &v[1]) > vector::dot(&v[0], &v[2]) + 0.2);
}

/// The tokenizer written for this crate must produce exactly the ids of the
/// reference library, on ordinary text and on the odd corners of Unicode.
#[test]
fn tokenization_matches_the_reference_library() {
    let Some(model) = model() else { return };
    let dir = PathBuf::from(std::env::var_os("MEMEX_TEST_MODEL_DIR").unwrap());
    let reference = tokenizers::Tokenizer::from_file(dir.join("tokenizer.json")).unwrap();
    let limit = model.max_tokens();
    let mut checked = 0usize;
    let mut check = |text: &str| {
        let mut expected = reference.encode_fast(text, false).unwrap().get_ids().to_vec();
        expected.truncate(limit);
        assert_eq!(model.token_ids(text), expected, "{text:?}");
        checked += 1;
    };

    let (notes, queries) = dataset();
    for (_, text) in &notes {
        check(text);
    }
    for (query, _, _) in &queries {
        check(query);
    }
    for text in [
        "",
        " ",
        "\n\t  \r\n",
        "Bonjour le monde, comment ça va ?",
        "Der schnelle braune Fuchs springt über den faulen Hund.",
        "El pingüino come pescado en la Antártida — ¿verdad?",
        "Быстрая коричневая лиса перепрыгивает через ленивую собаку.",
        "敏捷的棕色狐狸跳过了懒狗。知識は力なり。한국어 문장입니다.",
        "الثعلب البني السريع يقفز فوق الكلب الكسول",
        "तेज़ भूरी लोमड़ी आलसी कुत्ते के ऊपर कूदती है",
        "ไทยไม่มีช่องว่างระหว่างคำ",
        "e\u{301}te\u{301} versus été; ﬁnance ﬂow; ＡＢＣ１２３; ™ © ® № ½ ²",
        "zero\u{200b}width\u{200d}joiner and no\u{a0}break\u{202f}spaces\u{3000}here",
        "emoji 🙂🙃 👩‍👩‍👧‍👦 🏳️‍🌈 🇫🇷 text",
        "https://example.com/a/b?c=d&e=f#g user@example.org C:\\path\\file.txt",
        "fn main() { let x: Vec<u32> = vec![1, 2, 3]; println!(\"{x:?}\"); }",
        "# Title\n\n- [ ] task *bold* _italic_ `code` [[wiki link|label]] #tag\n\n| a | b |\n|---|---|",
        "1,234.56 € + 7 % = $9.99 ~ 10^3 <= 2**10; a_b-c/d\\e",
        "the [PAD] token and the [UNK] token, [PAD][UNK] [PADDING] [UNKNOWN",
        "nul\u{0}byte and control\u{7}chars\u{1f}",
        "ALL CAPS and MiXeD CaSe İstanbul ǅ ß ẞ Σίσυφος",
        "a",
        "▁already▁metaspace▁",
        "!!!???...,,,;;;:::",
        "supercalifragilisticexpialidocious pneumonoultramicroscopicsilicovolcanoconiosis",
        "\u{feff}byte order mark and \u{fffd} replacement",
    ] {
        check(text);
    }
    check(&"very long text without much variety ".repeat(300));
    check(&"é".repeat(5000));
    check(&"無".repeat(3000));

    // Thousands of strings stitched from the vocabulary itself: every script
    // and symbol the model knows goes through the normalizer and the search.
    let raw: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join("tokenizer.json")).unwrap()).unwrap();
    let vocab: Vec<&str> =
        raw["model"]["vocab"].as_array().unwrap().iter().filter_map(|entry| entry[0].as_str()).collect();
    assert!(vocab.len() > 100_000);
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let mut next = |bound: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % bound as u64) as usize
    };
    let separators = [" ", " ", " ", "", "", ", ", ". ", "\n", "-", "  ", "'", "\u{a0}"];
    for _ in 0..20_000 {
        let mut text = String::new();
        for _ in 0..1 + next(12) {
            text.push_str(&vocab[next(vocab.len())].replace('▁', " "));
            text.push_str(separators[next(separators.len())]);
        }
        check(&text);
    }
    println!("{checked} texts tokenized identically");
}
