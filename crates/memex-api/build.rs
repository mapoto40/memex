//! Makes sure the directory embedded as the web UI exists, so the server
//! builds even before `cargo xtask ui` has been run.

use std::path::Path;

fn main() {
    let dist = Path::new(env!("CARGO_MANIFEST_DIR")).join("../memex-ui/dist");
    println!("cargo:rerun-if-changed={}", dist.display());
    if !dist.join("index.html").exists() {
        let _ = std::fs::create_dir_all(&dist);
        let _ = std::fs::write(
            dist.join("index.html"),
            "<!doctype html><meta charset=utf-8><title>Memex</title>\
             <body style=\"font-family:sans-serif;background:#111;color:#ddd;padding:3rem\">\
             <h1>Memex</h1><p>The web UI has not been built. Run <code>cargo xtask ui</code>, \
             then rebuild the server.</p>",
        );
    }
}
