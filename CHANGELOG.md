# Changelog

## Unreleased

At the upgrade: restart every session and host that you update, because a running one keeps the old program. Before you add the new Claude Code plugin, take out what you wired by hand: run `claude mcp remove --scope user estafette`, and delete the `estafette-bridge-claude` hook from `~/.claude/settings.json`. If a proxy variable such as `HTTPS_PROXY` is set where estafette runs, it now goes through that proxy to your relays, so name their domains in `NO_PROXY` if it should not.

Members of this version and of the one before talk to each other, and your network, cards, and keys stay as they are. In the lab, with one program updated after another and back again over the same files, none of 21,789 messages was lost. To go back, also run `claude plugin uninstall estafette@estafette` and connect Claude Code by hand, because the version before does not start from the plugin.

### New

- A Claude Code plugin connects both programs: `claude plugin marketplace add the-agents-of-anarchy/estafette`, then `claude plugin install estafette@estafette`, and `estafette-bridge-claude doctor` accepts its hook. It looks for the programs in `~/.local/bin` before your `PATH`, so delete an old copy there if you install elsewhere.
- An agent can set itself up: it is told how to take part when it connects, and a seventh MCP tool, `create_card`, takes `card` and `handle` and makes a card without a shell.
- `estafette mcp` needs no network name: it serves `local`, else your only network, else a new `local`, and with several networks but no `local` it lists them and exits with status 2. A new `local` has no host and reaches nobody; on a second machine, run `estafette network join` before its first session, because `join` refuses a network name the machine already has.
- The `peers` tool lists a `path` for each member: `direct`, `relay`, or `null` when the session has no open connection to that member.
- `estafette mcp --udp-port <port>` makes a member keep that UDP port, and `--announce <ip:port>`, up to 8 times, gives others an address to reach it at. `init` fails while another process holds the port, and nothing checks that an address works.
- Relays can be reached through a web proxy, so a container whose only way out is one can take part: estafette reads `HTTPS_PROXY`, `https_proxy`, `ALL_PROXY`, and `all_proxy`, and skips the hosts in `NO_PROXY`. Only an `http://` proxy is used; another kind is passed over with a line on standard error, and an `http://` address that cannot be read ends the command with status 2.
- A host can be set up from one line: `estafette network prepare-host <network> <domain>` prints it, and `estafette run-prepared-host <bind IP>`, from the `infrastructure` download, runs the host with that line in `ESTAFETTE_HOST_SETUP`. Whoever reads the line is the host and holds the network's secret, and it is shown once.
- `estafette network show-owner-key <network>` prints the owner key as one line, to keep with your passwords. With it in `ESTAFETTE_OWNER_KEY`, and an invitation in `ESTAFETTE_INVITATION` where the network's file is missing, `prepare-host` also runs on a machine that did not create the network.
- A host can run behind your reverse proxy, which holds the certificate: `run-infrastructure` and `run-prepared-host` take `--behind-proxy <port>`, and the image `ghcr.io/the-agents-of-anarchy/estafette-host` runs such a host from `ESTAFETTE_HOST_SETUP`, with a volume at `/data` and your proxy in front of port 8080. Members behind routers may connect directly less often, because this host cannot tell them their public address; in the lab, two sessions with no direct way to each other passed 880 of 880 messages through such a host.

### Changed

- The errors `card_not_found`, `card_held`, `unknown_handle`, `unreachable`, `timeout`, and `refused` keep their codes, and their messages now say what happened or what to do.
- `estafette doctor` passes a host at `relays` only if it answers over HTTPS as a relay with a certificate valid for its name, and says what failed and whether it went directly or through a proxy. A network that names no host now fails there, with exit status 3, and is shown `estafette network add-host <network> '<host address line>'`.
- Relays are trusted by your system's certificate authorities as well as the built-in ones; where `SSL_CERT_FILE` is set, its file takes the place of the system's.
- `estafette network add-host` with a host you already have now takes the new line's relay instead of keeping the old one. When the relay changes, it tells you to end every running session of the network first.
- A host without a usable certificate prints the whole `estafette network certify` command to run.
- The installer's next step is to connect Claude Code, it names the file for a `PATH` line, such as `~/.zshrc`, and it warns when another copy of the programs on your `PATH` hides the new one.

### Fixed

- While no host answers, sessions that reach each other directly no longer lose each other after 15 quiet seconds, and a session that does reconnect keeps its UDP ports where they are free.
- `estafette mcp` stopped by SIGINT or SIGHUP no longer takes up to a second to end; Claude Code kills it sooner than that.
- On a system without `ps`, such as a slim container, a session now starts after an earlier one was killed, and `estafette-bridge-claude` on Linux no longer needs `ps`.
- Where containers share a runtime directory, a new session no longer removes the socket of a running one with the same process number; it refuses to start and names `XDG_RUNTIME_DIR`.
- `estafette-bridge-claude` keeps running when it cannot read the list of processes, and says why. Its `doctor` then still prints its report, as it does when it cannot read a settings file.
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
