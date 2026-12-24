# A host behind a reverse proxy, and host commands that name the fix

What a host gains and what its commands say, from wish 3 of the wishlist of 2026-12-09 and from the owner's first setup of 2026-12-08. It rests on the owner's word of 2026-12-24 on wish 3: "i need it. right now i pay money for a dedicated small server that uses laughable amount of resources (bravo!). i would like to be able to launch it very easily and cheaply. this means shedding the crust of things we unintentionally coupled. this would be the first one." Every decision below is the lead's within that word. No byte between members changes, and no field of the network's file: a member of 0.1.0 uses such a host as any other.

It departs from D51 and 3.14 of `spec/blueprint.md`, which have every relay serve HTTPS itself. A member still reaches the relay by HTTPS under the host's domain name; the certificate is held by the proxy. The relay sees encrypted traffic alone, as before, and so does the proxy.

## The host serves plain HTTP behind a proxy

Unit `host-serves-plain-http-behind-a-proxy`.

1. `estafette run-infrastructure <network> <bind IP> <domain>` takes `--behind-proxy <port>`. With it the relay serves plain HTTP on TCP `<bind IP>:<port>`, and the process listens on no other TCP port. Port 0 is a usage error, since nobody could tell the proxy where to go. An unspecified bind address, such as `0.0.0.0` in a container, is taken.
2. In that form the host orders no certificate, creates no directory `<data>/infra/<network>.certs/`, and serves no QUIC address discovery, so UDP 7842 stays free. Discovery needs a certificate of its own; what its absence costs two members behind NATs is measured in the lab before a release carries this option. Closest alternative: a second option that hands it the proxy's certificate.
3. The host announces `https://<domain>/` as today, and its host address line is the same with and without the option. A host that moves behind a proxy under its old domain keeps its key, its certificate and its members.
4. A port that cannot be bound ends the command with status 1 and a message that names the address, the port and the cause.
5. The host's own endpoint reaches its relay by the announced URL, through the proxy, like any member. A proxy that does not answer yet, or stops for a while, never ends the host.
6. Without the option nothing changes: not the ports, not the output, not the files.
7. The help of `run-infrastructure` says what the option does and what the proxy must do: hold the certificate of the domain, pass every path at the root of that domain, and pass WebSocket upgrades. A path below the root cannot work, since iroh always connects to `/relay`.

The proxy sees the address of each member, as the relay does today; the relay behind it sees the proxy's. Nothing in the relay reads a forwarded address, and members authenticate by key.

## Host commands name the fault and its fix

Unit `host-commands-name-the-fault-and-its-fix`.

8. `estafette network add-host` with the address line of a host that the network's file already names replaces that host's relay by the line's, whatever the file holds of when the host was last heard. Today the old relay stays and the command says nothing, so a host that changed its domain strands its members. When the relay did change, the command says so on standard error, and says that every running session of the network must end first, since one can write the old relay back. Standard output stays empty.
9. The check `relays` of `estafette doctor` passes a host only when its relay answers over HTTPS with a certificate valid for its name. Its reason, when it fails, tells apart a port that does not answer, a certificate that is not valid for the name, a server that refuses the TLS handshake, as one does that holds no certificate for the name, and an answer that is no relay's. Today an open TCP port is enough, so a host with a wrong certificate passes. The time allowed for the check stays. No package joins `Cargo.lock` for it.
10. A message that tells its reader to certify a host names the command as it is typed: `estafette network certify <network> '<host address line>'`. Where the program knows the network's name and the line, as a host does that refuses to start, the command stands with both filled in, ready to paste on the machine that made the network.
11. The check `relays` fails when the network's file names no host, and its reason names the command that adds one: `estafette network add-host <network> '<host address line>'`. Today it passes with `relays answering: 0`, and a person who skipped that step on 2026-12-24 was told nothing true by any command.

A member's own probe of a relay after silence tests the port alone too. It stays: it runs in the path of a rebind, and a change there needs a measurement of its own.
