set shell := ["bash", "-euo", "pipefail", "-c"]

import 'temporary-directory-of-the-tests.just'

script := source_directory() + '/leftovers.py'

[doc("Print what clear would remove from $TMPDIR, the temporary directory in which the gate runs the tests, /tmp and /private/tmp, count and size for each form of scratch name and the total, changing nothing; in the first three, each counted once and passed over where it does not stand, a directory counts only when it is this user's, no link, its name has a form the tests make, the process id in the name lives no more, no running process holds a path beneath it and nothing in it changed in the last 2 hours; every other name stays; the size under a directory closed to its owner is not counted; in /private/tmp a directory of a listed word counts only when it is this user's, no link, a directory named estafette stands at most three levels in, its first level holds listed names only, it and its first level are older than 12 hours, nothing in it changed in the last 2 hours and no running process holds a path beneath it; each listed directory that stays is counted with its reason")]
[group('read')]
list:
    python3 -I {{ quote(script) }} list {{ quote(temporary_directory_of_the_tests) }}

[doc("Remove what list prints and print the same tables of what went and what stays, opening directories that a test closed to their owner; a directory that vanishes or resists is told on standard error and the run goes on")]
[group('act')]
clear:
    python3 -I {{ quote(script) }} clear {{ quote(temporary_directory_of_the_tests) }}
