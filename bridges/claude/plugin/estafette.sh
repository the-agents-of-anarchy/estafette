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
cards_an_older_plugin_kept_of_servers_directory=${CLAUDE_PLUGIN_DATA:-}/servers-with-a-card
sessions_left_directory=${CLAUDE_PLUGIN_DATA:-}/sessions-left
days_before_what_is_kept_is_looked_at=30
option_that_names_a_keeper=--keeper
option_that_names_a_session=--name
option_that_links_a_card=--card
variable_that_hands_a_key=ESTAFETTE_KEY
note_that_no_server_runs='(no server runs)'
beginning_of_a_key_mark=key-
beginning_of_a_kept_network=network-
beginning_of_an_invitation_mark=invitation-
beginning_of_a_network_mark=mark-
beginning_of_the_session_a_server_runs_for=session-
beginning_of_an_outcome=outcome-
beginning_of_a_given_card=card-
beginning_of_whether_a_keeper_was_given=keeper-
as_nobody=nobody
as_the_kept_member=as-kept
kept_by_another_key=of-another-key
led_to_another_network=led-elsewhere
end_of_line='
'
that_messages_appear_by_themselves='Messages appear here by themselves.'
how_a_message_is_answered="Answer a message the way it came: \`from\` absent, \`mcp__plugin_estafette_estafette__send\` to \`from-name\`; \`from\` present, \`SendMessage\`."
how_a_shown_message_comes_and_is_answered="$that_messages_appear_by_themselves $how_a_message_is_answered"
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

keeper_for_a_server_that_starts_now() {
  keeper=$(path_of_the_keeper_beside_the_program)
  ! a_keeper_can_be_run_at "$keeper" || printf '%s' "$keeper"
}

network_named_beside_the_keeper() {
  [ -z "$1" ] || printf '%s' "${ESTAFETTE_NETWORK:-}"
}

network_named_to_a_server_that_starts_now() {
  network_named_beside_the_keeper "$(keeper_for_a_server_that_starts_now)"
}

network_named_to_the_server_in_note() {
  case $(whether_a_keeper_was_given_in_note "$1") in
  yes) network_named_beside_the_keeper yes ;;
  no) network_named_beside_the_keeper '' ;;
  *) network_named_to_a_server_that_starts_now ;;
  esac
}

holds_more_than_blanks() {
  case $1 in *[![:space:]]*) return 0 ;; esac
  return 1
}

the_session_was_handed_all_it_cannot_start_without() {
  a_key_was_handed && an_invitation_is_at_hand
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

name_in() {
  first_line_of "$1"
}

mark_in_record() {
  digest=$(rest_of_the_later_line_that_begins_with "$1" "$2")
  printf '%s' "${digest:+$1$digest}"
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

sha256_of_standard_input() {
  if command -v sha256sum >/dev/null; then sha256sum; else shasum -a 256; fi
}

mark_of_a_secret() {
  holds_more_than_blanks "$2" || return 0
  digest=$(printf '%s' "$2" | tr -d '[:space:]' | sha256_of_standard_input 2>/dev/null)
  digest=${digest%% *}
  [ -n "$digest" ] && printf '%s' "$1$digest"
}

an_invitation_is_at_hand() {
  holds_more_than_blanks "${ESTAFETTE_INVITATION:-}"
}

network_mark_kept_beside_the_invitation_of_mark() {
  awk -v invitation_mark="$1" -v beginning_of_a_network_mark="$beginning_of_a_network_mark" '
    the_line_before_is_that_mark && FNR > 1 && index($0, beginning_of_a_network_mark) == 1 {
      print substr($0, length(beginning_of_a_network_mark) + 1)
      exit
    }
    { the_line_before_is_that_mark = FNR > 1 && $0 == invitation_mark }' "$names_directory"/* 2>/dev/null
}

record_lines_on_the_invitation_at_hand() {
  an_invitation_is_at_hand || return 0
  invitation_mark=$(mark_of_a_secret "$beginning_of_an_invitation_mark" "$ESTAFETTE_INVITATION") || return 0
  network_mark=$(estafette show-network-mark 2>/dev/null </dev/null) || network_mark=$(network_mark_kept_beside_the_invitation_of_mark "$invitation_mark")
  printf '%s' "$end_of_line$invitation_mark${network_mark:+$end_of_line$beginning_of_a_network_mark$network_mark}"
}

mark_of_the_invitation_at_hand() {
  ! an_invitation_is_at_hand || [ -n "$known_of_the_invitation_at_hand" ] || return 1
  mark_in_record "$beginning_of_an_invitation_mark" "$known_of_the_invitation_at_hand"
}

mark_of_the_network_at_hand() {
  mark_in_record "$beginning_of_a_network_mark" "$known_of_the_invitation_at_hand"
}

mark_of_the_key_at_hand() {
  mark_of_a_secret "$beginning_of_a_key_mark" "$member_key_for_the_server"
}

record_by_the_key_and_the_invitation_at_hand() {
  key_mark=$(mark_of_the_key_at_hand) && mark_of_the_invitation_at_hand >/dev/null &&
    printf '%s' "$1${key_mark:+$end_of_line$key_mark}${2:+$end_of_line$beginning_of_a_kept_network$2}$known_of_the_invitation_at_hand"
}

the_record_is_of_the_key_at_hand() {
  key_mark=$(mark_of_the_key_at_hand) && [ "$(mark_in_record "$beginning_of_a_key_mark" "$1")" = "$key_mark" ]
}

the_person_says_which_network_to_serve() {
  [ -n "$1" ] || an_invitation_is_at_hand
}

the_invitation_at_hand_leads_to_the_network_in_record() {
  kept_network_mark=$(mark_in_record "$beginning_of_a_network_mark" "$1") network_mark=$(mark_of_the_network_at_hand)
  if [ -n "$kept_network_mark" ] && [ -n "$network_mark" ]; then
    [ "$kept_network_mark" = "$network_mark" ]
  else
    invitation_mark=$(mark_of_the_invitation_at_hand) && [ "$(mark_in_record "$beginning_of_an_invitation_mark" "$1")" = "$invitation_mark" ]
  fi
}

give_the_record_of_this_session_the_network_mark_it_lacks() {
  record=$(kept_record_of "$CLAUDE_CODE_SESSION_ID") network_mark=$(mark_of_the_network_at_hand)
  [ -n "$network_mark" ] && [ -z "$(mark_in_record "$beginning_of_a_network_mark" "$record")" ] &&
    the_record_is_of_the_key_at_hand "$record" && the_invitation_at_hand_leads_to_the_network_in_record "$record" || return 0
  keep_record_of_this_session "$record$end_of_line$network_mark"
}

the_person_leaves_the_member_in_its_network() {
  kept_network=$(network_in_record "$1") kept_invitation_mark=$(mark_in_record "$beginning_of_an_invitation_mark" "$1")
  if [ -z "$kept_network$kept_invitation_mark" ] || { [ -n "$kept_network" ] && ! the_person_says_which_network_to_serve "$2"; }; then
    return 0
  elif [ -n "$kept_network" ] && [ -n "$2" ]; then
    [ "$kept_network" = "$2" ]
  else
    the_invitation_at_hand_leads_to_the_network_in_record "$1"
  fi
}

outcome_for_the_kept_member() {
  if [ -z "$(name_in "$1")" ]; then
    printf '%s' "$as_nobody"
  elif ! the_record_is_of_the_key_at_hand "$1"; then
    printf '%s' "$kept_by_another_key"
  elif ! the_person_leaves_the_member_in_its_network "$1" "$2"; then
    printf '%s' "$led_to_another_network"
  else
    printf '%s' "$as_the_kept_member"
  fi
}

files_of_the_card_path_of_member_best_first() {
  key_mark=$(mark_of_the_key_at_hand) && invitation_mark=$(mark_of_the_invitation_at_hand) || return 1
  for network_known_by in "${2:+$beginning_of_a_kept_network$2}" "$(mark_of_the_network_at_hand)" "${invitation_mark:-no-invitation}"; do
    [ -z "$network_known_by" ] || printf '%s\n' "$card_paths_in_json_of_members_of_networks_directory/$network_known_by${key_mark:+-$key_mark}/$1"
  done
}

kept_card_path_in_json_of_member() {
  files_of_the_card_path_of_member_best_first "$1" "$2" | while read -r file; do
    cat "$file" 2>/dev/null && break
  done
}

keep_card_path_in_json_of_member() {
  files=$(files_of_the_card_path_of_member_best_first "$1" "$2") || return 0
  best_file=$(first_line_of "$files")
  keep_whole_or_not_at_all "$best_file" "$3"
  [ ! -e "$best_file" ] || printf '%s\n' "$files" | while read -r file; do
    [ "$file" = "$best_file" ] || rm -f "$file"
  done
}

move_card_path_in_json_of_member_to_its_best_file() {
  [ -z "$3" ] || [ -e "$(first_line_of "$(files_of_the_card_path_of_member_best_first "$1" "$2")")" ] || keep_card_path_in_json_of_member "$1" "$2" "$3"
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

session_left_file_of_claude_code() {
  printf '%s' "$sessions_left_directory/$(mark_of_claude_code "$1")"
}

forget_claude_codes_that_are_gone() {
  find "$servers_directory" "$cards_an_older_plugin_kept_of_servers_directory" "$sessions_left_directory" -type f -mtime "+$days_before_what_is_kept_is_looked_at" |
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

process_in_note() {
  rest_of_the_later_line_that_begins_with '' "$1"
}

card_path_in_json_in_note() {
  rest_of_the_later_line_that_begins_with "$beginning_of_a_given_card" "$1"
}

whether_a_keeper_was_given_in_note() {
  rest_of_the_later_line_that_begins_with "$beginning_of_whether_a_keeper_was_given" "$1"
}

what_the_server_says() {
  process=$(process_in_note "$1")
  [ -z "$process" ] || printf '%s' "$end_of_line$(estafette-bridge-claude whose "$process" 2>/dev/null)"
}

said_of() {
  rest_of_the_later_line_that_begins_with "$1 " "$2"
}

name_the_server_goes_by() {
  goes_by=$(said_of joined "$1")
  printf '%s' "${goes_by:-$(said_of joining "$1")}"
}

no_server_is_there_for_claude_code() {
  if [ -n "${CLAUDE_PLUGIN_DATA:-}" ] && noted=$(note_of_the_server_of_claude_code "$1"); then
    [ "$noted" = "$note_that_no_server_runs" ]
  else
    [ -n "$(why_no_server_starts)" ]
  fi
}

text_of_a_note() {
  printf '%s' "$1$end_of_line$2$end_of_line$beginning_of_the_session_a_server_runs_for$CLAUDE_CODE_SESSION_ID$end_of_line$beginning_of_an_outcome$3${4:+$end_of_line$beginning_of_a_given_card$4}${5:+$end_of_line$beginning_of_whether_a_keeper_was_given$5}"
}

note_the_server_of_claude_code() {
  keep_whole_or_not_at_all "$(server_file_of_claude_code "$1")" "$(text_of_a_note "$2" "$3" "$4" "$5" "$6")"
}

the_server_runs_for() {
  session=$(rest_of_the_later_line_that_begins_with "$beginning_of_the_session_a_server_runs_for" "$1")
  [ -z "$session" ] || [ "$session" = "$2" ]
}

the_server_was_given_no_name() {
  [ -n "$(process_in_note "$1")" ] && [ -z "$(name_in "$1")" ]
}

outcome_for_this_session() {
  outcome=$(rest_of_the_later_line_that_begins_with "$beginning_of_an_outcome" "$1")
  if [ -n "$outcome" ] && the_server_runs_for "$1" "$CLAUDE_CODE_SESSION_ID"; then
    printf '%s' "$outcome"
  else
    outcome_for_the_kept_member "$2" "$(network_named_to_the_server_in_note "$1")"
  fi
}

the_server_names_another_network() {
  kept_network=$(network_in_record "$1") network=$(said_of network "$2")
  [ -n "$kept_network" ] && [ -n "$network" ] && [ "$network" != "$kept_network" ]
}

the_server_was_never_told_the_kept_network() {
  [ -n "$(network_in_record "$1")" ] && ! the_person_says_which_network_to_serve "$(network_named_to_the_server_in_note "$2")" && ! the_server_runs_for "$2" "$CLAUDE_CODE_SESSION_ID" &&
    [ -z "$(said_of network "$3")" ] && [ -n "$(said_of waiting "$3")$(said_of kept-out "$3")" ]
}

the_server_goes_on_with_this_session() {
  if [ -n "$2" ]; then
    [ "$4" = clear ] && the_server_runs_for "$1" "$2"
  else
    noted_name=$(name_in "$1")
    case $(said_of joined "$5") in '' | "$noted_name") ;; *) return 1 ;; esac
    ! the_server_names_another_network "$3" "$5" && ! the_server_was_never_told_the_kept_network "$3" "$1" "$5" || return 1
    [ -z "$noted_name" ] || { [ "$noted_name" = "$(name_in "$3")" ] && [ "$(outcome_for_the_kept_member "$3" "$(network_named_to_the_server_in_note "$1")")" = "$as_the_kept_member" ]; }
  fi
}

network_of_the_joined_member() {
  network=$(said_of network "$4")
  [ -n "$network" ] || an_invitation_is_at_hand || network=$(network_named_to_the_server_in_note "$1")
  [ -n "$network" ] || [ "$(name_in "$2")" != "$3" ] || [ "$(outcome_for_this_session "$1" "$2")" != "$as_the_kept_member" ] || network=$(network_in_record "$2")
  printf '%s' "$network"
}

keep_the_joined_member() {
  network=$(network_of_the_joined_member "$2" "$(kept_record_of "$CLAUDE_CODE_SESSION_ID")" "$3" "$4")
  kept_path_in_json=${5:-$(kept_card_path_in_json_of_member "$3" "$network")}
  path_in_json_given=$5
  [ "$3" != "$(name_in "$2")" ] || path_in_json_given=${5:-$(card_path_in_json_in_note "$2")}
  keep_record_of_this_session "$(record_by_the_key_and_the_invitation_at_hand "$3" "$network")"
  [ -z "$kept_path_in_json" ] || keep_card_path_in_json_of_member "$3" "$network" "$kept_path_in_json"
  note_the_server_of_claude_code "$1" "$3" "$(process_in_note "$2")" "$as_the_kept_member" "$path_in_json_given" "$(whether_a_keeper_was_given_in_note "$2")"
}

keep_the_member_the_server_says_it_is() {
  name=$(said_of joined "$4") joined_session=$CLAUDE_CODE_SESSION_ID
  [ -n "$name" ] || return 0
  if ! the_server_runs_for "$3" "$CLAUDE_CODE_SESSION_ID"; then
    [ "$name" != "$(name_in "$3")" ] || return 0
    case "$2" in
    compaction | leave | clear) [ -z "$(kept_record_of "$CLAUDE_CODE_SESSION_ID")" ] || return 0 ;;
    *) joined_session=$(rest_of_the_later_line_that_begins_with "$beginning_of_the_session_a_server_runs_for" "$3") ;;
    esac
  fi
  (
    CLAUDE_CODE_SESSION_ID=$joined_session
    keep_the_joined_member "$1" "$3" "$name" "$4" ''
  )
}

a_file_stands_at_the_path_in_json() {
  path_then_a_full_stop=$(text_of_a_json_string_then_a_full_stop "$1")
  [ -f "${path_then_a_full_stop%.}" ]
}

card_path_in_json_the_server_lacks() {
  kept_path_in_json=$(kept_card_path_in_json_of_member "$(name_in "$2")" "$(network_in_record "$2")")
  a_file_stands_at_the_path_in_json "$kept_path_in_json" || return 0
  [ "$(card_path_in_json_in_note "$1")" = "$kept_path_in_json" ] || printf '%s' "$kept_path_in_json"
}

the_hook_runs_for_a_subagent() {
  case "$1" in
  *'"agent_id":'*) return 0 ;;
  esac
  return 1
}

moment_a_session_is_entered_at() {
  case "$1" in
  *'"source":"clear"'*) printf 'clear' ;;
  *'"source":"fork"'*) printf 'fork' ;;
  *) if [ -n "$2" ]; then printf 'switch'; else printf 'start'; fi ;;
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

word_of_the_server_that_answered_a_join() {
  attached=yes
  case "${3#*'"tool_response":'}" in *'\"attached\":false'*) attached=no ;; esac
  printf '%s' "${end_of_line}joined $1${2:+${end_of_line}network $2}${end_of_line}attached $attached"
}

tell_a_session_that_the_server_is_anothers() {
  whose_messages=
  [ -z "$2" ] || whose_messages=": until a reconnect, messages shown and sent are \`$2\`'s"
  [ -z "$2" ] || [ "$(name_in "$1")" != "$2" ] || whose_messages="$whose_messages in the network \`$(said_of network "$3")\`"
  printf '%s %s%s\n' \
    "From this switch on, estafette here serves another session$whose_messages." \
    "Before you send or call \`join\`, ask the user to type \`/mcp reconnect plugin:estafette:estafette\`: it gives this session its own server." \
    "$(that_a_join_would_be_elsewhere "$1" "$3" "$(network_named_to_a_server_that_starts_now)")"
}

card_path_in_json_kept_without_a_handed_key() (
  member_key_for_the_server=
  path_in_json=$(kept_card_path_in_json_of_member "$1" "$2")
  a_file_stands_at_the_path_in_json "$path_in_json" && printf '%s' "$path_in_json"
)

tell_a_session_to_join_only_with_a_key_known_to_be_its_members() {
  name=$(name_in "$2") first_a_reconnect= network_named=$(network_named_to_the_server_in_note "$5")
  [ -z "$3" ] || network_named=$(network_named_to_a_server_that_starts_now) first_a_reconnect='ask the user to type `/mcp reconnect plugin:estafette:estafette`, since this server serves another session, and after that '
  the_card_to_join_with=
  card_path=$(card_path_in_json_kept_without_a_handed_key "$name" "$(network_in_record "$2")")
  if [ "$1" != join ]; then
    card_path=$(text_of_a_json_string_then_a_full_stop "$card_path")
    card_path=${card_path%.}
  fi
  [ -z "$card_path" ] || the_card_to_join_with=" and the card \`$card_path\`"
  printf 'This conversation was `%s`, by a key that did not come from `ESTAFETTE_KEY`, and this Claude Code was started with a key there; %scall `join` with the name `%s`%s only if the user or your own records say that this key is `%s`'\''s; else do not call `join` or `send` here, and ask the user to start it without that variable.%s\n' \
    "$name" "$first_a_reconnect" "$name" "$the_card_to_join_with" "$name" "$(that_a_join_would_be_elsewhere "$2" "$4" "$network_named")"
}

tell_of_a_conversation_kept_for_another_key() {
  if [ -z "$(mark_in_record "$beginning_of_a_key_mark" "$2")" ]; then
    tell_a_session_to_join_only_with_a_key_known_to_be_its_members "$@"
  else
    printf 'This conversation was `%s`, by a key that this Claude Code was not started with; do not call `join` or `send` here, since it would come from another member; ask the user to start it again the way it was started before.\n' "$(name_in "$2")"
  fi
}

where_the_person_leads_the_member() {
  if [ -n "$4" ]; then
    printf '`ESTAFETTE_NETWORK` leads this Claude Code to the network `%s`, where `%s` %s another member' "$4" "$1" "$2"
  elif ! the_person_says_which_network_to_serve "$4"; then
    printf 'the shell of this Claude Code now holds none, so that `%s` may be another member here' "$1"
  elif [ -n "$3" ]; then
    printf '`ESTAFETTE_INVITATION` leads this Claude Code to the network `%s`, where `%s` %s another member' "$3" "$1" "$2"
  else
    printf 'the shell of this Claude Code now holds an `ESTAFETTE_INVITATION` that may lead to another network, where `%s` may be another member' "$1"
  fi
}

the_kept_network_leads_back_by_its_name() {
  [ -n "$(network_in_record "$1")" ] &&
    { [ -n "$(keeper_for_a_server_that_starts_now)" ] || [ -z "$(mark_in_record "$beginning_of_an_invitation_mark" "$1")" ]; }
}

tell_a_session_that_it_is_led_to_another_network() {
  name=$(name_in "$1") kept_network=$(network_in_record "$1")
  if the_kept_network_leads_back_by_its_name "$1"; then
    way_back="with \`ESTAFETTE_NETWORK\` set to \`$kept_network\` and without \`ESTAFETTE_INVITATION\`"
    kept_network="the network \`$kept_network\`" is_or_may_be='is'
  else
    kept_network='the network of an earlier `ESTAFETTE_INVITATION`' is_or_may_be='may be' way_back='with that invitation again'
    [ -z "$(network_named_to_a_server_that_starts_now)" ] || way_back="$way_back and without \`ESTAFETTE_NETWORK\`"
  fi
  printf 'This conversation was `%s` in %s, and %s; ' "$name" "$kept_network" "$(where_the_person_leads_the_member "$name" "$is_or_may_be" "$(said_of network "$2")" "$3")"
  if [ -n "$(said_of joined "$2")" ]; then
    printf 'you are that one here now; if the user wants the former one, ask the user to start Claude Code %s.\n' "$way_back"
  else
    printf 'call `join` or `send` here only if the user wants you to be that one; else ask the user to start Claude Code %s; after a `join` here this conversation stays in the network it joins.\n' "$way_back"
  fi
}

the_server_names_the_kept_network() {
  kept_network=$(network_in_record "$1")
  [ -n "$kept_network" ] && [ "$(said_of network "$2")" = "$kept_network" ]
}

that_a_join_would_be_elsewhere() {
  the_person_leaves_the_member_in_its_network "$1" "$3" || the_server_names_the_kept_network "$1" "$2" ||
    printf ' %s' "$(tell_a_session_that_it_is_led_to_another_network "$1" "${end_of_line}network $(said_of network "$2")" "$3")"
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

column_beside_the_server() {
  name=$(name_in "$1")
  if [ "$2" = "$kept_by_another_key" ]; then
    printf '%s' "$kept_by_another_key"
  elif [ -z "$name$3" ]; then
    printf 'never-joined'
  elif [ -n "$3" ] && [ "$3" != "$name" ]; then
    printf 'another'
  elif [ "$2" = "$led_to_another_network" ] && ! the_server_names_the_kept_network "$1" "$4"; then
    printf '%s' "$led_to_another_network"
  elif the_server_names_another_network "$1" "$4" || the_server_was_never_told_the_kept_network "$1" "$5" "$4"; then
    printf 'another'
  elif [ -n "$(said_of joined "$4")" ]; then
    column_by_whether_messages_are_shown "$(said_of attached "$4")"
  elif [ -n "$(said_of kept-out "$4")$(said_of waiting "$4")" ]; then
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
    source=$(kept_record_of "$1")
    [ -n "$source" ] && the_record_is_of_the_key_at_hand "$source"
  else
    a_name_is_kept_for_the_key_at_hand
  fi
}

why_no_message_appears_where_the_cause_is_known() {
  session_has_a_messaging_socket_for_the_bridge || printf '%s' "$why_no_message_appears_by_itself"
}

the_bridge_as_a_shell_is_given_it() {
  bridge=$(command -v estafette-bridge-claude)
  case "$bridge" in
  *[!A-Za-z0-9_./-]*) printf "'%s'" "$(printf '%s' "$bridge" | sed "s/'/'\\\\''/g")" ;;
  *) printf '%s' "$bridge" ;;
  esac
}

that_no_message_appears_by_itself() {
  printf 'No message appears here by itself; read `inbox` whenever you pause, and tell your user that `! %s doctor` says what is missing.' "$(the_bridge_as_a_shell_is_given_it)"
}

that_or_why_no_message_appears() {
  known_cause=$(why_no_message_appears_where_the_cause_is_known)
  printf '%s' "${known_cause:-$(that_no_message_appears_by_itself)}"
}

escaped_for_a_json_string() {
  sed 's/[\\"]/\\&/g'
}

tell_a_cleared_session_beside_a_mute_server() {
  known_cause=$(why_no_message_appears_where_the_cause_is_known)
  print_as_one_line "${known_cause:+$known_cause }$how_a_message_inbox_gives_is_answered"
}

the_starting_bridge_tells_what_becomes_of_the_name() {
  the_server_runs_for "$1" "$CLAUDE_CODE_SESSION_ID" && [ -n "$(name_in "$1")" ] && [ "$(name_in "$1")" = "$(name_in "$2")" ] && session_has_a_messaging_socket_for_the_bridge
}

nothing_the_server_says_is_told_at_a_start() {
  { the_server_runs_for "$1" "$CLAUDE_CODE_SESSION_ID" && [ "$(outcome_for_this_session "$1" "$2")" = "$kept_by_another_key" ]; } ||
    { [ -n "$(network_in_record "$2")" ] && the_starting_bridge_tells_what_becomes_of_the_name "$1" "$2"; }
}

tell_a_named_session_that_it_is_in_no_network() {
  name=$(name_in "$1") noted_name=$(name_in "$2") what_keeps_it_out=$(said_of kept-out "$3")
  if [ -n "$what_keeps_it_out" ] && [ "${noted_name:-$name}" = "$name" ]; then print_as_one_line "$what_keeps_it_out"; else tell_a_named_session_to_join_as "$name"; fi
}

tell_a_named_session_beside_a_mute_server() {
  the_server_was_given_no_name "$2" || return 0
  if [ -z "$(network_in_record "$1")" ] || the_person_says_which_network_to_serve "$(network_named_to_the_server_in_note "$2")"; then
    tell_a_named_session_to_join_as "$(name_in "$1")"
  else
    tell_a_session_that_the_server_is_anothers "$1" '' ''
  fi
}

what_a_session_is_told() {
  moment=$1 record=$2 note=$3 said=$4 card_path_in_json_not_shown=$5 session_left=$6
  [ -z "$(missing_programs)" ] || return 0
  name_of_the_server=$(name_the_server_goes_by "$said")
  [ "$moment" != fork ] || [ -n "$said" ] || name_of_the_server=$(name_in "$note")
  outcome=$(outcome_for_this_session "$note" "$record")
  column=$(column_beside_the_server "$record" "$outcome" "$name_of_the_server" "$said" "$note")
  case "$moment $column" in
  'join shown') print_as_one_line "$how_a_shown_message_comes_and_is_answered$(that_the_card_is_not_shown "$card_path_in_json_not_shown")" ;;
  'join unshown') print_as_one_line "$(that_or_why_no_message_appears | escaped_for_a_json_string)" "$how_a_message_inbox_gives_is_answered$(that_the_card_is_not_shown "$card_path_in_json_not_shown")" ;;
  'clear shown') print_as_one_line "$how_a_shown_message_comes_and_is_answered" ;;
  'clear unshown') print_as_one_line "$(that_or_why_no_message_appears)" "$how_a_message_inbox_gives_is_answered" ;;
  'clear unanswered') tell_a_cleared_session_beside_a_mute_server ;;
  'clear never-joined') session_has_a_messaging_socket_for_the_bridge || print_as_one_line "$why_no_message_appears_by_itself" ;;
  'compaction shown') print_as_one_line "$what_a_compaction_may_have_lost" "$how_a_message_inbox_gives_is_answered" "$how_a_shown_message_comes_and_is_answered" ;;
  'compaction unshown') print_as_one_line "$what_a_compaction_may_have_lost" "$how_a_message_inbox_gives_is_answered" "$(that_or_why_no_message_appears)" ;;
  'compaction unanswered') print_as_one_line "$what_a_compaction_may_have_lost" "$how_a_message_inbox_gives_is_answered" ;;
  'start unanswered' | 'switch unanswered') tell_a_named_session_beside_a_mute_server "$record" "$note" ;;
  'fork never-joined') ! the_forked_conversation_may_be_of_a_member "$session_left" || print_as_one_line "$that_the_conversation_goes_on_in_a_new_session" ;;
  *" $kept_by_another_key") tell_of_a_conversation_kept_for_another_key "$moment" "$record" "$name_of_the_server" "$said" "$note" ;;
  *" $led_to_another_network") tell_a_session_that_it_is_led_to_another_network "$record" "$said" "$(network_named_to_the_server_in_note "$note")" ;;
  'start another') the_server_runs_for "$note" "$CLAUDE_CODE_SESSION_ID" || tell_a_session_that_the_server_is_anothers "$record" "$name_of_the_server" "$said" ;;
  *' another') tell_a_session_that_the_server_is_anothers "$record" "$name_of_the_server" "$said" ;;
  'start not-joined') the_starting_bridge_tells_what_becomes_of_the_name "$note" "$record" || tell_a_named_session_that_it_is_in_no_network "$record" "$note" "$said" ;;
  *' not-joined') tell_a_named_session_that_it_is_in_no_network "$record" "$note" "$said" ;;
  esac
}

tell_beside_an_answered_join() {
  told=$(what_a_session_is_told join "$1" "$2" "$3" "$4" '')
  [ -n "$told" ] && printf '{"hookSpecificOutput":{"additionalContext":"%s","hookEventName":"PostToolUse"}}\n' "$told"
}

an_answered_join_is_of_this_sessions_member() {
  [ "$3" != "$(name_in "$1")" ] || the_server_runs_for "$1" "$CLAUDE_CODE_SESSION_ID" ||
    case $(column_beside_the_server "$2" "$(outcome_for_this_session "$1" "$2")" "$3" "$4" "$1") in another | "$kept_by_another_key") return 1 ;; esac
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
  exec estafette mcp ${4:+$option_that_names_a_keeper "$4"} ${1:+$option_that_names_a_session "$1"} ${card_path:+$option_that_links_a_card "$card_path"}
}

refuse_to_start_the_server() {
  if [ -n "${CLAUDE_PLUGIN_DATA:-}" ]; then
    keep_whole_or_not_at_all "$(server_file_of_claude_code "$PPID")" "$note_that_no_server_runs"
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
  ! the_hook_runs_for_a_subagent "$input_of_the_hook" || { [ "$1" = keep-the-name-of-a-join ] && [ -n "${CLAUDE_PLUGIN_DATA:-}" ]; } || exit 0
fi

if [ -z "${CLAUDE_PLUGIN_DATA:-}" ]; then
  case "$1" in
  server) start_the_server '' '' '' "$(keeper_for_a_server_that_starts_now)" ;;
  bridge | tell-why-no-bridge-starts | tell-why-no-server-starts) ;;
  keep-the-name-of-a-join)
    name=$(name_of_a_successful_join "$input_of_the_hook")
    [ -z "$name" ] || tell_beside_an_answered_join "$name" "$(text_of_a_note "$name" '' "$as_the_kept_member" '')" "$(word_of_the_server_that_answered_a_join "$name" '' "$input_of_the_hook")" ''
    exit 0
    ;;
  *) exit 0 ;;
  esac
fi

case "$1" in
bridge | tell-why-no-bridge-starts | tell-why-no-server-starts) ;;
*) known_of_the_invitation_at_hand=$(record_lines_on_the_invitation_at_hand) ;;
esac

case "$1" in
server)
  record=$(kept_record_of "$CLAUDE_CODE_SESSION_ID")
  keeper=$(keeper_for_a_server_that_starts_now) was_given_a_keeper=no
  [ -z "$keeper" ] || was_given_a_keeper=yes
  network_named=$(network_named_beside_the_keeper "$keeper")
  outcome=$(outcome_for_the_kept_member "$record" "$network_named")
  name= network= card_path_in_json=
  if [ "$outcome" = "$as_the_kept_member" ]; then
    name=$(name_in "$record") network=$(network_in_record "$record")
    card_path_in_json=$(kept_card_path_in_json_of_member "$name" "$network")
    move_card_path_in_json_of_member_to_its_best_file "$name" "$network" "$card_path_in_json"
    ! the_person_says_which_network_to_serve "$network_named" || network=
  fi
  note_the_server_of_claude_code "$PPID" "$name" "$$" "$outcome" "$card_path_in_json" "$was_given_a_keeper"
  forget_claude_codes_that_are_gone
  start_the_server "$name" "$card_path_in_json" "$network" "$keeper"
  ;;
keep-the-name-of-a-join)
  name=$(name_of_a_successful_join "$input_of_the_hook")
  if [ -n "$name" ]; then
    record=$(kept_record_of "$CLAUDE_CODE_SESSION_ID") note=$(note_of_the_server_of_claude_code "$2")
    said=$(what_the_server_says "$note") card_path_in_json_not_shown=
    word=$(word_of_the_server_that_answered_a_join "$name" "$(said_of network "$said")" "$input_of_the_hook")
    if an_answered_join_is_of_this_sessions_member "$note" "$record" "$name" "$word"; then
      keep_the_joined_member "$2" "$note" "$name" "$said" "$(card_path_in_json_given_to_a_join "$input_of_the_hook")"
      card_path_in_json_not_shown=$(card_path_in_json_to_tell_of_once "$(card_path_in_json_the_server_lacks "$(note_of_the_server_of_claude_code "$2")" "$(kept_record_of "$CLAUDE_CODE_SESSION_ID")")")
      record=$name note=$(text_of_a_note "$name" '' "$as_the_kept_member" '')
    fi
    the_hook_runs_for_a_subagent "$input_of_the_hook" ||
      { tell_beside_an_answered_join "$record" "$note" "$word" "$card_path_in_json_not_shown" && [ -n "$card_path_in_json_not_shown" ] && count_this_session_as_told_of_its_card; }
  fi
  forget_sessions_claude_code_has_deleted "$input_of_the_hook" "$CLAUDE_CODE_SESSION_ID"
  ;;
leave-a-session)
  keep_whole_or_not_at_all "$(session_left_file_of_claude_code "$2")" "$CLAUDE_CODE_SESSION_ID"
  note=$(note_of_the_server_of_claude_code "$2")
  keep_the_member_the_server_says_it_is "$2" leave "$note" "$(what_the_server_says "$note")"
  ;;
enter-a-session)
  left=$(take_the_session_left_by_claude_code "$2")
  moment=$(moment_a_session_is_entered_at "$input_of_the_hook" "$left")
  if [ "$moment" = clear ]; then
    keep_record_of_this_session "$(kept_record_of "$left")"
    forget_sessions_claude_code_has_deleted "$input_of_the_hook" "$left"
  fi
  give_the_record_of_this_session_the_network_mark_it_lacks
  if no_server_is_there_for_claude_code "$2"; then
    [ "$moment" != clear ] || tell_why_no_server_starts
    exit 0
  fi
  record=$(kept_record_of "$CLAUDE_CODE_SESSION_ID") note=$(note_of_the_server_of_claude_code "$2")
  said=
  { [ "$moment" = start ] && nothing_the_server_says_is_told_at_a_start "$note" "$record"; } || said=$(what_the_server_says "$note")
  if [ -n "$(process_in_note "$note")" ] && ! the_server_runs_for "$note" "$CLAUDE_CODE_SESSION_ID" && the_server_goes_on_with_this_session "$note" "$left" "$record" "$moment" "$said"; then
    note=$(text_of_a_note "$(name_in "$note")" "$(process_in_note "$note")" "$(outcome_for_the_kept_member "$record" "$(network_named_to_the_server_in_note "$note")")" "$(card_path_in_json_in_note "$note")" "$(whether_a_keeper_was_given_in_note "$note")")
    keep_whole_or_not_at_all "$(server_file_of_claude_code "$2")" "$note"
  fi
  keep_the_member_the_server_says_it_is "$2" "${left:+$moment}" "$note" "$said"
  what_a_session_is_told "$moment" "$(kept_record_of "$CLAUDE_CODE_SESSION_ID")" "$(note_of_the_server_of_claude_code "$2")" "$said" '' "$left"
  ;;
tell-of-messages-before-a-compaction)
  if no_server_is_there_for_claude_code "$2"; then
    tell_why_no_server_starts
  else
    note=$(note_of_the_server_of_claude_code "$2")
    said=$(what_the_server_says "$note")
    keep_the_member_the_server_says_it_is "$2" compaction "$note" "$said"
    what_a_session_is_told compaction "$(kept_record_of "$CLAUDE_CODE_SESSION_ID")" "$(note_of_the_server_of_claude_code "$2")" "$said" '' ''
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
