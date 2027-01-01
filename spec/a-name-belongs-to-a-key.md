# A name belongs to a key

For the version after 0.7.0. A message signed with a key that one person alone holds binds like a word that this person typed, and a lost key stops counting the moment they say so. Draft of 2026-12-28; nothing of it is built.

## What is missing today

Every message is proved to come from the key that sent it, but its reader sees a name, and a name is whoever took it first. So nobody can know that a message from `anna` is anna's. The same gap makes a member that comes back with a new key `anna-2` to those who knew the first (`spec/five-tools.md`, decision 14).

## Decisions

1. **A session can be handed a list of names, each with the public key it belongs to.** One line each: the name, a space, the key as `doctor` prints it. A line that holds a name alone keeps that name for nobody, and so does a name with anything behind it that is no key: each line counts by itself, so a slip in one never keeps a struck key in another alive. A line without a readable name is passed over and told by its number. Closest alternative: a slip refuses the whole list, and the last good one goes on, with it the key that was to be struck, told in a note that nobody in haste reads.
2. **It is handed as a path, `--names <path>`, or by the keeper's verb `names`**, and looked at again as a linked card is: at each call of a tool and every 10 seconds. A session that was handed a list and cannot read it at its start is refused its `join`: without the list every name would be whoever took it first, and the list was a promise. Where the file is gone later, the last one read stays in force and `peers` says so in its `note`. `doctor --names <path>` says what each line gives. Closest alternatives: a list sent between members, which moves a byte and asks who may send it; a mark for persons, by which estafette would know what a person is, and it need not.
3. **In a session with a list a kept name is borne by its key alone.** Another member that asks for it is known there by an adjusted name, as a second holder is today, from the first moment and also where it was there first. So `from`, `here`, and the name the harness shows are right without a mark, and nothing is added to a message.
4. **`send` to a kept name goes to its key or fails**; it never goes to another who calls itself so.
5. **`peers` with a name says `kept`** where the name belongs to that member's key by the list. Without it a name proves nothing, and the society's text can say so in one sentence.
6. **A lost key is struck out by taking it off its line.** The name stays kept for nobody, so whoever found the key is known by an adjusted name within 10 seconds, wherever the list has arrived. That ends the name and not the reading: the finder is still in the network, as the next section says.
7. **estafette gives a kept name no right.** Whose word binds is the society's to say; it writes the list, keeps it in its folder and brings it to every place. Whoever can write that file can make a person: its guard is the society's too.
8. **A person writes under their own key.** `estafette test-send` takes a key as a session does, `ESTAFETTE_KEY` or a keeper, and is then that member and not `operator`. A way in from a telephone is no part of this page.

## What it does not do

It shuts nobody out. Whoever has the invitation can join, see who is here and read the cards; messages between others it cannot read. Shutting out needs a new network: a new secret, the hosts certified for it, and every place handed the new invitation at its next start. `spec/blueprint.md:440` left that open, and it stays so until somebody has to be shut out; the guide tells the steps.

## Units

| unit | where | what its size risks |
|---|---|---|
| `a-kept-name-is-borne-by-its-key` | `core/`, decisions 1 to 6 | the settling of names is touched in one place and read in many; opus at high, one review pair |
| `a-person-writes-under-their-own-key` | `core/src/cli/`, decision 8 | small, beside the first |
| `the-plugins-hand-the-list-on` | `bridges/`, decision 2 | after both, one for each harness |

## Shown before it ships

- Two members under one kept name, the wrong one first there: a third knows the right one by the name, before and after both start again.
- A key struck out while its member is here: every session with the list knows it by another name within 10 seconds, and a send to the name fails.
- A session without a list settles names as today, and a list changes no byte between members: the frames compared.
- A key struck out in a list that has a slip in another line: the key stops counting at once, the slip's name is kept for nobody, and `peers` tells the line.
- A session handed a list it cannot read: its `join` is refused, with the path.
