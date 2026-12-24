use std::fmt;
use std::fs;
use std::io;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::UnixStream as StandardUnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};

use crate::clock::{MonotonicClock, paused_for};
use crate::dirs::{Directories, RUNTIME_DIRECTORY_VARIABLE};
use crate::event::InboxEvent;
use crate::inbox::buffer::{InboxBuffer, InboxFrame, ReceivedMessage};
use estafette_private_entry::{OWNER_ONLY_FILE_MODE, remove_file_if_present, with_cleanup_outcome};

const MAX_REQUEST_LINE_BYTES: u64 = 64;
const DISCARDED_INPUT_CHUNK_BYTES: usize = 64;
const ACCEPT_RETRY_DELAY: Duration = Duration::from_millis(100);
const FRAME_TERMINATOR: u8 = b'\n';
const PROCESS_STATUS_PROGRAM: &str = "ps";
const PROCESS_FOUND_EXIT_CODE: i32 = 0;
const PROCESS_ABSENT_EXIT_CODE: i32 = 1;
const PROCESS_STATUS_PROCESS_ID_FLAG: &str = "-p";

/// Answers whether a process with a given id exists, supplied by the composition root.
pub trait ProcessTable {
    /// Whether a process with this id is running.
    ///
    /// # Errors
    ///
    /// Fails when the table could not be queried, which says nothing about the process.
    fn is_running(&self, process_id: u32) -> io::Result<bool>;
}

/// The inbox socket could not be made ready.
#[derive(Debug)]
pub enum InboxSocketError {
    ClearStaleSockets { path: PathBuf, source: io::Error },
    QueryProcessTable { process_id: u32, source: io::Error },
    SocketNameHeld { path: PathBuf, directory: PathBuf },
    Bind { path: PathBuf, source: io::Error },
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
            Self::QueryProcessTable { process_id, source } => {
                write!(
                    formatter,
                    "cannot tell whether process {process_id} is running, so no stale socket was removed: {source}"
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

/// The operating system's process table, read through `ps -p`.
pub struct OperatingSystemProcessTable;

impl ProcessTable for OperatingSystemProcessTable {
    fn is_running(&self, process_id: u32) -> io::Result<bool> {
        let status = Command::new(PROCESS_STATUS_PROGRAM)
            .args([PROCESS_STATUS_PROCESS_ID_FLAG, &process_id.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        match status.code() {
            Some(PROCESS_FOUND_EXIT_CODE) => Ok(true),
            Some(PROCESS_ABSENT_EXIT_CODE) => Ok(false),
            _ => Err(io::Error::other(format!(
                "{PROCESS_STATUS_PROGRAM} ended with {status}"
            ))),
        }
    }
}

/// The line a client sends to ask for the frames after a seq.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SinceRequest {
    since: u64,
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
    record: InboxRecord,
}

/// The guard of the mutex, taken even when another holder panicked.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A connected client's count in the number of attached clients, held while it is served.
struct Attachment {
    shared: Arc<Shared>,
}

impl Attachment {
    /// Counts one more attached client and records the connection.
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

/// Whether a count of connected clients is attached: at least one client (spec 3.11).
const fn is_any_client(clients: usize) -> bool {
    clients > 0
}

/// Changes the count of connected clients and returns the count it left.
fn clients_after(clients: &watch::Sender<usize>, change: impl FnOnce(usize) -> usize) -> usize {
    let mut changed = 0;
    clients.send_modify(|clients| {
        *clients = change(*clients);
        changed = *clients;
    });
    changed
}

/// Whether at least one client is connected, and the moments that changes.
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

    /// Whether at least one client is connected now.
    #[must_use]
    pub fn is_attached(&self) -> bool {
        is_any_client(*self.clients.borrow())
    }

    /// Waits for the first connect or the last disconnect and returns the new state.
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
        let listener = bind_owner_only(&socket_path)?;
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
            record,
        });
        let accept_task = tokio::spawn(accept_clients(acceptor, Arc::clone(&shared), clock));
        Self {
            socket_path,
            shared,
            accept_task,
        }
    }

    /// The path of this process's inbox socket, where clients connect.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.socket_path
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

    /// Whether at least one client is connected, updated on the first connect and the last disconnect.
    #[must_use]
    pub fn attached(&self) -> Attached {
        Attached::watching(self.shared.clients.subscribe())
    }

    /// The buffered frames with seq greater than `since`, oldest first, and the seq of the newest frame published, 0 before the first, removing nothing.
    #[must_use]
    pub fn frames_since(&self, since: u64) -> (Vec<InboxFrame>, u64) {
        let buffer = locked(&self.shared.buffer);
        (buffer.frames_since(since), buffer.newest_seq())
    }
}

impl Drop for InboxSocket {
    fn drop(&mut self) {
        self.accept_task.abort();
        drop(fs::remove_file(&self.socket_path));
    }
}

/// Removes the sockets nobody listens on that this process or a process that no longer runs left.
fn remove_stale_sockets(
    directories: &Directories,
    own_process_id: u32,
    processes: &impl ProcessTable,
) -> Result<(), InboxSocketError> {
    for path in stale_sockets_in(directories, own_process_id, processes)? {
        remove_file_if_present(&path).map_err(clearing_failure_in(directories))?;
    }
    Ok(())
}

/// The sockets in the runtime directory that nobody listens on and whose process is this one or no longer runs, refusing when another listens under this process's name.
fn stale_sockets_in(
    directories: &Directories,
    own_process_id: u32,
    processes: &impl ProcessTable,
) -> Result<Vec<PathBuf>, InboxSocketError> {
    let clear_failure = clearing_failure_in(directories);
    let mut stale_sockets = Vec::new();
    for entry in fs::read_dir(directories.runtime_directory()).map_err(&clear_failure)? {
        let path = entry.map_err(&clear_failure)?.path();
        let Some(process_id) = socket_owner_process_id(directories, &path) else {
            continue;
        };
        if process_id == own_process_id && StandardUnixStream::connect(&path).is_ok() {
            return Err(InboxSocketError::SocketNameHeld {
                path,
                directory: directories.runtime_directory().to_path_buf(),
            });
        }
        let is_left_behind =
            process_id == own_process_id || !may_be_running(processes, process_id)?;
        if is_left_behind && refuses_connections(&path) {
            stale_sockets.push(path);
        }
    }
    Ok(stale_sockets)
}

/// Whether the process table holds the process, which it does not where the program that reads it is missing.
fn may_be_running(
    processes: &impl ProcessTable,
    process_id: u32,
) -> Result<bool, InboxSocketError> {
    match processes.is_running(process_id) {
        Err(source) if source.kind() == io::ErrorKind::NotFound => Ok(false),
        answer => {
            answer.map_err(|source| InboxSocketError::QueryProcessTable { process_id, source })
        }
    }
}

/// Whether a connection to the path proves that nobody listens there, as a refusal does and as any failure does for a file that is no socket.
fn refuses_connections(path: &Path) -> bool {
    match StandardUnixStream::connect(path) {
        Ok(_) => false,
        Err(failure) => {
            failure.kind() == io::ErrorKind::ConnectionRefused
                || !fs::metadata(path).is_ok_and(|file| file.file_type().is_socket())
        }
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

/// Binds the socket and restricts it to its owner, removing it again when the restriction fails.
fn bind_owner_only(socket_path: &Path) -> Result<UnixListener, InboxSocketError> {
    let listener = UnixListener::bind(socket_path).map_err(|source| InboxSocketError::Bind {
        path: socket_path.to_path_buf(),
        source,
    })?;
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
                    let attachment = Attachment::begin(Arc::clone(&shared));
                    clients.spawn(serve_client(stream, Arc::clone(&shared), attachment));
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

/// Sends a client the buffered frames after its seq and every frame published later, until it disconnects.
async fn serve_client(stream: UnixStream, shared: Arc<Shared>, _attachment: Attachment) {
    let mut newest_seq = shared.newest_seq.subscribe();
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let Some(mut last_sent) = read_since(&mut reader).await else {
        return;
    };
    loop {
        let frames = locked(&shared.buffer).frames_since(last_sent);
        for frame in &frames {
            if write_frame(&mut write_half, frame).await.is_err() {
                return;
            }
            last_sent = frame.seq();
        }
        tokio::select! {
            changed = newest_seq.changed() => if changed.is_err() { return; },
            () = wait_for_disconnect(&mut reader) => return,
        }
    }
}

/// The seq a client asks to read after, or none when its request line cannot be read.
async fn read_since(reader: &mut BufReader<impl AsyncRead + Unpin>) -> Option<u64> {
    let mut line = String::new();
    reader
        .take(MAX_REQUEST_LINE_BYTES)
        .read_line(&mut line)
        .await
        .ok()?;
    serde_json::from_str::<SinceRequest>(&line)
        .ok()
        .map(|request| request.since)
}

/// Writes the frame as one terminated line.
async fn write_frame(writer: &mut (impl AsyncWrite + Unpin), frame: &InboxFrame) -> io::Result<()> {
    let mut line = serde_json::to_vec(frame)?;
    line.push(FRAME_TERMINATOR);
    writer.write_all(&line).await
}

/// Returns when the client closes its end, discarding anything it sends.
async fn wait_for_disconnect(reader: &mut BufReader<impl AsyncRead + Unpin>) {
    let mut discarded = [0_u8; DISCARDED_INPUT_CHUNK_BYTES];
    while reader.read(&mut discarded).await.is_ok_and(|read| read > 0) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::{MonotonicTime, RuntimeClock};
    use crate::dirs::scratch::scratch_environment;
    use crate::dirs::{CardsDirectoryOverride, OperatingSystemFilesystem};
    use crate::event::Event;
    use crate::inbox::buffer::tests::{RECEIVED_AT_BASE, SENT_AT_BASE, message_number};
    use crate::test_waits::{
        OrFailTheTest, RecordedEvent, answered_within, next_recorded_of_any_name,
    };
    use serde_json::Value;
    use tokio::sync::mpsc;

    const OWN_PROCESS_ID: u32 = 4_242;
    const DEAD_PROCESS_ID: u32 = 7_001;
    const NO_PERMISSION_BITS: u32 = 0o000;
    const READ_DEADLINE: Duration = Duration::from_secs(5);

    struct RunningProcesses(Vec<u32>);

    impl ProcessTable for RunningProcesses {
        fn is_running(&self, process_id: u32) -> io::Result<bool> {
            Ok(self.0.contains(&process_id))
        }
    }

    struct TableUnreadableAtItsLastQuery {
        queries_answered_before_failure: usize,
        queries_made: std::cell::Cell<usize>,
        failed_process_id: std::cell::Cell<Option<u32>>,
    }

    impl ProcessTable for TableUnreadableAtItsLastQuery {
        fn is_running(&self, process_id: u32) -> io::Result<bool> {
            let made = self.queries_made.get().saturating_add(1);
            self.queries_made.set(made);
            if made > self.queries_answered_before_failure {
                self.failed_process_id.set(Some(process_id));
                return Err(io::Error::from(io::ErrorKind::PermissionDenied));
            }
            Ok(false)
        }
    }

    fn scratch_directories(test_name: &str) -> Directories {
        let root = crate::this_process_directory::fresh_directory_of_this_process_in(
            &std::env::temp_dir(),
            &format!("e15-{test_name}"),
        )
        .unwrap();
        Directories::establish(
            scratch_environment(&root),
            &OperatingSystemFilesystem::of_this_process().unwrap(),
            CardsDirectoryOverride::Offered(None),
        )
        .unwrap()
    }

    fn publish_message_number(socket: &InboxSocket, n: u64) {
        let _attached = socket.publish(message_number(n));
    }

    fn started(directories: &Directories) -> InboxSocket {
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

    /// Spec 3.10: a started socket names the path of this process's inbox socket, where its clients connect.
    #[tokio::test]
    async fn spec_3_10_a_started_socket_names_the_path_its_clients_connect_to() {
        let directories = scratch_directories("own-path");
        let socket = started(&directories);

        assert_eq!(
            socket.path(),
            directories.inbox_socket_file(OWN_PROCESS_ID).as_path()
        );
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
    async fn spec_3_11_a_client_that_disconnects_before_any_request_detaches() {
        let directories = scratch_directories("early-eof");
        let socket = started(&directories);
        let mut attached = socket.attached();
        let stream = UnixStream::connect(directories.inbox_socket_file(OWN_PROCESS_ID))
            .await
            .unwrap();
        assert!(
            answered_within(
                READ_DEADLINE,
                "attachment of the early client",
                attached.changed()
            )
            .await
            .or_fail_the_test()
            .unwrap()
        );
        drop(stream);
        assert!(
            !answered_within(
                READ_DEADLINE,
                "detachment of the early client",
                attached.changed()
            )
            .await
            .or_fail_the_test()
            .unwrap()
        );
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

    struct TableWhoseQueryLetsAnotherStartRemoveTheSocket {
        socket_removed_by_the_other_start: PathBuf,
    }

    impl ProcessTable for TableWhoseQueryLetsAnotherStartRemoveTheSocket {
        fn is_running(&self, _process_id: u32) -> io::Result<bool> {
            fs::remove_file(&self.socket_removed_by_the_other_start)?;
            Ok(false)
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
    async fn spec_3_3_start_refuses_and_removes_no_socket_when_the_process_table_cannot_be_read() {
        const DEAD_SOCKET_COUNT: u32 = 6;
        const FIRST_CANDIDATE: u32 = 7_001;
        let directories = scratch_directories("unreadable-table");
        let candidates: Vec<PathBuf> = (FIRST_CANDIDATE..=FIRST_CANDIDATE + DEAD_SOCKET_COUNT)
            .map(|process_id| directories.inbox_socket_file(process_id))
            .collect();
        let own = directories.inbox_socket_file(OWN_PROCESS_ID);
        for path in candidates.iter().chain([&own]) {
            fs::write(path, b"").unwrap();
        }
        let table = TableUnreadableAtItsLastQuery {
            queries_answered_before_failure: usize::try_from(DEAD_SOCKET_COUNT).unwrap(),
            queries_made: std::cell::Cell::new(0),
            failed_process_id: std::cell::Cell::new(None),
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
        let InboxSocketError::QueryProcessTable { process_id, .. } = refusal else {
            panic!("expected QueryProcessTable, got {refusal:?}");
        };
        assert_eq!(Some(process_id), table.failed_process_id.get());
        assert!(candidates.iter().all(|path| path.exists()));
        assert!(own.exists());
    }
}
