//! The program that keeps a person's network and the keys of their members, run with one verb at a time as git runs a credential helper, and judged by how it ends.

use std::convert::Infallible;
use std::fmt;
use std::fs::File;
use std::future::{self, Future};
use std::io::{self, Read};
use std::os::fd::AsFd;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use estafette_private_entry::shell_word;
use estafette_trace::{Variable, WITHHELD_FROM_STARTED_PROGRAMS};
use iroh::{PublicKey, SecretKey};
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::sync::oneshot;
use tokio::task::unconstrained;

use crate::argument_shown::may_be_repeated;
use crate::clock::{MonotonicClock, MonotonicTime, before_deadline, later_by};
use crate::config::NetworkConfig;
use crate::crypto::NetworkMark;
use crate::event::{ProcessEvent, RunRecord};
use crate::handle::Handle;
use crate::keys::parse_public_key;
use crate::last_heard::LastHeard;
use crate::network_told::NetworkTold;
use crate::refused_join::{KeyNotHad, NameInUse, NoMember, RefusedJoin};
use crate::session_keys::HandedKey;
use crate::shown_card::{LONGEST_KEPT_LINE_BYTES, MOST_MEMBERS_REMEMBERED};

/// The option that names the keeper of a command.
pub const KEEPER_FLAG: &str = "--keeper";
/// What stands for the keeper's path where that is not to be repeated.
const A_KEEPER_PATH: &str = "'<path>'";
/// How long the keeper has to answer a verb, and to end once a key that it holds is let go.
const ANSWERS_WITHIN: Duration = Duration::from_secs(5);
/// How long the processes of a keeper that is ended may take to be gone: chosen, not measured, far above what a kill takes, and short, since this process waits as long for them at its end and an ended one that nobody reaps, as in a container without an init, is never gone.
const GROUP_ENDS_WITHIN: Duration = Duration::from_millis(500);
/// The time from one kill of a group to the next while anything of it is left.
const KILLED_AGAIN_AFTER: Duration = Duration::from_millis(1);
/// How a keeper ends that refuses a verb for any cause but a held key, its one sentence on standard error passed on word for word.
pub const REFUSED_STATUS: u8 = 3;
/// How a keeper ends that refuses a key since a living session holds it, its sentence passed on so too, and the key asked for again at a session's start.
pub const HELD_STATUS: u8 = 4;
/// The most of a keeper's sentence that is passed on, more than a sentence with two long paths in it takes.
const SENTENCE_MAX_CHARACTERS: usize = 1000;
/// The most of a keeper's standard error that is kept to find its sentence in, each of its characters taking the most bytes that one can.
const SENTENCE_MAX_BYTES: usize = SENTENCE_MAX_CHARACTERS * char::MAX.len_utf8();
/// The most that is kept of the line a key is printed on, a byte more than the text of a key, so that a longer line is seen to hold none.
const KEY_LINE_MAX_BYTES: usize = HandedKey::TEXT_BYTES + 1;
/// The most of an answer read to its end that is kept: every member met that a keeper keeps, each in the longest line with its end, which is far above any network's text or the keys of ten thousand members.
const WHOLE_ANSWER_MAX_BYTES: usize = MOST_MEMBERS_REMEMBERED * (LONGEST_KEPT_LINE_BYTES + 1);
/// How much is read of a stream at once.
const CHUNK_BYTES: usize = 512;
/// The most that a stream may hold unread at a keeper's end, which is the largest pipe that Linux gives a program.
const PIPE_MAX_BYTES: u64 = 1024 * 1024;
/// What ends a line.
const LINE_END: u8 = b'\n';
/// What a refusal of the network's text would name in place of a file, which nobody is shown.
const THE_KEEPERS_ANSWER: &str = "the keeper's answer";
/// What is told of a run without a stream that it was started with.
const NO_STREAMS: &str = "it has no standard streams";

/// The program that keeps the network and the members' keys of a session, asked by every clone of the value about the one network that the session is in.
#[derive(Debug, Clone)]
pub struct Keeper {
    program: PathBuf,
    /// The name of the session's network, none until a keeper or an invitation told one.
    network: Arc<OnceLock<Handle>>,
    being_ended: Arc<GroupsBeingEnded>,
}

/// What a keeper is asked, by the word it is asked with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeeperVerb {
    Key,
    NewKey,
    Network,
    KeepNetwork,
    Members,
    Cards,
    KeepCards,
}

impl KeeperVerb {
    /// The word the keeper is run with.
    pub(crate) const fn word(self) -> &'static str {
        match self {
            Self::Key => "key",
            Self::NewKey => "new-key",
            Self::Network => "network",
            Self::KeepNetwork => "keep-network",
            Self::Members => "members",
            Self::Cards => "cards",
            Self::KeepCards => "keep-cards",
        }
    }

    /// The refusal of the verb by a keeper that this process ended before its answer, wanting it no longer.
    const fn given_up(self) -> KeeperRefusal {
        self.failed(KeeperFailing::GivenUp)
    }

    /// The refusal of the verb by a keeper that failed so.
    const fn failed(self, failing: KeeperFailing) -> KeeperRefusal {
        KeeperRefusal::Failed(KeeperFailure {
            verb: self,
            failing,
        })
    }

    /// Why the verb was refused by the end of its run, nothing where the end is that of an answer, the sentence being what the keeper told on standard error.
    fn judged(self, end: KeeperEnd, sentence: String) -> Result<(), KeeperRefusal> {
        match end {
            KeeperEnd::Status(0) => Ok(()),
            KeeperEnd::Status(REFUSED_STATUS | HELD_STATUS) if sentence.is_empty() => {
                Err(self.failed(KeeperFailing::ToldNoSentence(end)))
            }
            KeeperEnd::Status(REFUSED_STATUS) => Err(KeeperRefusal::Refused(sentence)),
            KeeperEnd::Status(HELD_STATUS) => Err(KeeperRefusal::Held(sentence)),
            KeeperEnd::Status(_) | KeeperEnd::Signal(_) => {
                Err(self.failed(KeeperFailing::Ended(end)))
            }
        }
    }
}

/// How a run of the keeper ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeeperEnd {
    Status(u8),
    Signal(i32),
}

impl From<ExitStatus> for KeeperEnd {
    fn from(status: ExitStatus) -> Self {
        status
            .code()
            .and_then(|code| u8::try_from(code).ok())
            .map_or_else(
                || Self::Signal(status.signal().unwrap_or_default()),
                Self::Status,
            )
    }
}

impl fmt::Display for KeeperEnd {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Status(status) => write!(formatter, "it ended with status {status}"),
            Self::Signal(signal) => match Signal::try_from(*signal) {
                Ok(named) => write!(formatter, "it was ended by {named}"),
                Err(_unnamed) => write!(formatter, "it was ended by signal {signal}"),
            },
        }
    }
}

/// How a keeper failed at a verb, in words that hold nothing it printed.
#[derive(Debug, Clone, PartialEq, Eq)]
enum KeeperFailing {
    /// The program could not be started, for the system's reason.
    NotStarted(String),
    /// It gave no whole answer in time, and was ended with its children.
    NoAnswerInTime,
    /// It was ended with its children before its answer, which nobody waited for any longer.
    GivenUp,
    /// Its answer or its end could not be read, for the system's reason.
    Unread(String),
    /// It ended neither with an answer nor with a refusal.
    Ended(KeeperEnd),
    /// It refused and did not say why.
    ToldNoSentence(KeeperEnd),
    AnswerIsNoKey,
    AnswerIsNoNetwork,
    AnswerIsNoListOfMembers,
}

impl fmt::Display for KeeperFailing {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotStarted(source) => write!(formatter, "it could not be started: {source}"),
            Self::NoAnswerInTime => write!(
                formatter,
                "it gave no answer within {} seconds",
                ANSWERS_WITHIN.as_secs()
            ),
            Self::GivenUp => formatter.write_str("it was given up before it answered"),
            Self::Unread(source) => write!(formatter, "it could not be read: {source}"),
            Self::Ended(end) => end.fmt(formatter),
            Self::ToldNoSentence(end) => write!(formatter, "{end} and did not say why"),
            Self::AnswerIsNoKey => formatter.write_str("its answer is no key"),
            Self::AnswerIsNoNetwork => formatter.write_str("its answer is no network"),
            Self::AnswerIsNoListOfMembers => {
                formatter.write_str("its answer is no list of public keys")
            }
        }
    }
}

/// A keeper that failed at a verb.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeeperFailure {
    verb: KeeperVerb,
    failing: KeeperFailing,
}

impl fmt::Display for KeeperFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "The program that keeps your keys failed at {}: {}.",
            self.verb.word(),
            self.failing
        )
    }
}

#[cfg(test)]
impl KeeperFailure {
    /// A keeper that gave no network in time.
    pub(crate) const fn of_a_late_network() -> Self {
        Self {
            verb: KeeperVerb::Network,
            failing: KeeperFailing::NoAnswerInTime,
        }
    }
}

/// Why a keeper did not do what it was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeeperRefusal {
    /// It refused, in its own sentence.
    Refused(String),
    /// A living session holds what was asked for, in the keeper's own sentence.
    Held(String),
    Failed(KeeperFailure),
}

impl fmt::Display for KeeperRefusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(sentence) | Self::Held(sentence) => formatter.write_str(sentence),
            Self::Failed(failure) => failure.fmt(formatter),
        }
    }
}

impl std::error::Error for KeeperRefusal {}

impl KeeperRefusal {
    /// Why the keeper did not do it, in words that hold nothing it printed.
    pub(crate) fn without_its_sentence(&self) -> String {
        match self {
            Self::Refused(_) => "refused".to_owned(),
            Self::Held(_) => "held".to_owned(),
            Self::Failed(failure) => failure.failing.to_string(),
        }
    }
}

/// Whose key a keeper is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeptMember {
    /// One that it keeps already.
    Standing,
    /// One that it makes for this session.
    New,
}

impl KeptMember {
    /// The verb that asks for the member's key.
    const fn verb(self) -> KeeperVerb {
        match self {
            Self::Standing => KeeperVerb::Key,
            Self::New => KeeperVerb::NewKey,
        }
    }

    /// Why a join is refused to which the keeper did not hand over the member's key.
    pub(crate) fn refused_for(self, refusal: KeeperRefusal) -> RefusedJoin {
        match (self, refusal) {
            (Self::Standing, KeeperRefusal::Refused(told)) => {
                NoMember::RefusedByTheKeeper { told }.into()
            }
            (Self::New, KeeperRefusal::Refused(reason)) => NoMember::NotMade { reason }.into(),
            (Self::Standing | Self::New, KeeperRefusal::Held(told)) => {
                NameInUse::AtTheKeeper { told }.into()
            }
            (Self::Standing | Self::New, KeeperRefusal::Failed(failure)) => {
                KeyNotHad::KeeperFailed(failure).into()
            }
        }
    }
}

impl Keeper {
    /// The keeper that the program at the path is.
    #[must_use]
    pub fn at(program: PathBuf) -> Self {
        Self {
            program,
            network: Arc::default(),
            being_ended: Arc::default(),
        }
    }

    /// Waits until all is gone of every run that was ended before its own end, for all of them together no longer than for one, which is for the end of the process, once nobody waits for anything else of it.
    pub fn wait_for_the_runs_being_ended(&self) {
        self.being_ended.wait();
    }

    /// Has this keeper and each of its clones asked about the network from here on, by its name where one was told, the first name staying, and gives the network's configuration.
    #[must_use]
    pub fn configuration_to_stay_in(&self, told: NetworkTold) -> NetworkConfig {
        let NetworkTold { name, config } = told;
        if let Some(name) = name {
            self.network.get_or_init(|| name);
        }
        config
    }

    /// The name of the network that it is asked about, none until one was told.
    pub(crate) fn network_asked_about(&self) -> Option<&Handle> {
        self.network.get()
    }

    /// The option that names this keeper to a command, as it is typed, or with what stands for its path where that is not to be repeated.
    pub(crate) fn option(&self) -> String {
        let path = if may_be_repeated(&self.program.to_string_lossy()) {
            shell_word(&self.program)
        } else {
            A_KEEPER_PATH.to_owned()
        };
        format!("{KEEPER_FLAG} {path}")
    }

    /// The network it keeps, by the name it tells.
    ///
    /// # Errors
    /// `KeeperRefusal` where it refuses, or gives no network.
    pub(crate) async fn network(
        &self,
        clock: &dyn MonotonicTime,
    ) -> Result<NetworkTold, KeeperRefusal> {
        let verb = KeeperVerb::Network;
        let printed = in_time(verb, clock, self.whole_answer(verb, "")).await?;
        network_in(printed).ok_or_else(|| verb.failed(KeeperFailing::AnswerIsNoNetwork))
    }

    /// The public keys of the members it keeps, each line of its answer that is no key being passed over.
    ///
    /// # Errors
    /// `KeeperRefusal` where it refuses, or says something and names no member.
    pub(crate) async fn members(
        &self,
        clock: &dyn MonotonicTime,
    ) -> Result<Vec<PublicKey>, KeeperRefusal> {
        let verb = KeeperVerb::Members;
        let printed = in_time(verb, clock, self.whole_answer(verb, "")).await?;
        public_keys_in(&printed).ok_or_else(|| verb.failed(KeeperFailing::AnswerIsNoListOfMembers))
    }

    /// Has it merge the network's text with what it keeps.
    pub(crate) async fn keep_network(
        &self,
        text: &str,
        clock: &dyn MonotonicTime,
    ) -> Result<(), KeeperRefusal> {
        let verb = KeeperVerb::KeepNetwork;
        in_time(verb, clock, self.whole_answer(verb, text))
            .await
            .map(drop)
    }

    /// The members met in the network of the mark that it keeps, by whichever session, each line of its answer that tells of none being passed over.
    pub(crate) async fn members_met(
        &self,
        network: NetworkMark,
        clock: &dyn MonotonicTime,
    ) -> Result<Vec<LastHeard>, KeeperRefusal> {
        let verb = KeeperVerb::Cards;
        in_time(verb, clock, self.whole_answer(verb, ""))
            .await
            .map(|printed| LastHeard::members_in(&printed, network))
    }

    /// Has it keep the members met in the network of the mark, each in place of a word of the same member from before.
    pub(crate) async fn keep_members_met(
        &self,
        members: &[LastHeard],
        network: NetworkMark,
        clock: &dyn MonotonicTime,
    ) -> Result<(), KeeperRefusal> {
        let verb = KeeperVerb::KeepCards;
        let lines: String = members.iter().map(|member| member.line(network)).collect();
        in_time(verb, clock, self.whole_answer(verb, &lines))
            .await
            .map(drop)
    }

    /// The key of the member of the name, which the keeper holds from every other session until the value is dropped or this process ends, soon after which it is ended where it does not end by itself, an earlier end of the keeper going to the run record.
    pub(crate) async fn hold_key(
        &self,
        member: KeptMember,
        name: &Handle,
        clock: &MonotonicClock,
        report: &RunRecord,
    ) -> Result<KeyHeldByAKeeper, KeeperRefusal> {
        in_time(
            member.verb(),
            &**clock,
            self.key_answered(member.verb(), name, clock, report),
        )
        .await
    }

    /// All that the keeper prints for the verb and the input, once it ended with status 0.
    async fn whole_answer(&self, verb: KeeperVerb, input: &str) -> Result<Vec<u8>, KeeperRefusal> {
        let (mut run, handing) = self.started(verb, None, WHOLE_ANSWER_MAX_BYTES)?;
        run.ended(handed_whole(handing, input)).await?;
        Ok(run.output.kept)
    }

    /// The key on the first line that the keeper prints, which it goes on holding, a run that ends without a line being judged by its end.
    async fn key_answered(
        &self,
        verb: KeeperVerb,
        name: &Handle,
        clock: &MonotonicClock,
        report: &RunRecord,
    ) -> Result<KeyHeldByAKeeper, KeeperRefusal> {
        let (mut run, held_open) = self.started(verb, Some(name), KEY_LINE_MAX_BYTES)?;
        let judged = run.printed_a_line_or_ended().await;
        let no_key = verb.failed(KeeperFailing::AnswerIsNoKey);
        let Some(line) = run.output.first_line() else {
            judged?;
            return Err(no_key);
        };
        key_on(line)
            .map(|key| run.holding(key, held_open, Arc::clone(clock), Arc::clone(report)))
            .ok_or(no_key)
    }

    /// The program run with the verb in a process group of its own, so that its children can be ended with it, for the network that this session is in and without what this process may have been handed for itself.
    fn started(
        &self,
        verb: KeeperVerb,
        name: Option<&Handle>,
        answer_max_bytes: usize,
    ) -> Result<(Run, ChildStdin), KeeperRefusal> {
        let mut command = Command::new(&self.program);
        for variable in WITHHELD_FROM_STARTED_PROGRAMS {
            command.env_remove(variable.name());
        }
        let mut child = command
            .arg(verb.word())
            .args(name.map(Handle::as_str))
            .envs(
                self.network
                    .get()
                    .map(|network| (Variable::Network.name(), network.as_str())),
            )
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|source| verb.failed(KeeperFailing::NotStarted(source.to_string())))?;
        let streams = child
            .stdin
            .take()
            .zip(child.stdout.take())
            .zip(child.stderr.take());
        let running = Running {
            verb,
            child: Some(child),
            being_ended: Arc::clone(&self.being_ended),
        };
        match streams {
            Some(((input, output), errors)) => {
                let run = Run {
                    running,
                    output: Heard::up_to(answer_max_bytes, output),
                    errors: Heard::up_to(SENTENCE_MAX_BYTES, errors),
                };
                Ok((run, input))
            }
            None => Err(verb.failed(KeeperFailing::Unread(NO_STREAMS.to_owned()))),
        }
    }
}

/// A stream of a keeper with the first of what it gave so far.
struct Heard<Stream> {
    stream: Stream,
    kept: Vec<u8>,
    kept_at_most: usize,
    a_line_ended: bool,
}

impl<Stream: AsyncRead + AsFd + Unpin> Heard<Stream> {
    /// The stream of which nothing was heard yet and as many bytes are to be kept at the most.
    const fn up_to(kept_at_most: usize, stream: Stream) -> Self {
        Self {
            stream,
            kept: Vec::new(),
            kept_at_most,
            a_line_ended: false,
        }
    }

    /// Reads all that the stream gives for as long as it is asked.
    async fn listened(&mut self) -> Infallible {
        loop {
            self.take_in().await;
        }
    }

    /// Reads until a line has ended, for ever where the stream closes before one does.
    async fn heard_a_line(&mut self) {
        while !self.a_line_ended {
            self.take_in().await;
        }
    }

    /// Reads what the stream gives next, waiting for ever once it gives nothing more.
    async fn take_in(&mut self) {
        let mut chunk = [0; CHUNK_BYTES];
        match self.stream.read(&mut chunk).await {
            Ok(0) | Err(_) => future::pending().await,
            Ok(read) => self.keep(chunk.get(..read).unwrap_or_default()),
        }
    }

    /// Reads what stands in the stream now, whoever may still write to it.
    fn take_what_stands_in_it(&mut self) -> io::Result<()> {
        let mut standing = Vec::new();
        let stream = File::from(self.stream.as_fd().try_clone_to_owned()?);
        let read = stream.take(PIPE_MAX_BYTES).read_to_end(&mut standing);
        self.keep(&standing);
        match read {
            Err(unread) if unread.kind() != io::ErrorKind::WouldBlock => Err(unread),
            Ok(_) | Err(_) => Ok(()),
        }
    }

    /// Keeps as much of what was read as there is room for.
    fn keep(&mut self, read: &[u8]) {
        self.a_line_ended |= read.contains(&LINE_END);
        let room = self.kept_at_most.saturating_sub(self.kept.len());
        self.kept.extend(read.iter().take(room));
    }

    /// The first line without its end, cut where no more was kept, none before it has ended.
    fn first_line(&self) -> Option<&[u8]> {
        self.kept
            .split(|byte| *byte == LINE_END)
            .next()
            .filter(|_line| self.a_line_ended)
    }
}

/// The groups of ended runs of which something may be left, each looked after beside whoever ended it.
#[derive(Debug, Default)]
struct GroupsBeingEnded {
    how_many: Mutex<usize>,
    one_is_over: Condvar,
}

impl GroupsBeingEnded {
    /// Asks on a thread of its own, again and again until its bound runs out, whether anything of a group is left, the asking being what ends it, and returns at once.
    fn look_after(self: &Arc<Self>, mut is_anything_left: impl FnMut() -> bool + Send + 'static) {
        self.change(|how_many| how_many.saturating_add(1));
        let groups = Arc::clone(self);
        let looking = thread::Builder::new().spawn(move || {
            let began = Instant::now();
            while is_anything_left() && began.elapsed() < GROUP_ENDS_WITHIN {
                thread::sleep(KILLED_AGAIN_AFTER);
            }
            groups.change(|how_many| how_many.saturating_sub(1));
        });
        if looking.is_err() {
            self.change(|how_many| how_many.saturating_sub(1));
        }
    }

    /// Waits until no group is looked after, for all of them together no longer than for one.
    fn wait(&self) {
        drop(
            self.one_is_over
                .wait_timeout_while(self.locked(), GROUP_ENDS_WITHIN, |how_many| *how_many > 0),
        );
    }

    /// Has as many groups looked after from now on as the change makes of those until now.
    fn change(&self, changed: impl FnOnce(usize) -> usize) {
        let mut how_many = self.locked();
        *how_many = changed(*how_many);
        drop(how_many);
        self.one_is_over.notify_all();
    }

    fn locked(&self) -> MutexGuard<'_, usize> {
        self.how_many.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A process of the keeper, ended with its children when dropped before its end.
struct Running {
    verb: KeeperVerb,
    /// The process, there until the value is dropped, which hands it to those being ended.
    child: Option<Child>,
    being_ended: Arc<GroupsBeingEnded>,
}

impl Running {
    /// Waits for the end of the process, which is heard though the task reads a stream that always has more to give.
    async fn ended(&mut self) -> io::Result<ExitStatus> {
        match &mut self.child {
            Some(child) => unconstrained(child.wait()).await,
            None => future::pending().await,
        }
    }
}

impl Drop for Running {
    /// Kills the group at once, and has it killed again beside the caller until nothing of it is left, since a child that is forked as the kill is sent escapes it.
    fn drop(&mut self) {
        let unended = self.child.take().and_then(|child| {
            let group = i32::try_from(child.id()?).ok()?;
            Some((child, Pid::from_raw(group)))
        });
        if let Some((mut child, group)) = unended {
            let mut is_anything_left = move || {
                let is_signaled = killpg(group, Signal::SIGKILL).is_ok();
                drop(child.try_wait());
                is_signaled
            };
            if is_anything_left() {
                self.being_ended.look_after(is_anything_left);
            }
        }
    }
}

/// A run of the keeper with what it told so far, which has answered when it has ended, whoever still holds its streams open.
struct Run {
    running: Running,
    output: Heard<ChildStdout>,
    errors: Heard<ChildStderr>,
}

impl Run {
    /// Waits for the end of the run, its input being handed meanwhile, and judges it.
    async fn ended(&mut self, handing: impl Future<Output = ()>) -> Result<(), KeeperRefusal> {
        let ended = tokio::select! {
            ended = self.running.ended() => ended,
            (never, _, ()) = async {
                tokio::join!(self.output.listened(), self.errors.listened(), handing)
            } => match never {},
        };
        self.judged(ended)
    }

    /// Waits until the run has printed a line, or judges it once it ended without one.
    async fn printed_a_line_or_ended(&mut self) -> Result<(), KeeperRefusal> {
        let ended = tokio::select! {
            biased;
            () = self.output.heard_a_line() => return Ok(()),
            never = self.errors.listened() => match never {},
            ended = self.running.ended() => ended,
        };
        self.judged(ended)
    }

    /// Judges the run that ended so by all that it told until then.
    fn judged(&mut self, ended: io::Result<ExitStatus>) -> Result<(), KeeperRefusal> {
        let verb = self.running.verb;
        let status = ended
            .and_then(|status| {
                self.output.take_what_stands_in_it()?;
                self.errors.take_what_stands_in_it()?;
                Ok(status)
            })
            .map_err(|source| verb.failed(KeeperFailing::Unread(source.to_string())))?;
        verb.judged(status.into(), sentence_in(&self.errors.kept))
    }

    /// The key with the run that holds it, which goes on until the value is dropped, an earlier end of it going to the run record.
    fn holding(
        self,
        key: SecretKey,
        input_held_open: ChildStdin,
        clock: MonotonicClock,
        report: RunRecord,
    ) -> KeyHeldByAKeeper {
        let (is_held, let_go) = oneshot::channel();
        tokio::spawn(read_past(self.output.stream));
        tokio::spawn(read_past(self.errors.stream));
        tokio::spawn(ended_once_let_go(self.running, let_go, clock, report));
        KeyHeldByAKeeper {
            key,
            _is_held: is_held,
            _input_held_open: input_held_open,
        }
    }
}

/// A member's key that a run of the keeper holds for this session, let go when dropped.
pub struct KeyHeldByAKeeper {
    key: SecretKey,
    _is_held: oneshot::Sender<Infallible>,
    _input_held_open: ChildStdin,
}

impl KeyHeldByAKeeper {
    /// The member's secret key.
    pub(crate) const fn secret_key(&self) -> &SecretKey {
        &self.key
    }
}

/// Records the end of the run that holds a key where it comes before the key is let go, and gives the run no longer to end after that than it has for an answer.
async fn ended_once_let_go(
    mut holder: Running,
    let_go: oneshot::Receiver<Infallible>,
    clock: MonotonicClock,
    report: RunRecord,
) {
    tokio::select! {
        biased;
        _let_go = let_go => {
            let ends_by = later_by(clock.now(), ANSWERS_WITHIN);
            drop(before_deadline(&*clock, Some(ends_by), holder.ended()).await);
        }
        Ok(status) = holder.ended() => {
            report(ProcessEvent::KeeperEnded { verb: holder.verb, end: status.into() }.into());
        }
    }
}

/// What the keeper answers, none where it refuses, which is told, as it is where the keeper is given up before its answer.
pub(crate) async fn answered<Answer, Refused: From<KeeperRefusal>>(
    verb: KeeperVerb,
    asking: impl Future<Output = Result<Answer, Refused>> + Send,
    tell: impl Fn(Refused) + Send + Sync,
) -> Option<Answer> {
    let mut awaited = AwaitedAnswer {
        verb,
        tell: |refusal: KeeperRefusal| tell(refusal.into()),
        has_come: false,
    };
    let answer = asking.await;
    awaited.has_come = true;
    answer.map_err(&tell).ok()
}

/// The answer that a keeper owes to the verb, told as given up when dropped before it has come.
struct AwaitedAnswer<Tell: Fn(KeeperRefusal)> {
    verb: KeeperVerb,
    tell: Tell,
    has_come: bool,
}

impl<Tell: Fn(KeeperRefusal)> Drop for AwaitedAnswer<Tell> {
    fn drop(&mut self) {
        if !self.has_come {
            (self.tell)(self.verb.given_up());
        }
    }
}

/// What the asking ends with, or that the keeper gave no answer in time.
async fn in_time<Answer>(
    verb: KeeperVerb,
    clock: &dyn MonotonicTime,
    asking: impl Future<Output = Result<Answer, KeeperRefusal>>,
) -> Result<Answer, KeeperRefusal> {
    before_deadline(clock, Some(later_by(clock.now(), ANSWERS_WITHIN)), asking)
        .await
        .unwrap_or_else(|| Err(verb.failed(KeeperFailing::NoAnswerInTime)))
}

/// Hands the text over and closes the input, a keeper that ends before it read all being judged by its end.
async fn handed_whole(mut input: ChildStdin, text: &str) {
    drop(input.write_all(text.as_bytes()).await);
}

/// Reads the stream to its close, so that whoever writes to it never waits for a reader.
async fn read_past(mut stream: impl AsyncRead + Unpin) {
    drop(tokio::io::copy(&mut stream, &mut tokio::io::sink()).await);
}

/// The key whose text is all of the line, none where it holds anything else, a blank included, which may stand before what was cut off.
fn key_on(line: &[u8]) -> Option<SecretKey> {
    str::from_utf8(line)
        .ok()
        .filter(|text| text.len() == HandedKey::TEXT_BYTES)
        .and_then(HandedKey::in_text)
        .map(HandedKey::into_key)
}

/// The public key on each line that holds one and nothing else, none where the text says something and no line of it holds one.
fn public_keys_in(printed: &[u8]) -> Option<Vec<PublicKey>> {
    let keys: Vec<PublicKey> = printed
        .split(|byte| *byte == LINE_END)
        .filter_map(|line| parse_public_key(str::from_utf8(line).ok()?).ok())
        .collect();
    (!keys.is_empty() || printed.trim_ascii().is_empty()).then_some(keys)
}

/// The network of the text, none where it is that of no network that a session can join.
fn network_in(text: Vec<u8>) -> Option<NetworkTold> {
    let text = String::from_utf8(text).ok()?;
    let told = NetworkTold::of_text(Path::new(THE_KEEPERS_ANSWER), &text).ok()?;
    parse_public_key(&told.config.owner).ok()?;
    Some(told)
}

/// The first line that says anything of what a keeper told on standard error, cut at the bound.
fn sentence_in(told: &[u8]) -> String {
    String::from_utf8_lossy(told)
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
        .chars()
        .take(SENTENCE_MAX_CHARACTERS)
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use std::fs::{self, Permissions};
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    use super::*;
    use crate::test_waits::{OrFailTheTest, answered_within};

    const EXECUTABLE_MODE: u32 = 0o700;

    /// A keeper in the directory that does at each verb, its first argument, what the lines of the shell say.
    pub fn keeper_that_does(directory: &Path, lines: &str) -> Keeper {
        let program = directory.join("keeper");
        fs::write(&program, format!("#!/bin/sh\n{lines}\n")).unwrap();
        fs::set_permissions(&program, Permissions::from_mode(EXECUTABLE_MODE)).unwrap();
        Keeper::at(program)
    }

    /// How many groups stay beside each other, enough that a wait for each in turn shows.
    const GROUPS_THAT_STAY: u32 = 4;

    #[test]
    fn groups_that_stay_hold_nobody_up_and_are_waited_for_together_no_longer_than_one() {
        let groups = Arc::new(GroupsBeingEnded::default());
        let began = Instant::now();

        for _group in 0..GROUPS_THAT_STAY {
            groups.look_after(|| true);
        }
        let handed_over = began.elapsed();
        groups.wait();
        let waited = began.elapsed();

        assert!(handed_over < GROUP_ENDS_WITHIN, "{handed_over:?}");
        assert!(
            waited >= GROUP_ENDS_WITHIN && waited < GROUP_ENDS_WITHIN * 2,
            "{waited:?}"
        );
    }

    #[test]
    fn a_group_is_waited_for_no_longer_than_anything_of_it_is_left() {
        const LOOKS_UNTIL_IT_IS_GONE: u32 = 3;
        let groups = Arc::new(GroupsBeingEnded::default());
        let mut looks = 0;

        groups.look_after(move || {
            looks += 1;
            looks < LOOKS_UNTIL_IT_IS_GONE
        });
        let began = Instant::now();
        groups.wait();

        assert!(began.elapsed() < GROUP_ENDS_WITHIN, "{:?}", began.elapsed());
        assert_eq!(*groups.locked(), 0);
    }

    /// How long the end of a program that does nothing may take to be heard: chosen, not measured, far above any of it.
    const ENDS_WITHIN: Duration = Duration::from_secs(10);

    #[tokio::test]
    async fn the_end_of_a_keeper_is_heard_beside_a_stream_that_always_has_more_to_give() {
        let mut running = Running {
            verb: KeeperVerb::Key,
            child: Some(Command::new("true").spawn().unwrap()),
            being_ended: Arc::default(),
        };
        let flooded = async {
            loop {
                tokio::task::consume_budget().await;
            }
        };

        let ended = answered_within(ENDS_WITHIN, "end of the keeper", async {
            tokio::select! {
                biased;
                never = flooded => never,
                ended = running.ended() => ended,
            }
        })
        .await
        .or_fail_the_test();

        assert!(ended.unwrap().success());
    }
}
