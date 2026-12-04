use super::*;
use memex_core::{Level, Restriction, Role, User, Via};

struct Env {
    _dir: tempfile::TempDir,
    svc: Service,
    admin: Principal,
    brain: Brain,
}

fn user(svc: &Service, name: &str, role: Role) -> Principal {
    let u = User {
        id: memex_core::new_id(),
        email: format!("{name}@example.test"),
        name: name.to_string(),
        role,
        locale: "en".into(),
        disabled: false,
        created_at: memex_core::now(),
    };
    svc.store.create_user(&u, "x").unwrap();
    Principal {
        user_id: u.id,
        user_name: u.name,
        role,
        via: Via::Web,
        client: None,
        restrictions: None,
        authorization: None,
        can_write: true,
    }
}

/// A scratch directory. These tests write and flush thousands of small
/// files; a memory-backed file system, where there is one, turns minutes
/// into seconds without changing what is tested.
pub(crate) fn scratch() -> tempfile::TempDir {
    let shm = std::path::Path::new("/dev/shm");
    if shm.is_dir() {
        tempfile::tempdir_in(shm).unwrap()
    } else {
        tempfile::tempdir().unwrap()
    }
}

fn env() -> Env {
    let dir = scratch();
    let svc = Service::open(dir.path()).unwrap();
    let admin = user(&svc, "admin", Role::Admin);
    let brain = svc.create_brain(&admin, "Mon agence").unwrap();
    Env { _dir: dir, svc, admin, brain }
}

fn put(e: &Env, p: &Principal, path: &str, text: &str) -> WriteOutcome {
    e.svc.write(p, &e.brain.id, path, text.as_bytes().to_vec(), WriteMode::Overwrite).unwrap()
}

fn paths(e: &Env, p: &Principal) -> Vec<String> {
    e.svc.tree(p, &e.brain.id).unwrap().into_iter().map(|t| t.path).collect()
}

fn delegate(p: &Principal, brain: &Brain, path: &str, level: Level) -> Principal {
    Principal {
        via: Via::Mcp,
        client: Some("Claude".into()),
        restrictions: Some(vec![Restriction { brain_id: brain.id.clone(), path: path.into(), level }]),
        authorization: None,
        ..p.clone()
    }
}

/// An OAuth client creates brains only when its consent says so, within
/// the user's own right to do it, and gets access to what it created.
#[test]
fn a_client_creates_brains_only_when_its_consent_allows_it() {
    use memex_store::oauth::OAuthAuthorization;
    let e = env();
    let consent = |user: &Principal, create_brains: bool| {
        let a = OAuthAuthorization {
            id: memex_core::new_id(),
            user_id: user.user_id.clone(),
            client_id: "c".into(),
            client_name: "Claude".into(),
            scope: "brain:read brain:write".into(),
            created_at: memex_core::now(),
            last_used: 0,
            revoked: false,
            create_brains,
            restrictions: Vec::new(),
        };
        e.svc.store.create_oauth_authorization(&a).unwrap();
        a.id
    };
    let client = |user: &Principal, id: &str| {
        let a = e.svc.store.get_oauth_authorization(id).unwrap().unwrap();
        Principal {
            via: Via::Mcp,
            client: Some(a.client_name),
            restrictions: Some(a.restrictions),
            authorization: Some(a.id),
            ..user.clone()
        }
    };

    // Not ticked on the consent screen: refused, even for an administrator.
    let plain = consent(&e.admin, false);
    assert!(e.svc.create_brain(&client(&e.admin, &plain), "Nope").is_err());
    // A delegated access with no consent behind it: refused.
    assert!(e.svc.create_brain(&delegate(&e.admin, &e.brain, "", Level::Editor), "Nope").is_err());

    let allowed = consent(&e.admin, true);
    // Read-only access never creates anything.
    let read_only = Principal { can_write: false, ..client(&e.admin, &allowed) };
    assert!(e.svc.create_brain(&read_only, "Nope").is_err());
    // Someone else's consent is of no use.
    let member = user(&e.svc, "member", Role::Member);
    assert!(e.svc.create_brain(&client(&member, &allowed), "Nope").is_err());

    let ai = client(&e.admin, &allowed);
    assert!(e.svc.list_brains(&ai).unwrap().is_empty());
    let brain = e.svc.create_brain(&ai, "Research").unwrap();
    // The next request sees the new brain, and only that one.
    let ai = client(&e.admin, &allowed);
    let seen = e.svc.list_brains(&ai).unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].brain.id, brain.id);
    assert_eq!(seen[0].level, Level::Editor);
    e.svc.write(&ai, &brain.id, "note.md", b"# Hello".to_vec(), WriteMode::Overwrite).unwrap();
    // The person owns it.
    assert_eq!(e.svc.open_brain(&e.admin, &brain.id).unwrap().1.level(""), Level::Owner);

    // The consent does not lift the instance rule for members…
    let members = consent(&member, true);
    assert!(e.svc.create_brain(&client(&member, &members), "Nope").is_err());
    e.svc.store.set_setting("allow_member_brains", "true").unwrap();
    e.svc.create_brain(&client(&member, &members), "Mine").unwrap();
    // …and dies with it.
    e.svc.store.revoke_oauth_authorization(&members).unwrap();
    assert!(e.svc.create_brain(&client(&member, &members), "Nope").is_err());
}

#[test]
fn brain_creation_rules() {
    let e = env();
    assert_eq!(e.brain.slug, "mon-agence");
    assert_eq!(e.svc.create_brain(&e.admin, "Mon agence").unwrap().slug, "mon-agence-2");
    let member = user(&e.svc, "member", Role::Member);
    let guest = user(&e.svc, "guest", Role::Guest);
    assert_eq!(e.svc.create_brain(&member, "X").unwrap_err().code, "error-brain-creation-disabled");
    e.svc.store.set_setting("allow_member_brains", "true").unwrap();
    let b = e.svc.create_brain(&member, "X").unwrap();
    assert!(e.svc.create_brain(&guest, "Y").is_err());
    // The creator owns it; other members do not see it at all.
    assert_eq!(e.svc.list_brains(&member).unwrap().len(), 1);
    assert!(e.svc.list_brains(&guest).unwrap().is_empty());
    assert_eq!(e.svc.open_brain(&guest, &b.id).unwrap_err().kind, memex_core::ErrorKind::NotFound);
    // A delegated client can never create or delete brains.
    let ai = delegate(&e.admin, &e.brain, "", Level::Editor);
    assert!(e.svc.create_brain(&ai, "Z").is_err());
    assert!(e.svc.delete_brain(&ai, &e.brain.id).is_err());
}

#[test]
fn write_read_history() {
    let e = env();
    assert!(matches!(put(&e, &e.admin, "Clients/brief.md", "v1"), WriteOutcome::Written { .. }));
    assert!(matches!(put(&e, &e.admin, "Clients/brief.md", "v1"), WriteOutcome::Unchanged { .. }));
    put(&e, &e.admin, "Clients/brief.md", "v2");
    let f = e.svc.read(&e.admin, &e.brain.id, "Clients/brief.md").unwrap();
    assert_eq!(f.bytes, b"v2");
    let h = e.svc.history(&e.admin, &e.brain.id, "Clients/brief.md", 10).unwrap();
    assert_eq!(h.len(), 2);
    assert_eq!(e.svc.read_version(&e.admin, &e.brain.id, "Clients/brief.md", h[1].seq).unwrap(), b"v1");
    assert_eq!(
        e.svc.read_by_hash(&e.admin, &e.brain.id, "Clients/brief.md", h[1].hash.as_ref().unwrap()).unwrap(),
        b"v1"
    );
    assert_eq!(paths(&e, &e.admin), vec!["Clients", "Clients/brief.md"]);
    // Create and IfMatch modes.
    let w = |mode| e.svc.write(&e.admin, &e.brain.id, "Clients/brief.md", b"v3".to_vec(), mode);
    assert_eq!(w(WriteMode::Create).unwrap_err().code, "error-exists");
    assert_eq!(w(WriteMode::IfMatch("stale".into())).unwrap_err().code, "error-conflict");
    assert!(w(WriteMode::IfMatch(f.meta.hash)).is_ok());
    // Traversal is rejected before anything else.
    assert!(e.svc.read(&e.admin, &e.brain.id, "../memex.db").is_err());
    assert!(e.svc.write(&e.admin, &e.brain.id, ".git/config", vec![], WriteMode::Overwrite).is_err());
}

#[test]
fn rights_are_enforced_per_folder() {
    let e = env();
    put(&e, &e.admin, "Clients/Martin/brief.md", "brief");
    put(&e, &e.admin, "Clients/Leroux/note.md", "note");
    put(&e, &e.admin, "Finance/budget.md", "secret budget");
    let guest = user(&e.svc, "guest", Role::Guest);
    e.svc.set_grant(&e.admin, &e.brain.id, "Clients/Martin", &guest.user_id, Level::Read).unwrap();

    assert_eq!(paths(&e, &guest), vec!["Clients", "Clients/Martin", "Clients/Martin/brief.md"]);
    assert!(e.svc.read(&guest, &e.brain.id, "Clients/Martin/brief.md").is_ok());
    // Unreadable files look missing, not forbidden.
    let err = e.svc.read(&guest, &e.brain.id, "Finance/budget.md").unwrap_err();
    assert_eq!(err.kind, memex_core::ErrorKind::NotFound);
    let err = e.svc.write(&guest, &e.brain.id, "Finance/x.md", vec![], WriteMode::Overwrite).unwrap_err();
    assert_eq!(err.kind, memex_core::ErrorKind::NotFound);
    // Readable but not writable is an explicit refusal.
    let err = e
        .svc
        .write(&guest, &e.brain.id, "Clients/Martin/brief.md", vec![1], WriteMode::Overwrite)
        .unwrap_err();
    assert_eq!(err.kind, memex_core::ErrorKind::Forbidden);
    assert!(e.svc.delete(&guest, &e.brain.id, "Clients/Martin/brief.md", None).is_err());
    assert!(e.svc.history(&guest, &e.brain.id, "Finance/budget.md", 5).is_err());
    assert!(e.svc.set_grant(&guest, &e.brain.id, "Clients/Martin", &guest.user_id, Level::Owner).is_err());
    assert!(e.svc.list_grants(&guest, &e.brain.id).unwrap().is_empty());

    // Editor on a folder, with a hole punched below it.
    e.svc.set_grant(&e.admin, &e.brain.id, "Clients", &guest.user_id, Level::Editor).unwrap();
    e.svc.set_grant(&e.admin, &e.brain.id, "Clients/Leroux", &guest.user_id, Level::None).unwrap();
    assert!(e.svc.write(&guest, &e.brain.id, "Clients/new.md", b"x".to_vec(), WriteMode::Create).is_ok());
    assert!(e.svc.read(&guest, &e.brain.id, "Clients/Leroux/note.md").is_err());
    // The deeper grant (read on Martin) still wins over the editor above it.
    assert!(e
        .svc
        .write(&guest, &e.brain.id, "Clients/Martin/brief.md", vec![1], WriteMode::Overwrite)
        .is_err());
    // Cannot delete or move a folder containing files it may not write.
    assert!(e.svc.delete(&guest, &e.brain.id, "Clients", None).is_err());
    assert!(e.svc.rename(&guest, &e.brain.id, "Clients", "Archive").is_err());
    assert!(e.svc.read(&e.admin, &e.brain.id, "Clients/Leroux/note.md").is_ok());

    // Changes and search are filtered too.
    let seen: Vec<_> =
        e.svc.recent_changes(&guest, &e.brain.id, 50).unwrap().into_iter().map(|c| c.path).collect();
    assert!(seen.iter().all(|p| !p.starts_with("Finance") && !p.starts_with("Clients/Leroux")), "{seen:?}");
    let (changes, cursor) = e.svc.changes_since(&guest, &e.brain.id, 0, 100).unwrap();
    assert!(changes.iter().all(|c| !c.path.starts_with("Finance")));
    assert_eq!(cursor, e.svc.store.get_brain(&e.brain.id).unwrap().unwrap().seq);
    assert!(e.svc.search(&guest, &e.brain.id, "budget", 10).unwrap().is_empty());
    assert_eq!(e.svc.search(&e.admin, &e.brain.id, "budget", 10).unwrap().len(), 1);
}

#[test]
fn delegated_client_is_capped() {
    let e = env();
    put(&e, &e.admin, "Clients/a.md", "a");
    put(&e, &e.admin, "Process/p.md", "p");
    put(&e, &e.admin, "Finance/f.md", "f");
    let mut ai = delegate(&e.admin, &e.brain, "Clients", Level::Editor);
    ai.restrictions.as_mut().unwrap().push(Restriction {
        brain_id: e.brain.id.clone(),
        path: "Process".into(),
        level: Level::Read,
    });
    assert_eq!(paths(&e, &ai), vec!["Clients", "Clients/a.md", "Process", "Process/p.md"]);
    assert!(e.svc.write(&ai, &e.brain.id, "Clients/a.md", b"edited".to_vec(), WriteMode::Overwrite).is_ok());
    assert!(e.svc.write(&ai, &e.brain.id, "Process/p.md", b"x".to_vec(), WriteMode::Overwrite).is_err());
    assert!(e.svc.read(&ai, &e.brain.id, "Finance/f.md").is_err());
    assert!(e.svc.list_grants(&ai, &e.brain.id).is_err());
    // The change is attributed to the user and the client.
    let c = &e.svc.history(&e.admin, &e.brain.id, "Clients/a.md", 1).unwrap()[0];
    assert_eq!(
        (c.via.as_str(), c.client.as_deref(), c.author_name.as_str()),
        ("mcp", Some("Claude"), "admin")
    );
    // Read-only scope.
    ai.can_write = false;
    assert!(e.svc.write(&ai, &e.brain.id, "Clients/a.md", b"again".to_vec(), WriteMode::Overwrite).is_err());
    // A cap on another brain gives nothing here.
    let other = Brain { id: "other".into(), ..e.brain.clone() };
    let stranger = delegate(&e.admin, &other, "", Level::Editor);
    assert!(e.svc.open_brain(&stranger, &e.brain.id).is_err());
}

#[test]
fn concurrent_edits_merge_or_conflict() {
    let e = env();
    let base = "# Brief\n\none\n\ntwo\n\nthree\n";
    let h0 = put(&e, &e.admin, "n.md", base).meta().hash.clone();
    // Someone else edits the end.
    put(&e, &e.admin, "n.md", "# Brief\n\none\n\ntwo\n\nthree (server)\n");
    // We edited the beginning, starting from h0.
    let ours = "# Brief\n\none (mine)\n\ntwo\n\nthree\n";
    let out = e
        .svc
        .write(
            &e.admin,
            &e.brain.id,
            "n.md",
            ours.as_bytes().to_vec(),
            WriteMode::Merge { base: Some(h0.clone()) },
        )
        .unwrap();
    let WriteOutcome::Merged { content, meta } = out else { panic!("expected a merge, got {out:?}") };
    assert_eq!(String::from_utf8(content).unwrap(), "# Brief\n\none (mine)\n\ntwo\n\nthree (server)\n");
    assert_eq!(e.svc.read(&e.admin, &e.brain.id, "n.md").unwrap().meta.hash, meta.hash);

    // Overlapping edit from the same stale base: both versions are kept.
    let out = e
        .svc
        .write(
            &e.admin,
            &e.brain.id,
            "n.md",
            b"# Brief\n\nONE\n\ntwo\n\nthree\n".to_vec(),
            WriteMode::Merge { base: Some(h0) },
        )
        .unwrap();
    let WriteOutcome::Conflict { conflict_path, meta: kept, .. } = out else { panic!("expected a conflict") };
    assert!(
        conflict_path.starts_with("n (conflict admin ") && conflict_path.ends_with(").md"),
        "{conflict_path}"
    );
    assert_eq!(kept.hash, meta.hash, "server version must be untouched");
    assert_eq!(
        e.svc.read(&e.admin, &e.brain.id, &conflict_path).unwrap().bytes,
        b"# Brief\n\nONE\n\ntwo\n\nthree\n"
    );

    // Up-to-date base is a plain write; binary files never merge.
    let cur = e.svc.stat(&e.admin, &e.brain.id, "n.md").unwrap().hash;
    let out = e
        .svc
        .write(&e.admin, &e.brain.id, "n.md", b"new".to_vec(), WriteMode::Merge { base: Some(cur) })
        .unwrap();
    assert!(matches!(out, WriteOutcome::Written { .. }));
    put(&e, &e.admin, "img.png", "v1");
    let out = e
        .svc
        .write(&e.admin, &e.brain.id, "img.png", b"v2".to_vec(), WriteMode::Merge { base: None })
        .unwrap();
    assert!(matches!(out, WriteOutcome::Conflict { .. }));
}

#[test]
fn move_folder_carries_files_grants_and_empty_dirs() {
    let e = env();
    put(&e, &e.admin, "Clients/Martin/brief.md", "brief");
    put(&e, &e.admin, "Clients/root.md", "root");
    e.svc.mkdir(&e.admin, &e.brain.id, "Clients/Empty").unwrap();
    let guest = user(&e.svc, "guest", Role::Guest);
    e.svc.set_grant(&e.admin, &e.brain.id, "Clients/Martin", &guest.user_id, Level::Read).unwrap();

    assert!(e.svc.rename(&e.admin, &e.brain.id, "Clients", "Clients/Sub").is_err());
    e.svc.rename(&e.admin, &e.brain.id, "Clients", "Archive/Clients").unwrap();
    assert_eq!(
        paths(&e, &e.admin),
        vec![
            "Archive",
            "Archive/Clients",
            "Archive/Clients/Empty",
            "Archive/Clients/Martin",
            "Archive/Clients/Martin/brief.md",
            "Archive/Clients/root.md"
        ]
    );
    assert!(e.svc.read(&guest, &e.brain.id, "Archive/Clients/Martin/brief.md").is_ok());
    assert!(e.svc.read(&guest, &e.brain.id, "Archive/Clients/root.md").is_err());
    // History follows the new path from now on; the move is one commit.
    assert_eq!(e.svc.vault(&e.brain).unwrap().commit_count().unwrap(), 3);

    // File rename, then refusing to overwrite.
    e.svc.rename(&e.admin, &e.brain.id, "Archive/Clients/root.md", "top.md").unwrap();
    put(&e, &e.admin, "other.md", "o");
    assert_eq!(e.svc.rename(&e.admin, &e.brain.id, "top.md", "other.md").unwrap_err().code, "error-exists");

    // Deleting a folder removes its grants.
    assert_eq!(e.svc.delete(&e.admin, &e.brain.id, "Archive", None).unwrap(), 1);
    assert!(e.svc.store.user_grants(&e.brain.id, &guest.user_id).unwrap().is_empty());
    assert_eq!(paths(&e, &e.admin), vec!["other.md", "top.md"]);
    assert_eq!(
        e.svc.delete(&e.admin, &e.brain.id, "top.md", Some("stale")).unwrap_err().code,
        "error-conflict"
    );
}

#[test]
fn graph_and_backlinks_do_not_leak() {
    let e = env();
    put(&e, &e.admin, "Clients/brief.md", "See [[contrat]] and [[budget]] and [[missing]].");
    put(&e, &e.admin, "Clients/contrat.md", "Back to [[brief]].");
    put(&e, &e.admin, "Finance/budget.md", "Mentions [[brief]].");
    let g = e.svc.graph(&e.admin, &e.brain.id).unwrap();
    assert_eq!(g.nodes.len(), 3);
    assert_eq!(g.edges.len(), 4);
    let l = e.svc.links(&e.admin, &e.brain.id, "Clients/brief.md").unwrap();
    assert_eq!(l.outgoing, vec!["Clients/contrat.md", "Finance/budget.md"]);
    assert_eq!(l.incoming, vec!["Clients/contrat.md", "Finance/budget.md"]);
    assert_eq!(l.unresolved, vec!["missing"]);

    let guest = user(&e.svc, "guest", Role::Guest);
    e.svc.set_grant(&e.admin, &e.brain.id, "Clients", &guest.user_id, Level::Read).unwrap();
    let g = e.svc.graph(&guest, &e.brain.id).unwrap();
    assert_eq!(g.nodes.len(), 2);
    assert!(g.edges.iter().all(|x| !x.source.contains("Finance") && !x.target.contains("Finance")));
    let l = e.svc.links(&guest, &e.brain.id, "Clients/brief.md").unwrap();
    assert_eq!(l.outgoing, vec!["Clients/contrat.md"]);
    assert_eq!(l.incoming, vec!["Clients/contrat.md"]);
    // A hidden note is indistinguishable from a missing one.
    assert_eq!(l.unresolved, vec!["budget", "missing"]);
    assert!(e.svc.links(&guest, &e.brain.id, "Finance/budget.md").is_err());
}

#[test]
fn events_are_emitted() {
    let e = env();
    let mut rx = e.svc.subscribe();
    put(&e, &e.admin, "a.md", "a");
    match rx.try_recv().unwrap() {
        Event::Changed { brain_id, change } => {
            assert_eq!(brain_id, e.brain.id);
            assert_eq!((change.path.as_str(), change.seq), ("a.md", 1));
        }
        other => panic!("unexpected {other:?}"),
    }
    let guest = user(&e.svc, "guest", Role::Guest);
    e.svc.set_grant(&e.admin, &e.brain.id, "", &guest.user_id, Level::Read).unwrap();
    assert!(
        matches!(rx.try_recv().unwrap(), Event::ScopeChanged { user_id: Some(u), .. } if u == guest.user_id)
    );
}

#[test]
fn reconcile_picks_up_external_edits() {
    let e = env();
    put(&e, &e.admin, "kept.md", "kept");
    put(&e, &e.admin, "edited.md", "old");
    put(&e, &e.admin, "gone.md", "bye");
    let root = e.svc.brain_dir(&e.brain);
    std::fs::write(root.join("edited.md"), "new searchable-term").unwrap();
    std::fs::write(root.join("added.md"), "added").unwrap();
    std::fs::remove_file(root.join("gone.md")).unwrap();
    let r = e.svc.reconcile(&e.brain.id).unwrap();
    assert_eq!((r.added, r.modified, r.removed), (1, 1, 1));
    assert_eq!(paths(&e, &e.admin), vec!["added.md", "edited.md", "kept.md"]);
    let h = e.svc.history(&e.admin, &e.brain.id, "edited.md", 1).unwrap();
    assert_eq!(h[0].via, "external");
    assert_eq!(e.svc.search(&e.admin, &e.brain.id, "searchable-term", 5).unwrap().len(), 1);
    // Nothing left to do the second time.
    assert_eq!(e.svc.reconcile(&e.brain.id).unwrap(), ReconcileReport::default());
    // A wiped index is rebuilt.
    e.svc.index(&e.brain).unwrap().clear().unwrap();
    assert_eq!(e.svc.reconcile(&e.brain.id).unwrap().indexed, 3);
}

#[test]
fn delete_brain_moves_data_to_trash() {
    let e = env();
    put(&e, &e.admin, "a.md", "a");
    let member = user(&e.svc, "member", Role::Member);
    e.svc.set_grant(&e.admin, &e.brain.id, "", &member.user_id, Level::Editor).unwrap();
    assert!(e.svc.delete_brain(&member, &e.brain.id).is_err());
    assert!(e.svc.rename_brain(&member, &e.brain.id, "X").is_err());
    e.svc.delete_brain(&e.admin, &e.brain.id).unwrap();
    assert!(e.svc.list_brains(&e.admin).unwrap().is_empty());
    assert!(!e.svc.brain_dir(&e.brain).exists());
    let trashed: Vec<_> = std::fs::read_dir(e.svc.data_dir().join("trash")).unwrap().collect();
    assert_eq!(trashed.len(), 1);
    assert!(trashed[0].as_ref().unwrap().path().join("files/a.md").exists());
}

#[test]
fn look_alike_folder_names_cannot_remove_denies() {
    let e = env();
    put(&e, &e.admin, "Clients/Secret/plan.md", "plan");
    put(&e, &e.admin, "Clients/open.md", "open");
    let u = user(&e.svc, "editor", Role::Member);
    e.svc.set_grant(&e.admin, &e.brain.id, "", &u.user_id, Level::Editor).unwrap();
    e.svc.set_grant(&e.admin, &e.brain.id, "Clients/Secret", &u.user_id, Level::None).unwrap();
    assert!(e.svc.read(&u, &e.brain.id, "Clients/Secret/plan.md").is_err());
    // Moving or deleting a folder whose name differs only by case.
    e.svc.mkdir(&u, &e.brain.id, "tmp").unwrap();
    e.svc.rename(&u, &e.brain.id, "tmp", "clients").unwrap();
    assert!(e.svc.read(&u, &e.brain.id, "Clients/Secret/plan.md").is_err());
    assert_eq!(e.svc.delete(&u, &e.brain.id, "clients", None).unwrap(), 0);
    assert!(e.svc.read(&u, &e.brain.id, "Clients/Secret/plan.md").is_err());
    assert!(e.svc.read(&e.admin, &e.brain.id, "Clients/open.md").is_ok(), "no collateral deletion");
    // A folder with a narrower right below it cannot be moved or deleted,
    // whether or not the hidden part holds files.
    assert!(e.svc.rename(&u, &e.brain.id, "Clients", "Mine").is_err());
    e.svc.delete(&e.admin, &e.brain.id, "Clients/Secret/plan.md", None).unwrap();
    assert!(e.svc.delete(&u, &e.brain.id, "Clients", None).is_err());
}

#[test]
fn history_of_a_moved_or_deleted_path_stays_hidden() {
    let e = env();
    put(&e, &e.admin, "HR/Salaries/pay.md", "SALARY v1");
    put(&e, &e.admin, "HR/Old/gone.md", "OLD");
    let g = user(&e.svc, "reader", Role::Member);
    e.svc.set_grant(&e.admin, &e.brain.id, "", &g.user_id, Level::Read).unwrap();
    e.svc.set_grant(&e.admin, &e.brain.id, "HR/Salaries", &g.user_id, Level::None).unwrap();
    e.svc.set_grant(&e.admin, &e.brain.id, "HR/Old", &g.user_id, Level::None).unwrap();
    let hash = e.svc.stat(&e.admin, &e.brain.id, "HR/Salaries/pay.md").unwrap().hash;

    e.svc.rename(&e.admin, &e.brain.id, "HR/Salaries", "Private/Salaries").unwrap();
    e.svc.delete(&e.admin, &e.brain.id, "HR/Old", None).unwrap();

    for path in ["HR/Salaries/pay.md", "Private/Salaries/pay.md", "HR/Old/gone.md"] {
        assert!(e.svc.history(&g, &e.brain.id, path, 10).is_err(), "{path}");
        assert!(e.svc.read_version(&g, &e.brain.id, path, 1).is_err(), "{path}");
        assert!(e.svc.read_by_hash(&g, &e.brain.id, path, &hash).is_err(), "{path}");
    }
    let seen: Vec<_> =
        e.svc.recent_changes(&g, &e.brain.id, 50).unwrap().into_iter().map(|c| c.path).collect();
    assert!(seen.is_empty(), "{seen:?}");

    // Even without any deny, the past of a vacated path is for owners only.
    put(&e, &e.admin, "Pub/a.md", "public v1");
    e.svc.rename(&e.admin, &e.brain.id, "Pub/a.md", "Finance/a.md").unwrap();
    e.svc.set_grant(&e.admin, &e.brain.id, "Finance", &g.user_id, Level::None).unwrap();
    assert!(e.svc.history(&g, &e.brain.id, "Pub/a.md", 10).is_err());
    assert_eq!(e.svc.history(&e.admin, &e.brain.id, "Pub/a.md", 10).unwrap().len(), 2);
}

#[test]
fn conflict_copy_needs_a_writable_folder() {
    let e = env();
    let h0 = put(&e, &e.admin, "A/note.md", "one\n").meta().hash.clone();
    put(&e, &e.admin, "A/note.md", "two\n");
    let u = user(&e.svc, "narrow", Role::Guest);
    // Editor on the single file only.
    e.svc.set_grant(&e.admin, &e.brain.id, "A/note.md", &u.user_id, Level::Editor).unwrap();
    let out =
        e.svc.write(&u, &e.brain.id, "A/note.md", b"three\n".to_vec(), WriteMode::Merge { base: Some(h0) });
    assert_eq!(out.unwrap_err().code, "error-conflict");
    assert_eq!(paths(&e, &e.admin), vec!["A", "A/note.md"]);
}

#[cfg(unix)]
#[test]
fn database_is_private_to_the_service_user() {
    use std::os::unix::fs::PermissionsExt;
    let e = env();
    put(&e, &e.admin, "a.md", "a");
    for name in ["memex.db", "memex.db-wal"] {
        let mode = std::fs::metadata(e.svc.data_dir().join(name)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "{name}");
    }
}

#[test]
fn a_write_racing_a_delete_never_fails_internally() {
    let e = env();
    let (svc, admin, brain) = (&e.svc, &e.admin, &e.brain.id);
    std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            for n in 0..150 {
                let text = format!("version {n}").into_bytes();
                match svc.write(admin, brain, "Notes/raced.md", text, WriteMode::Overwrite) {
                    Ok(outcome) => assert_eq!(outcome.meta().path, "Notes/raced.md"),
                    Err(err) => panic!("write failed: {err:?}"),
                }
            }
        });
        let deleter = scope.spawn(|| {
            for _ in 0..150 {
                match svc.delete(admin, brain, "Notes/raced.md", None) {
                    Ok(_) => {}
                    // Deleted twice in a row, or its folder is empty: fine.
                    Err(err) if err.kind == memex_core::ErrorKind::NotFound => {}
                    Err(err) => panic!("delete failed: {err:?}"),
                }
            }
        });
        writer.join().unwrap();
        deleter.join().unwrap();
    });
    // Index and folder agree whatever the interleaving was.
    let on_disk =
        svc.vault(&e.brain).unwrap().is_file(&memex_core::NotePath::parse("Notes/raced.md").unwrap());
    assert_eq!(svc.store.get_file(brain, "Notes/raced.md").unwrap().is_some(), on_disk);
    assert_eq!(svc.reconcile(brain).unwrap(), ReconcileReport::default());
}

fn brain_file(e: &Env, path: &str) -> std::path::PathBuf {
    e.svc.brains_dir().join(&e.brain.slug).join(path)
}

#[test]
fn reconcile_records_without_rewriting_files() {
    let e = env();
    put(&e, &e.admin, "kept.md", "v1");
    put(&e, &e.admin, "gone.md", "v1");
    let (kept, added) = (brain_file(&e, "kept.md"), brain_file(&e, "Notes/added.md"));
    std::fs::write(&kept, "edited outside").unwrap();
    std::fs::create_dir_all(added.parent().unwrap()).unwrap();
    std::fs::write(&added, "added outside").unwrap();
    std::fs::remove_file(brain_file(&e, "gone.md")).unwrap();
    // A write would replace the file: another inode, another timestamp.
    let identity = |p: &std::path::Path| {
        let meta = std::fs::metadata(p).unwrap();
        #[cfg(unix)]
        let inode = std::os::unix::fs::MetadataExt::ino(&meta);
        #[cfg(not(unix))]
        let inode = 0u64;
        (inode, meta.modified().unwrap())
    };
    let before = (identity(&kept), identity(&added));

    let report = e.svc.reconcile(&e.brain.id).unwrap();
    assert_eq!((report.added, report.modified, report.removed), (1, 1, 1));
    assert_eq!((identity(&kept), identity(&added)), before);
    assert_eq!(std::fs::read_to_string(&kept).unwrap(), "edited outside");
    // History and index have the new state all the same.
    let history = e.svc.history(&e.admin, &e.brain.id, "kept.md", 5).unwrap();
    assert_eq!((history.len(), history[0].via.as_str()), (2, "external"));
    assert_eq!(
        e.svc.read_version(&e.admin, &e.brain.id, "kept.md", history[0].seq).unwrap(),
        b"edited outside"
    );
    assert_eq!(paths(&e, &e.admin), vec!["Notes", "Notes/added.md", "kept.md"]);
    assert_eq!(e.svc.reconcile(&e.brain.id).unwrap(), ReconcileReport::default());
}

#[test]
fn synced_changes_keep_their_author_interface_and_time() {
    let e = env();
    put(&e, &e.admin, "old.md", "same content");
    put(&e, &e.admin, "local.md", "local");
    // What a sync pass leaves behind: files changed on disk, not indexed yet.
    std::fs::write(brain_file(&e, "note.md"), "written by Ada through an AI client").unwrap();
    std::fs::rename(brain_file(&e, "old.md"), brain_file(&e, "new.md")).unwrap();
    std::fs::write(brain_file(&e, "local.md"), "edited here meanwhile").unwrap();
    let hash = |text: &str| Some(memex_core::content_hash(text.as_bytes()));
    let by_ada = SyncedChange {
        author_name: Some("Ada".into()),
        via: Some("mcp".into()),
        client: Some("Claude".into()),
        at: Some(1_700_000_000),
        ..Default::default()
    };
    let changes = [
        SyncedChange {
            path: "note.md".into(),
            hash: hash("written by Ada through an AI client"),
            ..by_ada.clone()
        },
        SyncedChange {
            path: "old.md".into(),
            moved_to: Some("new.md".into()),
            via: Some("web".into()),
            ..by_ada.clone()
        },
        SyncedChange {
            path: "new.md".into(),
            hash: hash("same content"),
            moved_from: Some("old.md".into()),
            via: Some("web".into()),
            ..by_ada.clone()
        },
        // Not what the disk holds (edited again since): left to reconcile.
        SyncedChange { path: "local.md".into(), hash: hash("what the server sent"), ..by_ada.clone() },
        // Nobody to attribute it to.
        SyncedChange { path: "anonymous.md".into(), hash: hash("x"), ..Default::default() },
        SyncedChange { path: "../escape.md".into(), hash: hash("x"), ..by_ada.clone() },
    ];
    assert_eq!(e.svc.record_synced(&e.brain.id, &changes).unwrap(), 3);
    // Recording twice changes nothing.
    assert_eq!(e.svc.record_synced(&e.brain.id, &changes).unwrap(), 0);

    let note = &e.svc.history(&e.admin, &e.brain.id, "note.md", 5).unwrap()[0];
    assert_eq!(
        (note.author_name.as_str(), note.via.as_str(), note.client.as_deref()),
        ("Ada", "mcp", Some("Claude"))
    );
    assert_eq!((note.at, note.author_id.as_deref()), (1_700_000_000, None));
    let moved = &e.svc.history(&e.admin, &e.brain.id, "new.md", 5).unwrap()[0];
    assert_eq!(
        (moved.author_name.as_str(), moved.via.as_str(), moved.moved_from.as_deref()),
        ("Ada", "web", Some("old.md"))
    );
    assert_eq!(e.svc.stat(&e.admin, &e.brain.id, "new.md").unwrap().updated_by.as_deref(), Some("Ada"));
    assert!(e.svc.stat(&e.admin, &e.brain.id, "old.md").is_err());
    // The local edit is the user's own: reconcile attributes it to `external`.
    let report = e.svc.reconcile(&e.brain.id).unwrap();
    assert_eq!((report.added, report.modified, report.removed), (0, 1, 0));
    assert_eq!(e.svc.history(&e.admin, &e.brain.id, "local.md", 1).unwrap()[0].via, "external");
    // Search follows synced changes like any other.
    assert_eq!(e.svc.search(&e.admin, &e.brain.id, "client", 5).unwrap()[0].path, "note.md");
}

#[test]
fn ignored_files_stay_out_of_index_tree_and_history() {
    let e = env();
    // Indexed before any rule existed.
    std::fs::write(brain_file(&e, ".DS_Store"), "finder").unwrap();
    std::fs::write(brain_file(&e, "note.md"), "a note").unwrap();
    e.svc.reconcile(&e.brain.id).unwrap();
    assert_eq!(paths(&e, &e.admin), vec![".DS_Store", "note.md"]);

    e.svc.set_ignore(Arc::new(|path: &str| path.ends_with(".DS_Store") || path.ends_with(".swp")));
    std::fs::write(brain_file(&e, "note.md.swp"), "swap").unwrap();
    std::fs::write(brain_file(&e, "other.md"), "another note").unwrap();
    let report = e.svc.reconcile(&e.brain.id).unwrap();
    assert_eq!((report.added, report.removed), (1, 1));
    assert_eq!(paths(&e, &e.admin), vec!["note.md", "other.md"]);
    // Dropped from the index, never from the disk.
    assert!(brain_file(&e, ".DS_Store").exists() && brain_file(&e, "note.md.swp").exists());
    assert!(e.svc.search(&e.admin, &e.brain.id, "swap", 5).unwrap().is_empty());
    assert!(e.svc.recent_changes(&e.admin, &e.brain.id, 50).unwrap().iter().all(|c| c.path != "note.md.swp"));
    assert_eq!(e.svc.reconcile(&e.brain.id).unwrap(), ReconcileReport::default());
    let ignored = SyncedChange {
        path: "note.md.swp".into(),
        hash: Some(memex_core::content_hash(b"swap")),
        author_name: Some("Ada".into()),
        ..Default::default()
    };
    assert_eq!(e.svc.record_synced(&e.brain.id, &[ignored]).unwrap(), 0);
}

#[test]
fn renames_are_recorded_as_moves() {
    let e = env();
    put(&e, &e.admin, "draft.md", "text");
    put(&e, &e.admin, "Dir/one.md", "one");
    put(&e, &e.admin, "Dir/sub/two.md", "two");
    e.svc.rename(&e.admin, &e.brain.id, "draft.md", "Notes/final.md").unwrap();
    let put_side = &e.svc.history(&e.admin, &e.brain.id, "Notes/final.md", 5).unwrap()[0];
    assert_eq!((put_side.moved_from.as_deref(), put_side.moved_to.as_deref()), (Some("draft.md"), None));
    let recent = e.svc.recent_changes(&e.admin, &e.brain.id, 2).unwrap();
    let delete_side = recent.iter().find(|c| c.path == "draft.md").unwrap();
    assert_eq!(
        (delete_side.moved_from.as_deref(), delete_side.moved_to.as_deref()),
        (None, Some("Notes/final.md"))
    );
    assert_eq!(delete_side.commit_oid, put_side.commit_oid);

    e.svc.rename(&e.admin, &e.brain.id, "Dir", "Moved").unwrap();
    let two = &e.svc.history(&e.admin, &e.brain.id, "Moved/sub/two.md", 5).unwrap()[0];
    assert_eq!(two.moved_from.as_deref(), Some("Dir/sub/two.md"));
    // Ordinary changes carry neither.
    let plain = put(&e, &e.admin, "Moved/one.md", "edited");
    let edit = &e.svc.history(&e.admin, &e.brain.id, &plain.meta().path, 1).unwrap()[0];
    assert_eq!((edit.moved_from.as_deref(), edit.moved_to.as_deref()), (None, None));
}
