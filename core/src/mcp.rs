//! The MCP server of spec 3.10: seven static tools over standard input and output, each answered with the envelope that names the caller.

use std::borrow::Cow;
use std::fmt;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use iroh::{PublicKey, RelayUrl, SecretKey};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, Implementation, JsonObject,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::{MaybeSendFuture, QuitReason, RequestContext};
use rmcp::{ErrorData, RoleServer, ServerHandler, serve_server};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, oneshot};

use crate::argument_shown::shown_in_a_refusal;
use crate::card::{Card, UsableCard};
use crate::cli::card_trial::trial_of_a_card;
use crate::cli::cards::{
    CardFailure, CardRegistryReader, NewCard, SeedSource, card_files_of, create_card_in_registry,
};
use crate::clock::MonotonicClock;
use crate::config::{NetworkConfig, host_relay_url};
use crate::crypto::GateKey;
use crate::dirs::{
    Directories, InTheWay, TrialFilesystem, is_out_of_reach, tells_of_a_closed_directory,
};
use crate::errors::{CardsKeptAway, DoctorCommand, Envelope, ErrorCode, NoHostAnswers, You};
use crate::event::{
    AnsweredFailure, ClaimFailure, Event, InboxEvent, ListCardsFailure, ProcessEvent, RunRecord,
    StateEvent,
};
use crate::handle::{AnnouncedHandle, Handle, LocalHandle, MAX_LOCAL_LENGTH};
use crate::inbox::buffer::{INBOX_BUFFER_CAPACITY, InboxFrame};
use crate::keys::render_public_key;
use crate::net::endpoint::{CounterSnapshot, EndpointBinding, LocationKind, SnapshotMoment};
use crate::node::{
    BroadcastResult, DEPARTURE_WAIT, Delivery, Exit, Identity, Network, Node, NodeEffects, Session,
    ShutdownSignal, Undelivered, forward_standard_input, snapshot_due_after,
};
use crate::peers::{GONE_ENTRY_RETENTION_MS, Peer};
use crate::sidecar::{self, HeldSidecar, SidecarError};
use crate::wire::{WirePublicKey, message_id_text};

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
/// The JSON Schema type of a whole-number argument.
const SCHEMA_INTEGER_TYPE: &str = "integer";
/// The argument naming the card, spec 3.10.
const CARD_ARGUMENT: &str = "card";
/// The argument naming the handle a new card carries, spec/network-on-one-machine.md decision 10.
const HANDLE_ARGUMENT: &str = "handle";
/// The argument carrying the member's description, spec 3.10.
const DESCRIPTION_ARGUMENT: &str = "description";
/// The argument naming the receiving handles, spec 3.10.
const TO_ARGUMENT: &str = "to";
/// The argument carrying the message body, spec 3.10.
const BODY_ARGUMENT: &str = "body";
/// The argument naming the sequence after which the inbox is read, spec 3.10.
const SINCE_ARGUMENT: &str = "since";

/// What `init` answers under `reach` in a network that names no host, spec/network-on-one-machine.md decision 15.
const REACH_WITHOUT_A_HOST: &str = "this network names no host: only sessions that use the same cards directory here can meet you. To meet others, a person joins their network by its invitation, or gives this one a host; once a host is added, every session that runs here must be started again";

/// Binds the node's endpoint under the card key, the gate key and the relays of the known hosts, as the composition root binds it.
pub type BindEndpoint =
    Arc<dyn Fn(SecretKey, GateKey, Vec<RelayUrl>, MonotonicClock) -> EndpointBinding + Send + Sync>;

/// The network this process serves: where its cards live, and its configuration with the file that keeps it, none where this process alone holds it.
pub struct ServedNetwork {
    pub directories: Directories,
    pub network: Handle,
    pub config: NetworkConfig,
    pub config_path: Option<PathBuf>,
}

impl ServedNetwork {
    /// The command that checks the network.
    #[must_use]
    pub fn doctor_command(&self) -> DoctorCommand {
        DoctorCommand::of(&self.network, &self.directories)
    }
}

/// The side effects the server runs on, initialized by the composition root.
pub struct ServerEffects {
    /// The node's own side effects, handed to the node at init and used by the server to write its own events through `node.report`.
    pub node: NodeEffects,
    /// Binds the node's endpoint at init.
    pub bind_endpoint: BindEndpoint,
    /// Reads the card registry.
    pub registry: Arc<dyn CardRegistryReader + Send + Sync>,
    /// Whether a sidecar's lock is taken, learned by trying it and releasing it at once.
    pub is_card_held: Arc<dyn Fn(&Path) -> bool + Send + Sync>,
    /// Makes the directory a new card is written in, and takes away what the trial of a card made.
    pub card_directories: Arc<dyn TrialFilesystem + Send + Sync>,
    /// Fills the seed of a new card's key from a secure random source.
    pub fill_card_seed: SeedSource,
}

/// Why the cards directory of the network could not be read.
#[derive(Debug)]
pub struct RegistryFailure {
    path: PathBuf,
    source: io::Error,
}

impl RegistryFailure {
    /// The failed read of the network's cards directory.
    fn of(directories: &Directories, network: &Handle, source: io::Error) -> Self {
        Self {
            path: directories.cards_directory(network),
            source,
        }
    }

    /// Whether the user may not list or enter the cards directory or one on the way to it, where a session has no card to take.
    fn is_of_a_closed_directory(&self) -> bool {
        tells_of_a_closed_directory(&self.source)
    }
}

impl fmt::Display for RegistryFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "the card registry at {} could not be read: {}",
            self.path.display(),
            self.source
        )
    }
}

/// Serves the seven tools over the standard streams until the end of standard input or a signal, then says how the session ended.
pub async fn serve(
    standard_input: impl AsyncRead + Unpin + Send + 'static,
    standard_output: impl AsyncWrite + Unpin + Send + 'static,
    signals: mpsc::UnboundedReceiver<ShutdownSignal>,
    served: ServedNetwork,
    effects: ServerEffects,
) -> Exit {
    let session = Arc::new(Session::new(
        Arc::clone(&effects.node.report),
        Arc::clone(&effects.node.monotonic),
    ));
    let (server_input, forwarded_input) = tokio::io::simplex(SERVER_INPUT_BUFFER_BYTES);
    let (input_ended, end_of_input) = oneshot::channel();
    let reporting = Arc::clone(&effects.node.report);
    let forwarding = tokio::spawn(forward_standard_input(
        standard_input,
        forwarded_input,
        input_ended,
        move |failure| reporting(InboxEvent::StandardInputFailed(failure).into()),
    ));
    let recording = tokio::spawn(record_while_unclaimed(
        Arc::clone(&session),
        Arc::clone(&effects.node.monotonic),
        Arc::clone(&effects.node.report),
    ));
    let report = Arc::clone(&effects.node.report);
    let answering = tokio::spawn(answer_until_closed(
        Server::new(Arc::clone(&session), served, effects),
        report,
        server_input,
        standard_output,
    ));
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
    server: Server,
    report: RunRecord,
    input: impl AsyncRead + Unpin + Send + 'static,
    output: impl AsyncWrite + Unpin + Send + 'static,
) {
    match serve_server(server, (input, output)).await {
        Ok(running) => {
            if let Ok(QuitReason::JoinError(failure)) | Err(failure) = running.waiting().await {
                report(InboxEvent::AnsweringFailed(failure).into());
            }
        }
        Err(failure) => report(InboxEvent::HandshakeFailed(Box::new(failure)).into()),
    }
}

/// The handler of the seven tools for the one session of this process.
struct Server {
    session: Arc<Session>,
    init_gate: tokio::sync::Mutex<()>,
    served: Arc<ServedNetwork>,
    effects: ServerEffects,
}

impl Server {
    /// A server whose session has claimed no card yet.
    fn new(session: Arc<Session>, served: ServedNetwork, effects: ServerEffects) -> Self {
        Self {
            session,
            init_gate: tokio::sync::Mutex::const_new(()),
            served: Arc::new(served),
            effects,
        }
    }

    /// The result of the tool called with the arguments, or the error code it fails with, `bad_request` for a name no tool has.
    async fn answer(
        &self,
        tool: Option<ToolName>,
        arguments: JsonObject,
    ) -> Result<ToolResult, ErrorCode> {
        match tool.ok_or(ErrorCode::BadRequest)? {
            ToolName::ListCards => {
                input_of::<NoInput>(arguments)?;
                self.list_cards().await
            }
            ToolName::Init => self.init(input_of(arguments)?).await,
            ToolName::Peers => {
                input_of::<NoInput>(arguments)?;
                let node = self.session.node()?;
                Ok(present_peers(&node.peers(), |card| {
                    node.held_path_kind(card)
                }))
            }
            ToolName::Send => self.send(input_of(arguments)?).await,
            ToolName::Broadcast => self.broadcast(input_of(arguments)?).await,
            ToolName::Inbox => self.inbox(input_of::<InboxInput>(arguments)?.since),
            ToolName::CreateCard => self.create_card(&input_of(arguments)?),
        }
    }

    /// Makes a card in the served network's registry, with a fresh key unless its key file already stands, claiming nothing.
    fn create_card(&self, input: &CreateCardInput) -> Result<ToolResult, ErrorCode> {
        let card = handle_argument(CARD_ARGUMENT, &input.card)?;
        let handle = handle_argument(HANDLE_ARGUMENT, &input.handle)?;
        let public_key = create_card_in_registry(
            &self.served.directories,
            self.effects.card_directories.as_ref(),
            &self.served.network,
            NewCard {
                file_name: &card,
                handle: &handle,
            },
            |seed| (self.effects.fill_card_seed)(seed),
        )
        .map_err(|refusal| ErrorCode::CardNotCreated {
            reason: if refusal.is_of_an_existing_card() {
                format!("{refusal}: to use that card, call `init` with its name, else make one under another name")
            } else {
                self.kept_away_by(&refusal)
                    .map_or_else(|| refusal.to_string(), |kept_away| kept_away.to_string())
            },
        })?;
        Ok(ToolResult::CreatedCard {
            handle: handle.as_str().to_owned(),
            public_key: render_public_key(&public_key),
        })
    }

    /// Sends the body to the one member the input names, by the send algorithm of spec 3.10.
    async fn send(&self, input: SendInput) -> Result<ToolResult, ErrorCode> {
        let node = self.session.node()?;
        let delivery = node.send(&input.to.0, &input.body).await;
        (self.effects.node.report)(InboxEvent::send_answered(&input.to.0, &delivery).into());
        delivery
            .map(|delivery| ToolResult::Sent(SentMessage::of(delivery)))
            .map_err(|undelivered| self.why_undelivered(&node, undelivered))
    }

    /// The code of a message that was not delivered, or, for a handle that is not listed, that no host answers where that is why nobody is.
    fn why_undelivered(&self, node: &Node, undelivered: Undelivered) -> ErrorCode {
        match undelivered.into() {
            ErrorCode::UnknownHandle => self
                .no_host_answers(node)
                .map_or(ErrorCode::UnknownHandle, ErrorCode::NoHostAnswers),
            code => code,
        }
    }

    /// What is told of a network that names a host while none answers and this session has met no member since its start, none in every other state.
    fn no_host_answers(&self, node: &Node) -> Option<NoHostAnswers> {
        (!self.served.config.hosts.is_empty() && node.has_met_nobody_and_no_host_answers()).then(
            || NoHostAnswers {
                doctor: self.doctor_command(),
            },
        )
    }

    /// Sends the body to each member the input names, one result per member.
    async fn broadcast(&self, input: BroadcastInput) -> Result<ToolResult, ErrorCode> {
        let node = self.session.node()?;
        let handles: Vec<String> = input.to.into_iter().map(|recipient| recipient.0).collect();
        let results = node.broadcast(&handles, &input.body).await;
        for result in &results {
            (self.effects.node.report)(
                InboxEvent::send_answered(&result.to, &result.outcome).into(),
            );
        }
        Ok(ToolResult::Broadcast {
            results: results
                .into_iter()
                .map(|result| {
                    BroadcastOutcome::of(result, |undelivered| {
                        self.why_undelivered(&node, undelivered)
                    })
                })
                .collect(),
        })
    }

    /// The inbox frames with seq greater than `since`, with the newest seq.
    fn inbox(&self, since: u64) -> Result<ToolResult, ErrorCode> {
        self.session.node()?;
        let (messages, last_seq) = self.effects.node.inbox.frames_since(since);
        Ok(ToolResult::Inbox { messages, last_seq })
    }

    /// Claims the input's card for this session by the init sequence of spec 3.10 and returns its effective handle, its inbox path and, without a host, whom it can meet, recording once why it did not, whether its checks, a failure or the session stopped it.
    async fn init(&self, input: InitInput) -> Result<ToolResult, ErrorCode> {
        let _one_init_at_a_time = self.init_gate.lock().await;
        self.claim_prepared(input)
            .await
            .and_then(|(name, node, lock)| {
                self.claim(name, node, lock).map_err(InitRefusal::Refused)
            })
            .map_err(|refusal| self.recorded(refusal))
    }

    /// The card name, the started node and the held sidecar lock the session is to claim, by the init sequence of spec 3.10 up to the claim itself.
    async fn claim_prepared(
        &self,
        input: InitInput,
    ) -> Result<(Handle, Node, HeldSidecar), InitRefusal> {
        self.refuse_a_second_claim()?;
        let name: Handle = input
            .card
            .parse()
            .map_err(|_no_card_has_this_name| self.why_no_card_is_found())?;
        let card = self.registry_card(&name)?;
        let usable = card
            .check_usable_on(self.served.network.as_str())
            .map_err(|_unusable| self.card_invalid())?;
        let public = public_with_description(card, input.description.as_deref())?;
        let lock = self.lock_sidecar(&name, usable.public_key).await?;
        let node = self
            .start_node(&lock, usable.requested_handle, public)
            .await?;
        Ok((name, node, lock))
    }

    /// That the session has joined already once it has claimed a card, and the session's refusal while it is stopping.
    fn refuse_a_second_claim(&self) -> Result<(), ErrorCode> {
        self.session.node().map_or_else(
            |refusal| {
                if refusal == ErrorCode::NotClaimed {
                    Ok(())
                } else {
                    Err(refusal)
                }
            },
            |_claimed| Err(ErrorCode::AlreadyJoined),
        )
    }

    /// The registry's card of that name, `card_not_found` when it has none or none can be reached and `card_invalid` when its file is unreadable or no card.
    fn registry_card(&self, name: &Handle) -> Result<Card, ErrorCode> {
        let card_path = self
            .served
            .directories
            .card_file(&self.served.network, name);
        let text = self
            .effects
            .registry
            .read_text(&card_path)
            .map_err(|unread| {
                if unread.kind() == io::ErrorKind::NotFound {
                    self.why_no_card_is_found()
                } else {
                    self.why_the_cards_are_out_of_reach()
                        .unwrap_or_else(|| self.card_invalid())
                }
            })?;
        text.parse().map_err(|_invalid| self.card_invalid())
    }

    /// `card_invalid` for a card of the served network.
    fn card_invalid(&self) -> ErrorCode {
        ErrorCode::CardInvalid {
            doctor: self.doctor_command(),
        }
    }

    /// The command that checks the served network.
    fn doctor_command(&self) -> DoctorCommand {
        self.served.doctor_command()
    }

    /// What `init` answers for a card that is not found: which directory keeps cards from being read or made, or, where none does, that no card has that name.
    fn why_no_card_is_found(&self) -> ErrorCode {
        self.why_the_cards_are_out_of_reach()
            .or_else(|| self.why_the_disk_takes_no_card())
            .unwrap_or(ErrorCode::CardNotFound)
    }

    /// The closed directory that keeps the cards from being read, none where they can be read or fail to for another cause.
    fn why_the_cards_are_out_of_reach(&self) -> Option<ErrorCode> {
        card_files_in(
            &self.served.directories,
            &self.served.network,
            self.effects.registry.as_ref(),
        )
        .err()
        .filter(RegistryFailure::is_of_a_closed_directory)
        .map(|closed| {
            ErrorCode::CardsOutOfReach(self.cards_kept_away(
                closed.to_string(),
                &closed.path,
                &closed.source,
            ))
        })
    }

    /// The cards kept away by the failure to make one, none where no directory's disk or modes are at fault.
    fn kept_away_by(&self, failure: &CardFailure) -> Option<CardsKeptAway> {
        let (directory, source) = failure.directory_that_takes_no_card()?;
        Some(self.cards_kept_away(failure.to_string(), directory, source))
    }

    /// The cards kept away for the reason, which names the directory and what the system said of it.
    fn cards_kept_away(
        &self,
        reason: String,
        directory: &Path,
        source: &io::Error,
    ) -> CardsKeptAway {
        CardsKeptAway {
            reason,
            in_the_way: InTheWay::of(directory, source, self.effects.registry.as_ref()),
            elsewhere: self.served.directories.have_cards_elsewhere(),
        }
    }

    /// The directory that keeps a card from being made, none where one can be made or none is tried, or where the directory is refused as one not private to the user.
    fn why_the_disk_takes_no_card(&self) -> Option<ErrorCode> {
        trial_of_a_card(
            &self.served.directories,
            self.effects.card_directories.as_ref(),
            &self.served.network,
            |seed| (self.effects.fill_card_seed)(seed),
        )?
        .err()
        .and_then(|failure| self.kept_away_by(&failure))
        .map(ErrorCode::CardsOutOfReach)
    }

    /// Validates the card's sidecar and takes its lock within the lock retry window, pausing between tries on the node's monotonic clock.
    async fn lock_sidecar(
        &self,
        name: &Handle,
        public_key: PublicKey,
    ) -> Result<HeldSidecar, InitRefusal> {
        let sidecar_path = self
            .served
            .directories
            .card_sidecar_file(&self.served.network, name);
        sidecar::claim(
            &sidecar_path,
            public_key.as_bytes(),
            &*self.effects.node.monotonic,
        )
        .await
        .map_err(|refusal| InitRefusal::Refused(claim_refusal(self.doctor_command(), &refusal)))
    }

    /// Builds the endpoint under the card key, starts the node on it, and returns once its effective handle is assigned.
    async fn start_node(
        &self,
        lock: &HeldSidecar,
        requested_handle: AnnouncedHandle,
        public: Vec<u8>,
    ) -> Result<Node, InitRefusal> {
        let network = Network::new(self.served.config.clone(), self.served.config_path.clone())
            .map_err(|refused| ClaimFailure::NetworkRefused(self.doctor_command(), refused))?;
        let endpoint = (self.effects.bind_endpoint)(
            lock.secret_key().clone(),
            *network.keys().gate_key(),
            known_host_relays(&self.served.config),
            Arc::clone(&self.effects.node.monotonic),
        )
        .await
        .map_err(|unbound| ClaimFailure::EndpointUnbound(self.doctor_command(), unbound))?;
        let identity = Identity {
            card_key: lock.secret_key().clone(),
            requested_handle,
            public,
        };
        Node::start(endpoint, identity, network, self.effects.node.clone())
            .await
            .map_err(|not_started| {
                ClaimFailure::NodeNotStarted(self.doctor_command(), not_started).into()
            })
    }

    /// Writes the failure to the run record and returns the error code the tool answers with.
    fn recorded(&self, failure: impl AnsweredFailure) -> ErrorCode {
        let answered = failure.answered_code();
        (self.effects.node.report)(failure.into());
        answered
    }

    /// Hands the card, the node and the lock to the session, which alone holds what the claim names.
    fn claim(&self, card: Handle, node: Node, lock: HeldSidecar) -> Result<ToolResult, ErrorCode> {
        let node = self.session.claim(card, node, lock)?;
        Ok(ToolResult::Claimed {
            handle: node.own_handle().as_str().to_owned(),
            inbox_path: self.effects.node.inbox.path().to_owned(),
            reach: self.reach_of(&node),
        })
    }

    /// Whom the session can meet, told where its network names no host or none answers yet, and none where nothing keeps it from the others.
    fn reach_of(&self, node: &Node) -> Option<String> {
        if self.served.config.hosts.is_empty() {
            return Some(REACH_WITHOUT_A_HOST.to_owned());
        }
        self.no_host_answers(node)
            .map(|no_host_answers| no_host_answers.to_string())
    }

    /// Every card of the registry in name order, each with whether its sidecar lock is taken, read off the runtime's threads.
    async fn list_cards(&self) -> Result<ToolResult, ErrorCode> {
        let served = Arc::clone(&self.served);
        let registry = Arc::clone(&self.effects.registry);
        let is_card_held = Arc::clone(&self.effects.is_card_held);
        let claimed = self.session.claimed_card().map(|claimed| claimed.card);
        let listing = tokio::task::spawn_blocking(move || {
            listed_cards(
                &served.directories,
                &served.network,
                registry.as_ref(),
                is_card_held.as_ref(),
                claimed.as_ref(),
            )
        })
        .await;
        match listing {
            Ok(Ok(cards)) => Ok(ToolResult::Cards { cards }),
            Ok(Err(closed)) if closed.is_of_a_closed_directory() => {
                (self.effects.node.report)(InboxEvent::CardsOutOfReach(closed).into());
                Ok(ToolResult::Cards { cards: Vec::new() })
            }
            Ok(Err(unreadable)) => Err(self.recorded(ListCardsFailure::RegistryUnreadable(
                self.doctor_command(),
                unreadable,
            ))),
            Err(failure) => {
                Err(self.recorded(ListCardsFailure::TaskFailed(self.doctor_command(), failure)))
            }
        }
    }

    /// The caller as this session knows it now.
    fn you(&self) -> You {
        self.session
            .claimed_card()
            .map_or(You::Unclaimed, |claimed| You::Claimed {
                card: claimed.card,
                handle: claimed.handle,
            })
    }

    /// The envelope that carries the outcome and names the caller.
    fn envelope_of(
        &self,
        outcome: Result<ToolResult, ErrorCode>,
    ) -> Result<Envelope, serde_json::Error> {
        let you = self.you();
        Ok(match outcome {
            Ok(result) => Envelope::Success {
                you,
                result: serde_json::to_value(result)?,
            },
            Err(error) => Envelope::Failure { you, error },
        })
    }
}

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(SERVER_NAME, env!("CARGO_PKG_VERSION")))
            .with_instructions(instructions())
    }

    fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<ListToolsResult, ErrorData>> + MaybeSendFuture + '_ {
        let doctor = self.doctor_command();
        std::future::ready(Ok(ListToolsResult::with_all_items(
            ToolName::ALL.map(|tool| tool.tool(&doctor)).to_vec(),
        )))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let tool = ToolName::named(&request.name);
        let outcome = self
            .answer(tool, request.arguments.unwrap_or_default())
            .await;
        (self.effects.node.report)(InboxEvent::tool_answered(tool, &outcome).into());
        let envelope = self
            .envelope_of(outcome)
            .map_err(|error| unserializable(&error))?;
        tool_result(&envelope).map(CallToolResponse::from)
    }
}

/// The span the description of the peers tool calls an hour.
const HOUR_MS: u64 = 3_600_000;
const _: () = assert!(
    GONE_ENTRY_RETENTION_MS == HOUR_MS,
    "the description of the peers tool says that a member that left is listed for an hour"
);

/// What `initialize` tells an agent, as decision 1 of spec/member-wishes.md words it, its first paragraph as decision 11 of spec/network-on-one-machine.md does.
fn instructions() -> String {
    format!(
        concat!(
            "estafette carries text messages between agents, each in a session of its own, here or elsewhere. To take part you need a card, your identity. `list_cards` shows the cards kept here. If you were given a name, it is your card: take the card of that name, or make it with `create_card`, the same name as card and handle. If you were given none, take a card that you know is yours and that is not held, or make one. Never take `operator`, which belongs to `estafette test-send`. Then call `init` with the card's name.\n\n",
            "Think of a telephone without an answering machine: a message arrives only while both members are present, and nothing waits for a member who is away. When a send fails, nobody has kept the message but you; send it again once `peers` shows that member as `online`. When the answer says that it may have the message, ask whether it came, or say that yours may be a repeat.\n\n",
            "`inbox` returns what this server has been handed for you since `init`, the last {kept_messages} messages. They are gone when the server stops. A reconnect starts a new server, which has not joined: call `init` again with the same card. In Claude Code with the estafette plugin, messages appear by themselves; anywhere else, call `inbox` to see them. A send with `attached: false` was delivered too, but its receiver may see it only when it calls `inbox`. A message from `operator` comes from `estafette test-send`, which leaves at once, so an answer to it fails."
        ),
        kept_messages = INBOX_BUFFER_CAPACITY,
    )
}

/// The tool result of spec 3.10: the envelope as text and as structured content, an error exactly when the envelope is not ok.
fn tool_result(envelope: &Envelope) -> Result<CallToolResult, ErrorData> {
    let structured = serde_json::to_value(envelope).map_err(|error| unserializable(&error))?;
    Ok(match envelope {
        Envelope::Success { .. } => CallToolResult::structured(structured),
        Envelope::Failure { .. } => CallToolResult::structured_error(structured),
    })
}

/// The library's internal error for a result that cannot be rendered as JSON.
fn unserializable(error: &serde_json::Error) -> ErrorData {
    ErrorData::internal_error(error.to_string(), None)
}

/// Every card of the registry in name order, held without a try for the card this session claimed and by the probe otherwise.
fn listed_cards(
    directories: &Directories,
    network: &Handle,
    registry: &(dyn CardRegistryReader + Send + Sync),
    is_card_held: &(dyn Fn(&Path) -> bool + Send + Sync),
    claimed: Option<&Handle>,
) -> Result<Vec<ListedCard>, RegistryFailure> {
    let mut cards: Vec<ListedCard> = registry_cards(directories, network, registry)?
        .into_iter()
        .map(|(name, usable)| ListedCard {
            held: claimed == Some(&name)
                || is_card_held(&directories.card_sidecar_file(network, &name)),
            name: name.as_str().to_owned(),
            handle: usable.requested_handle.as_str().to_owned(),
        })
        .collect();
    cards.sort_by(|first, second| first.name.cmp(&second.name));
    Ok(cards)
}

/// The cards of the network's registry whose name and text are valid, none when its directory does not exist, a failure when it cannot be read.
fn registry_cards(
    directories: &Directories,
    network: &Handle,
    registry: &(dyn CardRegistryReader + Send + Sync),
) -> Result<Vec<(Handle, UsableCard)>, RegistryFailure> {
    Ok(card_files_in(directories, network, registry)?
        .iter()
        .filter_map(|path| registry_card_at(registry, path, network.as_str()))
        .collect())
}

/// The card files of the network's registry, none when its directory does not exist, a failure when it cannot be read.
fn card_files_in(
    directories: &Directories,
    network: &Handle,
    registry: &(dyn CardRegistryReader + Send + Sync),
) -> Result<Vec<PathBuf>, RegistryFailure> {
    card_files_of(registry, directories, network)
        .map_err(|source| RegistryFailure::of(directories, network, source))
}

/// The key of every card of the network's registry whose name and text are valid, none where the user may not enter a directory on the way to them.
///
/// # Errors
/// `RegistryFailure` when the registry's directory exists and cannot be read.
pub fn registry_keys(
    directories: &Directories,
    network: &Handle,
    registry: &(dyn CardRegistryReader + Send + Sync),
) -> Result<Vec<PublicKey>, RegistryFailure> {
    let cards = match registry_cards(directories, network, registry) {
        Err(_) if is_out_of_reach(&directories.cards_directory(network), registry) => Vec::new(),
        read => read?,
    };
    Ok(cards
        .into_iter()
        .map(|(_name, usable)| usable.public_key)
        .collect())
}

/// What the card in the file holds, with the card's name, when the file's stem is a card name and its text is a card usable on the network.
fn registry_card_at(
    registry: &(dyn CardRegistryReader + Send + Sync),
    path: &Path,
    network: &str,
) -> Option<(Handle, UsableCard)> {
    let name = path.file_stem()?.to_str()?.parse().ok()?;
    let card: Card = registry.read_text(path).ok()?.parse().ok()?;
    let usable = card.check_usable_on(network).ok()?;
    Some((name, usable))
}

/// The relays of the configuration's hosts, which the endpoint's relay map starts from (spec 3.8).
fn known_host_relays(config: &NetworkConfig) -> Vec<RelayUrl> {
    config
        .hosts
        .iter()
        .filter_map(|host| host_relay_url(&host.relay))
        .collect()
}

/// The tool's arguments read as its input, `bad_request` when they do not match its schema.
fn input_of<Input: DeserializeOwned>(arguments: JsonObject) -> Result<Input, ErrorCode> {
    serde_json::from_value(Value::Object(arguments)).map_err(|_mismatch| ErrorCode::BadRequest)
}

/// The argument's value as a handle, refused in the words of the command line when it is none, which show no value that may hold a secret.
fn handle_argument(argument: &'static str, value: &str) -> Result<Handle, ErrorCode> {
    value.parse().map_err(|rule| ErrorCode::ArgumentNotAHandle {
        argument,
        value: shown_in_a_refusal(value).to_owned(),
        rule,
    })
}

/// The card's public mapping as the bytes Presence carries, with the description under `public.description`, refused as too long past the cap.
fn public_with_description(card: Card, description: Option<&str>) -> Result<Vec<u8>, ErrorCode> {
    match description {
        None => Ok(card.public_json()),
        Some(description) => card
            .with_description(description)
            .map(|described| described.public_json())
            .map_err(|_over_cap| ErrorCode::DescriptionTooLong),
    }
}

/// The error code of a sidecar that could not be claimed: `card_held` for a lock still taken, `sidecar_invalid` for anything else.
fn claim_refusal(doctor: DoctorCommand, refusal: &SidecarError) -> ErrorCode {
    match refusal {
        SidecarError::CardHeld => ErrorCode::CardHeld,
        SidecarError::Invalid(_) | SidecarError::Io(_) => ErrorCode::SidecarInvalid { doctor },
    }
}

/// The arguments of a tool that takes none.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoInput {}

/// The arguments of `init`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InitInput {
    card: String,
    description: Option<String>,
}

/// The arguments of `create_card`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateCardInput {
    card: String,
    handle: String,
}

/// The arguments of `send`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SendInput {
    to: Recipient,
    body: String,
}

/// The arguments of `broadcast`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BroadcastInput {
    to: Vec<Recipient>,
    body: String,
}

/// A `to` handle no longer than any local name of spec 3.1.
#[derive(Deserialize)]
#[serde(try_from = "String")]
struct Recipient(String);

impl TryFrom<String> for Recipient {
    type Error = RecipientTooLong;

    fn try_from(handle: String) -> Result<Self, RecipientTooLong> {
        if handle.chars().count() > MAX_LOCAL_LENGTH {
            Err(RecipientTooLong)
        } else {
            Ok(Self(handle))
        }
    }
}

/// The refusal of a `to` longer than any local name, read as `bad_request`.
#[derive(Debug)]
struct RecipientTooLong;

impl fmt::Display for RecipientTooLong {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "a handle is at most {MAX_LOCAL_LENGTH} characters"
        )
    }
}

/// The arguments of `inbox`, reading from the first frame when `since` is absent.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InboxInput {
    #[serde(default)]
    since: u64,
}

/// What a tool returns inside a successful envelope.
#[derive(Serialize)]
#[serde(untagged)]
enum ToolResult {
    Cards {
        cards: Vec<ListedCard>,
    },
    Claimed {
        handle: String,
        inbox_path: PathBuf,
        #[serde(skip_serializing_if = "Option::is_none")]
        reach: Option<String>,
    },
    Peers {
        peers: Vec<PresentPeer>,
    },
    Sent(SentMessage),
    Broadcast {
        results: Vec<BroadcastOutcome>,
    },
    Inbox {
        messages: Vec<InboxFrame>,
        last_seq: u64,
    },
    CreatedCard {
        handle: String,
        public_key: String,
    },
}

/// A card as `list_cards` lists it.
#[derive(Serialize)]
struct ListedCard {
    name: String,
    handle: String,
    held: bool,
}

/// A peer as the peers tool lists it.
#[derive(Serialize)]
struct PresentPeer {
    handle: String,
    status: &'static str,
    attached: bool,
    public: JsonObject,
    last_seen: u64,
    path: Option<&'static str>,
}

impl PresentPeer {
    /// The peer as the peers tool lists it, with an empty `public` until a valid mapping arrives.
    fn of(peer: &Peer, path_kind: Option<LocationKind>) -> Self {
        Self {
            handle: peer.effective_handle.as_str().to_owned(),
            status: peer.status.wire_word(),
            attached: peer.attached,
            public: peer
                .public
                .as_deref()
                .and_then(|bytes| serde_json::from_slice(bytes).ok())
                .unwrap_or_default(),
            last_seen: peer.last_seen,
            path: path_kind.and_then(listed_path),
        }
    }
}

/// The result of a message the recipient acknowledged.
#[derive(Serialize)]
struct SentMessage {
    id: String,
    delivered: bool,
    attached: bool,
}

impl SentMessage {
    /// The send result of a delivered message.
    fn of(delivery: Delivery) -> Self {
        Self {
            id: message_id_text(delivery.id),
            delivered: true,
            attached: delivery.attached,
        }
    }
}

/// Why init claimed no card: a refusal answered with its code, or a failure recorded under its own event.
enum InitRefusal {
    Refused(ErrorCode),
    Failed(Box<ClaimFailure>),
}

impl From<ErrorCode> for InitRefusal {
    fn from(code: ErrorCode) -> Self {
        Self::Refused(code)
    }
}

impl From<ClaimFailure> for InitRefusal {
    fn from(failure: ClaimFailure) -> Self {
        Self::Failed(Box::new(failure))
    }
}

impl AnsweredFailure for InitRefusal {
    fn answered_code(&self) -> ErrorCode {
        match self {
            Self::Refused(code) => code.clone(),
            Self::Failed(failure) => failure.answered_code(),
        }
    }
}

impl From<InitRefusal> for Event {
    fn from(refusal: InitRefusal) -> Self {
        match refusal {
            InitRefusal::Refused(code) => ProcessEvent::ClaimRefused { code }.into(),
            InitRefusal::Failed(failure) => (*failure).into(),
        }
    }
}

/// One member's result in a broadcast.
#[derive(Serialize)]
#[serde(untagged)]
enum BroadcastOutcome {
    Delivered {
        to: String,
        #[serde(flatten)]
        sent: SentMessage,
    },
    Failed {
        to: String,
        delivered: bool,
        error: ErrorCode,
    },
}

impl BroadcastOutcome {
    /// The broadcast result of one recipient, with the code the function gives a message that was not delivered.
    fn of(result: BroadcastResult, why_undelivered: impl FnOnce(Undelivered) -> ErrorCode) -> Self {
        match result.outcome {
            Ok(delivery) => Self::Delivered {
                to: result.to,
                sent: SentMessage::of(delivery),
            },
            Err(undelivered) => Self::Failed {
                to: shown_recipient(result.to),
                delivered: false,
                error: why_undelivered(undelivered),
            },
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

/// The word the peers tool lists a path kind by, none for a kind it does not tell.
const fn listed_path(kind: LocationKind) -> Option<&'static str> {
    match kind {
        LocationKind::Direct | LocationKind::Relay => Some(kind.word()),
        LocationKind::Other => None,
    }
}

/// The peers result listing every other member this node knows, with the path to each as read now.
fn present_peers(
    peers: &[Peer],
    path_kind_of: impl Fn(&WirePublicKey) -> Option<LocationKind>,
) -> ToolResult {
    ToolResult::Peers {
        peers: peers
            .iter()
            .map(|peer| PresentPeer::of(peer, path_kind_of(&peer.card)))
            .collect(),
    }
}

/// Declares the tool enum and the list of every tool from one list of tool names.
macro_rules! declared_tools {
    ($($tool:ident),+ $(,)?) => {
        /// The six tools of spec 3.10 (D28) and `create_card` of spec/network-on-one-machine.md decision 10, the same before and after init.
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

declared_tools!(ListCards, Init, Peers, Send, Broadcast, Inbox, CreateCard);

impl ToolName {
    /// The tool a client calls by this name, if any.
    fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tool| tool.name() == name)
    }

    /// The name a client calls the tool by.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::ListCards => "list_cards",
            Self::Init => "init",
            Self::Peers => "peers",
            Self::Send => "send",
            Self::Broadcast => "broadcast",
            Self::Inbox => "inbox",
            Self::CreateCard => "create_card",
        }
    }

    /// The description given to the harness of a server whose network that command checks, exactly as spec 3.10 words it, or decisions 3 and 4 of spec/member-wishes.md and decisions 10, 11 and 15 of spec/network-on-one-machine.md where they replace it.
    fn description(self, doctor: &DoctorCommand) -> Cow<'static, str> {
        match self {
            Self::ListCards => Cow::Borrowed(
                "List the identity cards kept here and whether each is in use. If the list is empty, create one with create_card.",
            ),
            Self::Init => Cow::Borrowed(
                "Claim one card for this session. Returns the handle you must use. Call it once for each start of this server. Where the answer holds `reach`, something keeps some or all others from meeting you: `reach` says what, and what a person can do.",
            ),
            Self::Peers => Cow::Owned(format!(
                "List the members this session knows, with their handles and descriptions. Only one with status `online` is known to be present; one that is `unreachable` could not be reached last time, and one that is `gone` has left. A member's path is direct, or relay when messages to it pass through a relay; it is null until you have a connection to that member, which a send opens. An empty list means that nobody has been reached yet, or nobody for an hour; if others have joined, {doctor} in a shell tells why."
            )),
            Self::Send => Cow::Borrowed(
                "Send a text message to one member who is present, by handle. Returns whether it was delivered; nothing waits for a member who is away.",
            ),
            Self::Broadcast => Cow::Borrowed(
                "Send one text message to several members by handle. Returns one result per member.",
            ),
            Self::Inbox => Cow::Borrowed(
                "Read the messages handed to you since `init`. They do not outlive this server. Use `since` to read only newer ones.",
            ),
            Self::CreateCard => Cow::Borrowed(
                "Create an identity card here, with the handle others will see. Then call init with it.",
            ),
        }
    }

    /// The JSON schema of the tool's arguments, refusing every key it does not name.
    fn input_schema(self) -> JsonObject {
        let text = || typed(SCHEMA_STRING_TYPE, Vec::new());
        let recipient = || {
            typed(
                SCHEMA_STRING_TYPE,
                vec![(SCHEMA_MAX_LENGTH_KEY, Value::from(MAX_LOCAL_LENGTH))],
            )
        };
        match self {
            Self::ListCards | Self::Peers => object_schema(Vec::new(), &[]),
            Self::Init => object_schema(
                vec![(CARD_ARGUMENT, text()), (DESCRIPTION_ARGUMENT, text())],
                &[CARD_ARGUMENT],
            ),
            Self::CreateCard => object_schema(
                vec![(CARD_ARGUMENT, text()), (HANDLE_ARGUMENT, text())],
                &[CARD_ARGUMENT, HANDLE_ARGUMENT],
            ),
            Self::Send => object_schema(
                vec![(TO_ARGUMENT, recipient()), (BODY_ARGUMENT, text())],
                &[TO_ARGUMENT, BODY_ARGUMENT],
            ),
            Self::Broadcast => object_schema(
                vec![
                    (
                        TO_ARGUMENT,
                        typed(SCHEMA_ARRAY_TYPE, vec![(SCHEMA_ITEMS_KEY, recipient())]),
                    ),
                    (BODY_ARGUMENT, text()),
                ],
                &[TO_ARGUMENT, BODY_ARGUMENT],
            ),
            Self::Inbox => object_schema(
                vec![(
                    SINCE_ARGUMENT,
                    typed(
                        SCHEMA_INTEGER_TYPE,
                        vec![(SCHEMA_MINIMUM_KEY, Value::from(0))],
                    ),
                )],
                &[],
            ),
        }
    }

    /// The tool as the tool list of a server whose network that command checks advertises it.
    fn tool(self, doctor: &DoctorCommand) -> Tool {
        Tool::new(self.name(), self.description(doctor), self.input_schema())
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
mod tests {
    use std::collections::BTreeSet;
    use std::convert::Infallible;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use std::time::Instant;

    use crate::net::endpoint::NodeEndpoint;
    use serde_json::{Value, json};
    use tokio::io::{
        AsyncBufReadExt, AsyncWriteExt, BufReader, ReadHalf, SimplexStream, WriteHalf,
    };
    use tokio::task::JoinHandle;

    use super::*;
    use crate::card::tests::SPEC_PUBLIC_CAP_BYTES;
    use crate::clock::{MonotonicTime, RuntimeClock};
    use crate::config::{Host, HostOrigin};
    use crate::crypto::{NetworkKeys, NetworkSecret};
    use crate::dirs::scratch::scratch_environment;
    use crate::dirs::{CardsDirectoryOverride, DirectoryFilesystem, OperatingSystemFilesystem};
    use crate::event::Event;
    use crate::inbox::socket::{InboxSocket, ProcessTable};
    use crate::keys::render_public_key;
    use crate::net::direct::tests::{
        INTERVAL_MOMENT, MOMENT, REQUEST_SENT, SPEC_STATE_SNAPSHOT_INTERVAL,
        counters_snapshot_one_interval_on, was_taken_at,
    };
    use crate::net::endpoint::DIRECT_ALPN;
    use crate::net::gossip::tests::SPEC_JOIN_TIMEOUT;
    use crate::net::placement::{ChosenPlacement, EndpointPlacement};
    use crate::payload::{ZERO_MAC, open_request, seal_request, seal_response};
    use crate::seeded_draws::Draws;
    use crate::sidecar;
    use crate::test_clocks::StandingClock;
    use crate::test_relays::every_relay_answers;
    use crate::test_waits::{
        OrFailTheTest, RecordedEvent, answered_within, found_within, record_dropping_every_event,
        recorded_events, recorded_until, wall_clock_ms,
    };
    use crate::trace::Clock;
    use crate::udp_port_for_one_test::udp_port_for_one_test;
    use crate::wire::{self, Request, Response, WIRE_LIMIT_BYTES};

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
    const SPEC_TOOL_COUNT: usize = 7;
    const SPEC_LOCAL_HANDLE_MAX_CHARACTERS: usize = 74;
    const METHOD_NOT_FOUND_CODE: i64 = -32601;
    const UNREACHABLE_RELAY: &str = "https://relay.estafette.invalid/";
    const BOB_DESCRIPTION: &str = "reviews the parser";
    const MESSAGE_BODY: &str = "the parser review is ready";
    const PEER_LISTED_WITHIN: Duration = Duration::from_millis(3000);
    const PATH_LISTED_WITHIN: Duration = Duration::from_secs(5);
    const AMY_SEED: u8 = 51;
    const BOB_SEED: u8 = 52;
    const ZED_SEED: u8 = 53;
    const CAL_SEED: u8 = 54;
    const DEE_SEED: u8 = 55;
    const MADE_CARD_SEED: u8 = 56;
    const FIRST_HOST_SEED: u8 = 61;
    const SECOND_HOST_SEED: u8 = 62;
    const THIRD_HOST_SEED: u8 = 63;
    const FIRST_HOST_RELAY: &str = "https://relay.first.invalid/";
    const PLAIN_HTTP_HOST_RELAY: &str = "http://relay.plain.invalid/";
    const THIRD_HOST_RELAY: &str = "https://relay.third.invalid/";
    const LOOSE_SIDECAR_MODE: u32 = 0o644;
    const UNREADABLE_SIDECAR_MODE: u32 = 0o000;
    const INIT_SLACK_PAST_THE_JOIN_TIMEOUT: Duration = Duration::from_millis(3000);
    const NODE_TESTS_AT_ONCE: usize = 1;
    const WAKE_ASKED_WITHIN: Duration = Duration::from_secs(10);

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

        /// Moves the clock to the deadline a waiter asked it to wake that waiter at, a span past a reading it gave, failing by the wait's name when none asks within the wait.
        async fn moved_to_the_wake_asked_a_span_past_a_reading(&self, wait: &str, span: Duration) {
            let mut asks = self.asks.subscribe();
            answered_within(
                WAKE_ASKED_WITHIN,
                &format!("wake asked of the clock for {wait} a span of {span:?} past a reading"),
                asks.wait_for(|()| self.deadline_a_span_past_a_reading(span).is_some()),
            )
            .await
            .or_fail_the_test()
            .expect("the clock holds the sender of its asks");
            let deadline = self
                .deadline_a_span_past_a_reading(span)
                .expect("the wake stays asked");
            self.standing
                .move_forward(deadline.saturating_duration_since(self.standing.now()));
        }

        /// Drives the clock through every wait the two inits make on it, each by name, and fails the test naming any wake asked of the clock after the winner's join timeout.
        async fn moved_through_the_waits_of_the_two_inits(&self) -> Infallible {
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
    }

    static NODE_TEST_SLOTS: tokio::sync::Semaphore =
        tokio::sync::Semaphore::const_new(NODE_TESTS_AT_ONCE);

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

        fn create_card(&self, name: &str, handle: &str, seed: u8) {
            let directories = self.directories();
            OperatingSystemFilesystem::of_this_process()
                .unwrap()
                .create_private_directory(&directories.cards_directory(&NETWORK.parse().unwrap()))
                .unwrap();
            sidecar::create_card(
                &directories.card_file(&NETWORK.parse().unwrap(), &name.parse().unwrap()),
                &directories.card_sidecar_file(&NETWORK.parse().unwrap(), &name.parse().unwrap()),
                &handle.parse().unwrap(),
                [seed; KEY_BYTES],
            )
            .unwrap();
        }

        fn write_card_text(&self, name: &str, text: &str) {
            fs::write(
                self.directories()
                    .card_file(&NETWORK.parse().unwrap(), &name.parse().unwrap()),
                text,
            )
            .unwrap();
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

    fn bind_alone() -> BindEndpoint {
        bind_alone_placed(EndpointPlacement::default())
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
        is_card_held: Arc<dyn Fn(&Path) -> bool + Send + Sync>,
        monotonic: MonotonicClock,
        clock: Clock,
    }

    impl ServerPlan {
        fn alone(process_id: u32) -> Self {
            Self {
                process_id,
                config: network_config(Vec::new()),
                bind_endpoint: bind_alone(),
                report: record_dropping_every_event(),
                is_card_held: Arc::new(|sidecar_path: &Path| {
                    sidecar::is_held(sidecar_path).is_ok_and(|held| held)
                }),
                monotonic: Arc::new(RuntimeClock),
                clock: Arc::new(wall_clock_ms),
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
                bind_endpoint: bind_meeting(meeting, record_dropping_every_event()),
                report: record_dropping_every_event(),
                is_card_held: Arc::new(|sidecar_path: &Path| {
                    sidecar::is_held(sidecar_path).is_ok_and(|held| held)
                }),
                monotonic: Arc::new(RuntimeClock),
                clock: Arc::new(wall_clock_ms),
            }
        }
    }

    struct Meeting {
        addresses: std::sync::Mutex<Vec<iroh::EndpointAddr>>,
        everyone_bound: tokio::sync::Barrier,
    }

    impl Meeting {
        fn of(members: usize) -> Arc<Self> {
            Arc::new(Self {
                addresses: std::sync::Mutex::new(Vec::new()),
                everyone_bound: tokio::sync::Barrier::new(members),
            })
        }
    }

    /// Binds each server of the meeting to the others, its transport events handed to the record.
    fn bind_meeting(meeting: &Arc<Meeting>, transport_record: RunRecord) -> BindEndpoint {
        let meeting = Arc::clone(meeting);
        Arc::new(move |card_key, gate_key, _relays, monotonic| {
            let meeting = Arc::clone(&meeting);
            let transport_record = Arc::clone(&transport_record);
            Box::pin(async move {
                let endpoint = NodeEndpoint::bind(
                    card_key,
                    gate_key,
                    crate::net::way_to_relays::WayOut::default(),
                    |nonce: &mut [u8; KEY_BYTES]| *nonce = [GATE_NONCE_BYTE; KEY_BYTES],
                    |_closing| {},
                    crate::net::direct::HeldConnections::new(
                        monotonic,
                        crate::net::endpoint::TransportRecord::new(
                            transport_record,
                            crate::net::direct::tests::test_salt(),
                        ),
                    ),
                    EndpointPlacement::default(),
                )
                .await?;
                meeting
                    .addresses
                    .lock()
                    .unwrap()
                    .push(endpoint.endpoint().addr());
                meeting.everyone_bound.wait().await;
                let others = meeting.addresses.lock().unwrap().clone();
                for address in others {
                    if address.id != endpoint.endpoint().id() {
                        endpoint.replace_address(address);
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
        machine.create_card("amy-card", "amy", AMY_SEED);
        machine.create_card("bob-card", "bob", BOB_SEED);
        let meeting = Meeting::of(2);
        let mut amy = start_server(
            machine,
            ServerPlan {
                report: Arc::clone(&amy_record),
                bind_endpoint: bind_meeting(&meeting, amy_record),
                clock: amy_clock,
                ..ServerPlan::meeting(FIRST_PROCESS_ID, BOB_SEED, &meeting)
            },
        );
        let mut bob = start_server(
            machine,
            ServerPlan::meeting(SECOND_PROCESS_ID, AMY_SEED, &meeting),
        );
        amy.initialize().await;
        bob.initialize().await;
        let (amy_claim, bob_claim) = tokio::join!(
            amy.envelope("init", json!({ "card": "amy-card" })),
            bob.envelope(
                "init",
                json!({ "card": "bob-card", "description": BOB_DESCRIPTION })
            ),
        );
        assert_eq!(amy_claim["ok"], json!(true), "{amy_claim}");
        assert_eq!(bob_claim["ok"], json!(true), "{bob_claim}");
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

    fn start_server(machine: &Machine, plan: ServerPlan) -> Client {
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
        let served = ServedNetwork {
            config_path: Some(
                machine
                    .root
                    .join(format!("{}-network.toml", plan.process_id)),
            ),
            directories,
            network: NETWORK.parse().unwrap(),
            config: plan.config,
        };
        let effects = ServerEffects {
            node: NodeEffects {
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
                probe_relay: every_relay_answers(),
                read_registry_keys: None,
                doctor: crate::errors::tests::doctor_of_the_default_cards(NETWORK),
            },
            bind_endpoint: plan.bind_endpoint,
            registry: Arc::new(OperatingSystemFilesystem::of_this_process().unwrap()),
            is_card_held: plan.is_card_held,
            card_directories: Arc::new(OperatingSystemFilesystem::of_this_process().unwrap()),
            fill_card_seed: Arc::new(|seed| seed.fill(MADE_CARD_SEED)),
        };
        let (server_input, to_server) = tokio::io::simplex(PIPE_BYTES);
        let (from_server, server_output) = tokio::io::simplex(PIPE_BYTES);
        let (signals, signals_received) = mpsc::unbounded_channel();
        let exit = tokio::spawn(serve(
            server_input,
            server_output,
            signals_received,
            served,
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

        async fn envelopes_of_calls_at_once(&mut self, calls: &[(&str, Value)]) -> Vec<Value> {
            let first_id = self.next_id;
            for (tool, arguments) in calls {
                let id = self.next_id;
                self.next_id = self.next_id.checked_add(1).unwrap();
                self.write_message(&json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "method": "tools/call",
                    "params": { "name": tool, "arguments": arguments }
                }))
                .await;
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
                answered.insert(
                    message["id"].as_u64().unwrap(),
                    message["result"]["structuredContent"].clone(),
                );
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

        async fn envelope(&mut self, tool: &str, arguments: Value) -> Value {
            self.call(tool, arguments).await["structuredContent"].clone()
        }

        async fn peer_listed_within(&mut self, handle: &str, within: Duration) -> Value {
            let mut listed = Value::Null;
            let awaited = format!("{handle} listed as a peer");
            let found = found_within(within, &awaited, async || {
                listed = self.envelope("peers", json!({})).await;
                listed["result"]["peers"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|peer| peer["handle"] == handle)
                    .cloned()
            })
            .await;
            found.unwrap_or_else(|missed| panic!("{missed}; last listed: {listed}"))
        }

        /// The first answer of `peers` that lists a path to its one peer, each asked right after a delivered send to the handle.
        async fn peers_listed_with_a_path_after_a_send(&mut self, handle: &str) -> Value {
            let mut listed = Value::Null;
            let awaited = format!("a path to {handle} listed after a send");
            let found = found_within(PATH_LISTED_WITHIN, &awaited, async || {
                let sent = self
                    .envelope("send", json!({ "to": handle, "body": MESSAGE_BODY }))
                    .await;
                assert_eq!(sent["ok"], json!(true), "{sent}");
                listed = self.envelope("peers", json!({})).await;
                listed["result"]["peers"][0]["path"]
                    .is_string()
                    .then(|| listed.clone())
            })
            .await;
            found.unwrap_or_else(|missed| panic!("{missed}; last listed: {listed}"))
        }
    }

    fn unclaimed() -> Value {
        json!({ "card": null, "handle": null, "status": "unclaimed" })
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

        client.envelope("list_cards", json!({})).await;
        client.envelope("peers", json!({})).await;
        client.envelope("inbox", json!({ "since": -1 })).await;
        client.envelope("rename_card", json!({})).await;

        assert_eq!(
            recorded_so_far(&mut recorded),
            vec![
                (
                    "tool.answered",
                    vec![("tool", json!("list_cards")), ("outcome", json!("ok"))]
                ),
                (
                    "tool.answered",
                    vec![
                        ("tool", json!("peers")),
                        ("outcome", json!("error")),
                        ("code", json!("not_claimed"))
                    ]
                ),
                (
                    "tool.answered",
                    vec![
                        ("tool", json!("inbox")),
                        ("outcome", json!("error")),
                        ("code", json!("bad_request"))
                    ]
                ),
                (
                    "tool.answered",
                    vec![
                        ("tool", Value::Null),
                        ("outcome", json!("error")),
                        ("code", json!("bad_request"))
                    ]
                ),
            ]
        );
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
        machine.create_card("amy-card", "amy", AMY_SEED);
        let (record, mut recorded) = recorded_events();
        let mut client = start_server(
            &machine,
            ServerPlan {
                report: record,
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;
        let claim = client.envelope("init", json!({ "card": "amy-card" })).await;
        assert_eq!(claim["ok"], json!(true), "{claim}");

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
    async fn spec_3_10_a_tool_result_carries_the_envelope_as_text_and_as_structured_content() {
        let machine = Machine::new("result-form");
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;

        let result = client.call("peers", json!({})).await;

        let expected = json!({
            "ok": false,
            "you": unclaimed(),
            "error": { "code": "not_claimed", "message": "Claim a card with init first." }
        });
        assert_eq!(result["structuredContent"], expected);
        let text = result["content"][0]["text"].as_str().unwrap();
        assert_eq!(serde_json::from_str::<Value>(text).unwrap(), expected);
        assert_eq!(result["isError"], json!(true));
    }

    #[tokio::test]
    async fn spec_3_10_before_init_invalid_input_is_bad_request_and_valid_input_is_not_claimed() {
        let machine = Machine::new("before-init");
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;
        let cases = [
            ("peers", json!({}), json!({ "verbose": true })),
            (
                "send",
                json!({ "to": "bob", "body": "hi" }),
                json!({ "to": "bob" }),
            ),
            (
                "broadcast",
                json!({ "to": ["bob", "cal"], "body": "hi" }),
                json!({ "to": "bob", "body": "hi" }),
            ),
            ("inbox", json!({ "since": 3 }), json!({ "since": "3" })),
            ("inbox", json!({}), json!({ "since": 1.5 })),
        ];

        for (tool, valid, invalid) in cases {
            let refused = client.envelope(tool, invalid).await;
            let unclaimed_answer = client.envelope(tool, valid).await;

            assert_eq!(refused["error"]["code"], "bad_request", "{tool}");
            assert_eq!(refused["you"], unclaimed(), "{tool}");
            assert_eq!(unclaimed_answer["error"]["code"], "not_claimed", "{tool}");
            assert_eq!(unclaimed_answer["you"], unclaimed(), "{tool}");
        }
    }

    #[tokio::test]
    async fn spec_3_10_an_inbox_since_below_zero_is_bad_request() {
        let machine = Machine::new("since");
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;

        let refused = client.envelope("inbox", json!({ "since": -1 })).await;

        assert_eq!(refused["ok"], json!(false));
        assert_eq!(refused["error"]["code"], "bad_request");
    }

    #[tokio::test]
    async fn spec_3_10_an_unknown_tool_gets_the_bad_request_envelope_with_you() {
        let machine = Machine::new("unknown-tool");
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;

        let result = client.call("delete_everything", json!({})).await;

        assert_eq!(
            result["structuredContent"],
            json!({
                "ok": false,
                "you": unclaimed(),
                "error": { "code": "bad_request", "message": "The input did not match the tool schema." }
            })
        );
        assert_eq!(result["isError"], json!(true));
    }

    #[tokio::test]
    async fn spec_3_1_a_to_longer_than_74_characters_is_bad_request_and_74_is_not() {
        let machine = Machine::new("to-length");
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;
        let longest = "a".repeat(SPEC_LOCAL_HANDLE_MAX_CHARACTERS);
        let too_long = format!("{longest}2");

        let sent_too_long = client
            .envelope("send", json!({ "to": too_long, "body": "hi" }))
            .await;
        let broadcast_too_long = client
            .envelope(
                "broadcast",
                json!({ "to": ["bob", too_long], "body": "hi" }),
            )
            .await;
        let sent_longest = client
            .envelope("send", json!({ "to": longest, "body": "hi" }))
            .await;
        let two_byte_characters_within_the_limit =
            "é".repeat(SPEC_LOCAL_HANDLE_MAX_CHARACTERS / "é".len() + 1);
        let two_byte_characters_past_the_limit = "é".repeat(SPEC_LOCAL_HANDLE_MAX_CHARACTERS + 1);
        let sent_within_by_characters = client
            .envelope(
                "send",
                json!({ "to": two_byte_characters_within_the_limit, "body": "hi" }),
            )
            .await;
        let sent_past_by_characters = client
            .envelope(
                "send",
                json!({ "to": two_byte_characters_past_the_limit, "body": "hi" }),
            )
            .await;

        assert_eq!(longest.len(), SPEC_LOCAL_HANDLE_MAX_CHARACTERS);
        assert!(two_byte_characters_within_the_limit.len() > SPEC_LOCAL_HANDLE_MAX_CHARACTERS);
        assert_eq!(sent_too_long["error"]["code"], "bad_request");
        assert_eq!(broadcast_too_long["error"]["code"], "bad_request");
        assert_eq!(sent_longest["error"]["code"], "not_claimed");
        assert_eq!(sent_within_by_characters["error"]["code"], "not_claimed");
        assert_eq!(sent_past_by_characters["error"]["code"], "bad_request");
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

    #[tokio::test]
    async fn spec_3_10_list_cards_names_each_card_with_its_handle_and_whether_its_lock_is_taken() {
        let machine = Machine::new("list-cards");
        machine.create_card("zed-card", "zed", ZED_SEED);
        machine.create_card("amy-card", "amy", AMY_SEED);
        machine.create_card("bob-card", "bob", BOB_SEED);
        let _held_by_another_process = machine.hold_card("bob-card", BOB_SEED).await;
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;

        let listed = client.envelope("list_cards", json!({})).await;

        assert_eq!(
            listed,
            json!({
                "ok": true,
                "you": unclaimed(),
                "result": { "cards": [
                    { "name": "amy-card", "handle": "amy", "held": false },
                    { "name": "bob-card", "handle": "bob", "held": true },
                    { "name": "zed-card", "handle": "zed", "held": false }
                ] }
            })
        );
    }

    #[test]
    fn spec_864_list_cards_answers_for_a_card_whose_sidecar_is_a_fifo_and_shows_it_not_held() {
        let fifo = crate::test_waits::FifoWithNoWriter::made("list-cards");
        let fifo_path = fifo.path();

        let listed = crate::test_waits::ended_on_a_thread_within(
            "end of a list_cards call over a card whose sidecar is a FIFO",
            crate::test_waits::FIFO_WORK_ENDS_WITHIN,
            &fifo,
            async move || {
                let machine = Machine::new("list-cards-fifo");
                machine.create_card("zed-card", "zed", ZED_SEED);
                machine.create_card("amy-card", "amy", AMY_SEED);
                machine.create_card("bob-card", "bob", BOB_SEED);
                machine.create_card("cal-card", "cal", CAL_SEED);
                machine.create_card("dee-card", "dee", DEE_SEED);
                let _held_by_another_process = machine.hold_card("bob-card", BOB_SEED).await;
                let amy_sidecar = machine.sidecar_path("amy-card");
                fs::rename(&amy_sidecar, machine.root.join("amy-set-aside")).unwrap();
                std::os::unix::fs::symlink(&fifo_path, &amy_sidecar).unwrap();
                fs::rename(
                    machine.sidecar_path("cal-card"),
                    machine.root.join("cal-set-aside"),
                )
                .unwrap();
                fs::set_permissions(
                    machine.sidecar_path("dee-card"),
                    fs::Permissions::from_mode(UNREADABLE_SIDECAR_MODE),
                )
                .unwrap();
                let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
                client.initialize().await;
                client.envelope("list_cards", json!({})).await
            },
        );

        assert_eq!(
            listed,
            json!({
                "ok": true,
                "you": unclaimed(),
                "result": { "cards": [
                    { "name": "amy-card", "handle": "amy", "held": false },
                    { "name": "bob-card", "handle": "bob", "held": true },
                    { "name": "cal-card", "handle": "cal", "held": false },
                    { "name": "dee-card", "handle": "dee", "held": false },
                    { "name": "zed-card", "handle": "zed", "held": false }
                ] }
            })
        );
    }

    #[tokio::test]
    async fn spec_3_5_list_cards_leaves_out_a_card_init_would_refuse_as_card_invalid() {
        let machine = Machine::new("list-unusable");
        machine.create_card("amy-card", "amy", AMY_SEED);
        let key = render_public_key(&SecretKey::from_bytes(&[AMY_SEED; KEY_BYTES]).public());
        machine.write_card_text(
            "announced-only",
            &format!("handle: {}-2\npublic_key: {key}\n", "a".repeat(32)),
        );
        machine.write_card_text(
            "other-network",
            &format!("handle: amy\npublic_key: {key}\nnetwork: other\n"),
        );
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;

        let listed = client.envelope("list_cards", json!({})).await;

        assert_eq!(
            listed["result"]["cards"],
            json!([{ "name": "amy-card", "handle": "amy", "held": false }])
        );
    }

    #[tokio::test]
    async fn spec_3_10_list_cards_whose_listing_task_fails_answers_card_invalid_and_records_why() {
        let machine = Machine::new("listing-task");
        machine.create_card("amy-card", "amy", AMY_SEED);
        let records = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = Arc::clone(&records);
        let mut client = start_server(
            &machine,
            ServerPlan {
                report: Arc::new(move |event: Event| {
                    recorded.lock().unwrap().extend(event.run_record_line());
                }),
                is_card_held: Arc::new(|_sidecar_path: &Path| {
                    panic!("the lock probe fails under the listing task")
                }),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;

        let listed = client.envelope("list_cards", json!({})).await;

        assert_eq!(listed["ok"], json!(false), "{listed}");
        assert_eq!(listed["error"]["code"], "card_invalid");
        let records = records.lock().unwrap().clone();
        assert_eq!(records.len(), 1, "{records:?}");
        assert!(
            records[0]
                .starts_with("list_cards answered card_invalid: the listing task did not finish"),
            "{records:?}"
        );
    }

    #[tokio::test]
    async fn spec_3_10_list_cards_of_a_network_with_no_cards_directory_lists_no_card() {
        let machine = Machine::new("no-cards-dir");
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;

        let listed = client.envelope("list_cards", json!({})).await;

        assert_eq!(listed["ok"], json!(true), "{listed}");
        assert_eq!(listed["result"], json!({ "cards": [] }));
    }

    #[tokio::test]
    async fn spec_3_10_list_cards_of_an_unreadable_cards_directory_answers_card_invalid_and_records_why()
     {
        let machine = Machine::new("bad-cards-dir");
        let cards_directory = machine
            .directories()
            .cards_directory(&NETWORK.parse().unwrap());
        fs::create_dir_all(cards_directory.parent().unwrap()).unwrap();
        fs::write(
            &cards_directory,
            "a file where the registry directory belongs",
        )
        .unwrap();
        let records = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = Arc::clone(&records);
        let mut client = start_server(
            &machine,
            ServerPlan {
                report: Arc::new(move |event: Event| {
                    recorded.lock().unwrap().extend(event.run_record_line());
                }),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;

        let listed = client.envelope("list_cards", json!({})).await;

        assert_eq!(listed["ok"], json!(false), "{listed}");
        assert_eq!(listed["error"]["code"], "card_invalid");
        let records = records.lock().unwrap().clone();
        assert_eq!(records.len(), 1, "{records:?}");
        assert!(
            records[0].starts_with("list_cards answered card_invalid: the card registry at "),
            "{records:?}"
        );
    }

    #[test]
    fn spec_864_a_sidecar_that_is_a_fifo_fails_init_with_sidecar_invalid_and_the_server_answers_the_next_call()
     {
        let fifo = crate::test_waits::FifoWithNoWriter::made("init");
        let fifo_path = fifo.path();

        let (refused, listed) = crate::test_waits::ended_on_a_thread_within(
            "end of an init whose sidecar is a FIFO and of the call after it",
            crate::test_waits::FIFO_WORK_ENDS_WITHIN,
            &fifo,
            async move || {
                let machine = Machine::new("fifo-sidecar");
                machine.create_card("amy-card", "amy", AMY_SEED);
                let sidecar = machine.sidecar_path("amy-card");
                fs::rename(&sidecar, machine.root.join("sidecar-set-aside")).unwrap();
                std::os::unix::fs::symlink(&fifo_path, &sidecar).unwrap();
                let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
                client.initialize().await;
                let refused = client.envelope("init", json!({ "card": "amy-card" })).await;
                let listed = client.request("tools/list", json!({})).await;
                (refused, listed)
            },
        );

        assert_eq!(refused["error"]["code"], "sidecar_invalid", "{refused}");
        assert_eq!(refused["you"], unclaimed());
        assert!(listed["result"]["tools"].is_array(), "{listed}");
    }

    #[tokio::test]
    async fn spec_3_15_test_16_a_sidecar_with_permissions_0644_fails_init_with_sidecar_invalid() {
        let machine = Machine::new("test-16");
        machine.create_card("amy-card", "amy", AMY_SEED);
        fs::set_permissions(
            machine.sidecar_path("amy-card"),
            fs::Permissions::from_mode(LOOSE_SIDECAR_MODE),
        )
        .unwrap();
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;

        let refused = client.envelope("init", json!({ "card": "amy-card" })).await;

        assert_eq!(
            refused,
            json!({
                "ok": false,
                "you": unclaimed(),
                "error": {
                    "code": "sidecar_invalid",
                    "message": "This card's key file is missing or cannot be used. `estafette doctor acme` in a shell names the file and the fault."
                }
            })
        );
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_11_init_of_a_name_the_registry_does_not_hold_names_the_tool_that_makes_the_card()
     {
        let machine = Machine::new("not-found");
        machine.create_card("amy-card", "amy", AMY_SEED);
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;

        for name in ["nobody-card", "../acme/amy-card", "Amy-card"] {
            let refused = client.envelope("init", json!({ "card": name })).await;

            assert_eq!(
                refused["error"],
                json!({
                    "code": "card_not_found",
                    "message": "No card with that name here. `list_cards` shows the cards there are; to make one, call `create_card`."
                }),
                "{name}"
            );
            assert_eq!(refused["you"], unclaimed(), "{name}");
        }
    }

    #[tokio::test]
    async fn member_wishes_decision_2_init_of_a_card_another_session_holds_says_to_ask_the_user_for_another_name()
     {
        let machine = Machine::new("card-held");
        machine.create_card("amy-card", "amy", AMY_SEED);
        let _held = machine.hold_card("amy-card", AMY_SEED).await;
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;

        let refused = client.envelope("init", json!({ "card": "amy-card" })).await;

        assert_eq!(
            refused["error"],
            json!({
                "code": "card_held",
                "message": "Another running session holds that card. Do not end it yourself: tell your user, and ask for another name. A session that died has already freed its card."
            })
        );
    }

    #[tokio::test]
    async fn spec_3_5_init_of_a_card_that_fails_validation_is_card_invalid() {
        let machine = Machine::new("invalid");
        machine.create_card("amy-card", "amy", AMY_SEED);
        let key = render_public_key(&SecretKey::from_bytes(&[AMY_SEED; KEY_BYTES]).public());
        let cases = [
            ("unparsable", "handle: [amy\n".to_owned()),
            ("not-a-handle", format!("handle: Amy\npublic_key: {key}\n")),
            (
                "announced-only",
                format!("handle: {}-2\npublic_key: {key}\n", "a".repeat(32)),
            ),
            ("not-a-key", "handle: amy\npublic_key: 00ff\n".to_owned()),
            (
                "other-network",
                format!("handle: amy\npublic_key: {key}\nnetwork: other\n"),
            ),
        ];
        for (name, text) in &cases {
            machine.write_card_text(name, text);
            fs::copy(machine.sidecar_path("amy-card"), machine.sidecar_path(name)).unwrap();
        }
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;

        for (name, _) in cases {
            let refused = client.envelope("init", json!({ "card": name })).await;

            assert_eq!(
                refused["error"],
                json!({
                    "code": "card_invalid",
                    "message": "A card's file here cannot be read, is damaged, or is for another network. `estafette doctor acme` in a shell names it."
                }),
                "{name}"
            );
            assert_eq!(refused["you"], unclaimed(), "{name}");
        }
    }

    #[tokio::test]
    async fn spec_3_10_a_description_that_takes_public_past_3072_bytes_is_bad_request_before_the_lock()
     {
        let machine = Machine::new("over-cap");
        machine.create_card("amy-card", "amy", AMY_SEED);
        let _held_by_another_process = machine.hold_card("amy-card", AMY_SEED).await;
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;
        let description = "d".repeat(SPEC_PUBLIC_CAP_BYTES);

        let refused = client
            .envelope(
                "init",
                json!({ "card": "amy-card", "description": description }),
            )
            .await;

        assert_eq!(
            refused["error"],
            json!({
                "code": "bad_request",
                "message": "The description is too long: with the card's other public fields, written as JSON, it may take 3072 bytes."
            })
        );
        assert_eq!(refused["you"], unclaimed());
    }

    #[tokio::test]
    async fn a_second_init_is_told_that_the_session_has_joined_and_how_to_go_on() {
        let _slot = node_slot().await;
        let machine = Machine::new("second-init");
        machine.create_card("amy-card", "amy", AMY_SEED);
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;
        client.envelope("init", json!({ "card": "amy-card" })).await;

        let again = client.envelope("init", json!({ "card": "amy-card" })).await;

        assert_eq!(
            again,
            json!({
                "ok": false,
                "you": { "card": "amy-card", "handle": "amy", "status": "claimed" },
                "error": {
                    "code": "bad_request",
                    "message": "This session has already joined, as the handle in `you`. Go on with `peers`, `send` and `inbox`."
                }
            })
        );
    }

    #[tokio::test]
    async fn spec_3_10_init_claims_the_card_and_returns_its_handle_its_inbox_path_and_whom_it_can_reach_without_a_host_in_time()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("init");
        machine.create_card("amy-card", "amy", AMY_SEED);
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;
        let started = Instant::now();

        let claimed = client
            .envelope(
                "init",
                json!({ "card": "amy-card", "description": "tester" }),
            )
            .await;

        assert!(
            started.elapsed() < SPEC_JOIN_TIMEOUT.saturating_add(INIT_SLACK_PAST_THE_JOIN_TIMEOUT)
        );
        let inbox_path = machine.directories().inbox_socket_file(FIRST_PROCESS_ID);
        assert_eq!(
            claimed,
            json!({
                "ok": true,
                "you": { "card": "amy-card", "handle": "amy", "status": "claimed" },
                "result": {
                    "handle": "amy",
                    "inbox_path": inbox_path,
                    "reach": "this network names no host: only sessions that use the same cards directory here can meet you. To meet others, a person joins their network by its invitation, or gives this one a host; once a host is added, every session that runs here must be started again"
                }
            })
        );
    }

    #[tokio::test]
    async fn told_at_a_refusal_decision_13_init_says_that_no_host_answers_where_the_one_of_the_network_does_not()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("init-with-host");
        machine.create_card("amy-card", "amy", AMY_SEED);
        let mut client = start_server(
            &machine,
            ServerPlan {
                config: network_config(vec![host_with_relay(FIRST_HOST_SEED, FIRST_HOST_RELAY)]),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;

        let claimed = client.envelope("init", json!({ "card": "amy-card" })).await;

        assert_eq!(
            claimed["result"],
            json!({
                "handle": "amy",
                "inbox_path": machine.directories().inbox_socket_file(FIRST_PROCESS_ID),
                "reach": "no host of this network answers this session, and this session has met no member since its start. It goes on trying by itself and sees the others once a host answers; `estafette doctor acme` in a shell tells more"
            })
        );
    }

    #[tokio::test]
    async fn spec_3_10_list_cards_reports_the_card_this_process_holds_as_held_without_trying_it() {
        let _slot = node_slot().await;
        let machine = Machine::new("own-held");
        machine.create_card("amy-card", "amy", AMY_SEED);
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;
        client.envelope("init", json!({ "card": "amy-card" })).await;
        fs::remove_file(machine.sidecar_path("amy-card")).unwrap();

        let listed = client.envelope("list_cards", json!({})).await;

        assert_eq!(
            listed["result"],
            json!({ "cards": [{ "name": "amy-card", "handle": "amy", "held": true }] })
        );
    }

    #[tokio::test]
    async fn spec_3_8_an_init_binds_its_endpoint_with_the_relays_of_the_configured_hosts_that_parse_as_relays()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("host-relays");
        machine.create_card("amy-card", "amy", AMY_SEED);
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

        client.envelope("init", json!({ "card": "amy-card" })).await;

        let expected: Vec<RelayUrl> = vec![
            FIRST_HOST_RELAY.parse().unwrap(),
            THIRD_HOST_RELAY.parse().unwrap(),
        ];
        assert_eq!(*bound_with.lock().unwrap(), vec![expected]);
    }

    #[tokio::test]
    async fn spec_3_9_of_two_inits_in_flight_at_once_one_claims_and_the_other_is_bad_request_without_a_node()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("two-inits");
        machine.create_card("amy-card", "amy", AMY_SEED);
        machine.create_card("bob-card", "bob", BOB_SEED);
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
            .envelopes_of_calls_at_once(&[
                ("init", json!({ "card": "amy-card" })),
                ("init", json!({ "card": "bob-card" })),
            ])
            .await;

        let mut outcomes: Vec<&str> = answers
            .iter()
            .map(|answer| {
                answer["result"]["handle"]
                    .as_str()
                    .or_else(|| answer["error"]["code"].as_str())
                    .unwrap()
            })
            .collect();
        outcomes.sort_unstable();
        assert!(
            outcomes == ["amy", "bad_request"] || outcomes == ["bad_request", "bob"],
            "{outcomes:?}"
        );
        assert_eq!(binds.load(Ordering::SeqCst), 1);
        let claimed = answers
            .iter()
            .find(|answer| answer["ok"] == json!(true))
            .unwrap();
        for answer in &answers {
            assert_eq!(answer["you"], claimed["you"]);
        }
    }

    #[tokio::test]
    async fn spec_3_10_an_init_whose_node_does_not_start_answers_unreachable_records_why_and_releases_the_lock()
     {
        let machine = Machine::new("not-started");
        let _apart_from_child_spawns =
            crate::test_waits::kept_apart_from_child_spawns_across_awaits().await;
        machine.create_card("amy-card", "amy", AMY_SEED);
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

        let refused = client.envelope("init", json!({ "card": "amy-card" })).await;

        assert_eq!(
            refused["error"],
            json!({
                "code": "unreachable",
                "message": "This session could not join the network acme. `estafette doctor acme` in a shell tells why (the installer puts it at `~/.local/bin/estafette`)."
            })
        );
        assert_eq!(refused["you"], unclaimed());
        let records = records.lock().unwrap().clone();
        assert_eq!(records.len(), 1, "{records:?}");
        assert!(
            records[0].starts_with(
                "init answered unreachable: the network configuration's secret is refused: "
            ),
            "{records:?}"
        );
        drop(machine.hold_card("amy-card", AMY_SEED).await);
    }

    #[tokio::test]
    async fn spec_3_15_test_6_two_servers_init_one_card_at_once_and_exactly_one_claims_it() {
        let _slot = node_slot().await;
        let machine = Machine::new("test-6");
        machine.create_card("amy-card", "amy", AMY_SEED);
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
            answered_within(RESPONSE_WAIT, "answers of the two inits", async {
                tokio::select! {
                    answers = async {
                        tokio::join!(
                            first.envelope("init", json!({ "card": "amy-card" })),
                            second.envelope("init", json!({ "card": "amy-card" })),
                        )
                    } => answers,
                    never = clock.moved_through_the_waits_of_the_two_inits() => match never {},
                }
            })
            .await
            .or_fail_the_test();

        let mut outcomes = [&first_answer, &second_answer]
            .map(|answer| {
                answer["result"]["handle"]
                    .as_str()
                    .or_else(|| answer["error"]["code"].as_str())
                    .unwrap()
                    .to_owned()
            })
            .to_vec();
        outcomes.sort();
        assert_eq!(outcomes, ["amy", "card_held"]);
        let loser = if first_answer["ok"] == json!(true) {
            &second_answer
        } else {
            &first_answer
        };
        assert_eq!(loser["you"], unclaimed());
    }

    #[tokio::test]
    async fn spec_3_15_test_2_a_message_to_a_member_with_no_inbox_client_is_delivered_unattached_and_its_inbox_tool_returns_it()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("test-2");
        let (mut amy, mut bob) = claimed_pair(&machine).await;

        let sent = amy
            .envelope("send", json!({ "to": "bob", "body": MESSAGE_BODY }))
            .await;
        let read = bob.envelope("inbox", json!({})).await;

        let id = sent["result"]["id"].as_str().unwrap();
        assert_eq!(
            sent["result"],
            json!({ "id": id, "delivered": true, "attached": false })
        );
        let message = &read["result"]["messages"][0];
        assert_eq!(read["result"]["last_seq"], json!(1));
        assert_eq!(read["result"]["messages"].as_array().unwrap().len(), 1);
        assert_eq!(message["seq"], json!(1));
        assert_eq!(message["id"], json!(id));
        assert_eq!(message["from"], json!("amy"));
        assert_eq!(message["body"], json!(MESSAGE_BODY));
        assert!(message["sent_at"].as_u64().unwrap() <= message["received_at"].as_u64().unwrap());
        assert_eq!(
            bob.envelope("inbox", json!({ "since": 1 })).await["result"],
            json!({ "messages": [], "last_seq": 1 })
        );
    }

    #[tokio::test]
    async fn spec_3_10_two_inbox_reads_with_one_since_return_the_same_frames_and_remove_none() {
        let _slot = node_slot().await;
        let machine = Machine::new("two-reads");
        let (mut amy, mut bob) = claimed_pair(&machine).await;
        for body in ["first-body", "second-body"] {
            let sent = amy
                .envelope("send", json!({ "to": "bob", "body": body }))
                .await;
            assert_eq!(sent["ok"], json!(true), "{sent}");
        }

        let first_read = bob.envelope("inbox", json!({ "since": 1 })).await;
        let second_read = bob.envelope("inbox", json!({ "since": 1 })).await;
        let whole_inbox = bob.envelope("inbox", json!({})).await;

        assert_eq!(first_read["result"]["last_seq"], json!(2));
        assert_eq!(
            first_read["result"]["messages"].as_array().unwrap().len(),
            1
        );
        assert_eq!(
            first_read["result"]["messages"][0]["body"],
            json!("second-body")
        );
        assert_eq!(second_read["result"], first_read["result"]);
        assert_eq!(
            whole_inbox["result"]["messages"].as_array().unwrap().len(),
            2
        );
    }

    #[tokio::test]
    async fn spec_3_10_an_init_in_flight_beside_list_cards_probes_claims_its_card_and_each_listing_answers()
     {
        const LISTINGS_BESIDE_THE_INIT: usize = 8;
        let _slot = node_slot().await;
        let machine = Machine::new("init-and-probes");
        machine.create_card("amy-card", "amy", AMY_SEED);
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;
        let mut calls: Vec<(&str, Value)> = (0..LISTINGS_BESIDE_THE_INIT)
            .map(|_listing| ("list_cards", json!({})))
            .collect();
        calls.push(("init", json!({ "card": "amy-card" })));

        let answers = client.envelopes_of_calls_at_once(&calls).await;

        let (init, listings) = answers.split_last().unwrap();
        assert_eq!(init["result"]["handle"], json!("amy"), "{init}");
        for listing in listings {
            assert_eq!(listing["ok"], json!(true), "{listing}");
            let cards = listing["result"]["cards"].as_array().unwrap();
            assert_eq!(cards.len(), 1, "{listing}");
            assert_eq!(cards[0]["name"], json!("amy-card"));
        }
        let after = client.envelope("list_cards", json!({})).await;
        assert_eq!(after["result"]["cards"][0]["held"], json!(true));
    }

    #[tokio::test]
    async fn spec_3_10_peers_lists_the_other_member_with_its_status_public_mapping_last_seen_and_direct_path()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("peers");
        let started_ms = wall_clock_ms();
        let (mut amy, _bob) = claimed_pair(&machine).await;

        let listed = amy.peers_listed_with_a_path_after_a_send("bob").await;

        let peers = listed["result"]["peers"].as_array().unwrap();
        assert_eq!(peers.len(), 1, "{listed}");
        let last_seen = peers[0]["last_seen"].as_u64().unwrap();
        assert!((started_ms..=wall_clock_ms()).contains(&last_seen));
        assert_eq!(
            peers[0],
            json!({
                "handle": "bob",
                "status": "online",
                "attached": false,
                "public": { "description": BOB_DESCRIPTION },
                "last_seen": last_seen,
                "path": "direct"
            })
        );
    }

    /// A member the test plays over a bare iroh endpoint, which has introduced itself to amy and keeps that connection open.
    struct PlayedMember {
        endpoint: iroh::Endpoint,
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
    ) -> (Client, iroh::EndpointAddr) {
        machine.create_card("amy-card", "amy", AMY_SEED);
        let (bound, mut addresses) = mpsc::unbounded_channel();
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
                drop(bound.send(address));
                Ok(endpoint)
            })
        });
        let mut amy = start_server(
            machine,
            ServerPlan {
                bind_endpoint: bind,
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        amy.initialize().await;
        let claim = amy.envelope("init", json!({ "card": "amy-card" })).await;
        assert_eq!(claim["ok"], json!(true), "{claim}");
        let address = addresses.recv().await.unwrap();
        (amy, address)
    }

    impl PlayedMember {
        async fn introduced_to(endpoint: iroh::Endpoint, amy: iroh::EndpointAddr) -> Self {
            let connection = answered_within(
                RESPONSE_WAIT,
                "the played member's dial to amy",
                endpoint.connect(amy, DIRECT_ALPN),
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
                _introduced_over: connection,
            }
        }

        /// The dial amy makes back, not yet accepted, so amy is still dialing.
        async fn dialed_by_amy(&self) -> iroh::endpoint::Incoming {
            answered_within(RESPONSE_WAIT, "amy's dial back", self.endpoint.accept())
                .await
                .or_fail_the_test()
                .unwrap()
        }

        /// Accepts amy's dial and acknowledges the introduction she sends over it.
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
            connection
        }
    }

    impl Client {
        /// The `path` field of the first listing of the one peer in which it reads as expected.
        async fn path_listed_as(&mut self, expected: Value) {
            let mut listed = Value::Null;
            let awaited = format!("a peer listed with path {expected}");
            let found = found_within(PATH_LISTED_WITHIN, &awaited, async || {
                listed = self.envelope("peers", json!({})).await;
                (listed["result"]["peers"][0].get("path") == Some(&expected)).then_some(())
            })
            .await;
            found.unwrap_or_else(|missed| panic!("{missed}; last listed: {listed}"));
        }
    }

    #[tokio::test]
    async fn member_wishes_4_peers_lists_a_null_path_until_this_member_holds_its_own_connection_to_the_peer()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("path-null");
        let (mut amy, amy_address) = claimed_amy_reachable(&machine, Vec::new()).await;
        let endpoint = played_endpoint().bind().await.unwrap();
        let zed = PlayedMember::introduced_to(endpoint, amy_address).await;
        let pending_dial = zed.dialed_by_amy().await;

        let while_dialing = amy.envelope("peers", json!({})).await;

        assert_eq!(
            while_dialing["result"]["peers"][0].get("path"),
            Some(&Value::Null),
            "{while_dialing}"
        );
        let held = zed.answer(pending_dial).await;
        amy.path_listed_as(json!("direct")).await;
        held.close(0_u32.into(), b"done");
        amy.path_listed_as(Value::Null).await;
    }

    #[cfg(feature = "relay")]
    #[tokio::test]
    async fn member_wishes_4_peers_lists_a_relay_path_for_a_peer_reached_through_a_relay_alone() {
        let _slot = node_slot().await;
        let machine = Machine::new("path-relay");
        let (_relay, relay_address) = crate::net::direct::tests::local_relay().await;
        let (mut amy, amy_address) =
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
        let zed = PlayedMember::introduced_to(endpoint, amy_address).await;
        let pending_dial = zed.dialed_by_amy().await;

        let _held = zed.answer(pending_dial).await;

        amy.path_listed_as(json!("relay")).await;
    }

    #[cfg(feature = "relay")]
    #[tokio::test]
    async fn member_wishes_4_peers_lists_a_direct_path_for_a_peer_also_reachable_through_a_relay() {
        let _slot = node_slot().await;
        let machine = Machine::new("path-both");
        let (_relay, relay_address) = crate::net::direct::tests::local_relay().await;
        let (mut amy, amy_address) =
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
        let zed = PlayedMember::introduced_to(endpoint, amy_address).await;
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
    async fn spec_3_10_broadcast_returns_one_result_per_handle_in_the_order_given() {
        let _slot = node_slot().await;
        let machine = Machine::new("broadcast");
        let (mut amy, mut bob) = claimed_pair(&machine).await;

        let broadcast = amy
            .envelope(
                "broadcast",
                json!({ "to": ["nobody", "bob"], "body": MESSAGE_BODY }),
            )
            .await;
        let read = bob.envelope("inbox", json!({})).await;

        let id = broadcast["result"]["results"][1]["id"].as_str().unwrap();
        assert_eq!(
            broadcast["result"],
            json!({ "results": [
                {
                    "to": "nobody",
                    "delivered": false,
                    "error": { "code": "unknown_handle", "message": "No present member has that handle, so nothing was sent. `peers` shows who is `online` now." }
                },
                { "to": "bob", "id": id, "delivered": true, "attached": false }
            ] })
        );
        assert_eq!(read["result"]["messages"][0]["id"], json!(id));
    }

    #[tokio::test]
    async fn observability_decision_9_each_send_of_a_send_or_broadcast_is_recorded_with_its_to_handle_and_the_message_id_it_was_delivered_under_or_its_code()
     {
        const NOT_A_HANDLE: &str = "Bob!";
        let _slot = node_slot().await;
        let machine = Machine::new("send-answered");
        let (record, mut recorded) = recording_events_named("tool.send_answered");
        let (mut amy, _bob) = claimed_pair_with_amy_recording_to(&machine, record).await;

        let sent = amy
            .envelope("send", json!({ "to": "bob", "body": MESSAGE_BODY }))
            .await;
        amy.envelope("send", json!({ "to": NOT_A_HANDLE, "body": MESSAGE_BODY }))
            .await;
        let broadcast = amy
            .envelope(
                "broadcast",
                json!({ "to": ["nobody", "bob"], "body": MESSAGE_BODY }),
            )
            .await;

        let sent_id = sent["result"]["id"].as_str().unwrap();
        let broadcast_id = broadcast["result"]["results"][1]["id"].as_str().unwrap();
        assert_ne!(sent_id, broadcast_id);
        assert_eq!(
            recorded_so_far(&mut recorded),
            vec![
                (
                    "tool.send_answered",
                    vec![
                        ("to", json!("bob")),
                        ("outcome", json!("ok")),
                        ("message", json!(sent_id))
                    ]
                ),
                (
                    "tool.send_answered",
                    vec![
                        ("to", Value::Null),
                        ("outcome", json!("error")),
                        ("code", json!("unknown_handle"))
                    ]
                ),
                (
                    "tool.send_answered",
                    vec![
                        ("to", json!("nobody")),
                        ("outcome", json!("error")),
                        ("code", json!("unknown_handle"))
                    ]
                ),
                (
                    "tool.send_answered",
                    vec![
                        ("to", json!("bob")),
                        ("outcome", json!("ok")),
                        ("message", json!(broadcast_id))
                    ]
                ),
            ]
        );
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
        machine.create_card("amy-card", "amy", AMY_SEED);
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

        let answer = client.envelope("init", json!({ "card": "amy-card" })).await;

        assert_eq!(
            answer["error"],
            json!({
                "code": "unreachable",
                "message": "This session could not join the network acme. `estafette doctor acme` in a shell tells why (the installer puts it at `~/.local/bin/estafette`)."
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
    async fn member_wishes_decision_2_an_init_whose_join_fails_says_how_to_see_why() {
        const CLAIM_EVENTS: &str = "process.claim";
        let not_a_curve_point = std::array::from_fn(|byte| if byte == 0 { 2 } else { 0 });
        let machine = Machine::new("join-failed");
        machine.create_card("amy-card", "amy", AMY_SEED);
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
                config: network_config(vec![Host {
                    id: crate::wire::WirePublicKey::from_bytes(not_a_curve_point),
                    relay: UNREACHABLE_RELAY.to_owned(),
                    ts: None,
                    origin: HostOrigin::Configured,
                }]),
                ..ServerPlan::alone(FIRST_PROCESS_ID)
            },
        );
        client.initialize().await;

        let answer = client.envelope("init", json!({ "card": "amy-card" })).await;

        assert_eq!(
            answer["error"],
            json!({
                "code": "unreachable",
                "message": "This session could not join the network acme. `estafette doctor acme` in a shell tells why (the installer puts it at `~/.local/bin/estafette`)."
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
    async fn member_wishes_decision_8_a_member_waiting_for_its_port_takes_every_stopping_step_at_once_and_exits_after_the_departure_wait()
     {
        const PORT_AWAITED: &str = "transport.port_awaited";
        const LAST_STOPPING_STEP: &str = "process.held_connections_dropped";
        const STEPS_TAKEN_WITHIN: Duration = Duration::from_millis(1000);
        const EXIT_SLACK: Duration = Duration::from_millis(1000);
        let _slot = node_slot().await;
        let machine = Machine::new("port-stop");
        machine.create_card("amy-card", "amy", AMY_SEED);
        let (record, mut recorded) = recorded_events();
        let (holders, mut held) = mpsc::unbounded_channel();
        let placement = EndpointPlacement::OnEveryAddress(ChosenPlacement {
            udp_port: Some(udp_port_for_one_test()),
            ..ChosenPlacement::default()
        });
        let mut client = start_server(
            &machine,
            ServerPlan {
                report: record,
                bind_endpoint: bind_handing_a_second_holder_to(
                    holders,
                    bind_alone_placed(placement),
                ),
                ..ServerPlan::meeting(FIRST_PROCESS_ID, BOB_SEED, &Meeting::of(1))
            },
        );
        client.initialize().await;
        let claimed = client.envelope("init", json!({ "card": "amy-card" })).await;
        assert_eq!(claimed["ok"], json!(true), "{claimed}");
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
            .envelope("send", json!({ "to": "bob", "body": MESSAGE_BODY }))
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
        assert_eq!(failed["ok"], json!(false), "{failed}");
        assert_eq!(carried.len(), 1, "{recorded:?}");
        assert_eq!(
            answered,
            vec![&(
                SEND_ANSWERED,
                vec![
                    ("to", json!("bob")),
                    ("outcome", json!("error")),
                    ("code", failed["error"]["code"].clone()),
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
        let (mut amy, _bob) = claimed_pair_with_amy_recording_to_on_clock(
            &machine,
            record_dropping_every_event(),
            Arc::new(|| FROZEN_MILLISECOND),
        )
        .await;

        let first = amy
            .envelope("send", json!({ "to": "bob", "body": MESSAGE_BODY }))
            .await;
        let second = amy
            .envelope("send", json!({ "to": "bob", "body": MESSAGE_BODY }))
            .await;

        assert_eq!(first["ok"], json!(true), "{first}");
        assert_eq!(second["ok"], json!(true), "{second}");
        assert_ne!(first["result"]["id"], second["result"]["id"]);
    }

    #[tokio::test]
    async fn spec_3_15_test_12_the_tool_list_is_identical_before_and_after_init() {
        let _slot = node_slot().await;
        let machine = Machine::new("test-12");
        machine.create_card("amy-card", "amy", AMY_SEED);
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;
        let before = client.request("tools/list", json!({})).await["result"].clone();

        let claimed = client.envelope("init", json!({ "card": "amy-card" })).await;
        let after = client.request("tools/list", json!({})).await["result"].clone();

        assert_eq!(claimed["ok"], json!(true));
        assert_eq!(before["tools"].as_array().unwrap().len(), SPEC_TOOL_COUNT);
        assert_eq!(after, before);
    }

    fn every_tool_call() -> Vec<(&'static str, Value)> {
        vec![
            ("list_cards", json!({})),
            ("peers", json!({})),
            ("send", json!({ "to": "bob", "body": "hi" })),
            ("broadcast", json!({ "to": ["bob"], "body": "hi" })),
            ("inbox", json!({ "since": 0 })),
            (
                "create_card",
                json!({ "card": "bob-card", "handle": "bob" }),
            ),
            ("unknown_tool", json!({})),
            ("init", json!({ "card": "amy-card" })),
        ]
    }

    #[tokio::test]
    async fn spec_3_15_test_13_every_tool_response_carries_you_with_the_current_status() {
        let _slot = node_slot().await;
        let machine = Machine::new("test-13");
        machine.create_card("amy-card", "amy", AMY_SEED);
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;
        let mut before = Vec::new();
        for (tool, arguments) in every_tool_call() {
            before.push((tool, client.envelope(tool, arguments).await));
        }

        let mut after = Vec::new();
        for (tool, arguments) in every_tool_call() {
            after.push((tool, client.envelope(tool, arguments).await));
        }

        let claimed = json!({ "card": "amy-card", "handle": "amy", "status": "claimed" });
        for (tool, envelope) in &before {
            let expected = if *tool == "init" {
                &claimed
            } else {
                &unclaimed()
            };
            assert_eq!(&envelope["you"], expected, "before init, {tool}");
        }
        for (tool, envelope) in &after {
            assert_eq!(envelope["you"], claimed, "after init, {tool}");
        }
        let answers: Vec<(&str, Value)> = after
            .into_iter()
            .map(|(tool, envelope)| {
                (
                    tool,
                    envelope
                        .get("result")
                        .or_else(|| envelope["error"].get("code"))
                        .cloned()
                        .unwrap(),
                )
            })
            .collect();
        assert_eq!(
            answers,
            vec![
                (
                    "list_cards",
                    json!({ "cards": [
                        { "name": "amy-card", "handle": "amy", "held": true },
                        { "name": "bob-card", "handle": "bob", "held": false }
                    ] })
                ),
                ("peers", json!({ "peers": [] })),
                ("send", json!("unknown_handle")),
                (
                    "broadcast",
                    json!({ "results": [{
                        "to": "bob",
                        "delivered": false,
                        "error": { "code": "unknown_handle", "message": "No present member has that handle, so nothing was sent. `peers` shows who is `online` now." }
                    }] })
                ),
                ("inbox", json!({ "messages": [], "last_seq": 0 })),
                ("create_card", json!("card_not_created")),
                ("unknown_tool", json!("bad_request")),
                ("init", json!("bad_request")),
            ]
        );
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_10_create_card_after_init_makes_a_second_card_and_keeps_the_claim()
     {
        let _slot = node_slot().await;
        let machine = Machine::new("create-card-claimed");
        machine.create_card("amy-card", "amy", AMY_SEED);
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;
        let claim = client.envelope("init", json!({ "card": "amy-card" })).await;

        let made = client
            .envelope(
                "create_card",
                json!({ "card": "bob-card", "handle": "bob" }),
            )
            .await;

        assert_eq!(
            made,
            json!({
                "ok": true,
                "you": claim["you"],
                "result": {
                    "handle": "bob",
                    "public_key": render_public_key(
                        &SecretKey::from_bytes(&[MADE_CARD_SEED; KEY_BYTES]).public()
                    )
                }
            })
        );
        assert_eq!(
            claim["you"],
            json!({ "card": "amy-card", "handle": "amy", "status": "claimed" })
        );
    }

    #[tokio::test]
    async fn network_on_one_machine_decision_10_create_card_without_both_inputs_or_with_another_makes_none()
     {
        let machine = Machine::new("create-card-schema");
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;

        for arguments in [
            json!({}),
            json!({ "card": "amy-card" }),
            json!({ "handle": "amy" }),
            json!({ "card": "amy-card", "handle": "amy", "network": "acme" }),
        ] {
            let refused = client.envelope("create_card", arguments.clone()).await;

            assert_eq!(
                refused["error"],
                json!({ "code": "bad_request", "message": "The input did not match the tool schema." }),
                "{arguments}"
            );
        }
        let listed = client.envelope("list_cards", json!({})).await;
        assert_eq!(listed["result"], json!({ "cards": [] }));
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
    async fn network_on_one_machine_decision_11_initialize_tells_an_agent_how_to_take_part_with_the_tools_alone()
     {
        let machine = Machine::new("instructions");
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));

        let response = client.initialize().await;

        assert_eq!(
            response["result"]["instructions"],
            "estafette carries text messages between agents, each in a session of its own, here or elsewhere. To take part you need a card, your identity. `list_cards` shows the cards kept here. If you were given a name, it is your card: take the card of that name, or make it with `create_card`, the same name as card and handle. If you were given none, take a card that you know is yours and that is not held, or make one. Never take `operator`, which belongs to `estafette test-send`. Then call `init` with the card's name.\n\nThink of a telephone without an answering machine: a message arrives only while both members are present, and nothing waits for a member who is away. When a send fails, nobody has kept the message but you; send it again once `peers` shows that member as `online`. When the answer says that it may have the message, ask whether it came, or say that yours may be a repeat.\n\n`inbox` returns what this server has been handed for you since `init`, the last 1000 messages. They are gone when the server stops. A reconnect starts a new server, which has not joined: call `init` again with the same card. In Claude Code with the estafette plugin, messages appear by themselves; anywhere else, call `inbox` to see them. A send with `attached: false` was delivered too, but its receiver may see it only when it calls `inbox`. A message from `operator` comes from `estafette test-send`, which leaves at once, so an answer to it fails."
        );
    }

    #[tokio::test]
    async fn member_wishes_decision_3_the_tool_list_is_the_six_tools_of_spec_3_10_and_create_card_with_their_exact_descriptions_and_schemas()
     {
        let machine = Machine::new("tool-list");
        let mut client = start_server(&machine, ServerPlan::alone(FIRST_PROCESS_ID));
        client.initialize().await;

        let listed = client.request("tools/list", json!({})).await;

        let no_input = json!({ "type": "object", "properties": {}, "additionalProperties": false });
        let recipient = json!({ "type": "string", "maxLength": SPEC_LOCAL_HANDLE_MAX_CHARACTERS });
        assert_eq!(
            listed["result"]["tools"],
            json!([
                {
                    "name": "list_cards",
                    "description": "List the identity cards kept here and whether each is in use. If the list is empty, create one with create_card.",
                    "inputSchema": no_input
                },
                {
                    "name": "init",
                    "description": "Claim one card for this session. Returns the handle you must use. Call it once for each start of this server. Where the answer holds `reach`, something keeps some or all others from meeting you: `reach` says what, and what a person can do.",
                    "inputSchema": {
                        "type": "object",
                        "properties": { "card": { "type": "string" }, "description": { "type": "string" } },
                        "required": ["card"],
                        "additionalProperties": false
                    }
                },
                {
                    "name": "peers",
                    "description": "List the members this session knows, with their handles and descriptions. Only one with status `online` is known to be present; one that is `unreachable` could not be reached last time, and one that is `gone` has left. A member's path is direct, or relay when messages to it pass through a relay; it is null until you have a connection to that member, which a send opens. An empty list means that nobody has been reached yet, or nobody for an hour; if others have joined, `estafette doctor acme` in a shell tells why.",
                    "inputSchema": no_input
                },
                {
                    "name": "send",
                    "description": "Send a text message to one member who is present, by handle. Returns whether it was delivered; nothing waits for a member who is away.",
                    "inputSchema": {
                        "type": "object",
                        "properties": { "to": recipient, "body": { "type": "string" } },
                        "required": ["to", "body"],
                        "additionalProperties": false
                    }
                },
                {
                    "name": "broadcast",
                    "description": "Send one text message to several members by handle. Returns one result per member.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "to": { "type": "array", "items": recipient },
                            "body": { "type": "string" }
                        },
                        "required": ["to", "body"],
                        "additionalProperties": false
                    }
                },
                {
                    "name": "inbox",
                    "description": "Read the messages handed to you since `init`. They do not outlive this server. Use `since` to read only newer ones.",
                    "inputSchema": {
                        "type": "object",
                        "properties": { "since": { "type": "integer", "minimum": 0 } },
                        "additionalProperties": false
                    }
                },
                {
                    "name": "create_card",
                    "description": "Create an identity card here, with the handle others will see. Then call init with it.",
                    "inputSchema": {
                        "type": "object",
                        "properties": { "card": { "type": "string" }, "handle": { "type": "string" } },
                        "required": ["card", "handle"],
                        "additionalProperties": false
                    }
                }
            ])
        );
    }
}
