# estafette keeps no file of who anybody is

Specification of release 3 after 0.3.0, 2026-12-27. Every file that says who somebody is belongs to what ties estafette to a harness. estafette knows what it is handed, an agent's private key and an invitation to a network, and mixes no machine up with an agent. A keeper of keys that is maintained and trusted would be taken in place of one of our own; none was found. What crosses the program's edge stands in `contract-what-estafette-is-handed.md` and is not said again here.

What it is for: the program is the same in a container, on a laptop and under any harness, and who somebody is hangs on no disk of its own.

## The program

1. `estafette mcp` has a network and a key from what it is handed, by the two ways of the contract, and from nowhere else. Its argument, a network's name, goes; `--keeper <path>` comes.
2. It opens, writes and names no network's file, no card file and no key file. What it still writes is this list: traces with their salt, the sockets of the inbox, and, for a host, the host's own key, certificate and counter. A check in the gate fails when a module of `core/` names one of the three kinds.
3. **The server serves at once and asks for its network as it joins** (2026-12-29, on two readers' findings). A cause that keeps a session out is answered by its tools, where the agent reads it, and no more by an end of the program on a stream that no harness shows, after which Claude Code may start the server no more for 15 minutes. So it is with whatever was handed: no network (`no_network`), a keeper that refuses, fails or is late (`keeper_failed`, with its own sentence), and a key, an invitation, a card or a directory that cannot be used. `join` answers the cause, and so do `peers`, `send`, `broadcast` and `inbox` where a join met it; where a start with `--name` met it they answer `not_joined` with the cause in its words, and `not_joined` alone where nobody has tried to join. A variable cannot change while the program runs, so what it holds is judged once, and so are the program's own directories, its trace and its inbox socket, each such refusal ending with the word that the server has to be started again; a keeper is asked again at each `join`, and at a start with `--name` again for the 30 s that a name in use has, where it is late, fails, or says that the member is held; what it refuses is its last word, told at once and not asked again (2026-12-29; closest alternative: a refusal asked again too, by which an agent hears after 30 s what was known at once). A cause is told until a `join` succeeds, meets another cause, or gets the thing that was missing, whichever comes first; a call beside a `join` that goes on after such a cause hears "This session has not joined yet: it is joining as amy. Call this again shortly.", and beside the first `join` of a session, which has met none, "Join first" Where `ESTAFETTE_KEY` holds no key nobody joins, with `new: true` neither. A server that nobody has join asks its keeper nothing. What still ends the program as it starts is a command line that it cannot read, told on standard error. Closest alternative: the start asked again for 30 s and then ended, which leaves the cause where nobody reads it. Without a keeper and without a key a session is a member for as long as it runs, and `join` says so in its `note`, once: "You will be another member after a restart."

## The keeper

4. `estafette-keeper` is a third program, `bridges/keeper/`. The code that reads and writes the three kinds of file moves there with its tests, and is not written again. A search for a ready one found none that hands a key to one living session at a time or merges what two sessions learned of a network's hosts. Whoever has a vault that starts a program with variables set (`op run`, `sops exec-env`, `envchain`) needs no keeper: that is the straight way, and the guide says so.
5. **Nothing on a disk is converted.** The same files stand in the same places in the same form, so an older version goes on reading them, and going back stays possible. A description in an old card file is not read any more: a card says it.
6. **Which network** is the keeper's to know, and it settles it once, before anything is written: the one that `ESTAFETTE_NETWORK` or the invitation in `ESTAFETTE_INVITATION` names, which must agree where both are set, and which the server that asks a keeper judges itself before it asks, with a handed key too (2026-12-31; closest alternative: the invitation goes first and the variable is passed over); else `local`; else the only one; else none is here yet. Every verb refuses, with nothing written, an invitation that cannot be read, one to another network than the variable names, one to a standing name with another secret or owner, and several networks of which none is named. What each verb then does is this table and nothing else (2026-12-28, after a diagnosis of the unit that built the commands):

    | verb | its file stands here | an invitation names it, with the variable or without, and no file is here | none is here, nobody named one | the variable alone names it, it is not here |
    |---|---|---|---|---|
    | `network` | prints it | refused | makes `local`, prints it | refused |
    | `keep-network` | merges | refused | writes `local` from the text | refused |
    | `create`, `new-key` | in it | in it, no network made | makes `local`, then in it | refused |
    | `key`, `members`, `list`, `cards` | of it | of it | of `local` | refused |
    | `keep-cards` | to it | to it | to `local`, no network made | refused |
    | `doctor` | checks it | checks it and says that the invitation names it | checks `local` and says that none is here yet | fails |

    What is written is locked where it lies: a network's file by its directory, a member by the cards' directory of its network, the members met by theirs; so two containers over one mounted folder lose nothing to each other. Closest alternatives: the keeper passes the invitation over, as this point said until then, by which a session invited to `office` is given the key of the `anna` in `local`; the variable wins over the invitation, by which a person's advice from one program leads to another network in the other.
7. Two sessions that start at the same moment on an empty disk are given one network, and two that ask for one new name get one member and one refusal. `join` with `new: true` first ends the join under the kept name that the start began, then asks the keeper to make and hold.

## What a person types

8. What is about the kept things is typed to the keeper: `estafette-keeper network …` with its seven commands as they are, and `estafette-keeper list`, once `list-cards`. A member is made by its first `join` with `new: true`; for a script, `estafette-keeper create <name>` makes one and prints its public key and nothing else, in place of `create-card`.
9. `estafette-keeper run <command …>` starts `estafette <command …> --keeper <itself>`, so that a person types `estafette-keeper run doctor` and names no path. `--keeper` is taken by `mcp`, `doctor`, `show-peers`, `test-send`, `tail` and `run-infrastructure`, all through the one place in which a network is handed over; the straight way holds before it, as for `mcp`. No command of `estafette` takes a network's name any more, since the network is the one that was handed over (2026-12-29; closest alternative: `mcp` alone loses it). Closest alternative, held for an hour: `run` sets the variables and only `mcp` knows a keeper. It fails in a network without a host, where an invitation cannot say enough and the members of this machine would need a variable of their own.
10. `estafette doctor` tells of what it was handed, the relays and the others it sees. The state of the files, their modes, and a key without its card, is `estafette-keeper doctor`, which then runs the first. The harness's own doctor runs that one.
11. `run-infrastructure` takes the network straight too, by `estafette-keeper run`, and names the host's own files by the name that `network` tells; they stay where they are. `run-prepared-host` takes the network from its setup line at every start, the other hosts with it, and neither reads nor writes a network's file; its key, its certificate and its counter stay where they are. A network's file that an older version left there is passed over and stays. What it learns of hosts lives as long as it runs: a host that comes later is met by its records, and names itself. An agent on the host's own machine has its network from its keeper or from an invitation, like any other. This amends decision 5 of `host-from-one-line.md`. Closest alternative: the network's file as a fourth file of a host's own, which point 2 would then have to name, and which can hold a secret that has been replaced since (29 December, on the finding of the unit that moved the tests).

## Members without a host

12. They go on finding each other as today, on 127.0.0.1 by the members' keys, and nothing between them changes. What the program dials is no longer read from card files: the keeper's verb `members` gives the public keys it keeps, one a line, asked again as often as the files are read again today. A session with a handed key and no keeper has no such list; it meets others through a host, and `join` says so. mDNS was tried on 2026-12-27 and is not taken: it told nobody of a quickly restarted member in 4 of 10 runs, says key and network aloud in the local network, asks for a permission on newer macOS, and finds nothing where the network is gone.

## One version for all

13. The two programs, the keeper and both plugins go together. A plugin that meets an older program says so as today; an older plugin that starts the new program meets `no_network`, whose words name the plugin.

## The units, by lane

| unit | lane | holds |
|---|---|---|
| `the-keeper-is-a-program` | seam | 4 to 7, the verbs; `estafette` untouched |
| `a-session-asks-its-keeper` | seam | `--keeper`: the one value of a session filled by the verbs, the run that holds the lock, `keeper_failed` |
| `what-is-typed-moves-with-what-is-kept` | commands | 8 and the keeper's half of 10; the archives and the installer with three programs |
| `every-command-asks-the-keeper` | commands, after the seam's second | 9 and 11, `estafette`'s half of 10; `estafette make-network` |
| `join-without-a-card-file` | tools | 3, the refusals and descriptions that speak of cards on this machine |
| `sessions-meet-by-the-keepers-keys` | meeting | 12: `members` in place of the card files |
| `the-cards-met-outlive-the-server` | meeting, on release 1 | the program's side of `cards`, read at a join, and of `keep-cards`, once a minute at the most where something changed |
| `the-plugin-names-a-keeper` | Claude Code's glue | 13; its doctor |
| `pi-names-a-keeper` | pi's glue | the same |
| `link-card-asks-the-keeper` | the society's part | 8: the script that makes a member's card uses `create` and `list` |
| `the-program-opens-no-identity-file` | seam, last | 1, 2: the files go, with the check |
| the pages | words | the guide, the changelog |

The last of the seam waits for all the others and for `one-key-live-twice-says-so` of release 2, since the lock beside a card file does part of its work today.

## Shown before it ships

- A Mac with members of 0.3.x on its disk, taken to this version and back again: each is the member it was, both ways.
- Two sessions of Claude Code opened together on an empty disk: one network, two members, a message each way.
- A server killed: its member's name is free within a second.
- A container with nothing but the two variables, its disk closed; one with a keeper on a mounted folder.
- No file of the three kinds opened by `estafette`, shown by the system's own record of what it opens, from a start to a stop.
