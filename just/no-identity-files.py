"""Refuse a source of core that names a file which says who somebody is, or that opens a file outside the modules of what estafette writes and is handed by a path, printing each as file, line and line text, then their count, on standard error."""
import re
import subprocess
import sys
from pathlib import Path
from typing import Iterator, List, NamedTuple

REPOSITORY_ROOT = Path(__file__).resolve().parent.parent
SOURCES = ('core/src/*.rs', 'core/*/src/*.rs')
WHERE_EVERY_PROGRAMS_VARIABLES_ARE_LISTED = ('core/trace/src/environment.rs', 'core/trace/src/lib.rs')
NAMES_BY_KIND = {
    "a network's file or its owner's key": re.compile(
        r'network_config_file|networks_directory|NETWORK_CONFIG_EXTENSION|NETWORKS_SUBDIRECTORY'
        r'|owner_key_file|OWNER_KEY_EXTENSION|OWNER_KEY_VARIABLE|CONFIG_HOME_VARIABLE|CONFIG_HOME_UNDER_HOME'
        r'|Variable::(?:OwnerKey|ConfigHome)\b'
        r'|XDG_CONFIG_HOME|ESTAFETTE_OWNER_KEY|"[^"\n]*(?:\.toml|owner\.key|\.config)\b|"(?:toml|networks)"'),
    'a card file': re.compile(
        r'\bcard_files?\b|CardFiles|cards_directory|CARDS_SUBDIRECTORY|CARDS_DIRECTORY|CARD_EXTENSION|CardRegistryReader'
        r'|CardsDirectory|--cards-dir|ESTAFETTE_CARDS_DIR|"[^"\n]*\.ya?ml\b|"ya?ml"|join\("cards"'),
    'the key beside a card': re.compile(r'(?i:sidecar)|key_beside_a_card|KEY_BESIDE_A_CARD'),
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
LEAVE_TO_OPEN_A_FILE = re.compile(r'\b(?:expect|allow)\s*\(\s*clippy::disallowed_methods')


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


def refused_in(path: str) -> Iterator[Refused]:
    """Each line of the source that names a kind of file, or that takes leave to open one outside the listed modules."""
    text = (REPOSITORY_ROOT / path).read_text(encoding='utf-8')
    lines = text.split('\n')
    if path not in WHERE_EVERY_PROGRAMS_VARIABLES_ARE_LISTED:
        for number, line in enumerate(lines, start=1):
            for kind, names in NAMES_BY_KIND.items():
                if names.search(line):
                    yield Refused(path, number, f'names {kind}', line.strip())
        if path not in MODULES_THAT_OPEN_A_FILE:
            for leave in LEAVE_TO_OPEN_A_FILE.finditer(text):
                number = text.count('\n', 0, leave.start()) + 1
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
