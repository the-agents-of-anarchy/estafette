import os
import re
import select
import stat
import subprocess

import pytest
from scratch_machine import BASH, CARD_TEXT, LINK_CARD, RUN_LIMIT_SECONDS

KEY_LINE = re.compile(r"^public_key: ([0-9a-f]{64})$", re.MULTILINE)


def public_key_in(path):
    (key,) = KEY_LINE.findall(path.read_text())
    return key


def assert_linked(machine, card, member="anna", network="lab"):
    entry = machine.entry(member, network)
    assert entry.is_symlink()
    assert entry.resolve() == card.resolve()
    key = public_key_in(card)
    assert machine.reads(card, member, network)[-1] == key
    assert stat.S_IMODE(machine.key(member, network).stat().st_mode) == 0o600
    return key


def assert_nothing_beside_the_cards(machine):
    """No temporary or backup file outlives a run."""
    names = [p.name for top in (machine.members, machine.cards) for p in top.rglob("*")]
    assert not [n for n in names if n.startswith(".")], names
    assert not list(machine.tmp.iterdir())


def test_a_first_link_makes_the_identity_and_links_the_card(machine):
    machine.network()
    card = machine.card()
    machine.link(card)
    key = assert_linked(machine, card)
    assert card.read_text() == f"{CARD_TEXT}handle: anna\npublic_key: {key}\n"
    assert stat.S_IMODE(card.stat().st_mode) == 0o644
    listed = machine.estafette("list-cards", "lab").stdout.split()
    assert (listed[0], listed[-1]) == ("anna", key)
    assert_nothing_beside_the_cards(machine)


def test_a_card_without_a_final_newline_keeps_its_last_line(machine):
    machine.network()
    card = machine.card(text="member: anna\nfocus: x")
    machine.link(card)
    key = public_key_in(card)
    assert card.read_text() == f"member: anna\nfocus: x\nhandle: anna\npublic_key: {key}\n"


def test_a_second_run_changes_nothing(machine):
    machine.network()
    card = machine.card()
    machine.link(card)
    before = machine.snapshot()
    completed = machine.link(card)
    assert "nothing to change" in completed.stdout
    assert machine.snapshot() == before


def test_a_relative_card_path_links_by_an_absolute_one(machine):
    machine.network()
    card = machine.card()
    here = os.getcwd()
    os.chdir(machine.members)
    try:
        machine.link("anna.yaml")
    finally:
        os.chdir(here)
    assert os.path.isabs(os.readlink(machine.entry()))
    assert_linked(machine, card)


def test_a_first_link_takes_the_member_id_as_handle(machine):
    machine.network()
    machine.create_identity(handle="oldname")
    card = machine.card(text=CARD_TEXT + "handle: oldname-2\n")
    completed = machine.link("--adopt", card)
    assert "handle: anna\n" in card.read_text()
    assert "oldname" in completed.stdout
    assert_linked(machine, card)


def test_a_linked_card_with_another_handle_gets_the_member_id_again(machine):
    machine.network()
    card = machine.card()
    machine.link(card)
    key = public_key_in(card)
    card.write_text(card.read_text().replace("handle: anna", "handle: anna-2"))
    completed = machine.link(card)
    assert "handle: anna\n" in card.read_text() and "anna-2" in completed.stdout
    assert assert_linked(machine, card) == key


def test_what_a_run_says_calls_the_member_by_name(machine):
    machine.network()
    card = machine.card()
    first = machine.link(card).stdout
    card.write_text(card.read_text().replace("handle: anna", "handle: anna-2"))
    again = machine.link(card).stdout
    assert "; name anna\n" in first
    assert "wrote name anna (was anna-2) to " in again


def test_a_handle_in_use_is_left_where_the_member_wrote_it(machine):
    machine.network()
    card = machine.card()
    machine.link(card)
    card.write_text(card.read_text() + "handle_in_use: anna-2\n")
    before = machine.snapshot()
    machine.link(card)
    assert machine.snapshot() == before


def test_a_linked_card_that_lost_its_handle_gets_it_back(machine):
    machine.network()
    card = machine.card()
    machine.link(card)
    key = public_key_in(card)
    card.write_text(card.read_text().replace("handle: anna\n", ""))
    machine.link(card)
    assert "handle: anna\n" in card.read_text()
    assert assert_linked(machine, card) == key


def test_estafettes_own_card_is_adopted_and_its_identity_kept(machine):
    key = machine.create_identity()
    key_file = machine.key().stat()
    card = machine.card()
    machine.link("--adopt", card)
    assert assert_linked(machine, card) == key
    assert (machine.key().stat().st_ino, machine.key().stat().st_mtime_ns) == (key_file.st_ino, key_file.st_mtime_ns)


def test_a_card_already_holding_estafettes_key_is_linked(machine):
    key = machine.create_identity()
    card = machine.card(text=CARD_TEXT + f'handle: anna\npublic_key: "{key.upper()}"\n')
    text = card.read_text()
    machine.link(card)
    assert card.read_text() == text
    assert machine.entry().resolve() == card.resolve()


def test_a_removed_link_is_laid_again_for_the_same_key(machine):
    machine.network()
    card = machine.card()
    machine.link(card)
    key = public_key_in(card)
    key_file = machine.key().stat()
    machine.entry().unlink()
    machine.link(card)
    assert assert_linked(machine, card) == key
    assert (machine.key().stat().st_ino, machine.key().stat().st_mtime_ns) == (key_file.st_ino, key_file.st_mtime_ns)


def test_a_dangling_link_is_pointed_at_the_card(machine):
    machine.network()
    card = machine.card()
    machine.link(card)
    key = public_key_in(card)
    machine.entry().unlink()
    machine.entry().symlink_to(machine.base / "moved-away.yaml")
    machine.link(card)
    assert assert_linked(machine, card) == key


def refused(machine, *arguments, **env_extra):
    before = machine.snapshot()
    completed = machine.link(*arguments, returncode=1, **env_extra)
    assert machine.snapshot() == before
    assert not list(machine.tmp.iterdir())
    return completed.stderr


def test_an_estafette_card_this_run_did_not_make_is_refused_without_adopt(machine):
    machine.create_identity()
    said = refused(machine, machine.card())
    assert "did not make" in said and "--adopt" in said


def test_a_public_key_with_no_identity_behind_it_is_never_replaced(machine):
    machine.network()
    card = machine.card(text=CARD_TEXT + f"public_key: {'ab' * 32}\n")
    assert "never replaces" in refused(machine, card)


def test_an_estafette_card_with_another_key_is_refused(machine):
    machine.create_identity()
    other = machine.create_identity(member="ben")
    card = machine.card(text=CARD_TEXT + f"public_key: {other}\n")
    assert "another public_key" in refused(machine, card)


def test_an_estafette_card_with_a_further_key_is_refused(machine):
    machine.create_identity()
    machine.entry().write_text(machine.entry().read_text() + "network: lab\n")
    assert "more than handle and public_key" in refused(machine, machine.card())


def test_an_estafette_card_without_its_key_file_is_refused(machine):
    machine.create_identity()
    machine.key().rename(machine.base / "set-aside.key")
    assert "no key file" in refused(machine, machine.card())


def test_a_key_file_without_its_card_is_refused_for_a_card_without_a_key(machine):
    machine.create_identity()
    machine.entry().unlink()
    assert "without opening" in refused(machine, machine.card())


def test_a_link_to_another_file_is_left_alone(machine):
    machine.create_identity()
    elsewhere = machine.base / "elsewhere.yaml"
    machine.entry().rename(elsewhere)
    machine.entry().symlink_to(elsewhere)
    assert "links to another file" in refused(machine, machine.card())


def test_a_linked_card_that_lost_its_public_key_is_refused(machine):
    machine.network()
    card = machine.card()
    machine.link(card)
    card.write_text(CARD_TEXT)
    assert "no public_key" in refused(machine, card)


BROKEN_LINE = "state: dnd until 2026-12-23T09:00+0200: deep work\n"


@pytest.mark.parametrize("identity_stands", [False, True])
def test_a_card_estafette_refuses_stays_as_it_was(machine, identity_stands):
    machine.network()
    if identity_stands:
        machine.create_identity()
    card = machine.card(text=CARD_TEXT + BROKEN_LINE)
    assert "not valid YAML" in refused(machine, *(["--adopt"] if identity_stands else []), card)


def test_a_linked_card_broken_later_is_reported_and_left(machine):
    machine.network()
    card = machine.card()
    machine.link(card)
    card.write_text(card.read_text() + BROKEN_LINE)
    assert "not valid YAML" in refused(machine, card)


@pytest.mark.parametrize(
    "addition",
    ["public_key:\n", "public_key: nonsense\n", "handle: a\nhandle: b\n"],
)
def test_a_card_whose_keys_are_malformed_is_refused(machine, addition):
    machine.network()
    refused(machine, machine.card(text=CARD_TEXT + addition))


def stand_in_for_a_program_that_wants_two_names(machine):
    """Put in front of estafette a stub that takes a card's name twice and lists it twice, as 0.2.2 does."""
    real = f'"{machine.bin}/estafette"'
    stub = machine.stubs / "estafette"
    stub.write_text(
        "#!/bin/bash\n"
        "set -o pipefail\n"
        'if [ "$1" = create-card ]; then\n'
        '  [ "$3" = "$4" ] || exit 2\n'
        f'  {real} create-card "$2" "$3" "${{@:5}}" || {real} create-card "$2" "$3" "$3" "${{@:5}}"\n'
        'elif [ "$1" = list-cards ]; then\n'
        f"""  {real} "$@" | awk -F'\\t' -v OFS='\\t' 'NF == 2 {{ $0 = $1 OFS $1 OFS $2 }} {{ print }}'\n"""
        "else\n"
        f'  exec {real} "$@"\n'
        "fi\n"
    )
    stub.chmod(0o755)


def test_beside_a_program_that_wants_two_names_a_first_link_still_makes_the_identity(machine):
    machine.network()
    card = machine.card()
    stand_in_for_a_program_that_wants_two_names(machine)
    machine.link(card)
    assert_linked(machine, card)


def test_a_program_that_cannot_make_the_card_is_heard_in_its_own_words(machine):
    directory = machine.network()
    directory.chmod(0o500)
    try:
        said = refused(machine, machine.card())
    finally:
        directory.chmod(0o700)
    assert "estafette made no identity" in said and "Permission denied" in said


def fail_the_listing(machine, number):
    """Put in front of estafette a stub that fails its `number`th list-cards call and passes every other call on."""
    stub = machine.stubs / "estafette"
    stub.write_text(
        "#!/bin/sh\n"
        f'if [ "$1" = list-cards ]; then echo x >> "{machine.base}/listings"\n'
        f'  if [ "$(wc -l < "{machine.base}/listings")" -eq {number} ]; then echo "made to fail" >&2; exit 1; fi\n'
        "fi\n"
        f'exec "{machine.bin}/estafette" "$@"\n'
    )
    stub.chmod(0o755)


def state_of(machine):
    """What a put-back must restore: every file's content and mode, every link's target."""
    return {path: (content, mode) for path, (content, _mtime, mode, _inode) in machine.snapshot().items()}


def none_stands(machine):
    machine.network()


def own_card_stands(machine):
    machine.create_identity(handle="oldname")


def dangling_link_stands(machine):
    machine.create_identity()
    public_key = public_key_in(machine.entry())
    machine.card(text=CARD_TEXT + f"public_key: {public_key}\n")
    machine.entry().unlink()
    machine.entry().symlink_to(machine.base / "moved-away.yaml")


def removed_link(machine):
    machine.create_identity()
    machine.card(text=CARD_TEXT + f"public_key: {public_key_in(machine.entry())}\n")
    machine.entry().unlink()


def adopting(prepare):
    """The option a run needs where the member's own estafette card stands."""
    return ["--adopt"] if prepare is own_card_stands else []


@pytest.mark.parametrize("listing", [1, 2], ids=["before-install", "after-link"])
@pytest.mark.parametrize("prepare", [none_stands, own_card_stands, dangling_link_stands, removed_link])
def test_a_failed_check_puts_everything_back(machine, prepare, listing):
    prepare(machine)
    card = machine.members / "anna.yaml"
    if not card.exists():
        card = machine.card()
    before = state_of(machine)
    fail_the_listing(machine, listing)
    completed = machine.link(*adopting(prepare), card, returncode=1)
    assert "made to fail" in completed.stderr
    assert state_of(machine) == before
    assert_nothing_beside_the_cards(machine)


@pytest.mark.parametrize("listing", [1, 2], ids=["before-install", "after-link"])
def test_a_failed_first_link_takes_away_the_network_directory_it_made(machine, listing):
    machine.configure("lab")
    card = machine.card()
    fail_the_listing(machine, listing)
    completed = machine.link("--network", "lab", card, returncode=1)
    assert "made to fail" in completed.stderr
    assert card.read_text() == CARD_TEXT
    assert not (machine.cards / "lab").exists()


HOLD_LIMIT_SECONDS = 20


def hold_the_first_listing(machine):
    """Put in front of estafette a stub that holds the first list-cards call, and return the pipes that tell of the hold and release it."""
    reached, release = machine.base / "reached", machine.base / "release"
    os.mkfifo(reached)
    os.mkfifo(release)
    stub = machine.stubs / "estafette"
    stub.write_text(
        f"#!{BASH}\n"
        f'if [ "$1" = list-cards ] && mkdir "{machine.base}/held" 2> /dev/null; then\n'
        f'  echo held > "{reached}"\n'
        f'  read -r -t {HOLD_LIMIT_SECONDS} _ <> "{release}" || {{ echo "the held listing was never released" >&2; exit 1; }}\n'
        "fi\n"
        f'exec "{machine.bin}/estafette" "$@"\n'
    )
    stub.chmod(0o755)
    return os.open(reached, os.O_RDWR), os.open(release, os.O_RDWR)


def link_around(machine, card, meanwhile):
    """Run link-card slowed at its first listing, do `meanwhile` while it is held, and return its exit and words."""
    reached, release = hold_the_first_listing(machine)
    slowed = subprocess.Popen(
        [str(LINK_CARD), str(card)],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=machine.env(),
    )
    try:
        held, _, _ = select.select([reached], [], [], HOLD_LIMIT_SECONDS)
        assert held, "link-card never reached its listing"
        meanwhile()
    finally:
        os.write(release, b"released\n")
        out, err = slowed.communicate(timeout=RUN_LIMIT_SECONDS)
        os.close(reached)
        os.close(release)
    return slowed.returncode, out + err


def test_an_identity_a_second_run_linked_is_not_taken_back(machine):
    machine.network()
    card = machine.card()
    code, said = link_around(machine, card, lambda: machine.link("--adopt", card))
    assert code == 1 and "run link-card again" in said
    assert machine.key().exists()
    key = assert_linked(machine, card)
    assert "nothing to change" in machine.link(card).stdout
    assert public_key_in(card) == key
    assert_nothing_beside_the_cards(machine)


def test_an_identity_whose_key_the_member_card_holds_is_not_taken_back(machine):
    machine.network()
    card = machine.card()

    def write_the_key_into_the_card():
        key = public_key_in(machine.entry())
        card.write_text(f"{CARD_TEXT}handle: anna\npublic_key: {key}\n")

    code, _ = link_around(machine, card, write_the_key_into_the_card)
    assert code == 1 and machine.key().exists()
    key = public_key_in(card)
    machine.link(card)
    assert assert_linked(machine, card) == key


def test_an_identity_whose_estafette_card_is_a_link_is_not_taken_back(machine):
    machine.network()
    card = machine.card()

    def link_the_card_and_edit_it():
        machine.entry().unlink()
        machine.entry().symlink_to(card)
        card.write_text(CARD_TEXT + "knows: cards\n")

    code, _ = link_around(machine, card, link_the_card_and_edit_it)
    assert code == 1 and machine.key().exists()
    assert machine.entry().is_symlink()


def test_an_identity_no_other_run_took_up_is_taken_back(machine):
    machine.network()
    card = machine.card()
    code, _ = link_around(machine, card, lambda: card.write_text(CARD_TEXT + "knows: cards\n"))
    assert code == 1
    assert not machine.key().exists() and not machine.entry().exists()
    assert card.read_text() == CARD_TEXT + "knows: cards\n"


def kill_after_step(machine, step, signal):
    """Return the environment in which link-card dies by `signal` after its `step`th call of a command that changes files."""
    functions = machine.base / "killer.sh"
    functions.write_text(
        "die_after_step() {\n"
        f'  echo x >> "{machine.base}/steps"\n'
        f'  if [ "$(grep -c x "{machine.base}/steps")" -eq {step} ]; then echo hit > "{machine.base}/hit"; kill -{signal} $$; fi\n'
        "}\n"
        + "".join(
            f'{name}() {{ command {name} "$@"; local status=$?; die_after_step; return $status; }}\n'
            for name in ("mv", "ln", "cp", "rm", "estafette")
        )
    )
    return {"BASH_ENV": str(functions)}


@pytest.mark.parametrize("signal", ["KILL", "TERM", "INT"])
@pytest.mark.parametrize("prepare", [none_stands, own_card_stands, dangling_link_stands, removed_link])
def test_dying_at_any_step_breaks_no_card_and_loses_no_identity(machine, tmp_path, prepare, signal):
    binary = os.readlink(machine.bin / "estafette")
    step = 0
    while True:
        step += 1
        assert step < 40, "link-card never ran to its end"
        trial = type(machine)(tmp_path / f"step-{step}", binary)
        prepare(trial)
        card = trial.members / "anna.yaml"
        if not card.exists():
            card = trial.card()
        original = card.read_text()
        identity = public_key_in(trial.entry()) if trial.entry().is_file() else None
        if identity is None and KEY_LINE.search(original):
            identity = public_key_in(card)
        trial.link(*adopting(prepare), card, returncode=None, **kill_after_step(trial, step, signal))
        if not (trial.base / "hit").exists():
            break

        assert card.read_text() == original or trial.reads(card), f"step {step}: broken card"
        if trial.key().exists():
            holder = trial.entry() if trial.entry().is_file() else card
            found = public_key_in(holder)
            assert identity in (None, found), f"step {step}: identity replaced"
            identity = found

        rerun = trial.link(card, returncode=None)
        identity_left_as_a_plain_estafette_card = rerun.returncode != 0
        if identity_left_as_a_plain_estafette_card:
            assert rerun.returncode == 1 and "--adopt" in rerun.stderr, f"step {step}: {rerun.stderr}"
            trial.link("--adopt", card)
        key = assert_linked(trial, card)
        assert identity in (None, key), f"step {step}: identity replaced on the rerun"
    assert step > 3, "the stubs never cut a run short"


def test_the_key_file_is_never_opened(machine):
    """A FIFO blocks whoever opens it, so an open of the key would hang the run past its timeout."""
    machine.create_identity()
    machine.key().unlink()
    os.mkfifo(machine.key(), 0o600)
    card = machine.card()
    machine.link("--adopt", card)
    machine.link(card)
    assert machine.entry().resolve() == card.resolve()


def test_the_only_network_configured_gets_the_first_card(machine):
    machine.configure("field")
    card = machine.card()
    machine.link(card)
    assert_linked(machine, card, network="field")


def test_of_several_networks_local_gets_the_card(machine):
    machine.configure("work")
    machine.configure("local")
    card = machine.card()
    machine.link(card)
    assert_linked(machine, card, network="local")


def test_a_cards_directory_in_another_network_does_not_take_the_card_from_local(machine):
    machine.network("work")
    machine.configure("local")
    card = machine.card()
    machine.link(card)
    assert_linked(machine, card, network="local")
    assert not os.path.lexists(machine.entry(network="work"))


def test_an_unreadable_networks_directory_is_refused_in_the_systems_words(machine):
    networks = machine.configure("work").parent
    card = machine.card()
    networks.chmod(0)
    try:
        said = refused(machine, card)
    finally:
        networks.chmod(0o700)
    assert "Permission denied" in said and str(networks) in said
    assert "no network is configured" not in said


def test_a_file_that_no_network_name_names_is_no_network(machine):
    machine.configure("field")
    machine.configure("Old_Field")
    card = machine.card()
    machine.link(card)
    assert_linked(machine, card, network="field")


def test_no_file_of_a_network_is_opened(machine):
    """A FIFO blocks whoever opens it, so an open of a network's file would hang the run past its timeout."""
    for network in ("field", "local"):
        file = machine.configure(network)
        file.unlink()
        os.mkfifo(file, 0o600)
    card = machine.card()
    machine.link(card)
    assert_linked(machine, card, network="local")


@pytest.mark.parametrize("cards_directory_left", [False, True])
def test_a_machine_with_no_configured_network_is_told_who_makes_one(machine, cards_directory_left):
    if cards_directory_left:
        (machine.cards / "lab").mkdir(parents=True, mode=0o700)
    said = refused(machine, machine.card())
    assert "no network is configured here yet; a session started with the plugin makes 'local'" in said


def test_several_networks_without_local_are_refused_by_name_until_one_is_named(machine):
    machine.network("lab")
    machine.network("field")
    card = machine.card()
    assert "several networks are configured here: field, lab; name the one your session serves with --network" in refused(machine, card)
    machine.link("--network", "field", card)
    assert_linked(machine, card, network="field")
    assert not machine.entry(network="lab").exists()


@pytest.mark.parametrize("networks", [("field",), ("local", "work"), ("work", "field")])
def test_the_card_is_linked_where_the_running_server_puts_its_cards(machine, networks):
    for network in networks:
        created = machine.estafette("network", "create", network)
        assert created.returncode == 0, created.stderr
    served = machine.network_the_server_puts_a_card_in("ben")
    card = machine.card()
    if served is None:
        refused(machine, card)
    else:
        machine.link(card)
        assert_linked(machine, card, network=served)


INVITATION_SECRET = "5ec5e7" * 8
TRACE_MARK = "+ "
INVITATION_MARK = "estafette-invite"
AN_INVITATION = f"{INVITATION_MARK}-1:{INVITATION_SECRET}"
INVITATION_PIECES = (INVITATION_MARK, INVITATION_SECRET[:6])


@pytest.mark.parametrize("networks", [("field", "local"), ("field", "lab")])
def test_a_session_with_an_invitation_names_which_of_several_networks_gets_the_card(machine, networks):
    for network in networks:
        machine.configure(network)
    card = machine.card()
    before = machine.snapshot()
    completed = machine.link(card, returncode=1, ESTAFETTE_INVITATION=AN_INVITATION)
    said = completed.stdout + completed.stderr
    assert "this session may serve the network of its invitation" in said
    assert f"{', '.join(networks)}; name that one with --network" in said
    assert "'estafette doctor' names it in its line 'config'" in said
    assert INVITATION_SECRET not in said
    traced = machine.trace(card, ESTAFETTE_INVITATION=AN_INVITATION)
    assert any(line.startswith(TRACE_MARK) for line in traced.splitlines())
    assert "this session may serve the network of its invitation" in traced
    assert not [piece for piece in INVITATION_PIECES if piece in traced]
    assert machine.snapshot() == before
    named = machine.link("--network", "field", card, ESTAFETTE_INVITATION=AN_INVITATION)
    assert INVITATION_SECRET not in named.stdout + named.stderr
    assert_linked(machine, card, network="field")


@pytest.mark.parametrize("networks, invitation", [(("field",), AN_INVITATION), (("field", "local"), "")])
def test_one_network_or_an_empty_invitation_asks_for_no_name(machine, networks, invitation):
    for network in networks:
        machine.configure(network)
    card = machine.card()
    completed = machine.link(card, ESTAFETTE_INVITATION=invitation)
    assert INVITATION_SECRET not in completed.stdout + completed.stderr
    assert_linked(machine, card, network=networks[-1])


def test_a_session_with_an_invitation_and_no_network_is_told_who_makes_one(machine):
    said = refused(machine, machine.card(), ESTAFETTE_INVITATION=AN_INVITATION)
    assert "no network is configured here yet" in said
    assert INVITATION_SECRET not in said


def test_a_named_network_unknown_to_estafette_is_refused(machine):
    assert "knows no network" in refused(machine, "--network", "typo", machine.card())


def test_a_named_network_with_a_configuration_gets_its_first_card(machine):
    machine.configure("lab")
    card = machine.card()
    machine.link("--network", "lab", card)
    assert_linked(machine, card)


def test_the_cards_directory_variable_is_honoured(machine):
    other = machine.base / "other-cards"
    (other / "lab").mkdir(parents=True, mode=0o700)
    machine.configure("lab")
    card = machine.card()
    machine.link(card, ESTAFETTE_CARDS_DIR=str(other))
    assert (other / "lab" / "anna.yaml").resolve() == card.resolve()
    assert not machine.cards.exists()


def crowded_network(machine):
    """A network directory holding every kind of entry that link-card must leave, beside two links of departed members."""
    directory = machine.network()
    elsewhere = machine.base / "elsewhere"
    elsewhere.mkdir()
    stays = elsewhere / "stays.yaml"
    stays.write_text(f"handle: stays\npublic_key: {'58' + '66' * 31}\n")
    (directory / "stays.yaml").symlink_to(stays)
    (directory / "relative.yaml").symlink_to(os.path.relpath(stays, directory.resolve()))
    (directory / "plain.yaml").write_text("handle: plain\n")
    (directory / "loop.yaml").symlink_to("loop.yaml")
    (directory / "gone.key").write_text("not a key\n")
    (directory / "moved.key").symlink_to(machine.base / "unmounted" / "moved.key")
    (directory / "notes").symlink_to(machine.base / "departed-notes")
    (directory / ".DS_Store").write_text("")
    dangling = [directory / "gone.yaml", directory / "left.yaml"]
    dangling[0].symlink_to(machine.base / "departed" / "gone.yaml")
    dangling[1].symlink_to("../no-such-card.yaml")
    return dangling


def test_links_to_departed_cards_are_taken_away_and_nothing_else(machine):
    dangling = crowded_network(machine)
    card = machine.card()
    before = machine.snapshot()
    completed = machine.link(card)
    after = machine.snapshot()
    assert "gone.yaml" in completed.stdout and "left.yaml" in completed.stdout
    assert not any(os.path.lexists(path) for path in dangling)
    touched = {str(card), str(card.parent / "anna.yaml"), str(machine.entry()), str(machine.key()), *map(str, dangling)}
    directory = str(machine.cards / "lab")
    for path, facts in before.items():
        if path not in touched and path not in (directory, str(machine.members)):
            assert after[path] == facts, path
    assert set(after) - set(before) == {str(machine.entry()), str(machine.key())}
    assert set(before) - set(after) == set(map(str, dangling))


def test_a_departed_link_is_taken_away_on_a_run_that_changes_nothing_else(machine):
    machine.network()
    card = machine.card()
    machine.link(card)
    departed = machine.cards / "lab" / "gone.yaml"
    departed.symlink_to(machine.base / "departed.yaml")
    completed = machine.link(card)
    assert "nothing to change" not in completed.stdout and "gone.yaml" in completed.stdout
    assert not os.path.lexists(departed)
    before = machine.snapshot()
    assert "nothing to change" in machine.link(card).stdout
    assert machine.snapshot() == before


def test_with_departed_links_gone_estafette_lists_the_whole_network(machine):
    machine.network()
    (machine.cards / "lab" / "gone.yaml").symlink_to(machine.base / "departed.yaml")
    assert machine.estafette("list-cards", "lab").returncode == 1
    machine.link(machine.card())
    assert machine.estafette("list-cards", "lab").returncode == 0


def test_a_link_whose_target_cannot_be_reached_is_left(machine):
    machine.network()
    locked = machine.base / "locked"
    locked.mkdir()
    (locked / "ben.yaml").write_text("handle: ben\n")
    link = machine.cards / "lab" / "ben.yaml"
    link.symlink_to(locked / "ben.yaml")
    locked.chmod(0)
    try:
        machine.link(machine.card())
    finally:
        locked.chmod(0o700)
    assert link.is_symlink()


def test_a_refused_run_takes_no_link_away(machine):
    machine.network()
    (machine.cards / "lab" / "gone.yaml").symlink_to(machine.base / "departed.yaml")
    refused(machine, machine.card(text=CARD_TEXT + BROKEN_LINE))


def test_another_members_broken_card_is_noted_and_blocks_no_one(machine):
    machine.network()
    broken = machine.cards / "lab" / "ben.yaml"
    broken.write_text("handle: ben\n" + BROKEN_LINE)
    (machine.cards / "lab" / "gone.yaml").symlink_to(machine.base / "departed.yaml")
    card = machine.card()
    completed = machine.link(card)
    assert "note:" in completed.stdout and "ben.yaml" in completed.stdout and "gone.yaml" in completed.stdout
    assert broken.read_text() == "handle: ben\n" + BROKEN_LINE
    assert_linked(machine, card)


@pytest.mark.parametrize(
    "name, text",
    [
        ("Anna.yaml", "member: Anna\n"),
        ("1anna.yaml", "member: 1anna\n"),
        ("anna_lee.yaml", "member: anna_lee\n"),
        ("a" * 33 + ".yaml", "member: " + "a" * 33 + "\n"),
        ("anna.md", "member: anna\n"),
        ("anna.yaml", "member: oldname\n"),
        ("anna.yaml", "focus: cards\n"),
        ("anna.yaml", "member: anna\nmember: anna\n"),
    ],
)
def test_a_card_whose_name_or_member_line_is_wrong_is_refused(machine, name, text):
    machine.network()
    card = machine.members / name
    card.write_text(text)
    refused(machine, card)


def test_a_member_id_of_thirty_two_characters_is_taken(machine):
    machine.network()
    member = "a" * 32
    card = machine.card(member=member, text=f"member: {member}\n")
    machine.link(card)
    assert_linked(machine, card, member=member)


def test_a_missing_card_is_refused(machine):
    machine.network()
    refused(machine, machine.members / "anna.yaml")


def test_a_symbolic_link_as_card_is_refused(machine):
    machine.network()
    real = machine.base / "anna.yaml"
    real.write_text(CARD_TEXT)
    card = machine.members / "anna.yaml"
    card.symlink_to(real)
    assert "symbolic link" in refused(machine, card)


def test_estafettes_own_card_as_the_card_path_is_refused(machine):
    machine.create_identity()
    machine.entry().write_text(machine.entry().read_text() + "member: anna\n")
    assert "estafette's own" in refused(machine, machine.entry())


@pytest.mark.parametrize(
    "arguments",
    [[], ["--network"], ["--network", "lab"], ["a.yaml", "b.yaml"], ["--force", "a.yaml"], ["--network", "No_Good", "a.yaml"]],
)
def test_a_wrong_command_line_is_refused(machine, arguments):
    machine.link(*arguments, returncode=2)


def test_without_estafette_on_path_the_card_is_left(machine):
    machine.network()
    (machine.bin / "estafette").unlink()
    assert "not on PATH" in refused(machine, machine.card())
