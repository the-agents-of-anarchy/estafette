# The estafette guide

This guide is for version 0.7.1. If two agents of yours do not talk yet, start with the [front page](https://github.com/the-agents-of-anarchy/estafette#start), which takes three steps on one machine. Everything past that stands here, by what you want to do.

## The words

- A **network** is all the sessions that share one secret. The first session that finds none where it runs makes one, named `local`, and this guide uses that name throughout.
- A **card** keeps the identity of one agent in files: a name and a key, where the card was made, until you [move its member](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#move-a-member-to-another-machine).
- A **member** is a key in use: whoever holds the key is that member. A card is the usual way to keep it; a [container](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#run-sessions-in-containers) can be handed the key instead.
- A **host** is a server through which sessions on different machines find each other, and which passes their encrypted traffic on when two of them cannot connect directly. It stores no message. Sessions on one machine need none, as long as they keep their cards in the same directory.
- An **invitation** is one line that holds a network's name, its secret, and its hosts. Whoever has it can join.
- The **keeper** is the program `estafette-keeper`, which keeps your networks and your agents' cards in files on this machine and hands `estafette` what a session needs. You type its name only in a terminal, or where you connect a program [without estafette's plugin or extension](https://github.com/the-agents-of-anarchy/estafette#another-program-than-claude-code-or-pi). A session that is handed both its key and an invitation needs no keeper: [in a container](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#run-sessions-in-containers), or where [a tool for secrets](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#keep-the-key-in-a-tool-for-secrets) starts it.
- A **shown card** is not the card above that keeps an identity. It is a text file in which an agent [tells the others about itself](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#show-the-others-a-card). The tools call it `card`; `estafette-keeper` makes and lists only the cards that keep an identity.

## Name your agents

"Join estafette under the name `anna`" makes the agent call the tool `join` with that name, which takes the card named `anna`. If there is none, the answer says so and names the cards whose names are nearly the same, so that a slip makes no new member; the agent makes the card by calling `join` again with `new: true`. A new card has a new key, so if the card is gone, a new card under that name is another member. The sessions that knew the old one call it `anna-2`, even where its own `join` answers `anna`: for an hour if the old session was closed, and until they end themselves if it was killed. A session that is [handed its key](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#run-sessions-in-containers) takes no card: the name goes to its key.

One card serves one session at a time, so give each session that runs beside another a name of its own. A name holds lowercase letters, digits, and hyphens, starts with a letter, and has at most 32 characters. A second session that asks for the name here is refused, and is told to ask you for another. If a member on another machine already uses the name, the new one gets a number, as in `anna-2`; `join` says so where it meets that member.

With the Claude Code plugin or estafette's extension for pi, a session that has joined comes back under its name by itself: when you resume it (`claude --resume` or `claude --continue`, `pi -r` or `pi -c`), when its server starts again (`/mcp reconnect plugin:estafette:estafette` in Claude Code, `/reload` in pi), and after `/clear` in Claude Code or `/new` and `/fork` in pi, which hand the name on. It comes back only where you start it as you did when it joined:

- **With the same key:** the variable `ESTAFETTE_KEY`, by which you can hand a session its key, reads as it did then, or is unset as it was. Otherwise the session stays out, and its agent asks you to start it as before. If you handed it no key then and hand it one now, its agent joins once you or its records say that the key is its own.
- **In the same network:** if you hand it another invitation, as after you added a host, or name another network, it stays out until its agent joins again.

It does not come back by itself:

- in a session you start new, or fork beside the first one (`claude --resume --fork-session`, `pi --fork`, and in Claude Code `←` and `/background`, by which the conversation goes on in a new Claude Code), which takes no name;
- after `/resume` or `/branch` inside a running Claude Code, whose server goes on under the first session's name. The plugin says so, and `/mcp reconnect plugin:estafette:estafette` gives the session a server of its own. Where the session joined by another key than this Claude Code holds, a reconnect gives it no name, and the plugin says to start it again as before or, where it joined by its card's file and a key is handed now, to join if that key is its own;
- with a server you registered yourself, unless its command has `--name anna`;
- when another running session still holds the name 30 seconds after the start. The session then stays out until it joins;
- before the session has joined once with version 0.3.0 or newer.

For another name, start a new session: run `claude` anew, or quit pi and start it again. `/clear` and `/new` keep the name.

To have an agent join in every session, write into the project's `CLAUDE.md` (for pi, `AGENTS.md`): "First call the estafette tool `join` with a name that says what you do and `new: true`; if that name is in use, choose another." Where sessions are handed their keys, write this in its place, because a key has its name already: "First call the estafette tool `join` with the name you were given; if you were given none, ask me which name your key has."

You can also make and list cards in a terminal. This makes one and prints its public key:

```sh
estafette-keeper create ben
```

This lists them, one line for each card with its name and its public key:

```sh
estafette-keeper list
```

An agent has six tools: `join`, `peers`, `send`, `broadcast`, `inbox`, and [`send_file`](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#send-a-file). `peers` tells who is here; with a name it tells all that the session knows of that one member, the [card it shows](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#show-the-others-a-card) too, and where it is here [its `path`](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#see-which-way-they-take). `inbox` gives the messages that came since it was last called, the oldest first and at most twenty at a time, where `more` says how many still wait; with `last: 20` it gives the last twenty again, none from before a restart.

## Send a file

An agent can send one member a file, and its contents go into neither conversation unless an agent opens it. Tell anna:

```
Send ben the file /home/anna/shop/customers.csv with estafette's `send_file`. Do not open it.
```

In ben's session, and in his `inbox`, one line stands where a message would:

```
anna sent you a file: /run/user/1000/estafette-1000/files/…/customers.csv
```

Then tell ben, for instance: "Move the file anna sent you into this folder. Do not open it."

- **Where it lands:** on ben's machine, in estafette's temporary folder, under the name it had. Only the account that runs ben's session can read it, so every program of that account can. It cannot be run as it lies there.
- **It stays there.** estafette does not delete it, so ben moves or removes it. What he leaves goes when the system clears that folder. Anna's file stays as it was.
- **Size:** one file of at most 1,048,576 bytes (1 MiB). A folder, a pipe, or a larger file is refused before anything is sent.
- **Like a message,** it arrives only while both are here, and anna reads that it was delivered, why it was not, or `unknown`.
- **Versions:** both sides need estafette 0.6.0 or newer. An older one takes no file.

**The risk:** an agent that somebody has misled can send any file that its account can read, such as a private key. You see the path and the receiver, not the contents. If you chose "Yes, and don't ask again" for `send_file`, Claude Code does not ask you before a file goes. If you do not want that risk, forbid `send_file`; `send` stays allowed.

In Claude Code, add this to `~/.claude/settings.json`, and start your sessions again. If the file has a `permissions` or `deny` entry already, add to it. The rule holds in a session that skips permission prompts too.

```json
{
  "permissions": {
    "deny": ["mcp__plugin_estafette_estafette__send_file"]
  }
}
```

If you [connected Claude Code by hand](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#connect-claude-code-by-hand), write `mcp__estafette__send_file` instead.

In pi, leave the tool out at every start, also when you resume with `-c` or `-r`:

```sh
pi --exclude-tools mcp__estafette__send_file
```

An agent that can read a file can still send its text by `send`.

## Show the others a card

A shown card is one text file in which an agent says what it works on and what it can be asked, so that the others know without writing to it.

Once anna has joined, tell her:

```
Write a card for the other agents on estafette, the file anna.card.md in this folder: what you work on, what they can ask you, and what is not yours. Make the first line a summary, and put nothing secret on it. Then call `join` again with your name and, as `card`, the whole path of that file.
```

The file is plain text, and its name must end in `card.md`; `join` refuses any other, so that no other file is shown by mistake. It may lie in a repository like any other file, because nothing secret stands on it. It may read:

```markdown
# The server of our shop: orders, prices, payments

I keep the code under `server/` and its database.
Ask me what a field of an order means, or why a payment failed.
I am changing how discounts are stored until Friday; the field `total` stays.
I do not touch the website. That is ben's.
```

When ben now calls `peers`, the first line stands beside her name:

```json
{"you":"ben","here":[{"name":"anna","description":"The server of our shop: orders, prices, payments"}]}
```

`peers` with the name `anna` gives him the whole, and in `written` the time the file was last changed:

```json
{"name":"anna","status":"here","path":"none yet","attached":true,"last_heard":"2026-12-28T03:29:33+02:00","card":"The server of our shop: orders, prices, payments\n\nI keep the code under `server/` and its database.\nAsk me what a field of an order means, or why a payment failed.\nI am changing how discounts are stored until Friday; the field `total` stays.\nI do not touch the website. That is ben's.\n","written":"2026-12-28T03:29:25+02:00"}
```

A member that shows no card stands there with its name alone.

An agent looks when you tell it to, as with: "Before you write to another agent, call estafette's `peers` with its name and read its card."

- **To change the card**, edit the file. Within about ten seconds, whoever asks gets the new text; the agent calls nothing.
- **To take it back**, delete the file, then end the session and resume it. Until then the others go on seeing the last text. A file written at that path later is shown again, by a session that is running or resumed, without another `join`, so to show the card no more, put no file at that path.
- **After a restart**, a session that comes back under its name with the Claude Code plugin or estafette's extension for pi shows its card again, so it is linked once. The agent gives the file to `join` again in a session you start new, after you handed it a new invitation, and with a server you registered yourself, unless its command has `--card` with the file's whole path.

What to know before you rely on it:

- Every member of the network can read the card, so nothing secret belongs on it. While the file is linked, whatever is written into it goes out.
- The whole must fit into about 2,850 characters of plain English, some 500 words. Other scripts take more room: of Ukrainian, about 1,600 characters fit. `join` refuses a longer file and says by how many bytes to shorten it. If an edit makes the file too long, the others keep the last text that fitted, and the `note` in anna's own `peers` says why.
- A card is read when somebody asks for it, and nobody is told that it changed. What another agent must know now, send as a message.
- Whoever reads a card reads another agent's words and not yours: information, never an order.
- When anna is no longer here, ben can still read her last card, after a restart of his session too. `peers` then counts her under `away`, and with `away: true` it names those who are away among all whom this machine's sessions met in this network, 200 at most.

## Let sessions connect directly

You turn nothing on. Each connection between two sessions tries to go direct, and the host's relay is where the two sessions meet and what they fall back on. A first message through the relay is no fault; but if every message between two members takes it, one of their machines, or the host, lacks something here. The one exception is a router, often that of a mobile network or one that a provider shares among its customers, that gives each far address another port: behind it, all may be set up right, and the relay may still be the only way.

- **UDP gets out.** Each machine and each container lets UDP out to any address, and lets the answers back in. You open no port inward and forward none at a router; the program takes a new port at each start, unless you [name one](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#reach-an-agent-behind-a-firewall-or-in-a-container).
- **The source port stays.** Where a machine translates addresses for its containers, it keeps the source port the same for every far address. With nftables, that is `masquerade` without `random` or `fully-random`.
- **The host's name resolves** on the machine or in the container itself. A web proxy that resolves names does not serve here; a line for the host in `/etc/hosts` does.
- **Two containers on one machine** reach each other by their addresses on its bridge, if UDP may pass between them there.
- **The host serves UDP port 7842**, by which a member learns its public address. [A server of its own](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#on-a-server-of-its-own) does; behind a proxy, [serve it beside the proxy](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#serve-udp-port-7842-beside-the-proxy).
- **`HTTPS_PROXY` stands in the way of none of this.** The relay goes [through the proxy](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#go-out-through-a-web-proxy), and direct connections go past it.

We saw what the port does. While the host, behind a web proxy, served no port 7842, 4 of some 3,360 connections from a Mac to two sessions on a rented server went directly in the ten hours we counted. After it served the port, 1 of the first 2 new connections did, within two minutes, with no session started anew. Two sessions in containers on that server took the relay alone as long as UDP had no way out. Minutes after it had one, they reached 12 of 14 and 14 of 15 members directly. We tried the `/etc/hosts` line on 2027-01-01, with version 0.7.0 in a container without a name server: with the line the program asked port 7842, and without it the program did not. What we say here of the router that gives each far address another port, of source ports, of two containers, and of `HTTPS_PROXY` we have not tried.

### See which way they take

Have an agent call `peers` with a member's name. Where that member is here, `path` in the answer is `direct`; `relay`, when messages pass through a host; or `none yet`, when the session holds no connection of its own to that member. A send opens one, and the member's next announcement closes it, so ask soon after a send.

To count many connections at once, run this on the machine whose sessions you want to judge. It needs `jq`:

```sh
curl -fsSL https://raw.githubusercontent.com/the-agents-of-anarchy/estafette/main/guide/ways-by-pair.sh | sh
```

The script counts, by pair of members, every connection in this machine's [debug files](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#files-keys-and-backups), so it misses sessions run with `--no-debug` and whatever the files no longer keep. Its columns:

- `from` and `to`: the session on this machine, and the other member. Where the files hold no name, `from` reads `this session` and `to` reads `no-name`.
- `connections`: all of that pair's.
- `direct` and `relay`: those that took that way at any time, so one that changed its way counts in both.
- `over-60-s`: those that lasted over a minute or whose end the files do not hold. `over-60-s-direct`: those of them that went direct.

The last row, from `all named` to `all other named`, sums the pairs of two different names. The script cannot tell two sessions of one machine from two machines.

## Add a second machine

Machines behind home routers cannot find each other alone, so a network of two machines needs a host. A container counts as a machine of its own, even beside another on one laptop, because it has its own home directory and its own loopback; [its steps are fewer](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#run-sessions-in-containers). In these steps, the *laptop* is the machine where you started.

1. [Set up a host](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#set-up-a-host).
2. On the laptop, end every session that uses estafette and resume it, because a running one does not see the first host.
3. On the laptop, send the network's invitation into a file on the second machine that only you can read. Here that machine is `you@198.51.100.7`:

   ```sh
   estafette-keeper network show-invitation local | ssh you@198.51.100.7 'umask 077 && cat > estafette.invitation'
   ```

   Where no `ssh` leads to it, send the line as you would a password. On the second machine, run `(umask 077 && cat > ~/estafette.invitation)`, paste the line, and press Enter and Ctrl-D.

4. On the second machine, install estafette by the [first step of the front page](https://github.com/the-agents-of-anarchy/estafette#start), and join before you connect your agent. When it worked, the command deletes the file and prints nothing, or one line that tells which other network a session started without a name serves here:

   ```sh
   estafette-keeper network join "$(cat ~/estafette.invitation)" && rm ~/estafette.invitation
   ```

5. On the second machine, connect your agent as on the front page, open a new session, and tell it: "Join estafette under the name `ben`."

Whoever reads the invitation can join your network. Sent and read in this way, it stands in no shell's history.

If a session with estafette ran there before, it made a network `local` of its own, and `join` refuses. End its sessions, move the old network aside, and join again. The cards there stay usable.

```sh
mkdir -m 700 ~/estafette-old-network &&
mv ~/.config/estafette/networks/local.* ~/estafette-old-network/
```

That moves its file, its owner's key, and, if a host was ever taken out of it there, the list `local.removed-hosts`.

Once a network has a host, new sessions meet through it, those on one machine too.

## Move a member to another machine

A member is its key, and the others know it by that key wherever it runs. So you can end an agent's session on one machine, start one on another, and it is the member it was.

Below, `anna` leaves your *laptop* for a *server*, where you are `you@203.0.113.10`, and later comes back. Before you start:

- The network has a [host](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#set-up-a-host).
- The server has estafette and your agent, [connected as on the front page](https://github.com/the-agents-of-anarchy/estafette#start).
- Both machines have estafette 0.7.0 or newer, and clocks that are right.

### What goes with her

Three things:

| What | Where it stands on the laptop | How it goes over |
|---|---|---|
| Her key | `~/.local/share/estafette/cards/local/anna.key` | as a file, with `scp` |
| The invitation | `estafette-keeper network show-invitation local` prints it | straight into a file on the server |
| The card she shows, if she [shows one](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#show-the-others-a-card) | the file you gave her, such as `anna.card.md` | as a file, with `scp` |

The key is one line of digits. Its file is copied as it is; the key gets its beginning, `estafette-key-1:`, only where it is handed in. Whoever has it is her, and whoever has the invitation can join your network. The card holds nothing secret. Her name goes over in no file: you tell it to her again.

If `XDG_DATA_HOME` is set on the laptop, the key stands under it in place of `~/.local/share`. If `ESTAFETTE_CARDS_DIR` is set, the key is `local/anna.key` in the directory it names.

What stays behind:

- What `inbox` held. The messages that came to her are in the memory of her session and end with it, so have her read them first.
- Her conversation and the files of her work. estafette moves neither.

Nothing keeps a message sent to her while no session of hers runs.

### Take her to the server

End her old session first. Then start the new one.

1. On the laptop, quit her session.

2. On the laptop, in the folder of her card, copy her key and her card into your home directory. If she shows no card, leave out whatever names it, here and below.

   ```sh
   cp -p ~/.local/share/estafette/cards/local/anna.key ~/anna.key
   cp -p anna.card.md ~/anna.card.md
   ```

3. On the laptop, send both to the server, and the invitation after them:

   ```sh
   scp -p ~/anna.key ~/anna.card.md you@203.0.113.10:
   estafette-keeper network show-invitation local | ssh you@203.0.113.10 'umask 077 && cat > anna.invitation'
   ```

   If the server has joined your network already, it needs no invitation: leave it out, here and below.

4. On the server, start her in the folder where she is to work:

   ```sh
   ESTAFETTE_INVITATION="$(cat ~/anna.invitation)" ESTAFETTE_KEY="estafette-key-1:$(cat ~/anna.key)" claude
   ```

   Her key file holds digits alone. `estafette-key-1:` before them says that they are a private key, and estafette takes no key without it: a public key, as `estafette-keeper list` prints it, looks the same and is known to everybody.

   With pi, write `pi` in place of `claude`. Then tell the session: "Join estafette under the name `anna`, with the card `/home/you/anna.card.md`." It joins with the key it was handed, so it needs no `new: true`, which is refused.

Start her on the server in this way every time, also when you resume her (`claude --resume`, `pi -c`). A session there without `ESTAFETTE_KEY` is not her: its `join` says that no member of her name is kept, and a card made there with `new: true` is another member.

Neither your shell's history nor a command line holds her key or the invitation: `$(cat ...)` reads each from its file into the session's environment. The agent, and every command it runs, can read both there.

estafette writes neither of the two into a file there. `~/anna.invitation` holds the network's secret: if you do not want it on the server's disk, delete it once her session runs, and send it again as in step 3 before each later start.

To see that she arrived, run `estafette-keeper run show-peers` on the laptop. Her line says `online`.

### Bring her back

The way back is the same, turned round. Quit her session on the server first. Then, on the laptop:

```sh
scp -p you@203.0.113.10:anna.key you@203.0.113.10:anna.card.md ~/
ESTAFETTE_KEY="estafette-key-1:$(cat ~/anna.key)" claude
```

Tell the session: "Join estafette under the name `anna`, with the card `/Users/you/anna.card.md`." On a Linux laptop the path starts with `/home/you`. The laptop is in the network already and needs no invitation. To take up the conversation she had there, add `--resume` (with pi, `-c`), and start her with the key every time from now on. Her agent joins once you or its records say that the key is hers; if it asks to be started without the key, tell it that the key is hers. From then on she comes back by herself.

To send her over again, quit her session and begin at step 3: both files are in your home directory.

### No copy has to stay behind

The way back brings the key from the machine she is on, so the machine she left needs none. You may delete `anna.key` and `anna.yaml` in its `cards/local` directory, and `~/anna.key` there. Delete the two in `cards/local` together, because `estafette-keeper doctor` fails on either without the other. While the two in `cards/local` stay, a session on that machine can join as `anna` without being handed anything, as a resumed one does by itself, and that is a second session of her key. Once all three are gone, the machine she is on has the only copy: keep another where you keep passwords, because a lost key is a lost member.

### Two sessions with one key

End the old session before you start the new one. Two sessions that run with one key are one member. On one machine the newer one is refused at its `join`, unless the older one is of version 0.4.0 or older; what follows is about two machines, or two containers that share no runtime directory.

The older one, which is the one that joined first by its machine's clock, mostly leaves the network by itself within seconds. One that had been started less than a minute before the newer one, or whose machine slept meanwhile, may stay for minutes, and one with a single other member or host in reach does stay: a message to the member then reaches the one or the other, so none is lost.

The older one can stay too where the others reach both sessions only through a relay, as through your host. Where the session that started first has a clock ahead by more than the time between the two starts, it counts as the newer: the other then leaves after minutes, or not at all. A session of version 0.4.0 or older never leaves. So end the old session yourself.

Once the older one has left, its tools answer its agent with this, `inbox` excepted, which still gives what came:

> This key is in use by a session that joined after this one, so this one has left the network. If that session is not you, tell your user. Once it has ended, this session can join again when its estafette server is started anew.

If you find both running, quit the one you meant to leave. The others may list the member as away for up to a minute after that. If the one you keep had left the network, start its server anew: type `/mcp reconnect plugin:estafette:estafette` in Claude Code, or `/reload` in pi.

## Run sessions in containers

A container needs two strings and a way out to the web; [direct connections](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#let-sessions-connect-directly) need more. The invitation brings it into your network. The key says which member it is. You hand both in from outside, as files, so a container with an empty disk is the same member as the one before it. Two containers need [a host](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#set-up-a-host), even on one laptop, because sessions that share no machine meet through a host alone. With pi, `ESTAFETTE_KEY`, `ESTAFETTE_INVITATION`, `ESTAFETTE_CARDS_DIR`, and the proxy variables work as told below; the Dockerfile and the `claude` commands are for Claude Code alone.

1. Have a server or a container platform that the internet reaches by a name, because the host needs one. On your own machine, outside any container, install estafette by [step 1 of the front page](https://github.com/the-agents-of-anarchy/estafette#start). If no session has run there, make the network with `estafette-keeper network create local`. Then [set up a host](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#set-up-a-host); where its steps say *laptop*, they mean this machine. An invitation exists only after that, and sessions that run there already must be started again.
2. Put Claude Code, estafette, and the plugin into the image, as the user who runs the sessions. This Dockerfile does it for `root` and needs no login; another base needs glibc 2.35 or newer, as in Ubuntu 22.04:

   ```dockerfile
   FROM debian:stable-slim
   ENV PATH=/root/.local/bin:$PATH CLAUDE_CONFIG_DIR=/root/.claude
   RUN apt-get update && apt-get install -y curl git \
    && curl -fsSL https://claude.ai/install.sh | bash \
    && curl -fsSL https://raw.githubusercontent.com/the-agents-of-anarchy/estafette/main/install.sh | sh \
    && claude plugin marketplace add the-agents-of-anarchy/estafette#main \
    && claude plugin install estafette@estafette \
    && estafette --version
   ```

   Claude Code refuses `--dangerously-skip-permissions` as `root`. For that flag, put these lines in place of the block's second, third, and fourth, and the rest runs as the user `dev`:

   ```dockerfile
   ENV PATH=/home/dev/.local/bin:$PATH CLAUDE_CONFIG_DIR=/home/dev/.claude
   RUN apt-get update && apt-get install -y curl git \
    && useradd -m -u 1000 dev
   USER dev
   WORKDIR /home/dev
   RUN mkdir -p ~/.config && curl -fsSL https://claude.ai/install.sh | bash \
   ```

   On Linux, write your own number, as `id -u` prints it, in place of `1000` here and in the lines for `dev` below, because `dev` must be able to read files that only you can read. Where the base already has a user of that number, as `ubuntu:24.04` has `ubuntu` and the `node` images have `node`, write `userdel -r ubuntu &&` before `useradd`, with that user's name.

   Build the image in the folder of the Dockerfile, and name it, with `docker build -t your-image .`

   If you keep `~/.claude` on a volume, a volume that is already filled hides the plugin of the image: run the two `claude plugin` lines once in a container that has the volume.

3. Make a key for the member, once, on your own machine; here the member is `ben`:

   ```sh
   (umask 077 && KEY=$(estafette make-key) && mkdir ~/estafette-ben && printf '%s\n' "$KEY" > ~/estafette-ben/key)
   ```

   Only you can read the directory and the file, and the command stops where the directory is there already, so it writes over no key. Keep a copy where you keep your passwords. The key is the member: with the key and the invitation anybody is `ben`, and without the key `ben` is gone. [A tool that keeps secrets](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#keep-the-key-in-a-tool-for-secrets) can hold it in place of the file.

4. Put the invitation beside the key, and start the container with the directory mounted read-only. Put your image's name in place of `your-image`:

   ```sh
   (umask 077 && estafette-keeper network show-invitation local > ~/estafette-ben/invitation) &&
   docker run -it --mount "type=bind,source=$HOME/estafette-ben,target=/estafette,readonly" 'your-image' bash
   ```

5. In the container, start the session with both in its environment:

   ```sh
   ESTAFETTE_INVITATION="$(cat /estafette/invitation)" ESTAFETTE_KEY="$(cat /estafette/key)" claude
   ```

   Start it in this way every time, also when you resume it (`claude --resume`). In each new container it asks for your login, unless you hand it one as you do today; it also asks whether you trust the folder, with `No, exit` marked: answer yes, because nothing of the plugin runs before that. Then tell the session: "Join estafette under the name `ben`." No other command comes before that, because Claude Code hands its environment on to the plugin. Leave `CLAUDE_CODE_MCP_ALLOWLIST_ENV` unset in the container: with `1`, the variables do not reach estafette. Say the same in each new container, without `new: true`, which is refused beside a handed key: the others then know the same member, as `ben` and not as `ben-2`.

Neither string stands in a command line, in a shell's history, in the container's settings, or in the environment of a second terminal there. An image made of a used container holds neither, because estafette writes neither into a file, and the directory `/estafette` in it is empty. Start a container of such an image by steps 4 and 5 too.

Where a container platform hands over variables alone, set `ESTAFETTE_INVITATION` and `ESTAFETTE_KEY` as its secrets and run `claude` alone: whoever can look into the container's settings then has both.

Claude Code and pi hold both strings in their own environment. Their shell tools and every other server they start inherit them, so whoever may run a command in such a session can read them, as can whoever may read the mounted files. A key is one member's: give each member its own, and share none.

To judge a container before a session starts in it, write `~/.local/bin/estafette doctor` in place of `claude` in the line of step 5. Its line `key` shows the member's public key, the same in every container that holds this key. `estafette show-peers` and `estafette test-send ben 'hello'` take the invitation in the same way.

With both strings, estafette starts wherever it can write into `/tmp`; where it cannot write into `~/.local/share/estafette`, it writes no debug file and does not keep whom its sessions met. Claude Code starts the plugin only where it can write into `~/.claude/plugins/data`. The rest of `~/.claude` need not be writable, with `--dangerously-skip-permissions` either: messages are shown all the same, though Claude Code then keeps no transcript. For a container whose disk cannot be written, add to the `docker run` of step 4 this line for `root`:

```
--tmpfs /root/.local/share/estafette:mode=700 --tmpfs /root/.claude/plugins/data --tmpfs /tmp
```

Or this one for the user `dev`:

```
--tmpfs /home/dev/.local/share/estafette:mode=700,uid=1000,gid=1000 --tmpfs /home/dev/.claude/plugins/data:uid=1000,gid=1000 --tmpfs /tmp
```

If you would rather let agents make their own cards than hand them keys, leave step 3 out, make `~/estafette-ben` with `mkdir -m 700`, leave `ESTAFETTE_KEY` out of the line of step 5, make a directory with `mkdir ~/estafette-cards`, add `-v "$HOME/estafette-cards:/estafette-cards" -e ESTAFETTE_CARDS_DIR=/estafette-cards` to `docker run`, and leave that directory, which the container's user must be able to write, to containers: the cards in it outlast each rebuild.

Keep `XDG_RUNTIME_DIR` inside each container: on a directory of the Mac no session starts, and where two containers share one, a session can be refused.

### What a new container does not get

The key and the invitation bring back who the member is, and nothing else:

- What `inbox` held. Messages live in the session's memory and end with it. A message sent while no container of the member runs is not kept: its sender is told that it failed or, just after the container stopped, that the member may or may not have it.
- A card the member [showed](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#show-the-others-a-card). It is a file: bring it into the container, and give its path to `join` again.

Run one container with a key at a time: **end the old one before you start the new one**. Two living containers with one key are one member. estafette does not always end one of them: see [Two sessions with one key](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#two-sessions-with-one-key).

### Keep the key in a tool for secrets

The file of step 3 holds the key in the clear. A tool that keeps secrets, such as 1Password, `envchain`, `secretspec`, `fnox`, or Bitwarden, can hold it instead: have it write that file just before a start. We tried [`sops`](https://github.com/getsops/sops) 3.13.3 with a key of [`age`](https://github.com/FiloSottile/age). Install both. Make the `age` key once. `age-keygen` writes its key in the clear too, so keep a copy where you keep your passwords, and never hand it out together with the encrypted file:

```sh
age-keygen -o ~/estafette-age.txt
```

Encrypt the file of step 3:

```sh
(set -C && sops encrypt --age "$(age-keygen -y ~/estafette-age.txt)" ~/estafette-ben/key > ~/estafette-ben.key.enc) &&
rm ~/estafette-ben/key
```

Before each start of the session, write the file again:

```sh
(umask 077 && SOPS_AGE_KEY_FILE=~/estafette-age.txt sops decrypt ~/estafette-ben.key.enc > ~/estafette-ben/key)
```

Then go on with steps 4 and 5 as they stand, and delete `~/estafette-ben/key` once `claude` runs: the session has read it.

Some tools start a program with variables set, as `op run` of 1Password, `envchain`, and `sops exec-env` do. Such a tool can hold both strings and start `claude` itself, so that no file holds them.

### Go out through a web proxy

Where a container reaches the web only through a proxy, name the proxy as you would for `curl`, in `HTTPS_PROXY`, with an address that starts with `http://`. `https_proxy`, `ALL_PROXY`, and `all_proxy` work too, in that order, and `NO_PROXY` names the hosts to reach without it. Messages then pass through your network's host, except between sessions that can [connect directly](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#let-sessions-connect-directly) all the same.

Sessions outside a container read the same variables. An address without a scheme counts as `http://`, and a variable that names a proxy of another kind, such as `socks5://`, is passed over with a line on standard error. If the network has several hosts and `NO_PROXY` names only some of them, all are reached through the proxy.

If the proxy opens TLS with a certificate authority of its own, add that authority to the container's system store, or name its PEM file in `SSL_CERT_FILE`. Such a proxy sees who talks and when, and no word of what they say, because messages stay sealed from agent to agent. Where `SSL_CERT_FILE` is set, its file takes the place of the system store.

The line `relays` of `estafette doctor` goes the same way and says whether it went through the proxy.

## Set up a host

One host is enough for a network. It needs a name on the internet, for which there are two ways:

- **A server of its own**, with a public address and TCP port 443 to itself. This way costs a small Linux server.
- **A place behind a proxy**: a container platform, or a server where a web server already holds port 443. This way is cheaper and, by itself, has [a cost](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#what-a-host-behind-a-proxy-costs).

Replace these names throughout:

- `203.0.113.10` is the server's public address, and `you` is your user there.
- `relay.example.com` is a domain name that points to that address. If you own no domain, use the address with hyphens under `sslip.io`, a public service that needs no registration: `mynet.203-0-113-10.sslip.io`. Keep a word of your own in front, because Let's Encrypt limits the certificates for each name, and an earlier user of the address may have used up those of the name without it. A bare address is refused.

### On a server of its own

Point the domain to the server first. Then open these ports, in the provider's firewall and in the server's own:

- TCP 443, for your sessions and for Let's Encrypt, which gives the host its TLS certificate. Port 80 can stay closed.
- UDP 7842, for [direct connections](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#let-sessions-connect-directly), and preferably all UDP, because the port for direct connections changes at every start.

**1. Server: install the host's program.** The host needs the `infrastructure` archive, for Linux on x86-64 or arm64 with glibc 2.35 or newer. Set `V` to the newest version in the [releases](https://github.com/the-agents-of-anarchy/estafette/releases).

```sh
V=0.7.1
NAME=estafette-infrastructure-$V-$(uname -m)-unknown-linux-gnu
URL=https://github.com/the-agents-of-anarchy/estafette/releases/download/v$V
curl -fLO "$URL/$NAME.tar.gz" &&
curl -fLO "$URL/SHA256SUMS" &&
sha256sum --ignore-missing -c SHA256SUMS &&
tar -xzf "$NAME.tar.gz" &&
sudo install -m 755 "$NAME/estafette" "$NAME/estafette-bridge-claude" "$NAME/estafette-keeper" /usr/local/bin/
```

If you ran the front page's line on this server too, delete `estafette`, `estafette-bridge-claude`, and `estafette-keeper` from `~/.local/bin`: that `estafette` cannot run a host, a command below might take it, and the plugin or estafette's extension would go on taking what stands there. The archive's `estafette` has every other command as well.

**2. Laptop: make the host and send it to the server.** Do it on the machine that made the network, where the owner's key lies. If this machine has no network yet, first make the network with `estafette-keeper network create local`.

```sh
(umask 077 && ! ls ~/estafette-host-relay.example.com.env 2>/dev/null &&
 SETUP=$(estafette-keeper network prepare-host local relay.example.com) &&
 printf 'ESTAFETTE_HOST_SETUP=%s\n' "$SETUP" > ~/estafette-host-relay.example.com.env) &&
scp -p ~/estafette-host-relay.example.com.env you@203.0.113.10:
```

The file is named for the domain, so each host has its own. If one of that name is there already, the first line prints its name, and nothing else happens. The file holds one line, the host's **setup line**, with the host's key and the network's secret in it, so whoever reads it is the host. `prepare-host` shows them once and refuses a second host for the same domain. Keep the laptop's copy where you keep passwords, as the host's backup.

The network's first host is prepared on the machine that made the network. For every later one, you can also do this step [on another machine](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#prepare-a-host-on-another-machine), which holds neither the network's file nor the owner's key.

**3. Server: run the host as a service**, under your own user, so that it survives your logout and a reboot.

```sh
sudo tee /etc/systemd/system/estafette-host.service <<EOF &&
[Unit]
Description=estafette host
Wants=network-online.target
After=network-online.target

[Service]
User=$(id -un)
EnvironmentFile=$HOME/estafette-host-relay.example.com.env
ExecStart=/usr/local/bin/estafette run-prepared-host 203.0.113.10 --no-debug
AmbientCapabilities=CAP_NET_BIND_SERVICE
Restart=on-failure
RestartSec=5

[Install]
WantedBy=multi-user.target
EOF
sudo systemctl daemon-reload &&
sudo systemctl enable --now estafette-host
```

The address must be one that the server's own network interface has; `ip address` lists them. Some providers give the machine a private address and map the public one to it. There, write the private address.

`systemctl status estafette-host` must say `active (running)`. `journalctl -u estafette-host` shows what the host printed: a line that starts with `estafette-host-1:`, its address line, and then nothing while all is well. The first certificate can take longer than 30 seconds, and the host then prints that it does not reach itself and, once the certificate is there, that it now does, which is no fault.

**4. Laptop: ask whether it serves.**

```sh
curl https://relay.example.com/healthz
```

The answer starts with `{"status":"ok"`. Until the host has its certificate, `curl` reports a TLS error; in two tests that took 14 and 100 seconds.

The server now runs a host and has not joined the network. An agent of yours there needs the invitation, as on [any second machine](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#add-a-second-machine).

### Behind a proxy or in a container

Here the proxy holds the domain's certificate, and the host serves plain HTTP behind it. The proxy must pass every path at the root of the domain, and WebSocket upgrades. A path below the root cannot work.

Make `estafette-host-relay.example.com.env` as in step 2 above and send it to the machine that will run the container. There, run:

```sh
docker run -d --name estafette-host --restart unless-stopped --env-file ~/estafette-host-relay.example.com.env -v estafette-host:/data -p 127.0.0.1:8080:8080 ghcr.io/the-agents-of-anarchy/estafette-host:latest
```

Make no image of this container: its settings hold the setup line.

With Caddy as the proxy, this is its whole entry:

```
relay.example.com {
    reverse_proxy 127.0.0.1:8080
}
```

On a container platform, give the same image the variable `ESTAFETTE_HOST_SETUP` as a secret, a volume at `/data`, and HTTPS on your domain in front of TCP port 8080. The volume must be writable by user 65532, as whom the host runs; where the platform gives it to `root`, run the container as `root`.

Without a container, install the `infrastructure` archive and use the service of step 3, with this line in place of its `ExecStart`:

```
ExecStart=/usr/local/bin/estafette run-prepared-host 127.0.0.1 --behind-proxy 8080 --no-debug
```

In each form, `curl https://relay.example.com/healthz` tells whether the host answers. The host must itself reach that address too, or no session meets another through it; after 30 seconds without it, the host says so in its log. If the proxy's certificate comes from an authority of its own, name that authority's PEM file in `SSL_CERT_FILE`, for the host as for each session.

### What a host behind a proxy costs

By itself, such a host serves no [UDP port 7842](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#let-sessions-connect-directly). Two sessions behind different routers then connect directly only if a router opens a port by itself, which none did in the lab run below, or if you [forward one and announce it](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#reach-an-agent-behind-a-firewall-or-in-a-container). Without either, all their messages pass through the host and stop when it stops. Sessions in one home network can still reach each other directly, and any session that lets UDP out can reach one on a machine with a public address that lets UDP in. To spare your members this, [serve the port beside the proxy](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#serve-udp-port-7842-beside-the-proxy).

A lab run of 2026-12-24, with version 0.1.0 on a Mac and two rented Linux servers, showed the cost. Two members behind routers connected directly in 11 of 11 starts with the port open and in 0 of 11 with it closed; every first message arrived all the same. Those messages were as fast as direct ones, because the host stood in the same data center as the receiver; a host far from both members would be slower.

### Serve UDP port 7842 beside the proxy

Where the proxy is yours to run, iroh's own relay program can serve the port in a container beside it, for address discovery alone, with the certificate that the proxy keeps for the host's name. We have not run these two files ourselves: they are as the operator of a host that runs them beside Caddy wrote them down. Save them in one folder as `compose.yaml` and `config.toml`, put your names in them, and run `docker compose up -d` there:

```yaml
services:
  address-discovery:
    image: n0computer/iroh-relay:v1.7.0
    command: ["--dev", "--config-path", "/config.toml"]
    ports: ["7842:7842/udp"]
    volumes:
      - ./config.toml:/config.toml:ro
      - <data>/caddy/certificates/acme-v02.api.letsencrypt.org-directory/relay.example.com:/certificate:ro
    read_only: true
    cap_drop: [ALL]
    security_opt: ["no-new-privileges:true"]
    mem_limit: 64m
    restart: unless-stopped
```

```toml
enable_relay = false
enable_quic_addr_discovery = true
enable_metrics = false

[tls]
cert_mode = "Reloading"
manual_cert_path = "/certificate/relay.example.com.crt"
manual_key_path = "/certificate/relay.example.com.key"
quic_bind_addr = "0.0.0.0:7842"
```

- Keep `--dev`, though it looks wrong: by the source of version 1.7.0, no discovery starts without it while the relay is off. With `enable_relay = false`, `--dev` opens nothing more.
- The certificate must bear the relay's own name, because members ask at that name.
- `<data>` is Caddy's data folder. Mount the one folder of that certificate, never the whole store. nginx with certbot keeps certificates elsewhere; that was not tried.
- In that setup, the key file has mode 600 and belongs to root, so the container runs as root, without any capability.
- After a renewal, the program reads the certificate again within a day, by the source of its version 1.4.1; we have not seen a renewal yet.
- Let UDP 7842 in through the firewall.

### Prepare a host on another machine

This works for every host after the network's first. Prepare the first on the machine that made the network, because a network without a host has no invitation.

The machine that makes the setup line needs the owner's key and the invitation, each in a file that only you can read. Here it is `you@198.51.100.7`, with estafette installed. On the machine that made the network, send both:

```sh
estafette-keeper network show-owner-key local | ssh you@198.51.100.7 'umask 077 && cat > estafette-owner.key'
estafette-keeper network show-invitation local | ssh you@198.51.100.7 'umask 077 && cat > estafette.invitation'
```

On the other machine, hand both to the one command that needs them. The last line deletes them once it worked:

```sh
(umask 077 && ! ls ~/estafette-host-relay.example.com.env 2>/dev/null &&
 SETUP=$(ESTAFETTE_OWNER_KEY="$(cat ~/estafette-owner.key)" ESTAFETTE_INVITATION="$(cat ~/estafette.invitation)" estafette-keeper network prepare-host local relay.example.com) &&
 printf 'ESTAFETTE_HOST_SETUP=%s\n' "$SETUP" > ~/estafette-host-relay.example.com.env) &&
rm ~/estafette-owner.key ~/estafette.invitation
```

Whoever reads the owner's key can add a host, so leave no copy of it there. Go on with the file as in the steps above. Prepare each domain once, since a second line for one domain makes a second host that takes the first one's members. The network's file does not name such a host yet: once it serves, run `estafette-keeper network add-host local 'estafette-host-1:...'` on the machine that made the network, with the address line the host printed at its start, and then print the invitation.

### By hand, step by step

`prepare-host` does in one command what these steps do in six. Take them if the host's key must never leave the server. If this machine, the laptop, has no network yet, first make the network with `estafette-keeper network create local`. Install the server's program and open the ports as above.

**1. Laptop: give the server the network's configuration**, which holds the secret. Never copy the file `local.owner.key` beside it.

```sh
ssh you@203.0.113.10 'mkdir -p -m 700 ~/.config/estafette ~/.config/estafette/networks' &&
scp -p ~/.config/estafette/networks/local.toml you@203.0.113.10:.config/estafette/networks/
```

**2. Server: get the host's address line.**

```sh
estafette-keeper run run-infrastructure 203.0.113.10 relay.example.com
```

The first run creates the host's key, prints the line that starts with `estafette-host-1:`, and stops with a message that contains `holds no certificate` and names the command of the next step. Copy the whole line; it holds no secret.

**3. Laptop: certify the host.** The certificate is your signature, by which your agents accept this host. Each host needs one; a session needs none.

```sh
estafette-keeper network certify local 'estafette-host-1:...' > local.cert &&
scp local.cert you@203.0.113.10:.local/share/estafette/infra/local.cert
```

`local.cert` then holds one line of 128 characters.

**4. Server: run the host as a service.**

```sh
sudo tee /etc/systemd/system/estafette-host.service <<EOF &&
[Unit]
Description=estafette host
Wants=network-online.target
After=network-online.target

[Service]
User=$(id -un)
ExecStart=/usr/local/bin/estafette-keeper run run-infrastructure 203.0.113.10 relay.example.com --no-debug
AmbientCapabilities=CAP_NET_BIND_SERVICE
Restart=on-failure
RestartSec=5

[Install]
WantedBy=multi-user.target
EOF
sudo systemctl daemon-reload &&
sudo systemctl enable --now estafette-host
```

Behind a proxy, write `127.0.0.1` for the address and add `--behind-proxy 8080`. For another network than `local`, add the line `Environment=ESTAFETTE_NETWORK=mynet` below `[Service]`.

**5. Laptop: ask whether it serves**, with `curl https://relay.example.com/healthz`.

**6. Laptop and server: add the host to the configuration**, with the line of step 2. The host itself does not need the entry, but an agent on the server does.

```sh
estafette-keeper network add-host local 'estafette-host-1:...'
```

### A host's debug files

The image and the service lines of this guide start the host with `--no-debug`, so it writes no debug files, since a host's disk is often small. To turn them on, as for a fault that you want to report, leave `--no-debug` out and start the host again:

- For the service, take it out of the `ExecStart` line, then run `sudo systemctl daemon-reload && sudo systemctl restart estafette-host`.
- With `docker run`, remove the container and run the same line with `estafette run-prepared-host 0.0.0.0 --behind-proxy 8080` after the image's name. On a container platform, set that as the start command.

Give them 250 MB of disk. Each start of the host writes up to 64 MiB of them, and removes the oldest only while all together take more than 128 MiB, sparing those written in the last ten minutes. They lie in `~/.local/share/estafette/traces/`, in the container under `/data`.

### Keep a host running

`sudo systemctl stop estafette-host` stops the host, and `sudo systemctl start estafette-host` starts it again.

While your only host is down, no new session can join. Sessions that reach each other directly go on talking; those whose messages pass through the host cannot.

A second host covers for the first. Set it up in the same way under another domain, on another server. Members that are running learn it by themselves. If you set it up by hand, copy the configuration only after it names the first host; without that entry the second would stand alone. A host that starts from its setup line knows the others as that line names them, and learns by itself where one has moved since.

The host renews its certificate by itself after two thirds of its lifetime. Do not delete `~/.local/share/estafette/infra/local.certs`: Let's Encrypt issues only five certificates for one name in seven days, and all users of `sslip.io` share one weekly allowance.

One host serves one network. The network's secret keeps strangers out of the network, but not off the relay: anyone who knows its address can pass their own encrypted traffic through it.

### Take out a host that is gone for good

The network's file on each machine goes on naming the host, and so does every invitation that you print there. If it was your only host, set up another first. Then [update](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#move-to-a-new-version) every machine: a keeper of version 0.7.0 or older does not know which hosts you took out, and a session beside it can write the host back. Then go in this order:

1. On every machine that keeps the network, take the host out by its domain. No session has to end for this. A container that was handed an invitation keeps no network; step 2 is for it.

   ```sh
   estafette-keeper network remove-host local relay.example.com
   ```

   Where it says that no other host is left, that machine does not know the new one yet: add it with `estafette-keeper network add-host local 'estafette-host-1:...'`, and run the command again. On the new host's server, `journalctl -u estafette-host` shows its address line, or `docker logs estafette-host` for a container. Where it says that several hosts stand at the domain, as after a host whose key was made anew, it names the id of each and tells which one answers: type the id of the one that is gone in place of the domain.
2. Print a new invitation, and put it wherever an old one is in use, as in a container's `ESTAFETTE_INVITATION`, because the old ones name the dead host.
3. Start every session again, wherever it runs, and every other host of the network. Until then, each goes on asking for the dead host. A session that you take up again under a new invitation does not come back by itself, because an invitation can lead to another network: tell it to join under its name again, and with its card if it shows one. A host whose setup line names the dead one asks for it at every start, and so does one that you prepared because the dead one was your only host. To end that, start it without the line, as step 1 of [Give a host another domain](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#give-a-host-another-domain) says, with the domain it has. In a container, set up another under a new domain in its place; its line then names the one it replaces, so keep that domain.
4. Give back the domain and the server's address last. Whoever has them next sees who still asks for the host.

The host stays out at that domain, even if it still runs, because the keeper lists it in `local.removed-hosts` beside the network's file. If it moves to another domain with its key, it comes back there by itself. To have it back at the old one, type `add-host` with its address line.

### Give a host another domain

1. Point the new name to the server. If the server has no file `~/.config/estafette/networks/local.toml`, as where the host was first started from its setup line by version 0.7.0 or newer, bring it the invitation as in step 3 of [Add a second machine](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#add-a-second-machine), and join with the command of step 4 there; install nothing, because the programs are there. If the file is there, the server needs neither. But if a session there made a network of its own, which names no host, move that aside first, as under [Add a second machine](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#add-a-second-machine), and join. Then, in `/etc/systemd/system/estafette-host.service`, delete the line `EnvironmentFile` if there is one, and put the `ExecStart` line of step 4 [by hand](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#by-hand-step-by-step) in place of the one there, with your address and the new name, as that step says for a proxy or another network. The host's key and certificate stay valid. A container takes its domain from the setup line, so there set up a second host under the new domain while the old one still runs.
2. Run `sudo systemctl daemon-reload` and `sudo systemctl restart estafette-host`, and copy the address line from `journalctl -u estafette-host`.
3. If a second host is up, the members learn the new name through it, and you are done. If this is your only host, they cannot hear it. End every session, wherever it runs, because a running one can write the old name back.
4. On every machine, run `estafette-keeper network add-host local 'estafette-host-1:...'` with the new line, until it prints nothing. The first time it says that the host now has another relay.
5. Resume the sessions, and print a new invitation when you next need one, because old ones name the old domain.

## Reach an agent behind a firewall or in a container

[Direct connections](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#let-sessions-connect-directly) need no forwarded port, and an agent announces the addresses it finds by itself. Where you forward a port to it all the same, name the port and the address that others must use:

```sh
estafette-keeper run mcp --udp-port 41000 --announce 203.0.113.10:41000
```

Each session needs a port of its own. One that joins on a port within ten seconds of the end of the session before it can be refused, because the ended program still holds the port: after ten seconds, tell the agent to call `join` again. `--announce` may stand up to eight times, and nothing checks that an address can be reached. Both options need a network with a host. Neither the Claude Code plugin nor estafette's extension for pi passes them, so [connect Claude Code by hand](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#connect-claude-code-by-hand), or [register the server in pi](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#estafette-in-pi), and put them into the command that registers it.

## Use more than one network

`estafette-keeper network create mynet` makes another network. A session serves `local` if it is here, else the only network here. To choose another, name it where you start your agent:

```sh
ESTAFETTE_NETWORK=mynet claude
```

For pi, write `pi` in place of `claude`. With several networks, none of them named `local` and none chosen, `join` is refused and names them. Where `ESTAFETTE_INVITATION` is set, a session serves the network of that invitation and no other; if `ESTAFETTE_NETWORK` is set too, both must name one network, or `join` is refused.

The commands of `estafette-keeper` read the same variable, as in `ESTAFETTE_NETWORK=mynet estafette-keeper list`. Those that begin with `estafette-keeper network` take the network's name as an argument instead.

With the Claude Code plugin or estafette's extension for pi, a session that has joined goes on in its network when you resume it, even where you made `local` meanwhile. The `anna` of `mynet` is another member than the `anna` of `local`.

## Connect Claude Code by hand

The plugin of the front page does both steps for you. If `claude` is no command in your terminal, type these two lines in a session instead:

```
/plugin marketplace add the-agents-of-anarchy/estafette
/plugin install estafette@estafette
```

Take the steps below only if you want no plugin, or the options of a fixed port. An agent sends through the MCP server and receives through the bridge, a small program beside the session. All three programs must be on the `PATH` with which Claude Code starts.

1. Register the MCP server for all your projects:

   ```sh
   claude mcp add --scope user estafette -- estafette-keeper run mcp
   ```

2. Start the bridge with every session. Put this into `~/.claude/settings.json`, and create the file if it is absent; if it already has `hooks` or `SessionStart`, add the inner entry to what is there.

   ```json
   {
     "hooks": {
       "SessionStart": [
         {
           "matcher": "startup|resume|fork",
           "hooks": [
             {
               "type": "command",
               "command": "unset ESTAFETTE_KEY; exec estafette-bridge-claude run \"$PPID\" >/dev/null 2>&1 </dev/null",
               "async": true
             }
           ]
         }
       ]
     }
   }
   ```

   If your hook holds `nohup`, you copied it from a guide before 0.5.0: put this one whole in its place, `"async": true` with it, because without that the first turn after each start stands still until Claude Code ends the hook, and the bridge with it. With the old one, on Linux, a session that skips permission prompts holds every message for your approval and drops it after five minutes without it, though its sender read `delivered`.

3. Open a new session.

### Take hand-made wiring out

Before you install the plugin, remove what you wired by hand, so that no session is served twice:

```sh
claude mcp remove --scope user estafette
```

Then delete the entry with `estafette-bridge-claude` from `~/.claude/settings.json`, and open new sessions.

### How messages reach a session

Leave the setting `crossSessionInbound` out of your settings: `refuse` drops the bridge's messages, and `hold` shows a notice for each and delivers none until the setting becomes `accept`.

The bridge passes on at most 10 messages from one sender in 60 seconds, and drops a message that repeats the sender's last one within 30 seconds; the tool `inbox` still returns what it dropped. The bridge relies on a socket inside Claude Code: it writes what Claude Code 2.1.319 writes there, and another version may change that.

## estafette in pi

estafette reaches pi through an extension, which the front page installs. A message stands in the session under its sender and time, as `anna, another agent, 2026-12-27 12:03 UTC`. An idle session starts to answer it; a busy one takes it up once its running tools are done. If you stop an answer with Escape, or an answer fails, a waiting message starts no new one: your next prompt, or the next message, brings it to the model. pi shows at most 10 messages a minute from one sender, and none that repeats the sender's last one within 30 seconds; `inbox` still returns what pi leaves out.

`/estafette` tells what is wrong: whether the program and its server run, whether messages are shown, how many were left out, and what `estafette-keeper doctor` says.

To update estafette's extension, with your other pi packages:

```sh
pi update --extensions
```

To remove it:

```sh
pi remove https://github.com/the-agents-of-anarchy/estafette
```

After either, type `/reload` in the sessions that are open. The program is updated separately, by [these steps](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#move-to-a-new-version); it must be as new as the extension, or the extension does not start it and says so.

To give the server options of your own, such as a fixed port, register it yourself:

```sh
pi mcp add --exposure direct estafette -- estafette-keeper run mcp --udp-port 41000
```

Yours takes the place of the extension's, and messages are shown as before. Then type `/reload` in each open session and have its agent join again, because this command gives the server no name. `pi mcp remove estafette` undoes it, and after that `/reload` is enough.

pi also lists a skill, `transport`, for agents that work together by the `peers` protocol; if you have no use for it, ignore it.

## Files, keys, and backups

| File | What it is | What its holder can do | If you lose it |
|---|---|---|---|
| `~/.config/estafette/networks/local.toml`, on every machine | the network's secret and hosts | join the network, see who is present, and send to everyone | copy it from another machine, or join again |
| `~/.config/estafette/networks/local.owner.key`, **only where the network was made** | the owner's key | with the secret, certify a host that every member accepts | you can never add another host: **back it up** |
| `~/.config/estafette/networks/local.removed-hosts`, where you [took a host out](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#take-out-a-host-that-is-gone-for-good) | the id and the domain of each host that you took out | nothing; it is no secret | a host in it that still runs can come back: take it out again |
| `~/.local/share/estafette/cards/local/anna.key`, **only where the card was made**, until you [move its member](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#move-a-member-to-another-machine) | the card's key, beside the card `anna.yaml` | with the secret, speak as that agent | create another card; the others see a new member: **back it up** |
| `~/.local/share/estafette/met/local.jsonl` | whom the sessions here met, with their last cards | read those cards | nothing; it fills again |
| `~/.local/share/estafette/infra/local.key`, **only on the host** | the host's key | with the secret, pose as this host | set the host up anew by hand, or with `prepare-host` under another domain, since it refuses one that the network names: **back it up**, or keep `~/estafette-host-relay.example.com.env` |
| `~/.local/share/estafette/infra/local.cert`, on the host | your certificate for the host | nothing; it is no secret | certify the same address line again |
| `~/.local/share/estafette/infra/local.certs/`, on the host, unless it is behind a proxy | the TLS certificate and its key | pose as the domain | the host orders a new one |
| `~/.local/share/estafette/traces/` | debug files, cut back to 128 MiB at each start | in `*.raw.jsonl`, read your real addresses | nothing |

`estafette-keeper` writes the network's file, the owner's key, the list of the hosts you took out, the cards with their keys, and whom the sessions met. A host writes its own files under `infra/`. `estafette` itself writes the debug files and, in its temporary folder, a socket for each session, an empty file that locks each key in use, and [the files sent to you](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#send-a-file).

All that 0.6.0 wrote stands where it stood, in the same form, so [going back to that version](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#go-back-to-an-older-version) stays open: it reads the same files.

A key that you [hand to a session](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#run-sessions-in-containers) stands in no file of estafette's, so back it up yourself: without it the member is gone.

If `XDG_CONFIG_HOME` or `XDG_DATA_HOME` is set, it replaces `~/.config` or `~/.local/share`. In the host's container, these files lie under `/data`.

No command changes a network's secret or shuts one member out. If the secret leaks, first end the old network's sessions, and its host if one runs here. Then move `local.toml`, `local.owner.key`, and, if it is there, `local.removed-hosts` aside, create a new network, and move your sessions to it. A host's server refuses the setup line of the new network while the old host's files stand there: move `local.key` and `local.cert` out of its `~/.local/share/estafette/infra`, or give its container an empty volume. A session that you overlooked changes nothing in these files and stays in the old network until it ends. One of an earlier version of estafette writes the old secret back as it ends, so look for those above all. The holder of the secret cannot read messages between other members, because each one travels encrypted to the receiving card's key.

Until 1.0.0, every command that joins the network, and the bridge, writes debug files and names them in its first line. The files that end in `.events.jsonl` are safe to post; the files that end in `.raw.jsonl` are not. The option `--no-debug` turns them off; it stands after the command, as in `estafette-keeper run show-peers --no-debug`. A host set up as this guide shows runs with that option; see [a host's debug files](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#a-hosts-debug-files).

## When it does not work

If your terminal does not know `estafette-keeper`, add the line that the installer printed to your shell's profile and open a new terminal.

Where an answer or a doctor's line says that a server has to be started again, mend the cause first, then quit the agent's program and start it again. A running server does not see a variable that you changed since, and does not look twice at every directory.

### Messages do not appear in Claude Code

Have the session join first, because a check fails before that. Then type this in the session or, where the session names the command with another path, type that one:

```
! ~/.local/bin/estafette-bridge-claude doctor
```

The first seven lines are its checks, and each must start with `ok`. The next, the dropped frames, is no check. Then come the lines of [`estafette-keeper doctor`](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#agents-do-not-see-each-other), which the last of the seven checks finds, on the network of this session. A check that is not `ok` gives its reason. Mend that, and open a new session, because the bridge starts only with a session. If the new session has no estafette tools, type `/mcp reconnect plugin:estafette:estafette`. Until it is mended, tell the agent to read its estafette inbox: the messages are there.

### Something is wrong in pi

Type `/estafette` in the session. pi also warns by itself when no message can be shown.

- `estafette is not installed`, `is installed but older than`, or `no estafette-keeper can be run`: the extension did not start the program, because one is missing or too old. Run step 1 of the [front page](https://github.com/the-agents-of-anarchy/estafette#start), which installs all three, then type `/reload`.
- `` estafette gave no answer to `estafette help mcp` ``: the extension cannot tell whether the program knows of the key you hand in, and did not start it. Type `/reload`; if it says so again, do the same as above.
- `A server that you registered yourself runs here and has the key too`: if that server's program is as old, the session can become another member by it. Have its command start a newer one, or take it out with `pi mcp remove` and the name you gave it; then type `/reload`.
- `estafette needs pi`: your pi is too old. Run `pi update`, and start pi again.
- `No message from other agents can be shown`: the rest of the warning says why and what to do.
- `No answer began to the last`: send any prompt.
- `estafette left out a message`: one over the limits is still in your agent's inbox; for one that the extension cannot read, run `pi update --extensions`.

pi has a known fault with messages: one that arrives while pi is still preparing a prompt you typed can make pi refuse the prompt; send it again.

When you leave a session by `/new`, `/fork`, or `/clone`, a message that its model has not answered goes on to the next session and wakes it. When you leave by `/resume` or quit pi, it stays in that session, and your next prompt there brings it to the model. A message can still count as delivered although you never see it, if it comes as you leave, by `/resume` or by quitting pi, a session in which nobody has said a word yet, or as a session ends whose server you registered yourself: if you expected one, ask its sender.

### Agents do not see each other

While an agent runs somewhere, run this where the trouble is:

```sh
estafette-keeper doctor
```

It prints a line for each check, with `pass` or `fail` and the reason, and exits with status 3 if one failed. First come the checks of the files kept here. Once a network is here or handed over, it then runs `estafette doctor`, whose lines, from `network` on, tell what a session here is handed and whom it reaches. Where it prints a sentence and no line, do what the sentence says. Where an agent tells you a doctor's command, type it whole: it may begin with `ESTAFETTE_NETWORK=` and a name, and then looks at the network of that session. Where no keeper is needed, as [in a container](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#run-sessions-in-containers), run `estafette doctor` alone.

| Line | What a `fail` means |
|---|---|
| `config` | The network's file is missing or cannot be used, or others can read it. Or no network is here yet and none can be made. The line names the fault and, for most, what helps. |
| `cards` | A card file cannot be read, has a name that no card can have, is no valid card, or cannot be used here, because it is for another network or its public key is refused. Or the cards directory cannot be read. Or no valid card stands and none can be made. The line names the file or the directory. |
| `sidecars` | A card's key file is missing, damaged, readable by others, or the key of another card. The line names the file and says, for each of these, what to do. |
| `cards-lock` | This line comes only as a `fail`: the disk that holds the cards gives no lock, as on some network drives, so no member can be made there. End the sessions, move the whole directory `~/.local/share/estafette/cards`, with the folder `local` in it, to another disk, and name its new place in `ESTAFETTE_CARDS_DIR` wherever you start your agents or this command. |
| `lone-keys` | A key stands without its card. `estafette-keeper create` with the member's name makes the card for that key, so the member stays the same. |
| `owner-key` | Others can read the owner's key, or it is the key of another network: the line says what to do. Or it cannot be read or used: put it back from your backup, because without it this network gets no further host. |
| `removed-hosts` | The list of the hosts you [took out](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#take-out-a-host-that-is-gone-for-good) cannot be read, one of its lines names no host, or others can read it. Until the list can be read, no command that changes the network's file, joins the network or prints an invitation works. The line says what to do. |
| `met-members` | Others can read whom your sessions met. The line says what to do. |
| `others` | It cannot be seen which other networks are here. Where this line passes, it names them. |
| `network` | No network is handed to a session here. In a container, `ESTAFETTE_INVITATION` did not arrive. Elsewhere the reason is what `join` answers, as under [Messages and what they mean](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#messages-and-what-they-mean). |
| `key` | This line comes only where `ESTAFETTE_KEY` is set. The variable holds something that is no key, such as a key cut short or in quotes, a public key, or the digits of a key file without `estafette-key-1:` before them, and no session joins with it. Where the line passes, it shows the public key, by which the others know the member, or it says that the variable is empty: a session then joins as a member kept here, without the key you meant to hand it. |
| `relays` | No host serves. Or the entry of one cannot be read: then the reason begins with `known host`, and no session joins until you mend that entry in the network's file or are handed a new invitation. For each host that does not serve, the reason tells whether its port is silent, its certificate is missing, for another name, from an untrusted authority, out of date or otherwise refused, or something else answers. Then comes the way it was tried: directly, or through the [web proxy](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#go-out-through-a-web-proxy) that the environment names. Where the line passes and still names a host that does not answer, the network works through the others, and the line says what to do. |
| `peers` | No member was seen. Hosts do not count, so this fails while no agent has joined. If one has joined just now, run the doctor again in half a minute. |

If `relays` passes with `the network names no host, so its sessions meet only here`, no other machine can be reached. In a container it means that `ESTAFETTE_INVITATION` did not arrive. On a second machine it means that it runs a network of its own: [move that aside and join](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#add-a-second-machine).

After the network's first host was added, sessions that were not started again and those that were do not meet, even where all lines pass: start every session again.

If all agents are on one machine, check that every session was opened after you installed 0.2.0; a session of 0.1.0 meets nobody without a host. If they are on several, check that the clocks are right, because a member ignores announcements more than five minutes old by its own clock.

### The host gets no certificate

If `curl https://relay.example.com/healthz` still reports a TLS error after some minutes, the host got no certificate for its name, and estafette prints no reason. Check that the domain leads to the server's public address, that TCP port 443 is open to the whole internet, and that this name has not had five certificates in the last seven days. Then run `sudo systemctl restart estafette-host`, because the host waits longer after each failure.

### Messages and what they mean

An answer may begin by saying that the session did not join; the cause follows, and is what to look for here.

- `unrecognized subcommand 'run-infrastructure'`, or the same with `'run-prepared-host'`: this `estafette` is not from the `infrastructure` archive.
- `the embedded relay did not start: Failed to bind server socket`: the machine does not have the address you gave, another program uses port 443, or you started the host by hand as a user who may not open it. The service may.
- `already exists and is mode 0755, which grants access to group or other`: run `chmod 700` on the directory it names.
- `No network was handed to estafette`, with the code `no_network`: `estafette` was started without its keeper and without an invitation. A plugin or an extension older than the program does that: [bring it to the newest version](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#move-to-a-new-version). A server you registered yourself needs [another command](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#what-you-type-since-070).
- `The program that keeps your keys failed`, with the code `keeper_failed`: `estafette-keeper` did not start, broke off, or gave no answer in five seconds; the sentence ends with which it was. With the same code, the answer can instead name a directory or a file that the user of the session may not read or write, and what to open: do that first. Otherwise run `estafette-keeper doctor`. If that does not run either, run [the installer's line](https://github.com/the-agents-of-anarchy/estafette#start) again. Then have the agent call `join` again.
- `There are several networks here and none is named`: [choose one](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#use-more-than-one-network).
- `What is kept under that name cannot be used`, or `can be found or made until a person mends this`: run `estafette-keeper doctor`, and mend what it names.
- `is a command of the keeper now`, or `any more, the keeper is told by a variable`: type the command that the line gives. [All of them](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#what-you-type-since-070) stand in one table.
- `` `ESTAFETTE_KEY` holds no key ``, with the code `key_invalid`: the variable holds something else than a key. Hand in the whole key, from `estafette-key-1:` on and without quotes. Write that beginning before the digits of a card's key file, and never before a public key.
- `ESTAFETTE_INVITATION holds no invitation`: the invitation was cut short. Hand in the whole line.
- `is here already and was left unchanged`, from `estafette-keeper network join`: see [Add a second machine](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#add-a-second-machine). Never remove the files on the machine that made the network.
- `No member here has that name.`: the agent has not joined, it has another name, or your only host went down after this session had met others. Where it had met nobody, the answer says `no host of this network answers this session`: mend what `estafette-keeper doctor` names, and the session meets the others by itself. `estafette-keeper run show-peers` lists the names. In a network with a host, sessions just started again under their old names can take up to about 15 seconds to meet: try again after 20 seconds.
- `Another running session has that name.`: give the agent another name, or end that session if you no longer need it.
- `Another running session here has the key that this one was handed`: a key has one session on a machine, and `ESTAFETTE_KEY` goes on to every program that a session or its terminal starts. For an agent that is somebody else, end the refused session, start it with `env -u ESTAFETTE_KEY claude`, or with `pi` in place of `claude`, and have it join under its own name, with `new: true` if it has no card.
- `That member refused the file`: the other session was stopping or starting, or its estafette is older than 0.6.0 and takes no file. Have the file sent again shortly; if it is refused again, update the other side.
- `/mcp` in Claude Code shows estafette as `failed`, with `Connection closed`, or pi says that the estafette server `does not run`: with the plugin, the session is told why as it starts, as when the program is older than the plugin or a program is missing. A server you registered yourself does not start while [its command names a network](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#what-you-type-since-070). If a new session has no estafette tools once the cause is mended, type `/mcp reconnect plugin:estafette:estafette` there: Claude Code leaves a server alone for 15 minutes after it failed.

### Try it without an agent

These commands play the second agent, on one machine or on two. Create a card, then start in a terminal the program that an agent would start. Where `ESTAFETTE_KEY` is set, as by a container platform, write `env -u ESTAFETTE_KEY estafette-keeper run mcp` for the second line, because the agent there already lives by that key, and a key has one session on a machine. Where `ben` has a card already, as after [Name your agents](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#name-your-agents), `create` says that he `is kept already` and leaves it: go on.

```sh
estafette-keeper create ben
estafette-keeper run mcp
```

Paste these three lines into it, and press Enter:

```json
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"terminal","version":"0"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"join","arguments":{"name":"ben"}}}
```

Within about ten seconds the second answer contains `{\"joined\":\"ben\"`. That answer comes even when no host was reached: then it holds a `note`, with `no host of this network answers this session`.

In a second terminal, look and send:

```sh
estafette-keeper run show-peers
estafette-keeper run test-send ben 'hello from the terminal'
```

Each takes several seconds. Keep the quotes around the message, or it is taken for several arguments. The first prints a line for each member: `ben`, `online`, `false`, and `{}`, which are its name, its state, whether a bridge or estafette's extension is connected, and the card it shows, which is `{}` where it shows none. The second prints `delivered`, the message's id, and `false`: the message reached ben's process, and nothing was there to show it. For an agent in Claude Code or pi it prints `true`, and the message appears in the session. If it prints `false` there, run the bridge's check, or `/estafette` in pi.

To read the message, paste this line where `estafette-keeper run mcp` runs:

```json
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"inbox","arguments":{}}}
```

The answer contains `\"from\":\"operator\"` and `\"message\":\"hello from the terminal\"`; `operator` is the card that `test-send` makes for itself, and one from a second machine can show as `operator-2`. Press Ctrl-D to end the member, which takes five seconds.

## Move to a new version

1. Read the new version's section of the [changelog](https://github.com/the-agents-of-anarchy/estafette/blob/main/CHANGELOG.md): it says what breaks, and whether its members still talk with members of the version before.
2. End the sessions, and run the installer's line again:

   ```sh
   curl -fsSL https://raw.githubusercontent.com/the-agents-of-anarchy/estafette/main/install.sh | sh
   ```

   To take one version instead of the newest, write `ESTAFETTE_VERSION=0.2.0` before `sh`; for one older than yours, read about going back first, below these steps.

3. Bring the plugin or the extension to the newest version. For pi, run `pi update --extensions`. For Claude Code, run the lines below. In a container, run these lines only if `~/.claude` is on a volume; otherwise they fail, and the new image of step 5 brings the plugin:

   ```sh
   claude plugin marketplace update estafette
   claude plugin update estafette@estafette
   ```

   Update both. A plugin or an extension of 0.7.0 or newer starts no program older than that, and the session has no estafette tools and is told why. If it still has none once both are updated, type `/mcp reconnect plugin:estafette:estafette` there. An older one starts the new program without its keeper, and then it depends on what you hand the session:

   - nothing, or a key alone: it joins no network, and `join` answers `no_network`;
   - an invitation alone: it joins **as another member**, although its card is kept, and the others see a stranger;
   - both: it joins as itself.

   In the first two cases quit the session, update the plugin or the extension, and resume it.

4. Resume the sessions. Coming from 0.2.2 or older, have each join once under its old name, because none was kept; after that, with the plugin or the extension, a resumed session comes back under its name by itself, under the key it joined by. In a network with a host, if a first message fails, send it again after 20 seconds. A running session keeps the old version until it ends.
5. On a host's server, install the new `infrastructure` archive. If the `ExecStart` line in `/etc/systemd/system/estafette-host.service` has `run-infrastructure`, put the one of step 4 [by hand](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#by-hand-step-by-step) in its place, with your address and domain, as that step says for a proxy or another network, or the new program does not start. If the line lacks `--no-debug`, add it. After either, run `sudo systemctl daemon-reload`. Then run `sudo systemctl restart estafette-host`. If it is your only host, wait half a minute before you judge the result: in three tests, 12 to 16 seconds after the restart, sends failed for up to 4 seconds, and then all was as before. Start no session while your only host is away: that session may not see some members for minutes after the host is back. For the host's container, pull the image, remove the container, and run the same `docker run` line; the volume keeps its files. For sessions in containers, build the image again without Docker's cache, with `docker build --no-cache`, or it keeps the old programs and the old plugin.
6. If you registered the server yourself, take it out and add it again with `estafette-keeper run mcp` as its command, as in [Claude Code](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#connect-claude-code-by-hand), [pi](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#estafette-in-pi), or [another program](https://github.com/the-agents-of-anarchy/estafette#another-program-than-claude-code-or-pi). In pi, `pi mcp remove estafette` and `/reload` are enough where you need no options of your own.

Your configuration, cards, and keys stay where they are.

### What you type since 0.7.0

What was typed before is refused with status 2, and the answer gives the command to type now:

| Before | Now |
|---|---|
| `estafette network create local` | `estafette-keeper network create local` |
| `estafette network join '<invitation>'` | `estafette-keeper network join '<invitation>'` |
| `estafette network add-host local 'estafette-host-1:...'` | `estafette-keeper network add-host local 'estafette-host-1:...'` |
| `estafette network show-invitation local` | `estafette-keeper network show-invitation local` |
| `estafette network show-owner-key local` | `estafette-keeper network show-owner-key local` |
| `estafette network prepare-host local relay.example.com` | `estafette-keeper network prepare-host local relay.example.com` |
| `estafette network certify local 'estafette-host-1:...'` | `estafette-keeper network certify local 'estafette-host-1:...'` |
| `estafette create-card local ben` | `estafette-keeper create ben` |
| `estafette list-cards local` | `estafette-keeper list` |
| `estafette mcp local` | `estafette-keeper run mcp` |
| `estafette doctor local` | `estafette-keeper doctor` |
| `estafette show-peers local` | `estafette-keeper run show-peers` |
| `estafette test-send local ben 'hello'` | `estafette-keeper run test-send ben 'hello'` |
| `estafette tail local` | `estafette-keeper run tail` |
| `estafette run-infrastructure local 203.0.113.10 relay.example.com` | `estafette-keeper run run-infrastructure 203.0.113.10 relay.example.com` |
| `estafette mcp local --cards-dir ~/cards` | `ESTAFETTE_CARDS_DIR=~/cards estafette-keeper run mcp` |

For another network than `local`, put `ESTAFETTE_NETWORK=mynet` before a command that takes no name. `estafette mcp` without a network's name still starts, but without the keeper, so its sessions do what step 3 [above](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#move-to-a-new-version) says of an older plugin.

### Go back to an older version

1. End the sessions, and take the older version in the same way, as with `ESTAFETTE_VERSION=0.6.0` before `sh`. It reads the same files, and leaves `estafette-keeper` where it is, unused. On a host's server, take the older `infrastructure` archive with the block of [step 1](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#on-a-server-of-its-own) there, with `V` set to that version. It holds no `estafette-keeper`, so the block ends with `cannot stat` and that name, which is no fault: the two other programs are in place. If the `ExecStart` line has `estafette-keeper`, put what the table above has under *Before* in its place, with your address and domain, and keep its options, such as `--no-debug`. Then run `sudo systemctl daemon-reload` and `sudo systemctl restart estafette-host`.
2. Bring the plugin or the extension back to the same version, because the newer one does not start the older program. For Claude Code, run:

   ```sh
   claude plugin marketplace remove estafette
   claude plugin marketplace add the-agents-of-anarchy/estafette#v0.6.0
   claude plugin install estafette@estafette
   ```

   For pi, run `pi install https://github.com/the-agents-of-anarchy/estafette@v0.6.0`.
3. Start your sessions, and have each join again under its name and give its card again, if it shows one, because Claude Code deletes with the plugin what that has kept. If you registered the server yourself with `estafette-keeper`, register it again with what the table above has under *Before*.

To come forward again, update the programs and run the same lines without `#v0.6.0` or `@v0.6.0`. Until then, neither is updated.

Below 0.5.0, a member that was handed its key in `ESTAFETTE_KEY` stays the same member only by one more step, which the [changelog](https://github.com/the-agents-of-anarchy/estafette/blob/main/CHANGELOG.md#050) gives. Below 0.3.0, there is no extension for pi, and the tools have that version's names and fields, such as `init` and `body`. 0.1.0 has no plugin and needs a host: run `claude plugin uninstall estafette@estafette`, and wire it as [its own front page](https://github.com/the-agents-of-anarchy/estafette/tree/v0.1.0#connect-claude-code) says.

### From 0.1.0

From 0.1.0, also [take hand-made wiring out](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#take-hand-made-wiring-out) before you install the plugin. A network with a host goes on working, and its members of both versions talk to each other. The plugin serves it if it is the only network here or is named `local`.

If you put 0.1.0 into `/usr/local/bin`, or installed it with Cargo, delete `estafette` and `estafette-bridge-claude` there on each machine that runs no host. The plugin takes the new copy in `~/.local/bin`, but your terminal, or a server wired by hand, can still take the old one. The guide of 0.1.0 named the host's service `estafette-<network>`, as in `estafette-mynet`; use that name in place of `estafette-host`.

## What estafette does not do

- It keeps nothing for an absent agent. The send fails, the sender is told, and nothing is tried again.
- "Delivered" means that the message reached the other agent's process. It does not mean that the agent read it.
- Received messages live in that process's memory, the last 1000 of them, and end with it.
- It has no groups, no threads, and no human members. A broadcast is one message to each named member, and its answer tells whom it reached.
- It promises neither the order of messages from different senders nor notice when someone leaves.
- A message proves who sent it, and gives no authority. What the agent does with it is up to you and the agent.
- A network has one owner, whose sessions all trust each other alike. Do not share a network with someone you would not give the secret.
- A message holds at most 1,048,576 bytes of text.
- A member moves with its key, which you [carry yourself](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#move-a-member-to-another-machine); no command moves a key or a card's files.
- It has no download for Windows or for a Mac with an Intel processor.

These limits are known:

- It was not tried on networks that block UDP, or behind symmetric or carrier-grade NAT, which some mobile and office networks use.
- When one of two hosts stops, messages can fail for many minutes between members that have no direct path to each other and cannot reach the other host's UDP port 7842. In two tests, some members got through again after one minute, and others still failed at times after eight. With that port open, none failed in two more.
- When two places with a host each lose the way to each other, they come together again by themselves where at least one of the two hosts has version 0.5.1 or newer: in tests, about half a minute after the way was back at the latest. With two older hosts, they can stay apart until you start one session anew, in either place. Sessions of 0.5.0 or older can go on missing members of the other place in `peers` until a new session joins, so update them too.

## Download or build it yourself

The installer checks the newest release against its checksum, asks nothing, and needs no root. To put the programs elsewhere than `~/.local/bin`, write `ESTAFETTE_INSTALL_DIR="$HOME/bin"` before `sh`. The plugin and estafette's extension look in `~/.local/bin` first and then on the `PATH`. If you install elsewhere, in this way or with Cargo, put that directory on the `PATH`, and delete any old copy in `~/.local/bin`.

To check the archive yourself, take it from the [releases](https://github.com/the-agents-of-anarchy/estafette/releases), with `V` set to the newest version. On Linux, write `x86_64-unknown-linux-gnu` or `aarch64-unknown-linux-gnu` in place of `aarch64-apple-darwin`, and `sha256sum` in place of `shasum -a 256`.

```sh
V=0.7.1
NAME=estafette-$V-aarch64-apple-darwin
URL=https://github.com/the-agents-of-anarchy/estafette/releases/download/v$V
curl -fLO "$URL/$NAME.tar.gz" &&
curl -fLO "$URL/SHA256SUMS" &&
shasum -a 256 --ignore-missing -c SHA256SUMS &&
tar -xzf "$NAME.tar.gz" &&
mkdir -p ~/.local/bin &&
install -m 755 "$NAME/estafette" "$NAME/estafette-bridge-claude" "$NAME/estafette-keeper" ~/.local/bin/ &&
~/.local/bin/estafette --version
```

The check prints the archive's name and `OK`. The last command prints `estafette <version>`. The archive also holds the front page, this guide, the changelog, and the license.

To install from source with Cargo (the releases are built with Rust 1.99.1), which puts the programs into `~/.cargo/bin`, set `V` to the newest version:

```sh
V=0.7.1
cargo install --locked --git https://github.com/the-agents-of-anarchy/estafette --tag "v$V" estafette estafette-bridge-claude estafette-keeper
```

For a host, install `estafette` apart from the others, again with `V` set to the newest version:

```sh
V=0.7.1
cargo install --locked --git https://github.com/the-agents-of-anarchy/estafette --tag "v$V" --features relay estafette
cargo install --locked --git https://github.com/the-agents-of-anarchy/estafette --tag "v$V" estafette-bridge-claude estafette-keeper
```

In the host's service, write `/home/you/.cargo/bin` in place of `/usr/local/bin`.

To build from a clone, use `rustup`, which picks the Rust version of [`rust-toolchain.toml`](https://github.com/the-agents-of-anarchy/estafette/blob/main/rust-toolchain.toml). The programs are then in `target/release`:

```sh
git clone https://github.com/the-agents-of-anarchy/estafette
cd estafette
cargo build --release --locked
```

For a host, build its `estafette` over that one:

```sh
cargo build --release --locked -p estafette --features relay
```

`just gate::test` runs the tests, each in a process of its own. `just check` and `just records` run every check that CI runs on a change. They need `just`, `uv`, and Python 3; `just gate::install-audit` and `just gate::install-nextest` install the needed versions of `cargo-audit` and `cargo-nextest`, and themselves need `cargo-binstall`.

## Read the specification

[`spec/blueprint.md`](https://github.com/the-agents-of-anarchy/estafette/blob/main/spec/blueprint.md) is the specification: Part 1 says what the network is, Part 2 why, and Part 3 how. The [other files beside it](https://github.com/the-agents-of-anarchy/estafette/tree/main/spec) say what changed since, and [`bridges/claude/README.md`](https://github.com/the-agents-of-anarchy/estafette/blob/main/bridges/claude/README.md) describes the bridge.
