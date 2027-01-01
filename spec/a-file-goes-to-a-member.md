# A file goes to a member, and a member's key can be looked up

Two wishes of 2026-12-29: to see a member's public key, and to send a file. The file goes out as 0.6.0; the key waits. A file is sent without standing in a conversation, by a command of its own, with the least words and choices; it arrives readable by the account of the receiving process alone, and what it holds is the business of its sender and its receiver.

## The key

1. **`peers` with a name answers `public_key`**, the 64 hexadecimal digits that `estafette list-cards` prints. The plain list stays without it: with fourteen members it would be some nine hundred characters that nobody acts on, and a key is looked up of one member at a time. Closest alternative: the key in every entry of the list.
2. It is a key for signatures. Whoever wants to encrypt to it needs a tool that turns it into one for that; estafette offers none and says nothing of it.

## The file

3. **`send_file(to, path)`** is a tool of its own, the sixth. It takes one member's name and the whole path of one file, and nothing else. Being a tool of its own, a person can forbid it in the harness and leave `send` allowed. Closest alternative: a path in `send`, which makes one tool do two things.
4. **It answers as `send` does**: `{"delivered": true}`, a refusal with its cause, or `unknown`. It never repeats the contents or tells anything of them.
5. **Any regular file that the process can read goes**, up to 1,048,576 bytes, the limit of a message. A directory, a pipe or a larger file is refused before any connection, by its path and, where it is too large, by its size. The sender's file stays as it is. Closest alternative: only a file whose name says for whom it is, `<name>.for.<member>`, so that a misled agent cannot send off a stranger's secret in one call; it is a rule to learn at each use, and an agent with a shell passes it by renaming.
6. **It arrives as a file that only the account of the receiver's process reads**, mode 0600 in a directory of mode 0700, at `<runtime directory>/files/<message id>/<name>`. The name is the sender's, its last part alone; one that is empty, `.`, `..`, longer than 255 bytes, or holds a slash, a control character, a character that breaks a line or turns its direction (U+2028, U+2029, the bidirectional controls, those that the Claude Code bridge already takes out of a text) or bytes that are no UTF-8 is refused at both ends, since the name stands in the line that the receiver reads. estafette sets no other right, so nothing that arrives can be run as it lies there.
7. **The receiver is told one line**: "anna sent you a file: <path>". It stands where a message's text stands, in `inbox` and in what Claude Code and pi show, so neither plugin changes. estafette opens nothing, says nothing of the contents, and does not ask for the file to be opened. Closest alternative: a field `file` beside `message`, which every reader of the socket would have to learn.
8. **estafette deletes no file that arrived.** Who received it moves or removes it; what is left goes when the system clears the runtime directory. Closest alternative: an end after an hour, which takes a file from somebody who was busy.
9. **It arrives now or not at all**, as a message does, and is written whole before it is acknowledged. A file that has its name has arrived, whatever becomes of the temporary one: the line stands and the sender reads `delivered`. Where it cannot be written, the sender reads that it was not delivered, and why.
10. **No trace holds the contents**, the raw one included.

## What crosses between two members

11. **A new kind of request beside Message, Probe and Introduce**, with the bytes of the file and its name. It cannot travel inside a Message: an estafette of today would show its contents as text, and that is the one thing it must not do.
12. **It breaks with older versions, as a change before 1.0.0 may.** So nothing is tried beside an older estafette, and the changelog says that both sides need this version.

## What an observer can tell apart

13. **Each transfer is told from every other in the events files.** Somebody will want to watch the traffic later, and for that the transfers have to be told apart from now on. So each request that carries something, a message or a file, leaves at both ends its kind, `message` or `file`, the id of that one transfer, the same at both ends, the peer, the number of bytes, whether it went directly or over a relay, when it began, how long it took and how it ended. A second try bears the first one's id and says that it is one, at the sender always and at the receiver where the first had reached it: only a new byte in the request could tell the receiver of one that was lost. How long and how it ended are told of each try, so the format's version rises to 3. Today the kind stands there, and the id stands in other events than the request's. Closest alternative: the kind alone, by which a viewer could not join the two ends of one transfer.
14. **Nobody on the way sees any of it.** Between two members all is encrypted, so a relay cannot tell a message from a file, nor either from a probe, but by its size. The kinds and the transfers are told apart, and contents never. So whatever shows the traffic one day reads the members' own events files, or is told by the members; which of the two is not settled here.
15. **The events file stays safe to post:** of a file it holds neither the name nor the contents, nor a digest of them; no trace holds the name.

## Left

- A misled agent can send any file its account reads, one call each, and a person sees path and receiver and not the contents. Before, it had to put the text into its own conversation.
- A message whose text is "anna sent you a file: <path>" is not told from a file that came. Its sender could ask for that path in plain words as well; the field `file` of point 7 would tell the two apart.
- A member can fill another's runtime directory, which on Linux is memory. Members of a network are trusted with more than that.
- A session that has two estafettes under one key gets the file at one of them, as with messages.

## Tests

One for each of 1, 3 to 11, 13 and 15, through the tools of two members of the same version; a contents of random bytes is searched for in both members' answers, traces and shown lines.
