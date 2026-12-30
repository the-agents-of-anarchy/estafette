"""One scratch machine for link-card tests, on the real estafette-keeper binary."""

import os
import stat
import subprocess
from pathlib import Path

PEERS = Path(__file__).resolve().parent.parent
LINK_CARD = PEERS / "skills" / "transport" / "scripts" / "link-card"
BASH = "/bin/bash"
OUTPUT_LINE_LIMIT = 3
BASE_PATH = "/usr/bin:/bin"
RUN_LIMIT_SECONDS = 30
KEEPER = "estafette-keeper"

CARD_TEXT = """member: anna
focus: "review: the card format"
writes:
  - /a/path
  - this card
"""


class Machine:
    """One scratch machine: its own HOME and XDG directories, a society root, and the real keeper on PATH."""

    def __init__(self, base: Path, keeper: Path):
        self.base = base
        self.home = base / "home"
        self.bin = base / "bin"
        self.stubs = base / "stubs"
        self.tmp = base / "tmp"
        for directory in (self.home, self.bin, self.stubs, self.tmp):
            directory.mkdir(parents=True)
        (self.bin / KEEPER).symlink_to(keeper)
        self.members = self.home / "society" / "members"
        self.members.mkdir(parents=True)

    def env(self, **extra):
        return {
            "HOME": str(self.home),
            "XDG_DATA_HOME": str(self.home / "data"),
            "XDG_CONFIG_HOME": str(self.home / "config"),
            "XDG_STATE_HOME": str(self.home / "state"),
            "XDG_RUNTIME_DIR": str(self.home / "run"),
            "TMPDIR": str(self.tmp),
            "PATH": f"{self.stubs}:{self.bin}:{BASE_PATH}",
            **extra,
        }

    def run(self, *command, **env_extra):
        """Run one command on the scratch machine."""
        return subprocess.run(
            [str(word) for word in command], capture_output=True, text=True, env=self.env(**env_extra), timeout=RUN_LIMIT_SECONDS,
        )

    def keeper(self, *arguments):
        """Ask the real keeper, and return what it printed."""
        completed = self.run(self.bin / KEEPER, *arguments)
        assert completed.returncode == 0, completed.stderr
        return completed.stdout

    def card(self, member="anna", text=CARD_TEXT):
        path = self.members / f"{member}.yaml"
        path.write_text(text)
        path.chmod(0o644)
        return path

    def link(self, *arguments, returncode=0, **env_extra):
        completed = self.run(LINK_CARD, *arguments, **env_extra)
        said = (completed.stdout + completed.stderr).splitlines()
        if returncode is not None:
            assert completed.returncode == returncode, said
            assert 1 <= len(said) <= OUTPUT_LINE_LIMIT, said
        return completed

    def snapshot(self):
        """Every file and link under HOME: content or target, modification time, mode and inode."""
        found = {}
        for path in sorted(self.home.rglob("*")):
            facts = path.lstat()
            if path.is_symlink():
                content = os.readlink(path)
            elif stat.S_ISREG(facts.st_mode):
                content = path.read_bytes()
            else:
                content = None
            mtime = None if path.is_dir() else facts.st_mtime_ns
            found[str(path)] = (content, mtime, facts.st_mode, facts.st_ino)
        return found
