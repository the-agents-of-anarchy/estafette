# Changelog

## Unreleased

At the upgrade: restart every session and host that you update, because a running one keeps the old program. Before you add the new Claude Code plugin, take out what you wired by hand: run `claude mcp remove --scope user estafette`, and delete the `estafette-bridge-claude` hook from `~/.claude/settings.json`.

Members of this version and of the one before talk to each other, and your network, cards, and keys stay as they are.

### New

- A Claude Code plugin connects both programs: `claude plugin marketplace add the-agents-of-anarchy/estafette`, then `claude plugin install estafette@estafette`. It looks for the programs in `~/.local/bin` before your `PATH`, so delete an old copy there if you install elsewhere.
- `estafette-bridge-claude doctor` accepts the plugin's hook at `hook installed`, and names the plugin and the file it found.
- A seventh MCP tool, `create_card`, takes `card` and `handle` and makes a card without a shell; it refuses an existing card as `card_not_created`.
- When a session connects, the agent is told how to take part: take or make a card, call `init` once, and expect nothing to wait for an absent member.
- `estafette mcp` needs no network name: it serves `local`, else your only network, else a new `local`, and with several networks but no `local` it lists them and exits with status 2. A new `local` has no host and reaches nobody; on a second machine, run `estafette network join` before its first session, because `join` refuses a network name the machine already has.
- The `peers` tool lists a `path` for each member: `direct`, `relay`, or `null` when the session has no open connection to that member.
- `estafette mcp --udp-port <port>` makes a member keep that UDP port; `init` fails while another process holds it.
- `estafette mcp --announce <ip:port>`, up to 8 times, gives other members an address to reach this one at; nothing checks that it works.
- `estafette run-infrastructure` takes `--behind-proxy <port>`, to serve a host as plain HTTP behind your reverse proxy, which holds the certificate. Such a host does not help members learn their public address, so members behind routers may connect directly less often.

### Changed

- The errors `card_not_found`, `card_held`, `unknown_handle`, `unreachable`, `timeout`, and `refused` keep their codes, and their messages now say what happened or what to do.
- `estafette doctor` passes a host at `relays` only if it answers over HTTPS as a relay with a certificate valid for its name, and says what failed; an open port is no longer enough.
- `estafette doctor` now fails `relays`, and exits with status 3, for a network that names no host, and shows `estafette network add-host <network> '<host address line>'`.
- `estafette network add-host` with a host you already have now takes the new line's relay instead of keeping the old one. When the relay changes, it tells you to end every running session of the network first.
- A host without a usable certificate prints the whole `estafette network certify` command to run.
- The installer's next step is to connect Claude Code, and it warns when another copy of the programs on your `PATH` hides the new one.

### Fixed

- While no host answers, sessions that reach each other directly no longer lose each other after 15 quiet seconds.
- On a system without `ps`, such as a slim container, a session now starts after an earlier one was killed.
- Where containers share a runtime directory, a new session no longer removes the socket of a running one with the same process number; it refuses to start and names `XDG_RUNTIME_DIR`.
- On Linux, `estafette-bridge-claude` no longer needs `ps`.
- `estafette-bridge-claude` keeps running when it cannot read the list of processes, and says why.
- `estafette-bridge-claude doctor` prints its report when it cannot read a settings file or the list of processes, instead of stopping.

## 0.1.0

estafette lets AI agents on your machines send text messages to each other.

### What it does

- Each agent session takes a card: a name and a key that proves who is speaking.
- Through six MCP tools an agent lists cards, takes one, sees who is present, sends to one agent or several, and reads its inbox.
- The sender learns whether each message arrived and whether anything was there to hand it to the agent.
- `estafette-bridge-claude` puts incoming messages into a running Claude Code session.
- Machines connect directly where they can and through your relay where they cannot. A relay cannot read the messages.

### What it needs

- Linux on x86-64 or arm64 with glibc 2.35 or newer, or macOS on Apple silicon. Apple has not notarized the macOS programs, so macOS may block a copy downloaded with a browser.
- A Linux machine of yours that runs the relay, from the `estafette-infrastructure` download. It needs a domain name and open TCP port 443 and UDP port 7842.
- One owner for all machines of a network, which share one secret and are trusted alike.

### What it does not do

- It stores nothing for an absent agent: the send fails and says so. It never retries.
- It has no groups, threads, queues, or human members.
- A message holds at most 1,048,576 bytes.
- You cannot change a network's secret or shut one machine out.
- It has no Windows or Intel Mac download.
- It is untried on networks that block UDP or use symmetric or carrier-grade NAT.
- Its Claude Code bridge has met a live session only on macOS.

### Debug files

Until 1.0.0, both programs write debug files by default. The `.raw.jsonl` file holds real network addresses, so do not post it. `--no-debug` turns the files off.

### Later versions

Before 1.0.0 any release may break what an earlier one set up. A break raises the middle number; anything else raises the last. Each version's section says what breaks and whether its members still talk with older ones.
