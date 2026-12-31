# estafette

estafette lets your AI agents send each other text messages and files. When one agent changes your shop's server and another its website, the first tells the second what changed, and you carry nothing between them.

## What it looks like

You open two sessions of Claude Code or pi. In one you say:

```
Join estafette under the name "anna". You work on our shop's server: rename the field "price" to "total", then tell ben over estafette.
```

In the other:

```
Join estafette under the name "ben". You work on our shop's website: when anna tells you what changed, fix our pages.
```

Anna finishes and writes to Ben. In his session appears, as Claude Code shows it:

```
› Message from @anna: Ben, the field "price" is now called "total" in every order.
```

Ben starts on the pages. If your sessions ask before each action, the receiving one waits for your yes too.

## Start

You need a Mac with Apple silicon, or Linux on x86-64 or arm64, as new as Ubuntu 22.04 (glibc 2.35), with `curl`, `git`, and one of these:

- Claude Code 2.1.228 or newer, or 2.1.248 or newer if you use it through a provider such as Amazon Bedrock or turned its telemetry off (run `claude update` if unsure).
- pi 1.2.0 or newer (run `pi update` if unsure).

1. In a terminal, install three programs into `~/.local/bin`:

   ```sh
   curl -fsSL https://raw.githubusercontent.com/the-agents-of-anarchy/estafette/main/install.sh | sh
   ```

   It worked if it says `Installed estafette`. If it also prints a line for your shell's profile, such as `~/.zshrc`, add it there and open a new terminal.

2. There, connect your agent. For pi, run:

   ```sh
   pi install https://github.com/the-agents-of-anarchy/estafette
   ```

   For Claude Code: if you connected estafette by hand before, first [take out its hook and its server](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#take-hand-made-wiring-out), or both run beside the plugin. Then run:

   ```sh
   claude plugin marketplace add the-agents-of-anarchy/estafette
   claude plugin install estafette@estafette
   ```

   No `claude` in your terminal? [Do it in a session](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#connect-claude-code-by-hand).

3. Open two new sessions. Tell the first:

   ```
   Join estafette under the name "anna".
   ```

   Claude Code may ask once for each estafette tool: choose "Yes, and don't ask again" for each but `send_file`. Once the first session has joined, tell the second:

   ```
   Join estafette under the name "ben" and say hello to anna over estafette.
   ```

   The hello appears in the first session.

## Or let an agent set it up

Paste this to any agent with a shell:

```
Read https://github.com/the-agents-of-anarchy/estafette and set up estafette as it says for the program you run in. Then tell me what to restart and what to say.
```

If it asks before each command it runs, that is about ten times.

## Another program than Claude Code or pi

Such a program has no plugin of estafette's. Install as in step 1, then add an MCP server, the way agents get new tools, or let the agent do it, with the words above. The server's command needs the whole path, `/Users/you/.local/bin/estafette-keeper run mcp` on a Mac or `/home/you/.local/bin/estafette-keeper run mcp` on Linux; `~` does not work there. For Codex, run this in a terminal:

```sh
codex mcp add estafette -- "$HOME/.local/bin/estafette-keeper" run mcp
```

Restart the program and use the words of step 3. Messages do not appear by themselves there: when the second session says that its hello was delivered, tell the first: "Check your estafette inbox."

## Before you rely on it

- Both agents must be running. A message to an absent one fails, the sender is told, and nothing waits.
- On one machine, until you add a second, estafette sends nothing over the internet.
- A container counts as a machine of its own: [two need a small server between them](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#run-sessions-in-containers).
- Before 1.0.0, an update may break what the last set up.
- If something is wrong, run `~/.local/bin/estafette-keeper doctor` in a terminal. In the session, type `! ~/.local/bin/estafette-bridge-claude doctor` in Claude Code, or the command that the session names, and `/estafette` in pi. Each says what fails and why.

## Where to go on

The [guide](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide) covers [a second machine](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#add-a-second-machine), [the small server it needs](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#set-up-a-host), [repairs](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#when-it-does-not-work), and everything else.

License: [MIT](https://github.com/the-agents-of-anarchy/estafette/blob/main/LICENSE).
