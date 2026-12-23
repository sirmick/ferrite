# Contributing to Ferrite

Thanks for your interest. This guide is the short version — the long
version lives in `docs/`, which you should skim at least once (the file
list is in the [README](README.md#documentation)).

## Before you start

- Read [`docs/00-context.md`](docs/00-context.md) and
  [`docs/01-architecture.md`](docs/01-architecture.md) so you know what
  Ferrite is trying to be.
- Follow [`docs/06-build.md`](docs/06-build.md) to get a local dev
  environment up. It covers prereqs (SoapySDR, Rust, pnpm), udev rules,
  SDRPlay, and the daily dev loop.
- Look at [`docs/10-commits.md`](docs/10-commits.md) to see where the
  project currently is in its phase plan. Pick work that's in-phase; if
  you want to jump ahead, raise it in an issue first.

## Commit style

The project follows [Conventional Commits](https://www.conventionalcommits.org/)
with a small set of types: `feat`, `fix`, `chore`, `docs`, `test`,
`refactor`, `build`, `ci`. Scope is optional but encouraged —
`feat(server): …`, `chore(blocks): …`.

Two rules carry most of the weight (see [D16](docs/09-decisions.md#d16--conventional-commits-green-at-every-commit)):

- **Every commit green.** `cargo check/test/clippy` and
  `pnpm -r lint/check/test` all pass at every commit, not just at the
  tip of a branch. Bisect depends on this.
- **One conceptual change per commit.** If a diff can be split into
  "add a thing" + "use the thing," make it two commits. PRs may contain
  multiple commits.

Tests land with the code they test. No committed `TODO` comments —
either do it, file an issue, or delete it.

## Pre-commit hooks

Installed automatically by `pnpm install` (the root `prepare` script
runs `lefthook install`). On commit, the hook runs in ~2.5 seconds:

| check       | tool                           | gated on           |
|-------------|--------------------------------|--------------------|
| formatting  | `cargo fmt --check`            | `*.rs` staged      |
| lint/format | `pnpm -r lint`                 | TS/JSON/MD/etc.    |
| typecheck   | `pnpm -r check`                | `*.{ts,svelte}`    |

Clippy and the workspace test suites are left to CI — too slow for a
pre-commit budget. Configuration lives in [`lefthook.yml`](lefthook.yml).

If the hook blocks a commit, fix the issue and re-commit. Never use
`--no-verify` to bypass it; that turns a five-second feedback loop into
a seven-minute CI round trip for everyone downstream.

## Local checks

After [building](README.md#build-and-run), run
[`./scripts/ci-local.sh`](scripts/ci-local.sh) for the local suite.
Pass step names for a shorter loop. Check that each requested step
actually ran in the console output. Logs go to `.run/ci-<step>.log`.

| Change | Focused check |
| --- | --- |
| Native Rust | `./scripts/ci-local.sh fmt clippy test` |
| DSP shared with the browser | `./scripts/ci-local.sh release wasmcheck wasmbuild web` |
| Web only, with current WASM artifacts | `./scripts/ci-local.sh web` |
| Decoder replay, one example | `FERRITE_FIXTURES=ft8-ft8 ./scripts/ci-local.sh fixtures` |

For replay, fetch the [fixture](README.md#decode-a-recording) first.
Check the `replayed:` line in `.run/ci-fixtures.log` for the selected
directory name. Missing files and Git LFS pointers are skipped. Voice
fixtures also require the Sherpa sidecar. See the
[mode proof format](tests/modes/README.md) for expectations and capture rules.

The hosted [Rust](.github/workflows/rust.yml) and
[web](.github/workflows/web.yml) jobs use different coverage from the
local script. In particular, the web job checks generated artifacts and
runs workspace lint and type checks. The [analysis job](.github/workflows/analysis.yml)
checks the Python implementation against shared reference data.

## Pull requests

- **Small, focused.** Big PRs stall. If your branch has grown past
  ~400 lines of diff, look for a clean split point.
- **Green at every commit**, not just the last one. If you need to
  rebase to fix mid-branch breakage, do so before pushing for review.
- **Describe the why, not the what.** The diff shows what; the
  description should say why it's worth landing.
- **Link the commit-plan item** it addresses if there is one
  (`closes #36`, or `advances docs/10-commits.md item 36`).

Reviewers look for: does this match the design in `docs/`? Is the test
coverage honest? Are there committed `TODO`s or placeholder
implementations? Are new files in the right workspace?

## Adding a new block

Follow [Decimator](blocks/src/decimator.rs) for a Rust block. Expose
the module in [lib.rs](blocks/src/lib.rs), use `#[ferrite_blocks_macros::ferrite_block]`
and check the [registry tests](blocks/src/registry.rs), including the
required [block notes](docs/13-ai-notes-migration.md). Keep the registered name and ports consistent
with the presets in [flowgraphs/](flowgraphs/).

Test for two common failures in `process` implementations.

- A [ring write](runtime/src/typed_ring.rs) can expose only a short
  contiguous tail even when the ring has plenty of free space. Waiting
  for a full batch can stall audio permanently. Preserve partial work
  across calls and report the exact samples consumed and produced.
  Test a short destination and a full one with the same input, as in
  [RealF32Resamp](blocks/src/real_resamp.rs).
- Keep writes and state changes outside `debug_assert!` and
  `debug_assert_eq!`. A write inside an assertion once disappeared in
  release builds. Execute the write first, then assert on the result
  and test observable output in release mode.

## Adding a test IQ sample

Test captures live under `samples/` with a filename convention
(`<mode>_<freq>mhz_iq-<fmt>.wav`) and a per-file JSON sidecar. See
[`samples/README.md`](samples/README.md) for the rules — attribution
and licence metadata are mandatory.

## Where to ask questions

Open a GitHub Discussion for design questions, an issue for concrete
bugs or feature requests. Don't open a PR for anything non-trivial
without prior discussion — it's faster for everyone to align on the
approach before the code is written.
