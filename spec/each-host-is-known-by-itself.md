# Each host is known by itself

Specification of one unit of 0.5.1, in two halves, 2026-12-29. It rests on two findings run on the released 0.4.0 on 2026-12-28 and on a rehearsal of 0.5.0 on two servers on 2026-12-29.

What it mends:

- **Two places with a host each stay two networks** once the way between them was gone for more than about 10 seconds. Each side goes on hearing its own host, so nobody is deaf and nobody looks further, until some session starts. Cut for 90 seconds: none of 8 members heard the other host in 420. Cut for 60 minutes: not in 886, and every send across was told `unreachable`.
- **The return of an only host costs a second minute** where members reach each other over its relay alone. Its relay left every member's relay map; the rebind that finds it answering forgets the answer and binds without it. 12 members, host away 60 seconds: every list whole after 62 to 72 seconds, 24 of 24 sends and 32 of 32 to living members failed meanwhile.

Both come of one fact, whether this host lives, kept in several homes that disagree: one time of hearing for all hosts together, the relay map as last edited, and what a probe found.

## One entry for each host

1. A member and a host keep one entry for each host they know: its relay, when it was last heard, and whether its relay is down. All that judges a host reads that entry; the time for all hosts together is gone.
2. The relay map follows from the entries and is edited nowhere else. A relay is in it until it is down: its connection lost for 500 milliseconds, as today, or a look at it failed. A relay that is down comes back by its own answer to a look, and by nothing else. Closest alternative: by a record of its host too, as today, which puts a relay back that this member cannot reach and loses it again.
3. A relay that is down is looked at when it goes down, then after 5, 10 and 20 seconds, then every 30. Two things bring the next look at once: the first record of its host after 10 seconds without any, a host never heard before included, and a change of the member's own address, this no oftener than every 5 seconds. One relay has one look at a time. A look is the one of decision 7 of `members-without-a-host.md`, beside the loop and ended by a stop, with a bound of 10 seconds; the look before a rebind keeps its 3000 milliseconds. Closest alternatives: a look at every record, which asks a host that lives without its relay 720 times an hour for each member; 3000 milliseconds for both, by which a relay with a slower handshake would never come back.
4. A rebind binds with every relay that answered its look in the map. The others are down and are looked at as in 3.
5. A session whose file names no host keeps a learned host's relay out of its map, as today, and looks at none.

## A host looks for the silent ones

6. A host that has not heard a host it knows for 10 seconds, or not since its own start, looks at that host's relay every 30 seconds, with the bound of 10, and each time it answers joins the topic through that host. It ends with the first record heard. A host that is gone for good costs one handshake every 30 seconds and no dial.
7. No member does so. A side without a host falls deaf within 15 seconds and rebinds through every known host, as today; a side with one is joined by it, and one joined link joins both sides. One host of this version is enough, whatever the others run. Closest alternative: every member joins too, which costs as many handshakes and joins as there are members, for a side that already has somebody to do it.
8. No silence of one host ends a connection or starts a rebind. The 15 seconds of silence go on counting whatever is heard from anybody.

## A return is judged for each host

9. The first record of a host after 10 seconds without any of it makes a member ask everybody and announce itself, as today where all hosts were silent. A host that the network's file names and that the member never heard counts as silent from the member's first join on, also where it is the only one: sessions that began while the way out was gone list each other whole once it is back. Only the first host that a member learns of, where its file names none, ends no silence. Closest alternative: the first host a member hears draws no ask, whoever named it, as today. (2026-12-29) So both sides of a joined network name themselves to each other.
10. A row that ended during the cut is not asked by itself: the member's own Presence, drawn by 9, sets it `here`. Closest alternative: one Probe for each ended row at a return, which dials every dead member once for each living one and tells everybody of each failure. If the counts of 12 show a list short for want of an answer, that alternative is taken, its failures told to nobody.
11. In a network with several hosts each restart of one that takes longer than 10 seconds now draws what the restart of an only host draws, for eight sessions 9 to 16 requests and 71 to 111 Presences. `each-request-is-answered-to-all` cuts that and belongs into the same version.
11a. **One answer serves all who ask within half a second.** The first request is answered at once. One heard within 500 milliseconds after a Presence of the member's own, whatever drew that, is owed one more, which goes out as the 500 end and serves whoever asked meanwhile. What a member owes stands in one place with one timer: to askers after 500 milliseconds, to a card that lost sight of it after 2000, to an earlier session of its key after 2500; the earliest counts, and any Presence settles all. A stop sends nothing that is owed. So a member sends at the most two Presences in half a second for requests, against two lines of `blueprint.md` 3.16, no Presence on a timer and no limit of a rate in the binary. Closest alternative: every answer put off by half a second, which costs each join that time. (2026-12-29)

## What has to be shown

12. Two sides, a host and four members each, no session started after the cut, ten rounds each of a cut of 45 seconds, of 90, and of one long enough that rows across have ended: the other host heard within 45 seconds of the way's return, every list whole within 60, each member across reached by a send. Once with one host of 0.4.0, and once with the members of 0.4.0.
13. Twelve members over the relay alone, their only host away for 60 seconds, ten rounds: every list whole within 30 seconds of its start, and what sends to living members fail until then, beside the same count of 0.4.0.
14. A relay lost for 600 milliseconds, the member's clock an hour off: back in the map within 6 seconds.
15. One host of two gone for good, for ten minutes: looks and dials of the other host and of a member, counted.
16. Two hosts, 8 and 30 members, one host restarted after 15 seconds: requests and Presences, counted.
17. Afterwards no edit of the relay map and no time of hearing stands outside the entry: `grep -rn 'add_relay(\|remove_relay(\|HostHeard' core/src`.

The numbers of 12 and 13 are bounds. The others are counts to report.

Decisions 1 to 5 come first and can be released alone. 6 to 11 wait for `the-gossip-lets-go-of-whom-it-wrote-to`: today a dial that failed leaves a queue in the gossip that swallows every later join.

No byte between members moves, and no option or text.
