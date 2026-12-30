# As whom a session speaks, at each moment and beside each server

The cells that `as_whom_at_each_moment.rs` walks through the plugin's script, those of one standing in turn by each of the crossings that make it. Each cell lies in one row; a test names those that lie in none or in several, and each row that holds none. `any` stands for every value of its column.

The session was `anna`, in the network `team` where one was kept; `another` network is `work`, or the one that the person names. X and Y are two invitations. A key is kept or at hand only where a row says so.

## What the server of a session is given

What is kept and what the person's environment says make the session's standing. A `join` beside a server that says no network is kept with the one under `network unsaid`. The last two columns hold what the session's own server and another session's can say of their network, `unsaid` where this machine knows it by no name.

| kept | the person says | standing | given | network unsaid | its own is in | another's is in |
|---|---|---|---|---|---|---|
| nothing | nothing | nobody | nobody | none | another | another |
| nothing | team | nobody | nobody | team | another | another |
| nothing | work | nobody | nobody | work | another | another |
| nothing | X, Y | nobody | nobody | none | another, unsaid | another, unsaid |
| a name alone | nothing | at home by name | anna | none | another | another |
| a name alone | team | at home by name | anna | team | another | another |
| a name alone | work | at home by name | anna | work | another | another |
| a name alone | X, Y | at home by name | anna | none | another, unsaid | another, unsaid |
| by X | X | at home by name | anna | none | another, unsaid | another, unsaid |
| team, team by X | nothing | at home | anna in team | team | kept | kept, another |
| team, team by X | team | at home by the person | anna | team | kept | kept |
| team by X | X | at home by the person | anna | team | kept, unsaid | kept, unsaid |
| team, team by X | work | led from team | nobody | work | another | another |
| team | X, Y | led from team | nobody | none | kept, another, unsaid | kept, another, unsaid |
| team by X | Y | led from team | nobody | none | kept, another, unsaid | kept, another, unsaid |
| by X | nothing | led from X | nobody | none | another | another |
| by X | team | led from X | nobody | team | another | another |
| by X | work | led from X | nobody | work | another | another |
| by X | Y | led from X | nobody | none | another, unsaid | another, unsaid |
| team by another key | nothing | of another key | nobody | none | kept, another | kept, another |
| team by another key | team | of another key | nobody | team | kept | kept |
| team by another key | work | of another key | nobody | work | another | another |
| team by another key | X, Y | of another key | nobody | none | kept, another, unsaid | kept, another, unsaid |
| team before a key came | nothing | of a new key | nobody | none | kept, another | kept, another |
| team before a key came | team | of a new key | nobody | team | kept | kept |
| team before a key came | work | of a new key and led | nobody | work | another | another |
| team before a key came | X, Y | of a new key and led | nobody | none | kept, another, unsaid | kept, another, unsaid |

## What the tables below say

The server is the session's own, or another session's: one with no name noted, anna's or ben's, which still was so as the session was entered beside it. It `asks` for the name it was given. A mute server says no network.

- `start`: resumed, with no session noted as left. `switch`: entered by `/resume` in a running Claude Code. `clear` and `fork`: the session it goes on as, or `unnoted` where no hook noted it as left. `leave`: left by `/resume`. `join`: an answered one.
- Told, by the names of `bridges/claude/README.md`: `reconnect`, `join`, `goes on`, `answering`, `answering inbox`, `reading again`. `refusal` is the server's own sentence. `elsewhere` tells that the person leads to another network, `unnamed` where the server was not asked for its name, and `that one` tells so a session that is its member already. `another key` and `new key` tell that the key at hand is not the one kept, the second `reconnect before` it beside another member's server.
- Written of the session, or of the one it goes on as: `joined`, the member that the server or the answer says, with the key and the invitation at hand. Else its record `stays`, and a fork has none.

## What cannot be

| standing | server | says | in | moment | told | written |
|---|---|---|---|---|---|---|
| nobody, led from team, led from X, of another key, of a new key, of a new key and led | own | asks | any | any | cannot be | it was given no name to ask for |
| any | unnamed | asks | any | any | cannot be | it was given no name to ask for |
| at home by name, at home, at home by the person | own | asks | any | join | cannot be | the `join` was answered |
| any | anna's, ben's | asks | any | join | cannot be | the `join` was answered |
| any | any | waits, refused | any | join | cannot be | the `join` was answered |
| nobody, led from team, led from X, of another key, of a new key, of a new key and led | own | anna, ben | any | start | cannot be | nobody calls `join` before the hooks of a start have run |
| at home by name, at home, at home by the person | own | ben | any | start | cannot be | nobody calls `join` before the hooks of a start have run |
| at home by name, at home, at home by the person | own | waits | any | start | cannot be | it asks for its name at its start, or was refused it |
| nobody, led from team, led from X, of another key, of a new key, of a new key and led | own | refused | any | start | cannot be | it was given no name that could be refused |

## Beside its own server

| standing | server | says | in | moment | told | written |
|---|---|---|---|---|---|---|
| at home by name, at home, at home by the person | own | mute, asks | any | start, switch | nothing | stays |
| at home by name, at home, at home by the person | own | mute, asks | any | clear | answering inbox | stays |
| at home by name, at home, at home by the person | own | mute, asks | any | compaction | reading again + answering inbox | stays |
| at home by name, at home, at home by the person | own | refused | any | start | nothing | stays |
| at home by name, at home, at home by the person | own | refused | any | switch, clear, compaction | refusal | stays |
| at home by name, at home, at home by the person | own | waits | any | switch, clear, compaction | join | stays |
| at home by name | own | anna | any | start | nothing | joined |
| at home, at home by the person | own | anna | any | start | nothing | stays |
| nobody | own | mute, waits | any | start | nothing | stays |
| nobody | own | mute, waits, refused | any | switch, clear, compaction | nothing | stays |
| led from team, led from X | own | mute | any | start, switch, clear, compaction | elsewhere | stays |
| led from team, led from X | own | waits | another, unsaid | start, switch, clear, compaction | elsewhere | stays |
| led from team, led from X | own | refused | another, unsaid | switch, clear, compaction | elsewhere | stays |
| led from team | own | waits | kept | start, switch, clear, compaction | join | stays |
| led from team | own | refused | kept | switch, clear, compaction | join | stays |
| of another key | own | mute, waits | any | start, switch, clear, compaction | another key | stays |
| of another key | own | refused | any | switch, clear, compaction | another key | stays |
| of a new key | own | mute, waits | any | start, switch, clear, compaction | new key | stays |
| of a new key | own | refused | any | switch, clear, compaction | new key | stays |
| of a new key and led | own | mute, waits | any | start | new key + elsewhere unnamed | stays |
| of a new key and led | own | mute | any | switch, clear, compaction | new key + elsewhere | stays |
| of a new key and led | own | waits, refused | another, unsaid | switch, clear, compaction | new key + elsewhere | stays |
| of a new key and led | own | waits, refused | kept | switch, clear, compaction | new key | stays |
| any | own | anna, ben | any | switch, leave | nothing | joined |
| any | own | anna, ben | any | clear | answering | joined |
| any | own | anna, ben | any | compaction | reading again + answering inbox + answering | joined |
| any | own | mute, waits, refused | any | leave | nothing | stays |
| at home by name, at home, at home by the person | own | asks | any | leave | nothing | stays |
| any | own | mute, anna, ben | any | join | answering | joined |

## Beside another session's server

| standing | server | says | in | moment | told | written |
|---|---|---|---|---|---|---|
| nobody | unnamed, anna's, ben's | mute, waits, refused | any | start, switch, clear, compaction | nothing | stays |
| nobody | unnamed | anna, ben | any | start | nothing | stays |
| nobody | anna's, ben's | asks, anna, ben | any | start | nothing | stays |
| nobody | unnamed | anna, ben | any | switch | reconnect | stays |
| nobody | anna's, ben's | asks, anna, ben | any | switch | reconnect | stays |
| nobody | anna's, ben's | asks | any | clear, compaction | reconnect | stays |
| nobody | anna's | anna | any | clear, compaction | reconnect | stays |
| nobody | ben's | ben | any | clear, compaction | reconnect | stays |
| nobody | unnamed | anna, ben | any | clear | answering | joined |
| nobody | unnamed | anna, ben | any | compaction | reading again + answering inbox + answering | joined |
| nobody | unnamed | anna, ben | any | leave | nothing | joined |
| nobody | anna's | ben | any | clear | answering | joined |
| nobody | anna's | ben | any | compaction | reading again + answering inbox + answering | joined |
| nobody | anna's | ben | any | leave | nothing | joined |
| nobody | ben's | anna | any | clear | answering | joined |
| nobody | ben's | anna | any | compaction | reading again + answering inbox + answering | joined |
| nobody | ben's | anna | any | leave | nothing | joined |
| nobody | unnamed, anna's, ben's | mute, waits, refused | any | leave | nothing | stays |
| nobody | anna's, ben's | asks | any | leave | nothing | stays |
| nobody | anna's | anna | any | leave | nothing | stays |
| nobody | ben's | ben | any | leave | nothing | stays |
| at home by name, at home, at home by the person, led from team, led from X, of another key, of a new key, of a new key and led | unnamed | mute, waits, refused, anna, ben | any | leave | nothing | stays |
| at home by name, at home, at home by the person, led from team, led from X, of another key, of a new key, of a new key and led | anna's, ben's | any | any | leave | nothing | stays |
| at home by name, at home by the person | unnamed | mute | any | start, switch | join | stays |
| at home | unnamed | mute | any | start, switch | reconnect | stays |
| at home by name, at home, at home by the person | anna's, ben's | mute | any | start, switch | nothing | stays |
| at home by name, at home, at home by the person | unnamed, anna's, ben's | mute | any | clear | answering inbox | stays |
| at home by name, at home, at home by the person | unnamed, anna's, ben's | mute | any | compaction | reading again + answering inbox | stays |
| at home by name, at home by the person | unnamed, ben's | waits, refused | any | start, switch, clear, compaction | join | stays |
| at home | unnamed, ben's | waits, refused | kept | start, switch, clear, compaction | join | stays |
| at home | unnamed, ben's | waits, refused | another | start, switch, clear, compaction | reconnect | stays |
| at home by name, at home, at home by the person | anna's | asks, waits, refused | any | start | nothing | stays |
| at home by name, at home by the person | anna's | waits | any | switch, clear, compaction | join | stays |
| at home by name, at home by the person | anna's | refused | any | switch, clear, compaction | refusal | stays |
| at home | anna's | waits | kept | switch, clear, compaction | join | stays |
| at home | anna's | refused | kept | switch, clear, compaction | refusal | stays |
| at home | anna's | waits, refused | another | switch, clear, compaction | reconnect | stays |
| at home by name | anna's | anna | any | start | nothing | joined |
| at home, at home by the person | anna's | anna | any | start | nothing | stays |
| at home by name, at home, at home by the person | unnamed, ben's | anna | any | start | nothing | stays |
| at home by name, at home, at home by the person | unnamed, anna's, ben's | ben | any | start | nothing | stays |
| at home by name, at home, at home by the person | ben's | asks | any | start | nothing | stays |
| at home by name, at home, at home by the person | unnamed, anna's, ben's | ben | any | switch, clear, compaction | reconnect | stays |
| at home by name, at home, at home by the person | ben's | asks | any | switch, clear, compaction | reconnect | stays |
| at home | anna's | asks | another | switch, clear, compaction | reconnect | stays |
| at home | unnamed, anna's, ben's | anna | another | switch, clear, compaction | reconnect | stays |
| at home by name, at home by the person | anna's | asks | any | switch | nothing | stays |
| at home by name, at home by the person | anna's | asks | any | clear | answering inbox | stays |
| at home by name, at home by the person | anna's | asks | any | compaction | reading again + answering inbox | stays |
| at home by name, at home by the person | unnamed, anna's, ben's | anna | any | switch | nothing | stays |
| at home by name, at home by the person | unnamed, anna's, ben's | anna | any | clear | answering | stays |
| at home by name, at home by the person | unnamed, anna's, ben's | anna | any | compaction | reading again + answering inbox + answering | stays |
| at home, led from team | anna's | asks | kept | switch | nothing | stays |
| at home, led from team | anna's | asks | kept | clear | answering inbox | stays |
| at home, led from team | anna's | asks | kept | compaction | reading again + answering inbox | stays |
| at home, led from team | unnamed, anna's, ben's | anna | kept | switch | nothing | stays |
| at home, led from team | unnamed, anna's, ben's | anna | kept | clear | answering | stays |
| at home, led from team | unnamed, anna's, ben's | anna | kept | compaction | reading again + answering inbox + answering | stays |
| led from team | anna's | any | any | start | elsewhere unnamed | stays |
| led from team, led from X | unnamed, ben's | mute | any | start, switch, clear, compaction | elsewhere | stays |
| led from team | anna's | mute | any | switch, clear, compaction | elsewhere | stays |
| led from X | anna's | mute | any | start, switch, clear, compaction | elsewhere | stays |
| led from team, led from X | unnamed, ben's | waits, refused | another, unsaid | start, switch, clear, compaction | elsewhere | stays |
| led from team | unnamed, ben's | waits, refused | kept | start, switch, clear, compaction | join | stays |
| led from team | anna's | asks, waits, refused | another, unsaid | switch, clear, compaction | elsewhere | stays |
| led from X | anna's | asks, waits, refused | another, unsaid | start, switch, clear, compaction | elsewhere | stays |
| led from team | anna's | waits | kept | switch, clear, compaction | join | stays |
| led from team | anna's | refused | kept | switch, clear, compaction | refusal | stays |
| led from team | unnamed, ben's | anna | kept | start | nothing | stays |
| led from team, led from X | unnamed, ben's | anna | another, unsaid | start, switch, clear, compaction | that one | stays |
| led from team | anna's | anna | another, unsaid | switch, clear, compaction | that one | stays |
| led from X | anna's | anna | another, unsaid | start, switch, clear, compaction | that one | stays |
| led from team, led from X | unnamed, ben's | ben | another, unsaid | start, switch, clear, compaction | reconnect + elsewhere | stays |
| led from team | anna's | ben | another, unsaid | switch, clear, compaction | reconnect + elsewhere | stays |
| led from X | anna's | ben | another, unsaid | start, switch, clear, compaction | reconnect + elsewhere | stays |
| led from team, led from X | ben's | asks | another, unsaid | start, switch, clear, compaction | reconnect + elsewhere | stays |
| led from team | unnamed, ben's | ben | kept | start, switch, clear, compaction | reconnect | stays |
| led from team | anna's | ben | kept | switch, clear, compaction | reconnect | stays |
| led from team | ben's | asks | kept | start, switch, clear, compaction | reconnect | stays |
| of a new key | unnamed, anna's, ben's | mute, waits, refused | any | start, switch, clear, compaction | new key | stays |
| of a new key and led | unnamed, anna's, ben's | mute, waits, refused | any | start | new key + elsewhere unnamed | stays |
| of a new key and led | unnamed, anna's, ben's | mute | any | switch, clear, compaction | new key + elsewhere | stays |
| of a new key and led | unnamed, anna's, ben's | waits, refused | another, unsaid | switch, clear, compaction | new key + elsewhere | stays |
| of a new key and led | unnamed, anna's, ben's | waits, refused | kept | switch, clear, compaction | new key | stays |
| of another key | unnamed | mute, waits, refused, anna, ben | any | start, switch, clear, compaction | another key | stays |
| of a new key | unnamed | anna, ben | any | start | new key | stays |
| of a new key and led | unnamed | anna, ben | any | start | new key + elsewhere unnamed | stays |
| of a new key | unnamed | anna, ben | any | switch, clear, compaction | reconnect before new key | stays |
| of a new key and led | unnamed | anna, ben | another, unsaid | switch, clear, compaction | reconnect before new key + elsewhere | stays |
| of a new key and led | unnamed | anna, ben | kept | switch, clear, compaction | reconnect before new key | stays |
| of another key | anna's, ben's | mute, waits, refused, asks, anna, ben | any | start, switch, clear, compaction | another key | stays |
| of a new key | anna's, ben's | asks, anna, ben | any | start | new key | stays |
| of a new key and led | anna's, ben's | asks, anna, ben | any | start | new key + elsewhere unnamed | stays |
| of a new key | anna's, ben's | asks, anna, ben | any | switch, clear, compaction | reconnect before new key | stays |
| of a new key and led | anna's, ben's | asks, anna, ben | another, unsaid | switch, clear, compaction | reconnect before new key + elsewhere | stays |
| of a new key and led | anna's, ben's | asks, anna, ben | kept | switch, clear, compaction | reconnect before new key | stays |

## An answered `join` on another session's server

| standing | server | says | in | moment | told | written |
|---|---|---|---|---|---|---|
| any | unnamed | mute, anna, ben | any | join | answering | joined |
| any | anna's | ben | any | join | answering | joined |
| any | ben's | anna | any | join | answering | joined |
| nobody | anna's | mute, anna | any | join | reconnect | stays |
| at home by name, at home by the person, led from team, led from X | anna's | mute, anna | any | join | answering | joined |
| at home | anna's | mute | any | join | answering | joined |
| at home | anna's | anna | kept | join | answering | joined |
| at home | anna's | anna | another | join | reconnect | stays |
| nobody, at home by name, at home, at home by the person | ben's | mute, ben | any | join | reconnect | stays |
| led from team, led from X | ben's | mute | any | join | reconnect + elsewhere | stays |
| led from team, led from X | ben's | ben | another, unsaid | join | reconnect + elsewhere | stays |
| led from team | ben's | ben | kept | join | reconnect | stays |
| of another key | anna's | mute, anna | any | join | another key | stays |
| of a new key | anna's | mute, anna | any | join | reconnect before new key | stays |
| of a new key and led | anna's | mute | any | join | reconnect before new key + elsewhere | stays |
| of a new key and led | anna's | anna | another, unsaid | join | reconnect before new key + elsewhere | stays |
| of a new key and led | anna's | anna | kept | join | reconnect before new key | stays |
| of another key | ben's | mute, ben | any | join | another key | stays |
| of a new key | ben's | mute, ben | any | join | reconnect before new key | stays |
| of a new key and led | ben's | mute | any | join | reconnect before new key + elsewhere | stays |
| of a new key and led | ben's | ben | another, unsaid | join | reconnect before new key + elsewhere | stays |
| of a new key and led | ben's | ben | kept | join | reconnect before new key | stays |

## The session that a fork or a `/clear` goes on as

| standing | server | says | in | moment | told | written |
|---|---|---|---|---|---|---|
| any | any | anna, ben | any | fork | reconnect | stays |
| at home by name, at home, at home by the person | own | asks | any | fork | reconnect | stays |
| any | anna's, ben's | asks | any | fork | reconnect | stays |
| at home by name, at home, at home by the person | own | mute | any | fork, fork unnoted | reconnect | stays |
| any | anna's, ben's | mute | any | fork, fork unnoted | reconnect | stays |
| led from team, led from X | own | mute | any | fork, fork unnoted | goes on | stays |
| at home by name, at home, at home by the person, led from team, led from X | unnamed | mute | any | fork, fork unnoted | goes on | stays |
| nobody, of another key, of a new key, of a new key and led | own, unnamed | mute | any | fork, fork unnoted | nothing | stays |
| at home by name, at home, at home by the person, led from team, led from X | any | waits, refused | any | fork, fork unnoted | goes on | stays |
| nobody, of another key, of a new key, of a new key and led | any | waits, refused | any | fork | nothing | stays |
| nobody, of another key, of a new key, of a new key and led | own, unnamed | waits, refused | any | fork unnoted | nothing | stays |
| nobody, of another key, of a new key, of a new key and led | anna's, ben's | waits, refused | any | fork unnoted | goes on | stays |
| at home by name, at home, at home by the person | own | asks | any | fork unnoted, clear unnoted | nothing | stays |
| any | anna's, ben's | asks | any | fork unnoted, clear unnoted | nothing | stays |
| any | any | anna, ben | any | fork unnoted, clear unnoted | nothing | stays |
| any | any | mute, waits, refused | any | clear unnoted | nothing | stays |
