#!/bin/sh

main() {
    set -eu
    installer=$(dirname "$0")/install.sh
    [ "$(grep -cwE 'HUP|INT|PIPE|QUIT|TERM' "$installer")" -eq 1 ] || {
        printf 'expected one line of %s to name signals, the one in on_an_early_end\n' "$installer" >&2
        exit 1
    }
    for shell in sh dash; do
        if command -v "$shell" >/dev/null; then check_the_installer_under_the_shell; fi
    done
    printf 'install.sh tries the programs where it installs them, puts all programs of an archive in place or none and leaves nothing else there, names the file for the PATH line, Claude Code or pi in its next step, and the plugin update after a replacement only\n'
}

check_the_installer_under_the_shell() {
    scratch=$(mktemp -d)
    releases=$scratch/releases
    failures=0

    two_programs='estafette estafette-bridge-claude'
    three_programs="$two_programs estafette-keeper"
    publish_a_release_for_every_target 9.9.9 "$three_programs"
    publish_a_release_for_every_target 0.3.0 "$two_programs"
    mkdir -p "$releases/latest/download"
    cp "$releases/download/v9.9.9/SHA256SUMS" "$releases/latest/download/"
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

    plugin_update_line='If you use the Claude Code plugin or the extension for pi, it must be of this version too, or your sessions join no network or join as another member; beside an older one, a session handed both its key and an invitation joins as itself. For the newest: claude plugin marketplace update estafette && claude plugin update estafette@estafette, or pi update --extensions. For an older one: https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#go-back-to-an-older-version'
    for program in $three_programs; do
        write_program "$scratch/only-$program/$program"
        expect_last_line "$plugin_update_line" PATH=$system_path ESTAFETTE_INSTALL_DIR="$scratch/only-$program"
    done

    first=$scratch/first
    all_installed="Installed estafette 9.9.9: estafette, estafette-bridge-claude and estafette-keeper are in"
    expect_no_word_of_the_plugin "$all_installed $first." PATH=$system_path ESTAFETTE_INSTALL_DIR="$first"
    expect_last_line "$plugin_update_line" PATH=$system_path ESTAFETTE_INSTALL_DIR="$first"

    first_finished_later=$scratch/first-finished-later
    write_program "$first_finished_later/estafette"
    true >"$first_finished_later/.estafette.before"
    expect_no_word_of_the_plugin "$all_installed $first_finished_later." PATH=$system_path ESTAFETTE_INSTALL_DIR="$first_finished_later"

    expect "$all_installed $directory." PATH=$system_path
    expect_in "$directory" "$three_programs" 9.9.9

    home=$scratch/home-of-two
    directory=$home/.local/bin
    expect "Installed estafette 0.3.0: estafette and estafette-bridge-claude are in $directory." PATH=$system_path ESTAFETTE_VERSION=0.3.0
    expect_in "$directory" "$two_programs" 0.3.0

    refused_and_nothing_installed='so nothing was installed; mend that and run this again.'
    expect_refusal "estafette-keeper could not be put into $directory (mv: refused), $refused_and_nothing_installed" "PATH=$(failing_at '*/estafette-keeper*' mv):$system_path"
    expect_in "$directory" "$two_programs" 0.3.0
    expect_refusal "estafette-bridge-claude could not be put into $directory (cp: refused), $refused_and_nothing_installed" "PATH=$(failing_at '*/estafette-bridge-claude*' cp):$system_path"
    expect_in "$directory" "$two_programs" 0.3.0
    home_without_any=$scratch/home-without-any
    mkdir "$home_without_any"
    expect_refusal "estafette-keeper could not be put into $home_without_any/.local/bin (mv: refused), $refused_and_nothing_installed" "PATH=$(failing_at '*/estafette-keeper*' mv):$system_path" ESTAFETTE_INSTALL_DIR="$home_without_any/.local/bin"
    expect_in "$home_without_any" '' ''
    mkdir "$directory/estafette-keeper"
    expect "estafette install: $directory/estafette-keeper is a directory, so nothing was installed; move it away and run this again." PATH=$system_path
    rmdir "$directory/estafette-keeper"
    expect_in "$directory" "$two_programs" 0.3.0

    update_fails='(mv: refused); mend that and run this again. Not every program there is as before; there now:'
    one_new='estafette 9.9.9, estafette-bridge-claude 0.3.0, no estafette-keeper. This puts all as before:'
    put_back="mv -f \"$directory/.estafette.before\" \"$directory/estafette\""
    path=$(failing_at '*/estafette-keeper*|*/.estafette.before\ *' mv):$system_path
    for each_time in 'the update' 'the same again'; do
        expect "estafette install: estafette-keeper could not be put into $directory $update_fails $one_new $put_back" "PATH=$path"
        expect_the_old_one_kept_beside 9.9.9 "$each_time"
    done
    path=$(machine_whose curl "echo 'curl: (37) no such file' >&2; exit 37"):$system_path
    expect "estafette install: file://$releases/download/v7.7.7/SHA256SUMS could not be downloaded (curl: (37) no such file), so nothing was installed; check the version, the connection and the disk space, and run this again. Not every program there is as before; there now: $one_new $put_back" "PATH=$path" ESTAFETTE_VERSION=7.7.7
    expect_the_old_one_kept_beside 9.9.9 'a version that is not there'
    path=$(failing_at '*/estafette-bridge-claude*|*/.estafette.before\ *' mv):$system_path
    expect "estafette install: estafette-bridge-claude could not be put into $directory $update_fails estafette 0.3.0, ${one_new#*, } $put_back" "PATH=$path" ESTAFETTE_VERSION=0.3.0
    expect_the_old_one_kept_beside 0.3.0 'another version'
    sh -c "$put_back"
    expect_in "$directory" "$two_programs" 0.3.0

    leave_estafette_new "$directory"
    expect_refusal "estafette-bridge-claude could not be put into $directory (cp: refused), $refused_and_nothing_installed" "PATH=$(failing_at '*/estafette-bridge-claude*' cp):$system_path"
    expect_in "$directory" "$two_programs" 0.3.0
    leave_estafette_new "$directory"
    expect "$all_installed $directory." PATH=$system_path
    expect_in "$directory" "$three_programs" 9.9.9

    home=$scratch/home-of-one-left
    directory=$home/.local/bin
    take_away="rm -f \"$directory/estafette\" \"$directory/.estafette.before\""
    path=$(failing_at '*/estafette-keeper*' mv):$(failing_at '*/bin/estafette' rm):$system_path
    for each_time in 'the first' 'the same again'; do
        expect "estafette install: estafette-keeper could not be put into $directory $update_fails estafette 9.9.9, no estafette-bridge-claude, no estafette-keeper. This puts all as before: $take_away" "PATH=$path"
    done
    expect_refusal "estafette-keeper could not be put into $directory (mv: refused), $refused_and_nothing_installed" "PATH=$(failing_at '*/estafette-keeper*' mv):$system_path"
    expect_in "$directory" '' ''
    path=$(failing_at '*/estafette-keeper*' mv):$(failing_at '*/bin/estafette' rm):$system_path
    expect "estafette install: estafette-keeper could not be put into $directory $update_fails estafette 9.9.9, no estafette-bridge-claude, no estafette-keeper. This puts all as before: $take_away" "PATH=$path"
    sh -c "$take_away"
    expect_in "$directory" '' ''

    home=$scratch/home-without-room
    directory=$home/.local/bin
    expect "Installed estafette 0.3.0: estafette and estafette-bridge-claude are in $directory." PATH=$system_path ESTAFETTE_VERSION=0.3.0
    path=$(machine_that_once_unpacked 'mkdir "$4/.estafette-keeper.copy"'):$system_path
    no_room_for_the_keeper="estafette-keeper could not be put into $directory (.*), $refused_and_nothing_installed"
    expect_refusal "$no_room_for_the_keeper" "PATH=$path"
    expect_in "$directory" "$two_programs" 0.3.0
    leave_estafette_new "$directory"
    expect_refusal "$no_room_for_the_keeper" "PATH=$path"
    expect_in "$directory" "$two_programs" 0.3.0

    only_here=$scratch/only-here
    expect "$all_installed $only_here." "PATH=$(machine_running_programs_only_from "$only_here"):$system_path" ESTAFETTE_INSTALL_DIR="$only_here"
    expect_in "$only_here" "$three_programs" 9.9.9

    unread=$scratch/unread
    run_installer PATH=$system_path ESTAFETTE_INSTALL_DIR="$unread" 2>/dev/null | :
    expect_in "$unread" "$three_programs" 9.9.9

    signalled_early=$scratch/signalled-early
    expect "$all_installed $signalled_early." "PATH=$(machine_signalling_the_installer_after mktemp QUIT '*'):$system_path" ESTAFETTE_INSTALL_DIR="$signalled_early"
    expect_in "$signalled_early" "$three_programs" 9.9.9

    for signal in QUIT TERM; do
        interrupted=$scratch/interrupted-by-$signal
        mkdir "$interrupted"
        run_installer "PATH=$(machine_that_once_unpacked "ls -ld \"\$4\" | cut -c 1-10 >'$scratch/rights'; kill -$signal \$PPID"):$system_path" ESTAFETTE_INSTALL_DIR="$interrupted/new/bin" >/dev/null 2>&1 || true
        expect_in "$interrupted" '' ''
    done
    printed=$(cat "$scratch/rights")
    [ "$printed" = drwx------ ] || report_failure 'the programs unpacked where the person alone has rights'

    halfway=$scratch/halfway
    mkdir "$halfway"
    longer_than_any_name=$(printf '%0300d' 0)
    run_installer PATH=$system_path ESTAFETTE_INSTALL_DIR="$halfway/made/$longer_than_any_name" >/dev/null 2>&1 || true
    expect_in "$halfway" '' ''

    unwritable=$scratch/unwritable
    mkdir -m 500 "$unwritable"
    [ -w "$unwritable" ] || expect_refusal "$unwritable cannot be written to, so set ESTAFETTE_INSTALL_DIR to a directory you own and run this again." PATH=$system_path ESTAFETTE_INSTALL_DIR="$unwritable/new/bin"

    full=$scratch/full
    mkdir "$full"
    expect_refusal "no directory could be made in $full/new/bin (mktemp: No space left on device), so nothing was installed; mend that, or set ESTAFETTE_INSTALL_DIR to another directory, and run this again." "PATH=$(machine_whose mktemp "echo 'mktemp: No space left on device' >&2; exit 1"):$system_path" ESTAFETTE_INSTALL_DIR="$full/new/bin"
    expect_in "$full" '' ''

    expect_refusal "estafette-9.9.9-.*\.tar\.gz could not be unpacked (tar: gzip: Cannot exec), so nothing was installed; check the disk space, or mend what is named here, and run this again." "PATH=$(machine_whose tar "echo 'tar: gzip: Cannot exec' >&2; exit 2"):$system_path" ESTAFETTE_INSTALL_DIR="$full/new/bin"

    expect_refusal "file://$releases/download/v0.0.0/SHA256SUMS could not be downloaded (curl: (37) .*), so nothing was installed; check the version, the connection and the disk space, and run this again." PATH=$system_path ESTAFETTE_VERSION=0.0.0 ESTAFETTE_INSTALL_DIR="$full/new/bin"

    warned=$scratch/warned
    expect "$all_installed $warned." "PATH=$(machine_whose mktemp "echo 'a library was not loaded' >&2; PATH=$system_path mktemp \"\$@\""):$system_path" ESTAFETTE_INSTALL_DIR="$warned"

    for program in $three_programs; do
        expect_refusal "the downloaded $program does not run in $full/new/bin (exit status 3), so nothing was installed; .*" "PATH=$(machine_that_once_unpacked "echo 'exit 3' | tee -a \"\$4\"/*/$program >/dev/null"):$system_path" ESTAFETTE_INSTALL_DIR="$full/new/bin"
        expect_in "$full" '' ''
    done

    for signal in HUP TERM; do
        ended_early=$scratch/ended-early-by-$signal
        expect "Installed estafette 0.3.0: estafette and estafette-bridge-claude are in $ended_early." PATH=$system_path ESTAFETTE_VERSION=0.3.0 ESTAFETTE_INSTALL_DIR="$ended_early"
        run_installer "PATH=$(machine_signalling_the_installer_after cp "$signal" '*/estafette-bridge-claude*'):$system_path" ESTAFETTE_INSTALL_DIR="$ended_early" >/dev/null 2>&1 || true
        expect_in "$ended_early" "$two_programs" 0.3.0
        run_installer "PATH=$(machine_signalling_the_installer_after mv "$signal" '*/estafette-bridge-claude*'):$system_path" ESTAFETTE_INSTALL_DIR="$ended_early" >/dev/null 2>&1 || true
        expect_in "$ended_early" "$three_programs" 9.9.9
    done

    that_kills_the_program="echo 'kill -KILL \$\$' | tee -a \"\$4\"/*/estafette >/dev/null"
    nowhere=$scratch/nowhere
    mkdir "$nowhere"
    does_not_run="the downloaded estafette does not run in $nowhere/new/bin"
    expect_refusal "$does_not_run (.*Permission denied), so nothing was installed; .*" "PATH=$(machine_running_programs_only_from "$scratch/another-directory"):$system_path" ESTAFETTE_INSTALL_DIR="$nowhere/new/bin"
    expect_in "$nowhere" '' ''
    expect_refusal "$does_not_run (exit status 137), so nothing was installed; where this directory lets no program run, set ESTAFETTE_INSTALL_DIR to one that does; otherwise use Linux with glibc 2.35 or newer, or build from source with .*" "PATH=$(machine_that_once_unpacked "$that_kills_the_program"):$system_path" ESTAFETTE_INSTALL_DIR="$nowhere/new/bin"

    [ "$failures" -eq 0 ] || {
        printf 'under %s: %s failures\n' "$shell" "$failures" >&2
        exit 1
    }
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

machine_signalling_the_installer_after() {
    command=$1 signal=$2 words=$3
    machine_whose "$command" "PATH=$system_path
$command \"\$@\" || exit
case \"\$*\" in $words) ;; *) exit ;; esac
signalled=\$PPID
while ps -o args= -p \$signalled | grep -qF -e '$installer'; do
    above=\$(ps -o ppid= -p \$signalled)
    kill -$signal \$signalled
    signalled=\$above
done"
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

failing_at() {
    write_program "$scratch/failing-$2/$2"
    printf 'case "$*" in %s) echo "%s: refused" >&2; exit 1 ;; esac\nexec /bin/%s "$@"\n' "$1" "$2" "$2" >>"$scratch/failing-$2/$2"
    printf '%s\n' "$scratch/failing-$2"
}

leave_estafette_new() {
    mv "$1/estafette" "$1/.estafette.before"
    cp "$scratch/estafette-9.9.9-aarch64-apple-darwin/estafette" "$1/estafette"
}

expect_the_old_one_kept_beside() {
    [ "$("$directory/.estafette.before"), $("$directory/estafette"), $("$directory/estafette-bridge-claude")" = "estafette 0.3.0, estafette $1, estafette-bridge-claude 0.3.0" ] || {
        failures=$((failures + 1))
        printf 'after %s the programs do not stand as the installer told\n\n' "$2" >&2
    }
}

expect_in() {
    found=$(ls -A "$1" | tr '\n' ' ')
    [ "$found" = "${2:+$2 }" ] || {
        failures=$((failures + 1))
        printf 'expected in %s: %s\nfound: %s\n\n' "$1" "$2" "$found" >&2
    }
    for program in $2; do
        [ "$("$1/$program")" = "$program $3" ] || {
            failures=$((failures + 1))
            printf '%s in %s is not the one of %s\n\n' "$program" "$1" "$3" >&2
        }
    done
}

publish_a_release_for_every_target() {
    version=$1
    archives=$releases/download/v$version
    mkdir -p "$archives"
    for target in aarch64-apple-darwin x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu; do
        name=estafette-$version-$target
        for program in $2; do
            write_program "$scratch/$name/$program"
            printf 'case ${1:---version} in --version) echo %s %s ;; *) exit 2 ;; esac\n' "$program" "$version" >>"$scratch/$name/$program"
        done
        tar -czf "$archives/$name.tar.gz" -C "$scratch" "$name"
        printf '%s  %s\n' "$(sum_of "$archives/$name.tar.gz")" "$name.tar.gz"
    done >"$archives/SHA256SUMS"
}

sum_of() {
    if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d ' ' -f 1
}

run_installer() {
    env -i HOME="$home" ESTAFETTE_RELEASES_URL="file://$releases" "$@" "$(command -v "$shell")" "$installer"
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
