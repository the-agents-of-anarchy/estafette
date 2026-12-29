"""Run one vendored crate's own tests, format check and lints on a scratch copy built at the versions of the workspace lock."""
import argparse
import importlib.util
import os
import shutil
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path
from types import ModuleType
from typing import Mapping, Sequence

REPOSITORY_ROOT = Path(__file__).resolve().parent.parent
HEAVY_EVIDENCE_SCRIPT = Path(__file__).resolve().with_name('heavy-evidence.py')
WORKSPACE_MANIFEST = REPOSITORY_ROOT / 'Cargo.toml'
WORKSPACE_LOCK = REPOSITORY_ROOT / 'Cargo.lock'
BUILD_ROOT = REPOSITORY_ROOT / 'target'
LOCKED_PACKAGES = ('iroh', 'tokio', 'noq')


def load_heavy_gate_lock() -> ModuleType:
    """Load the module that holds the heavy gate's machine-wide lock."""
    specification = importlib.util.spec_from_file_location('heavy_evidence', HEAVY_EVIDENCE_SCRIPT)
    module = importlib.util.module_from_spec(specification)
    specification.loader.exec_module(module)
    return module


def read_vendored_crates() -> Mapping[str, Path]:
    """Read from the workspace manifest where each crate that replaces a published one stands."""
    patches = tomllib.loads(WORKSPACE_MANIFEST.read_text())['patch']['crates-io']
    return {name: REPOSITORY_ROOT / patch['path'] for name, patch in patches.items()}


def render_workspace_of_its_own(manifest: str, other_crates: Mapping[str, Path]) -> str:
    """Render the manifest as the root of a workspace that takes the other vendored crates as the repository does."""
    workspace = '' if 'workspace' in tomllib.loads(manifest) else '\n[workspace]\n'
    patches = ''.join(f'{name} = {{ path = "{path}" }}\n' for name, path in other_crates.items())
    return f'{manifest}{workspace}\n[patch.crates-io]\n{patches}'


def make_scratch_copy(crate: str, vendored_crates: Mapping[str, Path], scratch_root: Path) -> Path:
    """Copy the vendored crate into a fresh scratch directory with the workspace lock beside its manifest."""
    scratch_root.mkdir(parents=True, exist_ok=True)
    copy = Path(tempfile.mkdtemp(dir=scratch_root)) / crate
    shutil.copytree(vendored_crates[crate], copy)
    shutil.copyfile(WORKSPACE_LOCK, copy / WORKSPACE_LOCK.name)
    manifest = copy / WORKSPACE_MANIFEST.name
    other_crates = {name: path for name, path in vendored_crates.items() if name != crate}
    manifest.write_text(render_workspace_of_its_own(manifest.read_text(), other_crates))
    return copy


def read_locked_versions(lock_path: Path) -> Mapping[str, Sequence[str]]:
    """Read every locked version of each package the run is checked on."""
    packages = tomllib.loads(lock_path.read_text())['package']
    return {name: sorted(package['version'] for package in packages if package['name'] == name) for name in LOCKED_PACKAGES}


def run_step(command: Sequence[str], copy: Path, build_directory: Path) -> int:
    """Run one cargo command in the scratch copy, sharing the build directory, and return its exit code."""
    environment = {**os.environ, 'CARGO_TARGET_DIR': str(build_directory)}
    return subprocess.run(command, cwd=copy, env=environment).returncode


def parse_arguments() -> argparse.Namespace:
    """Read the crate's name and the features its tests need."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('crate')
    parser.add_argument('features')
    return parser.parse_args()


def main() -> int:
    """Run the steps under the heavy gate's lock, then print the versions run with, and return the first failing code."""
    arguments = parse_arguments()
    steps = {
        'tests': ('cargo', 'test', '--features', arguments.features),
        'format': ('cargo', 'fmt', '--check'),
        'lints': ('cargo', 'clippy', '--all-targets', '--features', arguments.features),
    }
    heavy_gate = load_heavy_gate_lock()
    scratch_root = BUILD_ROOT / f'vendored-{arguments.crate}-suite'
    copy = make_scratch_copy(arguments.crate, read_vendored_crates(), scratch_root)
    with heavy_gate.hold_exclusive_lock(heavy_gate.HEAVY_GATE_LOCK_PATH, heavy_gate.render_holder_record):
        exit_codes = {name: run_step(command, copy, scratch_root / 'build') for name, command in steps.items()}
    versions_run_with = read_locked_versions(copy / WORKSPACE_LOCK.name)
    versions_of_workspace = read_locked_versions(WORKSPACE_LOCK)
    for name in LOCKED_PACKAGES:
        print(f'{name} {" ".join(versions_run_with[name])} (workspace lock: {" ".join(versions_of_workspace[name])})')
    for name, code in exit_codes.items():
        print(f'{name}: exit {code}')
    versions_match = versions_run_with == versions_of_workspace
    if not versions_match:
        print('the versions run with differ from the workspace lock', file=sys.stderr)
    return next((code for code in exit_codes.values() if code), 0) or int(not versions_match)


if __name__ == '__main__':
    sys.exit(main())
