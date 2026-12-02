# Releasing Memex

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

## Signing key

Installed instances only accept updates signed with the private key matching
the public key compiled into them: the `UPDATE_PUBLIC_KEY` constant in
`crates/memex-cli/src/update.rs`.

No release key has been published yet. The constant holds a placeholder, and
a build that embeds it refuses every update.

The key is a [minisign](https://jedisct1.github.io/minisign/) pair
(`minisign -G -p memex-release.pub -s memex-release.key`):

- **Public key.** The second line of the `.pub` file (56 characters, starting
  with `RW`) is the value of `UPDATE_PUBLIC_KEY`. The constant must stay on
  one line: the release workflow reads it with `sed`. Once a key exists it is
  also listed in this section, so downloads can be verified by hand.
- **Secret key.** The release workflow reads it from two repository secrets:

  | Secret | Value |
  | --- | --- |
  | `MINISIGN_SECRET_KEY` | The whole content of the secret key file (both lines). |
  | `MINISIGN_PASSWORD` | The key's password. Unset only for a key generated without one (`minisign -G -W`). |

  The only other copies are kept offline.

The release workflow verifies every signature it makes against the key found
in `update.rs` and fails if they do not match (wrong secret, or placeholder
still in place), so a release that instances could not install is never
published.

### Key rotation and loss

There is no remote way to change the key trusted by installed instances:
they trust what is compiled into them.

- **Planned rotation** (the old key is still available): generate a new
  pair, put the new public key in `update.rs`, and publish that release
  signed with the **old** key (keep the old secret in place for this one
  release). Then switch the secrets to the new key. Instances that skip the
  transition release cannot update by themselves anymore.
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
`notify` mode tell their administrators. There is no staged rollout: a tag
reaches every instance. Pre-release tags (`v0.3.0-rc.1`) are published as
normal releases by the workflow; mark them as pre-release on GitHub right
away (the "latest release" feed used by instances ignores pre-releases), or
do not push such tags.

### Database migrations

Migrations run automatically when the new version starts, and Memex takes a
backup before every self-update. A release that changes the schema cannot be
rolled back by swapping the binary alone (see [updates.md](updates.md)), so
say so in the notes.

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
