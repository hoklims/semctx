# Working on Semctx

Read [CONTRIBUTING.md](CONTRIBUTING.md) before changing this repository.

## Branches and delivery

- Keep independent changes in separate PRs against `main`.
- For dependent changes, follow the [stacked PR workflow](docs/contributing/stacked-prs.md).
  Use git-spice for the stack and `gh` for checks and exact-head merges.
- Give each stack one dedicated worktree and one author. Preserve unrelated work.
- Check the clone's setup before using git-spice. Run it from the worktree directory.
- For owner-requested maintenance and the Rust migration, follow the
  [solo-maintainer authorization](docs/contributing/solo-maintainer.md). It covers public
  development, affected checks, bounded corrections, branching, PR publication and normal
  merges within the requested task. Do not ask for confirmation at each step or PR.
- Merge from the bottom into `main` after the selected checks pass on the exact head, then
  restack, republish and obtain fresh checks before the next merge. Never bypass branch
  protection or another author's ownership. Release and deployment need separate authority.
- Report the stack's PR links, current stage, check results and any blocker.

## Rust builds across parallel worktrees

- All Cargo builds in a worktree share `<worktree>/target.noindex` via `.cargo/config.toml`
  (Spotlight-excluded on macOS, `build.jobs = 6`, `profile.dev` `debug = 0`, dependency
  `opt-level = 1`, `sha2` `opt-level = 3`).
- Scope local commands to the affected manifest and package rather than rebuilding everything:
  `cargo test --manifest-path rust/app/Cargo.toml --locked` or
  `cargo test --manifest-path rust/<crate>/Cargo.toml -p <package> --locked`.
- Use the single canonical Clippy invocation everywhere so flags never invalidate fingerprints:
  `cargo clippy --manifest-path <manifest> --locked --all-targets -- -D warnings`.
- New macOS APFS worktrees can be Copy-on-Write seeded from a sibling worktree via
  `bun run worktree:setup` (or `bun run rust:seed`), and stale artifacts pruned via
  `bun run rust:prune` (`tools/gates` subcommands `seed-target` and `prune-target`, built in
  `${SEMCTX_STATE_DIR:-~/.semctx/state}/xtask-target` so they never lock `target.noindex`; also
  available via `cargo xtask`).
- Override switches (wrapper is automatically inactive when `CI` is set):
  `SEMCTX_SEED_TARGET=0`, `SEMCTX_SCCACHE=0`, `SEMCTX_RUSTC_SLOTS=0` (default `8`),
  `SEMCTX_STATE_DIR` (default `~/.semctx/state`), `CARGO_BUILD_JOBS`, `RUSTC_WRAPPER=""`.
- See [docs/contributing/rust-gates.md](docs/contributing/rust-gates.md) for full details.
