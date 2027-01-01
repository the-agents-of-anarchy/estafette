# estafette

@docs/ground-truth.md
@docs/conventions.md

## Condition

estafette carries messages and files between agents, each in a session of its own, across machines and harnesses. This page and the two it loads hold for everybody who changes it, a person or an agent; how you work is yours.

## Session start

Nothing has to run. `just --list --list-submodules` names every task; `docs/ground-truth.md` says where things live.

## Goals

None is stated here. What estafette is for stands in `docs/ground-truth.md`.

## Prime directives

- Where a rule, a gate, a check or a record admits a stricter and a more lenient reading, take the stricter. Ground: ruling, 2026-10-23.
- `spec/blueprint.md` is never edited. Where the build departs from it, the departure gets its entry in `docs/architecture_log.md`, with what the blueprint fixed, what holds instead, and why. Ground: ruling, 2026-10-23.
- The invariants I1 to I7 of the blueprint (spec:110-118) are not open to revision. Ground: ruling, 2026-10-23.
- A commit that changes source passes `just check-light`, one that changes records `just records`, by the hook; no hook is skipped. Ground: rulings, 2026-10-23 and 2026-11-13.
- Every task runs through `just` and its modules; a command used twice becomes a recipe. Ground: ruling, 2026-10-23.
- An advisory raises a dependency and is never ignored; the other pins and the patches in `vendor/` stay until somebody shows why not. Ground: rulings, 2026-10-23 and 2026-11-09.
- No test server stands idle: list before creating, take it down the moment its run ends. Ground: ruling, 2026-11-10.

## Pointers

- Record map: `.claude/memento-map.md`.
- On need: `docs/capabilities.md` (what the system is and does), `docs/architecture_log.md` (how its core changed, and why), `spec/` (the blueprint and the decided pages), `guide/README.md` (how a person uses it).
