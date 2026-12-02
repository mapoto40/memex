use crate::client::{SyncClient, Transport};
use crate::protocol::*;
use crate::server;
use memex_core::{Level, Principal, Result, Role, User, Via};
use memex_service::{Service, WriteMode};
use std::path::Path;
use std::sync::Arc;

/// Calls the server functions directly: same code path as the HTTP routes,
/// minus HTTP.
struct Direct {
    svc: Arc<Service>,
    who: Principal,
    brain: String,
}

impl Transport for Direct {
    fn snapshot(&self) -> Result<Snapshot> {
        server::snapshot(&self.svc, &self.who, &self.brain)
    }
    fn changes(&self, since: i64) -> Result<ChangesPage> {
        server::changes(&self.svc, &self.who, &self.brain, since, 1000)
    }
    fn blob(&self, path: &str, hash: &str) -> Result<Vec<u8>> {
        server::blob(&self.svc, &self.who, &self.brain, path, hash)
    }
    fn push(&self, req: &PushRequest) -> Result<PushResponse> {
        // Round-trip through JSON to exercise the wire format.
        let req: PushRequest = serde_json::from_str(&serde_json::to_string(req).unwrap()).unwrap();
        let res = server::push(&self.svc, &self.who, &self.brain, &req)?;
        Ok(serde_json::from_str(&serde_json::to_string(&res).unwrap()).unwrap())
    }
}

struct Env {
    dir: tempfile::TempDir,
    svc: Arc<Service>,
    admin: Principal,
    brain: String,
}

fn user(svc: &Service, name: &str, role: Role) -> Principal {
    let u = User {
        id: memex_core::new_id(),
        email: format!("{name}@example.test"),
        name: name.into(),
        role,
        locale: "en".into(),
        disabled: false,
        created_at: 0,
    };
    svc.store.create_user(&u, "x").unwrap();
    Principal {
        user_id: u.id,
        user_name: u.name,
        role,
        via: Via::Sync,
        client: None,
        restrictions: None,
        can_write: true,
    }
}

fn env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let svc = Arc::new(Service::open(&dir.path().join("server")).unwrap());
    let admin = user(&svc, "admin", Role::Admin);
    let brain = svc.create_brain(&Principal { via: Via::Web, ..admin.clone() }, "Agence").unwrap().id;
    Env { dir, svc, admin, brain }
}

impl Env {
    fn device(&self, name: &str, who: &Principal) -> SyncClient<Direct> {
        let t = Direct { svc: self.svc.clone(), who: who.clone(), brain: self.brain.clone() };
        let mut c = SyncClient::new(
            t,
            &self.dir.path().join(name),
            &self.dir.path().join(format!("{name}.state.json")),
        )
        .unwrap();
        c.device_id = name.to_string();
        c
    }
    fn local(&self, device: &str, path: &str) -> std::path::PathBuf {
        self.dir.path().join(device).join(path)
    }
    fn write_local(&self, device: &str, path: &str, text: &str) {
        let p = self.local(device, path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    fn read_local(&self, device: &str, path: &str) -> Option<String> {
        std::fs::read_to_string(self.local(device, path)).ok()
    }
    fn server_put(&self, path: &str, text: &str) {
        self.svc
            .write(&self.admin, &self.brain, path, text.as_bytes().to_vec(), WriteMode::Overwrite)
            .unwrap();
    }
    fn server_get(&self, path: &str) -> Option<String> {
        self.svc.read(&self.admin, &self.brain, path).ok().map(|f| String::from_utf8(f.bytes).unwrap())
    }
}

fn files_in(root: &Path) -> Vec<String> {
    fn walk(dir: &Path, root: &Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                walk(&p, root, out);
            } else {
                out.push(p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut out = Vec::new();
    if root.exists() {
        walk(root, root, &mut out);
    }
    out.sort();
    out
}

#[test]
fn two_devices_converge() {
    let e = env();
    e.server_put("Clients/brief.md", "v1");
    let (a, b) = (e.device("a", &e.admin), e.device("b", &e.admin));

    let r = a.sync_once().unwrap();
    assert!(r.full);
    assert_eq!(r.downloaded, vec!["Clients/brief.md"]);
    b.sync_once().unwrap();

    // A creates and edits; B receives.
    e.write_local("a", "Clients/brief.md", "v2 from a");
    e.write_local("a", "Notes/new.md", "new");
    let r = a.sync_once().unwrap();
    assert_eq!(r.uploaded, vec!["Clients/brief.md", "Notes/new.md"]);
    let r = b.sync_once().unwrap();
    assert!(!r.full);
    assert_eq!(r.downloaded, vec!["Clients/brief.md", "Notes/new.md"]);
    assert_eq!(e.read_local("b", "Clients/brief.md").as_deref(), Some("v2 from a"));

    // B deletes; A loses the file and its now-empty folder.
    std::fs::remove_file(e.local("b", "Notes/new.md")).unwrap();
    assert_eq!(b.sync_once().unwrap().deleted_remotely, vec!["Notes/new.md"]);
    assert_eq!(a.sync_once().unwrap().deleted_locally, vec!["Notes/new.md"]);
    assert!(!e.local("a", "Notes").exists());
    assert!(e.server_get("Notes/new.md").is_none());

    // Nothing left to do on either side.
    assert!(a.sync_once().unwrap().is_noop());
    assert!(b.sync_once().unwrap().is_noop());
    assert_eq!(files_in(&e.dir.path().join("a")), files_in(&e.dir.path().join("b")));
    assert_eq!(e.svc.store.list_devices(&e.admin.user_id).unwrap().len(), 2);
    // Sync writes are attributed to the sync interface.
    assert_eq!(e.svc.history(&e.admin, &e.brain, "Clients/brief.md", 1).unwrap()[0].via, "sync");
}

#[test]
fn concurrent_edits_merge_then_conflict() {
    let e = env();
    e.server_put("n.md", "# T\n\none\n\ntwo\n\nthree\n");
    let (a, b) = (e.device("a", &e.admin), e.device("b", &e.admin));
    a.sync_once().unwrap();
    b.sync_once().unwrap();

    // Disjoint edits, offline on both sides.
    e.write_local("a", "n.md", "# T\n\none (a)\n\ntwo\n\nthree\n");
    e.write_local("b", "n.md", "# T\n\none\n\ntwo\n\nthree (b)\n");
    a.sync_once().unwrap();
    let r = b.sync_once().unwrap();
    assert_eq!(r.merged, vec!["n.md"]);
    let merged = "# T\n\none (a)\n\ntwo\n\nthree (b)\n";
    assert_eq!(e.read_local("b", "n.md").as_deref(), Some(merged));
    a.sync_once().unwrap();
    assert_eq!(e.read_local("a", "n.md").as_deref(), Some(merged));

    // Overlapping edits: the first to sync wins the path, the other gets a
    // conflict copy; nobody loses text.
    e.write_local("a", "n.md", "# T\n\nALPHA\n\ntwo\n\nthree (b)\n");
    e.write_local("b", "n.md", "# T\n\nBETA\n\ntwo\n\nthree (b)\n");
    a.sync_once().unwrap();
    let r = b.sync_once().unwrap();
    assert_eq!(r.conflicts.len(), 1);
    let (path, copy) = &r.conflicts[0];
    assert_eq!(path, "n.md");
    assert!(copy.starts_with("n (conflict admin "), "{copy}");
    assert!(e.read_local("b", "n.md").unwrap().contains("ALPHA"));
    assert!(e.read_local("b", copy).unwrap().contains("BETA"));
    let r = a.sync_once().unwrap();
    assert_eq!(&r.downloaded, &vec![copy.clone()]);
    assert!(b.sync_once().unwrap().is_noop());
    assert_eq!(files_in(&e.dir.path().join("a")), files_in(&e.dir.path().join("b")));
}

#[test]
fn delete_versus_edit_keeps_the_edit() {
    let e = env();
    e.server_put("a.md", "v1");
    e.server_put("b.md", "v1");
    let (a, b) = (e.device("a", &e.admin), e.device("b", &e.admin));
    a.sync_once().unwrap();
    b.sync_once().unwrap();

    // A deletes a.md while B edits it: the edit survives and comes back to A.
    std::fs::remove_file(e.local("a", "a.md")).unwrap();
    e.write_local("b", "a.md", "v2 from b");
    b.sync_once().unwrap();
    let r = a.sync_once().unwrap();
    assert!(r.deleted_remotely.is_empty());
    assert_eq!(e.read_local("a", "a.md").as_deref(), Some("v2 from b"));

    // B deletes b.md on the server first, A edited it offline: A's edit is
    // pushed back as a new file.
    std::fs::remove_file(e.local("b", "b.md")).unwrap();
    b.sync_once().unwrap();
    e.write_local("a", "b.md", "v2 from a");
    a.sync_once().unwrap();
    assert_eq!(e.server_get("b.md").as_deref(), Some("v2 from a"));
    b.sync_once().unwrap();
    assert_eq!(e.read_local("b", "b.md").as_deref(), Some("v2 from a"));
}

#[test]
fn a_device_only_gets_what_its_user_may_read() {
    let e = env();
    e.server_put("Clients/a.md", "a");
    e.server_put("Finance/secret.md", "secret");
    let guest = user(&e.svc, "guest", Role::Guest);
    let web_admin = Principal { via: Via::Web, ..e.admin.clone() };
    e.svc.set_grant(&web_admin, &e.brain, "Clients", &guest.user_id, Level::Read).unwrap();
    let g = e.device("g", &guest);
    g.sync_once().unwrap();
    assert_eq!(files_in(&e.dir.path().join("g")), vec!["Clients/a.md"]);

    // Changes outside its folders are invisible, but the cursor still moves.
    e.server_put("Finance/secret.md", "secret 2");
    let before = g.state().cursor;
    assert!(g.sync_once().unwrap().is_noop());
    assert!(g.state().cursor > before);

    // A read-only device cannot push: the server refuses, the file stays local.
    e.write_local("g", "Clients/a.md", "hacked");
    e.write_local("g", "Finance/x.md", "x");
    let r = g.sync_once().unwrap();
    assert_eq!(r.errors.len(), 2, "{r:?}");
    assert_eq!(e.server_get("Clients/a.md").as_deref(), Some("a"));
    assert!(e.server_get("Finance/x.md").is_none());
    std::fs::remove_file(e.local("g", "Finance/x.md")).unwrap();
    e.write_local("g", "Clients/a.md", "a");

    // Access widened: a new snapshot brings the newly visible folder.
    e.svc.set_grant(&web_admin, &e.brain, "Finance", &guest.user_id, Level::Read).unwrap();
    let r = g.sync_once().unwrap();
    assert!(r.full);
    assert_eq!(r.downloaded, vec!["Finance/secret.md"]);

    // Access revoked: the local copy of that folder is purged.
    e.svc.set_grant(&web_admin, &e.brain, "Finance", &guest.user_id, Level::None).unwrap();
    let r = g.sync_once().unwrap();
    assert!(r.full);
    assert_eq!(r.deleted_locally, vec!["Finance/secret.md"]);
    assert_eq!(files_in(&e.dir.path().join("g")), vec!["Clients/a.md"]);
    // …and old content cannot be fetched by hash any more.
    let t = Direct { svc: e.svc.clone(), who: guest.clone(), brain: e.brain.clone() };
    let hash = memex_core::content_hash(b"secret 2");
    assert!(t.blob("Finance/secret.md", &hash).is_err());
}

#[test]
fn server_side_moves_and_binary_files() {
    let e = env();
    e.server_put("Old/a.md", "a");
    e.svc.write(&e.admin, &e.brain, "img.bin", vec![0, 159, 146, 150, 255], WriteMode::Overwrite).unwrap();
    let a = e.device("a", &e.admin);
    a.sync_once().unwrap();
    assert_eq!(std::fs::read(e.local("a", "img.bin")).unwrap(), vec![0, 159, 146, 150, 255]);

    e.svc.rename(&e.admin, &e.brain, "Old", "New").unwrap();
    let r = a.sync_once().unwrap();
    assert_eq!(
        (r.downloaded, r.deleted_locally),
        (vec!["New/a.md".to_string()], vec!["Old/a.md".to_string()])
    );
    assert_eq!(files_in(&e.dir.path().join("a")), vec!["New/a.md", "img.bin"]);

    // Binary files never merge: concurrent changes produce a conflict copy.
    std::fs::write(e.local("a", "img.bin"), [1, 2, 3]).unwrap();
    e.svc.write(&e.admin, &e.brain, "img.bin", vec![9, 9], WriteMode::Overwrite).unwrap();
    let r = a.sync_once().unwrap();
    assert_eq!(r.conflicts.len(), 1);
    assert_eq!(std::fs::read(e.local("a", "img.bin")).unwrap(), vec![9, 9]);
    assert_eq!(std::fs::read(e.local("a", &r.conflicts[0].1)).unwrap(), vec![1, 2, 3]);
}

#[test]
fn hostile_server_cannot_write_outside_the_folder() {
    struct Evil;
    impl Transport for Evil {
        fn snapshot(&self) -> Result<Snapshot> {
            Ok(Snapshot {
                protocol: 1,
                seq: 1,
                scope: "s".into(),
                roots: vec![],
                files: vec![FileEntry { path: "../escaped.md".into(), hash: "h".into(), size: 1 }],
            })
        }
        fn changes(&self, _: i64) -> Result<ChangesPage> {
            Ok(ChangesPage { scope: "s".into(), changes: vec![], cursor: 1, more: false })
        }
        fn blob(&self, _: &str, _: &str) -> Result<Vec<u8>> {
            Ok(b"x".to_vec())
        }
        fn push(&self, _: &PushRequest) -> Result<PushResponse> {
            Ok(PushResponse { results: vec![], seq: 1 })
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let c = SyncClient::new(Evil, &dir.path().join("local"), &dir.path().join("state.json")).unwrap();
    assert!(c.sync_once().is_err());
    assert!(!dir.path().join("escaped.md").exists());
}
