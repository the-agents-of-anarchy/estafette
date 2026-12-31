#![expect(
    clippy::disallowed_methods,
    reason = "here the sockets of the inbox stand"
)]

use std::collections::VecDeque;
use std::fmt;
use std::fs;
use std::future::pending;
use std::io;
use std::num::NonZeroU64;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::UnixStream as StandardUnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{SetOnce, watch};
use tokio::task::{JoinHandle, JoinSet};

use crate::clock::{MonotonicClock, paused_for};
use crate::dirs::{Directories, RUNTIME_DIRECTORY_VARIABLE};
use crate::event::InboxEvent;
use crate::inbox::buffer::{InboxBuffer, InboxFrame, ReceivedMessage};
use crate::inbox::whose::{NotAttached, TellsWhose, Whose};
use estafette_private_entry::{OWNER_ONLY_FILE_MODE, remove_file_if_present, with_cleanup_outcome};
use estafette_trace::WITHHELD_FROM_STARTED_PROGRAMS;

const MAX_REQUEST_LINE_BYTES: u64 = 64;
const DISCARDED_INPUT_CHUNK_BYTES: usize = 64;
const ACCEPT_RETRY_DELAY: Duration = Duration::from_millis(100);
const LINE_END: u8 = b'\n';
const PROCESS_STATUS_PROGRAM: &str = "ps";
const PROCESS_FOUND_EXIT_CODE: i32 = 0;
const PROCESS_STATUS_PROCESS_ID_FLAG: &str = "-p";

/// Answers whether a process with a given id exists, supplied by the composition root.
pub trait ProcessTable {
    /// Whether a process with this id is known to be running, which it is not where the table does not tell.
    fn is_known_to_run(&self, process_id: u32) -> bool;
}

/// The inbox socket could not be made ready.
#[derive(Debug)]
pub enum InboxSocketError {
    ClearStaleSockets { path: PathBuf, source: io::Error },
    SocketNameHeld { path: PathBuf, directory: PathBuf },
    Bind { path: PathBuf, source: io::Error },
    PathTooLong { path: PathBuf, source: io::Error },
    RestrictPermissions { path: PathBuf, source: io::Error },
}

impl fmt::Display for InboxSocketError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ClearStaleSockets { path, source } => {
                write!(
                    formatter,
                    "cannot clear stale sockets in {}: {source}",
                    path.display()
                )
            }
            Self::SocketNameHeld { path, directory } => {
                write!(
                    formatter,
                    "another process listens on {}, so this session would take its place: containers that share the runtime directory {} can name their sockets alike, so give each its own through {RUNTIME_DIRECTORY_VARIABLE}",
                    path.display(),
                    directory.display()
                )
            }
            Self::Bind { path, source } => {
                write!(formatter, "cannot listen on {}: {source}", path.display())
            }
            Self::PathTooLong { path, source } => {
                write!(
                    formatter,
                    "cannot listen on {}: {source}; give the runtime directory a shorter path through {RUNTIME_DIRECTORY_VARIABLE}",
                    path.display()
                )
            }
            Self::RestrictPermissions { path, source } => {
                write!(
                    formatter,
                    "cannot restrict {} to its owner: {source}",
                    path.display()
                )
            }
        }
    }
}

impl std::error::Error for InboxSocketError {}

/// The operating system's process table, read through `ps -p`, which sees nothing of what this process was handed for itself.
pub struct OperatingSystemProcessTable;

impl ProcessTable for OperatingSystemProcessTable {
    fn is_known_to_run(&self, process_id: u32) -> bool {
        let mut command = Command::new(PROCESS_STATUS_PROGRAM);
        for variable in WITHHELD_FROM_STARTED_PROGRAMS {
            command.env_remove(variable.name());
        }
        command
            .args([PROCESS_STATUS_PROCESS_ID_FLAG, &process_id.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.code() == Some(PROCESS_FOUND_EXIT_CODE))
    }
}

/// The first line of a client as it is written.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RequestLine {
    since: Option<u64>,
    #[serde(default)]
    whose: bool,
}

/// What a client asks for.
enum ClientRequest {
    /// The frames after a seq, and where the client asks that too, whose the server is before them and at each change but its end, and in each frame whom its message was sent to.
    Frames { since: u64, asks_whose: bool },
    /// Whose the server is now, and nothing more.
    Look,
}

impl RequestLine {
    /// What the line asks for, none where it asks for nothing.
    const fn asked(&self) -> Option<ClientRequest> {
        match (self.since, self.whose) {
            (Some(since), asks_whose) => Some(ClientRequest::Frames { since, asks_whose }),
            (None, true) => Some(ClientRequest::Look),
            (None, false) => None,
        }
    }
}

/// The line that tells a client whose the server is and, where so, that no client takes up its messages.
#[derive(Serialize)]
struct WhoseLine<'told> {
    #[serde(flatten)]
    whose: &'told Whose,
    #[serde(skip_serializing_if = "Option::is_none")]
    attached: Option<NotAttached>,
}

/// Accepts the next client of the socket.
trait ClientAcceptor: Send + 'static {
    /// Waits for the next client and returns its stream.
    fn accept_client(&self) -> impl Future<Output = io::Result<UnixStream>> + Send;
}

impl ClientAcceptor for UnixListener {
    async fn accept_client(&self) -> io::Result<UnixStream> {
        self.accept().await.map(|(stream, _)| stream)
    }
}

/// Where the socket records what it does: each frame delivered, each client connected and gone, and each failure to accept one.
type InboxRecord = Box<dyn Fn(InboxEvent) + Send + Sync>;

/// What the accept task and every client task share.
struct Shared {
    buffer: Mutex<InboxBuffer>,
    newest_seq: watch::Sender<u64>,
    clients: watch::Sender<usize>,
    /// The server of this socket, held weakly, since the server holds the socket.
    server: SetOnce<Weak<dyn TellsWhose>>,
    record: InboxRecord,
}

impl Shared {
    /// Whose the server is now, none once it is gone.
    async fn whose_now(&self) -> Option<Whose> {
        let server = self.server.wait().await.upgrade()?;
        Some(server.whose())
    }

    /// Whose the server is where that is something else than what a client that follows it was told, none at the server's end.
    async fn whose_anew(&self, told: Option<&Whose>) -> Option<Whose> {
        self.whose_now()
            .await
            .and_then(Whose::told_to_a_follower)
            .filter(|whose| told != Some(whose))
    }

    /// Waits until there is something else to tell of whose the server is than what a client that follows it was told; the server is not held meanwhile.
    async fn wait_for_whose_anew(&self, told: Option<&Whose>) {
        let server = self.server.wait().await;
        loop {
            let Some(changed) = server.upgrade().map(|server| server.next_change()) else {
                return pending().await;
            };
            if self.whose_anew(told).await.is_some() {
                return;
            }
            changed.await;
        }
    }

    /// That no client is attached, where none is.
    fn not_attached(&self) -> Option<NotAttached> {
        (!is_any_client(*self.clients.borrow())).then_some(NotAttached)
    }

    /// The line that tells a client whose the server is.
    fn line_of<'told>(&self, whose: &'told Whose) -> WhoseLine<'told> {
        WhoseLine {
            whose,
            attached: self.not_attached(),
        }
    }
}

/// The guard of the mutex, taken even when another holder panicked.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The count of a client that sent its `since` line in the number of attached clients, held while it is served.
struct Attachment {
    shared: Arc<Shared>,
}

impl Attachment {
    /// Counts one more attached client and records it.
    fn begin(shared: Arc<Shared>) -> Self {
        let clients = clients_after(&shared.clients, |clients| clients.saturating_add(1));
        (shared.record)(InboxEvent::ClientConnected { clients });
        Self { shared }
    }
}

impl Drop for Attachment {
    fn drop(&mut self) {
        let clients = clients_after(&self.shared.clients, |clients| clients.saturating_sub(1));
        (self.shared.record)(InboxEvent::ClientGone { clients });
    }
}

/// Whether the count holds at least one attached client (spec 3.11).
const fn is_any_client(clients: usize) -> bool {
    clients > 0
}

/// Changes the count of attached clients and returns the count it left.
fn clients_after(clients: &watch::Sender<usize>, change: impl FnOnce(usize) -> usize) -> usize {
    let mut changed = 0;
    clients.send_modify(|clients| {
        *clients = change(*clients);
        changed = *clients;
    });
    changed
}

/// Whether at least one client is attached, and the moments that changes.
pub struct Attached {
    clients: watch::Receiver<usize>,
    observed: bool,
}

impl Attached {
    /// Starts watching the count of attached clients from its present value.
    fn watching(clients: watch::Receiver<usize>) -> Self {
        let observed = is_any_client(*clients.borrow());
        Self { clients, observed }
    }

    /// Whether at least one client is attached now.
    #[must_use]
    pub fn is_attached(&self) -> bool {
        is_any_client(*self.clients.borrow())
    }

    /// Waits for the first client to attach or the last to disconnect and returns the new state.
    ///
    /// # Errors
    ///
    /// Fails when the socket has been dropped.
    pub async fn changed(&mut self) -> Result<bool, watch::error::RecvError> {
        loop {
            self.clients.changed().await?;
            let now = self.is_attached();
            if now != self.observed {
                self.observed = now;
                return Ok(now);
            }
        }
    }
}

/// The inbox socket of one process: listening, replaying and streaming frames, removed when dropped.
pub struct InboxSocket {
    socket_path: PathBuf,
    shared: Arc<Shared>,
    accept_task: JoinHandle<()>,
}

impl InboxSocket {
    /// Removes stale sockets, listens on this process's socket, and serves clients, recording what it does; must run inside a tokio runtime.
    ///
    /// # Errors
    ///
    /// Fails when another process listens on this process's socket, a stale socket cannot be removed, or the socket cannot be bound and restricted to 0600.
    pub fn start(
        directories: &Directories,
        process_id: u32,
        processes: &impl ProcessTable,
        clock: MonotonicClock,
        record: impl Fn(InboxEvent) + Send + Sync + 'static,
    ) -> Result<Self, InboxSocketError> {
        let socket_path = directories.inbox_socket_file(process_id);
        remove_stale_sockets(directories, process_id, processes)?;
        let listener = bind_owner_only(directories, &socket_path)?;
        Ok(Self::serving(
            socket_path,
            listener,
            Box::new(record),
            clock,
        ))
    }

    /// Serves clients accepted from `acceptor` on a task of its own.
    fn serving(
        socket_path: PathBuf,
        acceptor: impl ClientAcceptor,
        record: InboxRecord,
        clock: MonotonicClock,
    ) -> Self {
        let shared = Arc::new(Shared {
            buffer: Mutex::new(InboxBuffer::new()),
            newest_seq: watch::Sender::new(0),
            clients: watch::Sender::new(0),
            server: SetOnce::new(),
            record,
        });
        let accept_task = tokio::spawn(accept_clients(acceptor, Arc::clone(&shared), clock));
        Self {
            socket_path,
            shared,
            accept_task,
        }
    }

    /// Numbers the message, buffers it, streams it to every attached client, records its delivery, and returns whether a client was attached, the value the record carries.
    #[must_use]
    pub fn publish(&self, message: ReceivedMessage) -> bool {
        let frame = locked(&self.shared.buffer).push(message);
        let attached = is_any_client(*self.shared.clients.borrow());
        self.shared.newest_seq.send_replace(frame.seq());
        (self.shared.record)(InboxEvent::frame_delivered(
            frame.id(),
            frame.seq(),
            attached,
        ));
        attached
    }

    /// Whether at least one client is attached, updated when the first has sent its `since` line and when the last disconnects.
    #[must_use]
    pub fn attached(&self) -> Attached {
        Attached::watching(self.shared.clients.subscribe())
    }

    /// That no client is attached now, where none is.
    pub(crate) fn not_attached(&self) -> Option<NotAttached> {
        self.shared.not_attached()
    }

    /// Has the clients that ask whose this socket's server is told by the server, the first one given staying.
    pub(crate) fn tell_whose_by(&self, server: &Arc<impl TellsWhose + 'static>) {
        let server = Arc::downgrade(server);
        drop(self.shared.server.set(server));
    }

    /// The oldest buffered frames with seq greater than `since`, that many at most, oldest first, and the seq of the newest frame published, 0 before the first, removing nothing.
    #[must_use]
    pub fn next_frames(&self, since: u64, most: usize) -> (Vec<InboxFrame>, u64) {
        let buffer = locked(&self.shared.buffer);
        (buffer.next_frames(since, most), buffer.newest_seq())
    }

    /// That many of the newest buffered frames, oldest first, and the seq of the newest frame published, 0 before the first, removing nothing.
    #[must_use]
    pub fn newest_frames(&self, count: NonZeroU64) -> (Vec<InboxFrame>, u64) {
        let buffer = locked(&self.shared.buffer);
        let newest = buffer.newest_seq();
        (
            buffer.frames_since(newest.saturating_sub(count.get())),
            newest,
        )
    }
}

impl Drop for InboxSocket {
    fn drop(&mut self) {
        self.accept_task.abort();
        drop(fs::remove_file(&self.socket_path));
    }
}

/// Clears this process's socket name, then removes each other socket nobody listens on whose process is not known to run.
fn remove_stale_sockets(
    directories: &Directories,
    own_process_id: u32,
    processes: &impl ProcessTable,
) -> Result<(), InboxSocketError> {
    clear_own_name(directories, own_process_id)?;
    let clear_failure = clearing_failure_in(directories);
    for entry in fs::read_dir(directories.runtime_directory()).map_err(&clear_failure)? {
        let path = entry.map_err(&clear_failure)?.path();
        let is_of_an_ended_process = socket_owner_process_id(directories, &path)
            .is_some_and(|process_id| !processes.is_known_to_run(process_id));
        if is_of_an_ended_process && matches!(listener_at(&path), Listener::Nobody) {
            remove_file_if_present(&path).map_err(&clear_failure)?;
        }
    }
    Ok(())
}

/// Removes a socket nobody listens on from this process's name, refusing when another process listens there.
fn clear_own_name(directories: &Directories, own_process_id: u32) -> Result<(), InboxSocketError> {
    let path = directories.inbox_socket_file(own_process_id);
    match listener_at(&path) {
        Listener::Answers => Err(name_held(directories, &path)),
        Listener::Nobody => remove_file_if_present(&path).map_err(clearing_failure_in(directories)),
        Listener::Unknown => Ok(()),
    }
}

/// The refusal of a start whose socket name another process holds, naming the runtime directory they share.
fn name_held(directories: &Directories, socket_path: &Path) -> InboxSocketError {
    InboxSocketError::SocketNameHeld {
        path: socket_path.to_path_buf(),
        directory: directories.runtime_directory().to_path_buf(),
    }
}

/// What a connection to a socket path shows about who listens there.
enum Listener {
    Answers,
    Nobody,
    Unknown,
}

/// Connects to the path once, finding nobody where the connection is refused or the file is no socket.
fn listener_at(path: &Path) -> Listener {
    match StandardUnixStream::connect(path) {
        Ok(_) => Listener::Answers,
        Err(failure)
            if failure.kind() == io::ErrorKind::ConnectionRefused
                || !fs::metadata(path).is_ok_and(|file| file.file_type().is_socket()) =>
        {
            Listener::Nobody
        }
        Err(_) => Listener::Unknown,
    }
}

/// The error that names the runtime directory and the failure met while clearing it.
fn clearing_failure_in(directories: &Directories) -> impl Fn(io::Error) -> InboxSocketError + '_ {
    |source| InboxSocketError::ClearStaleSockets {
        path: directories.runtime_directory().to_path_buf(),
        source,
    }
}

/// The process id a socket path names, when the path is the inbox socket of that process.
fn socket_owner_process_id(directories: &Directories, path: &Path) -> Option<u32> {
    let process_id: u32 = path.file_stem()?.to_str()?.parse().ok()?;
    (directories.inbox_socket_file(process_id) == path).then_some(process_id)
}

/// Names a failed bind: a name taken since it was judged is one held, and an input the system refuses is a path that no socket address holds.
fn socket_not_bound(
    directories: &Directories,
    socket_path: &Path,
    source: io::Error,
) -> InboxSocketError {
    let path = socket_path.to_path_buf();
    match source.kind() {
        io::ErrorKind::AddrInUse => name_held(directories, socket_path),
        io::ErrorKind::InvalidInput => InboxSocketError::PathTooLong { path, source },
        _ => InboxSocketError::Bind { path, source },
    }
}

/// Binds the socket and restricts it to its owner, removing it again when the restriction fails and refusing a name taken since it was judged as one held.
fn bind_owner_only(
    directories: &Directories,
    socket_path: &Path,
) -> Result<UnixListener, InboxSocketError> {
    let listener = UnixListener::bind(socket_path)
        .map_err(|source| socket_not_bound(directories, socket_path, source))?;
    fs::set_permissions(
        socket_path,
        fs::Permissions::from_mode(OWNER_ONLY_FILE_MODE),
    )
    .map_err(|source| InboxSocketError::RestrictPermissions {
        path: socket_path.to_path_buf(),
        source: with_cleanup_outcome(source, socket_path, remove_file_if_present(socket_path)),
    })?;
    Ok(listener)
}

/// Accepts clients for as long as the socket lives, recording each accept failure and retrying after a delay.
async fn accept_clients(acceptor: impl ClientAcceptor, shared: Arc<Shared>, clock: MonotonicClock) {
    let mut clients = JoinSet::new();
    loop {
        tokio::select! {
            accepted = acceptor.accept_client() => match accepted {
                Ok(stream) => {
                    clients.spawn(serve_client(stream, Arc::clone(&shared)));
                }
                Err(failure) => {
                    (shared.record)(InboxEvent::AcceptFailed(failure));
                    paused_for(&*clock, ACCEPT_RETRY_DELAY).await;
                }
            },
            Some(_) = clients.join_next() => {}
        }
    }
}

/// Gives a client what its first line asks for, nothing where that line cannot be read.
async fn serve_client(stream: UnixStream, shared: Arc<Shared>) {
    let newest_seq = shared.newest_seq.subscribe();
    let (read_half, mut writer) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let served = match read_request(&mut reader).await {
        Some(ClientRequest::Frames { since, asks_whose }) => {
            stream_frames((reader, writer), shared, newest_seq, since, asks_whose).await
        }
        Some(ClientRequest::Look) => write_whose_now(&mut writer, &shared).await,
        None => Ok(()),
    };
    drop(served);
}

/// Tells a client that only looks whose the server is now.
async fn write_whose_now(
    writer: &mut (impl AsyncWrite + Unpin),
    shared: &Shared,
) -> io::Result<()> {
    match shared.whose_now().await {
        Some(whose) => write_line(writer, &shared.line_of(&whose)).await,
        None => Ok(()),
    }
}

/// Counts a client as attached and sends it the buffered frames after its seq and every frame published later, until it disconnects, and where it asks whose the server is that before them and anew at each change but the end, a change being looked for only after the waiting frames are taken, so that no frame goes ahead of a change that came before it, and in each frame whom its message was sent to.
async fn stream_frames(
    (mut reader, mut writer): (BufReader<impl AsyncRead + Unpin>, impl AsyncWrite + Unpin),
    shared: Arc<Shared>,
    mut newest_seq: watch::Receiver<u64>,
    since: u64,
    asks_whose: bool,
) -> io::Result<()> {
    let _attachment = Attachment::begin(Arc::clone(&shared));
    let mut last_sent = since;
    let mut told = None;
    let mut waiting = VecDeque::new();
    loop {
        if waiting.is_empty() {
            waiting = locked(&shared.buffer).frames_since(last_sent).into();
        }
        if asks_whose && let Some(whose) = shared.whose_anew(told.as_ref()).await {
            write_line(&mut writer, &shared.line_of(&whose)).await?;
            told = Some(whose);
        } else if let Some(frame) = waiting.pop_front() {
            if asks_whose {
                write_line(&mut writer, &frame.naming_its_recipient()).await?;
            } else {
                write_line(&mut writer, &frame).await?;
            }
            last_sent = frame.seq();
        } else {
            tokio::select! {
                changed = newest_seq.changed() => if changed.is_err() { return Ok(()); },
                () = shared.wait_for_whose_anew(told.as_ref()), if asks_whose => {}
                () = wait_for_disconnect(&mut reader) => return Ok(()),
            }
        }
    }
}

/// What a client asks for in its first line, or none when the line cannot be read or asks for nothing.
async fn read_request(reader: &mut BufReader<impl AsyncRead + Unpin>) -> Option<ClientRequest> {
    let mut line = String::new();
    reader
        .take(MAX_REQUEST_LINE_BYTES)
        .read_line(&mut line)
        .await
        .ok()?;
    serde_json::from_str::<RequestLine>(&line).ok()?.asked()
}

/// Writes what a client is told as one terminated line.
async fn write_line(
    writer: &mut (impl AsyncWrite + Unpin),
    told: &(impl Serialize + Sync),
) -> io::Result<()> {
    let mut line = serde_json::to_vec(told)?;
    line.push(LINE_END);
    writer.write_all(&line).await
}

/// Returns when the client closes its end, discarding anything it sends.
async fn wait_for_disconnect(reader: &mut BufReader<impl AsyncRead + Unpin>) {
    let mut discarded = [0_u8; DISCARDED_INPUT_CHUNK_BYTES];
    while reader.read(&mut discarded).await.is_ok_and(|read| read > 0) {}
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::clock::{MonotonicTime, RuntimeClock, WorldInstant};
    use crate::dirs::OperatingSystemFilesystem;
    use crate::dirs::scratch::scratch_environment;
    use crate::event::Event;
    use crate::inbox::buffer::INBOX_BUFFER_CAPACITY;
    use crate::inbox::buffer::tests::{RECEIVED_AT_BASE, SENT_AT_BASE, message_number};
    use crate::inbox::whose::{Membership, NextChange};
    use crate::next_change::next_change_of;
    use crate::test_waits::{
        OrFailTheTest, RecordedEvent, answered_within, next_recorded_of_any_name,
    };
    use serde_json::Value;
    use std::cell::RefCell;
    use std::os::unix::net::UnixListener as StandardUnixListener;
    use tokio::sync::mpsc;

    const OWN_PROCESS_ID: u32 = 4_242;
    const DEAD_PROCESS_ID: u32 = 7_001;
    const NO_PERMISSION_BITS: u32 = 0o000;
    const READ_DEADLINE: Duration = Duration::from_secs(5);

    struct RunningProcesses(Vec<u32>);

    impl ProcessTable for RunningProcesses {
        fn is_known_to_run(&self, process_id: u32) -> bool {
            self.0.contains(&process_id)
        }
    }

    pub(in crate::inbox) fn scratch_directories(test_name: &str) -> Directories {
        let root =
            crate::fresh_root_for_a_socket::fresh_root_for_a_socket(&format!("e15-{test_name}"))
                .unwrap();
        Directories::establish(
            scratch_environment(&root),
            &OperatingSystemFilesystem::of_this_process().unwrap(),
        )
        .unwrap()
    }

    fn publish_message_number(socket: &InboxSocket, n: u64) {
        let _attached = socket.publish(message_number(n));
    }

    pub(in crate::inbox) fn started(directories: &Directories) -> InboxSocket {
        InboxSocket::start(
            directories,
            OWN_PROCESS_ID,
            &RunningProcesses(vec![OWN_PROCESS_ID]),
            Arc::new(RuntimeClock),
            |_failure| {},
        )
        .unwrap()
    }

    async fn connect_with_since(socket_path: &Path, since: u64) -> BufReader<UnixStream> {
        let mut stream = UnixStream::connect(socket_path).await.unwrap();
        stream
            .write_all(format!("{{\"since\": {since}}}\n").as_bytes())
            .await
            .unwrap();
        BufReader::new(stream)
    }

    async fn next_frame(client: &mut BufReader<UnixStream>) -> serde_json::Value {
        let mut line = String::new();
        answered_within(
            READ_DEADLINE,
            "line of the inbox socket",
            client.read_line(&mut line),
        )
        .await
        .or_fail_the_test()
        .unwrap();
        serde_json::from_str(&line).unwrap()
    }

    async fn next_seq(client: &mut BufReader<UnixStream>) -> u64 {
        next_frame(client).await["seq"].as_u64().unwrap()
    }

    #[tokio::test]
    async fn spec_3_15_test_11_since_3_after_5_frames_replays_4_and_5_then_live_6() {
        let directories = scratch_directories("test11");
        let socket = started(&directories);
        for n in 1..=5 {
            publish_message_number(&socket, n);
        }
        let mut client =
            connect_with_since(&directories.inbox_socket_file(OWN_PROCESS_ID), 3).await;
        assert_eq!(next_seq(&mut client).await, 4);
        assert_eq!(next_seq(&mut client).await, 5);
        publish_message_number(&socket, 6);
        assert_eq!(next_seq(&mut client).await, 6);
    }

    #[tokio::test]
    async fn spec_3_11_each_client_gets_its_own_replay_from_its_own_since() {
        let directories = scratch_directories("two-clients");
        let socket = started(&directories);
        for n in 1..=5 {
            publish_message_number(&socket, n);
        }
        let path = directories.inbox_socket_file(OWN_PROCESS_ID);
        let mut from_start = connect_with_since(&path, 0).await;
        let mut from_four = connect_with_since(&path, 4).await;
        assert_eq!(next_seq(&mut from_four).await, 5);
        for expected in 1..=5 {
            assert_eq!(next_seq(&mut from_start).await, expected);
        }
        publish_message_number(&socket, 6);
        assert_eq!(next_seq(&mut from_four).await, 6);
        assert_eq!(next_seq(&mut from_start).await, 6);
    }

    #[tokio::test]
    async fn spec_3_11_a_frame_carries_the_six_spec_keys() {
        let directories = scratch_directories("frame-keys");
        let socket = started(&directories);
        publish_message_number(&socket, 7);
        let mut client =
            connect_with_since(&directories.inbox_socket_file(OWN_PROCESS_ID), 0).await;
        assert_eq!(
            next_frame(&mut client).await,
            serde_json::json!({
                "seq": 1, "id": "00000000-0000-0000-0000-000000000007", "from": "from-7", "body": "body-7",
                "sent_at": 1_007, "received_at": 2_007,
            })
        );
    }

    /// How often a line and a message are left to wait together: chosen, so that an order left to chance shows.
    const TIMES_BOTH_WAIT: u64 = 32;
    /// The length of a text that no system's socket holds unread: chosen, above the buffers of Linux and macOS.
    const LONGER_THAN_A_SOCKET_HOLDS: usize = 1 << 20;

    /// A server that has joined under the name the test gives it.
    struct ServerNamedByTheTest(watch::Sender<String>);

    impl TellsWhose for ServerNamedByTheTest {
        fn whose(&self) -> Whose {
            Whose {
                mark: None,
                membership: Membership::Joined {
                    name: self.0.borrow().clone(),
                    known_as: None,
                },
                network: None,
            }
        }

        fn next_change(&self) -> NextChange {
            Box::pin(next_change_of(&self.0))
        }
    }

    /// An inbox socket whose server has joined as anna, that server, and a client that asks whose it is and has been told.
    async fn followed_as_anna(
        test_name: &str,
    ) -> (
        InboxSocket,
        Arc<ServerNamedByTheTest>,
        BufReader<UnixStream>,
    ) {
        let directories = scratch_directories(test_name);
        let socket = started(&directories);
        let server = Arc::new(ServerNamedByTheTest(watch::Sender::new("anna".to_owned())));
        socket.tell_whose_by(&server);
        let mut stream = UnixStream::connect(directories.inbox_socket_file(OWN_PROCESS_ID))
            .await
            .unwrap();
        stream
            .write_all(b"{\"since\":0,\"whose\":true}\n")
            .await
            .unwrap();
        let mut client = BufReader::new(stream);
        assert_eq!(
            next_frame(&mut client).await,
            serde_json::json!({ "name": "anna" })
        );
        (socket, server, client)
    }

    /// Publishes the first message, whose text the socket goes on writing until the client reads on.
    fn publish_a_first_message_no_socket_holds(socket: &InboxSocket) {
        let _attached = socket.publish(ReceivedMessage {
            body: "x".repeat(LONGER_THAN_A_SOCKET_HOLDS),
            ..message_number(1)
        });
    }

    /// Waits until the client has some of the first message, reading none of it off.
    async fn wait_for_the_first_message_to_begin(client: &mut BufReader<UnixStream>) {
        answered_within(
            READ_DEADLINE,
            "beginning of the first message",
            client.fill_buf(),
        )
        .await
        .or_fail_the_test()
        .unwrap();
    }

    #[tokio::test]
    async fn spec_3_11_a_client_slow_to_read_gets_each_message_that_waited_as_the_buffer_drops_it()
    {
        const ARRIVING_MEANWHILE: u64 = 5;
        let directories = scratch_directories("slow-client");
        let socket = started(&directories);
        let kept = u64::try_from(INBOX_BUFFER_CAPACITY).unwrap();
        publish_a_first_message_no_socket_holds(&socket);
        for n in 2..=kept {
            publish_message_number(&socket, n);
        }
        let mut client =
            connect_with_since(&directories.inbox_socket_file(OWN_PROCESS_ID), 0).await;
        wait_for_the_first_message_to_begin(&mut client).await;

        for n in 1..=ARRIVING_MEANWHILE {
            publish_message_number(&socket, kept + n);
        }

        for expected in 1..=kept + ARRIVING_MEANWHILE {
            assert_eq!(next_seq(&mut client).await, expected);
        }
    }

    #[tokio::test]
    async fn the_server_says_point_2a_a_changed_line_comes_before_a_message_that_waits_with_it() {
        let (socket, server, mut client) = followed_as_anna("line-first").await;

        for time in 1..=TIMES_BOTH_WAIT {
            let name = format!("ben-{time}");
            publish_message_number(&socket, time);
            server.0.send_replace(name.clone());

            assert_eq!(
                next_frame(&mut client).await,
                serde_json::json!({ "name": name }),
                "time {time}"
            );
            assert_eq!(next_seq(&mut client).await, time);
        }
    }

    #[tokio::test]
    async fn the_server_says_point_2a_a_line_that_changes_while_a_message_is_written_comes_before_the_next_message()
     {
        let (socket, server, mut client) = followed_as_anna("line-between").await;
        publish_a_first_message_no_socket_holds(&socket);
        publish_message_number(&socket, 2);
        wait_for_the_first_message_to_begin(&mut client).await;

        server.0.send_replace("ben".to_owned());

        assert_eq!(next_seq(&mut client).await, 1);
        assert_eq!(
            next_frame(&mut client).await,
            serde_json::json!({ "name": "ben" })
        );
        assert_eq!(next_seq(&mut client).await, 2);
    }

    #[tokio::test]
    async fn spec_3_11_attached_is_true_from_the_first_connect_to_the_last_disconnect() {
        let directories = scratch_directories("attached");
        let socket = started(&directories);
        let mut attached = socket.attached();
        assert!(!attached.is_attached());
        let path = directories.inbox_socket_file(OWN_PROCESS_ID);
        let first = connect_with_since(&path, 0).await;
        assert!(
            answered_within(
                READ_DEADLINE,
                "attachment of the first client",
                attached.changed()
            )
            .await
            .or_fail_the_test()
            .unwrap()
        );
        let mut second = connect_with_since(&path, 0).await;
        drop(first);
        publish_message_number(&socket, 1);
        assert_eq!(next_seq(&mut second).await, 1);
        assert!(attached.is_attached());
        drop(second);
        assert!(
            !answered_within(
                READ_DEADLINE,
                "detachment of the last client",
                attached.changed()
            )
            .await
            .or_fail_the_test()
            .unwrap()
        );
    }

    async fn bytes_received_after_sending(
        request: &[u8],
        directories: &Directories,
        socket: &InboxSocket,
    ) -> Vec<u8> {
        publish_message_number(socket, 1);
        let mut stream = UnixStream::connect(directories.inbox_socket_file(OWN_PROCESS_ID))
            .await
            .unwrap();
        stream.write_all(request).await.unwrap();
        let mut received = Vec::new();
        answered_within(
            READ_DEADLINE,
            "close of the connection by the socket",
            tokio::io::AsyncReadExt::read_to_end(&mut stream, &mut received),
        )
        .await
        .or_fail_the_test()
        .unwrap();
        received
    }

    #[tokio::test]
    async fn spec_3_11_a_request_that_is_not_since_json_closes_the_connection_with_nothing_written()
    {
        let directories = scratch_directories("bad-request");
        let socket = started(&directories);
        let received =
            bytes_received_after_sending(b"{\"since\": \"three\"}\n", &directories, &socket).await;
        assert_eq!(received, Vec::<u8>::new());
    }

    #[tokio::test]
    async fn spec_3_11_a_request_with_an_unknown_key_closes_the_connection_with_nothing_written() {
        let directories = scratch_directories("unknown-key");
        let socket = started(&directories);
        let received =
            bytes_received_after_sending(b"{\"since\": 0, \"extra\": 1}\n", &directories, &socket)
                .await;
        assert_eq!(received, Vec::<u8>::new());
    }

    #[tokio::test]
    async fn spec_3_11_a_request_line_over_the_limit_closes_the_connection_with_nothing_written() {
        let directories = scratch_directories("oversize-line");
        let socket = started(&directories);
        let padding = " ".repeat(usize::try_from(MAX_REQUEST_LINE_BYTES).unwrap());
        let request = format!("{{\"since\": 0{padding}}}\n");
        let received =
            bytes_received_after_sending(request.as_bytes(), &directories, &socket).await;
        assert_eq!(received, Vec::<u8>::new());
    }

    #[tokio::test]
    async fn spec_3_11_since_at_the_newest_seq_replays_nothing_and_the_next_frame_is_live() {
        let directories = scratch_directories("since-newest");
        let socket = started(&directories);
        for n in 1..=5 {
            publish_message_number(&socket, n);
        }
        let mut client =
            connect_with_since(&directories.inbox_socket_file(OWN_PROCESS_ID), 5).await;
        publish_message_number(&socket, 6);
        assert_eq!(next_seq(&mut client).await, 6);
    }

    #[tokio::test]
    async fn spec_3_11_a_client_that_disconnects_before_any_request_never_attaches() {
        let directories = scratch_directories("early-eof");
        let (sink, mut recorded) = recording_events();
        let _socket = InboxSocket::start(
            &directories,
            OWN_PROCESS_ID,
            &RunningProcesses(vec![OWN_PROCESS_ID]),
            Arc::new(RuntimeClock),
            sink,
        )
        .unwrap();
        let path = directories.inbox_socket_file(OWN_PROCESS_ID);

        drop(UnixStream::connect(&path).await.unwrap());
        let _first = connect_with_since(&path, 0).await;
        let first_connected = next_recorded_of_any_name(&mut recorded)
            .await
            .or_fail_the_test();
        let _second = connect_with_since(&path, 0).await;
        let second_connected = next_recorded_of_any_name(&mut recorded)
            .await
            .or_fail_the_test();

        assert_eq!(
            [first_connected, second_connected],
            [
                ("inbox.client_connected", vec![("clients", Value::from(1))]),
                ("inbox.client_connected", vec![("clients", Value::from(2))]),
            ]
        );
    }

    #[tokio::test]
    async fn session_handed_decision_18_a_client_counts_from_its_since_line_and_a_look_never() {
        let directories = scratch_directories("look");
        let (sink, mut recorded) = recording_events();
        let socket = InboxSocket::start(
            &directories,
            OWN_PROCESS_ID,
            &RunningProcesses(vec![OWN_PROCESS_ID]),
            Arc::new(RuntimeClock),
            sink,
        )
        .unwrap();
        let path = directories.inbox_socket_file(OWN_PROCESS_ID);

        let _look_held_open = UnixStream::connect(&path).await.unwrap();
        let client = connect_with_since(&path, 0).await;
        let connected = next_recorded_of_any_name(&mut recorded)
            .await
            .or_fail_the_test();
        let attached_with_the_client = socket.attached().is_attached();
        drop(client);
        let gone = next_recorded_of_any_name(&mut recorded)
            .await
            .or_fail_the_test();

        assert_eq!(
            [connected, gone],
            [
                ("inbox.client_connected", vec![("clients", Value::from(1))]),
                ("inbox.client_gone", vec![("clients", Value::from(0))]),
            ]
        );
        assert!(attached_with_the_client);
        assert!(!socket.attached().is_attached());
    }

    #[tokio::test]
    async fn spec_3_11_the_socket_is_mode_0600_and_gone_after_exit() {
        let directories = scratch_directories("mode-and-exit");
        let socket = started(&directories);
        let path = directories.inbox_socket_file(OWN_PROCESS_ID);
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        drop(socket);
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn spec_3_3_start_removes_sockets_of_dead_processes_and_keeps_live_ones() {
        const LIVE: u32 = 7_002;
        let directories = scratch_directories("stale");
        let own = directories.inbox_socket_file(OWN_PROCESS_ID);
        let runtime = own.parent().unwrap().to_path_buf();
        let dead = directories.inbox_socket_file(DEAD_PROCESS_ID);
        let live = directories.inbox_socket_file(LIVE);
        let unrelated = [
            runtime.join("notes.txt"),
            runtime.join("abc.sock"),
            runtime.join("7003.sock.bak"),
        ];
        for path in [&dead, &live, &own].into_iter().chain(unrelated.iter()) {
            fs::write(path, b"").unwrap();
        }
        let processes = RunningProcesses(vec![OWN_PROCESS_ID, LIVE]);
        let _socket = InboxSocket::start(
            &directories,
            OWN_PROCESS_ID,
            &processes,
            Arc::new(RuntimeClock),
            |_failure| {},
        )
        .unwrap();
        assert!(!dead.exists());
        assert!(live.exists());
        assert!(unrelated.iter().all(|path| path.exists()));
        UnixStream::connect(&own).await.unwrap();
    }

    #[tokio::test]
    async fn a_key_is_handed_in_point_1a_a_start_that_clears_dead_sockets_leaves_the_lock_of_every_key_held_or_not()
     {
        let directories = scratch_directories("locks");
        let dead = directories.inbox_socket_file(DEAD_PROCESS_ID);
        fs::write(&dead, b"").unwrap();
        let locks = [1, 2]
            .map(|seed| iroh::SecretKey::from_bytes(&[seed; crate::crypto::KEY_LEN]).public())
            .map(|public_key| directories.key_lock_file(&public_key));
        let [held, _free] = locks
            .each_ref()
            .map(|path| fs::File::create_new(path).unwrap());
        held.lock().unwrap();

        let _socket = InboxSocket::start(
            &directories,
            OWN_PROCESS_ID,
            &RunningProcesses(vec![OWN_PROCESS_ID]),
            Arc::new(RuntimeClock),
            |_failure| {},
        )
        .unwrap();

        assert!(!dead.exists());
        assert!(locks.iter().all(|path| path.exists()));
    }

    #[tokio::test]
    async fn spec_3_3_start_keeps_a_socket_it_may_not_connect_to_since_nothing_shows_it_is_dead() {
        let directories = scratch_directories("closed-to-us");
        let closed = directories.inbox_socket_file(DEAD_PROCESS_ID);
        let _listening = std::os::unix::net::UnixListener::bind(&closed).unwrap();
        fs::set_permissions(&closed, fs::Permissions::from_mode(NO_PERMISSION_BITS)).unwrap();

        let _socket = started(&directories);

        assert!(closed.exists());
    }

    #[tokio::test]
    async fn spec_3_3_start_takes_its_own_name_back_from_a_session_that_was_killed() {
        let directories = scratch_directories("own-left-behind");
        let own = directories.inbox_socket_file(OWN_PROCESS_ID);
        drop(std::os::unix::net::UnixListener::bind(&own).unwrap());

        let _socket = started(&directories);

        UnixStream::connect(&own).await.unwrap();
    }

    #[tokio::test]
    async fn spec_3_3_a_start_refused_for_a_held_name_removes_no_socket() {
        let directories = scratch_directories("held-name");
        let held = directories.inbox_socket_file(OWN_PROCESS_ID);
        let _holder = std::os::unix::net::UnixListener::bind(&held).unwrap();
        let dead: Vec<PathBuf> = (4_001..=4_006)
            .chain(7_001..=7_006)
            .map(|process_id| directories.inbox_socket_file(process_id))
            .collect();
        for path in &dead {
            drop(std::os::unix::net::UnixListener::bind(path).unwrap());
        }

        let refusal = InboxSocket::start(
            &directories,
            OWN_PROCESS_ID,
            &RunningProcesses(Vec::new()),
            Arc::new(RuntimeClock),
            |_failure| {},
        )
        .err();

        assert!(
            matches!(refusal, Some(InboxSocketError::SocketNameHeld { .. })),
            "{refusal:?}"
        );
        assert!(dead.iter().all(|path| path.exists()));
    }

    #[derive(Default)]
    struct TableRecordingItsQueries {
        queried: RefCell<Vec<u32>>,
    }

    impl ProcessTable for TableRecordingItsQueries {
        fn is_known_to_run(&self, process_id: u32) -> bool {
            self.queried.borrow_mut().push(process_id);
            false
        }
    }

    #[tokio::test]
    async fn session_handed_decision_17_a_start_refused_for_a_held_name_judges_no_other_socket() {
        let directories = scratch_directories("held-name-first");
        let _holder =
            StandardUnixListener::bind(directories.inbox_socket_file(OWN_PROCESS_ID)).unwrap();
        for process_id in (4_001..=4_006).chain(7_001..=7_006) {
            drop(StandardUnixListener::bind(directories.inbox_socket_file(process_id)).unwrap());
        }
        let table = TableRecordingItsQueries::default();

        let refusal = InboxSocket::start(
            &directories,
            OWN_PROCESS_ID,
            &table,
            Arc::new(RuntimeClock),
            |_failure| {},
        )
        .err();

        assert!(
            matches!(refusal, Some(InboxSocketError::SocketNameHeld { .. })),
            "{refusal:?}"
        );
        assert_eq!(table.queried.take(), Vec::<u32>::new());
    }

    /// A table whose first query lets another start bind the name.
    struct TableWhoseQueryLetsAnotherStartTakeTheName {
        name: PathBuf,
        bound_by_the_other_start: RefCell<Option<StandardUnixListener>>,
    }

    impl ProcessTable for TableWhoseQueryLetsAnotherStartTakeTheName {
        fn is_known_to_run(&self, _process_id: u32) -> bool {
            self.bound_by_the_other_start
                .borrow_mut()
                .get_or_insert_with(|| StandardUnixListener::bind(&self.name).unwrap());
            false
        }
    }

    #[tokio::test]
    async fn session_handed_decision_13_a_name_taken_while_a_start_judges_the_others_is_refused_as_held()
     {
        let directories = scratch_directories("own-name-taken");
        let own = directories.inbox_socket_file(OWN_PROCESS_ID);
        drop(StandardUnixListener::bind(directories.inbox_socket_file(DEAD_PROCESS_ID)).unwrap());
        let table = TableWhoseQueryLetsAnotherStartTakeTheName {
            name: own.clone(),
            bound_by_the_other_start: RefCell::default(),
        };

        let refusal = InboxSocket::start(
            &directories,
            OWN_PROCESS_ID,
            &table,
            Arc::new(RuntimeClock),
            |_failure| {},
        )
        .err()
        .unwrap();

        assert_eq!(
            refusal.to_string(),
            format!(
                "another process listens on {}, so this session would take its place: containers that share the runtime directory {} can name their sockets alike, so give each its own through XDG_RUNTIME_DIR",
                own.display(),
                directories.runtime_directory().display()
            )
        );
        StandardUnixStream::connect(&own).unwrap();
    }

    /// A table whose query about any later socket lets another start bind the name of the socket judged first.
    struct TableWhoseLaterQueriesLetAnotherStartTakeTheFirstName<'a> {
        directories: &'a Directories,
        first_name: RefCell<Option<PathBuf>>,
        bound_by_the_other_start: RefCell<Option<StandardUnixListener>>,
    }

    impl ProcessTable for TableWhoseLaterQueriesLetAnotherStartTakeTheFirstName<'_> {
        fn is_known_to_run(&self, process_id: u32) -> bool {
            let mut first_name = self.first_name.borrow_mut();
            let mut bound = self.bound_by_the_other_start.borrow_mut();
            match (&*first_name, &*bound) {
                (None, _) => {
                    *first_name = Some(self.directories.inbox_socket_file(process_id));
                }
                (Some(name), None) => {
                    remove_file_if_present(name).unwrap();
                    *bound = Some(StandardUnixListener::bind(name).unwrap());
                }
                (Some(_), Some(_)) => {}
            }
            false
        }
    }

    #[tokio::test]
    async fn session_handed_decision_17_a_socket_bound_while_a_start_judges_the_others_is_kept() {
        let directories = scratch_directories("bound-meanwhile");
        let dead: Vec<PathBuf> = (7_001..=7_004)
            .map(|process_id| directories.inbox_socket_file(process_id))
            .collect();
        for path in &dead {
            drop(StandardUnixListener::bind(path).unwrap());
        }
        let table = TableWhoseLaterQueriesLetAnotherStartTakeTheFirstName {
            directories: &directories,
            first_name: RefCell::default(),
            bound_by_the_other_start: RefCell::default(),
        };

        let _socket = InboxSocket::start(
            &directories,
            OWN_PROCESS_ID,
            &table,
            Arc::new(RuntimeClock),
            |_failure| {},
        )
        .unwrap();

        let taken = table.first_name.take().unwrap();
        assert!(
            StandardUnixStream::connect(&taken).is_ok(),
            "the socket another start bound at {} was removed",
            taken.display()
        );
        let standing: Vec<&PathBuf> = dead.iter().filter(|path| path.exists()).collect();
        assert_eq!(standing, [&taken]);
    }

    struct TableWhoseQueryLetsAnotherStartRemoveTheSocket {
        socket_removed_by_the_other_start: PathBuf,
    }

    impl ProcessTable for TableWhoseQueryLetsAnotherStartRemoveTheSocket {
        fn is_known_to_run(&self, _process_id: u32) -> bool {
            fs::remove_file(&self.socket_removed_by_the_other_start).unwrap();
            false
        }
    }

    #[tokio::test]
    async fn spec_3_3_start_goes_on_and_binds_when_another_start_already_removed_the_stale_socket()
    {
        let directories = scratch_directories("stale-gone");
        let dead = directories.inbox_socket_file(DEAD_PROCESS_ID);
        fs::write(&dead, b"").unwrap();
        let table = TableWhoseQueryLetsAnotherStartRemoveTheSocket {
            socket_removed_by_the_other_start: dead.clone(),
        };
        let _socket = InboxSocket::start(
            &directories,
            OWN_PROCESS_ID,
            &table,
            Arc::new(RuntimeClock),
            |_failure| {},
        )
        .unwrap();
        assert!(!dead.exists());
        UnixStream::connect(directories.inbox_socket_file(OWN_PROCESS_ID))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn spec_3_3_start_refuses_with_the_clear_failure_when_a_stale_socket_cannot_be_removed() {
        let directories = scratch_directories("stale-dir");
        let runtime = directories.runtime_directory().to_path_buf();
        let unremovable = directories.inbox_socket_file(DEAD_PROCESS_ID);
        fs::create_dir(&unremovable).unwrap();
        let refusal = InboxSocket::start(
            &directories,
            OWN_PROCESS_ID,
            &RunningProcesses(vec![OWN_PROCESS_ID]),
            Arc::new(RuntimeClock),
            |_failure| {},
        )
        .err()
        .unwrap();
        let InboxSocketError::ClearStaleSockets { path, source } = &refusal else {
            panic!("expected ClearStaleSockets, got {refusal:?}");
        };
        assert_eq!(path, &runtime);
        assert_eq!(
            refusal.to_string(),
            format!(
                "cannot clear stale sockets in {}: {source}",
                runtime.display()
            )
        );
        assert!(unremovable.exists());
    }

    struct FailingAcceptor(io::ErrorKind);

    impl ClientAcceptor for FailingAcceptor {
        fn accept_client(&self) -> impl Future<Output = io::Result<UnixStream>> + Send {
            std::future::ready(Err(io::Error::from(self.0)))
        }
    }

    #[tokio::test]
    async fn spec_3_11_each_accept_failure_is_recorded_with_its_kind_and_accepting_is_tried_again()
    {
        const FAILURES_SEEN: usize = 3;
        let directories = scratch_directories("accept-failure");
        let socket_path = directories.inbox_socket_file(OWN_PROCESS_ID);
        let (recorded, mut received) = mpsc::unbounded_channel();
        let (deadlines_asked_for, _deadlines) = mpsc::unbounded_channel();
        let clock = ClockHeldByTheTest {
            reading: tokio::time::Instant::now(),
            deadlines_asked_for,
            reached: Arc::new(tokio::sync::Semaphore::new(FAILURES_SEEN - 1)),
        };
        let _socket = InboxSocket::serving(
            socket_path,
            FailingAcceptor(io::ErrorKind::OutOfMemory),
            Box::new(move |event| {
                if let InboxEvent::AcceptFailed(failure) = event {
                    recorded.send(failure.kind()).unwrap_or_default();
                }
            }),
            Arc::new(clock),
        );

        let kinds = tokio::time::timeout(READ_DEADLINE, async {
            let mut kinds = Vec::new();
            while kinds.len() < FAILURES_SEEN {
                kinds.push(received.recv().await.unwrap());
            }
            kinds
        })
        .await
        .unwrap_or_else(|_elapsed| {
            panic!("{FAILURES_SEEN} accept failures not recorded within {READ_DEADLINE:?}")
        });

        assert_eq!(kinds, [io::ErrorKind::OutOfMemory; FAILURES_SEEN]);
    }

    struct ClockHeldByTheTest {
        reading: tokio::time::Instant,
        deadlines_asked_for: mpsc::UnboundedSender<tokio::time::Instant>,
        reached: Arc<tokio::sync::Semaphore>,
    }

    impl MonotonicTime for ClockHeldByTheTest {
        fn now(&self) -> tokio::time::Instant {
            self.reading
        }

        fn reached(
            &self,
            deadline: tokio::time::Instant,
        ) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send>> {
            self.deadlines_asked_for.send(deadline).unwrap_or_default();
            let reached = Arc::clone(&self.reached);
            Box::pin(async move {
                reached
                    .acquire()
                    .await
                    .map(tokio::sync::SemaphorePermit::forget)
                    .unwrap_or_default();
            })
        }

        fn slept(&self) -> Duration {
            Duration::ZERO
        }

        fn world_reached(
            &self,
            deadline: WorldInstant,
        ) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send>> {
            self.reached(deadline.reading_after(self.slept()))
        }
    }

    async fn next_within_deadline<Item>(
        received: &mut mpsc::UnboundedReceiver<Item>,
        what: &str,
    ) -> Item {
        tokio::time::timeout(READ_DEADLINE, received.recv())
            .await
            .unwrap_or_else(|_elapsed| panic!("{what} not seen within {READ_DEADLINE:?}"))
            .unwrap()
    }

    #[tokio::test]
    async fn spec_3_11_a_failed_accept_is_tried_again_only_once_the_handed_clock_reaches_the_retry_delay_after_the_failure()
     {
        let directories = scratch_directories("accept-retry-clock");
        let reading = tokio::time::Instant::now();
        let (deadlines_asked_for, mut deadlines) = mpsc::unbounded_channel();
        let reached = Arc::new(tokio::sync::Semaphore::new(0));
        let clock = ClockHeldByTheTest {
            reading,
            deadlines_asked_for,
            reached: Arc::clone(&reached),
        };
        let (recorded, mut failures) = mpsc::unbounded_channel();
        let _socket = InboxSocket::serving(
            directories.inbox_socket_file(OWN_PROCESS_ID),
            FailingAcceptor(io::ErrorKind::OutOfMemory),
            Box::new(move |event| {
                if let InboxEvent::AcceptFailed(failure) = event {
                    recorded.send(failure.kind()).unwrap_or_default();
                }
            }),
            Arc::new(clock),
        );

        let deadline = next_within_deadline(&mut deadlines, "the retry deadline").await;
        assert_eq!(deadline, reading + ACCEPT_RETRY_DELAY);
        assert_eq!(
            next_within_deadline(&mut failures, "the first accept failure").await,
            io::ErrorKind::OutOfMemory
        );
        assert_eq!(failures.try_recv(), Err(mpsc::error::TryRecvError::Empty));

        reached.add_permits(1);
        assert_eq!(
            next_within_deadline(&mut failures, "the accept failure after the retry").await,
            io::ErrorKind::OutOfMemory
        );
    }

    /// A sink handing each inbox event's name and fields to the receiver, and that receiver.
    fn recording_events() -> (
        impl Fn(InboxEvent) + Send + Sync + 'static,
        mpsc::UnboundedReceiver<RecordedEvent>,
    ) {
        let (recorded, received) = mpsc::unbounded_channel();
        let sink = move |event: InboxEvent| {
            let event = Event::from(event);
            drop(recorded.send((event.name(), event.fields())));
        };
        (sink, received)
    }

    const FIRST_MESSAGE_ID: &str = "0193a5d2-7c41-7e0a-9b3f-4d5e6f708192";
    const SECOND_MESSAGE_ID: &str = "0193a5d2-7c41-7e0a-8c2d-1e2f3a4b5c6d";

    fn message_with_id(id: &str) -> ReceivedMessage {
        ReceivedMessage {
            id: uuid::Uuid::parse_str(id).unwrap().into_bytes(),
            to: "bob".parse().unwrap(),
            from: "amy".to_owned(),
            body: "a body no event may carry".to_owned(),
            sent_at: SENT_AT_BASE,
            received_at: RECEIVED_AT_BASE,
        }
    }

    #[tokio::test]
    async fn observability_decision_9_a_delivered_frame_is_recorded_with_its_message_id_its_frame_number_and_whether_a_client_was_attached()
     {
        let directories = scratch_directories("frame-event");
        let (sink, mut recorded) = recording_events();
        let socket = InboxSocket::start(
            &directories,
            OWN_PROCESS_ID,
            &RunningProcesses(vec![OWN_PROCESS_ID]),
            Arc::new(RuntimeClock),
            sink,
        )
        .unwrap();

        let first_answered_attached = socket.publish(message_with_id(FIRST_MESSAGE_ID));
        let unattached = next_recorded_of_any_name(&mut recorded)
            .await
            .or_fail_the_test();
        let _client = connect_with_since(&directories.inbox_socket_file(OWN_PROCESS_ID), 0).await;
        let connected = next_recorded_of_any_name(&mut recorded)
            .await
            .or_fail_the_test();
        let second_answered_attached = socket.publish(message_with_id(SECOND_MESSAGE_ID));
        let attached = next_recorded_of_any_name(&mut recorded)
            .await
            .or_fail_the_test();

        assert_eq!(
            [first_answered_attached, second_answered_attached],
            [false, true]
        );
        assert_eq!(
            [unattached, connected, attached],
            [
                (
                    "inbox.frame_delivered",
                    vec![
                        ("message", Value::from(FIRST_MESSAGE_ID)),
                        ("frame", Value::from(1)),
                        ("attached", Value::from(false)),
                    ]
                ),
                ("inbox.client_connected", vec![("clients", Value::from(1))]),
                (
                    "inbox.frame_delivered",
                    vec![
                        ("message", Value::from(SECOND_MESSAGE_ID)),
                        ("frame", Value::from(2)),
                        ("attached", Value::from(true)),
                    ]
                ),
            ]
        );
    }

    #[tokio::test]
    async fn observability_decision_9_each_inbox_client_connected_and_gone_is_recorded_with_the_clients_it_leaves()
     {
        let directories = scratch_directories("client-events");
        let (sink, mut recorded) = recording_events();
        let _socket = InboxSocket::start(
            &directories,
            OWN_PROCESS_ID,
            &RunningProcesses(vec![OWN_PROCESS_ID]),
            Arc::new(RuntimeClock),
            sink,
        )
        .unwrap();
        let path = directories.inbox_socket_file(OWN_PROCESS_ID);

        let first = connect_with_since(&path, 0).await;
        let first_connected = next_recorded_of_any_name(&mut recorded)
            .await
            .or_fail_the_test();
        let second = connect_with_since(&path, 0).await;
        let second_connected = next_recorded_of_any_name(&mut recorded)
            .await
            .or_fail_the_test();
        drop(first);
        let first_gone = next_recorded_of_any_name(&mut recorded)
            .await
            .or_fail_the_test();
        drop(second);
        let second_gone = next_recorded_of_any_name(&mut recorded)
            .await
            .or_fail_the_test();

        assert_eq!(
            [first_connected, second_connected, first_gone, second_gone],
            [
                ("inbox.client_connected", vec![("clients", Value::from(1))]),
                ("inbox.client_connected", vec![("clients", Value::from(2))]),
                ("inbox.client_gone", vec![("clients", Value::from(1))]),
                ("inbox.client_gone", vec![("clients", Value::from(0))]),
            ]
        );
    }

    #[tokio::test]
    async fn spec_3_3_start_lets_the_refusal_alone_decide_for_a_process_not_known_to_run() {
        const LISTENING: u32 = 7_002;
        let directories = scratch_directories("silent-table");
        let dead = directories.inbox_socket_file(DEAD_PROCESS_ID);
        drop(std::os::unix::net::UnixListener::bind(&dead).unwrap());
        let listening = directories.inbox_socket_file(LISTENING);
        let _neighbor = std::os::unix::net::UnixListener::bind(&listening).unwrap();

        let _socket = InboxSocket::start(
            &directories,
            OWN_PROCESS_ID,
            &RunningProcesses(Vec::new()),
            Arc::new(RuntimeClock),
            |_failure| {},
        )
        .unwrap();

        assert!(!dead.exists());
        assert!(listening.exists());
    }
}
