# Members stay together while no host is up

What two members do when the network's hosts are down. It departs from D46 and 3.8 of `spec/blueprint.md`. A network with one host is what most people run, and on 2026-12-24 a restart of that host parted two members that reached each other directly, for as long as the host was away. The cause, shown from their traces (`docs/orchestration_log/recon/2026-12-24/reports/investigator-members-part-while-their-only-host-is-down.md`): with no host record to hear, every member's silence clock runs out in the same instant 15 seconds later; each closes its endpoint, direct links and all, and comes back on new random UDP ports; so the join each makes through the other goes to an address that no longer exists, again every 20 seconds. No byte between members changes, and a member of 0.1.0 works beside one with these changes. Every decision is the lead's; the owner asked for a relay that is cheap to run and restart, on 2026-12-24.

## A member keeps an endpoint that still serves

Unit `members-stay-together-while-no-host-answers`.

1. When a member's deaf timeout has run out, it probes the relays of its known hosts before it closes anything. When none answers and at least one other member is among its gossip neighbors, it keeps its endpoint and every connection on it.
2. It looks again every 5000 milliseconds while that lasts. As soon as a relay answers, or no other member is a neighbor any more, it rebinds as today, within the rebind interval of today.
3. Where a relay answers at the first look, everything is as today: a second live host, a dead host among live ones, and the relay block that D46 cures take the same path at the same moment, but for the time of the probe, which today runs after the close and now runs before it.
4. A rebind held back is one event in the member's trace, `transport.rebind_held`, written once when the holding begins, with the count of member neighbors. The rebind that ends it is the event of today.

Closest alternative: random waits that spread the rebinds, which would put off D46's cure for members that a dead relay blocks.

## A rebind keeps its ports

Unit `a-rebind-keeps-its-ports`, on the head of `a-member-binds-a-chosen-port-and-announces-addresses`.

5. A rebind binds the UDP ports the endpoint had, on IPv4 and on IPv6, so that an address another member holds stays true. A port that another process has taken meanwhile gives a random one, as today; a port chosen by `--udp-port` waits instead (decision 8 of `spec/member-wishes.md`).
6. The old endpoint lets its sockets go before the new one binds, whatever part of the process still held it.
