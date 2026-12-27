"""One scratch machine for link-card tests, on the real estafette binary."""

import os
import shutil
import subprocess
from pathlib import Path

PEERS = Path(__file__).resolve().parent.parent
LINK_CARD = PEERS / "skills" / "transport" / "scripts" / "link-card"
BASH = "/bin/bash"
OUTPUT_LINE_LIMIT = 3
BASE_PATH = "/usr/bin:/bin"
RUN_LIMIT_SECONDS = 30

CARD_TEXT = """member: anna
focus: "review: the card format"
writes:
  - /a/path
  - this card
"""


class Machine:
    """One scratch machine: its own HOME and XDG directories, a society root, and the real estafette on PATH."""

    def __init__(self, base: Path, program: Path):
        self.base = base
        self.home = base / "home"
        self.bin = base / "bin"
        self.stubs = base / "stubs"
        self.tmp = base / "tmp"
        for directory in (self.home, self.bin, self.stubs, self.tmp):
            directory.mkdir(parents=True)
        (self.bin / "estafette").symlink_to(program)
        self.data = self.home / "data"
        self.config = self.home / "config"
        self.cards = self.data / "estafette" / "cards"
        self.members = self.home / "society" / "members"
        self.members.mkdir(parents=True)

    def env(self, **extra):
        return {
            "HOME": str(self.home),
            "XDG_DATA_HOME": str(self.data),
            "XDG_CONFIG_HOME": str(self.config),
            "XDG_STATE_HOME": str(self.home / "state"),
            "XDG_RUNTIME_DIR": str(self.home / "run"),
            "TMPDIR": str(self.tmp),
            "PATH": f"{self.stubs}:{self.bin}:{BASE_PATH}",
            **extra,
        }

    def estafette(self, *arguments):
        return subprocess.run(
            [str(self.bin / "estafette"), *map(str, arguments)], capture_output=True, text=True, env=self.env(),
            timeout=RUN_LIMIT_SECONDS,
        )

    def card(self, member="anna", text=CARD_TEXT):
        path = self.members / f"{member}.yaml"
        path.write_text(text)
        path.chmod(0o644)
        return path

    def create_identity(self, member="anna", network="lab", handle=None):
        self.configure(network)
        created = self.estafette("create-card", network, member, handle or member)
        assert created.returncode == 0, created.stderr
        return created.stdout.strip()

    def configure(self, network="lab"):
        """Write the file by which estafette knows a network, and return its path."""
        for directory in (self.config, self.config / "estafette", self.config / "estafette" / "networks"):
            directory.mkdir(mode=0o700, exist_ok=True)
        file = self.config / "estafette" / "networks" / f"{network}.toml"
        file.write_text("")
        return file

    def network(self, name="lab"):
        self.configure(name)
        self.data.mkdir(exist_ok=True)
        for directory in (self.cards.parent, self.cards, self.cards / name):
            directory.mkdir(mode=0o700, exist_ok=True)
        return directory

    def entry(self, member="anna", network="lab"):
        return self.cards / network / f"{member}.yaml"

    def key(self, member="anna", network="lab"):
        return self.cards / network / f"{member}.key"

    def link(self, *arguments, returncode=0, **env_extra):
        completed = subprocess.run(
            [BASH, str(LINK_CARD), *map(str, arguments)],
            capture_output=True, text=True, env=self.env(**env_extra), timeout=RUN_LIMIT_SECONDS,
        )
        said = (completed.stdout + completed.stderr).splitlines()
        if returncode is not None:
            assert completed.returncode == returncode, said
            assert 1 <= len(said) <= OUTPUT_LINE_LIMIT, said
        return completed

    def reads(self, card_path, member="anna", network="lab"):
        """Return the line estafette lists for this card judged alone, or None when it refuses it."""
        alone = self.base / "judge"
        shutil.rmtree(alone, ignore_errors=True)
        (alone / network).mkdir(parents=True)
        (alone / network / f"{member}.yaml").write_bytes(Path(card_path).read_bytes())
        listed = self.estafette("list-cards", network, "--cards-dir", alone)
        return listed.stdout.strip().split("\t") if listed.returncode == 0 else None

    def snapshot(self):
        """Every file and link under the society root and estafette's cards: kind, content or target, mtime, mode."""
        found = {}
        for top in (self.members, self.cards):
            for path in sorted(top.rglob("*")) if top.exists() else []:
                facts = path.lstat()
                if path.is_symlink():
                    content = os.readlink(path)
                elif path.is_dir():
                    content = None
                else:
                    content = path.read_bytes()
                mtime = None if path.is_dir() else facts.st_mtime_ns
                found[str(path)] = (content, mtime, facts.st_mode, facts.st_ino)
        return found
