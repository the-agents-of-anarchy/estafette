# Release

How a version of estafette is cut, found, installed, and followed by the next. Every decision rests on the owner's word of 2026-12-24T21:19: "the first order of business is making this release discoverable as 0.1.0 then releasing new iterations properly.", and on the ruling of 2026-10-23T20:06: "public release is from day one, but we reserve the right to evolve rapidly and break anything we want before v1.0.0." Where a decision is the lead's, it says so and names its closest alternative.

## Decisions

1. **A release is one commit of `main`, tagged `v<version>`.** `<version>` is the one version of `[workspace.package]` in `Cargo.toml`, which every package shares (spec:351). A pushed tag never moves and is never reused; a fault in a release is answered by the next version. The lead's; closest alternative: tags on any branch.
2. **0.1.0 is the code in use since 2026-12-08, with two changes:** the raise of `serde_json` off its advisories (37206682) and decision 3. The lead's; closest alternative: the tag on the commit the installed binary was built from, whose audit fails and whose binary cannot tell its version.
3. **Each binary tells its version.** `estafette --version` prints `estafette <version>`, `estafette-bridge-claude --version` prints `estafette-bridge-claude <version>`, each one line on standard output, exit 0. Both read it from the package, never from a second place. The lead's.
4. **A pushed version tag builds and publishes the release, and nothing else does.** A GitHub Actions workflow, `.github/workflows/release.yml`, refuses a tag that differs from the workspace version, a tag whose commit is not on `main`, and a changelog with no section for the version. A run by hand builds and checks everything and publishes nothing. The lead's; closest alternative: binaries built on the owner's Mac and uploaded by hand.
5. **A release carries, for each target, one archive** `estafette-<version>-<target>.tar.gz` that holds `estafette`, `estafette-bridge-claude`, the README, the changelog, and the license files. The targets are `aarch64-apple-darwin`, `x86_64-unknown-linux-gnu`, and `aarch64-unknown-linux-gnu`. For the two Linux targets it carries a second archive, `estafette-infrastructure-<version>-<target>.tar.gz`, whose `estafette` is built with the feature `relay` (D47), for a machine that runs a relay and bootstrap host. One `SHA256SUMS` names every archive. The Linux binaries are built on Ubuntu 22.04, so they need glibc 2.35 or newer. The lead's; closest alternative: static musl binaries, which run anywhere and whose build is unproven here.
6. **Every built binary runs before it ships.** On its own target the workflow runs `--version` of each binary, compares it with the tag, and runs `estafette --help`.
7. **`CHANGELOG.md` holds one section per version, newest first,** written for a person who runs estafette: what is new, what breaks, and whether a member of this version still talks with a member of the one before. The section is the text of the GitHub release. A change a user can notice enters the section `Unreleased` in the commit that makes it.
8. **Before 1.0.0 a break raises the middle number, and anything else the last.** A break is a change after which an older member, configuration, card, trace reader, or command line stops working. The lead's; closest alternative: the middle number for every release.
9. **Not published to crates.io.** The build replaces `iroh-gossip` through `[patch.crates-io]` (D49), and Cargo drops such a patch from a published package, so a published estafette would lack the join fix. From source it installs by `cargo install --locked --git https://github.com/the-agents-of-anarchy/estafette --tag v<version> estafette`. The lead's.
10. **The repository tells a stranger what estafette is.** `README.md` at the root says what it does, how to install a release, how to start a network of two machines, how to connect Claude Code, what it does not do, and where the specification stands. The repository's description and topics on GitHub say the same in one line.

## The next iterations

One commit raises the version and turns `Unreleased` into the version's section; CI passes the whole gate on that commit; `main` reaches it on the owner's word; the tag is pushed; the workflow publishes; the binaries on the owner's Mac and on society-host are replaced from the release's archives, never from a local build.

## Waits on the owner

- The license. The public repository has none, so nobody but the owner may use, copy, or change the code. A license once given for a version cannot be taken back from it.
- `main`. It stands at 19a8be81, and a release needs it to reach the release commit.
