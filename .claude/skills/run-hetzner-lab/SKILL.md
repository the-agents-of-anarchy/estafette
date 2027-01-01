---
name: run-hetzner-lab
description: >
  Run the Hetzner Cloud lab for estafette from creation to deletion: two servers per run, host A and host B, brought up proven whole and torn down when the run ends, each resource under its own deadline and an hourly backstop check. Use it for the multi-machine acceptance tests (spec 3.15 tests 3, 15, 22 to 28).
  "create a lab server", "hetzner", "hcloud", "a second machine", "a remote machine for the test", "extend the deadline", "tear down the lab", "delete the server", "lab backstop", or any request to create, check, extend, or delete a Hetzner Cloud resource.
---

<guard-the-tokens>
Work through the `hcloud` command under its context `estafette-lab`, the named credential set whose token lives in `~/.config/hcloud/cli.toml`; never read that file.

Keep every token out of the conversation and out of every commit, the Hetzner token and a Claude Code token alike; never print one.

Move a token between machines as a file with permissions 0600 over SSH; never move one another way.
</guard-the-tokens>

<use-the-lab-responsibly>
Keep no idle server standby. A lab server exists only while a run is using it; an idle server costs money.

Create the server for one run, a test batch or an acceptance re-run; never create one to have it ready for a later run.

Tear the server down with the recipes below as soon as that run's last command exits, and confirm with `just remote::list`; never hold a server for a later run, and never leave one up while gating, reviewing, or writing a report.

Recreate the server when the next run needs it; never keep it up to save the setup time.

List before creating: run `just remote::list`, which shows every server, primary IP, firewall, and SSH key in the project; never create a resource that a listed one can serve.

Reuse applies only to a server that is up for a run still in progress, and never to a second run; never create a server beyond the run's host A and host B while they run.

Put the deadline label on every resource at creation; never leave a resource unlabeled.

Never leave a server running unattended: before ending a turn that leaves one, set the wake that ends its use by the `check-back` skill, and let the wake tear the server down when the run is over; never rely on the deadline or the backstop to end a server's use.
</use-the-lab-responsibly>

<keep-the-backstop-running>
Count as a lab resource every server, primary IP address, firewall, and SSH key in the Hetzner project; never leave one uncounted.

The backstop job is the launchd job, on the Mac of whoever runs the lab, that checks every lab resource each hour and deletes those past the deadline their `expires` label names. It must be installed once on that Mac; this skill does not install it on its own. Confirm before each creation that it is loaded with `just remote::backstop-status` (that is `launchctl list | grep com.estafette.lab-backstop`, which prints one line when loaded and nothing otherwise); never create a lab resource while it is absent, and ask whoever runs the lab to install it when it is.

Install note, run once by whoever runs the lab or on their word, from this skill's directory:

```
mkdir -p ~/.local/share/estafette ~/.local/state/estafette ~/Library/LaunchAgents
cp lab-backstop.py ~/.local/share/estafette/lab-backstop.py
sed "s|__HOME__|$HOME|g" com.estafette.lab-backstop.plist > ~/Library/LaunchAgents/com.estafette.lab-backstop.plist
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/com.estafette.lab-backstop.plist
launchctl list | grep com.estafette.lab-backstop
```

Never run the backstop from this skill's directory; copy `lab-backstop.py` into `~/.local/share/estafette/` again whenever this skill's copy changes, and never let the two differ.

Read the backstop's log at `~/.local/state/estafette/backstop.log`, one line per lab resource and one summary line per run, which names the context `estafette-lab` and counts the resources seen, deleted, kept, and left alone and is written even when the project is empty; before creating a lab resource, read a summary line from the last hour that names that context; never take the backstop as working without it.

Remove it on the word of whoever runs the lab with `launchctl bootout gui/$(id -u)/com.estafette.lab-backstop` and the deletion of its plist; never remove it while a lab resource exists.
</keep-the-backstop-running>

<create-on-a-go>
Create a lab resource on the go of whoever runs the lab; never create one on inference.

Choose a server type and location from the live API, where `env -u HCLOUD_TOKEN hcloud --context estafette-lab server-type describe <type> -o json` lists each location with `available`; never choose from Hetzner's web pages.

Use the type, location, and image approved for this server (default cpx22, nbg1, ubuntu-24.04, as `just/remote.just` creates them; when the API shows that type unavailable in every location, the cheapest available type with at least 4 GB of memory, named in the report with the API listing that justified it); never substitute another.
</create-on-a-go>

<give-each-lab-resource-its-deadline>
Set each lab resource's deadline 24 hours after its creation as the last resort that deletes a resource the run's own teardown missed; never treat it as the end of a server's use, and never create a resource without a deadline.

Set the deadline at creation with `--label owner=estafette --label expires=<unix seconds>`, where `date -v+24H +%s` prints the unix seconds 24 hours ahead; never let a lab resource run unlabeled.

Label a lab resource whose creation took no labels at once with `python3 -I lab-backstop.py label <kind> <id>`, kind being `server`, `primary-ip`, `firewall`, or `ssh-key`; never defer its label.

Know that the backstop keeps an expired server while its type is not available in its location, since a server of that type could not be bought again, and that `just remote::down` deletes it all the same, since no server stands idle; never count on the backstop to end such a server.
</give-each-lab-resource-its-deadline>

<create-the-server-from-this-skills-setup>
Upload the SSH key when `env -u HCLOUD_TOKEN hcloud --context estafette-lab ssh-key list` lacks `estafette-lab`, with `env -u HCLOUD_TOKEN hcloud --context estafette-lab ssh-key create --name estafette-lab --public-key-from-file ~/.ssh/estafette_lab.pub` and its deadline labels; never upload another key. The key pair `~/.ssh/estafette_lab` must exist; when it does not, ask whoever runs the lab and never generate one unasked.

Create the firewall from this skill's `firewall-rules.json` with `env -u HCLOUD_TOKEN hcloud --context estafette-lab firewall create --name <name> --rules-file firewall-rules.json` and its deadline labels; never open more than its three rules, inbound TCP 22 and 443 and all UDP; the relay answers its ACME challenge on 443, so port 80 stays closed.

Write the server's setup file with `python3 -I fill-setup.py <output path>`, which fills the public half of `~/.ssh/estafette_lab` and the channel of the repository's `rust-toolchain.toml` into this skill's `cloud-init.template.yaml`; never edit the template for one server.

Keep in the template, for every server, the user `lab` without sudo, root by key only, mosh for a terminal, uv and just in `/usr/local/bin`, and for `lab` the Rust toolchain the repository pins, with the default profile plus `rust-src` and `rust-analyzer`, cargo-binstall, Claude Code, and the working directory `/home/lab/work` holding a git repository; never drop one of them.

Create the server with `env -u HCLOUD_TOKEN hcloud --context estafette-lab server create --name <name> --type <type> --image <image> --location <location> --ssh-key estafette-lab --firewall <firewall> --user-data-from-file <setup file> --label owner=estafette --label expires=<unix seconds>`; never create it without the setup file.

Label the server's two primary IP addresses at once, finding them with `env -u HCLOUD_TOKEN hcloud --context estafette-lab primary-ip list`; never leave them unlabeled.
</create-the-server-from-this-skills-setup>

<bound-each-waiting-step>
Set a one-shot wake by the `check-back` skill at the latest moment each waiting step should end, the setup's run, an install, or a login; never leave a waiting step unbounded.

Reach the server with `just remote::ssh` (root) or `just remote::ssh lab <command>`, or `just remote::mosh` for a terminal, all of which read the address from the live API; never log in with a password.

Take the setup as finished when `cloud-init status --long` reads `done` with no errors and `/var/lib/lab-setup-done` exists; never take it as finished from the server's running state.

Check the tools after the setup with `uv --version` and `just --version`, and as `lab` with `rustc --version` (it must equal the channel in `rust-toolchain.toml`), `cargo clippy --version`, `rust-analyzer --version`, `cargo binstall -V`, and `claude --version`; never report a tool installed without its printed version.

Take a new server at a reused address as a new host: run `just remote::forget-host` first.
</bound-each-waiting-step>

<bring-the-lab-up-proven-whole>
Bring the lab up with `just remote::lab-up`, the `LAB_HOST_A_*` and `LAB_HOST_B_*` location and type variables exported; never start host B's host by hand, and never run a test on a lab whose bring-up exited non-zero.

Know what the bring-up proves before it exits 0: host A up by `host-up`; host B's server built by `server-up`; host A's relay completes a TLS handshake from the Mac by its name, with a chain the Mac's trust store verifies for that name, before host B's host starts, so B never starts before its peer serves; host B's relay does the same; then `just remote::both-hosts-serve` passes. When that proof fails, the bring-up restarts host B's host once and runs the proof again; a second failure exits non-zero.

Prove the lab whole with `just remote::both-hosts-serve` before every batch of tests and after every test that kills and restores a host: it checks both relays by name and then that each host's running process stands joined, its events file holding `gossip.topic_joined` and at least one `gossip.neighbor_up` (at bring-up no member exists, so a host's only possible neighbor is the other host); it changes nothing on any server, restarts nothing, names hosts by letter alone, prints no address and no name holding one, and exits 0 or non-zero, so its output goes into a report as printed; never run a batch on a lab it has not just proven.

Read a relay's run-out, which waits up to `relay_certificate_wait_seconds` of `just/remote.just`: `host <letter>: relay did not answer TLS by name within <n> s; last handshake: <curl's error line, the name and any address replaced>`, then from the server `unit estafette-host is <state>`, `TCP 443 listens` or `does not listen`, `relay certificate cache files: <count>`, and one `cache file <name> modified <time> UTC` line per file, never their contents. An error line ending `alert access denied` means the relay holds no certificate; a `cached_account_*` file with no `cached_cert_*` file means an order was sent and refused or failed, a rate limit among the causes; neither file means no order was sent; TCP 443 not listening means the relay never started; a unit not active means the host process is gone.

Read a join's run-out, which waits up to `host_join_wait_seconds` of `just/remote.just`: `host <letter> did not stand joined within <n> s: gossip.topic_joined lines <a>, gossip.neighbor_up lines <b>, events lines <c>`; a 0 names the missing line. `host <letter>: no events file is held open by a running host process` means the host unit is not running.

Know the form of a relay's name: `s<the server's numeric id at Hetzner>.<its IPv4 address, dots as hyphens>.sslip.io`, derived by the private recipe `relay-name` alone, which every start, restart, restore and record of a host goes through; sslip.io resolves the name to the address it embeds. Hetzner hands addresses out again and Let's Encrypt allows five certificates for one exact name in seven days, and a name built from the address alone was ordered seven times in four days by the servers that held one address, then got no certificate; the id is never repeated by a later server, so no earlier server ordered for the name, and a server keeps its name through every restart, so the certificate its cache holds serves the restart. Never derive a relay name anywhere else.
</bring-the-lab-up-proven-whole>

<extend-a-deadline-while-work-runs>
Extend a deadline on the word of whoever runs the lab, or while lab work on that lab resource is running, with `python3 -I lab-backstop.py extend <kind> <id> <hours>`; never extend one for an idle lab resource.
</extend-a-deadline-while-work-runs>

<tear-down-in-order>
Make the run's last commands the fetch of what it left on each server and somebody still needs, since `down` deletes the disk: a member's traces, under `/tmp/estafette-lab/data/members/<card>/estafette/traces/`, with `just remote::trace-files-on-server <card> <directory>`; its run record, `/home/lab/<card>.err`, with `just remote::run-record-on-server <card>` into a file, and its answer to `join`, `/home/lab/<card>.out`, over `just remote::ssh`; the host's traces, under `/root/estafette-lab/data/estafette/traces/`, and its run record, `journalctl -u estafette-host`, over `just remote::ssh`; each for host A and, with `LAB_SERVER=estafette-lab-2`, for host B; never run `down` while a server alone holds one of them.

Start the teardown the moment the run's last command exits, with `just remote::down`: it deletes every resource labelled `owner=estafette`, whatever its deadline and whatever types are on sale, server first, then primary IP address, firewall, and SSH key, prints `just remote::list`, and exits non-zero naming on standard error each resource still standing, with the command that deletes it, and each kind it could not list; never take a non-zero exit as a teardown, never delete a firewall a server still holds, and never postpone the teardown to a later turn.

Confirm a teardown with `just remote::list`; never report a lab resource deleted without a list that lacks it.
</tear-down-in-order>
