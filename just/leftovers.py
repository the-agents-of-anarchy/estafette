"""Lists or clears the scratch directories that estafette's tests leave in $TMPDIR.

A directory goes only when all hold: it stands directly in $TMPDIR, is a directory and no link,
belongs to this user, has one of FORMS followed by a process id, that process does not live,
no running process holds a path beneath it, and nothing in it changed in the last 2 hours.
Every other name stays. No file is opened. Every form carries a process id, so none goes by age alone.
"""

import os
import re
import shutil
import stat
import subprocess
import sys
import time

QUIET_SECONDS = 2 * 60 * 60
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
        # core/tests/cli_network.rs:65
        ("estafette-cli-network-*", f"estafette-cli-network-{TAG}"),
        # core/tests/cli_cards.rs:19
        ("estafette-cli-cards-*", f"estafette-cli-cards-{TAG}"),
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
        # core/trace/tests/bridge_run.rs:56, core/src/main.rs:1897
        ("estafette-trace-*", f"estafette-trace-{TAG}"),
        # core/src/node/rebind.rs:2081
        ("estafette-rebind-*", f"estafette-rebind-{TAG}"),
        # core/src/cli/infra.rs:1259, core/src/main.rs:2774
        ("estafette-infra-*", f"estafette-infra-{TAG}"),
        # core/src/dirs.rs:624, called from config.rs:759, sidecar.rs:569, dirs.rs:802, cli/card_trial.rs:199
        ("estafette-{config,sidecar,dirs,card-trial}-*", f"estafette-(?:config|sidecar|dirs|card-trial)-{TAG}"),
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
        # core/src/net/ports_of_a_run.rs:110, 134. Its :31, estafette-test-card-ports-<uid>, is a record runs share and no form.
        ("ports-of-a-run", "ports-of-a-run"),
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


def names_held_open(temporary_directory, user_id):
    """The entries of the temporary directory under which a running process of this user holds a path."""
    listed = subprocess.run(
        ["lsof", "-n", "-P", "-u", str(user_id), "-F", "n"],
        capture_output=True,
        text=True,
        errors="surrogateescape",
    ).stdout
    if not listed:
        sys.exit("leftovers: lsof told of no open file, so what running processes use is unknown; nothing done")
    roots = {os.path.join(temporary_directory, ""), os.path.join(os.path.realpath(temporary_directory), "")}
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


def sweep(temporary_directory, user_id, now, clearing):
    held = names_held_open(temporary_directory, user_id)
    changed_before = now - QUIET_SECONDS
    rows = {}
    for name in sorted(os.listdir(temporary_directory)):
        found = form_and_process_id(name)
        if found is None:
            continue
        label, process_id = found
        path = os.path.join(temporary_directory, name)
        try:
            status = os.lstat(path)
            if not stat.S_ISDIR(status.st_mode) or status.st_uid != user_id:
                continue
            if name in held or lives(process_id):
                continue
            size, newest = measured(path)
            if newest >= changed_before:
                continue
            if clearing:
                size = remove(path, changed_before)
                if size is None:
                    continue
        except FileNotFoundError:
            tell(name, "vanished meanwhile")
            continue
        except OSError as error:
            tell(name, f"resisted: {error}")
            continue
        count, total = rows.get(label, (0, 0))
        rows[label] = count + 1, total + size
    print_table(rows)


def main(arguments):
    if arguments not in (["list"], ["clear"]):
        sys.exit("usage: leftovers.py list|clear")
    temporary_directory = os.environ.get("TMPDIR", "")
    if not os.path.isabs(temporary_directory) or not os.path.isdir(temporary_directory):
        sys.exit("leftovers: TMPDIR must name the temporary directory by an absolute path")
    sweep(temporary_directory, os.getuid(), time.time(), arguments == ["clear"])


if __name__ == "__main__":
    main(sys.argv[1:])
