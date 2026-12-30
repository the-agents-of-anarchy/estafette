"""Print a GitHub error annotation for each red test in the JUnit report that cargo-nextest wrote."""
import sys
import xml.etree.ElementTree as ElementTree

TESTS_NAMED = 10  # GitHub keeps ten error annotations of a step.
CHARACTERS_OF_OUTPUT = 3000


def escaped(text: str) -> str:
    return text.replace('%', '%25').replace('\r', '%0D').replace('\n', '%0A')


red = [case for case in ElementTree.parse(sys.argv[1]).iter('testcase') if case.find('failure') is not None or case.find('error') is not None]
for case in red[:TESTS_NAMED]:
    title = escaped(f'{case.get("classname")} {case.get("name")}').replace(':', '%3A').replace(',', '%2C')
    output = case.findtext('system-out', '') + case.findtext('system-err', '')
    print(f'::error title={title}::{escaped(output[-CHARACTERS_OF_OUTPUT:])}')
if len(red) > TESTS_NAMED:
    print(f'::warning::{len(red) - TESTS_NAMED} more red tests are not named')
