# Changelog

## Unreleased

At the upgrade: restart every session and host that you update, because a running one keeps the old program. Before you add the new Claude Code plugin, run `claude mcp remove --scope user estafette`, and delete the `estafette-bridge-claude` hook from `~/.claude/settings.json`, if you wired these by hand.

A proxy variable now breaks what worked: where `HTTPS_PROXY`, `https_proxy`, `ALL_PROXY`, or `all_proxy` names a web proxy, your hosts are reached through it and no other way, even one on your own machine or private network, unless `NO_PROXY` names every one. If that proxy no longer answers, sessions that found each other with 0.1.0 no longer do, so take the variable away, or name the domain of every host in `NO_PROXY`.

Members of this version and of 0.1.0 talk to each other, and your network, cards, and keys stay as they are; in the lab, updating one program after another and back lost none of 21,789 messages. To go back, also run `claude plugin uninstall estafette@estafette` and connect Claude Code by hand, because 0.1.0 does not start from the plugin.

### New

- A Claude Code plugin connects both programs: `claude plugin marketplace add the-agents-of-anarchy/estafette`, then `claude plugin install estafette@estafette`. It prefers the programs in `~/.local/bin` to those on your `PATH`, and says when they are too old for it.
- An agent can set itself up: it is told how to take part when it connects, and a seventh MCP tool, `create_card`, makes a card without a shell.
- `estafette mcp`, `doctor`, and `show-peers` need no network name: they take `local`, else your only network. Where there is none, `mcp` makes `local` and `doctor` passes; with several and none named `local`, name one. On a second machine, run `estafette network join` before its first session: `join` refuses a name the machine already has.
- Sessions on one machine that keep their cards in the same directory need no host, and find each other again after a restart; in the lab, through sixty kills, stops, and restarts, 5,424 of 5,425 messages among twelve arrived, and none reported `delivered` was lost or doubled. Containers and other machines need a host; after you add the first one, start every running session again.
- A session handed `ESTAFETTE_INVITATION`, as in a container, needs no setup command: set it to what `estafette network show-invitation` prints, which needs a host. It starts even where it cannot write `~/.config/estafette` or its debug files.
- The `peers` tool lists a `path` for each member: `direct`, `relay`, or `null` when there is no open connection.
- `estafette mcp --udp-port <port>` keeps that UDP port, and `--announce <ip:port>`, up to 8 times, gives others an address that nothing checks. Both are refused in a network without a host.
- A container whose only way out is an `http://` web proxy can take part. Your system's certificate authorities are now trusted too, or those in `SSL_CERT_FILE` in their place.
- A host can be set up from one line: `estafette network prepare-host <network> <domain>` prints it, and `estafette run-prepared-host <bind IP>`, from the `infrastructure` download, runs the host with the line in `ESTAFETTE_HOST_SETUP`. It is shown once, and whoever reads it is the host and holds the network's secret.
- `estafette network show-owner-key <network>` prints the owner key; with it in `ESTAFETTE_OWNER_KEY`, and the invitation in `ESTAFETTE_INVITATION`, `prepare-host` runs on any machine, once the network has its first host.
- A host can run behind your reverse proxy: add `--behind-proxy <port>`, or run the image `ghcr.io/the-agents-of-anarchy/estafette-host` with `ESTAFETTE_HOST_SETUP`, a volume at `/data` that user 65532 can write, and the proxy before port 8080. Members behind different routers then mostly talk through the host.

### Changed

- Commands and errors now say what to do next, and the tools' error codes stay. After `timeout`, and some `unreachable` and `refused` errors, the member may have the message, and the text says so.
- `estafette doctor` passes a host at `relays` only if it answers over HTTPS as a relay with a valid certificate.
- `estafette network add-host` for a host you already have now takes the new line's relay; if that differs, it says which sessions to restart.

### Fixed

- While no host answers, sessions that reach each other directly stay connected.
- A session no longer freezes for up to three minutes, a processor core busy, beside a relay that does not answer; in the lab, with a host gone for an hour, 0 of 11 did, against 11 of 11 with 0.1.0's network library.
- A session now closes connections it no longer uses; in long runs they had piled up into the hundreds.
- In a network of seven to nine sessions, one could dial its neighbors without end and answer nobody for seconds. This is now rarer: it waits before it asks one again.
- A session that was just restarted is reached as soon as it has joined again, where sends to it failed.
- Where containers share `/tmp` or a runtime directory, a session no longer shows another container's messages or removes its socket. A session whose own socket name another container holds starts without estafette, so give each container its own directory through `XDG_RUNTIME_DIR`.
- Two bridges that start for one session no longer both end and leave it without messages.
- On a system without `ps`, such as a slim container, a session now starts after an earlier one was killed, and `estafette-bridge-claude` on Linux needs no `ps`.
- `create-card` and `create_card` complete a card that a killed run left half made.
- A mistyped command no longer prints back an argument that may hold a secret, such as an invitation.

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
