use crate::common::*;
use std::time::Duration;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn lost_or_damaged_sync_state_is_rebuilt_without_duplicates() {
    let remote = Remote::start().await;
    let brain = remote.brain("Agency").await;
    for n in 0..20 {
        remote.put(&brain, &format!("Notes/n{n}.md"), format!("note {n}\n")).await;
    }
    let mut device = Device::connected(&remote.url, ADMIN).await;
    converged(&remote, &brain, "agency", &[&device]).await;
    let state_file = device.internals().join(format!("sync/{brain}.json"));
    assert!(std::fs::metadata(&state_file).unwrap().len() > 0);

    // The app is closed; its state file ends up truncated (a full disk, a
    // power cut), while both sides moved on.
    device.stop().await;
    std::fs::write(&state_file, b"").unwrap();
    std::fs::write(device.internals().join("sync/brains.json"), b"{ truncated").unwrap();
    device.write("agency", "Notes/local-new.md", "created before the restart");
    remote.put(&brain, "Notes/n3.md", "note 3, edited on the server\n").await;
    remote.put(&brain, "Notes/server-new.md", "created on the server").await;
    let changes = remote.log(&brain).len();

    device.boot().await;
    let tree = converged(&remote, &brain, "agency", &[&device]).await;
    // Everything is there once: no conflict copy for files that were in
    // step, nothing uploaded again, nothing deleted.
    assert_eq!(tree.len(), 22);
    assert!(copies(&tree).is_empty(), "{tree:#?}");
    assert_eq!(device.read("agency", "Notes/n3.md").as_deref(), Some("note 3, edited on the server\n"));
    assert_eq!(remote.get(&brain, "Notes/local-new.md").await.as_deref(), Some("created before the restart"));
    assert_eq!(remote.log(&brain).len(), changes + 1);
    device.stop().await;

    // A second loss changes nothing at all.
    std::fs::write(&state_file, b"\0\0\0").unwrap();
    device.boot().await;
    converged(&remote, &brain, "agency", &[&device]).await;
    assert_eq!(remote.log(&brain).len(), changes + 1);
    device.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_connection_that_keeps_dropping_still_converges() {
    let remote = Remote::start().await;
    let brain = remote.brain("Agency").await;
    for n in 0..120 {
        remote.put(&brain, &format!("Folder{}/file{n}.md", n % 6), format!("content {n}\n")).await;
    }
    let cable = Proxy::start(remote.addr).await;
    let mut device = Device::start().await;
    let changes = remote.log(&brain).len();
    let connecting = device.connect(&cable.url, ADMIN);
    // The connection starts dropping once the first files have arrived:
    // passes die at arbitrary points, mid-download, mid-upload, between a
    // request and its answer. Files put in the replica as soon as its
    // folder exists (a vault copied there) are uploaded like any local
    // change.
    let cutting = async {
        eventually("the folder of the space", || async { device.folder() != device.notes() }).await;
        for n in 0..40 {
            device.write("agency", &format!("Local/new{n}.md"), format!("local {n}\n"));
        }
        let folder = device.folder().join("agency");
        eventually("the first downloads", || async { disk_tree(&folder).len() > 45 }).await;
        for round in 0..8 {
            cable.set_online(false);
            tokio::time::sleep(Duration::from_millis(10 + 5 * round)).await;
            cable.set_online(true);
            tokio::time::sleep(Duration::from_millis(20 + 10 * round)).await;
        }
    };
    let ((status, body), _) = tokio::join!(connecting, cutting);
    assert_eq!(status, reqwest::StatusCode::OK, "{body}");
    // The app is even restarted in the middle of it.
    cable.set_online(false);
    device.stop().await;
    device.boot().await;
    cable.set_online(true);
    let tree = converged(&remote, &brain, "agency", &[&device]).await;
    assert_eq!(tree.len(), 160, "{:#?}", tree.keys().collect::<Vec<_>>());
    assert!(copies(&tree).is_empty());
    // Each local file was recorded on the server exactly once.
    assert_eq!(remote.log(&brain).len(), changes + 40);
    device.stop().await;
}
