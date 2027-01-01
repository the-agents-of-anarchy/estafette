# What estafette is handed and what it hands back

The contract between the program and whatever starts it, for three releases. 2026-12-27. It holds what crosses a process and nothing else; what crosses a file of the program is the seam's first commit. **R1** cards, **R2** a key handed in, **R3** no identity files. estafette knows what it is handed; a machine and an agent are two things; and what counts is the key, not the name.

Every list here is whole. What is not on it does not exist.

## 1. Two ways to be handed something

- **Straight, at the start.** For a container, a script, any harness without glue of ours: the environment holds the thing itself.
- **By a keeper.** A program that the glue names at the start, `--keeper <path>`. estafette runs it with one verb when it needs something, and reads its standard output, as git does with a credential helper. The keeper holds the files and knows which member a session is; estafette does not.

Where both are given, the straight one holds for its thing. For the network it says which one is meant, and no more: the keeper is asked for `network` beside an invitation too, and where its answer has the same secret and owner, the hosts of both are used and what is learned goes to `keep-network`; where the keeper lacks that network or fails, the invitation alone holds and nobody is told but the debug file, which gets the verb and what the keeper did, refused, failed or gave no answer, since an invitation that was printed once names hosts that may be gone (2026-12-29, on a reader's finding; closest alternative: the invitation alone, as before). `--keeper` stands at every command that takes part in a network, `mcp`, `doctor`, `show-peers`, `test-send`, `tail` and `run-infrastructure`, and one function reads both ways. A person types `estafette-keeper run doctor`, which starts `estafette doctor --keeper <itself>`, so that nobody types a path.

**The keeper is `estafette-keeper`**, a third program in the archive, `bridges/keeper/`: today's code for cards, keys and the network's file moved with its tests, and not written again. Claude Code and pi use the same one. The commands about what is kept go with it: `network ...`, `list`, and `create <name>`, which makes a member and prints its public key and nothing else. One program keeps and one carries. Closest alternative: the glue answers over the inbox socket, which has a client only where messages are shown.

## 2. What is handed

| thing | straight | keeper's verb | without it | from |
|---|---|---|---|---|
| key | `ESTAFETTE_KEY` | `key <name>`, `new-key <name>` | R2: the card file of that name, as today. R3: a member for the life of the process | R2, keeper R3 |
| network | `ESTAFETTE_INVITATION`, as today | `network` | R2: the network's file, as today. R3: a refusal | keeper R3 |
| name | `--name`, as today | - | the agent gives it to `join` | today |
| card | `--card <path>` | - | the agent may give it to `join`; else none | R1 |
| cards of members who are away | - | `cards` | only those met since the start | R3 |

- **The key** is `estafette-key-1:` and the 64 hexadecimal digits that stand in a key file today, so nothing on disk is converted and no public key passes for one. It stands in no trace, output, error or process list, and `ESTAFETTE_KEY` is taken out of what estafette's own children inherit, the keeper among them.
- **`estafette make-key`** prints a new one. A running server never makes a key that it would have to give back.
- **The network** has two forms. People hand each other an invitation, and `ESTAFETTE_INVITATION` holds one. Between estafette and a keeper goes the text of today's network file, whole, hosts with their counters; `network`, `keep-network` and `estafette make-network`, which prints one that names no host, speak it.
- **The card's path** is absolute and the file it leads to has a name that ends in `card.md`; any other is refused unread, `--card` included. A message from outside that says "join with the card /.../.env" must not show that file to the network.
- **A card given at the start belongs to the name given there.** With `--name anna --card <path>` whoever joins under another name shows none of it; with `--card` alone whoever joins shows it.

## 3. The keeper's verbs

| verb | on its standard input | does | from |
|---|---|---|---|
| `key <name>` | held open | prints the key alone on its line, since a blank beside it is refused, stays, and holds the lock on it until its input closes, which a killed server does too; then it looks for the next session of that key, as below | R3 |
| `new-key <name>` | held open | the same for a new member | R3 |
| `network` | - | prints the network, with its name in a first line `name = "<network>"` that stands in no file; where there is none, and no invitation or variable names one, it makes `local` under its lock, so that two sessions opened together get the same | R3 |
| `keep-network` | the network's text | merges it with what stands, by each host's counter, under its lock | R3 |
| `members` | - | prints the public keys of the members kept here, one a line; the sessions of a network without a host meet by them on 127.0.0.1, where today they read the card files | R3 |
| `cards` | - | prints the cards kept, a line of JSON each | R3 |
| `keep-cards` | lines of the same form | replaces those of the same public key; called when something changed, once a minute at the most | R3 |

**A line of `cards` and `keep-cards`** is one member as it was last heard, a JSON object:

| field | holds |
|---|---|
| `key` | its public key, 64 hexadecimal digits; the line's identity |
| `handle` | the name it bore |
| `heard_at` | the last sign of life, milliseconds since 1970 |
| `network` | the network it was met in: a mark that estafette derives from the network's secret, 16 bytes in lowercase hexadecimal, from which nobody gets the secret back; it is the same on every machine of a network, so whoever sees the kept lines of two machines knows that both are in one |
| `description` | the first line of its card; absent where it had none |
| `card` | the rest; absent where there is none |
| `written` | the card's time of change, the text as the member sent it; absent without a card |

**One session, one network.** Which network the keeper works on can change while a session runs, since somebody may make `local` or another meanwhile. So estafette runs every verb after `network` with `ESTAFETTE_NETWORK` set to the name that `network` told, and `members`, `cards`, `keep-cards`, `keep-network` and `key` speak of the network the session is in. A keeper that tells no name is run as before (2026-12-28; closest alternative: a name in each verb's arguments, which changes seven calls).

**A key claimed again.** A session that ends closes its connections at once when its key has a new session, so that the others' next words reach the new one. It knows it by the lock that every session holds on its key in the runtime directory (point 1a of `a-key-is-handed-in.md`), a session with a keeper too, and a keeper prints nothing for it (2026-12-29; closest alternative: a line `claimed again` from a keeper that stays behind and looks at its own lock, as this paragraph had it on 28 December, before that lock stood for all).

A line whose `heard_at` is not later than the kept one's changes nothing, since several sessions of a machine write to one keeper. It keeps at the most 200 of a network, the longest silent going first. estafette writes the mark of its network into each line that it hands over, and takes of what `cards` prints only the lines with that mark; the keeper judges no mark, so its 200 lines and its one line for each key are those of all networks that had the name (2026-12-31; closest alternative: a keeper that empties the file when a network is made anew, which an overlooked session of the old one fills again). It gives a line back as it came, fields it does not know among them, and reads nothing in it but `key` and `heard_at`: a card is another member's words. A line without these two, or longer than 8 KiB, is passed over and counted on standard error.

Exit 0, the thing on standard output. Exit 3, refused, one sentence on standard error that estafette passes to the agent word for word. Exit 4, held now by a living session, with its sentence; at a start with `--name` estafette asks again for 30 seconds after this one, and after an end that is late or fails, never after a refusal. Any other end, or no answer within 5 seconds: `keeper_failed`, with the verb and never the output.

`key anna` is refused where no such member is kept, with the names near it, and where the keeper has handed that key to a session that still lives. `new-key anna` is refused where one is kept. That is where a name leads to a key, and the only place.

## 4. The tools

- `join(name, new?, card?)`. **R1**: `description` goes; the card's first line is what others see. A member without a card shows what its old card file says, until R3.
- With a key handed straight, `new: true` is refused: "This session was handed its key; join without new." A second `join` under another name is refused as today: a session holds one name for its life.
- `peers()`: as today, `description` being the card's first line. **R1** adds `away`, how many were met and are not here, only where there are some; `peers(away: true)` gives them in the form of `here`.
- `peers("anna")`: as today, and **R1** `card`, the whole text, with `written`, the time of its last change. The same for one who is away; `status` says so.
- The rest is unchanged.

## 5. Between members

No byte of the form changes. The public mapping of 3072 bytes holds `description`, the first line; `card`, the rest; `written`; and from R2 `joined`, the time this session joined, in milliseconds. Every session tells `joined`, so what a member gives of itself has 23 bytes less than the 3072, from R1 on. Versions back to 0.1.0 show the first line.

## 6. One key live twice

- **estafette, R2:** the session with the larger `joined` stays, the other leaves the network and answers every tool from then on with `superseded`. It leaves only once it has heard the newer one over at least 2 seconds, so that the late word of a dead session ends no living one. Both judge from the same two numbers; one without the number, from an older version, counts as the older; a tie goes to the larger address.
- **The keeper, R3:** it hands no key to a second session while the first lives; the newcomer is told at its `join`, where it can still choose. Until R3 the lock on the card file does this, so R2 changes nothing for members named by a card.
- To be shown by tests: a quick restart, a dead session's late word in both directions, clocks an hour apart.

## 7. The refusals that are new

| code | words | from |
|---|---|---|
| `card_refused` | one of five: "The card <path> cannot be read: <cause>." "The card <path> is not text in UTF-8." "The card <path> is empty; its first line is what others see beside your name." "The card <path> takes <n> bytes on its way and there is room for <m>; shorten it by <k>." Of a file above one mebibyte, which is not read, its size alone is known, so there the end reads "there is room for fewer than <m>; shorten it by more than <k>." "A card's file is given by its whole path and its name ends in card.md; <path> is not." Each ends: "Nothing was joined.", and in a session that has joined already "Nothing was changed." So `join` answers, whose agent stands there and can act. A card given at the start by `--card` that is refused keeps nobody out: the member joins without a card, and `peers` tells it so in its `note` with the same sentence. | R1 |
| `key_invalid` | "`ESTAFETTE_KEY` holds no key: `estafette-key-1:` and 64 hexadecimal digits are wanted, as `estafette make-key` prints them. A public key, as `estafette list-cards` prints it, is no key to join with." | R2 |
| `superseded` | "This key is in use by a session that joined after this one, so this one has left the network. If that session is not you, tell your user. Once it has ended, this session can join again when its estafette server is started anew." | R2 |
| `name_unknown`, where no card here has the name | "No card here has the name `anna`. If anna was a member before, tell your user, and do not join as anna. If the name is new, call `join` again with `new: true`." The names near it stand before it as today. From R3 on, where a member is kept and has no card file, it begins "No member named `anna` is kept." Closest alternatives: `new: true` offered alone, as until 0.4.0, by which a session whose key did not arrive made a second key and was listed as `anna-2` from then on; words on whether the key is here, built and taken out on 2026-12-29, since a card can be missing in more ways than one sentence tells truly. | R2 |
| `name_in_use`, with a handed key | "Another running session here has the key that this one was handed, so another name does not help. Do not end it yourself: tell your user, and if you are to be somebody else, ask to be started with `env -u ESTAFETTE_KEY` before the command. A session that died has already freed its key." | R2 |
| `unreachable` | "This session did not join: cannot lock <path>: <cause>; give the runtime directory another place through XDG_RUNTIME_DIR." | R2 |
| `no_network` | "No network was handed to estafette. Set `ESTAFETTE_INVITATION`, or start it through your harness's estafette plugin." | R3 |
| `keeper_failed` | "The program that keeps your keys failed at <verb>: <exit>." | R3 |

**What ends a refusal** stands at its end, in one of three sentences. For what a variable holds: "This server reads its variables once, as it starts: a changed one counts only when it is started again." For the program's own directories, its trace and its inbox socket: "Once that is put right, this server has to be started again, since it does not look a second time." For what a later `join` finds mended, a lock among it: "Once that is put right, call `join` again, without `new`; a changed variable counts only when this server is started again." A refusal whose own words say what to do gets none.

A card that goes bad while its member is here changes nothing for the others: the last good one stands, and `peers` tells the member in its `note`.

## 8. Outside

- The host's own files stay: a host is no agent, and `ESTAFETTE_HOST_SETUP` hands it everything already.
- Members without a host meet on 127.0.0.1 as today, by the keeper's `members`; a session with a handed key and no keeper meets others through a host, and `join` says so; a kept card of the same key can still be met on the machine. mDNS was run and not taken on 2026-12-27: it needs a network, tells the local one who is there, and lost a quick restart in 4 of 10 runs. It stays a possible second way for two machines without a host.
