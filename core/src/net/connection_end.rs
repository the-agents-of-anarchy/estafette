//! Why this side ends a connection: said by the register that holds the connection, and by nothing else, and read by whoever waits for the end.

use tokio::sync::watch;

/// Why this side ends a connection to a card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndedFor {
    /// The process at its other end is gone.
    GoneProcess,
    /// A request over it failed or was refused.
    FailedRequest,
    /// The Probe that alone used it has ended.
    EndedProbe,
    /// The card spoke, by a Presence or an Introduce that was taken, its address the same or not, or it left, and the connection's slot was emptied.
    CardsWord,
    /// A rebind closes the endpoint.
    Rebind,
    /// This session stops.
    Stop,
    /// This session leaves to a later one of its key.
    LaterSession,
}

impl EndedFor {
    /// Whether a dial that went to the connection's path may wait there for nobody, so that another is begun beside it: not at a card's word, whose connection closes only once every request on it was answered, nor where this side soon has no use for a dial.
    pub const fn may_leave_a_dial_unanswered(self) -> bool {
        match self {
            Self::GoneProcess | Self::FailedRequest | Self::EndedProbe => true,
            Self::CardsWord | Self::Rebind | Self::Stop | Self::LaterSession => false,
        }
    }

    /// Whether the whole endpoint closes for it, so that nothing a request ends with afterwards takes its place.
    const fn closes_the_endpoint(self) -> bool {
        match self {
            Self::Rebind | Self::Stop | Self::LaterSession => true,
            Self::GoneProcess | Self::FailedRequest | Self::EndedProbe | Self::CardsWord => false,
        }
    }
}

/// The one place where the reason of a connection's end is written, which has no copy, so that whoever keeps it under a lock has every reason said under that lock.
#[derive(Debug)]
pub struct SaidEnd(watch::Sender<Option<EndedFor>>);

impl SaidEnd {
    /// The end of a connection of which nothing is said yet.
    pub fn unsaid() -> Self {
        Self(watch::Sender::new(None))
    }

    /// Says why this side ends the connection, the last reason said counting but after one for which the whole endpoint closes.
    pub fn say(&self, why: EndedFor) {
        self.0.send_modify(|reason| {
            if !reason.is_some_and(EndedFor::closes_the_endpoint) {
                *reason = Some(why);
            }
        });
    }

    /// The end as whoever waits for it reads it, whatever is said later included.
    pub fn told(&self) -> ToldEnd {
        ToldEnd(self.0.subscribe())
    }
}

/// The reason of a connection's end, to be read alone.
pub struct ToldEnd(watch::Receiver<Option<EndedFor>>);

impl ToldEnd {
    /// Why this side ends the connection, as far as it said.
    pub fn reason(&self) -> Option<EndedFor> {
        *self.0.borrow()
    }
}
