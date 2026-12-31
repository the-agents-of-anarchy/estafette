//! The commands after `network`, point 8 of spec/the-program-keeps-no-identity-file.md: what each says, how it ends and what it leaves in the files, written down as a person reads them.

mod handed_by_variables;
mod help;
mod taking_a_host_out;

use std::io;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use iroh::SecretKey;

use super::*;
use crate::home::{DIRECTORIES_THAT_EVERY_PROGRAM_SHARES, directories_of_both_programs};
use crate::runtime_directory::runtime_directory_beneath;
use crate::words::{
    INVITATION_FROM_A_FILE, PASSED_BY_FOR_LOCAL, moving_a_network_away, no_local_among,
};

/// How a command after `network` ends that is refused.
const NOT_DONE: i32 = 1;
/// What the domain of the prepared host is reached at.
const RELAY_OF_THE_DOMAIN: &str = "https://relay.example.com/";
/// The bytes of no public key.
const NO_PUBLIC_KEY: [u8; KEY_LEN] = {
    let mut bytes = [0; KEY_LEN];
    bytes[0] = 2;
    bytes
};
/// The first byte of an invitation, of the address of a host and of a setup line, which tells their version.
const THIS_VERSION: u8 = 1;
/// The mode of a directory that its owner alone enters and nobody writes in.
const CLOSED_TO_EVERY_WRITER: u32 = 0o500;
/// The mode of a directory that everybody enters and its owner alone writes in.
const OPEN_TO_EVERY_VISITOR: u32 = 0o755;
const SETUP_LINE_PREFIX: &str = "estafette-host-setup-1:";
/// What the owner key signs before the key of a host.
const BEFORE_A_SIGNED_HOST: &[u8] = b"estafette-host-cert-v1";
const BYTES_OF_A_CERTIFICATE: usize = 64;
/// How many hexadecimal digits in a row are taken for a key or a secret in what a failing test shows.
const DIGITS_OF_ONE_RUN: usize = 10;
/// The times at which hosts were heard here, in seconds since 1970: in November 2023, and in 2096.
const HEARD_BEFORE: u64 = 1_700_000_000;
const HEARD_BY_A_FAST_CLOCK: u64 = 4_000_000_000;
const NO_OWNER_KEY_HERE: &str = "network local has no owner key here: run this where the network was made, or where a backup of local.owner.key stands beside the network's file. To make a new host without that file, `estafette-keeper network prepare-host local '<domain>'` also takes the owner key from ESTAFETTE_OWNER_KEY, and the network from its invitation in ESTAFETTE_INVITATION";
const OWNER_IS_NO_KEY: &str = "<home>/.config/estafette/networks/local.toml: the configuration's owner is not usable: the 32 bytes are not an Ed25519 public key; take the owner's line from a backup or join the network again by its invitation";
const HOST_IS_NO_KEY: &str = "<home>/.config/estafette/networks/local.toml: the configuration's host id is not usable: the 32 bytes are not an Ed25519 public key";
const NO_KEY_OF_A_HOST: &str = "the host's node id is not an Ed25519 public key";
const RESULT_UNWRITTEN: &str = "cannot write the result: Broken pipe (os error 32)";
const SETUP_LINE_UNWRITTEN: &str = "cannot write the setup line: Broken pipe (os error 32); the host was not kept in the network's file, so run this again once its output can be written";
const OWNER_KEY_ALONE: &str = "network local has no file here, only its owner key, which was left unchanged. Put local.toml back beside it in `<home>/.config/estafette/networks`, or move local.owner.key, and local.removed-hosts if it is there, out of there and run this again. Keep the key: without it that network never gets another host";
const NO_TOML: &str = "<home>/.config/estafette/networks/local.toml: not a valid network configuration at line 1, column 10: the text is not valid TOML";
const OWNER_KEY_IS_NONE: &str = "<home>/.config/estafette/networks/local.owner.key: the owner key is not usable: a key is exactly 64 hexadecimal characters, found 6";

/// The refusal to make or join a network whose file stands here.
fn already_here(network: &str) -> String {
    format!(
        "network {network} is here already and was left unchanged. Use it, or end its sessions, and its host if one runs here, and {}",
        moving_a_network_away(network)
    )
}

/// The refusal to prepare a host at a relay that the network has.
fn relay_named_already(network: &str, relay: &str) -> String {
    format!(
        "network {network} already names a host with the relay {relay}, and two hosts of one domain would take each other's members. That host starts from its setup line or, where it has run, from its own files, as https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#set-up-a-host shows. Those are its key and its certificate, so where the network has no file there, first join it with `estafette-keeper network join '<invitation>'`. With neither line nor files, prepare a host of another domain"
    )
}

/// What is told of every prepared host, without the end of the line.
fn prepared_a_host_of(network: &str) -> String {
    format!(
        "prepared a host of network {network} at {RELAY_OF_THE_DOMAIN}. The line on standard output is shown once: put it in ESTAFETTE_HOST_SETUP where the host is to start, as https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#set-up-a-host shows, and keep a copy where you keep passwords, since whoever reads it is that host and holds the network's secret"
    )
}

/// The refusal to prepare a host without the owner key.
fn no_owner_key_file(network: &str) -> String {
    format!(
        "network {network} has no owner key file here: put in ESTAFETTE_OWNER_KEY the line that `estafette-keeper network show-owner-key {network}` prints where the network was made, or wherever else that file is kept. `ESTAFETTE_OWNER_KEY=\"$(cat <file>)\"` before the command puts it there from a file that only you can read; https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#prepare-a-host-on-another-machine shows how to bring one here"
    )
}

/// The refusal to prepare a host without the network.
fn no_configuration_file(network: &str) -> String {
    format!(
        "network {network} has no configuration file here: put in ESTAFETTE_INVITATION the invitation that `estafette-keeper network show-invitation {network}` prints where the network is, or join it here with `estafette-keeper network join '<invitation>'`, or make a new one with `estafette-keeper network create {network}`. {INVITATION_FROM_A_FILE}. {STARTED_AGAIN}"
    )
}

/// The bytes in lowercase hexadecimal digits.
fn hexadecimal(bytes: &[u8]) -> String {
    let mut digits = String::new();
    for byte in bytes {
        write!(digits, "{byte:02x}").unwrap();
    }
    digits
}

/// The bytes that the hexadecimal digits spell.
fn bytes_of(digits: &str) -> Vec<u8> {
    digits
        .as_bytes()
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

/// The secret key that the digits spell.
fn secret_key_of(digits: &str) -> SecretKey {
    SecretKey::from_bytes(&bytes_of(digits).try_into().unwrap())
}

/// The text behind the count of its bytes.
fn counted(text: &str) -> Vec<u8> {
    [&[u8::try_from(text.len()).unwrap()], text.as_bytes()].concat()
}

/// The text with each key and secret in it replaced by the count of its digits, for a failing test to show.
fn in_form(text: &str) -> String {
    let mut form = String::new();
    let mut digits = String::new();
    for character in text.chars().chain(['\n']) {
        if character.is_ascii_hexdigit() {
            digits.push(character);
            continue;
        }
        if digits.len() < DIGITS_OF_ONE_RUN {
            form.push_str(&digits);
        } else {
            write!(form, "<{} digits>", digits.len()).unwrap();
        }
        digits.clear();
        form.push(character);
    }
    form
}

/// Requires that the text is the expected one, showing no key where it is not.
#[track_caller]
fn assert_says(text: &str, expected: &str, case: &str) {
    assert_eq!(in_form(text), in_form(expected), "{case}");
    assert!(text == expected, "{case}: another key or secret");
}

/// A host as a network's file names it.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct HostKept {
    id: String,
    relay: String,
    /// The second at which its newest record was made, where it was heard.
    heard: Option<u64>,
}

impl HostKept {
    /// The host of the seed at the relay, as `host_line` has it, which was never heard.
    fn of(seed: u8, relay: &str) -> Self {
        Self {
            id: hexadecimal(SecretKey::from_bytes(&[seed; KEY_LEN]).public().as_bytes()),
            relay: format!("https://{relay}.example/"),
            heard: None,
        }
    }

    /// Its entry in the network's file.
    fn entry(&self) -> String {
        let heard = self
            .heard
            .map_or_else(String::new, |heard| format!("ts = {heard}\n"));
        format!(
            "\n[[hosts]]\nid = \"{}\"\nrelay = \"{}\"\n{heard}",
            self.id, self.relay
        )
    }

    /// Its bytes in a line that hands the network on.
    fn bytes(&self) -> Vec<u8> {
        [
            &[THIS_VERSION],
            &bytes_of(&self.id)[..],
            &counted(&self.relay),
        ]
        .concat()
    }
}

/// What tells one network from another.
#[derive(Clone)]
struct Network {
    secret: String,
    owner: String,
}

impl Network {
    /// The network whose file stands in the home.
    fn in_file(home: &Home, network: &str) -> Self {
        let text = fs::read_to_string(home.network_file(network)).unwrap();
        let [_, secret, _, owner, ..] = text.split('"').collect::<Vec<_>>()[..] else {
            panic!("the file of {network} holds no secret and no owner");
        };
        Self {
            secret: secret.to_owned(),
            owner: owner.to_owned(),
        }
    }

    /// The text of its file with these hosts, in the order of their keys.
    fn text(&self, hosts: &[HostKept]) -> String {
        let mut hosts = hosts.to_vec();
        hosts.sort();
        let entries = if hosts.is_empty() {
            "hosts = []\n".to_owned()
        } else {
            hosts.iter().map(HostKept::entry).collect()
        };
        format!(
            "secret = \"{}\"\nowner = \"{}\"\n{entries}",
            self.secret, self.owner
        )
    }

    /// The bytes that hand it on under the name with these hosts.
    fn bytes(&self, name: &str, hosts: &[HostKept]) -> Vec<u8> {
        let mut hosts = hosts.to_vec();
        hosts.sort();
        [
            vec![THIS_VERSION],
            counted(name),
            bytes_of(&self.secret),
            bytes_of(&self.owner),
            vec![u8::try_from(hosts.len()).unwrap()],
            hosts.iter().flat_map(HostKept::bytes).collect(),
        ]
        .concat()
    }

    /// The invitation to it under the name, with these hosts.
    fn invitation(&self, name: &str, hosts: &[HostKept]) -> String {
        format!(
            "{INVITATION_PREFIX}{}",
            hexadecimal(&self.bytes(name, hosts))
        )
    }
}

/// What stands in a home before a command is typed there.
#[derive(Debug, Clone, Copy)]
enum Standing {
    Nothing,
    Local,
    LocalWithAHost,
    LocalWithAPreparedHost,
    LocalWithAHostInCapitals,
    LocalWithAHostOfNoKey,
    LocalWithAnOwnerOfNoKey,
    LocalWithoutItsOwnerKey,
    LocalWithABrokenOwnerKey,
    LocalWithTheOwnerKeyOfAnother,
    LocalsOwnerKeyAlone,
    LocalWithABrokenFile,
}

impl Standing {
    /// A home in which this stands.
    fn home(self) -> Home {
        let home = Home::empty("typed");
        if matches!(self, Self::Nothing) {
            return home;
        }
        let home = home.with_networks(&["local"]);
        let (file, owner_key) = (home.network_file("local"), home.owner_key_file("local"));
        match self {
            Self::Nothing | Self::Local => {}
            Self::LocalWithAHost => home.add_host(1, "cellar"),
            Self::LocalWithAPreparedHost => {
                line_printed(&home.typed(&["prepare-host", "local", DOMAIN]));
            }
            Self::LocalWithAHostInCapitals => {
                let line = host_line(1, "cellar");
                let relay = hexadecimal(b"cellar");
                let in_capitals = line.replace(&relay, &hexadecimal(b"Cellar"));
                line_printed(&home.typed(&["add-host", "local", &in_capitals]));
            }
            Self::LocalWithAHostOfNoKey => {
                home.add_host(1, "cellar");
                edit(
                    &file,
                    &HostKept::of(1, "cellar").id,
                    &hexadecimal(&NO_PUBLIC_KEY),
                );
            }
            Self::LocalWithAnOwnerOfNoKey => {
                home.add_host(1, "cellar");
                let owner = Network::in_file(&home, "local").owner;
                edit(&file, &owner, &hexadecimal(&NO_PUBLIC_KEY));
            }
            Self::LocalWithoutItsOwnerKey => fs::remove_file(owner_key).unwrap(),
            Self::LocalWithABrokenOwnerKey => fs::write(owner_key, "no key").unwrap(),
            Self::LocalWithTheOwnerKeyOfAnother => {
                let another = Self::Local.home();
                fs::copy(another.owner_key_file("local"), owner_key).unwrap();
            }
            Self::LocalsOwnerKeyAlone => fs::remove_file(file).unwrap(),
            Self::LocalWithABrokenFile => edit(&file, "secret = \"", "secret = ?"),
        }
        home
    }
}

/// Puts the one text into the file in place of the other, which stands there.
fn edit(file: &Path, before: &str, after: &str) {
    let text = fs::read_to_string(file).unwrap();
    assert!(text.contains(before), "the file lacks what is edited");
    fs::write(file, text.replace(before, after)).unwrap();
}

impl Home {
    /// The keeper with the words that follow `network`, not yet started, under a umask that leaves what it makes open to every reader.
    fn typing(&self, words: &[&str]) -> Command {
        self.keeper_under_umask("022", &[&["network"], words].concat())
    }

    /// The output of the keeper after the words that follow `network`.
    fn typed(&self, words: &[&str]) -> Output {
        let ended = self
            .typing(words)
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();
        assert_names_commands_of_the_keeper_alone(&ended);
        ended
    }

    /// The output of the keeper after the words that follow `network`, nobody reading what it prints.
    fn typed_to_no_reader(&self, words: &[&str]) -> Output {
        let (reader, unread) = io::pipe().unwrap();
        drop(reader);
        let keeper = self
            .typing(words)
            .stdin(Stdio::null())
            .stdout(unread)
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        wait_with_output_within(keeper, COMMAND_ENDS_WITHIN).unwrap()
    }

    /// Adds the host of the seed to the network `local`.
    fn add_host(&self, seed: u8, relay: &str) {
        line_printed(&self.typed(&["add-host", "local", &host_line(seed, relay)]));
    }

    /// The digits of the owner key of the network, which stands here.
    fn owner_key(&self, network: &str) -> String {
        let text = fs::read_to_string(self.owner_key_file(network)).unwrap();
        text.trim_end().to_owned()
    }

    /// This home with one more variable set for every program from here on.
    pub(super) fn and_variable(mut self, name: &'static str, value: &str) -> Self {
        self.variables.push((name, value.to_owned()));
        self
    }
}

/// The one line that a run which succeeded printed, or nothing, whatever it told beside it.
pub(super) fn line_printed(ended: &Output) -> String {
    assert!(ended.status.success(), "{:?}", ended.status);
    String::from_utf8(ended.stdout.clone())
        .unwrap()
        .trim_end()
        .to_owned()
}

/// The network `office` elsewhere, which names a host, as it stands there and as the lines that hand it over.
pub(super) struct Office {
    pub(super) invitation: String,
    owner_key: String,
    network: Network,
}

impl Office {
    /// The lines that the machine prints which made the network.
    pub(super) fn made_elsewhere() -> Self {
        let elsewhere = Home::empty("typed-office").with_networks(&["office"]);
        line_printed(&elsewhere.typed(&["add-host", "office", &host_line(2, "attic")]));
        Self {
            invitation: line_printed(&elsewhere.typed(&["show-invitation", "office"])),
            owner_key: line_printed(&elsewhere.typed(&["show-owner-key", "office"])),
            network: Network::in_file(&elsewhere, "office"),
        }
    }

    /// The host that it names.
    fn host() -> HostKept {
        HostKept::of(2, "attic")
    }

    /// The text of its file wherever it was joined.
    fn text(&self) -> String {
        self.network.text(&[Self::host()])
    }

    /// The invitation as far as a careless copy took it.
    fn invitation_cut_short(&self) -> &str {
        self.invitation.split_at(LENGTH_OF_A_CARELESS_COPY).0
    }

    /// The invitation to it at the relay in place of its host's own, which no machine prints.
    fn invitation_at(&self, relay: &str) -> String {
        let host = HostKept {
            relay: relay.to_owned(),
            ..Self::host()
        };
        self.network.invitation("office", &[host])
    }

    /// The invitation to it with a host whose key is none, which no machine prints.
    fn invitation_with_a_host_of_no_key(&self) -> String {
        let host = HostKept {
            id: hexadecimal(&NO_PUBLIC_KEY),
            ..Self::host()
        };
        self.network.invitation("office", &[host])
    }

    /// The invitation to it with an owner whose key is none, which no machine prints.
    fn invitation_with_an_owner_of_no_key(&self) -> String {
        let network = Network {
            owner: hexadecimal(&NO_PUBLIC_KEY),
            ..self.network.clone()
        };
        network.invitation("office", &[Self::host()])
    }
}

/// The directories that come with a command, none of which stood before it.
#[derive(Clone, Copy)]
enum NewDirectories {
    NoDirectory,
    ThoseOfAFirstNetwork,
}

impl NewDirectories {
    /// Each directory by its path from the home, with its mode.
    fn paths(self) -> Vec<(PathBuf, u32)> {
        match self {
            Self::NoDirectory => Vec::new(),
            Self::ThoseOfAFirstNetwork => DIRECTORIES_THAT_EVERY_PROGRAM_SHARES
                .map(|shared| (PathBuf::from(shared), OPEN_TO_EVERY_VISITOR))
                .into_iter()
                .chain(
                    directories_of_both_programs()
                        .into_iter()
                        .chain([PathBuf::from(NETWORKS_FROM_HOME)])
                        .map(|own| (own, PRIVATE_DIRECTORY_MODE)),
                )
                .collect(),
        }
    }
}

/// Requires that the words, typed in the home, end well, print and tell these texts alone, and leave these new directories, each of the files with its text, for its owner alone to read, and all else as it stood.
#[track_caller]
fn assert_done(
    home: &Home,
    words: &[&str],
    printed: &str,
    told_beside: &str,
    directories: NewDirectories,
    left: &[(PathBuf, String)],
) {
    let case = in_form(&format!("{words:?}"));
    let stood = Stood::in_home(home);

    let ended = home.typed(words);

    assert_says(&home.without_its_path(&told(&ended)), told_beside, &case);
    assert_eq!(ended.status.code(), Some(0), "{case}");
    assert_says(std::str::from_utf8(&ended.stdout).unwrap(), printed, &case);
    stood.assert_grown_by(home, directories, left, &case);
}

/// Requires that the run ended by the status with this one line told and nothing printed, and left these new directories and all else as it stood.
#[track_caller]
fn assert_refused_as(
    home: &Home,
    stood: &Stood,
    ended: &Output,
    status: i32,
    line: &str,
    directories: NewDirectories,
    case: &str,
) {
    assert_says(
        &home.without_its_path(&told(ended)),
        &format!("{line}\n"),
        case,
    );
    assert_eq!(
        (ended.status.code(), ended.stdout.len()),
        (Some(status), 0),
        "{case}"
    );
    stood.assert_grown_by(home, directories, &[], case);
}

/// What stood in a home before a command.
struct Stood {
    files: BTreeMap<PathBuf, Unshown>,
    paths: Vec<(PathBuf, u32)>,
}

impl Stood {
    /// What stands in the home.
    fn in_home(home: &Home) -> Self {
        Self {
            files: home.files(),
            paths: home.paths_with_modes(),
        }
    }

    /// Requires that the home holds what stood there, these new directories and the files, each with its text and for its owner alone to read, and nothing else.
    #[track_caller]
    fn assert_grown_by(
        &self,
        home: &Home,
        directories: NewDirectories,
        left: &[(PathBuf, String)],
        case: &str,
    ) {
        let mut files = self.files.clone();
        let mut paths: BTreeMap<_, _> = self.paths.iter().cloned().collect();
        for (path, mode) in directories.paths() {
            assert_eq!(paths.insert(path, mode), None, "{case}: stood before");
        }
        for (file, text) in left {
            let path = file.strip_prefix(&home.root).unwrap();
            files.insert(path.to_owned(), Unshown(text.clone()));
            paths.insert(path.to_owned(), PRIVATE_FILE_MODE);
        }
        assert_eq!(home.files(), files, "{case}");
        assert_eq!(
            home.paths_with_modes(),
            paths.into_iter().collect::<Vec<_>>(),
            "{case}"
        );
    }
}

/// Requires that the words, typed in the home, are refused with the status and this one line, and leave these new directories and all else as it stood.
#[track_caller]
fn assert_refused(
    home: &Home,
    words: &[&str],
    status: i32,
    line: &str,
    directories: NewDirectories,
) {
    let stood = Stood::in_home(home);
    let ended = home.typed(words);
    let case = in_form(&format!("{words:?}"));
    assert_refused_as(home, &stood, &ended, status, line, directories, &case);
}

/// Requires that the words are refused before anything is looked at or made, with this error.
#[track_caller]
fn assert_not_understood(words: &[&str], error: &str) {
    let line = format!("error: {error}\n\nFor more information, try '--help'.");
    for standing in [Standing::Nothing, Standing::Local] {
        assert_refused(
            &standing.home(),
            words,
            MISUSED,
            &line,
            NewDirectories::NoDirectory,
        );
    }
}

/// Requires that `prepare-host` in the home prints the line that is, byte for byte, the setup of a new host at the domain, certified by the owner key, and tells this; that the network's file, where one stands, names that host beside the others; and that nothing else changed, so that the host's key stands in no file.
#[track_caller]
fn assert_prepares_a_host(
    home: &Home,
    name: &str,
    (network, hosts): (&Network, &[HostKept]),
    owner_key: &str,
    line_told: &str,
) {
    let stood = Stood::in_home(home);

    let ended = home.typed(&["prepare-host", name, DOMAIN]);

    assert_says(&told(&ended), &format!("{line_told}\n"), name);
    let line = line_printed(&ended);
    let setup = bytes_of(line.strip_prefix(SETUP_LINE_PREFIX).unwrap());
    let (before_the_certificate, _certificate) =
        setup.split_last_chunk::<BYTES_OF_A_CERTIFICATE>().unwrap();
    let (_network, key) = before_the_certificate
        .split_last_chunk::<KEY_LEN>()
        .unwrap();
    let id = SecretKey::from_bytes(key).public();
    let certificate =
        secret_key_of(owner_key).sign(&[BEFORE_A_SIGNED_HOST, id.as_bytes()].concat());
    let expected = [
        network.bytes(name, hosts),
        counted(DOMAIN),
        key.to_vec(),
        certificate.to_bytes().to_vec(),
    ]
    .concat();
    assert_eq!(setup.len(), expected.len());
    assert!(setup == expected, "the line holds something else");
    let host = HostKept {
        id: hexadecimal(id.as_bytes()),
        relay: RELAY_OF_THE_DOMAIN.to_owned(),
        heard: None,
    };
    let file = home.network_file(name);
    let stands = stood
        .files
        .contains_key(file.strip_prefix(&home.root).unwrap());
    let left = if stands {
        let text = network.text(&[hosts, &[host]].concat());
        vec![(file, text)]
    } else {
        Vec::new()
    };
    stood.assert_grown_by(home, NewDirectories::NoDirectory, &left, name);
}

/// What is told of a new network that a session for which nobody names one serves, after its name.
const CAN_BE_JOINED: &str = ": sessions here can join it now";

/// The line of a network that was created, of which this is told after its name.
fn line_of_a_created(network: &str, told_of_it: &str) -> String {
    format!(
        "created network {network}{told_of_it}. For sessions elsewhere, set up a host first; then {network} has an invitation\n"
    )
}

#[test]
fn a_new_network_is_a_file_with_a_secret_of_its_own_beside_the_key_of_its_owner_and_is_told_of() {
    let mut secrets = BTreeSet::new();
    for network in ["local", "office", "local"] {
        let home = Home::empty("typed-new");

        let made = home.typed(&["create", network]);

        assert_eq!(
            (made.status.code(), made.stdout.len(), told(&made)),
            (Some(0), 0, line_of_a_created(network, CAN_BE_JOINED))
        );
        let owner_key = home.owner_key(network);
        let kept = Network {
            owner: hexadecimal(secret_key_of(&owner_key).public().as_bytes()),
            ..Network::in_file(&home, network)
        };
        assert_eq!(bytes_of(&kept.secret).len(), KEY_LEN);
        let networks = Path::new(NETWORKS_FROM_HOME);
        assert_eq!(
            home.files(),
            [
                (format!("{network}.owner.key"), format!("{owner_key}\n")),
                (format!("{network}.toml"), kept.text(&[])),
            ]
            .map(|(file, text)| (networks.join(file), Unshown(text)))
            .into()
        );
        assert!(secrets.insert(kept.secret), "two networks share one secret");
    }
}

#[test]
fn a_new_network_is_closed_to_every_other_user_under_whatever_umask() {
    for umask in ["000", "022", "077", "400"] {
        let home = Home::empty("typed-umask");
        fs::create_dir_all(home.root.join(".config")).unwrap();
        fs::create_dir_all(home.root.join(".local/share")).unwrap();

        let made = home
            .keeper_under_umask(umask, &["network", "create", "local"])
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();

        assert_eq!(made.status.code(), Some(0), "{umask}: {}", told(&made));
        home.assert_holds_a_first_network_alone(&format!("umask {umask}"));
    }
}

/// The way to the network that a session for which nobody names one does not serve, after the words that tell so.
fn way_to(network: &str) -> String {
    format!(
        "`ESTAFETTE_NETWORK={network}` before the command that starts the agent leads its session to {network}, as https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#use-more-than-one-network shows"
    )
}

/// The line by which a keeper of the home names its network where a shell reads the setting before the command, empty where it is refused.
fn network_line_with(home: &Home, setting: &str) -> String {
    let asked = home
        .command(
            Path::new("/bin/sh"),
            &["-c", &format!("{setting} estafette-keeper network")],
        )
        .env("PATH", Path::new(KEEPER).parent().unwrap())
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();
    let text = String::from_utf8(asked.stdout).unwrap();
    text.lines().next().unwrap_or_default().to_owned()
}

/// The line by which the keeper names the network.
fn network_line_of(network: &str) -> String {
    format!("name = \"{network}\"")
}

/// Requires that each setting in the text leads the keeper of the home to the network that it names, and that there are so many.
#[track_caller]
fn assert_each_setting_leads_to_its_network(home: &Home, text: &str, settings: usize) {
    let led: Vec<_> = text
        .split('`')
        .filter_map(|quoted| Some((quoted, quoted.strip_prefix("ESTAFETTE_NETWORK=")?)))
        .map(|(setting, network)| (network_line_with(home, setting), network_line_of(network)))
        .collect();
    assert_eq!(led.len(), settings, "{text}");
    for (led_to, named) in led {
        assert_eq!(led_to, named, "{text}");
    }
}

/// What is told of `local` where `garden` was the only network until it came.
const LOCAL_IN_PLACE_OF_GARDEN: &str = ", and a session for which nobody names a network serves it from now on, in place of garden; a new one that is to serve garden needs `ESTAFETTE_NETWORK=garden` before the command that starts the agent, as https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#use-more-than-one-network shows";

/// What a network that is made or joined beside those that stand means to a session for which nobody names one.
struct NewBeside {
    standing: &'static [&'static str],
    new: &'static str,
    /// What is told after the network's name.
    told: String,
    /// How many settings that tells, each of which leads to its network.
    settings: usize,
    /// The line by which the keeper then names the network where nobody names one, empty where it refuses.
    served: String,
}

#[test]
fn a_network_made_or_joined_is_told_with_what_a_session_for_which_nobody_names_one_serves_then() {
    let beside_local = || format!("{PASSED_BY_FOR_LOCAL}{}", way_to("office"));
    let refused_beside = |networks: &str| {
        format!(
            ", but a session for which nobody names a network is refused now. {}. {}",
            no_local_among(networks),
            way_to("office")
        )
    };
    let office = Office::made_elsewhere();
    for NewBeside {
        standing,
        new,
        told: told_of_it,
        settings,
        served,
    } in [
        NewBeside {
            standing: &[],
            new: "office",
            told: CAN_BE_JOINED.to_owned(),
            settings: 0,
            served: network_line_of("office"),
        },
        NewBeside {
            standing: &["local"],
            new: "office",
            told: beside_local(),
            settings: 1,
            served: network_line_of("local"),
        },
        NewBeside {
            standing: &["garden", "local"],
            new: "office",
            told: beside_local(),
            settings: 1,
            served: network_line_of("local"),
        },
        NewBeside {
            standing: &["yard"],
            new: "office",
            told: refused_beside("office, yard")
                + "; a new one that is to serve yard needs `ESTAFETTE_NETWORK=yard` there",
            settings: 2,
            served: String::new(),
        },
        NewBeside {
            standing: &["garden"],
            new: "local",
            told: LOCAL_IN_PLACE_OF_GARDEN.to_owned(),
            settings: 1,
            served: network_line_of("local"),
        },
        NewBeside {
            standing: &["yard", "garden"],
            new: "office",
            told: refused_beside("garden, office, yard"),
            settings: 1,
            served: String::new(),
        },
        NewBeside {
            standing: &["yard", "garden"],
            new: "local",
            told: CAN_BE_JOINED.to_owned(),
            settings: 0,
            served: network_line_of("local"),
        },
    ] {
        let joined = if standing.is_empty() {
            String::new()
        } else {
            format!("joined network {new}{told_of_it}\n")
        };
        let invitation = office.network.invitation(new, &[Office::host()]);
        for (words, line) in [
            (["create", new], line_of_a_created(new, &told_of_it)),
            (["join", &invitation], joined),
        ] {
            let home = Home::empty("typed-beside").with_networks(standing);
            let case = format!("{} {new} beside {standing:?}", words[0]);

            let told = told(&home.typed(&words));

            assert_eq!(told, line, "{case}");
            if !line.is_empty() {
                assert_each_setting_leads_to_its_network(&home, &told, settings);
            }
            assert_eq!(network_line_with(&home, ""), served, "{case}");
        }
    }
}

#[test]
fn a_joined_network_is_the_invited_one_and_is_told_of_only_beside_another_without_an_invitation() {
    use NewDirectories::{NoDirectory, ThoseOfAFirstNetwork};
    let office = Office::made_elsewhere();
    let to_local = office.network.invitation("local", &[Office::host()]);
    let garden = || Home::empty("typed-join").with_networks(&["garden"]);
    let joined_beside_local = format!(
        "joined network office{PASSED_BY_FOR_LOCAL}{}\n",
        way_to("office")
    );
    let joined_beside_garden = format!("joined network local{LOCAL_IN_PLACE_OF_GARDEN}\n");
    let handed = Standing::Local
        .home()
        .with_variable(INVITATION_VARIABLE, &office.invitation);
    for (home, joined, invitation, told_beside, directories) in [
        (
            Standing::Nothing.home(),
            "office",
            &office.invitation,
            "",
            ThoseOfAFirstNetwork,
        ),
        (
            Standing::Local.home(),
            "office",
            &office.invitation,
            &joined_beside_local,
            NoDirectory,
        ),
        (handed, "office", &office.invitation, "", NoDirectory),
        (
            Standing::Nothing.home(),
            "local",
            &to_local,
            "",
            ThoseOfAFirstNetwork,
        ),
        (
            garden(),
            "local",
            &to_local,
            &joined_beside_garden,
            NoDirectory,
        ),
    ] {
        let left = [(home.network_file(joined), office.text())];

        assert_done(
            &home,
            &["join", invitation],
            "",
            told_beside,
            directories,
            &left,
        );
    }
}

#[test]
fn a_host_that_an_invitation_names_twice_is_kept_once_at_its_later_relay() {
    let office = Office::made_elsewhere();
    let [garden, moved, shed] =
        [(3, "garden"), (3, "moved"), (4, "shed")].map(|(seed, relay)| HostKept::of(seed, relay));
    for named in [
        [&garden, &moved, &shed],
        [&garden, &shed, &moved],
        [&shed, &garden, &moved],
    ] {
        let hosts_named = u8::try_from(named.len()).unwrap();
        let hosts: Vec<u8> = named.into_iter().flat_map(HostKept::bytes).collect();
        let mut before_the_hosts = office.network.bytes("office", &[]);
        before_the_hosts.pop();
        let invitation = format!(
            "{INVITATION_PREFIX}{}",
            hexadecimal(&[&before_the_hosts[..], &[hosts_named], &hosts].concat())
        );
        let home = Standing::Nothing.home();
        let left = [(
            home.network_file("office"),
            office.network.text(&[moved.clone(), shed.clone()]),
        )];

        assert_done(
            &home,
            &["join", &invitation],
            "",
            "",
            NewDirectories::ThoseOfAFirstNetwork,
            &left,
        );
    }
}

#[test]
fn an_added_host_is_kept_beside_the_others_and_the_first_is_told_to_need_sessions_started_again() {
    const FIRST: &str = "network local: this is its first host, so every running session of the network must be started again to reach it\n";
    let home = Standing::Local.home();
    let network = Network::in_file(&home, "local");
    let file = home.network_file("local");
    let mut hosts = Vec::new();
    for (seed, relay, told_beside) in [(1, "cellar", FIRST), (3, "garden", ""), (4, "shed", "")] {
        hosts.push(HostKept::of(seed, relay));
        let left = [(file.clone(), network.text(&hosts))];

        assert_done(
            &home,
            &["add-host", "local", &host_line(seed, relay)],
            "",
            told_beside,
            NewDirectories::NoDirectory,
            &left,
        );
    }

    let invitation = network.invitation("local", &hosts) + "\n";
    assert_done(
        &home,
        &["show-invitation", "local"],
        &invitation,
        "",
        NewDirectories::NoDirectory,
        &[],
    );
}

#[test]
fn a_host_added_at_the_relay_it_has_changes_nothing_and_at_another_is_moved_with_a_later_time() {
    const MOVED: &str = "network local: the host now has relay https://shed.example/. End the network's running sessions, and any other host of it that runs here, run this again until it prints nothing, then start them: one that runs can write the old relay back\n";
    for heard in [None, Some(HEARD_BEFORE), Some(HEARD_BY_A_FAST_CLOCK)] {
        let home = Standing::Local.home();
        let network = Network::in_file(&home, "local");
        let file = home.network_file("local");
        let host = HostKept {
            heard,
            ..HostKept::of(1, "cellar")
        };
        fs::write(&file, network.text(std::slice::from_ref(&host))).unwrap();
        let add_again = ["add-host", "local", &host_line(1, "cellar")];
        assert_done(&home, &add_again, "", "", NewDirectories::NoDirectory, &[]);

        let earliest = seconds_since_1970();
        let moved = home.typed(&["add-host", "local", &host_line(1, "shed")]);
        let latest = seconds_since_1970();

        assert_eq!(
            (moved.status.code(), moved.stdout.len(), told(&moved)),
            (Some(0), 0, MOVED.to_owned())
        );
        let text = fs::read_to_string(&file).unwrap();
        let time = text.rsplit("ts = ").next().unwrap().trim_end();
        let time: u64 = time.parse().unwrap();
        if heard == Some(HEARD_BY_A_FAST_CLOCK) {
            assert_eq!(time, HEARD_BY_A_FAST_CLOCK + 1);
        } else {
            assert!((earliest..=latest).contains(&time), "{time}");
        }
        let host = HostKept {
            heard: Some(time),
            ..HostKept::of(1, "shed")
        };
        assert_says(&text, &network.text(&[host]), "the file after the move");
    }
}

/// The second of now, counted since 1970.
fn seconds_since_1970() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

#[test]
fn the_owner_key_is_shown_as_the_line_that_hands_it_over_and_a_certificate_is_its_signature() {
    let home = Standing::Local.home();
    let owner_key = home.owner_key("local");
    let id = SecretKey::from_bytes(&[3; KEY_LEN]).public();
    let certificate =
        secret_key_of(&owner_key).sign(&[BEFORE_A_SIGNED_HOST, id.as_bytes()].concat());

    assert_done(
        &home,
        &["show-owner-key", "local"],
        &format!("estafette-owner-1:{owner_key}\n"),
        "the line on standard output is the owner key of network local: whoever reads it can add a relay to the network, so keep it where you keep passwords\n",
        NewDirectories::NoDirectory,
        &[],
    );
    assert_done(
        &home,
        &["certify", "local", &host_line(3, "garden")],
        &format!("{}\n", hexadecimal(&certificate.to_bytes())),
        "",
        NewDirectories::NoDirectory,
        &[],
    );
}

#[test]
fn the_line_of_a_prepared_host_is_byte_for_byte_its_setup_and_its_key_stands_in_no_file() {
    let of_the_first = prepared_a_host_of("local")
        + ". For network local, this is its first host, so every running session of the network must be started again to reach it. What is left to do once it serves: https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#add-a-second-machine";
    for (standing, hosts, told_beside) in [
        (Standing::Local, vec![], of_the_first),
        (
            Standing::LocalWithAHost,
            vec![HostKept::of(1, "cellar")],
            prepared_a_host_of("local"),
        ),
    ] {
        let home = standing.home();
        let network = Network::in_file(&home, "local");

        assert_prepares_a_host(
            &home,
            "local",
            (&network, &hosts),
            &home.owner_key("local"),
            &told_beside,
        );
    }
}

#[test]
fn the_line_of_a_prepared_host_leaves_out_a_host_that_nobody_heard_for_too_long() {
    let home = Standing::LocalWithAHost.home();
    let network = Network::in_file(&home, "local");
    let file = home.network_file("local");
    let long_gone = HostKept::of(9, "long-gone").entry() + "heard = 1\n";
    let text = fs::read_to_string(&file).unwrap() + &long_gone;
    fs::write(&file, text).unwrap();

    assert_prepares_a_host(
        &home,
        "local",
        (&network, &[HostKept::of(1, "cellar")]),
        &home.owner_key("local"),
        &prepared_a_host_of("local"),
    );
}

#[test]
fn a_command_that_is_refused_says_why_and_leaves_every_file_as_it_stood() {
    use Standing::{
        Local, LocalWithABrokenFile, LocalWithABrokenOwnerKey, LocalWithAHost,
        LocalWithAHostInCapitals, LocalWithAPreparedHost, LocalWithTheOwnerKeyOfAnother,
        LocalWithoutItsOwnerKey, LocalsOwnerKeyAlone,
    };
    const NO_HOST: &str = "network local names no host here, so it has no invitation. If a host of this same network runs already, add it with `estafette-keeper network add-host local '<host address line>'`, the line that host printed at its start. If your host belongs to another network of this name, as one made on another machine does, join that one with `estafette-keeper network join '<invitation>'`. Else set one up: it begins with `estafette-keeper network prepare-host local '<domain>'`, as https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#set-up-a-host shows";
    let host = host_line(3, "garden");
    let of_no_key = host.replace(&HostKept::of(3, "garden").id, &hexadecimal(&NO_PUBLIC_KEY));
    let already = already_here("local");
    let named = relay_named_already("local", RELAY_OF_THE_DOMAIN);
    let named_in_capitals = relay_named_already("local", "https://cellar.example/");
    let no_key_file = no_owner_key_file("local");
    for (standing, words, line) in [
        (Local, &["create", "local"][..], already.as_str()),
        (LocalWithoutItsOwnerKey, &["create", "local"], &already),
        (LocalsOwnerKeyAlone, &["create", "local"], OWNER_KEY_ALONE),
        (Local, &["add-host", "local", &of_no_key], NO_KEY_OF_A_HOST),
        (Local, &["show-invitation", "local"], NO_HOST),
        (LocalWithABrokenFile, &["show-invitation", "local"], NO_TOML),
        (
            LocalWithoutItsOwnerKey,
            &["show-owner-key", "local"],
            NO_OWNER_KEY_HERE,
        ),
        (
            LocalWithoutItsOwnerKey,
            &["certify", "local", &host],
            NO_OWNER_KEY_HERE,
        ),
        (Local, &["certify", "local", &of_no_key], NO_KEY_OF_A_HOST),
        (
            LocalWithABrokenOwnerKey,
            &["certify", "local", &host],
            OWNER_KEY_IS_NONE,
        ),
        (
            LocalWithoutItsOwnerKey,
            &["prepare-host", "local", DOMAIN],
            &no_key_file,
        ),
        (
            LocalWithABrokenOwnerKey,
            &["prepare-host", "local", DOMAIN],
            OWNER_KEY_IS_NONE,
        ),
        (
            LocalWithTheOwnerKeyOfAnother,
            &["prepare-host", "local", DOMAIN],
            OWNER_KEY_OF_ANOTHER,
        ),
        (
            LocalWithAPreparedHost,
            &["prepare-host", "local", DOMAIN],
            &named,
        ),
        (
            LocalWithAHost,
            &["prepare-host", "local", "cellar.example"],
            &named_in_capitals,
        ),
        (
            LocalWithAHostInCapitals,
            &["prepare-host", "local", "cellar.example"],
            &named_in_capitals,
        ),
    ] {
        assert_refused(
            &standing.home(),
            words,
            NOT_DONE,
            line,
            NewDirectories::NoDirectory,
        );
    }
}

#[test]
fn a_network_whose_owner_or_host_is_no_key_is_refused_by_every_command_that_reads_its_file() {
    let host = host_line(3, "garden");
    for (standing, line) in [
        (Standing::LocalWithAnOwnerOfNoKey, OWNER_IS_NO_KEY),
        (Standing::LocalWithAHostOfNoKey, HOST_IS_NO_KEY),
    ] {
        for words in [
            &["show-invitation", "local"][..],
            &["show-owner-key", "local"],
            &["add-host", "local", &host],
            &["prepare-host", "local", DOMAIN],
            &["certify", "local", &host],
        ] {
            assert_refused(
                &standing.home(),
                words,
                NOT_DONE,
                line,
                NewDirectories::NoDirectory,
            );
        }
    }
}

#[test]
fn no_owner_key_that_its_networks_file_does_not_name_is_printed_or_certifies_a_host() {
    let host = host_line(3, "garden");
    for (standing, line) in [
        (
            Standing::LocalWithTheOwnerKeyOfAnother,
            OWNER_KEY_OF_ANOTHER,
        ),
        (Standing::LocalWithABrokenFile, NO_TOML),
    ] {
        for words in [
            &["certify", "local", &host][..],
            &["show-owner-key", "local"],
        ] {
            assert_refused(
                &standing.home(),
                words,
                NOT_DONE,
                line,
                NewDirectories::NoDirectory,
            );
        }
    }
}

#[test]
fn a_command_that_is_refused_where_nothing_stands_says_why_and_makes_nothing() {
    let host = host_line(3, "garden");
    let no_file = no_configuration_file("local");
    let no_network = no_network_here("local");
    for (words, line) in [
        (&["add-host", "local", &host][..], no_network.as_str()),
        (&["show-invitation", "local"], &no_network),
        (&["show-owner-key", "local"], NO_OWNER_KEY_HERE),
        (&["certify", "local", &host], NO_OWNER_KEY_HERE),
        (&["prepare-host", "local", DOMAIN], &no_file),
    ] {
        let home = Standing::Nothing.home();
        assert_refused(&home, words, NOT_DONE, line, NewDirectories::NoDirectory);
    }
}

#[test]
fn a_network_that_is_not_made_or_joined_again_leaves_its_directory_the_only_one() {
    let joined_already = already_here("local");
    let invitation = {
        let home = Standing::LocalWithAHost.home();
        line_printed(&home.typed(&["show-invitation", "local"]))
    };
    for (standing, words, line) in [
        (
            Standing::Local,
            &["create", "local"][..],
            joined_already.as_str(),
        ),
        (Standing::Local, &["join", &invitation], &joined_already),
        (
            Standing::LocalsOwnerKeyAlone,
            &["create", "local"],
            OWNER_KEY_ALONE,
        ),
    ] {
        let home = standing.home();
        for made_beside in [".local/share/estafette", ".local/share", ".local"] {
            fs::remove_dir(home.root.join(made_beside)).unwrap();
        }
        fs::remove_dir(runtime_directory_beneath(&home.root)).unwrap();

        assert_refused(&home, words, NOT_DONE, line, NewDirectories::NoDirectory);
    }
}

#[test]
fn a_network_typed_where_its_data_cannot_be_kept_is_refused_and_leaves_no_directory() {
    let office = Office::made_elsewhere();
    for words in [
        &["create", "local"][..],
        &["join", office.invitation.as_str()],
    ] {
        let home = Standing::Nothing.home();
        let data = home.root.join(".local");
        fs::create_dir(&data).unwrap();
        fs::set_permissions(&data, fs::Permissions::from_mode(CLOSED_TO_EVERY_WRITER)).unwrap();

        assert_refused(
            &home,
            words,
            NOT_DONE,
            "cannot create <home>/.local/share/estafette: Permission denied (os error 13)",
            NewDirectories::NoDirectory,
        );
    }
}

#[test]
fn a_certificate_is_signed_by_an_owner_key_beside_which_no_file_names_another() {
    let home = Standing::LocalsOwnerKeyAlone.home();
    let id = SecretKey::from_bytes(&[3; KEY_LEN]).public();
    let certificate = secret_key_of(&home.owner_key("local"))
        .sign(&[BEFORE_A_SIGNED_HOST, id.as_bytes()].concat());

    assert_done(
        &home,
        &["certify", "local", &host_line(3, "garden")],
        &format!("{}\n", hexadecimal(&certificate.to_bytes())),
        "",
        NewDirectories::NoDirectory,
        &[],
    );
}

#[test]
fn a_network_that_stands_is_neither_joined_nor_made_again() {
    let office = Office::made_elsewhere();
    let home = Standing::Nothing.home();
    line_printed(&home.typed(&["join", &office.invitation]));

    for words in [
        &["join", office.invitation.as_str()][..],
        &["create", "office"],
    ] {
        assert_refused(
            &home,
            words,
            NOT_DONE,
            &already_here("office"),
            NewDirectories::NoDirectory,
        );
    }
}

#[test]
fn a_command_beside_a_program_that_holds_the_networks_file_is_refused_and_writes_nothing() {
    let home = Standing::Local.home();
    let held = fs::File::open(home.network_file("local")).unwrap();
    held.lock().unwrap();

    for words in [
        &["add-host", "local", &host_line(3, "garden")][..],
        &["prepare-host", "local", DOMAIN],
    ] {
        assert_refused(
            &home,
            words,
            NOT_DONE,
            "<home>/.config/estafette/networks/local.toml: another program holds the file",
            NewDirectories::NoDirectory,
        );
    }
}

#[test]
fn an_answer_that_nobody_reads_is_a_refusal_and_leaves_every_file_as_it_stood() {
    let host = host_line(3, "garden");
    for (words, line) in [
        (&["show-invitation", "local"][..], RESULT_UNWRITTEN),
        (&["show-owner-key", "local"], RESULT_UNWRITTEN),
        (&["certify", "local", &host], RESULT_UNWRITTEN),
        (&["prepare-host", "local", DOMAIN], SETUP_LINE_UNWRITTEN),
    ] {
        let home = Standing::LocalWithAHost.home();
        let stood = Stood::in_home(&home);

        let unread = home.typed_to_no_reader(words);

        assert_refused_as(
            &home,
            &stood,
            &unread,
            NOT_DONE,
            line,
            NewDirectories::NoDirectory,
            words[0],
        );
    }
}

#[test]
fn words_that_no_command_takes_are_told_by_their_place_and_nothing_is_made() {
    const NOT_SHOWN: &str = "'<an argument which may hold a secret, not shown>'";
    const ID_IN_THE_FILE: &str =
        "the 64 hexadecimal digits that stand as `id` in the network's file";
    let office = Office::made_elsewhere();
    let host = host_line(3, "garden");
    for (words, error) in [
        (
            &["create"][..],
            "the following required arguments were not provided:\n  <NETWORK>\n\nUsage: estafette-keeper network create <NETWORK>".to_owned(),
        ),
        (
            &["create", "An Office"],
            format!("invalid value 'An Office' for '<NETWORK>': {NAME_RULE}"),
        ),
        (
            &["create", "local", "office"],
            "unexpected argument 'office' found\n\nUsage: estafette-keeper network create <NETWORK>".to_owned(),
        ),
        (
            &["create", LINE_WITH_A_SECRET],
            format!("invalid value {NOT_SHOWN} for '<NETWORK>': {NAME_RULE}"),
        ),
        (
            &["join"],
            "the following required arguments were not provided:\n  <INVITATION>\n\nUsage: estafette-keeper network join <INVITATION>".to_owned(),
        ),
        (
            &["join", "no invitation"],
            "invalid value 'no invitation' for '<INVITATION>': the text must start with `estafette-invite-1:`".to_owned(),
        ),
        (
            &["add-host", "local", "no line"],
            "invalid value 'no line' for '<HOST_LINE>': the text must start with `estafette-host-1:`".to_owned(),
        ),
        (
            &["add-host", "9lives", &host],
            format!("invalid value '9lives' for '<NETWORK>': {NAME_RULE}"),
        ),
        (
            &["certify", "local"],
            "the following required arguments were not provided:\n  <HOST_LINE>\n\nUsage: estafette-keeper network certify <NETWORK> <HOST_LINE>".to_owned(),
        ),
        (
            &["certify", "local", &office.invitation],
            format!("invalid value {NOT_SHOWN} for '<HOST_LINE>': the text must start with `estafette-host-1:`"),
        ),
        (
            &["prepare-host", "local", "relay.example.com."],
            "invalid value 'relay.example.com.' for '<DOMAIN>': must not end in a dot: the name with and without it is one host".to_owned(),
        ),
        (
            &["prepare-host", "local", &office.owner_key],
            format!("invalid value {NOT_SHOWN} for '<DOMAIN>': must be a lowercase host name with no port or path, each label of at most 63 characters, whose relay URL https://<domain>/ is at most 128 bytes"),
        ),
        (
            &["remove-host", "local", "relay.example.com/"],
            format!("invalid value 'relay.example.com/' for '<DOMAIN>': must be the domain of a host, such as `relay.example.com`, or a host's id, {ID_IN_THE_FILE}"),
        ),
        (
            &["remove-host", "local", &"5".repeat(65)],
            format!("invalid value {NOT_SHOWN} for '<DOMAIN>': is no host's id: compare it with {ID_IN_THE_FILE}"),
        ),
        (
            &["remove-host", "local", &hexadecimal(&NO_PUBLIC_KEY)],
            format!("invalid value {NOT_SHOWN} for '<DOMAIN>': is no host's id: compare it with {ID_IN_THE_FILE}"),
        ),
        (
            &["remove-host", "local", &"b".repeat(63)],
            format!("invalid value {NOT_SHOWN} for '<DOMAIN>': is no host's id: compare it with {ID_IN_THE_FILE}"),
        ),
        (
            &["found"],
            "unrecognized subcommand 'found'\n\nUsage: estafette-keeper network [COMMAND]".to_owned(),
        ),
    ] {
        assert_not_understood(words, &error);
    }
}

/// How many digits in a row of a secret line are a part of it that may not be told.
const DIGITS_OF_A_PART: usize = 12;
/// How many characters lie between two cuts of a line.
const CUTS_APART: usize = 7;
const TERMINAL_WIDTHS: [usize; 4] = [20, 40, 60, 80];

/// The line as copies of it arrive that lost their end, each as one word, and as a terminal of each width wraps it, each part as a word of its own.
fn cut_or_wrapped(line: &str) -> Vec<Vec<&str>> {
    let (prefix, _digits) = line.split_once(':').unwrap();
    let cuts = (prefix.len()..line.len())
        .step_by(CUTS_APART)
        .skip(1)
        .map(|end| vec![line.split_at(end).0]);
    let wrapped = TERMINAL_WIDTHS.map(|width| {
        line.as_bytes()
            .chunks(width)
            .map(|part| std::str::from_utf8(part).unwrap())
            .collect()
    });
    cuts.chain(wrapped).collect()
}

/// Whether the text repeats a part of the digits of the line, in whatever case.
fn repeats_a_part_of(line: &str, text: &str) -> bool {
    let text = text.to_lowercase();
    let digits = line.rsplit(':').next().unwrap().to_lowercase();
    digits
        .as_bytes()
        .windows(DIGITS_OF_A_PART)
        .any(|part| text.contains(std::str::from_utf8(part).unwrap()))
}

#[test]
fn no_part_of_a_secret_line_typed_where_an_invitation_belongs_is_repeated() {
    let office = Office::made_elsewhere();
    let setup = line_printed(
        &Standing::Local
            .home()
            .typed(&["prepare-host", "local", DOMAIN]),
    );
    let invited = office.invitation.strip_prefix(INVITATION_PREFIX).unwrap();
    let behind_an_escape = format!("\u{1b}[0m{invited}");
    let [invitation_in_capitals, setup_in_capitals] =
        [&office.invitation, &setup].map(|line| line.to_uppercase());
    let whole = [
        &setup,
        &setup_in_capitals,
        &office.owner_key,
        &office.network.secret,
        &behind_an_escape,
        &invitation_in_capitals,
    ];
    let lines = [&setup, &office.invitation, &office.owner_key];
    let home = Standing::Nothing.home();
    for typed in whole
        .map(|line| vec![line.as_str()])
        .into_iter()
        .chain(lines.into_iter().flat_map(|line| cut_or_wrapped(line)))
    {
        let refused = home.typed(&[&["join"], &typed[..]].concat());

        let case = format!("{} words, the first of {}", typed.len(), typed[0].len());
        assert_eq!(refused.status.code(), Some(MISUSED), "{case}");
        assert_eq!(refused.stdout.len(), 0, "{case}");
        let told = told(&refused);
        for line in lines.into_iter().chain([&office.network.secret]) {
            assert!(!repeats_a_part_of(line, &told), "{case}");
        }
    }
    assert_eq!(home.paths_with_modes(), []);
}

/// The line with the blanks around it that come along where a person copies it, and with the line end alone.
fn pasted(line: &str) -> [String; 2] {
    [format!(" \t{line}\r\n"), format!("{line}\n")]
}

#[test]
fn a_line_pasted_with_blanks_around_it_does_what_the_line_alone_does() {
    let office = Office::made_elsewhere();
    let host = host_line(3, "garden");
    for (standing, words, line) in [
        (Standing::Nothing, &["join"][..], &office.invitation),
        (Standing::Local, &["add-host", "local"], &host),
        (Standing::Local, &["certify", "local"], &host),
    ] {
        for pasted in pasted(line) {
            let home = standing.home();
            let twin = home.twin();

            let by_the_line = home.typed(&[words, &[line.as_str()]].concat());
            let by_the_pasted = twin.typed(&[words, &[pasted.as_str()]].concat());

            assert!(by_the_line.status.success(), "{words:?}");
            assert!(by_the_pasted.status.success(), "{words:?}");
            assert!(by_the_pasted.stdout == by_the_line.stdout, "{words:?}");
            assert_eq!(told(&by_the_pasted), told(&by_the_line), "{words:?}");
            assert_eq!(twin.files(), home.files(), "{words:?}");
        }
    }
}

#[test]
fn each_command_tells_all_of_its_help() {
    for (words, text) in help::OF_EACH_COMMAND {
        assert_done(
            &Home::empty("typed-help"),
            words,
            text,
            "",
            NewDirectories::NoDirectory,
            &[],
        );
    }
}
