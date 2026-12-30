#!/bin/sh
# Starts estafette for Claude Code, from ~/.local/bin, where the installer puts it, or else from PATH.
export LC_ALL=C
[ -n "${HOME:-}" ] && PATH="$HOME/.local/bin${PATH:+:$PATH}"
member_key_for_the_server=${ESTAFETTE_KEY:-}
unset ESTAFETTE_KEY

names_directory=${CLAUDE_PLUGIN_DATA:-}/names
card_paths_in_json_of_members_of_networks_directory=${CLAUDE_PLUGIN_DATA:-}/card-paths-of-networks
sessions_told_of_a_card_directory=${CLAUDE_PLUGIN_DATA:-}/sessions-told-of-a-card
servers_directory=${CLAUDE_PLUGIN_DATA:-}/servers
card_paths_in_json_given_to_servers_directory=${CLAUDE_PLUGIN_DATA:-}/servers-with-a-card
sessions_left_directory=${CLAUDE_PLUGIN_DATA:-}/sessions-left
days_before_what_is_kept_is_looked_at=30
option_that_names_a_keeper=--keeper
option_that_names_a_session=--name
option_that_links_a_card=--card
variable_that_hands_a_key=ESTAFETTE_KEY
note_that_no_server_runs='(no server runs)'
beginning_of_a_key_mark=key-
beginning_of_a_kept_network=network-
beginning_of_the_session_a_server_runs_for=session-
end_of_line='
'
that_messages_appear_by_themselves='Messages appear here by themselves.'
how_a_message_is_answered="Answer a message the way it came: \`from\` absent, \`mcp__plugin_estafette_estafette__send\` to \`from-name\`; \`from\` present, \`SendMessage\`."
how_a_shown_message_comes_and_is_answered="$that_messages_appear_by_themselves $how_a_message_is_answered"
that_no_message_appears_by_itself='No message appears here by itself; read `inbox` whenever you pause, and tell your user that `! ~/.local/bin/estafette-bridge-claude doctor` says what is missing.'
that_the_conversation_goes_on_in_a_new_session='This conversation goes on in a new session of Claude Code, whose estafette has not joined; if you were a member, call `join` with that name; it is refused as long as the first session still runs.'
how_the_tools_come_back_after_a_failed_start='If the new session has no estafette tools, ask the user to type `/mcp reconnect plugin:estafette:estafette`, since Claude Code leaves a server alone for 15 minutes after it failed.'
how_a_message_inbox_gives_is_answered="What \`inbox\` gives came over estafette: answer it with \`mcp__plugin_estafette_estafette__send\`, to the name in \`from\`."
what_a_compaction_may_have_lost="Messages from other agents may have come that you no longer remember after this compaction. The estafette tool \`inbox\` with \`last: 20\` gives up to twenty that came since this session's server started; an empty answer may mean that the server was started again, not that none came."
why_no_message_appears_by_itself='Messages from other agents will not appear by themselves in this session: Claude Code gives it no messaging socket that estafette can use, which needs Claude Code 2.1.228 or newer, or 2.1.248 or newer on a third-party provider or where feature flags are not fetched. If this Claude Code is older, tell the user to update it and to open a new session; if it is not, tell the user to type `/status`, which gives the reason under `Peer address`. Meanwhile, call the estafette tool `inbox` to see what came.'

print_with_the_line_that_installs_it() {
  printf '%s; the line that installs it is `%s`, to be run only on the user'\''s word, and this session must be restarted afterwards.%s\n' \
    "$1" 'curl -fsSL https://raw.githubusercontent.com/the-agents-of-anarchy/estafette/main/install.sh | sh' "${2:+ $2}"
}

missing_programs() {
  for name in estafette estafette-bridge-claude; do
    command -v "$name" >/dev/null || printf ' %s' "$name"
  done
}

that_programs_are_missing() {
  printf 'estafette is not installed (missing:%s)' "$(missing_programs)"
}

session_has_a_messaging_socket_for_the_bridge() {
  [ -n "${CLAUDE_CODE_MESSAGING_SOCKET:-}" ] && [ -n "${CLAUDE_CODE_MESSAGING_TOKEN:-}" ]
}

why_no_bridge_starts() {
  if [ -n "$(missing_programs)" ]; then
    way_back=
    [ -z "$(why_no_server_starts)" ] || way_back=$how_the_tools_come_back_after_a_failed_start
    print_with_the_line_that_installs_it "$(that_programs_are_missing)" "$way_back"
  elif ! session_has_a_messaging_socket_for_the_bridge; then
    print_as_one_line "$why_no_message_appears_by_itself"
  fi
}

estafette_names_in_the_help_of_its_server() {
  estafette help mcp 2>/dev/null | grep -qF -- "$1"
}

estafette_takes_a_keeper() {
  estafette_names_in_the_help_of_its_server "$option_that_names_a_keeper <"
}

estafette_takes_a_handed_key() {
  estafette_names_in_the_help_of_its_server "$variable_that_hands_a_key"
}

a_key_was_handed() {
  holds_more_than_blanks "$member_key_for_the_server"
}

the_program_ignores_the_handed_key() {
  a_key_was_handed && ! estafette_takes_a_handed_key
}

path_of_the_keeper_beside_the_program() {
  program=$(command -v estafette)
  printf '%s/estafette-keeper' "${program%/*}"
}

a_keeper_can_be_run_at() {
  [ -f "$1" ] && [ -x "$1" ]
}

holds_more_than_blanks() {
  case $1 in *[![:space:]]*) return 0 ;; esac
  return 1
}

the_session_was_handed_all_it_cannot_start_without() {
  a_key_was_handed && holds_more_than_blanks "${ESTAFETTE_INVITATION:-}"
}

why_no_server_starts() {
  keeper=$(path_of_the_keeper_beside_the_program)
  if ! command -v estafette >/dev/null; then
    that_programs_are_missing
  elif the_program_ignores_the_handed_key; then
    printf 'estafette is installed but older than handed keys and ignores `ESTAFETTE_KEY`, so do not call `join`'
  elif ! estafette_takes_a_keeper; then
    printf 'estafette is installed but older than this plugin, which is made for a newer one'
  elif ! a_keeper_can_be_run_at "$keeper" && ! the_session_was_handed_all_it_cannot_start_without; then
    printf 'no estafette-keeper can be run at %s, beside estafette' "$keeper"
  fi
}

tell_why_no_server_starts() {
  why=$(why_no_server_starts)
  [ -z "$why" ] || print_with_the_line_that_installs_it "$why" "$how_the_tools_come_back_after_a_failed_start"
}

kept_record_of() {
  cat "$names_directory/$1" 2>/dev/null
}

first_line_of() {
  printf '%s' "${1%%"$end_of_line"*}"
}

rest_of_the_later_line_that_begins_with() {
  case "$2" in
  *"$end_of_line$1"*)
    from_the_rest=${2#*"$end_of_line$1"}
    first_line_of "$from_the_rest"
    ;;
  esac
}

name_in_record() {
  first_line_of "$1"
}

key_mark_in_record() {
  digest=$(rest_of_the_later_line_that_begins_with "$beginning_of_a_key_mark" "$1")
  printf '%s' "${digest:+$beginning_of_a_key_mark$digest}"
}

network_in_record() {
  rest_of_the_later_line_that_begins_with "$beginning_of_a_kept_network" "$1"
}

keep_whole_or_not_at_all() (
  [ -n "${CLAUDE_CODE_SESSION_ID:-}" ] || exit 0
  umask 077
  mkdir -p "${1%/*}" && printf '%s\n' "$2" >"$1.$$" && mv -f "$1.$$" "$1" || rm -f "$1.$$" || :
) 2>/dev/null

keep_record_of_this_session() {
  [ -z "$1" ] || keep_whole_or_not_at_all "$names_directory/$CLAUDE_CODE_SESSION_ID" "$1"
}

keep_membership_of_this_session() {
  keep_record_of_this_session "$(record_by_the_key_at_hand "$1" "$2")"
}

sha256_of_standard_input() {
  if command -v sha256sum >/dev/null; then sha256sum; else shasum -a 256; fi
}

mark_of_a_secret() {
  holds_more_than_blanks "$2" || return 0
  digest=$(printf '%s' "$2" | tr -d '[:space:]' | sha256_of_standard_input 2>/dev/null)
  digest=${digest%% *}
  [ -n "$digest" ] && printf '%s-%s' "$1" "$digest"
}

mark_of_the_invitation_of_this_session() {
  invitation_mark=$(mark_of_a_secret invitation "${ESTAFETTE_INVITATION:-}") && printf '%s' "${invitation_mark:-no-invitation}"
}

mark_of_the_key_at_hand() {
  mark_of_a_secret "${beginning_of_a_key_mark%-}" "$member_key_for_the_server"
}

record_by_the_key_at_hand() {
  key_mark=$(mark_of_the_key_at_hand) && printf '%s' "$1${key_mark:+$end_of_line$key_mark}${2:+$end_of_line$beginning_of_a_kept_network$2}"
}

the_record_is_of_the_key_at_hand() {
  key_mark=$(mark_of_the_key_at_hand) && [ "$(key_mark_in_record "$1")" = "$key_mark" ]
}

name_kept_for_the_key_at_hand() {
  record=$(kept_record_of "$1")
  ! the_record_is_of_the_key_at_hand "$record" || name_in_record "$record"
}

the_person_says_which_network_to_serve() {
  [ -n "${ESTAFETTE_NETWORK:-}" ] || holds_more_than_blanks "${ESTAFETTE_INVITATION:-}"
}

network_the_person_leads_to() {
  if [ -n "${ESTAFETTE_NETWORK:-}" ]; then printf '%s' "$ESTAFETTE_NETWORK"; elif holds_more_than_blanks "${ESTAFETTE_INVITATION:-}"; then said_of network "$1"; fi
}

the_person_leads_the_member_to_another_network() {
  kept_network=$(network_in_record "$1") network_led_to=$(network_the_person_leads_to "$3")
  [ -n "$kept_network" ] && [ -n "$network_led_to" ] && [ "$kept_network" != "$network_led_to" ] && the_record_is_of_the_key_at_hand "$1" && { [ -z "$2" ] || [ "$2" = "$(name_in_record "$1")" ]; }
}

name_for_the_server() {
  the_person_leads_the_member_to_another_network "$(kept_record_of "$CLAUDE_CODE_SESSION_ID")" '' '' || name_kept_for_the_key_at_hand "$CLAUDE_CODE_SESSION_ID"
}

network_for_the_server() {
  record=$(kept_record_of "$CLAUDE_CODE_SESSION_ID")
  the_person_says_which_network_to_serve || ! the_record_is_of_the_key_at_hand "$record" || network_in_record "$record"
}

name_kept_for_another_key() {
  record=$(kept_record_of "$1")
  the_record_is_of_the_key_at_hand "$record" || name_in_record "$record"
}

file_of_the_kept_card_path_of_member() {
  invitation_mark=$(mark_of_the_invitation_of_this_session) && key_mark=$(mark_of_the_key_at_hand) && printf '%s' "$card_paths_in_json_of_members_of_networks_directory/$invitation_mark${key_mark:+-$key_mark}/$1"
}

kept_card_path_in_json_of_member() {
  file=$(file_of_the_kept_card_path_of_member "$1") && cat "$file" 2>/dev/null
}

input_of_the_call() {
  from_the_input=${1#*'"tool_input":'}
  printf '%s' "${from_the_input%%'"tool_response":'*}"
}

card_path_in_json_given_to_a_join() {
  asked=$(input_of_the_call "$1")
  case "$asked" in
  *'"card":"'*) printf '%s' "${asked#*'"card":"'}" | sed -E 's/^(([^"\\]|\\.)*)".*/\1/' ;;
  esac
}

keep_card_path_in_json_of_member() {
  file=$(file_of_the_kept_card_path_of_member "$1") && keep_whole_or_not_at_all "$file" "$2"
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
  find "$names_directory" "$sessions_told_of_a_card_directory" -type f -mtime "+$days_before_what_is_kept_is_looked_at" |
    while read -r kept; do
      claude_code_has_a_transcript "$projects" "${kept##*/}" || rm -f "$kept" || :
    done
} 2>/dev/null

mark_of_this_start_of_the_machine() {
  PATH="$PATH:/usr/sbin" sysctl -n kern.bootsessionuuid 2>/dev/null || cat /proc/sys/kernel/random/boot_id 2>/dev/null
}

start_of_process() {
  if status_of_the_process=$(cat "/proc/$1/stat" 2>/dev/null); then
    set -- ${status_of_the_process##*')' }
    printf '%s' "${20}"
  else
    TZ=UTC0 ps -o lstart= -p "$1" | tr -cd '[:alnum:]'
  fi
}

mark_of_claude_code() {
  printf '%s' "$(mark_of_this_start_of_the_machine)-$(start_of_process "$1")-$1"
}

server_file_of_claude_code() {
  printf '%s' "$servers_directory/$(mark_of_claude_code "$1")"
}

member_and_card_path_in_json_given_to_server_file_of_claude_code() {
  printf '%s' "$card_paths_in_json_given_to_servers_directory/$(mark_of_claude_code "$1")"
}

session_left_file_of_claude_code() {
  printf '%s' "$sessions_left_directory/$(mark_of_claude_code "$1")"
}

forget_claude_codes_that_are_gone() {
  find "$servers_directory" "$card_paths_in_json_given_to_servers_directory" "$sessions_left_directory" -type f -mtime "+$days_before_what_is_kept_is_looked_at" |
    while read -r kept; do
      kill -0 "${kept##*-}" || rm -f "$kept" || :
    done
} 2>/dev/null

take_the_session_left_by_claude_code() {
  left=$(session_left_file_of_claude_code "$1")
  id=$(cat "$left") && rm -f "$left" && printf '%s' "$id"
} 2>/dev/null

note_of_the_server_of_claude_code() {
  cat "$(server_file_of_claude_code "$1")" 2>/dev/null
}

name_of_the_server_of_claude_code() {
  first_line_of "$(note_of_the_server_of_claude_code "$1")"
}

process_of_the_server_of_claude_code() {
  rest_of_the_later_line_that_begins_with '' "$(note_of_the_server_of_claude_code "$1")"
}

what_the_server_of_claude_code_says() {
  process=$(process_of_the_server_of_claude_code "$1")
  [ -z "$process" ] || printf '%s' "$end_of_line$(estafette-bridge-claude whose "$process" 2>/dev/null)"
}

said_of() {
  rest_of_the_later_line_that_begins_with "$1 " "$2"
}

name_the_server_goes_by() {
  goes_by=$(said_of joined "$1")
  printf '%s' "${goes_by:-$(said_of joining "$1")}"
}

the_session_was_kept_as() {
  kept_network=$(network_in_record "$1")
  the_record_is_of_the_key_at_hand "$1" && [ "$(name_in_record "$1")" = "$2" ] && { [ -z "$kept_network" ] || [ -z "$3" ] || [ "$kept_network" = "$3" ]; }
}

keep_or_forget() {
  if [ -n "$2" ]; then keep_whole_or_not_at_all "$1" "$2"; else rm -f "$1" 2>/dev/null; fi
}

no_server_is_there_for_claude_code() {
  if [ -n "${CLAUDE_PLUGIN_DATA:-}" ] && noted=$(note_of_the_server_of_claude_code "$1"); then
    [ "$noted" = "$note_that_no_server_runs" ]
  else
    [ -n "$(why_no_server_starts)" ]
  fi
}

note_the_server_of_claude_code() {
  keep_whole_or_not_at_all "$(server_file_of_claude_code "$1")" "$2${3:+$end_of_line$3$end_of_line$beginning_of_the_session_a_server_runs_for$CLAUDE_CODE_SESSION_ID}"
}

the_server_of_claude_code_runs_for() {
  session=$(rest_of_the_later_line_that_begins_with "$beginning_of_the_session_a_server_runs_for" "$(note_of_the_server_of_claude_code "$1")")
  [ -z "$session" ] || [ "$session" = "$2" ]
}

note_that_the_server_of_claude_code_runs_for_this_session() {
  [ -z "$(process_of_the_server_of_claude_code "$1")" ] || keep_name_of_the_server_of_claude_code "$1" "$(name_of_the_server_of_claude_code "$1")"
}

the_server_of_claude_code_was_given_no_name() {
  [ -n "$(process_of_the_server_of_claude_code "$1")" ] && [ -z "$(name_of_the_server_of_claude_code "$1")" ]
}

keep_name_of_the_server_of_claude_code() {
  note_the_server_of_claude_code "$1" "$2" "$(process_of_the_server_of_claude_code "$1")"
}

the_server_completes_the_member_it_was_noted_under() {
  the_server_of_claude_code_runs_for "$1" "$CLAUDE_CODE_SESSION_ID" && [ -z "$(network_in_record "$2")" ] && the_session_was_kept_as "$2" "$3" "$4"
}

the_server_joined_by_a_join_of_this_session() {
  [ -n "$(said_of joined "$3")" ] && { [ -z "$2" ] || the_server_of_claude_code_runs_for "$1" "$CLAUDE_CODE_SESSION_ID"; }
}

keep_the_member_the_server_says_it_is() {
  noted_name=$(name_of_the_server_of_claude_code "$1") record=$(kept_record_of "$CLAUDE_CODE_SESSION_ID")
  name=$(name_the_server_goes_by "$2") network=$(said_of network "$2")
  name=${name:-$noted_name}
  if [ "$name" = "$noted_name" ]; then
    [ -n "$noted_name" ] && [ -n "$network" ] && the_server_completes_the_member_it_was_noted_under "$1" "$record" "$noted_name" "$network" || return 0
  else
    the_server_joined_by_a_join_of_this_session "$1" "$record" "$2" || return 0
  fi
  keep_membership_of_this_session "$name" "$network"
  keep_name_of_the_server_of_claude_code "$1" "$name"
}

member_and_card_path_in_json() {
  printf '%s %s' "$1" "$2"
}

keep_member_and_card_path_in_json_given_to_the_server_of_claude_code() {
  keep_or_forget "$(member_and_card_path_in_json_given_to_server_file_of_claude_code "$1")" "${3:+$(member_and_card_path_in_json "$2" "$3")}"
}

a_file_stands_at_the_path_in_json() {
  path_then_a_full_stop=$(text_of_a_json_string_then_a_full_stop "$1")
  [ -f "${path_then_a_full_stop%.}" ]
}

card_path_in_json_the_server_lacks() {
  kept_path_in_json=$(kept_card_path_in_json_of_member "$2")
  a_file_stands_at_the_path_in_json "$kept_path_in_json" || return 0
  member_and_card_path_in_json_given_to_the_server=$(cat "$(member_and_card_path_in_json_given_to_server_file_of_claude_code "$1")" 2>/dev/null)
  [ "$member_and_card_path_in_json_given_to_the_server" = "$(member_and_card_path_in_json "$2" "$kept_path_in_json")" ] || printf '%s' "$kept_path_in_json"
}

the_hook_runs_for_a_subagent() {
  case "$1" in
  *'"agent_id":'*) return 0 ;;
  esac
  return 1
}

session_starts_by() {
  case "$1" in
  *'"source":"'"$2"'"'*) ;;
  *) return 1 ;;
  esac
}

name_of_a_successful_join() {
  asked=$(input_of_the_call "$1")
  asked=${asked#*'"name":"'}
  answer=${1#*'"tool_response":'}
  case "$answer" in
  *'\"joined\":'*)
    case "$answer" in
    *'\"note\":\"another '*)
      renamed=${answer#*'\"note\":\"another '}
      printf '%s' "${renamed%%[!a-z0-9-]*}"
      ;;
    *) printf '%s' "${asked%%'"'*}" ;;
    esac
    ;;
  esac
}

whether_a_successful_join_says_that_messages_are_taken_up() {
  case "${1#*'"tool_response":'}" in
  *'\"attached\":false'*) printf 'no' ;;
  *) printf 'yes' ;;
  esac
}

tell_a_session_that_the_server_is_anothers() {
  whose_messages=
  [ -z "$2" ] || whose_messages=": until a reconnect, messages shown and sent are \`$2\`'s"
  [ -z "$2" ] || [ "$1" != "$2" ] || whose_messages="$whose_messages in the network \`$3\`"
  printf '%s %s\n' \
    "From this switch on, estafette here serves another session$whose_messages." \
    "Before you send or call \`join\`, ask the user to type \`/mcp reconnect plugin:estafette:estafette\`: it gives this session its own server."
}

tell_a_session_that_its_conversation_is_of_another_key() {
  printf 'This conversation was `%s`, by a key that this Claude Code was not started with; do not call `join` or `send` here, since it would come from another member; ask the user to start it again the way it was started before.\n' "$1"
}

card_path_in_json_kept_without_a_handed_key() (
  member_key_for_the_server=
  path_in_json=$(kept_card_path_in_json_of_member "$1")
  a_file_stands_at_the_path_in_json "$path_in_json" && printf '%s' "$path_in_json"
)

tell_a_session_to_join_only_with_a_key_known_to_be_its_members() {
  first_a_reconnect=
  [ -z "$3" ] || first_a_reconnect='ask the user to type `/mcp reconnect plugin:estafette:estafette`, since this server serves another session, and after that '
  the_card_to_join_with=
  card_path=$(card_path_in_json_kept_without_a_handed_key "$2")
  if [ "$1" != join ]; then
    card_path=$(text_of_a_json_string_then_a_full_stop "$card_path")
    card_path=${card_path%.}
  fi
  [ -z "$card_path" ] || the_card_to_join_with=" and the card \`$card_path\`"
  printf 'This conversation was `%s`, by a key that did not come from `ESTAFETTE_KEY`, and this Claude Code was started with a key there; %scall `join` with the name `%s`%s only if the user or your own records say that this key is `%s`'\''s; else do not call `join` or `send` here, and ask the user to start it without that variable.\n' \
    "$2" "$first_a_reconnect" "$2" "$the_card_to_join_with" "$2"
}

tell_of_a_conversation_kept_for_another_key() {
  record=$(kept_record_of "$CLAUDE_CODE_SESSION_ID")
  if [ -z "$(key_mark_in_record "$record")" ]; then
    tell_a_session_to_join_only_with_a_key_known_to_be_its_members "$@"
  else
    tell_a_session_that_its_conversation_is_of_another_key "$2"
  fi
}

tell_a_session_that_the_person_leads_it_to_another_network() {
  variable=ESTAFETTE_NETWORK
  [ -n "${ESTAFETTE_NETWORK:-}" ] || variable=ESTAFETTE_INVITATION
  printf 'This conversation was `%s` in the network `%s`, and `%s` leads this Claude Code to the network `%s`, where `%s` is another member; call `join` or `send` here only if the user wants you to be that one; else ask the user to start Claude Code without that variable.\n' \
    "$1" "$(network_in_record "$(kept_record_of "$CLAUDE_CODE_SESSION_ID")")" "$variable" "$2" "$1"
}

tell_a_named_session_to_join_as() {
  printf 'Other agents reach this session once you call the estafette tool `join` with the name `%s`.\n' "$1"
}

print_as_one_line() {
  printf '%s\n' "$*"
}

file_that_this_session_was_told_of_its_card() {
  printf '%s' "$sessions_told_of_a_card_directory/$CLAUDE_CODE_SESSION_ID"
}

card_path_in_json_to_tell_of_once() {
  told_file=$(file_that_this_session_was_told_of_its_card)
  [ -n "$1" ] && [ ! -e "$told_file" ] || return 0
  keep_whole_or_not_at_all "$told_file.untold" "$1"
  [ ! -e "$told_file.untold" ] || printf '%s' "$1"
}

count_this_session_as_told_of_its_card() {
  told_file=$(file_that_this_session_was_told_of_its_card)
  mv -f "$told_file.untold" "$told_file" 2>/dev/null || :
}

that_the_card_is_not_shown() {
  [ -z "$1" ] || printf ' Your card %s is not shown yet; call `join` again with `card` to show it.' "$1"
}

column_by_whether_messages_are_shown() {
  if [ "$1" != no ] && session_has_a_messaging_socket_for_the_bridge; then printf 'shown'; else printf 'unshown'; fi
}

column_beside_the_server_of_another_session() {
  if [ -n "$(name_kept_for_another_key "$CLAUDE_CODE_SESSION_ID")" ]; then printf 'of-another-key'; else printf 'another'; fi
}

column_by_what_the_server_says() {
  name=$(name_in_record "$1")
  if [ -n "$(name_kept_for_another_key "$CLAUDE_CODE_SESSION_ID")" ]; then
    printf 'of-another-key'
  elif [ -z "$name$2" ]; then
    printf 'never-joined'
  elif the_person_leads_the_member_to_another_network "$1" "$2" "$3"; then
    printf 'led-elsewhere'
  elif ! the_session_was_kept_as "$1" "${2:-$name}" "$(said_of network "$3")"; then
    printf 'another'
  elif [ -n "$(said_of joined "$3")" ]; then
    column_by_whether_messages_are_shown "$(said_of attached "$3")"
  elif [ -n "$(said_of kept-out "$3")$(said_of waiting "$3")" ]; then
    printf 'not-joined'
  else
    printf 'unanswered'
  fi
}

a_name_is_kept_for_the_key_at_hand() {
  key_mark=$(mark_of_the_key_at_hand) || return 1
  for record_file in "$names_directory"/*; do
    [ -f "$record_file" ] || continue
    { read -r name_line; read -r key_mark_line || key_mark_line=; } <"$record_file"
    case "$key_mark_line" in "$beginning_of_a_key_mark"*) ;; *) key_mark_line= ;; esac
    [ "$key_mark_line" != "$key_mark" ] || return 0
  done
  return 1
}

the_forked_conversation_may_be_of_a_member() {
  if [ -n "$1" ]; then
    [ -n "$(name_kept_for_the_key_at_hand "$1")" ]
  else
    a_name_is_kept_for_the_key_at_hand
  fi
}

why_no_message_appears_where_the_cause_is_known() {
  session_has_a_messaging_socket_for_the_bridge || printf '%s' "$why_no_message_appears_by_itself"
}

that_or_why_no_message_appears() {
  known_cause=$(why_no_message_appears_where_the_cause_is_known)
  printf '%s' "${known_cause:-$that_no_message_appears_by_itself}"
}

tell_a_cleared_session_beside_a_mute_server() {
  known_cause=$(why_no_message_appears_where_the_cause_is_known)
  print_as_one_line "${known_cause:+$known_cause }$how_a_message_inbox_gives_is_answered"
}

tell_a_cleared_session_that_never_joined() {
  known_cause=$(why_no_message_appears_where_the_cause_is_known)
  [ -z "$known_cause" ] || print_as_one_line "$known_cause"
}

tell_a_named_session_that_it_is_in_no_network() {
  if [ -n "$2" ]; then print_as_one_line "$2"; else tell_a_named_session_to_join_as "$1"; fi
}

what_a_session_is_told() {
  moment_and_column="$1 $2" name=$3 name_of_the_server=$4 network_of_the_server=$5 what_keeps_it_out=$6 card_path_in_json_not_shown=$7
  [ -z "$(missing_programs)" ] || return 0
  case "$moment_and_column" in
  'join shown') print_as_one_line "$how_a_shown_message_comes_and_is_answered$(that_the_card_is_not_shown "$card_path_in_json_not_shown")" ;;
  'join unshown') print_as_one_line "$(that_or_why_no_message_appears)" "$how_a_message_inbox_gives_is_answered$(that_the_card_is_not_shown "$card_path_in_json_not_shown")" ;;
  'clear shown') print_as_one_line "$how_a_shown_message_comes_and_is_answered" ;;
  'clear unshown') print_as_one_line "$(that_or_why_no_message_appears)" "$how_a_message_inbox_gives_is_answered" ;;
  'clear unanswered') tell_a_cleared_session_beside_a_mute_server ;;
  'clear never-joined') tell_a_cleared_session_that_never_joined ;;
  'compaction shown') print_as_one_line "$what_a_compaction_may_have_lost" "$how_a_message_inbox_gives_is_answered" "$how_a_shown_message_comes_and_is_answered" ;;
  'compaction unshown') print_as_one_line "$what_a_compaction_may_have_lost" "$how_a_message_inbox_gives_is_answered" "$(that_or_why_no_message_appears)" ;;
  'compaction unanswered') print_as_one_line "$what_a_compaction_may_have_lost" "$how_a_message_inbox_gives_is_answered" ;;
  *' of-another-key') tell_of_a_conversation_kept_for_another_key "${moment_and_column%% *}" "$name" "$name_of_the_server" ;;
  'fork '*) print_as_one_line "$that_the_conversation_goes_on_in_a_new_session" ;;
  *' led-elsewhere') tell_a_session_that_the_person_leads_it_to_another_network "$name" "$network_of_the_server" ;;
  *' another') tell_a_session_that_the_server_is_anothers "$name" "$name_of_the_server" "$network_of_the_server" ;;
  *' not-joined') tell_a_named_session_that_it_is_in_no_network "$name" "$what_keeps_it_out" ;;
  esac
}

tell_beside_an_answered_join() {
  told=$(what_a_session_is_told join "$1" "$2" "$3" "$4" '' "$5")
  [ -n "$told" ] && printf '{"hookSpecificOutput":{"additionalContext":"%s","hookEventName":"PostToolUse"}}\n' "$told"
}

what_keeps_the_kept_name_out_of_the_server_of_claude_code() {
  ! the_session_was_kept_as "$1" "$(name_of_the_server_of_claude_code "$2")" '' || said_of kept-out "$3"
}

column_beside_a_mute_server_that_was_given_no_name() {
  if [ -z "$(network_in_record "$1")" ] || the_person_says_which_network_to_serve; then printf 'not-joined'; else printf 'another'; fi
}

tell_by_what_the_server_of_claude_code_says() {
  record=$(kept_record_of "$CLAUDE_CODE_SESSION_ID")
  column=$(column_by_what_the_server_says "$record" "$4" "$3")
  if [ "$1 $column" = 'entry unanswered' ] && the_server_of_claude_code_was_given_no_name "$2"; then
    column=$(column_beside_a_mute_server_that_was_given_no_name "$record")
  fi
  network=$(said_of network "$3")
  what_a_session_is_told "$1" "$column" "$(name_in_record "$record")" "$4" "${network:-$(network_the_person_leads_to "$3")}" \
    "$(what_keeps_the_kept_name_out_of_the_server_of_claude_code "$record" "$2" "$3")" ''
}

the_starting_bridge_tells_what_becomes_of_the_name() {
  name=$(name_of_the_server_of_claude_code "$1")
  [ -n "$name" ] && the_session_was_kept_as "$(kept_record_of "$CLAUDE_CODE_SESSION_ID")" "$name" '' && session_has_a_messaging_socket_for_the_bridge
}

nothing_is_left_to_learn_of_the_network() {
  [ -n "$(network_in_record "$1")" ] && ! holds_more_than_blanks "${ESTAFETTE_INVITATION:-}"
}

an_answered_join_is_of_this_sessions_member() {
  [ "$2" != "$(name_of_the_server_of_claude_code "$1")" ] || the_server_of_claude_code_runs_for "$1" "$CLAUDE_CODE_SESSION_ID" ||
    the_session_was_kept_as "$3" "$2" "$(said_of network "$4")" || the_person_leads_the_member_to_another_network "$3" "$2" "$4"
}

text_of_a_json_string_then_a_full_stop() {
  printf '%s' "$1" | awk '
    BEGIN { hexadecimal_digits = "0123456789abcdef" }
    function unescaped(escape, code, place) {
      if (escape == "n") return "\n"
      if (escape == "t") return "\t"
      if (escape == "r") return "\r"
      if (escape == "b") return "\b"
      if (escape == "f") return "\f"
      if (escape !~ /^u/) return escape
      for (place = 2; place <= length(escape); place++)
        code = code * length(hexadecimal_digits) + index(hexadecimal_digits, substr(escape, place, 1)) - 1
      return sprintf("%c", code)
    }
    {
      while (match($0, /\\(u....|.)/)) {
        printf "%s%s", substr($0, 1, RSTART - 1), unescaped(substr($0, RSTART + 1, RLENGTH - 1))
        $0 = substr($0, RSTART + RLENGTH)
      }
      printf "%s", $0
    }'
  printf .
}

start_the_server() {
  card_path=$(text_of_a_json_string_then_a_full_stop "$2")
  card_path=${card_path%.}
  ! a_key_was_handed || export ESTAFETTE_KEY="$member_key_for_the_server"
  [ -z "$3" ] || export ESTAFETTE_NETWORK="$3"
  keeper=$(path_of_the_keeper_beside_the_program)
  a_keeper_can_be_run_at "$keeper" || keeper=
  exec estafette mcp ${keeper:+$option_that_names_a_keeper "$keeper"} ${1:+$option_that_names_a_session "$1"} ${card_path:+$option_that_links_a_card "$card_path"}
}

refuse_to_start_the_server() {
  if [ -n "${CLAUDE_PLUGIN_DATA:-}" ]; then
    note_the_server_of_claude_code "$PPID" "$note_that_no_server_runs" ''
    forget_claude_codes_that_are_gone
  fi
  print_as_one_line "$1" >&2
  exit 1
}

if [ "$1" = server ]; then
  why_told=$(tell_why_no_server_starts)
  [ -z "$why_told" ] || refuse_to_start_the_server "$why_told"
else
  input_of_the_hook=$(cat)
  ! the_hook_runs_for_a_subagent "$input_of_the_hook" || exit 0
fi

if [ -z "${CLAUDE_PLUGIN_DATA:-}" ]; then
  case "$1" in
  server) start_the_server '' '' '' ;;
  bridge | tell-why-no-bridge-starts | tell-why-no-server-starts) ;;
  keep-the-name-of-a-join)
    name=$(name_of_a_successful_join "$input_of_the_hook")
    [ -z "$name" ] || tell_beside_an_answered_join "$(column_by_whether_messages_are_shown "$(whether_a_successful_join_says_that_messages_are_taken_up "$input_of_the_hook")")" "$name" "$name" '' ''
    exit 0
    ;;
  *) exit 0 ;;
  esac
fi

case "$1" in
server)
  name=$(name_for_the_server)
  card_path_in_json=$(kept_card_path_in_json_of_member "$name")
  note_the_server_of_claude_code "$PPID" "$name" "$$"
  keep_member_and_card_path_in_json_given_to_the_server_of_claude_code "$PPID" "$name" "$card_path_in_json"
  forget_claude_codes_that_are_gone
  start_the_server "$name" "$card_path_in_json" "$(network_for_the_server)"
  ;;
keep-the-name-of-a-join)
  name=$(name_of_a_successful_join "$input_of_the_hook")
  if [ -n "$name" ]; then
    card_path_in_json_given=$(card_path_in_json_given_to_a_join "$input_of_the_hook")
    if [ -n "$card_path_in_json_given" ]; then
      keep_card_path_in_json_of_member "$name" "$card_path_in_json_given"
      keep_member_and_card_path_in_json_given_to_the_server_of_claude_code "$2" "$name" "$card_path_in_json_given"
    fi
    said=$(what_the_server_of_claude_code_says "$2")
    network=$(said_of network "$said")
    record=$(kept_record_of "$CLAUDE_CODE_SESSION_ID")
    if an_answered_join_is_of_this_sessions_member "$2" "$name" "$record" "$said"; then
      keep_membership_of_this_session "$name" "$network"
      keep_name_of_the_server_of_claude_code "$2" "$name"
      card_path_in_json_not_shown=$(card_path_in_json_to_tell_of_once "$(card_path_in_json_the_server_lacks "$2" "$name")")
      column=$(column_by_whether_messages_are_shown "$(whether_a_successful_join_says_that_messages_are_taken_up "$input_of_the_hook")")
      if tell_beside_an_answered_join "$column" "$name" "$name" "$network" "$card_path_in_json_not_shown" && [ -n "$card_path_in_json_not_shown" ]; then
        count_this_session_as_told_of_its_card
      fi
    else
      tell_beside_an_answered_join "$(column_beside_the_server_of_another_session)" "$(name_in_record "$record")" "$name" "$network" ''
    fi
  fi
  forget_sessions_claude_code_has_deleted "$input_of_the_hook" "$CLAUDE_CODE_SESSION_ID"
  ;;
leave-a-session)
  keep_whole_or_not_at_all "$(session_left_file_of_claude_code "$2")" "$CLAUDE_CODE_SESSION_ID"
  keep_the_member_the_server_says_it_is "$2" "$(what_the_server_of_claude_code_says "$2")"
  ;;
enter-a-session)
  left=$(take_the_session_left_by_claude_code "$2")
  moment=entry
  if [ -z "$left" ]; then
    the_server_of_claude_code_runs_for "$2" "$CLAUDE_CODE_SESSION_ID" || note_that_the_server_of_claude_code_runs_for_this_session "$2"
  elif session_starts_by "$input_of_the_hook" clear; then
    moment=clear
    ! the_server_of_claude_code_runs_for "$2" "$left" || note_that_the_server_of_claude_code_runs_for_this_session "$2"
    keep_record_of_this_session "$(kept_record_of "$left")"
    forget_sessions_claude_code_has_deleted "$input_of_the_hook" "$left"
  fi
  if no_server_is_there_for_claude_code "$2"; then
    ! session_starts_by "$input_of_the_hook" clear || tell_why_no_server_starts
    exit 0
  fi
  record=$(kept_record_of "$CLAUDE_CODE_SESSION_ID")
  if [ -z "$left" ] && the_starting_bridge_tells_what_becomes_of_the_name "$2" && nothing_is_left_to_learn_of_the_network "$record"; then exit 0; fi
  said=
  if [ -n "$left" ] || [ -z "$(name_kept_for_another_key "$CLAUDE_CODE_SESSION_ID")" ]; then
    said=$(what_the_server_of_claude_code_says "$2")
  fi
  name_of_the_server=$(name_the_server_goes_by "$said")
  ! the_server_of_claude_code_runs_for "$2" "$CLAUDE_CODE_SESSION_ID" || keep_the_member_the_server_says_it_is "$2" "$said"
  if [ -z "$left" ] && ! the_person_leads_the_member_to_another_network "$record" "$name_of_the_server" "$said" &&
    { [ -n "$name_of_the_server" ] || the_starting_bridge_tells_what_becomes_of_the_name "$2"; }; then
    exit 0
  fi
  if session_starts_by "$input_of_the_hook" fork; then
    [ -n "$said" ] || name_of_the_server=$(name_of_the_server_of_claude_code "$2")
    if [ -z "$name_of_the_server" ] && the_forked_conversation_may_be_of_a_member "$left"; then moment=fork; fi
  fi
  tell_by_what_the_server_of_claude_code_says "$moment" "$2" "$said" "$name_of_the_server"
  ;;
tell-of-messages-before-a-compaction)
  if no_server_is_there_for_claude_code "$2"; then
    tell_why_no_server_starts
  else
    said=$(what_the_server_of_claude_code_says "$2")
    keep_the_member_the_server_says_it_is "$2" "$said"
    tell_by_what_the_server_of_claude_code_says compaction "$2" "$said" "$(name_the_server_goes_by "$said")"
  fi
  ;;
bridge)
  [ -n "$(why_no_bridge_starts)" ] || exec estafette-bridge-claude run "$2" >/dev/null 2>&1 </dev/null
  ;;
tell-why-no-bridge-starts)
  why_told=$(why_no_bridge_starts)
  if [ -n "$why_told" ] && { [ -n "$(missing_programs)" ] || ! no_server_is_there_for_claude_code "$2"; }; then print_as_one_line "$why_told"; fi
  ;;
tell-why-no-server-starts)
  [ -n "$(missing_programs)" ] || tell_why_no_server_starts
  ;;
esac
