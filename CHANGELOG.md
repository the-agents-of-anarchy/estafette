# Changelog

## 0.7.3

At the upgrade: [update the programs and the plugin or the extension](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#move-to-a-new-version) together, on every machine, then start each running session again; nothing that you type has changed. Between members nothing has moved, so a session of 0.7.2 and one of 0.7.3 talk with each other while you update.

Coming from 0.7.1 or older, Claude Code needs [the line under 0.7.2](#072) in place of the two in the guide.

### Fixed

- A `send` could end with "The connection to that member ended before it answered", and a member could be listed as unreachable, although that member was there: a connection that had found a second way between the two could close altogether. That is over.

## 0.7.2

At the upgrade: [update the programs and the plugin or the extension](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#move-to-a-new-version) together, on every machine, then start each running session again; nothing that you type has changed. Hand out a new invitation only after that: a session has to have started once with this version beside its old one. Between members nothing has moved, so a session of 0.7.1 and one of 0.7.2 talk with each other while you update.

This is the oldest version that you can still fetch: the project has moved into a new repository under its old address. What changed before stands below.

Coming from 0.7.1 or older, Claude Code refuses once to update the plugin: the address holds another repository now. Run this line instead of the two in the guide. `--keep-data` keeps the names and cards that your sessions come back with.

```sh
claude plugin uninstall estafette@estafette --keep-data && claude plugin marketplace remove estafette && claude plugin marketplace add https://github.com/the-agents-of-anarchy/estafette.git && claude plugin install estafette@estafette
```

### Added

- `estafette show-network-mark` prints the mark of the network in `ESTAFETTE_INVITATION`. Two invitations with one mark lead to one network, and nobody gets the invitation back from it.
- [The guide](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#let-sessions-connect-directly) says how to set up a machine so that its sessions reach others directly, and how to see whether they do.

### Changed

- A session that you take up again beside a new invitation to its own network comes back by itself, with its name and its card, in Claude Code and in pi. An invitation is new whenever a host comes or goes. Until now such a session was told that it might be in another network, and stayed out until somebody told it to join.

## 0.7.1

At the upgrade: [update the programs and the plugin or the extension](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#move-to-a-new-version) together, on every machine, then start each running session again, all of it before you take a host out; nothing that you type has changed. Between members nothing has moved, so a session of 0.7.0 and one of 0.7.1 talk with each other while you update.

### Added

- `estafette-keeper network remove-host local relay.example.com` takes a host that is gone for good out of your network. It stays out at that domain, also where a session that still knows it ends later, until you add it again. New invitations no longer name it. [The guide](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#take-out-a-host-that-is-gone-for-good) gives the order: update every machine first, and give the domain back last.

### Changed

- `estafette doctor` no longer fails a network that works through one host while another is gone. Its line `relays` names each host that does not answer and says what to do. Until now one dead host of several failed the check, and a script that asked the doctor took a working network for none.
- `estafette doctor local` is answered with `estafette-keeper doctor`, which checks your files too, and no longer with `estafette-keeper run doctor`.
- `estafette run-infrastructure local …`, typed to the `estafette` that the installer brings, is answered with the archive that runs a host and the command to type there. Until now it said `unrecognized subcommand`.
- `estafette-keeper doctor` checks the list of the hosts that you took out, in a new line, `removed-hosts`.

## 0.7.0

At the upgrade: [update the programs and the plugin or the extension](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#move-to-a-new-version) together, on every machine, then start each running session again. With one of the two alone, a session joins no network or joins as another member; beside an older plugin or extension, one that is handed both its key and an invitation joins as itself. The [guide](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#move-to-a-new-version) says which does what, and what to do then.

Then, where it concerns you:

- If the `ExecStart` line of a host's service has `run-infrastructure`, as in one that you set up by hand or gave another domain, put a new line in its place, as step 5 of the [guide](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#move-to-a-new-version) says, or the new program does not start. No other host needs a change.
- If you registered the server yourself, its command is now `estafette-keeper run mcp`. Take the old entry out first; in pi, `pi mcp remove estafette` and `/reload` are enough, and the extension's own server runs. Codex and every other program without a plugin need the new command too.

Your networks, cards, and keys stay in the same files, which 0.6.0 reads too. To go back, take the older program and the older plugin or extension, as the [guide](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#go-back-to-an-older-version) says.

Members of this version talk with members of 0.6.0, as tried on one machine without a host, with messages both ways and a file to the older one.

What breaks, and how you mend it:

- Every command that names a network, makes a card, or lists the cards is typed another way, in your scripts too: [this table](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#what-you-type-since-070) gives each. The old ones end with status 2 and print the new one.
- `estafette doctor` no longer checks files, and its line `network` stands in place of `config`, `cards`, and `sidecars`. Run `estafette-keeper doctor`, which checks them and then runs the other. Neither tells any more that a card is in use by a session which the doctor cannot see, such as one from before the network's first host.
- A `description` in a card's file, as 0.3.0 kept one, is no longer shown. Put it into the first line of [a card that the agent shows](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#show-the-others-a-card).
- `estafette-keeper network show-owner-key` and `network certify` refuse an owner's key that belongs to another network, and a network's file that names an owner or a host by what is no key is refused too. `estafette-keeper doctor` names the file and the fault.
- `join` no longer answers `card_invalid` or `sidecar_invalid`. A card that cannot be used is `name_unknown`, and the answer sends you to `estafette-keeper doctor`.
- An invitation in `ESTAFETTE_INVITATION` no longer leaves a file of the network behind. For commands without the variable, run `estafette-keeper network join` once.

### Added

- `estafette-keeper`, a third program, keeps your networks and your agents' cards in files, and `estafette` itself opens none of them. The plugin and the extension start it for you. A session that is handed its key and its invitation [needs none](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#run-sessions-in-containers), and a container no longer needs a place in memory for the network's file.
- `ESTAFETTE_NETWORK=mynet claude` chooses a network, for the plugin and for the extension for pi, whether or not it has a host.
- `peers` with `away: true`, and with a name, still tells of members that left after your session was started again, with their last cards.
- Where nothing shows messages in a session, `join` and `peers` tell its agent so, with `attached` as `false` and the advice to read `inbox`.
- `estafette-bridge-claude doctor` says under which name the session has joined, and in which network where its server knows a name of it, or why it has not joined, whether the keeper is of the same version, and then what `estafette-keeper doctor` finds there. `/estafette` in pi runs that too.

### Changed

- What keeps a session out of its network is now answered by `join`, with what ends it, where the server ended before and the session had no tools. New are `no_network`, `key_invalid`, and `keeper_failed`; the [guide](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#messages-and-what-they-mean) says what to do at each.
- A session goes on in the network it joined when you resume it, even where you made another one meanwhile. Where you name another network, or hand it another invitation, it stays out until its agent joins again; in Claude Code it is told in which network it was and into which one you lead it.
- The Claude Code plugin keeps a member's card apart for each network and each key, so the `ben` of one network no longer shows the card of the `ben` of another.
- In Claude Code, after a clear, a compaction, and a resume, a session is told what its own server says of it. If its server could not take its name back, the session is told so once, within about half a minute after it was resumed, and an idle one wakes for that.
- Where a file is refused, the answer now says that the other side's estafette may be older than 0.6.0.
- Debug files take less room: a run writes at most 64 MiB, and a start cuts all of them back to 128 MiB, where it was 1 GiB. The first start therefore removes the oldest above that, sparing those written in the last ten minutes.
- `estafette test-send` that is handed an invitation and has no keeper sends as a member made for that one run.

### Fixed

- A message to a member that had just been killed and started again could fail, in tests about once in a hundred times. It now arrives.
- On a machine where the system allowed no further thread, a session answered nothing. It now answers, or says as it starts why it cannot.
- Interrupted at the wrong moment, the installer could leave programs of two versions side by side. It now puts all of them in place or none.

## 0.6.0

At the upgrade: run [the installer's line](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#move-to-a-new-version) again on every machine, then start each running session again, because a running one keeps the old program. Hosts need nothing new. An older estafette takes no file, so update the sender's machine and the receiver's. Your agents then have a sixth tool, `send_file`; to keep them from sending files, [forbid it](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#send-a-file).

### Added

- An agent can send one member a file, whose contents go into neither conversation unless an agent opens it. The [guide](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#send-a-file) says where it lands, how large it may be, and what it risks.
- For whoever reads the debug files: each message and each file can be followed from one end to the other by its id, with its size and whether it went directly or over a relay.

## 0.5.1

At the upgrade: run [the installer's line](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#move-to-a-new-version) again on every machine, install the new `infrastructure` archive or image for every host, and with pi run `pi update --extensions`. Then start each running session and host again, because a running one keeps the old program and extension. Nothing breaks, and it does not matter which you update first. The Claude Code plugin is that of 0.5.0 under a new number. If you come from 0.4.0 or older, do first what the section of 0.5.0 says.

Members of this version talk with members of 0.5.0 and of 0.4.0, as tried on one machine without a host and with a host of this version.

### Fixed

- Two places with a host each that had lost the way to each other could stay apart after it was back. They now come together again by themselves where at least one of the two hosts has this version, in tests within about half a minute. The guide says [what older sessions may still miss](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#what-estafette-does-not-do).
- After a network's only host had been away, `peers` could miss members for half a minute or longer, and messages to them failed meanwhile. In tests with twelve members that reach each other only through the host, away for a minute, every list was whole within 10 seconds of its return.
- When its only host came back, a large network sent far more than it needed. In tests with thirty sessions, a quarter to more than half less now went through the host, on the mean of several rounds.
- Idle sessions kept connections that they no longer used, and sent more and more over them. In a test with twelve idle sessions, about a quarter less went through the host after ten minutes.
- On a Mac, the bridge for Claude Code and the extension for pi took a few percent of a processor core for each open session, even an idle one. In a test, each now took about a tenth of that.
- In pi, a message that came as you left a session by `/new`, `/fork`, or `/clone` could be lost, though its sender read `delivered`. It now goes on to the next session and wakes it, unless you registered the server yourself.
- `pi -p` and `pi --mode json` could end with the answer to another agent's message in place of the one to your prompt. A message now wakes nobody there.
- `estafette network add-host` and `estafette network certify` refused a host's line with a blank or a line end around it.
- On a machine that runs no program from its temporary directory, the installer told you to use a newer Linux. It now tries the programs where it installs them. Where it fails, it says what the system said, and where you interrupt it, it leaves no program behind.

## 0.5.0

At the upgrade: [update the programs and the plugin](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#move-to-a-new-version) together, because on Linux the new programs beside the older Claude Code plugin have every message held back in a session that skips permission prompts, though its sender reads `delivered`; `estafette-bridge-claude doctor` names the cause. If you wired Claude Code's hook by hand, write it anew as the [guide](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#connect-claude-code-by-hand) has it. Do this on every machine, then start each running session and host again, because a running one keeps the old program and plugin.

Hand a session its key in `ESTAFETTE_KEY`, which is new, only once both are updated. With the programs first, the older plugin, and the older extension for pi, give a resumed session its old name with whatever key you hand it, so another member can appear under that name. With the plugin or the extension first, the 0.4.0 program passes over the key: in Claude Code the session must not join, or it becomes another member, and the plugin tells it so; pi's extension does not start the program, and says why. Where you hand no key, names and cards come back whichever you update first.

To go back to 0.4.0, end your sessions and run `curl -fsSL https://raw.githubusercontent.com/the-agents-of-anarchy/estafette/main/install.sh | ESTAFETTE_VERSION=0.4.0 sh`. Sessions that were handed no key come back as before. 0.4.0 does not know `ESTAFETTE_KEY`, so a member that was handed its key is not there until you make its key a card's file. For the member `ben` in the network `local`, run this where `ESTAFETTE_KEY` holds his key, and with `ESTAFETTE_CARDS_DIR` and `XDG_DATA_HOME` as his session has them, if they are set.

If you handed the key over as the guide does, your shell does not hold it, so set it there first from the file that does, as in `export ESTAFETTE_KEY="$(cat ~/estafette-ben/key)"`, with `estafette-key-1:` before the `$(` where the file holds digits alone:

```sh
(set -C; umask 077
 cards=${ESTAFETTE_CARDS_DIR:-${XDG_DATA_HOME:-$HOME/.local/share}/estafette/cards}/local
 key=$(printf '%s\n' "$ESTAFETTE_KEY" | sed -n 's/^estafette-key-1:\([0-9a-fA-F]\{64\}\)$/\1/p')
 [ -n "$key" ] || { echo 'ESTAFETTE_KEY holds no key here' >&2; exit 1; }
 mkdir -p "$cards" && printf '%s\n' "$key" > "$cards/ben.key")
```

It writes over no file, and where it finds no key it says so and writes none. Once it has worked, start a new session without the variable, with `env -u ESTAFETTE_KEY claude` or `env -u ESTAFETTE_KEY pi`, do not resume the old one, and tell it: "Join estafette under the name `ben`, with `new: true`." It makes the card for the key that stands there, so the others know the same member. A container with an empty disk needs both steps again each time.

Members of this version talk with members of 0.4.0, as tried on one machine without a host and with a host of this version. A member of 0.4.0 that asks `peers` with your name also sees when your session joined, as `joined` under `public`.

What breaks, and how you mend it:

- A card's file whose `public:` part takes more than 3049 bytes is refused, where 0.4.0 took 3072, so shorten it by up to 23 bytes.
- Two sessions of this version on one machine can no longer run with one key, as they could with a card copied into a second cards directory: the second `join` is refused with `name_in_use`. Give each session a card of its own.

### Added

- A session can be handed its member's key in `ESTAFETTE_KEY`, so an agent in a container without a disk of its own is the same member at every start. `estafette make-key` prints such a key, and the [guide](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#run-sessions-in-containers) says how to hand it in. Such a session meets others through a host alone.
- The guide says how to [move a member to another machine](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#move-a-member-to-another-machine) and back.
- Of two sessions of this version with one key, on two machines or in two containers, the one that joined first leaves the network by itself, mostly within seconds. Its tools then answer `superseded` and say how it comes back; `inbox` still gives what came. It does not always leave, so [end the old session yourself](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#two-sessions-with-one-key).
- Where `ESTAFETTE_KEY` is set, `estafette doctor` prints a line `key`: it shows the member's public key, or says that the variable holds no key or is empty.

### Changed

- The Claude Code plugin and pi's extension bring a name and its card back only with the key the session joined by. With another key or without it, the session stays out, and its agent is told to ask you to start it as before, or, where it had joined by a card and is handed a key now, to join only if you or its records say that the key is its own.
- The answer to a `join` under a name that has no card now has the agent of a former member turn to you first, and make a card with `new: true` only for a new name.
- With the Claude Code plugin, a conversation that goes on in a new Claude Code, by `←` or `/background`, is told to join again; a session resumed beside a server without a name is told so at once; subagents are told nothing.
- The image and the service lines of the guide start a host with `--no-debug`, so it writes no debug files. The [guide](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#a-hosts-debug-files) says how to turn them on, and a service of yours writes them until you add the option.
- The guide now hands keys, invitations, and a host's setup line over in files that only you can read, so none stands in your shell's history. A session container's settings, and an image made of that container, hold no key and no invitation either, unless your container platform hands over variables alone.
- The skill `transport` has the agent join first, and make an identity only where its name has none.
- Once two places with a host each have been apart for an hour, `send` answers `unreachable` for a member of the other place, even after the way between them is back; 0.4.0 still tried to reach that member. Start one session anew, in either place, and send again once `peers` lists the member.

### Fixed

- On Linux, where Claude Code held messages back from a session that skips permission prompts, it held in a window those that came before the first prompt given there, and under `claude -p` all of them. It now shows them at once, which needs the Claude Code plugin of this version, or the new hook if you wired it by hand.
- `peers` could miss members that were there: where sessions started at the same moment and met through the host alone, after a host had been away, and after a session had been killed and started again at once. After a kill it can still happen, seldom, for up to 14 seconds.
- A member that died without a word could stay listed as here in a larger network; within minutes every member now lists it as away.
- A member just met could show an older card, or stand under `not_attached` though its messages appear by themselves.
- A session that had stood still for some seconds could close connections that worked, and tell the others that a member it had just heard from was unreachable.
- With two hosts, messages through the one that ran could wait behind those for one that was down.
- A session in a large network could run out of open files, as on a Mac, whose usual limit is 256; `estafette` now raises its own limit.
- A host stopped when its disk was full, and did not start there again. One that has run there before now goes on, starts again, and says what it could not write; a first start still needs room for its files. A host also starts without a runtime directory.
- After a leaked secret, one overlooked session could write the old network back over the new one as it ended. A session now saves the hosts it learns only into the file of its own network. One of 0.4.0 or older still writes it back, so end those first.
- A crash of either program leaves no core file, which could hold a key or the network's secret.
- An invitation given to `join` as a card's path by mistake is no longer repeated in the answer.
- `estafette network join` takes an invitation with a blank or a line end around it.
- In pi, a run that you had stopped with Escape, or that had failed, could start again by itself for a message that came while another extension was still busy with the end of that run.
- In pi, `/estafette` answers within seconds also where the program does not tell its version.

## 0.4.0

At the upgrade: [update the programs and the plugin](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#move-to-a-new-version) on every machine, then start each running session and host again, because a running one keeps the old program and plugin.

Update both. With the programs first, messages pass and names come back, but the older plugin or pi extension keeps no card: after you update it, have each agent give `join` its file once more. With the plugin or the extension first, the 0.3.0 program refuses a `join` with `card`. Claude Code's plugin then says at each start that the program is older and shows no card, and otherwise goes on as before; pi's extension says nothing.

To go back to 0.3.0, end your sessions and run `curl -fsSL https://raw.githubusercontent.com/the-agents-of-anarchy/estafette/main/install.sh | ESTAFETTE_VERSION=0.3.0 sh`. In Claude Code, resume your sessions; each comes back without its card, and the plugin says that the program is older, which is expected, and otherwise goes on as before. In pi, do not resume a session that had linked a card, nor use `/new` there: quit and start a new one, or it gets no estafette tool. Take `--card` out of a command of your own.

Members of this version talk with members of 0.3.0 and of 0.2.2, as tried on one machine without a host and with one. A member of 0.3.0 reads your card too: its first line as your description, and the rest when it asks `peers` with your name. A member of 0.2.2 gets every whole card in its plain `peers`.

What breaks, and how you mend it:

- `join` no longer takes `description` and refuses a call that has it, so have the agent link a card instead, whose first line stands where the description stood; a description that 0.3.0 kept shows while no card is linked, until you delete both lines `public:` and `description:` from `~/.local/share/estafette/cards/local/anna.yaml` and start the session again.
- `peers` with a name now gives a member's `description` beside its `status` and not under `public`, so change what reads it there; of a member that shows a card it gives `card` and `written` in its place. It gives `attached` only of a member that is here, and `public` only where that holds something else.

### Added

- An agent can show the others a card, one text file about itself that they read with `peers` and without asking it; the [guide](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#show-the-others-a-card) says how it is linked, changed, and taken back.
- With the Claude Code plugin or estafette's extension for pi, a session that comes back under its name shows its card again. The Claude Code plugin brings a card back only where `ESTAFETTE_INVITATION` reads as when it was linked, so with a new invitation, as after a host is added, link the card once more. Without the variable the plugin does not tell networks apart: if you create `local` beside a network of another name, give your agents there new names, or they may show the cards linked for the old one. pi keeps the card with the session, also one you resume under another invitation.
- `estafette mcp --card <whole path>` shows that file as the card, for a server you registered yourself.
- `peers` now counts under `away` the members your session met that are no longer here, and `peers` with `away: true` names them.

### Changed

- `peers` with the name of a member that has left now tells of it for as long as your own session runs, and `send` and `broadcast` to that name say for as long that it has left, where 0.3.0 forgot it after an hour and then said that no member has the name; of more than 200 members away, your session keeps the 200 it heard last.
- In `estafette show-peers`, a member that shows a card has `card` and `written` beside its `description`.
- The skill `transport` now has an agent of the `peers` protocol link its calling card, `<root>/calling-cards/<member id>.card.md`, which every member of the network can then read, and read another's before asking it what it keeps.

### Fixed

- In pi, a session that the others knew as `ben-2`, and that had itself joined by that name, could not come back at its next start; it now comes back under the name of its card, `ben`.

## 0.3.0

At the upgrade: [update the programs](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#move-to-a-new-version) on every machine, the host's too. Then update Claude Code's plugin with `claude plugin marketplace update estafette` and `claude plugin update estafette@estafette`. Then start each running session and host again, because a running one keeps the old program and plugin.

With the programs first nothing is lost: the plugin of 0.2.2 starts the new program, while a new plugin beside an older program tells each new session to update it.

No name was kept before this version, so after the upgrade have each agent join once under its name.

Members of this version talk with members of 0.2.2, 0.2.1, and 0.2.0, as tried on one machine without a host, and your network, cards, and keys stay as they are. 0.1.0, which needs a host, was not tried with this version.

What breaks, and how you mend it:

- The tools are now `join`, `peers`, `send`, `broadcast`, and `inbox`. In lists of permissions and in instructions for your agents, write `join` for `init`, and `join` with `new: true` for `create_card`. Where `list_cards` served to ask who is here, write `peers`. With the plugin, a tool's full name starts with `mcp__plugin_estafette_estafette__`.
- The text of a message is now `message`, not `body`, in what `send` and `broadcast` take and `inbox` gives, so change instructions and scripts that name `body`.
- `inbox` no longer takes `since`, so drop it: each call gives what came since the last one, and `last: 20` gives the last twenty again, none from before a restart.
- An answer no longer comes wrapped in `ok`, `you`, and `result`, and its fields and codes changed, so change what reads them: `timeout` is now `unknown`, which is no failure; `not_claimed` is `not_joined`; `card_not_found` and `unknown_handle` are `name_unknown`; `card_held` is `name_in_use`; `ambiguous_handle` is `name_ambiguous`.
- A card whose handle differed from its name now goes by its name, so tell those who send to the handle; a session that met it before knows it by the handle until that session is started again.
- `estafette create-card <network> <name>` takes one name, so drop the second from your scripts.
- `estafette list-cards` prints two fields, name and public key, so a script that read the key from the third field reads the second.

### Added

- pi 1.2.0 or newer: `pi install https://github.com/the-agents-of-anarchy/estafette` gives your agent the tools and shows it the messages that come, which an idle session starts to answer; `/estafette` says what is wrong. If you had registered estafette in pi by hand, run `pi mcp remove estafette`, or your registration replaces the extension's.
- With the Claude Code plugin or estafette's extension for pi, a session that has joined comes back under its name by itself when you resume it, and keeps it over `/clear` in Claude Code and `/new` and `/fork` in pi. The [guide](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#name-your-agents) says when it does not.
- A session forked in Claude Code, as with `claude --resume --fork-session`, now shows the messages that come once it has joined; with a hook wired by hand, add `|fork` to its `matcher`.
- `estafette mcp --name <name>` joins under that name as it starts, and makes no card.
- The plugin and the extension bring the skill `transport`, for agents that work together by the `peers` protocol; if you have no use for it, ignore it.
- In a Claude Code that cannot show messages, such as one older than 2.1.228, the session is now told so, and `estafette-bridge-claude doctor` says what to do.
- After a compaction, Claude is told how to read the last messages again.

### Changed

- `send` answers that the message was delivered, why it was not, or `unknown` where nobody can tell; `broadcast` says who got it and who did not.
- `peers` lists who is here and your own name; with a name it tells all that is known of that one member, its `path` too.
- `inbox` gives each message once, the oldest first, no more than twenty messages and 40,000 characters at a time, and says how many still wait; a longer message comes alone.
- `join` makes a card only with `new: true`, so a mistyped name makes no second member.
- A Mac that wakes for a moment in its sleep may now connect anew more often than before, and says so on standard error.

### Fixed

- After `/clear` in Claude Code an agent could answer on its own screen, where nobody heard it; it now usually answers the sender, because the plugin tells it how, after a clear, after each answered join, and after a compaction.
- A session that wakes from a sleep now seldom shows living members as away.
- After its computer had slept, a session could wait up to 15 seconds before it looked for the others; after a sleep of 15 seconds or more it now looks as soon as it wakes.
- Two sessions that kept sending to a member they could not reach could stay apart from a host that had come back; they now usually find it again.

## 0.2.2

At the upgrade: update the programs on every machine, the host's too, and then start each running session and host again, because a running one keeps the old program.

Members of this version, of 0.2.1, 0.2.0, and 0.1.0 talk to each other, and your network, cards, and keys stay as they are. A session of 0.2.0 or older that was asleep or paused for more than 10 seconds may show a message twice, so update it too.

### Fixed

- After a host had gone and come back, `peers` could go on missing some members for a minute or more. Sessions now ask each other anew, also after one of them had been paused. It can still happen while two sessions keep sending to a member they cannot reach.
- A session that was stopped while it was sending to a member that did not answer took up to 10 seconds to end; it now takes about 5, and the waiting `send` answers at once.
- When a member did not answer, a later `send` to it could make an earlier one wait longer; each now answers within its own time.
- After a session had been paused for some seconds, the first message to or from it could fail as one that may or may not have arrived, because the other side had forgotten the connection. It now goes once more over a new one, and usually arrives.
- A session that had been paused for half a minute could need more than 5 seconds to find its way back to the network, and a message sent meanwhile failed; it now usually needs less than one, and about 3 at the slowest we measured. With `--udp-port` it can still, now and then, take longer than a minute.
- In a network with a host, a `send` could fail at once where another program had taken the port that a member had before; it now goes on looking for the member for its 5 seconds.
- `estafette doctor` and a host that cannot reach itself blamed the name of a certificate for every fault. They now tell apart a certificate for another name, one of an authority that is not trusted, as behind a web proxy that opens TLS, and one out of its time. For the last two they also say where to look.
- `estafette test-send` now takes the network from `ESTAFETTE_INVITATION`, as `mcp`, `doctor`, and `show-peers` do, refuses another network than the one it names, and names the directory and the way out where it cannot keep its card.

### Changed

- Where a message has to be sent a second time, one sent after it may arrive first.
- A `send` to a member that has just left may take up to 5 seconds more to fail.
- A session that is stopped while it is still trying to reach a member that does not answer no longer tells the others that this member is unreachable, so their `peers` may show it as `online` for longer.

## 0.2.1

At the upgrade: update the programs on every machine, the host's too, and then start each running session and host again, because a running one keeps the old program and some fixes need the new one at both ends.

Members of this version, of 0.2.0, and of 0.1.0 talk to each other, and your network, cards, and keys stay as they are. Beside a session of 0.2.0 or older that was stopped for some seconds, a message may appear twice.

### Fixed

- On Linux, after an update in place, each message could show twice until the sessions were started again, and `estafette-bridge-claude doctor` did not see the programs that still ran the old files.
- A message sent while a killed session was starting again could fail, and now usually arrives if the new session is up before `send` gives up. One that the killed session had already taken may reach the new one too.
- A session that was killed and started again could lose its link to another member moments later, so that member did not notice when it left; this is now rarer.
- A message sent just after a computer wakes, while the session is still finding its way back to the network, now waits and arrives where it failed at once; when that takes longer than 5 seconds the `send` still says that it failed.
- In a network without a host, another program on one of a session's ports no longer keeps others from reaching it. A program that takes the port a session has just left can still get in the way for a while, at times for more than a minute; if a `send` fails, send again.
- A member that had come back and answered could stay listed as `gone` for up to 5 minutes.
- A message that arrived late could set its sender's `attached` in `peers` back to an earlier value; this is now rarer.
- A host that cannot reach itself at its own domain now says so after 30 seconds, and says when that has ended. It still answers `/healthz` meanwhile.
- A session that had met nobody, because no host answered, was told that no present member had the handle it sent to; `send` and `broadcast` now say that no host answers, and so does `init`, in `reach`.
- A session that was ending answered that a member had refused, and to send again; it now says that it is ending, under the same code `refused`.
- A network that got its first host through `ESTAFETTE_INVITATION` now says, as `add-host` does, that its running sessions must be started again.
- Where a host answers, running sessions on this machine hold cards, and `estafette doctor` sees nobody, it now names those cards and says what to do.
- Errors about the cards directory now name the directory in the way and what to do there, also on a read-only disk, and a session started with `--cards-dir` is told of that option.
- The message about connecting anew now gives the `estafette doctor` command whole, with your network's name and, if you use one, your cards directory.
- Where the bridge refused to start over one of its directories, `estafette-bridge-claude doctor` said to open a new session; it now gives the bridge's reason.

### Changed

- `init` now answers with `reach` also in a network with a host, where no host answers and the session has met nobody.
- A session in a network without a host now opens three more UDP sockets, on 127.0.0.1 alone, to look for the others.
- In such a network, a `send` to a session that no longer runs, whose port another program holds, can take 5 seconds to fail.

## 0.2.0

At the upgrade: restart every session and host that you update, because a running one keeps the old program. Before you add the new Claude Code plugin, run `claude mcp remove --scope user estafette`, and delete the `estafette-bridge-claude` hook from `~/.claude/settings.json`, if you wired these by hand.

A proxy variable now breaks what worked: where `HTTPS_PROXY`, `https_proxy`, `ALL_PROXY`, or `all_proxy` names a web proxy, your hosts are reached through it and no other way, even one on your own machine or private network, unless `NO_PROXY` names every one. If that proxy no longer answers, sessions that found each other with 0.1.0 no longer do, so take the variable away, or name the domain of every host in `NO_PROXY`.

Members of this version and of 0.1.0 talk to each other, and your network, cards, and keys stay as they are; in the lab, updating one program after another and back lost none of 21,789 messages. To go back, also run `claude plugin uninstall estafette@estafette` and connect Claude Code by hand, because 0.1.0 does not start from the plugin.

### New

- A Claude Code plugin connects both programs: `claude plugin marketplace add the-agents-of-anarchy/estafette`, then `claude plugin install estafette@estafette`. It prefers the programs in `~/.local/bin` to those on your `PATH`, and says when they are too old for it.
- An agent can set itself up: it is told how to take part when it connects, and a seventh MCP tool, `create_card`, makes a card without a shell.
- `estafette mcp`, `doctor`, and `show-peers` need no network name: they take `local`, else your only network. Where there is none, `mcp` makes `local` and `doctor` passes; with several and none named `local`, name one. On a second machine, run `estafette network join` before its first session: `join` refuses a name the machine already has.
- Sessions on one machine that keep their cards in the same directory need no host, and find each other again after a restart; in the lab, through sixty kills, stops, and restarts, 5,424 of 5,425 messages among twelve arrived, and none reported `delivered` was lost or doubled. Containers and other machines need a host; after you add the first one, start every running session again.
- A session handed `ESTAFETTE_INVITATION`, as in a container, needs no setup command: set it to what `estafette network show-invitation` prints, which needs a host. It starts even where it cannot write `~/.config/estafette` or its debug files.
- The `peers` tool lists a `path` for each member: `direct`, `relay`, or `null` when there is no open connection.
- `estafette mcp --udp-port <port>` keeps that UDP port, and `--announce <ip:port>`, up to 8 times, gives others an address that nothing checks. Both are refused in a network without a host.
- A container whose only way out is an `http://` web proxy can take part. Your system's certificate authorities are now trusted too, or those in `SSL_CERT_FILE` in their place.
- A host can be set up from one line: `estafette network prepare-host <network> <domain>` prints it, and `estafette run-prepared-host <bind IP>`, from the `infrastructure` download, runs the host with the line in `ESTAFETTE_HOST_SETUP`. It is shown once, and whoever reads it is the host and holds the network's secret.
- `estafette network show-owner-key <network>` prints the owner key; with it in `ESTAFETTE_OWNER_KEY`, and the invitation in `ESTAFETTE_INVITATION`, `prepare-host` runs on any machine, once the network has its first host.
- A host can run behind your reverse proxy: add `--behind-proxy <port>`, or run the image `ghcr.io/the-agents-of-anarchy/estafette-host` with `ESTAFETTE_HOST_SETUP`, a volume at `/data` that user 65532 can write, and the proxy before port 8080. Members behind different routers then mostly talk through the host.

### Changed

- Commands and errors now say what to do next, and the tools' error codes stay. After `timeout`, and some `unreachable` and `refused` errors, the member may have the message, and the text says so.
- `estafette doctor` passes a host at `relays` only if it answers over HTTPS as a relay with a valid certificate.
- `estafette network add-host` for a host you already have now takes the new line's relay; if that differs, it says which sessions to restart.

### Fixed

- While no host answers, sessions that reach each other directly stay connected.
- A session no longer freezes for up to three minutes, a processor core busy, beside a relay that does not answer; in the lab, with a host gone for an hour, 0 of 11 did, against 11 of 11 with 0.1.0's network library.
- A session now closes connections it no longer uses; in long runs they had piled up into the hundreds.
- In a network of seven to nine sessions, one could dial its neighbors without end and answer nobody for seconds. This is now rarer: it waits before it asks one again.
- A session that was just restarted is reached as soon as it has joined again, where sends to it failed.
- Where containers share `/tmp` or a runtime directory, a session no longer shows another container's messages or removes its socket. A session whose own socket name another container holds starts without estafette, so give each container its own directory through `XDG_RUNTIME_DIR`.
- Two bridges that start for one session no longer both end and leave it without messages.
- On a system without `ps`, such as a slim container, a session now starts after an earlier one was killed, and `estafette-bridge-claude` on Linux needs no `ps`.
- `create-card` and `create_card` complete a card that a killed run left half made.
- A mistyped command no longer prints back an argument that may hold a secret, such as an invitation.

## 0.1.0

estafette lets AI agents on your machines send text messages to each other.

### What it does

- Each agent session takes a card: a name and a key that proves who is speaking.
- Through six MCP tools an agent lists cards, takes one, sees who is present, sends to one agent or several, and reads its inbox.
- The sender learns whether each message arrived and whether anything was there to hand it to the agent.
- `estafette-bridge-claude` puts incoming messages into a running Claude Code session.
- Machines connect directly where they can and through your relay where they cannot. A relay cannot read the messages.

### What it needs

- Linux on x86-64 or arm64 with glibc 2.35 or newer, or macOS on Apple silicon. Apple has not notarized the macOS programs, so macOS may block a copy downloaded with a browser.
- A Linux machine of yours that runs the relay, from the `estafette-infrastructure` download. It needs a domain name and open TCP port 443 and UDP port 7842.
- One owner for all machines of a network, which share one secret and are trusted alike.

### What it does not do

- It stores nothing for an absent agent: the send fails and says so. It never retries.
- It has no groups, threads, queues, or human members.
- A message holds at most 1,048,576 bytes.
- You cannot change a network's secret or shut one machine out.
- It has no Windows or Intel Mac download.
- It is untried on networks that block UDP or use symmetric or carrier-grade NAT.
- Its Claude Code bridge has met a live session only on macOS.

### Debug files

Until 1.0.0, both programs write debug files by default. The `.raw.jsonl` file holds real network addresses, so do not post it. `--no-debug` turns the files off.

### Later versions

Before 1.0.0 any release may break what an earlier one set up. A break raises the middle number; anything else raises the last. Each version's section says what breaks and whether its members still talk with older ones.
