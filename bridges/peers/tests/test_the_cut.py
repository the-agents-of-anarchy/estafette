import json
import os
import re
from pathlib import Path

import pytest

PEERS = Path(__file__).resolve().parent.parent
REPOSITORY = PEERS.parent.parent
SKILL = PEERS / "skills" / "transport"
CLAUDE_CODE_BRIDGE = PEERS.parent / "claude"
CLAUDE_CODE_PLUGIN = CLAUDE_CODE_BRIDGE / "plugin"
HARNESS_BRIDGES = sorted(folder for folder in PEERS.parent.iterdir() if folder.is_dir() and folder != PEERS)

A_HARNESS_NAME = re.compile(r"claude|codex|cursor|gemini|opencode|\bpi\b", re.IGNORECASE)
A_SOCIETY_NAME = re.compile(r"societ|agents of anarchy|(?<![\w-])peers:[a-z]|peers? (?:protocol|plugin|skill)|member card|(?<!the-)agents-of-anarchy", re.IGNORECASE)
A_QUOTED_PHRASE = re.compile(r'"([^"]+)"')
MEMBERS_OPENING = "For a member of the peer society"
MEMBERS_PHRASES = ["open the estafette transport", "link my card"]
MEMBERS_CALL = "a peers skill calling for the skill `transport`"
JOINING = "join"


def files_standing_in(folder):
    """Return the files that stand in the folder, leaving out what a link in it leads to."""
    files = [Path(parent, name) for parent, _, names in os.walk(folder) for name in names]
    return [file for file in files if not file.is_symlink()]


def lines_naming(name, files):
    """Return each line of the files that holds the name, with its file and line number."""
    return [
        f"{file}:{number}: {line}"
        for file in files
        for number, line in enumerate(file.read_text(errors="replace").splitlines(), 1)
        if name.search(line)
    ]


def test_no_file_of_the_skill_names_a_harness():
    files = files_standing_in(SKILL)
    assert files, f"no file stands in {SKILL}"
    assert not lines_naming(A_HARNESS_NAME, files)


def test_the_skill_offers_itself_to_a_member_of_the_society_alone():
    frontmatter = (SKILL / "SKILL.md").read_text().split("---\n")[1]
    description = " ".join(frontmatter.split("description: >\n")[1].split())
    assert description.startswith(MEMBERS_OPENING)
    assert A_QUOTED_PHRASE.findall(description) == MEMBERS_PHRASES
    assert MEMBERS_CALL in description
    assert JOINING not in description.lower()


def test_the_claude_code_plugin_takes_the_skill_in_without_a_copy():
    taken = CLAUDE_CODE_PLUGIN / "skills" / SKILL.name
    assert taken.is_symlink(), f"{taken} is no link to the skill"
    assert not os.path.isabs(os.readlink(taken))
    assert taken.resolve() == SKILL


def test_the_claude_code_plugin_depends_on_no_other_plugin():
    plugin = json.loads((CLAUDE_CODE_PLUGIN / ".claude-plugin" / "plugin.json").read_text())
    marketplace = json.loads((REPOSITORY / ".claude-plugin" / "marketplace.json").read_text())
    assert not [entry for entry in [plugin, *marketplace["plugins"]] if "dependencies" in entry]


@pytest.mark.parametrize("bridge", HARNESS_BRIDGES, ids=lambda bridge: bridge.name)
def test_no_file_of_a_harness_bridge_names_the_society(bridge):
    files = files_standing_in(bridge)
    assert files, f"no file stands in {bridge}"
    assert not lines_naming(A_SOCIETY_NAME, files)
