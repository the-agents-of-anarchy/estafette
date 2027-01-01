# Conventions

## commit & merge

### linear-integration
when    integrating any branch into another
do      rebase onto the target, then fast-forward; rebase a branch that was cut from an older commit before it is reviewed
never   a merge commit; a rewritten or force-pushed main
why     Linear history on every branch.
ground  ruling 2026-10-23

### commits
when    committing or configuring pre-commit
do      write one line, `type(scope): subject`, of at most ten words; bump the version in the same commit as the change it describes; let every pre-commit hook run; configure pre-commit with `trailing-whitespace`, `end-of-file-fixer`, `check-yaml`, `check-added-large-files`, `check-light` (`just check-light`) on commits that change the Cargo workspace and `records` (`just records`) on commits that change records, each by its hook's `files` pattern
never   a version bump in a commit of its own; `--no-verify` or any other skipped hook
why     A version points at its content; a hook that is skipped once is no gate.
ground  rulings 2026-10-23 and 2026-11-13

## code

### compiler-strict
when    configuring lints or writing Rust
do      set `unsafe_code = "forbid"` in `[workspace.lints.rust]`; name every variant in a match on a closed enum, so a new variant breaks the build; treat rust-analyzer diagnostics as errors and read them through the LSP before moving on
never   a silent wildcard arm; ship anything a layer (rust-analyzer, clippy, tests, CI) rejects
why     No lint in the table enforces these two.
ground  ruling 2026-10-23

### interfaces-and-refusals
when    designing a function, type, refusal, error or configuration field
do      deep module with required parameters; one predicate per question; discriminate in the type; refuse before any side effect, naming the narrowed input set in the message; have code read every configuration field, or delete the field; refuse unknown keys (`deny_unknown_fields`); refuse a misconfigured network or storage dependency at config load (shape, secrets) or at construction (a reachability probe on its own deadline); print an anticipated failure, a typed error meant for whoever ran the command, as its message alone
never   an unverifiable universal claim in user-facing text; a field nothing reads; discover a misconfiguration at first use; admit a std or I/O error to the anticipated set to silence a backtrace
why     A field nothing reads misleads; a misconfiguration found late hangs before it fails.
ground  ruling 2026-10-23
except  unknown keys of a card, which the binary ignores (spec:580); a host or relay spec 3.15 lets be dead (tests 23, 25), which is not refused

### file-paths-and-writes
when    code needs a file path, writes a large artifact, or skips work because one exists
do      derive every file path from the base directories of spec 3.3 through one module; write a temp file and rename it over the final name; guard on the final name alone
never   a hardcoded path; a flag naming a path the configuration already determines; trust existence or `stat`
why     A truncated file passes an existence guard.
ground  ruling 2026-10-23
except  `--cards-dir` and `ESTAFETTE_CARDS_DIR`, which spec:534 requires

### console-output
when    writing to the console, writing help, or checking a configuration value or rendered string
do      result on stdout, run record (logs, progress, failures) on stderr, both through the CLI layer's streams; state in help what the command does, reads, produces and refuses; judge help and values by rendering or loading them
never   a failure on stdout; `print!` or `println!` beneath the CLI layer; grep source for what the reader meets
why     On the MCP stdio pipe stdout is the protocol; source holds what never renders and omits what clap synthesizes.
ground  ruling 2026-10-23

### build-configuration
when    configuring the workspace or the release build
do      once the workspace holds more than one package, share one version through `[workspace.package]` and `version.workspace = true`; release build: `[profile.release]` with `strip = true`, `lto = "thin"`, `panic = "abort"`; for thin LTO on macOS add `rustflags = ["-C", "link-arg=-Wl,-ld_classic"]` under `[target.aarch64-apple-darwin]` in `.cargo/config.toml`
why     Spec:351 versions the packages together; `panic = "abort"` fits the no-panic stance; Apple ld asserts on thin LTO.
ground  ruling 2026-10-23

### dependency-safety
when    gating, patching or installing dependencies and tools
do      run `cargo audit` in the gate and in CI; clear an advisory by raising the dependency to a release that fixes it, a pinned one included, and record the raise as a change entry; pin the version of every tool the gate or a recipe calls that is not a project dependency; run a patched crate's own test suite before adding or keeping its `[patch.crates-io]` entry; install cargo tools with `cargo binstall`
never   an ignored advisory, whatever its reason; an unpinned tool in the gate; a patch whose own suite was not run; `cargo install`
why     Public repository; spec D48 already chose crates by RUSTSEC advisory; an unpinned tool changes the gate under the same commit.
ground  rulings 2026-10-23 and 2026-11-09

## reviewing & tests

### gate-discipline
when    running a gate, calling a suite green, integrating, or claiming a change done
do      run the light gate (docs/ground-truth.md) at every commit, by hook; let GitHub's run be the heavy gate, once at a change's final head and once where it stands on its target, on macOS too for a release; run the tests of what you touched by name; read the ignored-test list; fix the code where a gate or a lint fails; claim done only with runnable code, passing tests and committed files; treat a failing test as a bug until shown otherwise
never   a subset in place of the heavy gate; weaken an assertion, narrow a search, delete a test, silence a lint, edit lint configuration or widen an ignore list to pass a gate; blame the machine; whole runs side by side on one machine
why     A gate passed by suppression measures nothing; the relay compiles only under its feature; whole runs side by side failed tests on time bounds.
ground  rulings 2026-10-23, 2026-11-13 and 2026-12-27

### tests-that-discriminate
when    writing a test or pinning a fix
do      revert each fix and require the named test to fail; pick values where every plausible wrong field disagrees with the right one; probe values, not only absences; seed by loop index; reach the real condition through the real command; gate a unit that depends on a real network or process on a real run, reported verbatim; name in each test the spec section or spec 3.15 test number it proves
never   accept a pin you only reasoned about; convenient values; a seed from a hash or iteration order randomized per process (`RandomState`, `HashMap`); construct the error and assert the handler; merge such a unit on mocked evidence
why     Weak fixtures let mutations survive.
ground  ruling 2026-10-23

### todo-stubs-uncommitted
when    designing signatures
do      stub bodies with `todo!()`; remove every one before the commit
never   count a `todo!()` in an uncommitted tree as a fault
why     The tdd skill's stub step meets `todo = "deny"`, which the gate applies on commit.
ground  ruling 2026-10-23

### developer-tooling
when    changing developer tooling (`just` recipes, scripts, CI workflows)
do      verify it by running it
never   tests for developer scripts
why     People read a script's output; nothing in the product imports it.
ground  rulings 2026-10-23 and 2026-10-28

### no-sleep-in-tests
when    writing or changing a test, or reviewing one
do      wait on the condition the test needs, bounded, failing with the condition's name; where time itself must pass, drive a clock the test controls or wait on the event that time produces; replace a sleep met in a test that is being changed
never   a sleep of any kind in a test, fixed or computed (`std::thread::sleep`, `tokio::time::sleep`, a shell `sleep` in a test script); a wait that passes silently when its bound runs out
why     A sleep guesses a duration; it hides what the test waits for and passes or fails by machine load, as the lab runs showed.
ground  ruling 2026-11-11

### no-trials-beside-older-versions
when    testing, reviewing or releasing before 1.0.0
do      try one version alone; test that it goes on with an older one's files; have the changelog say what both sides need
never   a trial or a finding beside an older version
why     Until 1.0.0 a version may break with the one before.
ground  ruling 2026-12-29
