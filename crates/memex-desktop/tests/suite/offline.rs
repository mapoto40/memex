use crate::common::*;
use serde_json::json;

const NOTE: &str = "# Plan\n\nfirst paragraph\n\nsecond paragraph\n\nthird paragraph\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn offline_edits_merge_or_conflict_once_back_online() {
    let remote = Remote::start().await;
    let brain = remote.brain("Agency").await;
    remote.put(&brain, "merge.md", NOTE).await;
    remote.put(&brain, "clash.md", "# Title\n\nthe shared line\n").await;
    remote.put(&brain, "logo.bin", vec![0u8, 159, 146, 150]).await;
    remote.put(&brain, "doomed.md", "v1").await;
    remote.put(&brain, "untouched.md", "same everywhere").await;
    let (cable_a, cable_b) = (Proxy::start(remote.addr).await, Proxy::start(remote.addr).await);
    let a = Device::connected(&cable_a.url, ADMIN).await;
    let mut b = Device::connected(&cable_b.url, ADMIN).await;
    converged(&remote, &brain, "agency", &[&a, &b]).await;

    cable_a.set_online(false);
    cable_b.set_online(false);
    // Disjoint edits of the same note.
    a.write("agency", "merge.md", NOTE.replace("first paragraph", "first paragraph, by a"));
    b.write("agency", "merge.md", NOTE.replace("third paragraph", "third paragraph, by b"));
    // Overlapping edits.
    a.write("agency", "clash.md", "# Title\n\nthe line according to a\n");
    b.write("agency", "clash.md", "# Title\n\nthe line according to b\n");
    // Binary files cannot be merged.
    a.write("agency", "logo.bin", [1u8, 1, 1]);
    b.write("agency", "logo.bin", [2u8, 2, 2]);
    // A delete against an edit.
    a.remove("agency", "doomed.md");
    b.write("agency", "doomed.md", "v2, edited on b while a deleted it");
    // And plain offline work.
    a.write("agency", "only-a.md", "written offline on a");

    // Being offline is a state, not an error, and the work is counted.
    for device in [&a, &b] {
        eventually("the device to notice it is offline with pending work", || async {
            let state = device.state().await;
            state["sync"]["status"] == "offline"
                && device.brain_state("agency").await["pending"].as_u64() >= Some(4)
        })
        .await;
        let state = device.state().await;
        assert_eq!(state["connected"], true);
        assert_eq!(state["sync"]["error"], json!(null));
    }
    // Each interface already shows its own edits.
    assert_eq!(a.api_get(&brain, "only-a.md").await.as_deref(), Some("written offline on a"));
    assert!(remote.get(&brain, "only-a.md").await.is_none());

    // A comes back first, then B.
    cable_a.set_online(true);
    converged(&remote, &brain, "agency", &[&a]).await;
    cable_b.set_online(true);
    let tree = converged(&remote, &brain, "agency", &[&a, &b]).await;

    // Disjoint edits were merged.
    let merged = NOTE
        .replace("first paragraph", "first paragraph, by a")
        .replace("third paragraph", "third paragraph, by b");
    for device in [&a, &b] {
        assert_eq!(device.read("agency", "merge.md").as_deref(), Some(merged.as_str()));
    }
    assert_eq!(remote.get(&brain, "merge.md").await.as_deref(), Some(merged.as_str()));

    // Overlapping and binary edits: the first to arrive keeps the name, the
    // other is a conflict copy, on both devices and on the server.
    let conflict_copies = copies(&tree);
    assert_eq!(conflict_copies.len(), 2, "{tree:#?}");
    let clash_copy = conflict_copies.iter().find(|p| p.starts_with("clash (conflict Admin ")).unwrap();
    let logo_copy = conflict_copies.iter().find(|p| p.starts_with("logo (conflict Admin ")).unwrap();
    assert!(clash_copy.ends_with(").md") && logo_copy.ends_with(").bin"));
    for device in [&a, &b] {
        assert_eq!(
            device.read("agency", "clash.md").as_deref(),
            Some("# Title\n\nthe line according to a\n")
        );
        assert_eq!(
            device.read("agency", clash_copy).as_deref(),
            Some("# Title\n\nthe line according to b\n")
        );
        assert_eq!(std::fs::read(device.file("agency", "logo.bin")).unwrap(), [1u8, 1, 1]);
        assert_eq!(std::fs::read(device.file("agency", logo_copy)).unwrap(), [2u8, 2, 2]);
    }
    // Both devices list the copies, and still do after a restart.
    let expected =
        vec![("clash.md".to_string(), clash_copy.clone()), ("logo.bin".to_string(), logo_copy.clone())];
    b.stop().await;
    b.boot().await;
    for device in [&a, &b] {
        eventually("the conflicts to be listed", || async {
            let reported = device.brain_state("agency").await["conflicts"].clone();
            let mut reported: Vec<(String, String)> = reported
                .as_array()
                .cloned()
                .unwrap_or_default()
                .iter()
                .map(|c| {
                    (
                        c["path"].as_str().unwrap().to_string(),
                        c["conflict_path"].as_str().unwrap().to_string(),
                    )
                })
                .collect();
            reported.sort();
            reported == expected
        })
        .await;
    }

    // The edit won over the delete.
    for device in [&a, &b] {
        assert_eq!(device.read("agency", "doomed.md").as_deref(), Some("v2, edited on b while a deleted it"));
    }
    assert_eq!(remote.get(&brain, "only-a.md").await.as_deref(), Some("written offline on a"));
    assert_eq!(tree.len(), 8);

    // Resolving a conflict (deleting the copy) clears the report.
    b.remove("agency", clash_copy);
    b.remove("agency", logo_copy);
    converged(&remote, &brain, "agency", &[&a, &b]).await;
    for device in [&a, &b] {
        eventually("the report to clear", || async {
            device.brain_state("agency").await["conflicts"] == json!([])
        })
        .await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_app_starts_and_works_without_the_server() {
    let remote = Remote::start().await;
    let brain = remote.brain("Agency").await;
    remote.put(&brain, "note.md", "v1").await;
    let cable = Proxy::start(remote.addr).await;
    let mut device = Device::connected(&cable.url, ADMIN).await;
    converged(&remote, &brain, "agency", &[&device]).await;

    device.stop().await;
    cable.set_online(false);
    device.write("agency", "closed.md", "written while the app was closed");
    device.boot().await;
    // Connected (the account is known), offline, and fully usable.
    eventually("the offline state", || async { device.state().await["sync"]["status"] == "offline" }).await;
    let state = device.state().await;
    assert_eq!((&state["connected"], &state["user"]["email"]), (&json!(true), &json!(ADMIN)));
    assert_eq!(device.api_get(&brain, "note.md").await.as_deref(), Some("v1"));
    eventually("the file written while closed to be indexed", || async {
        device.api_get(&brain, "closed.md").await.is_some()
    })
    .await;
    assert_eq!(device.api_put(&brain, "note.md", "v2, offline").await, reqwest::StatusCode::OK);

    remote.put(&brain, "server.md", "meanwhile on the server").await;
    cable.set_online(true);
    let tree = converged(&remote, &brain, "agency", &[&device]).await;
    assert_eq!(tree.keys().collect::<Vec<_>>(), ["closed.md", "note.md", "server.md"]);
    assert_eq!(remote.get(&brain, "note.md").await.as_deref(), Some("v2, offline"));
    assert!(copies(&tree).is_empty());
    device.stop().await;
}
