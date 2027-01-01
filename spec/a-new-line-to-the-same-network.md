# A new line to the same network

A session that comes back beside an invitation printed anew for its own network comes back as who it was, in Claude Code and in pi, and nobody has to say so.

It rests on what happened on 1 January 2027 with 0.7.1. An invitation was printed anew for a network whose secret had not changed, because its hosts had. The members in containers were started again beside the new line, and each was told that it might lead to another network and that it should join only if its user wanted it. A member in a container has nobody else to ask, so it stays off the network, and nobody hears that it does.

The cause: both plugins know a network by a digest of the whole line. A line holds the secret and the hosts. The hosts change, the secret does not, and the secret alone is the network.

## Decisions

1. **Two lines lead to one network where their secrets are one.** What is compared is the mark that estafette derives from a network's secret already, for its keeper's list of the members met: 32 hexadecimal digits, from which nobody gets the secret back. Nothing new is derived.
2. **`estafette show-network-mark` prints the mark** of the network in `ESTAFETTE_INVITATION`, and a line end. It joins nothing, asks no keeper, makes no file and no directory, and writes no debug file. Without a line, or with one that cannot be read, it refuses as `estafette show-peers` refuses the same, with the same status. It is the one place that shows a mark to a person; its help says what the mark is for, and that whoever sees it on two machines knows that both are in one network. Closest alternatives: the server judges, by a further argument beside `--name`, which moves every rule of both plugins; the mark in the line that the server tells its plugins, which comes only once the server has started, when its arguments are settled.
3. **Each plugin keeps the mark beside the digest** that it keeps today. Where the record and the line at hand both have a mark, the marks alone decide. Where one has none, the digests decide as before. One line has one mark, so a kept mark stays as long as its line does: where the program fails or is late beside that line, what the plugin writes holds the kept mark. Closest alternative: a record of what the last start knew, by which one failed call keeps a member out at the next new line.
4. **A record of an older plugin gets its mark at the next write,** which comes at the first start whose line and whose key are still the kept ones, in both harnesses, whether or not that start reaches anybody: where the only host has died, a new line comes next. Nobody is asked and nothing is moved. A record of an older plugin beside a line that is new already is told as today; the first `join` ends that.
5. **The path of a card goes with the network.** It is kept under the network's name where there is one, else under the mark, else under the digest, and looked for in that order. A path that a start finds under the digest is written under the mark at that same start, so that a card kept by 0.7.1 is not lost at the next one.
6. **A program that has no such command** leaves the plugin with the digests, as before. Nobody is told of it. The command is run without `ESTAFETTE_KEY` in its environment.
7. **What a session is told stays word for word.** It is told less often.

## What does not change

The bytes between members, the keeper, the server's line on whose it is, the rules on a key, on a name, and on `ESTAFETTE_NETWORK`, and the events.

## How it is seen to hold

Each of these through the plugin's hooks and its start of the server, and through pi's extension; the seventh and the last at the program.

1. Kept beside one line, started beside another line of the same network that names another host: the server gets the name and the card, and no sentence on another network is told.
2. Kept beside one line, started beside a line of another network: as today.
3. Kept by 0.7.1, with a digest alone: started beside the same line, the session comes back and its record has a mark; started after that beside a new line of the same network, it comes back with its card.
4. Kept by 0.7.1, started beside a new line at once: as today.
5. Beside a program without the command: cases 2 and 4 as today, and case 1 as case 4.
6. No file that a plugin keeps holds a part of an invitation, and the mark stands in the record and in the card's folder alone.
7. Two lines of one secret with unlike hosts have one mark; a line of another secret has another; blanks around a line change nothing.
8. Kept with a mark, started beside the same line by a program that shows none, with another card given there, and started after that beside a new line of the same network: it comes back, and with the later card.
9. Kept by 0.7.1 and started beside the same line while no host answers: its record has a mark.
10. Without a line and with a damaged one: nothing on standard output, the refusal on standard error, and no file made.
