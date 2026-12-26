# A host from one pasted line

How the owner of a network puts a relay and bootstrap host on any machine or container platform in two steps. It rests on the owner's word of 2026-12-24 on the relay: "i would like to be able to launch it very easily and cheaply. this means shedding the crust of things we unintentionally coupled." It stands on `spec/host-behind-a-proxy.md`, whose decisions hold here. The six steps of `spec/blueprint.md` 3.13 stay for whoever wants them, and no byte between members changes. Every decision is the lead's within that word.

## One line makes the host

Unit `a-host-starts-from-one-line`.

1. `estafette network prepare-host <network> <domain>`, on the machine that holds the network's owner key, makes a new host key, signs its node id with the owner key, adds the host with the relay `https://<domain>/` to the network's file, and prints one line on standard output, the setup line. The host key is written nowhere on that machine. From then on `show-invitation` names the host.
2. The setup line is `estafette-host-setup-1:` followed by the lowercase hexadecimal of the postcard encoding of:

   ```
   HostSetup {
     v: 1
     network: String            network name
     secret: [u8; 32]           network secret
     owner: [u8; 32]            owner public key
     hosts: Vec<HostAddr>       the other hosts of the network's file, none for a first host
     domain: String             domain name of this host
     key: [u8; 32]              secret half of this host's key
     certificate: [u8; 64]      host certificate (3.4)
   }
   ```

3. Standard error and the help say that whoever reads the line is the host and holds the network's secret, that it is shown once, and where it goes. The line stands in no trace, no error, and no other output of any command, and no debug text of a type prints its secret parts.
4. A domain whose relay the network's file already names is refused, with nothing written: a second key for one domain would leave two hosts that take each other's members.
5. `estafette run-prepared-host <bind IP>`, with `--behind-proxy <port>` as `run-infrastructure` has it, takes the setup line from the environment variable `ESTAFETTE_HOST_SETUP`, writes the network's file, the host's key and its certificate at the places of 3.3 where none stand, and then does what `run-infrastructure` does for that network and domain. The network's file names this host itself beside the others, as the file of a member does that joined, so that an agent on the host's own machine goes through the host and `estafette doctor` there judges its relay.
6. A start that finds the same secret, owner, key and certificate already there serves, and keeps the hosts the file has learned: a container starts again with the same variable each time. A start that finds others is refused, names the file that differs and never its content, and writes nothing. A file that stands and does not name this host, as the ones written before this rule, is brought to name it at that start and loses none of its hosts; one that names it is left as it is written. Of two first starts at once on one empty volume, each judges what the other has put there by these same rules: from one setup line both serve, from two one is refused, and neither ends because a file is in its way.
7. Without the variable, or with a line that does not decode, is of another version, or holds a certificate that does not verify, the command ends with a usage error that says how to make one.
8. Making the key, certifying it and adding the host to the network's file is one function apart from the printing, which another command can call.
9. A host process ends with status 0 within 10 seconds of a SIGTERM, as a container platform sends one, in this form and in that of `run-infrastructure`.

## An image that runs it

Unit `a-container-image-of-a-host`.

10. The release publishes `ghcr.io/the-agents-of-anarchy/estafette-host:<version>` and `:latest`, for `linux/amd64` and `linux/arm64`, holding the very `estafette` of that release's archives that can serve a relay. It publishes them after the archives, by the same workflow, with the repository's own token.
11. The image runs `estafette run-prepared-host 0.0.0.0 --behind-proxy 8080` as a user without privileges. It needs `ESTAFETTE_HOST_SETUP`, one volume at `/data`, and TCP 8080 behind a proxy that holds the domain's certificate. Its health check asks the relay's `/healthz` from inside, so it carries a program that can.
12. It is proved in three steps, each before the next: a run on one machine that serves two members, a run on mothership at `estafette-lab.airwiggler.com` behind its Caddy with a throwaway network, and an hour of silence there on one member's connection.

## The owner key is handed too

Unit `the-owner-key-is-handed-like-the-invitation`, on the head of `a-host-starts-from-one-line`. It rests on the owner's words of 2026-12-25: "the network should not be tied up into machine-dependency at all." Today a relay can be added only where the network was created, since the owner key lies in a file there; whoever loses that disk can add none.

13. `estafette network show-owner-key <network>` prints the owner key as one line, `estafette-owner-1:` and 64 lowercase hexadecimal characters, where its file stands. Standard error says that whoever reads it can add a relay to the network, and that it belongs where passwords are kept.
14. `estafette network prepare-host` takes the owner key from the environment variable `ESTAFETTE_OWNER_KEY` where no file of it stands, and the network from `ESTAFETTE_INVITATION` where the network's file is missing. A key whose public half is not the network's owner is refused. It is written to no disk, and stands in no trace, error or debug text.
15. Members that are already in learn a new relay from the network itself, as today; `prepare-host` prints the new invitation's command, for those who come later. Closest alternative to this unit: a line in the guide that the file may be copied by hand.
