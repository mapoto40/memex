//! Saves of the editor in the history, and the compaction of histories.

use super::*;
use memex_vault::CompactOptions;

const NOTE: &str = "Notes/draft.md";

/// What the editor does: save on top of the version it holds.
fn type_in(e: &Env, p: &Principal, path: &str, text: &str) -> FileMeta {
    let base = e.svc.stat(p, &e.brain.id, path).unwrap().hash;
    let outcome = e
        .svc
        .autosave(p, &e.brain.id, path, text.as_bytes().to_vec(), WriteMode::Merge { base: Some(base) })
        .unwrap();
    assert!(matches!(outcome, WriteOutcome::Written { .. }), "{outcome:?}");
    outcome.meta().clone()
}

fn create(e: &Env, p: &Principal, path: &str, text: &str) -> FileMeta {
    e.svc.write(p, &e.brain.id, path, text.as_bytes().to_vec(), WriteMode::Create).unwrap().meta().clone()
}

fn entries(e: &Env, path: &str) -> Vec<Change> {
    e.svc.store.path_history(&e.brain.id, path, 100).unwrap()
}

fn log(e: &Env) -> Vec<Change> {
    e.svc.store.changes_since(&e.brain.id, 0, 1000).unwrap()
}

fn commits(e: &Env) -> usize {
    e.svc.vault(&e.brain).unwrap().commit_count().unwrap()
}

fn version(e: &Env, path: &str, hash: &str) -> Option<String> {
    e.svc.read_by_hash(&e.admin, &e.brain.id, path, hash).ok().map(|b| String::from_utf8(b).unwrap())
}

#[test]
fn successive_saves_of_the_editor_make_one_entry() {
    let e = env();
    let created = create(&e, &e.admin, NOTE, "");
    let first = type_in(&e, &e.admin, NOTE, "one");
    let second = type_in(&e, &e.admin, NOTE, "one two");
    let third = type_in(&e, &e.admin, NOTE, "one two three");
    // Each save is a change with a sequence number of its own.
    assert!(created.seq < first.seq && first.seq < second.seq && second.seq < third.seq);

    let history = entries(&e, NOTE);
    assert_eq!(history.len(), 2, "the creation, and one entry for what was typed");
    assert_eq!(history[0].seq, third.seq);
    assert_eq!(history[0].hash.as_deref(), Some(third.hash.as_str()));
    assert_eq!(history[0].prev_hash.as_deref(), Some(created.hash.as_str()), "what the entry started from");
    assert_eq!(history[1].seq, created.seq);
    assert_eq!(commits(&e), 2, "and one commit");
    // Both entries read back.
    assert_eq!(e.svc.read_version(&e.admin, &e.brain.id, NOTE, third.seq).unwrap(), b"one two three");
    assert_eq!(e.svc.read_version(&e.admin, &e.brain.id, NOTE, created.seq).unwrap(), b"");
    assert_eq!(e.svc.read(&e.admin, &e.brain.id, NOTE).unwrap().bytes, b"one two three");

    // Nobody was given "one": it is gone. "one two" is the save the last
    // one replaced: its writer may still hold it, so it is kept.
    assert_eq!(version(&e, NOTE, &first.hash), None);
    assert_eq!(version(&e, NOTE, &second.hash).as_deref(), Some("one two"));
    let seqs: Vec<i64> = log(&e).iter().filter(|c| c.path == NOTE).map(|c| c.seq).collect();
    assert_eq!(seqs, [created.seq, second.seq, third.seq]);
}

#[test]
fn what_is_not_a_save_of_the_editor_is_an_entry_of_its_own() {
    let e = env();
    create(&e, &e.admin, NOTE, "");
    type_in(&e, &e.admin, NOTE, "a");
    assert_eq!(entries(&e, NOTE).len(), 2, "typing never folds into the creation");

    // Someone else types: their entry, then mine again.
    let other = user(&e.svc, "other", Role::Admin);
    type_in(&e, &other, NOTE, "a b");
    type_in(&e, &e.admin, NOTE, "a b c");
    assert_eq!(entries(&e, NOTE).len(), 4);

    // A plain write (the API, a restored version) between two saves.
    put(&e, &e.admin, NOTE, "restored");
    type_in(&e, &e.admin, NOTE, "restored, typed");
    assert_eq!(entries(&e, NOTE).len(), 6);
    type_in(&e, &e.admin, NOTE, "restored, typed more");
    assert_eq!(entries(&e, NOTE).len(), 6, "the same entry goes on");

    // An AI client is never the editor, whatever it says.
    let ai = Principal { via: Via::Mcp, client: Some("Claude".into()), ..e.admin.clone() };
    for text in ["ai 1", "ai 2"] {
        let base = e.svc.stat(&ai, &e.brain.id, NOTE).unwrap().hash;
        e.svc.autosave(&ai, &e.brain.id, NOTE, text.into(), WriteMode::IfMatch(base)).unwrap();
    }
    assert_eq!(entries(&e, NOTE).len(), 8);
    // Nor is a sync client.
    let sync = Principal { via: Via::Sync, ..e.admin.clone() };
    for text in ["sync 1", "sync 2"] {
        let base = e.svc.stat(&sync, &e.brain.id, NOTE).unwrap().hash;
        e.svc.autosave(&sync, &e.brain.id, NOTE, text.into(), WriteMode::Merge { base: Some(base) }).unwrap();
    }
    assert_eq!(entries(&e, NOTE).len(), 10);

    // A move, then typing at the new place; a deletion; a creation again.
    type_in(&e, &e.admin, NOTE, "before the move");
    e.svc.rename(&e.admin, &e.brain.id, NOTE, "Notes/moved.md").unwrap();
    type_in(&e, &e.admin, "Notes/moved.md", "after the move");
    type_in(&e, &e.admin, "Notes/moved.md", "after the move, more");
    assert_eq!(entries(&e, "Notes/moved.md").len(), 2, "the move, and what was typed since");
    e.svc.delete(&e.admin, &e.brain.id, "Notes/moved.md", None).unwrap();
    create(&e, &e.admin, "Notes/moved.md", "again");
    type_in(&e, &e.admin, "Notes/moved.md", "again, typed");
    assert_eq!(entries(&e, "Notes/moved.md").len(), 5);

    // Saving a note that is not there creates it: an entry of its own.
    e.svc.autosave(&e.admin, &e.brain.id, "new.md", "x".into(), WriteMode::Merge { base: None }).unwrap();
    type_in(&e, &e.admin, "new.md", "x y");
    assert_eq!(entries(&e, "new.md").len(), 2);
}

#[test]
fn an_entry_closes_when_its_window_is_over() {
    let e = env();
    create(&e, &e.admin, NOTE, "");
    type_in(&e, &e.admin, NOTE, "a");
    type_in(&e, &e.admin, NOTE, "a b");
    assert_eq!(entries(&e, NOTE).len(), 2);
    // The window is counted from the first save of the entry.
    let started =
        e.svc.store.open_autosave_entry(&e.brain.id, NOTE, &e.admin.user_id, "web").unwrap().unwrap();
    assert!(memex_core::now() - started.started <= 1);
    e.svc.set_autosave_window(0);
    type_in(&e, &e.admin, NOTE, "a b c");
    type_in(&e, &e.admin, NOTE, "a b c d");
    assert_eq!(entries(&e, NOTE).len(), 4, "window over: each save opens an entry");
    e.svc.set_autosave_window(crate::AUTOSAVE_WINDOW_SECS);
    type_in(&e, &e.admin, NOTE, "a b c d e");
    assert_eq!(entries(&e, NOTE).len(), 4);
}

/// The promise made to whoever follows a brain: a version they were given
/// can be read again, and is the base their own edit is merged on.
#[test]
fn a_version_someone_was_given_stays() {
    let e = env();
    create(&e, &e.admin, NOTE, "intro\n\nbody\n");
    let seen = type_in(&e, &e.admin, NOTE, "intro\n\nbody, typed\n");
    // A reader opens the note while its author is typing.
    let reader = user(&e.svc, "reader", Role::Admin);
    let held = e.svc.read(&reader, &e.brain.id, NOTE).unwrap();
    assert_eq!(held.meta.hash, seen.hash);
    for i in 0..5 {
        type_in(&e, &e.admin, NOTE, &format!("intro\n\nbody, typed {i} times more\n"));
    }
    assert_eq!(entries(&e, NOTE).len(), 2);
    assert_eq!(version(&e, NOTE, &seen.hash).as_deref(), Some("intro\n\nbody, typed\n"));
    assert_eq!(e.svc.read_version(&reader, &e.brain.id, NOTE, seen.seq).unwrap(), held.bytes);
    // The reader edits another part of what they hold: a clean merge.
    let merged = e
        .svc
        .write(
            &reader,
            &e.brain.id,
            NOTE,
            "intro, reviewed\n\nbody, typed\n".into(),
            WriteMode::Merge { base: Some(held.meta.hash) },
        )
        .unwrap();
    match merged {
        WriteOutcome::Merged { content, .. } => {
            assert_eq!(String::from_utf8(content).unwrap(), "intro, reviewed\n\nbody, typed 4 times more\n")
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(entries(&e, NOTE).len(), 3, "a merge is an entry");
}

/// A sync client that pulls between saves hears of every one of them, and
/// what it heard of stays.
#[test]
fn whoever_follows_the_log_misses_nothing() {
    let e = env();
    create(&e, &e.admin, NOTE, "");
    let follower = user(&e.svc, "follower", Role::Admin);
    let (_, mut cursor) = e.svc.changes_since(&follower, &e.brain.id, 0, 100).unwrap();
    let mut heard = Vec::new();
    for i in 0..6 {
        let saved = type_in(&e, &e.admin, NOTE, &format!("typed {i}"));
        // Pulls after every other save.
        if i % 2 == 1 {
            let (changes, next) = e.svc.changes_since(&follower, &e.brain.id, cursor, 100).unwrap();
            assert!(changes.iter().all(|c| c.seq > cursor));
            assert_eq!(changes.last().unwrap().seq, saved.seq);
            assert_eq!(changes.last().unwrap().hash.as_deref(), Some(saved.hash.as_str()));
            assert_eq!(next, saved.seq);
            heard.extend(changes);
            cursor = next;
        }
    }
    assert_eq!(entries(&e, NOTE).len(), 2);
    // Every version it was told about is still served.
    for change in &heard {
        let hash = change.hash.as_deref().unwrap();
        assert!(version(&e, NOTE, hash).is_some(), "seq {}", change.seq);
    }
    // And a follower that starts from nothing gets a log without holes it
    // could trip on: increasing numbers, ending at the current version.
    let (all, end) = e.svc.changes_since(&follower, &e.brain.id, 0, 100).unwrap();
    assert!(all.windows(2).all(|w| w[0].seq < w[1].seq));
    assert_eq!(end, e.svc.store.get_brain(&e.brain.id).unwrap().unwrap().seq);
    assert_eq!(all.last().unwrap().hash, heard.last().unwrap().hash);
}

#[test]
fn saves_to_several_notes_at_once_still_make_one_entry_each() {
    let e = env();
    let other = user(&e.svc, "other", Role::Admin);
    create(&e, &e.admin, "a.md", "");
    create(&e, &other, "b.md", "");
    for i in 0..4 {
        type_in(&e, &e.admin, "a.md", &format!("a {i}"));
        type_in(&e, &other, "b.md", &format!("b {i}"));
    }
    assert_eq!(entries(&e, "a.md").len(), 2);
    assert_eq!(entries(&e, "b.md").len(), 2);
    assert_eq!(e.svc.read(&e.admin, &e.brain.id, "a.md").unwrap().bytes, b"a 3");
    assert_eq!(e.svc.read(&e.admin, &e.brain.id, "b.md").unwrap().bytes, b"b 3");
}

fn loose_objects(e: &Env) -> usize {
    let objects = e.svc.history_dir(&e.brain).join("objects");
    std::fs::read_dir(objects)
        .unwrap()
        .flatten()
        .filter(|d| d.file_name().len() == 2)
        .map(|d| std::fs::read_dir(d.path()).unwrap().count())
        .sum()
}

#[test]
fn compaction_keeps_every_version_the_log_knows() {
    let e = env();
    create(&e, &e.admin, NOTE, "");
    let reader = user(&e.svc, "reader", Role::Admin);
    let mut kept = Vec::new();
    for i in 0..30 {
        let saved = type_in(&e, &e.admin, NOTE, &format!("typed {i}"));
        if i % 10 == 0 {
            e.svc.read(&reader, &e.brain.id, NOTE).unwrap();
            kept.push((saved, format!("typed {i}")));
        }
    }
    put(&e, &e.admin, "other.md", "o");
    e.svc.rename(&e.admin, &e.brain.id, "other.md", "moved.md").unwrap();
    let before = loose_objects(&e);
    assert!(before > 60, "{before}");

    let every_time = CompactOptions { min_loose: 1, max_packs: 3 };
    let done = e.svc.compact_histories_with(&every_time).unwrap();
    assert_eq!(done.histories, 1);
    assert_eq!(done.loose_removed, before);
    assert!(done.packed < before / 2, "replaced commits are not kept: {done:?}");
    assert_eq!(loose_objects(&e), 0);

    let check = |e: &Env| {
        for (saved, text) in &kept {
            assert_eq!(version(e, NOTE, &saved.hash).as_deref(), Some(text.as_str()));
        }
        for change in log(e) {
            if let Some(hash) = &change.hash {
                assert!(version(e, &change.path, hash).is_some(), "seq {} of {}", change.seq, change.path);
            }
        }
        for entry in entries(e, NOTE) {
            assert!(e.svc.read_version(&e.admin, &e.brain.id, NOTE, entry.seq).is_ok());
        }
    };
    check(&e);
    // Writing goes on, through several rounds and a rewrite of the packs.
    for round in 0..5 {
        for i in 0..4 {
            type_in(&e, &e.admin, NOTE, &format!("round {round}, {i}"));
        }
        put(&e, &e.admin, "moved.md", &format!("round {round}"));
        e.svc.compact_histories_with(&every_time).unwrap();
        check(&e);
    }
    assert_eq!(loose_objects(&e), 0);
    // Nothing to do while a backup holds the histories.
    type_in(&e, &e.admin, NOTE, "during a backup");
    let backup = crate::HistoriesLock::shared(e.svc.data_dir()).unwrap();
    assert_eq!(e.svc.compact_histories_with(&every_time).unwrap(), crate::Compaction::default());
    drop(backup);
    assert_eq!(e.svc.compact_histories_with(&every_time).unwrap().histories, 1);
    check(&e);
}
