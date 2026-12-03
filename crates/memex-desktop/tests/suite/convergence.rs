use crate::common::*;
use reqwest::StatusCode;
use serde_json::json;
use std::collections::BTreeSet;
use std::time::Duration;

/// Small deterministic generator (xorshift), so a failing seed replays the
/// same sequence of operations.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn pick<'a, T>(&mut self, items: &'a [T]) -> Option<&'a T> {
        if items.is_empty() {
            None
        } else {
            Some(&items[self.below(items.len())])
        }
    }
}

const DIRS: &[&str] = &["", "Notes/", "Notes/deep/", "Clients/"];

fn tokens(text: &str) -> Vec<String> {
    text.split("<<")
        .skip(1)
        .filter_map(|rest| rest.split_once(">>"))
        .map(|(t, _)| format!("<<{t}>>"))
        .collect()
}

/// Interleaves edits, renames and deletes on two desktops (through their
/// interface and on disk) and on the server, with each desktop losing its
/// connection at random. At rest, the three trees must be identical and
/// every piece of content ever written must still exist somewhere: in a
/// current file, in a conflict copy or in the server's history.
async fn converges(seed: u64, steps: usize) {
    let remote = Remote::start().await;
    let brain = remote.brain("Agency").await;
    let cables = [Proxy::start(remote.addr).await, Proxy::start(remote.addr).await];
    let devices =
        [Device::connected(&cables[0].url, ADMIN).await, Device::connected(&cables[1].url, ADMIN).await];
    let mut online = [true, true];
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut counter = 0;
    let mut written: BTreeSet<String> = BTreeSet::new();
    // Content a device removed itself (deleting or overwriting a file it
    // could see) is not a sync loss when it had not been synced yet.
    let mut excused: BTreeSet<String> = BTreeSet::new();
    let mut fresh = |written: &mut BTreeSet<String>| {
        counter += 1;
        let token = format!("<<{seed}-{counter}>>");
        written.insert(token.clone());
        token
    };

    for step in 0..steps {
        let who = rng.below(3);
        let op = rng.below(12);
        println!("step {step}: who {who} op {op}");
        if who < 2 {
            let device = &devices[who];
            let existing: Vec<String> = device.tree("agency").into_keys().collect();
            match op {
                // A new file on disk, under a name nobody else uses.
                0 | 1 => {
                    let token = fresh(&mut written);
                    let path = format!("{}d{who}-{step}.md", DIRS[rng.below(DIRS.len())]);
                    println!("  {token} at {path} by {who}");
                    device.write("agency", &path, format!("{token}\n"));
                }
                // A new or replaced file through the interface.
                2 => {
                    let ext = if rng.below(3) == 0 { "bin" } else { "md" };
                    let path = format!("{}f{}.{ext}", DIRS[rng.below(DIRS.len())], rng.below(10));
                    if let Some(old) = device.api_get(&brain, &path).await {
                        excused.extend(tokens(&old));
                    }
                    let token = fresh(&mut written);
                    println!("  {token} at {path} by {who}");
                    assert_eq!(device.api_put(&brain, &path, &format!("{token}\n")).await, StatusCode::OK);
                }
                // An edit that keeps what was there.
                3..=5 => {
                    if let Some(path) = rng.pick(&existing).filter(|p| p.ends_with(".md")) {
                        if let Some(old) = device.api_get(&brain, path).await {
                            let token = fresh(&mut written);
                            println!("  {token} at {path} by {who}");
                            let text = if rng.below(2) == 0 {
                                format!("{old}{token}\n")
                            } else {
                                format!("{token}\n{old}")
                            };
                            assert_eq!(device.api_put(&brain, path, &text).await, StatusCode::OK);
                        }
                    }
                }
                6 => {
                    if let Some(path) = rng.pick(&existing) {
                        if let Some(old) = device.api_get(&brain, path).await {
                            excused.extend(tokens(&old));
                            let url = device.api(&format!("/brains/{brain}/files/{path}"));
                            device.http.delete(url).send().await.unwrap();
                        }
                    }
                }
                7 => {
                    if let Some(path) = rng.pick(&existing) {
                        let ext = path.rsplit('.').next().unwrap();
                        let to = format!("{}r{}.{ext}", DIRS[rng.below(DIRS.len())], rng.below(10));
                        device.post(&format!("/brains/{brain}/move"), json!({"from": path, "to": to})).await;
                    }
                }
                // The connection drops, or comes back.
                8 => {
                    online[who] = !online[who];
                    cables[who].set_online(online[who]);
                }
                _ => {}
            }
        } else {
            let existing: Vec<String> = remote.tree(&brain).into_keys().collect();
            match op {
                0..=2 => {
                    let token = fresh(&mut written);
                    let path = format!("{}f{}.md", DIRS[rng.below(DIRS.len())], rng.below(10));
                    println!("  {token} at {path} by {who}");
                    // A write racing with a delete of the same file can be
                    // answered with an error by the server; whether it was
                    // recorded is then unknown, so it proves nothing.
                    let url = remote.api(&format!("/brains/{brain}/files/{path}"));
                    let res = remote.admin.put(url).body(format!("{token}\n")).send().await.unwrap();
                    if res.status() != StatusCode::OK {
                        excused.insert(token);
                    }
                }
                3 => {
                    if let Some(path) = rng.pick(&existing) {
                        // A device may have deleted it in the meantime.
                        let url = remote.api(&format!("/brains/{brain}/files/{path}"));
                        remote.admin.delete(url).send().await.unwrap();
                    }
                }
                4 => {
                    if let Some(path) = rng.pick(&existing) {
                        let ext = path.rsplit('.').next().unwrap();
                        let to = format!("{}s{}.{ext}", DIRS[rng.below(DIRS.len())], rng.below(10));
                        let url = remote.api(&format!("/brains/{brain}/move"));
                        remote.admin.post(url).json(&json!({"from": path, "to": to})).send().await.unwrap();
                    }
                }
                _ => {}
            }
        }
        // Let passes start and overlap with the next operations.
        tokio::time::sleep(Duration::from_millis(rng.below(30) as u64)).await;
    }

    for cable in &cables {
        cable.set_online(true);
    }
    let tree = converged(&remote, &brain, "agency", &[&devices[0], &devices[1]]).await;

    // Quiescence: nothing more is exchanged once everyone agrees.
    let changes = remote.log(&brain).len();
    for device in &devices {
        device.desktop().sync_now().await;
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(remote.log(&brain).len(), changes, "seed {seed}: changes keep flowing");
    assert_eq!(converged(&remote, &brain, "agency", &[&devices[0], &devices[1]]).await, tree);

    let mut surviving: BTreeSet<String> = BTreeSet::new();
    for path in tree.keys() {
        surviving.extend(tokens(&devices[0].read("agency", path).unwrap_or_default()));
    }
    let admin =
        memex_auth::accounts::first_party(&remote.svc.store.list_users().unwrap()[0], memex_core::Via::Web);
    for change in remote.svc.store.changes_since(&brain, 0, 1_000_000).unwrap() {
        if let Some(hash) = &change.hash {
            let bytes = remote.svc.read_by_hash(&admin, &brain, &change.path, hash).unwrap();
            surviving.extend(tokens(&String::from_utf8_lossy(&bytes)));
        }
    }
    let lost: Vec<&String> =
        written.iter().filter(|t| !surviving.contains(*t) && !excused.contains(*t)).collect();
    assert!(lost.is_empty(), "seed {seed}: content lost: {lost:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn random_histories_converge_seed_1() {
    converges(1, 200).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn random_histories_converge_seed_2() {
    converges(2, 200).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn random_histories_converge_seed_3() {
    converges(3, 200).await;
}
