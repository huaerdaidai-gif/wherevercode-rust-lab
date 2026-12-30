# RustSec advisory audit

Date: 2026-12-30. Baseline: rust-lab `main`
`17a2d11c2fa182c1d5fbb5fd273b852317faba57`. Scope: the Rust sandbox
workspace only; nothing here graduates into the product repo, and
real-device / real-shell verification is NOT_RUN.

## Why

`docs/unsafe-dependency-audit.md` gates hand-written unsafe code and
the two direct external dependencies (`uniffi` 0.28, `camino` 1), and
states plainly that a transitive audit is still owed. This change
closes that item for known-vulnerability advisories: the full
resolved dependency graph (70 packages at baseline, almost all of
them transitive through `uniffi`) is checked against the RustSec
advisory database on every push, every pull request, and weekly on
the default branch, so a newly published advisory against an
unchanged graph surfaces without waiting for a code change.

## Gate

The `audit` job in `.github/workflows/rust.yml`:

1. Resolves the newest compatible dependency graph
   (`cargo generate-lockfile`; `Cargo.lock` is gitignored in this
   lab, so this is the same graph CI builds).
2. Runs `cargo audit` (installed prebuilt via
   `taiki-e/install-action`, no new workspace dependency, so the
   direct-dependency audit gate is unaffected).

`cargo audit` exits non-zero on any known **vulnerability**
advisory, which fails the job. **Unmaintained** and **notice**
advisories are printed as warnings and do not fail the job; they
are triaged by bumping or replacing the crate, not by silencing.

## Ignore policy

`.cargo/audit.toml` starts with an empty ignore list. An advisory
may be added there only with, in the same commit:

- the advisory ID (`RUSTSEC-YYYY-NNNN`),
- why it does not affect this workspace (e.g. the vulnerable code
  path is not reachable, or the crate is build-time only), and
- a re-check date no more than 90 days out.

An ignore without those three is a review blocker. Ignoring a
vulnerability that is reachable from shipped code is never
acceptable; bump the dependency instead.

## Honest scope

- This is a known-advisory check, not a code audit: it says nothing
  about vulnerabilities without a RustSec entry, and nothing about
  licenses. A license/bans/sources pass (`cargo-deny`) remains
  possible future work before any crate graduates out of this lab.
- The one duplicated crate in the baseline graph is `syn`
  (2.0.119 + 3.0.12, both build-time proc-macro support pulled in
  transitively); deduplication is tracked separately and is not
  claimed here.
- Real-device verification: NOT_RUN.
