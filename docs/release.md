# Releasing Memex (maintainer guide)

Releases are built and published by `.github/workflows/release.yml` when a
tag `vX.Y.Z` is pushed. Each release contains, for `x86_64` and `aarch64`:

```
memex-<version>-<arch>-unknown-linux-musl.tar.gz           static binary + LICENSE
memex-<version>-<arch>-unknown-linux-musl.tar.gz.sha256    checked by install.sh
memex-<version>-<arch>-unknown-linux-musl.tar.gz.minisig   checked by the self-updater
install.sh
```

These names are a contract: `install.sh` and the self-updater
(`crates/memex-cli/src/update.rs`) both build them from the version and the
architecture. The archive must contain an executable named `memex`
(`packaging/package.sh` produces it).

## One-time setup: the signing key

Installed instances only accept updates signed with the private key matching
the public key compiled into them. Until this is done, builds embed a
placeholder and refuse every update.

1. Install [minisign](https://jedisct1.github.io/minisign/) on a machine you
   trust (`apt install minisign`, `brew install minisign`).
2. Generate the key pair, with a strong password:

   ```sh
   minisign -G -p memex-release.pub -s memex-release.key
   ```

3. Put the **public** key in the code. `memex-release.pub` has two lines; the
   second one (56 characters, starts with `RW`) goes into the constant at the
   top of `crates/memex-cli/src/update.rs`:

   ```rust
   pub const UPDATE_PUBLIC_KEY: &str = "RWQ…";
   ```

   Commit this. Also paste the key here, so that people can verify downloads
   by hand:

   ```
   Memex release public key: (not generated yet)
   ```

4. Add two repository secrets (Settings → Secrets and variables → Actions):

   | Secret | Value |
   | --- | --- |
   | `MINISIGN_SECRET_KEY` | The whole content of `memex-release.key` (both lines). |
   | `MINISIGN_PASSWORD` | The password chosen at step 2. Leave unset only if the key was generated without one (`minisign -G -W`). |

5. Store `memex-release.key` and its password offline, in two places. Remove
   the file from the machine it was generated on.

The release workflow verifies every signature it makes against the key found
in `update.rs` and fails if they do not match (wrong secret, or placeholder
still in place), so a release that instances could not install is never
published.

### If the key is lost or leaked

There is no remote way to change the key trusted by installed instances:
they trust what is compiled into them.

- **Planned rotation** (you still have the old key): generate a new pair,
  put the new public key in `update.rs`, and publish that release signed with
  the **old** key (keep the old secret in place for this one release). Then
  switch the secrets to the new key. Instances that skip the transition
  release cannot update by themselves anymore.
- **Lost key, or instances that missed the transition**: users reinstall the
  binary with `install.sh` (which checks the SHA-256, not the signature);
  data and configuration are kept. Announce it in the release notes.
- **Leaked key**: rotate immediately as above and tell users to update. Until
  they do, someone who can also tamper with their downloads could feed them a
  malicious update.

## Cutting a release

1. Make sure `main` is green.
2. Set the version in the root `Cargo.toml` (`[workspace.package] version`),
   run `cargo build` so that `Cargo.lock` follows, and commit.
3. Tag and push:

   ```sh
   git tag v0.2.0
   git push origin main v0.2.0
   ```

4. The workflow then:
   - checks that the tag matches the crate version;
   - builds the web UI (`cargo xtask ui`), embedded in the binary;
   - cross-compiles static musl binaries with `cargo zigbuild`, and checks
     they are static and (for x86_64) that `memex --version` answers;
   - packages them with `packaging/package.sh` (archive + `.sha256`);
   - signs each archive with minisign and verifies the signatures;
   - creates the GitHub release with all files, `install.sh`, and generated
     notes.
5. Edit the release notes if needed. Mention database migrations and
   anything administrators must do.

Instances in `auto` mode install the release within six hours; instances in
`notify` mode tell their administrators. There is no staged rollout: test
before tagging. Pre-release tags (`v0.3.0-rc.1`) are published as normal
releases by the workflow; mark them as pre-release on GitHub right away (the
"latest release" feed used by instances ignores pre-releases), or do not
push such tags.

### Database migrations

Migrations run automatically when the new version starts, and Memex takes a
backup before every self-update. A release that changes the schema cannot be
rolled back by swapping the binary alone (see `docs/updates.md`), so say so
in the notes.

## Building a release by hand

```sh
cargo xtask ui
pip install cargo-zigbuild
rustup target add x86_64-unknown-linux-musl
cargo zigbuild --release --locked --target x86_64-unknown-linux-musl -p memex-cli
packaging/package.sh target/x86_64-unknown-linux-musl/release/memex 0.2.0 x86_64-unknown-linux-musl dist
minisign -S -s memex-release.key -m dist/memex-0.2.0-x86_64-unknown-linux-musl.tar.gz
```

To try an installer or an update against local files, without GitHub:

```sh
MEMEX_VERSION=0.2.0 MEMEX_DOWNLOAD_URL=file://$PWD/dist MEMEX_PREFIX=/tmp/memex-test MEMEX_NO_RUN=1 sh install.sh
MEMEX_UPDATE_URL=http://127.0.0.1:8000/latest.json memex update --check   # a JSON file shaped like the GitHub "latest release" answer
```
