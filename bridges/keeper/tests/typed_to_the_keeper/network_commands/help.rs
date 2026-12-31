//! The help of each command after `network`, as a person reads it.

/// The words that ask for a help, and all of it.
pub const OF_EACH_COMMAND: [(&[&str], &str); 10] = [
    (&["create", "--help"], CREATE),
    (&["join", "--help"], JOIN),
    (&["add-host", "--help"], ADD_HOST),
    (&["remove-host", "--help"], REMOVE_HOST),
    (&["show-invitation", "--help"], SHOW_INVITATION),
    (&["show-owner-key", "--help"], SHOW_OWNER_KEY),
    (&["prepare-host", "--help"], PREPARE_HOST),
    (&["certify", "--help"], CERTIFY),
    (&["prepare-host", "-h"], PREPARE_HOST_IN_SHORT),
    (&["help", "join"], JOIN),
];

const CREATE: &str = r"Create a network on this machine.

Reads: whether a configuration file of that name exists.
Produces: the network configuration file and the owner key file, both readable by you alone; on stderr what a session for which nobody names a network does from then on, and, where that passes by the new network or the one it served until then, the setting that names such a network. The configuration names no host yet, so there is no invitation until it has a host.
Refuses: a network name that breaks this rule: a name starts with a lowercase letter and holds only lowercase letters, digits and hyphens, at most 32 characters; a network that already has a configuration file or an owner key file here.

Usage: estafette-keeper network create <NETWORK>

Arguments:
  <NETWORK>
          The name of the network to make, such as `local`

Options:
  -h, --help
          Print help (see a summary with '-h')
";

const JOIN: &str = r"Join a network from an invitation string.

Reads: the invitation argument.
Produces: the network configuration file, readable by you alone, with the hosts the invitation names but for those taken out of that network here; on stderr, where another network is here already and ESTAFETTE_INVITATION is not set, what a session for which nobody names a network does from then on, and, where that passes by the new network or the one it served until then, the setting that names such a network.
Refuses: text that does not start with `estafette-invite-1:` followed by lowercase hexadecimal; an invitation naming no host, or none but those taken out here; an invitation whose owner or a host node id is not an Ed25519 public key; a network that already has a configuration file here.

Usage: estafette-keeper network join <INVITATION>

Arguments:
  <INVITATION>
          The line that `estafette-keeper network show-invitation <network>` prints

Options:
  -h, --help
          Print help (see a summary with '-h')
";

const ADD_HOST: &str = r"Add a host to the hosts of a network already configured here.

Reads: the network configuration file and the host address line argument.
Produces: the configuration file rewritten with the host added as configured by you; a host the file already names takes the relay of the line; on stderr, for such a host and for the network's first, what the running sessions of the network need; one that `estafette-keeper network remove-host <network> '<domain>'` took out at that domain is taken off the list of those, and nothing is said of it.
Refuses: a line that does not start with `estafette-host-1:` followed by lowercase hexadecimal; a node id that is not an Ed25519 public key; a network with no configuration file here; a relay that is not an https URL of at most 128 bytes.

Usage: estafette-keeper network add-host <NETWORK> <HOST_LINE>

Arguments:
  <NETWORK>
          The network's name, `local` unless you made or joined another

  <HOST_LINE>
          The line starting with `estafette-host-1:` that the host prints

Options:
  -h, --help
          Print help (see a summary with '-h')
";

const REMOVE_HOST: &str = r"Take a host that is gone for good out of a network configured here.

Reads: the network configuration file and the list of the hosts taken out; where several hosts stand at the domain, it asks each whether it answers now.
Produces: the list `<network>.removed-hosts` beside the configuration file, readable by you alone, with the host's id and domain, and the configuration file rewritten without the host. The host stays out at that domain, whatever a session or an invitation says of it, until `network add-host` adds it again; at another domain it comes back by its own word. On stderr stands what the command does not reach: the sessions and the hosts of this network that run now, the hosts whose setup line names the one taken out, and the invitations printed before.
Refuses: a network with no configuration file here; a domain that no host of the network has; a domain that several hosts have, naming the id of each; the only host of a network; a list of the hosts taken out that cannot be read.

Usage: estafette-keeper network remove-host <NETWORK> <DOMAIN>

Arguments:
  <NETWORK>
          The network's name, `local` unless you made or joined another

  <DOMAIN>
          The domain of the host, such as `relay.example.com`; where several hosts stand there, the id of the one that is gone, as the refusal of the domain names it

Options:
  -h, --help
          Print help (see a summary with '-h')
";

const SHOW_INVITATION: &str = r"Print the invitation string of a network configured here.

Reads: the network configuration file and the list of the hosts taken out.
Produces: one invitation string on stdout, which names none of those.
Refuses: a network with no configuration file here; a network whose configuration names no host, or none but those taken out.

Usage: estafette-keeper network show-invitation <NETWORK>

Arguments:
  <NETWORK>
          The network's name, `local` unless you made or joined another

Options:
  -h, --help
          Print help (see a summary with '-h')
";

const SHOW_OWNER_KEY: &str = r"Print the owner key of a network as one line.

Reads: the owner key file of the network, and its configuration file where one stands.
Produces: one line on stdout, `estafette-owner-1:` and 64 lowercase hexadecimal characters; on stderr what it is.
Whoever reads the line can add a relay to the network, so it belongs where passwords are kept. `network prepare-host` takes it from ESTAFETTE_OWNER_KEY where no owner key file stands.
Refuses: a network with no owner key file here; an owner key that is not the network's.

Usage: estafette-keeper network show-owner-key <NETWORK>

Arguments:
  <NETWORK>
          The network's name, `local` unless you made or joined another

Options:
  -h, --help
          Print help (see a summary with '-h')
";

const PREPARE_HOST: &str = r"Make a new host and add it to a network.

Reads: the network configuration file and the owner key file, and where one is missing the variable that stands for it: ESTAFETTE_INVITATION holds the invitation and ESTAFETTE_OWNER_KEY the line `network show-owner-key` prints. A file that stands wins. The line names no host that `estafette-keeper network remove-host <network> '<domain>'` took out here.
Produces: the configuration file, where one stands, rewritten with the host, whose relay is https://<domain>/, and one line on stdout, the setup line; the run record on stderr. When the line cannot be written, the host is taken out of the file again. The host's key is written nowhere on this machine.
Whoever reads the line is the host and holds the network's secret. It is shown once. Put it in ESTAFETTE_HOST_SETUP where the host is to start, as https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#set-up-a-host shows, and keep a copy where you keep passwords. Once the host has run, it also starts from its own files. Those are its key and its certificate, so where the network has no file there, first join it with `estafette-keeper network join '<invitation>'`. Where the network's file names the host, a lost line cannot be made again, and without those files the host needs another domain; where prepare-host ran without that file, the same command prints another line, and a second line for one domain makes a second host that takes the first one's members.
Refuses: a network with neither a configuration file here nor an invitation; a network with neither an owner key file here nor an owner key line; a variable that cannot be read or differs from its file; an owner key that is not the network's; a domain whose relay the network's file already names; a domain that ends in a dot. A domain must be a lowercase host name with no port or path, each label of at most 63 characters, whose relay URL https://<domain>/ is at most 128 bytes.

Usage: estafette-keeper network prepare-host <NETWORK> <DOMAIN>

Arguments:
  <NETWORK>
          The network's name, `local` unless you made or joined another

  <DOMAIN>
          The domain name members will reach the new host at, such as `relay.example.com`

Options:
  -h, --help
          Print help (see a summary with '-h')
";

const CERTIFY: &str = r"Sign a host's node id with the owner key of a network.

Reads: the owner key file of the network, its configuration file where one stands, and the host address line argument.
Produces: the host certificate, 128 lowercase hexadecimal characters, on stdout.
Refuses: a network with no owner key file on this machine; an owner key that is not the network's; a line that does not start with `estafette-host-1:` followed by lowercase hexadecimal; a node id that is not an Ed25519 public key.

Usage: estafette-keeper network certify <NETWORK> <HOST_LINE>

Arguments:
  <NETWORK>
          The network's name, `local` unless you made or joined another

  <HOST_LINE>
          The line starting with `estafette-host-1:` that the host prints

Options:
  -h, --help
          Print help (see a summary with '-h')
";

const PREPARE_HOST_IN_SHORT: &str = r"Make a new host and print the line it starts from

Usage: estafette-keeper network prepare-host <NETWORK> <DOMAIN>

Arguments:
  <NETWORK>  The network's name, `local` unless you made or joined another
  <DOMAIN>   The domain name members will reach the new host at, such as `relay.example.com`

Options:
  -h, --help  Print help (see more with '--help')
";
