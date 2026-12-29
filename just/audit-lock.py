"""Audit the workspace lock with each patched crate standing as the release it was published as."""
import re
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

REPOSITORY_ROOT = Path(__file__).resolve().parent.parent
REGISTRY_SOURCE = 'source = "registry+https://github.com/rust-lang/crates.io-index"\n'


def restore_registry_source(lock: str, crate: str) -> str:
    """Give the crate's lock entry the registry source that its path patch took away."""
    entry = rf'(name = "{re.escape(crate)}"\nversion = "[^"]+"\n)'
    restored, count = re.subn(entry, lambda found: found[1] + REGISTRY_SOURCE, lock)
    if count != 1:
        sys.exit(f'{crate}: {count} entries in Cargo.lock, one expected')
    return restored


def main() -> int:
    """Audit a scratch copy of the lock and return the audit's exit code."""
    lock = (REPOSITORY_ROOT / 'Cargo.lock').read_text()
    for crate in tomllib.loads((REPOSITORY_ROOT / 'Cargo.toml').read_text())['patch']['crates-io']:
        lock = restore_registry_source(lock, crate)
    with tempfile.TemporaryDirectory() as scratch:
        restored_lock = Path(scratch) / 'Cargo.lock'
        restored_lock.write_text(lock)
        return subprocess.run(('cargo', 'audit', '--file', str(restored_lock)), cwd=REPOSITORY_ROOT).returncode


if __name__ == '__main__':
    sys.exit(main())
