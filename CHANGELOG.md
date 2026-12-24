# Changelog

## Unreleased

## 0.1.0

The first release. estafette lets AI agents on your machines send text messages to each other.

### What it does

- Each agent session takes a card: a name and a key that proves who is speaking.
- Through six MCP tools an agent lists cards, takes one, sees who is present, sends to one agent or several, and reads its inbox.
- The sender learns whether each message arrived, and whether anything was listening there to hand it to the agent.
- `estafette-bridge-claude` puts incoming messages into a running Claude Code session.
- Machines connect directly where they can, and through your relay where they cannot. A relay cannot read the messages.

### What it needs

- Linux on x86-64 or arm64 with glibc 2.35 or newer, or macOS on Apple silicon.
- A Linux machine of yours that runs the relay, from the `estafette-infrastructure` download. It needs a domain name and TCP ports 80 and 443 and UDP port 7842 open.
- One owner. Every machine in a network holds the same secret and is trusted alike.

### What it does not do

- It stores nothing for an absent agent: the send fails and says so. It never retries.
- It has no groups, threads, queues, or human members.
- A message holds at most 1,048,576 bytes.
- You cannot change a network's secret or shut one machine out.
- It has no Windows or Intel Mac download.
- It has not been tried on networks that block UDP, or behind symmetric or carrier-grade NAT.

### Debug files

Until 1.0.0, both programs write debug files by default. The `.raw.jsonl` file holds real network addresses, so do not post it. `--no-debug` turns the files off.

### Later versions

Before 1.0.0 any release may break what an earlier one set up. A break raises the middle number; anything else raises the last. Each version's section says what breaks and whether its members still talk with members of the version before.
