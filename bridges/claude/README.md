# estafette Claude Code bridge

Delivers estafette inbox messages into a running Claude Code session as notices. It reaches the estafette binary only through its inbox socket.

## Install

It needs Claude Code 2.1.228 or newer, or 2.1.248 or newer on a third-party provider or where feature flags are not fetched, because an older one gives a session no messaging socket, or no token for it; the plugin also needs `git`, with which Claude Code fetches it.

The plugin and the program are updated apart, each by its own command: `claude plugin update estafette@estafette`, after `claude plugin marketplace update estafette`, for the plugin, and the installer's line for the program, as [Move to a new version](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#move-to-a-new-version) gives them.

1. Build with `cargo build --release -p estafette-bridge-claude` and copy `target/release/estafette-bridge-claude` to a directory on `PATH`.
2. Merge `bridges/claude/hooks/session-start.json` into `~/.claude/settings.json`, or into `.claude/settings.json` of a project. The hook starts `estafette-bridge-claude run "$PPID"` at session start, resume and fork, beside the session by `async` and as a child of Claude Code by `exec`. A hook copied before 0.5.0, with `nohup` and `&`, still starts a bridge, but one that is nobody's child: beside it, on Linux, a session that skips permission prompts holds every message for your approval and drops it after five minutes without it, though its sender read `delivered`. Copy the new hook whole, `"async": true` with it: without that, the first turn after each start stands still until Claude Code ends the hook, and the bridge with it. `$PPID` is the Claude Code process, the one the bridge serves and exits with. The hook takes `ESTAFETTE_KEY`, a member's key, out before it starts the bridge, so whoever wired an older line and hands a key in that variable copies the new one.
3. Leave `crossSessionInbound` unset. `refuse` drops every frame the bridge injects, `hold` shows a notice for each and delivers none until the setting becomes `accept`, and `accept` would also admit the native messages of every other local session.

The bridge reads `CLAUDE_CODE_MESSAGING_SOCKET` and `CLAUDE_CODE_MESSAGING_TOKEN` from its environment. Claude Code exports both before any hook runs, and the hook passes them on by inheritance, so the token never appears in a process listing.

## What it does

Every 2 seconds the bridge looks under the session's process for `estafette mcp` processes, by the sockets in estafette's runtime directory and, at its start and once a minute, among all processes of the machine, follows each one's inbox socket, and writes one notice per frame to the session's messaging socket. It keeps a connection only when the system names that very process as the one that listens: containers that share a runtime directory can name their sockets alike, and a socket held by any other process is let go unread, told of once, and tried again at the next look. Each frame is written as the line Claude Code 2.1.319 itself writes for a peer send: the frame's body inside a `<cross-session-message from-name="<name>" from-mode="prompting">` envelope, with the frame's message id as `msg_id` and nothing else added to the content.

The bridge also asks each server whose it is, at each connection, and hears of each change. A session that had a name by a server, and is kept out of its network now, is told so once, in that server's own sentence and as a word of estafette itself: its server gave up asking for the name after its start, or left to a later session of its key. A server that waits for its first `join` is no such case, and nothing is said while another server of the session is in a network. The bridge looks at this every 2 seconds, so it is said too once that other server has ended, and a word that Claude Code's socket did not take is said again at the next look. A program that the bridge starts gets neither `ESTAFETTE_KEY` nor `ESTAFETTE_SESSION`.

The class is always `prompting`, whatever the session's own is, and the bridge reads nothing to choose it: the hook starts the bridge beneath Claude Code, which shows a `prompting` message from there in a session of either class. A `bypass` is held in a session that asks, from there too.

Claude Code's own rewrite of `</cross-session-message>` to `<\/cross-session-message>`, with the same lookalike brackets, slashes, hyphens and zero-width fill it matches, is applied to the body, and a sender name over 64 characters is written cut to 64 with an ellipsis, exactly as Claude Code writes them; a sender name that Claude Code would alter (empty, or anything but visible ASCII without `"`, `<`, `>`) is logged on stderr and its frame is dropped and counted.

At most 10 notices per sender in 60 seconds, and no repeat of the previous body from a sender within 30 seconds; the frames that limit drops are counted. A frame whose notice cannot be written into the session, because the connection to the messaging socket or a write on it fails, is counted as dropped for that reason and is not injected again, not even after the bridge reconnects to the inbox socket.

The bridge exits when the session ends; while it cannot read the process table, it exits once the session's messaging socket is gone. A second start for the same session, as a `/resume` or a `/branch` inside it causes, exits 0 after 2 or 4 seconds and names the bridge already running. Of bridges that start together, the one with the lowest process id stays.

## The server and its keeper

The plugin starts the session's server as `estafette mcp --keeper <path>`. The path is that of `estafette-keeper`, which the installer puts beside `estafette`: the networks, the members' keys and the cards of the members met are the keeper's, and the server asks it for them. The keeper is named whatever the session was handed: the server takes its key from `ESTAFETTE_KEY` and its network from `ESTAFETTE_INVITATION` where they are set, and asks the keeper beside an invitation too, for the hosts it keeps of that network. The plugin starts no keeper. `ESTAFETTE_KEY` is given to the server alone.

The plugin starts no server beside a program whose `help mcp` names no `--keeper`, which is older than the plugin, nor where no keeper can be run beside the program. It writes why on standard error, and tells the session as it starts, resumes or forks, and again after `/clear` and after a compaction. Where no keeper can be run and the session was handed both a key and an invitation, its server starts without one, from the hosts that the invitation names alone, and nothing is said of it.

## A session that comes back

The plugin keeps the name a session joined with, one file per session under `names/` in the data directory that Claude Code gives it, readable by you alone, and starts the session's server with it: `estafette mcp --keeper <path> --name <name>`. So a session resumed as Claude Code starts, or whose server is reconnected, joins again with that name without a word of its agent. A new session and a fork get none; `/clear` hands the name on to the new session id.

A member is its key, so a kept name goes only with the key the session joined by. Where `ESTAFETTE_KEY` held a key, its SHA-256 stands on the file's second line and never the key; a file with one line, as an older plugin kept, counts as kept without a key, and a variable that is empty or holds blanks alone is none. The server is given `--name` and `--card` only where the key at hand is that one. Else it is given neither, nothing kept is changed or forgotten, and the session started the way it was started before comes back. `/clear` hands the key's digest on with the name, and a `join` that is answered keeps the new name with the key at hand.

Beside the name stands the network that the server says it joined in, and the next server is handed it as `ESTAFETTE_NETWORK`, on the same terms as the name. So a session of the network `team` comes back there though `local` was made meanwhile, and joins nothing else where `team` is gone. A name with no network beside it, as an older plugin kept one, goes on as before and gets its network at the first moment that the session's own server says it.

No network is handed over where the environment of Claude Code names one by that variable or holds an `ESTAFETTE_INVITATION`: the person has said then which network to serve. A member of one name in another network is another member. So where the variable names another network than the kept one, the server is given neither `--name` nor `--card`; with an invitation only the server can tell which network it is, so the name goes along. In both cases the session is told at the moments below which network it was in, which one the person leads to, and by which variable, and never to reconnect, since that changes no variable. Once it has joined there, that network stands beside the name.

A `join` whose answer you cut short by Escape is no answered one, though the server has joined. The plugin therefore asks the server at a compaction and as the session is left by `/clear` or `/resume`, and keeps the name that the server says it joined under. As Claude Code itself ends, it ends the server before any hook runs, so the name of a `join` cut short is lost where none of these came between.

So that [a card is linked once](https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#show-the-others-a-card), the plugin keeps the path that a `join` gave for that member, apart for each `ESTAFETTE_INVITATION`, or none, and each `ESTAFETTE_KEY`, or none, under `card-paths-of-networks/`, where a folder bears an invitation's SHA-256, followed by the handed key's where one was handed, and never the invitation or the key, readable by you alone, and starts the member's server with `--card <path>`. A session that can be shown messages is told once, beside an answered `join` on its own server, when that server was not given the card, and the card's file is there.

`/resume`, `/branch` and `/clear` inside a running Claude Code change the session and leave the server as it is. The plugin therefore keeps under `servers/`, for each running Claude Code, the name its server was started with or took by a `join`, that server's process id and the session it runs for, that it has no name, or that no server was started and none runs. It tells one Claude Code from every other by the boot it runs in, its start and its process id, so that a container started after another, or a process id used again, finds nothing of the earlier one. A member is its name, its network and its key, so a session is taken for the one that a server serves only where all three are what was kept for it, a network counting where both are known. The session that a server runs for is the one it was started for, then the one that a `/clear` made of it, or the one whose `join` it took. A `join` that another session's server answers under the name it has already is not kept as the session's own, and neither is a name that such a server takes later where the session has one of its own.

A name is forgotten once Claude Code has deleted the transcript of its session, without which nobody can resume it; the plugin looks at each `join` and `/clear`, among the names written more than 30 days ago. What it keeps for a Claude Code is forgotten when a later server starts, once it is as old and no process of that id runs.

## What a session is told

Where the plugin started no server, the session is told why, with the line that installs what is missing, at a start, a resume and a fork and again after `/clear` and after a compaction, and nothing else: every other sentence asks for a tool that is not there.

Beside a server the plugin chooses by the moment and by what that server says of itself. After an answered `join` the answer says it; else the plugin asks by `estafette-bridge-claude whose <process id>`, of the server that it started itself. One column of the table holds at a time. Where the session has no messaging socket, why nothing appears is said at a start, resume or fork whichever column holds, and after `/clear` beside no answer too.

A name kept by another key than the one at hand comes before every column: at a resume, after `/clear` and after a compaction, and beside an answered `join` on another session's server, the session is told that it was that name by a key this Claude Code was not started with, that it should not call `join` or `send` here, and to ask the user to start it again as before.

Where that name was kept without a handed key and one is at hand, as with a member that moved to another machine, the key may be the member's own. The session is then told to call `join` with the name, and with the kept card's path where one stands, only if the user or its own records say that this key is that member's, and else to ask the user to start it without `ESTAFETTE_KEY`; beside another session's server, to have the user reconnect first. That `join` keeps the key's digest, so the member comes back by itself from then on.

A name kept in another network than the one the person leads to comes next, at a resume, after `/clear` and after a compaction, beside a server that has no name or that very name: the session is told that it was that name in its network, that a member of that name in the other is another one, to call `join` or `send` here only if the user wants it to be that one, and else to ask the user to start Claude Code without that variable.

| moment | joined, messages taken up | joined, not taken up | not joined, a name kept | another session's server | no answer |
|---|---|---|---|---|---|
| a new session | nothing | nothing | nothing | cannot be: its server is its own | nothing |
| a forked session | reconnect: a fork has no name, so its source's server is another's | reconnect | goes on | reconnect | reconnect where the server was given a name, else goes on |
| a resumed session | nothing | nothing | join | reconnect | nothing; where the server was given no name, reconnect if a network was kept, else join |
| an answered `join` | answering, card | nothing appears, answering `inbox`, card | | reconnect | |
| a refused `join` | nothing | nothing | nothing | nothing | nothing |
| after `/clear` | answering | nothing appears, answering `inbox` | join | reconnect | answering `inbox` |
| after a compaction | reading again, answering `inbox`, answering | reading again, answering `inbox`, nothing appears | join | reconnect | reading again, answering `inbox` |

A resume waits for no outcome. A server that still asks for the session's own name counts as no answer; where it is refused, the bridge tells the session, and without a messaging socket the plugin does, at the next of these moments.

- answering: messages appear here by themselves; one shown without `from` is answered with estafette's `send` to its `from-name`, one with `from` by `SendMessage`.
- answering `inbox`: what `inbox` gives is answered with estafette's `send`, to the name in its `from`.
- reading again: `inbox` with `last: 20` gives up to twenty of the messages that came since the server started, which the session may no longer remember.
- goes on: the conversation goes on in a new Claude Code, whose server has not joined; if the session was a member, it calls `join` with that name, which is refused as long as the first session runs. `claude --resume --fork-session`, `←`, `/background` and "Move to background and exit" go on so. It is said where this machine keeps some name by the key at hand; where the plugin knows the session the fork came from, a name of that session alone counts.
- reconnect: the server here serves another session, under which name, and in which network where the name is the session's own; ask the user to type `/mcp reconnect plugin:estafette:estafette` before sending or joining.
- join: others reach this session once it calls `join` with the name it had; where the server was started with that name and refused it, the server's own sentence in its place.
- nothing appears: no message appears here by itself; the session reads `inbox` whenever it pauses and tells its user that the doctor says what is missing. Where Claude Code gives the session no messaging socket or no token, why nothing appears stands in its place.
- why nothing appears: Claude Code gives the session no messaging socket, and what to do about it.
- card: once a session, where the server was not given the member's kept card and its file is there: it is not shown yet; call `join` again with `card`.

A session that never joined is told nothing of this but `reconnect`, `why nothing appears` and, on the terms above, `goes on`, besides what follows about a program. Where `estafette-bridge-claude` alone is missing, the server runs: the plugin says what is missing as a session starts, resumes or forks, and nothing of the table.

A program whose `help mcp` does not name `ESTAFETTE_KEY` is older than handed keys and ignores it. Where a key is handed beside one, the session is told, in the words on why no server runs, not to call `join`.

Each text that says to restart says the way back too where the plugin starts no server. If the new session has no estafette tools, type `/mcp reconnect plugin:estafette:estafette`, since Claude Code leaves a server alone for 15 minutes after it failed.

None of this is told to a subagent or a teammate, which Claude Code names in a hook's input by `agent_id`: for one, the plugin says, keeps and starts nothing.

## Debug trace

Until v1.0.0, `run` writes a debug trace by default, as the hook starts it: one file per run, readable by you alone, named `<start>-<run>-bridge.events.jsonl` under `traces/` in the data directory (`$XDG_DATA_HOME/estafette`, or `~/.local/share/estafette`), the directory `estafette` keeps its own traces in. The first line on stderr names the file. It holds the bridge's typed events: its start, an alive line at least once every 60 seconds while it runs, each inbox connection opened, closed and lost, each inbox socket another process listens on, each frame received (message id and frame number; every event that names a message names it by the key `message`, as the events of `estafette` do), each notice written or not, each word on a lost name told or not, each frame dropped and why, and an event for each line the bridge writes to stderr, by name without its text. It never holds a message body, sender name, token, socket path or error text, so it is safe to post. `estafette-bridge-claude run --help` states its size bounds. `estafette-bridge-claude run <session-pid> --no-debug` writes no trace and leaves stderr as it is without one; where the disk cannot take a trace, the bridge says so on stderr and serves without one, as it does without the configuration directory; one of these directories that is not private to you refuses the run.

## Whose a server is

`estafette-bridge-claude whose <process id>` asks the `estafette mcp` of that process id what it says of itself and prints it, a line for each thing: `joined <name>`, `joining <name>` while it asks for the name of its start, `waiting <sentence>` where it waits for a `join`, or `kept-out <sentence>` where something else keeps it from its network; then `network <name>` where this machine knows the network by a name; then `attached yes`, or `attached no` where nothing takes up its messages. It keeps to the rule above of who listens on the socket, waits 2 seconds at the most, and counts as no client. Exit status is 1, with the reason on stderr alone, where no answer came.

## Version

`estafette-bridge-claude --version` prints `estafette-bridge-claude <version>` on stdout and exits 0.

## Doctor

Run it inside the session (the Bash tool, or `!` at the prompt) so the session's environment is present:

```
estafette-bridge-claude doctor
```

The working directory names the project whose `.claude/settings.json` and `.claude/settings.local.json` are read, and for which a plugin installed for one project counts. The user settings and Claude Code's plugin records come from `$CLAUDE_CONFIG_DIR`, or `~/.claude`. The managed settings are the files listed under `settings let messages in` below.

Checks, one line each on stdout:

- hook installed: a `SessionStart` hook whose command is `estafette-bridge-claude run`, optionally after `unset ESTAFETTE_KEY;`, after `exec` or `nohup`, or after both in that order, and with or without a directory in front of the executable name, is in the user, project, local or managed settings, and Claude Code does not wait for it: the hook has `"async": true`, or its command sends the bridge to the background with `&`, which the check of the child below then fails. Where Claude Code waits for such a hook, the check fails, because the first turn after each start stands still until Claude Code ends the hook, and the bridge with it. Any other prefix, such as `env`, or a quoted path does not count. An enabled plugin passes the check too, and the line then names the plugin and its hooks file (`ok    hook installed: by plugin estafette@estafette, <path>/hooks/hooks.json`): the plugin is set to `true` under `enabledPlugins` by the settings that reach the session (user, project, local, `--settings`, managed, each overriding the ones before it), is installed for this project or for every project (`plugins/installed_plugins.json`) unless a marketplace added from a local path lists it by a relative path, and its `hooks/hooks.json` has a `SessionStart` hook whose command is this repository's plugin command, `sh "${CLAUDE_PLUGIN_ROOT}/estafette.sh" bridge "$PPID"`. That file is read from the installed copy, or in place for a relative-path plugin of a marketplace added from a local path. When nothing passes the check and a settings file or plugin record cannot be read or is not the JSON expected of it, the check is `UNVERIFIED`, which fails it. The check does not see a plugin enabled by the settings of an `--add-dir` directory, one loaded by `--plugin-dir`, or one whose records are kept under `CLAUDE_CODE_PLUGIN_CACHE_DIR`.
- bridge process runs for this session: a bridge started for a parent process of the doctor is running. Where several parents have one, as in a session started from another, the nearest is this session.
- bridge is a child of Claude Code: every bridge of this session stands beneath its Claude Code in the process table, at any depth. Where one does not, on Linux a session that skips permission prompts holds its messages for approval and drops them after five minutes without it; the line says to update the plugin, or to write the hook as the guide has it.
- socket path exists: the path in `CLAUDE_CODE_MESSAGING_SOCKET` exists.
- settings let messages in: none of the settings sources that reach the session sets `crossSessionInbound` to `refuse`, to `hold`, or to any value other than `accept`, `hold` and `refuse`. The sources read are the user, project and local settings files, the managed `managed-settings.json` and `managed-settings.d/*.json` (macOS `/Library/Application Support/ClaudeCode/`, Linux `/etc/claude-code/`), and each `--settings` value on the session's command line, inline or a file. A source that exists but cannot be read, or is not valid JSON, makes the check `UNVERIFIED`, which fails it. MDM profiles and server-managed settings are not read.
- binary process found: an `estafette mcp` process runs under the session, has joined, and has a client that takes up its messages, as it says itself; the line then names the member (`ok    binary process found: joined as anna`). It fails with the server's own sentence where that has not joined, and says so where it still asks for its name, where nothing takes up its messages, and where its inbox socket gives no answer or belongs to another process.
- keeper of this version found: `estafette-keeper` stands beside the first `estafette` of `~/.local/bin` and `PATH`, where the plugin looks, and tells the version of this doctor. Where no `estafette` stands there, no keeper can be run beside it, or it tells another version or none, the line says so, with the line that installs both. Where `ESTAFETTE_KEY` and `ESTAFETTE_INVITATION` are both handed and no keeper stands there, the session can start without one, and the line is left out.

After the checks stands the count of frames dropped, as a total followed by the count of each reason in parentheses: the rate limit, a refused sender name, and a notice that could not be written into the session (`dropped frames: 3 (rate limit 1, sender name refused 0, notice not written 2)`). The bridge keeps the three counts in one file under the temporary directory, three decimal numbers in that order separated by one space; a count file in any other form, such as the single number an earlier bridge wrote, reads as `dropped frames: unknown`.

Where the keeper tells its version, this doctor then runs `estafette-keeper doctor`, without `ESTAFETTE_KEY`: its lines on the networks, cards and keys kept here, and after them, once a network is here, those of `estafette doctor`. Exit status is 0 when every check passes and the keeper's doctor does, 3 when one fails or cannot be verified, 1 when the doctor cannot run (the message is on stderr), 2 on a malformed command line.
