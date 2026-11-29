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
- **MSRV:** `rust-version` in `Cargo.toml`. The MSRV checks (the
  pre-commit hook, `cargo msrv verify` and the MSRV CI job) build with that
  version, not with the pinned one.

Nothing moves on its own, so bump the versions by hand, for example once
per Rust release (every six weeks) or when a tool has a fix you need:
1. Change `channel` in `rust-toolchain.toml` and/or the versions in
   `tool-versions`. `cargo search cargo-nextest` shows a tool's newest
   version.
2. Run `make tools`, then `make precommit`, and fix what a newer clippy
   now flags.
3. Commit the bump on its own, with the fixes, in its own PR.

### Setting up a Windows Build Host
- Install newest PowerShell: `winget install --id Microsoft.PowerShell --source winget`
- Install GNU Make (Windows: `winget install ezwinports.make`)
- Install Clang (Windows: `winget install LLVM.LLVM`,
  don't forget to add "C:\Program Files\LLVM\bin" to the path)

## Release Checklist
- [ ] `cargo upgrade --verbose` and manually upgrade any semver incompatible dependencies
- [ ] `cargo fix --allow-staged`
- [ ] `cargo clippy`, if sensible then `cargo clippy --fix --lib -p esh`
- [ ] `make coverage`, and bring test coverage up to level
- [ ] `make test`
- [ ] `make precommit`
- [ ] Change version in Cargo.toml to release version (remove `-dev`)
- [ ] Tag and release on github.com
- [ ] `cargo publish --dry-run`, then `cargo publish`
- [ ] Change version in Cargo.toml to next -dev version
