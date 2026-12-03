use crate::common::*;
use reqwest::StatusCode;
use serde_json::json;

/// The last `n` changes of the server log.
fn tail(remote: &Remote, brain: &str, n: usize) -> Vec<(String, String, Option<String>)> {
    let log = remote.log(brain);
    log[log.len() - n..].to_vec()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn renames_travel_as_moves() {
    let remote = Remote::start().await;
    let brain = remote.brain("Agency").await;
    remote.put(&brain, "Notes/draft.md", "a note that keeps its history").await;
    for name in ["one.md", "two.md", "sub/three.md"] {
        remote.put(&brain, &format!("Projects/{name}"), format!("content of {name}")).await;
    }
    let cable_b = Proxy::start(remote.addr).await;
    let a = Device::connected(&remote.url, ADMIN).await;
    let b = Device::connected(&cable_b.url, ADMIN).await;
    let before = converged(&remote, &brain, "agency", &[&a, &b]).await;
    let uploads = |remote: &Remote| remote.log(&brain).len();

    // A file renamed on A's disk.
    let changes = uploads(&remote);
    a.rename("agency", "Notes/draft.md", "Notes/final.md");
    let tree = converged(&remote, &brain, "agency", &[&a, &b]).await;
    assert_eq!(tree["Notes/final.md"], before["Notes/draft.md"]);
    assert!(!tree.contains_key("Notes/draft.md") && copies(&tree).is_empty());
    // On the server it is one move: a delete and a put in the same commit,
    // and nothing else was recorded.
    assert_eq!(uploads(&remote), changes + 2);
    let moved = tail(&remote, &brain, 2);
    assert_eq!((moved[0].0.as_str(), moved[0].1.as_str()), ("delete", "Notes/draft.md"));
    assert_eq!((moved[1].0.as_str(), moved[1].1.as_str()), ("put", "Notes/final.md"));
    assert!(moved[0].2.is_some() && moved[0].2 == moved[1].2);
    let history = remote.svc.store.path_history(&brain, "Notes/final.md", 5).unwrap();
    assert_eq!((history.len(), history[0].via.as_str()), (1, "sync"));
    assert_eq!(b.read("agency", "Notes/final.md").as_deref(), Some("a note that keeps its history"));

    // A folder with several files, renamed on B's disk.
    let changes = uploads(&remote);
    b.rename("agency", "Projects", "Archive");
    let tree = converged(&remote, &brain, "agency", &[&a, &b]).await;
    assert_eq!(
        tree.keys().collect::<Vec<_>>(),
        ["Archive/one.md", "Archive/sub/three.md", "Archive/two.md", "Notes/final.md"]
    );
    for name in ["one.md", "two.md", "sub/three.md"] {
        assert_eq!(tree[&format!("Archive/{name}")], before[&format!("Projects/{name}")]);
    }
    assert_eq!(uploads(&remote), changes + 6);
    let moved = tail(&remote, &brain, 6);
    assert!(moved.iter().all(|c| c.2 == moved[0].2), "one commit for the whole folder: {moved:?}");
    assert!(!a.file("agency", "Projects").exists());

    // Renamed through the interface: same outcome.
    let changes = uploads(&remote);
    let (status, _) = a
        .post(&format!("/brains/{brain}/move"), json!({"from": "Archive/one.md", "to": "Archive/uno.md"}))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let tree = converged(&remote, &brain, "agency", &[&a, &b]).await;
    assert!(tree.contains_key("Archive/uno.md") && !tree.contains_key("Archive/one.md"));
    assert_eq!(uploads(&remote), changes + 2);

    // A rename on A while B, offline, edits the file under its old name:
    // the edit follows the file to its new name.
    cable_b.set_online(false);
    b.write("agency", "Archive/two.md", "content of two.md, improved offline on b");
    a.rename("agency", "Archive/two.md", "Archive/deux.md");
    converged(&remote, &brain, "agency", &[&a]).await;
    cable_b.set_online(true);
    let tree = converged(&remote, &brain, "agency", &[&a, &b]).await;
    assert_eq!(
        tree.keys().collect::<Vec<_>>(),
        ["Archive/deux.md", "Archive/sub/three.md", "Archive/uno.md", "Notes/final.md"]
    );
    for device in [&a, &b] {
        assert_eq!(
            device.read("agency", "Archive/deux.md").as_deref(),
            Some("content of two.md, improved offline on b")
        );
    }
    assert!(copies(&tree).is_empty());

    // A rename on the server (web interface) is a local move on devices.
    let res = remote
        .admin
        .post(remote.api(&format!("/brains/{brain}/move")))
        .json(&json!({"from": "Notes", "to": "Writing"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    let tree = converged(&remote, &brain, "agency", &[&a, &b]).await;
    assert!(tree.contains_key("Writing/final.md") && !a.file("agency", "Notes").exists());
}
