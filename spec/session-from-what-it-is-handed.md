# A session joins from what it is handed

What a session in a fresh container needs to take part: one string and a way out to the web. It rests on the owner's words of 2026-12-25: "lots of the time - up to most of the time, actually - sessions run in isolated containers. which count as separate machines. but the network should not be tied up into machine-dependency at all. right now setup knows about machines. how can we change that?" He opened a discussion with them; every decision below is the lead's within them, can be undone, and changes no byte between members. Who a session is stays with cards by his ruling of the same day, below; what would change what members send each other waits for his word and stands at the end.

Measured on 2026-12-25 with the programs of 0.1.0 (`docs/orchestration_log/recon/2026-12-24/reports/researcher-a-session-in-a-container-joins-from-what-it-is-handed.md`): nothing that travels between members names a machine. Seven commands and one tool call stand between a new container and its first delivered message, 14.0 and 26.5 seconds, most of it the download. Where the only way out is a web proxy, `init` answers `claimed` and the member then sees nobody. In an image without `ps`, a session killed once keeps the next one from starting.

It departs from D8, D13 and 3.10 of `spec/blueprint.md`.

## The invitation is enough

Unit `a-session-joins-by-the-invitation-it-is-handed`, on the unit `a-session-starts-without-a-name-or-a-shell` of `spec/network-on-one-machine.md`.

1. `estafette mcp` takes the network from the environment variable `ESTAFETTE_INVITATION`, the invitation that `estafette network show-invitation` prints. It serves that network and creates no other; the five cases of decision 8 of `spec/network-on-one-machine.md` hold where the variable is unset or empty. No command is needed before it.
2. It writes the network's file where none stands, as `estafette network join` does, so that every other command of the program works in the same place. Where the file stands with the same secret and owner, it takes the hosts the invitation adds. Where it stands with others, the start is refused with nothing written, and the message names both ways out, as `network join` does.
3. A disk that cannot be written does not keep a session out: the network is served from memory, and one line on standard error says so.
4. An invitation that names no host is refused at the start with a message that says why: sessions that share no machine meet through a host alone.
5. A name given on the command line beside the variable must be the invitation's; another is a usage error.
6. The invitation holds the network's secret. It stands in no trace, no output, no error and no debug text, whole or in part, the command line's own errors included. The guide says who can read it: whoever sees the container's settings, and the agent itself.
7. `estafette doctor` and `show-peers` read the same variable by the same rules, so that a container can be judged from inside before a session starts in it. Without the variable and without a name they take the network that stands here, by the cases of decision 8 of `spec/network-on-one-machine.md`, and make none: where none stands they end and say how one is made. Blanks and a newline at the ends of the variable count for nothing, since a platform's secret often ends in one.

## Out through a web proxy

Unit `a-session-gets-out-through-a-web-proxy`.

8. Every endpoint of the program reaches its relays through the proxy the environment names, as `curl` does: `HTTPS_PROXY`, then `https_proxy`, `ALL_PROXY`, `all_proxy`. A relay whose host `NO_PROXY` or `no_proxy` names is reached without it; where a member's relays differ in that, the proxy is used. A value without a scheme means `http://`, as for `curl`. A value of another scheme, such as `socks5://`, is meant for other programs: it is passed over and the next variable is judged, and standard error says once which variable was passed over; no command ends for it, since a session that started before must start still. An `http://` address that cannot be read is a usage error. Each of these texts names the variable and never its content, since it may hold a password. Closest alternative: the proxy only after a direct try has failed, which costs seconds at every start and hides which way was taken.
9. The relay client trusts the certificate authorities of the system's store beside those compiled in, and the file that `SSL_CERT_FILE` names, since a sandbox's proxy may open TLS with an authority of its own. What members say to each other stays sealed end to end, and the gate still proves the network's secret, so such a proxy sees who talks and when, and no word of it. The guide says so.
10. The check `relays` of the doctor goes the way a member goes: through the proxy where one is named, and as far as the relay's own answer over TLS, so that it no longer passes where a member is refused. It says which way it took, without a password.
11. A direct path stays open as before wherever UDP passes; behind a proxy alone every message goes through a host.

Unit `the-relay-library-asks-the-way-the-program-chose`.

16. Every connection to a relay goes the way decision 8 chose, those that the relay library opens by itself among them. iroh 1.3.0 asks a relay for its latency through a client that reads the proxy variables by its own rules wherever the program names no proxy; beside a variable that is passed over, or a relay that only the second exempt list names, a member then finds no home relay and tells the others no relay address. Where the program chose no proxy and such a variable stands, it therefore starts itself again in place, once, before it writes or opens anything: the same process id, the same pipes, the same arguments, the proxy variables taken away. The line on standard error of decision 8 is still said once, and the doctor still names what was passed over. Closest alternative: a patched copy of iroh, one more library to keep.

## A killed session leaves no trap

Unit `a-session-starts-where-another-was-killed`.

12. A socket left in the runtime directory is alive if it accepts a connection, and a live one is never removed, whoever owns it and whatever the process table of this container says. It is dead, and is removed, if the connection is refused and no process of its id runs; where nobody can tell whether one runs, for whatever cause, a program such as `ps` missing, not runnable or answering badly, the refusal alone decides. No start ends for it.
13. A session whose own socket name is held by a live socket, which happens where two containers share one runtime directory, is refused with a message that names the directory and `XDG_RUNTIME_DIR` as the way out. Today it takes the other's place without a word. Closest alternative: another name beside it, which the bridge would not find.

Unit `the-bridge-finds-its-session-without-ps`.

15. On Linux the bridge reads the process table from `/proc` and starts no program for it; on macOS it goes on asking `ps`. Where the table cannot be read, the bridge says so on standard error, once a cause, and its doctor fails the check with that cause. Today, by reading, a session in an image without `ps` joins and no message ever appears in it. Closest alternative: `procps` in every image, a line in the guide.

## Who a session is

Owner ruling, 2026-12-25: "let's go the card direction for now. i'm not comfortable enough to move the identity management out yet." Cards, their list and the tool `create_card` stay in estafette.

14. A session in a container whose disk is new makes its card by `create_card` and is a new member. It is the same member again where its cards directory is handed to it, mounted from outside and named by `ESTAFETTE_CARDS_DIR` if it stands elsewhere; the guide says so. Two containers that mount one directory are kept from holding one card at once, as two sessions of a laptop are (run 7 of the research). Closest alternative: a card handed as a string beside the invitation, a second secret for the container's settings.

## Waits for the owner

- One identity live twice, which needs a copied key. Measured: both sessions are told that they hold it, the others see one member, and 48 messages, each answered `delivered: true`, split 22 to 26 between the two. A rule of the network, the newer session wins and the older is told and stops, may change what members send each other.
- A member that is killed and not closed. Measured: two of three that were killed within seconds of their start stayed listed as `online` for more than 7 minutes, since only the host was their neighbor and it says nothing, and their name stays taken at every member that saw them. A word from the host would mend the list and not the name: a departed entry keeps its name for 3600 seconds (3.8), and the same name after a restart comes from the same card. A send to a dead member fails at once as `unreachable` and mends the list too. The lead advises against it for 0.2.0, since it changes what a host sends and saves one failed send.
