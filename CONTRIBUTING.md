# Contributing to OxideJS

## Where to start

- [docs/ONBOARDING.md](docs/ONBOARDING.md): repository map and code entry points.
- [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md): setup, debugging, and change checklists.
- [docs/TESTING.md](docs/TESTING.md): nextest, test262, and ASan commands.
- [docs/commit-style.md](docs/commit-style.md): full commit message rules.

After cloning, run `bash scripts/setup_dev.sh` once to configure hooks and check tools.

## Git hooks

Keep the repository hooks installed by the setup script enabled; do not bypass them:

- **pre-commit**: rejects staged assistant/editor state files and profile artifacts; runs
  `scripts/check_public_docs.py`, validates the generated test matrix on Rust/manifest
  changes, checks `deny.toml` license coverage, verifies `Cargo.lock` with `cargo metadata
  --locked`, and runs `scripts/check_docs.sh` when codebase docs are present. For Rust
  changes it also runs `cargo fmt --all -- --check` and checks comments for banned markers
  and internal numbering. For manifest changes it checks dependency direction, restricts
  `anyhow` to the process boundaries (oxide_cli, oxide_engine, oxide_test262), and requires
  workspace lint inheritance.
- **commit-msg**: enforces the subject and body rules in
  [docs/commit-style.md](docs/commit-style.md).
- **pre-push**: rejects tracked assistant files, runs `python3 scripts/local_ci_gate.py
  --full` (the local counterpart of the CI build, clippy, test, docs, meta, and denial
  checks), and runs local roadmap checks when present.

## Focused changes and local checks

Keep each change focused and split unrelated work into separate commits. Update the owning
module page under [docs/architecture/](docs/architecture/README.md) when a contract or
pipeline step changes, and regenerate `docs/architecture/generated/deps.md` when workspace
dependencies change.

Before sending a change, run:

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo nextest run -p <affected crate>
python3 scripts/local_ci_gate.py --full
```

The local CI gate mirrors the CI jobs with `--locked` cargo commands; use `--base <rev>` to
limit the build, clippy, and test steps to the crates affected since that revision.

Run `scripts/asan_gate.sh` for changes touching session GC, allocation, native payload
boxes, unsafe pointer handling, or runtime reset paths. For test262 changes, run a narrow
path-filtered subset first and use supervised mode for full or `built-ins/` runs. The CI
test matrix is generated at run time by `scripts/gen_ci_test_jobs.py`; when adding or
renaming tests, run `python3 scripts/gen_ci_test_jobs.py --validate` to confirm every
test target exists and the groups cover all tests.

## Documentation

English is the primary documentation language; the only maintained Chinese document is
[docs/README-zh.md](docs/README-zh.md). Keep examples current, cite code by crate, file,
and symbol, and remove stale claims instead of keeping historical notes. CI runs
`python3 scripts/check_public_docs.py` for documentation changes and crate-manifest changes,
and skips the Rust build and test matrix when only documentation changes.

## Commit messages

All commits follow [docs/commit-style.md](docs/commit-style.md). In short:

- Subject: `<type>: <subject>` or `<type>!: <subject>` using one of 11 types (`feat`,
  `fix`, `docs`, `style`, `refactor`, `perf`, `test`, `build`, `ci`, `chore`, `revert`),
  no scope, imperative lowercase English, at most 50 characters, no period, and no vague
  wording such as `update`, `improve`, `misc`, or `tweak`.
- Body: required, English, wrapped at 72 columns, with one blank line between paragraphs.
  Use required sections (`feat`: Motivation/Design; `fix`: Problem/Root cause/Fix;
  `refactor`: Motivation/Change; `perf` requires measured Numbers). Plain types use one
  plain paragraph. No attribution or tool trailers.
- Footers: only allowed issue references, `BREAKING CHANGE:`, and required sign-off.
  Breaking changes need both `!` and a `BREAKING CHANGE:` footer.
- Version bumps are standalone commits with the exact subject
  `build: bump version to X.Y.Z`; the body lists release changes, with no mixed code edits.

## Pull requests

Open focused pull requests against `main`. Explain the problem, approach, and verification
you ran, link related issues, and note any breaking change and migration. Include
regression tests and documentation updates in the same change. CI runs formatting,
clippy, workspace build, and the generated test matrix for code changes.

## Security

Do not publish exploit details publicly before maintainers can respond. Report
vulnerabilities privately as described in
[docs/SECURITY.md](docs/SECURITY.md#reporting-vulnerabilities), including the affected
revision, build profile, reproduction steps, and impact.

## License

By contributing, you agree that your contributions are licensed under
[LICENSE](LICENSE) (MIT + NO CLAUDE License, MITNC-1.0).
