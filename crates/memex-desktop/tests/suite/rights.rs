use crate::common::*;
use reqwest::StatusCode;
use serde_json::{json, Value};

const USER: &str = "uma@example.test";

/// Files (not folders) of the quarantine, relative to it.
fn quarantined(device: &Device) -> Vec<String> {
    crate::common::disk_tree(&device.folder().join(".memex-orphaned")).into_keys().collect()
}

async fn replica_holds(device: &Device, slug: &str, paths: &[&str]) {
    eventually(&format!("the replica to hold {paths:?}"), || async {
        device.tree(slug).keys().map(String::as_str).eq(paths.iter().copied())
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn withdrawn_rights_empty_the_replica_without_losing_work() {
    let remote = Remote::start().await;
    let brain = remote.brain("Agency").await;
    remote.put(&brain, "Clients/a.md", "client a").await;
    remote.put(&brain, "Finance/clean.md", "clean").await;
    remote.put(&brain, "Finance/dirty.md", "dirty v1").await;
    remote.put(&brain, "Private/admin-only.md", "never for uma").await;
    let grants = json!([
        {"brain_id": brain, "path": "Clients", "level": "editor"},
        {"brain_id": brain, "path": "Finance", "level": "editor"},
    ]);
    let uma = remote.user(USER, "member", grants).await;
    let cable = Proxy::start(remote.addr).await;
    let device = Device::connected(&cable.url, USER).await;
    replica_holds(&device, "agency", &["Clients/a.md", "Finance/clean.md", "Finance/dirty.md"]).await;
    // The local instance knows exactly what the server allows.
    let (_, tree) = device.get(&format!("/brains/{brain}/tree")).await;
    let level = |tree: &Value, path: &str| {
        tree["entries"].as_array().unwrap().iter().find(|e| e["path"] == path).map(|e| e["level"].clone())
    };
    assert_eq!(level(&tree, "Finance/clean.md"), Some(json!("editor")));
    assert_eq!(level(&tree, "Private"), None);

    // One folder is withdrawn while the device holds an edit the server
    // never received.
    cable.set_online(false);
    device.write("agency", "Finance/dirty.md", "dirty v2, never synced");
    remote.grant(&brain, "Finance", &uma, "none").await;
    cable.set_online(true);
    replica_holds(&device, "agency", &["Clients/a.md"]).await;
    // The untouched file is gone; the edited one is kept outside the replica.
    eventually("the edit to be quarantined", || async {
        quarantined(&device) == ["agency/Finance/dirty.md"]
    })
    .await;
    assert_eq!(
        std::fs::read_to_string(device.folder().join(".memex-orphaned/agency/Finance/dirty.md")).unwrap(),
        "dirty v2, never synced"
    );
    assert_eq!(remote.get(&brain, "Finance/dirty.md").await.as_deref(), Some("dirty v1"));
    eventually("the report", || async {
        device.brain_state("agency").await["conflicts"]
            == json!([{"path": "Finance/dirty.md", "conflict_path": ".memex-orphaned/agency/Finance/dirty.md", "kind": "orphaned"}])
    })
    .await;
    // The interface no longer lists the folder either.
    eventually("the local tree to follow", || async {
        let (_, tree) = device.get(&format!("/brains/{brain}/tree")).await;
        level(&tree, "Finance").is_none() && level(&tree, "Clients/a.md") == Some(json!("editor"))
    })
    .await;
    assert!(device.api_get(&brain, "Finance/clean.md").await.is_none());

    // Rights restored: the files come back; the quarantine is the user's
    // to sort out.
    remote.grant(&brain, "Finance", &uma, "editor").await;
    replica_holds(&device, "agency", &["Clients/a.md", "Finance/clean.md", "Finance/dirty.md"]).await;
    assert_eq!(device.read("agency", "Finance/dirty.md").as_deref(), Some("dirty v1"));
    assert_eq!(quarantined(&device), ["agency/Finance/dirty.md"]);

    // Access to the whole brain goes while an unsynced file sits in it:
    // the replica is set aside, not deleted.
    cable.set_online(false);
    device.write("agency", "Clients/unsent.md", "written just before losing access");
    remote.grant(&brain, "Finance", &uma, "none").await;
    remote.grant(&brain, "Clients", &uma, "none").await;
    cable.set_online(true);
    eventually("the replica to leave", || async {
        !device.folder().join("agency").exists()
            && device.state().await["sync"]["brains"] == json!([])
            && device.get("/brains").await.1["brains"] == json!([])
    })
    .await;
    let kept = quarantined(&device);
    assert!(kept.iter().any(|p| p.starts_with("agency-") && p.ends_with("/Clients/unsent.md")), "{kept:?}");
    assert!(remote.get(&brain, "Clients/unsent.md").await.is_none());

    // Access restored: a fresh replica of what the server has.
    remote.grant(&brain, "Clients", &uma, "editor").await;
    replica_holds(&device, "agency", &["Clients/a.md"]).await;
    assert_eq!(device.get("/brains").await.1["brains"][0]["id"], brain);

    // A replica without unsynced work is simply removed.
    remote.grant(&brain, "Clients", &uma, "none").await;
    eventually("the clean replica to be removed", || async { !device.folder().join("agency").exists() })
        .await;
    assert_eq!(
        quarantined(&device).iter().filter(|p| p.starts_with("agency-")).count(),
        kept.iter().filter(|p| p.starts_with("agency-")).count()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn read_only_folders_refuse_edits_locally() {
    let remote = Remote::start().await;
    let brain = remote.brain("Agency").await;
    remote.put(&brain, "Handbook/rules.md", "the rules").await;
    remote.put(&brain, "Handbook/other.md", "other").await;
    remote.put(&brain, "Team/notes.md", "notes").await;
    let grants = json!([
        {"brain_id": brain, "path": "Handbook", "level": "read"},
        {"brain_id": brain, "path": "Team", "level": "editor"},
    ]);
    remote.user(USER, "member", grants).await;
    let device = Device::connected(&remote.url, USER).await;
    replica_holds(&device, "agency", &["Handbook/other.md", "Handbook/rules.md", "Team/notes.md"]).await;

    // The interface is told the truth, so it does not offer the edit…
    eventually("the levels to be mirrored", || async {
        let (_, tree) = device.get(&format!("/brains/{brain}/tree")).await;
        let entries = tree["entries"].as_array().cloned().unwrap_or_default();
        let level = |path: &str| entries.iter().find(|e| e["path"] == path).map(|e| e["level"].clone());
        level("Handbook/rules.md") == Some(json!("read")) && level("Team/notes.md") == Some(json!("editor"))
    })
    .await;
    // …and the local API refuses it like the server would.
    assert_eq!(device.api_put(&brain, "Handbook/rules.md", "my rules").await, StatusCode::FORBIDDEN);
    assert_eq!(device.api_put(&brain, "Handbook/new.md", "new").await, StatusCode::FORBIDDEN);
    let res = device
        .http
        .delete(device.api(&format!("/brains/{brain}/files/Handbook/rules.md")))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert_eq!(device.api_put(&brain, "Team/notes.md", "my notes").await, StatusCode::OK);
    eventually("the allowed edit to sync", || async {
        remote.get(&brain, "Team/notes.md").await.as_deref() == Some("my notes")
    })
    .await;

    // Nothing stops an editor from writing to the folder on disk. The
    // server refuses; the file goes back to the server's version, the
    // refused content is kept outside the replica, and the app says so.
    device.write("agency", "Handbook/rules.md", "rules rewritten on disk");
    device.write("agency", "Handbook/extra.md", "added on disk");
    device.remove("agency", "Handbook/other.md");
    eventually("the edits to be rolled back", || async {
        device.read("agency", "Handbook/rules.md").as_deref() == Some("the rules")
            && device.read("agency", "Handbook/other.md").as_deref() == Some("other")
            && !device.file("agency", "Handbook/extra.md").exists()
    })
    .await;
    let kept = quarantined(&device);
    assert_eq!(kept.len(), 2, "{kept:?}");
    assert!(
        kept[0].starts_with("agency/Handbook/extra (rejected ")
            && kept[1].starts_with("agency/Handbook/rules (rejected ")
    );
    let rejected = device.folder().join(".memex-orphaned").join(&kept[1]);
    assert_eq!(std::fs::read_to_string(rejected).unwrap(), "rules rewritten on disk");
    eventually("the report", || async {
        let notes = device.brain_state("agency").await["conflicts"].clone();
        let notes = notes.as_array().cloned().unwrap_or_default();
        notes.len() == 2
            && notes.iter().all(|n| n["kind"] == "rejected")
            && notes.iter().any(|n| {
                n["path"] == "Handbook/rules.md"
                    && n["conflict_path"] == format!(".memex-orphaned/{}", kept[1])
            })
    })
    .await;
    assert_eq!(remote.get(&brain, "Handbook/rules.md").await.as_deref(), Some("the rules"));
    assert!(remote.get(&brain, "Handbook/extra.md").await.is_none());
    // The engine is at rest: the refused edit is not retried for ever.
    eventually("the engine to settle", || async {
        let state = device.brain_state("agency").await;
        state["status"] == "idle" && state["pending"] == 0
    })
    .await;
    // The local interface shows the restored version too.
    eventually("the local index to show the server's version", || async {
        device.api_get(&brain, "Handbook/rules.md").await.as_deref() == Some("the rules")
    })
    .await;
}
