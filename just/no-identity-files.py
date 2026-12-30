"""Refuse a source of core that names a file which says who somebody is, or that takes leave to open a file outside the modules of what estafette writes and is handed by a path, printing each as file, line and line text, then their count, on standard error.

NAMES_BY_KIND is the list. It holds, for a network's file and its owner's key, for a card file and for the key beside a card, the places where these stand, their endings and their form, and the names of what reads and writes them today. WORDS_FREE_IN frees a few words of it in the files that say them of another thing. A leave is an expect, allow or warn of the lint clippy::disallowed_methods or of a group that holds it, wherever it stands among other lints; the ways to a file at a path that a source gives, which that lint refuses where no leave stands, are those of core/clippy.toml.

Not held: a path put together from pieces, and a name made later.
"""
import re
import subprocess
import sys
from pathlib import Path
from typing import Iterator, List, NamedTuple

REPOSITORY_ROOT = Path(__file__).resolve().parent.parent
SOURCES = ('core/src/*.rs', 'core/*/src/*.rs')
NAMES_BY_KIND = {
    "a network's file or its owner's key": re.compile(
        r'network_config_file|networks_directory|NETWORK_CONFIG_EXTENSION|NETWORKS_SUBDIRECTORY'
        r'|owner_key_file|OWNER_KEY_EXTENSION|OWNER_KEY_VARIABLE|CONFIG_HOME_VARIABLE|CONFIG_HOME_UNDER_HOME'
        r'|Variable::(?:OwnerKey|ConfigHome)\b'
        r'|XDG_CONFIG_HOME|ESTAFETTE_OWNER_KEY|"[^"\n]*(?:\.toml|owner\.key|\.config)\b|"toml"'
        r'|"(?:[^"\n]*/)?networks(?:/[^"\n]*)?"'
        r'|\b(?:KeptDirector(?:ies|iesError)|kept_directories|network_file|StandingNetworkFiles|try_lock_network_file'
        r'|NetworkFileError|OwnNetworkText|NetworkFilesystem|read_network_config|network_configured_by'
        r'|write_new_network_config|write_new_network_file|SessionOwnerKey|OwnerKeyWrite|owner_key|owner_key_verdict'
        r'|owner_key_from_a_file|owner_key_in_line|handed_owner_key|new_or_left_owner_key|write_owner_key'
        r'|remove_owner_key|remove_owner_key_after|show_owner_key|show_owner_key_command|show_owner_key_long_about'
        r'|SHOW_OWNER_KEY_ABOUT)\b'),
    'a card file': re.compile(
        r'\bcard_files?\b|CardFiles|cards_directory|CARDS_SUBDIRECTORY|CARDS_DIRECTORY|CARD_EXTENSION|CardRegistryReader'
        r'|CardsDirectory|cards-dir|ESTAFETTE_CARDS_DIR|(?i:yaml)|"yml"|\.yml\b'
        r'|"(?:[^"\n]*/)?cards(?:/(?![^"\n]*card\.md")[^"\n]*)?"'
        r'|\b(?:make_card|read_card|write_card|write_new_card|create_card|create_card_in_registry'
        r'|create_card_removing_files_with|card_path|card_files_in|card_files_of|files_of_cards|read_card_file'
        r'|describe_card_file|validate_card_file|CARD_FILE_MODE|RegistryCard|RegistryFailure|RegistryUnreadable'
        r'|REGISTRY_UNREAD|read_registry)\b'),
    'the key beside a card': re.compile(
        r'(?i:sidecar)|key_beside_a_card|KEY_BESIDE_A_CARD|KEY_EXTENSION|"(?:[^"\n]*\.)?key"'
        r'|\b(?:kept_key|registry_keys|registry_key_at|key_file_refusal|key_files_without_a_card_of|lone_keys_verdict'
        r'|lone_key_failure)\b'),
}
THE_VARIABLES = re.compile(
    r'\b(?:CONFIG_HOME|CARDS_DIRECTORY|OWNER_KEY)_VARIABLE\b|\b(?:Variable::)?(?:ConfigHome|CardsDirectory|OwnerKey)\b'
    r'|"(?:XDG_CONFIG_HOME|ESTAFETTE_CARDS_DIR|ESTAFETTE_OWNER_KEY)"')
THE_EVENT_OF_AN_UNREAD_REGISTRY = re.compile(
    r'\b(?:Self|GossipEvent|GossipEventName)::RegistryUnreadable\b|^ *RegistryUnreadable(?: \{$| => "gossip\.)')
WORDS_FREE_IN = {
    'core/trace/src/environment.rs': THE_VARIABLES,
    'core/trace/src/lib.rs': THE_VARIABLES,
    'core/src/cli/gone.rs': re.compile(r'"cards-dir"|`--cards-dir`|\(Variable::CardsDirectory, CARDS_DIRECTORY\)|\bCARDS_DIRECTORY\b'),
    'core/src/keeper.rs': re.compile(r'Self::Cards => "cards"|Self::Key => "key"'),
    'core/src/cli/doctor.rs': re.compile(r'Self::HandedKey => "key"'),
    'core/src/last_heard.rs': re.compile(r'json!\(\{"key": '),
    'core/src/event/gossip.rs': THE_EVENT_OF_AN_UNREAD_REGISTRY,
    'core/src/node/registry_meeting.rs': THE_EVENT_OF_AN_UNREAD_REGISTRY,
    'core/src/node/kept_members.rs': re.compile(r'\("cards"(?:\.to_owned\(\), vec!\[\]|, FAILS)\)|^ *"cards",$'),
    'core/src/main.rs': re.compile(r'let networks = scratch\.0\.join\("c/estafette/networks"\);'),
    'core/src/dirs.rs': re.compile(
        r'const KEY_EXTENSION: &str = "key"|format!\("\{\}\.\{KEY_EXTENSION\}", network\.as_str\(\)\)'
        r'|"/[\w./]+/infra/\w+\.key"'),
}
MODULES_THAT_OPEN_A_FILE = {
    'core/private-entry/src/directory.rs': 'the means by which a directory is made and judged',
    'core/private-entry/src/entry.rs': 'the means by which an entry is judged',
    'core/private-entry/src/files.rs': 'the means by which a file is written',
    'core/trace/src/operating_system.rs': 'traces',
    'core/trace-reader/src/lib.rs': 'the traces, read',
    'core/src/dirs.rs': 'the means by which a directory is made and a text read',
    'core/src/inbox/socket.rs': 'the sockets of the inbox',
    'core/src/session_keys.rs': 'the lock of a key in the runtime directory',
    'core/src/received_files.rs': 'the files that arrived',
    'core/src/cli/infra.rs': "a host's own key, certificate and counter",
    'core/src/cli/host_setup.rs': "a host's own key, certificate and counter",
    'core/src/shown_card.rs': 'read alone: the text that a member shows, by the path it was handed',
    'core/src/file_to_send.rs': 'read alone: the file that a member sends, by the path it was handed',
}
COMMENT_OR_TEXT = re.compile(
    r'//[^\n]*|/\*.*?\*/|\b(?:b|c)?r(?P<marks>#*)".*?"(?P=marks)|"(?:\\.|[^"\\])*"|\'(?:\\[^\n]|[^\'\\\n])\'', re.DOTALL)
LEAVE_AMONG_LINTS = re.compile(r'\b(?:expect|allow|warn)\s*\((?P<lints>[^()]*)\)')
LINT_THAT_REFUSES_TO_OPEN_A_FILE = re.compile(r'\bclippy\s*::\s*(?:disallowed_methods?|style|all)\b')
THE_ONE_READ_OF_THE_ENVIRONMENT = re.compile(
    r'#\[expect\(\s*clippy::disallowed_methods,\s*reason =\s*\)\]\s*'
    r'pub fn process_variable\(variable: Variable\) -> Option<OsString> \{\s*std::env::var_os\(variable\.name\(\)\)\s*\}')
WHERE_THE_ENVIRONMENT_IS_READ = 'core/trace/src/environment.rs'


class Refused(NamedTuple):
    file: str
    line: int
    why: str
    text: str


def sources() -> List[str]:
    """Every source of a package of core that git tracks or would track."""
    listed = subprocess.run(
        ['git', '-C', str(REPOSITORY_ROOT), 'ls-files', '--cached', '--others', '--exclude-standard', '--', *SOURCES],
        check=True, capture_output=True, text=True).stdout.split('\n')
    return sorted({path for path in listed if path and (REPOSITORY_ROOT / path).is_file()})


def blanked(found: re.Match) -> str:
    """Spaces in the place of what was found, its line ends kept."""
    return re.sub(r'[^\n]', ' ', found.group())


def leaves_in(path: str, text: str) -> Iterator[int]:
    """The offset of each lint in the source by which it takes leave to open a file, the one read of the environment passed over."""
    code = COMMENT_OR_TEXT.sub(blanked, text)
    if path == WHERE_THE_ENVIRONMENT_IS_READ:
        code = THE_ONE_READ_OF_THE_ENVIRONMENT.sub(blanked, code, count=1)
    for leave in LEAVE_AMONG_LINTS.finditer(code):
        for lint in LINT_THAT_REFUSES_TO_OPEN_A_FILE.finditer(code, *leave.span('lints')):
            yield lint.start()


def refused_in(path: str) -> Iterator[Refused]:
    """Each line of the source that names a kind of file, or that takes leave to open one outside the listed modules."""
    text = (REPOSITORY_ROOT / path).read_text(encoding='utf-8')
    lines = text.split('\n')
    free = WORDS_FREE_IN.get(path)
    for number, line in enumerate(lines, start=1):
        judged = free.sub(blanked, line) if free else line
        for kind, names in NAMES_BY_KIND.items():
            if names.search(judged):
                yield Refused(path, number, f'names {kind}', line.strip())
    if path not in MODULES_THAT_OPEN_A_FILE:
        for start in leaves_in(path, text):
            number = text.count('\n', 0, start) + 1
            yield Refused(path, number, 'takes leave to open a file', lines[number - 1].strip())


def main() -> int:
    """Print every refused line and their count, and give the exit status."""
    refused = [found for path in sources() for found in refused_in(path)]
    for found in refused:
        print(f'{found.file}:{found.line}: {found.why}: {found.text}', file=sys.stderr)
    if refused:
        print(f'{len(refused)} lines of core/ name a file that says who somebody is, or open one', file=sys.stderr)
    return 1 if refused else 0


if __name__ == '__main__':
    sys.exit(main())
