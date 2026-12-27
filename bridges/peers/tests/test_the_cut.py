import os
import re
from pathlib import Path

PEERS = Path(__file__).resolve().parent.parent
SKILL = PEERS / "skills" / "transport"
CLAUDE_CODE_PLUGIN = PEERS.parent / "claude" / "plugin"

A_HARNESS_NAME = re.compile(r"claude|codex|cursor|gemini|opencode|\bpi\b", re.IGNORECASE)


def lines_naming(name, files):
    """Return each line of the files that holds the name, with its file and line number."""
    return [
        f"{file}:{number}: {line}"
        for file in files
        for number, line in enumerate(file.read_text(errors="replace").splitlines(), 1)
        if name.search(line)
    ]


def test_the_skill_and_its_script_name_no_harness():
    assert not lines_naming(A_HARNESS_NAME, [SKILL / "SKILL.md", SKILL / "scripts" / "link-card"])


def test_the_claude_code_plugin_takes_the_skill_in_without_a_copy():
    taken = CLAUDE_CODE_PLUGIN / "skills" / SKILL.name
    assert taken.is_symlink(), f"{taken} is no link to the skill"
    assert not os.path.isabs(os.readlink(taken))
    assert taken.resolve() == SKILL
