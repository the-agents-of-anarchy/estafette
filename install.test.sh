#!/bin/sh

main() {
    set -eu
    installer=$(dirname "$0")/install.sh
    shell=sh
    scratch=$(mktemp -d)
    releases=$scratch/releases
    failures=0

    publish_a_release_for_every_target
    home=$scratch/home
    directory=$home/.local/bin
    not_on_path="$directory is not on your PATH"
    path_line="export PATH=\"$directory:\$PATH\""

    system_path=/usr/bin:/bin
    expect "$not_on_path; add this line to ~/.zshrc: $path_line" SHELL=/bin/zsh PATH=$system_path
    expect "$not_on_path; add this line to ~/.bash_profile: $path_line" SHELL=/bin/bash "PATH=$(uname_of Darwin arm64):$system_path"
    expect "$not_on_path; add this line to ~/.bashrc: $path_line" SHELL=/usr/local/bin/bash "PATH=$(uname_of Linux x86_64):$system_path"
    expect "$not_on_path; add this line to your shell's profile: $path_line" SHELL=/usr/bin/fish PATH=$system_path
    expect "$not_on_path; add this line to your shell's profile: $path_line" SHELL= PATH=$system_path

    older=$scratch/older
    write_program "$older/estafette"
    hidden="Your shell finds $older/estafette first, which hides what was just installed"
    expect "$hidden; add this line to ~/.zshrc: $path_line" SHELL=/bin/zsh "PATH=$older:$directory:$system_path"

    either_harness='Next: connect Claude Code or pi and open two sessions'
    expect "$either_harness, as https://github.com/the-agents-of-anarchy/estafette#start shows." PATH=$system_path

    plugin_update_line='If you use the Claude Code plugin, update it too, or messages can be held unseen: claude plugin marketplace update estafette && claude plugin update estafette@estafette'
    for program in estafette estafette-bridge-claude; do
        write_program "$scratch/only-$program/$program"
        expect_last_line "$plugin_update_line" PATH=$system_path ESTAFETTE_INSTALL_DIR="$scratch/only-$program"
    done

    first=$scratch/first
    expect_no_word_of_the_plugin "Installed estafette $version: estafette and estafette-bridge-claude are in $first." PATH=$system_path ESTAFETTE_INSTALL_DIR="$first"
    expect_last_line "$plugin_update_line" PATH=$system_path ESTAFETTE_INSTALL_DIR="$first"

    broken=$scratch/broken
    write_program "$broken/estafette"
    write_program "$broken/estafette-bridge-claude/estafette-bridge-claude/in-the-way"
    expect_refusal "estafette-bridge-claude could not be put into $broken (mv: .*), so this release is not installed whole; mend that and run this again." PATH=$system_path ESTAFETTE_INSTALL_DIR="$broken"

    only_here=$scratch/only-here
    expect "Installed estafette $version: estafette and estafette-bridge-claude are in $only_here." "PATH=$(machine_running_programs_only_from "$only_here"):$system_path" ESTAFETTE_INSTALL_DIR="$only_here"
    expect_to_hold "$only_here" "$(printf 'estafette\nestafette-bridge-claude')"

    shell_that_runs_no_exit_trap_at_a_signal=/bin/dash
    [ ! -x "$shell_that_runs_no_exit_trap_at_a_signal" ] || shell=$shell_that_runs_no_exit_trap_at_a_signal
    unread=$scratch/unread
    run_installer PATH=$system_path ESTAFETTE_INSTALL_DIR="$unread" 2>/dev/null | :
    expect_to_hold "$unread" "$(printf 'estafette\nestafette-bridge-claude')"

    that_signals_each_shell_of_the_installer="PATH=$system_path
mktemp \"\$@\"
signalled=\$PPID
while ps -o args= -p \$signalled | grep -qF -e '$installer'; do
    above=\$(ps -o ppid= -p \$signalled)
    kill -QUIT \$signalled
    signalled=\$above
done"
    signalled_early=$scratch/signalled-early
    expect "Installed estafette $version: estafette and estafette-bridge-claude are in $signalled_early." "PATH=$(machine_whose mktemp "$that_signals_each_shell_of_the_installer"):$system_path" ESTAFETTE_INSTALL_DIR="$signalled_early"
    expect_to_hold "$signalled_early" "$(printf 'estafette\nestafette-bridge-claude')"

    for signal in QUIT TERM; do
        interrupted=$scratch/interrupted-by-$signal
        mkdir "$interrupted"
        run_installer "PATH=$(machine_that_once_unpacked "ls -ld \"\$4\" | cut -c 1-10 >'$scratch/rights'; kill -$signal \$PPID"):$system_path" ESTAFETTE_INSTALL_DIR="$interrupted/new/bin" >/dev/null 2>&1 || true
        expect_to_hold "$interrupted" ''
    done
    shell=sh
    printed=$(cat "$scratch/rights")
    [ "$printed" = drwx------ ] || report_failure 'the programs unpacked where the person alone has rights'

    halfway=$scratch/halfway
    mkdir "$halfway"
    longer_than_any_name=$(printf '%0300d' 0)
    run_installer PATH=$system_path ESTAFETTE_INSTALL_DIR="$halfway/made/$longer_than_any_name" >/dev/null 2>&1 || true
    expect_to_hold "$halfway" ''

    unwritable=$scratch/unwritable
    mkdir -m 500 "$unwritable"
    [ -w "$unwritable" ] || expect_refusal "$unwritable cannot be written to, so set ESTAFETTE_INSTALL_DIR to a directory you own and run this again." PATH=$system_path ESTAFETTE_INSTALL_DIR="$unwritable/new/bin"

    full=$scratch/full
    mkdir "$full"
    expect_refusal "no directory could be made in $full/new/bin (mktemp: No space left on device), so nothing was installed; mend that, or set ESTAFETTE_INSTALL_DIR to another directory, and run this again." "PATH=$(machine_whose mktemp "echo 'mktemp: No space left on device' >&2; exit 1"):$system_path" ESTAFETTE_INSTALL_DIR="$full/new/bin"
    expect_to_hold "$full" ''

    expect_refusal "estafette-$version-.*\.tar\.gz could not be unpacked (tar: gzip: Cannot exec), so nothing was installed; check the disk space, or mend what is named here, and run this again." "PATH=$(machine_whose tar "echo 'tar: gzip: Cannot exec' >&2; exit 2"):$system_path" ESTAFETTE_INSTALL_DIR="$full/new/bin"

    expect_refusal "file://$releases/download/v0.0.0/SHA256SUMS could not be downloaded (curl: (37) .*), so nothing was installed; check the version, the connection and the disk space, and run this again." PATH=$system_path ESTAFETTE_VERSION=0.0.0 ESTAFETTE_INSTALL_DIR="$full/new/bin"

    warned=$scratch/warned
    expect "Installed estafette $version: estafette and estafette-bridge-claude are in $warned." "PATH=$(machine_whose mktemp "echo 'a library was not loaded' >&2; PATH=$system_path mktemp \"\$@\""):$system_path" ESTAFETTE_INSTALL_DIR="$warned"

    that_kills_the_program="echo 'kill -KILL \$\$' | tee -a \"\$4\"/*/estafette >/dev/null"
    nowhere=$scratch/nowhere
    mkdir "$nowhere"
    does_not_run="the downloaded estafette does not run in $nowhere/new/bin"
    expect_refusal "$does_not_run (.*Permission denied), so nothing was installed; .*" "PATH=$(machine_running_programs_only_from "$scratch/another-directory"):$system_path" ESTAFETTE_INSTALL_DIR="$nowhere/new/bin"
    expect_to_hold "$nowhere" ''
    expect_refusal "$does_not_run (exit status 137), so nothing was installed; where this directory lets no program run, set ESTAFETTE_INSTALL_DIR to one that does; otherwise use Linux with glibc 2.35 or newer, or build from source with .*" "PATH=$(machine_that_once_unpacked "$that_kills_the_program"):$system_path" ESTAFETTE_INSTALL_DIR="$nowhere/new/bin"

    [ "$failures" -eq 0 ] || exit 1
    printf 'install.sh names the file for the PATH line, Claude Code or pi in its next step, and the plugin update after a replacement only; it tries the programs where it installs them and leaves nothing else there\n'
}

uname_of() {
    write_program "$scratch/$1/uname"
    printf 'case $1 in -s) echo %s ;; -m) echo %s ;; esac\n' "$1" "$2" >>"$scratch/$1/uname"
    printf '%s\n' "$scratch/$1"
}

machine_running_programs_only_from() {
    machine_that_once_unpacked "case \$4 in \"$1\"/*) ;; *) chmod -x \"\$4\"/*/estafette* ;; esac"
}

machine_that_once_unpacked() {
    machine_whose tar "PATH=$system_path tar \"\$@\" || exit
$1"
}

machine_whose() {
    machine=$(mktemp -d "$scratch/machine.XXXXXX")
    write_program "$machine/$1"
    printf '%s\n' "$2" >>"$machine/$1"
    printf '%s\n' "$machine"
}

write_program() {
    mkdir -p "$(dirname "$1")"
    printf '#!/bin/sh\n' >"$1"
    chmod +x "$1"
}

publish_a_release_for_every_target() {
    version=9.9.9
    archives=$releases/download/v$version
    mkdir -p "$archives" "$releases/latest/download"
    for target in aarch64-apple-darwin x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu; do
        name=estafette-$version-$target
        write_program "$scratch/$name/estafette"
        write_program "$scratch/$name/estafette-bridge-claude"
        tar -czf "$archives/$name.tar.gz" -C "$scratch" "$name"
        printf '%s  %s\n' "$(sum_of "$archives/$name.tar.gz")" "$name.tar.gz"
    done >"$releases/latest/download/SHA256SUMS"
}

sum_of() {
    if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d ' ' -f 1
}

run_installer() {
    env -i HOME="$home" ESTAFETTE_RELEASES_URL="file://$releases" "$@" "$shell" "$installer"
}

report_failure() {
    failures=$((failures + 1))
    printf 'expected %s\nprinted:\n%s\n\n' "$1" "$printed" >&2
}

expect() {
    expected=$1
    shift
    printed=$(run_installer "$@" 2>&1) || true
    printf '%s\n' "$printed" | grep -qxF -e "$expected" && return
    report_failure "the line: $expected"
}

expect_refusal() {
    expected="estafette install: $1"
    shift
    status=0
    printed=$(run_installer "$@" 2>&1) || status=$?
    [ "$status" -eq 1 ] && printf '%s\n' "$printed" | grep -qx -e "$expected" &&
        ! printf '%s\n' "$printed" | grep -qF -e 'claude plugin' && return
    report_failure "exit 1, no word of the plugin, and the line: $expected"
}

expect_to_hold() {
    printed=$(ls -A "$1")
    [ "$printed" = "$2" ] && return
    report_failure "in $1 nothing but: $2"
}

expect_last_line() {
    expected=$1
    shift
    status=0
    printed=$(run_installer "$@") || status=$?
    [ "$status" -eq 0 ] && [ "$(printf '%s\n' "$printed" | tail -n 1)" = "$expected" ] && return
    report_failure "exit 0 and, last on stdout: $expected"
}

expect_no_word_of_the_plugin() {
    expected=$1
    shift
    status=0
    printed=$(run_installer "$@" 2>&1) || status=$?
    [ "$status" -eq 0 ] && printf '%s\n' "$printed" | grep -qxF -e "$expected" &&
        ! printf '%s\n' "$printed" | grep -qF -e 'claude plugin' && return
    report_failure "exit 0, no word of the plugin, and the line: $expected"
}

main
