#!/bin/sh

main() {
    set -eu
    installer=$(dirname "$0")/install.sh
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

    [ "$failures" -eq 0 ] || exit 1
    printf 'install.sh names the file for the PATH line, and Claude Code or pi in its last line\n'
}

uname_of() {
    write_program "$scratch/$1/uname"
    printf 'case $1 in -s) echo %s ;; -m) echo %s ;; esac\n' "$1" "$2" >>"$scratch/$1/uname"
    printf '%s\n' "$scratch/$1"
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

expect() {
    expected=$1
    shift
    printed=$(env -i HOME="$home" ESTAFETTE_RELEASES_URL="file://$releases" "$@" sh "$installer" 2>&1) || true
    printf '%s\n' "$printed" | grep -qxF -e "$expected" && return
    failures=$((failures + 1))
    printf 'expected: %s\nprinted:\n%s\n\n' "$expected" "$printed" >&2
}

main
