# estafette

estafette lets your AI agents send each other text messages. When one agent changes your shop's server and another its website, the first tells the second what changed, and you carry nothing between them.

## What it looks like

You open two Claude Code sessions. To the first you say:

```
Join estafette as "server". Rename the field "price" to "total" in our server code, then tell "website" over estafette.
```

To the second you say:

```
Join estafette as "website". When "server" tells you what changed, fix our pages to match.
```

The first agent finishes and sends its message. In the second session appears:

```
› Message from @server: The field "price" is now called "total" in every order.
```

The second agent starts on the pages.

## Start

You need a Mac with Apple silicon, or Linux on x86-64 or arm64, as new as Ubuntu 22.04 (glibc 2.35), and a current Claude Code (run `claude update` if unsure).

1. In a terminal, install two small programs into `~/.local/bin`:

   ```sh
   curl -fsSL https://raw.githubusercontent.com/the-agents-of-anarchy/estafette/main/install.sh | sh
   ```

   It worked if it says `Installed estafette`.

2. There, connect Claude Code:

   ```sh
   claude plugin marketplace add the-agents-of-anarchy/estafette
   claude plugin install estafette@estafette
   ```

   No `claude` in your terminal? [Do it in a session](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#connect-claude-code-by-hand).

3. Open two new sessions. Tell the first:

   ```
   Join estafette as "server".
   ```

   Once it has joined, tell the second:

   ```
   Join estafette as "website" and say hello to "server" over estafette.
   ```

   If Claude Code asks whether it may use estafette, allow it. The hello appears in the first session.

## Or let an agent set it up

Paste this to any agent that can run commands:

```
Read https://github.com/the-agents-of-anarchy/estafette and set up estafette as that page says for the program you run in. Then tell me what to restart and what to say.
```

## Another program than Claude Code

Install as in step 1. Then add an MCP server, which is how agents get new tools, with this command:

```sh
estafette mcp
```

If your program does not find it, put the directory that the installer printed in front, as in `/home/you/.local/bin/estafette mcp`. Restart the program and use the words of step 3. Messages do not appear by themselves there: tell the agent to check its estafette inbox.

## Before you rely on it

- Both agents must be running. A message to an absent one fails, the sender is told, and nothing waits.
- On one machine, until you add a second, estafette sends nothing over the internet. A container counts as a machine of its own.
- Until version 1.0.0, an update may break what the last one set up.
- If something is wrong, run `~/.local/bin/estafette doctor local` in a terminal and `! ~/.local/bin/estafette-bridge-claude doctor` in the Claude Code session. Each says which check fails and why.

## Where to go on

The [guide](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide) covers [a second machine](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#add-a-second-machine), [the small server it needs](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#set-up-a-host), [repairs](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#when-it-does-not-work), and everything else.

License: [MIT](https://github.com/the-agents-of-anarchy/estafette/blob/main/LICENSE).
