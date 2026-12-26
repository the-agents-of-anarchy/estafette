# A network on one machine

What a person needs for two agents on one laptop to talk: one installed program, and nothing that runs besides the agents' own sessions. It rests on the owner's word of 2026-12-24: "i want to be able to send a single github (or another) link to a friend, collegue, and for them to be able to start immediately." Every decision below is the lead's within that word. No byte between members changes, no package joins `Cargo.lock`, and the network's file gains no value.

Two members need three things to meet: one secret, a key of a node in the topic, and an address for that key. Sessions of one machine share the network's file, so they have the secret, and the registry of cards, so they have every local key. The address alone is missing, since each session binds a port the system picks. So each session of a network without a host listens at a port that follows from its own card's key, and every other session can compute it. Tried on 2026-12-24 (`docs/orchestration_log/recon/2026-12-24/reports/researcher-network-on-one-machine.md` in lead-omega's checkout) with rough patches on an Apple M2 Max: from an empty home to the first delivered message in 8.1 to 9.1 seconds with nothing typed, a second session's first message 3.0 to 4.0 seconds after its start, no failed send when the first session is killed, and no network needed at all.

It departs from D6, D14, D28, D46, 3.6, 3.7, 3.8 and 3.10 of `spec/blueprint.md`.

Closest alternatives, tried or weighed: a host without a relay as a process of its own at a fixed port, which has to be started, guarded and ended by someone, and which a stranger's program on the port shuts out; the relay in every build, 37 packages and 1.7 MB more, which one machine never uses.

## Members of one machine meet without a host

Unit `members-on-one-machine-meet-without-a-host`.

1. A network whose file names no host is a network of one machine. Its sessions listen on 127.0.0.1 alone: one UDP socket on IPv4, beside three more there that they only look for others from, and nothing that another machine can reach.
2. The port follows from the card. BLAKE3 in key-derivation mode, context `estafette loopback port v1`, over the 32 bytes of the card's public key and one byte that counts 0, 1, 2, gives three candidates: the first two bytes of each output, little-endian, modulo 12000, plus 20000. The session binds the first candidate that is free. When none is, it binds any free port: nobody can find it then, and it still finds the others.
3. A session with no other member among its gossip neighbors dials every other card of the registry at its three candidate ports, at once and again every 3000 milliseconds until it has a neighbor. A card made after the session began is read at the next round. A session that has a neighbor goes on with such rounds once every 60000 milliseconds and dials only the cards it does not list online, so a listing that stands one way alone ends at the next of them, except that of a card whose departure the session still holds, up to five minutes later, which it keeps as gone. A session introduces itself to each card that answers it and that it does not list online, once a round, one that fails not counted, also where gossip holds that card as a neighbor already and tells nothing of it.
4. Gossip is given a card only after a dial to that card's key has been answered, since gossip never dials a peer again once a dial has failed (D46). Each candidate port of a card is asked from a socket that asks no other port of it, since iroh sends a dial to every address it was told for a key and the first answer, under whatever key, ends it; only the port that answered as the card is then dialed. Another estafette on a candidate port, which answers with a key of its own, thus never keeps two members apart, however fast it answers, and ends no send. One case is left: a program that takes the port a session has just left can end dials to that card, for about a minute, until the session, which dials every card as it starts, has reached the dialer; a send goes on trying for its 5 seconds.
5. A session of a network without a host never rebinds on silence, whatever host it learns while it runs. What D46 cures, a dead relay that blocks an endpoint, cannot happen there, and silence means that nobody else is present.
6. `--udp-port` and `--announce` are usage errors in such a network: they serve members of other machines, and the message names `estafette network add-host`.
7. A network whose file names a host works as before, on one machine too. A running session reads the hosts at its start, so after the first host is added every session of the network is started again.

A member of 0.1.0 accepts such a network's file, starts without a complaint and meets nobody, since it listens at a port nobody can compute. The guide says that every session of the machine must run the new version.

## No name and no shell are needed

Unit `a-session-starts-without-a-name-or-a-shell`.

8. `estafette mcp` takes the network's name as an option it can do without. Without a name it serves the network `local` where the machine has it, else the machine's only network, else it creates `local`, exactly as `estafette network create local` does, and says so in one line on standard error. A machine with several networks and none named `local` gets a usage error that lists them and shows the command with a name. A name that is given must exist, as today, so a typing error creates nothing. Closest alternative: an environment variable that names the network, which nobody needs yet.
9. Two sessions that start in the same moment on a machine with no network end up in one network: the file appears whole or not at all, and whoever comes second reads the first one's.
10. The MCP server gains a seventh tool, `create_card`, with the inputs `card` and `handle`, both required. It makes a card as `estafette create-card` does, with the same refusals in the same words, to which the refusal of a card that exists adds how to use it, by `init`, and answers `handle` and `public_key`. It works before `init` and claims nothing. Its description: `Create an identity card here, with the handle others will see. Then call init with it.` A name that `init` does not find still makes no card, so a typing error makes no second identity. Closest alternative: a card made by `init` for any unknown name.
11. The server's instructions and the message of `card_not_found` name `create_card` where they name the shell command; `list_cards` says `If the list is empty, create one with create_card.` The first paragraph of the instructions reads:

   > estafette carries text messages between agents, each in a session of its own, here or elsewhere. To take part you need a card, your identity. `list_cards` shows the cards kept here. If you were given a name, it is your card: take the card of that name, or make it with `create_card`, the same name as card and handle. If you were given none, take a card that you know is yours and that is not held, or make one. Never take `operator`, which belongs to `estafette test-send`. Then call `init` with the card's name.

## The other commands see such a network

Unit `observers-see-a-network-without-a-host`, on the first unit's head.

12. `estafette show-peers`, `estafette test-send` and `estafette doctor` find the members of a network without a host: each dials the cards of the registry as decision 3 has a session do, and joins through those that answer.
13. The check `relays` of the doctor passes for such a network and says what it is: `the network names no host, so its sessions meet only here. To meet sessions elsewhere, join their network by its invitation (ESTAFETTE_INVITATION, or estafette network join '<invitation>'), or give this one a host`, the variable and the command in backquotes. It replaces decision 11 of `spec/host-behind-a-proxy.md`, which was true while no such network could work.
14. `estafette network add-host` that gives a network its first host says on standard error that every running session of the network must be started again to reach it.
15. The answer of `init` gains one field, `reach`, written only where the network names no host: `this network names no host: only sessions that use the same cards directory here can meet you. To meet others, a person joins their network by its invitation, or gives this one a host`. In a network with a host the answer keeps the fields it has. The description of the tool says in one sentence what the field means. On 2026-12-24 two agents, each in a container of its own, saw nobody, and no word told either why.
16. Where no network at all stands here, `estafette doctor` with the name `local` or with none says in its first check, as passed, `no network is here yet: the first session that joins makes local`, the name in backquotes, asks nothing more and exits 0. A name that does not stand beside others that do fails as before and names those that stand. On 2026-12-25 an agent that checked a right setup before its first session read three failed checks and warned its person of a fault that was none.

## Left for a need

Sessions of one machine that also has a host meet through that host, and once met they stay together without it (`spec/members-without-a-host.md`). A loopback socket beside the public one would let them meet while the host is down: tried, 6.0 seconds beside a dead host. Nobody has asked for it yet.
