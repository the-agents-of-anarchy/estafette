set shell := ["bash", "-euo", "pipefail", "-c"]
set working-directory := '..'

heavy_evidence_script := source_directory() + '/heavy-evidence.py'
repository_root := justfile_directory()

[doc("Run the vendored iroh-gossip crate's own tests and lints on a scratch copy built at the versions the workspace Cargo.lock resolves; takes the heavy gate's machine-wide lock, prints the iroh, tokio and noq versions it ran with and every test result line, and exits nonzero on a failed test, a lint error, or a version that differs from the workspace lock; the tree and the crate's own lock stay untouched; no other recipe calls it")]
[group('verify')]
gossip-suite:
    #!/usr/bin/env -S python3 -I
    import importlib.util
    import os
    import shutil
    import subprocess
    import sys
    import tempfile
    import tomllib
    from pathlib import Path

    REPOSITORY_ROOT = Path({{ quote(repository_root) }})
    HEAVY_EVIDENCE_SCRIPT = Path({{ quote(heavy_evidence_script) }})
    VENDORED_CRATE = REPOSITORY_ROOT / 'vendor' / 'iroh-gossip'
    WORKSPACE_LOCK = REPOSITORY_ROOT / 'Cargo.lock'
    SCRATCH_ROOT = REPOSITORY_ROOT / 'target' / 'vendored-gossip-suite'
    SHARED_BUILD_DIRECTORY = SCRATCH_ROOT / 'build'
    CRATE_FEATURES = 'test-utils'
    LOCKED_PACKAGES = ('iroh', 'tokio', 'noq')
    STEPS = {
        'tests': ('cargo', 'test', '--features', CRATE_FEATURES),
        'format': ('cargo', 'fmt', '--check'),
        'lints': ('cargo', 'clippy', '--all-targets', '--features', CRATE_FEATURES),
    }


    def load_heavy_gate_lock():
        """Load the module that holds the heavy gate's machine-wide lock."""
        specification = importlib.util.spec_from_file_location('heavy_evidence', HEAVY_EVIDENCE_SCRIPT)
        module = importlib.util.module_from_spec(specification)
        specification.loader.exec_module(module)
        return module


    def make_scratch_copy_with_workspace_lock() -> Path:
        """Copy the vendored crate into a fresh scratch directory with the workspace lock beside its manifest."""
        SCRATCH_ROOT.mkdir(parents=True, exist_ok=True)
        copy = Path(tempfile.mkdtemp(dir=SCRATCH_ROOT)) / VENDORED_CRATE.name
        shutil.copytree(VENDORED_CRATE, copy)
        shutil.copyfile(WORKSPACE_LOCK, copy / 'Cargo.lock')
        return copy


    def read_locked_versions(lock_path: Path) -> dict[str, list[str]]:
        """Read every locked version of each package the run is checked on."""
        packages = tomllib.loads(lock_path.read_text())['package']
        return {name: sorted(package['version'] for package in packages if package['name'] == name) for name in LOCKED_PACKAGES}


    def run_step(command, copy: Path) -> int:
        """Run one cargo command in the scratch copy, sharing the build directory, and return its exit code."""
        environment = {**os.environ, 'CARGO_TARGET_DIR': str(SHARED_BUILD_DIRECTORY)}
        return subprocess.run(command, cwd=copy, env=environment).returncode


    def main() -> int:
        """Run the steps under the heavy gate's lock, then print the versions run with, and return the first failing code."""
        heavy_gate = load_heavy_gate_lock()
        copy = make_scratch_copy_with_workspace_lock()
        with heavy_gate.hold_exclusive_lock(heavy_gate.HEAVY_GATE_LOCK_PATH, heavy_gate.render_holder_record):
            exit_codes = {name: run_step(command, copy) for name, command in STEPS.items()}
        versions_run_with = read_locked_versions(copy / 'Cargo.lock')
        versions_of_workspace = read_locked_versions(WORKSPACE_LOCK)
        for name in LOCKED_PACKAGES:
            print(f'{name} {" ".join(versions_run_with[name])} (workspace lock: {" ".join(versions_of_workspace[name])})')
        for name, code in exit_codes.items():
            print(f'{name}: exit {code}')
        versions_match = versions_run_with == versions_of_workspace
        if not versions_match:
            print('the versions run with differ from the workspace lock', file=sys.stderr)
        return next((code for code in exit_codes.values() if code), 0) or int(not versions_match)


    sys.exit(main())
