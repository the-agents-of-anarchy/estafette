"""Fail, naming each, on a test of the whole gate that does not stand in exactly one of the parts cargo-nextest cuts the gate into."""
import json
import re
import subprocess
import sys
from collections import Counter
from pathlib import Path
from typing import NamedTuple, Sequence

REPOSITORY_ROOT = Path(__file__).resolve().parent.parent
TEST_BINARY_LINE_PATTERN = re.compile(r'^\s*Running .*\((?P<path>.+)\)$')
DOCUMENTATION_TESTS_LINE_PATTERN = re.compile(r'^\s*(?P<name>Doc-tests \S+)$')
LISTED_TEST_LINE_PATTERN = re.compile(r'^(?P<name>.+): test$')
STANDS_IN_THE_PART = 'matches'


class GateTest(NamedTuple):
    binary: str
    name: str


def output_of(command: Sequence[str], errors_to: int | None) -> str:
    """Return what a command run at the repository root prints, ending this run when it fails."""
    completed = subprocess.run(command, cwd=REPOSITORY_ROOT, stdout=subprocess.PIPE, stderr=errors_to, text=True)
    if completed.returncode != 0:
        sys.exit(f'{" ".join(command)} exited with {completed.returncode}\n{completed.stdout}')
    return completed.stdout


def tests_cargo_lists(selection: Sequence[str], harness_arguments: Sequence[str]) -> set[GateTest]:
    """Return every test `cargo test` lists for the selection, documentation tests included."""
    command = ['cargo', 'test', '--color', 'never', *selection, '--', '--list', *harness_arguments]
    listed = set()
    binary = ''
    for line in output_of(command, errors_to=subprocess.STDOUT).splitlines():
        if started := TEST_BINARY_LINE_PATTERN.match(line):
            binary = Path(started['path']).name
        elif documented := DOCUMENTATION_TESTS_LINE_PATTERN.match(line):
            binary = documented['name']
        elif test := LISTED_TEST_LINE_PATTERN.match(line):
            listed.add(GateTest(binary, test['name']))
    return listed


def tests_of_part(selection: Sequence[str], part: int, parts: int) -> set[GateTest]:
    """Return every test cargo-nextest runs in one part of the selection."""
    command = ['cargo', 'nextest', 'list', *selection, '--partition', f'slice:{part}/{parts}', '--message-format', 'json', '--cargo-quiet']
    suites = json.loads(output_of(command, errors_to=None))['rust-suites'].values()
    return {
        GateTest(Path(suite['binary-path']).name, name)
        for suite in suites
        for name, test in suite['testcases'].items()
        if test['filter-match']['status'] == STANDS_IN_THE_PART
    }


def main() -> int:
    """Compare the parts with the whole gate, print the count of each and every misplaced test, and exit nonzero when there is one."""
    parts = int(sys.argv[1])
    selection = sys.argv[2:]
    ignored = tests_cargo_lists(selection, ['--ignored'])
    whole = tests_cargo_lists(selection, []) - ignored
    of_each_part = [tests_of_part(selection, part, parts) for part in range(1, parts + 1)]
    parts_holding = Counter(test for of_part in of_each_part for test in of_part)
    misplaced = [
        f'stands in {parts_holding[test]} parts, {"listed" if test in whole else "not listed"} by cargo test: {test.binary} {test.name}'
        for test in sorted(whole | parts_holding.keys())
        if parts_holding[test] != 1 or test not in whole
    ]
    for part, of_part in enumerate(of_each_part, start=1):
        print(f'part {part} of {parts}: {len(of_part)} tests')
    print(f'the parts together: {sum(map(len, of_each_part))} tests')
    print(f'the whole gate: {len(whole)} tests, and {len(ignored)} ignored, which neither runs')
    for line in misplaced:
        print(line, file=sys.stderr)
    return 1 if misplaced or not whole else 0


if __name__ == '__main__':
    sys.exit(main())
