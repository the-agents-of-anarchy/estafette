#!/bin/sh
# Installs the newest estafette release:
#   curl -fsSL https://raw.githubusercontent.com/the-agents-of-anarchy/estafette/main/install.sh | sh
# ESTAFETTE_VERSION takes another release and ESTAFETTE_INSTALL_DIR another directory; set either before "sh", not before "curl".
# Everything stands in main, called on the last line, so a download cut short runs nothing.

main() {
    set -eu
    repository=https://github.com/the-agents-of-anarchy/estafette
    releases=${ESTAFETTE_RELEASES_URL:-$repository/releases}
    from_source="build from source with \"cargo install --locked --git $repository estafette estafette-bridge-claude\""

    refuse() {
        printf 'estafette install: %s\n' "$1" >&2
        exit 1
    }
    what_was_said() {
        exit_status=$1
        said=$2
        printf '%s\n' "${said:-exit status $exit_status}" | head -n 1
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
    trap '' HUP INT PIPE QUIT TERM
    made=$(mkdir -p "$directory" 2>&1 && mktemp -d "$directory/.estafette-install.XXXXXX" 2>&1) ||
        refuse "no directory could be made in $directory ($(what_was_said $? "$made")), so nothing was installed; mend that, or set ESTAFETTE_INSTALL_DIR to another directory, and run this again."
    scratch=$directory/.estafette-install.${made##*/.estafette-install.}
    trap 'exit 1' HUP INT PIPE QUIT TERM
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
    failure=$("$unpacked/estafette" --help 2>&1 >/dev/null) ||
        refuse "the downloaded estafette does not run in $directory ($(what_was_said $? "$failure")), so nothing was installed; where this directory lets no program run, set ESTAFETTE_INSTALL_DIR to one that does; otherwise use Linux with glibc 2.35 or newer, or $from_source."

    replaced=
    for program in estafette estafette-bridge-claude; do
        [ ! -e "$directory/$program" ] || replaced=yes
        failure=$(mv -f "$unpacked/$program" "$directory/$program" 2>&1) ||
            refuse "$program could not be put into $directory ($(what_was_said $? "$failure")), so this release is not installed whole; mend that and run this again."
    done

    printf 'Installed estafette %s: estafette and estafette-bridge-claude are in %s.\n' "$version" "$directory"
    # The files the user's shell finds by these names, where they are not the installed ones.
    others=
    for program in estafette estafette-bridge-claude; do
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
    [ -z "$replaced" ] || printf 'If you use the Claude Code plugin, update it too, or messages can be held unseen: claude plugin marketplace update estafette && claude plugin update estafette@estafette\n'
}

main
