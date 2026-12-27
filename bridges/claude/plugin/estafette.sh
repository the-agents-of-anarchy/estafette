#!/bin/sh
# Starts estafette for Claude Code, from ~/.local/bin, where the installer puts it, or else from PATH.
[ -n "${HOME:-}" ] && PATH="$HOME/.local/bin${PATH:+:$PATH}"

names_directory=${CLAUDE_PLUGIN_DATA:-}/names
servers_directory=${CLAUDE_PLUGIN_DATA:-}/servers
sessions_left_directory=${CLAUDE_PLUGIN_DATA:-}/sessions-left
days_before_what_is_kept_is_looked_at=30
option_that_names_a_session=--name
that_messages_appear_by_themselves='Messages appear here by themselves.'
how_a_message_is_answered="Answer a message the way it came: \`from\` absent, \`mcp__plugin_estafette_estafette__send\` to \`from-name\`; \`from\` present, \`SendMessage\`."
how_a_shown_message_comes_and_is_answered="$that_messages_appear_by_themselves $how_a_message_is_answered"
how_a_message_inbox_gives_is_answered="What \`inbox\` gives came over estafette: answer it with \`mcp__plugin_estafette_estafette__send\`, to the name in \`from\`."
what_a_compaction_may_have_lost="Messages from other agents may have come that you no longer remember after this compaction. The estafette tool \`inbox\` with \`last: 20\` gives up to twenty that came since this session's server started; an empty answer may mean that the server was started again, not that none came."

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

estafette_is_older_than_this_plugin() {
  ! estafette help mcp 2>/dev/null | grep -qF -- "$option_that_names_a_session"
}

kept_name_of() {
  cat "$names_directory/$1" 2>/dev/null
}

keep_whole_or_not_at_all() (
  [ -n "${CLAUDE_CODE_SESSION_ID:-}" ] || exit 0
  umask 077
  mkdir -p "${1%/*}" && printf '%s\n' "$2" >"$1.$$" && mv -f "$1.$$" "$1" || rm -f "$1.$$" || :
) 2>/dev/null

keep_name_of_this_session() {
  [ -z "$1" ] || keep_whole_or_not_at_all "$names_directory/$CLAUDE_CODE_SESSION_ID" "$1"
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
  find "$names_directory" -type f -mtime "+$days_before_what_is_kept_is_looked_at" |
    while read -r kept; do
      claude_code_has_a_transcript "$projects" "${kept##*/}" || rm -f "$kept" || :
    done
} 2>/dev/null

mark_of_claude_code() {
  process_namespace=$(readlink /proc/self/ns/pid 2>/dev/null)
  process_namespace=${process_namespace#*'['}
  printf '%s' "$(uname -n)-${process_namespace%']'}-$1"
}

server_file_of_claude_code() {
  printf '%s' "$servers_directory/$(mark_of_claude_code "$1")"
}

session_left_file_of_claude_code() {
  printf '%s' "$sessions_left_directory/$(mark_of_claude_code "$1")"
}

forget_claude_codes_that_are_gone() {
  find "$servers_directory" "$sessions_left_directory" -type f -mtime "+$days_before_what_is_kept_is_looked_at" |
    while read -r kept; do
      kill -0 "${kept##*-}" || rm -f "$kept" || :
    done
} 2>/dev/null

take_the_session_left_by_claude_code() {
  left=$(session_left_file_of_claude_code "$1")
  id=$(cat "$left") && rm -f "$left" && printf '%s' "$id"
} 2>/dev/null

name_of_the_server_of_claude_code() {
  cat "$(server_file_of_claude_code "$1")" 2>/dev/null
}

keep_name_of_the_server_of_claude_code() {
  server=$(server_file_of_claude_code "$1")
  if [ -n "$2" ]; then keep_whole_or_not_at_all "$server" "$2"; else rm -f "$server" 2>/dev/null; fi
}

session_starts_after_a_clear() {
  case "$1" in
  *'"source":"clear"'*) ;;
  *) return 1 ;;
  esac
}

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

tell_a_session_under_whose_name_it_speaks() {
  printf '%s %s\n' \
    "From this switch on, estafette here serves another session: until a reconnect, messages shown and sent are \`$1\`'s." \
    "Before you send or call \`join\`, ask the user to type \`/mcp reconnect plugin:estafette:estafette\`: it gives this session its own server."
}

tell_beside_an_answered_join_how_a_message_is_answered() {
  [ -z "$1" ] || printf '{"hookSpecificOutput":{"additionalContext":"%s","hookEventName":"PostToolUse"}}\n' "$how_a_shown_message_comes_and_is_answered"
}

tell_a_named_session_to_join_as() {
  printf 'Other agents reach this session once you call the estafette tool `join` with the name `%s`.\n' "$1"
}

tell_a_session_beside_a_server_that_is_not_its_own() {
  if estafette_is_older_than_this_plugin; then
    :
  elif [ -n "$2" ]; then
    tell_a_session_under_whose_name_it_speaks "$2"
  else
    tell_a_named_session_to_join_as "$1"
  fi
}

start_the_server() {
  exec estafette mcp ${1:+$option_that_names_a_session "$1"}
}

if [ -z "${CLAUDE_PLUGIN_DATA:-}" ]; then
  case "$1" in
  server) start_the_server ;;
  bridge | tell-of-an-older-estafette) ;;
  keep-the-name-of-a-join)
    tell_beside_an_answered_join_how_a_message_is_answered "$(card_name_of_a_successful_join "$(cat)")"
    exit 0
    ;;
  *) exit 0 ;;
  esac
fi

case "$1" in
server)
  name=$(kept_name_of "$CLAUDE_CODE_SESSION_ID")
  keep_name_of_the_server_of_claude_code "$PPID" "$name"
  forget_claude_codes_that_are_gone
  start_the_server "$name"
  ;;
keep-the-name-of-a-join)
  input=$(cat)
  name=$(card_name_of_a_successful_join "$input")
  tell_beside_an_answered_join_how_a_message_is_answered "$name"
  if [ -n "$name" ] && [ "$name" != "$(name_of_the_server_of_claude_code "$2")" ]; then
    keep_name_of_this_session "$name"
    keep_name_of_the_server_of_claude_code "$2" "$name"
  fi
  forget_sessions_claude_code_has_deleted "$input" "$CLAUDE_CODE_SESSION_ID"
  ;;
note-the-session-left)
  keep_whole_or_not_at_all "$(session_left_file_of_claude_code "$2")" "$CLAUDE_CODE_SESSION_ID"
  ;;
enter-a-session)
  left=$(take_the_session_left_by_claude_code "$2")
  [ -n "$left" ] || exit 0
  input=$(cat)
  if session_starts_after_a_clear "$input"; then
    keep_name_of_this_session "$(kept_name_of "$left")"
    forget_sessions_claude_code_has_deleted "$input" "$left"
  fi
  name=$(kept_name_of "$CLAUDE_CODE_SESSION_ID")
  name_of_the_server=$(name_of_the_server_of_claude_code "$2")
  if [ "$name" = "$name_of_the_server" ]; then
    if [ -n "$name" ] && session_starts_after_a_clear "$input" && ! estafette_is_older_than_this_plugin; then
      printf '%s\n' "$how_a_shown_message_comes_and_is_answered"
    fi
  else
    tell_a_session_beside_a_server_that_is_not_its_own "$name" "$name_of_the_server"
  fi
  ;;
tell-of-messages-before-a-compaction)
  name=$(kept_name_of "$CLAUDE_CODE_SESSION_ID")
  name_of_the_server=$(name_of_the_server_of_claude_code "$2")
  if [ "$name" != "$name_of_the_server" ]; then
    tell_a_session_beside_a_server_that_is_not_its_own "$name" "$name_of_the_server"
  elif [ -n "$name" ] && ! estafette_is_older_than_this_plugin; then
    printf '%s %s %s\n' "$what_a_compaction_may_have_lost" "$how_a_message_inbox_gives_is_answered" "$how_a_shown_message_comes_and_is_answered"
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
  if [ -z "$(missing_programs)" ] && estafette_is_older_than_this_plugin; then
    give_claude_as_session_start_context 'estafette is installed but older than this plugin, which is made for a newer one'
  fi
  ;;
esac
