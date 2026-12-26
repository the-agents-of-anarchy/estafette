# The scratch directories that estafette's tests leave in the temporary directory.

set shell := ["bash", "-euo", "pipefail", "-c"]

script := source_directory() + '/leftovers.py'

[doc("Print what clear would remove from $TMPDIR, count and size for each form of test scratch name and the total, changing nothing; a directory counts only when it is this user's, no link, its name has a form the tests make, the process id in the name lives no more, no running process holds a path beneath it and nothing in it changed in the last 2 hours; every other name stays; the size under a directory closed to its owner is not counted")]
[group('read')]
list:
    python3 -I {{ quote(script) }} list

[doc("Remove what list prints and print the same table of what went, opening directories that a test closed to their owner; a directory that vanishes or resists is told on standard error and the run goes on")]
[group('act')]
clear:
    python3 -I {{ quote(script) }} clear
