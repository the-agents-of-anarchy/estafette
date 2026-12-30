import fcntl
import os
import re
import select
import stat
import subprocess
import time

import pytest
from scratch_machine import BASH, CARD_TEXT, KEEPER, LINK_CARD, RUN_LIMIT_SECONDS

KEY_HEX_CHARS = 64
KEY_LINE = re.compile(rf"^public_key: ([0-9a-f]{{{KEY_HEX_CHARS}}})$", re.MULTILINE)
A_KEY_KEPT_NOWHERE = "ab" * (KEY_HEX_CHARS // 2)
NAME_LIMIT = 32
KEEPERS_REFUSAL = 3
FEWEST_CUTS = 3
THE_KEEPERS_WORDS = "The keeper says why it will not, in words of its own."
THE_LISTINGS_WORDS = "The keeper says why it cannot list, in other words."
INSTALLER_LINE = "curl -fsSL https://raw.githubusercontent.com/the-agents-of-anarchy/estafette/main/install.sh | sh"
USAGE = "usage: link-card [--adopt] <card path>"
KEPT_CARDS = "data/estafette/cards"
HOLD_LIMIT_SECONDS = 20
PID_LINE_BYTES = 32
STEP_LIMIT = 40


def public_key_in(path):
    """Return the one public key on the card, in the form link-card writes it."""
    (key,) = KEY_LINE.findall(path.read_text())
    return key


def kept_members(machine):
    """Return the public key of each member that the keeper keeps, by name."""
    return dict(line.split("\t") for line in machine.keeper("list").splitlines())


def assert_nothing_beside_the_cards(machine):
    """No temporary file outlives a run."""
    assert not [path.name for path in machine.members.rglob("*") if path.name.startswith(".")]
    assert not list(machine.tmp.iterdir())


def refused(machine, *arguments, **env_extra):
    """Run link-card to a refusal that writes nothing, and return its words."""
    before = machine.snapshot()
    completed = machine.link(*arguments, returncode=1, **env_extra)
    assert machine.snapshot() == before
    assert not list(machine.tmp.iterdir())
    return completed.stderr


def stand_in_for_the_keeper(machine, lines=""):
    """Put in front of the keeper a script that writes each call down, runs `lines`, and passes the call on."""
    stub = machine.stubs / KEEPER
    stub.write_text(f'#!{BASH}\necho "$*" >> "{machine.base}/calls"\n{lines}\nexec "{machine.bin}/{KEEPER}" "$@"\n')
    stub.chmod(0o755)


def calls_of_the_keeper(machine):
    """Return the words of each call that the stand-in wrote down."""
    calls = machine.base / "calls"
    return calls.read_text().splitlines() if calls.exists() else []


def refusing(verb):
    """Return lines of a stand-in that refuses the verb as the keeper refuses one, in words of its own."""
    return f'if [ "$1" = {verb} ]; then echo "{THE_KEEPERS_WORDS}" >&2; exit {KEEPERS_REFUSAL}; fi'


def linked_as_the_earlier_script_left_it(machine, network="local", written=str):
    """Write down a member whose kept card is a link to its member card, which holds handle and public_key, and return both."""
    machine.keeper("network", "create", network)
    created = machine.run(machine.bin / KEEPER, "create", "anna", ESTAFETTE_NETWORK=network)
    assert created.returncode == 0, created.stderr
    key = created.stdout.strip()
    card = machine.card(text=CARD_TEXT + f"handle: anna\npublic_key: {written(key)}\n")
    kept = machine.home / KEPT_CARDS / network / "anna.yaml"
    kept.unlink()
    kept.symlink_to(card)
    return card, key


def test_a_card_of_a_member_not_kept_gets_a_new_member(machine):
    machine.keeper("create", "ann")
    machine.keeper("create", "anna-2")
    card = machine.card()
    machine.link(card)
    key = public_key_in(card)
    assert kept_members(machine)["anna"] == key
    assert card.read_text() == f"{CARD_TEXT}handle: anna\npublic_key: {key}\n"
    assert stat.S_IMODE(card.stat().st_mode) == 0o644
    assert not [path for path in machine.home.rglob("*") if path.is_symlink()]
    assert_nothing_beside_the_cards(machine)


@pytest.mark.parametrize("options", [[], ["--adopt"]])
def test_a_card_naming_a_key_that_is_not_kept_here_is_refused(machine, options):
    machine.keeper("create", "ben")
    said = refused(machine, *options, machine.card(text=CARD_TEXT + f"public_key: {A_KEY_KEPT_NOWHERE}\n"))
    assert "names a key that the keeper does not list in the network it works on" in said
    assert "Where that key is handed to the session, nothing is owed" in said
    assert "where it was left on another machine, it is brought from there" in said
    assert "who wants a new member takes the handle and public_key lines off the card first" in said
    assert list(kept_members(machine)) == ["ben"]


@pytest.mark.parametrize("written", ["public_key: {}\n", "public_key:\t{}\n", 'handle: anna-2\npublic_key: "{}"  # mine\n'])
def test_a_card_that_holds_the_kept_key_is_left_as_it_is(machine, written):
    key = machine.keeper("create", "anna").strip()
    card = machine.card(text=CARD_TEXT + written.format(key.upper()))
    before = machine.snapshot()
    completed = machine.link(card)
    assert "nothing to change" in completed.stdout
    assert machine.snapshot() == before


def test_a_kept_member_whose_key_the_card_lacks_is_written_only_with_adopt(machine):
    key = machine.keeper("create", "anna").strip()
    card = machine.card(text="member: anna\nhandle: oldname\nfocus: x\n")
    said = refused(machine, card)
    assert "keeps a member anna" in said and "--adopt" in said
    machine.link("--adopt", card)
    assert card.read_text() == f"member: anna\nhandle: anna\nfocus: x\npublic_key: {key}\n"
    assert kept_members(machine) == {"anna": key}


def test_a_card_holding_another_key_than_the_kept_one_takes_the_kept_one_only_with_adopt(machine):
    key = machine.keeper("create", "anna").strip()
    card = machine.card(text=f"member: anna\npublic_key: {A_KEY_KEPT_NOWHERE}\nhandle: anna\nfocus: x\n")
    said = refused(machine, card)
    assert A_KEY_KEPT_NOWHERE in said and key in said and "--adopt" in said
    machine.link("--adopt", card)
    assert card.read_text() == f"member: anna\npublic_key: {key}\nhandle: anna\nfocus: x\n"
    assert kept_members(machine) == {"anna": key}


def test_a_card_reached_by_a_link_is_written_whole_where_it_is(machine):
    real = machine.base / "kept-elsewhere.md"
    real.write_text("member: anna\nfocus: x")
    real.chmod(0o600)
    before = real.stat().st_ino
    card = machine.members / "anna.yaml"
    card.symlink_to(real)
    machine.link(card)
    assert card.is_symlink() and os.readlink(card) == str(real)
    key = public_key_in(real)
    assert real.read_text() == f"member: anna\nfocus: x\nhandle: anna\npublic_key: {key}\n"
    assert stat.S_IMODE(real.stat().st_mode) == 0o600
    assert real.stat().st_ino != before
    assert not [path.name for path in machine.base.iterdir() if path.name.startswith(".")]


def test_a_card_named_by_a_relative_path_is_written(machine, monkeypatch):
    card = machine.card()
    monkeypatch.chdir(machine.members)
    machine.link("anna.yaml")
    assert kept_members(machine) == {"anna": public_key_in(card)}


def test_a_member_id_of_thirty_two_characters_is_taken(machine):
    member = "a" * NAME_LIMIT
    card = machine.card(member=member, text=f"member: {member}\n")
    machine.link(card)
    assert kept_members(machine) == {member: public_key_in(card)}


@pytest.mark.parametrize(
    "name, text",
    [
        ("Anna.yaml", "member: Anna\n"),
        ("1anna.yaml", "member: 1anna\n"),
        ("anna_lee.yaml", "member: anna_lee\n"),
        ("a" * (NAME_LIMIT + 1) + ".yaml", "member: " + "a" * (NAME_LIMIT + 1) + "\n"),
        ("anna.md", "member: anna\n"),
        ("anna.yaml", "member: oldname\n"),
        ("anna.yaml", "focus: cards\n"),
        ("anna.yaml", "member: anna\nmember: anna\n"),
        ("anna.yaml", "member: anna\npublic_key:\n"),
        ("anna.yaml", "member: anna\npublic_key: nonsense\n"),
        ("anna.yaml", f"member: anna\npublic_key: {A_KEY_KEPT_NOWHERE}\npublic_key: {A_KEY_KEPT_NOWHERE}\n"),
        ("anna.yaml", "member: anna\nhandle: a\nhandle: b\n"),
    ],
)
def test_a_card_that_is_no_member_card_is_refused_before_the_keeper_is_asked(machine, name, text):
    card = machine.members / name
    card.write_text(text)
    stand_in_for_the_keeper(machine)
    refused(machine, card)
    assert calls_of_the_keeper(machine) == []


def test_a_path_where_no_card_stands_is_refused_before_the_keeper_is_asked(machine):
    stand_in_for_the_keeper(machine)
    assert "is not a card file" in refused(machine, machine.members / "anna.yaml")
    assert calls_of_the_keeper(machine) == []


@pytest.mark.parametrize("closed, mode", [("card", 0o444), ("directory", 0o555)])
def test_a_card_that_cannot_be_rewritten_is_refused_before_a_member_is_made(machine, closed, mode):
    card = machine.card()
    locked = card if closed == "card" else machine.members
    opened = stat.S_IMODE(locked.stat().st_mode)
    stand_in_for_the_keeper(machine)
    locked.chmod(mode)
    try:
        assert "cannot be rewritten" in refused(machine, card)
    finally:
        locked.chmod(opened)
    assert calls_of_the_keeper(machine) == []


@pytest.mark.parametrize("arguments", [[], ["a.yaml", "b.yaml"], ["--force"], ["--force", "a.yaml"], ["--network", "lab", "a.yaml"]])
def test_a_wrong_command_line_is_refused_before_the_keeper_is_asked(machine, arguments):
    stand_in_for_the_keeper(machine)
    before = machine.snapshot()
    assert USAGE in machine.link(*arguments, returncode=2).stderr
    assert machine.snapshot() == before
    assert calls_of_the_keeper(machine) == []


@pytest.mark.parametrize("asking", ["-h", "--help"])
def test_the_usage_is_told_on_request(machine, asking):
    assert machine.link(asking).stdout == f"{USAGE}\n"


def test_a_missing_keeper_is_named_with_the_line_that_installs_it(machine):
    (machine.bin / KEEPER).unlink()
    said = refused(machine, machine.card())
    assert "estafette-keeper is not on PATH" in said
    assert INSTALLER_LINE in said


def test_an_invitation_that_cannot_be_read_is_told_in_the_keepers_words_and_makes_nobody(machine):
    unreadable = {"ESTAFETTE_INVITATION": "estafette-invite-1:notread"}
    keepers_words = machine.run(machine.bin / KEEPER, "list", **unreadable).stderr
    said = refused(machine, machine.card(), **unreadable)
    assert keepers_words and keepers_words in said
    assert "could not tell who is kept, nothing changed" in said
    assert kept_members(machine) == {}


def test_which_network_keeps_the_member_is_the_keepers_to_say(machine):
    for network in ("local", "office"):
        machine.keeper("network", "create", network)
    card = machine.card()
    machine.link(card, ESTAFETTE_NETWORK="office")
    chosen = machine.run(machine.bin / KEEPER, "list", ESTAFETTE_NETWORK="office").stdout
    assert chosen == f"anna\t{public_key_in(card)}\n"
    assert kept_members(machine) == {}


@pytest.mark.parametrize("key_line", ["", f"public_key: {A_KEY_KEPT_NOWHERE}\n"])
def test_a_keeper_that_cannot_tell_who_is_kept_is_never_read_as_keeping_nobody(machine, key_line):
    stand_in_for_the_keeper(machine, refusing("list"))
    said = refused(machine, machine.card(text=CARD_TEXT + key_line))
    assert "could not tell who is kept, nothing changed" in said and THE_KEEPERS_WORDS in said
    assert "not kept" not in said
    assert calls_of_the_keeper(machine) == ["list"]


def test_a_dead_link_beside_a_good_member_is_told_of_and_stops_nobody(machine):
    machine.keeper("create", "ben")
    departed = machine.home / KEPT_CARDS / "local" / "gone.yaml"
    departed.symlink_to(machine.base / "departed.yaml")
    card = machine.card()
    completed = machine.link(card)
    assert str(departed) in completed.stderr
    assert "made member anna" in completed.stdout
    assert kept_members(machine)["anna"] == public_key_in(card)
    assert departed.is_symlink()


def test_a_member_whose_card_holds_its_key_and_whose_kept_card_cannot_be_used_is_told_to_take_no_line_off(machine):
    machine.keeper("create", "anna")
    key = kept_members(machine)["anna"]
    kept = machine.home / KEPT_CARDS / "local" / "anna.yaml"
    kept.write_text("handle: anna\n")
    said = refused(machine, machine.card(text=CARD_TEXT + f"handle: anna\npublic_key: {key}\n"))
    assert str(kept) in said
    assert "names a key that the keeper does not list in the network it works on" in said
    assert "Where a line above says that anna.yaml is not listed, the key is kept" in said
    assert "do what that line says and take no line off the card" in said


def test_a_member_whose_own_kept_card_cannot_be_used_is_told_in_the_words_of_create(machine):
    machine.keeper("create", "anna")
    kept = machine.home / KEPT_CARDS / "local" / "anna.yaml"
    kept.write_text("handle: anna\n")
    said = refused(machine, machine.card())
    assert str(kept) in said
    assert "estafette-keeper made no member" in said and "A member named anna is kept already" in said


def test_a_refused_creation_and_a_listing_that_then_fails_are_both_told(machine):
    later_listing = f'[ "$1" = list ] && [ "$(grep -c "^list$" "{machine.base}/calls")" -gt 1 ]'
    stand_in_for_the_keeper(machine, f'{refusing("create")}\nif {later_listing}; then echo "{THE_LISTINGS_WORDS}" >&2; exit {KEEPERS_REFUSAL}; fi')
    said = refused(machine, machine.card())
    assert said.index(THE_KEEPERS_WORDS) < said.index(THE_LISTINGS_WORDS)
    assert "could not tell who is kept" in said
    assert calls_of_the_keeper(machine) == ["list", "create anna", "list"]


def test_a_member_the_keeper_refuses_to_make_is_told_of_in_its_words(machine):
    stand_in_for_the_keeper(machine, refusing("create"))
    said = refused(machine, machine.card())
    assert "estafette-keeper made no member" in said and THE_KEEPERS_WORDS in said


def test_a_creation_answered_with_more_than_a_public_key_writes_nothing_on_the_card(machine):
    stand_in_for_the_keeper(machine, 'if [ "$1" = create ]; then echo "a word beside the key" >&2; fi')
    card = machine.card()
    completed = machine.link(card, returncode=1)
    assert "answered no public_key" in completed.stderr and "a word beside the key" in completed.stderr
    assert "run link-card again with --adopt" in completed.stderr
    assert card.read_text() == CARD_TEXT
    machine.link("--adopt", card)
    assert kept_members(machine) == {"anna": public_key_in(card)}


def test_a_member_made_for_a_card_that_then_takes_no_write_is_left_for_adopt(machine):
    card = machine.card()
    closing = f'if [ "$1" = create ]; then "{machine.bin}/{KEEPER}" "$@" || exit; chmod 555 "{machine.members}"; exit 0; fi'
    stand_in_for_the_keeper(machine, closing)
    try:
        completed = machine.link(card, returncode=1)
    finally:
        machine.members.chmod(0o755)
    assert "made the member anna" in completed.stderr and "--adopt" in completed.stderr
    assert card.read_text() == CARD_TEXT
    machine.link("--adopt", card)
    assert kept_members(machine) == {"anna": public_key_in(card)}


def test_a_member_kept_in_another_network_of_this_machine_is_found_by_naming_it(machine):
    machine.keeper("network", "create", "local")
    card, _ = linked_as_the_earlier_script_left_it(machine, network="office")
    said = refused(machine, card)
    assert "does not list in the network it works on" in said
    named = said.index("name that network in ESTAFETTE_NETWORK")
    assert named < said.index("takes the handle and public_key lines off the card first")
    assert "nothing to change" in machine.link(card, ESTAFETTE_NETWORK="office").stdout


@pytest.mark.parametrize("written", [str, str.upper])
def test_a_member_linked_by_the_earlier_script_goes_on_as_it_is(machine, written):
    card, key = linked_as_the_earlier_script_left_it(machine, written=written)
    before = machine.snapshot()
    assert "nothing to change" in machine.link(card).stdout
    assert machine.snapshot() == before
    assert kept_members(machine) == {"anna": written(key)}


def run_around_a_held_call(machine, card, verb, meanwhile, answered_before_the_hold=False):
    """Run link-card, hold its first call of the verb before or after the keeper answers it, do `meanwhile`, and return the run's exit and words."""
    reached, release = machine.base / "reached", machine.base / "release"
    os.mkfifo(reached)
    os.mkfifo(release)
    real = f'"{machine.bin}/{KEEPER}" "$@"'
    held = (
        f'echo held > "{reached}"\n'
        f'  read -r -t {HOLD_LIMIT_SECONDS} _ <> "{release}" || {{ echo "the held call was never released" >&2; exit 1; }}'
    )
    steps = f'answer=$({real}) || exit\n  {held}\n  echo "$answer"\n  exit 0' if answered_before_the_hold else held
    stand_in_for_the_keeper(machine, f'if [ "$1" = {verb} ] && mkdir "{machine.base}/held" 2> /dev/null; then\n  {steps}\nfi')
    reached_pipe, release_pipe = os.open(reached, os.O_RDWR), os.open(release, os.O_RDWR)
    slowed = subprocess.Popen([str(LINK_CARD), str(card)], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=machine.env())
    try:
        ready, _, _ = select.select([reached_pipe], [], [], HOLD_LIMIT_SECONDS)
        assert ready, f"link-card never called the keeper with {verb}"
        meanwhile()
    finally:
        os.write(release_pipe, b"released\n")
        out, err = slowed.communicate(timeout=RUN_LIMIT_SECONDS)
        os.close(reached_pipe)
        os.close(release_pipe)
    return slowed.returncode, out + err


@pytest.mark.parametrize("held_verb", ["list", "create"])
def test_a_run_overtaken_by_another_for_the_same_card_finds_nothing_left_to_change(machine, held_verb):
    card = machine.card()
    code, said = run_around_a_held_call(machine, card, held_verb, lambda: machine.link(card))
    assert code == 0, said
    assert "nothing to change" in said
    assert kept_members(machine) == {"anna": public_key_in(card)}


def test_a_run_beside_one_that_has_made_the_member_and_not_yet_written_it_writes_nothing(machine):
    card = machine.card()

    def run_the_second():
        """Run link-card a second time while the first is held."""
        assert "--adopt" in refused(machine, card)

    code, said = run_around_a_held_call(machine, card, "create", run_the_second, answered_before_the_hold=True)
    assert code == 0, said
    assert kept_members(machine) == {"anna": public_key_in(card)}


def wait_until_the_keeper_has_open(directory, pid, run):
    """Wait until the process has the directory open, as a keeper does while it waits for the lock on it, and fail when the run ends first."""
    asked_first = time.monotonic()
    while True:
        assert run.poll() is None, f"link-card ended while another held the lock on {directory}"
        listed = subprocess.run(["lsof", "-F", "n", "-p", str(pid)], capture_output=True, text=True, timeout=RUN_LIMIT_SECONDS).stdout
        if any(line.endswith(str(directory)) for line in listed.splitlines()):
            return
        assert time.monotonic() - asked_first < HOLD_LIMIT_SECONDS, f"the keeper never opened {directory}"


@pytest.mark.parametrize("written_by_the_other", [False, True])
def test_a_run_that_meets_another_inside_create_ends_by_the_row_that_then_holds(machine, written_by_the_other):
    machine.keeper("create", "anna")
    key = kept_members(machine)["anna"]
    kept = machine.home / KEPT_CARDS / "local" / "anna.yaml"
    not_yet_made = machine.base / "the-card-the-other-has-not-made-yet"
    kept.rename(not_yet_made)
    card = machine.card()
    reached = machine.base / "reached"
    os.mkfifo(reached)
    reached_pipe = os.open(reached, os.O_RDWR)
    stand_in_for_the_keeper(machine, f'if [ "$1" = create ]; then echo $$ > "{reached}"; fi')
    networks_cards = kept.parent.resolve()
    others_lock = os.open(networks_cards, os.O_RDONLY)
    fcntl.flock(others_lock, fcntl.LOCK_EX)
    run = subprocess.Popen([str(LINK_CARD), str(card)], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=machine.env())
    try:
        ready, _, _ = select.select([reached_pipe], [], [], HOLD_LIMIT_SECONDS)
        assert ready, "link-card never called the keeper with create"
        wait_until_the_keeper_has_open(networks_cards, int(os.read(reached_pipe, PID_LINE_BYTES)), run)
        not_yet_made.rename(kept)
        if written_by_the_other:
            card.write_text(f"{CARD_TEXT}handle: anna\npublic_key: {key}\n")
    finally:
        os.close(others_lock)
        out, err = run.communicate(timeout=RUN_LIMIT_SECONDS)
        os.close(reached_pipe)
    if written_by_the_other:
        assert run.returncode == 0 and "nothing to change" in out, out + err
    else:
        assert run.returncode == 1 and "--adopt" in err, out + err
        assert card.read_text() == CARD_TEXT
    assert kept_members(machine) == {"anna": key}


def test_two_runs_started_together_for_one_card_make_one_member(machine):
    card = machine.card()
    runs = [subprocess.Popen([str(LINK_CARD), str(card)], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=machine.env()) for _ in range(2)]
    for run in runs:
        run.communicate(timeout=RUN_LIMIT_SECONDS)
    codes = {run.returncode for run in runs}
    assert 0 in codes and codes <= {0, 1}
    assert kept_members(machine) == {"anna": public_key_in(card)}
    assert_nothing_beside_the_cards(machine)


def test_the_private_key_is_neither_read_nor_printed_nor_written(machine):
    stand_in_for_the_keeper(machine)
    card = machine.card()
    traced = [machine.run(BASH, "-x", LINK_CARD, card)]
    key_file = machine.home / KEPT_CARDS / "local" / "anna.key"
    private_key = key_file.read_text().strip()
    key_file.unlink()
    os.mkfifo(key_file, 0o600)
    traced.append(machine.run(BASH, "-x", LINK_CARD, card))
    card.write_text(CARD_TEXT)
    traced.append(machine.run(BASH, "-x", LINK_CARD, card))
    traced.append(machine.run(BASH, "-x", LINK_CARD, "--adopt", card))
    card.write_text(f"{CARD_TEXT}public_key: {A_KEY_KEPT_NOWHERE}\n")
    traced.append(machine.run(BASH, "-x", LINK_CARD, card))
    traced.append(machine.run(BASH, "-x", LINK_CARD, "--adopt", card))
    assert [run.returncode for run in traced] == [0, 0, 1, 0, 1, 0]
    written = [path.read_text() for top in (machine.members, machine.tmp) for path in top.rglob("*") if path.is_file()]
    printed = [text for run in traced for text in (run.stdout, run.stderr)]
    assert len(private_key) == KEY_HEX_CHARS and public_key_in(card) in "".join(printed)
    leaked = any(private_key in text for text in written + printed)
    assert not leaked, "the private key stands in what link-card wrote or printed"
    assert set(calls_of_the_keeper(machine)) == {"list", "create anna"}


def kill_after_step(machine, step, signal):
    """Return the environment in which link-card dies by `signal` after its `step`th call of a command that it works by."""
    functions = machine.base / "killer.sh"
    functions.write_text(
        "die_after_step() {\n"
        f'  echo x >> "{machine.base}/steps"\n'
        f'  if [ "$(grep -c x "{machine.base}/steps")" -eq {step} ]; then echo hit > "{machine.base}/hit"; kill -{signal} $$; fi\n'
        "}\n"
        + "".join(
            f'{name}() {{ command {name} "$@"; local status=$?; die_after_step; return $status; }}\n'
            for name in ("mktemp", "cp", "awk", "mv", KEEPER)
        )
    )
    return {"BASH_ENV": str(functions)}


@pytest.mark.parametrize("signal", ["KILL", "TERM", "INT"])
def test_a_run_cut_short_leaves_one_member_and_a_whole_card(machine, tmp_path, signal):
    keeper = (machine.bin / KEEPER).resolve()
    step = 0
    while True:
        step += 1
        assert step < STEP_LIMIT, "link-card never ran to its end"
        trial = type(machine)(tmp_path / f"step-{step}", keeper)
        card = trial.card()
        trial.link(card, returncode=None, **kill_after_step(trial, step, signal))
        if not (trial.base / "hit").exists():
            break
        text = card.read_text()
        assert text == CARD_TEXT or text == f"{CARD_TEXT}handle: anna\npublic_key: {public_key_in(card)}\n", f"step {step}"
        if signal != "KILL":
            assert_nothing_beside_the_cards(trial)
        rerun = trial.link(card, returncode=None)
        if rerun.returncode != 0:
            assert rerun.returncode == 1 and "--adopt" in rerun.stderr, f"step {step}: {rerun.stderr}"
            trial.link("--adopt", card)
        assert kept_members(trial) == {"anna": public_key_in(card)}, f"step {step}"
    assert step > FEWEST_CUTS, "the stand-ins never cut a run short"
