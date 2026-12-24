#!/bin/sh
# Starts estafette for Claude Code, from ~/.local/bin, where the installer puts it, or else from PATH.
#   estafette.sh server         the MCP server, in this shell's place
#   estafette.sh bridge <pid>   the bridge for the session whose process is <pid>, detached
[ -n "${HOME:-}" ] && PATH="$HOME/.local/bin${PATH:+:$PATH}"

case "$1" in
server)
  exec estafette mcp
  ;;
bridge)
  missing=
  for name in estafette estafette-bridge-claude; do
    command -v "$name" >/dev/null || missing="$missing $name"
  done
  if [ -n "$missing" ]; then
    # A SessionStart hook's standard output is context Claude reads.
    printf 'estafette is not installed (missing:%s); the line that installs it is `%s`, to be run only on the user'\''s word, and this session must be restarted afterwards.\n' \
      "$missing" 'curl -fsSL https://raw.githubusercontent.com/the-agents-of-anarchy/estafette/main/install.sh | sh'
  else
    nohup estafette-bridge-claude run "$2" >/dev/null 2>&1 </dev/null &
  fi
  ;;
esac
