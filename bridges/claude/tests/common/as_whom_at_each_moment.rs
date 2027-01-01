use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use serde_json::{Value, json};

use super::a_new_line_to_the_same_network::{InvitationLine, X, X_ANEW, Y};
use super::{
    AN_INVITATION, ANOTHERS_NAME, BRIDGE_PROGRAM, Beside, CLEARED_SESSION,
    DIGEST_OF_THE_MEMBER_KEY, ESTAFETTE_PROGRAM, ESTAFETTE_THAT_TELLS_ITS_NETWORK,
    INVITATION_VARIABLE, JOIN_TOOL, KEEPER_PROGRAM, KEEPER_THAT_TELLS_IT_WAS_ASKED,
    NETWORKS_OF_INVITATIONS_FILE, NEW_SESSION, OTHER_SESSION, OWN_NAME, PluginMachine,
    REFUSAL_OF_A_NAME, REFUSED_SINCE_TWO_ARE_NAMED, SAID_BY_A_WAITING_SERVER, SESSION,
    SESSION_START, SHIPPED_PLUGIN_HOOKS, SHOWN_AND_ANSWERED, TOLD_HOW_TO_ANSWER_WHAT_INBOX_GIVES,
    TOLD_THAT_THE_CONVERSATION_GOES_ON, TOLD_WHAT_A_COMPACTION_LOST, TOOL_SUCCEEDED, Variable,
    fields_of_an_answered_join, install_program, member_key, said_by_a_member,
    said_by_a_refused_server, said_by_a_server_that_asks_for, shipped_hooks, told_by,
    told_of_a_conversation_of_another_key, told_of_a_conversation_without_a_handed_key,
    told_that_the_server_is_anothers, told_to_join_as,
};

const TABLE: &str = include_str!("as-whom-at-each-moment.md");
const ANY: &str = "any";
const NONE: &str = "none";
const NOT_WALKED: &str = "not walked";
const NOBODY: &str = "nobody";
const NOTHING: &str = "nothing";
const JOINED: &str = "joined";
const STAYS: &str = "stays";

const TEAM: &str = "team";
const WORK: &str = "work";
/// The network of the invitation X where the page knows it by no name.
const INVITED: &str = "invited";
/// What a server says that left its network to a later session of its key.
const LEFT_TO_A_LATER_SESSION: &str = "This key is in use by a session that joined after this one, so this one has left the network. If that session is not you, tell your user. Once it has ended, this session can join again when its estafette server is started anew.";
/// What a server says that was given no name and is kept out of every network.
const REFUSED_WHOLE: &str =
    "This session did not join: the invitation is to another network than the one named beside it.";
/// The file in the home directory that holds what the server says, whichever process it is.
const SAID_FILE: &str = "said-by-the-server";
const BRIDGE_THAT_TELLS_WHAT_THE_SERVER_SAYS: &str =
    "#!/bin/sh\n[ \"$1\" != whose ] || exec /bin/cat \"$HOME/said-by-the-server\"\n";

/// A column of the table with every value that it takes, each by its name there.
macro_rules! column {
    ($(#[$meaning:meta])* $column:ident { $($value:ident = $name:literal,)+ }) => {
        $(#[$meaning])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum $column {
            $($value,)+
        }

        impl $column {
            const ALL: &[Self] = &[$(Self::$value,)+];

            const fn name(self) -> &'static str {
                match self {
                    $(Self::$value => $name,)+
                }
            }
        }
    };
}

column! {
    /// What is kept beside the key that a member joined by.
    Held {
        Name = "a name",
        NameInTeam = "a name in team",
        NameByAnInvitation = "a name by X",
        NameInTeamByAnInvitation = "a name in team by X",
    }
}

column! {
    /// By which key it was kept, beside the one at hand.
    KeptBy {
        NoKey = "without a key",
        TheKeyAtHand = "by the key at hand",
        AnotherKey = "by another key",
        NoKeyBeforeOneCame = "before a key came",
    }
}

/// What is kept of the session as its moment comes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kept {
    Nothing,
    AName { held: Held, by: KeptBy },
}

column! {
    /// What the environment of the person says of the network to serve.
    Person {
        SaysNothing = "nothing",
        NamesTeam = "team",
        NamesWork = "work",
        Invites = "X",
        InvitesAnew = "X anew",
        InvitesElsewhere = "Y",
        NamesTeamAndInvites = "team by X",
        NamesTeamAndInvitesAnew = "team by X anew",
        NamesTeamAndInvitesElsewhere = "team by Y",
        NamesWorkAndInvites = "work by X",
        NamesWorkAndInvitesAnew = "work by X anew",
        NamesWorkAndInvitesElsewhere = "work by Y",
    }
}

column! {
    /// Whose the server is by what the plugin noted of it.
    Server {
        ItsOwn = "own",
        Unnamed = "unnamed",
        Annas = "anna's",
        Bens = "ben's",
        JoinedBeforeTheEntry = "joined before the entry",
    }
}

column! {
    Says {
        Mute = "mute",
        Waits = "waits",
        WaitsAgain = "waits again",
        Asks = "asks",
        Refused = "refused",
        JoinedAsAnna = "anna",
        JoinedAsBen = "ben",
    }
}

column! {
    /// Which network the server says it is in, beside the one that was kept.
    Network {
        Kept = "kept",
        Another = "another",
        Unsaid = "unsaid",
    }
}

column! {
    Moment {
        Start = "start",
        Switch = "switch",
        Clear = "clear",
        ClearUnnoted = "clear unnoted",
        Compaction = "compaction",
        Leave = "leave",
        Join = "join",
        Fork = "fork",
        ForkUnnoted = "fork unnoted",
    }
}

impl Kept {
    /// Every kind of member that is kept, and nothing.
    fn all() -> impl Iterator<Item = Self> {
        let names = Held::ALL
            .iter()
            .flat_map(|&held| KeptBy::ALL.iter().map(move |&by| Self::AName { held, by }));
        std::iter::once(Self::Nothing).chain(names)
    }

    fn name(self) -> String {
        match self {
            Self::Nothing => NOTHING.to_owned(),
            Self::AName { held, by } => format!("{} {}", held.name(), by.name()),
        }
    }

    /// The file that the plugin of the session's last Claude Code left of it.
    fn record(self) -> Option<String> {
        let Self::AName { held, by } = self else {
            return None;
        };
        let key_mark = match by {
            KeptBy::NoKey | KeptBy::NoKeyBeforeOneCame => None,
            KeptBy::TheKeyAtHand => Some(DIGEST_OF_THE_MEMBER_KEY),
            KeptBy::AnotherKey => Some("of-another"),
        };
        let (network, invitation) = match held {
            Held::Name => (None, None),
            Held::NameInTeam => (Some(TEAM), None),
            Held::NameByAnInvitation => (None, Some(X)),
            Held::NameInTeamByAnInvitation => (Some(TEAM), Some(X)),
        };
        Some(record_of(OWN_NAME, key_mark, network, invitation))
    }

    /// The digest of the key that was handed to this Claude Code.
    const fn digest_of_the_key_at_hand(self) -> Option<&'static str> {
        match self {
            Self::AName {
                by: KeptBy::TheKeyAtHand | KeptBy::NoKeyBeforeOneCame,
                ..
            } => Some(DIGEST_OF_THE_MEMBER_KEY),
            Self::Nothing
            | Self::AName {
                by: KeptBy::NoKey | KeptBy::AnotherKey,
                ..
            } => None,
        }
    }

    /// Where the invitation X leads, and X anew with it: to the network of the name that is kept by it, else to the one that the person names beside it, else to one that no other text names.
    const fn network_of_the_invitation_x(self, person: Person) -> &'static str {
        match self {
            Self::AName {
                held: Held::NameInTeamByAnInvitation,
                ..
            } => TEAM,
            Self::Nothing
            | Self::AName {
                held: Held::Name | Held::NameInTeam | Held::NameByAnInvitation,
                ..
            } => match person {
                Person::NamesTeamAndInvites | Person::NamesTeamAndInvitesAnew => TEAM,
                Person::NamesWorkAndInvites | Person::NamesWorkAndInvitesAnew => WORK,
                Person::SaysNothing
                | Person::NamesTeam
                | Person::NamesWork
                | Person::Invites
                | Person::InvitesAnew
                | Person::InvitesElsewhere
                | Person::NamesTeamAndInvitesElsewhere
                | Person::NamesWorkAndInvitesElsewhere => INVITED,
            },
        }
    }

    /// The network to which the way back leads that a member is told whom the person leads elsewhere.
    const fn network_of_the_way_back(self) -> &'static str {
        if self.names_the_network() {
            TEAM
        } else {
            INVITED
        }
    }

    const fn came_by_an_invitation(self) -> bool {
        match self {
            Self::AName {
                held: Held::NameByAnInvitation | Held::NameInTeamByAnInvitation,
                ..
            } => true,
            Self::Nothing
            | Self::AName {
                held: Held::Name | Held::NameInTeam,
                ..
            } => false,
        }
    }

    const fn names_the_network(self) -> bool {
        match self {
            Self::AName {
                held: Held::NameInTeam | Held::NameInTeamByAnInvitation,
                ..
            } => true,
            Self::Nothing
            | Self::AName {
                held: Held::Name | Held::NameByAnInvitation,
                ..
            } => false,
        }
    }
}

impl Person {
    const fn network_named(self) -> Option<&'static str> {
        match self {
            Self::NamesTeam
            | Self::NamesTeamAndInvites
            | Self::NamesTeamAndInvitesAnew
            | Self::NamesTeamAndInvitesElsewhere => Some(TEAM),
            Self::NamesWork
            | Self::NamesWorkAndInvites
            | Self::NamesWorkAndInvitesAnew
            | Self::NamesWorkAndInvitesElsewhere => Some(WORK),
            Self::SaysNothing | Self::Invites | Self::InvitesAnew | Self::InvitesElsewhere => None,
        }
    }

    /// The network that the person names where no invitation stands beside it.
    fn network_named_alone(self) -> Option<&'static str> {
        self.network_named().filter(|_| self.invitation().is_none())
    }

    /// Where the invitation Y leads: to the network that the person names beside it, else to another than the kept one.
    fn network_of_the_invitation_y(self) -> &'static str {
        self.network_named().unwrap_or(WORK)
    }

    /// The network of the invitation that the person's environment holds.
    fn network_of_the_invitation(self, kept: Kept) -> Option<&'static str> {
        match self {
            Self::Invites
            | Self::InvitesAnew
            | Self::NamesTeamAndInvites
            | Self::NamesTeamAndInvitesAnew
            | Self::NamesWorkAndInvites
            | Self::NamesWorkAndInvitesAnew => Some(kept.network_of_the_invitation_x(self)),
            Self::InvitesElsewhere
            | Self::NamesTeamAndInvitesElsewhere
            | Self::NamesWorkAndInvitesElsewhere => Some(self.network_of_the_invitation_y()),
            Self::SaysNothing | Self::NamesTeam | Self::NamesWork => None,
        }
    }

    /// The one network that the person's environment names by a variable or an invitation or both, none where it names none, and refused as by a server where it names two.
    fn network_to_serve(self, kept: Kept) -> Result<Option<&'static str>, &'static str> {
        match (self.network_named(), self.network_of_the_invitation(kept)) {
            (Some(named), Some(invited)) if named != invited => Err(REFUSED_SINCE_TWO_ARE_NAMED),
            (named, invited) => Ok(named.or(invited)),
        }
    }

    /// The invitation that the person's environment holds.
    const fn invitation(self) -> Option<InvitationLine> {
        match self {
            Self::Invites | Self::NamesTeamAndInvites | Self::NamesWorkAndInvites => Some(X),
            Self::InvitesAnew | Self::NamesTeamAndInvitesAnew | Self::NamesWorkAndInvitesAnew => {
                Some(X_ANEW)
            }
            Self::InvitesElsewhere
            | Self::NamesTeamAndInvitesElsewhere
            | Self::NamesWorkAndInvitesElsewhere => Some(Y),
            Self::SaysNothing | Self::NamesTeam | Self::NamesWork => None,
        }
    }

    fn variables(self) -> impl Iterator<Item = (&'static str, &'static str)> {
        let network = self
            .network_named()
            .map(|network| (Variable::Network.name(), network));
        let invitation = self
            .invitation()
            .map(|invitation| (INVITATION_VARIABLE, invitation.text));
        network.into_iter().chain(invitation)
    }
}

impl Server {
    /// The name that the server was given or took by a `join`, where one was noted of it.
    fn name_noted(self, given: &str) -> Option<&'static str> {
        match self {
            Self::ItsOwn => (given != NOBODY).then_some(OWN_NAME),
            Self::Unnamed | Self::JoinedBeforeTheEntry => None,
            Self::Annas => Some(OWN_NAME),
            Self::Bens => Some(ANOTHERS_NAME),
        }
    }
}

/// What the plugin keeps of a member, a line for each thing, beside a program that tells the mark of a network.
fn record_of(
    name: &str,
    key_mark: Option<&str>,
    network: Option<&str>,
    invitation: Option<InvitationLine>,
) -> String {
    let line = |beginning: &str, held: Option<&str>| {
        held.map_or_else(String::new, |held| format!("{beginning}{held}\n"))
    };
    format!("{name}\n")
        + &line("key-", key_mark)
        + &line("network-", network)
        + &line("invitation-", invitation.map(|line| line.digest))
        + &line("mark-", invitation.map(|line| line.mark_of_its_network))
}

/// The rows of every table of the page whose first column has that heading.
fn rows_under<const COLUMNS: usize>(first_heading: &str) -> Vec<[&'static str; COLUMNS]> {
    let mut rows = Vec::new();
    let mut heading = None;
    for line in TABLE.lines() {
        let Some(row) = line.strip_prefix("| ") else {
            if !line.starts_with('|') {
                heading = None;
            }
            continue;
        };
        let values: Vec<&str> = row
            .trim_end_matches('|')
            .split('|')
            .map(str::trim)
            .collect();
        if heading.is_none() {
            heading = values.first().copied();
        } else if heading == Some(first_heading) {
            rows.push(values.try_into().unwrap());
        }
    }
    rows
}

/// Whether a row takes the value by what stands in its column.
fn takes(column: &str, value: &str) -> bool {
    column == ANY || column.split(',').any(|taken| taken.trim() == value)
}

/// What the page says of a session by what is kept of it and what the person says.
#[derive(Clone, Debug)]
struct Standing {
    name: &'static str,
    given: &'static str,
    network_unsaid: Option<&'static str>,
    networks_of_its_own: Vec<Network>,
    networks_of_anothers: Vec<Network>,
}

/// What makes each standing, by the names of what is kept and of what the person says.
static STANDINGS: LazyLock<BTreeMap<(String, &'static str), Standing>> = LazyLock::new(|| {
    let mut standings = BTreeMap::new();
    for [kept, person, name, given, network_unsaid, own, anothers] in rows_under("kept") {
        for kept in kept.split(", ") {
            for person in person.split(", ") {
                let standing = Standing {
                    name,
                    given,
                    network_unsaid: (network_unsaid != NONE).then_some(network_unsaid),
                    networks_of_its_own: networks_in(own),
                    networks_of_anothers: networks_in(anothers),
                };
                let earlier = standings.insert((kept.to_owned(), person), standing);
                assert!(earlier.is_none(), "{kept}, {person} stands twice");
            }
        }
    }
    standings
});

/// The rows of what is told and written, in the order of the page.
static ROWS: LazyLock<Vec<[&'static str; 7]>> = LazyLock::new(|| rows_under("standing"));

fn networks_in(column: &str) -> Vec<Network> {
    Network::ALL
        .iter()
        .copied()
        .filter(|network| takes(column, network.name()))
        .collect()
}

impl Standing {
    fn of(kept: Kept, person: Person) -> &'static Self {
        &STANDINGS[&(kept.name(), person.name())]
    }

    /// Whether a server of the session can be in a network, which one beside a keeper that refuses both the network and the invitation that the person names is not.
    const fn can_be_in_a_network(&self) -> bool {
        !self.networks_of_its_own.is_empty()
    }

    /// Each network that a server is walked with as it says so, by what the page says of one that names none.
    fn networks_said(&self, server: Server, says: Says) -> Vec<Network> {
        let known = self.networks_of(server);
        match (says, server) {
            (Says::Mute | Says::Waits, _) => vec![Network::Unsaid],
            (Says::WaitsAgain | Says::JoinedAsAnna | Says::JoinedAsBen, _)
            | (Says::Refused, Server::JoinedBeforeTheEntry) => known.to_vec(),
            (Says::Asks, _) if !self.can_be_in_a_network() => Vec::new(),
            (Says::Asks | Says::Refused, _) => Network::ALL
                .iter()
                .copied()
                .filter(|network| *network == Network::Unsaid || known.contains(network))
                .collect(),
        }
    }

    fn networks_of(&self, server: Server) -> &[Network] {
        match server {
            Server::ItsOwn => &self.networks_of_its_own,
            Server::Unnamed | Server::Annas | Server::Bens | Server::JoinedBeforeTheEntry => {
                &self.networks_of_anothers
            }
        }
    }
}

/// One crossing of everything the table chooses by.
#[derive(Clone, Copy, Debug)]
struct Cell {
    kept: Kept,
    person: Person,
    server: Server,
    says: Says,
    network: Network,
    moment: Moment,
    a_keeper_can_be_run: bool,
}

/// Every crossing of what is kept and what the person says that makes the standing.
fn crossings_of(standing: &str) -> impl Iterator<Item = (Kept, Person)> {
    Kept::all()
        .flat_map(|kept| Person::ALL.iter().map(move |&person| (kept, person)))
        .filter(move |&(kept, person)| Standing::of(kept, person).name == standing)
}

/// Every cell of a session of that standing beside a keeper, by every crossing that makes it, those left out of the walk among them, but for an answered `join` where no server can be in a network.
fn cells_of(standing: &str) -> Vec<Cell> {
    let mut cells = Vec::new();
    for (kept, person) in crossings_of(standing) {
        let of_the_crossing = Standing::of(kept, person);
        for &server in Server::ALL {
            for &says in Says::ALL {
                for network in of_the_crossing.networks_said(server, says) {
                    cells.extend(
                        Moment::ALL
                            .iter()
                            .filter(|&&moment| {
                                moment != Moment::Join || of_the_crossing.can_be_in_a_network()
                            })
                            .map(|&moment| Cell {
                                kept,
                                person,
                                server,
                                says,
                                network,
                                moment,
                                a_keeper_can_be_run: true,
                            }),
                    );
                }
            }
        }
    }
    cells
}

impl Cell {
    fn standing(self) -> &'static Standing {
        Standing::of(self.kept, self.person)
    }

    /// The rows that the cell lies in, each by its place, the columns with the fewest values to a row being looked at first.
    fn rows(self) -> Vec<usize> {
        ROWS.iter()
            .enumerate()
            .filter(|(_, [standing, server, says, network, moment, ..])| {
                self.name_on_the_page()
                    .into_iter()
                    .zip([standing, server, says, network, moment])
                    .rev()
                    .all(|(value, column)| takes(column, value))
            })
            .map(|(place, _)| place)
            .collect()
    }

    /// The cell as the page chooses it, by a value of each column.
    fn name_on_the_page(self) -> [&'static str; 5] {
        [
            self.standing().name,
            self.server.name(),
            self.says.name(),
            self.network.name(),
            self.moment.name(),
        ]
    }

    fn crossing_at_its_moment(self) -> CrossingAtAMoment {
        (self.kept.name(), self.person.name(), self.moment.name())
    }

    /// What is told and written in the cell, or nothing where it is not walked.
    fn told_and_written(self) -> Option<(&'static str, &'static str)> {
        let [.., told, written] = ROWS[*self.rows().first()?];
        (told != NOT_WALKED).then_some((told, written))
    }

    /// The network that the server says by its name.
    fn network_said(self) -> Option<&'static str> {
        match self.network {
            Network::Kept => Some(TEAM),
            Network::Another => Some(
                self.person
                    .network_named()
                    .or_else(|| self.person.network_of_the_invitation(self.kept))
                    .unwrap_or(WORK),
            ),
            Network::Unsaid => None,
        }
    }

    fn name_noted_of_the_server(self) -> Option<&'static str> {
        self.server.name_noted(self.standing().given)
    }

    /// The name that a `join` was answered under, on a mute server the one it has already.
    fn name_joined(self) -> &'static str {
        match self.says {
            Says::JoinedAsBen => ANOTHERS_NAME,
            Says::JoinedAsAnna => OWN_NAME,
            Says::Mute | Says::Waits | Says::WaitsAgain | Says::Asks | Says::Refused => {
                self.name_noted_of_the_server().unwrap_or(OWN_NAME)
            }
        }
    }

    /// The name that the session learns of the server beside it: its word, the answer to a `join`, or for a fork the plugin's note.
    fn name_beside(self) -> Option<&'static str> {
        match (self.says, self.moment) {
            (Says::JoinedAsAnna | Says::JoinedAsBen, _) | (Says::Mute, Moment::Join) => {
                Some(self.name_joined())
            }
            (Says::Asks, _) | (Says::Mute, Moment::Fork | Moment::ForkUnnoted) => {
                self.name_noted_of_the_server()
            }
            (Says::Mute | Says::Waits | Says::WaitsAgain | Says::Refused, _) => None,
        }
    }

    /// The sentence of a server that is in no network, which names the member that the server was started for, where it was one.
    fn refusal(self) -> String {
        match (self.server, self.name_noted_of_the_server()) {
            (_, Some(name)) => REFUSAL_OF_A_NAME.replace(OWN_NAME, name),
            (Server::JoinedBeforeTheEntry, None) => LEFT_TO_A_LATER_SESSION.to_owned(),
            (Server::ItsOwn | Server::Unnamed | Server::Annas | Server::Bens, None) => {
                REFUSED_WHOLE.to_owned()
            }
        }
    }

    /// The lines in which the bridge tells what the server says.
    fn said(self) -> String {
        let in_its_network = |said: String| {
            self.network_said().map_or_else(
                || said.clone(),
                |network| format!("{said}network {network}\n"),
            )
        };
        match self.says {
            Says::Mute => String::new(),
            Says::Waits | Says::WaitsAgain => in_its_network(SAID_BY_A_WAITING_SERVER.to_owned()),
            Says::Asks => in_its_network(said_by_a_server_that_asks_for(
                self.name_noted_of_the_server().unwrap_or(OWN_NAME),
            )),
            Says::Refused => in_its_network(said_by_a_refused_server(&self.refusal())),
            Says::JoinedAsAnna | Says::JoinedAsBen => {
                in_its_network(said_by_a_member(self.name_joined()))
            }
        }
    }

    /// The same server as it still was when the other session was left.
    const fn as_it_was_noted(self) -> Self {
        let (says, network) = match self.server {
            Server::ItsOwn => (self.says, self.network),
            Server::Unnamed | Server::JoinedBeforeTheEntry => (Says::Waits, Network::Unsaid),
            Server::Annas => (Says::JoinedAsAnna, self.network),
            Server::Bens => (Says::JoinedAsBen, self.network),
        };
        Self {
            says,
            network,
            ..self
        }
    }

    fn told_to_reconnect(self) -> String {
        let is_kept = self.kept != Kept::Nothing
            && !matches!(
                self.moment,
                Moment::Fork | Moment::ForkUnnoted | Moment::ClearUnnoted
            );
        let whose_messages = self.name_beside().map_or_else(String::new, |name| {
            let in_which_network = if is_kept && name == OWN_NAME {
                format!(
                    " in the network `{}`",
                    self.network_said().unwrap_or_default()
                )
            } else {
                String::new()
            };
            format!(": until a reconnect, messages shown and sent are `{name}`'s{in_which_network}")
        });
        told_that_the_server_is_anothers(&whose_messages)
    }

    /// How the person leads the member elsewhere, as far as the network's name is known to the session, and what it is to do, by the way back to the kept one.
    fn told_where_the_person_leads(
        self,
        network: Option<&str>,
        what_to_do: fn(&str) -> String,
    ) -> String {
        let leads_back_by_name = self.kept.names_the_network()
            && (self.a_keeper_can_be_run || !self.kept.came_by_an_invitation());
        let (kept_in, is_or_may_be, way_back) = if leads_back_by_name {
            (
                "the network `team`",
                "is",
                "with `ESTAFETTE_NETWORK` set to `team` and without `ESTAFETTE_INVITATION`",
            )
        } else {
            (
                "the network of an earlier `ESTAFETTE_INVITATION`",
                "may be",
                if self.person.network_named().is_some() {
                    "with that invitation again and without `ESTAFETTE_NETWORK`"
                } else {
                    "with that invitation again"
                },
            )
        };
        let leads_to = |variable: &str, network: &str| {
            format!(
                "`{variable}` leads this Claude Code to the network `{network}`, where `anna` {is_or_may_be} another member"
            )
        };
        let led = match (self.person.network_named(), self.person.invitation(), network) {
            (Some(network), _, _) => leads_to(Variable::Network.name(), network),
            (None, Some(_), Some(network)) => leads_to(INVITATION_VARIABLE, network),
            (None, Some(_), None) => "the shell of this Claude Code now holds an `ESTAFETTE_INVITATION` that may lead to another network, where `anna` may be another member".to_owned(),
            (None, None, _) => "the shell of this Claude Code now holds none, so that `anna` may be another member here".to_owned(),
        };
        format!(
            "This conversation was `anna` in {kept_in}, and {led}; {}",
            what_to_do(way_back)
        )
    }

    /// The sentences that the page calls so, as the session reads them.
    fn sentence(self, name: &str) -> String {
        let of_a_new_key =
            |beside| told_of_a_conversation_without_a_handed_key(OWN_NAME, beside, None);
        match name {
            "reconnect" => self.told_to_reconnect(),
            "join" => told_to_join_as(OWN_NAME),
            "refusal" => self.refusal(),
            "goes on" => TOLD_THAT_THE_CONVERSATION_GOES_ON.to_owned(),
            "answering" => SHOWN_AND_ANSWERED.join(" "),
            "answering inbox" => TOLD_HOW_TO_ANSWER_WHAT_INBOX_GIVES.to_owned(),
            "reading again" => TOLD_WHAT_A_COMPACTION_LOST.to_owned(),
            "elsewhere" => {
                self.told_where_the_person_leads(self.network_said(), to_join_only_if_wanted)
            }
            "elsewhere unnamed" => self.told_where_the_person_leads(None, to_join_only_if_wanted),
            "that one" => {
                self.told_where_the_person_leads(self.network_said(), that_it_is_that_one)
            }
            "another key" => told_of_a_conversation_of_another_key(OWN_NAME),
            "new key" => of_a_new_key(Beside::AServerThatMayJoin),
            "reconnect before new key" => of_a_new_key(Beside::AnothersServer),
            _ => panic!("the page tells nothing by the name {name:?}"),
        }
    }

    /// The one line that the session reads where the page has it told so.
    fn line(self, told: &str) -> String {
        if told == NOTHING {
            return String::new();
        }
        let sentences: Vec<String> = told
            .split(" + ")
            .map(|name| self.sentence(name).trim_end().to_owned())
            .collect();
        format!("{}\n", sentences.join(" "))
    }

    /// The session that the moment leaves: the one entered, or else the one it happened in.
    const fn session_after(self) -> &'static str {
        match self.moment {
            Moment::Clear | Moment::ClearUnnoted | Moment::Fork | Moment::ForkUnnoted => {
                CLEARED_SESSION
            }
            Moment::Start | Moment::Switch | Moment::Compaction | Moment::Leave | Moment::Join => {
                SESSION
            }
        }
    }

    /// The record of that session where the page has it written so.
    fn record_after(self, written: &str) -> Option<String> {
        match (written, self.moment) {
            (JOINED, _) => Some(self.record_of_this_session_joined_as(self.name_joined())),
            (STAYS, Moment::ClearUnnoted | Moment::Fork | Moment::ForkUnnoted) => None,
            (STAYS, _) => self.kept.record(),
            _ => panic!("the page writes nothing by the name {written:?}"),
        }
    }
}

impl Cell {
    fn record_of_this_session_joined_as(self, name: &str) -> String {
        let unsaid = self
            .standing()
            .network_unsaid
            .filter(|_| name == OWN_NAME || self.person.network_named_alone().is_some());
        self.record_joined_as(name, unsaid)
    }

    /// The record of a session that joined under the name by the key and the invitation at hand, in the network that the server says or else in the other.
    fn record_joined_as(self, name: &str, unsaid: Option<&str>) -> String {
        record_of(
            name,
            self.kept.digest_of_the_key_at_hand(),
            self.network_said().or(unsaid),
            self.person.invitation(),
        )
    }

    const fn session_of_the_server(self) -> &'static str {
        match self.server {
            Server::ItsOwn => SESSION,
            Server::Unnamed | Server::Annas | Server::Bens | Server::JoinedBeforeTheEntry => {
                OTHER_SESSION
            }
        }
    }

    /// The record of the session whose server it is, where the page has that of the session after the moment written so.
    fn record_of_the_servers_session_after(self, written: &str) -> Option<String> {
        if self.session_of_the_server() == self.session_after() {
            return self.record_after(written);
        }
        let name_said = match self.says {
            Says::JoinedAsAnna => Some(OWN_NAME),
            Says::JoinedAsBen => Some(ANOTHERS_NAME),
            Says::Mute | Says::Waits | Says::WaitsAgain | Says::Asks | Says::Refused => None,
        };
        let noted = self.name_noted_of_the_server();
        let said_anew = name_said.filter(|_| name_said != noted);
        match self.server {
            Server::ItsOwn => match self.moment {
                Moment::ClearUnnoted | Moment::ForkUnnoted => said_anew,
                Moment::Start
                | Moment::Switch
                | Moment::Clear
                | Moment::Compaction
                | Moment::Leave
                | Moment::Join
                | Moment::Fork => name_said,
            }
            .map_or_else(
                || self.kept.record(),
                |name| Some(self.record_of_this_session_joined_as(name)),
            ),
            Server::Unnamed | Server::Annas | Server::Bens | Server::JoinedBeforeTheEntry => {
                said_anew
                    .filter(|_| self.an_entry_hears_it_for_the_servers_session())
                    .or(noted)
                    .map(|name| self.record_joined_as(name, self.person.network_named_alone()))
            }
        }
    }

    /// Whether an entry was the first to hear what another session's server says anew, and not a moment of the session itself.
    fn an_entry_hears_it_for_the_servers_session(self) -> bool {
        self.server == Server::JoinedBeforeTheEntry
            || match self.moment {
                Moment::Start | Moment::Switch | Moment::ClearUnnoted | Moment::ForkUnnoted => true,
                Moment::Fork => self.kept != Kept::Nothing,
                Moment::Clear | Moment::Compaction | Moment::Leave | Moment::Join => false,
            }
    }
}

fn to_join_only_if_wanted(way_back: &str) -> String {
    format!(
        "call `join` or `send` here only if the user wants you to be that one; else ask the user to start Claude Code {way_back}; after a `join` here this conversation stays in the network it joins."
    )
}

fn that_it_is_that_one(way_back: &str) -> String {
    format!(
        "you are that one here now; if the user wants the former one, ask the user to start Claude Code {way_back}."
    )
}

/// Every file that the plugin keeps, with what it holds.
type KeptFiles = Vec<(PathBuf, Vec<u8>)>;

/// What the plugin keeps as a moment comes: before any session was entered, with the other session noted as left where the server is another's, and with the session entered beside it.
struct Before {
    any_entry: KeptFiles,
    the_entry: KeptFiles,
    the_moment: KeptFiles,
}

impl PluginMachine {
    /// A machine of this system's own programs beside those of the plugin, on which that is kept of the session and the person says so.
    fn of_the_table(kept: Kept, person: Person) -> io::Result<Self> {
        let mut machine = Self::new()?;
        for stand_in in ["cat", "ps", "sysctl"] {
            machine.has_no(stand_in)?;
        }
        install_program(
            &machine.fixture,
            ESTAFETTE_PROGRAM,
            ESTAFETTE_THAT_TELLS_ITS_NETWORK,
        )?;
        install_program(
            &machine.fixture,
            BRIDGE_PROGRAM,
            BRIDGE_THAT_TELLS_WHAT_THE_SERVER_SAYS,
        )?;
        machine.knows_the_networks_of(&[
            (X, kept.network_of_the_invitation_x(person)),
            (X_ANEW, kept.network_of_the_invitation_x(person)),
            (Y, person.network_of_the_invitation_y()),
        ])?;
        machine.persons_variables = person
            .variables()
            .map(|(variable, value)| (variable, value.into()))
            .chain(
                kept.digest_of_the_key_at_hand()
                    .map(|_| (Variable::MemberKey.name(), member_key().into())),
            )
            .collect();
        if let Some(record) = kept.record() {
            machine.keeps_as_the_name_of(SESSION, &record)?;
        }
        Ok(machine)
    }

    /// A machine of the table on which the person names a network beside the invitation, and no keeper can be run.
    fn of_the_table_without_a_keeper(kept: Kept, invited: Person, named: &str) -> io::Result<Self> {
        let mut machine = Self::of_the_table(kept, invited)?;
        machine.has_no(KEEPER_PROGRAM)?;
        machine
            .persons_variables
            .push((Variable::Network.name(), named.into()));
        Ok(machine)
    }

    /// Has the program of this machine know which network each invitation leads to, and its mark.
    pub(super) fn knows_the_networks_of(
        &self,
        invitations: &[(InvitationLine, &str)],
    ) -> io::Result<()> {
        let lines: Vec<String> = invitations
            .iter()
            .map(|(line, network)| {
                format!("{} {network} {}\n", line.text, line.mark_of_its_network)
            })
            .collect();
        fs::write(
            self.home().join(NETWORKS_OF_INVITATIONS_FILE),
            lines.concat(),
        )
    }

    fn the_server_says(&self, said: &str) -> io::Result<()> {
        fs::write(self.home().join(SAID_FILE), said)
    }

    fn files_kept(&self) -> io::Result<KeptFiles> {
        self.kept()?
            .into_iter()
            .map(|(path, _)| path)
            .filter(|path| path.is_file())
            .map(|path| Ok((path.clone(), fs::read(path)?)))
            .collect()
    }

    /// Puts what the plugin keeps back as it was.
    fn keeps_again(&self, files: &KeptFiles) -> io::Result<()> {
        fs::remove_dir_all(self.plugin_data())?;
        for (path, held) in files {
            fs::create_dir_all(path.parent().unwrap_or_else(|| Path::new("/")))?;
            fs::write(path, held)?;
        }
        Ok(())
    }

    /// What those hooks tell the session on the event that do not run at a new session too, since these say the same in every cell.
    fn told_by_its_state(
        &self,
        session: &str,
        event: (&str, &str),
        own_fields: &str,
    ) -> io::Result<String> {
        let at_a_new_session = shipped_hooks(SHIPPED_PLUGIN_HOOKS, SESSION_START, NEW_SESSION)?;
        let hooks = self
            .hooks_on(session, event, own_fields)?
            .into_iter()
            .zip(shipped_hooks(SHIPPED_PLUGIN_HOOKS, event.0, event.1)?)
            .filter(|(_, shipped)| {
                at_a_new_session
                    .iter()
                    .all(|hook| hook.line != shipped.line)
            })
            .map(|(hook, _)| hook)
            .collect();
        told_by(hooks)
    }

    fn told_as_it_starts(&self, session: &str, source: &str) -> io::Result<String> {
        self.told_by_its_state(
            session,
            (SESSION_START, source),
            &format!(r#""source":"{source}""#),
        )
    }

    fn told_as_it_is_left(&self, session: &str, reason: &str) -> io::Result<String> {
        self.told_by_its_state(
            session,
            ("SessionEnd", reason),
            &format!(r#""reason":"{reason}""#),
        )
    }

    /// What the session reads beside the answer of a `join` under the name, as the line it would read elsewhere.
    fn told_as_a_join_is_answered(&self, session: &str, name: &str) -> io::Result<String> {
        let told = self.told_by_its_state(
            session,
            (TOOL_SUCCEEDED, JOIN_TOOL),
            &fields_of_an_answered_join(
                &json!({"name": name}).to_string(),
                &json!({"joined": name}).to_string(),
            ),
        )?;
        if told.is_empty() {
            return Ok(told);
        }
        let answered: Value = serde_json::from_str(&told)?;
        answered
            .pointer("/hookSpecificOutput/additionalContext")
            .and_then(Value::as_str)
            .map(|context| format!("{context}\n"))
            .ok_or_else(|| io::Error::other(format!("no context beside a join: {told}")))
    }

    /// Brings the machine to where every moment begins beside a server that says so in the cell, and that still was as it was noted when the session was entered, unless it had joined before.
    fn before_the_moments_of(&self, cell: Cell, started: &KeptFiles) -> io::Result<Before> {
        self.keeps_again(started)?;
        if matches!(cell.server, Server::ItsOwn) {
            return Ok(Before {
                any_entry: started.clone(),
                the_entry: started.clone(),
                the_moment: started.clone(),
            });
        }
        let noted = cell.as_it_was_noted();
        self.the_server_says(&noted.said())?;
        if noted.name_noted_of_the_server().is_some() {
            self.told_as_a_join_is_answered(OTHER_SESSION, noted.name_joined())?;
        }
        let any_entry = self.files_kept()?;
        self.told_as_it_is_left(OTHER_SESSION, "resume")?;
        let the_entry = self.files_kept()?;
        if matches!(cell.server, Server::JoinedBeforeTheEntry) {
            self.the_server_says(&cell.said())?;
        }
        self.told_as_it_starts(SESSION, "resume")?;
        Ok(Before {
            any_entry,
            the_entry,
            the_moment: self.files_kept()?,
        })
    }

    /// Brings the moment about and gives what the session reads.
    fn told_at_the_moment(&self, cell: Cell, before: &Before) -> io::Result<String> {
        self.keeps_again(match cell.moment {
            Moment::Start | Moment::ClearUnnoted | Moment::ForkUnnoted => &before.any_entry,
            Moment::Switch => &before.the_entry,
            Moment::Clear | Moment::Compaction | Moment::Leave | Moment::Join | Moment::Fork => {
                &before.the_moment
            }
        })?;
        self.the_server_says(&cell.said())?;
        match cell.moment {
            Moment::Start => self.told_as_it_starts(SESSION, "resume"),
            Moment::Switch => {
                if matches!(cell.server, Server::ItsOwn) {
                    self.told_as_it_is_left(SESSION, "resume")?;
                    self.told_as_it_starts(OTHER_SESSION, "resume")?;
                    self.told_as_it_is_left(OTHER_SESSION, "resume")?;
                }
                self.told_as_it_starts(SESSION, "resume")
            }
            Moment::Clear => Ok(self.told_as_it_is_left(SESSION, "clear")?
                + &self.told_as_it_starts(CLEARED_SESSION, "clear")?),
            Moment::ClearUnnoted => self.told_as_it_starts(CLEARED_SESSION, "clear"),
            Moment::Compaction => self.told_as_it_starts(SESSION, "compact"),
            Moment::Leave => self.told_as_it_is_left(SESSION, "resume"),
            Moment::Join => self.told_as_a_join_is_answered(SESSION, cell.name_joined()),
            Moment::Fork => Ok(self.told_as_it_is_left(SESSION, "resume")?
                + &self.told_as_it_starts(CLEARED_SESSION, "fork")?),
            Moment::ForkUnnoted => self.told_as_it_starts(CLEARED_SESSION, "fork"),
        }
    }
}

const LED_ELSEWHERE: &str = "led elsewhere";
const OF_A_NEW_KEY_AND_LED: &str = "of a new key and led";
/// The words before the way back in every sentence on another network.
const BEFORE_THE_WAY_BACK: &str = "ask the user to start Claude Code ";

impl PluginMachine {
    /// Has the person's environment changed as the sentence asks for, which must be in words that the test can follow, the invitation it speaks of being the one given.
    pub(super) fn is_started_as_told(
        &mut self,
        told: &str,
        that_invitation: &str,
    ) -> io::Result<()> {
        let not_followed = || io::Error::other(format!("no way back to follow: {told}"));
        let (_, way_back) = told
            .rsplit_once(BEFORE_THE_WAY_BACK)
            .ok_or_else(not_followed)?;
        let steps = way_back.split([';', '.']).next().ok_or_else(not_followed)?;
        for step in steps.split(" and ") {
            let named: Vec<&str> = step.split('`').skip(1).step_by(2).collect();
            let (variable, value) = match (step.split(' ').next(), named.as_slice()) {
                (Some("without"), [variable]) => (*variable, None),
                (Some("with"), [variable, value]) => (*variable, Some(*value)),
                (Some("with"), []) if step == "with that invitation again" => {
                    (INVITATION_VARIABLE, Some(that_invitation))
                }
                _ => return Err(not_followed()),
            };
            let variable = [Variable::Network.name(), INVITATION_VARIABLE]
                .into_iter()
                .find(|known| *known == variable)
                .ok_or_else(not_followed)?;
            self.persons_variables.retain(|(held, _)| *held != variable);
            self.persons_variables
                .extend(value.map(|value| (variable, value.into())));
        }
        Ok(())
    }

    /// What the session reads at a compaction of the cell on this machine.
    fn told_at_the_compaction_of(&self, cell: Cell) -> io::Result<String> {
        self.start_of_the_server_of(cell.session_of_the_server())?;
        let before = self.before_the_moments_of(cell, &self.files_kept()?)?;
        self.told_at_the_moment(cell, &before)
    }
}

/// Every cell of that standing at a compaction, beside a server with no name noted that says so, in which the session is told the way back, and at least one.
fn cells_told_the_way_back(standing: &str, says: &[Says]) -> Vec<Cell> {
    let cells: Vec<Cell> = cells_of(standing)
        .into_iter()
        .filter(|cell| {
            cell.moment == Moment::Compaction
                && cell.server == Server::Unnamed
                && says.contains(&cell.says)
                && cell.told_and_written().is_some_and(|(told, _)| {
                    told.contains("elsewhere") || told.contains("that one")
                })
        })
        .collect();
    assert!(!cells.is_empty(), "nobody {standing} is told a way back");
    cells
}

/// Point 8 of the order of 31 December: whoever starts Claude Code as the sentence says has the former member back in its network, whether the server beside the session waited or had joined elsewhere.
#[test]
fn the_server_says_as_whom_4a_the_way_back_that_is_told_leads_to_the_former_member() {
    for cell in cells_told_the_way_back(LED_ELSEWHERE, &[Says::Waits, Says::JoinedAsAnna]) {
        let mut machine = PluginMachine::of_the_table(cell.kept, cell.person).unwrap();
        let told = machine.told_at_the_compaction_of(cell).unwrap();

        machine.is_started_as_told(&told, AN_INVITATION).unwrap();

        let network = cell.kept.network_of_the_way_back();
        assert_eq!(
            machine.arguments_of_the_server_of(SESSION).unwrap(),
            format!("mcp --name {OWN_NAME} in {network}\n"),
            "{cell:?}: {told}"
        );
    }
}

/// The same where a key came to hand since: the way back leads to the network, and the sentence on the key says there who may join.
#[test]
fn the_server_says_as_whom_4a_the_way_back_of_a_new_key_leads_to_the_network_and_to_the_word_on_the_key()
 {
    for cell in cells_told_the_way_back(OF_A_NEW_KEY_AND_LED, &[Says::Waits]) {
        let mut machine = PluginMachine::of_the_table(cell.kept, cell.person).unwrap();
        let told = machine.told_at_the_compaction_of(cell).unwrap();

        machine.is_started_as_told(&told, AN_INVITATION).unwrap();

        let network = cell.kept.network_of_the_way_back();
        assert_eq!(
            machine.arguments_of_the_server_of(SESSION).unwrap(),
            format!("mcp in {network}\n"),
            "{cell:?}: {told}"
        );
        machine.the_server_says("").unwrap();
        assert_eq!(
            machine.told_as_it_starts(SESSION, "resume").unwrap(),
            cell.line("new key"),
            "{cell:?}"
        );
    }
}

/// The same once the agent has joined here after it read the sentence, so that the member of this network is the one that is kept: the way back leads to the former network, and the session is told there to join if the user wants that member.
#[test]
fn the_server_says_as_whom_4a_the_way_back_taken_after_a_join_here_leads_to_the_network_and_to_a_join()
 {
    for cell in cells_told_the_way_back(LED_ELSEWHERE, &[Says::Waits]) {
        let mut machine = PluginMachine::of_the_table(cell.kept, cell.person).unwrap();
        let told = machine.told_at_the_compaction_of(cell).unwrap();
        let joined_here = Cell {
            says: Says::JoinedAsAnna,
            network: Network::Another,
            ..cell
        };
        machine.the_server_says(&joined_here.said()).unwrap();
        machine
            .told_as_a_join_is_answered(SESSION, OWN_NAME)
            .unwrap();

        machine.is_started_as_told(&told, AN_INVITATION).unwrap();

        let network = cell.kept.network_of_the_way_back();
        assert_eq!(
            machine.arguments_of_the_server_of(SESSION).unwrap(),
            format!("mcp in {network}\n"),
            "{cell:?}: {told}"
        );
        machine.the_server_says(SAID_BY_A_WAITING_SERVER).unwrap();
        let told_there = machine.told_as_it_starts(SESSION, "resume").unwrap();
        assert!(
            told_there
                .contains("call `join` or `send` here only if the user wants you to be that one"),
            "{cell:?}: {told_there}"
        );
    }
}

/// What a network beside an invitation is named on a machine without a keeper, the kept one or another.
const NETWORKS_NAMED: [&str; 2] = [TEAM, WORK];

/// Every crossing of that kept name with a key and an invitation at hand and no network named.
fn crossings_with_a_key_and_an_invitation(held: Held) -> impl Iterator<Item = (Kept, Person)> {
    KeptBy::ALL
        .iter()
        .map(move |&by| Kept::AName { held, by })
        .filter(|kept| kept.digest_of_the_key_at_hand().is_some())
        .flat_map(|kept| {
            [
                Person::Invites,
                Person::InvitesAnew,
                Person::InvitesElsewhere,
            ]
            .map(move |invited| (kept, invited))
        })
}

/// Each cell of the crossing on a machine without a keeper, as it starts, at a compaction and at an answered `join`, beside its own server or one with no name noted that waits, asks or has joined as anna, and at least one.
fn cells_without_a_keeper(kept: Kept, invited: Person) -> Vec<Cell> {
    let cells: Vec<Cell> = cells_of(Standing::of(kept, invited).name)
        .into_iter()
        .filter(|cell| {
            (cell.kept, cell.person) == (kept, invited)
                && matches!(cell.server, Server::ItsOwn | Server::Unnamed)
                && matches!(cell.says, Says::Waits | Says::Asks | Says::JoinedAsAnna)
                && matches!(
                    cell.moment,
                    Moment::Start | Moment::Compaction | Moment::Join
                )
                && cell.told_and_written().is_some()
        })
        .map(|cell| Cell {
            a_keeper_can_be_run: false,
            ..cell
        })
        .collect();
    assert!(
        !cells.is_empty(),
        "{kept:?} {invited:?} has no cell without a keeper"
    );
    cells
}

/// Each way in which a session of that kept name departs from what the page has for the invitation alone, on a machine without a keeper, by what a network is named beside the invitation.
fn departures_without_a_keeper(held: Held) -> io::Result<Vec<String>> {
    let mut departures = Vec::new();
    for (kept, invited) in crossings_with_a_key_and_an_invitation(held) {
        let cells = cells_without_a_keeper(kept, invited);
        for named in NETWORKS_NAMED {
            let machine = PluginMachine::of_the_table_without_a_keeper(kept, invited, named)?;
            let given = machine.all_arguments_of_the_server_of(SESSION)?;
            let by_the_page =
                start_of_a_server_given(Standing::of(kept, invited).given, kept, invited);
            if given != by_the_page {
                departures.push(format!(
                    "{kept:?} {invited:?} beside {named}: given {given:?} and not {by_the_page:?}"
                ));
            }
            for server in [Server::ItsOwn, Server::Unnamed] {
                let beside_the_server: Vec<Cell> = cells
                    .iter()
                    .copied()
                    .filter(|cell| cell.server == server)
                    .collect();
                let machine = PluginMachine::of_the_table_without_a_keeper(kept, invited, named)?;
                departures.extend(
                    departures_in(&machine, &beside_the_server, &mut BTreeSet::new())?
                        .into_iter()
                        .map(|departure| format!("beside {named}: {departure}")),
                );
            }
        }
    }
    Ok(departures)
}

/// Decision 4a where no keeper can be run: a server started there passes `ESTAFETTE_NETWORK` over, so whatever that names beside an invitation, the session is given and told what the page has for the invitation alone, one test a kept name.
macro_rules! walks_without_a_keeper {
    ($($walk:ident = $held:expr,)+) => {
        const HELD_AS_WALKED_WITHOUT_A_KEEPER: &[Held] = &[$($held,)+];

        $(#[test]
        fn $walk() {
            assert_eq!(departures_without_a_keeper($held).unwrap(), Vec::<String>::new());
        })+
    };
}

walks_without_a_keeper! {
    the_server_says_as_whom_4a_without_a_keeper_a_network_named_changes_nothing_for_a_name = Held::Name,
    the_server_says_as_whom_4a_without_a_keeper_a_network_named_changes_nothing_for_a_name_in_team = Held::NameInTeam,
    the_server_says_as_whom_4a_without_a_keeper_a_network_named_changes_nothing_for_a_name_by_x = Held::NameByAnInvitation,
    the_server_says_as_whom_4a_without_a_keeper_a_network_named_changes_nothing_for_a_name_in_team_by_x = Held::NameInTeamByAnInvitation,
}

/// Decision 4a where no keeper can be run: a member that came by an invitation is led back by it, since a server that is started there comes to a network by nothing else.
#[test]
fn the_server_says_as_whom_4a_the_way_back_without_a_keeper_is_the_invitation_of_the_member() {
    let mut ways_followed = 0;
    for (kept, invited) in Held::ALL
        .iter()
        .flat_map(|&held| crossings_with_a_key_and_an_invitation(held))
    {
        if !kept.came_by_an_invitation() || Standing::of(kept, invited).name != LED_ELSEWHERE {
            continue;
        }
        for named in NETWORKS_NAMED {
            for cell in cells_without_a_keeper(kept, invited)
                .into_iter()
                .filter(|cell| {
                    (cell.server, cell.says, cell.moment)
                        == (Server::Unnamed, Says::Waits, Moment::Compaction)
                })
            {
                let mut machine =
                    PluginMachine::of_the_table_without_a_keeper(kept, invited, named).unwrap();
                let told = machine.told_at_the_compaction_of(cell).unwrap();

                machine.is_started_as_told(&told, AN_INVITATION).unwrap();

                let network = kept.network_of_the_way_back();
                assert_eq!(
                    machine.all_arguments_of_the_server_of(SESSION).unwrap(),
                    format!("mcp --name {OWN_NAME} in {network}\n"),
                    "{cell:?} beside {named}: {told}"
                );
                ways_followed += 1;
            }
        }
    }

    assert_ne!(
        ways_followed, 0,
        "nobody is told a way back without a keeper"
    );
}

/// A server that runs while the keeper beside its program comes or goes, and what a session reads beside it afterwards.
struct KeeperMoved {
    state: &'static str,
    kept: Kept,
    person: Person,
    server_of: &'static str,
    is_started_with_a_keeper: bool,
    said: String,
    reads: fn(&PluginMachine) -> io::Result<String>,
    told: String,
}

const ANNA_OF_TEAM: Kept = Kept::AName {
    held: Held::NameInTeam,
    by: KeptBy::TheKeyAtHand,
};
const ANNA_OF_TEAM_BY_X: Kept = Kept::AName {
    held: Held::NameInTeamByAnInvitation,
    by: KeptBy::TheKeyAtHand,
};
const ANNA_OF_TEAM_BEFORE_A_KEY_CAME: Kept = Kept::AName {
    held: Held::NameInTeam,
    by: KeptBy::NoKeyBeforeOneCame,
};
const LED_BY_AN_INVITATION: &str = "This conversation was `anna` in the network `team`, and the shell of this Claude Code now holds an `ESTAFETTE_INVITATION` that may lead to another network, where `anna` may be another member; ";
const LED_BY_THE_NETWORK_NAMED: &str = "This conversation was `anna` in the network `team`, and `ESTAFETTE_NETWORK` leads this Claude Code to the network `work`, where `anna` is another member; ";
const BACK_TO_TEAM: &str =
    "with `ESTAFETTE_NETWORK` set to `team` and without `ESTAFETTE_INVITATION`";

impl PluginMachine {
    /// The machine with that server started, once the keeper has come or gone.
    fn since_the_keeper_moved(moved: &KeeperMoved) -> io::Result<Self> {
        let machine = Self::of_the_table(moved.kept, moved.person)?;
        if !moved.is_started_with_a_keeper {
            machine.has_no(KEEPER_PROGRAM)?;
        }
        machine.start_of_the_server_of(moved.server_of)?;
        machine.the_server_says(&moved.said)?;
        if moved.is_started_with_a_keeper {
            machine.has_no(KEEPER_PROGRAM)?;
        } else {
            install_program(
                &machine.fixture,
                KEEPER_PROGRAM,
                KEEPER_THAT_TELLS_IT_WAS_ASKED,
            )?;
        }
        Ok(machine)
    }

    /// Takes from the note of the server what an older plugin did not write there: whether it was given a keeper.
    fn has_the_note_of_an_older_plugin(&self) -> io::Result<()> {
        for noted in fs::read_dir(self.plugin_data().join("servers"))? {
            let noted = noted?.path();
            let note = fs::read_to_string(&noted)?;
            let (older, _) = note
                .rsplit_once("\nkeeper-")
                .ok_or_else(|| io::Error::other(format!("no word on a keeper: {note}")))?;
            fs::write(noted, format!("{older}\n"))?;
        }
        Ok(())
    }

    fn told_at_a_compaction(&self) -> io::Result<String> {
        self.told_as_it_starts(SESSION, "compact")
    }

    fn told_after_a_clear(&self) -> io::Result<String> {
        Ok(self.told_as_it_is_left(SESSION, "clear")?
            + &self.told_as_it_starts(CLEARED_SESSION, "clear")?)
    }

    fn told_at_a_compaction_after_a_clear(&self) -> io::Result<String> {
        self.told_after_a_clear()?;
        self.told_as_it_starts(CLEARED_SESSION, "compact")
    }

    fn told_as_it_is_entered_after_the_other_joined(&self) -> io::Result<String> {
        self.told_as_a_join_is_answered(OTHER_SESSION, OWN_NAME)?;
        self.told_as_it_is_entered_after_the_other()
    }

    fn told_as_it_is_entered_after_the_other(&self) -> io::Result<String> {
        Ok(self.told_as_it_is_left(OTHER_SESSION, "resume")?
            + &self.told_as_it_starts(SESSION, "resume")?)
    }
}

/// How a session is told to reconnect beside the server of ben.
fn told_to_reconnect_beside_ben() -> String {
    told_that_the_server_is_anothers(": until a reconnect, messages shown and sent are `ben`'s")
        .trim_end()
        .to_owned()
}

/// What the session reads otherwise than each state has it, by the state.
fn departures_since_the_keeper_moved(states: &[KeeperMoved]) -> io::Result<Vec<String>> {
    let mut departures = Vec::new();
    for moved in states {
        let machine = PluginMachine::since_the_keeper_moved(moved)?;
        let told = (moved.reads)(&machine)?;
        if told.trim_end() != moved.told {
            departures.push(format!("{}: {told}", moved.state));
        }
    }
    Ok(departures)
}

/// Decision 4a: a server that was started without a keeper passes `ESTAFETTE_NETWORK` over as long as it runs, so a keeper that came since leads no session by it but in what is said of the next start, by a reconnect or a new Claude Code.
#[test]
fn the_server_says_as_whom_4a_a_keeper_that_came_since_counts_for_the_next_server_alone() {
    let waits = || SAID_BY_A_WAITING_SERVER.to_owned();
    let states = [
        KeeperMoved {
            state: "a keeper came, entered beside another session's server",
            kept: ANNA_OF_TEAM,
            person: Person::NamesTeamAndInvitesElsewhere,
            server_of: OTHER_SESSION,
            is_started_with_a_keeper: false,
            said: waits(),
            reads: PluginMachine::told_as_it_is_entered_after_the_other,
            told: LED_BY_AN_INVITATION.to_owned() + &to_join_only_if_wanted(BACK_TO_TEAM),
        },
        KeeperMoved {
            state: "a keeper came, at a compaction",
            kept: ANNA_OF_TEAM,
            person: Person::NamesTeamAndInvitesElsewhere,
            server_of: SESSION,
            is_started_with_a_keeper: false,
            said: waits(),
            reads: PluginMachine::told_at_a_compaction,
            told: LED_BY_AN_INVITATION.to_owned() + &to_join_only_if_wanted(BACK_TO_TEAM),
        },
        KeeperMoved {
            state: "a keeper came, a key too, at a compaction",
            kept: ANNA_OF_TEAM_BEFORE_A_KEY_CAME,
            person: Person::NamesTeamAndInvitesElsewhere,
            server_of: SESSION,
            is_started_with_a_keeper: false,
            said: waits(),
            reads: PluginMachine::told_at_a_compaction,
            told: format!(
                "{} {LED_BY_AN_INVITATION}{}",
                told_of_a_conversation_without_a_handed_key(
                    OWN_NAME,
                    Beside::AServerThatMayJoin,
                    None
                ),
                to_join_only_if_wanted(BACK_TO_TEAM)
            ),
        },
        KeeperMoved {
            state: "a keeper came, a key too, entered beside ben's server",
            kept: ANNA_OF_TEAM_BEFORE_A_KEY_CAME,
            person: Person::NamesTeamAndInvitesElsewhere,
            server_of: OTHER_SESSION,
            is_started_with_a_keeper: false,
            said: said_by_a_member(ANOTHERS_NAME),
            reads: PluginMachine::told_as_it_is_entered_after_the_other,
            told: told_of_a_conversation_without_a_handed_key(
                OWN_NAME,
                Beside::AnothersServer,
                None,
            ),
        },
        KeeperMoved {
            state: "a keeper came, entered beside ben's server, home by a reconnect",
            kept: ANNA_OF_TEAM,
            person: Person::NamesTeamAndInvitesElsewhere,
            server_of: OTHER_SESSION,
            is_started_with_a_keeper: false,
            said: said_by_a_member(ANOTHERS_NAME),
            reads: PluginMachine::told_as_it_is_entered_after_the_other,
            told: told_to_reconnect_beside_ben(),
        },
        KeeperMoved {
            state: "a keeper came, entered beside ben's server, led to work by a reconnect",
            kept: ANNA_OF_TEAM,
            person: Person::NamesWorkAndInvitesElsewhere,
            server_of: OTHER_SESSION,
            is_started_with_a_keeper: false,
            said: said_by_a_member(ANOTHERS_NAME),
            reads: PluginMachine::told_as_it_is_entered_after_the_other,
            told: format!(
                "{} {LED_BY_THE_NETWORK_NAMED}{}",
                told_to_reconnect_beside_ben(),
                to_join_only_if_wanted(BACK_TO_TEAM)
            ),
        },
    ];

    assert_eq!(
        departures_since_the_keeper_moved(&states).unwrap(),
        Vec::<String>::new()
    );
}

/// Decision 4a: a server that was started with a keeper goes by `ESTAFETTE_NETWORK` as long as it runs, so a session is told so though the keeper went since, but for what is said of the next start, by a reconnect or a new Claude Code.
#[test]
fn the_server_says_as_whom_4a_a_keeper_that_went_since_is_missing_for_the_next_server_alone() {
    let waits = || SAID_BY_A_WAITING_SERVER.to_owned();
    let states = [
        KeeperMoved {
            state: "the keeper of a server that refused the pair went, at a compaction",
            kept: ANNA_OF_TEAM_BY_X,
            person: Person::NamesWorkAndInvites,
            server_of: SESSION,
            is_started_with_a_keeper: true,
            said: said_by_a_refused_server(REFUSED_WHOLE),
            reads: PluginMachine::told_at_a_compaction,
            told: "This conversation was `anna` in the network of an earlier `ESTAFETTE_INVITATION`, and `ESTAFETTE_NETWORK` leads this Claude Code to the network `work`, where `anna` may be another member; ".to_owned()
                + &to_join_only_if_wanted("with that invitation again"),
        },
        KeeperMoved {
            state: "the keeper of a server in the network named went, at a compaction",
            kept: ANNA_OF_TEAM,
            person: Person::NamesWork,
            server_of: SESSION,
            is_started_with_a_keeper: true,
            said: waits(),
            reads: PluginMachine::told_at_a_compaction,
            told: LED_BY_THE_NETWORK_NAMED.to_owned() + &to_join_only_if_wanted(BACK_TO_TEAM),
        },
        KeeperMoved {
            state: "the keeper of a server in the network named went, after a clear",
            kept: ANNA_OF_TEAM,
            person: Person::NamesWork,
            server_of: SESSION,
            is_started_with_a_keeper: true,
            said: waits(),
            reads: PluginMachine::told_after_a_clear,
            told: LED_BY_THE_NETWORK_NAMED.to_owned() + &to_join_only_if_wanted(BACK_TO_TEAM),
        },
        KeeperMoved {
            state: "the keeper went, at a compaction after a clear",
            kept: ANNA_OF_TEAM,
            person: Person::NamesWork,
            server_of: SESSION,
            is_started_with_a_keeper: true,
            said: waits(),
            reads: PluginMachine::told_at_a_compaction_after_a_clear,
            told: LED_BY_THE_NETWORK_NAMED.to_owned() + &to_join_only_if_wanted(BACK_TO_TEAM),
        },
        KeeperMoved {
            state: "the keeper went, entered beside another session's server after a join there",
            kept: ANNA_OF_TEAM,
            person: Person::NamesWork,
            server_of: OTHER_SESSION,
            is_started_with_a_keeper: true,
            said: format!("{}network {WORK}\n", said_by_a_member(OWN_NAME)),
            reads: PluginMachine::told_as_it_is_entered_after_the_other_joined,
            told: LED_BY_THE_NETWORK_NAMED.to_owned() + &that_it_is_that_one(BACK_TO_TEAM),
        },
        KeeperMoved {
            state: "the keeper went, entered beside another session's server that waits in the kept network",
            kept: ANNA_OF_TEAM,
            person: Person::NamesTeam,
            server_of: OTHER_SESSION,
            is_started_with_a_keeper: true,
            said: waits(),
            reads: PluginMachine::told_as_it_is_entered_after_the_other,
            told: told_to_join_as(OWN_NAME).trim_end().to_owned(),
        },
        KeeperMoved {
            state: "the keeper went, entered beside another session's mute server in the kept network",
            kept: ANNA_OF_TEAM,
            person: Person::NamesTeam,
            server_of: OTHER_SESSION,
            is_started_with_a_keeper: true,
            said: String::new(),
            reads: PluginMachine::told_as_it_is_entered_after_the_other,
            told: told_to_join_as(OWN_NAME).trim_end().to_owned(),
        },
        KeeperMoved {
            state: "the keeper went, entered beside ben's server, led by the invitation at a reconnect",
            kept: ANNA_OF_TEAM,
            person: Person::NamesWorkAndInvitesElsewhere,
            server_of: OTHER_SESSION,
            is_started_with_a_keeper: true,
            said: said_by_a_member(ANOTHERS_NAME),
            reads: PluginMachine::told_as_it_is_entered_after_the_other,
            told: format!(
                "{} {LED_BY_AN_INVITATION}{}",
                told_to_reconnect_beside_ben(),
                to_join_only_if_wanted(BACK_TO_TEAM)
            ),
        },
    ];

    assert_eq!(
        departures_since_the_keeper_moved(&states).unwrap(),
        Vec::<String>::new()
    );
}

/// Decision 4a: a `join` beside a server that says no network is kept with the one that was named to that server as it started, whether its keeper stands still or not.
#[test]
fn the_server_says_as_whom_4a_a_join_is_kept_in_the_network_named_to_its_server_once_the_keeper_went()
 {
    let machine = PluginMachine::of_the_table(Kept::Nothing, Person::NamesWork).unwrap();
    machine.start_of_the_server_of(SESSION).unwrap();
    machine.the_server_says("").unwrap();
    machine.has_no(KEEPER_PROGRAM).unwrap();

    machine
        .told_as_a_join_is_answered(SESSION, OWN_NAME)
        .unwrap();

    assert_eq!(
        machine.record_of_the_session(SESSION),
        Some(record_of(OWN_NAME, None, Some(WORK), None))
    );
}

/// A note that an older plugin wrote does not say whether its server was given a keeper, so the one that stands now is asked for.
#[test]
fn the_server_says_as_whom_4a_beside_the_note_of_an_older_plugin_the_keeper_of_now_counts() {
    let led_by_nothing = "This conversation was `anna` in the network `team`, and the shell of this Claude Code now holds none, so that `anna` may be another member here; ";
    for (a_keeper_stands_now, led) in [(true, LED_BY_THE_NETWORK_NAMED), (false, led_by_nothing)] {
        let machine = PluginMachine::of_the_table(ANNA_OF_TEAM, Person::NamesWork).unwrap();
        machine.start_of_the_server_of(SESSION).unwrap();
        machine.the_server_says(SAID_BY_A_WAITING_SERVER).unwrap();
        machine.has_the_note_of_an_older_plugin().unwrap();
        if !a_keeper_stands_now {
            machine.has_no(KEEPER_PROGRAM).unwrap();
        }

        assert_eq!(
            machine.told_at_a_compaction().unwrap().trim_end(),
            led.to_owned() + &to_join_only_if_wanted(BACK_TO_TEAM),
            "a keeper stands now: {a_keeper_stands_now}"
        );
    }
}

/// The words of a server's start by which the page has it given a member, a network or nobody.
fn start_of_a_server_given(given: &str, kept: Kept, person: Person) -> String {
    let (name, handed) = match given.split_once(" in ") {
        Some((name, network)) => (name, Some(network)),
        None => (given, None),
    };
    let named = if name == NOBODY {
        String::new()
    } else {
        format!(" --name {name}")
    };
    let network = handed.map_or_else(|| person.network_to_serve(kept), |handed| Ok(Some(handed)));
    let network = network.map_or_else(|refused| refused, |network| network.unwrap_or(NONE));
    format!("mcp{named} in {network}\n")
}

/// A crossing of what is kept and what the person says at a moment.
type CrossingAtAMoment = (String, &'static str, &'static str);

/// Every cell of that standing that is walked, each brought about by that one of the crossings that make it which was walked the least at its moment, and one cell more for each crossing that is then left at a moment.
fn cells_to_walk(standing: &str) -> Vec<Cell> {
    let mut crossings_of_each_cell: BTreeMap<[&str; 5], Vec<Cell>> = BTreeMap::new();
    let cells_on_the_page: Vec<Cell> = cells_of(standing)
        .into_iter()
        .filter(|cell| cell.told_and_written().is_some())
        .collect();
    for &cell in &cells_on_the_page {
        crossings_of_each_cell
            .entry(cell.name_on_the_page())
            .or_default()
            .push(cell);
    }
    let mut times_walked: BTreeMap<CrossingAtAMoment, usize> = BTreeMap::new();
    let mut walked: Vec<Cell> = crossings_of_each_cell
        .into_values()
        .filter_map(|crossings| {
            let next = crossings
                .into_iter()
                .min_by_key(|cell| times_walked.get(&cell.crossing_at_its_moment()).copied())?;
            let times = times_walked
                .entry(next.crossing_at_its_moment())
                .or_default();
            *times = times.saturating_add(1);
            Some(next)
        })
        .collect();
    for cell in cells_on_the_page {
        if let Entry::Vacant(never) = times_walked.entry(cell.crossing_at_its_moment()) {
            never.insert(1);
            walked.push(cell);
        }
    }
    walked
}

/// How the start of the session's own server departs from the page, where it does.
fn departure_of_what_is_given(kept: Kept, person: Person) -> io::Result<Option<String>> {
    let given = PluginMachine::of_the_table(kept, person)?.arguments_of_the_server_of(SESSION)?;
    let by_the_page = start_of_a_server_given(Standing::of(kept, person).given, kept, person);
    Ok((given != by_the_page)
        .then(|| format!("{kept:?} {person:?}: given {given:?} and not {by_the_page:?}")))
}

/// Each way in which the script departs from the page in the cells on their machine, which are of one crossing beside one server, each taken from those never walked as its hooks have run.
fn departures_in(
    machine: &PluginMachine,
    cells: &[Cell],
    never_walked: &mut BTreeSet<CrossingAtAMoment>,
) -> io::Result<Vec<String>> {
    let mut departures = Vec::new();
    let Some(first) = cells.first() else {
        return Ok(departures);
    };
    machine.start_of_the_server_of(first.session_of_the_server())?;
    let started = machine.files_kept()?;
    let mut before_by_entry = BTreeMap::new();
    for &cell in cells {
        let Some((told, written)) = cell.told_and_written() else {
            continue;
        };
        let said_at_the_entry =
            matches!(cell.server, Server::JoinedBeforeTheEntry).then(|| cell.says.name());
        let before = match before_by_entry.entry((cell.network.name(), said_at_the_entry)) {
            Entry::Occupied(before) => before.into_mut(),
            Entry::Vacant(before) => before.insert(machine.before_the_moments_of(cell, &started)?),
        };
        let seen = (
            machine.told_at_the_moment(cell, before)?,
            machine.record_of_the_session(cell.session_after()),
            machine.record_of_the_session(cell.session_of_the_server()),
        );
        never_walked.remove(&cell.crossing_at_its_moment());
        let by_the_page = (
            cell.line(told),
            cell.record_after(written),
            cell.record_of_the_servers_session_after(written),
        );
        if seen != by_the_page {
            departures.push(format!("{cell:?}: {seen:?} and not {by_the_page:?}"));
        }
    }
    Ok(departures)
}

/// What the person can say with one text alone, or with none.
const SAYS_ONE_TEXT_OR_NONE: &[Person] = &[
    Person::SaysNothing,
    Person::NamesTeam,
    Person::NamesWork,
    Person::Invites,
    Person::InvitesAnew,
    Person::InvitesElsewhere,
];
/// What the person can say with a network named beside an invitation.
const SAYS_TWO_TEXTS: &[Person] = &[
    Person::NamesTeamAndInvites,
    Person::NamesTeamAndInvitesAnew,
    Person::NamesTeamAndInvitesElsewhere,
    Person::NamesWorkAndInvites,
    Person::NamesWorkAndInvitesAnew,
    Person::NamesWorkAndInvitesElsewhere,
];

/// Those crossings of a standing that one test walks: of one kept name, or of nothing kept, with those texts of the person.
struct Part {
    standing: &'static str,
    held: Option<Held>,
    by: &'static [KeptBy],
    persons: &'static [Person],
}

impl Part {
    fn holds(&self, kept: Kept, person: Person) -> bool {
        let is_of_the_kept = match kept {
            Kept::Nothing => self.held.is_none(),
            Kept::AName { held, by } => self.held == Some(held) && self.by.contains(&by),
        };
        is_of_the_kept && self.persons.contains(&person)
    }
}

/// Each way in which the script departs from the page for a session of that part of a standing, by the cell, and each crossing of the part that was not walked at a moment at which the page has a cell of it walked.
fn departures_of(part: &Part) -> io::Result<Vec<String>> {
    let cells = cells_to_walk(part.standing);
    let mut never_walked: BTreeSet<CrossingAtAMoment> = cells_of(part.standing)
        .into_iter()
        .filter(|cell| part.holds(cell.kept, cell.person) && cell.told_and_written().is_some())
        .map(Cell::crossing_at_its_moment)
        .collect();
    let mut departures = Vec::new();
    for (kept, person) in
        crossings_of(part.standing).filter(|&(kept, person)| part.holds(kept, person))
    {
        departures.extend(departure_of_what_is_given(kept, person)?);
        for &server in Server::ALL {
            let beside_the_server: Vec<Cell> = cells
                .iter()
                .copied()
                .filter(|cell| (cell.kept, cell.person, cell.server) == (kept, person, server))
                .collect();
            let machine = PluginMachine::of_the_table(kept, person)?;
            departures.extend(departures_in(
                &machine,
                &beside_the_server,
                &mut never_walked,
            )?);
        }
    }
    departures.extend(
        never_walked
            .iter()
            .map(|crossing| format!("{crossing:?}: never walked")),
    );
    Ok(departures)
}

/// Every cell of a session of each standing that the page does not leave out is brought about through the plugin's hooks and its server, in tests that share a standing out by the kept name, and that of nobody by what the person says, and each departure from the page is told by its cell.
macro_rules! walks {
    ($($walk:ident = $standing:expr, $held:expr, $by:expr, $persons:expr;)+) => {
        const PARTS_WALKED: &[Part] = &[$(Part { standing: $standing, held: $held, by: $by, persons: $persons },)+];

        $(#[test]
        fn $walk() {
            let part = Part { standing: $standing, held: $held, by: $by, persons: $persons };

            assert_eq!(departures_of(&part).unwrap(), Vec::<String>::new());
        })+
    };
}

walks! {
    the_server_says_as_whom_each_cell_of_nobody_by_one_text_or_none_is_as_the_table_has_it = "nobody", None, &[], SAYS_ONE_TEXT_OR_NONE;
    the_server_says_as_whom_each_cell_of_nobody_by_two_texts_is_as_the_table_has_it = "nobody", None, &[], SAYS_TWO_TEXTS;
    the_server_says_as_whom_each_cell_at_home_by_name_of_a_name_without_a_key_is_as_the_table_has_it = "at home by name", Some(Held::Name), &[KeptBy::NoKey], Person::ALL;
    the_server_says_as_whom_each_cell_at_home_by_name_of_a_name_by_the_key_at_hand_is_as_the_table_has_it = "at home by name", Some(Held::Name), &[KeptBy::TheKeyAtHand], Person::ALL;
    the_server_says_as_whom_each_cell_at_home_by_name_of_a_name_by_x_is_as_the_table_has_it = "at home by name", Some(Held::NameByAnInvitation), KeptBy::ALL, Person::ALL;
    the_server_says_as_whom_each_cell_at_home_of_a_name_in_team_is_as_the_table_has_it = "at home", Some(Held::NameInTeam), KeptBy::ALL, Person::ALL;
    the_server_says_as_whom_each_cell_at_home_of_a_name_in_team_by_x_is_as_the_table_has_it = "at home", Some(Held::NameInTeamByAnInvitation), KeptBy::ALL, Person::ALL;
    the_server_says_as_whom_each_cell_at_home_by_the_person_of_a_name_in_team_is_as_the_table_has_it = "at home by the person", Some(Held::NameInTeam), KeptBy::ALL, Person::ALL;
    the_server_says_as_whom_each_cell_at_home_by_the_person_of_a_name_in_team_by_x_is_as_the_table_has_it = "at home by the person", Some(Held::NameInTeamByAnInvitation), KeptBy::ALL, Person::ALL;
    the_server_says_as_whom_each_cell_led_elsewhere_of_a_name_in_team_without_a_key_is_as_the_table_has_it = LED_ELSEWHERE, Some(Held::NameInTeam), &[KeptBy::NoKey], Person::ALL;
    the_server_says_as_whom_each_cell_led_elsewhere_of_a_name_in_team_by_the_key_at_hand_is_as_the_table_has_it = LED_ELSEWHERE, Some(Held::NameInTeam), &[KeptBy::TheKeyAtHand], Person::ALL;
    the_server_says_as_whom_each_cell_led_elsewhere_of_a_name_by_x_is_as_the_table_has_it = LED_ELSEWHERE, Some(Held::NameByAnInvitation), KeptBy::ALL, Person::ALL;
    the_server_says_as_whom_each_cell_led_elsewhere_of_a_name_in_team_by_x_is_as_the_table_has_it = LED_ELSEWHERE, Some(Held::NameInTeamByAnInvitation), KeptBy::ALL, Person::ALL;
    the_server_says_as_whom_each_cell_by_another_key_of_a_name_is_as_the_table_has_it = "of another key", Some(Held::Name), KeptBy::ALL, Person::ALL;
    the_server_says_as_whom_each_cell_by_another_key_of_a_name_in_team_is_as_the_table_has_it = "of another key", Some(Held::NameInTeam), KeptBy::ALL, Person::ALL;
    the_server_says_as_whom_each_cell_by_another_key_of_a_name_by_x_is_as_the_table_has_it = "of another key", Some(Held::NameByAnInvitation), KeptBy::ALL, Person::ALL;
    the_server_says_as_whom_each_cell_by_another_key_of_a_name_in_team_by_x_is_as_the_table_has_it = "of another key", Some(Held::NameInTeamByAnInvitation), KeptBy::ALL, Person::ALL;
    the_server_says_as_whom_each_cell_since_a_key_came_of_a_name_is_as_the_table_has_it = "of a new key", Some(Held::Name), KeptBy::ALL, Person::ALL;
    the_server_says_as_whom_each_cell_since_a_key_came_of_a_name_in_team_is_as_the_table_has_it = "of a new key", Some(Held::NameInTeam), KeptBy::ALL, Person::ALL;
    the_server_says_as_whom_each_cell_since_a_key_came_of_a_name_by_x_is_as_the_table_has_it = "of a new key", Some(Held::NameByAnInvitation), KeptBy::ALL, Person::ALL;
    the_server_says_as_whom_each_cell_since_a_key_came_of_a_name_in_team_by_x_is_as_the_table_has_it = "of a new key", Some(Held::NameInTeamByAnInvitation), KeptBy::ALL, Person::ALL;
    the_server_says_as_whom_each_cell_since_a_key_came_and_led_of_a_name_in_team_is_as_the_table_has_it = OF_A_NEW_KEY_AND_LED, Some(Held::NameInTeam), KeptBy::ALL, Person::ALL;
    the_server_says_as_whom_each_cell_since_a_key_came_and_led_of_a_name_by_x_is_as_the_table_has_it = OF_A_NEW_KEY_AND_LED, Some(Held::NameByAnInvitation), KeptBy::ALL, Person::ALL;
    the_server_says_as_whom_each_cell_since_a_key_came_and_led_of_a_name_in_team_by_x_is_as_the_table_has_it = OF_A_NEW_KEY_AND_LED, Some(Held::NameInTeamByAnInvitation), KeptBy::ALL, Person::ALL;
}

/// Each crossing of the page lies in one part, each part holds a crossing, and each kept name is walked without a keeper too.
#[test]
fn the_server_says_as_whom_every_standing_of_the_table_is_walked() {
    let mut parts_with_a_crossing = BTreeSet::new();
    let mut in_none_or_several = Vec::new();
    for (kept, person) in
        Kept::all().flat_map(|kept| Person::ALL.iter().map(move |&person| (kept, person)))
    {
        let standing = Standing::of(kept, person).name;
        let places: Vec<usize> = PARTS_WALKED
            .iter()
            .enumerate()
            .filter(|(_, part)| part.standing == standing && part.holds(kept, person))
            .map(|(place, _)| place)
            .collect();
        if places.len() != 1 {
            in_none_or_several.push(format!("{kept:?} {person:?} is in {} parts", places.len()));
        }
        parts_with_a_crossing.extend(places);
    }

    assert_eq!(in_none_or_several, Vec::<String>::new());
    assert_eq!(parts_with_a_crossing.len(), PARTS_WALKED.len());
    assert_eq!(HELD_AS_WALKED_WITHOUT_A_KEEPER, Held::ALL);
}

/// Whatever is kept and whatever the person says, each cell lies in one row, and each row holds a cell.
#[test]
fn the_server_says_as_whom_each_cell_of_the_table_lies_in_one_row() {
    let mut cells_in_a_row = vec![0_usize; ROWS.len()];
    let mut in_none_or_several = Vec::new();
    let standings: BTreeSet<&str> = STANDINGS.values().map(|standing| standing.name).collect();
    for cell in standings.into_iter().flat_map(cells_of) {
        let places = cell.rows();
        if places.len() != 1 {
            in_none_or_several.push(format!("{cell:?} is in {} rows", places.len()));
        }
        for place in places {
            cells_in_a_row[place] += 1;
        }
    }
    let rows_of_no_cell: Vec<&[&str; 7]> = ROWS
        .iter()
        .zip(cells_in_a_row)
        .filter(|(_, cells)| *cells == 0)
        .map(|(row, _)| row)
        .collect();

    assert_eq!(in_none_or_several, Vec::<String>::new());
    assert_eq!(rows_of_no_cell, Vec::<&[&str; 7]>::new());
}
