# Project Ground Truth

What estafette is, where its documents live, how it is judged. Paths are from the repository root; `spec:<n>` is a line of `spec/blueprint.md`.

## The product

- What it is for, since the beginning: agents in containers of their own, some on a person's own machine beside them, with estafette as the way between them all. A session in a fresh container, handed a key and an invitation, is the first case that a change is held against.
- One executable in `core/`: messaging between agents across machines and harnesses, over iroh. Of the blueprint, Part 1 is the primitive, Part 2 the decisions, Part 3 the implementation (spec:444-1078); where Part 3 is silent, Part 2 rules (spec:448). What was built otherwise since stands in `docs/architecture_log.md`, entry by entry. Vocabulary: spec 2.2 and 3.1.
- Beside it: `bridges/claude/`, the plugin for Claude Code; `bridges/pi/`, the extension for pi; `bridges/keeper/`, `estafette-keeper`, which keeps networks, members and keys in files; `bridges/peers/`, the skill by which a society of agents takes estafette as its transport. The program in `core/` opens no file that says who somebody is.
- Invariants I1-I7 (spec:110-118) are not open to revision.

## Where things live

| what | path |
|---|---|
| the blueprint, and the pages of what was decided after it | `spec/` |
| how the core changed, and why; older entries by their dates | `docs/architecture_log.md`, `docs/architecture_log/` |
| what the system is and does, with the figures measured on it | `docs/capabilities.md`, `docs/measurements.yaml` |
| the rules for whoever changes it | `docs/conventions.md` |
| the Rust standard: toolchain, lint table, panic and trait rules | `docs/reference/rust-bootstrap.md` |
| the lab for tests between machines | `docs/reference/lab.md`, `.claude/skills/run-hetzner-lab/SKILL.md`, `just/remote.just` |
| every task | `justfile` and its modules under `just/` (`just --list --list-submodules`) |
| what a person reads | `README.md`, `guide/README.md`, `CHANGELOG.md` |
| two patched crates; what was changed in each, and why, stands in the log | `vendor/` |
| the shape of these records | `.claude/memento.yaml`, `.claude/memento-map.md` |

Numbers of commits and of GitHub runs that the log, the facts and the measurements give for a version up to 0.7.1 come from the project's first repository, which is not public. The commits were given their present numbers; those of the runs, and the few of commits that changed records alone, lead nowhere.

## Evaluation protocol

- Gate: `just check` runs the light gate, then the installer's test, then the heavy gate, on toolchain 1.99.1 (`rust-toolchain.toml`). Light (`just check-light`): `cargo fmt --all -- --check`, then the refusal of a sleep in test code, then that of a file in `core/` that says who somebody is (`gate::no-identity-files`), then `cargo clippy --all-targets -- -D warnings` without and with the `relay` feature, then clippy over the programs alone in both builds, refusing a read of the environment past the one list of `core/trace/src/environment.rs` (`gate::clippy-environment`). Heavy (`just check-heavy`): every test of the workspace with `estafette/relay` once by cargo-nextest, each in a process of its own (`gate::test`), then the audit (`gate::audit`, `cargo audit`, which reads each crate in `vendor/` as the registry's), under a lock that lets one whole run go at a time on the machine, leaving an evidence file.
- On GitHub `ci.yml` runs the same gate in parts on every push to `main` and `integration/**` and every pull request that changes more than records (`gate::test-part`, `gate::test-parts-hold-every-test`; `check-light`, `check-installer`, `gate::audit`, `gate::check-bridges`), `macos.yml` the same on macOS for `main` and `gate-on-macos/**`, `records.yml` `just records`. `.pre-commit-config.yaml` runs the light gate at every commit that changes the Cargo workspace and `just records` at every commit that changes records, not at push.
- Without a toolchain at hand, `just at-github <recipe> <arguments>` runs a recipe there on the worktree's committed and staged files.
- Acceptance: the 28 tests of spec 3.15 (spec:1029-1056) and the 19 prohibitions of 3.16 (spec:1060-1078). Tests 3, 15, and 22-28 need a second machine.

## Known limits that were accepted

A surviving host blocked 62-87 s on paths by a relay alone; the deaf rule silent while host records keep arriving; symmetric NAT, CGNAT, and networks that block UDP never met. Deferred by design: spec:440. Nobody watches upstream releases: the pins and `[patch.crates-io]` of spec 2.12 stay, except a pin that a RustSec advisory forces up.
