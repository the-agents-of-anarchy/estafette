//! The MCP server of spec 3.10: six static tools over standard input and output, each answered once, as text that holds JSON.

use std::convert::Infallible;
use std::fmt;
use std::future::{Future, pending};
use std::io;
use std::num::{NonZeroU64, NonZeroUsize};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use iroh::RelayUrl;
use jiff::tz::TimeZone;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    JsonObject, ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::{MaybeSendFuture, QuitReason, RequestContext};
use rmcp::{ErrorData, RoleServer, ServerHandler, serve_server};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::spawn_blocking;
use tokio::time::Instant;

use crate::argument_shown::shown_in_a_refusal;
use crate::card::{DESCRIPTION_FIELD, PublicMapping};
use crate::card_files::{CardFiles, MemberCard};
use crate::clock::{MonotonicClock, MonotonicTime, before_deadline, later_by, paused_for};
use crate::config::{NetworkConfig, host_relay_url};
use crate::errors::{
    ASK_BEFORE_SENDING_AGAIN, DoctorCommand, ErrorCode, NOTHING_WAS_SENT, NoHostAnswers,
    PortNotLetGo,
};
use crate::event::{ClaimFailure, Event, InboxEvent, ProcessEvent, RunRecord, StateEvent};
use crate::file_to_send::{FileFault, FileNotSent, FileToSend};
use crate::handle::{Handle, LocalHandle, MAX_LOCAL_LENGTH};
use crate::inbox::reading::{InboxReading, ReadingPlace};
use crate::inbox::socket::InboxSocket;
use crate::inbox::whose::{Membership, NextChange, NotAttached, SessionMark, TellsWhose, Whose};
use crate::join_at_start::{ASKS_FOR_A_NAME_FOR, MayPass, Overruled, StandingBeforeAJoin};
use crate::local_time::local_time_text;
use crate::net::endpoint::{BoundEndpoint, CounterSnapshot, LocationKind, SnapshotMoment};
use crate::net::placement::{EndpointNotBound, HeldPort};
use crate::next_change::next_change_of;
use crate::node::{
    BroadcastResult, ClaimedCard, DEPARTURE_WAIT, Delivery, Exit, Identity, MembersHere, Network,
    Node, NodeEffects, Session, ShutdownSignal, Undelivered, forward_standard_input,
    snapshot_due_after,
};
use crate::note::{Note, Notes};
use crate::peers::{MetMember, Peer, Status};
use crate::refused_join::{Got, Lack, NoMember, RefusedJoin};
use crate::session_keys::{KeyAsked, KeyLocks, KeyToTake, MemberToJoin, TakenKey, WayToAName};
use crate::session_start::{KeptOut, NetworkToJoin, SessionNetwork, SessionStart};
use crate::shown_card::{
    CARD_FIELD, CardOfAMember, CardRefused, LinkedCard, TimeZoneNow, WRITTEN_FIELD,
};
use crate::waited_reading::{not_read_in_time, read_in_time};

/// The server name of spec 3.10, given to the harness in the server info.
const SERVER_NAME: &str = "estafette";
/// How many forwarded bytes of standard input the pipe to the MCP library holds before the forwarder waits; the forwarder buffers the rest itself.
const SERVER_INPUT_BUFFER_BYTES: usize = 64 * 1024;
/// The JSON Schema keyword naming the type of a value.
const SCHEMA_TYPE_KEY: &str = "type";
/// The JSON Schema type of a tool's arguments.
const SCHEMA_OBJECT_TYPE: &str = "object";
/// The JSON Schema keyword listing the arguments an object accepts.
const SCHEMA_PROPERTIES_KEY: &str = "properties";
/// The JSON Schema keyword listing the arguments an object must carry.
const SCHEMA_REQUIRED_KEY: &str = "required";
/// The JSON Schema keyword that refuses arguments an object does not list.
const SCHEMA_ADDITIONAL_PROPERTIES_KEY: &str = "additionalProperties";
/// The JSON Schema keyword naming the type of each element of an array.
const SCHEMA_ITEMS_KEY: &str = "items";
/// The JSON Schema keyword bounding a number from below.
const SCHEMA_MINIMUM_KEY: &str = "minimum";
/// The JSON Schema keyword bounding a string's length.
const SCHEMA_MAX_LENGTH_KEY: &str = "maxLength";
/// The JSON Schema type of a text argument.
const SCHEMA_STRING_TYPE: &str = "string";
/// The JSON Schema type of a list argument.
const SCHEMA_ARRAY_TYPE: &str = "array";
/// The JSON Schema type of a yes-or-no argument.
const SCHEMA_BOOLEAN_TYPE: &str = "boolean";
/// The JSON Schema type of a whole-number argument.
const SCHEMA_INTEGER_TYPE: &str = "integer";
/// The argument carrying the name a session joins under, or that of the member it asks about, spec/five-tools.md decisions 8 and 9.
pub const NAME_ARGUMENT: &str = "name";
/// The argument by which a session asks for the members it met that are not here.
const AWAY_ARGUMENT: &str = "away";
/// What is told of a call of `peers` that names one member and asks for all who are away.
const NAME_BESIDE_AWAY: &str = "`name` and `away` do not go together; give the name of one member, or `away: true` for all who are away.";
/// The argument by which a session asks for a card of a new name, spec/five-tools.md decision 8.
const NEW_ARGUMENT: &str = "new";
/// The argument carrying the path of the text file that a member links as its card.
const CARD_ARGUMENT: &str = "card";
/// The argument naming whom a text goes to, spec 3.10.
const TO_ARGUMENT: &str = "to";
/// The argument carrying the whole path of the file to send, spec/a-file-goes-to-a-member.md point 3.
const PATH_ARGUMENT: &str = "path";
/// The argument carrying the text of a message, spec/five-tools.md decisions 10 and 11.
const MESSAGE_ARGUMENT: &str = "message";
/// The argument telling how many of the newest messages to give again, spec/five-tools.md decision 12.
const LAST_ARGUMENT: &str = "last";

/// The status of a member that is here.
const STATUS_HERE: &str = "here";
/// The path to a member that this session holds no connection to.
const NO_PATH_YET: &str = "none yet";
/// What stands between the first line of a card and what follows it.
const LINE_BREAK: &str = "\n";

/// How long a join at the start waits before it asks again for what the keeper did not hand over: chosen, not measured, so that a name let go is taken well within a second.
const KEEPER_ASKED_AGAIN_AFTER: Duration = Duration::from_millis(100);

/// The side effects the server runs on, initialized by the composition root.
pub struct ServerEffects {
    /// The node's own side effects, handed to the node at the join, and used by the server to write its own events through `node.report`.
    pub node: NodeEffects,
    /// The locks by which a key has one session on this machine.
    pub key_locks: KeyLocks,
    /// The zone this machine tells its time in now.
    pub time_zone: TimeZoneNow,
}

/// Serves the six tools over the standard streams until the end of standard input or a signal, joining at once under the name it starts with where there is one and telling whose it is at the inbox socket until it has departed, then says how the session ended.
pub async fn serve(
    standard_input: impl AsyncRead + Unpin + Send + 'static,
    standard_output: impl AsyncWrite + Unpin + Send + 'static,
    signals: mpsc::UnboundedReceiver<ShutdownSignal>,
    start: SessionStart,
    effects: ServerEffects,
) -> Exit {
    let report = Arc::clone(&effects.node.report);
    let monotonic = Arc::clone(&effects.node.monotonic);
    let session = Arc::new(Session::new(Arc::clone(&report), Arc::clone(&monotonic)));
    let name = start.name.clone();
    let server = Arc::new(Server::new(Arc::clone(&session), start, effects));
    server.effects.node.inbox.tell_whose_by(&server);
    let joining = name.map(|name| tokio::spawn(Arc::clone(&server).join_at_start(name)));
    let tools = Tools::OfASession(Arc::clone(&server));
    let exit = serve_until_the_end(
        (standard_input, standard_output),
        signals,
        &session,
        ToolServer { tools, report },
        monotonic,
    )
    .await;
    if let Some(joining) = joining {
        joining.abort();
    }
    drop(server);
    exit
}

/// Serves the six tools over the standard streams until the end of standard input or a signal to a session that a cause keeps out for as long as this process runs, which they answer, beside its inbox socket where one could be made.
pub async fn serve_a_session_kept_out(
    standard_input: impl AsyncRead + Unpin + Send + 'static,
    standard_output: impl AsyncWrite + Unpin + Send + 'static,
    signals: mpsc::UnboundedReceiver<ShutdownSignal>,
    kept_out: SessionKeptOut,
    inbox: Option<Arc<InboxSocket>>,
    monotonic: MonotonicClock,
) -> Exit {
    let report = Arc::clone(&kept_out.report);
    let session = Session::new(Arc::clone(&report), Arc::clone(&monotonic));
    let kept_out = Arc::new(kept_out);
    if let Some(inbox) = &inbox {
        inbox.tell_whose_by(&kept_out);
    }
    let tools = Tools::OfNoSession(Arc::clone(&kept_out));
    let exit = serve_until_the_end(
        (standard_input, standard_output),
        signals,
        &Arc::new(session),
        ToolServer { tools, report },
        monotonic,
    )
    .await;
    drop((kept_out, inbox));
    exit
}

/// Has the server answer over the standard streams until the session ends, then says how it ended.
async fn serve_until_the_end(
    (standard_input, standard_output): (
        impl AsyncRead + Unpin + Send + 'static,
        impl AsyncWrite + Unpin + Send + 'static,
    ),
    signals: mpsc::UnboundedReceiver<ShutdownSignal>,
    session: &Arc<Session>,
    server: ToolServer,
    monotonic: MonotonicClock,
) -> Exit {
    let (server_input, forwarded_input) = tokio::io::simplex(SERVER_INPUT_BUFFER_BYTES);
    let (input_ended, end_of_input) = oneshot::channel();
    let reporting = Arc::clone(&server.report);
    let forwarding = tokio::spawn(forward_standard_input(
        standard_input,
        forwarded_input,
        input_ended,
        move |failure| reporting(InboxEvent::StandardInputFailed(failure).into()),
    ));
    let recording = tokio::spawn(record_while_unclaimed(
        Arc::clone(session),
        monotonic,
        Arc::clone(&server.report),
    ));
    let answering = tokio::spawn(answer_until_closed(server, server_input, standard_output));
    let exit = session
        .run_until_exit(end_of_input, signals, DEPARTURE_WAIT)
        .await;
    forwarding.abort();
    recording.abort();
    answering.abort();
    exit
}

/// Records a snapshot of no counters at each state snapshot interval until the session claims a card, whose node then records its own.
async fn record_while_unclaimed(
    session: Arc<Session>,
    monotonic: MonotonicClock,
    report: RunRecord,
) {
    loop {
        monotonic.reached(snapshot_due_after(monotonic.now())).await;
        if !session.is_unclaimed() {
            return;
        }
        report(
            StateEvent::Counters(CounterSnapshot::without_endpoint(SnapshotMoment::Interval))
                .into(),
        );
    }
}

/// Answers MCP requests from the input on the output until the client closes the input, recording a failed handshake or a failed answering task.
async fn answer_until_closed(
    server: ToolServer,
    input: impl AsyncRead + Unpin + Send + 'static,
    output: impl AsyncWrite + Unpin + Send + 'static,
) {
    let report = Arc::clone(&server.report);
    match serve_server(server, (input, output)).await {
        Ok(running) => {
            if let Ok(QuitReason::JoinError(failure)) | Err(failure) = running.waiting().await {
                report(InboxEvent::AnsweringFailed(failure).into());
            }
        }
        Err(failure) => report(InboxEvent::HandshakeFailed(Box::new(failure)).into()),
    }
}

/// The handler of the MCP requests of this process.
struct ToolServer {
    tools: Tools,
    report: RunRecord,
}

/// What answers the six tools.
enum Tools {
    /// The one session of this process, which joins as its agent or its start calls for it.
    OfASession(Arc<Server>),
    /// What keeps every session out for as long as this process runs.
    OfNoSession(Arc<SessionKeptOut>),
}

impl ToolServer {
    /// The one text that answers the call, recorded with its outcome.
    async fn answered(
        &self,
        request: CallToolRequestParams,
    ) -> Result<CallToolResult, serde_json::Error> {
        let tool = ToolName::named(&request.name);
        let outcome = self.tools.answer(tool, request).await;
        let failure = match &outcome {
            Ok(answer) => answer.failure(),
            Err(failure) => Some(failure),
        };
        (self.report)(InboxEvent::tool_answered(tool, failure.cloned()).into());
        tool_result(&outcome, failure.is_some())
    }
}

impl Tools {
    /// The answer of the tool, `bad_request` for a name no tool has.
    async fn answer(
        &self,
        tool: Option<ToolName>,
        request: CallToolRequestParams,
    ) -> Result<Answer, ErrorCode> {
        let tool = tool.ok_or_else(|| no_such_tool(&request.name))?;
        let arguments = request.arguments.unwrap_or_default();
        match self {
            Self::OfASession(server) => server.answer_unless_superseded(tool, arguments).await,
            Self::OfNoSession(kept_out) => Err(kept_out.refusal_of(tool, arguments)),
        }
    }

    /// What an agent that was given no name does to have one.
    fn way_to_a_name(&self) -> WayToAName {
        match self {
            Self::OfASession(server) => server.start.keys.way_to_a_name(),
            Self::OfNoSession(kept_out) => kept_out.way_to_a_name,
        }
    }
}

/// A session that a cause keeps out for as long as this process runs, judged once.
pub struct SessionKeptOut {
    cause: KeptOut,
    was_met_by_a_join: watch::Sender<bool>,
    way_to_a_name: WayToAName,
    mark: Option<SessionMark>,
    report: RunRecord,
}

impl SessionKeptOut {
    /// The session kept out by the cause, whose join at the start is refused by it where the server was given a name.
    #[must_use]
    pub fn by(
        cause: KeptOut,
        name: Option<Handle>,
        way_to_a_name: WayToAName,
        mark: Option<SessionMark>,
        report: RunRecord,
    ) -> Self {
        let was_met_by_a_join = watch::Sender::new(name.is_some());
        if let Some(name) = name {
            report(
                ProcessEvent::JoinAtStartRefused {
                    name,
                    code: told_that_it_is_kept_out(&cause),
                }
                .into(),
            );
        }
        Self {
            cause,
            was_met_by_a_join,
            way_to_a_name,
            mark,
            report,
        }
    }

    /// Why the tool does nothing: its own arguments, or the cause, which a call of `join` meets and every other call is told once one has.
    fn refusal_of(&self, tool: ToolName, arguments: JsonObject) -> ErrorCode {
        match Call::of(tool, arguments) {
            Err(refusal) => refusal,
            Ok(Call::Join(input)) => match handle_given_as(NAME_ARGUMENT, &input.name) {
                Err(refusal) => refusal,
                Ok(_name) => {
                    let refusal = told_that_it_is_kept_out(&self.cause);
                    self.was_met_by_a_join.send_replace(true);
                    (self.report)(
                        ProcessEvent::ClaimRefused {
                            code: refusal.clone(),
                        }
                        .into(),
                    );
                    refusal
                }
            },
            Ok(
                Call::Peers(_)
                | Call::Send(_)
                | Call::Broadcast(_)
                | Call::SendFile(_)
                | Call::Inbox(_),
            ) => self.told_past_a_join(),
        }
    }

    /// What every call but one of `join` is told now.
    fn told_past_a_join(&self) -> ErrorCode {
        if *self.was_met_by_a_join.borrow() {
            told_that_it_is_kept_out(&self.cause)
        } else {
            ErrorCode::NotJoined
        }
    }
}

impl TellsWhose for SessionKeptOut {
    fn whose(&self) -> Whose {
        Whose {
            mark: self.mark.clone(),
            membership: Membership::refused_with(&self.told_past_a_join()),
            network: None,
        }
    }

    fn next_change(&self) -> NextChange {
        Box::pin(next_change_of(&self.was_met_by_a_join))
    }
}

/// What a session is told that the cause keeps out.
fn told_that_it_is_kept_out(cause: &KeptOut) -> ErrorCode {
    RefusedJoin::from(cause.clone()).into()
}

/// A call of a tool whose arguments match its inputs.
enum Call {
    Join(JoinInput),
    Peers(PeersAsked),
    Send(SendInput),
    Broadcast(BroadcastInput),
    SendFile(SendFileInput),
    Inbox(InboxInput),
}

impl Call {
    /// The call of the tool with the arguments, `bad_request` where they do not match its inputs.
    fn of(tool: ToolName, arguments: JsonObject) -> Result<Self, ErrorCode> {
        Ok(match tool {
            ToolName::Join => Self::Join(input_of(tool, arguments)?),
            ToolName::Peers => Self::Peers(PeersAsked::by(input_of(tool, arguments)?)?),
            ToolName::Send => Self::Send(input_of(tool, arguments)?),
            ToolName::Broadcast => Self::Broadcast(input_of(tool, arguments)?),
            ToolName::SendFile => Self::SendFile(input_of(tool, arguments)?),
            ToolName::Inbox => Self::Inbox(input_of(tool, arguments)?),
        })
    }
}

/// The six tools for the one session of this process.
struct Server {
    session: Arc<Session>,
    join_gate: tokio::sync::Mutex<()>,
    standing: StandingBeforeAJoin,
    /// The name under which this machine knows the network that was handed over last, or that a join will be handed.
    network: watch::Sender<Option<Handle>>,
    is_letting_an_endpoint_go: Arc<AtomicBool>,
    start: SessionStart,
    reading_place: ReadingPlace,
    effects: ServerEffects,
}

impl Server {
    /// A server whose session has not joined yet, with the join it makes at its start.
    fn new(session: Arc<Session>, start: SessionStart, effects: ServerEffects) -> Self {
        Self {
            session,
            join_gate: tokio::sync::Mutex::const_new(()),
            standing: StandingBeforeAJoin::under(start.name.clone()),
            network: watch::Sender::new(start.network.clone()),
            is_letting_an_endpoint_go: Arc::default(),
            start,
            reading_place: ReadingPlace::default(),
            effects,
        }
    }

    /// The answer of the tool, refused before it looks at anything where this session is superseded, and after it where that came about meanwhile and the answer does not tell how a message ended.
    async fn answer_unless_superseded(
        &self,
        tool: ToolName,
        arguments: JsonObject,
    ) -> Result<Answer, ErrorCode> {
        self.refuse_once_superseded(tool)?;
        self.session.look_at_card().await;
        let outcome = self.answer(tool, arguments).await;
        if !outcome
            .as_ref()
            .is_ok_and(Answer::tells_how_a_message_ended)
        {
            self.refuse_once_superseded(tool)?;
        }
        outcome
    }

    /// Refuses a tool that needs the network in a session that has left it to a later one of its key.
    fn refuse_once_superseded(&self, tool: ToolName) -> Result<(), ErrorCode> {
        let is_superseded = || self.session.node().is_ok_and(|node| node.is_superseded());
        if tool.needs_the_network() && is_superseded() {
            Err(ErrorCode::Superseded)
        } else {
            Ok(())
        }
    }

    /// Ends once this session leaves the network to a later one of its key or stops, never where it is in none at this call.
    fn membership_ended(&self) -> impl Future<Output = ()> + Send + use<> {
        let node = self.session.node().ok();
        let ended = node
            .filter(|node| !node.is_superseded())
            .map(|node| node.membership_ended());
        async move {
            match ended {
                Some(ended) => ended.await,
                None => pending().await,
            }
        }
    }

    /// The answer of the tool called with the arguments, or the error code it fails with.
    async fn answer(&self, tool: ToolName, arguments: JsonObject) -> Result<Answer, ErrorCode> {
        let result = match Call::of(tool, arguments)? {
            Call::Join(input) => self.join(input).await,
            Call::Peers(asked) => self.peers(asked).await,
            Call::Send(input) => self.send(input).await,
            Call::Broadcast(input) => self.broadcast(input).await,
            Call::SendFile(input) => self.send_file(input).await,
            Call::Inbox(InboxInput { last }) => {
                return self.inbox(last).await.map(Answer::Inbox);
            }
        }?;
        Ok(Answer::Noted(if result.failure().is_some() {
            result
        } else {
            result.noting(self.notes_of_the_join_at_start())
        }))
    }

    /// Who is here, who was met and is away, or all this session knows of the one member asked about.
    async fn peers(&self, asked: PeersAsked) -> Result<NotedResult, ErrorCode> {
        let node = self.joined_node().await?;
        match asked {
            PeersAsked::WhoIsHere => Ok(members_here(
                node.own_handle(),
                &node.peers(),
                node.members_away().len(),
                node.card_refusal(),
                self.effects.node.inbox.not_attached(),
            )),
            PeersAsked::WhoIsAway => Ok(members_away(node.members_away()).into()),
            PeersAsked::OneMember(MemberName(name)) => {
                Ok(ToolResult::Member(self.known_member(&node, &name)?).into())
            }
        }
    }

    /// All this session knows of the one member of the name, here or not.
    fn known_member(&self, node: &Node, name: &str) -> Result<KnownMember, ErrorCode> {
        if is_ones_own_name(node, name) {
            return Err(ErrorCode::OwnName);
        }
        let zone = (self.effects.time_zone)();
        match known_under(node, name) {
            (Some(peer), met) => Ok(KnownMember::listed(
                &peer,
                met.map(|met| met.card),
                node.held_path_kind(&peer.card),
                zone,
            )),
            (None, Some(met)) => Ok(KnownMember::no_longer_listed(met, zone)),
            (None, None) => Err(ErrorCode::MemberUnknown),
        }
    }

    /// Sends the message to the one member the input names, by the send algorithm of spec 3.10, and tells how that ended.
    async fn send(&self, input: SendInput) -> Result<NotedResult, ErrorCode> {
        let node = self.joined_node().await?;
        let MemberName(to) = input.to;
        refuse_to_send_to_oneself(&node, &to)?;
        let delivery = node.send(&to, &input.message).await;
        self.told_ending(&node, to, delivery)
    }

    /// Sends the file at the input's path to the one member it names, by the way of a message, and tells how that ended.
    async fn send_file(&self, input: SendFileInput) -> Result<NotedResult, ErrorCode> {
        let node = self.joined_node().await?;
        let MemberName(to) = input.to;
        refuse_to_send_to_oneself(&node, &to)?;
        let file = read_apart_from_the_loop(input.path, &*self.effects.node.monotonic).await?;
        let delivery = node.send_file(&to, file).await;
        self.told_ending(&node, to, delivery)
    }

    /// What the sender is told of how its one send to the name ended.
    fn told_ending(
        &self,
        node: &Node,
        to: String,
        delivery: Result<Delivery, Undelivered>,
    ) -> Result<NotedResult, ErrorCode> {
        match self.ending_of(node, &to, delivery) {
            SendEnding::Arrived { attached } => Ok(ToolResult::Arrived {
                delivered: true,
                not_attached: if attached { Vec::new() } else { vec![to] },
            }
            .into()),
            SendEnding::NotArrived(cause) => Err(cause),
            SendEnding::NobodyKnows => Ok(ToolResult::NobodyKnows {
                unknown: format!("{to} may or may not have it. {ASK_BEFORE_SENDING_AGAIN}"),
            }
            .into()),
        }
    }

    /// How one send to the name ended, recorded with the cause its sender is told.
    fn ending_of(
        &self,
        node: &Node,
        to: &str,
        delivery: Result<Delivery, Undelivered>,
    ) -> SendEnding {
        let told = delivery.map_err(|undelivered| {
            undelivered.told_as(|code| self.why_not_arrived(node, to, code))
        });
        (self.effects.node.report)(InboxEvent::send_answered(to, &told).into());
        match told.map_err(ErrorCode::from) {
            Ok(delivery) => SendEnding::Arrived {
                attached: delivery.attached,
            },
            Err(code) if code.may_follow_an_arrival() => SendEnding::NobodyKnows,
            Err(cause) => SendEnding::NotArrived(cause),
        }
    }

    /// The cause of a message that did not arrive as its sender is told it: that this session has left to a later one of its key, whatever else stood in the way, that no host answers, where that is why nobody of the name is known, that this session is ending, where its stop ended the dial, or that the member has left, where it has.
    fn why_not_arrived(&self, node: &Node, to: &str, code: ErrorCode) -> ErrorCode {
        match code {
            code if node.is_superseded() && !code.may_follow_an_arrival() => ErrorCode::Superseded,
            ErrorCode::NameUnknown => self
                .no_host_answers(node)
                .map_or(ErrorCode::NameUnknown, ErrorCode::NoHostAnswers),
            ErrorCode::Unreachable if self.session.node().is_err() => ErrorCode::SendEndedByTheStop,
            ErrorCode::Unreachable | ErrorCode::Refused if has_left(node, to) => {
                ErrorCode::MemberLeft
            }
            ErrorCode::NameAmbiguous
            | ErrorCode::TooLarge
            | ErrorCode::Unreachable
            | ErrorCode::Refused
            | ErrorCode::Timeout
            | ErrorCode::AnswerLost
            | ErrorCode::AnswerUnreadable
            | ErrorCode::NotJoined
            | ErrorCode::StillJoining { .. }
            | ErrorCode::JoiningAgain { .. }
            | ErrorCode::NameStillInUse { .. }
            | ErrorCode::KeeperStillFails { .. }
            | ErrorCode::NotJoinedAtStart { .. }
            | ErrorCode::JoinRefused(_)
            | ErrorCode::MemberUnknown
            | ErrorCode::OwnName
            | ErrorCode::SentToOneself
            | ErrorCode::NoHostAnswers(_)
            | ErrorCode::NobodyNamed
            | ErrorCode::MemberLeft
            | ErrorCode::SessionEnding
            | ErrorCode::SendEndedByTheStop
            | ErrorCode::FileNotSent(_)
            | ErrorCode::FileNotWritten
            | ErrorCode::BadRequest { .. }
            | ErrorCode::AlreadyJoined { .. }
            | ErrorCode::CardRefused(_)
            | ErrorCode::CardNotReplaced(_)
            | ErrorCode::KeyWasHanded
            | ErrorCode::Superseded
            | ErrorCode::ArgumentNotAName { .. } => code,
        }
    }

    /// What is told of a network that names a host while none answers and this session has met no member since its start, none in every other state.
    fn no_host_answers(&self, node: &Node) -> Option<NoHostAnswers> {
        (!node.keeps_to_this_machine() && node.has_met_nobody_and_no_host_answers()).then(|| {
            NoHostAnswers {
                doctor: self.doctor_command(),
            }
        })
    }

    /// Sends the message once to each member the input names, and tells whom it reached, whom it did not by cause, and whom nobody can know of.
    async fn broadcast(&self, input: BroadcastInput) -> Result<NotedResult, ErrorCode> {
        let node = self.joined_node().await?;
        let mut names: Vec<String> = Vec::new();
        for MemberName(name) in input.to {
            refuse_to_send_to_oneself(&node, &name)?;
            if !names.contains(&name) {
                names.push(name);
            }
        }
        if names.is_empty() {
            return Err(ErrorCode::NobodyNamed);
        }
        let results = node.broadcast(&names, &input.message).await;
        Ok(
            ToolResult::Broadcast(BroadcastEnding::of(results.into_iter().map(
                |BroadcastResult { to, outcome }| {
                    let ending = self.ending_of(&node, &to, outcome);
                    (to, ending)
                },
            )))
            .into(),
        )
    }

    /// The messages that came since this tool last answered, or the last so many, noting why no more come to a superseded session and what the join at the start left to tell.
    async fn inbox(&self, last: Option<NonZeroU64>) -> Result<InboxReading, ErrorCode> {
        let node = self.joined_node().await?;
        let further = self
            .notes_of_the_join_at_start()
            .after(node.is_superseded().then_some(Note::Superseded));
        Ok(self.reading_place.read(
            &self.effects.node.inbox,
            last,
            &(self.effects.time_zone)(),
            further,
        ))
    }

    /// The node this session has joined with, for every tool but `join`, awaiting the join at the start and telling what the last join was refused for.
    async fn joined_node(&self) -> Result<Arc<Node>, ErrorCode> {
        match self.session.node() {
            Err(ErrorCode::NotJoined) => {
                self.standing.awaited(&*self.effects.node.monotonic).await?;
                self.session.node()
            }
            joined_or_ending => joined_or_ending,
        }
    }

    /// Joins the network under the input's name for the life of this session, or answers a session that has joined under it as the first time, recording once why it did neither.
    async fn join(&self, input: JoinInput) -> Result<NotedResult, ErrorCode> {
        self.joined_by_a_call(input)
            .await
            .map_err(|refusal| self.recorded(refusal))
    }

    /// The answer of a join that the agent calls for, refused for its own words before it touches the join at the start, whose end a join of the same name shares and a join of another brings about; what it is refused for past its words stands for every later call.
    async fn joined_by_a_call(&self, input: JoinInput) -> Result<NotedResult, JoinRefusal> {
        let name = self.name_to_join_under(&input.name)?;
        let linked = match input.card {
            Some(path) => Some(self.good_card_at(path).await?),
            None => None,
        };
        let asked = if input.new {
            self.start.keys.of_a_new_member()?
        } else {
            self.start.keys.of_a_kept_member()
        };
        if asked.is_made_as_it_is_taken() {
            self.standing.make_way().await;
        } else if self.standing.is_under_way_under(&name) {
            member_to_join_as(&name, asked)?;
            self.standing.shared_end().await?;
        }
        let _one_call_at_a_time = self.join_gate.lock().await;
        match self.session.node() {
            Ok(node) => {
                self.refuse_a_second_name(&name)?;
                if let Some(linked) = linked {
                    node.show_card(linked);
                }
                self.standing.settle();
                Ok(self.answer_of_a_join(&name, &node))
            }
            Err(ErrorCode::NotJoined) => match self.joined_as(&name, asked, linked).await {
                Ok(node) => {
                    self.standing.settle();
                    Ok(self.answer_of_a_join(&name, &node))
                }
                Err(refusal) => {
                    self.standing.a_call_was_refused(refusal.lack());
                    Err(refusal)
                }
            },
            Err(ending) => Err(ending.into()),
        }
    }

    /// The node of a join that the agent calls for under the name, in the network handed over now and as the member whose key is asked for, once what the join at the start does has made way.
    async fn joined_as(
        &self,
        name: &Handle,
        asked: KeyAsked<'_>,
        linked: Option<LinkedCard>,
    ) -> Result<Arc<Node>, JoinRefusal> {
        let network = self.network_to_join().await?;
        self.standing.a_call_has(Got::Network, name);
        let member = member_to_join_as(name, asked)?;
        let key = self.key_taken_of(&member).await?;
        self.standing.a_call_has(Got::Key, name);
        self.standing.make_way().await;
        self.refuse_a_second_name(name)?;
        let linked = match linked {
            Some(linked) => Some(linked),
            None => self.card_of_the_start(name).await,
        };
        let Ok(node) = self
            .joined_with(network, member, linked, key, pending::<Infallible>())
            .await?;
        Ok(node)
    }

    /// Joins the network under the name this server was started with, by the way of `join`, unless the agent calls for another name first.
    async fn join_at_start(self: Arc<Self>, name: Handle) {
        let asks_until = later_by(self.effects.node.monotonic.now(), ASKS_FOR_A_NAME_FOR);
        match self.joined_once_free(&name, asks_until).await {
            Ok(Ok(_node)) => self.standing.joined(),
            Ok(Err(Overruled)) => self.standing.settle(),
            Err(refusal) => {
                if let Some(name) = self.standing.refused(refusal.of_the_join()) {
                    (self.effects.node.report)(refusal.of_a_join_at_start(name));
                }
            }
        }
    }

    /// The node of a join under the name of a member that is kept, tried again until the deadline after each refusal that may pass, or none once the agent calls for another name.
    async fn joined_once_free(
        &self,
        name: &Handle,
        asks_until: Instant,
    ) -> Result<Result<Arc<Node>, Overruled>, JoinRefusal> {
        let mut handed = None;
        loop {
            let looked = tokio::select! {
                biased;
                overruled = self.standing.overruled() => return Ok(Err(overruled)),
                looked = self.network_and_key_for(name, &mut handed) => looked,
            };
            let refusal = match looked {
                Ok((network, member, key)) => {
                    self.standing.name_is_taken();
                    let linked = self.card_of_the_start(name).await;
                    return self
                        .joined_with(network, member, linked, key, self.standing.overruled())
                        .await;
                }
                Err(refusal) => refusal,
            };
            let clock = &*self.effects.node.monotonic;
            let Some(met) = MayPass::of(&refusal).filter(|_met| clock.now() < asks_until) else {
                return Err(refusal.into());
            };
            let was_waited_for = met.was_waited_for();
            self.standing.look_met(met);
            if !was_waited_for {
                paused_for(clock, KEEPER_ASKED_AGAIN_AFTER).await;
            }
        }
    }

    /// One look of the join at the start for what it needs: the network, which is asked for until it is handed over once, and the key of the member that is kept under the name.
    async fn network_and_key_for(
        &self,
        name: &Handle,
        handed: &mut Option<NetworkToJoin>,
    ) -> Result<(NetworkToJoin, MemberToJoin<'_>, TakenKey), RefusedJoin> {
        let network = match handed {
            Some(network) => network.clone(),
            None => handed.insert(self.network_to_join().await?).clone(),
        };
        let member = member_to_join_as(name, self.start.keys.of_a_kept_member())?;
        let key = self.key_taken_of(&member).await?;
        Ok((network, member, key))
    }

    /// The network that this session is handed for a join, asked for now.
    async fn network_to_join(&self) -> Result<NetworkToJoin, RefusedJoin> {
        let handed = (self.start.ask_for_the_network)()
            .await
            .map_err(RefusedJoin::from)?;
        let at_the_keeper = handed.network.keeping.name_at_the_keeper();
        self.network
            .send_replace(at_the_keeper.or(self.start.network.as_ref()).cloned());
        Ok(handed)
    }

    /// The member's key taken for this process, by the locks of this machine and, where a keeper has it, by the keeper.
    async fn key_taken_of(&self, member: &MemberToJoin<'_>) -> Result<TakenKey, RefusedJoin> {
        member
            .take_key(
                &self.effects.key_locks,
                &self.effects.node.monotonic,
                &self.effects.node.report,
            )
            .await
    }

    /// The file at the path linked as this member's card, refused with what that leaves undone.
    async fn good_card_at(&self, path: PathBuf) -> Result<LinkedCard, ErrorCode> {
        LinkedCard::good_at(
            path,
            Arc::clone(&self.effects.time_zone),
            &*self.effects.node.monotonic,
        )
        .await
        .map_err(|refusal| {
            if self.session.claimed_card().is_some() {
                ErrorCode::CardNotReplaced(refusal)
            } else {
                ErrorCode::CardRefused(refusal)
            }
        })
    }

    /// The card this server was started with, whatever stands at its path, for a session under the name of that start, or under any where the start gave none.
    async fn card_of_the_start(&self, name: &Handle) -> Option<LinkedCard> {
        let is_of_the_name = self.start.name.as_ref().is_none_or(|own| own == name);
        let path = self.start.card.clone().filter(|_path| is_of_the_name)?;
        let time_zone = Arc::clone(&self.effects.time_zone);
        Some(LinkedCard::whatever_stands_at(path, time_zone, &*self.effects.node.monotonic).await)
    }

    /// The node of a join as the member whose key is taken, showing the others the linked card, started for the life of this session, or why the join was given up first.
    async fn joined_with<GivenUp>(
        &self,
        network: NetworkToJoin,
        member: MemberToJoin<'_>,
        linked: Option<LinkedCard>,
        key: TakenKey,
        given_up: impl Future<Output = GivenUp>,
    ) -> Result<Result<Arc<Node>, GivenUp>, JoinRefusal> {
        let MemberToJoin { name, public, .. } = member;
        let identity = Identity {
            card_key: key.secret_key().clone(),
            requested_handle: name.clone().into(),
            public,
        };
        match self
            .start_node(&name, network, identity, linked, given_up)
            .await?
        {
            Ok(node) => Ok(Ok(self.session.claim(name, node, key)?)),
            Err(given_up) => Ok(Err(given_up)),
        }
    }

    /// What a session that has joined under the name is told.
    fn answer_of_a_join(&self, name: &Handle, node: &Node) -> NotedResult {
        NotedResult::from(ToolResult::Joined {
            joined: node.own_handle().as_str().to_owned(),
            attached: self.effects.node.inbox.not_attached(),
        })
        .noting(self.notes_of_a_join(name, node))
    }

    /// The name of the card a join asks for, which is this session's own where it is asked for by its own name.
    fn name_to_join_under(&self, name: &str) -> Result<Handle, ErrorCode> {
        match self.session.claimed_card() {
            Some(claimed) if claimed.handle.as_str() == name => Ok(claimed.card),
            _ => handle_given_as(NAME_ARGUMENT, name),
        }
    }

    /// Refuses a name other than the one this session has joined under.
    fn refuse_a_second_name(&self, name: &Handle) -> Result<(), ErrorCode> {
        match self.session.claimed_card() {
            Some(claimed) if claimed.card != *name => {
                Err(ErrorCode::AlreadyJoined { name: claimed.card })
            }
            _ => Ok(()),
        }
    }

    /// What is unusual about a join under the name: that the others know this member by another, what keeps it from meeting them, and that it is another member after a restart.
    fn notes_of_a_join(&self, name: &Handle, node: &Node) -> Notes {
        let renamed = other_name_of(name, node).map(|known_as| Note::KnownByAnotherName {
            asked_for: name.clone(),
            known_as,
        });
        renamed
            .into_iter()
            .chain(self.reach_of(node))
            .chain(self.start.keys.after_a_restart())
            .collect()
    }

    /// What the join at the start notes now, for the first answer that can tell the agent, nothing in a superseded session, which none of it is true of.
    fn notes_of_the_join_at_start(&self) -> Notes {
        let node = self.session.node().ok();
        match (self.session.claimed_card(), node) {
            (Some(joined), Some(node))
                if !node.is_superseded() && self.standing.is_to_tell_its_notes() =>
            {
                self.notes_of_a_join(&joined.card, &node)
            }
            (Some(_) | None, Some(_) | None) => Notes::default(),
        }
    }

    /// The command that checks the served network.
    fn doctor_command(&self) -> DoctorCommand {
        self.effects.node.doctor.clone()
    }

    /// Builds the endpoint under the card key in the network, starts the node of the member of the name on it, and returns once its effective handle is assigned, or, where the node does not start or the join is given up first, once the endpoint is let go for the next join.
    async fn start_node<GivenUp>(
        &self,
        name: &Handle,
        to_join: NetworkToJoin,
        identity: Identity,
        linked: Option<LinkedCard>,
        given_up: impl Future<Output = GivenUp>,
    ) -> Result<Result<Node, GivenUp>, JoinRefusal> {
        let NetworkToJoin {
            network: SessionNetwork { config, keeping },
            bind_endpoint,
            read_registry_keys,
        } = to_join;
        let relays = known_host_relays(&config);
        let network = Network::new(config, keeping)
            .map_err(|refused| ClaimFailure::NetworkRefused(self.doctor_command(), refused))?;
        let is_own_port_held = self.is_letting_an_endpoint_go.load(Ordering::SeqCst);
        let endpoint = bind_endpoint(
            identity.card_key.clone(),
            *network.keys().gate_key(),
            relays,
            Arc::clone(&self.effects.node.monotonic),
        )
        .await
        .map_err(|unbound| match unbound {
            EndpointNotBound::PortHeld(HeldPort(port)) if is_own_port_held => {
                ClaimFailure::OwnPortNotLetGo(self.doctor_command(), PortNotLetGo(port))
            }
            unbound => ClaimFailure::EndpointUnbound(self.doctor_command(), unbound),
        })?;
        self.standing.a_call_has(Got::Endpoint, name);
        let bound = endpoint.endpoint().clone();
        let close_wait = endpoint.close_wait_before_another();
        let started = tokio::select! {
            biased;
            given_up = given_up => Ok(Err(given_up)),
            started = Node::start_showing(
                endpoint,
                identity,
                network,
                MembersHere {
                    read_registry_keys,
                    keeper: self.start.keys.keeper(),
                },
                self.effects.node.clone(),
                linked,
            ) => {
                started.map(Ok).map_err(|not_started| {
                    ClaimFailure::NodeNotStarted(self.doctor_command(), not_started).into()
                })
            }
        };
        if !matches!(started, Ok(Ok(_))) {
            self.let_go_awaited_for(close_wait, bound).await;
        }
        started
    }

    /// Lets the endpoint go on a task of its own, which goes on past the wait where the close outlasts it.
    async fn let_go_awaited_for(&self, wait: Duration, endpoint: BoundEndpoint) {
        let is_letting_go = Arc::clone(&self.is_letting_an_endpoint_go);
        is_letting_go.store(true, Ordering::SeqCst);
        let letting_go = tokio::spawn(async move {
            endpoint.let_go().await;
            is_letting_go.store(false, Ordering::SeqCst);
        });
        let clock = &*self.effects.node.monotonic;
        before_deadline(clock, Some(later_by(clock.now(), wait)), letting_go).await;
    }

    /// Writes the refusal to the run record, and returns the error code the join answers with.
    fn recorded(&self, refusal: JoinRefusal) -> ErrorCode {
        let answered = refusal.answered_code();
        (self.effects.node.report)(refusal.into());
        answered
    }

    /// Whom the session can meet, told where its network names no host or none answers yet, and none where nothing keeps it from the others.
    fn reach_of(&self, node: &Node) -> Option<Note> {
        if node.keeps_to_this_machine() {
            return Some(Note::NetworkWithoutAHost {
                reach: self.start.reach_without_a_host(),
            });
        }
        self.no_host_answers(node).map(Note::NoHostAnswers)
    }
}

impl TellsWhose for Server {
    fn whose(&self) -> Whose {
        let membership = match self.session.joined() {
            Ok((_claimed, node)) if node.is_superseded() => {
                Membership::refused_with(&ErrorCode::Superseded)
            }
            Ok((ClaimedCard { card: name, .. }, node)) => Membership::Joined {
                known_as: other_name_of(&name, &node),
                name: name.as_str().to_owned(),
            },
            Err(ErrorCode::NotJoined) => self.standing.membership(),
            Err(ending) => Membership::ending(&ending),
        };
        Whose {
            mark: self.start.mark.clone(),
            membership,
            network: self
                .network
                .borrow()
                .as_ref()
                .map(|network| network.as_str().to_owned()),
        }
    }

    fn next_change(&self) -> NextChange {
        let claimed = self.session.next_claim();
        let standing_changed = self.standing.next_change();
        let network_changed = next_change_of(&self.network);
        let membership_ended = self.membership_ended();
        Box::pin(async move {
            tokio::select! {
                () = claimed => {}
                () = standing_changed => {}
                () = network_changed => {}
                () = membership_ended => {}
            }
        })
    }
}

impl ServerHandler for ToolServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(SERVER_NAME, env!("CARGO_PKG_VERSION")))
            .with_instructions(instructions_with(self.tools.way_to_a_name()))
    }

    fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<ListToolsResult, ErrorData>> + MaybeSendFuture + '_ {
        std::future::ready(Ok(ListToolsResult::with_all_items(
            ToolName::ALL.map(ToolName::tool).to_vec(),
        )))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        self.answered(request)
            .await
            .map(CallToolResponse::from)
            .map_err(|error| ErrorData::internal_error(error.to_string(), None))
    }
}

/// What `initialize` tells an agent, as decision 18 of spec/five-tools.md words it, with the way to a name for an agent that was given none.
fn instructions_with(way_to_a_name: WayToAName) -> String {
    format!(
        "estafette carries text messages and files between agents, each in a session of its own, here or elsewhere. Join once, with `join`, under the name you were given. If you were given none, {way_to_a_name}.\n\n\
    A message arrives only while both of you are here, and nothing waits for one who is away. `delivered` means that the member's estafette has it, not that it was read; what was not delivered, nobody has kept but you. A file that you send with `send_file` arrives as a file and stands in no conversation.\n\n\
    Unless messages appear to you by themselves, read `inbox` whenever you pause."
    )
}

/// The outcome as text that holds JSON, told to be a failure or none by the protocol's own mark.
fn tool_result(
    outcome: &Result<Answer, ErrorCode>,
    is_failure: bool,
) -> Result<CallToolResult, serde_json::Error> {
    let text = match outcome {
        Ok(answer) => json_text(answer),
        Err(error) => json_text(error),
    }?;
    Ok(if is_failure {
        CallToolResult::error(text)
    } else {
        CallToolResult::success(text)
    })
}

/// The file at the path, read on a thread of its own, so that a slow disk holds up no other call, and refused where it was not read in time on the clock.
async fn read_apart_from_the_loop(
    path: PathBuf,
    clock: &dyn MonotonicTime,
) -> Result<FileToSend, ErrorCode> {
    let reading = {
        let path = path.clone();
        spawn_blocking(move || FileToSend::at(path))
    };
    let fault = match read_in_time(clock, reading).await {
        Some(Ok(read)) => return read.map_err(ErrorCode::FileNotSent),
        Some(Err(unfinished)) => io::Error::from(unfinished).into(),
        None => FileFault::Unreadable {
            cause: not_read_in_time(),
        },
    };
    Err(ErrorCode::FileNotSent(FileNotSent { path, fault }))
}

/// The answer as the one block of text a tool result holds.
fn json_text(answer: &impl Serialize) -> Result<Vec<ContentBlock>, serde_json::Error> {
    Ok(vec![ContentBlock::text(serde_json::to_string(answer)?)])
}

/// The relays of the configuration's hosts, which the endpoint's relay map starts from (spec 3.8).
fn known_host_relays(config: &NetworkConfig) -> Vec<RelayUrl> {
    config
        .hosts
        .iter()
        .filter_map(|host| host_relay_url(&host.relay))
        .collect()
}

/// The tool's arguments read as its input, `bad_request` with the first fault when they do not match its schema.
fn input_of<Input: DeserializeOwned>(
    tool: ToolName,
    arguments: JsonObject,
) -> Result<Input, ErrorCode> {
    let given = Value::Object(arguments);
    Input::deserialize(&given).map_err(|_mismatch| ErrorCode::BadRequest {
        fault: fault_told_by(
            tool,
            &fault_of(tool, &given).unwrap_or_else(|| {
                format!("the input does not match the schema of `{}`", tool.name())
            }),
        ),
    })
}

/// The refusal of a tool that is not there, with those that are.
fn no_such_tool(name: &str) -> ErrorCode {
    ErrorCode::BadRequest {
        fault: format!(
            "There is no tool `{}`. The tools are {}.",
            shown_in_a_refusal(name),
            quoted_and_joined(ToolName::ALL.map(ToolName::name))
        ),
    }
}

/// The fault as the tool tells it, first that nothing was sent where the tool sends.
fn fault_told_by(tool: ToolName, fault: &str) -> String {
    match tool {
        ToolName::Send | ToolName::Broadcast | ToolName::SendFile => {
            format!("{NOTHING_WAS_SENT}: {fault}.")
        }
        ToolName::Join | ToolName::Peers | ToolName::Inbox => format!("{fault}."),
    }
}

/// The first fault of arguments that do not match the tool's inputs: one that is missing, one the tool does not take, or one of another kind; none where they match.
fn fault_of(tool: ToolName, given: &Value) -> Option<String> {
    let inputs = tool.inputs();
    let missing = inputs
        .iter()
        .find(|input| input.is_required && given.get(input.name).is_none())
        .map(|input| format!("`{}` is missing; {} belongs there", input.name, input.kind));
    let not_taken = || {
        given
            .as_object()?
            .keys()
            .find(|key| inputs.iter().all(|input| input.name != key.as_str()))
            .map(|key| {
                format!(
                    "`{}` takes no `{}`; it takes {}",
                    tool.name(),
                    shown_in_a_refusal(key),
                    quoted_and_joined(inputs.iter().map(|input| input.name))
                )
            })
    };
    let of_another_kind = || {
        inputs
            .iter()
            .find_map(|input| input.fault_of(given.get(input.name)?))
    };
    missing.or_else(not_taken).or_else(of_another_kind)
}

/// The names, each in code marks, as a sentence lists them.
fn quoted_and_joined(names: impl IntoIterator<Item = &'static str>) -> String {
    let mut quoted: Vec<String> = names.into_iter().map(|name| format!("`{name}`")).collect();
    match (quoted.pop(), quoted.is_empty()) {
        (Some(last), false) => format!("{} and {last}", quoted.join(", ")),
        (last, _) => last.unwrap_or_default(),
    }
}

/// The handle given as the argument, refused in the words of the command line when it is none.
///
/// # Errors
/// `ArgumentNotAName`, which shows no value that may hold a secret.
pub fn handle_given_as(argument: &'static str, value: &str) -> Result<Handle, ErrorCode> {
    value.parse().map_err(|rule| ErrorCode::ArgumentNotAName {
        argument,
        value: shown_in_a_refusal(value).to_owned(),
        rule,
    })
}

/// The member of the name with the key asked for, its card made first where a new one is and card files keep it, and all that a join is refused for before it takes anything.
fn member_to_join_as<'keys>(
    name: &Handle,
    asked: KeyAsked<'keys>,
) -> Result<MemberToJoin<'keys>, RefusedJoin> {
    let (public, key) = match asked {
        KeyAsked::OfAStandingCard(files) => kept_in_card_files(files, name)?,
        KeyAsked::OfANewCard(files) => {
            files.make_card(name)?;
            kept_in_card_files(files, name)?
        }
        KeyAsked::Handed(key) => (PublicMapping::default(), KeyToTake::Handed(key)),
        KeyAsked::MadeByThisRun(key) => (PublicMapping::default(), KeyToTake::MadeByThisRun(key)),
        KeyAsked::AtAKeeper(keeper, member) => (
            PublicMapping::default(),
            KeyToTake::AtAKeeper { keeper, member },
        ),
    };
    Ok(MemberToJoin {
        name: name.clone(),
        public,
        key,
    })
}

/// What the name's card shows of its member, and the key kept beside it.
fn kept_in_card_files<'keys>(
    files: &'keys CardFiles,
    name: &Handle,
) -> Result<(PublicMapping, KeyToTake<'keys>), NoMember> {
    let MemberCard { public_key, public } = files.kept_card(name)?;
    Ok((public, KeyToTake::InCardFiles { files, public_key }))
}

/// The arguments of `join`, claiming a card that stands when `new` is absent.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JoinInput {
    name: String,
    #[serde(default)]
    new: bool,
    card: Option<PathBuf>,
}

/// The arguments of `peers`, asking who is here when both are absent.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PeersInput {
    name: Option<MemberName>,
    #[serde(default)]
    away: bool,
}

/// What a call of `peers` asks for.
enum PeersAsked {
    WhoIsHere,
    WhoIsAway,
    OneMember(MemberName),
}

impl PeersAsked {
    /// What the input asks for, refused where it names one member and asks for all who are away.
    fn by(input: PeersInput) -> Result<Self, ErrorCode> {
        match (input.name, input.away) {
            (None, false) => Ok(Self::WhoIsHere),
            (None, true) => Ok(Self::WhoIsAway),
            (Some(name), false) => Ok(Self::OneMember(name)),
            (Some(_), true) => Err(ErrorCode::BadRequest {
                fault: NAME_BESIDE_AWAY.to_owned(),
            }),
        }
    }
}

/// The arguments of `send`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SendInput {
    to: MemberName,
    message: String,
}

/// The arguments of `broadcast`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BroadcastInput {
    to: Vec<MemberName>,
    message: String,
}

/// The arguments of `send_file`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SendFileInput {
    to: MemberName,
    path: PathBuf,
}

/// The name of a member as a tool takes it, no longer than any local name of spec 3.1.
#[derive(Deserialize)]
#[serde(try_from = "String")]
struct MemberName(String);

impl TryFrom<String> for MemberName {
    type Error = &'static str;

    fn try_from(name: String) -> Result<Self, &'static str> {
        if name.chars().count() > MAX_LOCAL_LENGTH {
            Err("a name longer than any member's")
        } else {
            Ok(Self(name))
        }
    }
}

/// The arguments of `inbox`, reading what came since it last answered when `last` is absent.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InboxInput {
    last: Option<NonZeroU64>,
}

/// What a tool answers when it did what it was asked.
#[derive(Serialize)]
#[serde(untagged)]
enum ToolResult {
    Joined {
        joined: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        attached: Option<NotAttached>,
    },
    Here {
        you: String,
        here: Vec<MemberInBrief>,
        #[serde(skip_serializing_if = "Option::is_none")]
        away: Option<NonZeroUsize>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        not_attached: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        attached: Option<NotAttached>,
    },
    Away {
        away: Vec<MemberInBrief>,
    },
    Member(KnownMember),
    Arrived {
        delivered: bool,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        not_attached: Vec<String>,
    },
    NobodyKnows {
        unknown: String,
    },
    Broadcast(BroadcastEnding),
}

impl ToolResult {
    /// Whether this answer tells its sender how a message ended, which stays true whatever becomes of the session.
    const fn tells_how_a_message_ended(&self) -> bool {
        match self {
            Self::Arrived { .. } | Self::NobodyKnows { .. } | Self::Broadcast(_) => true,
            Self::Joined { .. } | Self::Here { .. } | Self::Away { .. } | Self::Member(_) => false,
        }
    }

    /// The failure this answer is, which only a broadcast that certainly reached nobody is, by its first cause.
    fn failure(&self) -> Option<&ErrorCode> {
        match self {
            Self::Broadcast(ending) => ending.failure(),
            Self::Joined { .. }
            | Self::Here { .. }
            | Self::Away { .. }
            | Self::Member(_)
            | Self::Arrived { .. }
            | Self::NobodyKnows { .. } => None,
        }
    }

    /// The members this answer names at whose end nothing picks up messages.
    fn not_attached(&self) -> &[String] {
        match self {
            Self::Here { not_attached, .. } | Self::Arrived { not_attached, .. } => not_attached,
            Self::Broadcast(ending) => &ending.not_attached,
            Self::Joined { .. }
            | Self::Away { .. }
            | Self::Member(_)
            | Self::NobodyKnows { .. } => &[],
        }
    }

    /// That nothing takes up the messages of this session, where the answer tells so.
    const fn own_not_attached(&self) -> Option<NotAttached> {
        match self {
            Self::Joined { attached, .. } | Self::Here { attached, .. } => *attached,
            Self::Away { .. }
            | Self::Member(_)
            | Self::Arrived { .. }
            | Self::NobodyKnows { .. }
            | Self::Broadcast(_) => None,
        }
    }
}

/// What a tool that needs the network did, with what is unusual about it.
#[derive(Serialize)]
struct NotedResult {
    #[serde(flatten)]
    result: ToolResult,
    #[serde(rename = "note", skip_serializing_if = "Notes::is_empty")]
    notes: Notes,
}

impl From<ToolResult> for NotedResult {
    /// The result with the notes that follow from whose messages it says nothing takes up, those of members it names or this session's own.
    fn from(result: ToolResult) -> Self {
        let names_unattached = !result.not_attached().is_empty();
        let of_this_session = result.own_not_attached();
        Self {
            notes: names_unattached
                .then_some(Note::UnattachedMembers)
                .into_iter()
                .chain(of_this_session.map(|NotAttached| Note::NothingTakesUpMessages))
                .collect(),
            result,
        }
    }
}

impl NotedResult {
    /// The same result, with the further notes after its own.
    fn noting(self, further: Notes) -> Self {
        Self {
            notes: self.notes.and(further),
            ..self
        }
    }

    /// The failure this result is, by its first cause.
    fn failure(&self) -> Option<&ErrorCode> {
        self.result.failure()
    }
}

/// What a call is answered whose tool did what it was asked: that of the inbox takes no note once it is read, since its messages leave room for those it was read with alone.
#[derive(Serialize)]
#[serde(untagged)]
enum Answer {
    Noted(NotedResult),
    Inbox(InboxReading),
}

impl Answer {
    /// Whether this answer tells its sender how a message ended, which stays true whatever becomes of the session.
    const fn tells_how_a_message_ended(&self) -> bool {
        match self {
            Self::Noted(noted) => noted.result.tells_how_a_message_ended(),
            Self::Inbox(_) => false,
        }
    }

    /// The failure this answer is, by its first cause.
    fn failure(&self) -> Option<&ErrorCode> {
        match self {
            Self::Noted(noted) => noted.failure(),
            Self::Inbox(_) => None,
        }
    }
}

/// How one send ended for its sender: the message arrived, it did not, or nobody can know.
enum SendEnding {
    Arrived { attached: bool },
    NotArrived(ErrorCode),
    NobodyKnows,
}

/// A member among others, by its name and what it says of itself in one line.
#[derive(Serialize)]
struct MemberInBrief {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
}

impl MemberInBrief {
    /// The peer by its name and the description its card shows, none where it shows no text.
    fn here(peer: &Peer) -> Self {
        Self {
            name: peer.effective_handle.as_str().to_owned(),
            description: card_shown_by(peer).description,
        }
    }

    /// The member met that is away, by the name it last had and the description it last showed.
    fn away(met: MetMember) -> Self {
        Self {
            name: met.name.as_str().to_owned(),
            description: met.card.description,
        }
    }
}

/// All a session knows of one member.
#[derive(Serialize)]
struct KnownMember {
    name: String,
    status: &'static str,
    #[serde(flatten)]
    while_here: Option<WhileHere>,
    last_heard: String,
    #[serde(flatten)]
    said_of_itself: SaidOfItself,
    #[serde(skip_serializing_if = "JsonObject::is_empty")]
    public: JsonObject,
}

/// What is told of a member only while it is here: the way a message takes to it, and whether something at its end picks messages up.
#[derive(Serialize)]
struct WhileHere {
    path: &'static str,
    attached: bool,
}

impl KnownMember {
    /// The listed peer as this session knows it now, by what it said of itself as a member met, or by its entry where so many are away that it is not told of as one, heard at a time told in the zone.
    fn listed(
        peer: &Peer,
        said: Option<CardOfAMember>,
        path_kind: Option<LocationKind>,
        zone: TimeZone,
    ) -> Self {
        let said_of_itself = SaidOfItself::by(said.unwrap_or_else(|| card_shown_by(peer)));
        let public = said_of_itself.left_untold_of(public_mapping_of(peer));
        Self {
            name: peer.effective_handle.as_str().to_owned(),
            status: word_of(peer.status),
            while_here: matches!(peer.status, Status::Online).then_some(WhileHere {
                path: match path_kind {
                    Some(kind @ (LocationKind::Direct | LocationKind::Relay)) => kind.word(),
                    Some(LocationKind::Other) | None => NO_PATH_YET,
                },
                attached: peer.attached,
            }),
            last_heard: local_time_text(peer.last_seen, zone),
            said_of_itself,
            public,
        }
    }

    /// The member met that the peers do not hold, last heard at a time told in the zone.
    fn no_longer_listed(met: MetMember, zone: TimeZone) -> Self {
        Self {
            name: met.name.as_str().to_owned(),
            status: word_of(met.status),
            while_here: None,
            last_heard: local_time_text(met.last_heard, zone),
            said_of_itself: SaidOfItself::by(met.card),
            public: JsonObject::new(),
        }
    }
}

/// The word an answer tells the status by.
const fn word_of(status: Status) -> &'static str {
    match status {
        Status::Online => STATUS_HERE,
        Status::Unreachable { .. } | Status::Gone { .. } => status.wire_word(),
    }
}

/// What a member says of itself: its whole card and when that was written, or, of one that shows no card, its description.
#[derive(Serialize)]
#[serde(untagged)]
enum SaidOfItself {
    Card {
        card: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        written: Option<String>,
    },
    Description {
        #[serde(skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },
}

impl SaidOfItself {
    /// What the member shows, by its card where it shows one.
    fn by(member: CardOfAMember) -> Self {
        match whole_card_of(&member) {
            Some(card) => Self::Card {
                card,
                written: member.written,
            },
            None => Self::Description {
                description: member.description,
            },
        }
    }

    /// The public mapping without what is told here, a card holding the description as its first line.
    fn left_untold_of(&self, mut public: JsonObject) -> JsonObject {
        let told: &[&str] = match self {
            Self::Card { .. } => &[DESCRIPTION_FIELD, CARD_FIELD, WRITTEN_FIELD],
            Self::Description {
                description: Some(_),
            } => &[DESCRIPTION_FIELD],
            Self::Description { description: None } => &[],
        };
        public.retain(|field, _shown| !told.contains(&field.as_str()));
        public
    }
}

/// The whole text of the card a member shows, its first line and all that follows it, none where the member shows a description alone.
fn whole_card_of(member: &CardOfAMember) -> Option<String> {
    let shows_a_card = member.card.is_some() || member.written.is_some();
    shows_a_card.then(|| {
        [&member.description, &member.card]
            .into_iter()
            .flatten()
            .map(String::as_str)
            .collect::<Vec<&str>>()
            .join(LINE_BREAK)
    })
}

/// What the peer's entry shows of its card, nothing until a mapping arrives.
fn card_shown_by(peer: &Peer) -> CardOfAMember {
    peer.public
        .as_deref()
        .map(CardOfAMember::shown_by)
        .unwrap_or_default()
}

/// What the peer's card shows, nothing until a valid mapping arrives.
fn public_mapping_of(peer: &Peer) -> JsonObject {
    peer.public
        .as_deref()
        .and_then(|bytes| serde_json::from_slice(bytes).ok())
        .unwrap_or_default()
}

/// Why a join claimed no card: a refusal answered with its code, or a failure recorded under its own event.
enum JoinRefusal {
    /// The words of its call or the state of this session, which no other call is told.
    OfTheCall(ErrorCode),
    Refused(RefusedJoin),
    Failed(Box<ClaimFailure>),
}

impl From<ErrorCode> for JoinRefusal {
    fn from(code: ErrorCode) -> Self {
        if let ErrorCode::JoinRefused(refusal) = code {
            Self::Refused(refusal)
        } else {
            Self::OfTheCall(code)
        }
    }
}

impl From<RefusedJoin> for JoinRefusal {
    fn from(refusal: RefusedJoin) -> Self {
        Self::Refused(refusal)
    }
}

impl From<ClaimFailure> for JoinRefusal {
    fn from(failure: ClaimFailure) -> Self {
        Self::Failed(Box::new(failure))
    }
}

impl JoinRefusal {
    /// The event of a join under the name that nobody called for, so that standard error alone tells of it at once.
    fn of_a_join_at_start(self, name: Handle) -> Event {
        match self {
            refused @ (Self::OfTheCall(_) | Self::Refused(_)) => ProcessEvent::JoinAtStartRefused {
                name,
                code: refused.answered_code(),
            }
            .into(),
            Self::Failed(failure) => (*failure).into(),
        }
    }

    /// The refusal of the join past the words of its call, none where it is of the call alone.
    fn of_the_join(&self) -> Option<RefusedJoin> {
        match self {
            Self::OfTheCall(_) => None,
            Self::Refused(refusal) => Some(refusal.clone()),
            Self::Failed(failure) => Some(failure.lack().into()),
        }
    }

    /// What the join lacked, none where it is of the call alone or of a name in use.
    fn lack(&self) -> Option<Lack> {
        match self.of_the_join() {
            Some(RefusedJoin::ForLackOf(lack)) => Some(lack),
            Some(RefusedJoin::NameInUse(_)) | None => None,
        }
    }

    /// The error code the join answers with.
    fn answered_code(&self) -> ErrorCode {
        match self {
            Self::OfTheCall(code) => code.clone(),
            Self::Refused(refusal) => refusal.clone().into(),
            Self::Failed(failure) => failure.answered_code(),
        }
    }
}

impl From<JoinRefusal> for Event {
    fn from(refusal: JoinRefusal) -> Self {
        match refusal {
            refused @ (JoinRefusal::OfTheCall(_) | JoinRefusal::Refused(_)) => {
                ProcessEvent::ClaimRefused {
                    code: refused.answered_code(),
                }
                .into()
            }
            JoinRefusal::Failed(failure) => (*failure).into(),
        }
    }
}

/// How a broadcast ended, each part left out where it is empty.
#[derive(Default, Serialize)]
struct BroadcastEnding {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    delivered: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    not_delivered: Vec<NotDelivered>,
    #[serde(skip_serializing_if = "Option::is_none")]
    unknown: Option<NobodyKnowsOf>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    not_attached: Vec<String>,
}

/// The names a broadcast did not reach for one cause.
#[derive(Serialize)]
struct NotDelivered {
    to: Vec<String>,
    #[serde(flatten)]
    cause: ErrorCode,
}

/// The names of which nobody can know whether a broadcast reached them.
#[derive(Serialize)]
struct NobodyKnowsOf {
    to: Vec<String>,
    message: String,
}

impl BroadcastEnding {
    /// The endings of a broadcast's sends, told together, in the order given.
    fn of(endings: impl Iterator<Item = (String, SendEnding)>) -> Self {
        let mut told = Self::default();
        for (to, ending) in endings {
            match ending {
                SendEnding::Arrived { attached } => {
                    if !attached {
                        told.not_attached.push(to.clone());
                    }
                    told.delivered.push(to);
                }
                SendEnding::NotArrived(cause) => told.add_not_delivered(shown_recipient(to), cause),
                SendEnding::NobodyKnows => told
                    .unknown
                    .get_or_insert_with(|| NobodyKnowsOf {
                        to: Vec::new(),
                        message: format!(
                            "Each of these may or may not have it. {ASK_BEFORE_SENDING_AGAIN}"
                        ),
                    })
                    .to
                    .push(to),
            }
        }
        told
    }

    /// Adds the name to those not reached for the cause.
    fn add_not_delivered(&mut self, to: String, cause: ErrorCode) {
        match self
            .not_delivered
            .iter_mut()
            .find(|told| told.cause == cause)
        {
            Some(told) => told.to.push(to),
            None => self.not_delivered.push(NotDelivered {
                to: vec![to],
                cause,
            }),
        }
    }

    /// The first cause where it is certain that nobody has the message, none in every other state.
    fn failure(&self) -> Option<&ErrorCode> {
        if self.delivered.is_empty() && self.unknown.is_none() {
            self.not_delivered.first().map(|told| &told.cause)
        } else {
            None
        }
    }
}

/// What a broadcast shows of a recipient it did not reach: its text where that is a handle, whatever digits it holds, else what a refusal shows of it.
fn shown_recipient(recipient: String) -> String {
    if recipient.parse::<LocalHandle>().is_ok() {
        recipient
    } else {
        shown_in_a_refusal(&recipient).to_owned()
    }
}

/// This member's name and every other one that is here, naming those at whose end nothing picks up messages, with how many met are away and, where it is so, why this member's own card is refused and that nothing takes up its messages.
fn members_here(
    you: &LocalHandle,
    peers: &[Peer],
    away: usize,
    own_card: Option<CardRefused>,
    attached: Option<NotAttached>,
) -> NotedResult {
    let here = || peers.iter().filter(|peer| peer.status == Status::Online);
    NotedResult::from(ToolResult::Here {
        you: you.as_str().to_owned(),
        here: here().map(MemberInBrief::here).collect(),
        away: NonZeroUsize::new(away),
        not_attached: here()
            .filter(|peer| !peer.attached)
            .map(|peer| peer.effective_handle.as_str().to_owned())
            .collect(),
        attached,
    })
    .noting(own_card.map(Note::OwnCardRefused).into_iter().collect())
}

/// Every member met that is not here, in the order given.
fn members_away(away: Vec<MetMember>) -> ToolResult {
    ToolResult::Away {
        away: away.into_iter().map(MemberInBrief::away).collect(),
    }
}

/// The entry listed under the name and the member met under it, both none for a name this session knows no member by.
fn known_under(node: &Node, name: &str) -> (Option<Peer>, Option<MetMember>) {
    let met = node.member_met(name);
    let listed = node
        .peers()
        .into_iter()
        .find(|peer| peer.effective_handle.as_str() == name);
    (listed, met)
}

/// Whether the member of the name has left, however long ago.
fn has_left(node: &Node, name: &str) -> bool {
    let (listed, met) = known_under(node, name);
    let status = listed
        .map(|peer| peer.status)
        .or_else(|| met.map(|met| met.status));
    matches!(status, Some(Status::Gone { .. }))
}

/// The name by which the others know the member of the node, none where that is its own.
fn other_name_of(name: &Handle, node: &Node) -> Option<String> {
    let known_as = node.own_handle().as_str();
    (known_as != name.as_str()).then(|| known_as.to_owned())
}

/// Whether the name is this session's own.
fn is_ones_own_name(node: &Node, name: &str) -> bool {
    node.own_handle().as_str() == name
}

/// Refuses this session's own name among those to send to.
fn refuse_to_send_to_oneself(node: &Node, name: &str) -> Result<(), ErrorCode> {
    if is_ones_own_name(node, name) {
        Err(ErrorCode::SentToOneself)
    } else {
        Ok(())
    }
}

/// Declares the tool enum and the list of every tool from one list of tool names.
macro_rules! declared_tools {
    ($($tool:ident),+ $(,)?) => {
        /// The tools of spec/five-tools.md decision 7, the same before and after the join.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum ToolName {
            $($tool),+
        }

        impl ToolName {
            /// Every declared tool, in declaration order.
            const ALL: [Self; [$(Self::$tool),+].len()] = [$(Self::$tool),+];
        }
    };
}

declared_tools!(Join, Peers, Send, Broadcast, SendFile, Inbox);

impl ToolName {
    /// Whether the tool does its work in the network, so that a session which has left it refuses the tool.
    const fn needs_the_network(self) -> bool {
        match self {
            Self::Join | Self::Peers | Self::Send | Self::Broadcast | Self::SendFile => true,
            Self::Inbox => false,
        }
    }

    /// The tool a client calls by this name, if any.
    fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tool| tool.name() == name)
    }

    /// The name a client calls the tool by.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Join => "join",
            Self::Peers => "peers",
            Self::Send => "send",
            Self::Broadcast => "broadcast",
            Self::SendFile => "send_file",
            Self::Inbox => "inbox",
        }
    }

    /// The description given to the harness.
    const fn description(self) -> &'static str {
        match self {
            Self::Join => {
                "Join the network under your name. Call it once, before the others. `card` is the whole path of a text file whose name ends in `card.md`: every member of the network can read it from then on, and it need be given once."
            }
            Self::Peers => {
                "Who is here, and your own name. With a name: what that member says of itself, its status and the path to it. With `away: true`: those you met who are not here."
            }
            Self::Send => {
                "Send a text to one member. It arrives now or not at all, and the answer says which."
            }
            Self::Broadcast => "Send one text to several members.",
            Self::SendFile => {
                "Send a file to one member, by its whole path. It arrives as a file and stands in no conversation, now or not at all, and the answer says which."
            }
            Self::Inbox => {
                "The messages that came since you last called it, the oldest first; where `more` stands, call it again. If you lost your memory of them, `last: 20` gives the last twenty again; those from before a restart are gone."
            }
        }
    }

    /// The inputs the tool takes.
    const fn inputs(self) -> &'static [ToolInput] {
        match self {
            Self::Join => {
                const {
                    &[
                        ToolInput::required(NAME_ARGUMENT, InputKind::Text),
                        ToolInput::optional(NEW_ARGUMENT, InputKind::Switch),
                        ToolInput::optional(CARD_ARGUMENT, InputKind::Text),
                    ]
                }
            }
            Self::Peers => {
                const {
                    &[
                        ToolInput::optional(NAME_ARGUMENT, InputKind::MemberName),
                        ToolInput::optional(AWAY_ARGUMENT, InputKind::Switch),
                    ]
                }
            }
            Self::Send => {
                const {
                    &[
                        ToolInput::required(TO_ARGUMENT, InputKind::MemberName),
                        ToolInput::required(MESSAGE_ARGUMENT, InputKind::Text),
                    ]
                }
            }
            Self::Broadcast => {
                const {
                    &[
                        ToolInput::required(TO_ARGUMENT, InputKind::MemberNames),
                        ToolInput::required(MESSAGE_ARGUMENT, InputKind::Text),
                    ]
                }
            }
            Self::SendFile => {
                const {
                    &[
                        ToolInput::required(TO_ARGUMENT, InputKind::MemberName),
                        ToolInput::required(PATH_ARGUMENT, InputKind::Text),
                    ]
                }
            }
            Self::Inbox => const { &[ToolInput::optional(LAST_ARGUMENT, InputKind::CountFromOne)] },
        }
    }

    /// The schema of the tool's inputs, which takes no other key.
    fn input_schema(self) -> JsonObject {
        let inputs = self.inputs();
        let required: Vec<&str> = inputs
            .iter()
            .filter(|input| input.is_required)
            .map(|input| input.name)
            .collect();
        object_schema(
            inputs
                .iter()
                .map(|input| (input.name, input.kind.schema()))
                .collect(),
            &required,
        )
    }

    /// The tool as the tool list advertises it.
    fn tool(self) -> Tool {
        Tool::new(self.name(), self.description(), self.input_schema())
    }
}

/// One input of a tool.
struct ToolInput {
    name: &'static str,
    kind: InputKind,
    is_required: bool,
}

impl ToolInput {
    /// An input the tool is not called without.
    const fn required(name: &'static str, kind: InputKind) -> Self {
        Self {
            name,
            kind,
            is_required: true,
        }
    }

    /// An input the tool can be called without.
    const fn optional(name: &'static str, kind: InputKind) -> Self {
        Self {
            name,
            kind,
            is_required: false,
        }
    }

    /// What is wrong with the value given for this input, none where it belongs there or is a null that leaves the input out, as it does for every optional one but a switch.
    fn fault_of(&self, value: &Value) -> Option<String> {
        let is_left_out =
            value.is_null() && !self.is_required && !matches!(self.kind, InputKind::Switch);
        if is_left_out {
            None
        } else {
            self.kind.fault_of(&format!("`{}`", self.name), value)
        }
    }
}

/// What an input of a tool may be, shown as what belongs where it stands.
#[derive(Clone, Copy)]
enum InputKind {
    Text,
    MemberName,
    MemberNames,
    Switch,
    CountFromOne,
}

impl fmt::Display for InputKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text => formatter.write_str("a text"),
            Self::MemberName => {
                write!(formatter, "a name of at most {MAX_LOCAL_LENGTH} characters")
            }
            Self::MemberNames => write!(
                formatter,
                "a list of names of at most {MAX_LOCAL_LENGTH} characters"
            ),
            Self::Switch => formatter.write_str("`true` or `false`"),
            Self::CountFromOne => formatter.write_str("a whole number from 1 up"),
        }
    }
}

impl InputKind {
    /// The schema of a value of this kind.
    fn schema(self) -> Value {
        match self {
            Self::Text => typed(SCHEMA_STRING_TYPE, Vec::new()),
            Self::MemberName => typed(
                SCHEMA_STRING_TYPE,
                vec![(SCHEMA_MAX_LENGTH_KEY, Value::from(MAX_LOCAL_LENGTH))],
            ),
            Self::MemberNames => typed(
                SCHEMA_ARRAY_TYPE,
                vec![(SCHEMA_ITEMS_KEY, Self::MemberName.schema())],
            ),
            Self::Switch => typed(SCHEMA_BOOLEAN_TYPE, Vec::new()),
            Self::CountFromOne => typed(
                SCHEMA_INTEGER_TYPE,
                vec![(SCHEMA_MINIMUM_KEY, Value::from(1))],
            ),
        }
    }

    /// What is wrong with the value where one of this kind belongs, none where it is one.
    fn fault_of(self, place: &str, value: &Value) -> Option<String> {
        let is_of_the_kind = match (self, value) {
            (Self::Text, Value::String(_)) | (Self::Switch, Value::Bool(_)) => true,
            (Self::MemberName, Value::String(name)) => MemberName::try_from(name.clone()).is_ok(),
            (Self::CountFromOne, Value::Number(count)) => {
                count.as_u64().is_some_and(|count| count > 0)
            }
            (Self::MemberNames, Value::Array(names)) => {
                return names.iter().find_map(|name| {
                    Self::MemberName.fault_of(&format!("an item of {place}"), name)
                });
            }
            _ => false,
        };
        (!is_of_the_kind).then(|| format!("{place} is {}; {self} belongs there", self.found(value)))
    }

    /// What a value that is not of this kind is, its text never shown.
    fn found(self, value: &Value) -> String {
        match (self, value) {
            (Self::MemberName, Value::String(name)) => {
                format!("a text of {} characters", name.chars().count())
            }
            (_, Value::String(_)) => "a text".to_owned(),
            (_, Value::Array(_)) => "a list".to_owned(),
            (_, Value::Object(_)) => "an object".to_owned(),
            (_, Value::Null | Value::Bool(_) | Value::Number(_)) => {
                shown_in_a_refusal(&value.to_string()).to_owned()
            }
        }
    }
}

/// The schema of a value of one JSON type, with these further keywords.
fn typed(kind: &str, keywords: Vec<(&str, Value)>) -> Value {
    let mut schema = JsonObject::from_iter([(SCHEMA_TYPE_KEY.to_owned(), Value::from(kind))]);
    schema.extend(
        keywords
            .into_iter()
            .map(|(keyword, value)| (keyword.to_owned(), value)),
    );
    Value::Object(schema)
}

/// The schema of an object with these properties, these required, and no other key.
fn object_schema(properties: Vec<(&str, Value)>, required: &[&str]) -> JsonObject {
    let properties: JsonObject = properties
        .into_iter()
        .map(|(name, schema)| (name.to_owned(), schema))
        .collect();
    let mut schema = JsonObject::from_iter([
        (SCHEMA_TYPE_KEY.to_owned(), Value::from(SCHEMA_OBJECT_TYPE)),
        (SCHEMA_PROPERTIES_KEY.to_owned(), Value::Object(properties)),
    ]);
    if !required.is_empty() {
        schema.insert(
            SCHEMA_REQUIRED_KEY.to_owned(),
            Value::from(required.to_vec()),
        );
    }
    schema.insert(
        SCHEMA_ADDITIONAL_PROPERTIES_KEY.to_owned(),
        Value::Bool(false),
    );
    schema
}

#[cfg(test)]
pub mod tests {
    use std::collections::BTreeSet;
    use std::convert::Infallible;
    use std::fs;
    use std::future::ready;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use crate::net::endpoint::NodeEndpoint;
    use iroh::SecretKey;
    use iroh_gossip::ALPN as GOSSIP_ALPN;
    use serde_json::{Value, json};
    use tokio::io::{
        AsyncBufReadExt, AsyncWriteExt, BufReader, ReadHalf, SimplexStream, WriteHalf,
    };
    use tokio::sync::Notify;
    use tokio::task::JoinHandle;

    use super::*;
    use crate::card::Card;
    use crate::card::tests::description_lines;
    use crate::card_files::registry_keys;
    use crate::clock::{MonotonicTime, RuntimeClock, WorldInstant};
    use crate::config::{Host, HostOrigin};
    use crate::crypto::{NetworkKeys, NetworkSecret};
    use crate::dirs::scratch::scratch_environment;
    use crate::dirs::{
        CardsDirectoryOverride, Directories, DirectoryFilesystem, OperatingSystemFilesystem,
    };
    use crate::errors::tests::{SPEC_SUPERSEDED, told_that_no_member_is_kept};
    use crate::event::Event;
    use crate::event::test_fixtures::ENTRY_CREATED;
    use crate::inbox::buffer::ReceivedMessage;
    use crate::inbox::socket::{InboxSocket, ProcessTable};
    use crate::keeper::{Keeper, KeeperFailure};
    use crate::keys::render_public_key;
    use crate::net::direct::tests::{
        INTERVAL_MOMENT, INTRODUCE_KIND, MOMENT, REQUEST_SENT, SPEC_STATE_SNAPSHOT_INTERVAL,
        counters_snapshot_one_interval_on, was_taken_at,
    };
    use crate::net::endpoint::tests::QUIC_IDLE_TIMEOUT;
    use crate::net::endpoint::{DIRECT_ALPN, StartedRouter};
    use crate::net::gossip::tests::SPEC_JOIN_TIMEOUT;
    use crate::net::gossip::{GossipEvent, NetworkTopic};
    use crate::net::placement::{ChosenPlacement, EndpointPlacement};
    use crate::payload::{ZERO_MAC, ZERO_SIGNATURE, open_request, seal_request, seal_response};
    use crate::port_for_one_test::port_for_one_test;
    use crate::received_files::ReceivedFiles;
    use crate::seeded_draws::Draws;
    use crate::session_keys::tests::handed_key;
    use crate::session_keys::{KeySource, SessionKeys};
    use crate::session_start::BindEndpoint;
    use crate::shown_card::CardFault;
    use crate::sidecar;
    use crate::test_clocks::{CLAIM_PAUSE_WAITER, StandingClock};
    use crate::test_relays::every_relay_answers;
    use crate::test_waits::{
        BUILT_LOCK_RETRY_INTERVAL, OrFailTheTest, RecordedEvent, StandingDisk, answered_within,
        found_within, next_dial_from, record_dropping_every_event, recorded_events, recorded_until,
        run_with_one_blocking_thread, secret_key, wall_clock_ms,
    };
    use crate::tools_that_need_a_name::calls_that_need_a_name;
    use crate::trace::Clock;
    use crate::wire::{self, Payload, Request, Response, WIRE_LIMIT_BYTES};

    const NETWORK: &str = "acme";
    const NETWORK_SECRET_BYTE: u8 = 44;
    const OWNER_SEED: u8 = 45;
    const KEY_BYTES: usize = 32;
    const GATE_NONCE_BYTE: u8 = 46;
    const PIPE_BYTES: usize = 1 << 20;
    const RESPONSE_WAIT: Duration = Duration::from_secs(20);
    const CLIENT_PROTOCOL_VERSION: &str = "2025-06-18";
    const FIRST_PROCESS_ID: u32 = 41;
    const SECOND_PROCESS_ID: u32 = 42;
    const NOT_A_KEY: &str = "not a key";
    const MILLISECONDS_A_SECOND: u64 = 1000;
    /// The zone every server of these tests is told is its machine's.
    const TEST_ZONE_OFFSET: &str = "+05:30";
    const TEST_ZONE_OFFSET_SECONDS: i32 = 19_800;
    /// What a session is told at its start whose key hangs on no name.
    const INSTRUCTIONS_WITHOUT_A_WORD_OF_NEW: &str = "estafette carries text messages and files between agents, each in a session of its own, here or elsewhere. Join once, with `join`, under the name you were given. If you were given none, choose one that says what you do.\n\nA message arrives only while both of you are here, and nothing waits for one who is away. `delivered` means that the member's estafette has it, not that it was read; what was not delivered, nobody has kept but you. A file that you send with `send_file` arrives as a file and stands in no conversation.\n\nUnless messages appear to you by themselves, read `inbox` whenever you pause.";
    /// What a join notes in a network that names no host, in the words the member had under `reach`.
    pub const NOTE_WITHOUT_A_HOST: &str = "this network names no host: only members kept with you can meet you. To meet others, a person joins their network by its invitation, or gives this one a host; once a host is added, every session of this network must be started again";
    const NOTE_ON_THE_UNATTACHED: &str =
        "a member under `not_attached` reads its messages only when it next looks";
    const NOTHING_TAKES_UP_MESSAGES: &str =
        "Nothing takes up your messages here: read `inbox` whenever you pause.";
    const SPEC_TOOL_COUNT: usize = 6;
    const SPEC_LOCAL_HANDLE_MAX_CHARACTERS: usize = 74;
    const METHOD_NOT_FOUND_CODE: i64 = -32601;
    const UNREACHABLE_RELAY: &str = "https://relay.estafette.invalid/";
    const BOB_DESCRIPTION: &str = "reviews the parser";
    const MESSAGE_BODY: &str = "the parser review is ready";
    /// The shortest time between two states of a card going out, of decision 2 of the page on a member's card.
    const SPEC_CARD_INTERVAL: Duration = Duration::from_secs(10);
    const SPEC_OBSERVER_WAIT: Duration = Duration::from_millis(3000);
    const PEER_LISTED_WITHIN: Duration = Duration::from_millis(3000);
    const PATH_LISTED_WITHIN: Duration = Duration::from_secs(5);
    const PAST_THE_HOUR_A_MEMBER_STAYS_LISTED_MS: u64 = 3_600_001;
    const AMY_SEED: u8 = 51;
    const BOB_SEED: u8 = 52;
    const ZED_SEED: u8 = 53;
    const MADE_CARD_SEED: u8 = 56;
    const FIRST_HOST_SEED: u8 = 61;
    const SECOND_HOST_SEED: u8 = 62;
    const THIRD_HOST_SEED: u8 = 63;
    const FIRST_HOST_RELAY: &str = "https://relay.first.invalid/";
    const PLAIN_HTTP_HOST_RELAY: &str = "http://relay.plain.invalid/";
    const THIRD_HOST_RELAY: &str = "https://relay.third.invalid/";
    const LOOSE_SIDECAR_MODE: u32 = 0o644;
    const JOIN_SLACK_PAST_THE_JOIN_TIMEOUT: Duration = Duration::from_millis(3000);
    const NODE_TESTS_AT_ONCE_ON_GITHUBS_RUNNER: std::num::NonZeroUsize =
        std::num::NonZeroUsize::MIN;
    const WAKE_ASKED_WITHIN: Duration = Duration::from_secs(10);
    const SPEC_CALL_WAITS_FOR: Duration = Duration::from_secs(10);
    const EXECUTABLE_MODE: u32 = 0o700;
    /// The permission bits of a directory that its user may not enter, and of one that it may again.
    const CLOSED_MODE: u32 = 0o000;
    const OPEN_MODE: u32 = 0o700;
    /// A status with which a keeper neither refuses nor says that a key is held.
    const FAILED_STATUS: u8 = 7;
    const CLAIMED: &str = "process.claimed";
    const JOIN_AT_START_REFUSED: &str = "process.join_at_start_refused";
    /// A step of the clock that makes every later wake of a test its own.
    const APART_FROM_EVERY_OTHER_WAKE: Duration = Duration::from_millis(1);
    /// More tries for a name than one call of `join` makes: chosen, not measured.
    const LOCK_RETRY_WINDOWS_WAITED: usize = 3;

    /// A standing clock that notes every reading it gives and tells its watcher each time a waiter asks it to wake that waiter at a deadline.
    #[derive(Clone)]
    struct StandingClockTellingAsks {
        standing: StandingClock,
        readings: Arc<Mutex<Vec<tokio::time::Instant>>>,
        asks: Arc<tokio::sync::watch::Sender<()>>,
    }

    impl StandingClockTellingAsks {
        fn standing_now() -> Self {
            Self {
                standing: StandingClock::standing_now(),
                readings: Arc::new(Mutex::new(Vec::new())),
                asks: Arc::new(tokio::sync::watch::Sender::new(())),
            }
        }

        fn monotonic(&self) -> MonotonicClock {
            Arc::new(self.clone())
        }

        fn deadline_a_span_past_a_reading(&self, span: Duration) -> Option<tokio::time::Instant> {
            let now = self.standing.now();
            let readings = self.readings.lock().unwrap();
            self.standing
                .asked_deadlines()
                .into_iter()
                .find(|deadline| {
                    *deadline > now
                        && readings
                            .iter()
                            .any(|reading| reading.checked_add(span) == Some(*deadline))
                })
        }

        /// The deadline a waiter asked the clock to wake that waiter at, a span past a reading it gave, failing by the wait's name when none asks within the wait.
        async fn wake_asked_a_span_past_a_reading(
            &self,
            wait: &str,
            span: Duration,
        ) -> tokio::time::Instant {
            let mut asks = self.asks.subscribe();
            answered_within(
                WAKE_ASKED_WITHIN,
                &format!("wake asked of the clock for {wait} a span of {span:?} past a reading"),
                asks.wait_for(|()| self.deadline_a_span_past_a_reading(span).is_some()),
            )
            .await
            .or_fail_the_test()
            .expect("the clock holds the sender of its asks");
            self.deadline_a_span_past_a_reading(span)
                .expect("the wake stays asked")
        }

        /// Moves the clock to the deadline a waiter asked it to wake that waiter at, a span past a reading it gave, failing by the wait's name when none asks within the wait.
        async fn moved_to_the_wake_asked_a_span_past_a_reading(&self, wait: &str, span: Duration) {
            let deadline = self.wake_asked_a_span_past_a_reading(wait, span).await;
            self.standing
                .move_forward(deadline.saturating_duration_since(self.standing.now()));
        }

        /// Drives the clock through every wait the two joins make on it, each by name, and fails the test naming any wake asked of the clock after the winner's join timeout.
        async fn moved_through_the_waits_of_the_two_joins(&self) -> Infallible {
            self.standing.moved_through_the_claim_pauses().await;
            self.moved_to_the_wake_asked_a_span_past_a_reading(
                "the winner's join timeout",
                SPEC_JOIN_TIMEOUT,
            )
            .await;
            let deadlines_through_the_join_timeout = self.standing.asked_deadlines();
            self.asks
                .subscribe()
                .wait_for(|()| {
                    self.standing.asked_deadlines() != deadlines_through_the_join_timeout
                })
                .await
                .expect("the clock holds the sender of its asks");
            panic!("a wake was asked of the clock after the winner's join timeout")
        }
    }

    impl MonotonicTime for StandingClockTellingAsks {
        fn now(&self) -> tokio::time::Instant {
            let reading = self.standing.now();
            self.readings.lock().unwrap().push(reading);
            reading
        }

        fn reached(
            &self,
            deadline: tokio::time::Instant,
        ) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send>> {
            let waiting = self.standing.reached(deadline);
            self.asks.send_modify(|()| {});
            waiting
        }

        fn slept(&self) -> Duration {
            self.standing.slept()
        }

        fn world_reached(
            &self,
            deadline: WorldInstant,
        ) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send>> {
            let waiting = self.standing.world_reached(deadline);
            self.asks.send_modify(|()| {});
            waiting
        }
    }

    static NODE_TEST_SLOTS: std::sync::LazyLock<tokio::sync::Semaphore> =
        std::sync::LazyLock::new(|| {
            crate::test_slots::slots_of_this_machine(NODE_TESTS_AT_ONCE_ON_GITHUBS_RUNNER)
        });

    async fn node_slot() -> tokio::sync::SemaphorePermit<'static> {
        NODE_TEST_SLOTS.acquire().await.unwrap()
    }

    struct EveryProcessRuns;

    impl ProcessTable for EveryProcessRuns {
        fn is_known_to_run(&self, _process_id: u32) -> bool {
            true
        }
    }

    struct Machine {
        root: PathBuf,
    }

    impl Machine {
        fn new(tag: &str) -> Self {
            let root = crate::this_process_directory::fresh_directory_of_this_process_in(
                &std::env::temp_dir(),
                &format!("mcp-{tag}"),
            )
            .unwrap();
            Self { root }
        }

        fn directories(&self) -> Directories {
            Directories::establish(
                scratch_environment(&self.root),
                &OperatingSystemFilesystem::of_this_process().unwrap(),
                CardsDirectoryOverride::Offered(None),
            )
            .unwrap()
        }

        fn create_card(&self, name: &str, seed: u8) {
            let directories = self.directories();
            OperatingSystemFilesystem::of_this_process()
                .unwrap()
                .create_private_directory(&directories.cards_directory(&NETWORK.parse().unwrap()))
                .unwrap();
            sidecar::create_card(
                &directories.card_file(&NETWORK.parse().unwrap(), &name.parse().unwrap()),
                &directories.card_sidecar_file(&NETWORK.parse().unwrap(), &name.parse().unwrap()),
                &name.parse().unwrap(),
                [seed; KEY_BYTES],
            )
            .unwrap();
        }

        fn write_card_text(&self, name: &str, text: &str) {
            fs::write(self.card_path(name), text).unwrap();
        }

        fn card_path(&self, name: &str) -> PathBuf {
            self.directories()
                .card_file(&NETWORK.parse().unwrap(), &name.parse().unwrap())
        }

        /// The keys at a keeper that is asked for the key of the name in its second argument and does what the lines of the shell say.
        fn keys_at_a_keeper_that_does(&self, lines: &str) -> SessionKeys {
            let program = self.root.join("keeper");
            fs::write(&program, format!("#!/bin/sh\n{lines}\n")).unwrap();
            fs::set_permissions(&program, fs::Permissions::from_mode(EXECUTABLE_MODE)).unwrap();
            SessionKeys::AtAKeeper(Keeper::at(program))
        }

        fn sidecar_path(&self, name: &str) -> PathBuf {
            self.directories()
                .card_sidecar_file(&NETWORK.parse().unwrap(), &name.parse().unwrap())
        }

        async fn hold_card(&self, name: &str, seed: u8) -> sidecar::HeldSidecar {
            sidecar::claim(
                &self.sidecar_path(name),
                SecretKey::from_bytes(&[seed; KEY_BYTES])
                    .public()
                    .as_bytes(),
                &RuntimeClock,
            )
            .await
            .unwrap()
        }
    }

    impl Drop for Machine {
        fn drop(&mut self) {
            crate::scratch_removal::remove_when_the_test_ends(&self.root);
        }
    }

    /// The answer of `join` or of `peers` without a name as it reads in a session whose messages no client takes up, as nearly all of these tests have it, from what it reads beside one, whose note is no whole sentence.
    fn read_by_nobody(beside_a_client: &Value) -> Value {
        let mut told = beside_a_client.clone();
        told["attached"] = json!(false);
        told["note"] = beside_a_client["note"].as_str().map_or_else(
            || json!(NOTHING_TAKES_UP_MESSAGES),
            |note| json!(format!("{note}. {NOTHING_TAKES_UP_MESSAGES}")),
        );
        told
    }

    /// Writes a text file that a member can link as its card, and gives its path.
    fn write_linkable_card(machine: &Machine, name: &str, text: &str) -> PathBuf {
        let path = machine.root.join(format!("{name}.card.md"));
        fs::write(&path, text).unwrap();
        path
    }

    /// The refusal of the file at the path as a card while it holds nothing but blanks.
    fn refusal_of_a_blank_card(path: PathBuf) -> CardRefused {
        CardRefused {
            path,
            fault: CardFault::Blank,
        }
    }

    /// Fails unless the session shows the file at the path as its card, by the refusal it notes once that file is blank.
    async fn assert_shows_the_card_at(client: &mut Client, path: PathBuf) {
        fs::write(&path, " \n").unwrap();
        let told = client.answer("peers", json!({})).await;
        assert_eq!(
            told["note"],
            json!(format!(
                "{NOTHING_TAKES_UP_MESSAGES} {}",
                refusal_of_a_blank_card(path)
            )),
            "{told}"
        );
    }

    /// Makes the name's card on the machine, with the description as its own.
    fn create_described_card(machine: &Machine, name: &str, seed: u8, description: &str) {
        machine.create_card(name, seed);
        let own = fs::read_to_string(machine.card_path(name)).unwrap();
        machine.write_card_text(name, &format!("{own}{}", description_lines(description)));
    }

    /// A configured host of the network at the relay, never heard from.
    fn host_with_relay(seed: u8, relay: &str) -> Host {
        Host {
            id: crate::wire::WirePublicKey::from(
                SecretKey::from_bytes(&[seed; KEY_BYTES]).public(),
            ),
            relay: relay.to_owned(),
            ts: None,
            origin: HostOrigin::Configured,
        }
    }

    /// A host whose id is no key, beside which a node does not start though its endpoint is bound.
    fn host_no_node_starts_beside() -> Host {
        let not_a_curve_point = std::array::from_fn(|byte| if byte == 0 { 2 } else { 0 });
        Host {
            id: crate::wire::WirePublicKey::from_bytes(not_a_curve_point),
            ..host_with_relay(FIRST_HOST_SEED, UNREACHABLE_RELAY)
        }
    }

    fn network_config(hosts: Vec<Host>) -> NetworkConfig {
        NetworkConfig {
            secret: data_encoding::HEXLOWER.encode(&[NETWORK_SECRET_BYTE; KEY_BYTES]),
            owner: render_public_key(&SecretKey::from_bytes(&[OWNER_SEED; KEY_BYTES]).public()),
            hosts,
        }
    }

    fn bind_counted(binds: &Arc<AtomicUsize>) -> BindEndpoint {
        let binds = Arc::clone(binds);
        let bind = bind_alone();
        Arc::new(move |card_key, gate_key, relays, monotonic| {
            binds.fetch_add(1, Ordering::SeqCst);
            bind(card_key, gate_key, relays, monotonic)
        })
    }

    fn bind_recording_relays(
        bound_with: &Arc<std::sync::Mutex<Vec<Vec<RelayUrl>>>>,
    ) -> BindEndpoint {
        let bound_with = Arc::clone(bound_with);
        let bind = bind_alone();
        Arc::new(move |card_key, gate_key, relays, monotonic| {
            bound_with.lock().unwrap().push(relays.clone());
            bind(card_key, gate_key, relays, monotonic)
        })
    }

    /// Binds the server's endpoint as the program places it, on loopback alone in a network that names no relay of a host, reaching no other node.
    fn bind_alone() -> BindEndpoint {
        Arc::new(|card_key, gate_key, relays, monotonic| {
            let placement = if relays.is_empty() {
                EndpointPlacement::OnLoopbackAlone
            } else {
                EndpointPlacement::default()
            };
            bind_alone_placed(placement)(card_key, gate_key, relays, monotonic)
        })
    }

    /// Binds the server's endpoint where the placement says, reaching no other node.
    fn bind_alone_placed(placement: EndpointPlacement) -> BindEndpoint {
        Arc::new(move |card_key, gate_key, _relays, monotonic| {
            Box::pin(NodeEndpoint::bind(
                card_key,
                gate_key,
                crate::net::way_to_relays::WayOut::default(),
                |nonce: &mut [u8; KEY_BYTES]| *nonce = [GATE_NONCE_BYTE; KEY_BYTES],
                |_closing| {},
                crate::net::direct::HeldConnections::new(
                    monotonic,
                    crate::net::direct::tests::dropping_transport(),
                ),
                placement.clone(),
            ))
        })
    }

    /// The placement on every address at a port its user chose.
    fn on_a_port_chosen_for_one_test() -> EndpointPlacement {
        on_every_address_at(port_for_one_test())
    }

    /// The placement on every address at the port.
    fn on_every_address_at(port: std::num::NonZeroU16) -> EndpointPlacement {
        EndpointPlacement::OnEveryAddress(ChosenPlacement {
            udp_port: Some(port),
            ..ChosenPlacement::default()
        })
    }

    /// Binds as `bind` does and hands a second holder of each endpoint it binds to the test, whose sockets stay open for as long as the test keeps it.
    fn bind_handing_a_second_holder_to(
        holders: mpsc::UnboundedSender<crate::net::endpoint::BoundEndpoint>,
        bind: BindEndpoint,
    ) -> BindEndpoint {
        Arc::new(move |card_key, gate_key, relays, monotonic| {
            let holders = holders.clone();
            let binding = bind(card_key, gate_key, relays, monotonic);
            Box::pin(async move {
                let endpoint = binding.await?;
                holders.send(endpoint.endpoint().clone()).unwrap();
                Ok(endpoint)
            })
        })
    }

    struct ServerPlan {
        process_id: u32,
        config: NetworkConfig,
        bind_endpoint: BindEndpoint,
        report: RunRecord,
        monotonic: MonotonicClock,
        clock: Clock,
        name: Option<&'static str>,
        card: Option<PathBuf>,
        keys: PlannedKeys,
    }

    /// Where the server of a test gets its member's key, a key it has itself being the one of the seed.
    enum PlannedKeys {
        /// From the machine's card files.
        CardFiles,
        Handed(u8),
        OfThisRunAlone(u8),
    }

    impl ServerPlan {
        fn alone(process_id: u32) -> Self {
            Self {
                process_id,
                config: network_config(Vec::new()),
                bind_endpoint: bind_alone(),
                report: record_dropping_every_event(),
                monotonic: Arc::new(RuntimeClock),
                clock: Arc::new(wall_clock_ms),
                name: None,
                card: None,
                keys: PlannedKeys::CardFiles,
            }
        }

        fn meeting(process_id: u32, other_seed: u8, meeting: &Arc<Meeting>) -> Self {
            Self {
                process_id,
                config: network_config(vec![Host {
                    id: crate::wire::WirePublicKey::from(
                        SecretKey::from_bytes(&[other_seed; KEY_BYTES]).public(),
                    ),
                    relay: UNREACHABLE_RELAY.to_owned(),
                    ts: None,
                    origin: HostOrigin::Configured,
                }]),
                bind_endpoint: bind_meeting(
                    meeting,
                    record_dropping_every_event(),
                    Arc::new(RuntimeClock),
                ),
                report: record_dropping_every_event(),
                monotonic: Arc::new(RuntimeClock),
                clock: Arc::new(wall_clock_ms),
                name: None,
                card: None,
                keys: PlannedKeys::CardFiles,
            }
        }
    }

    /// Where a session's endpoint is reached, and the sockets its dials leave from.
    #[derive(Clone)]
    struct ReachableSession {
        address: iroh::EndpointAddr,
        dials_from: Vec<std::net::SocketAddr>,
    }

    impl ReachableSession {
        /// The endpoint bound for a session, reached at the address.
        fn at(address: iroh::EndpointAddr, endpoint: &NodeEndpoint) -> Self {
            Self {
                address,
                dials_from: endpoint.endpoint().sockets_dialed_from(),
            }
        }
    }

    struct Meeting {
        sessions: std::sync::Mutex<Vec<ReachableSession>>,
        everyone_bound: tokio::sync::Barrier,
    }

    impl Meeting {
        fn of(members: usize) -> Arc<Self> {
            Arc::new(Self {
                sessions: std::sync::Mutex::new(Vec::new()),
                everyone_bound: tokio::sync::Barrier::new(members),
            })
        }

        /// The session whose endpoint is bound under the seed's key.
        fn session_of(&self, seed: u8) -> ReachableSession {
            let id = SecretKey::from_bytes(&[seed; KEY_BYTES]).public();
            let sessions = self.sessions.lock().unwrap();
            sessions
                .iter()
                .find(|session| session.address.id == id)
                .unwrap()
                .clone()
        }
    }

    /// Binds each server of the meeting to the others, its transport events handed to the record and its connections timed by the clock given for them, which no test moves, so that a server's clock a test moves on makes no living connection look silent.
    fn bind_meeting(
        meeting: &Arc<Meeting>,
        transport_record: RunRecord,
        connections_clock: MonotonicClock,
    ) -> BindEndpoint {
        let meeting = Arc::clone(meeting);
        Arc::new(move |card_key, gate_key, _relays, _servers_clock| {
            let meeting = Arc::clone(&meeting);
            let transport_record = Arc::clone(&transport_record);
            let connections_clock = Arc::clone(&connections_clock);
            Box::pin(async move {
                let endpoint = NodeEndpoint::bind(
                    card_key,
                    gate_key,
                    crate::net::way_to_relays::WayOut::default(),
                    |nonce: &mut [u8; KEY_BYTES]| *nonce = [GATE_NONCE_BYTE; KEY_BYTES],
                    |_closing| {},
                    crate::net::direct::HeldConnections::new(
                        connections_clock,
                        crate::net::endpoint::TransportRecord::new(
                            transport_record,
                            crate::net::direct::tests::test_salt(),
                        ),
                    ),
                    EndpointPlacement::default(),
                )
                .await?;
                meeting
                    .sessions
                    .lock()
                    .unwrap()
                    .push(ReachableSession::at(endpoint.endpoint().addr(), &endpoint));
                meeting.everyone_bound.wait().await;
                let others = meeting.sessions.lock().unwrap().clone();
                for other in others {
                    if other.address.id != endpoint.endpoint().id() {
                        endpoint.replace_address(other.address);
                    }
                }
                Ok(endpoint)
            })
        })
    }

    async fn claimed_pair(machine: &Machine) -> (Client, Client) {
        claimed_pair_with_amy_recording_to(machine, record_dropping_every_event()).await
    }

    async fn claimed_pair_with_amy_recording_to(
        machine: &Machine,
        amy_record: RunRecord,
    ) -> (Client, Client) {
        claimed_pair_with_amy_recording_to_on_clock(machine, amy_record, Arc::new(wall_clock_ms))
            .await
    }

    /// A claimed pair whose first member reads the given wall clock and records to the given record.
    async fn claimed_pair_with_amy_recording_to_on_clock(
        machine: &Machine,
        amy_record: RunRecord,
        amy_clock: Clock,
    ) -> (Client, Client) {
        machine.create_card("amy", AMY_SEED);
        claimed_pair_with_amys_plan(machine, |meeting| ServerPlan {
            report: Arc::clone(&amy_record),
            bind_endpoint: bind_meeting(meeting, amy_record, Arc::new(RuntimeClock)),
            clock: amy_clock,
            ..ServerPlan::meeting(FIRST_PROCESS_ID, BOB_SEED, meeting)
        })
        .await
    }

    /// Amy, whose server is started by the plan, and bob, who has a card here, once each lists the other.
    async fn claimed_pair_with_amys_plan(
        machine: &Machine,
        amys_plan: impl FnOnce(&Arc<Meeting>) -> ServerPlan,
    ) -> (Client, Client) {
        create_described_card(machine, "bob", BOB_SEED, BOB_DESCRIPTION);
        let meeting = Meeting::of(2);
        let mut amy = start_server(machine, amys_plan(&meeting));
        let mut bob = start_server(
            machine,
            ServerPlan::meeting(SECOND_PROCESS_ID, AMY_SEED, &meeting),
        );
        amy.initialize().await;
        bob.initialize().await;
        let (amy_claim, bob_claim) = tokio::join!(
            amy.answer("join", json!({ "name": "amy" })),
            bob.answer("join", json!({ "name": "bob" })),
        );
        assert!(call_succeeded(&amy_claim), "{amy_claim}");
        assert!(call_succeeded(&bob_claim), "{bob_claim}");
        amy.peer_listed_within("bob", PEER_LISTED_WITHIN).await;
        bob.peer_listed_within("amy", PEER_LISTED_WITHIN).await;
        (amy, bob)
    }

    struct Client {
        to_server: WriteHalf<SimplexStream>,
        from_server: BufReader<ReadHalf<SimplexStream>>,
        next_id: u64,
        signals: mpsc::UnboundedSender<ShutdownSignal>,
        exit: JoinHandle<Exit>,
    }

    /// What a server of the plan starts with on the machine, and what it runs on.
    fn start_of(machine: &Machine, plan: ServerPlan) -> (SessionStart, ServerEffects) {
        let directories = machine.directories();
        let inbox = Arc::new(
            InboxSocket::start(
                &directories,
                plan.process_id,
                &EveryProcessRuns,
                Arc::new(RuntimeClock),
                |_failure| {},
            )
            .unwrap(),
        );
        let random_draws = Mutex::new(Draws::seeded(u64::from(plan.process_id)));
        let to_join = NetworkToJoin {
            network: SessionNetwork {
                config: plan.config,
                keeping: machine
                    .root
                    .join(format!("{}-network.toml", plan.process_id))
                    .into(),
            },
            bind_endpoint: plan.bind_endpoint,
            read_registry_keys: None,
        };
        let start = SessionStart {
            keys: match plan.keys {
                PlannedKeys::CardFiles => SessionKeys::CardFiles(CardFiles::new(
                    crate::program::Program::Estafette,
                    directories,
                    NETWORK.parse().unwrap(),
                    OperatingSystemFilesystem::of_this_process().unwrap(),
                    Arc::new(|seed| seed.fill(MADE_CARD_SEED)),
                )),
                PlannedKeys::Handed(seed) => SessionKeys::Handed {
                    key: handed_key(seed),
                    keeper: None,
                },
                PlannedKeys::OfThisRunAlone(seed) => SessionKeys::OfThisRunAlone(secret_key(seed)),
            },
            ask_for_the_network: Arc::new(move || Box::pin(ready(Ok(to_join.clone())))),
            network: Some(NETWORK.parse().unwrap()),
            mark: None,
            name: plan.name.map(|name| name.parse().unwrap()),
            card: plan.card,
        };
        let effects = ServerEffects {
            node: NodeEffects {
                network_files: OperatingSystemFilesystem::of_this_process().unwrap(),
                clock: plan.clock,
                monotonic: plan.monotonic,
                fill_probe_nonce: Arc::new(move |nonce: &mut crate::wire::Nonce| {
                    let mut draws = random_draws.lock().unwrap();
                    for byte in nonce.iter_mut() {
                        *byte = draws.byte();
                    }
                }),
                report: plan.report,
                inbox,
                received_files: ReceivedFiles::in_runtime_directory(
                    machine.directories(),
                    OperatingSystemFilesystem::of_this_process().unwrap(),
                ),
                probe_relay: every_relay_answers(),
                doctor: crate::errors::tests::doctor_of_the_default_cards(NETWORK),
            },
            key_locks: KeyLocks::in_runtime_directory(
                machine.directories(),
                Arc::new(wall_clock_ms),
            ),
            time_zone: Arc::new(test_zone),
        };
        (start, effects)
    }

    fn start_server(machine: &Machine, plan: ServerPlan) -> Client {
        let (start, effects) = start_of(machine, plan);
        start_server_from(start, effects)
    }

    fn start_server_from(start: SessionStart, effects: ServerEffects) -> Client {
        let (server_input, to_server) = tokio::io::simplex(PIPE_BYTES);
        let (from_server, server_output) = tokio::io::simplex(PIPE_BYTES);
        let (signals, signals_received) = mpsc::unbounded_channel();
        let exit = tokio::spawn(serve(
            server_input,
            server_output,
            signals_received,
            start,
            effects,
        ));
        Client {
            to_server,
            from_server: BufReader::new(from_server),
            next_id: 1,
            signals,
            exit,
        }
    }

    impl Client {
        async fn write_message(&mut self, message: &Value) {
            let mut line = serde_json::to_vec(message).unwrap();
            line.push(b'\n');
            self.to_server.write_all(&line).await.unwrap();
        }

        async fn request(&mut self, method: &str, params: Value) -> Value {
            let id = self.next_id;
            self.next_id = self.next_id.checked_add(1).unwrap();
            self.write_message(
                &json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }),
            )
            .await;
            self.message_answering(id).await
        }

        /// The server's message that answers the request of the id, passing over those before it.
        async fn message_answering(&mut self, id: u64) -> Value {
            loop {
                let mut line = String::new();
                answered_within(
                    RESPONSE_WAIT,
                    "next line of the server",
                    self.from_server.read_line(&mut line),
                )
                .await
                .or_fail_the_test()
                .unwrap();
                let message: Value = serde_json::from_str(&line).unwrap();
                if message["id"] == json!(id) {
                    return message;
                }
            }
        }

        /// Calls the tool and leaves its answer to come beside those of later calls, by the id that it returns.
        async fn call_unawaited(&mut self, tool: &str, arguments: &Value) -> u64 {
            let id = self.next_id;
            self.next_id = self.next_id.checked_add(1).unwrap();
            self.write_message(&json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": { "name": tool, "arguments": arguments }
            }))
            .await;
            id
        }

        async fn answers_of_calls_at_once(&mut self, calls: &[(&str, Value)]) -> Vec<Value> {
            let first_id = self.next_id;
            for (tool, arguments) in calls {
                self.call_unawaited(tool, arguments).await;
            }
            let mut answered = std::collections::BTreeMap::new();
            while answered.len() < calls.len() {
                let mut line = String::new();
                answered_within(
                    RESPONSE_WAIT,
                    "next line of the server",
                    self.from_server.read_line(&mut line),
                )
                .await
                .or_fail_the_test()
                .unwrap();
                let message: Value = serde_json::from_str(&line).unwrap();
                answered.insert(message["id"].as_u64().unwrap(), json_of(&message["result"]));
            }
            assert_eq!(answered.keys().next(), Some(&first_id));
            answered.into_values().collect()
        }

        async fn initialize(&mut self) -> Value {
            let response = self
                .request(
                    "initialize",
                    json!({
                        "protocolVersion": CLIENT_PROTOCOL_VERSION,
                        "capabilities": {},
                        "clientInfo": { "name": "estafette-mcp-test", "version": "0" }
                    }),
                )
                .await;
            self.write_message(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
                .await;
            response
        }

        async fn call(&mut self, tool: &str, arguments: Value) -> Value {
            self.request(
                "tools/call",
                json!({ "name": tool, "arguments": arguments }),
            )
            .await["result"]
                .clone()
        }

        /// The JSON the text of the tool's answer holds.
        async fn answer(&mut self, tool: &str, arguments: Value) -> Value {
            json_of(&self.call(tool, arguments).await)
        }

        async fn peer_listed_within(&mut self, handle: &str, within: Duration) -> Value {
            self.peer_meeting(handle, within, |_peer| true).await
        }

        /// The listed peer of the handle once it meets the condition.
        async fn peer_meeting(
            &mut self,
            handle: &str,
            within: Duration,
            condition: impl Fn(&Value) -> bool + Send + Sync,
        ) -> Value {
            let mut told = Value::Null;
            let awaited = format!("{handle} told of as a peer that meets the condition");
            let found = found_within(within, &awaited, async || {
                told = self.answer("peers", json!({ "name": handle })).await;
                (call_succeeded(&told) && condition(&told)).then(|| told.clone())
            })
            .await;
            found.unwrap_or_else(|missed| panic!("{missed}; last told: {told}"))
        }

        /// The first answer about the member that tells a path to it, each asked right after a delivered send to it.
        async fn peer_told_with_a_path_after_a_send(&mut self, handle: &str) -> Value {
            let mut told = Value::Null;
            let awaited = format!("a path to {handle} told after a send");
            let found = found_within(PATH_LISTED_WITHIN, &awaited, async || {
                let sent = self
                    .answer("send", json!({ "to": handle, "message": MESSAGE_BODY }))
                    .await;
                assert!(call_succeeded(&sent), "{sent}");
                told = self.answer("peers", json!({ "name": handle })).await;
                (told["path"] != json!("none yet")).then(|| told.clone())
            })
            .await;
            found.unwrap_or_else(|missed| panic!("{missed}; last told: {told}"))
        }
    }

    /// The JSON the one text of a tool's result holds.
    fn json_of(result: &Value) -> Value {
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    /// Whether an answer is none of a failure, which alone holds a code.
    fn call_succeeded(answer: &Value) -> bool {
        answer.get("code").is_none()
    }

    /// A run record handing the name and fields of each event of the name to the receiver, and that receiver.
    fn recording_events_named(
        name: &'static str,
    ) -> (RunRecord, mpsc::UnboundedReceiver<RecordedEvent>) {
        let (recorded, received) = mpsc::unbounded_channel();
        let record: RunRecord = Arc::new(move |event: Event| {
            if event.name() == name {
                drop(recorded.send((event.name(), event.fields())));
            }
        });
        (record, received)
    }

    /// Every event recorded so far that the receiver has not handed out yet.
    fn recorded_so_far(
        received: &mut mpsc::UnboundedReceiver<RecordedEvent>,
    ) -> Vec<RecordedEvent> {
        std::iter::from_fn(|| received.try_recv().ok()).collect()
    }

    #[tokio::test]
    async fn observability_decision_9_each_tool_call_is_recorded_by_the_tools_name_with_its_outcome_or_its_error_code()
     {
        let machine = Machine::new("tool-answered");
        let (record, mut recorded) = recording_events_named("tool.answered");
        let mut client = start_server(
            &machine,
            ServerPlan {
                report: record,
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;

        client.answer("join", json!({ "name": "amy" })).await;
        for (tool, arguments) in calls_that_need_a_name() {
            client.answer(tool, arguments).await;
        }
        client.answer("inbox", json!({ "last": 0 })).await;
        client.answer("rename_card", json!({})).await;

        let of_each_tool = ToolName::ALL.map(|tool| (json!(tool.name()), "name_unknown"));
        let of_wrong_calls = [
            (json!("inbox"), "bad_request"),
            (Value::Null, "bad_request"),
        ];
        let expected: Vec<RecordedEvent> = of_each_tool
            .into_iter()
            .chain(of_wrong_calls)
            .map(|(tool, code)| {
                let fields = vec![
                    ("tool", tool),
                    ("outcome", json!("error")),
                    ("code", json!(code)),
                ];
                ("tool.answered", fields)
            })
            .collect();
        assert_eq!(recorded_so_far(&mut recorded), expected);
    }

    #[tokio::test]
    async fn spec_3_9_the_end_of_standard_input_stops_the_session() {
        let machine = Machine::new("input-ends");
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;

        client.to_server.shutdown().await.unwrap();
        let exit = answered_within(RESPONSE_WAIT, "exit of the server", client.exit)
            .await
            .or_fail_the_test();

        assert_eq!(exit.unwrap(), Exit::Stopped);
    }

    #[tokio::test]
    async fn spec_3_9_sigterm_stops_the_session() {
        let machine = Machine::new("sigterm");
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;

        client.signals.send(ShutdownSignal::Terminate).unwrap();
        let exit = answered_within(RESPONSE_WAIT, "exit of the server", client.exit)
            .await
            .or_fail_the_test();

        assert_eq!(exit.unwrap(), Exit::Stopped);
    }

    #[tokio::test]
    async fn spec_3_9_sigint_stops_the_session() {
        let machine = Machine::new("sigint");
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;

        client.signals.send(ShutdownSignal::Interrupt).unwrap();
        let exit = answered_within(RESPONSE_WAIT, "exit of the server", client.exit)
            .await
            .or_fail_the_test();

        assert_eq!(exit.unwrap(), Exit::Stopped);
    }

    #[tokio::test]
    async fn spec_3_9_sighup_stops_the_session() {
        let machine = Machine::new("sighup");
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;

        client.signals.send(ShutdownSignal::Hangup).unwrap();
        let exit = answered_within(RESPONSE_WAIT, "exit of the server", client.exit)
            .await
            .or_fail_the_test();

        assert_eq!(exit.unwrap(), Exit::Stopped);
    }

    /// The node's second interval snapshot is due strictly after the server's first unclaimed one, since the node starts no earlier than the server.
    const NODE_INTERVAL_SNAPSHOTS_AFTER_THE_FIRST_UNCLAIMED_DUE_TIME: usize = 2;

    #[tokio::test(start_paused = true)]
    async fn observability_decisions_9_and_13_a_server_not_yet_claimed_records_a_snapshot_of_no_counters_every_60_s()
     {
        let machine = Machine::new("unclaimed-counters");
        let (record, mut recorded) = recorded_events();
        let mut client = start_server(
            &machine,
            ServerPlan {
                report: record,
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;

        let first = crate::net::direct::tests::next_counters_snapshot(&mut recorded).await;
        let second = crate::net::direct::tests::next_counters_snapshot(&mut recorded).await;

        assert_eq!(
            second.0.duration_since(first.0),
            SPEC_STATE_SNAPSHOT_INTERVAL
        );
        for (_at, fields) in [first, second] {
            assert_eq!(fields, vec![(MOMENT, Value::from(INTERVAL_MOMENT))]);
        }
    }

    #[tokio::test]
    async fn observability_decisions_9_and_13_a_server_not_yet_claimed_records_its_snapshot_once_its_handed_clock_reads_60_s_on_and_again_60_s_past_that_reading()
     {
        let machine = Machine::new("unclaimed-on-clock");
        let clock = StandingClock::standing_an_hour_ahead();
        let (record, mut recorded) = recorded_events();
        let mut client = start_server(
            &machine,
            ServerPlan {
                report: record,
                monotonic: clock.monotonic(),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;
        let mut asked = BTreeSet::new();
        let (_, first) = counters_snapshot_one_interval_on(
            &clock,
            &mut recorded,
            "the unclaimed server's first counters snapshot",
            &mut asked,
            |_fields| true,
        )
        .await;
        let (_, second) = counters_snapshot_one_interval_on(
            &clock,
            &mut recorded,
            "the unclaimed server's second counters snapshot",
            &mut asked,
            |_fields| true,
        )
        .await;

        for snapshot in [first, second] {
            assert_eq!(snapshot, vec![(MOMENT, Value::from(INTERVAL_MOMENT))]);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn observability_decision_9_a_claimed_server_records_only_its_nodes_snapshots_which_carry_the_counters()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("claimed-counters");
        machine.create_card("amy", AMY_SEED);
        let (record, mut recorded) = recorded_events();
        let mut client = start_server(
            &machine,
            ServerPlan {
                report: record,
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;
        let claim = client.answer("join", json!({ "name": "amy" })).await;
        assert!(call_succeeded(&claim), "{claim}");

        let is_node_interval = |fields: &crate::event::EventFields| {
            fields.len() > 1 && was_taken_at(fields, INTERVAL_MOMENT)
        };
        let mut snapshots = Vec::new();
        while snapshots
            .iter()
            .filter(|fields| is_node_interval(fields))
            .count()
            < NODE_INTERVAL_SNAPSHOTS_AFTER_THE_FIRST_UNCLAIMED_DUE_TIME
        {
            snapshots.push(
                crate::net::direct::tests::next_counters_snapshot(&mut recorded)
                    .await
                    .1,
            );
        }

        let moments: Vec<(&Value, usize)> = snapshots
            .iter()
            .map(|fields| (&fields[0].1, fields.len()))
            .collect();
        assert!(
            snapshots.iter().all(|fields| fields.len() > 1),
            "a snapshot of no counters was recorded once the node ran: {moments:?}"
        );
    }

    #[tokio::test]
    async fn spec_3_10_a_failed_handshake_is_recorded_without_the_clients_first_message() {
        const CLIENT_SECRET_TEXT: &str = "text-only-this-client-holds";
        let machine = Machine::new("handshake-record");
        let (recorded, mut records) = mpsc::unbounded_channel();
        let mut client = start_server(
            &machine,
            ServerPlan {
                report: Arc::new(move |event: Event| {
                    if let Some(line) = event.run_record_line() {
                        recorded.send(line).unwrap();
                    }
                }),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );

        client
            .write_message(&json!({
                "jsonrpc": "2.0",
                "method": "notifications/cancelled",
                "params": { "requestId": 1, "reason": CLIENT_SECRET_TEXT }
            }))
            .await;
        let record = answered_within(
            RESPONSE_WAIT,
            "record of the handshake failure",
            records.recv(),
        )
        .await
        .or_fail_the_test()
        .unwrap();

        assert!(record.starts_with("the MCP handshake failed"), "{record}");
        assert!(!record.contains(CLIENT_SECRET_TEXT), "{record}");
    }

    #[tokio::test]
    async fn five_tools_decisions_3_and_4_an_answer_goes_out_once_as_text_that_holds_json_and_a_failure_by_its_mark()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("result-form");
        machine.create_card("amy", AMY_SEED);
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;

        let failed = client.call("peers", json!({})).await;
        let done = client.call("join", json!({ "name": "amy" })).await;

        assert_eq!(
            failed["content"],
            json!([{ "type": "text", "text": r#"{"code":"not_joined","message":"Join first, with the name you were given."}"# }])
        );
        assert_eq!(failed["isError"], json!(true));
        assert_eq!(
            done["content"],
            json!([{ "type": "text", "text": format!(r#"{{"joined":"amy","attached":false,"note":"{NOTE_WITHOUT_A_HOST}. {NOTHING_TAKES_UP_MESSAGES}"}}"#) }])
        );
        assert_eq!(done["isError"], json!(false));
        for answer in [failed, done] {
            assert_eq!(answer.get("structuredContent"), None, "{answer}");
        }
    }

    #[tokio::test]
    async fn five_tools_decision_15_before_a_join_invalid_input_is_bad_request_and_valid_input_is_not_joined()
     {
        let machine = Machine::new("before-join");
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;
        for tool in ToolName::ALL {
            let cases = match tool {
                ToolName::Join => Vec::new(),
                ToolName::Peers => vec![(json!({}), json!({ "verbose": true }))],
                ToolName::Send => vec![(
                    json!({ "to": "bob", "message": "hi" }),
                    json!({ "to": "bob" }),
                )],
                ToolName::Broadcast => vec![(
                    json!({ "to": ["bob", "cal"], "message": "hi" }),
                    json!({ "to": "bob", "message": "hi" }),
                )],
                ToolName::SendFile => vec![(
                    json!({ "to": "bob", "path": "/notes" }),
                    json!({ "to": "bob", "message": "hi" }),
                )],
                ToolName::Inbox => vec![
                    (json!({ "last": 3 }), json!({ "last": "3" })),
                    (json!({}), json!({ "last": 1.5 })),
                ],
            };
            for (valid, invalid) in cases {
                let refused = client.answer(tool.name(), invalid).await;
                let unclaimed_answer = client.answer(tool.name(), valid).await;

                assert_eq!(refused["code"], "bad_request", "{tool:?}");
                assert_eq!(unclaimed_answer["code"], "not_joined", "{tool:?}");
            }
        }
    }

    #[tokio::test]
    async fn five_tools_decision_16_an_input_off_the_schema_is_refused_by_its_name_and_what_belongs_there()
     {
        let machine = Machine::new("bad-input");
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;
        let too_long = "a".repeat(SPEC_LOCAL_HANDLE_MAX_CHARACTERS + 1);

        for tool in ToolName::ALL {
            let samples = match tool {
                ToolName::Join => vec![
                    (
                        json!({ "name": "amy", "new": "yes" }),
                        "`new` is a text; `true` or `false` belongs there.",
                    ),
                    (
                        json!({ "name": null }),
                        "`name` is null; a text belongs there.",
                    ),
                    (
                        json!({ "card": "amy" }),
                        "`name` is missing; a text belongs there.",
                    ),
                ],
                ToolName::Peers => vec![(
                    json!({ "0123456789abcdef": true }),
                    "`peers` takes no `<an argument which may hold a secret, not shown>`; it takes `name` and `away`.",
                )],
                ToolName::Send => vec![
                    (
                        json!({ "to": ["ben"], "message": "hi" }),
                        "Nothing was sent: `to` is a list; a name of at most 74 characters belongs there.",
                    ),
                    (
                        json!({ "to": too_long, "message": "hi" }),
                        "Nothing was sent: `to` is a text of 75 characters; a name of at most 74 characters belongs there.",
                    ),
                    (
                        json!({ "to": "ben" }),
                        "Nothing was sent: `message` is missing; a text belongs there.",
                    ),
                    (
                        json!({ "to": "ben", "message": "hi", "urgent": true }),
                        "Nothing was sent: `send` takes no `urgent`; it takes `to` and `message`.",
                    ),
                ],
                ToolName::Broadcast => vec![
                    (
                        json!({ "to": "ben", "message": "hi" }),
                        "Nothing was sent: `to` is a text; a list of names of at most 74 characters belongs there.",
                    ),
                    (
                        json!({ "to": ["ben", { "name": "cleo" }], "message": "hi" }),
                        "Nothing was sent: an item of `to` is an object; a name of at most 74 characters belongs there.",
                    ),
                ],
                ToolName::SendFile => vec![
                    (
                        json!({ "to": "ben" }),
                        "Nothing was sent: `path` is missing; a text belongs there.",
                    ),
                    (
                        json!({ "to": "ben", "path": "/etc/hosts", "message": "hi" }),
                        "Nothing was sent: `send_file` takes no `message`; it takes `to` and `path`.",
                    ),
                ],
                ToolName::Inbox => vec![
                    (
                        json!({ "last": 0 }),
                        "`last` is 0; a whole number from 1 up belongs there.",
                    ),
                    (
                        json!({ "last": 1.5 }),
                        "`last` is 1.5; a whole number from 1 up belongs there.",
                    ),
                ],
            };
            for (arguments, told) in samples {
                assert_eq!(
                    client.answer(tool.name(), arguments).await,
                    json!({ "code": "bad_request", "message": told })
                );
            }
        }
    }

    /// A drawn argument of any JSON kind, its texts and numbers at and past each limit.
    fn drawn_argument(draws: &mut Draws) -> Value {
        const LONGEST_LIST: usize = 2;
        let one = |draws: &mut Draws| {
            let characters = draws.pick(&[
                0,
                1,
                SPEC_LOCAL_HANDLE_MAX_CHARACTERS,
                SPEC_LOCAL_HANDLE_MAX_CHARACTERS + 1,
            ]);
            let text = json!("\u{e9}".repeat(characters));
            let ones = [
                Value::Null,
                json!(true),
                json!({}),
                text.clone(),
                text,
                json!(-1),
                json!(0),
                json!(1),
                json!(1.5),
                json!(u64::MAX),
                json!(1e30),
            ];
            ones[draws.usize_below(NonZeroUsize::new(ones.len()).unwrap())].clone()
        };
        if draws.pick(&[true, false, false]) {
            (0..draws.usize_through(LONGEST_LIST))
                .map(|_| one(draws))
                .collect()
        } else {
            one(draws)
        }
    }

    fn takes(tool: ToolName, arguments: JsonObject) -> bool {
        match tool {
            ToolName::Join => input_of::<JoinInput>(tool, arguments).is_ok(),
            ToolName::Peers => input_of::<PeersInput>(tool, arguments).is_ok(),
            ToolName::Send => input_of::<SendInput>(tool, arguments).is_ok(),
            ToolName::Broadcast => input_of::<BroadcastInput>(tool, arguments).is_ok(),
            ToolName::SendFile => input_of::<SendFileInput>(tool, arguments).is_ok(),
            ToolName::Inbox => input_of::<InboxInput>(tool, arguments).is_ok(),
        }
    }

    #[test]
    fn five_tools_decision_16_a_tool_refuses_exactly_the_arguments_it_names_a_fault_of() {
        const DRAWN_CALLS_OF_A_TOOL: u64 = 4000;
        const NO_INPUT_OF_ANY_TOOL: &str = "urgent";
        for tool in ToolName::ALL {
            let mut taken: u64 = 0;
            for seed in 0..DRAWN_CALLS_OF_A_TOOL {
                let mut draws = Draws::seeded(seed);
                let mut arguments = JsonObject::new();
                for input in tool.inputs() {
                    if draws.pick(&[true, true, true, false]) {
                        arguments.insert(input.name.to_owned(), drawn_argument(&mut draws));
                    }
                }
                if draws.byte() == 0 {
                    arguments.insert(NO_INPUT_OF_ANY_TOOL.to_owned(), Value::Null);
                }

                let fault = fault_of(tool, &Value::Object(arguments.clone()));

                assert_eq!(
                    takes(tool, arguments.clone()),
                    fault.is_none(),
                    "{tool:?} {arguments:?}: {fault:?}"
                );
                taken += u64::from(fault.is_none());
            }
            assert!(
                0 < taken && taken < DRAWN_CALLS_OF_A_TOOL,
                "{tool:?}: {taken}"
            );
        }
    }

    /// The names of the arguments the tool's input struct takes, as its refusal of a key it does not know lists them after that key.
    fn names_the_input_struct_takes(tool: ToolName) -> BTreeSet<String> {
        let unknown = json!({ "urgent": null });
        let refusal = match tool {
            ToolName::Join => JoinInput::deserialize(&unknown).err(),
            ToolName::Peers => PeersInput::deserialize(&unknown).err(),
            ToolName::Send => SendInput::deserialize(&unknown).err(),
            ToolName::Broadcast => BroadcastInput::deserialize(&unknown).err(),
            ToolName::SendFile => SendFileInput::deserialize(&unknown).err(),
            ToolName::Inbox => InboxInput::deserialize(&unknown).err(),
        };
        let refusal = refusal.unwrap().to_string();
        let (_the_unknown_key, expected) = refusal.split_once("expected").unwrap();
        expected
            .split('`')
            .skip(1)
            .step_by(2)
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn five_tools_decision_16_a_tool_tells_of_exactly_the_arguments_its_input_struct_takes() {
        for tool in ToolName::ALL {
            let told: BTreeSet<String> = tool
                .inputs()
                .iter()
                .map(|input| input.name.to_owned())
                .collect();

            assert_eq!(names_the_input_struct_takes(tool), told, "{tool:?}");
        }
    }

    #[tokio::test]
    async fn five_tools_decision_16_a_tool_that_is_not_there_is_refused_by_its_name_with_those_that_are()
     {
        let machine = Machine::new("unknown-tool");
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;

        let result = client.call("delete_everything", json!({})).await;

        assert_eq!(
            json_of(&result),
            json!({
                "code": "bad_request",
                "message": "There is no tool `delete_everything`. The tools are `join`, `peers`, `send`, `broadcast`, `send_file` and `inbox`."
            })
        );
        assert_eq!(result["isError"], json!(true));
    }

    #[test]
    fn network_on_one_machine_decision_3_the_registry_gives_the_key_of_every_card_a_join_would_take_and_no_other()
     {
        let machine = Machine::new("registry-keys");
        machine.create_card("amy", AMY_SEED);
        let key_text = render_public_key(&SecretKey::from_bytes(&[BOB_SEED; KEY_BYTES]).public());
        machine.write_card_text("bob", &format!("public_key: {key_text}\nnetwork: other\n"));
        machine.write_card_text("carol", NOT_A_KEY);
        machine.write_card_text("dan", &format!("public_key: {NOT_A_KEY}\n"));
        let whole = fs::read_to_string(machine.card_path("amy")).unwrap();
        fs::write(
            machine.card_path("amy").with_file_name("No Name.yaml"),
            whole,
        )
        .unwrap();

        let keys = registry_keys(
            &machine.directories(),
            &NETWORK.parse().unwrap(),
            &OperatingSystemFilesystem::of_this_process().unwrap(),
        )
        .unwrap();

        assert_eq!(
            keys,
            [SecretKey::from_bytes(&[AMY_SEED; KEY_BYTES]).public()]
        );
    }

    #[tokio::test]
    async fn spec_3_1_a_to_longer_than_74_characters_is_bad_request_and_74_is_not() {
        let machine = Machine::new("to-length");
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;
        let longest = "a".repeat(SPEC_LOCAL_HANDLE_MAX_CHARACTERS);
        let too_long = format!("{longest}2");

        let sent_too_long = client
            .answer("send", json!({ "to": too_long, "message": "hi" }))
            .await;
        let broadcast_too_long = client
            .answer(
                "broadcast",
                json!({ "to": ["bob", too_long], "message": "hi" }),
            )
            .await;
        let sent_longest = client
            .answer("send", json!({ "to": longest, "message": "hi" }))
            .await;
        let two_byte_characters_within_the_limit =
            "é".repeat(SPEC_LOCAL_HANDLE_MAX_CHARACTERS / "é".len() + 1);
        let two_byte_characters_past_the_limit = "é".repeat(SPEC_LOCAL_HANDLE_MAX_CHARACTERS + 1);
        let sent_within_by_characters = client
            .answer(
                "send",
                json!({ "to": two_byte_characters_within_the_limit, "message": "hi" }),
            )
            .await;
        let sent_past_by_characters = client
            .answer(
                "send",
                json!({ "to": two_byte_characters_past_the_limit, "message": "hi" }),
            )
            .await;

        assert_eq!(longest.len(), SPEC_LOCAL_HANDLE_MAX_CHARACTERS);
        assert!(two_byte_characters_within_the_limit.len() > SPEC_LOCAL_HANDLE_MAX_CHARACTERS);
        assert_eq!(sent_too_long["code"], "bad_request");
        assert_eq!(broadcast_too_long["code"], "bad_request");
        assert_eq!(sent_longest["code"], "not_joined");
        assert_eq!(sent_within_by_characters["code"], "not_joined");
        assert_eq!(sent_past_by_characters["code"], "bad_request");
    }

    #[tokio::test]
    async fn spec_3_10_arguments_that_are_not_an_object_get_the_library_error_and_no_envelope() {
        let machine = Machine::new("non-object");
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;

        let response = client
            .request(
                "tools/call",
                json!({ "name": "peers", "arguments": ["not", "an", "object"] }),
            )
            .await;

        assert_eq!(response.get("result"), None);
        assert_eq!(response["error"]["code"], json!(METHOD_NOT_FOUND_CODE));
    }

    #[test]
    fn spec_864_a_sidecar_that_is_a_fifo_fails_a_join_with_sidecar_invalid_and_the_server_answers_the_next_call()
     {
        let fifo = crate::test_waits::FifoWithNoWriter::made("join");
        let fifo_path = fifo.path();

        let (refused, listed) = crate::test_waits::ended_on_a_thread_within(
            "end of a join whose sidecar is a FIFO and of the call after it",
            crate::test_waits::FIFO_WORK_ENDS_WITHIN,
            &fifo,
            async move || {
                let machine = Machine::new("fifo-sidecar");
                machine.create_card("amy", AMY_SEED);
                let sidecar = machine.sidecar_path("amy");
                fs::rename(&sidecar, machine.root.join("sidecar-set-aside")).unwrap();
                std::os::unix::fs::symlink(&fifo_path, &sidecar).unwrap();
                let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
                client.initialize().await;
                let refused = client.answer("join", json!({ "name": "amy" })).await;
                let listed = client.request("tools/list", json!({})).await;
                (refused, listed)
            },
        );

        assert_eq!(refused["code"], "sidecar_invalid", "{refused}");
        assert!(listed["result"]["tools"].is_array(), "{listed}");
    }

    #[tokio::test]
    async fn spec_3_15_test_16_a_sidecar_with_permissions_0644_fails_a_join_with_sidecar_invalid() {
        let machine = Machine::new("test-16");
        machine.create_card("amy", AMY_SEED);
        fs::set_permissions(
            machine.sidecar_path("amy"),
            fs::Permissions::from_mode(LOOSE_SIDECAR_MODE),
        )
        .unwrap();
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;

        let refused = client.answer("join", json!({ "name": "amy" })).await;

        assert_eq!(
            refused,
            json!({
                "code": "sidecar_invalid",
                "message": "What is kept under that name cannot be used. Tell your user: `estafette doctor acme` names the fault."
            })
        );
    }

    #[tokio::test]
    async fn spec_3_5_a_join_with_a_card_that_fails_validation_is_card_invalid() {
        let machine = Machine::new("invalid");
        machine.create_card("amy", AMY_SEED);
        let key = render_public_key(&SecretKey::from_bytes(&[AMY_SEED; KEY_BYTES]).public());
        let cases = [
            ("unparsable", "handle: [amy\n".to_owned()),
            ("not-a-key", "handle: amy\npublic_key: 00ff\n".to_owned()),
            (
                "other-network",
                format!("handle: amy\npublic_key: {key}\nnetwork: other\n"),
            ),
        ];
        for (name, text) in &cases {
            machine.write_card_text(name, text);
            fs::copy(machine.sidecar_path("amy"), machine.sidecar_path(name)).unwrap();
        }
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;

        for (name, _) in cases {
            let refused = client.answer("join", json!({ "name": name })).await;

            assert_eq!(
                refused,
                json!({
                    "code": "card_invalid",
                    "message": "What is kept under that name cannot be used. Tell your user: `estafette doctor acme` names the fault."
                }),
                "{name}"
            );
        }
    }

    #[tokio::test]
    async fn five_tools_decision_19_a_session_goes_by_the_name_of_its_cards_file_whatever_handle_the_file_holds()
     {
        let _slot = node_slot().await;
        let key = render_public_key(&SecretKey::from_bytes(&[AMY_SEED; KEY_BYTES]).public());
        for (case, handle_line) in ["handle: someone-else\n", "handle: Not A Name\n", ""]
            .into_iter()
            .enumerate()
        {
            let machine = Machine::new(&format!("name-of-the-file-{case}"));
            machine.create_card("amy", AMY_SEED);
            machine.write_card_text("amy", &format!("{handle_line}public_key: {key}\n"));
            let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
            client.initialize().await;

            let joined = client.answer("join", json!({ "name": "amy" })).await;

            assert_eq!(joined["joined"], json!("amy"), "{handle_line}");
        }
    }

    #[tokio::test]
    async fn five_tools_decision_8_join_answers_the_name_and_in_a_note_whom_the_session_can_meet_without_a_host_in_time()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("join");
        machine.create_card("amy", AMY_SEED);
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;
        let started = Instant::now();

        let joined = client.answer("join", json!({ "name": "amy" })).await;

        assert!(
            started.elapsed() < SPEC_JOIN_TIMEOUT.saturating_add(JOIN_SLACK_PAST_THE_JOIN_TIMEOUT)
        );
        assert_eq!(
            joined,
            read_by_nobody(&json!({ "joined": "amy", "note": NOTE_WITHOUT_A_HOST }))
        );
    }

    #[tokio::test]
    async fn a_member_shows_a_card_decision_1_join_takes_the_path_of_a_card_at_the_first_call_and_at_a_later_one_and_answers_both_alike()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("join-with-a-card");
        machine.create_card("amy", AMY_SEED);
        let first = write_linkable_card(&machine, "amy", "# amy, tests\n\nAsk me about: tests\n");
        let second = write_linkable_card(&machine, "amy-again", "amy, retired\n");
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;

        let joined = client
            .answer("join", json!({ "name": "amy", "card": first }))
            .await;
        assert_shows_the_card_at(&mut client, first).await;
        let again = client
            .answer("join", json!({ "name": "amy", "card": second }))
            .await;

        assert_eq!(
            joined,
            read_by_nobody(&json!({ "joined": "amy", "note": NOTE_WITHOUT_A_HOST }))
        );
        assert_eq!(again, joined);
        assert_shows_the_card_at(&mut client, second).await;
    }

    #[tokio::test]
    async fn five_tools_decision_8_join_notes_that_no_host_answers_where_the_one_of_the_network_does_not()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("join-with-host");
        machine.create_card("amy", AMY_SEED);
        let mut client = start_server(
            &machine,
            ServerPlan {
                config: network_config(vec![host_with_relay(FIRST_HOST_SEED, FIRST_HOST_RELAY)]),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;

        let joined = client.answer("join", json!({ "name": "amy" })).await;

        assert_eq!(
            joined,
            read_by_nobody(&json!({
                "joined": "amy",
                "note": "no host of this network answers this session, and this session has met no member since its start. It goes on trying by itself and sees the others once a host answers; `estafette doctor acme` in a shell tells more"
            }))
        );
    }

    #[tokio::test]
    async fn five_tools_decision_8_join_of_a_name_with_no_card_makes_none_and_names_those_near_it_and_no_other()
     {
        let machine = Machine::new("name-unknown");
        for (seed, name) in ["ben", "cleo", "eva"].into_iter().enumerate() {
            machine.create_card(name, u8::try_from(seed).unwrap());
        }
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;

        for (name, near) in [("bne", " Near it is: ben."), ("sarah", "")] {
            let refused = client.answer("join", json!({ "name": name })).await;

            assert_eq!(refused, told_that_no_member_is_kept(name, near));
            assert!(!machine.card_path(name).exists(), "{name}");
        }
    }

    #[tokio::test]
    async fn five_tools_decision_8_join_refuses_what_is_no_name_by_the_rule_of_names_and_makes_no_card()
     {
        let machine = Machine::new("no-name");
        machine.create_card("amy", AMY_SEED);
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;

        for name in ["../acme/amy", "Amy", ""] {
            for new in [false, true] {
                let refused = client
                    .answer("join", json!({ "name": name, "new": new }))
                    .await;

                assert_eq!(
                    refused,
                    json!({
                        "code": "bad_request",
                        "message": format!("invalid value '{name}' for 'name': a name starts with a lowercase letter and holds only lowercase letters, digits and hyphens, at most 32 characters")
                    })
                );
            }
        }
    }

    #[tokio::test]
    async fn five_tools_decision_8_join_with_new_makes_the_card_under_the_name_and_joins_with_it() {
        let _slot = node_slot().await;
        let machine = Machine::new("join-new");
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;

        let joined = client
            .answer("join", json!({ "name": "amy", "new": true }))
            .await;

        assert_eq!(
            joined,
            read_by_nobody(&json!({ "joined": "amy", "note": NOTE_WITHOUT_A_HOST }))
        );
        let card: Card = fs::read_to_string(machine.card_path("amy"))
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(
            card.public_key(),
            render_public_key(&SecretKey::from_bytes(&[MADE_CARD_SEED; KEY_BYTES]).public())
        );
        assert!(sidecar::is_held(&machine.sidecar_path("amy")).unwrap());
    }

    #[tokio::test]
    async fn five_tools_decision_8_join_with_new_refuses_a_name_that_has_a_card_held_or_not_and_leaves_it()
     {
        let machine = Machine::new("join-new-standing");
        machine.create_card("amy", AMY_SEED);
        machine.create_card("ben", BOB_SEED);
        let _held = machine.hold_card("amy", AMY_SEED).await;
        let cards_before =
            ["amy", "ben"].map(|name| fs::read_to_string(machine.card_path(name)).unwrap());
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;

        for name in ["amy", "ben"] {
            let refused = client
                .answer("join", json!({ "name": name, "new": true }))
                .await;

            assert_eq!(
                refused,
                json!({
                    "code": "card_not_created",
                    "message": format!("A member named {name} is kept already. If that is you, call `join` without `new`; if not, choose another name.")
                })
            );
        }

        assert_eq!(
            ["amy", "ben"].map(|name| fs::read_to_string(machine.card_path(name)).unwrap()),
            cards_before
        );
    }

    #[tokio::test]
    async fn five_tools_decision_8_join_refuses_a_name_that_another_running_session_here_holds() {
        let machine = Machine::new("name-in-use");
        machine.create_card("amy", AMY_SEED);
        let _held = machine.hold_card("amy", AMY_SEED).await;
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;

        let refused = client.answer("join", json!({ "name": "amy" })).await;

        assert_eq!(
            refused,
            json!({
                "code": "name_in_use",
                "message": "Another running session has that name. Do not end it yourself: tell your user, and ask for another name. A session that died has already freed its name."
            })
        );
    }

    #[tokio::test]
    async fn a_member_shows_a_card_decision_11_join_takes_no_description_and_names_what_it_takes() {
        let machine = Machine::new("no-description");
        machine.create_card("amy", AMY_SEED);
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;

        let refused = client
            .answer("join", json!({ "name": "amy", "description": "tester" }))
            .await;

        assert_eq!(
            refused,
            json!({
                "code": "bad_request",
                "message": "`join` takes no `description`; it takes `name`, `new` and `card`."
            })
        );
    }

    #[tokio::test]
    async fn five_tools_decision_8_a_session_that_joined_is_answered_the_same_to_its_name_and_refused_another()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("second-join");
        machine.create_card("amy", AMY_SEED);
        machine.create_card("ben", BOB_SEED);
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;
        let first = client.answer("join", json!({ "name": "amy" })).await;

        for again in [
            json!({ "name": "amy" }),
            json!({ "name": "amy", "new": true }),
        ] {
            assert_eq!(client.answer("join", again.clone()).await, first, "{again}");
        }
        for other in [
            json!({ "name": "ben" }),
            json!({ "name": "carol", "new": true }),
        ] {
            assert_eq!(
                client.answer("join", other).await,
                json!({
                    "code": "bad_request",
                    "message": "This server has joined as amy and keeps that name until it ends. If that is your name, go on. If you have another, you need a server started for your own session, which your user can do."
                })
            );
        }
        assert!(!machine.card_path("carol").exists());
    }

    #[tokio::test]
    async fn five_tools_decision_8_a_second_join_is_answered_and_takes_a_card_though_the_file_of_the_name_is_gone()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("card-gone");
        machine.create_card("amy", AMY_SEED);
        let card = write_linkable_card(&machine, "amy", "amy, retired\n");
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;
        let first = client.answer("join", json!({ "name": "amy" })).await;
        fs::rename(
            machine.card_path("amy"),
            machine.root.join("card-set-aside"),
        )
        .unwrap();

        let silent = client.answer("join", json!({ "name": "amy" })).await;
        let again = client
            .answer("join", json!({ "name": "amy", "card": card }))
            .await;

        assert_eq!(first["joined"], json!("amy"), "{first}");
        assert_eq!(silent, first);
        assert_eq!(again, first);
        assert_shows_the_card_at(&mut client, card).await;
    }

    #[tokio::test]
    async fn a_member_shows_a_card_decision_1_a_card_given_with_new_is_linked_and_not_written_beside_the_key()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("card-with-new");
        let linked = write_linkable_card(&machine, "amy", "amy, tests\n");
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;

        let made = client
            .answer(
                "join",
                json!({ "name": "amy", "new": true, "card": linked }),
            )
            .await;

        assert_eq!(made["joined"], json!("amy"), "{made}");
        let card: Card = fs::read_to_string(machine.card_path("amy"))
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(card.into_public().json(), b"{}");
        assert_shows_the_card_at(&mut client, linked).await;
    }

    #[tokio::test]
    async fn one_plugin_a_harness_decision_18_a_server_given_a_name_is_met_under_it_as_after_a_join_without_a_call_of_one()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("named-at-start");
        create_described_card(&machine, "amy", AMY_SEED, BOB_DESCRIPTION);
        machine.create_card("bob", BOB_SEED);
        let meeting = Meeting::of(2);
        let mut amy = start_server(
            &machine,
            ServerPlan {
                name: Some("amy"),
                ..ServerPlan::meeting(FIRST_PROCESS_ID, BOB_SEED, &meeting)
            },
        );
        let mut bob = start_server(
            &machine,
            ServerPlan::meeting(SECOND_PROCESS_ID, AMY_SEED, &meeting),
        );
        amy.initialize().await;
        bob.initialize().await;

        let joined = bob.answer("join", json!({ "name": "bob" })).await;
        assert!(call_succeeded(&joined), "{joined}");
        let met = bob.peer_listed_within("amy", PEER_LISTED_WITHIN).await;

        assert_eq!(met["status"], json!("here"));
        assert_eq!(met["description"], json!(BOB_DESCRIPTION));
        assert_eq!(amy.answer("peers", json!({})).await["you"], json!("amy"));
        assert_eq!(
            amy.answer("join", json!({ "name": "amy" })).await["joined"],
            json!("amy")
        );
    }

    /// A server started as amy on the clock, once it has shaken hands, while another session holds amy's card.
    async fn server_asking_for_amy(
        machine: &Machine,
        clock: &StandingClockTellingAsks,
        plan: ServerPlan,
    ) -> (Client, sidecar::HeldSidecar) {
        machine.create_card("amy", AMY_SEED);
        let held = machine.hold_card("amy", AMY_SEED).await;
        let mut client = start_server(
            machine,
            ServerPlan {
                name: Some("amy"),
                monotonic: clock.monotonic(),
                ..plan
            },
        );
        client.initialize().await;
        (client, held)
    }

    /// Moves the clock to the end of a join that meets nobody.
    async fn moved_through_the_join_timeout(clock: &StandingClockTellingAsks) {
        clock
            .moved_to_the_wake_asked_a_span_past_a_reading("the join's timeout", SPEC_JOIN_TIMEOUT)
            .await;
    }

    /// The lines that a run record writes on standard error.
    #[derive(Clone, Default)]
    struct LinesTold(Arc<Mutex<Vec<String>>>);

    impl LinesTold {
        /// A run record that keeps its lines here and hands each event on.
        fn recorded_before(&self, next: RunRecord) -> RunRecord {
            let lines = self.clone();
            Arc::new(move |event: Event| {
                lines.0.lock().unwrap().extend(event.run_record_line());
                next(event);
            })
        }

        /// The lines written so far.
        fn so_far(&self) -> Vec<String> {
            self.0.lock().unwrap().clone()
        }
    }

    #[test]
    fn a_file_goes_to_a_member_point_4_a_file_that_the_disk_does_not_give_within_5_seconds_is_not_sent()
     {
        const SPEC_READ_ENDS_WITHIN: Duration = Duration::from_secs(5);
        run_with_one_blocking_thread(async {
            let _slot = node_slot().await;
            let machine = Machine::new("file-held");
            machine.create_card("amy", AMY_SEED);
            let clock = StandingClockTellingAsks::standing_now();
            let mut client = start_server(
                &machine,
                ServerPlan {
                    monotonic: clock.monotonic(),
                    ..ServerPlan::alone(FIRST_PROCESS_ID)
                },
            );
            client.initialize().await;
            let (joined, ()) = tokio::join!(
                client.answer("join", json!({ "name": "amy" })),
                moved_through_the_join_timeout(&clock),
            );
            let disk = StandingDisk::from_here_on();

            let (refused, ()) = tokio::join!(
                client.answer("send_file", json!({ "to": "bob", "path": "/etc/hostname" })),
                clock.moved_to_the_wake_asked_a_span_past_a_reading(
                    "the end of the read",
                    SPEC_READ_ENDS_WITHIN
                ),
            );
            disk.goes_on().await;

            assert_eq!(joined["joined"], json!("amy"));
            assert_eq!(
                refused,
                json!({
                    "code": "bad_request",
                    "message": "Nothing was sent: /etc/hostname cannot be read: it was not read within 5 seconds. Give the path of a file that you can read.",
                })
            );
        });
    }

    #[tokio::test]
    async fn one_plugin_a_harness_decision_18_a_name_in_use_is_taken_at_the_first_look_after_it_is_free_and_the_tools_are_listed_meanwhile()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("name-freed");
        let clock = StandingClockTellingAsks::standing_now();
        let (mut client, held) =
            server_asking_for_amy(&machine, &clock, ServerPlan::alone(FIRST_PROCESS_ID)).await;

        let listed = client.request("tools/list", json!({})).await;
        for _window_of_one_join in 0..LOCK_RETRY_WINDOWS_WAITED {
            clock.standing.moved_through_the_claim_pauses().await;
        }
        drop(held);
        moved_through_the_join_timeout(&clock).await;

        assert_eq!(
            listed["result"]["tools"].as_array().unwrap().len(),
            SPEC_TOOL_COUNT
        );
        assert_eq!(
            client.answer("join", json!({ "name": "amy" })).await["joined"],
            json!("amy")
        );
    }

    /// Moves the clock of a server that asks for a name in use, from its start until it asks no more, requiring that it still asks one look short of the 30 seconds.
    async fn moved_to_the_end_of_the_asking(clock: &StandingClockTellingAsks) {
        const LEAP_TO_THE_LAST_WINDOW_THAT_ENDS_IN_TIME: Duration = Duration::from_millis(29_590);
        const LAST_LOOK_IN_TIME: Duration = Duration::from_millis(29_990);
        let started = clock.standing.now();
        clock.standing.moved_through_the_claim_pauses().await;
        clock
            .standing
            .move_forward(LEAP_TO_THE_LAST_WINDOW_THAT_ENDS_IN_TIME);
        clock.standing.moved_through_the_claim_pauses().await;
        assert_eq!(
            clock.standing.now().duration_since(started),
            LAST_LOOK_IN_TIME
        );
        clock.standing.moved_through_the_claim_pauses().await;
    }

    /// A server on the clock whose start as amy has given up the name, which another session holds.
    async fn server_that_gave_amy_up(
        machine: &Machine,
        clock: &StandingClockTellingAsks,
    ) -> (Client, sidecar::HeldSidecar) {
        let (record, mut recorded) = recorded_events();
        let (client, held) = server_asking_for_amy(
            machine,
            clock,
            ServerPlan {
                report: record,
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        )
        .await;
        moved_to_the_end_of_the_asking(clock).await;
        recorded_until(
            &mut recorded,
            JOIN_AT_START_REFUSED,
            |_fields| true,
            RESPONSE_WAIT,
        )
        .await
        .or_fail_the_test();
        (client, held)
    }

    /// What the next call is told, once, of a start as amy that gave the name up.
    fn told_that_the_start_gave_amy_up() -> Value {
        json!({
            "code": "not_joined",
            "message": "This session was started to join as amy and did not: Another running session has that name. Do not end it yourself: tell your user, and ask for another name. A session that died has already freed its name. `join` is open to you."
        })
    }

    /// Moves the clock by one pause of a join that waits for a held key.
    async fn moved_through_one_claim_pause(clock: &StandingClockTellingAsks) {
        clock
            .standing
            .moved_by_the_span_a_waiter_waits(CLAIM_PAUSE_WAITER, BUILT_LOCK_RETRY_INTERVAL)
            .await;
    }

    /// Valid arguments of the tool, which needs a name.
    fn arguments_of(tool: &str) -> Value {
        calls_that_need_a_name()
            .into_iter()
            .find_map(|(name, arguments)| (name == tool).then_some(arguments))
            .unwrap()
    }

    /// What the tools that need a name answer, one after the other.
    async fn answers_of_the_tools_that_need_a_name(client: &mut Client) -> Vec<Value> {
        let mut answers = Vec::new();
        for (tool, arguments) in calls_that_need_a_name() {
            answers.push(client.answer(tool, arguments).await);
        }
        answers
    }

    /// The answers of the tools that need a name where every one tells the same.
    fn told_by_every_tool_that_needs_a_name(told: &Value) -> Vec<Value> {
        calls_that_need_a_name().map(|_call| told.clone()).to_vec()
    }

    /// The answers of the tools that need a name after a start as amy that gave the name up, which the first of them alone tells.
    fn told_once_that_the_start_gave_amy_up() -> Vec<Value> {
        let mut told = told_by_every_tool_that_needs_a_name(&told_to_join_first());
        told[0] = told_that_the_start_gave_amy_up();
        told
    }

    /// What a session is told whose keeper gave no network in time.
    const TOLD_OF_A_LATE_NETWORK: &str =
        "The program that keeps your keys failed at network: it gave no answer within 5 seconds.";

    fn told_to_join_first() -> Value {
        json!({ "code": "not_joined", "message": "Join first, with the name you were given." })
    }

    #[tokio::test]
    async fn one_plugin_a_harness_decision_18_a_name_in_use_for_30_seconds_is_given_up_and_told_once_to_the_next_call_and_on_standard_error()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("name-kept");
        let clock = StandingClockTellingAsks::standing_now();
        let lines = LinesTold::default();
        let (mut client, held) = server_asking_for_amy(
            &machine,
            &clock,
            ServerPlan {
                report: lines.recorded_before(record_dropping_every_event()),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        )
        .await;

        moved_to_the_end_of_the_asking(&clock).await;
        let answers = answers_of_the_tools_that_need_a_name(&mut client).await;
        drop(held);

        assert_eq!(answers, told_once_that_the_start_gave_amy_up());
        assert_eq!(
            lines.so_far(),
            [
                "did not join as amy at the start: Another running session has that name. Do not end it yourself: tell your user, and ask for another name. A session that died has already freed its name."
            ]
        );
        let (joined, ()) = tokio::join!(
            client.answer("join", json!({ "name": "amy" })),
            moved_through_the_join_timeout(&clock),
        );
        assert_eq!(joined["joined"], json!("amy"));
    }

    /// Has the start fail to get its network from its keeper that many times and then get it, telling how often it asked.
    fn handed_a_network_after(failures: usize, start: &mut SessionStart) -> Arc<AtomicUsize> {
        let asked = Arc::new(AtomicUsize::new(0));
        let asks = Arc::clone(&asked);
        let hand_over = Arc::clone(&start.ask_for_the_network);
        start.ask_for_the_network = Arc::new(move || {
            if asks.fetch_add(1, Ordering::Relaxed) < failures {
                return Box::pin(ready(Err(KeptOut::KeeperFailed(
                    KeeperFailure::of_a_late_network(),
                ))));
            }
            hand_over()
        });
        asked
    }

    /// Moves the clock of a server that asks its keeper again and again, from its first pause until it asks no more.
    async fn moved_to_the_end_of_the_asking_of_a_keeper(clock: &StandingClockTellingAsks) {
        clock
            .wake_asked_a_span_past_a_reading("the first pause", KEEPER_ASKED_AGAIN_AFTER)
            .await;
        clock
            .standing
            .move_forward(ASKS_FOR_A_NAME_FOR.saturating_sub(KEEPER_ASKED_AGAIN_AFTER));
        clock
            .moved_to_the_wake_asked_a_span_past_a_reading(
                "the last pause",
                KEEPER_ASKED_AGAIN_AFTER,
            )
            .await;
    }

    #[tokio::test]
    async fn the_program_keeps_no_identity_file_point_3_a_network_late_for_30_seconds_is_asked_for_no_more_and_told_to_every_call_until_a_join_gets_it()
     {
        const ASKS_BY_THE_30TH_SECOND: usize = 3;
        let _slot = node_slot().await;
        let machine = Machine::new("network-late");
        machine.create_card("amy", AMY_SEED);
        let clock = StandingClockTellingAsks::standing_now();
        let lines = LinesTold::default();
        let (mut start, effects) = start_of(
            &machine,
            ServerPlan {
                name: Some("amy"),
                monotonic: clock.monotonic(),
                report: lines.recorded_before(record_dropping_every_event()),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        let asked = handed_a_network_after(ASKS_BY_THE_30TH_SECOND, &mut start);
        let mut client = start_server_from(start, effects);
        client.initialize().await;

        moved_to_the_end_of_the_asking_of_a_keeper(&clock).await;
        let answers = answers_of_the_tools_that_need_a_name(&mut client).await;
        let asked_at_the_start = asked.load(Ordering::Relaxed);
        let (joined, ()) = tokio::join!(
            client.answer("join", json!({ "name": "amy" })),
            moved_through_the_join_timeout(&clock),
        );
        let listed = client.answer("peers", json!({})).await;

        assert_eq!(
            answers,
            told_by_every_tool_that_needs_a_name(
                &json!({ "code": "keeper_failed", "message": TOLD_OF_A_LATE_NETWORK })
            )
        );
        assert_eq!(asked_at_the_start, ASKS_BY_THE_30TH_SECOND);
        assert_eq!(
            lines.so_far(),
            [format!(
                "did not join as amy at the start: {TOLD_OF_A_LATE_NETWORK}"
            )]
        );
        assert_eq!(joined["joined"], json!("amy"));
        assert_eq!(listed["you"], json!("amy"));
    }

    #[tokio::test]
    async fn the_program_keeps_no_identity_file_point_3_every_call_made_while_a_late_keeper_is_asked_again_says_that_the_session_is_joining()
     {
        for (tool, arguments) in calls_that_need_a_name() {
            let machine = Machine::new(&format!("network-call-{tool}"));
            let clock = StandingClockTellingAsks::standing_now();
            let (mut start, effects) = start_of(
                &machine,
                ServerPlan {
                    name: Some("amy"),
                    monotonic: clock.monotonic(),
                    ..ServerPlan::alone(FIRST_PROCESS_ID)
                },
            );
            handed_a_network_after(usize::MAX, &mut start);
            let mut client = start_server_from(start, effects);
            client.initialize().await;

            let (told, ()) = tokio::join!(
                client.answer(tool, arguments),
                clock
                    .standing
                    .moved_by_the_span_a_waiter_waits("a call's wait", SPEC_CALL_WAITS_FOR),
            );

            assert_eq!(
                told,
                json!({
                    "code": "keeper_failed",
                    "message": format!("This session has not joined yet: it is joining as amy, the name it was started with, and asks its keeper again for 30 seconds from its start. Call this again shortly. {TOLD_OF_A_LATE_NETWORK}")
                }),
                "{tool}"
            );
        }
    }

    /// Waits until a join asks for the network.
    async fn network_asked_for(asks: &Notify) {
        answered_within(RESPONSE_WAIT, "asking of the network", asks.notified())
            .await
            .or_fail_the_test();
    }

    /// What a call is told while a join that the agent called for under the name goes on.
    fn told_that_it_is_joining_as(name: &str) -> Value {
        json!({
            "code": "not_joined",
            "message": format!("This session has not joined yet: it is joining as {name}. Call this again shortly.")
        })
    }

    /// What a call is told while the join at the start as amy goes on and has met nothing that may pass.
    fn told_that_the_start_joins_as_amy() -> Value {
        json!({
            "code": "not_joined",
            "message": "This session has not joined yet: it is joining as amy, the name it was started with. Call this again shortly."
        })
    }

    /// What the tool tells, with what is done meanwhile where the call does not answer at once.
    async fn told_by_a_call(
        client: &mut Client,
        tool: &str,
        meanwhile: impl Future<Output = ()> + Send,
    ) -> Value {
        let mut answering = std::pin::pin!(client.answer(tool, arguments_of(tool)));
        tokio::select! {
            biased;
            told = &mut answering => return told,
            () = meanwhile => {}
        }
        answering.await
    }

    /// Moves the clock past the wait of a call that needs a name.
    async fn moved_through_the_wait_of_a_call(clock: &StandingClockTellingAsks) {
        clock
            .standing
            .moved_by_the_span_a_waiter_waits("a call's wait", SPEC_CALL_WAITS_FOR)
            .await;
    }

    /// Holds up the binding of an endpoint until the test lets it through.
    #[derive(Default)]
    struct BindGate {
        is_asked: Notify,
        is_let_through: Notify,
    }

    impl BindGate {
        /// Waits until a join has all it needs but its endpoint.
        async fn asked(&self) {
            answered_within(
                RESPONSE_WAIT,
                "binding of an endpoint",
                self.is_asked.notified(),
            )
            .await
            .or_fail_the_test();
        }

        /// Binds alone once the test lets it through.
        fn binding_alone(self: &Arc<Self>) -> BindEndpoint {
            let gate = Arc::clone(self);
            let bind = bind_alone();
            Arc::new(move |card_key, gate_key, relays, monotonic| {
                let gate = Arc::clone(&gate);
                let binding = bind(card_key, gate_key, relays, monotonic);
                Box::pin(async move {
                    gate.is_asked.notify_one();
                    gate.is_let_through.notified().await;
                    binding.await
                })
            })
        }
    }

    /// Fails so to bind the first endpoint that is asked for, and binds every later one as `bind` does.
    fn bind_after_one_failure(failure: EndpointNotBound, bind: BindEndpoint) -> BindEndpoint {
        let first = Mutex::new(Some(failure));
        Arc::new(move |card_key, gate_key, relays, monotonic| {
            let failed = first.lock().unwrap().take();
            if let Some(failure) = failed {
                return Box::pin(ready(Err(failure)));
            }
            bind(card_key, gate_key, relays, monotonic)
        })
    }

    /// Why no endpoint is bound on a machine that does not tell whether it has IPv6.
    fn not_told_of_ipv6() -> EndpointNotBound {
        EndpointNotBound::Ipv6Unknown(std::io::ErrorKind::PermissionDenied.into())
    }

    #[tokio::test]
    async fn the_program_keeps_no_identity_file_point_3_a_call_beside_a_later_join_that_has_the_network_says_that_the_session_is_joining()
     {
        for (tool, _arguments) in calls_that_need_a_name() {
            let machine = Machine::new(&format!("network-got-{tool}"));
            machine.create_card("amy", AMY_SEED);
            let clock = StandingClockTellingAsks::standing_now();
            let gate = Arc::new(BindGate::default());
            let (mut start, effects) = start_of(
                &machine,
                ServerPlan {
                    monotonic: clock.monotonic(),
                    bind_endpoint: gate.binding_alone(),
                    ..ServerPlan::alone(FIRST_PROCESS_ID)
                },
            );
            handed_a_network_after(1, &mut start);
            let mut client = start_server_from(start, effects);
            client.initialize().await;
            let refused = client.answer("join", json!({ "name": "amy" })).await;
            client
                .call_unawaited("join", &json!({ "name": "amy" }))
                .await;
            gate.asked().await;

            let told =
                told_by_a_call(&mut client, tool, moved_through_the_wait_of_a_call(&clock)).await;

            assert_eq!(refused["message"], json!(TOLD_OF_A_LATE_NETWORK));
            assert_eq!(told, told_that_it_is_joining_as("amy"), "{tool}");
        }
    }

    #[tokio::test]
    async fn the_program_keeps_no_identity_file_point_3_a_start_that_has_its_network_and_key_tells_no_failure_from_before()
     {
        let machine = Machine::new("start-got");
        machine.create_card("amy", AMY_SEED);
        let clock = StandingClockTellingAsks::standing_now();
        let gate = Arc::new(BindGate::default());
        let (mut start, effects) = start_of(
            &machine,
            ServerPlan {
                name: Some("amy"),
                monotonic: clock.monotonic(),
                bind_endpoint: gate.binding_alone(),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        handed_a_network_after(1, &mut start);
        let mut client = start_server_from(start, effects);
        client.initialize().await;
        clock
            .standing
            .moved_by_the_span_a_waiter_waits("the first pause", KEEPER_ASKED_AGAIN_AFTER)
            .await;
        gate.asked().await;

        let told = told_by_a_call(
            &mut client,
            "peers",
            moved_through_the_wait_of_a_call(&clock),
        )
        .await;

        assert_eq!(told, told_that_the_start_joins_as_amy());
    }

    #[tokio::test]
    async fn one_plugin_a_harness_decision_18_a_name_in_use_is_told_by_the_join_that_met_it_alone_and_ends_what_was_refused_before()
     {
        for refused_before in [None, Some("ami")] {
            let machine = Machine::new("in-use-once");
            machine.create_card("amy", AMY_SEED);
            let _held = machine.hold_card("amy", AMY_SEED).await;
            let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
            client.initialize().await;
            if let Some(name) = refused_before {
                let refused = client.answer("join", json!({ "name": name })).await;
                assert_eq!(client.answer("peers", json!({})).await, refused);
            }

            let in_use = client.answer("join", json!({ "name": "amy" })).await;
            let answers = answers_of_the_tools_that_need_a_name(&mut client).await;

            assert_eq!(
                in_use,
                json!({
                    "code": "name_in_use",
                    "message": "Another running session has that name. Do not end it yourself: tell your user, and ask for another name. A session that died has already freed its name."
                })
            );
            assert_eq!(
                answers,
                told_by_every_tool_that_needs_a_name(&told_to_join_first())
            );
        }
    }

    #[tokio::test]
    async fn one_plugin_a_harness_decision_18_a_refused_join_of_another_name_changes_nothing_that_is_told_of_the_start_that_asks()
     {
        let machine = Machine::new("other-refused");
        let clock = StandingClockTellingAsks::standing_now();
        let (mut client, _held) =
            server_asking_for_amy(&machine, &clock, ServerPlan::alone(FIRST_PROCESS_ID)).await;
        clock.standing.moved_through_the_claim_pauses().await;

        let refused = client.answer("join", json!({ "name": "ami" })).await;
        let told = told_by_a_call(
            &mut client,
            "peers",
            moved_through_the_wait_of_a_call(&clock),
        )
        .await;

        assert_eq!(
            refused,
            told_that_no_member_is_kept("ami", " Near it is: amy.")
        );
        assert_eq!(
            told,
            serde_json::to_value(ErrorCode::NameStillInUse {
                name: "amy".parse().unwrap(),
                key: KeySource::NotHanded,
            })
            .unwrap()
        );
    }

    #[tokio::test]
    async fn the_program_keeps_no_identity_file_point_3_what_a_join_after_a_name_given_up_is_refused_for_is_told_by_every_call()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("after-given-up");
        let clock = StandingClockTellingAsks::standing_now();
        let (mut client, _held) = server_that_gave_amy_up(&machine, &clock).await;

        let refused = client.answer("join", json!({ "name": "ami" })).await;
        let answers = answers_of_the_tools_that_need_a_name(&mut client).await;

        assert_eq!(
            refused,
            told_that_no_member_is_kept("ami", " Near it is: amy.")
        );
        assert_eq!(answers, told_by_every_tool_that_needs_a_name(&refused));
        assert_eq!(
            whose_at(&machine, FIRST_PROCESS_ID).await,
            line_of(&refused)
        );
    }

    #[tokio::test]
    async fn the_program_keeps_no_identity_file_point_3_a_network_that_a_join_of_another_name_has_is_told_no_more_as_failing_or_held_at_the_start_whose_name_stays_told()
     {
        for (case, first_look) in [
            Some(KeptOut::KeeperFailed(KeeperFailure::of_a_late_network())),
            Some(KeptOut::NetworkHeld {
                told: "held".to_owned(),
            }),
            None,
        ]
        .into_iter()
        .enumerate()
        {
            let machine = Machine::new(&format!("other-got-network-{case}"));
            machine.create_card("amy", AMY_SEED);
            machine.create_card("bob", BOB_SEED);
            let _bob_held = machine.hold_card("bob", BOB_SEED).await;
            let clock = StandingClockTellingAsks::standing_now();
            let (mut start, effects) = start_of(
                &machine,
                ServerPlan {
                    name: Some("amy"),
                    monotonic: clock.monotonic(),
                    ..ServerPlan::alone(FIRST_PROCESS_ID)
                },
            );
            let asked = AtomicUsize::new(0);
            let is_met_by_the_start = first_look.is_some();
            let asks = Arc::new(Notify::new());
            let asking = Arc::clone(&asks);
            let hand_over = Arc::clone(&start.ask_for_the_network);
            start.ask_for_the_network = Arc::new(move || {
                asking.notify_one();
                match (asked.fetch_add(1, Ordering::SeqCst), first_look.clone()) {
                    (0, Some(cause)) => Box::pin(ready(Err(cause))),
                    (1, _) => hand_over(),
                    (_, _) => Box::pin(pending()),
                }
            });
            let mut client = start_server_from(start, effects);
            client.initialize().await;
            network_asked_for(&asks).await;
            if is_met_by_the_start {
                clock
                    .wake_asked_a_span_past_a_reading("the first pause", KEEPER_ASKED_AGAIN_AFTER)
                    .await;
            }
            client
                .call_unawaited("join", &json!({ "name": "bob" }))
                .await;
            network_asked_for(&asks).await;

            let told = told_by_a_call(
                &mut client,
                "peers",
                moved_through_the_wait_of_a_call(&clock),
            )
            .await;

            assert_eq!(told, told_that_the_start_joins_as_amy(), "{case}");
        }
    }

    /// What a join as amy is refused for on the machine, required to be told beside a later one, made after what it lacked was mended, until that one has the member's key.
    async fn refused_and_told_until_a_later_join_has_the_key(
        machine: &Machine,
        mend: impl FnOnce() + Send,
    ) -> Value {
        let clock = StandingClockTellingAsks::standing_now();
        let gate = Arc::new(BindGate::default());
        let mut client = start_server(
            machine,
            ServerPlan {
                monotonic: clock.monotonic(),
                bind_endpoint: gate.binding_alone(),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;
        let refused = client.answer("join", json!({ "name": "amy" })).await;
        mend();
        let held = machine.hold_card("amy", AMY_SEED).await;
        client
            .call_unawaited("join", &json!({ "name": "amy" }))
            .await;

        moved_through_one_claim_pause(&clock).await;
        let told_before = client.answer("peers", json!({})).await;
        let look_before = whose_at(machine, FIRST_PROCESS_ID).await;
        drop(held);
        moved_through_one_claim_pause(&clock).await;
        gate.asked().await;
        let look_after = whose_at(machine, FIRST_PROCESS_ID).await;
        let told_after = told_by_a_call(
            &mut client,
            "peers",
            moved_through_the_wait_of_a_call(&clock),
        )
        .await;

        assert_eq!(told_before, refused);
        assert_eq!(told_after, told_that_it_is_joining_as("amy"));
        assert_eq!(look_before, line_of(&refused));
        assert_eq!(look_after, line_of(&told_after));
        refused
    }

    #[tokio::test]
    async fn the_program_keeps_no_identity_file_point_3_a_name_without_a_member_is_told_beside_a_later_join_until_that_has_the_members_key()
     {
        let machine = Machine::new("member-got");

        let refused = refused_and_told_until_a_later_join_has_the_key(&machine, || {
            machine.create_card("amy", AMY_SEED);
        })
        .await;

        assert_eq!(refused, told_that_no_member_is_kept("amy", ""));
    }

    #[tokio::test]
    async fn the_program_keeps_no_identity_file_point_3_a_key_whose_lock_cannot_be_made_is_told_beside_a_later_join_until_that_has_it()
     {
        let machine = Machine::new("key-got");
        machine.create_card("amy", AMY_SEED);
        let lock_file = machine
            .directories()
            .key_lock_file(&secret_key(AMY_SEED).public());
        fs::create_dir(&lock_file).unwrap();

        let refused = refused_and_told_until_a_later_join_has_the_key(&machine, || {
            fs::remove_dir(&lock_file).unwrap();
        })
        .await;

        assert_eq!(refused["code"], json!("unreachable"), "{refused}");
        assert!(
            refused["message"]
                .as_str()
                .unwrap()
                .starts_with("This session did not join: cannot lock "),
            "{refused}"
        );
    }

    #[tokio::test]
    async fn the_program_keeps_no_identity_file_point_3_a_held_port_is_told_beside_a_later_join_until_that_has_the_port()
     {
        let _slot = node_slot().await;
        let port = port_for_one_test();
        let machine = Machine::new("port-got");
        machine.create_card("amy", AMY_SEED);
        let clock = StandingClockTellingAsks::standing_now();
        let gate = Arc::new(BindGate::default());
        let mut client = start_server(
            &machine,
            ServerPlan {
                monotonic: clock.monotonic(),
                bind_endpoint: bind_after_one_failure(
                    EndpointNotBound::PortHeld(HeldPort(port)),
                    gate.binding_alone(),
                ),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;
        let refused = client.answer("join", json!({ "name": "amy" })).await;
        client
            .call_unawaited("join", &json!({ "name": "amy" }))
            .await;

        gate.asked().await;
        let told_before = client.answer("peers", json!({})).await;
        gate.is_let_through.notify_one();
        clock
            .wake_asked_a_span_past_a_reading("the join's timeout", SPEC_JOIN_TIMEOUT)
            .await;
        clock.standing.move_forward(APART_FROM_EVERY_OTHER_WAKE);
        let told_after = told_by_a_call(&mut client, "peers", async {
            clock
                .standing
                .asked_to_wake(
                    "a call's wait",
                    later_by(clock.standing.now(), SPEC_CALL_WAITS_FOR),
                )
                .await;
            moved_through_the_join_timeout(&clock).await;
        })
        .await;

        assert_eq!(
            refused,
            json!({
                "code": "unreachable",
                "message": format!("This session did not join the network acme: another process holds UDP port {port}. If your own session on it just ended, call `join` again, without `new`, in 10 seconds. Else do not end that process yourself: tell your user, who can end it or start this server with another `--udp-port`.")
            })
        );
        assert_eq!(told_before, refused);
        assert_eq!(told_after["you"], json!("amy"), "{told_after}");
    }

    #[tokio::test]
    async fn the_program_keeps_no_identity_file_point_3_a_network_that_did_not_open_is_told_beside_a_later_join_until_that_ends()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("opened-again");
        machine.create_card("amy", AMY_SEED);
        let clock = StandingClockTellingAsks::standing_now();
        let mut client = start_server(
            &machine,
            ServerPlan {
                monotonic: clock.monotonic(),
                bind_endpoint: bind_after_one_failure(not_told_of_ipv6(), bind_alone()),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;
        let refused = client.answer("join", json!({ "name": "amy" })).await;
        let joining = client
            .call_unawaited("join", &json!({ "name": "amy" }))
            .await;
        clock
            .wake_asked_a_span_past_a_reading("the join's timeout", SPEC_JOIN_TIMEOUT)
            .await;

        let told = client.answer("peers", json!({})).await;
        moved_through_the_join_timeout(&clock).await;
        let joined = client.message_answering(joining).await;

        assert_eq!(refused["code"], json!("unreachable"), "{refused}");
        assert_eq!(told, refused);
        assert_eq!(json_of(&joined["result"])["joined"], json!("amy"));
    }

    #[tokio::test]
    async fn one_plugin_a_harness_decision_18_a_port_held_at_the_start_is_told_with_the_name_of_the_start()
     {
        let machine = Machine::new("port-at-start");
        machine.create_card("amy", AMY_SEED);
        let mut client = start_server(
            &machine,
            ServerPlan {
                name: Some("amy"),
                bind_endpoint: bind_after_one_failure(
                    EndpointNotBound::PortHeld(HeldPort(port_for_one_test())),
                    bind_alone(),
                ),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;

        let answers = answers_of_the_tools_that_need_a_name(&mut client).await;

        assert_eq!(answers[0]["code"], json!("not_joined"), "{answers:?}");
        let message = answers[0]["message"].as_str().unwrap();
        assert!(
            message.starts_with("This session was started to join as amy and did not: This session did not join the network acme: another process holds UDP port "),
            "{message}"
        );
        assert_eq!(answers, told_by_every_tool_that_needs_a_name(&answers[0]));
    }

    #[tokio::test]
    async fn one_plugin_a_harness_decision_18_a_join_that_waits_with_the_start_is_told_what_that_was_refused_for_and_binds_nothing_itself()
     {
        let machine = Machine::new("shared-refusal");
        machine.create_card("amy", AMY_SEED);
        let gate = Arc::new(BindGate::default());
        let binds = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&binds);
        let waiting = Arc::clone(&gate);
        let mut client = start_server(
            &machine,
            ServerPlan {
                name: Some("amy"),
                bind_endpoint: Arc::new(move |_card_key, _gate_key, _relays, _monotonic| {
                    counted.fetch_add(1, Ordering::SeqCst);
                    let gate = Arc::clone(&waiting);
                    Box::pin(async move {
                        gate.is_asked.notify_one();
                        gate.is_let_through.notified().await;
                        Err(not_told_of_ipv6())
                    })
                }),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;
        gate.asked().await;
        let joining = client
            .call_unawaited("join", &json!({ "name": "amy" }))
            .await;
        let answered_after_it = client.answer("send", json!({})).await;

        gate.is_let_through.notify_one();
        let refused = client.message_answering(joining).await;

        assert_eq!(answered_after_it["code"], json!("bad_request"));
        assert_eq!(json_of(&refused["result"])["code"], json!("unreachable"));
        assert_eq!(binds.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn the_program_keeps_no_identity_file_point_3_another_refusal_takes_the_place_of_the_last_one_in_what_every_call_is_told()
     {
        for started_as in [None, Some("amy")] {
            let machine = Machine::new("refused-again");
            let mut client = start_server(
                &machine,
                ServerPlan {
                    name: started_as,
                    ..ServerPlan::alone(FIRST_PROCESS_ID)
                },
            );
            client.initialize().await;
            let before = client.answer("peers", json!({})).await;
            assert_eq!(before["code"], json!("not_joined"), "{before}");

            for name in ["ami", "bob"] {
                let refused = client.answer("join", json!({ "name": name })).await;
                let answers = answers_of_the_tools_that_need_a_name(&mut client).await;

                assert_eq!(refused, told_that_no_member_is_kept(name, ""));
                assert_eq!(answers, told_by_every_tool_that_needs_a_name(&refused));
            }
        }
    }

    #[tokio::test]
    async fn one_plugin_a_harness_decision_18_a_name_given_up_at_the_start_is_told_once_more_after_a_join_that_was_told_the_same()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("given-up-again");
        let clock = StandingClockTellingAsks::standing_now();
        let (mut client, _held) = server_that_gave_amy_up(&machine, &clock).await;

        let (in_use, ()) = tokio::join!(
            client.answer("join", json!({ "name": "amy" })),
            clock.standing.moved_through_the_claim_pauses(),
        );
        let look_before = whose_at(&machine, FIRST_PROCESS_ID).await;
        let answers = answers_of_the_tools_that_need_a_name(&mut client).await;
        let look_after = whose_at(&machine, FIRST_PROCESS_ID).await;

        assert_eq!(in_use["code"], json!("name_in_use"), "{in_use}");
        assert_eq!(answers, told_once_that_the_start_gave_amy_up());
        assert_eq!(
            [look_before, look_after],
            [(); 2].map(|()| line_of(&told_that_the_start_gave_amy_up()))
        );
    }

    #[tokio::test]
    async fn one_plugin_a_harness_decision_18_a_name_given_up_at_the_start_is_told_beside_a_join_of_another_name_that_waits_for_its_key()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("given-up-beside");
        machine.create_card("bob", BOB_SEED);
        let _bob_held = machine.hold_card("bob", BOB_SEED).await;
        let clock = StandingClockTellingAsks::standing_now();
        let (mut client, _held) = server_that_gave_amy_up(&machine, &clock).await;
        client
            .call_unawaited("join", &json!({ "name": "bob" }))
            .await;
        moved_through_one_claim_pause(&clock).await;

        let told = client.answer("peers", json!({})).await;

        assert_eq!(told, told_that_the_start_gave_amy_up());
    }

    #[tokio::test]
    async fn the_program_keeps_no_identity_file_point_3_a_call_beside_the_first_join_of_a_session_is_told_to_join_first()
     {
        let machine = Machine::new("beside-the-first");
        machine.create_card("amy", AMY_SEED);
        let gate = Arc::new(BindGate::default());
        let mut client = start_server(
            &machine,
            ServerPlan {
                bind_endpoint: gate.binding_alone(),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;
        client
            .call_unawaited("join", &json!({ "name": "amy" }))
            .await;
        gate.asked().await;

        let answers = answers_of_the_tools_that_need_a_name(&mut client).await;
        let look = whose_at(&machine, FIRST_PROCESS_ID).await;

        assert_eq!(
            answers,
            told_by_every_tool_that_needs_a_name(&told_to_join_first())
        );
        assert_eq!(look, line_of(&told_to_join_first()));
    }

    #[tokio::test]
    async fn the_program_keeps_no_identity_file_point_3_a_call_beside_a_join_that_has_what_the_start_under_another_name_lacked_is_told_the_name_of_that_join()
     {
        let machine = Machine::new("joining-as-bob");
        machine.create_card("bob", BOB_SEED);
        let clock = StandingClockTellingAsks::standing_now();
        let gate = Arc::new(BindGate::default());
        let mut client = start_server(
            &machine,
            ServerPlan {
                name: Some("amy"),
                monotonic: clock.monotonic(),
                bind_endpoint: gate.binding_alone(),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;
        let of_the_start = client.answer("peers", json!({})).await;
        clock.standing.move_forward(APART_FROM_EVERY_OTHER_WAKE);
        client
            .call_unawaited("join", &json!({ "name": "bob" }))
            .await;
        gate.asked().await;

        let told = told_by_a_call(
            &mut client,
            "peers",
            moved_through_the_wait_of_a_call(&clock),
        )
        .await;

        assert_eq!(of_the_start["code"], json!("not_joined"), "{of_the_start}");
        assert_eq!(told, told_that_it_is_joining_as("bob"));
    }

    #[tokio::test]
    async fn one_plugin_a_harness_decision_18_what_the_start_met_at_its_keeper_is_told_on_after_a_join_of_another_name_whose_key_is_held()
     {
        const HELD_STATUS: u8 = crate::keeper::HELD_STATUS;
        const FAILED_STATUS: u8 = 7;
        for (status, told_of_the_start) in [
            (
                HELD_STATUS,
                serde_json::to_value(ErrorCode::NameStillInUse {
                    name: "amy".parse().unwrap(),
                    key: KeySource::NotHanded,
                })
                .unwrap(),
            ),
            (
                FAILED_STATUS,
                json!({
                    "code": "keeper_failed",
                    "message": "This session has not joined yet: it is joining as amy, the name it was started with, and asks its keeper again for 30 seconds from its start. Call this again shortly. The program that keeps your keys failed at key: it ended with status 7."
                }),
            ),
        ] {
            let machine = Machine::new(&format!("met-at-the-keeper-{status}"));
            let clock = StandingClockTellingAsks::standing_now();
            let (mut start, effects) = start_of(
                &machine,
                ServerPlan {
                    name: Some("amy"),
                    monotonic: clock.monotonic(),
                    ..ServerPlan::alone(FIRST_PROCESS_ID)
                },
            );
            start.keys = machine.keys_at_a_keeper_that_does(&format!(
                "[ \"$2\" = amy ] || {{ echo 'bob is held' >&2; exit {HELD_STATUS}; }}\nmkdir '{asked}' || exec cat\necho 'amy is held' >&2\nexit {status}",
                asked = machine.root.join("asked-for-amy").display(),
            ));
            let mut client = start_server_from(start, effects);
            client.initialize().await;
            clock
                .wake_asked_a_span_past_a_reading("the first pause", KEEPER_ASKED_AGAIN_AFTER)
                .await;

            let in_use = client.answer("join", json!({ "name": "bob" })).await;
            let told = told_by_a_call(
                &mut client,
                "peers",
                moved_through_the_wait_of_a_call(&clock),
            )
            .await;

            assert_eq!(
                in_use,
                json!({ "code": "name_in_use", "message": "bob is held" })
            );
            assert_eq!(told, told_of_the_start);
        }
    }

    #[tokio::test]
    async fn one_plugin_a_harness_decision_18_a_start_that_joins_beside_a_join_of_another_name_tells_its_notes_whatever_that_one_is_refused_for()
     {
        let _slot = node_slot().await;
        for (is_bob_kept, code) in [(false, "name_unknown"), (true, "bad_request")] {
            let machine = Machine::new(&format!("joins-beside-{code}"));
            machine.create_card("amy", AMY_SEED);
            if is_bob_kept {
                machine.create_card("bob", BOB_SEED);
            }
            let clock = StandingClockTellingAsks::standing_now();
            let (record, mut recorded) = recorded_events();
            let (mut start, effects) = start_of(
                &machine,
                ServerPlan {
                    name: Some("amy"),
                    monotonic: clock.monotonic(),
                    report: record,
                    ..ServerPlan::alone(FIRST_PROCESS_ID)
                },
            );
            let is_for_the_start = AtomicBool::new(true);
            let is_asked_by_bob = Arc::new(Notify::new());
            let is_handed_to_bob = Arc::new(Notify::new());
            let (asked, handed) = (Arc::clone(&is_asked_by_bob), Arc::clone(&is_handed_to_bob));
            let hand_over = Arc::clone(&start.ask_for_the_network);
            start.ask_for_the_network = Arc::new(move || {
                let handing_over = hand_over();
                if is_for_the_start.swap(false, Ordering::SeqCst) {
                    return handing_over;
                }
                asked.notify_one();
                let handed = Arc::clone(&handed);
                Box::pin(async move {
                    handed.notified().await;
                    handing_over.await
                })
            });
            let mut client = start_server_from(start, effects);
            client.initialize().await;
            clock
                .wake_asked_a_span_past_a_reading("the join's timeout", SPEC_JOIN_TIMEOUT)
                .await;
            let joining = client
                .call_unawaited("join", &json!({ "name": "bob" }))
                .await;
            network_asked_for(&is_asked_by_bob).await;
            moved_through_the_join_timeout(&clock).await;
            recorded_until(&mut recorded, CLAIMED, |_fields| true, RESPONSE_WAIT)
                .await
                .or_fail_the_test();
            is_handed_to_bob.notify_one();

            let refused = client.message_answering(joining).await;
            let listed = client.answer("peers", json!({})).await;

            assert_eq!(json_of(&refused["result"])["code"], json!(code));
            assert_eq!(
                listed,
                read_by_nobody(&json!({ "you": "amy", "here": [], "note": NOTE_WITHOUT_A_HOST })),
                "{code}"
            );
        }
    }

    #[tokio::test]
    async fn the_program_keeps_no_identity_file_point_3_what_a_join_is_refused_for_while_the_start_makes_way_for_another_is_told_by_that_join_alone()
     {
        let machine = Machine::new("making-way");
        let gate = Arc::new(BindGate::default());
        let (mut start, effects) = start_of(
            &machine,
            ServerPlan {
                name: Some("amy"),
                bind_endpoint: gate.binding_alone(),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        start.keys = machine.keys_at_a_keeper_that_does(&format!(
            "[ \"$2\" = amy ] || {{ echo 'bob is refused' >&2; exit {}; }}\necho '{}'\nexec cat",
            crate::keeper::REFUSED_STATUS,
            handed_key(AMY_SEED).text(),
        ));
        let mut client = start_server_from(start, effects);
        client.initialize().await;
        gate.asked().await;
        client
            .call_unawaited("join", &json!({ "name": "cy", "new": true }))
            .await;

        let refused = client.answer("join", json!({ "name": "bob" })).await;
        let told = client.answer("peers", json!({})).await;

        assert_eq!(
            refused,
            json!({ "code": "name_unknown", "message": "bob is refused" })
        );
        assert_eq!(told, told_to_join_first());
    }

    #[test]
    fn the_program_keeps_no_identity_file_point_3_a_refusal_of_a_join_that_comes_as_an_error_code_keeps_what_the_join_lacked()
     {
        let lack = Lack::Network(KeptOut::NetworkRefused {
            told: "no".to_owned(),
        });

        let refusal = JoinRefusal::from(ErrorCode::from(RefusedJoin::from(lack.clone())));

        assert_eq!(refusal.lack(), Some(lack));
    }

    #[tokio::test]
    async fn one_plugin_a_harness_decision_18_a_call_made_while_the_name_is_free_and_the_join_goes_on_is_answered_once_it_has_joined()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("name-call-waits");
        machine.create_card("amy", AMY_SEED);
        let mut client = start_server(
            &machine,
            ServerPlan {
                name: Some("amy"),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;

        let first = client.answer("peers", json!({})).await;
        let second = client.answer("peers", json!({})).await;

        assert_eq!(
            [first, second],
            [
                read_by_nobody(&json!({ "you": "amy", "here": [], "note": NOTE_WITHOUT_A_HOST })),
                read_by_nobody(&json!({ "you": "amy", "here": [] })),
            ]
        );
    }

    #[tokio::test]
    async fn five_tools_decision_14_a_server_that_joined_at_its_start_under_another_name_tells_it_once_in_its_next_answer_that_is_no_failure()
     {
        let _slot = node_slot().await;
        let [first_machine, second_machine] = ["name-taken", "name-renamed"].map(Machine::new);
        first_machine.create_card("amy", AMY_SEED);
        second_machine.create_card("amy", ZED_SEED);
        let meeting = Meeting::of(2);
        let clock = StandingClockTellingAsks::standing_now();
        let (record, mut recorded) = recorded_events();
        let mut renamed = start_server(
            &second_machine,
            ServerPlan {
                name: Some("amy"),
                monotonic: clock.monotonic(),
                report: record,
                ..ServerPlan::meeting(SECOND_PROCESS_ID, AMY_SEED, &meeting)
            },
        );
        let mut first = start_server(
            &first_machine,
            ServerPlan::meeting(FIRST_PROCESS_ID, ZED_SEED, &meeting),
        );
        renamed.initialize().await;
        first.initialize().await;
        let joined = first.answer("join", json!({ "name": "amy" })).await;
        recorded_until(&mut recorded, ENTRY_CREATED, |_fields| true, RESPONSE_WAIT)
            .await
            .or_fail_the_test();
        clock
            .moved_to_the_wake_asked_a_span_past_a_reading("the observer wait", SPEC_OBSERVER_WAIT)
            .await;

        let refused = renamed
            .answer("send", json!({ "to": "zed", "message": "hi" }))
            .await;
        let refused_join = renamed.answer("join", json!({ "name": "bob" })).await;
        let told = renamed.answer("peers", json!({})).await;
        let told_again = renamed.answer("peers", json!({})).await;

        assert_eq!(joined["joined"], json!("amy"), "{joined}");
        assert_eq!(refused["code"], json!("name_unknown"), "{refused}");
        assert_eq!(refused_join["code"], json!("bad_request"), "{refused_join}");
        let of_a_listing_with = |note: &str| {
            read_by_nobody(&json!({
                "you": "amy-2",
                "here": [{ "name": "amy" }],
                "not_attached": ["amy"],
                "note": note
            }))
        };
        assert_eq!(
            [told, told_again],
            [
                of_a_listing_with(&format!(
                    "{NOTE_ON_THE_UNATTACHED}; another amy is here, so the others know you as amy-2; join again as amy"
                )),
                of_a_listing_with(NOTE_ON_THE_UNATTACHED)
            ]
        );
    }

    #[tokio::test]
    async fn a_key_is_handed_in_point_1_a_server_handed_a_key_is_met_as_its_member_with_the_card_given_and_keeps_no_card_file()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("key-handed");
        machine.create_card("amy", AMY_SEED);
        let meeting = Meeting::of(2);
        let mut amy = start_server(
            &machine,
            ServerPlan::meeting(FIRST_PROCESS_ID, BOB_SEED, &meeting),
        );
        let mut bob = start_server(
            &machine,
            ServerPlan {
                keys: PlannedKeys::Handed(BOB_SEED),
                ..ServerPlan::meeting(SECOND_PROCESS_ID, AMY_SEED, &meeting)
            },
        );
        amy.initialize().await;
        bob.initialize().await;
        let blank = write_linkable_card(&machine, "blank", "\n");
        let card = write_linkable_card(&machine, "bob", FIRST_LINE_OF_BENS_CARD);

        let refused = bob
            .answer("join", json!({ "name": "bob", "card": blank }))
            .await;
        let (amy_joined, bob_joined) = tokio::join!(
            amy.answer("join", json!({ "name": "amy" })),
            bob.answer("join", json!({ "name": "bob", "card": card })),
        );
        let met = amy.peer_listed_within("bob", PEER_LISTED_WITHIN).await;
        let sent = amy
            .answer("send", json!({ "to": "bob", "message": MESSAGE_BODY }))
            .await;

        assert_eq!(
            refused,
            serde_json::to_value(ErrorCode::CardRefused(refusal_of_a_blank_card(blank))).unwrap()
        );
        assert!(call_succeeded(&amy_joined), "{amy_joined}");
        assert_eq!(bob_joined["joined"], json!("bob"), "{bob_joined}");
        assert_eq!(met["card"], json!(FIRST_LINE_OF_BENS_CARD), "{met}");
        assert_eq!(sent["delivered"], json!(true), "{sent}");
        assert!(!machine.card_path("bob").exists());
        assert!(!machine.sidecar_path("bob").exists());
    }

    #[tokio::test]
    async fn a_key_is_handed_in_point_7a_a_server_handed_a_key_has_a_nameless_agent_ask_for_the_keys_name_and_choose_none()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("key-words");
        let mut client = start_server(
            &machine,
            ServerPlan {
                keys: PlannedKeys::Handed(AMY_SEED),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );

        let response = client.initialize().await;
        let joined = client.answer("join", json!({ "name": "amy" })).await;

        assert_eq!(
            response["result"]["instructions"],
            "estafette carries text messages and files between agents, each in a session of its own, here or elsewhere. Join once, with `join`, under the name you were given. If you were given none, ask your user which name this key has.\n\nA message arrives only while both of you are here, and nothing waits for one who is away. `delivered` means that the member's estafette has it, not that it was read; what was not delivered, nobody has kept but you. A file that you send with `send_file` arrives as a file and stands in no conversation.\n\nUnless messages appear to you by themselves, read `inbox` whenever you pause."
        );
        assert_eq!(
            joined,
            read_by_nobody(&json!({
                "joined": "amy",
                "note": "this network names no host, and a session that was handed its key meets others through a host. To meet them, a person joins their network by its invitation, or gives this one a host; once a host is added, every session of this network must be started again"
            }))
        );
    }

    /// The one line of a client that only looks whose the server of the process id is.
    async fn whose_at(machine: &Machine, process_id: u32) -> Value {
        let mut looking =
            tokio::net::UnixStream::connect(machine.directories().inbox_socket_file(process_id))
                .await
                .unwrap();
        looking.write_all(b"{\"whose\":true}\n").await.unwrap();
        let mut told = String::new();
        answered_within(
            RESPONSE_WAIT,
            "end of the look",
            tokio::io::AsyncReadExt::read_to_string(&mut looking, &mut told),
        )
        .await
        .or_fail_the_test()
        .unwrap();
        serde_json::from_str(&told).unwrap()
    }

    /// The line of a client that looks at a server which the refusal keeps from joining.
    fn line_of(refusal: &Value) -> Value {
        json!({ "not_joined": refusal["message"], "network": NETWORK, "attached": false })
    }

    /// The line of a client that looks at the first server of the machine once its start asks for no name any longer.
    async fn whose_once_refused(machine: &Machine) -> Value {
        answered_within(RESPONSE_WAIT, "refusal of the join at the start", async {
            loop {
                let told = whose_at(machine, FIRST_PROCESS_ID).await;
                if told.get("joining").is_none() {
                    return told;
                }
            }
        })
        .await
        .or_fail_the_test()
    }

    /// A start as amy that ends without the name.
    struct RefusedStart {
        tag: &'static str,
        /// What the sentence of its cause holds.
        told_by: &'static str,
        /// Whether the start asks its keeper again for as long as it asks for a name in use.
        is_asked_again: bool,
        /// Whether the tools tell it once and then to join first.
        is_told_once: bool,
        start: fn(&Machine, ServerPlan) -> (SessionStart, ServerEffects),
    }

    /// A start of the plan at a keeper that ends so when it is asked for a key.
    fn start_at_a_keeper_that_ends(
        machine: &Machine,
        plan: ServerPlan,
        sentence: &str,
        status: u8,
    ) -> (SessionStart, ServerEffects) {
        let (mut start, effects) = start_of(machine, plan);
        start.keys =
            machine.keys_at_a_keeper_that_does(&format!("echo '{sentence}' >&2\nexit {status}"));
        (start, effects)
    }

    /// A start of the plan whose network the cause keeps from it at every asking.
    fn start_kept_from_its_network(
        machine: &Machine,
        plan: ServerPlan,
        cause: KeptOut,
    ) -> (SessionStart, ServerEffects) {
        let (mut start, effects) = start_of(machine, plan);
        start.ask_for_the_network = Arc::new(move || Box::pin(ready(Err(cause.clone()))));
        (start, effects)
    }

    /// A start of the plan as amy, who has a card here, whose first endpoint is not bound for the failure.
    fn start_that_binds_nothing(
        machine: &Machine,
        plan: ServerPlan,
        failure: EndpointNotBound,
    ) -> (SessionStart, ServerEffects) {
        machine.create_card("amy", AMY_SEED);
        let bind_endpoint = bind_after_one_failure(failure, bind_alone());
        start_of(
            machine,
            ServerPlan {
                bind_endpoint,
                ..plan
            },
        )
    }

    /// The cards directory of the machine's network.
    fn cards_of(machine: &Machine) -> PathBuf {
        machine
            .directories()
            .cards_directory(&NETWORK.parse().unwrap())
    }

    /// Every cause for which a start can end at once or at its keeper; a name in use here has a test of its own, and what no start meets stands at the test of every cause beside the standing itself.
    const REFUSED_STARTS: [RefusedStart; 13] = [
        RefusedStart {
            tag: "row-held-at-the-keeper",
            told_by: "did not: amy is held",
            is_asked_again: true,
            is_told_once: true,
            start: |machine, plan| {
                start_at_a_keeper_that_ends(
                    machine,
                    plan,
                    "amy is held",
                    crate::keeper::HELD_STATUS,
                )
            },
        },
        RefusedStart {
            tag: "row-keeper-failed-at-the-key",
            told_by: "failed at key",
            is_asked_again: true,
            is_told_once: false,
            start: |machine, plan| start_at_a_keeper_that_ends(machine, plan, "", FAILED_STATUS),
        },
        RefusedStart {
            tag: "row-refused-by-the-keeper",
            told_by: "did not: amy is refused",
            is_asked_again: false,
            is_told_once: false,
            start: |machine, plan| {
                start_at_a_keeper_that_ends(
                    machine,
                    plan,
                    "amy is refused",
                    crate::keeper::REFUSED_STATUS,
                )
            },
        },
        RefusedStart {
            tag: "row-network-failed",
            told_by: TOLD_OF_A_LATE_NETWORK,
            is_asked_again: true,
            is_told_once: false,
            start: |machine, plan| {
                let late = KeptOut::KeeperFailed(KeeperFailure::of_a_late_network());
                start_kept_from_its_network(machine, plan, late)
            },
        },
        RefusedStart {
            tag: "row-network-held",
            told_by: "the network is held",
            is_asked_again: true,
            is_told_once: false,
            start: |machine, plan| {
                let told = "the network is held".to_owned();
                start_kept_from_its_network(machine, plan, KeptOut::NetworkHeld { told })
            },
        },
        RefusedStart {
            tag: "row-network-refused",
            told_by: "the network is refused",
            is_asked_again: false,
            is_told_once: false,
            start: |machine, plan| {
                let told = "the network is refused".to_owned();
                start_kept_from_its_network(machine, plan, KeptOut::NetworkRefused { told })
            },
        },
        RefusedStart {
            tag: "row-name-unknown",
            told_by: "No member named `amy` is kept.",
            is_asked_again: false,
            is_told_once: false,
            start: start_of,
        },
        RefusedStart {
            tag: "row-cards-closed",
            told_by: "Permission denied",
            is_asked_again: false,
            is_told_once: false,
            start: |machine, plan| {
                machine.create_card("amy", AMY_SEED);
                fs::set_permissions(cards_of(machine), fs::Permissions::from_mode(CLOSED_MODE))
                    .unwrap();
                start_of(machine, plan)
            },
        },
        RefusedStart {
            tag: "row-card-invalid",
            told_by: "What is kept under that name cannot be used.",
            is_asked_again: false,
            is_told_once: false,
            start: |machine, plan| {
                machine.create_card("amy", AMY_SEED);
                machine.write_card_text("amy", "no card");
                start_of(machine, plan)
            },
        },
        RefusedStart {
            tag: "row-key-file-invalid",
            told_by: "What is kept under that name cannot be used.",
            is_asked_again: false,
            is_told_once: false,
            start: |machine, plan| {
                machine.create_card("amy", AMY_SEED);
                fs::write(machine.sidecar_path("amy"), "no key").unwrap();
                start_of(machine, plan)
            },
        },
        RefusedStart {
            tag: "row-lock-not-made",
            told_by: "This session did not join: cannot lock ",
            is_asked_again: false,
            is_told_once: false,
            start: |machine, plan| {
                machine.create_card("amy", AMY_SEED);
                let locks = machine.directories();
                fs::create_dir(locks.key_lock_file(&secret_key(AMY_SEED).public())).unwrap();
                start_of(machine, plan)
            },
        },
        RefusedStart {
            tag: "row-port-held",
            told_by: "another process holds UDP port ",
            is_asked_again: false,
            is_told_once: false,
            start: |machine, plan| {
                let held = EndpointNotBound::PortHeld(HeldPort(port_for_one_test()));
                start_that_binds_nothing(machine, plan, held)
            },
        },
        RefusedStart {
            tag: "row-network-not-opened",
            told_by: "This session could not join the network acme.",
            is_asked_again: false,
            is_told_once: false,
            start: |machine, plan| start_that_binds_nothing(machine, plan, not_told_of_ipv6()),
        },
    ];

    #[tokio::test]
    async fn the_server_says_point_11_a_start_that_ended_without_the_name_is_told_to_every_look_past_what_its_tools_tell_whatever_it_met()
     {
        for refused in REFUSED_STARTS {
            let tag = refused.tag;
            let machine = Machine::new(tag);
            let clock = StandingClockTellingAsks::standing_now();
            let (start, effects) = (refused.start)(
                &machine,
                ServerPlan {
                    name: Some("amy"),
                    monotonic: clock.monotonic(),
                    ..ServerPlan::alone(FIRST_PROCESS_ID)
                },
            );
            let mut client = start_server_from(start, effects);
            client.initialize().await;
            if refused.is_asked_again {
                clock
                    .wake_asked_a_span_past_a_reading("the first pause", KEEPER_ASKED_AGAIN_AFTER)
                    .await;
                assert_eq!(
                    whose_at(&machine, FIRST_PROCESS_ID).await,
                    json!({ "joining": "amy", "network": NETWORK, "attached": false }),
                    "{tag}"
                );
                moved_to_the_end_of_the_asking_of_a_keeper(&clock).await;
            }

            let before_any_tool = whose_once_refused(&machine).await;
            let answers = answers_of_the_tools_that_need_a_name(&mut client).await;
            let past_the_tools = whose_at(&machine, FIRST_PROCESS_ID).await;
            let past_a_look = whose_at(&machine, FIRST_PROCESS_ID).await;
            if cards_of(&machine).exists() {
                fs::set_permissions(cards_of(&machine), fs::Permissions::from_mode(OPEN_MODE))
                    .unwrap();
            }

            let mut told = told_by_every_tool_that_needs_a_name(&if refused.is_told_once {
                told_to_join_first()
            } else {
                answers[0].clone()
            });
            told[0] = answers[0].clone();
            assert!(
                answers[0]["message"]
                    .as_str()
                    .unwrap()
                    .contains(refused.told_by),
                "{tag}: {}",
                answers[0]
            );
            assert_eq!(answers, told, "{tag}");
            assert_eq!(
                [before_any_tool, past_the_tools, past_a_look],
                [(); 3].map(|()| line_of(&answers[0])),
                "{tag}"
            );
        }
    }

    #[tokio::test]
    async fn the_server_says_point_11_a_key_in_use_at_the_start_is_told_to_every_look_until_a_join_is_refused_for_it_too()
     {
        for (tag, keys, told_by) in [
            (
                "row-name-in-use",
                PlannedKeys::CardFiles,
                "Another running session has that name.",
            ),
            (
                "row-handed-key-in-use",
                PlannedKeys::Handed(AMY_SEED),
                "Another running session here has the key that this one was handed",
            ),
        ] {
            let machine = Machine::new(tag);
            machine.create_card("amy", AMY_SEED);
            let locks =
                KeyLocks::in_runtime_directory(machine.directories(), Arc::new(wall_clock_ms));
            let _held = locks.taken_here(AMY_SEED).await;
            let clock = StandingClockTellingAsks::standing_now();
            let mut client = start_server(
                &machine,
                ServerPlan {
                    name: Some("amy"),
                    keys,
                    monotonic: clock.monotonic(),
                    ..ServerPlan::alone(FIRST_PROCESS_ID)
                },
            );
            client.initialize().await;
            moved_to_the_end_of_the_asking(&clock).await;

            let before_any_tool = whose_once_refused(&machine).await;
            let told = client.answer("peers", json!({})).await;
            let past_the_tools = whose_at(&machine, FIRST_PROCESS_ID).await;
            let (in_use, ()) = tokio::join!(
                client.answer("join", json!({ "name": "amy" })),
                clock.standing.moved_through_the_claim_pauses(),
            );
            let past_the_join = whose_at(&machine, FIRST_PROCESS_ID).await;

            let sentence = told["message"].as_str().unwrap();
            assert!(sentence.contains(told_by), "{tag}: {told}");
            assert_eq!(
                [before_any_tool, past_the_tools],
                [(); 2].map(|()| line_of(&told)),
                "{tag}"
            );
            assert_eq!(in_use["code"], json!("name_in_use"), "{tag}: {in_use}");
            assert_eq!(past_the_join, line_of(&told_to_join_first()), "{tag}");
        }
    }

    /// A server of the plan that tells the clients of its socket whose it is, held by the test alone, since `serve` takes the node out of a session before it lets the server go.
    fn server_held_alone(machine: &Machine, plan: ServerPlan) -> Arc<Server> {
        let (start, effects) = start_of(machine, plan);
        let session = Arc::new(Session::new(
            Arc::clone(&effects.node.report),
            Arc::clone(&effects.node.monotonic),
        ));
        let server = Arc::new(Server::new(session, start, effects));
        server.effects.node.inbox.tell_whose_by(&server);
        server
    }

    /// The first line of a client that follows the first server of the machine, which is dropped then and must leave neither the client's connection nor its socket behind.
    async fn told_before_the_drop_that_ends_all_of(
        server: Arc<Server>,
        machine: &Machine,
    ) -> Value {
        let socket = machine.directories().inbox_socket_file(FIRST_PROCESS_ID);
        let mut following = BufReader::new(tokio::net::UnixStream::connect(&socket).await.unwrap());
        following
            .write_all(b"{\"since\":0,\"whose\":true}\n")
            .await
            .unwrap();
        let mut told = String::new();
        answered_within(
            RESPONSE_WAIT,
            "line of whose the server is",
            following.read_line(&mut told),
        )
        .await
        .or_fail_the_test()
        .unwrap();

        drop(server);
        let mut past_the_server = String::new();
        answered_within(
            RESPONSE_WAIT,
            "end of the connection",
            following.read_line(&mut past_the_server),
        )
        .await
        .or_fail_the_test()
        .unwrap();

        assert_eq!(past_the_server, "");
        assert!(!socket.exists(), "{} stayed", socket.display());
        serde_json::from_str(&told).unwrap()
    }

    #[tokio::test]
    async fn the_server_says_point_2_a_client_that_follows_a_server_that_never_joined_keeps_neither_it_nor_its_socket()
     {
        let machine = Machine::new("dropped-unjoined");
        let server = server_held_alone(&machine, ServerPlan::alone(FIRST_PROCESS_ID));

        let told = told_before_the_drop_that_ends_all_of(server, &machine).await;

        assert_eq!(told["not_joined"], told_to_join_first()["message"]);
    }

    #[tokio::test]
    async fn the_server_says_point_2_a_client_that_follows_a_server_that_joined_keeps_neither_it_nor_its_node_nor_its_socket()
     {
        let _slot = node_slot().await;
        let ServerPolledByTheTest {
            machine,
            server,
            _bob,
            later: _later,
            ..
        } = ServerPolledByTheTest::joined("dropped-joined").await;

        let told = told_before_the_drop_that_ends_all_of(server, &machine).await;

        assert_eq!(told, json!({ "name": "amy", "network": NETWORK }));
    }

    #[tokio::test]
    async fn the_server_says_point_2_a_client_that_follows_a_server_that_left_to_a_later_one_of_its_key_keeps_neither_it_nor_its_node_nor_its_socket()
     {
        let _slot = node_slot().await;
        let ServerPolledByTheTest {
            machine,
            server,
            _bob,
            mut later,
            ..
        } = ServerPolledByTheTest::joined("dropped-superseded").await;
        later.takes_over().await;

        let told = told_before_the_drop_that_ends_all_of(server, &machine).await;

        assert_eq!(told["not_joined"], json!(SPEC_SUPERSEDED));
    }

    #[tokio::test]
    async fn the_server_says_point_2_a_first_join_refused_for_a_name_in_use_leaves_a_look_to_be_told_to_join_first()
     {
        let machine = Machine::new("row-first-in-use");
        machine.create_card("amy", AMY_SEED);
        let _held = machine.hold_card("amy", AMY_SEED).await;
        let clock = StandingClockTellingAsks::standing_now();
        let mut client = start_server(
            &machine,
            ServerPlan {
                monotonic: clock.monotonic(),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;

        let (in_use, ()) = tokio::join!(
            client.answer("join", json!({ "name": "amy" })),
            clock.standing.moved_through_the_claim_pauses(),
        );

        assert_eq!(in_use["code"], json!("name_in_use"), "{in_use}");
        assert_eq!(
            whose_at(&machine, FIRST_PROCESS_ID).await,
            line_of(&told_to_join_first())
        );
    }

    /// What a server with the keys, started under the name amy, tells by `peers`, then by `join`, and then a client that looks whose it is, where another member has that name.
    async fn told_beside_another_amy(tag: &str, keys: PlannedKeys) -> [Value; 3] {
        let machine = Machine::new(tag);
        machine.create_card("amy", AMY_SEED);
        let meeting = Meeting::of(2);
        let clock = StandingClockTellingAsks::standing_now();
        let (record, mut recorded) = recorded_events();
        let mut renamed = start_server(
            &machine,
            ServerPlan {
                name: Some("amy"),
                keys,
                monotonic: clock.monotonic(),
                report: record,
                ..ServerPlan::meeting(SECOND_PROCESS_ID, AMY_SEED, &meeting)
            },
        );
        let mut first = start_server(
            &machine,
            ServerPlan::meeting(FIRST_PROCESS_ID, ZED_SEED, &meeting),
        );
        renamed.initialize().await;
        first.initialize().await;
        let joined = first.answer("join", json!({ "name": "amy" })).await;
        recorded_until(&mut recorded, ENTRY_CREATED, |_fields| true, RESPONSE_WAIT)
            .await
            .or_fail_the_test();
        clock
            .moved_to_the_wake_asked_a_span_past_a_reading("the observer wait", SPEC_OBSERVER_WAIT)
            .await;

        let listed = renamed.answer("peers", json!({})).await;
        let told = renamed.answer("join", json!({ "name": "amy" })).await;
        let whose = whose_at(&machine, SECOND_PROCESS_ID).await;

        assert_eq!(joined["joined"], json!("amy"), "{joined}");
        [listed, told, whose]
    }

    #[tokio::test]
    async fn the_server_says_point_4_a_server_that_the_others_know_by_another_name_tells_that_name_beside_its_own()
     {
        let _slot = node_slot().await;

        let [_listed, _told, whose] =
            told_beside_another_amy("whose-renamed", PlannedKeys::Handed(ZED_SEED)).await;

        assert_eq!(
            whose,
            json!({ "name": "amy", "known_as": "amy-2", "network": NETWORK, "attached": false })
        );
    }

    #[tokio::test]
    async fn a_key_is_handed_in_point_1_a_server_handed_a_key_gets_another_name_where_a_member_has_the_one_it_joins_under()
     {
        let _slot = node_slot().await;

        let [_listed, told, _whose] =
            told_beside_another_amy("key-renamed", PlannedKeys::Handed(ZED_SEED)).await;

        assert_eq!(
            told,
            read_by_nobody(&json!({
                "joined": "amy-2",
                "note": "another amy is here, so the others know you as amy-2; join again as amy"
            }))
        );
    }

    #[tokio::test]
    async fn no_identity_file_point_3_a_server_with_no_key_and_no_keeper_is_told_of_the_restart_after_every_other_note()
     {
        const NOTE_OF_THE_JOIN: &str = "another amy is here, so the others know you as amy-2; join again as amy. Nothing takes up your messages here: read `inbox` whenever you pause. You will be another member after a restart.";
        let _slot = node_slot().await;

        let [listed, told, _whose] =
            told_beside_another_amy("run-renamed", PlannedKeys::OfThisRunAlone(ZED_SEED)).await;

        assert_eq!(
            listed["note"],
            json!(format!("{NOTE_ON_THE_UNATTACHED}; {NOTE_OF_THE_JOIN}"))
        );
        assert_eq!(
            told,
            json!({ "joined": "amy-2", "attached": false, "note": NOTE_OF_THE_JOIN })
        );
    }

    #[tokio::test]
    async fn no_identity_file_point_3_a_server_with_no_key_and_no_keeper_is_not_told_as_one_handed_its_key_where_no_host_is_named()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("run-no-host");
        let mut client = start_server(
            &machine,
            ServerPlan {
                keys: PlannedKeys::OfThisRunAlone(AMY_SEED),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;

        let joined = client.answer("join", json!({ "name": "amy" })).await;

        assert_eq!(
            joined,
            json!({
                "joined": "amy",
                "attached": false,
                "note": "this network names no host, and a session whose member nobody keeps meets others through a host. To meet them, a person joins their network by its invitation, or gives this one a host; once a host is added, every session of this network must be started again. Nothing takes up your messages here: read `inbox` whenever you pause. You will be another member after a restart."
            })
        );
    }

    #[tokio::test]
    async fn no_identity_file_point_3_a_server_with_no_key_and_no_keeper_asks_for_no_new_beside_a_chosen_name()
     {
        let machine = Machine::new("run-words");
        let mut client = start_server(
            &machine,
            ServerPlan {
                keys: PlannedKeys::OfThisRunAlone(AMY_SEED),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );

        let response = client.initialize().await;

        assert_eq!(
            response["result"]["instructions"],
            INSTRUCTIONS_WITHOUT_A_WORD_OF_NEW
        );
    }

    #[tokio::test]
    async fn one_plugin_a_harness_decision_18_a_call_made_while_the_name_is_in_use_waits_as_long_as_a_send_and_then_tells_the_cause()
     {
        let machine = Machine::new("name-call-told");
        let clock = StandingClockTellingAsks::standing_now();
        let (mut client, _held) =
            server_asking_for_amy(&machine, &clock, ServerPlan::alone(FIRST_PROCESS_ID)).await;
        clock.standing.moved_through_the_claim_pauses().await;

        for (tool, arguments) in calls_that_need_a_name() {
            let (told, ()) = tokio::join!(
                client.answer(tool, arguments),
                clock
                    .standing
                    .moved_by_the_span_a_waiter_waits("a call's wait", SPEC_CALL_WAITS_FOR),
            );
            assert_eq!(
                told,
                json!({
                    "code": "not_joined",
                    "message": "This session has not joined yet: it was started to join as amy and found that name in use by another running session, as one that was just closed keeps it until it ends. It joins once the name is free, and asks for 30 seconds from its start. Call this again shortly, or call `join` with another name."
                }),
                "{tool}"
            );
        }
    }

    #[tokio::test]
    async fn a_key_is_handed_in_point_1a_a_call_made_while_the_handed_key_is_in_use_tells_the_cause_and_no_other_name()
     {
        let machine = Machine::new("key-call-told");
        let held = KeyLocks::in_runtime_directory(machine.directories(), Arc::new(wall_clock_ms));
        let _held = held.taken_here(AMY_SEED).await;
        let clock = StandingClockTellingAsks::standing_now();
        let mut client = start_server(
            &machine,
            ServerPlan {
                name: Some("amy"),
                keys: PlannedKeys::Handed(AMY_SEED),
                monotonic: clock.monotonic(),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;
        clock.standing.moved_through_the_claim_pauses().await;

        let (told, ()) = tokio::join!(
            client.answer("peers", json!({})),
            clock
                .standing
                .moved_by_the_span_a_waiter_waits("a call's wait", SPEC_CALL_WAITS_FOR),
        );

        assert_eq!(
            told,
            serde_json::to_value(ErrorCode::NameStillInUse {
                name: "amy".parse().unwrap(),
                key: KeySource::Handed,
            })
            .unwrap()
        );
    }

    #[tokio::test]
    async fn one_plugin_a_harness_decision_18_a_call_that_outlasts_its_wait_while_a_free_name_is_joined_under_is_told_so()
     {
        let machine = Machine::new("name-call-early");
        machine.create_card("amy", AMY_SEED);
        let clock = StandingClockTellingAsks::standing_now();
        let mut client = start_server(
            &machine,
            ServerPlan {
                name: Some("amy"),
                monotonic: clock.monotonic(),
                bind_endpoint: Arc::new(|_key, _gate, _relays, _clock| {
                    Box::pin(std::future::pending())
                }),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;

        let (told, ()) = tokio::join!(
            client.answer("peers", json!({})),
            clock
                .standing
                .moved_by_the_span_a_waiter_waits("a call's wait", SPEC_CALL_WAITS_FOR),
        );

        assert_eq!(told, told_that_the_start_joins_as_amy());
        assert_eq!(
            whose_at(&machine, FIRST_PROCESS_ID).await,
            json!({ "joining": "amy", "network": NETWORK, "attached": false })
        );
    }

    #[tokio::test]
    async fn one_plugin_a_harness_decision_18_a_join_of_the_same_name_meanwhile_is_answered_as_the_one_at_the_start_ends_with_one_node()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("name-same-joins");
        machine.create_card("amy", AMY_SEED);
        let binds = Arc::new(AtomicUsize::new(0));
        let mut client = start_server(
            &machine,
            ServerPlan {
                name: Some("amy"),
                bind_endpoint: bind_counted(&binds),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;

        let joined = client.answer("join", json!({ "name": "amy" })).await;

        assert_eq!(
            joined,
            read_by_nobody(&json!({ "joined": "amy", "note": NOTE_WITHOUT_A_HOST }))
        );
        assert_eq!(binds.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn one_plugin_a_harness_decision_18_a_join_of_the_same_name_in_use_is_refused_with_the_one_at_the_start_and_makes_no_look_of_its_own()
     {
        let machine = Machine::new("name-same-refused");
        let clock = StandingClockTellingAsks::standing_now();
        let (mut client, _held) =
            server_asking_for_amy(&machine, &clock, ServerPlan::alone(FIRST_PROCESS_ID)).await;

        let named = ("join", json!({ "name": "amy" }));
        let calls = [named.clone(), named];
        let (refused, ()) = tokio::join!(
            client.answers_of_calls_at_once(&calls),
            moved_to_the_end_of_the_asking(&clock),
        );
        let answers = answers_of_the_tools_that_need_a_name(&mut client).await;

        assert_eq!(
            [&refused[0]["code"], &refused[1]["code"]],
            ["name_in_use"; 2],
            "{refused:?}"
        );
        assert_eq!(
            answers,
            told_by_every_tool_that_needs_a_name(&told_to_join_first())
        );
    }

    #[tokio::test]
    async fn one_plugin_a_harness_decision_18_a_join_with_new_of_the_name_without_a_card_makes_it_once_the_one_at_the_start_is_refused()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("name-same-new");
        let mut client = start_server(
            &machine,
            ServerPlan {
                name: Some("amy"),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;

        let joined = client
            .answer("join", json!({ "name": "amy", "new": true }))
            .await;

        assert_eq!(joined["joined"], json!("amy"), "{joined}");
    }

    /// Requires that each call of `join`, made while amy's name is asked for on a clock that stands still, is refused so, and that the session joins as amy all the same once the name is free.
    async fn assert_refused_at_once_while_amy_is_asked_for(
        machine: &Machine,
        refused: &[(Value, Value)],
    ) {
        let _slot = node_slot().await;
        let clock = StandingClockTellingAsks::standing_now();
        let (mut client, held) =
            server_asking_for_amy(machine, &clock, ServerPlan::alone(FIRST_PROCESS_ID)).await;

        for (arguments, refusal) in refused {
            assert_eq!(
                client.answer("join", arguments.clone()).await,
                *refusal,
                "{arguments}"
            );
        }

        drop(held);
        clock
            .standing
            .moved_by_the_span_a_waiter_waits(CLAIM_PAUSE_WAITER, BUILT_LOCK_RETRY_INTERVAL)
            .await;
        moved_through_the_join_timeout(&clock).await;
        assert_eq!(client.answer("peers", json!({})).await["you"], json!("amy"));
    }

    #[tokio::test]
    async fn a_member_shows_a_card_decision_1_a_card_refused_while_the_name_of_the_start_is_in_use_leaves_the_asking_to_go_on()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("card-while-asking");
        machine.create_card("amy", AMY_SEED);
        let held = machine.hold_card("amy", AMY_SEED).await;
        let blank = write_linkable_card(&machine, "amy", " \n");
        let mut client = start_server(
            &machine,
            ServerPlan {
                name: Some("amy"),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;

        let refused = client
            .answer("join", json!({ "name": "amy", "card": blank }))
            .await;
        drop(held);
        let told = client.answer("peers", json!({})).await;

        assert_eq!(
            refused,
            serde_json::to_value(ErrorCode::CardRefused(refusal_of_a_blank_card(blank))).unwrap()
        );
        assert_eq!(told["you"], json!("amy"), "{told}");
    }

    #[tokio::test]
    async fn one_plugin_a_harness_decision_18_a_join_whose_words_are_refused_is_answered_at_once_and_the_asking_goes_on()
     {
        let machine = Machine::new("name-no-name");
        assert_refused_at_once_while_amy_is_asked_for(
            &machine,
            &[(
                json!({ "name": "No Name" }),
                serde_json::to_value(handle_given_as(NAME_ARGUMENT, "No Name").unwrap_err())
                    .unwrap(),
            )],
        )
        .await;
    }

    #[tokio::test]
    async fn one_plugin_a_harness_decision_18_a_join_with_new_of_a_name_that_has_a_card_is_refused_at_once_and_the_asking_goes_on()
     {
        let machine = Machine::new("name-new-carded");
        machine.create_card("bob", BOB_SEED);

        assert_refused_at_once_while_amy_is_asked_for(
            &machine,
            &["amy", "bob"].map(|name| {
                (
                    json!({ "name": name, "new": true }),
                    json!({
                        "code": "card_not_created",
                        "message": format!("A member named {name} is kept already. If that is you, call `join` without `new`; if not, choose another name.")
                    }),
                )
            }),
        )
        .await;
    }

    #[tokio::test]
    async fn one_plugin_a_harness_decision_18_a_join_of_a_name_that_has_no_card_is_refused_at_once_and_the_asking_goes_on()
     {
        assert_refused_at_once_while_amy_is_asked_for(
            &Machine::new("name-cardless"),
            &[(
                json!({ "name": "ami" }),
                told_that_no_member_is_kept("ami", " Near it is: amy."),
            )],
        )
        .await;
    }

    #[tokio::test]
    async fn one_plugin_a_harness_decision_18_a_join_of_another_name_that_is_in_use_too_is_refused_and_the_asking_goes_on()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("name-other-in-use");
        machine.create_card("bob", BOB_SEED);
        let _bob_held = machine.hold_card("bob", BOB_SEED).await;
        let clock = StandingClockTellingAsks::standing_now();
        let (mut client, amy_held) =
            server_asking_for_amy(&machine, &clock, ServerPlan::alone(FIRST_PROCESS_ID)).await;

        let (refused, ()) = tokio::join!(client.answer("join", json!({ "name": "bob" })), async {
            for _window_of_one_join in 0..LOCK_RETRY_WINDOWS_WAITED {
                clock.standing.moved_through_the_claim_pauses().await;
            }
        });
        drop(amy_held);
        moved_through_the_join_timeout(&clock).await;

        assert_eq!(refused["code"], json!("name_in_use"), "{refused}");
        assert_eq!(client.answer("peers", json!({})).await["you"], json!("amy"));
    }

    #[tokio::test]
    async fn one_plugin_a_harness_decision_18_a_join_of_another_name_whose_look_ends_after_the_one_at_the_start_is_refused_and_starts_no_node()
     {
        const CLAIMED: &str = "process.claimed";
        const BEFORE_THE_JOIN_TIMEOUT: Duration = Duration::from_millis(100);
        let _slot = node_slot().await;
        let machine = Machine::new("name-other-late");
        machine.create_card("amy", AMY_SEED);
        machine.create_card("bob", BOB_SEED);
        let bob_held = machine.hold_card("bob", BOB_SEED).await;
        let clock = StandingClockTellingAsks::standing_now();
        let binds = Arc::new(AtomicUsize::new(0));
        let (record, mut recorded) = recorded_events();
        let mut client = start_server(
            &machine,
            ServerPlan {
                name: Some("amy"),
                monotonic: clock.monotonic(),
                bind_endpoint: bind_counted(&binds),
                report: record,
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;
        let amy_joins_at = clock
            .wake_asked_a_span_past_a_reading("the join's timeout", SPEC_JOIN_TIMEOUT)
            .await;
        clock.standing.move_forward(
            amy_joins_at
                .duration_since(clock.standing.now())
                .checked_sub(BEFORE_THE_JOIN_TIMEOUT)
                .unwrap(),
        );

        let (refused, ()) = tokio::join!(client.answer("join", json!({ "name": "bob" })), async {
            clock
                .standing
                .moved_by_the_span_a_waiter_waits(CLAIM_PAUSE_WAITER, BUILT_LOCK_RETRY_INTERVAL)
                .await;
            clock.standing.move_forward(
                BEFORE_THE_JOIN_TIMEOUT
                    .checked_sub(BUILT_LOCK_RETRY_INTERVAL)
                    .unwrap(),
            );
            recorded_until(&mut recorded, CLAIMED, |_fields| true, RESPONSE_WAIT)
                .await
                .or_fail_the_test();
            clock
                .standing
                .asked_to_wake(
                    CLAIM_PAUSE_WAITER,
                    later_by(clock.standing.now(), BUILT_LOCK_RETRY_INTERVAL),
                )
                .await;
            drop(bob_held);
            clock.standing.move_forward(BUILT_LOCK_RETRY_INTERVAL);
        });

        assert_eq!(refused["code"], json!("bad_request"), "{refused}");
        assert_eq!(binds.load(Ordering::SeqCst), 1);
        assert_eq!(
            client.answer("peers", json!({})).await,
            read_by_nobody(&json!({ "you": "amy", "here": [], "note": NOTE_WITHOUT_A_HOST }))
        );
    }

    /// A server started as ben with a file that is no card, once it has shaken hands, on a machine that keeps anna's identity.
    async fn started_as_ben_with_no_good_card(machine: &Machine) -> Client {
        machine.create_card("anna", AMY_SEED);
        let mut client = start_server(
            machine,
            ServerPlan {
                name: Some("ben"),
                card: Some(machine.root.join("no-such-file.card.md")),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;
        client
    }

    #[tokio::test]
    async fn a_member_shows_a_card_decision_1_the_card_of_a_start_whose_join_was_refused_is_not_that_of_another_name_joined_after()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("start-card-refused");
        let mut client = started_as_ben_with_no_good_card(&machine).await;
        let refused = client.answer("peers", json!({})).await;

        let joined = client.answer("join", json!({ "name": "anna" })).await;
        let told = client.answer("peers", json!({})).await;

        assert!(
            refused["message"]
                .as_str()
                .unwrap()
                .starts_with("This session was started to join as ben and did not"),
            "{refused}"
        );
        assert_eq!(joined["joined"], json!("anna"), "{joined}");
        assert_eq!(told, read_by_nobody(&json!({ "you": "anna", "here": [] })));
    }

    #[tokio::test]
    async fn a_member_shows_a_card_decision_1_the_card_of_a_start_whose_join_was_overtaken_is_not_that_of_the_name_that_overtook_it()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("start-card-overtaken");
        machine.create_card("ben", BOB_SEED);
        let _held = machine.hold_card("ben", BOB_SEED).await;
        let mut client = started_as_ben_with_no_good_card(&machine).await;

        let joined = client.answer("join", json!({ "name": "anna" })).await;
        let told = client.answer("peers", json!({})).await;

        assert_eq!(joined["joined"], json!("anna"), "{joined}");
        assert_eq!(told, read_by_nobody(&json!({ "you": "anna", "here": [] })));
    }

    #[tokio::test]
    async fn a_member_shows_a_card_decisions_6_and_7_a_linked_card_is_read_by_the_others_while_its_member_is_here_and_away()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("card-read");
        let (mut amy, mut bob) = claimed_pair(&machine).await;
        let card = write_linkable_card(&machine, "bob", "# bob, tests\n\nAsk me about: tests\n");

        bob.answer("join", json!({ "name": "bob", "card": card }))
            .await;
        let here = amy
            .peer_meeting("bob", PEER_LISTED_WITHIN, |bob| bob.get("card").is_some())
            .await;
        let listed = amy.answer("peers", json!({})).await;
        bob.to_server.shutdown().await.unwrap();
        let away = amy
            .peer_meeting("bob", PEER_LISTED_WITHIN, |bob| {
                bob["status"] == json!("gone")
            })
            .await;
        let named = amy.answer("peers", json!({ "away": true })).await;

        assert_eq!(
            listed["here"],
            json!([{ "name": "bob", "description": "bob, tests" }])
        );
        assert_eq!(
            named,
            json!({ "away": [{ "name": "bob", "description": "bob, tests" }] })
        );
        for told in [&here, &away] {
            assert_eq!(told.get("description"), None, "{told}");
            assert_eq!(
                told["card"],
                json!("bob, tests\n\nAsk me about: tests\n"),
                "{told}"
            );
            assert!(
                told["written"]
                    .as_str()
                    .unwrap()
                    .ends_with(TEST_ZONE_OFFSET),
                "{told}"
            );
            assert_eq!(told.get("public"), None, "{told}");
        }
    }

    #[tokio::test]
    async fn a_member_shows_a_card_decision_1_a_card_given_at_the_first_join_is_read_by_the_others()
    {
        let _slot = node_slot().await;
        let machine = Machine::new("card-at-first-join");
        machine.create_card("amy", AMY_SEED);
        machine.create_card("bob", BOB_SEED);
        let card = write_linkable_card(&machine, "bob", "bob, tests\n\nAsk me about: tests\n");
        let meeting = Meeting::of(2);
        let mut amy = start_server(
            &machine,
            ServerPlan::meeting(FIRST_PROCESS_ID, BOB_SEED, &meeting),
        );
        let mut bob = start_server(
            &machine,
            ServerPlan::meeting(SECOND_PROCESS_ID, AMY_SEED, &meeting),
        );
        amy.initialize().await;
        bob.initialize().await;

        tokio::join!(
            amy.answer("join", json!({ "name": "amy" })),
            bob.answer("join", json!({ "name": "bob", "card": card })),
        );
        let told = amy.peer_listed_within("bob", PEER_LISTED_WITHIN).await;

        assert_eq!(
            told["card"],
            json!("bob, tests\n\nAsk me about: tests\n"),
            "{told}"
        );
    }

    const REQUEST_SERVED: &str = "direct.request_served";
    /// How many Introduces the member that was here first sends the one that comes: to the neighbor gossip tells of, and to the member it then shows itself to be.
    const INTRODUCES_TO_A_NEWCOMER: usize = 2;

    /// Waits until the member that was here first has the answer to each of its Introduces and has answered the newcomer's, so that none composed before a change of its card puts the old one back after it.
    async fn every_introduce_of_a_first_meeting_has_ended(
        events: &mut tokio::sync::mpsc::UnboundedReceiver<RecordedEvent>,
    ) {
        let mut acknowledged = 0_usize;
        let mut has_answered = false;
        answered_within(
            RESPONSE_WAIT,
            "end of every Introduce of the first meeting",
            async {
                while acknowledged < INTRODUCES_TO_A_NEWCOMER || !has_answered {
                    let (name, fields) = events.recv().await.unwrap();
                    let is_introduce = fields.contains(&("kind", json!(INTRODUCE_KIND)));
                    if is_introduce && fields.contains(&("outcome", json!("acknowledged"))) {
                        acknowledged = acknowledged.saturating_add(1);
                    }
                    has_answered |= is_introduce && name == REQUEST_SERVED;
                }
            },
        )
        .await
        .or_fail_the_test();
    }

    #[tokio::test]
    async fn a_member_shows_a_card_decision_2_the_call_of_each_tool_looks_at_the_linked_card_while_the_clock_stands()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("card-looked-at");
        machine.create_card("amy", AMY_SEED);
        machine.create_card("bob", BOB_SEED);
        let card = write_linkable_card(&machine, "amy", "amy, joined\n");
        let clock = StandingClockTellingAsks::standing_now();
        let meeting = Meeting::of(1);
        let (record, mut amys_events) = recorded_events();
        let mut amy = start_server(
            &machine,
            ServerPlan {
                bind_endpoint: bind_meeting(
                    &meeting,
                    record,
                    StandingClock::standing_now().monotonic(),
                ),
                monotonic: clock.monotonic(),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        amy.initialize().await;
        tokio::join!(
            amy.answer("join", json!({ "name": "amy" })),
            moved_through_the_join_timeout(&clock),
        );
        let mut bob = start_server(
            &machine,
            ServerPlan::meeting(SECOND_PROCESS_ID, AMY_SEED, &meeting),
        );
        bob.initialize().await;
        bob.answer("join", json!({ "name": "bob" })).await;
        bob.peer_listed_within("amy", PEER_LISTED_WITHIN).await;
        amy.peer_listed_within("bob", PEER_LISTED_WITHIN).await;
        every_introduce_of_a_first_meeting_has_ended(&mut amys_events).await;
        amy.answer("join", json!({ "name": "amy", "card": card }))
            .await;

        let file = file_to_send(&machine);
        for tool in ToolName::ALL {
            let shown = format!("amy, seen by {}", tool.name());
            let arguments = match tool {
                ToolName::Join => json!({ "name": "amy" }),
                ToolName::Peers | ToolName::Inbox => json!({}),
                ToolName::Send => json!({ "to": "bob", "message": MESSAGE_BODY }),
                ToolName::Broadcast => json!({ "to": ["bob"], "message": MESSAGE_BODY }),
                ToolName::SendFile => json!({ "to": "bob", "path": file }),
            };
            fs::write(&card, &shown).unwrap();
            let answer = amy.answer(tool.name(), arguments).await;
            assert!(call_succeeded(&answer), "{answer}");
            fs::write(&card, " \n").unwrap();

            clock.standing.move_forward(SPEC_CARD_INTERVAL);

            bob.peer_meeting("amy", PEER_LISTED_WITHIN, |amy| amy["card"] == json!(shown))
                .await;
            assert!(call_succeeded(&amy.answer("peers", json!({})).await));
        }
    }

    #[tokio::test]
    async fn a_member_shows_a_card_decision_1_a_card_refused_while_the_session_that_joined_stops_is_told_to_change_nothing()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("card-while-stopping");
        let (mut amy, _bob) = claimed_pair(&machine).await;
        let blank = write_linkable_card(&machine, "amy", " \n");
        amy.signals.send(ShutdownSignal::Terminate).unwrap();
        found_within(
            RESPONSE_WAIT,
            "an answer of the stopping session",
            async || {
                let told = amy.answer("peers", json!({})).await;
                (told["code"] == json!("refused")).then_some(())
            },
        )
        .await
        .unwrap_or_else(|missed| panic!("{missed}"));

        let refused = amy
            .answer("join", json!({ "name": "amy", "card": blank }))
            .await;

        assert_eq!(
            refused,
            serde_json::to_value(ErrorCode::CardNotReplaced(refusal_of_a_blank_card(blank)))
                .unwrap()
        );
    }

    #[tokio::test]
    async fn a_member_shows_a_card_decision_1_a_card_that_is_refused_lets_nothing_be_joined_and_makes_no_identity()
     {
        let machine = Machine::new("card-refused");
        machine.create_card("amy", AMY_SEED);
        let blank = write_linkable_card(&machine, "amy", " \n");
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;

        for (name, new) in [("amy", false), ("ben", true)] {
            let refused = client
                .answer("join", json!({ "name": name, "new": new, "card": blank }))
                .await;

            assert_eq!(
                refused,
                serde_json::to_value(ErrorCode::CardRefused(refusal_of_a_blank_card(
                    blank.clone()
                )))
                .unwrap()
            );
        }
        assert!(!machine.card_path("ben").exists());
        assert_eq!(
            client.answer("peers", json!({})).await,
            told_to_join_first()
        );
    }

    #[tokio::test]
    async fn a_member_shows_a_card_decision_3_a_bad_card_of_the_start_keeps_nobody_out_and_is_noted_until_a_good_one_follows()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("card-noted");
        machine.create_card("amy", AMY_SEED);
        let blank = write_linkable_card(&machine, "blank", " \n");
        let good = write_linkable_card(&machine, "good", "amy, tests\n");
        let sentence = refusal_of_a_blank_card(blank.clone()).to_string();
        let mut client = start_server(
            &machine,
            ServerPlan {
                name: Some("amy"),
                card: Some(blank.clone()),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;

        let first = client.answer("peers", json!({})).await;
        let second = client.answer("peers", json!({})).await;
        let refused = client
            .answer("join", json!({ "name": "amy", "card": blank }))
            .await;
        client
            .answer("join", json!({ "name": "amy", "card": good }))
            .await;
        let mended = client.answer("peers", json!({})).await;

        assert_eq!(
            first["note"],
            json!(format!(
                "{NOTE_WITHOUT_A_HOST}. {NOTHING_TAKES_UP_MESSAGES} {sentence}"
            ))
        );
        assert_eq!(
            second,
            json!({
                "you": "amy",
                "here": [],
                "attached": false,
                "note": format!("{NOTHING_TAKES_UP_MESSAGES} {sentence}")
            })
        );
        assert_eq!(
            refused,
            json!({ "code": "card_refused", "message": format!("{sentence} Nothing was changed.") })
        );
        assert_eq!(mended, read_by_nobody(&json!({ "you": "amy", "here": [] })));
    }

    #[tokio::test]
    async fn one_plugin_a_harness_decision_18_a_join_of_another_name_ends_the_asking_for_the_one_in_use()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("name-other");
        machine.create_card("bob", BOB_SEED);
        let clock = StandingClockTellingAsks::standing_now();
        let (mut client, held) =
            server_asking_for_amy(&machine, &clock, ServerPlan::alone(FIRST_PROCESS_ID)).await;

        let (joined, ()) = tokio::join!(
            client.answer("join", json!({ "name": "bob" })),
            moved_through_the_join_timeout(&clock)
        );
        drop(held);

        assert_eq!(joined["joined"], json!("bob"), "{joined}");
        assert_eq!(client.answer("peers", json!({})).await["you"], json!("bob"));
        drop(machine.hold_card("amy", AMY_SEED).await);
    }

    #[tokio::test]
    async fn one_plugin_a_harness_decision_18_a_join_of_another_name_takes_the_chosen_port_of_a_join_under_way_whose_host_is_away_and_whose_name_the_others_never_hear()
     {
        const OWN_HANDLE_ASSIGNED: &str = "peers.own_handle_assigned";
        let _slot = node_slot().await;
        let machine = Machine::new("name-overruled");
        machine.create_card("amy", AMY_SEED);
        machine.create_card("bob", BOB_SEED);
        let (record, mut recorded) = recording_events_named(OWN_HANDLE_ASSIGNED);
        let lines = LinesTold::default();
        let (holders, mut bound) = mpsc::unbounded_channel();
        let mut client = start_server(
            &machine,
            ServerPlan {
                name: Some("amy"),
                config: network_config(vec![host_with_relay(FIRST_HOST_SEED, UNREACHABLE_RELAY)]),
                report: lines.recorded_before(record),
                bind_endpoint: bind_handing_a_second_holder_to(
                    holders,
                    bind_alone_placed(on_a_port_chosen_for_one_test()),
                ),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;
        drop(
            answered_within(
                RESPONSE_WAIT,
                "endpoint of the join at the start",
                bound.recv(),
            )
            .await
            .or_fail_the_test(),
        );

        let joined = client.answer("join", json!({ "name": "bob" })).await;

        assert_eq!(joined["joined"], json!("bob"), "{joined}");
        assert_eq!(
            recorded_so_far(&mut recorded)
                .iter()
                .map(|(_name, fields)| field_text(fields, "handle"))
                .collect::<Vec<_>>(),
            [Some("bob")]
        );
        assert_eq!(lines.so_far(), Vec::<String>::new());
        drop(machine.hold_card("amy", AMY_SEED).await);
    }

    #[tokio::test]
    async fn one_plugin_a_harness_decision_18_a_chosen_port_this_server_has_not_let_go_is_told_as_its_own_and_one_another_holds_as_before()
     {
        const CLOSE_WAIT_WITH_A_CHOSEN_PORT: Duration = Duration::from_secs(5);
        const APART_FROM_THE_FIRST_JOINS_DEADLINES: Duration = Duration::from_secs(1);
        let _slot = node_slot().await;
        let machine = Machine::new("name-port-unended");
        machine.create_card("amy", AMY_SEED);
        machine.create_card("bob", BOB_SEED);
        let clock = StandingClockTellingAsks::standing_now();
        let lines = LinesTold::default();
        let port = port_for_one_test();
        let mut client = start_server(
            &machine,
            ServerPlan {
                name: Some("amy"),
                config: network_config(vec![host_with_relay(FIRST_HOST_SEED, UNREACHABLE_RELAY)]),
                monotonic: clock.monotonic(),
                report: lines.recorded_before(record_dropping_every_event()),
                bind_endpoint: bind_alone_placed(on_every_address_at(port)),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;
        clock
            .wake_asked_a_span_past_a_reading("the join's timeout", SPEC_JOIN_TIMEOUT)
            .await;
        clock
            .standing
            .move_forward(APART_FROM_THE_FIRST_JOINS_DEADLINES);
        let join_bob = json!({ "name": "bob" });

        let (beside_its_own, ()) = tokio::join!(
            client.answer("join", join_bob.clone()),
            clock.standing.moved_by_the_span_a_waiter_waits(
                "the close of the endpoint given up",
                CLOSE_WAIT_WITH_A_CHOSEN_PORT
            ),
        );
        assert_eq!(
            beside_its_own,
            json!({
                "code": "unreachable",
                "message": format!("This session did not join the network acme: this server has not yet let UDP port {port} go from its earlier join; call `join` again, without `new`, in some seconds.")
            })
        );
        let held_by_another = found_within(
            RESPONSE_WAIT,
            "end of the close that outlasted its wait",
            async || std::net::UdpSocket::bind((std::net::Ipv4Addr::UNSPECIFIED, port.get())).ok(),
        )
        .await
        .or_fail_the_test();
        let beside_another = answered_within(
            RESPONSE_WAIT,
            "refusal of the port that another holds",
            async {
                loop {
                    let refused = client.answer("join", join_bob.clone()).await;
                    if refused != beside_its_own {
                        break refused;
                    }
                }
            },
        )
        .await
        .or_fail_the_test();
        let lines = lines.so_far();
        drop(held_by_another);
        let (joined, ()) = tokio::join!(
            client.answer("join", join_bob),
            moved_through_the_join_timeout(&clock)
        );

        assert_eq!(
            beside_another,
            json!({
                "code": "unreachable",
                "message": format!("This session did not join the network acme: another process holds UDP port {port}. If your own session on it just ended, call `join` again, without `new`, in 10 seconds. Else do not end that process yourself: tell your user, who can end it or start this server with another `--udp-port`.")
            })
        );
        assert_eq!(joined["joined"], json!("bob"), "{joined}");
        assert_eq!(
            [lines.first(), lines.last()],
            [
                Some(&format!(
                    "join answered unreachable: the endpoint was not bound: this server has not yet let UDP port {port} go from its earlier join; call `join` again, without `new`, in some seconds"
                )),
                Some(&format!(
                    "join answered unreachable: the endpoint was not bound: another process holds UDP port {port}"
                )),
            ]
        );
    }

    #[tokio::test]
    async fn one_plugin_a_harness_decision_18_a_join_of_another_name_on_any_port_waits_half_a_second_at_most_for_the_one_it_ends()
     {
        const CLOSE_WAIT_WITHOUT_A_CHOSEN_PORT: Duration = Duration::from_millis(500);
        const JOIN_TIMEOUTS_OF_THE_TWO_JOINS: usize = 2;
        let _slot = node_slot().await;
        let machine = Machine::new("name-other-soon");
        machine.create_card("amy", AMY_SEED);
        machine.create_card("bob", BOB_SEED);
        let clock = StandingClockTellingAsks::standing_now();
        let mut client = start_server(
            &machine,
            ServerPlan {
                name: Some("amy"),
                config: network_config(vec![host_with_relay(FIRST_HOST_SEED, UNREACHABLE_RELAY)]),
                monotonic: clock.monotonic(),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;
        clock
            .wake_asked_a_span_past_a_reading("the join's timeout", SPEC_JOIN_TIMEOUT)
            .await;

        let (joined, look) = tokio::join!(client.answer("join", json!({ "name": "bob" })), async {
            const CLOSE: &str = "the close of the endpoint given up";
            clock
                .wake_asked_a_span_past_a_reading(CLOSE, CLOSE_WAIT_WITHOUT_A_CHOSEN_PORT)
                .await;
            let look = whose_at(&machine, FIRST_PROCESS_ID).await;
            clock
                .moved_to_the_wake_asked_a_span_past_a_reading(
                    CLOSE,
                    CLOSE_WAIT_WITHOUT_A_CHOSEN_PORT,
                )
                .await;
            for _join in 0..JOIN_TIMEOUTS_OF_THE_TWO_JOINS {
                moved_through_the_join_timeout(&clock).await;
            }
            look
        });

        assert_eq!(joined["joined"], json!("bob"), "{joined}");
        assert_eq!(look, line_of(&told_to_join_first()));
    }

    #[tokio::test]
    async fn one_plugin_a_harness_decision_18_a_card_that_cannot_be_read_and_a_network_that_does_not_open_are_told_as_join_tells_them_in_one_line()
     {
        let _apart_from_child_spawns =
            crate::test_waits::kept_apart_from_child_spawns_across_awaits().await;
        let unreadable = Machine::new("name-card-unread");
        unreadable.create_card("amy", AMY_SEED);
        unreadable.write_card_text("amy", "no card");
        let unopened = Machine::new("name-network-shut");
        unopened.create_card("amy", AMY_SEED);

        for (machine, secret, line_begins) in [
            (
                unreadable,
                network_config(Vec::new()).secret,
                "did not join as amy at the start: What is kept under that name cannot be used. ",
            ),
            (
                unopened,
                NOT_A_KEY.to_owned(),
                "join answered unreachable: the network configuration's secret is refused: ",
            ),
        ] {
            let lines = LinesTold::default();
            let plan = |name| ServerPlan {
                name,
                config: NetworkConfig {
                    secret: secret.clone(),
                    ..network_config(Vec::new())
                },
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            };
            let mut unnamed = start_server(&machine, plan(None));
            unnamed.initialize().await;
            let refused = unnamed.answer("join", json!({ "name": "amy" })).await;
            let mut named = start_server(
                &machine,
                ServerPlan {
                    process_id: SECOND_PROCESS_ID,
                    report: lines.recorded_before(record_dropping_every_event()),
                    ..plan(Some("amy"))
                },
            );
            named.initialize().await;

            let told = named.answer("peers", json!({})).await;

            assert_eq!(
                told,
                json!({
                    "code": "not_joined",
                    "message": format!(
                        "This session was started to join as amy and did not: {} `join` is open to you.",
                        refused["message"].as_str().unwrap()
                    )
                })
            );
            let lines = lines.so_far();
            assert!(
                lines.len() == 1 && lines[0].starts_with(line_begins),
                "{lines:?}"
            );
        }
    }

    #[tokio::test]
    async fn spec_3_8_a_join_binds_its_endpoint_with_the_relays_of_the_configured_hosts_that_parse_as_relays()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("host-relays");
        machine.create_card("amy", AMY_SEED);
        let bound_with = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut client = start_server(
            &machine,
            ServerPlan {
                config: network_config(vec![
                    host_with_relay(FIRST_HOST_SEED, FIRST_HOST_RELAY),
                    host_with_relay(SECOND_HOST_SEED, PLAIN_HTTP_HOST_RELAY),
                    host_with_relay(THIRD_HOST_SEED, THIRD_HOST_RELAY),
                ]),
                bind_endpoint: bind_recording_relays(&bound_with),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;

        client.answer("join", json!({ "name": "amy" })).await;

        let expected: Vec<RelayUrl> = vec![
            FIRST_HOST_RELAY.parse().unwrap(),
            THIRD_HOST_RELAY.parse().unwrap(),
        ];
        assert_eq!(*bound_with.lock().unwrap(), vec![expected]);
    }

    #[tokio::test]
    async fn spec_3_9_of_two_joins_in_flight_at_once_one_claims_and_the_other_is_bad_request_without_a_node()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("two-joins");
        machine.create_card("amy", AMY_SEED);
        machine.create_card("bob", BOB_SEED);
        let binds = Arc::new(AtomicUsize::new(0));
        let mut client = start_server(
            &machine,
            ServerPlan {
                bind_endpoint: bind_counted(&binds),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;

        let answers = client
            .answers_of_calls_at_once(&[
                ("join", json!({ "name": "amy" })),
                ("join", json!({ "name": "bob" })),
            ])
            .await;

        let mut outcomes: Vec<&str> = answers
            .iter()
            .map(|answer| {
                answer["joined"]
                    .as_str()
                    .or_else(|| answer["code"].as_str())
                    .unwrap()
            })
            .collect();
        outcomes.sort_unstable();
        assert!(
            outcomes == ["amy", "bad_request"] || outcomes == ["bad_request", "bob"],
            "{outcomes:?}"
        );
        assert_eq!(binds.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn spec_3_10_a_join_whose_node_does_not_start_answers_unreachable_records_why_and_releases_the_lock()
     {
        let machine = Machine::new("not-started");
        let _apart_from_child_spawns =
            crate::test_waits::kept_apart_from_child_spawns_across_awaits().await;
        machine.create_card("amy", AMY_SEED);
        let records = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = Arc::clone(&records);
        let mut client = start_server(
            &machine,
            ServerPlan {
                config: NetworkConfig {
                    secret: NOT_A_KEY.to_owned(),
                    ..network_config(Vec::new())
                },
                report: Arc::new(move |event: Event| {
                    recorded.lock().unwrap().extend(event.run_record_line());
                }),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;

        let refused = client.answer("join", json!({ "name": "amy" })).await;

        assert_eq!(
            refused,
            json!({
                "code": "unreachable",
                "message": "This session could not join the network acme. Tell your user: `estafette doctor acme` tells why."
            })
        );
        let records = records.lock().unwrap().clone();
        assert_eq!(records.len(), 1, "{records:?}");
        assert!(
            records[0].starts_with(
                "join answered unreachable: the network configuration's secret is refused: "
            ),
            "{records:?}"
        );
        drop(machine.hold_card("amy", AMY_SEED).await);
    }

    #[tokio::test]
    async fn spec_3_15_test_6_two_servers_join_with_one_card_at_once_and_exactly_one_claims_it() {
        let _slot = node_slot().await;
        let machine = Machine::new("test-6");
        machine.create_card("amy", AMY_SEED);
        let clock = StandingClockTellingAsks::standing_now();
        let mut first = start_server(
            &machine,
            ServerPlan {
                monotonic: clock.monotonic(),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        let mut second = start_server(
            &machine,
            ServerPlan {
                monotonic: clock.monotonic(),
                ..ServerPlan::alone(SECOND_PROCESS_ID)
            },
        );
        first.initialize().await;
        second.initialize().await;

        let (first_answer, second_answer) =
            answered_within(RESPONSE_WAIT, "answers of the two joins", async {
                tokio::select! {
                    answers = async {
                        tokio::join!(
                            first.answer("join", json!({ "name": "amy" })),
                            second.answer("join", json!({ "name": "amy" })),
                        )
                    } => answers,
                    never = clock.moved_through_the_waits_of_the_two_joins() => match never {},
                }
            })
            .await
            .or_fail_the_test();

        let mut outcomes = [&first_answer, &second_answer]
            .map(|answer| {
                answer["joined"]
                    .as_str()
                    .or_else(|| answer["code"].as_str())
                    .unwrap()
                    .to_owned()
            })
            .to_vec();
        outcomes.sort();
        assert_eq!(outcomes, ["amy", "name_in_use"]);
    }

    #[tokio::test]
    async fn spec_3_15_test_2_a_message_to_a_member_with_no_inbox_client_is_delivered_unattached_and_its_inbox_tool_returns_it()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("test-2");
        let (mut amy, mut bob) = claimed_pair(&machine).await;

        let sent = amy
            .answer("send", json!({ "to": "bob", "message": MESSAGE_BODY }))
            .await;
        let read = bob.answer("inbox", json!({})).await;

        assert_eq!(
            sent,
            json!({
                "delivered": true,
                "not_attached": ["bob"],
                "note": "a member under `not_attached` reads its messages only when it next looks"
            })
        );
        assert_eq!(read["messages"].as_array().unwrap().len(), 1, "{read}");
        assert_eq!(read["messages"][0]["from"], json!("amy"));
        assert_eq!(read["messages"][0]["message"], json!(MESSAGE_BODY));
    }

    /// An agent's text given as `message` reaches the member, and a call that gives `body` is refused with nothing sent.
    #[tokio::test]
    async fn five_tools_decisions_10_and_11_a_text_is_sent_as_message_and_nothing_is_sent_for_a_body()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("text-as-message");
        let (mut amy, mut bob) = claimed_pair(&machine).await;
        let calls_with_a_body = [
            (
                "send",
                json!({ "to": "bob", "body": "hi" }),
                "Nothing was sent: `message` is missing; a text belongs there.",
            ),
            (
                "send",
                json!({ "to": "bob", "message": "hi", "body": "hi" }),
                "Nothing was sent: `send` takes no `body`; it takes `to` and `message`.",
            ),
            (
                "broadcast",
                json!({ "to": ["bob"], "body": "hi" }),
                "Nothing was sent: `message` is missing; a text belongs there.",
            ),
            (
                "broadcast",
                json!({ "to": ["bob"], "message": "hi", "body": "hi" }),
                "Nothing was sent: `broadcast` takes no `body`; it takes `to` and `message`.",
            ),
        ];

        for (tool, arguments, told) in calls_with_a_body {
            let refused = amy.answer(tool, arguments).await;

            assert_eq!(
                refused,
                json!({ "code": "bad_request", "message": told }),
                "{tool}"
            );
        }
        let after_the_refusals = bob.answer("inbox", json!({})).await;
        amy.answer("send", json!({ "to": "bob", "message": "to one" }))
            .await;
        amy.answer(
            "broadcast",
            json!({ "to": ["bob"], "message": "to several" }),
        )
        .await;
        let after_the_messages = bob.answer("inbox", json!({})).await;

        assert_eq!(after_the_refusals, json!({ "messages": [] }));
        let told: Vec<&Value> = after_the_messages["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|message| &message["message"])
            .collect();
        assert_eq!(told, [&json!("to one"), &json!("to several")]);
    }

    #[tokio::test]
    async fn five_tools_decision_12_the_inbox_tells_each_message_once_and_the_last_ones_again_when_asked()
     {
        const FROZEN_MILLISECOND: u64 = 1_700_000_000_000;
        let _slot = node_slot().await;
        let machine = Machine::new("inbox-place");
        let (mut amy, mut bob) = claimed_pair_with_amy_recording_to_on_clock(
            &machine,
            record_dropping_every_event(),
            Arc::new(|| FROZEN_MILLISECOND),
        )
        .await;
        let told = |text: &str| json!({ "from": "bob", "at": "2023-11-15T03:43:20+05:30", "message": text });
        let mut sent_by_bob = async |text: &str| {
            let sent = bob
                .answer("send", json!({ "to": "amy", "message": text }))
                .await;
            assert_eq!(sent["delivered"], json!(true), "{sent}");
        };

        sent_by_bob("first").await;
        let first = amy.answer("inbox", json!({})).await;
        sent_by_bob("second").await;
        let second = amy.answer("inbox", json!({})).await;
        let nothing_new = amy.answer("inbox", json!({})).await;
        let last_two = amy.answer("inbox", json!({ "last": 2 })).await;

        assert_eq!(first, json!({ "messages": [told("first")] }));
        assert_eq!(second, json!({ "messages": [told("second")] }));
        assert_eq!(nothing_new, json!({ "messages": [] }));
        assert_eq!(
            last_two,
            json!({ "messages": [told("first"), told("second")] })
        );
    }

    #[tokio::test]
    async fn five_tools_decision_9_peers_names_the_caller_and_who_is_here_with_what_each_says_of_itself()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("peers");
        let (mut amy, mut bob) = claimed_pair(&machine).await;

        let told_to_amy = amy.answer("peers", json!({})).await;
        let told_to_bob = bob.answer("peers", json!({})).await;

        assert_eq!(told_to_amy["you"], json!("amy"));
        assert_eq!(
            told_to_amy["here"],
            json!([{ "name": "bob", "description": BOB_DESCRIPTION }])
        );
        assert_eq!(told_to_bob["you"], json!("bob"));
        assert_eq!(told_to_bob["here"], json!([{ "name": "amy" }]));
    }

    #[tokio::test]
    async fn five_tools_decision_13_peers_names_those_at_whose_end_nothing_picks_up_messages_and_is_silent_where_all_is_well()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("peers-attached");
        let (mut amy, _bob) = claimed_pair(&machine).await;

        let unattached = amy.answer("peers", json!({})).await;
        let mut client = tokio::net::UnixStream::connect(
            machine.directories().inbox_socket_file(SECOND_PROCESS_ID),
        )
        .await
        .unwrap();
        client.write_all(b"{\"since\":0}\n").await.unwrap();
        amy.peer_meeting("bob", PEER_LISTED_WITHIN, |bob| {
            bob["attached"] == json!(true)
        })
        .await;
        let attached = amy.answer("peers", json!({})).await;

        let here = json!([{ "name": "bob", "description": BOB_DESCRIPTION }]);
        assert_eq!(
            unattached,
            read_by_nobody(&json!({
                "you": "amy",
                "here": here,
                "not_attached": ["bob"],
                "note": NOTE_ON_THE_UNATTACHED
            }))
        );
        assert_eq!(
            attached,
            read_by_nobody(&json!({ "you": "amy", "here": here }))
        );
    }

    #[tokio::test]
    async fn five_tools_decision_9_peers_with_a_name_tells_all_of_that_member_and_when_it_was_heard_in_this_machines_zone()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("one-peer");
        let started = wall_clock_ms() / MILLISECONDS_A_SECOND;
        let (mut amy, _bob) = claimed_pair(&machine).await;

        let told = amy.peer_told_with_a_path_after_a_send("bob").await;

        let last_heard = told["last_heard"].as_str().unwrap();
        assert!(last_heard.ends_with(TEST_ZONE_OFFSET), "{told}");
        let heard: jiff::Timestamp = last_heard.parse().unwrap();
        assert!(
            (started..=wall_clock_ms() / MILLISECONDS_A_SECOND)
                .contains(&u64::try_from(heard.as_second()).unwrap()),
            "{told}"
        );
        assert_eq!(
            told,
            json!({
                "name": "bob",
                "status": "here",
                "path": "direct",
                "last_heard": last_heard,
                "attached": false,
                "description": BOB_DESCRIPTION
            })
        );
    }

    #[tokio::test]
    async fn a_member_shows_a_card_decision_11_what_else_a_member_shows_stands_in_public_and_its_description_beside_it_alone()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("public-beside");
        create_described_card(&machine, "amy", AMY_SEED, BOB_DESCRIPTION);
        let own = fs::read_to_string(machine.card_path("amy")).unwrap();
        machine.write_card_text("amy", &format!("{own}  role: builder\n"));
        machine.create_card("bob", BOB_SEED);
        let meeting = Meeting::of(2);
        let mut amy = start_server(
            &machine,
            ServerPlan::meeting(FIRST_PROCESS_ID, BOB_SEED, &meeting),
        );
        let mut bob = start_server(
            &machine,
            ServerPlan::meeting(SECOND_PROCESS_ID, AMY_SEED, &meeting),
        );
        amy.initialize().await;
        bob.initialize().await;
        tokio::join!(
            amy.answer("join", json!({ "name": "amy" })),
            bob.answer("join", json!({ "name": "bob" })),
        );

        let told = bob.peer_listed_within("amy", PEER_LISTED_WITHIN).await;

        assert_eq!(told["description"], json!(BOB_DESCRIPTION), "{told}");
        assert_eq!(told["public"], json!({ "role": "builder" }), "{told}");
    }

    /// When the stand-ins for what a node holds of a member were last heard, 2023-11-15T03:43:20 in the test zone.
    const MET_MEMBER_LAST_HEARD: u64 = 1_700_000_000_000;
    const FIRST_LINE_OF_BENS_CARD: &str = "ben, reviews the parser";
    const REST_OF_BENS_CARD: &str = "\nAsk me about: grammars\n";
    const BENS_CARD_WRITTEN: &str = "2026-12-27T21:05:00+02:00";

    /// The stand-in for what a node holds of ben, whose card has this text past its first line.
    fn ben_met_with_a_card(status: Status, rest: Option<&str>) -> MetMember {
        MetMember {
            name: "ben".parse().unwrap(),
            status,
            last_heard: MET_MEMBER_LAST_HEARD,
            card: CardOfAMember {
                description: Some(FIRST_LINE_OF_BENS_CARD.to_owned()),
                card: rest.map(str::to_owned),
                written: Some(BENS_CARD_WRITTEN.to_owned()),
            },
        }
    }

    /// The entry of ben in the table of a node that he introduced himself to with this public mapping.
    fn ben_listed_showing(public: &Value) -> Peer {
        let card_of = |seed: u8| {
            wire::WirePublicKey::from(SecretKey::from_bytes(&[seed; KEY_BYTES]).public())
        };
        let mut table = crate::peers::PeerTable::new(card_of(AMY_SEED));
        let _effects = table.receive_introduce(
            card_of(BOB_SEED),
            &wire::Introduce {
                v: wire::Version::CURRENT,
                handle: Some("ben".to_owned()),
                public: serde_json::to_vec(public).unwrap(),
                attached: true,
                addr: wire::Addr::from_endpoint_report([], []),
                mac: ZERO_MAC,
            },
            MET_MEMBER_LAST_HEARD,
        );
        table.peers(MET_MEMBER_LAST_HEARD).next().unwrap().clone()
    }

    fn test_zone() -> TimeZone {
        TimeZone::fixed(jiff::tz::Offset::from_seconds(TEST_ZONE_OFFSET_SECONDS).unwrap())
    }

    /// The JSON an agent reads of the answer.
    fn read_by_an_agent(answer: impl Into<NotedResult>) -> Value {
        json_of(
            &serde_json::to_value(tool_result(&Ok(Answer::Noted(answer.into())), false).unwrap())
                .unwrap(),
        )
    }

    #[test]
    fn a_member_shows_a_card_decision_6_a_member_with_a_card_is_told_of_with_its_whole_text_and_its_time_and_no_line_twice()
     {
        let ben = ben_listed_showing(&json!({
            "description": FIRST_LINE_OF_BENS_CARD,
            "card": REST_OF_BENS_CARD,
            "written": BENS_CARD_WRITTEN,
            "role": "reviewer"
        }));
        let met = ben_met_with_a_card(Status::Online, Some(REST_OF_BENS_CARD));

        let told = KnownMember::listed(&ben, Some(met.card), None, test_zone());

        assert_eq!(
            read_by_an_agent(ToolResult::Member(told)),
            json!({
                "name": "ben",
                "status": "here",
                "path": "none yet",
                "last_heard": "2023-11-15T03:43:20+05:30",
                "attached": true,
                "card": "ben, reviews the parser\n\nAsk me about: grammars\n",
                "written": BENS_CARD_WRITTEN,
                "public": { "role": "reviewer" }
            })
        );
    }

    #[test]
    fn a_member_shows_a_card_decision_6_a_member_known_by_its_entry_alone_is_told_of_by_the_whole_card_that_entry_shows()
     {
        let ben = ben_listed_showing(&json!({
            "description": FIRST_LINE_OF_BENS_CARD,
            "card": REST_OF_BENS_CARD,
            "written": BENS_CARD_WRITTEN
        }));

        let told = KnownMember::listed(&ben, None, None, test_zone());

        let told = read_by_an_agent(ToolResult::Member(told));
        assert_eq!(
            told["card"],
            json!("ben, reviews the parser\n\nAsk me about: grammars\n"),
            "{told}"
        );
        assert_eq!(told["written"], json!(BENS_CARD_WRITTEN), "{told}");
        assert_eq!(told.get("public"), None, "{told}");
    }

    #[test]
    fn a_member_shows_a_card_decision_6_a_card_of_one_line_is_told_whole_as_that_line() {
        let met = ben_met_with_a_card(Status::Online, None);

        let told = KnownMember::listed(
            &ben_listed_showing(&json!({})),
            Some(met.card),
            None,
            test_zone(),
        );

        let told = read_by_an_agent(ToolResult::Member(told));
        assert_eq!(told["card"], json!(FIRST_LINE_OF_BENS_CARD), "{told}");
        assert_eq!(told.get("description"), None, "{told}");
        assert_eq!(told["written"], json!(BENS_CARD_WRITTEN), "{told}");
    }

    #[test]
    fn a_member_shows_a_card_decision_7_a_member_that_is_listed_no_more_is_told_of_by_what_it_last_said_of_itself()
     {
        let gone = Status::Gone {
            since_ms: MET_MEMBER_LAST_HEARD,
        };
        let met = ben_met_with_a_card(gone, Some(REST_OF_BENS_CARD));

        let told = KnownMember::no_longer_listed(met, test_zone());

        assert_eq!(
            read_by_an_agent(ToolResult::Member(told)),
            json!({
                "name": "ben",
                "status": "gone",
                "last_heard": "2023-11-15T03:43:20+05:30",
                "card": "ben, reviews the parser\n\nAsk me about: grammars\n",
                "written": BENS_CARD_WRITTEN
            })
        );
    }

    #[tokio::test]
    async fn a_member_shows_a_card_decision_7_a_name_beside_away_is_refused_with_what_to_give_and_away_alone_names_nobody_where_none_is()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("peers-away");
        machine.create_card("amy", AMY_SEED);
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;
        client.answer("join", json!({ "name": "amy" })).await;

        let both = client
            .answer("peers", json!({ "name": "ben", "away": true }))
            .await;
        let away = client.answer("peers", json!({ "away": true })).await;
        let here = client.answer("peers", json!({ "away": false })).await;

        assert_eq!(
            both,
            json!({
                "code": "bad_request",
                "message": "`name` and `away` do not go together; give the name of one member, or `away: true` for all who are away."
            })
        );
        assert_eq!(away, json!({ "away": [] }));
        assert_eq!(here, read_by_nobody(&json!({ "you": "amy", "here": [] })));
    }

    #[test]
    fn a_member_shows_a_card_decision_7_who_is_here_comes_with_how_many_met_are_away_and_away_names_them_in_the_same_form()
     {
        let you: LocalHandle = "amy".parse().unwrap();
        let anna = MetMember {
            name: "anna".parse().unwrap(),
            card: CardOfAMember::default(),
            ..ben_met_with_a_card(Status::Unreachable { since_ms: 0 }, None)
        };
        let away = vec![
            ben_met_with_a_card(
                Status::Gone {
                    since_ms: MET_MEMBER_LAST_HEARD,
                },
                Some(REST_OF_BENS_CARD),
            ),
            anna,
        ];

        let here = members_here(&you, &[], away.len(), None, None);
        let nobody_away = members_here(&you, &[], 0, None, None);
        let named = members_away(away);

        assert_eq!(
            read_by_an_agent(here),
            json!({ "you": "amy", "here": [], "away": 2 })
        );
        assert_eq!(
            read_by_an_agent(nobody_away),
            json!({ "you": "amy", "here": [] })
        );
        assert_eq!(
            read_by_an_agent(named),
            json!({
                "away": [
                    { "name": "ben", "description": FIRST_LINE_OF_BENS_CARD },
                    { "name": "anna" }
                ]
            })
        );
    }

    #[test]
    fn a_member_shows_a_card_decision_3_a_refused_card_of_ones_own_stands_in_the_note_in_its_sentence_beside_every_other_note()
     {
        let you: LocalHandle = "amy".parse().unwrap();
        let mut ben_unattached = ben_listed_showing(&json!({}));
        ben_unattached.attached = false;
        let refusal = || refusal_of_a_blank_card("/cards/amy.card.md".into());
        let sentence = refusal().to_string();
        let alone = members_here(&you, &[], 0, Some(refusal()), None);
        let beside_others = members_here(&you, &[ben_unattached], 0, Some(refusal()), None);
        let beside_others =
            read_by_an_agent(
                beside_others.noting(Notes::from_iter([Note::NetworkWithoutAHost {
                    reach: NOTE_WITHOUT_A_HOST.to_owned(),
                }])),
            );

        assert_eq!(
            read_by_an_agent(alone),
            json!({ "you": "amy", "here": [], "note": sentence })
        );
        assert_eq!(
            beside_others["note"],
            json!(format!(
                "{NOTE_ON_THE_UNATTACHED}; {NOTE_WITHOUT_A_HOST}. {sentence}"
            ))
        );
    }

    #[tokio::test]
    async fn five_tools_decision_9_a_member_that_left_is_told_of_by_its_name_alone_and_no_longer_listed()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("peer-gone");
        let (mut amy, mut bob) = claimed_pair(&machine).await;
        bob.to_server.shutdown().await.unwrap();

        let told = amy
            .peer_meeting("bob", PEER_LISTED_WITHIN, |bob| {
                bob["status"] == json!("gone")
            })
            .await;
        let listed = amy.answer("peers", json!({})).await;

        assert_eq!(told["name"], json!("bob"));
        assert_eq!(told["description"], json!(BOB_DESCRIPTION));
        assert_eq!(told.get("attached"), None, "{told}");
        assert_eq!(
            listed,
            read_by_nobody(&json!({ "you": "amy", "here": [], "away": 1 }))
        );
    }

    /// The system's clock, read as many milliseconds ahead as the test says at each reading.
    fn clock_ahead_by(ahead_ms: &Arc<AtomicU64>) -> Clock {
        let ahead_ms = Arc::clone(ahead_ms);
        Arc::new(move || wall_clock_ms().saturating_add(ahead_ms.load(Ordering::SeqCst)))
    }

    /// Amy, who met bob, was told that he left and reads a clock the test moves ahead, with what she was told, once bob's server is over and can be heard no more.
    async fn amy_told_that_bob_left(
        machine: &Machine,
        amy_record: RunRecord,
        ahead_ms: &Arc<AtomicU64>,
    ) -> (Client, Value) {
        told_that_bob_left(
            claimed_pair_with_amy_recording_to_on_clock(
                machine,
                amy_record,
                clock_ahead_by(ahead_ms),
            )
            .await,
        )
        .await
    }

    /// Amy, with what she was told of bob, once he left and his server is over.
    async fn told_that_bob_left((mut amy, mut bob): (Client, Client)) -> (Client, Value) {
        bob.to_server.shutdown().await.unwrap();
        let told = amy
            .peer_meeting("bob", PEER_LISTED_WITHIN, |bob| {
                bob["status"] == json!("gone")
            })
            .await;
        answered_within(RESPONSE_WAIT, "exit of bob's server", bob.exit)
            .await
            .or_fail_the_test()
            .unwrap();
        (amy, told)
    }

    #[tokio::test]
    async fn a_member_shows_a_card_decision_7_a_member_away_past_the_hour_its_entry_stays_listed_is_answered_by_its_name()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("peer-long-gone");
        let ahead_ms = Arc::new(AtomicU64::new(0));
        let (mut amy, listed) =
            amy_told_that_bob_left(&machine, record_dropping_every_event(), &ahead_ms).await;

        ahead_ms.store(PAST_THE_HOUR_A_MEMBER_STAYS_LISTED_MS, Ordering::SeqCst);
        let told = amy.answer("peers", json!({ "name": "bob" })).await;

        assert_eq!(told, listed);
    }

    /// A file with a text in it, which a member can send.
    fn file_to_send(machine: &Machine) -> PathBuf {
        let file = machine.root.join("notes");
        fs::write(&file, MESSAGE_BODY).unwrap();
        file
    }

    /// The arguments by which each tool that sends sends to the name alone, and the failure as that tool tells it.
    fn sends_to(name: &str, file: &Path, failure: &Value) -> Vec<(ToolName, Value, Value)> {
        let to_the_name = |tool| match tool {
            ToolName::Join | ToolName::Peers | ToolName::Inbox => None,
            ToolName::Send => Some((
                tool,
                json!({ "to": name, "message": MESSAGE_BODY }),
                failure.clone(),
            )),
            ToolName::Broadcast => Some((
                tool,
                json!({ "to": [name], "message": MESSAGE_BODY }),
                json!({ "not_delivered": [told_for(&[name], failure.clone())] }),
            )),
            ToolName::SendFile => {
                Some((tool, json!({ "to": name, "path": file }), failure.clone()))
            }
        };
        ToolName::ALL.into_iter().filter_map(to_the_name).collect()
    }

    /// Requires that each tool that sends fails to send to the name and tells the failure.
    async fn assert_each_send_fails(sender: &mut Client, name: &str, file: &Path, failure: &Value) {
        for (tool, arguments, told) in sends_to(name, file, failure) {
            let answer = sender.call(tool.name(), arguments).await;

            assert_eq!(answer["isError"], json!(true), "{tool:?}");
            assert_eq!(json_of(&answer), told, "{tool:?}");
        }
    }

    #[tokio::test]
    async fn five_tools_decision_10_a_member_that_left_over_an_hour_ago_is_told_by_every_tool_as_one_that_left()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("send-long-gone");
        let ahead_ms = Arc::new(AtomicU64::new(0));
        let (mut amy, listed) =
            amy_told_that_bob_left(&machine, record_dropping_every_event(), &ahead_ms).await;
        ahead_ms.store(PAST_THE_HOUR_A_MEMBER_STAYS_LISTED_MS, Ordering::SeqCst);

        let file = file_to_send(&machine);
        assert_each_send_fails(&mut amy, "bob", &file, &told_of_one_that_left()).await;
        let broadcast = amy
            .call(
                "broadcast",
                json!({ "to": ["bob", "carol"], "message": MESSAGE_BODY }),
            )
            .await;
        let one = amy.answer("peers", json!({ "name": "bob" })).await;
        let away = amy.answer("peers", json!({ "away": true })).await;
        let nobody = amy
            .call("send", json!({ "to": "carol", "message": MESSAGE_BODY }))
            .await;

        assert_eq!(broadcast["isError"], json!(true));
        assert_eq!(
            json_of(&broadcast),
            json!({ "not_delivered": [
                told_for(&["bob"], told_of_one_that_left()),
                told_for(&["carol"], told_of_a_name_nobody_has()),
            ] })
        );
        assert_eq!(one, listed);
        assert_eq!(
            away,
            json!({ "away": [{ "name": "bob", "description": BOB_DESCRIPTION }] })
        );
        assert_eq!(json_of(&nobody), told_of_a_name_nobody_has());
    }

    /// Point 1 of "A key is handed in" beside decision 7 of "A member shows a card": a session that has a key and no card file knows who left as any other does.
    #[tokio::test]
    async fn a_key_is_handed_in_point_1_a_session_handed_its_key_is_told_of_a_member_that_left_over_an_hour_ago_as_one_that_left()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("key-handed-long-gone");
        let ahead_ms = Arc::new(AtomicU64::new(0));
        let pair = claimed_pair_with_amys_plan(&machine, |meeting| ServerPlan {
            clock: clock_ahead_by(&ahead_ms),
            keys: PlannedKeys::Handed(AMY_SEED),
            ..ServerPlan::meeting(FIRST_PROCESS_ID, BOB_SEED, meeting)
        })
        .await;
        let (mut amy, listed) = told_that_bob_left(pair).await;
        ahead_ms.store(PAST_THE_HOUR_A_MEMBER_STAYS_LISTED_MS, Ordering::SeqCst);

        let file = file_to_send(&machine);
        assert_each_send_fails(&mut amy, "bob", &file, &told_of_one_that_left()).await;
        let one = amy.answer("peers", json!({ "name": "bob" })).await;

        assert_eq!(one, listed);
    }

    #[tokio::test]
    async fn five_tools_decision_10_a_message_over_the_limit_is_refused_alike_to_a_member_that_just_left_and_one_that_left_over_an_hour_ago()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("send-too-large");
        let ahead_ms = Arc::new(AtomicU64::new(0));
        let (mut amy, _listed) =
            amy_told_that_bob_left(&machine, record_dropping_every_event(), &ahead_ms).await;
        let over_the_limit = "b".repeat(crate::wire::MESSAGE_BODY_LIMIT_BYTES + 1);
        let to_bob = json!({ "to": "bob", "message": over_the_limit });
        let to_bob_among = json!({ "to": ["bob"], "message": over_the_limit });

        let just_left = amy.answer("send", to_bob.clone()).await;
        let broadcast_just_left = amy.answer("broadcast", to_bob_among.clone()).await;
        ahead_ms.store(PAST_THE_HOUR_A_MEMBER_STAYS_LISTED_MS, Ordering::SeqCst);
        let long_gone = amy.answer("send", to_bob).await;
        let broadcast_long_gone = amy.answer("broadcast", to_bob_among).await;
        let nobody = amy
            .answer("send", json!({ "to": "carol", "message": over_the_limit }))
            .await;
        let broadcast_to_nobody = amy
            .answer(
                "broadcast",
                json!({ "to": ["carol"], "message": over_the_limit }),
            )
            .await;

        assert_eq!(just_left["code"], json!("too_large"), "{just_left}");
        assert_eq!(long_gone, just_left);
        assert_eq!(
            broadcast_just_left,
            json!({ "not_delivered": [told_for(&["bob"], just_left)] })
        );
        assert_eq!(broadcast_long_gone, broadcast_just_left);
        assert_eq!(nobody, told_of_a_name_nobody_has());
        assert_eq!(
            broadcast_to_nobody,
            json!({ "not_delivered": [told_for(&["carol"], told_of_a_name_nobody_has())] })
        );
    }

    #[tokio::test]
    async fn five_tools_decision_10_a_send_to_a_member_that_cannot_be_reached_and_has_not_left_is_not_told_that_it_left()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("send-unreached");
        let (mut amy, reachable_amy) = claimed_amy_reachable(&machine, Vec::new()).await;
        let endpoint = played_endpoint().bind().await.unwrap();
        let zed = PlayedMember::introduced_to(endpoint, reachable_amy).await;
        let _held = zed.answer(zed.dialed_by_amy().await).await;
        amy.path_listed_as(json!("direct")).await;
        zed.endpoint.close().await;

        let file = file_to_send(&machine);
        assert_each_send_fails(&mut amy, "zed", &file, &told_of_one_out_of_reach()).await;
    }

    fn told_of_one_out_of_reach() -> Value {
        json!({
            "code": "unreachable",
            "message": "Could not reach that member, so it does not have what you sent, and nothing waits for it. Send it again once `peers` tells that it is here."
        })
    }

    #[tokio::test]
    async fn a_file_goes_to_a_member_point_4_a_file_to_one_that_left_over_an_hour_ago_and_to_one_as_long_out_of_reach_is_told_apart()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("file-away");
        machine.create_card("amy", AMY_SEED);
        let file = file_to_send(&machine);
        let ahead_ms = Arc::new(AtomicU64::new(0));
        let mut met_at = None;
        let (mut amy, bob) = claimed_pair_with_amys_plan(&machine, |meeting| {
            met_at = Some(Arc::clone(meeting));
            ServerPlan {
                clock: clock_ahead_by(&ahead_ms),
                ..ServerPlan::meeting(FIRST_PROCESS_ID, BOB_SEED, meeting)
            }
        })
        .await;
        let reachable_amy = met_at.unwrap().session_of(AMY_SEED);
        let endpoint = played_endpoint().bind().await.unwrap();
        let zed = PlayedMember::introduced_to(endpoint, reachable_amy).await;
        let _held = zed.answer(zed.dialed_by_amy().await).await;
        amy.path_listed_as(json!("direct")).await;
        zed.endpoint.close().await;
        amy.answer("send", json!({ "to": "zed", "message": MESSAGE_BODY }))
            .await;
        let (mut amy, _told) = told_that_bob_left((amy, bob)).await;
        ahead_ms.store(PAST_THE_HOUR_A_MEMBER_STAYS_LISTED_MS, Ordering::SeqCst);

        let mut told = Vec::new();
        for to in ["bob", "zed"] {
            told.push(
                amy.answer("send_file", json!({ "to": to, "path": file }))
                    .await,
            );
        }

        assert_eq!(told, [told_of_one_that_left(), told_of_one_out_of_reach()]);
    }

    #[tokio::test]
    async fn five_tools_decision_10_a_member_that_left_is_told_as_one_that_left_where_its_hour_runs_out_while_it_is_dialed()
     {
        let _slot = node_slot().await;
        let sender = Machine::new("hour-runs-out");
        let file = file_to_send(&sender);
        for (tool, arguments, told) in sends_to("bob", &file, &told_of_one_that_left()) {
            let machine = Machine::new(tool.name());
            let ahead_ms = Arc::new(AtomicU64::new(0));
            let hour_runs_out_at_the_next_request = Arc::new(AtomicBool::new(false));
            let record: RunRecord = {
                let ahead_ms = Arc::clone(&ahead_ms);
                let armed = Arc::clone(&hour_runs_out_at_the_next_request);
                Arc::new(move |event: Event| {
                    if event.name() == REQUEST_SENT && armed.load(Ordering::SeqCst) {
                        ahead_ms.store(PAST_THE_HOUR_A_MEMBER_STAYS_LISTED_MS, Ordering::SeqCst);
                    }
                })
            };
            let (mut amy, _listed) = amy_told_that_bob_left(&machine, record, &ahead_ms).await;
            hour_runs_out_at_the_next_request.store(true, Ordering::SeqCst);

            let answer = amy.answer(tool.name(), arguments).await;

            assert_eq!(answer, told, "{tool:?}");
            assert_eq!(
                ahead_ms.load(Ordering::SeqCst),
                PAST_THE_HOUR_A_MEMBER_STAYS_LISTED_MS,
                "the test's own setup failed: {tool:?} dialed nobody"
            );
        }
    }

    /// The failure as a broadcast tells it of those names.
    fn told_for(names: &[&str], mut failure: Value) -> Value {
        failure["to"] = json!(names);
        failure
    }

    #[tokio::test]
    async fn five_tools_decision_9_peers_with_a_name_nobody_has_or_ones_own_is_refused_with_what_to_do()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("no-peer");
        machine.create_card("amy", AMY_SEED);
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;
        client.answer("join", json!({ "name": "amy" })).await;

        let nobody = client.answer("peers", json!({ "name": "bob" })).await;
        let own = client.answer("peers", json!({ "name": "amy" })).await;

        assert_eq!(
            nobody,
            json!({
                "code": "name_unknown",
                "message": "This session knows no member of that name. `peers` without a name tells who is here."
            })
        );
        assert_eq!(
            own,
            json!({
                "code": "bad_request",
                "message": "That is your own name. Give the name of another member; `peers` without a name tells who is here."
            })
        );
    }

    /// A member the test plays over a bare iroh endpoint, which has introduced itself to amy and keeps that connection open.
    struct PlayedMember {
        endpoint: iroh::Endpoint,
        amys_sockets: Vec<std::net::SocketAddr>,
        _introduced_over: iroh::endpoint::Connection,
    }

    fn network_keys() -> NetworkKeys {
        NetworkKeys::derive(&NetworkSecret::from_bytes([NETWORK_SECRET_BYTE; KEY_BYTES]))
    }

    fn played_introduction(endpoint: &iroh::Endpoint) -> wire::Introduce {
        let address = endpoint.addr();
        wire::Introduce {
            v: wire::Version::CURRENT,
            handle: Some("zed".to_owned()),
            public: b"{}".to_vec(),
            attached: false,
            addr: wire::Addr::from_endpoint_report(
                address.relay_urls().map(ToString::to_string),
                address.ip_addrs().copied(),
            ),
            mac: ZERO_MAC,
        }
    }

    fn played_endpoint() -> iroh::endpoint::Builder {
        iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
            .secret_key(SecretKey::from_bytes(&[ZED_SEED; KEY_BYTES]))
            .alpns(vec![DIRECT_ALPN.to_vec()])
    }

    /// A server that claimed amy's card on the relays, and the address its endpoint is reached at.
    async fn claimed_amy_reachable(
        machine: &Machine,
        relays: Vec<RelayUrl>,
    ) -> (Client, ReachableSession) {
        claimed_amy_reachable_recording_to(machine, relays, record_dropping_every_event()).await
    }

    /// A server that claimed amy's card on the relays and records to the given record, and how its endpoint is reached.
    async fn claimed_amy_reachable_recording_to(
        machine: &Machine,
        relays: Vec<RelayUrl>,
        report: RunRecord,
    ) -> (Client, ReachableSession) {
        machine.create_card("amy", AMY_SEED);
        let (bound, mut reachable) = mpsc::unbounded_channel();
        let bind: BindEndpoint = Arc::new(move |card_key, gate_key, _relays, monotonic| {
            let bound = bound.clone();
            let relays = relays.clone();
            Box::pin(async move {
                let endpoint = NodeEndpoint::bind(
                    card_key,
                    gate_key,
                    crate::net::way_to_relays::WayOut {
                        relays: relays.clone(),
                        way_to_relays: Arc::default(),
                    },
                    |nonce: &mut [u8; KEY_BYTES]| *nonce = [GATE_NONCE_BYTE; KEY_BYTES],
                    |_closing| {},
                    crate::net::direct::HeldConnections::new(
                        monotonic,
                        crate::net::direct::tests::dropping_transport(),
                    ),
                    crate::net::placement::EndpointPlacement::default(),
                )
                .await?;
                let id = endpoint.endpoint().id();
                let address = if relays.is_empty() {
                    endpoint.endpoint().addr()
                } else {
                    iroh::EndpointAddr::from_parts(
                        id,
                        relays.into_iter().map(iroh::TransportAddr::Relay),
                    )
                };
                drop(bound.send(ReachableSession::at(address, &endpoint)));
                Ok(endpoint)
            })
        });
        let mut amy = start_server(
            machine,
            ServerPlan {
                bind_endpoint: bind,
                report,
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        amy.initialize().await;
        let claim = amy.answer("join", json!({ "name": "amy" })).await;
        assert!(call_succeeded(&claim), "{claim}");
        let reachable_amy = reachable.recv().await.unwrap();
        (amy, reachable_amy)
    }

    impl PlayedMember {
        /// The member played over the endpoint once it has introduced itself to amy.
        async fn introduced_to(endpoint: iroh::Endpoint, amy: ReachableSession) -> Self {
            let connection = answered_within(
                RESPONSE_WAIT,
                "the played member's dial to amy",
                endpoint.connect(amy.address, DIRECT_ALPN),
            )
            .await
            .or_fail_the_test()
            .unwrap();
            let (mut send, mut recv) = connection.open_bi().await.unwrap();
            let request = Request::Introduce(played_introduction(&endpoint));
            send.write_all(&seal_request(&network_keys(), request).unwrap())
                .await
                .unwrap();
            send.finish().unwrap();
            answered_within(
                RESPONSE_WAIT,
                "amy's answer to the introduction",
                recv.read_to_end(WIRE_LIMIT_BYTES),
            )
            .await
            .or_fail_the_test()
            .unwrap();
            Self {
                endpoint,
                amys_sockets: amy.dials_from,
                _introduced_over: connection,
            }
        }

        /// The dial amy makes back, not yet accepted, so amy is still dialing.
        async fn dialed_by_amy(&self) -> iroh::endpoint::Incoming {
            let dial_back = next_dial_from(&self.endpoint, &self.amys_sockets);
            answered_within(RESPONSE_WAIT, "amy's dial back", dial_back)
                .await
                .or_fail_the_test()
                .unwrap()
        }

        /// Accepts amy's dial and acknowledges the introduction she sends over it, back once amy's side holds the whole acknowledgement, which a close before that would take back.
        async fn answer(&self, incoming: iroh::endpoint::Incoming) -> iroh::endpoint::Connection {
            let connection = incoming.await.unwrap();
            let (mut send, mut recv) = connection.accept_bi().await.unwrap();
            let request = recv.read_to_end(WIRE_LIMIT_BYTES).await.unwrap();
            assert!(matches!(
                open_request(&network_keys(), &request),
                Ok(Request::Introduce(_))
            ));
            let answer = Response::IntroduceAck(played_introduction(&self.endpoint).into());
            send.write_all(&seal_response(&network_keys(), answer).unwrap())
                .await
                .unwrap();
            send.finish().unwrap();
            answered_within(
                RESPONSE_WAIT,
                "amy's side holding the acknowledgement",
                send.stopped(),
            )
            .await
            .or_fail_the_test()
            .unwrap();
            connection
        }

        /// Takes one Message whole over amy's connection and ends that connection with no word of it.
        async fn takes_a_message_and_goes(&self, held: iroh::endpoint::Connection) {
            let _unanswered = self.takes_a_message(&held).await;
            held.close(0_u32.into(), b"gone");
        }

        /// Takes one Message whole over amy's connection, and gives it with the stream that awaits the word of it.
        async fn takes_a_message(
            &self,
            held: &iroh::endpoint::Connection,
        ) -> (wire::Message, iroh::endpoint::SendStream) {
            let (send, mut recv) = held.accept_bi().await.unwrap();
            let request = recv.read_to_end(WIRE_LIMIT_BYTES).await.unwrap();
            match open_request(&network_keys(), &request).unwrap() {
                Request::Message(message) => (message, send),
                Request::Introduce(_) | Request::Probe(_) | Request::File(_) => {
                    panic!("amy sent another request than a Message")
                }
            }
        }

        /// Acknowledges the Message on the stream, and returns once amy's side has taken the whole acknowledgement.
        async fn acknowledges(
            &self,
            message: &wire::Message,
            mut stream: iroh::endpoint::SendStream,
        ) {
            let ack = Response::MessageAck(wire::MessageAck {
                v: wire::Version::CURRENT,
                id: message.id,
                accepted: true,
                attached: true,
                reason: None,
            });
            stream
                .write_all(&seal_response(&network_keys(), ack).unwrap())
                .await
                .unwrap();
            stream.finish().unwrap();
            let taken = answered_within(
                RESPONSE_WAIT,
                "whole acknowledgement taken by amy's side",
                stream.stopped(),
            )
            .await
            .or_fail_the_test();
            assert_eq!(taken.unwrap(), None);
        }
    }

    impl Client {
        /// The `path` field of the first listing of the one peer in which it reads as expected.
        async fn path_listed_as(&mut self, expected: Value) {
            let mut listed = Value::Null;
            let awaited = format!("a peer listed with path {expected}");
            let found = found_within(PATH_LISTED_WITHIN, &awaited, async || {
                listed = self.answer("peers", json!({ "name": "zed" })).await;
                (listed["path"] == expected).then_some(())
            })
            .await;
            found.unwrap_or_else(|missed| panic!("{missed}; last listed: {listed}"));
        }
    }

    #[tokio::test]
    async fn five_tools_decision_9_a_path_reads_none_yet_until_this_member_holds_its_own_connection_to_the_peer()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("path-null");
        let (mut amy, reachable_amy) = claimed_amy_reachable(&machine, Vec::new()).await;
        let endpoint = played_endpoint().bind().await.unwrap();
        let zed = PlayedMember::introduced_to(endpoint, reachable_amy).await;
        let pending_dial = zed.dialed_by_amy().await;

        let while_dialing = amy.answer("peers", json!({ "name": "zed" })).await;

        assert_eq!(while_dialing["path"], json!("none yet"), "{while_dialing}");
        let held = zed.answer(pending_dial).await;
        amy.path_listed_as(json!("direct")).await;
        held.close(0_u32.into(), b"done");
        amy.path_listed_as(json!("none yet")).await;
    }

    #[cfg(feature = "relay")]
    #[tokio::test]
    async fn five_tools_decision_9_a_path_reads_relay_for_a_peer_reached_through_a_relay_alone() {
        let _slot = node_slot().await;
        let machine = Machine::new("path-relay");
        let (_relay, relay_address) = crate::net::direct::tests::local_relay().await;
        let (mut amy, reachable_amy) =
            claimed_amy_reachable(&machine, vec![relay_address.clone()]).await;
        let endpoint = played_endpoint()
            .clear_ip_transports()
            .relay_mode(iroh::RelayMode::Custom(
                std::iter::once(relay_address).collect(),
            ))
            .bind()
            .await
            .unwrap();
        answered_within(RESPONSE_WAIT, "the relay taking zed", endpoint.online())
            .await
            .or_fail_the_test();
        let zed = PlayedMember::introduced_to(endpoint, reachable_amy).await;
        let pending_dial = zed.dialed_by_amy().await;

        let _held = zed.answer(pending_dial).await;

        amy.path_listed_as(json!("relay")).await;
    }

    #[cfg(feature = "relay")]
    #[tokio::test]
    async fn five_tools_decision_9_a_path_reads_direct_for_a_peer_also_reachable_through_a_relay() {
        let _slot = node_slot().await;
        let machine = Machine::new("path-both");
        let (_relay, relay_address) = crate::net::direct::tests::local_relay().await;
        let (mut amy, reachable_amy) =
            claimed_amy_reachable(&machine, vec![relay_address.clone()]).await;
        let endpoint = played_endpoint()
            .relay_mode(iroh::RelayMode::Custom(
                std::iter::once(relay_address).collect(),
            ))
            .bind()
            .await
            .unwrap();
        answered_within(RESPONSE_WAIT, "the relay taking zed", endpoint.online())
            .await
            .or_fail_the_test();
        let zed = PlayedMember::introduced_to(endpoint, reachable_amy).await;
        let pending_dial = zed.dialed_by_amy().await;

        let held = zed.answer(pending_dial).await;

        found_within(
            PATH_LISTED_WITHIN,
            "a relay path and a direct one open together",
            async || {
                let paths = held.paths();
                let relayed = paths.iter().any(|path| path.is_relay());
                let direct = paths.iter().any(|path| path.is_ip());
                (relayed && direct).then_some(())
            },
        )
        .await
        .or_fail_the_test();
        amy.path_listed_as(json!("direct")).await;
    }

    #[tokio::test]
    async fn five_tools_decision_10_a_send_to_a_member_that_picks_up_messages_says_that_it_arrived_and_nothing_else()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("send-attached");
        let (mut amy, _bob) = claimed_pair(&machine).await;
        let mut client = tokio::net::UnixStream::connect(
            machine.directories().inbox_socket_file(SECOND_PROCESS_ID),
        )
        .await
        .unwrap();
        client.write_all(b"{\"since\":0}\n").await.unwrap();
        amy.peer_meeting("bob", PEER_LISTED_WITHIN, |bob| {
            bob["attached"] == json!(true)
        })
        .await;

        let sent = amy
            .answer("send", json!({ "to": "bob", "message": MESSAGE_BODY }))
            .await;
        let broadcast = amy
            .answer(
                "broadcast",
                json!({ "to": ["bob"], "message": MESSAGE_BODY }),
            )
            .await;

        assert_eq!(sent, json!({ "delivered": true }));
        assert_eq!(broadcast, json!({ "delivered": ["bob"] }));
    }

    #[tokio::test]
    async fn five_tools_decision_10_a_send_to_a_member_that_left_says_so_and_a_name_nobody_has_is_told_as_unknown()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("send-left");
        let (mut amy, mut bob) = claimed_pair(&machine).await;
        bob.to_server.shutdown().await.unwrap();
        amy.peer_meeting("bob", PEER_LISTED_WITHIN, |bob| {
            bob["status"] == json!("gone")
        })
        .await;

        let left = amy
            .call("send", json!({ "to": "bob", "message": MESSAGE_BODY }))
            .await;
        let nobody = amy
            .call("send", json!({ "to": "carol", "message": MESSAGE_BODY }))
            .await;

        assert_eq!(left["isError"], json!(true));
        assert_eq!(json_of(&left), told_of_one_that_left());
        assert_eq!(nobody["isError"], json!(true));
        assert_eq!(json_of(&nobody), told_of_a_name_nobody_has());
    }

    fn told_of_one_that_left() -> Value {
        json!({
            "code": "unreachable",
            "message": "That member has left, so it does not have what you sent, and nothing waits for it. Send it again once `peers` tells that it is here."
        })
    }

    fn told_of_a_name_nobody_has() -> Value {
        json!({
            "code": "name_unknown",
            "message": "No member here has that name. `peers` tells who is here."
        })
    }

    #[tokio::test]
    async fn five_tools_decision_9_a_member_that_cannot_be_reached_is_not_here_and_by_its_name_is_told_so_without_a_path()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("peers-unreachable");
        let (mut amy, reachable_amy) = claimed_amy_reachable(&machine, Vec::new()).await;
        let endpoint = played_endpoint().bind().await.unwrap();
        let zed = PlayedMember::introduced_to(endpoint, reachable_amy).await;
        let held = zed.answer(zed.dialed_by_amy().await).await;
        amy.path_listed_as(json!("direct")).await;
        tokio::join!(
            amy.call("send", json!({ "to": "zed", "message": MESSAGE_BODY })),
            zed.takes_a_message_and_goes(held)
        );

        let everyone = amy.answer("peers", json!({})).await;
        let one = amy.answer("peers", json!({ "name": "zed" })).await;

        assert_eq!(
            everyone,
            read_by_nobody(&json!({ "you": "amy", "here": [], "away": 1 }))
        );
        assert_eq!(one["status"], json!("unreachable"), "{one}");
        assert_eq!(one.get("path"), None, "{one}");
        assert_eq!(one.get("attached"), None, "{one}");
    }

    #[tokio::test]
    async fn five_tools_decision_10_a_send_whose_dial_this_sessions_stop_ends_says_and_records_that_the_session_is_ending()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("send-stopped");
        let (record, mut recorded) = recording_events_named("tool.send_answered");
        let (mut amy, reachable_amy) =
            claimed_amy_reachable_recording_to(&machine, Vec::new(), record).await;
        let endpoint = played_endpoint().bind().await.unwrap();
        let zed = PlayedMember::introduced_to(endpoint, reachable_amy).await;
        let held = zed.answer(zed.dialed_by_amy().await).await;
        amy.path_listed_as(json!("direct")).await;
        held.close(0_u32.into(), b"done");
        amy.path_listed_as(json!("none yet")).await;
        let signals = amy.signals.clone();

        let (sent, _dial_of_the_send) = tokio::join!(
            amy.call("send", json!({ "to": "zed", "message": MESSAGE_BODY })),
            async {
                let dial = zed.dialed_by_amy().await;
                signals.send(ShutdownSignal::Terminate).unwrap();
                dial
            }
        );

        assert_eq!(sent["isError"], json!(true));
        assert_eq!(
            json_of(&sent),
            json!({
                "code": "refused",
                "message": "This session is ending, so it was not sent. Once the server is started again, a new session joins by `join` with the same name."
            })
        );
        assert_eq!(
            recorded_so_far(&mut recorded)
                .iter()
                .map(|(_name, fields)| field_text(fields, "code"))
                .collect::<Vec<_>>(),
            [Some("refused")]
        );
    }

    #[tokio::test]
    async fn five_tools_decision_10_a_send_that_went_out_and_was_not_acknowledged_is_no_failure_and_says_that_nobody_can_know()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("send-unknown");
        let (mut amy, reachable_amy) = claimed_amy_reachable(&machine, Vec::new()).await;
        let endpoint = played_endpoint().bind().await.unwrap();
        let zed = PlayedMember::introduced_to(endpoint, reachable_amy).await;
        let held = zed.answer(zed.dialed_by_amy().await).await;
        amy.path_listed_as(json!("direct")).await;

        let (sent, ()) = tokio::join!(
            amy.call("send", json!({ "to": "zed", "message": MESSAGE_BODY })),
            zed.takes_a_message_and_goes(held)
        );

        assert_eq!(sent["isError"], json!(false));
        assert_eq!(
            json_of(&sent),
            json!({ "unknown": "zed may or may not have it. Ask before you send it again." })
        );
    }

    #[tokio::test]
    async fn five_tools_decision_11_a_broadcast_tells_whom_it_reached_whom_it_did_not_by_cause_and_whom_nobody_can_know_of()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("broadcast");
        let (mut amy, reachable_amy) = claimed_amy_reachable(&machine, Vec::new()).await;
        let endpoint = played_endpoint().bind().await.unwrap();
        let zed = PlayedMember::introduced_to(endpoint, reachable_amy).await;
        let held = zed.answer(zed.dialed_by_amy().await).await;
        amy.path_listed_as(json!("direct")).await;

        let (broadcast, ()) = tokio::join!(
            amy.call(
                "broadcast",
                json!({ "to": ["carol", "zed", "dan", "zed"], "message": MESSAGE_BODY })
            ),
            zed.takes_a_message_and_goes(held)
        );

        let nobody = told_for(&["carol", "dan"], told_of_a_name_nobody_has());
        assert_eq!(broadcast["isError"], json!(false));
        assert_eq!(
            json_of(&broadcast),
            json!({
                "not_delivered": [nobody],
                "unknown": {
                    "to": ["zed"],
                    "message": "Each of these may or may not have it. Ask before you send it again."
                }
            })
        );
    }

    #[tokio::test]
    async fn five_tools_decision_11_a_broadcast_sends_once_to_a_name_given_twice_and_is_a_failure_where_nobody_has_it()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("broadcast-once");
        let (mut amy, mut bob) = claimed_pair(&machine).await;

        let reached = amy
            .call(
                "broadcast",
                json!({ "to": ["bob", "carol", "bob"], "message": MESSAGE_BODY }),
            )
            .await;
        let read = bob.answer("inbox", json!({})).await;
        let reached_nobody = amy
            .call(
                "broadcast",
                json!({ "to": ["carol"], "message": MESSAGE_BODY }),
            )
            .await;

        let nobody = told_for(&["carol"], told_of_a_name_nobody_has());
        assert_eq!(reached["isError"], json!(false));
        assert_eq!(
            json_of(&reached),
            json!({
                "delivered": ["bob"],
                "not_delivered": [nobody],
                "not_attached": ["bob"],
                "note": "a member under `not_attached` reads its messages only when it next looks"
            })
        );
        assert_eq!(read["messages"].as_array().unwrap().len(), 1, "{read}");
        assert_eq!(reached_nobody["isError"], json!(true));
        assert_eq!(
            json_of(&reached_nobody),
            json!({ "not_delivered": [nobody] })
        );
    }

    #[tokio::test]
    async fn five_tools_decision_11_ones_own_name_and_an_empty_list_are_refused_before_anything_is_sent()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("own-name");
        let (mut amy, mut bob) = claimed_pair(&machine).await;
        let own_name = json!({
            "code": "bad_request",
            "message": "Nothing was sent, since your own name is in `to`. Name other members alone; `peers` tells who is here."
        });

        let nobody_named = json!({
            "code": "bad_request",
            "message": "Nobody is named in `to`, so nothing was sent. Name at least one member; `peers` tells who is here."
        });

        for tool in ToolName::ALL {
            let cases = match tool {
                ToolName::Join | ToolName::Peers | ToolName::Inbox => Vec::new(),
                ToolName::Send => {
                    vec![(json!({ "to": "amy", "message": MESSAGE_BODY }), &own_name)]
                }
                ToolName::Broadcast => vec![
                    (
                        json!({ "to": ["bob", "amy"], "message": MESSAGE_BODY }),
                        &own_name,
                    ),
                    (json!({ "to": [], "message": MESSAGE_BODY }), &nobody_named),
                ],
                ToolName::SendFile => {
                    vec![(json!({ "to": "amy", "path": "/nowhere/notes" }), &own_name)]
                }
            };
            for (arguments, told) in cases {
                assert_eq!(amy.answer(tool.name(), arguments).await, *told, "{tool:?}");
            }
        }

        assert_eq!(bob.answer("inbox", json!({})).await["messages"], json!([]));
    }

    /// The ids of the messages the events name, in their order.
    fn message_ids_of(recorded: &[RecordedEvent]) -> Vec<&str> {
        recorded
            .iter()
            .filter_map(|(_name, fields)| field_text(fields, "message"))
            .collect()
    }

    #[tokio::test]
    async fn observability_decision_9_each_send_of_every_tool_that_sends_is_recorded_with_its_to_handle_and_the_message_id_it_was_delivered_under_or_its_code()
     {
        const NOT_A_HANDLE: &str = "Bob!";
        const RECIPIENTS: [&str; 3] = [NOT_A_HANDLE, "nobody", "bob"];
        let _slot = node_slot().await;
        let machine = Machine::new("send-answered");
        let file = file_to_send(&machine);
        let (record, mut recorded) = recording_events_named("tool.send_answered");
        let (mut amy, _bob) = claimed_pair_with_amy_recording_to(&machine, record).await;
        let mut ids_told = BTreeSet::new();

        for tool in ToolName::ALL {
            let (calls, told_of_bob) = match tool {
                ToolName::Join | ToolName::Peers | ToolName::Inbox => continue,
                ToolName::Send => (
                    RECIPIENTS
                        .map(|to| json!({ "to": to, "message": MESSAGE_BODY }))
                        .to_vec(),
                    json!(true),
                ),
                ToolName::Broadcast => (
                    vec![json!({ "to": RECIPIENTS, "message": MESSAGE_BODY })],
                    json!(["bob"]),
                ),
                ToolName::SendFile => (
                    RECIPIENTS
                        .map(|to| json!({ "to": to, "path": file }))
                        .to_vec(),
                    json!(true),
                ),
            };
            let mut last_answer = Value::Null;
            for arguments in calls {
                last_answer = amy.answer(tool.name(), arguments).await;
            }

            assert_eq!(last_answer["delivered"], told_of_bob, "{tool:?}");
            let recorded = recorded_so_far(&mut recorded);
            let [id] = message_ids_of(&recorded)[..] else {
                panic!("one delivery by {tool:?}: {recorded:?}");
            };
            assert!(ids_told.insert(id.to_owned()), "{tool:?}: {id}");
            let not_delivered = |to| {
                vec![
                    ("to", to),
                    ("outcome", json!("error")),
                    ("code", json!("name_unknown")),
                ]
            };
            let delivered = vec![
                ("to", json!("bob")),
                ("outcome", json!("ok")),
                ("message", json!(id)),
            ];
            assert_eq!(
                recorded,
                [
                    not_delivered(Value::Null),
                    not_delivered(json!("nobody")),
                    delivered
                ]
                .map(|fields| ("tool.send_answered", fields)),
                "{tool:?}"
            );
        }
    }

    /// Binds no endpoint: the address it asks for is a UDP socket already taken.
    fn bind_on_a_taken_socket() -> BindEndpoint {
        Arc::new(|_card_key, _gate_key, _relays, _monotonic| {
            Box::pin(async {
                Err(crate::event::test_fixtures::bind_failure_on_a_taken_socket().await)
            })
        })
    }

    #[tokio::test]
    async fn observability_decision_9_a_claim_that_fails_once_its_card_passed_its_checks_is_recorded_once_under_its_failure_spec_3_10()
     {
        const CLAIM_EVENTS: &str = "process.claim";
        let machine = Machine::new("claim-failed-once");
        machine.create_card("amy", AMY_SEED);
        let (recorded, mut received) = mpsc::unbounded_channel();
        let record: RunRecord = Arc::new(move |event: Event| {
            if event.name().starts_with(CLAIM_EVENTS) {
                drop(recorded.send((event.name(), event.fields())));
            }
        });
        let mut client = start_server(
            &machine,
            ServerPlan {
                report: record,
                bind_endpoint: bind_on_a_taken_socket(),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;

        let answer = client.answer("join", json!({ "name": "amy" })).await;

        assert_eq!(
            answer,
            json!({
                "code": "unreachable",
                "message": "This session could not join the network acme. Tell your user: `estafette doctor acme` tells why."
            })
        );
        assert_eq!(
            recorded_so_far(&mut received),
            vec![(
                "process.claim_endpoint_unbound",
                vec![("code", Value::from("unreachable"))]
            )]
        );
    }

    #[tokio::test]
    async fn member_wishes_decision_2_a_join_that_fails_says_how_to_see_why() {
        const CLAIM_EVENTS: &str = "process.claim";
        let machine = Machine::new("join-failed");
        machine.create_card("amy", AMY_SEED);
        let (recorded, mut received) = mpsc::unbounded_channel();
        let record: RunRecord = Arc::new(move |event: Event| {
            if event.name().starts_with(CLAIM_EVENTS) {
                drop(recorded.send((event.name(), event.fields())));
            }
        });
        let mut client = start_server(
            &machine,
            ServerPlan {
                report: record,
                config: network_config(vec![host_no_node_starts_beside()]),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;

        let answer = client.answer("join", json!({ "name": "amy" })).await;

        assert_eq!(
            answer,
            json!({
                "code": "unreachable",
                "message": "This session could not join the network acme. Tell your user: `estafette doctor acme` tells why."
            })
        );
        assert_eq!(
            recorded_so_far(&mut received),
            vec![(
                "process.claim_node_not_started",
                vec![("code", Value::from("unreachable"))]
            )]
        );
    }

    #[tokio::test]
    async fn member_wishes_decision_7_a_join_after_one_whose_node_did_not_start_finds_its_chosen_port_free()
     {
        const JOINS_THAT_FAIL: usize = 600;
        let machine = Machine::new("join-refailed");
        machine.create_card("amy", AMY_SEED);
        let mut client = start_server(
            &machine,
            ServerPlan {
                config: network_config(vec![host_no_node_starts_beside()]),
                bind_endpoint: bind_alone_placed(on_a_port_chosen_for_one_test()),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;

        for _join in 0..JOINS_THAT_FAIL {
            let failed = client.answer("join", json!({ "name": "amy" })).await;
            assert_eq!(
                failed["message"],
                json!(
                    "This session could not join the network acme. Tell your user: `estafette doctor acme` tells why."
                )
            );
        }
    }

    #[tokio::test]
    async fn member_wishes_decision_7_a_join_whose_node_did_not_start_answers_once_its_endpoint_is_closed()
     {
        let machine = Machine::new("join-failed-closed");
        machine.create_card("amy", AMY_SEED);
        let (holders, mut bound) = mpsc::unbounded_channel();
        let mut client = start_server(
            &machine,
            ServerPlan {
                config: network_config(vec![host_no_node_starts_beside()]),
                bind_endpoint: bind_handing_a_second_holder_to(holders, bind_alone()),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;

        let failed = client.answer("join", json!({ "name": "amy" })).await;

        assert_eq!(failed["code"], json!("unreachable"), "{failed}");
        assert!(bound.try_recv().unwrap().is_closed());
    }

    #[tokio::test]
    async fn member_wishes_decision_8_a_member_waiting_for_its_port_takes_every_stopping_step_at_once_and_exits_after_the_departure_wait()
     {
        const PORT_AWAITED: &str = "transport.port_awaited";
        const LAST_STOPPING_STEP: &str = "process.held_connections_dropped";
        const STEPS_TAKEN_WITHIN: Duration = Duration::from_millis(1000);
        const EXIT_SLACK: Duration = Duration::from_millis(1000);
        let _slot = node_slot().await;
        let machine = Machine::new("port-stop");
        machine.create_card("amy", AMY_SEED);
        let (record, mut recorded) = recorded_events();
        let (holders, mut held) = mpsc::unbounded_channel();
        let mut client = start_server(
            &machine,
            ServerPlan {
                report: record,
                bind_endpoint: bind_handing_a_second_holder_to(
                    holders,
                    bind_alone_placed(on_a_port_chosen_for_one_test()),
                ),
                ..ServerPlan::meeting(FIRST_PROCESS_ID, BOB_SEED, &Meeting::of(1))
            },
        );
        client.initialize().await;
        let claimed = client.answer("join", json!({ "name": "amy" })).await;
        assert!(call_succeeded(&claimed), "{claimed}");
        let _holder_of_the_port = held.recv().await.unwrap();
        recorded_until(&mut recorded, PORT_AWAITED, |_fields| true, RESPONSE_WAIT)
            .await
            .or_fail_the_test();

        let stopped_at = Instant::now();
        client.to_server.shutdown().await.unwrap();
        recorded_until(
            &mut recorded,
            LAST_STOPPING_STEP,
            |_fields| true,
            STEPS_TAKEN_WITHIN,
        )
        .await
        .or_fail_the_test();
        let exit = answered_within(
            DEPARTURE_WAIT.saturating_add(EXIT_SLACK),
            "exit of the member waiting for its port",
            &mut client.exit,
        )
        .await
        .or_fail_the_test()
        .unwrap();

        assert_eq!(exit, Exit::Stopped);
        assert!(stopped_at.elapsed() >= DEPARTURE_WAIT);
    }

    /// The text of the named field, none when the event has no such field or it holds no string.
    fn field_text<'fields>(
        fields: &'fields crate::event::EventFields,
        name: &str,
    ) -> Option<&'fields str> {
        fields
            .iter()
            .find(|(field, _value)| *field == name)
            .and_then(|(_field, value)| value.as_str())
    }

    #[tokio::test]
    async fn observability_decision_9_a_send_that_fails_after_its_message_was_minted_is_recorded_with_the_id_its_request_carried()
     {
        const SEND_ANSWERED: &str = "tool.send_answered";
        let _slot = node_slot().await;
        let machine = Machine::new("send-failed-answered");
        let (recorded, mut received) = mpsc::unbounded_channel();
        let record: RunRecord = Arc::new(move |event: Event| {
            if [SEND_ANSWERED, REQUEST_SENT].contains(&event.name()) {
                drop(recorded.send((event.name(), event.fields())));
            }
        });
        let (mut amy, mut bob) = claimed_pair_with_amy_recording_to(&machine, record).await;
        bob.to_server.shutdown().await.unwrap();
        answered_within(RESPONSE_WAIT, "exit of bob's server", &mut bob.exit)
            .await
            .or_fail_the_test()
            .unwrap();
        recorded_so_far(&mut received);

        let failed = amy
            .answer("send", json!({ "to": "bob", "message": MESSAGE_BODY }))
            .await;

        let recorded = recorded_so_far(&mut received);
        let carried: Vec<&str> = recorded
            .iter()
            .filter(|(name, fields)| {
                *name == REQUEST_SENT && field_text(fields, "kind") == Some("message")
            })
            .filter_map(|(_name, fields)| field_text(fields, "message"))
            .collect();
        let answered: Vec<_> = recorded
            .iter()
            .filter(|(name, _fields)| *name == SEND_ANSWERED)
            .collect();
        assert!(!call_succeeded(&failed), "{failed}");
        assert_eq!(carried.len(), 1, "{recorded:?}");
        assert_eq!(
            answered,
            vec![&(
                SEND_ANSWERED,
                vec![
                    ("to", json!("bob")),
                    ("outcome", json!("error")),
                    ("code", failed["code"].clone()),
                    ("message", json!(carried[0])),
                ]
            )]
        );
    }

    #[tokio::test]
    async fn spec_3_1_two_sends_minted_in_one_millisecond_carry_different_message_ids() {
        const FROZEN_MILLISECOND: u64 = 1_700_000_000_000;
        let _slot = node_slot().await;
        let machine = Machine::new("one-ms-mints");
        let (record, mut recorded) = recording_events_named("tool.send_answered");
        let (mut amy, _bob) = claimed_pair_with_amy_recording_to_on_clock(
            &machine,
            record,
            Arc::new(|| FROZEN_MILLISECOND),
        )
        .await;

        let first = amy
            .answer("send", json!({ "to": "bob", "message": MESSAGE_BODY }))
            .await;
        let second = amy
            .answer("send", json!({ "to": "bob", "message": MESSAGE_BODY }))
            .await;

        assert!(call_succeeded(&first), "{first}");
        assert!(call_succeeded(&second), "{second}");
        let recorded = recorded_so_far(&mut recorded);
        let [first_id, second_id] = message_ids_of(&recorded)[..] else {
            panic!("two deliveries: {recorded:?}");
        };
        assert_ne!(first_id, second_id);
    }

    #[tokio::test]
    async fn spec_3_15_test_12_the_tool_list_is_identical_before_and_after_a_join() {
        let _slot = node_slot().await;
        let machine = Machine::new("test-12");
        machine.create_card("amy", AMY_SEED);
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;
        let before = client.request("tools/list", json!({})).await["result"].clone();

        let claimed = client.answer("join", json!({ "name": "amy" })).await;
        let after = client.request("tools/list", json!({})).await["result"].clone();

        assert!(call_succeeded(&claimed), "{claimed}");
        assert_eq!(before["tools"].as_array().unwrap().len(), SPEC_TOOL_COUNT);
        assert_eq!(after, before);
    }

    fn every_tool_call() -> impl Iterator<Item = (&'static str, Value)> {
        calls_that_need_a_name().into_iter().chain([
            ("unknown_tool", json!({})),
            ("join", json!({ "name": "amy" })),
        ])
    }

    #[test]
    fn every_tool_but_join_stands_among_the_calls_that_need_a_name() {
        let named = calls_that_need_a_name().map(|(tool, _arguments)| tool);
        let every_other_tool: Vec<&str> = ToolName::ALL
            .iter()
            .map(|tool| tool.name())
            .filter(|name| *name != ToolName::Join.name())
            .collect();

        assert_eq!(named.to_vec(), every_other_tool);
    }

    #[tokio::test]
    async fn a_session_that_has_joined_and_met_nobody_is_answered_by_every_tool() {
        let _slot = node_slot().await;
        let machine = Machine::new("every-tool");
        machine.create_card("amy", AMY_SEED);
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;
        for (tool, arguments) in every_tool_call() {
            client.answer(tool, arguments).await;
        }

        let mut answers = Vec::new();
        for (tool, arguments) in every_tool_call() {
            let answer = client.answer(tool, arguments).await;
            answers.push((tool, answer.get("code").cloned().unwrap_or(answer)));
        }

        assert_eq!(
            answers,
            vec![
                (
                    "peers",
                    read_by_nobody(&json!({ "you": "amy", "here": [] }))
                ),
                ("send", json!("name_unknown")),
                (
                    "broadcast",
                    json!({ "not_delivered": [{
                        "to": ["bob"],
                        "code": "name_unknown",
                        "message": "No member here has that name. `peers` tells who is here."
                    }] })
                ),
                ("send_file", json!("name_unknown")),
                ("inbox", json!({ "messages": [] })),
                ("unknown_tool", json!("bad_request")),
                (
                    "join",
                    read_by_nobody(&json!({ "joined": "amy", "note": NOTE_WITHOUT_A_HOST }))
                ),
            ]
        );
    }

    const VOICE_SEED: u8 = 54;
    /// The span between two words of a later session that shows an earlier one that it lives.
    const SPEC_HEARD_OVER: Duration = Duration::from_millis(2000);
    const SUPERSEDED: &str = "process.superseded";
    const ADDRESS_OF_THE_LATER_SESSION: &str = "203.0.113.20:4433";
    /// How long after the earlier session the later one joined, as it tells: chosen, longer than a test takes to have the earlier one join.
    const JOINED_LATER_BY_MS: u64 = 60_000;

    /// What every tool but `inbox` answers in a session that has left to a later one of its key.
    fn told_of_a_superseded_session() -> Value {
        json!({ "code": "superseded", "message": SPEC_SUPERSEDED })
    }

    /// A node on the topic beside amy, which says there what a later session of amy's key says.
    struct VoiceOfALaterSession {
        topic: NetworkTopic,
        _router: StartedRouter,
        joined_ms: u64,
        next_seq: u64,
    }

    impl VoiceOfALaterSession {
        async fn beside(amy: iroh::EndpointAddr) -> Self {
            let endpoint = bind_alone_placed(EndpointPlacement::default())(
                SecretKey::from_bytes(&[VOICE_SEED; KEY_BYTES]),
                *network_keys().gate_key(),
                Vec::new(),
                Arc::new(RuntimeClock),
            )
            .await
            .unwrap();
            let through = amy.id;
            endpoint.replace_address(amy);
            let gossip = endpoint.endpoint().spawn_gossip();
            let router = endpoint
                .endpoint()
                .start_router(|protocols| protocols.accept(GOSSIP_ALPN, gossip.clone()));
            let mut topic = NetworkTopic::join(
                &gossip,
                network_keys(),
                SecretKey::from_bytes(&[OWNER_SEED; KEY_BYTES]).public(),
                vec![through],
                Arc::new(RuntimeClock),
            )
            .await
            .unwrap();
            answered_within(RESPONSE_WAIT, "the join of the voice beside amy", async {
                while topic.next_event().await.unwrap().unwrap() != GossipEvent::Joined {}
            })
            .await
            .or_fail_the_test();
            let now_ms = wall_clock_ms();
            Self {
                topic,
                _router: router,
                joined_ms: now_ms.checked_add(JOINED_LATER_BY_MS).unwrap(),
                next_seq: now_ms,
            }
        }

        /// Says the next Presence of the later session.
        async fn says_that_it_is_here(&mut self) {
            let amys_key = SecretKey::from_bytes(&[AMY_SEED; KEY_BYTES]);
            let seq = self.next_seq;
            self.next_seq = seq.checked_add(1).unwrap();
            let presence = Payload::Presence(wire::Presence {
                v: wire::Version::CURRENT,
                card: amys_key.public().into(),
                handle: "amy".to_owned(),
                public: PublicMapping::default().json_of_a_session(self.joined_ms),
                attached: false,
                addr: wire::Addr::from_endpoint_report(
                    [],
                    [ADDRESS_OF_THE_LATER_SESSION.parse().unwrap()],
                ),
                seq,
                mac: ZERO_MAC,
                sig: ZERO_SIGNATURE,
            });
            self.topic.broadcast(&amys_key, presence).await.unwrap();
        }
    }

    /// The later session of amy's key, the clock of the earlier one, which the test moves, and what the earlier one records.
    struct LaterSession {
        voice: VoiceOfALaterSession,
        clock: StandingClock,
        events: mpsc::UnboundedReceiver<RecordedEvent>,
    }

    impl LaterSession {
        /// The later session once amy, who has begun to join beside bob on the clock, has met bob, her observer wait not over.
        async fn beside(
            meeting: &Meeting,
            clock: StandingClock,
            mut events: mpsc::UnboundedReceiver<RecordedEvent>,
        ) -> Self {
            recorded_until(&mut events, ENTRY_CREATED, |_fields| true, RESPONSE_WAIT)
                .await
                .or_fail_the_test();
            Self {
                voice: VoiceOfALaterSession::beside(meeting.session_of(AMY_SEED).address).await,
                clock,
                events,
            }
        }

        /// Has the later session say twice, as far apart as shows that it lives, that it is here, and returns once amy has left the network to it.
        async fn takes_over(&mut self) {
            self.voice.says_that_it_is_here().await;
            recorded_until(
                &mut self.events,
                "gossip.payload_dropped",
                |fields| fields.contains(&("rule", json!("from_own_card"))),
                RESPONSE_WAIT,
            )
            .await
            .or_fail_the_test();
            self.clock.move_forward(SPEC_HEARD_OVER);
            self.voice.says_that_it_is_here().await;
            recorded_until(&mut self.events, SUPERSEDED, |_fields| true, RESPONSE_WAIT)
                .await
                .or_fail_the_test();
        }

        /// Returns once amy has recorded that a message she sent was acknowledged.
        async fn hears_of_an_acknowledged_message(&mut self) {
            recorded_until(
                &mut self.events,
                REQUEST_SENT,
                |fields| {
                    fields.contains(&("kind", json!("message")))
                        && fields.contains(&("outcome", json!("acknowledged")))
                },
                RESPONSE_WAIT,
            )
            .await
            .or_fail_the_test();
        }
    }

    /// The servers of amy, on a clock that the test moves, and of bob, which have not joined, what amy records, and the machine that both take their keys on.
    struct AmyAndBob {
        machine: Machine,
        amy: Client,
        bob: Client,
        meeting: Arc<Meeting>,
        clock: StandingClock,
        events: mpsc::UnboundedReceiver<RecordedEvent>,
    }

    /// The plan of a server that is handed amy's key and meets bob, on the clock, recording to the record.
    fn amys_plan(meeting: &Arc<Meeting>, clock: &StandingClock, record: RunRecord) -> ServerPlan {
        ServerPlan {
            keys: PlannedKeys::Handed(AMY_SEED),
            monotonic: clock.monotonic(),
            report: Arc::clone(&record),
            bind_endpoint: bind_meeting(meeting, record, StandingClock::standing_now().monotonic()),
            ..ServerPlan::meeting(FIRST_PROCESS_ID, BOB_SEED, meeting)
        }
    }

    impl AmyAndBob {
        async fn started(tag: &str) -> Self {
            Self::started_with(tag, None).await
        }

        /// The servers, amy's joining at its start under the name where one is given.
        async fn started_with(tag: &str, name: Option<&'static str>) -> Self {
            let machine = Machine::new(tag);
            let meeting = Meeting::of(2);
            let clock = StandingClock::standing_an_hour_ahead();
            let (record, events) = recorded_events();
            let mut amy = start_server(
                &machine,
                ServerPlan {
                    name,
                    ..amys_plan(&meeting, &clock, record)
                },
            );
            let mut bob = start_server(
                &machine,
                ServerPlan {
                    keys: PlannedKeys::Handed(BOB_SEED),
                    ..ServerPlan::meeting(SECOND_PROCESS_ID, AMY_SEED, &meeting)
                },
            );
            amy.initialize().await;
            bob.initialize().await;
            Self {
                machine,
                amy,
                bob,
                meeting,
                clock,
                events,
            }
        }
    }

    /// A session of amy's key, reached at the address, with bob beside it and a later session of that key to come.
    struct BesideALaterSession {
        _machine: Machine,
        amy: Client,
        reachable_amy: ReachableSession,
        bob: Client,
        later: LaterSession,
    }

    impl BesideALaterSession {
        async fn joined(tag: &str) -> Self {
            let AmyAndBob {
                machine,
                mut amy,
                mut bob,
                meeting,
                clock,
                events,
            } = AmyAndBob::started(tag).await;
            let (amy_joined, bob_joined, later) = tokio::join!(
                amy.answer("join", json!({ "name": "amy" })),
                bob.answer("join", json!({ "name": "bob" })),
                async {
                    let later = LaterSession::beside(&meeting, clock, events).await;
                    later.clock.move_forward(SPEC_OBSERVER_WAIT);
                    later
                }
            );
            assert_eq!(amy_joined, read_by_nobody(&json!({ "joined": "amy" })));
            assert_eq!(bob_joined, read_by_nobody(&json!({ "joined": "bob" })));
            amy.peer_listed_within("bob", PEER_LISTED_WITHIN).await;
            bob.peer_listed_within("amy", PEER_LISTED_WITHIN).await;
            Self {
                _machine: machine,
                amy,
                reachable_amy: meeting.session_of(AMY_SEED),
                bob,
                later,
            }
        }
    }

    #[tokio::test]
    async fn doubled_key_decision_8_a_superseded_session_refuses_every_tool_but_inbox_whatever_it_is_asked()
     {
        let _slot = node_slot().await;
        let mut doubled = BesideALaterSession::joined("superseded").await;
        doubled.later.takes_over().await;

        for tool in ToolName::ALL {
            let asked = match tool {
                ToolName::Join => vec![
                    json!({ "name": "amy" }),
                    json!({ "name": "dan", "new": true }),
                    json!({ "name": "No Name" }),
                    json!({ "name": "amy", "card": "/nowhere/card.md" }),
                    json!({}),
                ],
                ToolName::Peers => vec![
                    json!({}),
                    json!({ "name": "bob" }),
                    json!({ "name": "amy" }),
                    json!({ "away": true }),
                    json!({ "name": "bob", "away": true }),
                ],
                ToolName::Send => vec![
                    json!({ "to": "bob", "message": MESSAGE_BODY }),
                    json!({ "to": "amy", "message": MESSAGE_BODY }),
                    json!({ "to": "bob", "body": MESSAGE_BODY }),
                ],
                ToolName::Broadcast => vec![
                    json!({ "to": ["bob", "carol"], "message": MESSAGE_BODY }),
                    json!({ "to": [], "message": MESSAGE_BODY }),
                ],
                ToolName::SendFile => vec![
                    json!({ "to": "bob", "path": "/etc/hosts" }),
                    json!({ "to": "amy", "path": "/etc/hosts" }),
                    json!({ "to": "bob", "path": "/nowhere/notes" }),
                    json!({ "to": "bob", "path": "notes" }),
                    json!({ "to": "bob", "message": MESSAGE_BODY }),
                ],
                ToolName::Inbox => Vec::new(),
            };
            for arguments in asked {
                let refused = doubled.amy.call(tool.name(), arguments.clone()).await;

                assert_eq!(refused["isError"], json!(true), "{tool:?} {arguments}");
                assert_eq!(
                    json_of(&refused),
                    told_of_a_superseded_session(),
                    "{tool:?} {arguments}"
                );
            }
        }
    }

    #[tokio::test]
    async fn doubled_key_decision_8_the_inbox_of_a_superseded_session_gives_what_came_before_and_notes_why_no_more_comes()
     {
        let _slot = node_slot().await;
        let mut doubled = BesideALaterSession::joined("superseded-inbox").await;
        let long = "x".repeat(30_000);
        for text in ["first", &long, &long] {
            let sent = doubled
                .bob
                .answer("send", json!({ "to": "amy", "message": text }))
                .await;
            assert_eq!(sent["delivered"], json!(true), "{sent}");
        }
        let texts = |read: &Value| -> Vec<String> {
            let messages = read["messages"].as_array().unwrap();
            messages
                .iter()
                .map(|message| message["message"].as_str().unwrap().to_owned())
                .collect()
        };
        doubled.later.takes_over().await;

        let off_the_schema = doubled.amy.answer("inbox", json!({ "last": 0 })).await;
        let first = doubled.amy.answer("inbox", json!({})).await;
        let last_two = doubled.amy.answer("inbox", json!({ "last": 2 })).await;
        let second = doubled.amy.answer("inbox", json!({})).await;
        let nothing_new = doubled.amy.answer("inbox", json!({})).await;

        assert_eq!(off_the_schema["code"], json!("bad_request"));
        assert_eq!(texts(&first), ["first", &long]);
        assert_eq!(first["more"], json!(1));
        assert_eq!(first["note"], json!(SPEC_SUPERSEDED));
        assert_eq!(texts(&last_two), [long.as_str()]);
        assert_eq!(
            last_two["note"],
            json!(format!(
                "not all of the last 2 could be given: these are the newest 1. {SPEC_SUPERSEDED}"
            ))
        );
        assert_eq!(texts(&second), [long.as_str()]);
        assert_eq!(second["note"], json!(SPEC_SUPERSEDED));
        assert_eq!(
            nothing_new,
            json!({ "messages": [], "note": SPEC_SUPERSEDED })
        );
    }

    #[tokio::test]
    async fn five_tools_decision_12_an_inbox_answer_of_a_superseded_session_with_two_notes_holds_at_most_40000_characters()
     {
        const SPEC_MOST_CHARACTERS: usize = 40_000;
        /// Two messages of this many characters, each with the comma before it, stand in one answer of a session that is not superseded.
        const HALF_OF_WHAT_FITS: usize = 19_900;
        let _slot = node_slot().await;
        let mut doubled = BesideALaterSession::joined("superseded-full").await;
        let around_a_text =
            json!({ "from": "bob", "at": "2023-11-15T03:43:20+05:30", "message": "" })
                .to_string()
                .len()
                + 1;
        let text = "x".repeat(HALF_OF_WHAT_FITS - around_a_text);
        for _message in 0..3 {
            let sent = doubled
                .bob
                .answer("send", json!({ "to": "amy", "message": text }))
                .await;
            assert_eq!(sent["delivered"], json!(true), "{sent}");
        }
        let told_before = doubled.amy.answer("inbox", json!({ "last": 3 })).await;
        doubled.later.takes_over().await;

        let read = doubled.amy.call("inbox", json!({ "last": 3 })).await;

        assert_eq!(told_before["messages"].as_array().unwrap().len(), 2);
        let characters = read["content"][0]["text"].as_str().unwrap().chars().count();
        assert!(characters <= SPEC_MOST_CHARACTERS, "{characters}");
        assert_eq!(
            json_of(&read)["note"],
            json!(format!(
                "not all of the last 3 could be given: these are the newest 1. {SPEC_SUPERSEDED}"
            ))
        );
    }

    #[tokio::test]
    async fn doubled_key_decision_8_a_broadcast_under_way_tells_who_has_it_who_may_have_it_and_that_the_session_is_superseded_for_the_rest()
     {
        let _slot = node_slot().await;
        let BesideALaterSession {
            _machine,
            mut amy,
            reachable_amy,
            bob: _bob,
            mut later,
        } = BesideALaterSession::joined("superseded-broadcast").await;
        let endpoint = played_endpoint().bind().await.unwrap();
        let zed = PlayedMember::introduced_to(endpoint, reachable_amy).await;
        let held = zed.answer(zed.dialed_by_amy().await).await;
        amy.path_listed_as(json!("direct")).await;

        let (broadcast, _unanswered) = tokio::join!(
            amy.call(
                "broadcast",
                json!({ "to": ["carol", "bob", "zed"], "message": MESSAGE_BODY })
            ),
            async {
                let (_message, unanswered) = zed.takes_a_message(&held).await;
                later.hears_of_an_acknowledged_message().await;
                later.takes_over().await;
                unanswered
            }
        );

        assert_eq!(broadcast["isError"], json!(false));
        assert_eq!(
            json_of(&broadcast),
            json!({
                "delivered": ["bob"],
                "not_delivered": [told_for(&["carol"], told_of_a_superseded_session())],
                "unknown": {
                    "to": ["zed"],
                    "message": "Each of these may or may not have it. Ask before you send it again."
                },
                "not_attached": ["bob"],
                "note": NOTE_ON_THE_UNATTACHED
            })
        );
    }

    #[tokio::test]
    async fn doubled_key_decision_8_a_join_under_way_as_the_session_is_superseded_is_refused_as_every_later_one()
     {
        let _slot = node_slot().await;
        let AmyAndBob {
            machine: _machine,
            mut amy,
            mut bob,
            meeting,
            clock,
            events,
        } = AmyAndBob::started("superseded-join").await;

        let (joined, bob_joined, ()) = tokio::join!(
            amy.call("join", json!({ "name": "amy" })),
            bob.answer("join", json!({ "name": "bob" })),
            async {
                LaterSession::beside(&meeting, clock, events)
                    .await
                    .takes_over()
                    .await;
            }
        );
        let joined_again = amy.answer("join", json!({ "name": "amy" })).await;

        assert_eq!(bob_joined, read_by_nobody(&json!({ "joined": "bob" })));
        assert_eq!(joined["isError"], json!(true));
        assert_eq!(
            [json_of(&joined), joined_again],
            [(); 2].map(|()| told_of_a_superseded_session())
        );
    }

    /// What the calls are answered that await the join at the start of a session which the others know by another name, superseded as it joins.
    async fn answers_of_a_session_superseded_as_it_joins(
        tag: &str,
        calls: &[(&'static str, Value)],
    ) -> Vec<Value> {
        let AmyAndBob {
            machine: _machine,
            mut amy,
            mut bob,
            meeting,
            clock,
            events,
        } = AmyAndBob::started_with(tag, Some("amy")).await;
        let (answers, bob_joined, ()) = tokio::join!(
            amy.answers_of_calls_at_once(calls),
            bob.answer("join", json!({ "name": "amy" })),
            async {
                LaterSession::beside(&meeting, clock, events)
                    .await
                    .takes_over()
                    .await;
            }
        );
        assert_eq!(bob_joined, read_by_nobody(&json!({ "joined": "amy" })));
        answers
    }

    #[tokio::test]
    async fn doubled_key_decision_8_calls_that_await_the_join_at_the_start_of_a_session_superseded_meanwhile_say_so()
     {
        let _slot = node_slot().await;
        let arguments_of = |tool| match tool {
            ToolName::Join | ToolName::Inbox => Vec::new(),
            ToolName::Peers => vec![json!({})],
            ToolName::Send => vec![
                json!({ "to": "amy-2", "message": MESSAGE_BODY }),
                json!({ "to": "amy", "message": MESSAGE_BODY }),
            ],
            ToolName::Broadcast => vec![json!({ "to": [], "message": MESSAGE_BODY })],
            ToolName::SendFile => vec![
                json!({ "to": "amy-2", "path": "/etc/hosts" }),
                json!({ "to": "amy", "path": "/etc/hosts" }),
                json!({ "to": "bob", "path": "notes" }),
            ],
        };
        let calls: Vec<(&str, Value)> = ToolName::ALL
            .into_iter()
            .flat_map(|tool| {
                arguments_of(tool)
                    .into_iter()
                    .map(move |arguments| (tool.name(), arguments))
            })
            .collect();

        let answers = answers_of_a_session_superseded_as_it_joins("superseded-start", &calls).await;

        assert_eq!(answers, vec![told_of_a_superseded_session(); calls.len()]);
    }

    #[tokio::test]
    async fn doubled_key_decision_8_an_inbox_that_awaits_the_join_at_the_start_of_a_session_superseded_meanwhile_notes_nothing_of_that_join()
     {
        let _slot = node_slot().await;

        let answers =
            answers_of_a_session_superseded_as_it_joins("replaced-inbox", &[("inbox", json!({}))])
                .await;

        assert_eq!(
            answers,
            [json!({ "messages": [], "note": SPEC_SUPERSEDED })]
        );
    }

    #[tokio::test]
    async fn doubled_key_decision_8_a_send_whose_dial_ends_as_the_session_is_superseded_says_and_records_that_it_is()
     {
        let _slot = node_slot().await;
        let BesideALaterSession {
            _machine,
            mut amy,
            reachable_amy,
            bob: _bob,
            mut later,
        } = BesideALaterSession::joined("superseded-dial").await;
        let endpoint = played_endpoint().bind().await.unwrap();
        let zed = PlayedMember::introduced_to(endpoint, reachable_amy).await;
        let held = zed.answer(zed.dialed_by_amy().await).await;
        amy.path_listed_as(json!("direct")).await;
        held.close(0_u32.into(), b"done");
        amy.peer_meeting("zed", PATH_LISTED_WITHIN, |told| {
            told["path"] != json!("direct")
        })
        .await;

        let (sent, _dial_of_the_send) = answered_within(
            QUIC_IDLE_TIMEOUT,
            "answer to the send, sooner than its dial ends by itself",
            Box::pin(async {
                tokio::join!(
                    amy.call("send", json!({ "to": "zed", "message": MESSAGE_BODY })),
                    async {
                        let dial = zed.dialed_by_amy().await;
                        later.takes_over().await;
                        dial
                    }
                )
            }),
        )
        .await
        .or_fail_the_test();
        let (_before, recorded) = recorded_until(
            &mut later.events,
            "tool.send_answered",
            |_fields| true,
            RESPONSE_WAIT,
        )
        .await
        .or_fail_the_test();

        assert_eq!(sent["isError"], json!(true));
        assert_eq!(json_of(&sent), told_of_a_superseded_session());
        assert_eq!(field_text(&recorded, "code"), Some("superseded"));
    }

    #[tokio::test]
    async fn doubled_key_decision_8_a_send_that_went_out_and_has_no_word_back_as_the_session_is_superseded_says_that_nobody_can_know()
     {
        let _slot = node_slot().await;
        let BesideALaterSession {
            _machine,
            mut amy,
            reachable_amy,
            bob: _bob,
            mut later,
        } = BesideALaterSession::joined("superseded-unknown").await;
        let endpoint = played_endpoint().bind().await.unwrap();
        let zed = PlayedMember::introduced_to(endpoint, reachable_amy).await;
        let held = zed.answer(zed.dialed_by_amy().await).await;
        amy.path_listed_as(json!("direct")).await;

        let (sent, _unanswered) = tokio::join!(
            amy.call("send", json!({ "to": "zed", "message": MESSAGE_BODY })),
            async {
                let (_message, unanswered) = zed.takes_a_message(&held).await;
                later.takes_over().await;
                unanswered
            }
        );

        assert_eq!(sent["isError"], json!(false));
        assert_eq!(
            json_of(&sent),
            json!({ "unknown": "zed may or may not have it. Ask before you send it again." })
        );
    }

    #[tokio::test]
    async fn doubled_key_decision_8_a_superseded_session_tells_neither_of_a_refused_card_nor_of_who_is_away_at_any_tool()
     {
        let _slot = node_slot().await;
        let mut doubled = BesideALaterSession::joined("superseded-card").await;
        let cards = Machine::new("superseded-cards");
        let shown = write_linkable_card(&cards, "shown", "amy, tests\n");
        let good = write_linkable_card(&cards, "good", "amy, reviews\n");
        let linked = doubled
            .amy
            .answer("join", json!({ "name": "amy", "card": shown }))
            .await;
        fs::write(&shown, " \n").unwrap();
        let before = doubled.amy.answer("peers", json!({})).await;
        doubled.later.takes_over().await;

        let inbox = doubled.amy.answer("inbox", json!({})).await;
        let calls = calls_that_need_a_name().into_iter().chain([
            ("peers", json!({ "away": true })),
            ("join", json!({ "name": "amy", "card": shown })),
            ("join", json!({ "name": "amy", "card": good })),
            ("join", json!({ "name": "amy", "card": "card.md" })),
        ]);
        for (tool, arguments) in calls.filter(|(tool, _arguments)| *tool != "inbox") {
            assert_eq!(
                doubled.amy.answer(tool, arguments.clone()).await,
                told_of_a_superseded_session(),
                "{tool} {arguments}"
            );
        }
        assert_eq!(linked, read_by_nobody(&json!({ "joined": "amy" })));
        assert_eq!(
            before["note"],
            json!(format!(
                "{NOTE_ON_THE_UNATTACHED}. {NOTHING_TAKES_UP_MESSAGES} {}",
                refusal_of_a_blank_card(shown)
            ))
        );
        assert_eq!(inbox, json!({ "messages": [], "note": SPEC_SUPERSEDED }));
    }

    /// Amy's server without the streams it serves, so that a test itself polls each call, with bob beside it and a later session of its key to come.
    struct ServerPolledByTheTest {
        machine: Machine,
        server: Arc<Server>,
        reachable_amy: ReachableSession,
        _bob: Client,
        later: LaterSession,
    }

    impl ServerPolledByTheTest {
        async fn joined(tag: &str) -> Self {
            let machine = Machine::new(tag);
            let meeting = Meeting::of(2);
            let clock = StandingClock::standing_an_hour_ahead();
            let (record, events) = recorded_events();
            let server = server_held_alone(&machine, amys_plan(&meeting, &clock, record));
            let mut bob = start_server(
                &machine,
                ServerPlan {
                    keys: PlannedKeys::Handed(BOB_SEED),
                    ..ServerPlan::meeting(SECOND_PROCESS_ID, AMY_SEED, &meeting)
                },
            );
            bob.initialize().await;
            let (amy_joined, bob_joined, later) = tokio::join!(
                told_by(&server, "join", json!({ "name": "amy" })),
                bob.answer("join", json!({ "name": "bob" })),
                async {
                    let later = LaterSession::beside(&meeting, clock, events).await;
                    later.clock.move_forward(SPEC_OBSERVER_WAIT);
                    later
                }
            );
            assert_eq!(amy_joined, read_by_nobody(&json!({ "joined": "amy" })));
            assert_eq!(bob_joined, read_by_nobody(&json!({ "joined": "bob" })));
            Self {
                machine,
                server,
                reachable_amy: meeting.session_of(AMY_SEED),
                _bob: bob,
                later,
            }
        }
    }

    /// What an agent reads of the server's answer to the call.
    async fn told_by(server: &Arc<Server>, tool: &'static str, arguments: Value) -> Value {
        let answering = ToolServer {
            tools: Tools::OfASession(Arc::clone(server)),
            report: Arc::clone(&server.effects.node.report),
        };
        let request =
            CallToolRequestParams::new(tool).with_arguments(arguments.as_object().unwrap().clone());
        let answered = answering.answered(request).await.unwrap();
        json_of(&serde_json::to_value(answered).unwrap())
    }

    #[tokio::test]
    async fn doubled_key_decision_8_a_send_whose_acknowledgement_has_arrived_as_the_session_is_superseded_says_that_it_arrived()
     {
        let _slot = node_slot().await;
        let ServerPolledByTheTest {
            machine: _machine,
            server,
            reachable_amy,
            _bob,
            mut later,
        } = ServerPolledByTheTest::joined("superseded-acked").await;
        let endpoint = played_endpoint().bind().await.unwrap();
        let zed = PlayedMember::introduced_to(endpoint, reachable_amy).await;
        let held = zed.answer(zed.dialed_by_amy().await).await;
        found_within(PATH_LISTED_WITHIN, "a direct path to zed", async || {
            let told = told_by(&server, "peers", json!({ "name": "zed" })).await;
            (told["path"] == json!("direct")).then_some(())
        })
        .await
        .or_fail_the_test();
        let mut sending = Box::pin(told_by(
            &server,
            "send",
            json!({ "to": "zed", "message": MESSAGE_BODY }),
        ));
        let (message, stream) = tokio::select! {
            sent = &mut sending => panic!("{sent} before zed had the message"),
            taken = zed.takes_a_message(&held) => taken,
        };

        zed.acknowledges(&message, stream).await;
        later.takes_over().await;
        let sent = sending.await;

        assert_eq!(sent, json!({ "delivered": true }));
        assert_eq!(
            told_by(&server, "peers", json!({})).await,
            told_of_a_superseded_session()
        );
    }

    #[tokio::test]
    async fn doubled_key_decision_8_a_superseded_session_refuses_before_it_looks_at_its_own_card() {
        let _slot = node_slot().await;
        let ServerPolledByTheTest {
            machine: _machine,
            server,
            reachable_amy: _,
            _bob,
            mut later,
        } = ServerPolledByTheTest::joined("superseded-unlooked").await;
        let cards = Machine::new("superseded-unlooked-cards");
        let card = write_linkable_card(&cards, "amy", "amy, tests\n");
        let linked = told_by(&server, "join", json!({ "name": "amy", "card": card })).await;
        later.takes_over().await;
        fs::write(&card, " \n").unwrap();
        let own_card_refused = || server.session.node().unwrap().card_refusal();

        for tool in ToolName::ALL
            .into_iter()
            .filter(|tool| *tool != ToolName::Inbox)
        {
            let refused = told_by(&server, tool.name(), json!({})).await;

            assert_eq!(refused, told_of_a_superseded_session(), "{tool:?}");
            assert_eq!(own_card_refused(), None, "{tool:?}");
        }
        told_by(&server, "inbox", json!({})).await;
        assert_eq!(linked, read_by_nobody(&json!({ "joined": "amy" })));
        assert_eq!(own_card_refused(), Some(refusal_of_a_blank_card(card)));
    }

    /// Hands the server's inbox so many messages from bob, each taking the characters in an answer.
    fn receive_messages_of(server: &Server, count: usize, characters: usize) {
        const COMMA_BETWEEN_TWO: usize = 1;
        let around_a_text =
            json!({ "from": "bob", "at": "2023-11-15T03:43:20+05:30", "message": "" })
                .to_string()
                .len();
        let body = "x".repeat(
            characters
                .checked_sub(around_a_text)
                .and_then(|left| left.checked_sub(COMMA_BETWEEN_TWO))
                .unwrap(),
        );
        for _message in 0..count {
            let _attached = server.effects.node.inbox.publish(ReceivedMessage {
                id: [0; 16],
                from: "bob".to_owned(),
                body: body.clone(),
                sent_at: 0,
                received_at: 0,
            });
        }
    }

    /// The answer of the inbox tool as an agent reads it, which must hold no more characters than any may.
    async fn inbox_read_within_the_limit(server: &Arc<Server>) -> Value {
        const SPEC_MOST_CHARACTERS: usize = 40_000;
        let told = told_by(server, "inbox", json!({})).await;
        let characters = told.to_string().chars().count();
        assert!(characters <= SPEC_MOST_CHARACTERS, "{characters}");
        told
    }

    /// Two messages of this many characters stand in one answer that holds no further note.
    const HALF_OF_WHAT_AN_ANSWER_HOLDS: usize = 19_900;

    #[tokio::test]
    async fn five_tools_decision_12_an_inbox_of_a_superseded_session_that_lost_messages_unread_holds_at_most_40000_characters()
     {
        const SPEC_MESSAGES_KEPT: usize = 1000;
        const WENT_UNREAD: usize = 5;
        let _slot = node_slot().await;
        let ServerPolledByTheTest {
            machine: _machine,
            server,
            reachable_amy: _,
            _bob,
            mut later,
        } = ServerPolledByTheTest::joined("superseded-lost").await;
        receive_messages_of(
            &server,
            WENT_UNREAD + SPEC_MESSAGES_KEPT,
            HALF_OF_WHAT_AN_ANSWER_HOLDS,
        );
        later.takes_over().await;

        let told = inbox_read_within_the_limit(&server).await;

        assert_eq!(told["messages"].as_array().unwrap().len(), 1);
        assert_eq!(told["more"], json!(SPEC_MESSAGES_KEPT - 1));
        assert_eq!(
            told["note"],
            json!(format!(
                "messages that went before you read them: 5; only the last 1000 are kept. {SPEC_SUPERSEDED}"
            ))
        );
    }

    #[tokio::test]
    async fn five_tools_decision_12_an_inbox_that_tells_the_notes_of_the_join_at_the_start_holds_at_most_40000_characters()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("inbox-start-note");
        machine.create_card("amy", AMY_SEED);
        let server = server_held_alone(
            &machine,
            ServerPlan {
                name: Some("amy"),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        Arc::clone(&server)
            .join_at_start("amy".parse().unwrap())
            .await;
        receive_messages_of(&server, 2, HALF_OF_WHAT_AN_ANSWER_HOLDS);

        let first = inbox_read_within_the_limit(&server).await;
        let second = inbox_read_within_the_limit(&server).await;

        assert_eq!(first["messages"].as_array().unwrap().len(), 1);
        assert_eq!(first["more"], json!(1));
        assert_eq!(first["note"], json!(NOTE_WITHOUT_A_HOST));
        assert_eq!(second["messages"].as_array().unwrap().len(), 1);
        assert_eq!(second.get("note"), None);
    }

    #[tokio::test]
    async fn spec_3_10_initialize_names_the_server_estafette_and_offers_tools() {
        let machine = Machine::new("server-name");
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));

        let response = client.initialize().await;

        assert_eq!(response["result"]["serverInfo"]["name"], "estafette");
        assert!(response["result"]["capabilities"]["tools"].is_object());
    }

    #[tokio::test]
    async fn five_tools_decision_18_initialize_tells_an_agent_how_to_take_part() {
        let machine = Machine::new("instructions");
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));

        let response = client.initialize().await;

        assert_eq!(
            response["result"]["instructions"],
            "estafette carries text messages and files between agents, each in a session of its own, here or elsewhere. Join once, with `join`, under the name you were given. If you were given none, choose one that says what you do, and add `new: true`.\n\nA message arrives only while both of you are here, and nothing waits for one who is away. `delivered` means that the member's estafette has it, not that it was read; what was not delivered, nobody has kept but you. A file that you send with `send_file` arrives as a file and stands in no conversation.\n\nUnless messages appear to you by themselves, read `inbox` whenever you pause."
        );
    }

    #[tokio::test]
    async fn five_tools_decisions_7_and_17_the_tool_list_is_the_six_tools_with_their_exact_descriptions_and_schemas()
     {
        let machine = Machine::new("tool-list");
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;

        let listed = client.request("tools/list", json!({})).await;

        let recipient = json!({ "type": "string", "maxLength": SPEC_LOCAL_HANDLE_MAX_CHARACTERS });
        assert_eq!(
            listed["result"]["tools"],
            json!([
                {
                    "name": "join",
                    "description": "Join the network under your name. Call it once, before the others. `card` is the whole path of a text file whose name ends in `card.md`: every member of the network can read it from then on, and it need be given once.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "name": { "type": "string" },
                            "new": { "type": "boolean" },
                            "card": { "type": "string" }
                        },
                        "required": ["name"],
                        "additionalProperties": false
                    }
                },
                {
                    "name": "peers",
                    "description": "Who is here, and your own name. With a name: what that member says of itself, its status and the path to it. With `away: true`: those you met who are not here.",
                    "inputSchema": {
                        "type": "object",
                        "properties": { "name": recipient, "away": { "type": "boolean" } },
                        "additionalProperties": false
                    }
                },
                {
                    "name": "send",
                    "description": "Send a text to one member. It arrives now or not at all, and the answer says which.",
                    "inputSchema": {
                        "type": "object",
                        "properties": { "to": recipient, "message": { "type": "string" } },
                        "required": ["to", "message"],
                        "additionalProperties": false
                    }
                },
                {
                    "name": "broadcast",
                    "description": "Send one text to several members.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "to": { "type": "array", "items": recipient },
                            "message": { "type": "string" }
                        },
                        "required": ["to", "message"],
                        "additionalProperties": false
                    }
                },
                {
                    "name": "send_file",
                    "description": "Send a file to one member, by its whole path. It arrives as a file and stands in no conversation, now or not at all, and the answer says which.",
                    "inputSchema": {
                        "type": "object",
                        "properties": { "to": recipient, "path": { "type": "string" } },
                        "required": ["to", "path"],
                        "additionalProperties": false
                    }
                },
                {
                    "name": "inbox",
                    "description": "The messages that came since you last called it, the oldest first; where `more` stands, call it again. If you lost your memory of them, `last: 20` gives the last twenty again; those from before a restart are gone.",
                    "inputSchema": {
                        "type": "object",
                        "properties": { "last": { "type": "integer", "minimum": 1 } },
                        "additionalProperties": false
                    }
                }
            ])
        );
    }
}
