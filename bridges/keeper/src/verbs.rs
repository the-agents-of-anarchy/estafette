//! The verbs by which the keeper hands out what it keeps: each is judged by its words, then answered on the output it is given.

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::SystemTime;

use clap::Subcommand;
use estafette::argument_shown::typed_word_shown;
use estafette::clock::RuntimeClock;
use estafette::dirs::OperatingSystemFilesystem;
use estafette::event::{ErrorCode, ExitStatus};
use estafette::handle::{Handle, LOCAL_NETWORK};
use estafette::keys::{HEX_CHARS_PER_KEY, render_public_key};
use estafette::mcp::NAME_ARGUMENT;
use estafette::network_told::{NetworkTold, text_that_names};
use estafette::session_keys::HandedKey;
use estafette::shown_card::{LONGEST_KEPT_LINE_BYTES, MOST_MEMBERS_REMEMBERED};
use iroh::PublicKey;
use tokio::runtime::Runtime;

use crate::cards::SeedSource;
use crate::doctor::run_on_what_the_keeper_keeps;
use crate::free_directory::Locking;
use crate::in_the_way::FileTextReader;
use crate::kept_directories::KeptDirectories;
use crate::kept_here::{NetworkFound, NetworkNamed, WorkedOn, network_found};
use crate::members::Members;
use crate::met::LinesRead;
use crate::network_commands::NetworkToServeError;
use crate::network_file::{
    LEARNED_HOST_EXPIRY_DAYS, NetworkFileError, network_in_text, require_keys_are_keys, why_unread,
};
use crate::place::{
    PlaceForAMember, cards_seen_alone, first_network, keep_cards, keep_network, members_of,
};
use crate::refusal::{Reader, Refusal};

/// What a refusal of the text to keep names in place of a file.
const THE_TEXT_HANDED: &str = "the text on the standard input";
const LINE_END: &str = "\n";

/// What the keeper is asked for on its command line, but for what begins with the word `network`.
#[derive(Subcommand)]
pub enum Verb {
    #[command(about = key_about("Print the key of a member kept here"))]
    Key {
        /// The member's name
        name: String,
    },
    #[command(about = key_about("Make a new member and print its key"))]
    NewKey {
        /// The new member's name
        name: String,
    },
    #[command(about = keep_network_about())]
    KeepNetwork,
    /// Print the public key of each member kept here, one a line, leaving out every card that cannot be used
    Members,
    /// Print the line kept of each member met, a JSON object with its card as the member sent it, the one heard last first
    Cards,
    #[command(about = keep_cards_about())]
    KeepCards,
    /// List the members kept here, one a line: the name and the public key, separated by a tab; a card that cannot be used is passed over, and standard error tells what is wrong with it and what to do
    List,
    /// Make a new member and print its public key alone, holding nothing; a key kept without its card gets its card
    Create {
        /// The new member's name
        name: String,
        /// Further names, which are refused, since a member has one
        #[arg(hide = true)]
        further_names: Vec<String>,
    },
    /// Check every file kept of the network, whether or not its own stands: that one, each card and each key, the owner key, the list of the hosts taken out and the members met, then, where a network is here, handed over or named in `ESTAFETTE_NETWORK`, the relays and the other members as `run doctor` does; print one line per check, and exit 3 when any check fails
    Doctor,
}

/// What the help says of a verb that begins so and hands a key out.
fn key_about(beginning: &str) -> String {
    format!(
        "{beginning}, {} on one line, and hold it from every other session until the standard input closes",
        HandedKey::text_in_words()
    )
}

/// What the help says of `keep-network`.
fn keep_network_about() -> String {
    format!(
        "Merge the text that `network` prints, read from the standard input with or without its first line, with the file kept here, or write it as `{LOCAL_NETWORK}` where no network is here and none is named: the newer record of each host decides, a host that a person added stays, and one that a session learned goes once nobody has heard it for {LEARNED_HOST_EXPIRY_DAYS} days; one that a person took out stays out at the domain it had; a text of another network is refused, and one that would leave the network none but hosts taken out"
    )
}

/// What the help says of `keep-cards`.
fn keep_cards_about() -> String {
    format!(
        "Keep the lines of members met, read from the standard input in the form that `cards` prints, beside those kept here: of two lines with one `key` the one with the later `heard_at` stays, and at the most {MOST_MEMBERS_REMEMBERED} lines, those with the latest `heard_at`; a line that is not {} is passed over, and counted on standard error",
        a_line_that_is_kept()
    )
}

/// What a line must be to be kept, in the words of the help and of the count of lines passed over.
fn a_line_that_is_kept() -> String {
    format!(
        "a JSON object of at most {LONGEST_KEPT_LINE_BYTES} bytes with a `key` of {HEX_CHARS_PER_KEY} hexadecimal digits and a whole number `heard_at`"
    )
}

/// What the keeper is asked for, once every word of it is judged, but for a command about a network that a person types.
pub enum Errand {
    /// Tells of the network whether or not it is here.
    Doctor,
    /// Is refused where the variable names a network that is not here.
    Work(Work),
}

/// What a verb does on the network it works on.
pub enum Work {
    Key(Handle),
    NewKey(Handle),
    Network,
    KeepNetwork(NetworkTold),
    Members,
    Cards,
    KeepCards(LinesRead),
    List,
    Create(Handle),
}

impl Verb {
    /// Who reads why this verb is not answered, whoever asks for a key under what no member can be named being told as anybody.
    pub fn reader(&self) -> Reader {
        match self {
            Self::Key { name } | Self::NewKey { name } => {
                name.parse().map_or(Reader::WhoeverAsked, Reader::AgentOf)
            }
            Self::KeepNetwork
            | Self::Members
            | Self::Cards
            | Self::KeepCards
            | Self::List
            | Self::Doctor => Reader::WhoeverAsked,
            Self::Create { .. } => Reader::WhoeverHasItMended,
        }
    }

    /// The errand of the verb, its name being one that a member can have and the text on the input that of a network or, for `keep-cards`, whatever lines it holds.
    pub fn judged(&self, input: &mut impl Read) -> Result<Errand, Refusal> {
        Ok(Errand::Work(match self {
            Self::Doctor => return Ok(Errand::Doctor),
            Self::Key { name } => Work::Key(member_named(name)?),
            Self::NewKey { name } => Work::NewKey(member_named(name)?),
            Self::KeepNetwork => {
                let handed = Path::new(THE_TEXT_HANDED);
                let text = io::read_to_string(input).map_err(|source| NetworkFileError::Read {
                    path: handed.to_owned(),
                    source,
                })?;
                let told = NetworkTold::of_text(handed, &text)?;
                require_keys_are_keys(handed, &told.config)?;
                Work::KeepNetwork(told)
            }
            Self::Members => Work::Members,
            Self::Cards => Work::Cards,
            Self::KeepCards => {
                let mut lines = Vec::new();
                input
                    .read_to_end(&mut lines)
                    .map_err(Refusal::CardsNotHanded)?;
                Work::KeepCards(LinesRead::of(&lines))
            }
            Self::List => Work::List,
            Self::Create {
                name,
                further_names,
            } => {
                let member = member_named(name)?;
                if !further_names.is_empty() {
                    return Err(Refusal::SeveralNamesOfAMember(member));
                }
                Work::Create(member)
            }
        }))
    }
}

/// What the verbs work with, made at the edge of the program.
pub struct Machine {
    pub filesystem: OperatingSystemFilesystem,
    /// Opens a file to read its bytes.
    pub open: fn(&Path) -> io::Result<File>,
    /// Writes the text whole in the place of a file, private to its owner.
    pub replace_whole: fn(&Path, &str) -> io::Result<()>,
    pub locking: Locking,
    /// Where everything is kept, whether or not it stands.
    pub directories: KeptDirectories,
    /// Who names the network.
    pub named: NetworkNamed,
    pub fill_seed: SeedSource,
    pub wall_clock: fn() -> SystemTime,
    pub clock: RuntimeClock,
    /// What the clock runs on.
    pub runtime: Runtime,
}

impl Machine {
    /// Looks for the network to work on, which is done once.
    pub fn network_found(&self) -> Result<NetworkFound, NetworkToServeError> {
        network_found(&self.named, &self.directories, &self.filesystem)
    }
}

/// What the keeper has done of an errand that it did not refuse.
pub enum Answered {
    /// All that was asked.
    Whole,
    /// The checks of the files kept, beside which the members and the relays are still to be looked at.
    FilesChecked {
        status: ExitStatus,
        /// Whether the network that was checked is one that is here or that the variable or an invitation names, not the one still to be made.
        a_network_is_settled: bool,
    },
}

/// Answers the errand on the output, a key being held until the input closes, tells on the diagnostics of lines passed over, and says what it has done.
pub fn answer(
    errand: &Errand,
    machine: &Machine,
    input: &mut impl Read,
    output: &mut impl Write,
    diagnostics: &mut impl Write,
) -> Result<Answered, Refusal> {
    let found = machine.network_found()?;
    match errand {
        Errand::Doctor => checked(&found, machine, output),
        Errand::Work(work) => {
            let worked_on = found.required()?;
            do_work(work, worked_on, machine, input, output, diagnostics)?;
            Ok(Answered::Whole)
        }
    }
}

/// Does the work on the network, whatever is written being written in the place that `place` has for it.
fn do_work(
    work: &Work,
    worked_on: WorkedOn,
    machine: &Machine,
    input: &mut impl Read,
    output: &mut impl Write,
    diagnostics: &mut impl Write,
) -> Result<(), Refusal> {
    match work {
        Work::Key(name) => {
            let members = members_of(worked_on.network(), machine);
            hand_out(name, &members, machine, input, output)
        }
        Work::NewKey(name) => {
            let (_public_key, members) = PlaceForAMember::on(&worked_on, name, machine)?.made()?;
            hand_out(name, &members, machine, input, output)
        }
        Work::Network => print(&network_text(worked_on, machine)?, output),
        Work::KeepNetwork(handed) => keep_network(worked_on, handed, machine),
        Work::Members => {
            let members = members_of(worked_on.network(), machine);
            print(&public_keys(&members)?, output)
        }
        Work::Cards => {
            let file = machine.directories.met_members_file(&worked_on.network());
            let kept = lines_kept_in(&file, machine.open)?;
            print(&kept.members.text(), output)?;
            tell_of_lines_passed_over(kept.passed_over, diagnostics);
            Ok(())
        }
        Work::KeepCards(handed) => {
            keep_cards(&worked_on.network(), &handed.members, machine)?;
            tell_of_lines_passed_over(handed.passed_over, diagnostics);
            Ok(())
        }
        Work::List => {
            let listed = members_of(worked_on.network(), machine)
                .listing()
                .map_err(Refusal::MembersUnreadable)?;
            print(&listed.lines, output)?;
            drop(diagnostics.write_all(listed.passed_over.as_bytes()));
            Ok(())
        }
        Work::Create(name) => {
            let (public_key, _members) = PlaceForAMember::on(&worked_on, name, machine)?.made()?;
            print(&public_key_line(&public_key), output)
        }
    }
}

/// Prints a line for each check of the files of the network, whether or not it is here, and says whether any failed.
fn checked(
    found: &NetworkFound,
    machine: &Machine,
    output: &mut impl Write,
) -> Result<Answered, Refusal> {
    let checking = run_on_what_the_keeper_keeps(
        &machine.named,
        cards_seen_alone(found, machine),
        || first_network::require_can_be_made(machine),
        &machine.directories,
        &machine.filesystem,
        &machine.clock,
        output,
    );
    let status = machine
        .runtime
        .block_on(checking)
        .map_err(Refusal::ChecksUnprinted)?;
    output.flush().map_err(Refusal::OutputLost)?;
    Ok(Answered::FilesChecked {
        status,
        a_network_is_settled: match found {
            NetworkFound::ToWorkOn(WorkedOn::NoneYet) => false,
            NetworkFound::ToWorkOn(WorkedOn::Standing(_) | WorkedOn::InvitedOnly(_))
            | NetworkFound::NamedAndMissing { .. } => true,
        },
    })
}

/// The name of a member as it stands on the command line.
fn member_named(name: &str) -> Result<Handle, Refusal> {
    name.parse().map_err(|rule| {
        Refusal::MemberMisnamed(ErrorCode::ArgumentNotAName {
            argument: NAME_ARGUMENT,
            value: typed_word_shown(name).to_owned(),
            rule,
        })
    })
}

/// Prints the key that the members' files keep under the name, and holds it until the input closes.
fn hand_out(
    name: &Handle,
    members: &Members,
    machine: &Machine,
    input: &mut impl Read,
    output: &mut impl Write,
) -> Result<(), Refusal> {
    let held = members.held_key(name, &machine.clock, &machine.runtime)?;
    let key = HandedKey::of(held.secret_key().clone());
    print(&format!("{}{LINE_END}", key.text()), output)?;
    await_close(input)
}

/// What the file of the members met tells, no line where it does not stand.
pub fn lines_kept_in(
    file: &Path,
    open: fn(&Path) -> io::Result<File>,
) -> Result<LinesRead, Refusal> {
    let mut lines = Vec::new();
    match open(file).and_then(|mut opened| opened.read_to_end(&mut lines)) {
        Ok(_bytes) => Ok(LinesRead::of(&lines)),
        Err(source) if source.kind() == io::ErrorKind::NotFound => Ok(LinesRead::of(&[])),
        Err(source) => Err(Refusal::CardsUnread {
            path: file.to_owned(),
            source,
        }),
    }
}

/// Tells how many lines were passed over and what a line must be, where any was.
fn tell_of_lines_passed_over(passed_over: usize, diagnostics: &mut impl Write) {
    if passed_over > 0 {
        drop(writeln!(
            diagnostics,
            "Lines passed over: {passed_over}. A line is kept where it is {}.",
            a_line_that_is_kept()
        ));
    }
}

/// The public key of each of the members, one a line.
fn public_keys(members: &Members) -> Result<String, Refusal> {
    let keys = members.public_keys().map_err(Refusal::MembersUnreadable)?;
    Ok(keys.iter().map(public_key_line).collect())
}

/// The public key as a line.
fn public_key_line(key: &PublicKey) -> String {
    render_public_key(key) + LINE_END
}

/// Reads the input to its close, whatever comes on it.
fn await_close(input: &mut impl Read) -> Result<(), Refusal> {
    io::copy(input, &mut io::sink())
        .map(drop)
        .map_err(Refusal::InputLost)
}

/// Writes the text out at once.
fn print(text: &str, output: &mut impl Write) -> Result<(), Refusal> {
    output
        .write_all(text.as_bytes())
        .and_then(|()| output.flush())
        .map_err(Refusal::OutputLost)
}

/// The text of the network's file after a line with its name, `local` being made where none is here, refused where it is no network's and where an invitation alone names the network.
fn network_text(worked_on: WorkedOn, machine: &Machine) -> Result<String, Refusal> {
    match worked_on {
        WorkedOn::Standing(network) => text_of_network(&network, machine),
        WorkedOn::InvitedOnly(invited) => Err(Refusal::InvitedAndNotHere(invited)),
        WorkedOn::NoneYet => first_network::told(machine),
    }
}

/// The text of the file of the network, which stands here, after a line with its name.
pub fn text_of_network(network: &Handle, machine: &Machine) -> Result<String, Refusal> {
    let file = machine.directories.network_config_file(network);
    let text = machine
        .filesystem
        .read_text(&file)
        .map_err(|source| why_unread(&file, source, &machine.filesystem))?;
    network_in_text(&file, &text)?;
    Ok(text_that_names(network, &text))
}
