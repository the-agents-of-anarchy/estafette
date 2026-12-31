#!/bin/sh
# Installs the newest estafette release:
#   curl -fsSL https://raw.githubusercontent.com/the-agents-of-anarchy/estafette/main/install.sh | sh
# ESTAFETTE_VERSION takes another release and ESTAFETTE_INSTALL_DIR another directory; set either before "sh", not before "curl".
# Everything stands in main, called on the last line, so a download cut short runs nothing.

main() {
    set -eu
    repository=https://github.com/the-agents-of-anarchy/estafette
    releases=${ESTAFETTE_RELEASES_URL:-$repository/releases}
    from_source="build from source with \"cargo install --locked --git $repository estafette estafette-bridge-claude estafette-keeper\""

    every_program='estafette estafette-bridge-claude estafette-keeper'
    directory=
    refuse() {
        printf 'estafette install: %s%s\n' "$1" "$(what_is_not_as_before)" >&2
        exit 1
    }
    what_was_said() {
        exit_status=$1
        said=$2
        printf '%s\n' "${said:-exit status $exit_status}" | head -n 1
    }
    has_its_before() {
        [ -e "$directory/.$1.before" ] || [ -L "$directory/.$1.before" ]
    }
    had_none_before() {
        [ ! -L "$directory/.$1.before" ] && [ ! -s "$directory/.$1.before" ]
    }
    is_any_not_as_before() {
        [ -n "$directory" ] || return
        for program in $every_program; do
            if has_its_before "$program"; then return 0; fi
        done
        return 1
    }
    what_is_not_as_before() {
        is_any_not_as_before || return 0
        there_now=
        undo=
        for program in $every_program; do
            there_now="${there_now:+$there_now, }$(version_in_place "$program")"
            has_its_before "$program" || continue
            if had_none_before "$program"; then
                act="rm -f \"$directory/$program\" \"$directory/.$program.before\""
            else
                act="mv -f \"$directory/.$program.before\" \"$directory/$program\""
            fi
            undo="${undo:+$undo; }$act"
        done
        printf ' Not every program there is as before; there now: %s. This puts all as before: %s' "$there_now" "$undo"
    }
    version_in_place() {
        [ -e "$directory/$1" ] || {
            printf 'no %s' "$1"
            return
        }
        told=$("$directory/$1" --version </dev/null 2>/dev/null | head -n 1)
        case $told in
            "$1 "*) printf '%s' "$told" ;;
            *) printf '%s of an unknown version' "$1" ;;
        esac
    }

    system="$(uname -s) $(uname -m)"
    # A shell under Rosetta reports x86_64 on Apple silicon.
    if [ "$system" = 'Darwin x86_64' ] && [ "$(sysctl -n hw.optional.arm64 2>/dev/null)" = 1 ]; then
        system='Darwin arm64'
    fi
    case $system in
        'Darwin arm64') target=aarch64-apple-darwin ;;
        'Linux x86_64') target=x86_64-unknown-linux-gnu ;;
        'Linux aarch64') target=aarch64-unknown-linux-gnu ;;
        *) refuse "no download exists for $system, so nothing was changed; $from_source." ;;
    esac

    directory=${ESTAFETTE_INSTALL_DIR:-${HOME:+$HOME/.local/bin}}
    [ -n "$directory" ] || refuse 'HOME is not set, so set ESTAFETTE_INSTALL_DIR to the directory to install into.'
    command -v curl >/dev/null || refuse 'curl is missing, so install it and run this again.'
    if command -v sha256sum >/dev/null; then
        sum=sha256sum
    elif command -v shasum >/dev/null; then
        sum='shasum -a 256'
    else
        refuse 'sha256sum and shasum are both missing, so install one and run this again.'
    fi

    standing=$directory
    until [ -d "$standing" ]; do standing=$(dirname "$standing"); done
    [ -w "$standing" ] || refuse "$standing cannot be written to, so set ESTAFETTE_INSTALL_DIR to a directory you own and run this again."
    scratch=
    clear_up() {
        rm -rf "$scratch"
        emptied=$directory
        while [ "$emptied" != "$standing" ] && { [ ! -e "$emptied" ] || rmdir "$emptied" 2>/dev/null; }; do emptied=$(dirname "$emptied"); done
    }
    trap clear_up EXIT
    on_an_early_end() {
        trap "$1" HUP INT PIPE QUIT TERM
    }
    keep_signals_from_mixing_releases() {
        on_an_early_end ''
    }
    on_an_early_end ''
    made=$(mkdir -p "$directory" 2>&1 && mktemp -d "$directory/.estafette-install.XXXXXX" 2>&1) ||
        refuse "no directory could be made in $directory ($(what_was_said $? "$made")), so nothing was installed; mend that, or set ESTAFETTE_INSTALL_DIR to another directory, and run this again."
    scratch=$directory/.estafette-install.${made##*/.estafette-install.}
    on_an_early_end 'exit 1'
    fetch() { # address, file name
        failure=$(curl -fsSL -o "$scratch/$2" "$1" 2>&1) ||
            refuse "$1 could not be downloaded ($(what_was_said $? "$failure")), so nothing was installed; check the version, the connection and the disk space, and run this again."
    }

    version=${ESTAFETTE_VERSION:-}
    version=${version#v}
    if [ -n "$version" ]; then
        fetch "$releases/download/v$version/SHA256SUMS" SHA256SUMS
    else
        fetch "$releases/latest/download/SHA256SUMS" SHA256SUMS
    fi
    set -- $(grep "  estafette-[0-9][^ ]*-$target\.tar\.gz\$" "$scratch/SHA256SUMS")
    [ $# -eq 2 ] || refuse "SHA256SUMS of the release names no single archive for $target, so nothing was installed; $from_source."
    expected=$1
    archive=$2
    version=${archive#estafette-}
    version=${version%"-$target.tar.gz"}
    fetch "$releases/download/v$version/$archive" "$archive"

    set -- $($sum "$scratch/$archive")
    [ "${1:-}" = "$expected" ] || refuse "$archive has the sum ${1:-none} where the release lists $expected, so nothing was installed; run this again, and report it if it repeats."
    failure=$(tar -xzof "$scratch/$archive" -C "$scratch" 2>&1) ||
        refuse "$archive could not be unpacked ($(what_was_said $? "$failure")), so nothing was installed; check the disk space, or mend what is named here, and run this again."
    unpacked=$scratch/${archive%.tar.gz}
    programs='estafette estafette-bridge-claude'
    programs_named='estafette and estafette-bridge-claude'
    if [ -f "$unpacked/estafette-keeper" ]; then
        programs="$programs estafette-keeper"
        programs_named='estafette, estafette-bridge-claude and estafette-keeper'
    fi
    for program in $programs; do
        failure=$("$unpacked/$program" --version 2>&1 >/dev/null) ||
            refuse "the downloaded $program does not run in $directory ($(what_was_said $? "$failure")), so nothing was installed; where this directory lets no program run, set ESTAFETTE_INSTALL_DIR to one that does; otherwise use Linux with glibc 2.35 or newer, or $from_source."
    done
    for program in $programs; do
        [ ! -d "$directory/$program" ] || refuse "$directory/$program is a directory, so nothing was installed; move it away and run this again."
    done
    placed=
    from_an_earlier_run=
    for program in $every_program; do
        if has_its_before "$program"; then from_an_earlier_run="$from_an_earlier_run $program"; fi
    done
    keep_what_was_before() {
        ! has_its_before "$1" || return 0
        if [ -e "$directory/$1" ] || [ -L "$directory/$1" ]; then
            cp -RPp "$directory/$1" "$scratch/.$1.copy" || return
        else
            true >"$scratch/.$1.copy" || return
        fi
        mv -f "$scratch/.$1.copy" "$directory/.$1.before"
    }
    put_everything_back() {
        for program in $every_program; do
            has_its_before "$program" || continue
            case "$placed $from_an_earlier_run " in
                *" $program "*) put_back "$program" || : ;;
                *) rm -f "$directory/.$program.before" || : ;;
            esac
        done
    }
    put_back() {
        if had_none_before "$1"; then
            rm -f "$directory/$1" && rm -f "$directory/.$1.before"
        else
            mv -f "$directory/.$1.before" "$directory/$1"
        fi
    }
    give_up_on() {
        not_placed=$1 said=$2
        put_everything_back
        is_any_not_as_before || refuse "$not_placed could not be put into $directory ($said), so nothing was installed; mend that and run this again."
        refuse "$not_placed could not be put into $directory ($said); mend that and run this again."
    }
    on_an_early_end 'put_everything_back; exit 1'
    for program in $programs; do
        failure=$(keep_what_was_before "$program" 2>&1) || give_up_on "$program" "$(what_was_said $? "$failure")"
    done
    keep_signals_from_mixing_releases
    for program in $programs; do
        failure=$(mv -f "$unpacked/$program" "$directory/$program" 2>&1) || give_up_on "$program" "$(what_was_said $? "$failure")"
        placed="$placed $program"
    done
    replaced=
    for program in $every_program; do
        had_none_before "$program" || replaced=yes
        rm -f "$directory/.$program.before" || printf 'estafette install: remove %s, which a later run takes for the program from before.\n' "$directory/.$program.before" >&2
    done
    on_an_early_end 'exit 1'

    printf 'Installed estafette %s: %s are in %s.\n' "$version" "$programs_named" "$directory"
    # The files the user's shell finds by these names, where they are not the installed ones.
    others=
    for program in $programs; do
        found=$(command -v "$program") || continue
        [ "$found" -ef "$directory/$program" ] || others="${others:+$others and }$found"
    done
    case "$system ${SHELL:-}" in
        */zsh) profile='~/.zshrc' ;;
        Darwin*/bash) profile='~/.bash_profile' ;;
        */bash) profile='~/.bashrc' ;;
        *) profile="your shell's profile" ;;
    esac
    case ":${PATH:-}:" in
        *":${directory%/}:"* | *":${directory%/}/:"*)
            [ -z "$others" ] || printf 'Your shell finds %s first, which hides what was just installed; add this line to %s: export PATH="%s:$PATH"\n' "$others" "$profile" "$directory" ;;
        *) printf '%s is not on your PATH%s; add this line to %s: export PATH="%s:$PATH"\n' "$directory" "${others:+, so your shell runs $others instead of what was just installed}" "$profile" "$directory" ;;
    esac
    printf 'Next: connect Claude Code or pi and open two sessions, as %s#start shows.\n' "$repository"
    [ -z "$replaced" ] || printf 'If you use the Claude Code plugin or the extension for pi, it must be of this version too, or your sessions join no network or join as another member; beside an older one, a session handed both its key and an invitation joins as itself. For the newest: claude plugin marketplace update estafette && claude plugin update estafette@estafette, or pi update --extensions. For an older one: https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#go-back-to-an-older-version\n'
}

main
