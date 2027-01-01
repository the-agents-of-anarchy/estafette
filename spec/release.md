# Release

How a version of estafette is cut, found, installed, and followed by the next. The project is public from its first day, may change anything before v1.0.0, and each version is to be found and followed by the next in the same way. A decision names its closest alternative.

## Decisions

1. **A release is one commit of `main`, tagged `v<version>`.** `<version>` is the one version of `[workspace.package]` in `Cargo.toml`, which every package shares (spec:351). A pushed tag never moves and is never reused; a fault in a release is answered by the next version. Closest alternative: tags on any branch.
2. **0.1.0 is the code in use since 2026-12-08, with two changes:** the raise of `serde_json` off its advisories (e7c6d068) and decision 3. Closest alternative: the tag on the commit the installed binary was built from, whose audit fails and whose binary cannot tell its version.
3. **Each binary tells its version.** `estafette --version` prints `estafette <version>`, `estafette-bridge-claude --version` prints `estafette-bridge-claude <version>`, each one line on standard output, exit 0. Both read it from the package, never from a second place.
4. **A pushed version tag builds and publishes the release, and nothing else does.** A GitHub Actions workflow, `.github/workflows/release.yml`, refuses a tag that differs from the workspace version, a tag whose commit is not on `main`, and a changelog with no section for the version. A run by hand builds and checks everything and publishes nothing. Closest alternative: binaries built on one Mac and uploaded by hand.
5. **A release carries, for each target, one archive** `estafette-<version>-<target>.tar.gz` that holds `estafette`, `estafette-bridge-claude`, the README, the guide under `guide/`, the changelog, and the license files. The targets are `aarch64-apple-darwin`, `x86_64-unknown-linux-gnu`, and `aarch64-unknown-linux-gnu`. For the two Linux targets it carries a second archive, `estafette-infrastructure-<version>-<target>.tar.gz`, whose `estafette` is built with the feature `relay` (D47), for a machine that runs a relay and bootstrap host. One `SHA256SUMS` names every archive. The Linux binaries are built on Ubuntu 22.04, so they need glibc 2.35 or newer. Closest alternative: static musl binaries, which run anywhere and whose build is unproven here.
6. **Every built binary runs before it ships.** On its own target the workflow runs `--version` of each binary, compares it with the tag, and runs `estafette --help`.
7. **`CHANGELOG.md` holds one section per version, newest first,** written for a person who runs estafette: what is new, what breaks, and whether a member of this version still talks with a member of the one before. The section is the text of the GitHub release. A change a user can notice enters the section `Unreleased` in the commit that makes it.
8. **Before 1.0.0 a break raises the middle number, and anything else the last.** A break is a change after which an older member, configuration, card, trace reader, or command line stops working. Closest alternative: the middle number for every release.
9. **Not published to crates.io.** The build replaces `iroh-gossip` through `[patch.crates-io]` (D49), and Cargo drops such a patch from a published package, so a published estafette would lack the join fix. From source it installs by `cargo install --locked --git https://github.com/the-agents-of-anarchy/estafette --tag v<version> estafette`.
10. **The repository tells a stranger what estafette is.** `README.md` at the root says what it does, how to install a release, how to start a network of two machines, how to connect Claude Code, what it does not do, and where the specification stands. The repository's description and topics on GitHub say the same in one line.

11. **One line installs the newest release.** `curl -fsSL https://raw.githubusercontent.com/the-agents-of-anarchy/estafette/main/install.sh | sh` finds the system and the processor, takes that target's archive and `SHA256SUMS` from the newest release, refuses an archive whose sum differs, and puts both binaries into `~/.local/bin`, or into the directory `ESTAFETTE_INSTALL_DIR` names. It asks nothing, needs no root, changes no shell file, says in plain words where it put the binaries, what to add to `PATH` when that directory is not on it, and what to do next. A run over an older version replaces it. `ESTAFETTE_VERSION=<version>` takes that release instead. On a system without an archive it changes nothing and names the way from source. One link, sent to a friend, is to be enough to start. Closest alternative: a Homebrew tap, which serves the Mac first and needs a second repository.

## The next iterations

One commit raises the version and turns `Unreleased` into the version's section; GitHub's runs pass the whole gate on that commit, on Linux and on macOS; `main` reaches it by a fast-forward; the entries of decision 12 follow; the tag is pushed; the workflow publishes; the binaries in use are replaced from the release's archives, never from a local build.

12. No version is tagged with a departure from the blueprint untraced. Once its commit is on `main`, each departure the version brings gets its entry in `docs/architecture_log.md`: what the blueprint fixed, what holds instead, and why. The entries go to `main` as a commit of records alone, and the tag stands on that commit, so that the released source carries its own log. The product has moved beyond its blueprint, and all of that is traced. Closest alternative: entries after the tag, as for 0.1.0.

## License and main

- The license is MIT, in the file `LICENSE` at the root, in the name of Arthur Ryzhak.
- `main` moves by fast-forward to the commit of each version shipped.
