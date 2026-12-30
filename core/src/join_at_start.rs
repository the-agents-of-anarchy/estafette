//! What keeps a session from having joined, as every call of its agent learns of it: the join that the server makes at its start under the name it was given, or what the last join was refused for.

use std::time::Duration;

use tokio::sync::watch;

use crate::clock::{MonotonicTime, before_deadline, later_by};
use crate::errors::ErrorCode;
use crate::handle::Handle;
use crate::inbox::whose::Membership;
use crate::keeper::KeeperFailure;
use crate::net::direct::ACK_TIMEOUT;
use crate::next_change::next_change_of;
use crate::refused_join::{Got, KeyNotHad, Lack, NameInUse, RefusedJoin};
use crate::session_keys::KeySource;
use crate::session_start::KeptOut;

/// How long from its start a server asks for the name it was given while another session here has it, since a session is often started again before its old server has ended, and while its keeper does not hand over what the join needs.
pub const ASKS_FOR_A_NAME_FOR: Duration = Duration::from_secs(30);
/// How long a call that needs a name waits for the join at the start, as long as a send waits for its acknowledgement.
const CALL_WAITS_FOR: Duration = ACK_TIMEOUT;

/// The agent called for a join under another name while the one at the start was under way.
pub struct Overruled;

/// What a look of the join at the start met that may pass, so that the join looks again; every other refusal ends it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MayPass {
    /// Another session of this machine lives by the key, which came to this one from the source.
    KeyInUseHere(KeySource),
    /// A living session holds the key of the name at the keeper, which told so in its own sentence.
    KeyHeldAtTheKeeper { told: String },
    /// The keeper has not handed over what it was asked for.
    NotHandedOver(NotHandedOver),
}

/// What a keeper answered that may yet hand over what it was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotHandedOver {
    /// The network, which it says in its own sentence is held.
    NetworkHeld { told: String },
    /// The network, at which it was late or failed.
    Network(KeeperFailure),
    /// The key, at which it was late or failed.
    Key(KeeperFailure),
}

impl From<NotHandedOver> for Lack {
    fn from(not_handed_over: NotHandedOver) -> Self {
        match not_handed_over {
            NotHandedOver::NetworkHeld { told } => Self::Network(KeptOut::NetworkHeld { told }),
            NotHandedOver::Network(failure) => Self::Network(KeptOut::KeeperFailed(failure)),
            NotHandedOver::Key(failure) => Self::Key(KeyNotHad::KeeperFailed(failure)),
        }
    }
}

impl MayPass {
    /// What may pass of a refusal, none where it is the last word on the join.
    pub fn of(refusal: &RefusedJoin) -> Option<Self> {
        match refusal {
            RefusedJoin::NameInUse(NameInUse::Here(key)) => Some(Self::KeyInUseHere(*key)),
            RefusedJoin::NameInUse(NameInUse::AtTheKeeper { told }) => {
                Some(Self::KeyHeldAtTheKeeper { told: told.clone() })
            }
            RefusedJoin::ForLackOf(Lack::Network(KeptOut::NetworkHeld { told })) => {
                Some(Self::NotHandedOver(NotHandedOver::NetworkHeld {
                    told: told.clone(),
                }))
            }
            RefusedJoin::ForLackOf(Lack::Network(KeptOut::KeeperFailed(failure))) => {
                Some(Self::NotHandedOver(NotHandedOver::Network(failure.clone())))
            }
            RefusedJoin::ForLackOf(Lack::Key(KeyNotHad::KeeperFailed(failure))) => {
                Some(Self::NotHandedOver(NotHandedOver::Key(failure.clone())))
            }
            RefusedJoin::NameInUse(NameInUse::WithoutAMember { .. })
            | RefusedJoin::ForLackOf(
                Lack::Network(
                    KeptOut::KeyInvalid(_)
                    | KeptOut::NoNetwork { .. }
                    | KeptOut::NetworkRefused { .. }
                    | KeptOut::CannotJoin { .. },
                )
                | Lack::Key(KeyNotHad::LockNotMade(_))
                | Lack::Member(_)
                | Lack::Port(_)
                | Lack::OpenNetwork { .. },
            ) => None,
        }
    }

    /// Whether the look has waited for it already, as it does for the lock of this machine, so that the next one may follow at once.
    pub const fn was_waited_for(&self) -> bool {
        match self {
            Self::KeyInUseHere(_) => true,
            Self::KeyHeldAtTheKeeper { .. } | Self::NotHandedOver(_) => false,
        }
    }

    /// The refusal that a call of `join` under the same name is answered with at once, none where it waits with the join at the start.
    fn told_to_a_join(&self) -> Option<RefusedJoin> {
        match self {
            Self::KeyInUseHere(_) => None,
            Self::KeyHeldAtTheKeeper { told } => {
                Some(NameInUse::AtTheKeeper { told: told.clone() }.into())
            }
            Self::NotHandedOver(what) => Some(Lack::from(what.clone()).into()),
        }
    }

    /// Whether another join that has had this shows that the look would meet it no more.
    fn is_over_with(&self, got: Got) -> bool {
        match self {
            Self::KeyInUseHere(_) | Self::KeyHeldAtTheKeeper { .. } => false,
            Self::NotHandedOver(what) => Lack::from(what.clone()).is_over_with(got),
        }
    }

    /// What every other call is told while the join under the name goes on.
    fn told_while_joining_as(&self, name: Handle) -> ErrorCode {
        match self {
            Self::KeyInUseHere(key) => ErrorCode::NameStillInUse { name, key: *key },
            Self::KeyHeldAtTheKeeper { told: _ } => ErrorCode::NameStillInUse {
                name,
                key: KeySource::NotHanded,
            },
            Self::NotHandedOver(what) => ErrorCode::KeeperStillFails {
                name,
                cause: what.clone(),
            },
        }
    }
}

/// The standing of a session that has not joined, from which every call of its agent is told.
pub struct StandingBeforeAJoin {
    standing: watch::Sender<Standing>,
}

/// Where the session stands for the agent.
enum Standing {
    /// The join at the start goes on, with what its last look met, if that was refused.
    UnderWay {
        name: Handle,
        last_look: Option<MayPass>,
    },
    /// The join at the start gave its name up as in use, which the agent has been told or not yet.
    NameInUseAtStart {
        name: Handle,
        in_use: NameInUse,
        is_told: bool,
    },
    /// The last join was refused for a lack, whoever began it, which every call is told.
    Refused(LastRefusal),
    /// A join that the agent called for goes on under the name and has what the last one lacked.
    JoiningAgain { name: Handle },
    /// The join at the start succeeded, and the agent does not know yet what a join notes.
    Joined,
    /// The agent called for another name while the join went on, which ends for it.
    Overruled,
    /// Nothing is left to tell of it.
    Settled,
}

/// What the last join was refused for.
struct LastRefusal {
    lack: Lack,
    /// The name that the join at the start was under, none where the agent called for the join.
    started_as: Option<Handle>,
}

impl LastRefusal {
    /// What a call that needs a name is told of it: what keeps the session out whatever its name in its own words, and what was met under a name with that name, where the join at the start was under it.
    fn told(&self) -> ErrorCode {
        let refusal = RefusedJoin::from(self.lack.clone());
        match (&self.lack, &self.started_as) {
            (Lack::Network(_) | Lack::Key(_), Some(_) | None)
            | (Lack::Member(_) | Lack::Port(_) | Lack::OpenNetwork { .. }, None) => refusal.into(),
            (Lack::Member(_) | Lack::Port(_) | Lack::OpenNetwork { .. }, Some(name)) => {
                told_of_a_start(name, &refusal)
            }
        }
    }
}

/// What a call is told of the join at the start that was refused.
fn told_of_a_start(name: &Handle, refusal: &RefusedJoin) -> ErrorCode {
    ErrorCode::NotJoinedAtStart {
        name: name.clone(),
        reason: refusal.to_string(),
    }
}

impl Standing {
    /// What a call of `join` under the same name is told at once of the last look of the join under way.
    fn told_to_a_join(&self) -> Option<RefusedJoin> {
        match self {
            Self::UnderWay {
                last_look: Some(met),
                ..
            } => met.told_to_a_join(),
            Self::UnderWay {
                last_look: None, ..
            }
            | Self::NameInUseAtStart { .. }
            | Self::Refused(_)
            | Self::JoiningAgain { .. }
            | Self::Joined
            | Self::Overruled
            | Self::Settled => None,
        }
    }

    /// What a call that needs a name is told now where it waits for no join any longer, none where nothing of a join is left to tell it.
    fn told(&self) -> Option<ErrorCode> {
        match self {
            Self::NameInUseAtStart { is_told: true, .. } => None,
            Self::NameInUseAtStart { is_told: false, .. }
            | Self::UnderWay { .. }
            | Self::Refused(_)
            | Self::JoiningAgain { .. }
            | Self::Joined
            | Self::Overruled
            | Self::Settled => self.kept_from_joining_by(),
        }
    }

    /// What keeps the session from having joined, whether the agent has been told of it or not, none where nothing of a join does.
    fn kept_from_joining_by(&self) -> Option<ErrorCode> {
        match self {
            Self::UnderWay { name, last_look } => Some(last_look.as_ref().map_or_else(
                || ErrorCode::StillJoining { name: name.clone() },
                |met| met.told_while_joining_as(name.clone()),
            )),
            Self::JoiningAgain { name } => Some(ErrorCode::JoiningAgain { name: name.clone() }),
            Self::Refused(last) => Some(last.told()),
            Self::NameInUseAtStart { name, in_use, .. } => {
                Some(told_of_a_start(name, &in_use.clone().into()))
            }
            Self::Joined | Self::Overruled | Self::Settled => None,
        }
    }

    /// Notes that the agent has been told what there is to tell, and returns whether it is told something else from now on, as it is of a name in use at the start alone.
    const fn note_that_it_is_told(&mut self) -> bool {
        match self {
            Self::NameInUseAtStart { is_told, .. } => !std::mem::replace(is_told, true),
            Self::UnderWay { .. }
            | Self::Refused(_)
            | Self::JoiningAgain { .. }
            | Self::Joined
            | Self::Overruled
            | Self::Settled => false,
        }
    }

    /// Whether a join that every call waits for goes on.
    const fn is_of_a_join_waited_for(&self) -> bool {
        match self {
            Self::UnderWay { .. } | Self::JoiningAgain { .. } => true,
            Self::NameInUseAtStart { .. }
            | Self::Refused(_)
            | Self::Joined
            | Self::Overruled
            | Self::Settled => false,
        }
    }

    /// Leaves nothing to tell of a lack that a join has met, nor of a name in use at the start that the agent has been told of.
    fn end_what_was_lacked(&mut self) {
        match self {
            Self::Refused(_)
            | Self::JoiningAgain { .. }
            | Self::NameInUseAtStart { is_told: true, .. } => *self = Self::Settled,
            Self::UnderWay { .. }
            | Self::NameInUseAtStart { is_told: false, .. }
            | Self::Joined
            | Self::Overruled
            | Self::Settled => {}
        }
    }

    /// Ends the join at the start for another one: what goes on is overruled, a name in use is told no more, and what succeeded or keeps the session out stands.
    fn overrule(&mut self) {
        match self {
            Self::UnderWay { .. } => *self = Self::Overruled,
            Self::NameInUseAtStart { .. } => *self = Self::Settled,
            Self::Refused(_)
            | Self::JoiningAgain { .. }
            | Self::Joined
            | Self::Overruled
            | Self::Settled => {}
        }
    }
}

impl StandingBeforeAJoin {
    /// The join under the name, under way from now on where one is given.
    pub fn under(name: Option<Handle>) -> Self {
        Self {
            standing: watch::Sender::new(name.map_or(Standing::Settled, |name| {
                Standing::UnderWay {
                    name,
                    last_look: None,
                }
            })),
        }
    }

    /// Notes what a look of the join at the start met, which goes on.
    pub fn look_met(&self, met: MayPass) {
        self.note_the_last_look(Some(met));
    }

    /// Notes that a look took the name for this session, which goes on joining under it.
    pub fn name_is_taken(&self) {
        self.note_the_last_look(None);
    }

    /// Notes what the last look of the join under way met, none where it was not refused.
    fn note_the_last_look(&self, met: Option<MayPass>) {
        self.standing.send_modify(|standing| {
            if let Standing::UnderWay { last_look, .. } = standing {
                *last_look = met;
            }
        });
    }

    /// Notes that a join which the agent called for under the name has had this, so that no call is told any more that it lacks it.
    pub fn a_call_has(&self, got: Got, name: &Handle) {
        self.standing.send_if_modified(|standing| match standing {
            Standing::Refused(last) if last.lack.is_over_with(got) => {
                *standing = Standing::JoiningAgain { name: name.clone() };
                true
            }
            Standing::UnderWay {
                last_look: last_look @ Some(_),
                ..
            } => last_look.take_if(|met| met.is_over_with(got)).is_some(),
            Standing::UnderWay {
                last_look: None, ..
            }
            | Standing::Refused(_)
            | Standing::NameInUseAtStart { .. }
            | Standing::JoiningAgain { .. }
            | Standing::Joined
            | Standing::Overruled
            | Standing::Settled => false,
        });
    }

    /// Has every call told what a join lacked which the agent called for and which was refused, or, where it lacked nothing, as beside a name in use, that nothing keeps the session out; the join at the start stands while it goes on or once it succeeded.
    pub fn a_call_was_refused(&self, lack: Option<Lack>) {
        self.standing.send_modify(|standing| match standing {
            Standing::NameInUseAtStart { .. }
            | Standing::Refused(_)
            | Standing::JoiningAgain { .. }
            | Standing::Settled => {
                if let Some(lack) = lack {
                    *standing = Standing::Refused(LastRefusal {
                        lack,
                        started_as: None,
                    });
                } else {
                    standing.end_what_was_lacked();
                }
            }
            Standing::UnderWay { .. } | Standing::Joined | Standing::Overruled => {}
        });
    }

    /// Keeps that the join succeeded until the agent is told what a join notes.
    pub fn joined(&self) {
        self.standing.send_replace(Standing::Joined);
    }

    /// Whether the join succeeded and the agent is still to be told what a join notes, which it is then.
    pub fn is_to_tell_its_notes(&self) -> bool {
        self.standing.send_if_modified(|standing| {
            let is_untold = matches!(standing, Standing::Joined);
            if is_untold {
                *standing = Standing::Settled;
            }
            is_untold
        })
    }

    /// Leaves nothing to tell of any join.
    pub fn settle(&self) {
        self.standing.send_replace(Standing::Settled);
    }

    /// Keeps the refusal of the join under way for the agent, none where the session ended meanwhile, and returns the name it was under; none, and nothing kept, where the agent called for another name meanwhile.
    pub fn refused(&self, refusal: Option<RefusedJoin>) -> Option<Handle> {
        let mut refused_under = None;
        self.standing.send_modify(|standing| match standing {
            Standing::UnderWay { name, .. } => {
                let name = name.clone();
                refused_under = Some(name.clone());
                *standing = match refusal {
                    Some(RefusedJoin::NameInUse(in_use)) => Standing::NameInUseAtStart {
                        name,
                        in_use,
                        is_told: false,
                    },
                    Some(RefusedJoin::ForLackOf(lack)) => Standing::Refused(LastRefusal {
                        lack,
                        started_as: Some(name),
                    }),
                    None => Standing::Settled,
                };
            }
            Standing::Overruled => *standing = Standing::Settled,
            Standing::NameInUseAtStart { .. }
            | Standing::Refused(_)
            | Standing::JoiningAgain { .. }
            | Standing::Joined
            | Standing::Settled => {}
        });
        refused_under
    }

    /// Waits for the end of a join under way as long as a call may, and tells what the last join was refused for, or, once, that the name of the start is in use where the agent does not know it yet.
    ///
    /// # Errors
    /// Where the join goes on past the wait, that it does, with what its last look met; else the refusal.
    pub async fn awaited(&self, clock: &dyn MonotonicTime) -> Result<(), ErrorCode> {
        let waits_until = later_by(clock.now(), CALL_WAITS_FOR);
        before_deadline(clock, Some(waits_until), self.ended()).await;
        let mut told = None;
        self.standing.send_if_modified(|standing| {
            told = standing.told();
            standing.note_that_it_is_told()
        });
        told.map_or(Ok(()), Err)
    }

    /// The membership of the session as a client of its inbox socket is told of it, which counts as no word to the agent and still tells a name in use at the start once the agent has had its one word of that.
    pub fn membership(&self) -> Membership {
        match &*self.standing.borrow() {
            Standing::UnderWay { name, .. } => Membership::joining(name),
            standing @ (Standing::NameInUseAtStart { .. }
            | Standing::Refused(_)
            | Standing::JoiningAgain { .. }
            | Standing::Joined
            | Standing::Overruled
            | Standing::Settled) => Membership::refused_with(
                &standing
                    .kept_from_joining_by()
                    .unwrap_or(ErrorCode::NotJoined),
            ),
        }
    }

    /// Ends at the next change of the standing after this call.
    pub fn next_change(&self) -> impl Future<Output = ()> + Send + use<> {
        next_change_of(&self.standing)
    }

    /// Waits for the end of the join as a call of `join` under its name does, however long that takes, or for the next look that the keeper refuses, after which the join goes on.
    ///
    /// # Errors
    /// The refusal that the join ended with, which the agent then knows, or that of the look.
    pub async fn shared_end(&self) -> Result<(), RefusedJoin> {
        let mut standing = self.standing.subscribe();
        while matches!(*standing.borrow_and_update(), Standing::UnderWay { .. }) {
            drop(standing.changed().await);
            let refused_meanwhile = standing.borrow().told_to_a_join();
            if let Some(refusal) = refused_meanwhile {
                return Err(refusal);
            }
        }
        let mut shared = Ok(());
        self.standing.send_if_modified(|standing| match standing {
            Standing::NameInUseAtStart {
                in_use, is_told, ..
            } => {
                shared = Err(in_use.clone().into());
                *is_told = true;
                true
            }
            Standing::Refused(last) => {
                shared = Err(last.lack.clone().into());
                false
            }
            Standing::UnderWay { .. }
            | Standing::JoiningAgain { .. }
            | Standing::Joined
            | Standing::Overruled
            | Standing::Settled => false,
        });
        shared
    }

    /// Has the join ended for one that the agent calls for and that can be made, and returns once nothing of it goes on.
    pub async fn make_way(&self) {
        self.standing.send_modify(Standing::overrule);
        self.stands_so(|standing| !matches!(standing, Standing::Overruled))
            .await;
    }

    /// Waits until the agent calls for a join under another name while this one is under way.
    pub async fn overruled(&self) -> Overruled {
        self.stands_so(|standing| matches!(standing, Standing::Overruled))
            .await;
        Overruled
    }

    /// Whether the join goes on, and under the name.
    pub fn is_under_way_under(&self, asked: &Handle) -> bool {
        matches!(&*self.standing.borrow(), Standing::UnderWay { name, .. } if name == asked)
    }

    /// Waits until no join goes on that every call waits for.
    async fn ended(&self) {
        self.stands_so(|standing| !standing.is_of_a_join_waited_for())
            .await;
    }

    /// Waits until the standing meets the condition.
    async fn stands_so(&self, condition: impl FnMut(&Standing) -> bool) {
        drop(self.standing.subscribe().wait_for(condition).await);
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU16;

    use super::*;
    use crate::clock::RuntimeClock;
    use crate::errors::tests::doctor_of_the_default_cards;
    use crate::errors::{NetworkServed, PortNotLetGo};
    use crate::refused_join::{NoMember, PortNotHad};
    use crate::session_keys::HandedKeyInvalid;

    const NETWORK: &str = "acme";
    const TOLD: &str = "The key of anna lies in the other safe.";

    fn anna() -> Handle {
        "anna".parse().unwrap()
    }

    /// A refusal of a join for each cause there is but a lock that could not be made and a port that another process holds, which are told as those beside them.
    fn refusals() -> Vec<RefusedJoin> {
        let told = || TOLD.to_owned();
        let doctor = || doctor_of_the_default_cards(NETWORK);
        vec![
            NameInUse::Here(KeySource::NotHanded).into(),
            NameInUse::Here(KeySource::Handed).into(),
            NameInUse::WithoutAMember { name: anna() }.into(),
            NameInUse::AtTheKeeper { told: told() }.into(),
            KeptOut::KeyInvalid(HandedKeyInvalid).into(),
            KeptOut::NoNetwork { cause: told() }.into(),
            KeptOut::NetworkRefused { told: told() }.into(),
            KeptOut::NetworkHeld { told: told() }.into(),
            KeptOut::KeeperFailed(KeeperFailure::of_a_late_network()).into(),
            KeptOut::CannotJoin { cause: told() }.into(),
            KeyNotHad::KeeperFailed(KeeperFailure::of_a_late_network()).into(),
            NoMember::NameUnknown {
                name: anna(),
                near: Vec::new(),
            }
            .into(),
            NoMember::RefusedByTheKeeper { told: told() }.into(),
            NoMember::CardInvalid { doctor: doctor() }.into(),
            NoMember::NotMade { reason: told() }.into(),
            NoMember::SidecarInvalid { doctor: doctor() }.into(),
            Lack::Port(PortNotHad::NotLetGo {
                network: NetworkServed::OfAKeeper,
                port: PortNotLetGo(NonZeroU16::MAX),
            })
            .into(),
            Lack::OpenNetwork { doctor: doctor() }.into(),
        ]
    }

    /// What the refusal says a join lacked, none where it was refused for a name in use.
    fn lack_of(refusal: &RefusedJoin) -> Option<Lack> {
        match refusal {
            RefusedJoin::ForLackOf(lack) => Some(lack.clone()),
            RefusedJoin::NameInUse(_) => None,
        }
    }

    /// The membership told by what a call of a tool that needs a name is answered.
    async fn told_to_a_call(standing: &StandingBeforeAJoin) -> Membership {
        let told = standing.awaited(&RuntimeClock).await;
        Membership::refused_with(&told.err().unwrap_or(ErrorCode::NotJoined))
    }

    #[tokio::test]
    async fn the_server_says_point_2_a_client_is_told_of_every_join_that_a_call_was_refused_as_the_next_call_is()
     {
        for refusal in refusals() {
            let standing = StandingBeforeAJoin::under(None);
            standing.a_call_was_refused(lack_of(&refusal));

            for _call in 0..2 {
                let told_to_a_client = standing.membership();

                assert_eq!(
                    told_to_a_client,
                    told_to_a_call(&standing).await,
                    "{refusal}"
                );
            }
        }
    }

    #[tokio::test]
    async fn the_server_says_point_11_a_client_is_told_of_every_join_at_the_start_that_was_refused_as_the_first_call_is_whatever_later_ones_are()
     {
        for refusal in refusals() {
            let standing = StandingBeforeAJoin::under(Some(anna()));
            standing.refused(Some(refusal.clone()));

            let before_any_call = standing.membership();
            let first_told = told_to_a_call(&standing).await;
            let past_the_first = standing.membership();
            let told_later = told_to_a_call(&standing).await;
            let past_a_later_one = standing.membership();

            assert_eq!(
                [before_any_call, past_the_first, past_a_later_one],
                [(); 3].map(|()| first_told.clone()),
                "{refusal}"
            );
            let is_told_once = matches!(refusal, RefusedJoin::NameInUse(_));
            assert_eq!(told_later != first_told, is_told_once, "{refusal}");
        }
    }

    #[tokio::test]
    async fn the_server_says_point_11_a_name_in_use_at_the_start_is_told_to_a_client_past_a_join_that_a_call_was_refused_only_while_the_agent_does_not_know_it()
     {
        for is_told in [false, true] {
            let standing = StandingBeforeAJoin::under(Some(anna()));
            standing.refused(Some(NameInUse::Here(KeySource::NotHanded).into()));
            if is_told {
                told_to_a_call(&standing).await;
            }

            standing.a_call_was_refused(None);

            let told_to_a_client = standing.membership();
            assert_eq!(
                told_to_a_client,
                told_to_a_call(&standing).await,
                "{is_told}"
            );
        }
    }

    #[test]
    fn the_server_says_point_2_a_join_called_for_again_is_told_in_the_words_of_a_call_and_not_as_one_at_the_start()
     {
        let standing = StandingBeforeAJoin::under(None);
        standing.a_call_was_refused(Some(Lack::Network(KeptOut::NetworkRefused {
            told: TOLD.to_owned(),
        })));

        standing.a_call_has(Got::Network, &anna());

        assert_eq!(
            standing.membership(),
            Membership::refused_with(&ErrorCode::JoiningAgain { name: anna() })
        );
    }

    #[test]
    fn the_server_says_point_2_a_join_at_the_start_is_told_as_joining_whatever_its_last_look_met() {
        let standing = StandingBeforeAJoin::under(Some(anna()));
        let before_any_look = standing.membership();

        for met in refusals().iter().filter_map(MayPass::of) {
            standing.look_met(met.clone());

            assert_eq!(
                standing.membership(),
                Membership::joining(&anna()),
                "{met:?}"
            );
        }
        assert_eq!(before_any_look, Membership::joining(&anna()));
    }
}
