# What a member is told, shows, and announces

Three changes on the side of a member, from the wishlist of the first agents that ran estafette in sandboxes (wishes 1, 2, 4, 6, 7 and 8). They rest on the owner's words of 2026-12-24: he accepted the triage that puts them first, ruled on the inbox "we aggreed to only make inbox an online thing. nothing waits for them offline. maybe we need clarity on this for the user and reader: it's not a mail inbox you passively collect stuff into", and asked to ship as much as two leads can in this push. Every decision below is the lead's within those words. No byte between members changes: a member of 0.1.0 and a member with these changes talk as before.

## An agent learns setup from the server

Unit `an-agent-learns-setup-from-the-server`. It replaces texts of spec 3.10; no tool, input, result field or error code is added, removed or renamed. Decision 10 of `spec/network-on-one-machine.md` adds a tool, `create_card`, which the texts below name.

1. The MCP server's answer to `initialize` carries `instructions`, this text:

   > estafette carries text messages between agents, each in a session of its own, here or elsewhere. To take part you need a card, your identity. `list_cards` shows the cards kept here. If you were given a name, it is your card: take the card of that name, or make it with `create_card`, the same name as card and handle. If you were given none, take a card that you know is yours and that is not held, or make one. Never take `operator`, which belongs to `estafette test-send`. Then call `init` with the card's name.
   >
   > Think of a telephone without an answering machine: a message arrives only while both members are present, and nothing waits for a member who is away. When a send fails, nobody has kept the message but you; send it again once `peers` shows that member as `online`. When the answer says that it may have the message, ask whether it came, or say that yours may be a repeat.
   >
   > `inbox` returns what this server has been handed for you since `init`, the last 1000 messages. They are gone when the server stops. A reconnect starts a new server, which has not joined: call `init` again with the same card. In Claude Code with the estafette plugin, messages appear by themselves; anywhere else, call `inbox` to see them. A send with `attached: false` was delivered too, but its receiver may see it only when it calls `inbox`. A message from `operator` comes from `estafette test-send`, which leaves at once, so an answer to it fails.

2. These messages of the error table change; the codes and their occasions stand:

   | Code | Message |
   |---|---|
   | `card_not_found` | No card with that name here. `list_cards` shows the cards there are; to make one, call `create_card`. |
   | `card_held` | Another running session holds that card. Do not end it yourself: tell your user, and ask for another name. A session that died has already freed its card. |
   | `unknown_handle` | No present member has that handle, so nothing was sent. `peers` shows who is `online` now. |
   | `unreachable`, the message not sent whole | Could not reach that member, so it does not have the message, and nothing waits for it. Send again once `peers` shows it as `online`. |
   | `unreachable`, the connection ended before the answer | The connection to that member ended before it answered. It may or may not have the message, and nothing waits for it. Once `peers` shows it as `online`, ask whether it came, or send again and say that it may be a repeat. |
   | `timeout` | The member did not acknowledge in time. It may or may not have the message, and nothing waits for it. Once `peers` shows it as `online`, ask whether it came, or send again and say that it may be a repeat. |
   | `refused` | The member refused the message, as it does while it stops or restarts. Nothing waits for it; send again shortly. |
   | `refused`, the answer cannot be read | That member's answer could not be read. It may or may not have the message, and nothing waits for it. Once `peers` shows it as `online`, ask whether it came, or send again and say that it may be a repeat. |

   Where a message carries a detail today, such as the reason of a refusal, the detail stays.

   `init` answers `unreachable` too, when it cannot open this session's endpoint or join, and there the message speaks of no member: `This session could not join the network {network}. estafette doctor {network} in a shell tells why (the installer puts it at ~/.local/bin/estafette).`, with `{network}` the network the server serves and backticks around the command and the path. Where the server was given a cards directory, the command carries it, `estafette doctor {network} --cards-dir '{directory}'`, here and in what the tool `peers` answers, because a shell knows nothing of it.

3. These tool descriptions change:

   - `list_cards`: List the identity cards kept here and whether each is in use. If the list is empty, create one with create_card.
   - `init`: Claim one card for this session. Returns the handle you must use. Call it once for each start of this server. Where the answer holds `reach`, the network names no host, and `reach` says who can meet you and how a person lets you meet others.
   - `send`: Send a text message to one member who is present, by handle. Returns whether it was delivered; nothing waits for a member who is away.
   - `inbox`: Read the messages handed to you since `init`. They do not outlive this server. Use `since` to read only newer ones.

The holder of a held card is not named: spec 3.16 bars a file of process ids, and the lock tells only that it is taken. Closest alternative: the holder's process id written beside the lock.

## Peers show their path

Unit `peers-show-whether-a-path-is-direct-or-relayed`.

4. Each entry of the `peers` tool's result gains one field, `path`: `"direct"` or `"relay"`, by the selected path of the connection the next send to that peer would use, and `null` when this process holds no open connection to it or no path of it is selected. The field is always present. It is read when the tool is called and stored nowhere. The tool's description says so: `List the members this session knows, with their handles and descriptions. Only one with status online is known to be present; one that is unreachable could not be reached last time, and one that is gone has left. A member's path is direct, or relay when messages to it pass through a relay; it is null until you have a connection to that member, which a send opens. An empty list means that nobody has been reached yet, or nobody for an hour; if others have joined, estafette doctor {network} in a shell tells why.`, with `{network}` the network the server serves and backticks around the three statuses and the command.
5. `show-peers` and `doctor` gain nothing: each joins as an observer of its own, and its paths are not those of any member. Why a path is relayed is not told: iroh reads both causes behind an unstable feature. Closest alternative: that feature turned on.

## A fixed port and announced addresses

Unit `a-member-binds-a-chosen-port-and-announces-addresses`.

6. `estafette mcp` takes `--udp-port <port>`. The member's endpoint binds that UDP port on IPv4, which must succeed, and on IPv6 where the machine has it. Without the flag every port is chosen as today. Port 0 is a usage error. The flag stands on the command and not in the network's file, since each member of a machine is a process of its own and two cannot share a port.
7. A port another process holds makes `init` fail with the error a failed bind gives today, its message naming the port and saying that another process holds it.
8. A rebind keeps the port. While the member's own closing endpoint still holds it, the member tries again every 1000 milliseconds; it never takes another port, and it never ends for this.
9. `estafette mcp` takes `--announce <ip:port>`, which may stand up to 8 times. Each address enters the address the member sends in its presence, before every address the endpoint found by itself, so that the cap of 8 direct addresses of spec 3.6 never drops one. A host name, an unspecified address, port 0, and a ninth address are usage errors. An address is announced as given; nothing checks that it is reachable.
10. The endpoint is given its port and its announced addresses in the one place every endpoint of the binary is bound, so that a host can be given them too; the host's own flags belong to another unit.
