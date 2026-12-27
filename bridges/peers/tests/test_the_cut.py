import json
import os
import re
import subprocess
from pathlib import Path

import pytest

PEERS = Path(__file__).resolve().parent.parent
REPOSITORY = PEERS.parent.parent
SKILL = PEERS / "skills" / "transport"
CLAUDE_CODE_BRIDGE = PEERS.parent / "claude"
CLAUDE_CODE_PLUGIN = CLAUDE_CODE_BRIDGE / "plugin"

A_HARNESS_NAME = re.compile(r"claude|codex|cursor|gemini|opencode|\bpi\b", re.IGNORECASE)
A_SOCIETY_NAME = re.compile(r"societ|agents of anarchy|(?<![\w-])peers:[a-z]|peers? (?:protocol|plugin|skill)|member card|(?<!the-)agents-of-anarchy", re.IGNORECASE)
A_QUOTED_PHRASE = re.compile(r'"([^"]+)"')
MEMBERS_OPENING = "For a member of the peer society"
MEMBERS_PHRASES = ["open the estafette transport", "link my member card", "show your calling card", "read a member's calling card"]
MEMBERS_CALL = "a peers skill calling for the skill `transport`"
JOINING = "join"


def files_standing_in(folder):
    """Return the files that stand in the folder, leaving out what a link in it leads to."""
    files = [Path(parent, name) for parent, _, names in os.walk(folder) for name in names]
    return [file for file in files if not file.is_symlink()]


def files_git_knows(folder):
    """Return the files under the folder that git tracks or has staged, leaving out links."""
    listed = subprocess.run(["git", "-C", str(REPOSITORY), "ls-files", "-z", "--", str(folder)], check=True, capture_output=True, text=True)
    files = [REPOSITORY / name for name in listed.stdout.split("\0") if name]
    return [file for file in files if file.is_file() and not file.is_symlink()]


def harness_bridges():
    """Return each directory beside `peers` that holds a file git knows."""
    beside = {PEERS.parent / file.relative_to(PEERS.parent).parts[0] for file in files_git_knows(PEERS.parent)}
    return sorted(beside - {PEERS})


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


def test_the_claude_code_bridge_is_among_the_bridges_read():
    assert CLAUDE_CODE_BRIDGE in harness_bridges()


@pytest.mark.parametrize("bridge", harness_bridges(), ids=lambda bridge: bridge.name)
def test_no_file_of_a_harness_bridge_names_the_society(bridge):
    files = files_git_knows(bridge)
    assert files, f"no file stands in {bridge}"
    assert not lines_naming(A_SOCIETY_NAME, files)
