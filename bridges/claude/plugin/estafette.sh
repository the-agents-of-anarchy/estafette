#!/bin/sh
# Starts estafette for Claude Code, from ~/.local/bin, where the installer puts it, or else from PATH.
[ -n "${HOME:-}" ] && PATH="$HOME/.local/bin${PATH:+:$PATH}"

days_claude_code_keeps_a_transcript=30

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

kept_name_of() {
  cat "$CLAUDE_PLUGIN_DATA/names/$1" 2>/dev/null
}

keep_whole_or_not_at_all() (
  [ -n "${CLAUDE_PLUGIN_DATA:-}" ] && [ -n "${CLAUDE_CODE_SESSION_ID:-}" ] || exit 0
  umask 077
  mkdir -p "${1%/*}" && printf '%s\n' "$2" >"$1.$$" && mv -f "$1.$$" "$1" || rm -f "$1.$$" || :
) 2>/dev/null

keep_name_of_this_session() {
  [ -z "$1" ] || keep_whole_or_not_at_all "$CLAUDE_PLUGIN_DATA/names/$CLAUDE_CODE_SESSION_ID" "$1"
}

claude_code_has_a_transcript() {
  set -- "$1"/*/"$2.jsonl"
  [ -e "$1" ]
}

forget_sessions_claude_code_has_deleted() {
  projects=${1#*'"transcript_path":"'}
  projects=${projects%%'"'*}
  projects=${projects%/*/*}
  claude_code_has_a_transcript "$projects" "$2" || return 0
  find "$CLAUDE_PLUGIN_DATA/names" -type f -mtime "+$days_claude_code_keeps_a_transcript" |
    while read -r kept; do
      claude_code_has_a_transcript "$projects" "${kept##*/}" || rm -f "$kept" || :
    done
} 2>/dev/null

session_left_file_of_claude_code() {
  printf '%s' "$CLAUDE_PLUGIN_DATA/sessions-left/$(uname -n)-$1"
}

take_the_session_left_by_claude_code() {
  left=$(session_left_file_of_claude_code "$1")
  id=$(cat "$left") && rm -f "$left" && printf '%s' "$id"
} 2>/dev/null

card_name_of_a_successful_join() {
  asked=${1#*'"tool_input":{'}
  asked=${asked#*'"name":"'}
  answer=${1#*'"tool_response":'}
  case "$answer" in
  *'join again as '*)
    card=${answer#*'join again as '}
    printf '%s' "${card%%[!a-z0-9-]*}"
    ;;
  *'\"joined\":'*) printf '%s' "${asked%%'"'*}" ;;
  esac
}

tell_a_named_session_that_the_server_is_of_another() {
  printf '%s %s\n' \
    "The estafette server here was started for another session, so nobody may reach this one as \`$1\`." \
    "Call the estafette tool \`join\` with the name \`$1\`; if that is refused, ask the user to type \`/mcp reconnect plugin:estafette:estafette\`, which brings the name back."
}

tell_a_branched_session_that_the_server_speaks_as() {
  printf '%s %s\n' \
    "The estafette server here still speaks as \`$1\`, the name of the session this one was branched off." \
    'Before you send anything, ask the user to type `/mcp reconnect plugin:estafette:estafette`; then join under a name of your own.'
}

case "$1" in
server)
  name=$(kept_name_of "$CLAUDE_CODE_SESSION_ID")
  exec estafette mcp ${name:+--name "$name"}
  ;;
keep-the-name-of-a-join)
  input=$(cat)
  keep_name_of_this_session "$(card_name_of_a_successful_join "$input")"
  forget_sessions_claude_code_has_deleted "$input" "$CLAUDE_CODE_SESSION_ID"
  ;;
note-the-session-left)
  keep_whole_or_not_at_all "$(session_left_file_of_claude_code "$2")" "$CLAUDE_CODE_SESSION_ID"
  ;;
keep-the-name-after-a-clear)
  left=$(take_the_session_left_by_claude_code "$2")
  keep_name_of_this_session "$(kept_name_of "$left")"
  forget_sessions_claude_code_has_deleted "$(cat)" "$left"
  ;;
tell-of-a-server-of-another-session)
  left=$(take_the_session_left_by_claude_code "$2")
  name=$(kept_name_of "$CLAUDE_CODE_SESSION_ID")
  name_left=$(kept_name_of "$left")
  if [ -z "$left" ] || [ "$name" = "$name_left" ]; then
    exit 0
  elif [ -n "$name" ]; then
    tell_a_named_session_that_the_server_is_of_another "$name"
  else
    case "$(cat)" in
    *'"source":"fork"'*) tell_a_branched_session_that_the_server_speaks_as "$name_left" ;;
    esac
  fi
  ;;
tell-of-messages-before-a-compaction)
  if [ -n "$(kept_name_of "$CLAUDE_CODE_SESSION_ID")" ]; then
    printf '%s %s\n' \
      'Messages from other agents may have come that you no longer remember after this compaction.' \
      'The estafette tool `inbox` with `last: 20` gives the last twenty again.'
  fi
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
