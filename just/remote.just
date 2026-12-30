# Lab server on Hetzner: terminal, shell, and the backstop check.
# Every recipe looks the server's address up by name from the live API at run
# time, so a replaced server or a new address needs no edit here.
# Another server: LAB_SERVER=<name> just remote::<recipe>.

set shell := ["bash", "-euo", "pipefail", "-c"]
set working-directory := '..'

lab_hcloud_context := "estafette-lab"
lab_hcloud := "env -u HCLOUD_TOKEN hcloud --context " + lab_hcloud_context
host_a_server := "estafette-lab"
host_b_server := "estafette-lab-2"
server := env("LAB_SERVER", host_a_server)
lab_host_letter := if server == host_a_server { "A" } else { "B" }
key := env("LAB_KEY", home_directory() / ".ssh" / "estafette_lab")
known_hosts := home_directory() / ".ssh" / "known_hosts_estafette_lab"
ssh_opts := "-i " + key + " -o IdentitiesOnly=yes -o UserKnownHostsFile=" + known_hosts + " -o StrictHostKeyChecking=accept-new"
lab_root := env("LAB_ROOT", "/tmp/estafette-lab")
mac_binary := env("LAB_BINARY", "target/debug/estafette")
keeper_program := "estafette-keeper"
mac_keeper := parent_directory(mac_binary) / keeper_program
lab_network := "lab"
lab_data := lab_root / "data"
lab_config_and_runtime := "XDG_CONFIG_HOME=" + lab_root / "config" + " XDG_RUNTIME_DIR=" + lab_root / "run" + " ESTAFETTE_NETWORK=" + lab_network
lab_directories := lab_config_and_runtime + " XDG_DATA_HOME=" + lab_data
lab_cards_directory := lab_data / "estafette/cards"
lab_members_data := lab_data / "members"
held_trace_file_key_file_separator := " (key file "
shortest_key_run := "16"
created_server_address_lines := "^IPv[46]"
lab_server_type := env("LAB_HOST_" + lab_host_letter + "_SERVER_TYPE", "cpx22")
lab_location := env("LAB_HOST_" + lab_host_letter + "_LOCATION", "nbg1")
lab_image := "ubuntu-24.04"
lab_resource_name := "estafette-lab"
lab_skill := ".claude/skills/run-hetzner-lab"
lab_owner_label := "owner=estafette"
lab_setup_wait_tries := "120"
lab_setup_poll_seconds := "10"
remote_tree := "/home/lab/work/estafette"
server_binary := "target/release/estafette"
remote_binary := remote_tree / server_binary
remote_keeper := parent_directory(remote_binary) / keeper_program
remote_host_root := "/root/estafette-lab"
remote_host_directories := "XDG_CONFIG_HOME=" + remote_host_root / "config" + " XDG_DATA_HOME=" + remote_host_root / "data" + " XDG_RUNTIME_DIR=" + remote_host_root / "run" + " ESTAFETTE_NETWORK=" + lab_network
host_unit := "estafette-host"
member_unit_prefix := "estafette-member-"
lab_config_file := lab_root / "config/estafette/networks" / lab_network + ".toml"
remote_host_config_file := remote_host_root / "config/estafette/networks" / lab_network + ".toml"
remote_host_certificate_file := remote_host_root / "data/estafette/infra" / lab_network + ".cert"
remote_host_certificate_temporary := remote_host_certificate_file + ".tmp"
remote_host_line_file := remote_host_root / "host-line"
remote_relay_certificate_cache := remote_host_root / "data/estafette/infra" / lab_network + ".certs"
relay_certificate_wait_seconds := "300"
host_join_wait_seconds := "60"
host_record_under_root := "docs/orchestration_log/recon/2026-10-24/lab/host.txt"
root_checkout_command := 'dirname "$(git rev-parse --path-format=absolute --git-common-dir)"'

[doc("List this module's recipes (what bare `just remote` runs)")]
[group('read')]
help:
    @just --list remote

[doc("Refuse, naming the context, unless this machine's hcloud holds the lab's context, so no lab command falls back to whichever context is active")]
[private]
lab-context-exists:
    {{ lab_hcloud }} context list --output noheader --output columns=name | grep -x {{ lab_hcloud_context }} > /dev/null || { echo "the hcloud context {{ lab_hcloud_context }} does not exist on this machine: no lab command runs without it" >&2; exit 1; }

[doc("Print the server's current IPv4 address, from the live API")]
[group('read')]
ip: lab-context-exists
    @{{ lab_hcloud }} server ip {{ server }}

[doc("Print the name of the server's relay, the one name every recipe starts or records its host with: s<the server's numeric id at Hetzner>.<its IPv4 address, dots as hyphens>.sslip.io, which sslip.io resolves to that address; no later server repeats the id, so no other lab server orders a certificate for the name, and the server keeps it through every restart, so its certificate cache serves a restart")]
[private]
relay-name: lab-context-exists
    @{{ lab_hcloud }} server describe {{ server }} -o json | python3 -I -c 'import json, sys; label_letter = "s"; resolver_suffix = ".sslip.io"; server = json.load(sys.stdin); print(label_letter + str(server["id"]) + "." + server["public_net"]["ipv4"]["ip"].replace(".", "-") + resolver_suffix)'

[doc("Open a mosh terminal on the server; extra words run there, e.g. tmux attach -t lab")]
[group('act')]
mosh user="lab" *command: lab-context-exists
    mosh --ssh="ssh {{ ssh_opts }}" {{ user }}@$({{ lab_hcloud }} server ip {{ server }}) {{ if command == "" { "" } else { "-- " + command } }}

[doc("Run a command on the server over SSH, stdin passed through; no command opens a shell")]
[group('act')]
ssh user="root" *command: lab-context-exists
    ssh {{ ssh_opts }} {{ user }}@$({{ lab_hcloud }} server ip {{ server }}) {{ command }}

[doc("Install the lab session's marketplaces and plugins on the server, from the skill's plugins.sh")]
[group('act')]
plugins: lab-context-exists
    ssh {{ ssh_opts }} lab@$({{ lab_hcloud }} server ip {{ server }}) 'bash -l -s' < .claude/skills/run-hetzner-lab/plugins.sh

[doc("Forget the host key held for the server's current address, once a new server takes the address over")]
[group('act')]
forget-host: lab-context-exists
    ssh-keygen -R "$({{ lab_hcloud }} server ip {{ server }})" -f {{ known_hosts }}

[doc("Show whether the deadline backstop is loaded in launchd; fails when it is not")]
[group('read')]
backstop-status:
    launchctl list | grep com.estafette.lab-backstop

[doc("Type to the keeper of the lab's files on this machine, under LAB_ROOT, which works on the lab's network and runs the estafette binary beside it, e.g. just remote::keeper run show-peers")]
[group('lab')]
[positional-arguments]
keeper *arguments:
    umask 077 && mkdir -p {{ lab_root }}/run && chmod 0700 {{ lab_root }}
    env {{ lab_directories }} {{ mac_keeper }} "$@"

[doc("Serve the card as a lab member on this machine until SIGTERM, printing its answer to `join`, with the default debug trace in a data directory of its own under LAB_ROOT/data/members/<card> and the lab's cards; its run record goes to stderr")]
[group('lab')]
member card:
    umask 077 && mkdir -p {{ lab_root }}/run {{ lab_members_data }} && chmod 0700 {{ lab_root }}
    rm -f {{ lab_root }}/{{ card }}.control
    env {{ lab_config_and_runtime }} XDG_DATA_HOME={{ lab_members_data }}/{{ card }} ESTAFETTE_CARDS_DIR={{ lab_cards_directory }} python3 -I just/remote/member.py serve {{ mac_binary }} {{ mac_keeper }} {{ card }} {{ lab_root }}/{{ card }}.control

[doc("Call one tool of the lab member serving the card on this machine, e.g. just remote::call mac send '{\"to\":\"srv\",\"message\":\"hi\"}'")]
[group('lab')]
call card tool arguments="{}":
    python3 -I just/remote/member.py call {{ lab_root }}/{{ card }}.control {{ tool }} '{{ arguments }}'

[doc("Serve the card as a lab member on the server with its release binary, as a systemd unit run by lab, refusing when the server lacks the binary; its answer to `join` and its run record go to /home/lab/<card>.out and .err")]
[group('lab')]
member-on-server card: lab-context-exists server-binary-built
    ssh {{ ssh_opts }} root@$({{ lab_hcloud }} server ip {{ server }}) systemd-run --collect --unit={{ member_unit_prefix }}{{ card }} --uid=lab --setenv=LAB_BINARY={{ server_binary }} --working-directory={{ remote_tree }} --property=StandardOutput=truncate:/home/lab/{{ card }}.out --property=StandardError=truncate:/home/lab/{{ card }}.err just remote::member {{ card }}

[doc("Stop the card's lab member on the server cleanly, waiting out its departure")]
[group('lab')]
stop-member-on-server card: lab-context-exists
    ssh {{ ssh_opts }} root@$({{ lab_hcloud }} server ip {{ server }}) systemctl stop {{ member_unit_prefix }}{{ card }}

[doc("Print each frame of the inbox socket at the path, which is <process id>.sock in the member's runtime directory, stamped with this machine's clock")]
[group('lab')]
attach inbox_path:
    python3 -I just/remote/member.py attach {{ inbox_path }}

[doc("Refuse, naming the missing path, unless the lab binary and the keeper beside it exist")]
[private]
lab-binary-built:
    for program in {{ mac_binary }} {{ mac_keeper }}; do test -x "$program" || { echo "the lab program $program does not exist: build it (cargo build -p estafette -p estafette-keeper makes the defaults) or point LAB_BINARY at an estafette with its keeper beside it" >&2; exit 1; }; done

[doc("Refuse, naming the server and the missing path, unless the server holds the release binary and the keeper that server-up builds")]
[private]
server-binary-built: lab-context-exists
    #!/usr/bin/env bash
    set -euo pipefail
    address="$({{ lab_hcloud }} server ip {{ server }})"
    for program in {{ remote_binary }} {{ remote_keeper }}; do
        status=0
        ssh {{ ssh_opts }} root@"$address" test -x "$program" || status=$?
        if [ "$status" = 1 ]; then
            echo "the server program $program does not exist on {{ server }}: just remote::server-up builds it" >&2
        fi
        [ "$status" = 0 ] || exit "$status"
    done

[doc("Create the lab server with its 24-hour deadline, or reuse it, wait for its setup, then push the committed tree and build the release binary with the relay and the keeper there; host A, the server estafette-lab, is created at LAB_HOST_A_LOCATION with type LAB_HOST_A_SERVER_TYPE, any other server at LAB_HOST_B_LOCATION with type LAB_HOST_B_SERVER_TYPE")]
[group('lab')]
server-up: lab-context-exists
    #!/usr/bin/env bash
    set -euo pipefail
    just remote::backstop-status >&2
    expires="$(date -v+24H +%s)"
    if ! {{ lab_hcloud }} ssh-key describe {{ lab_resource_name }} > /dev/null 2>&1; then
        {{ lab_hcloud }} ssh-key create --name {{ lab_resource_name }} --public-key-from-file {{ key }}.pub --label owner=estafette --label expires="$expires" >&2
    fi
    if ! {{ lab_hcloud }} firewall describe {{ lab_resource_name }} > /dev/null 2>&1; then
        {{ lab_hcloud }} firewall create --name {{ lab_resource_name }} --rules-file {{ lab_skill }}/firewall-rules.json --label owner=estafette --label expires="$expires" >&2
    fi
    if ! {{ lab_hcloud }} server describe {{ server }} > /dev/null 2>&1; then
        setup_file="$(mktemp)"
        python3 -I {{ lab_skill }}/fill-setup.py "$setup_file" >&2
        {{ lab_hcloud }} server create --name {{ server }} --type {{ lab_server_type }} --image {{ lab_image }} --location {{ lab_location }} --ssh-key {{ lab_resource_name }} --firewall {{ lab_resource_name }} --user-data-from-file "$setup_file" --label owner=estafette --label expires="$expires" 2>&1 | sed -E '/{{ created_server_address_lines }}/d' >&2
        rm -f "$setup_file"
        for address_id in $({{ lab_hcloud }} server describe {{ server }} -o json | python3 -I -c 'import json, sys; network = json.load(sys.stdin)["public_net"]; print(*(network[family]["id"] for family in ("ipv4", "ipv6") if network[family]))'); do
            python3 -I {{ lab_skill }}/lab-backstop.py label primary-ip "$address_id" >&2
        done
        ssh-keygen -R "$({{ lab_hcloud }} server ip {{ server }})" -f {{ known_hosts }} > /dev/null 2>&1 || true
    fi
    address="$({{ lab_hcloud }} server ip {{ server }})"
    for try in $(seq {{ lab_setup_wait_tries }}); do
        if ssh {{ ssh_opts }} -o ConnectTimeout=5 root@"$address" test -e /var/lib/lab-setup-done 2> /dev/null; then
            break
        fi
        if [ "$try" = {{ lab_setup_wait_tries }} ]; then
            echo "the setup of {{ server }} did not finish within {{ lab_setup_wait_tries }} tries of {{ lab_setup_poll_seconds }} s" >&2
            exit 1
        fi
        sleep {{ lab_setup_poll_seconds }}
    done
    ssh {{ ssh_opts }} root@"$address" cloud-init status --long >&2
    git archive HEAD | ssh {{ ssh_opts }} lab@"$address" 'mkdir -p {{ remote_tree }} && tar -x -C {{ remote_tree }}'
    ssh {{ ssh_opts }} lab@"$address" 'bash -l -c "cd {{ remote_tree }} && cargo build --release -p estafette -p estafette-keeper --features estafette/relay"' >&2

[doc("Bring the server up and run the network's relay and bootstrap node there as a systemd unit, reusing a live one, its relay named by relay-name; prints the host address line; lab-up runs it for host B only once host A's relay answers TLS by name, so B joins the live A; refuses before creating anything when the lab binary is missing")]
[group('lab')]
infrastructure: lab-context-exists lab-binary-built server-up
    #!/usr/bin/env bash
    set -euo pipefail
    address="$({{ lab_hcloud }} server ip {{ server }})"
    domain="$(LAB_SERVER={{ server }} just remote::relay-name)"
    remote() { ssh {{ ssh_opts }} root@"$address" "$@"; }
    test -e {{ lab_config_file }} || just remote::keeper network create {{ lab_network }} >&2
    remote 'umask 077 && mkdir -p {{ remote_host_root }}/run $(dirname {{ remote_host_config_file }}) && chmod 0700 {{ remote_host_root }} && { test -e {{ remote_host_config_file }} || cat > {{ remote_host_config_file }}; }' < {{ lab_config_file }}
    if ! remote test -e {{ remote_host_certificate_file }}; then
        remote 'env {{ remote_host_directories }} {{ remote_keeper }} run run-infrastructure '"$address $domain"' > {{ remote_host_line_file }} 2> /dev/null || test -s {{ remote_host_line_file }}'
        certificate="$(just remote::keeper network certify {{ lab_network }} "$(remote cat {{ remote_host_line_file }})" 2> /dev/null)" || { echo "certifying the host of {{ server }} failed: no certificate was written" >&2; exit 1; }
        printf '%s\n' "$certificate" | remote 'umask 077 && cat > {{ remote_host_certificate_temporary }} && mv {{ remote_host_certificate_temporary }} {{ remote_host_certificate_file }}'
    fi
    host_line="$(remote cat {{ remote_host_line_file }})"
    LAB_SERVER={{ server }} just remote::host-start >&2
    printf '%s\n' "$host_line"

[doc("Bring host A up for the lab network: drop every host of an earlier stretch from this machine's owner configuration, start A, add A as its only host, and record the invitation in the root checkout's lab/host.txt alone; lab-up runs it first and brings host B up after it; a host does not rejoin a peer host that restarts, so after A restarts restart B; refuses before creating anything when the lab binary is missing")]
[group('lab')]
host-up: lab-context-exists lab-binary-built
    #!/usr/bin/env bash
    set -euo pipefail
    umask 077
    if test -e {{ lab_config_file }}; then
        awk '/^(\[\[hosts\]\]|hosts )/ { exit } { print }' {{ lab_config_file }} > {{ lab_config_file }}.tmp
        printf 'hosts = []\n' >> {{ lab_config_file }}.tmp
        mv {{ lab_config_file }}.tmp {{ lab_config_file }}
    fi
    host_line="$(just remote::infrastructure)"
    address="$({{ lab_hcloud }} server ip {{ server }})"
    just remote::keeper network add-host {{ lab_network }} "$host_line" >&2
    invitation="$(just remote::keeper network show-invitation {{ lab_network }} 2> /dev/null)"
    record="$(just remote::host-record-path)"
    printf 'network: %s\ninvitation: %s\nhost: %s\nserver: %s %s\ndomain: %s\nwritten: %s\n' {{ lab_network }} "$invitation" "$host_line" {{ server }} "$address" "$(LAB_SERVER={{ server }} just remote::relay-name)" "$(date -u +%Y-%m-%dT%H:%M:%SZ)" > "$record"
    chmod 0600 "$record"
    printf 'wrote %s for %s\n' "$record" {{ server }} >&2

[doc("Print the path of the file that holds the lab host's invitation: lab/host.txt of the root checkout, or LAB_HOST_RECORD")]
[private]
host-record-path:
    #!/usr/bin/env bash
    set -euo pipefail
    printf '%s\n' "${LAB_HOST_RECORD:-$({{ root_checkout_command }})/{{ host_record_under_root }}}"

[doc("Print the name of host B's server, the second lab host, which the acceptance gate may kill")]
[private]
host-b-server:
    @printf '%s\n' {{ host_b_server }}

[doc("Check that the lab holds a live host server and lab/host.txt holds an invitation, printing none of it; fails naming whichever is missing")]
[group('lab')]
invitation: lab-context-exists
    #!/usr/bin/env bash
    set -euo pipefail
    record="$(just remote::host-record-path)"
    address="$({{ lab_hcloud }} server ip {{ server }} 2> /dev/null)" || { echo "no lab server {{ server }} exists: run just remote::host-up" >&2; exit 1; }
    ssh {{ ssh_opts }} -o ConnectTimeout=5 root@"$address" systemctl is-active --quiet {{ host_unit }} 2> /dev/null || { echo "{{ server }} runs no live host: run just remote::host-up" >&2; exit 1; }
    grep -q '^invitation: .' "$record" 2> /dev/null || { echo "$record holds no invitation: run just remote::host-up" >&2; exit 1; }

[doc("List every lab resource in the Hetzner project, to read before any creation")]
[group('read')]
list: lab-context-exists
    {{ lab_hcloud }} server list
    {{ lab_hcloud }} primary-ip list
    {{ lab_hcloud }} firewall list
    {{ lab_hcloud }} ssh-key list

[doc("Write the lab network's configuration on the server as lab from stdin, replacing the one there; it holds the network secret, so it travels on stdin alone")]
[group('lab')]
network-on-server: lab-context-exists
    ssh {{ ssh_opts }} lab@$({{ lab_hcloud }} server ip {{ server }}) 'cd {{ remote_tree }} && just remote::network-from-input'

[doc("Write the lab network's configuration on this machine from stdin, replacing the one there")]
[group('lab')]
network-from-input:
    umask 077 && mkdir -p {{ lab_root }}/run "$(dirname {{ lab_config_file }})" && chmod 0700 {{ lab_root }} && cat > {{ lab_config_file }}.new && mv {{ lab_config_file }}.new {{ lab_config_file }}

[doc("Create a card on the server's lab network as lab with the server's keeper, printing its public key; refuses when the server lacks the binary or its keeper")]
[group('lab')]
card-on-server name: lab-context-exists server-binary-built
    ssh {{ ssh_opts }} lab@$({{ lab_hcloud }} server ip {{ server }}) 'cd {{ remote_tree }} && LAB_BINARY={{ server_binary }} just remote::keeper create {{ name }}'

[doc("Call one tool of the lab member serving the card on the server, its arguments as JSON on stdin; prints the answer stamped with the server's clock")]
[group('lab')]
call-on-server card tool: lab-context-exists
    ssh {{ ssh_opts }} lab@$({{ lab_hcloud }} server ip {{ server }}) 'cd {{ remote_tree }} && just remote::call {{ card }} {{ tool }} "$(cat)"'

[doc("Print the run record of the card's lab member on the server")]
[group('lab')]
run-record-on-server card: lab-context-exists
    ssh {{ ssh_opts }} lab@$({{ lab_hcloud }} server ip {{ server }}) cat /home/lab/{{ card }}.err

[doc("Print, for each trace file of the card's lab member on this machine that holds the text of a key file of the member (its card's sidecar, or any .key file beneath its data directory), one line naming the trace file and that key file, then `withheld: <count>` of those lines, never the text; a key file's text is each trimmed non-blank line of it and each run of 16 or more letters and digits within a line, each key file read on its own; fails when a key file or the trace files cannot be read")]
[group('lab')]
trace-files-holding-keys card:
    #!/usr/bin/env bash
    set -euo pipefail
    traces={{ lab_members_data }}/{{ card }}/estafette/traces
    key_files=({{ lab_cards_directory }}/{{ lab_network }}/{{ card }}.key)
    while IFS= read -r -d '' key_file; do key_files+=("$key_file"); done < <(find {{ lab_members_data }}/{{ card }} -type f -name '*.key' -print0)
    for key_file in "${key_files[@]}"; do
        test -r "$key_file" || { echo "the key file $key_file cannot be read, so the trace files of {{ card }} cannot be searched for it" >&2; exit 1; }
    done
    key_texts() {
        LC_ALL=C awk -v shortest={{ shortest_key_run }} '{
            line = $0; gsub(/^[[:space:]]+|[[:space:]]+$/, "", line); if (line != "") print line
            rest = $0; while (match(rest, /[A-Za-z0-9]+/)) { if (RLENGTH >= shortest) print substr(rest, RSTART, RLENGTH); rest = substr(rest, RSTART + RLENGTH) }
        }' "$1"
    }
    held=""
    for key_file in "${key_files[@]}"; do
        holding="$(cd "$traces" && { grep -r -l -F -f <(key_texts "$key_file") . || test "$?" = 1; } | sed 's|^\./||')"
        while IFS= read -r trace_file; do
            if [ -n "$trace_file" ]; then held+="$trace_file{{ held_trace_file_key_file_separator }}$key_file)"$'\n'; fi
        done <<< "$holding"
    done
    count=0
    if [ -n "$held" ]; then
        printf '%s' "$held"
        count="$(printf '%s' "$held" | wc -l | tr -d ' ')"
    fi
    printf 'withheld: %s\n' "$count"

[doc("Write every trace file of the card's lab member on this machine to stdout as one tar stream, both files of each of its runs, rolled-over files included, but each file trace-files-holding-keys names, which stays here")]
[group('lab')]
member-trace-files card:
    #!/usr/bin/env bash
    set -euo pipefail
    held="$(just remote::trace-files-holding-keys {{ card }} | sed '$d' | sed 's|{{ held_trace_file_key_file_separator }}.*$||' | sort -u)"
    cd {{ lab_members_data }}/{{ card }}/estafette/traces
    find . -type f | sed 's|^\./||' | { grep -v -x -F -f <(printf '%s\n' "$held" | grep -v '^$') || test "$?" = 1; } | tar -c -T -

[doc("Fetch every trace file of the card's lab member on the server into the directory, created 0700, both files of each of its runs, rolled-over files included, but each file that holds the text of a key file of the member, which stays on the server: first prints what trace-files-holding-keys prints there, a line naming each such file and its key file, and their count; the raw files hold real addresses and full ids and are not safe to post")]
[group('lab')]
trace-files-on-server card directory: lab-context-exists
    #!/usr/bin/env bash
    set -euo pipefail
    umask 077 && mkdir -p "{{ directory }}"
    address="$({{ lab_hcloud }} server ip {{ server }})"
    ssh {{ ssh_opts }} lab@"$address" 'cd {{ remote_tree }} && just remote::trace-files-holding-keys {{ card }}'
    ssh {{ ssh_opts }} lab@"$address" 'cd {{ remote_tree }} && just remote::member-trace-files {{ card }}' | tar -x -C "{{ directory }}"

[doc("Print every events file under the directory, at any depth and rolled-over files included, as one timeline: each whole line as written, ordered by wall_ms, then run, then n; refuses, naming the file, the line and both versions, a line of a format version it does not know, and, naming the file, the line and why, a line that is no trace line")]
[group('lab')]
[positional-arguments]
[no-exit-message]
merge-events directory:
    #!/usr/bin/env -S python3 -I
    import json
    import pathlib
    import re
    import sys

    FORMAT_VERSION_DECLARATION = re.compile(r"pub const FORMAT_VERSION: u64 = (\d+);")
    TRACE_PACKAGE_SOURCE = pathlib.Path("{{ justfile_directory() }}/core/trace/src/lib.rs")
    KNOWN_FORMAT_VERSION = int(FORMAT_VERSION_DECLARATION.search(TRACE_PACKAGE_SOURCE.read_text()).group(1))
    EVENTS_FILE_ENDINGS = (".events.jsonl", ".events.jsonl.1")

    def whole_lines(events_file):
        return events_file.read_bytes().split(b"\n")[:-1]

    def timeline_entry(events_file, number, text):
        try:
            line = json.loads(text)
            version = line["v"]
            order = (line["wall_ms"], line["run"], line["n"])
        except KeyError as missing:
            sys.exit(f"{events_file} line {number} is not a trace line: it lacks {missing}")
        except (ValueError, TypeError) as failure:
            sys.exit(f"{events_file} line {number} is not a trace line: {failure}")
        if version != KNOWN_FORMAT_VERSION:
            sys.exit(f"{events_file} line {number} has format version {version}; this merge knows version {KNOWN_FORMAT_VERSION}")
        return order, text.decode()

    events_files = sorted(path for path in pathlib.Path(sys.argv[1]).rglob("*") if path.name.endswith(EVENTS_FILE_ENDINGS))
    entries = [timeline_entry(events_file, number, text) for events_file in events_files for number, text in enumerate(whole_lines(events_file), start=1)]
    for _order, text in sorted(entries):
        print(text)

relay_only_mark := "estafette-relay-only"

[doc("Drop UDP between the server and this machine, IPv4 to and from this machine's address as the server sees it and every IPv6 datagram but DNS, so members on the two reach each other through a relay alone; relay-paths-restored undoes it")]
[group('lab')]
relay-only-to-here: lab-context-exists
    #!/usr/bin/env bash
    set -euo pipefail
    ssh {{ ssh_opts }} root@"$({{ lab_hcloud }} server ip {{ server }})" bash -s <<'RULES'
    set -euo pipefail
    here="${SSH_CLIENT%% *}"
    iptables -I INPUT -s "$here" -p udp -m comment --comment {{ relay_only_mark }} -j DROP
    iptables -I OUTPUT -d "$here" -p udp -m comment --comment {{ relay_only_mark }} -j DROP
    ip6tables -I INPUT -p udp ! --sport 53 -m comment --comment {{ relay_only_mark }} -j DROP
    ip6tables -I OUTPUT -p udp ! --dport 53 -m comment --comment {{ relay_only_mark }} -j DROP
    RULES

[doc("Print each rule relay-only-to-here put on the server with its drop counters, then delete every one of them; does nothing when none is there")]
[group('lab')]
relay-paths-restored: lab-context-exists
    #!/usr/bin/env bash
    set -euo pipefail
    ssh {{ ssh_opts }} root@"$({{ lab_hcloud }} server ip {{ server }})" bash -s <<'RULES'
    set -uo pipefail
    for table in iptables ip6tables; do
        for chain in INPUT OUTPUT; do
            "$table" -L "$chain" -v -n | grep -- {{ relay_only_mark }} | sed "s/^/$table $chain /" || true
            while rule="$("$table" -S "$chain" | grep -m 1 -- '--comment {{ relay_only_mark }}')"; do
                "$table" ${rule/-A/-D} || exit 1
            done
        done
    done
    RULES

[doc("Stop the network's host on the server when it runs, relay and bootstrap node together; infrastructure starts it again")]
[group('lab')]
host-down: lab-context-exists
    ssh {{ ssh_opts }} root@$({{ lab_hcloud }} server ip {{ server }}) 'if systemctl is-active --quiet {{ host_unit }}; then systemctl stop {{ host_unit }}; fi'

[doc("Start the network's host on the server unless it runs, as infrastructure set it up there, refusing with the server's name when hcloud reports the server not found and with hcloud's own error when describing it fails otherwise; creates, pushes and builds nothing")]
[group('lab')]
host-start: lab-context-exists
    #!/usr/bin/env bash
    set -euo pipefail
    if ! describe_failure="$({{ lab_hcloud }} server describe {{ server }} 2>&1 > /dev/null)"; then
        if [[ "$describe_failure" == *[Ss]"erver not found: {{ server }}"* ]]; then
            echo "no lab server {{ server }}: host-start starts a host only on a server the run already brought up and creates none" >&2
        else
            printf '%s\n' "$describe_failure" >&2
        fi
        exit 1
    fi
    just remote::server-binary-built
    address="$({{ lab_hcloud }} server ip {{ server }})"
    domain="$(LAB_SERVER={{ server }} just remote::relay-name)"
    remote() { ssh {{ ssh_opts }} root@"$address" "$@"; }
    if ! remote systemctl is-active --quiet {{ host_unit }}; then
        remote systemctl reset-failed {{ host_unit }} 2> /dev/null || true
        remote systemd-run --unit={{ host_unit }} $(printf -- '--setenv=%s ' {{ remote_host_directories }}) {{ remote_keeper }} run run-infrastructure "$address" "$domain" >&2
    fi

[doc("Wait until the server's relay completes a TLS handshake from this machine by its relay-name, with a chain the Mac's trust store verifies for that name, polling up to relay_certificate_wait_seconds, three times the 100 s a relay of 2026-11-19 took from its start to its certificate; changes nothing; at the bound fails printing, by host letter, the last handshake's error line with the name and any address replaced, and from the server whether its host unit is active, whether TCP 443 listens, and the name and time of each file in the relay's certificate cache, never their contents")]
[group('lab')]
relay-answers-tls: lab-context-exists
    #!/usr/bin/env bash
    set -euo pipefail
    relay_name="$(LAB_SERVER={{ server }} just remote::relay-name)"
    if bash just/remote/relay-answers-tls.sh {{ lab_host_letter }} "$relay_name" {{ relay_certificate_wait_seconds }}; then
        exit 0
    fi
    ssh {{ ssh_opts }} root@"$({{ lab_hcloud }} server ip {{ server }})" bash -s -- {{ lab_host_letter }} {{ host_unit }} {{ remote_relay_certificate_cache }} < just/remote/relay-state.sh
    exit 1

[doc("Wait until the events file the server's running host process holds open shows gossip.topic_joined and at least one gossip.neighbor_up, polling up to host_join_wait_seconds, sixty times the 1 s a restarted host of 2026-11-19 took from its start to both lines; at bring-up no member exists, so a host's one possible neighbor is the other host; changes nothing; prints, by host letter, the counts of those two lines and of all events lines, never a line, an id or an address; fails at the bound, or at once when no running host process holds an events file")]
[group('lab')]
host-joined: lab-context-exists
    #!/usr/bin/env bash
    set -euo pipefail
    address="$({{ lab_hcloud }} server ip {{ server }})"
    events_file="$(ssh {{ ssh_opts }} root@"$address" 'readlink -f /proc/"$(systemctl show --property=MainPID --value {{ host_unit }})"/fd/* | grep "\.events\.jsonl$"')" || events_file=""
    ssh {{ ssh_opts }} root@"$address" bash -s -- {{ lab_host_letter }} {{ host_join_wait_seconds }} "'$events_file'" < just/remote/host-joined.sh

[doc("Prove the whole lab, changing nothing on any server: relay-answers-tls for host A and host B, then host-joined for host A and host B; runs all four and exits non-zero when any fails; names hosts by letter alone and prints no address and no name that holds one, so its output can be pasted; call it before any batch of tests and after any test that kills and restores a host")]
[group('lab')]
both-hosts-serve:
    #!/usr/bin/env bash
    set -uo pipefail
    failed_checks=0
    for check in relay-answers-tls host-joined; do
        for lab_server in {{ host_a_server }} {{ host_b_server }}; do
            LAB_SERVER="$lab_server" just remote::"$check" || failed_checks=$((failed_checks + 1))
        done
    done
    [ "$failed_checks" = 0 ]

[doc("Bring the lab up whole: host A by host-up, host B's server by server-up, host B's host started by infrastructure only once host A's relay answers TLS by name, host B's relay waited for likewise, then both-hosts-serve; when that fails, host B's host is restarted once and both-hosts-serve runs again, and a second failure ends the bring-up non-zero; refuses before creating anything when the lab binary is missing")]
[group('lab')]
lab-up: lab-context-exists lab-binary-built
    #!/usr/bin/env bash
    set -euo pipefail
    LAB_SERVER={{ host_a_server }} just remote::host-up
    LAB_SERVER={{ host_b_server }} just remote::server-up
    LAB_SERVER={{ host_a_server }} just remote::relay-answers-tls
    LAB_SERVER={{ host_b_server }} just remote::infrastructure > /dev/null
    LAB_SERVER={{ host_b_server }} just remote::relay-answers-tls
    if just remote::both-hosts-serve; then
        exit 0
    fi
    echo "the lab does not serve whole: restarting host B once" >&2
    LAB_SERVER={{ host_b_server }} just remote::host-down
    LAB_SERVER={{ host_b_server }} just remote::host-start
    just remote::both-hosts-serve

[doc("Delete every resource with the lab's label, whatever the market sells, through the skill's backstop script, print just remote::list, and fail naming whatever still stands or could not be listed")]
[group('lab')]
down: lab-context-exists
    #!/usr/bin/env bash
    set -euo pipefail
    status=0
    python3 -I {{ lab_skill }}/lab-backstop.py teardown || status=1
    just remote::list || status=1
    for kind in server primary-ip firewall ssh-key; do
        if ! standing="$({{ lab_hcloud }} "$kind" list --selector {{ lab_owner_label }} --output noheader --output columns=id,name)"; then
            echo "NOT TORN DOWN: the $kind listing failed, so any $kind may still stand: {{ lab_hcloud }} $kind list --selector {{ lab_owner_label }}" >&2
            status=1
            continue
        fi
        while read -r resource_id resource_name; do
            [ -n "$resource_id" ] || continue
            echo "NOT TORN DOWN: $kind $resource_name still stands: {{ lab_hcloud }} $kind delete $resource_id" >&2
            status=1
        done <<< "$standing"
    done
    exit "$status"
