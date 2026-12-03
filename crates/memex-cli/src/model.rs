//! `memex model`: the embedding model behind semantic search.
//!
//! The model is a data directory (`<data_dir>/models/<id>/`), not part of
//! the binary. It comes from a local path (`--from`, for machines without
//! Internet access) or from the GitHub release this binary was built for.

use crate::ui::Ui;
use crate::util;
use anyhow::{anyhow, Context as _, Result};
use memex_embed::{install, Manifest};
use memex_service::semantic::{self, InstallState, ModelFetcher, SETTING_ENABLED, SETTING_MODEL};
use memex_store::Store;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Environment variable replacing the base URL the model archive is
/// downloaded from (a mirror; tests).
pub const MODEL_URL_ENV: &str = "MEMEX_MODEL_URL";
/// Upper bound for a model archive.
const MAX_ARCHIVE_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// A model is hundreds of megabytes: slow links need time.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(4 * 3600);

/// Subcommands of `memex model`.
#[derive(Debug, Clone, clap::Subcommand)]
pub enum ModelCommand {
    /// Show whether semantic search is on and which model is installed.
    Status,
    /// Install the embedding model and turn semantic search on.
    Install(ModelInstallArgs),
    /// Remove the model and turn semantic search off.
    Remove(ModelRemoveArgs),
}

#[derive(Debug, Clone, Default, clap::Args)]
pub struct ModelInstallArgs {
    /// Install from a model directory or a memex-model-*.tar.gz archive
    /// instead of downloading (works without Internet access).
    #[arg(long, value_name = "PATH")]
    pub from: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, clap::Args)]
pub struct ModelRemoveArgs {
    /// Also delete the vectors computed for the notes.
    #[arg(long)]
    pub purge: bool,
    /// Do not ask for confirmation.
    #[arg(long, short = 'y')]
    pub yes: bool,
}

/// Downloads assets of the release this binary belongs to.
pub struct ReleaseFetcher {
    base_url: String,
}

impl Default for ReleaseFetcher {
    fn default() -> Self {
        ReleaseFetcher::new()
    }
}

impl ReleaseFetcher {
    /// The release of the running version, or the base URL in
    /// [`MODEL_URL_ENV`] when set.
    pub fn new() -> ReleaseFetcher {
        let base_url = std::env::var(MODEL_URL_ENV)
            .ok()
            .map(|url| url.trim().trim_end_matches('/').to_string())
            .filter(|url| !url.is_empty())
            .unwrap_or_else(|| {
                // The model is published with every release, so the binary
                // and the model it pins always come from the same place.
                format!("https://github.com/{}/releases/download/v{}", crate::REPOSITORY, crate::VERSION)
            });
        ReleaseFetcher { base_url }
    }

    async fn download(
        &self,
        name: &str,
        dest: &Path,
        progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> Result<()> {
        let url = format!("{}/{name}", self.base_url);
        let client = crate::system::http_client(DOWNLOAD_TIMEOUT)?;
        let mut response = client.get(&url).send().await.with_context(|| format!("cannot download {url}"))?;
        if !response.status().is_success() {
            anyhow::bail!("cannot download {url}: HTTP {}", response.status());
        }
        let total = response.content_length();
        let mut file =
            std::fs::File::create(dest).with_context(|| format!("cannot write {}", dest.display()))?;
        let mut done = 0u64;
        progress(0, total);
        while let Some(chunk) = response.chunk().await.with_context(|| format!("cannot download {url}"))? {
            done += chunk.len() as u64;
            if done > MAX_ARCHIVE_BYTES {
                anyhow::bail!("cannot download {url}: larger than expected");
            }
            file.write_all(&chunk).with_context(|| format!("cannot write {}", dest.display()))?;
            progress(done, total);
        }
        file.sync_all().with_context(|| format!("cannot write {}", dest.display()))?;
        Ok(())
    }
}

impl ModelFetcher for ReleaseFetcher {
    fn fetch(
        &self,
        name: &str,
        dest: &Path,
        progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> std::result::Result<(), String> {
        // Called from a plain thread (the server's installation thread or a
        // command), never from inside the server's async runtime.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("cannot start the download: {e}"))?;
        runtime.block_on(self.download(name, dest, progress)).map_err(|e| format!("{e:#}"))
    }
}

/// Id of the model the instance uses.
fn active_model_id(store: &Store) -> String {
    store
        .get_setting(SETTING_MODEL)
        .ok()
        .flatten()
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| memex_embed::DEFAULT_MODEL_ID.to_string())
}

fn enabled(store: &Store) -> bool {
    matches!(store.get_setting(SETTING_ENABLED), Ok(Some(v)) if v == "true")
}

/// What `memex status` and `memex model status` know about semantic search.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelStatus {
    pub enabled: bool,
    /// The installed model, or the one that would be installed.
    pub model: Manifest,
    pub installed: bool,
    pub notes: usize,
    pub chunks: usize,
}

/// Reads the state from the database and the model directory.
pub fn status(store: &Store, data_dir: &Path) -> ModelStatus {
    let id = active_model_id(store);
    let found = install::installed(&data_dir.join("models"), &id);
    let installed = found.is_some();
    let model = found.unwrap_or_else(|| memex_embed::default_model().clone());
    let (notes, chunks) = store.embedding_counts(&model.id).unwrap_or_default();
    ModelStatus { enabled: enabled(store), model, installed, notes, chunks }
}

/// The line about semantic search in `memex status`.
pub fn status_line(status: &ModelStatus, ui: Ui) -> String {
    match (status.enabled, status.installed) {
        (false, _) => ui.t("cli-status-semantic-off"),
        (true, false) => ui.t("cli-status-semantic-no-model"),
        (true, true) => ui.ta(
            "cli-status-semantic-on",
            &[("model", &status.model.id), ("notes", &status.notes.to_string())],
        ),
    }
}

/// `memex model status`.
pub fn print_status(ui: Ui, store: &Store, data_dir: &Path) {
    let status = status(store, data_dir);
    ui.say(if status.enabled { "cli-model-status-enabled" } else { "cli-model-status-disabled" });
    ui.say_args(
        "cli-model-status-model",
        &[
            ("name", &status.model.name),
            ("dimensions", &status.model.dimensions.to_string()),
            ("size", &util::human_size(status.model.size_bytes())),
            ("license", &status.model.license),
        ],
    );
    if status.installed {
        let dir = install::model_dir(&data_dir.join("models"), &status.model.id);
        ui.say_args("cli-model-status-installed", &[("path", &dir.to_string_lossy())]);
    } else {
        ui.say("cli-model-status-missing");
    }
    ui.say_args(
        "cli-model-status-index",
        &[("notes", &status.notes.to_string()), ("chunks", &status.chunks.to_string())],
    );
}

/// `memex model install`: from `--from`, or from the release.
pub fn install_model(ui: Ui, store: &Store, data_dir: &Path, args: &ModelInstallArgs) -> Result<()> {
    let models_dir = data_dir.join("models");
    let manifest = match &args.from {
        Some(source) => {
            if !source.exists() {
                anyhow::bail!(ui.ta("cli-error-model-source", &[("path", &source.to_string_lossy())]));
            }
            ui.say("cli-model-install-verifying");
            install::install(source, &models_dir, None).map_err(|e| anyhow!(e))?
        }
        None => {
            let pinned = memex_embed::default_model();
            ui.say_args(
                "cli-model-install-downloading",
                &[("name", &pinned.name), ("size", &util::human_size(pinned.size_bytes()))],
            );
            // One line per ten percent: readable in a terminal and in a log.
            let mut last_step = 0u32;
            let mut verifying = false;
            let mut on_step = |state: InstallState, fraction: Option<f32>| match state {
                InstallState::Downloading => {
                    let step = fraction.map_or(0, |f| (f * 10.0) as u32);
                    if step > last_step {
                        last_step = step;
                        ui.say_args("cli-model-install-progress", &[("percent", &(step * 10).to_string())]);
                    }
                }
                InstallState::Verifying if !verifying => {
                    verifying = true;
                    ui.say("cli-model-install-verifying");
                }
                _ => {}
            };
            semantic::install_published(&ReleaseFetcher::new(), &models_dir, pinned, &mut on_step)
                .map_err(|e| anyhow!(ui.ta("cli-error-model-install", &[("error", &e)])))?
        }
    };
    store.set_setting(SETTING_MODEL, &manifest.id)?;
    store.set_setting(SETTING_ENABLED, "true")?;
    let dir = install::model_dir(&models_dir, &manifest.id);
    ui.say_args("cli-model-install-done", &[("id", &manifest.id), ("path", &dir.to_string_lossy())]);
    ui.say_args(
        "cli-model-install-license",
        &[("license", &manifest.license), ("attribution", &manifest.attribution)],
    );
    ui.say("cli-model-install-enabled");
    Ok(())
}

/// `memex model remove`. Returns false when no model was installed.
pub fn remove_model(ui: Ui, store: &Store, data_dir: &Path, purge: bool) -> Result<bool> {
    let models_dir = data_dir.join("models");
    let id = active_model_id(store);
    let removed = install::remove(&models_dir, &id).map_err(|e| anyhow!(e))?;
    store.set_setting(SETTING_ENABLED, "false")?;
    store.delete_setting(SETTING_MODEL)?;
    if removed {
        ui.say("cli-model-remove-done");
    } else {
        ui.say("cli-model-remove-none");
    }
    if purge {
        let chunks = store.purge_embeddings()?;
        ui.say_args("cli-model-remove-purged", &[("chunks", &chunks.to_string())]);
    } else if store.embedding_counts(&id).map(|(_, chunks)| chunks > 0).unwrap_or(false) {
        ui.say("cli-model-remove-kept");
    }
    Ok(removed)
}
