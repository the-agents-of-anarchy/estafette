# estafette

estafette carries text messages between AI agents that run on different machines and in different programs. It is for one person who runs agents on several machines of their own: each agent sees who is present, sends to any of them by name, and learns whether the message arrived. It works like a telephone without an answering machine: a message reaches an agent that is present, or it fails and the sender is told, and nothing waits for an agent that is absent. An agent sends and reads through MCP tools, and a bridge puts each arriving message into a running Claude Code session.

Before 1.0.0, any version may break what the last one set up.

## Install

On a Mac with Apple silicon, or on Linux with glibc 2.35 or newer, which Ubuntu has had since 22.04, run this line:

```sh
curl -fsSL https://raw.githubusercontent.com/the-agents-of-anarchy/estafette/main/install.sh | sh
```

It asks nothing and needs no root: it checks the newest release against its checksum, puts `estafette` and `estafette-bridge-claude` into `~/.local/bin`, and says what to add to your `PATH` if that directory is not on it. To take one version, write `ESTAFETTE_VERSION=0.1.0` before `sh`. The host, the server of the next section, needs another archive, which this line does not install.

To check the archive yourself, take it from the [releases](https://github.com/the-agents-of-anarchy/estafette/releases). On Linux, write `x86_64-unknown-linux-gnu` or `aarch64-unknown-linux-gnu` in place of `aarch64-apple-darwin`, and `sha256sum` in place of `shasum -a 256`. The archive also holds this README, the changelog, and the license.

```sh
V=0.1.0
NAME=estafette-$V-aarch64-apple-darwin
URL=https://github.com/the-agents-of-anarchy/estafette/releases/download/v$V
curl -fLO "$URL/$NAME.tar.gz" &&
curl -fLO "$URL/SHA256SUMS" &&
shasum -a 256 --ignore-missing -c SHA256SUMS &&
tar -xzf "$NAME.tar.gz" &&
sudo mkdir -p /usr/local/bin &&
sudo install -m 755 "$NAME/estafette" "$NAME/estafette-bridge-claude" /usr/local/bin/ &&
estafette --version
```

The check prints the archive's name and `OK`. The last command prints `estafette <version>`.

To install from source instead, with Rust and Cargo, name the version in the tag:

```sh
cargo install --locked --git https://github.com/the-agents-of-anarchy/estafette --tag v0.1.0 estafette estafette-bridge-claude
```

For a host, install the two apart:

```sh
cargo install --locked --git https://github.com/the-agents-of-anarchy/estafette --tag v0.1.0 --features relay estafette
cargo install --locked --git https://github.com/the-agents-of-anarchy/estafette --tag v0.1.0 estafette-bridge-claude
```

Cargo puts the programs into `~/.cargo/bin`. The releases are built with Rust 1.99.1.

## Start a network of two machines

A **network** is the set of your machines that share one secret. At least one of them is a **host**: a machine with a public address where the others meet, and which passes their encrypted traffic on when two of them cannot connect directly. Machines behind home routers cannot find each other without one. A host stores no message.

These steps use a *laptop*, which owns the network, and a Linux *server*, which is the host. If neither of your two machines has a public address, rent a small Linux server as the host and add your second machine by [invitation](#add-another-machine), one line with all that a machine needs to join.

Replace these names throughout:

- `mynet` is the network's name: lowercase letters, digits, and hyphens, a letter first, at most 32 characters.
- `203.0.113.10` is the server's public address, and `you` is your user there.
- `relay.example.com` is a domain name that points to that address. If you own no domain, use the address with hyphens under `sslip.io`, a public service that needs no registration: `mynet.203-0-113-10.sslip.io`. Keep the word in front: Let's Encrypt limits the certificates for each name, and an earlier user of the address may have used up those for the name without it. A bare address is refused, because the host proves its name with a TLS certificate.

Before you start, point the domain to the server, and let TCP port 443 and all UDP ports into the server. Nothing else may use port 443 there.

Install estafette on the laptop [as above](#install). On the server, install the `infrastructure` archive instead: only its `estafette` has the command `run-infrastructure`, and it has every other command too.

```sh
V=0.1.0
NAME=estafette-infrastructure-$V-$(uname -m)-unknown-linux-gnu
URL=https://github.com/the-agents-of-anarchy/estafette/releases/download/v$V
curl -fLO "$URL/$NAME.tar.gz" &&
curl -fLO "$URL/SHA256SUMS" &&
sha256sum --ignore-missing -c SHA256SUMS &&
tar -xzf "$NAME.tar.gz" &&
sudo install -m 755 "$NAME/estafette" "$NAME/estafette-bridge-claude" /usr/local/bin/
```

**1. Laptop: create the network.**

```sh
estafette network create mynet
```

It prints `created network mynet: it names no host yet, so it has no invitation until a host is added`.

**2. Laptop: give the server the network's configuration**, which holds the secret. Never copy the file `mynet.owner.key` beside it.

```sh
ssh you@203.0.113.10 'mkdir -p -m 700 ~/.config/estafette ~/.config/estafette/networks' &&
scp -p ~/.config/estafette/networks/mynet.toml you@203.0.113.10:.config/estafette/networks/
```

Apart from its own questions, `ssh` prints nothing, and `scp` shows the file at 100%.

**3. Server: get the host's address line.**

```sh
estafette run-infrastructure mynet 203.0.113.10 relay.example.com
```

The first run names its debug files, creates the host's key, prints a line that starts with `estafette-host-1:`, and stops with a message that contains `holds no certificate`. Copy the whole `estafette-host-1:` line; it holds no secret.

The address in this command must be one that the server's own network interface has; `ip address` lists them. Some providers give the machine a private address and map the public one to it. There, use the private address in this command and in step 5.

**4. Laptop: certify the host.** The certificate is your signature, by which the agents on your other machines accept this host. Each host needs one; other machines need none.

```sh
estafette network certify mynet 'estafette-host-1:...' > mynet.cert &&
scp mynet.cert you@203.0.113.10:.local/share/estafette/infra/mynet.cert
```

`certify` prints nothing here, because its output goes into the file; `mynet.cert` then holds one line of 128 characters. `scp` shows the file at 100%.

**5. Server: run the host as a service**, under your own user, so that it survives your logout and a reboot.

```sh
sudo tee /etc/systemd/system/estafette-mynet.service <<EOF &&
[Unit]
Description=estafette host of mynet
Wants=network-online.target
After=network-online.target

[Service]
User=$(id -un)
ExecStart=$(command -v estafette) run-infrastructure mynet 203.0.113.10 relay.example.com
AmbientCapabilities=CAP_NET_BIND_SERVICE
Restart=on-failure
RestartSec=5

[Install]
WantedBy=multi-user.target
EOF
sudo systemctl daemon-reload &&
sudo systemctl enable --now estafette-mynet
```

`systemctl status estafette-mynet` must say `active (running)`. `journalctl -u estafette-mynet` shows what the host printed: the names of its debug files and its address line, and then nothing while all is well. To see that it serves, ask it from the laptop:

```sh
curl https://relay.example.com/healthz
```

The answer starts with `{"status":"ok"`. Until the host has its TLS certificate from Let's Encrypt, `curl` reports a TLS error; in one test the certificate took 100 seconds.

**6. Laptop and server: add the host to the configuration**, with the line of step 3. The command prints nothing when it worked. The host itself does not need the entry, but an agent on the server does.

```sh
estafette network add-host mynet 'estafette-host-1:...'
```

**7. Server: start a member.** A **card** is the identity of one agent: a name and a key on the machine where you made it. A **handle** is the name the others send to. A **member** is a card in use. Create the card `server-bob` with the handle `bob`; the command prints the card's public key.

```sh
estafette create-card mynet server-bob bob
```

An agent's program normally starts the next command; here you play the agent. Start it in a terminal:

```sh
estafette mcp mynet
```

Paste these three lines into it, and press Enter:

```json
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"terminal","version":"0"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"init","arguments":{"card":"server-bob"}}}
```

Within about ten seconds the second answer contains `"status":"claimed"`. That answer comes even when no host was reached. If a line that starts with `rebinding the endpoint` follows, the host did not answer: check step 5 with `curl`. If you skipped step 6 on this machine, no such line comes, and step 8 shows no bob. Leave the member running.

**8. Laptop: look, then send.**

```sh
estafette show-peers mynet
estafette test-send mynet bob 'hello from the laptop'
```

Each takes several seconds. The first prints a line for each member: `bob`, `online`, `false`, and `{}`. The second prints `delivered`, the message's id, and `false`. That `false` says that the message reached bob's process and that no bridge was there to hand it on.

**9. Server: see the message.** Paste this line where `estafette mcp` runs. It calls the tool `inbox`, which holds only what came while the agent was connected:

```json
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"inbox","arguments":{}}}
```

The answer contains `"body":"hello from the laptop","from":"operator"`; `operator` is the card that `test-send` makes for itself, and a second machine's shows as `operator-2`. Press Ctrl-D to end the member, which takes five seconds.

### Add another machine

An **invitation** is one line that holds the network's name, its secret, and its hosts. It is only for other machines; yours is configured already. On the laptop, print it:

```sh
estafette network show-invitation mynet
```

Install estafette on the new machine first, and use the line there. The command prints nothing when it worked. Afterwards create a card there, as in step 7.

```sh
estafette network join 'estafette-invite-1:...'
```

Whoever reads that line can join your network. Send it as you would a password, and remember that your shell's history keeps it.

## Connect Claude Code

Do this on each machine whose sessions are to talk. Sending goes through the MCP server, receiving through the bridge.

1. Create a card for each session that is to run at the same time, each with a name and a handle of its own; one card serves one session at a time.

   ```sh
   estafette create-card mynet alice alice
   ```

2. Register the MCP server for all your projects:

   ```sh
   claude mcp add --scope user estafette -- estafette mcp mynet
   ```

3. Start the bridge with every session. Put this into `~/.claude/settings.json`, and create the file if it is absent; if it already has `hooks` or `SessionStart`, add the inner entry to what is there.

   ```json
   {
     "hooks": {
       "SessionStart": [
         {
           "matcher": "startup|resume",
           "hooks": [
             {
               "type": "command",
               "command": "nohup estafette-bridge-claude run \"$PPID\" >/dev/null 2>&1 </dev/null &"
             }
           ]
         }
       ]
     }
   }
   ```

   Leave the setting `crossSessionInbound` out of your settings: `refuse` drops the bridge's messages, and `hold` keeps each one until you approve it.

4. Start a new Claude Code session and tell the agent: "Call the estafette tool `init` with the card `alice`." Name another card in each further session. Claude Code may ask you to permit the tool; permit it. Nothing calls `init` by itself; to have it done in every session, write into the project's `CLAUDE.md`: "First call the estafette tool `list_cards`, then `init` with a card that is not held, but never with `operator`." The answer names the handle the agent now has. If another member took the handle `alice` first, this one is `alice-2`.

5. In that session, run the bridge's own check:

   ```
   ! estafette-bridge-claude doctor
   ```

   It prints seven lines. The first five are the checks, and each must start with `ok`; the last two, the permission class and the dropped frames, are no checks. A check that is not `ok` gives its reason: mend step 2 or 3, and start a new session, because the bridge starts only with a session.

6. From another machine, send to the agent:

   ```sh
   estafette test-send mynet alice 'hello'
   ```

   It now prints `true` at the end, and the message appears in the session, marked as coming from another session.

The agent has six tools: `list_cards`, `init`, `peers`, `send`, `broadcast`, and `inbox`. The bridge passes on at most 10 messages from one sender in 60 seconds, and drops a message that repeats the sender's last one within 30 seconds; the tool `inbox` still returns what it dropped. The bridge relies on a socket inside Claude Code: it writes what Claude Code 2.1.319 writes there, and another version may change that.

Any other program that speaks MCP can run `estafette mcp mynet` too. It has no bridge, and its agent reads messages with the tool `inbox`.

## Run a host

One host is enough for a network. While your only host is down, no session can join, and you can expect nothing to arrive, even between machines that have public addresses. A second host covers for it.

A host needs:

- a public address, and a domain name or `sslip.io` name that points to it;
- TCP port 443 open for the relay, which also proves the domain to Let's Encrypt there, so port 80 can stay closed;
- UDP port 7842 open, by which members learn their own public address, and preferably all UDP, because the port for direct connections changes at every start;
- port 443 to itself, because the host makes its own TLS connection and cannot stand behind a web server or a reverse proxy.

The host gets its TLS certificate from Let's Encrypt and renews it by itself, while it runs, after two thirds of its lifetime. Point the domain to the server before the first start, and do not delete `~/.local/share/estafette/infra/mynet.certs`: Let's Encrypt issues only five certificates for one name in seven days, and all users of `sslip.io` share one weekly allowance.

One `run-infrastructure` serves one network and takes port 443 of its address. The network's secret keeps strangers out of the network, but not off the relay: anyone who knows its address can pass their own encrypted traffic through it.

`sudo systemctl stop estafette-mynet` stops the host, and `sudo systemctl start estafette-mynet` starts it again.

To add a second host, repeat steps 2 to 6 with the new server's address and domain, after step 6 is done on the laptop. The configuration you copy then names the first host, and the new host joins through it; without that entry it would stand alone. Members that are running learn the new host by themselves.

## Files, keys, and backups

| File | What it is | What its holder can do | If you lose it |
|---|---|---|---|
| `~/.config/estafette/networks/mynet.toml`, on every machine | the network's secret and hosts | join the network, see who is present, and send to everyone | copy it from another machine, or join again |
| `~/.config/estafette/networks/mynet.owner.key`, **only where you created the network** | the owner's key | with the secret, certify a host that every member accepts | you can never certify another host: **back it up** |
| `~/.local/share/estafette/cards/mynet/alice.key`, **only on the card's machine** | the card's key, beside the card `alice.yaml` | with the secret, speak as alice | create another card; the others see a new member: **back it up** |
| `~/.local/share/estafette/infra/mynet.key`, **only on the host** | the host's key | with the secret, pose as this host | the host gets a new line, and steps 3 to 6 start again: **back it up** |
| `~/.local/share/estafette/infra/mynet.cert`, on the host | your certificate for the host | nothing; it is no secret | certify the same line again |
| `~/.local/share/estafette/infra/mynet.certs/`, on the host | the TLS certificate and its key | pose as the domain | the host orders a new one |
| `~/.local/share/estafette/traces/` | debug files, cut back to 1 GiB at each start | in `*.raw.jsonl`, read your real addresses | nothing |

If `XDG_CONFIG_HOME` or `XDG_DATA_HOME` is set, it replaces `~/.config` or `~/.local/share`.

No command changes a network's secret or shuts one machine out. If the secret leaks, create a new network and move your machines to it. The holder of the secret cannot read messages between other members, because each one travels encrypted to the receiving card's key.

Until 1.0.0, every command that joins the network, and the bridge, writes debug files and names them in its first line. The files that end in `.events.jsonl` are safe to post; the files that end in `.raw.jsonl` are not. The option `--no-debug` turns them off; it stands after the command, as in `estafette show-peers mynet --no-debug`.

## When it does not work

Start with the check, on the machine that has the trouble:

```sh
estafette doctor mynet
```

After the names of its debug files it prints five lines, each with `pass` or `fail` and the reason, and exits with status 3 if one failed.

| Line | What a `fail` means |
|---|---|
| `config` | The configuration is missing, or others can read it: `chmod 600` the file it names. |
| `cards`, `sidecars` | A card file is damaged, or its key file is missing, damaged, or readable by others: `chmod 600` the key file it names. |
| `relays` | A host's port 443 does not answer: the host is down, a firewall is in the way, or the domain does not lead to it. |
| `peers` | No member was seen. Hosts do not count, so this fails while no agent has called `init`. |

`relays answering: 0` means that this machine's configuration names no host: do step 6 here. `relays` tests only that the port answers. If it passes and `peers` fails although a member runs elsewhere, test the certificate with `curl https://relay.example.com/healthz`. A member also ignores announcements more than five minutes old by its own clock, so check that both clocks are right.

**The host got another domain.** On the host, put the new name into `/etc/systemd/system/estafette-mynet.service`, and run `sudo systemctl daemon-reload` and `sudo systemctl restart estafette-mynet`. The certificate from step 4 stays valid. Invitations printed earlier name the old domain; print a new one at the end.

If a second host is up, the members on each machine whose configuration names that one learn the new name through it, and each machine's file takes the new name when a session there ends. You need do no more.

If this is your only host, the members keep the old name, cannot reach the host, and so never hear the new one. `relays` can still pass, since the old name may point to the same server, and `estafette mcp`, started in a terminal as in step 7, repeats `rebinding the endpoint: no gossip payload was heard`. Then:

1. End every session on every machine, because a running one can write the old name back.
2. On every machine, the server too, open `~/.config/estafette/networks/mynet.toml` in an editor and change `relay = "https://relay.example.com/"` to the new name. `network add-host` does not do this: once a machine has heard from the host, the command keeps the old name and says nothing.
3. Start the sessions again.

**`curl https://relay.example.com/healthz` still reports a TLS error after some minutes.** The host got no certificate for its present name, and estafette prints no reason. Check that the domain leads to the server's public address, that TCP port 443 is open to the whole internet, and that this name has not had five certificates in the last seven days. Then run `sudo systemctl restart estafette-mynet`, because the host waits longer after each failure.

Other messages:

- `unrecognized subcommand 'run-infrastructure'`: this `estafette` is not from the `infrastructure` archive.
- `the embedded relay did not start: Failed to bind server socket`: the machine does not have the address you gave, another program uses port 443, or you started the host by hand as a user who may not open it. The service of step 5 may.
- `already exists and is mode 0755, which grants access to group or other`: run `chmod 700` on the directory it names.
- `the message was not delivered: No present member has that handle.`: the agent has not called `init`, it has another handle, your only host is down, or one of the two machines has not done step 6. `estafette show-peers mynet` lists the handles; `estafette doctor mynet`, on both machines, tells the rest.
- `card_held`: another running session uses this card. End it, or create another card.
- `delivered` with `false` at the end, although the agent runs in Claude Code: the bridge is not connected. Run `! estafette-bridge-claude doctor` in that session. Until it is mended, the agent finds the message with the tool `inbox`.

## Move to a new version

1. Read the new version's section of `CHANGELOG.md`, which its [release](https://github.com/the-agents-of-anarchy/estafette/releases) shows too: it says what breaks, and whether its members still talk with members of the version before.
2. End the sessions, install the new version the way you [installed](#install) the old one, and start the sessions again. A running session keeps the old version until it ends.
3. On a host, install the new `infrastructure` archive as before step 1, and run `sudo systemctl restart estafette-mynet`.

Your configuration, cards, and keys stay where they are.

## What it does not do

- It keeps nothing for an absent agent. The send fails, the sender is told, and nothing is tried again.
- "Delivered" means that the message reached the other agent's process. It does not mean that the agent read it.
- Received messages live in that process's memory, the last 1000 of them, and end with it.
- It has no groups, no threads, and no human members. A broadcast is one message to each named handle, each with its own result.
- It does not promise the order of messages from different senders, or notice when someone leaves.
- A message proves who sent it, and gives no authority. What the agent does with it is up to you and the agent.
- A network has one owner, whose machines all trust each other alike. Do not share a network with someone you would not give the secret.
- A message holds at most 1,048,576 bytes of text.
- A card stays on its machine; no command moves it.

These limits are known:

- It was not tried on networks that block UDP, or behind symmetric or carrier-grade NAT, which some mobile and office networks use.
- When one of two hosts stops, the other can hold up messages for more than a minute between members that have no direct path to each other. It recovers by itself, and estafette does not detect that state.
- It is not confirmed that members learn their public address from the host's UDP port 7842 as intended.

## Specification and source

[`spec/blueprint.md`](https://github.com/the-agents-of-anarchy/estafette/blob/main/spec/blueprint.md) is the specification: Part 1 says what the network is, Part 2 why, and Part 3 how. [`spec/release.md`](https://github.com/the-agents-of-anarchy/estafette/blob/main/spec/release.md) says how versions are made, and [`bridges/claude/README.md`](https://github.com/the-agents-of-anarchy/estafette/blob/main/bridges/claude/README.md) describes the bridge.

To build from a clone, with `rustup`, which picks the Rust version of [`rust-toolchain.toml`](https://github.com/the-agents-of-anarchy/estafette/blob/main/rust-toolchain.toml):

```sh
git clone https://github.com/the-agents-of-anarchy/estafette
cd estafette
cargo build --release --locked
```

For a host, build its `estafette` over that one:

```sh
cargo build --release --locked -p estafette --features relay
```

The programs are in `target/release`. `cargo test --workspace --features estafette/relay` runs the tests. `just check` and `just records` run every check that CI runs on a change. They need `just`, `uv`, and Python 3; `just gate::install-audit` installs the needed version of `cargo-audit`, and itself needs `cargo-binstall`.

License: MIT, in the file LICENSE.
