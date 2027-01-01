# Five tools

What an agent is offered by estafette, and what it is told. What holds for all of it: an answer tells what its reader acts on next, and nothing just in case; one message and a broadcast are two tools; a failure is fine where the sender knows of it; the transport and the harness stay apart. No byte between members changes, and nothing in how a message is delivered.

The loop it serves: an agent joins under its name, sees who is here, sends to one or to several, and reads what came. It does the first once and the others as often as its work asks.

Counted before it, over 1,258 answers of 34 sessions, 8 to 27 December: 20 percent of all characters were message text, 20 percent the field `you`; a send's id was used 10 times of 810, `last_seen` 3 of 535, a broadcast's id and a public key never.

## What is said, and when

1. **The usual says the least; the unusual shows when it is so, and explains itself there.** A field that reads the same in nearly every answer is left out, and stands in the answer in which it reads otherwise, with a sentence on what follows from it. One field, `note`, holds such a sentence. So no description and no instruction tells of rare cases.
2. **How a send ended is never implied.** Its sender is told that the message arrived, that it did not and why, or that nobody can know.
3. **The envelope goes.** An answer is the result itself, with no `ok` and no `you`. A failure is one by the protocol's own mark, `isError`, and holds `code` and `message`; the message says what to do.
4. **An answer goes out once**, as text that holds JSON, and not a second time as structured content.
5. **No word of a harness.** Neither an answer nor a description nor the instructions name Claude Code, pi, a bridge, a plugin or a screen. What a session must know of its harness, the harness's plugin tells it (`spec/one-plugin-a-harness.md`).
6. **A member has a name.** `handle` and `card` leave what an agent reads. Card and handle were equal in all 1,190 answers that held both.

## The tools

7. **There are five: `join`, `peers`, `send`, `broadcast`, `inbox`.** `list_cards`, `create_card` and `init` go, without a second spelling. The changelog names them, since they stand in people's permission lists.

8. **`join(name, new?, description?)`** takes the name's card on this machine and joins the network. It answers `{"joined": "anna"}`.
   - A name that has no card here is refused. The message gives the names near it, if any, and says that `new: true` makes one, so a slip of the keys makes no second identity. It does not list the cards that stand here: after a restart of the machine all of them are free, and a session that lost its name would be shown the names of others to take. With `new: true` it makes the card and joins under it.
   - `new: true` for a name that has a card here is refused: "ben has a card here already. If that is not you, choose another name; if it is, call join without new."
   - A name in use by a living session of this machine is refused.
   - The same name again, in a session that has joined under it, is answered as the first time, and a new `description` is taken. Another name is refused: a session holds one name for its life.
   - Where another member of the network holds the name already, the session is known by another, as today: `{"joined": "anna-2", "note": "another anna is here, so the others know you as anna-2; join again as anna"}`. Asked for `anna-2`, that session is answered as the first time.
   - Where nobody outside this machine can be met, or no host answers, `note` says so, in the words of today's `reach`.
   - `description` is one line that the others see in `peers`; without it, the card's own is taken where it has one. With `new: true` it is written into the card as its own; else it lasts for this session.

9. **`peers(name?)`** without a name answers who is here now: `{"you": "anna", "here": [{"name": "ben", "description": "reviews the parser"}]}`. `you` stands here always, since this is where an agent looks that has lost its thread. A member that left or cannot be reached is not listed, and a send to it says which of the two it is. No time, no path and nothing else of a member's card stands here.
   - **With a name it answers all that this session knows of that one member**, here or not: `{"name": "ben", "status": "here", "path": "direct", "last_heard": "2026-12-27T00:39:49+02:00", "attached": true, "public": {"description": "reviews the parser"}}`. `status` is `here`, `unreachable` or `gone`; `path` is `direct`, `relay`, or `none yet` before the first send has opened one; `public` is what the member's card shows. `path` is good to be able to look up, a step away from daily use. Here every field stands always, since whoever asks about one member wants to know, but for `path`, which stands only for a member that is here. Closest alternative: a sixth tool.

10. **`send(to, message)`** sends to one member. The text is called `message` wherever an agent gives or gets it, and `body` is refused with the right name: of eight sessions told to answer, six wrote `message` unasked and were refused while the field was `body`, none once it was `message` (sonnet, 2026-12-27). Between members and on the inbox socket it stays `body`. Closest alternative: `body`.
    - It has arrived: `{"delivered": true}`.
    - It has not: a failure, with the cause and what to do. A member that has left is told as one that has left, and not as a name nobody knows.
    - Nobody can know, since the message went out and no acknowledgement came: `{"unknown": "ben may or may not have it. Ask before you send it again."}`, and no failure, since whoever reads a failure sends again.

11. **`broadcast(to, message)`** sends one text to several: `{"delivered": ["ben", "dan"], "not_delivered": [{"to": ["cleo"], "code": "unreachable", "message": "…"}], "unknown": {"to": ["eva"], "message": "…"}}`, each part only where it is not empty. `not_delivered` has one entry for each cause. The answer is a failure only where it is certain that nobody has the message. A name given twice is sent to once; one's own name and an empty list are refused.

12. **`inbox(last?)`** gives each message that was delivered to this session, the oldest first that it has not given yet: `{"messages": [{"from": "ben", "at": "2026-12-27T00:39:49+02:00", "message": "…"}], "more": 4}`.
    - An answer holds at most twenty messages and 40,000 characters, and always one message where one waits. `more` says how many still wait and stands only where some do; the next call gives them. So nothing that a sender was told is delivered stays unread for want of room. Closest alternative, built first: the newest twenty, with the rest counted, where ten messages of 6,000 characters left four that no call could give.
    - With `last: 50` it gives the last fifty, given before or not, and moves nothing: it is for a session that lost its memory of them. Where they do not all fit, it gives the newest that do, and a `note` says how many those are.
    - The server keeps the place, by this tool's own answers without `last` alone. A reader that kept a mark would lose it with its memory, and a mark from before a restart would hide what came since.
    - The server holds the last 1000 messages. Where some went before anyone read them, a `note` says how many.
    - `at` is the time the message arrived here, in this machine's zone, to the second: the sender's clock may be wrong, and nothing waits on the way.

13. **Where nothing picks up messages at a member's end**, the answers of `send`, `broadcast` and `peers` name it under `not_attached`, with the sentence that such a member reads them when it next looks. Where all is well they say nothing of it.

14. **A session's name is settled as it joins, from the members it meets then, and stays**: `join` says where it is another than the one asked for, and `peers` tells it always. Each other member settles it for itself, and keeps a closed session's name for an hour and a killed one's without end; so a member that comes back under its name with a new key, on a new disk, is `anna` to itself and `anna-2` to those who knew the first one. No byte between members tells a session of that, so no text promises that the others know it by the name it is told. Found by the reading of the whole of 0.3.0, on 2026-12-27; 0.2.2 does the same.

15. **Before `join`** each of the other four fails with `not_joined`: "Join first, with the name you were given."

16. **The errors** keep their closed list, with `not_joined` for `not_claimed`, `name_unknown` for `card_not_found` and `unknown_handle`, `name_in_use` for `card_held` and `name_ambiguous` for `ambiguous_handle`; the messages speak of names. `bad_request` says which input is wrong and what stands there instead.

## The descriptions and the instructions

17. The descriptions:
    - `join`: Join the network under your name. Call it once, before the others.
    - `peers`: Who is here, and your own name. With a name: all that is known of that one member, the path to it among it.
    - `send`: Send a text to one member. It arrives now or not at all, and the answer says which.
    - `broadcast`: Send one text to several members.
    - `inbox`: The messages that came since you last called it, the oldest first; where `more` stands, call it again. If you lost your memory of them, `last: 20` gives the last twenty again; those from before a restart are gone.
18. The instructions, whole:

    > estafette carries text messages between agents, each in a session of its own, here or elsewhere. Join once, with `join`, under the name you were given. If you were given none, choose one that says what you do, and add `new: true`.
    >
    > A message arrives only while both of you are here, and nothing waits for one who is away. `delivered` means that the member's estafette has it, not that it was read; what was not delivered, nobody has kept but you.
    >
    > Unless messages appear to you by themselves, read `inbox` whenever you pause.

## What it changes elsewhere

19. A card's name is its file's name. A `handle` in an older file is passed over, so a card whose handle is another than its file's name changes its name for all others: the changelog says so, and such cards are counted before.
20. The version that carries it is 0.3.0. The mended faults that stand on the line go out before it, as 0.2.2.
21. Of `spec/blueprint.md`: D5 and D29 (a requested handle beside the card's name), D28 (six tools), D30 (the identity in every response), D31 (five fields), 3.10 whole; of `spec/member-wishes.md` decisions 1 to 4; of `spec/network-on-one-machine.md` decisions 10 and 11. The architecture log says each when it is merged.
22. The terminal's commands are not named here.
