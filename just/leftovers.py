"""Lists or clears the scratch directories that estafette's tests leave in $TMPDIR, in the gate's temporary directory and in /tmp, and its trial runs in /private/tmp."""

import collections
import functools
import os
import re
import shutil
import stat
import subprocess
import sys
import time

QUIET_SECONDS = 2 * 60 * 60
TRIAL_QUIET_SECONDS = 12 * 60 * 60
TRIAL_ROOT = "/private/tmp"
TRIAL_ROOT_LINK = "/tmp"
ESTAFETTE_DIRECTORY = "estafette"
ESTAFETTE_LEVELS = 3
# NUMBERED_NAMES_TRIED of core/tests/common/fresh_directory.rs: the suffix a taken name gets.
NUMBERED_NAMES_TRIED = 100

TAG = "[a-z0-9_-]+"
MCP_TAGS = (
    "bad-input before-join broadcast broadcast-once card-described card-gone"
    " claim-failed-once claimed-counters every-tool fifo-sidecar handshake-record"
    " host-relays inbox-place input-ends instructions invalid join join-failed join-new"
    " join-new-standing join-with-host name-in-use name-unknown no-name no-peer non-object"
    " not-started one-ms-mints one-peer over-cap own-name path-both path-null path-relay"
    " peer-gone peers peers-attached peers-unreachable port-stop registry-keys result-form"
    " second-description second-join send-answered send-attached send-failed-answered"
    " send-left send-stopped send-unknown server-name sighup sigint sigterm test-12 test-16"
    " test-2 test-6 to-length tool-answered tool-list two-joins unclaimed-counters"
    " unclaimed-on-clock unknown-tool"
).split()
FIFO_TAGS = "bound-ran-out bound-starts-late claim doctor join test-send worker-panicked".split()


def one_of(words):
    return "(?:" + "|".join(words) + ")"


# The name before the process id, as the source makes it; the row's label is the pattern's own text.
FORMS = tuple(
    (label, re.compile(pattern))
    for label, pattern in (
        # core/tests/cli_arguments.rs, bridges/keeper/src/network_commands/tests.rs
        ("estafette-cli-network-*", f"estafette-cli-network-{TAG}"),
        # core/tests/binary_cards.rs:22
        ("estafette-binary-cards-*", f"estafette-binary-cards-{TAG}"),
        # core/tests/binary_cards.rs:358
        ("estafette-scratch-root-leftover-*", f"estafette-scratch-root-leftover-{TAG}"),
        # core/tests/binary_observer.rs:43
        ("estafette-binary-observer-*", f"estafette-binary-observer-{TAG}"),
        # core/tests/binary_doctor_relays.rs:69
        ("estafette-binary-doctor-relays", "estafette-binary-doctor-relays"),
        # core/tests/one_machine/trace_events.rs:312
        ("estafette-timeline-print-test", "estafette-timeline-print-test"),
        # core/tests/support/raw_iroh_lines_trace.rs:27
        ("estafette-raw-iroh-lines-*", f"estafette-raw-iroh-lines-{TAG}"),
        # core/src/trace/mod.rs:203, core/trace/tests/support/scratch_run.rs:41,
        # core/trace/tests/runs_of_both_programs.rs:61, and in core/src/main.rs the test
        # observability_decision_12_every_event_a_command_records_is_in_the_trace_when_its_entry_function_returns
        ("estafette-trace-*", f"estafette-trace-{TAG}"),
        # core/src/node/rebind.rs:2081
        ("estafette-rebind-*", f"estafette-rebind-{TAG}"),
        # core/src/cli/infra.rs:1259, core/src/main.rs:2774
        ("estafette-infra-*", f"estafette-infra-{TAG}"),
        # core/tests/common/scratch_directory.rs, called from dirs.rs and session_keys.rs of core/src,
        # and from card_trial.rs, cards.rs, kept_directories.rs, network_file.rs and sidecar.rs of bridges/keeper/src
        (
            "estafette-{card-trial,cards,dirs,network-file,session-keys,sidecar}-*",
            f"estafette-(?:card-trial|cards|dirs|network-file|session-keys|sidecar)-{TAG}",
        ),
        # core/src/main.rs:1766, 2418, 2486, 2541, 2585, 2694, 2726, 2846
        (
            "estafette-<a test of main.rs>",
            "estafette-"
            + one_of(
                "stderr-writable iroh-lines-refused start-and-exit panic-location panic-survived"
                " started-command-name panic-hook-set variables-looked-up".split()
            ),
        ),
        # core/tests/panic_hook/reports_its_flush.rs:9, ends_with_standard_error_held.rs:46
        ("estafette-panic-hook-*", "estafette-panic-hook-(?:flush|standard-error-held)"),
        # core/tests/support/scratch_machine.rs:1299, 1797, 2607; core/tests/acceptance_one_machine.rs:2579, 2634
        ("estafette-kept-*-test", f"estafette-kept-{TAG}-test"),
        # core/tests/support/scratch_machine.rs:2246, 2281, 2317, 2380; core/tests/lab/live_network.rs:199
        (
            "estafette-<a test of scratch_machine>-test",
            "estafette-"
            + one_of(
                "failed-end-fails unmarked-failed-end printing-while-unwinding"
                " invitation-not-unicode live-invitation-not-unicode".split()
            )
            + "-test",
        ),
        # core/tests/support/server_member_end.rs:467, core/tests/lab/server_member.rs:126
        ("estafette-server-member-*", f"estafette-server-member-{TAG}"),
        # core/tests/support/server_member_end.rs:248
        ("ea-fetched-*", rf"ea-fetched-\d+-{TAG}"),
        # core/private-entry/src/files.rs:189, directory.rs:295, entry.rs:130
        ("estafette-private-entry-*", f"estafette-private-entry-{TAG}"),
        # bridges/claude/src/owned_entry.rs:261, main.rs:3141, 3430, 3976
        ("estafette-bridge-claude-*", f"estafette-bridge-claude-(?:(?:owned|managed|trace)-{TAG}|refusal)"),
        # bridges/claude/src/discover.rs:610, 671, 1590, 1595, 1601
        (
            "estafette-discover*, estafette-replaced",
            "estafette-(?:discover(?:-proc|-executable-entry-that-is-no-link)?|replaced)|discover with space",
        ),
        # core/src/inbox/socket.rs:507
        ("e15-*", f"e15-{TAG}"),
        # core/src/node/presence.rs:1494
        ("u20-*", f"u20-{TAG}"),
        # core/src/cli/observer.rs:1373
        ("u27-*", f"u27-{TAG}"),
        # core/src/cli/doctor.rs:747
        ("u28-*", f"u28-{TAG}"),
        # core/src/mcp.rs:1702
        ("mcp-*", "mcp-(?:name-of-the-file-[0-9]+|" + one_of(MCP_TAGS) + ")"),
        # core/src/test_waits.rs:448
        ("fifo-*", "fifo-" + one_of(FIFO_TAGS)),
        # core/src/node/known_hosts.rs:546
        ("known-hosts-expiry", "known-hosts-expiry"),
        # bridges/claude/src/inbox_client.rs:802, inject.rs:749, main.rs:3089
        ("estf-u{31,32,43}", "estf-u(?:31|32|43)"),
        # core/trace-reader/src/lib.rs:506
        ("trace-reader-*", f"trace-reader-{TAG}"),
        # core/tests/support/trace_files.rs:71
        ("trace-files-*", f"trace-files-{TAG}"),
        # core/tests/support/judges_of_trace_lines.rs:395, 408, 425
        ("test-18-*", r"test-18-(?:counted-from|the-second|the-message-sent)-\d+"),
        # core/tests/support/whole_trace_lines.rs:147
        ("whole-trace-lines-*", f"whole-trace-lines-{TAG}"),
        # core/tests/support/member_events.rs:114
        ("member-events-still-zero", "member-events-still-zero"),
        # core/tests/lab/member_transport_events.rs:570
        ("member-transport-events-*", f"member-transport-events-{TAG}"),
        # core/tests/lab/home_relays.rs:621
        ("home-relays-*", f"home-relays-{TAG}"),
        # core/tests/lab/observer_commands.rs:247
        ("tail-standard-error", "tail-standard-error"),
        # core/tests/lab/observer_commands.rs:435
        ("trace-fixture", "trace-fixture"),
        ("port-claims", "port-claims"),
    )
)


RANDOM_SUFFIX = "[a-z0-9_]{8}"
HOME_NAMES = "c/|d/|r/"
TWO_MACHINE_NAMES = HOME_NAMES + r"|hc/|hd/|hr/|host\.err"
MEMBER_LOGS = r"(?:ann|ben|cat|dan|eve)\.err"
STAMPED_MEMBER_LOGS = r"host/|host\.err|(?:amy|bob|cat)\.[0-9]{19}\.err"
FROZEN_SENDER_LOGS = r"(?:frozen|living|other|sender)\.err"
WAKER_LOGS = r"(?:sleeper|waker)\.err"

TRIAL_FORMS = tuple(
    (word, re.compile(rf"{word}\.{before_suffix}{RANDOM_SUFFIX}"), re.compile(first_level))
    for word, before_suffix, first_level in (
        ("sg", "", rf"{HOME_NAMES}|h/|host\.err|{MEMBER_LOGS}"),
        ("lg", "", f"{HOME_NAMES}|{MEMBER_LOGS}"),
        ("eh", "", rf"{HOME_NAMES}|s/|err/|host/|kept/|cards\.{RANDOM_SUFFIX}/"),
        ("lwh", "", f"{HOME_NAMES}|s/|err"),
        ("rvh", "", f"{HOME_NAMES}|s/|err"),
        ("rwh", "", f"{HOME_NAMES}|s/|err"),
        ("rv", "", f"{HOME_NAMES}|s/|{STAMPED_MEMBER_LOGS}"),
        ("rh", "", f"{HOME_NAMES}|s/|{STAMPED_MEMBER_LOGS}"),
        ("rxh", "", "h/|m/|err"),
        ("obv", "", HOME_NAMES),
        ("obw", "", f"{HOME_NAMES}|bin/|ana's cards/|my cards/"),
        ("amw", "h", rf"{TWO_MACHINE_NAMES}|p[0-6]\.err|sleeper[0-7]\.err"),
        ("snm", "h", rf"{TWO_MACHINE_NAMES}|p[0-7]\.err|sleeper0\.err"),
        ("srv", "h?", rf"{TWO_MACHINE_NAMES}|[abc]\.err|p[0-7]\.err|sleeper0\.err"),
        ("asd", "h", f"{TWO_MACHINE_NAMES}|{FROZEN_SENDER_LOGS}"),
        ("srvasd", "h", f"{TWO_MACHINE_NAMES}|{FROZEN_SENDER_LOGS}"),
        ("sdol", "h", rf"{TWO_MACHINE_NAMES}|(?:gone|living|sender|stranger)\.err"),
        ("rwr", "h", f"{TWO_MACHINE_NAMES}|{WAKER_LOGS}"),
        ("rwv", "h", f"{TWO_MACHINE_NAMES}|{WAKER_LOGS}"),
        (
            "asw",
            "h",
            rf"{TWO_MACHINE_NAMES}|{WAKER_LOGS}|other\.err|waker(?:[0-9]|1[0-3])\.err"
            r"|stranger1?[0-9]\.err|receiver1?[0-9][ab]\.err",
        ),
        ("sasw", "h", rf"{TWO_MACHINE_NAMES}|(?:sleeper|third|waker)-[0-9]{{10}}\.err"),
    )
)


def form_and_process_id(name):
    """The label of the name's form and the process id it carries, or None for a name no form fits."""
    numbered = re.fullmatch(r"(.+)-([0-9]+)-([0-9]+)", name)
    if numbered and int(numbered[3]) <= NUMBERED_NAMES_TRIED:
        stem, process_id = numbered[1], int(numbered[2])
    else:
        plain = re.fullmatch(r"(.+)-([0-9]+)", name)
        if not plain:
            return None
        stem, process_id = plain[1], int(plain[2])
    if not 0 < process_id < 2**31:
        return None
    for label, pattern in FORMS:
        if pattern.fullmatch(stem):
            return label, process_id
    return None


def lives(process_id):
    try:
        os.kill(process_id, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def names_held_open(spellings, user_id):
    """The entries under which a running process of this user holds a path, in a directory known by any of the spellings."""
    listed = subprocess.run(
        ["lsof", "-n", "-P", "-u", str(user_id), "-F", "n"],
        capture_output=True,
        text=True,
        errors="surrogateescape",
    ).stdout
    if not listed:
        sys.exit("leftovers: lsof told of no open file, so what running processes use is unknown; nothing done")
    roots = {os.path.join(path, "") for spelling in spellings for path in (spelling, os.path.realpath(spelling))}
    return {
        line[1 + len(root) :].split("/", 1)[0]
        for line in listed.splitlines()
        for root in roots
        if line.startswith("n" + root)
    }


def measured(root, opened=None):
    """The disk bytes of root and all beneath it, and the newest change there, never through a link.

    A directory that refuses its owner is passed over, or, given `opened`, is opened to its owner
    and noted there with the mode it had.
    """
    size = 0
    newest = 0.0
    pending = [root]
    while pending:
        path = pending.pop()
        try:
            status = os.lstat(path)
        except PermissionError:
            continue
        size += status.st_blocks * 512
        newest = max(newest, status.st_mtime)
        if not stat.S_ISDIR(status.st_mode):
            continue
        mode = stat.S_IMODE(status.st_mode)
        if opened is not None and mode & stat.S_IRWXU != stat.S_IRWXU:
            os.chmod(path, mode | stat.S_IRWXU, follow_symlinks=False)
            opened.append((path, mode))
        try:
            with os.scandir(path) as entries:
                pending.extend(entry.path for entry in entries)
        except PermissionError:
            pass
    return size, newest


def tell(name, what):
    print(f"leftovers: {name}: {what}", file=sys.stderr)


def remove(path, changed_before):
    """Removes the directory and answers its size, or None where it stays, telling why."""
    name = os.path.basename(path)
    opened = []
    size, newest = measured(path, opened)
    if newest >= changed_before:
        for directory, mode in reversed(opened):
            os.chmod(directory, mode, follow_symlinks=False)
        tell(name, "stays: it holds a recent change beneath a directory that was closed")
        return None
    failures = []
    shutil.rmtree(path, onexc=lambda _function, failed, error: failures.append(error))
    if failures:
        tell(name, f"resisted: {failures[0]}")
        return None
    return size


def sized(size):
    for unit, bytes_in_unit in (("GB", 10**9), ("MB", 10**6), ("kB", 10**3)):
        if size >= bytes_in_unit:
            return f"{size / bytes_in_unit:.1f} {unit}"
    return f"{size} B"


def print_table(rows):
    """Prints count and size for each form, largest first, and the total."""
    width = max([len("total"), *(len(label) for label in rows)])
    print(f"{'form':<{width}}  {'count':>6}  {'size':>9}")
    for label, (count, size) in sorted(rows.items(), key=lambda row: (-row[1][1], row[0])):
        print(f"{label:<{width}}  {count:>6}  {sized(size):>9}")
    total_count = sum(count for count, _ in rows.values())
    total_size = sum(size for _, size in rows.values())
    print(f"{'total':<{width}}  {total_count:>6}  {sized(total_size):>9}")


def holds_an_estafette_directory(path, levels):
    """Whether a directory named estafette stands within so many levels beneath the path."""
    with os.scandir(path) as entries:
        directories = [entry for entry in entries if entry.is_dir(follow_symlinks=False)]
    if any(directory.name == ESTAFETTE_DIRECTORY for directory in directories):
        return True
    return levels > 1 and any(holds_an_estafette_directory(directory.path, levels - 1) for directory in directories)


def listed_name(entry):
    """The entry's name as the first-level lists spell it: a directory ends in a slash, a link or socket in a star."""
    if entry.is_dir(follow_symlinks=False):
        return entry.name + "/"
    if entry.is_file(follow_symlinks=False):
        return entry.name
    return entry.name + "*"


def why_a_trial_directory_stays(path, status, first_level, changed_before):
    """The reason a trial's directory stays by what stands in it, or None."""
    with os.scandir(path) as scanned:
        entries = list(scanned)
    if not all(first_level.fullmatch(listed_name(entry)) for entry in entries):
        return "its first level holds a name not listed"
    if max([status.st_mtime, *(entry.stat(follow_symlinks=False).st_mtime for entry in entries)]) >= changed_before:
        return "it or its first level changed in the last 12 hours"
    if not holds_an_estafette_directory(path, ESTAFETTE_LEVELS):
        return "no estafette directory within three levels"
    return None


def leftover_of_a_test(name):
    """The label of a test's directory and the judge of its process, or None for a name no form fits."""
    found = form_and_process_id(name)
    if found is None:
        return None
    label, process_id = found
    return label, lambda _path, _status: "its process lives" if lives(process_id) else None


def leftover_of_a_trial(name, changed_before):
    """The word of a trial's directory and the judge of what stands in it, or None for a name no form fits."""
    for word, form, first_level in TRIAL_FORMS:
        if form.fullmatch(name):
            return word, lambda path, status: why_a_trial_directory_stays(path, status, first_level, changed_before)
    return None


def sweep(directory, held, user_id, changed_before, clearing, claim):
    """Counts, and when clearing removes, the claimed leftovers of the directory, answering what goes and what stays."""
    gone = {}
    kept = collections.Counter()
    for name in sorted(os.listdir(directory)):
        claimed = claim(name)
        if claimed is None:
            continue
        label, why_its_form_keeps_it = claimed
        path = os.path.join(directory, name)
        try:
            status = os.lstat(path)
            if not stat.S_ISDIR(status.st_mode):
                reason = "it is no directory"
            elif status.st_uid != user_id:
                reason = "another user's"
            elif name in held:
                reason = "a running process holds a path in it"
            else:
                reason = why_its_form_keeps_it(path, status)
            if reason is None:
                size, newest = measured(path)
                if newest >= changed_before:
                    reason = "something in it changed in the last 2 hours"
            if reason is None and clearing:
                size = remove(path, changed_before)
                if size is None:
                    reason = "its removal did not finish"
        except FileNotFoundError:
            tell(name, "vanished meanwhile")
            continue
        except OSError as error:
            tell(name, f"resisted: {error}")
            reason = "it resisted reading or removal"
        if reason is not None:
            kept[label, reason] += 1
            continue
        count, total = gone.get(label, (0, 0))
        gone[label] = count + 1, total + size
    return gone, kept


def print_kept(kept):
    """Prints how many directories stay, by form and reason, and the total."""
    width = max([len("total"), *(len(label) for label, _ in kept)])
    print(f"{'kept':<{width}}  {'count':>6}  reason")
    for (label, reason), count in sorted(kept.items()):
        print(f"{label:<{width}}  {count:>6}  {reason}")
    print(f"{'total':<{width}}  {sum(kept.values()):>6}")


def standing_once(directories):
    """The directories that stand, each once whatever its spellings, by the first of them."""
    by_place = {}
    for directory in directories:
        if os.path.isdir(directory):
            by_place.setdefault(os.path.realpath(directory), directory)
    return tuple(by_place.values())


def main(arguments):
    if len(arguments) != 2 or arguments[0] not in ("list", "clear"):
        sys.exit("usage: leftovers.py list|clear <the gate's temporary directory>")
    asked, temporary_directory_of_the_gate = arguments
    temporary_directory = os.environ.get("TMPDIR", "")
    if not os.path.isabs(temporary_directory) or not os.path.isdir(temporary_directory):
        sys.exit("leftovers: TMPDIR must name the temporary directory by an absolute path")
    user_id = os.getuid()
    now = time.time()
    clearing = asked == "clear"

    for directory in standing_once((temporary_directory, temporary_directory_of_the_gate, TRIAL_ROOT_LINK)):
        held = names_held_open((directory,), user_id)
        gone, _ = sweep(directory, held, user_id, now - QUIET_SECONDS, clearing, leftover_of_a_test)
        print(directory)
        print_table(gone)
        print()

    if not os.path.isdir(TRIAL_ROOT):
        return
    held = names_held_open((TRIAL_ROOT, TRIAL_ROOT_LINK), user_id)
    claim = functools.partial(leftover_of_a_trial, changed_before=now - TRIAL_QUIET_SECONDS)
    gone, kept = sweep(TRIAL_ROOT, held, user_id, now - QUIET_SECONDS, clearing, claim)
    print(f"{TRIAL_ROOT}, trial runs")
    print_table(gone)
    print_kept(kept)


if __name__ == "__main__":
    main(sys.argv[1:])
