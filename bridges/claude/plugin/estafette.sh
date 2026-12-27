#!/bin/sh
# Starts estafette for Claude Code, from ~/.local/bin, where the installer puts it, or else from PATH.
[ -n "${HOME:-}" ] && PATH="$HOME/.local/bin${PATH:+:$PATH}"

give_claude_as_session_start_context() {
  printf '%s; the line that installs it is `%s`, to be run only on the user'\''s word, and this session must be restarted afterwards.\n' \
    "$1" 'curl -fsSL https://raw.githubusercontent.com/the-agents-of-anarchy/estafette/main/install.sh | sh'
}

missing_programs() {
  for name in estafette estafette-bridge-claude; do
    command -v "$name" >/dev/null || printf ' %s' "$name"
  done
}

session_has_a_messaging_socket_for_the_bridge() {
  [ -n "${CLAUDE_CODE_MESSAGING_SOCKET:-}" ] && [ -n "${CLAUDE_CODE_MESSAGING_TOKEN:-}" ]
}

tell_claude_that_no_message_appears_by_itself() {
  printf '%s %s %s\n' \
    'Messages from other agents will not appear by themselves in this session: Claude Code gives it no messaging socket that estafette can use, which needs Claude Code 2.1.228 or newer, or 2.1.248 or newer on a third-party provider or where feature flags are not fetched.' \
    'If this Claude Code is older, tell the user to update it and to open a new session; if it is not, tell the user to type `/status`, which gives the reason under `Peer address`.' \
    'Meanwhile, call the estafette tool `inbox` to see what came.'
}

estafette_requires_a_network_name() {
  estafette help mcp 2>/dev/null | grep -qF '<NETWORK>'
}

case "$1" in
server)
  exec estafette mcp
  ;;
bridge)
  missing=$(missing_programs)
  if [ -n "$missing" ]; then
    give_claude_as_session_start_context "estafette is not installed (missing:$missing)"
  elif ! session_has_a_messaging_socket_for_the_bridge; then
    tell_claude_that_no_message_appears_by_itself
  else
    nohup estafette-bridge-claude run "$2" >/dev/null 2>&1 </dev/null &
  fi
  ;;
tell-of-an-older-estafette)
  if [ -z "$(missing_programs)" ] && estafette_requires_a_network_name; then
    give_claude_as_session_start_context 'estafette is installed but older than this plugin, whose server needs a newer one'
  fi
  ;;
esac
