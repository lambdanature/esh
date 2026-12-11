## Development Tooling
- Install Rust release, see https://rust-lang.org/tools/install/
- Read the `Makefile` (for your safety)
- Run `make tools` to install the pinned Rust toolchain and cargo tools
- Read the `.git-pre-commit-template`, then run `make init-git` to activate

### Tool versions
Local builds and CI use the same versions, so a check that passes locally
also passes in CI:
- **Rust:** `channel` in `rust-toolchain.toml`. `rustup` and `cargo` pick
  it up on their own, in this folder and in CI.
- **Cargo tools** (nextest, audit, tarpaulin, msrv, outdated): the
  `tool-versions` file, one `crate@version` per line. `make tools` and CI
  both read it.
- **GitHub Actions:** each `uses:` in `.github/workflows/` names a full
  commit ID, with the version it belongs to in a comment
  (`actions/checkout@<commit> # v7.0.1`). A tag can be moved to other code;
  a commit ID can't. Dependabot (`.github/dependabot.yml`) checks them
  weekly and opens a PR that bumps both the commit ID and the comment.
- **MSRV:** `rust-version` in `Cargo.toml`. The MSRV checks (the
  pre-commit hook's `cargo check --all-targets` and `cargo msrv verify`)
  build with that version, not with the pinned one.

Nothing moves on its own, so bump the versions by hand, for example once
per Rust release (every six weeks) or when a tool has a fix you need:
1. Change `channel` in `rust-toolchain.toml` and/or the versions in
   `tool-versions`. `cargo search cargo-nextest` shows a tool's newest
   version. Actions usually arrive as a Dependabot PR; to bump one by
   hand, look up the commit of the release tag with
   `gh api repos/OWNER/REPO/commits/TAG --jq .sha` and update both the
   commit ID and the comment, in every workflow that uses it.
2. Run `make tools`, then `make precommit`, and fix what a newer clippy
   now flags.
3. Commit the bump on its own, with the fixes, in its own PR.

### Setting up a Windows Build Host
- Install newest PowerShell: `winget install --id Microsoft.PowerShell --source winget`
- Install GNU Make (Windows: `winget install ezwinports.make`)
- Install Clang (Windows: `winget install LLVM.LLVM`). The installer doesn't
  add it to `PATH`, so add "C:\Program Files\LLVM\bin" yourself. Without it
  `make tools` fails to build `cargo-msrv` (its `ring` dependency needs Clang)
- Install the MSRV toolchain for your machine, for example
  `rustup toolchain install 1.95.0-aarch64-pc-windows-msvc` on ARM Windows or
  `1.95.0-x86_64-pc-windows-msvc` on Intel/AMD. The MSRV check needs it

## Release Checklist
- [ ] `cargo upgrade --verbose` and manually upgrade any semver incompatible dependencies
- [ ] Check the `Cargo.lock` diff: `cargo upgrade` also updates the lock file and can bring in a second `windows-sys` (see #64). If it does, `git checkout Cargo.lock` and let `cargo build` lock only what changed
- [ ] `cargo fix --allow-staged`
- [ ] `cargo clippy`, if sensible then `cargo clippy --fix --lib -p esh`
- [ ] `make coverage`, and bring test coverage up to level
- [ ] `make test`
- [ ] `make precommit`
- [ ] Change version in Cargo.toml and esh-version/Cargo.toml to release version (remove `-dev`), also in esh's `esh-version` dependency
- [ ] Tag and release on github.com
- [ ] `cargo package -p esh --list` ships only what the `include` list in `Cargo.toml` names
- [ ] `cargo publish --dry-run --workspace` checks both crates together, before `esh-version` is on crates.io
- [ ] `cargo publish -p esh-version` first (esh depends on it), then `cargo publish -p esh`
- [ ] Change both versions (and the dependency) to the next -dev version
