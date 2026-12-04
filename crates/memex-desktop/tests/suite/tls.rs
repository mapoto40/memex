use crate::common::*;
use reqwest::StatusCode;
use serde_json::json;
use std::time::Instant;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn syncs_over_https_and_wss() {
    let (remote, certificate) = Remote::start_tls().await;
    assert!(remote.url.starts_with("https://"));
    let brain = remote.brain("Agency").await;
    remote.put(&brain, "note.md", "v1").await;

    // A certificate nobody vouches for is refused, and named as the problem.
    let stranger = Device::start().await;
    let (status, body) = stranger.connect(&remote.url, ADMIN).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["error"]["code"], "error-server-tls", "{body}");
    // Plain http to the same port is not a way around it.
    let (_, body) = stranger.connect(&remote.url.replace("https://", "http://"), ADMIN).await;
    assert_ne!(body["connected"], true, "{body}");

    // With the certificate trusted: requests and the event stream both go
    // through TLS. The cable is in the middle, as any network equipment.
    let cable = Proxy::start(remote.addr).await;
    let secure = cable.url.replace("http://", "https://");
    let device = Device::start_trusting(vec![certificate]).await;
    let (status, state) = device.connect(&secure, ADMIN).await;
    assert_eq!(status, StatusCode::OK, "{state}");
    assert_eq!(state["server_url"], secure);
    converged(&remote, &brain, "agency", &[&device]).await;

    // A change on the server arrives through the stream, long before the
    // periodic poll could notice it.
    let started = Instant::now();
    remote.put(&brain, "note.md", "v2, pushed by the server").await;
    eventually("the change to arrive over wss", || async {
        device.read("agency", "note.md").as_deref() == Some("v2, pushed by the server")
    })
    .await;
    assert!(started.elapsed().as_secs() < 20);
    // Relayed requests use the same trust.
    assert_eq!(device.get("/users").await.0, StatusCode::OK);
    device.write("agency", "local.md", "written here");
    converged(&remote, &brain, "agency", &[&device]).await;

    // The stream reconnects over TLS after a cut, and catches up.
    cable.set_online(false);
    // Reports what the engine says instead when it never gets there.
    let deadline = Instant::now() + std::time::Duration::from_secs(15);
    loop {
        let sync = device.state().await["sync"].clone();
        if sync["status"] == "offline" {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the device never reported being offline: {sync}\ncable: {}",
            cable.report()
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    remote.put(&brain, "while-away.md", "written during the cut").await;
    cable.set_online(true);
    let tree = converged(&remote, &brain, "agency", &[&device]).await;
    assert_eq!(tree.len(), 3);
    remote.put(&brain, "after.md", "after the reconnection").await;
    eventually("the stream to deliver again", || async { device.read("agency", "after.md").is_some() }).await;
    assert_eq!(device.state().await["sync"]["error"], json!(null));
}
