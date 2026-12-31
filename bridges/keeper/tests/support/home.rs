//! The home of a person on a machine of its own, in which a test runs the keeper and, beside it, the real estafette.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;

use estafette::cli::host_setup::RUN_PREPARED_HOST_COMMAND;
use estafette::cli::infra::RUN_INFRASTRUCTURE_COMMAND;
use estafette::crypto::KEY_LEN;
use estafette::invite::render_host_line;
use estafette::wire::{HostAddr, Version, WirePublicKey, WireRelayUrl};
use estafette_trace::Variable;
use iroh::SecretKey;

use super::bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound};
use super::files_of_a_home::{CARDS_OF_LOCAL_FROM_HOME, NETWORKS_FROM_HOME};
use super::fresh_root_for_a_socket::fresh_root_for_a_socket;
use super::remove_scratch::remove_scratch;
use super::runtime_directory::runtime_directory_beneath;
use super::started_program::programs_of_a_home::ProgramsOfAHome;

pub const KEEPER: &str = env!("CARGO_BIN_EXE_estafette-keeper");
/// The program that keeps the same files today, which cargo builds beside the keeper.
pub const ESTAFETTE_BESIDE_THE_KEEPER: &str = "estafette";
pub const NETWORK_VARIABLE: &str = Variable::Network.name();
pub const INVITATION_VARIABLE: &str = Variable::Invitation.name();
pub const CARDS_VARIABLE: &str = Variable::CardsDirectory.name();
/// The domain of the host that a test prepares.
pub const DOMAIN: &str = "relay.example.com";
/// How many characters of an invitation a careless copy takes, its prefix among them and not all of its digits.
pub const LENGTH_OF_A_CARELESS_COPY: usize = 60;
/// A line that hands a secret over, put where another thing belongs.
pub const LINE_WITH_A_SECRET: &str = "estafette-invite-1:00112233445566778899aabbccddeeff";
/// What ends each refusal that names a variable to set or to unset.
pub const STARTED_AGAIN: &str = "A server that is running already has to be started again for it.";
/// What ends the prefix of an invitation and tells its version, whose number is the first byte of the data.
const BEFORE_THE_DATA_OF_THIS_VERSION: &str = "-1:01";
const BEFORE_THE_DATA_OF_ANOTHER_VERSION: &str = "-1:02";
const PERMISSION_BITS: u32 = 0o7777;
/// The mode of a directory that nobody but its owner enters.
pub const PRIVATE_DIRECTORY_MODE: u32 = 0o700;
/// The mode of a file that nobody but its owner reads.
pub const PRIVATE_FILE_MODE: u32 = 0o600;
/// The directories that all programs of a person share, each open as the umask of whoever made it has it.
pub const DIRECTORIES_THAT_EVERY_PROGRAM_SHARES: [&str; 3] = [".config", ".local", ".local/share"];
/// How the keeper ends that is asked for a key which a living session holds.
pub const HELD_BY_A_LIVING_SESSION: i32 = 4;
/// How a doctor ends that failed a check.
pub const A_CHECK_FAILED: i32 = 3;

/// The commands of a host, which the build of estafette with a relay alone takes.
const COMMANDS_OF_A_HOST: [&str; 2] = [RUN_INFRASTRUCTURE_COMMAND, RUN_PREPARED_HOST_COMMAND];
/// The commands of a person that go from estafette to the keeper, written down since the help of estafette lists them no longer once they are gone.
const COMMANDS_THAT_GO: [&str; 3] = ["network", "create-card", "list-cards"];
/// How many words the longest command has, the program's name among them.
const WORDS_OF_A_COMMAND: usize = 3;

/// A text that holds a key or a secret, of which a failing test shows the length alone.
#[derive(PartialEq, Eq, Clone)]
pub struct Unshown(pub String);

impl fmt::Debug for Unshown {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} bytes", self.0.len())
    }
}

/// The home of a person on a machine of its own, removed when dropped.
pub struct Home {
    pub root: PathBuf,
    pub variables: Vec<(&'static str, String)>,
    /// The keeper that is asked here.
    pub keeper: PathBuf,
    /// The programs that the test started here and holds.
    pub programs: ProgramsOfAHome,
}

impl Drop for Home {
    fn drop(&mut self) {
        let none_left = self.programs.none_left();
        let removed = remove_scratch(&self.root);
        assert!(
            none_left.is_ok() || std::thread::panicking(),
            "{none_left:?}"
        );
        assert!(removed.is_ok() || std::thread::panicking(), "{removed:?}");
    }
}

impl Home {
    /// A home that holds nothing.
    pub fn empty(tag: &str) -> Self {
        let root = fresh_root_for_a_socket(&format!("ek-{tag}")).unwrap();
        Self {
            root,
            variables: Vec::new(),
            keeper: KEEPER.into(),
            programs: ProgramsOfAHome::default(),
        }
    }

    /// The program with this home and its variables as its whole environment.
    pub fn command(&self, program: &Path, arguments: &[&str]) -> Command {
        let mut command = Command::new(program);
        command
            .args(arguments)
            .env_clear()
            .env("HOME", &self.root)
            .env("XDG_RUNTIME_DIR", &self.root)
            .envs(self.variables.iter().map(|(name, value)| (name, value)));
        command
    }

    /// The keeper with the arguments, not yet started, under the umask.
    pub fn keeper_under_umask(&self, umask: &str, arguments: &[&str]) -> Command {
        let under_the_umask = format!("umask {umask}; exec \"$0\" \"$@\"");
        let before_the_arguments = ["-c", &under_the_umask, self.keeper.to_str().unwrap()];
        self.command(
            Path::new("/bin/sh"),
            &[&before_the_arguments[..], arguments].concat(),
        )
    }

    /// The output of the keeper run to its end, its standard input closed.
    pub fn keeper(&self, arguments: &[&str]) -> Output {
        let ended = self
            .command(&self.keeper, arguments)
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();
        assert_names_commands_of_the_keeper_alone(&ended);
        ended
    }

    /// This home with the variable, and no other, set for every program from here on.
    pub fn with_variable(mut self, name: &'static str, value: &str) -> Self {
        self.variables = vec![(name, value.to_owned())];
        self
    }

    /// The text without the path of this home.
    pub fn without_its_path(&self, text: &str) -> String {
        text.replace(self.root.to_str().unwrap(), "<home>")
    }

    /// Another home with the same files, the same variables and the same keeper.
    pub fn twin(&self) -> Self {
        let mut twin = Self::empty("twin");
        let copied = Command::new("cp")
            .arg("-Rp")
            .arg(self.root.join("."))
            .arg(&twin.root)
            .output_within(COMMAND_ENDS_WITHIN)
            .unwrap();
        assert!(copied.status.success(), "{copied:?}");
        twin.variables.clone_from(&self.variables);
        twin.keeper.clone_from(&self.keeper);
        twin
    }

    /// This home with the networks, each made as a person makes it.
    pub fn with_networks(self, networks: &[&str]) -> Self {
        for network in networks {
            let made = self.keeper(&["network", "create", network]);
            assert!(made.status.success(), "{made:?}");
        }
        self
    }

    /// This home with the members in the network `local`, each made as a script makes it.
    pub fn with_members(self, members: &[&str]) -> Self {
        let home = self.with_networks(&["local"]);
        for member in members {
            let made = home.keeper(&["create", member]);
            assert!(made.status.success(), "{made:?}");
        }
        home
    }

    /// The file of the network.
    pub fn network_file(&self, network: &str) -> PathBuf {
        self.root
            .join(NETWORKS_FROM_HOME)
            .join(format!("{network}.toml"))
    }

    /// The file of the owner key of the network.
    pub fn owner_key_file(&self, network: &str) -> PathBuf {
        self.network_file(network).with_extension("owner.key")
    }

    /// The file among the cards of the network `local`.
    pub fn among_the_cards(&self, file_name: &str) -> PathBuf {
        self.root.join(CARDS_OF_LOCAL_FROM_HOME).join(file_name)
    }

    /// The name and the public key of each member of the network that a card's file tells of, by name.
    pub fn members_by_their_files(&self, network: &str) -> Vec<(String, String)> {
        let cards = self
            .root
            .join(CARDS_OF_LOCAL_FROM_HOME)
            .with_file_name(network);
        let mut members: Vec<_> = fs::read_dir(cards)
            .into_iter()
            .flatten()
            .map(|entry| entry.unwrap().path())
            .filter(|file| file.extension().is_some_and(|kind| kind == "yaml"))
            .map(|card| {
                let name = card.file_stem().unwrap().to_str().unwrap().to_owned();
                (name, public_key_in(&fs::read_to_string(card).unwrap()))
            })
            .collect();
        members.sort();
        members
    }

    /// This home without the files of the network, whose members and members met stay.
    pub fn without_the_network(self, network: &str) -> Self {
        for file in [self.network_file(network), self.owner_key_file(network)] {
            fs::remove_file(file).unwrap();
        }
        self
    }

    /// What each file under this home holds, by its path.
    pub fn files(&self) -> BTreeMap<PathBuf, Unshown> {
        self.paths_with_modes()
            .into_iter()
            .map(|(path, _mode)| path)
            .filter(|path| self.root.join(path).is_file())
            .map(|path| {
                let bytes = fs::read(self.root.join(&path)).unwrap();
                (path, Unshown(String::from_utf8_lossy(&bytes).into_owned()))
            })
            .collect()
    }

    /// Every path under this home from its root, with its mode, in order, leaving out the inbox sockets of sessions.
    pub fn paths_with_modes(&self) -> Vec<(PathBuf, u32)> {
        let mut unread = vec![self.root.clone()];
        let mut paths = Vec::new();
        while let Some(directory) = unread.pop() {
            for entry in fs::read_dir(directory).unwrap() {
                let path = entry.unwrap().path();
                let facts = fs::symlink_metadata(&path).unwrap();
                if facts.file_type().is_socket() {
                    continue;
                }
                if facts.is_dir() {
                    unread.push(path.clone());
                }
                let mode = facts.permissions().mode() & PERMISSION_BITS;
                paths.push((path.strip_prefix(&self.root).unwrap().to_owned(), mode));
            }
        }
        paths.sort();
        paths
    }

    /// Requires in the case that this home, in which nothing stood, holds the network `local` for its owner alone, and nothing else but the directories that every program shares.
    #[track_caller]
    pub fn assert_holds_a_first_network_alone(&self, case: &str) {
        let mut closed_to_others = self.paths_with_modes();
        closed_to_others.retain(|(path, _mode)| {
            !DIRECTORIES_THAT_EVERY_PROGRAM_SHARES.contains(&path.to_str().unwrap())
        });
        let networks = Path::new(NETWORKS_FROM_HOME);
        let files = ["local.owner.key", "local.toml"].map(|file| networks.join(file));
        let mut expected: Vec<_> = directories_of_both_programs()
            .into_iter()
            .chain([networks.to_owned()])
            .map(|directory| (directory, PRIVATE_DIRECTORY_MODE))
            .chain(files.map(|file| (file, PRIVATE_FILE_MODE)))
            .collect();
        expected.sort();
        assert_eq!(closed_to_others, expected, "{case}");
    }
}

/// The directories that both programs make for their owner alone, from the home: those of the configuration, of the data, and of the sockets and locks.
pub fn directories_of_both_programs() -> [PathBuf; 3] {
    [
        PathBuf::from(".config/estafette"),
        PathBuf::from(".local/share/estafette"),
        runtime_directory_beneath(Path::new("")),
    ]
}

/// The public key that the text of a card's file tells.
pub fn public_key_in(card: &str) -> String {
    card.lines()
        .find_map(|line| line.strip_prefix("public_key: "))
        .unwrap()
        .to_owned()
}

/// The address line that the host of the seed prints, at the relay.
pub fn host_line(seed: u8, relay: &str) -> String {
    render_host_line(&HostAddr {
        v: Version::CURRENT,
        id: WirePublicKey::from(SecretKey::from_bytes(&[seed; KEY_LEN]).public()),
        relay: WireRelayUrl::try_from(format!("https://{relay}.example/")).unwrap(),
    })
    .unwrap()
}

/// The commands of each program as its own help lists them, and those of estafette that its help may list no longer.
pub struct CommandsTaken {
    pub keeper: Vec<String>,
    keeper_after_network: Vec<String>,
    pub estafette: Vec<String>,
}

impl CommandsTaken {
    /// The commands as this build of the two programs takes them, beside those that go and those of a host, which a build without a relay lacks.
    fn of_both_programs() -> Self {
        let keeper = Path::new(KEEPER);
        Self {
            keeper: commands_in_the_help_of(keeper, &["--help"]),
            keeper_after_network: commands_in_the_help_of(keeper, &["network", "--help"]),
            estafette: commands_in_the_help_of(&estafette_program(), &["--help"])
                .into_iter()
                .chain(COMMANDS_OF_A_HOST.map(str::to_owned))
                .chain(COMMANDS_THAT_GO.map(str::to_owned))
                .collect(),
        }
    }

    /// The first command that the text names and the keeper does not take, with the words beside it.
    fn first_strange_one_in(&self, text: &str) -> Option<String> {
        let words: Vec<&str> = text
            .split(|character: char| {
                !(character.is_ascii_alphanumeric() || "-_=<>[]".contains(character))
            })
            .filter(|word| !word.is_empty())
            .collect();
        let is_in = |commands: &[String], word: &str| commands.iter().any(|known| known == word);
        let may_be_a_command =
            |word: &str| word.starts_with(|first: char| first.is_ascii_lowercase());
        (0..words.len())
            .filter_map(|start| words.get(start..))
            .find(|named| match named {
                ["estafette", command, ..] => is_in(&self.estafette, command),
                ["estafette-keeper", "network", command, ..] => {
                    may_be_a_command(command) && !is_in(&self.keeper_after_network, command)
                }
                ["estafette-keeper", command, ..] => {
                    may_be_a_command(command) && !is_in(&self.keeper, command)
                }
                [word, ..] => {
                    word.contains('-') && is_in(&self.estafette, word) && !is_in(&self.keeper, word)
                }
                [] => false,
            })
            .map(|named| {
                named
                    .iter()
                    .take(WORDS_OF_A_COMMAND)
                    .copied()
                    .collect::<Vec<_>>()
                    .join(" ")
            })
    }
}

/// The invitation as another version of estafette would print it.
pub fn of_another_version(invitation: &str) -> String {
    let changed = invitation.replacen(
        BEFORE_THE_DATA_OF_THIS_VERSION,
        BEFORE_THE_DATA_OF_ANOTHER_VERSION,
        1,
    );
    assert!(
        changed != invitation,
        "the invitation does not tell this version by {BEFORE_THE_DATA_OF_THIS_VERSION}"
    );
    changed
}

/// The commands that the help lists, by their names.
fn commands_in_the_help_of(program: &Path, asking_for_help: &[&str]) -> Vec<String> {
    let help = Command::new(program)
        .args(asking_for_help)
        .env_clear()
        .output_within(COMMAND_ENDS_WITHIN)
        .unwrap();
    let commands: Vec<String> = String::from_utf8(help.stdout)
        .unwrap()
        .lines()
        .skip_while(|line| *line != "Commands:")
        .skip(1)
        .take_while(|line| !line.is_empty())
        .filter_map(|line| line.split_whitespace().next())
        .map(str::to_owned)
        .collect();
    assert!(!commands.is_empty(), "{program:?} lists no command");
    commands
}

/// The commands of the two programs, asked of them once.
pub fn commands_taken() -> &'static CommandsTaken {
    static TAKEN: OnceLock<CommandsTaken> = OnceLock::new();
    TAKEN.get_or_init(CommandsTaken::of_both_programs)
}

/// Requires that every command which the keeper names, on either stream, is one that its own command line takes.
pub fn assert_names_commands_of_the_keeper_alone(ended: &Output) {
    let taken = commands_taken();
    for stream in [&ended.stdout, &ended.stderr] {
        let strange = taken.first_strange_one_in(&String::from_utf8_lossy(stream));
        assert_eq!(strange, None, "the keeper names a command it does not take");
    }
}

/// The real estafette, which must be built already.
pub fn estafette_program() -> PathBuf {
    let program = Path::new(KEEPER).with_file_name(ESTAFETTE_BESIDE_THE_KEEPER);
    assert!(
        program.is_file(),
        "{} is not built: run `cargo build -p estafette` first",
        program.display()
    );
    program
}
