//! How a member remembers past its server's end whom it met: it asks its keeper once for the members kept, beside its join, and hands it those heard since, at most once a minute and once more as the session ends.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::NodeState;
use crate::clock::{MonotonicClock, later_by};
use crate::crypto::NetworkMark;
use crate::event::{GossipEvent, RunRecord};
use crate::keeper::{Keeper, KeeperRefusal, KeeperVerb, answered};

/// The time from one handing over of the members met to the next, the once at the end of a session apart.
const HANDED_OVER_EVERY: Duration = Duration::from_secs(60);

/// The members met by a node on their way from its keeper and to it.
pub(super) struct KeptMembers {
    state: Arc<NodeState>,
    keeper: Keeper,
    network: NetworkMark,
    monotonic: MonotonicClock,
    report: RunRecord,
    told_not_kept: AtomicBool,
}

impl KeptMembers {
    /// What a node that has not asked its keeper yet keeps the members met in its network by.
    pub(super) const fn unread(
        state: Arc<NodeState>,
        keeper: Keeper,
        network: NetworkMark,
        monotonic: MonotonicClock,
        report: RunRecord,
    ) -> Self {
        Self {
            state,
            keeper,
            network,
            monotonic,
            report,
            told_not_kept: AtomicBool::new(false),
        }
    }

    /// Takes in the members kept, then hands over those met for as long as the node runs.
    pub(super) async fn read_then_hand_over(self: Arc<Self>) {
        let mut due = later_by(self.monotonic.now(), HANDED_OVER_EVERY);
        self.read().await;
        loop {
            self.monotonic.reached(due).await;
            due = later_by(self.monotonic.now(), HANDED_OVER_EVERY);
            self.hand_over().await;
        }
    }

    /// Takes the members kept into the table beside those met meanwhile, or records that they were not read.
    async fn read(&self) {
        let asking = self.keeper.members_met(self.network, &*self.monotonic);
        let kept = answered(KeeperVerb::Cards, asking, |refusal| {
            (self.report)(GossipEvent::MembersMetUnread(refusal).into());
        })
        .await;
        if let Some(kept) = kept {
            let now_ms = self.state.now_ms();
            self.state
                .rows
                .change(|table| table.take_in_kept(kept, now_ms));
        }
    }

    /// Hands over the members heard since the keeper last took them, recording once that it did not until it does again.
    async fn hand_over(&self) {
        self.handed_over(|refusal| {
            if !self.told_not_kept.swap(true, Ordering::SeqCst) {
                (self.report)(GossipEvent::MembersMetNotKept(refusal).into());
            }
        })
        .await;
    }

    /// Hands over the members heard since the keeper last took them as the session ends, recording what is lost where it does not.
    pub(super) async fn hand_over_for_the_last_time(&self) {
        self.handed_over(|refusal| (self.report)(GossipEvent::MembersMetLost(refusal).into()))
            .await;
    }

    /// Hands the keeper each member heard since it last took it, telling where it did not take them.
    async fn handed_over(&self, tell: impl Fn(KeeperRefusal) + Send + Sync) {
        let now_ms = self.state.now_ms();
        let heard = self
            .state
            .rows
            .change(|table| table.members_to_keep(now_ms));
        if heard.is_empty() {
            return;
        }
        let asking = self
            .keeper
            .keep_members_met(&heard, self.network, &*self.monotonic);
        if answered(KeeperVerb::KeepCards, asking, tell)
            .await
            .is_some()
        {
            self.told_not_kept.store(false, Ordering::SeqCst);
            let now_ms = self.state.now_ms();
            self.state
                .rows
                .change(|table| table.note_kept(&heard, now_ms));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use serde_json::Value;
    use tokio::task::JoinHandle;

    use super::super::tests::{
        FIRST_HANDLE, FIRST_PUBLIC, FIRST_SEED, MemberPlan, SECOND_HANDLE, SECOND_PUBLIC,
        SECOND_SEED, Scratch, card, idle_presence_loop, message_to,
    };
    use super::*;
    use crate::clock::MonotonicTime;
    use crate::keeper::tests::keeper_that_does;
    use crate::payload::ZERO_MAC;
    use crate::test_clocks::StandingClock;
    use crate::test_waits::{KeptEvent, OrFailTheTest, events_kept, found_within};
    use crate::wire::{Addr, Introduce, Message, Version};

    const SPEC_HANDED_OVER_EVERY: Duration = Duration::from_secs(60);
    const NEXT_HAND_OVER: &str = "the next handing over";
    const KEEPER_RUNS_WITHIN: Duration = Duration::from_secs(10);
    /// A keeper that writes down each verb with what it is handed, then keeps nothing, or does at a verb what the file named after it says.
    const SCRIPT: &str = "here=$(dirname \"$0\")\n{ echo \"$1\"; cat; echo; } >> \"$here/told\"\nif [ -f \"$here/$1\" ]; then . \"$here/$1\"; fi";
    const FAILS: &str = "exit 7";
    const NEVER_ANSWERS: &str = "exec tail -f /dev/null";

    /// A keeper of one test in a directory of its own.
    struct ScriptedKeeper(PathBuf);

    impl Drop for ScriptedKeeper {
        fn drop(&mut self) {
            crate::scratch_removal::remove_when_the_test_ends(&self.0);
        }
    }

    impl ScriptedKeeper {
        fn new(tag: &str) -> Self {
            let directory = crate::this_process_directory::fresh_directory_of_this_process_in(
                &std::env::temp_dir(),
                &format!("kept-{tag}"),
            )
            .unwrap();
            keeper_that_does(&directory, SCRIPT);
            Self(directory)
        }

        fn does_at(&self, verb: &str, line: &str) {
            fs::write(self.0.join(verb), line).unwrap();
        }

        fn works_again_at(&self, verb: &str) {
            fs::remove_file(self.0.join(verb)).unwrap();
        }

        /// Each verb it was run with so far, with the name and the time of each member it was handed.
        fn told(&self) -> Vec<(String, Vec<(String, u64)>)> {
            fs::read_to_string(self.0.join("told"))
                .unwrap_or_default()
                .split_terminator("\n\n")
                .map(|run| {
                    let (verb, lines) = run.split_once('\n').unwrap_or((run, ""));
                    let members = lines
                        .lines()
                        .map(|line| {
                            let member: Value = serde_json::from_str(line).unwrap();
                            let name = member["handle"].as_str().unwrap().to_owned();
                            (name, member["heard_at"].as_u64().unwrap())
                        })
                        .collect();
                    (verb.to_owned(), members)
                })
                .collect()
        }

        /// Every handing over so far.
        fn handed_over(&self) -> Vec<Vec<(String, u64)>> {
            self.told()
                .into_iter()
                .filter(|(verb, _members)| verb == "keep-cards")
                .map(|(_verb, members)| members)
                .collect()
        }
    }

    /// How the members met are asked for or handed over in a task of its own.
    type Ask = fn(Arc<KeptMembers>) -> JoinHandle<()>;

    /// The members met of a node that is not running yet, with its keeper and the events it records.
    struct Keeping {
        members: Arc<KeptMembers>,
        keeper: ScriptedKeeper,
        events: Arc<std::sync::Mutex<Vec<KeptEvent>>>,
        clock: StandingClock,
        _scratch: Scratch,
    }

    impl Keeping {
        async fn unread(tag: &str) -> Self {
            let scratch = Scratch::new(tag).await;
            let clock = StandingClock::standing_an_hour_ahead();
            let node = idle_presence_loop(
                &scratch,
                MemberPlan::new(FIRST_SEED, FIRST_HANDLE, FIRST_PUBLIC),
            )
            .await;
            let keeper = ScriptedKeeper::new(tag);
            let (report, events) = events_kept();
            let members = Arc::new(KeptMembers::unread(
                Arc::clone(&node.state),
                Keeper::at(keeper.0.join("keeper")),
                node.keys.mark(),
                clock.monotonic(),
                report,
            ));
            Self {
                members,
                keeper,
                events,
                clock,
                _scratch: scratch,
            }
        }

        /// Has the node hear a message of the second member at the time.
        fn hear_a_message(&self, now_ms: u64) {
            let message = Message {
                sent_at: now_ms,
                ..message_to(FIRST_SEED, SECOND_HANDLE)
            };
            self.members
                .state
                .rows
                .change(|table| table.receive_message(card(SECOND_SEED), &message, now_ms));
        }

        /// Has the node hear at the time what the second member says of itself.
        fn hear_what_it_says(&self, now_ms: u64) {
            let introduce = Introduce {
                v: Version::CURRENT,
                handle: Some(SECOND_HANDLE.to_owned()),
                public: SECOND_PUBLIC.to_vec(),
                attached: true,
                addr: Addr::from_endpoint_report([], []),
                mac: ZERO_MAC,
            };
            self.members
                .state
                .rows
                .change(|table| table.receive_introduce(card(SECOND_SEED), &introduce, now_ms));
        }

        /// Waits until the minute from the last handing over is awaited.
        async fn awaits_the_next_minute(&self) {
            self.clock
                .asked_to_wake(
                    NEXT_HAND_OVER,
                    later_by(self.clock.now(), SPEC_HANDED_OVER_EVERY),
                )
                .await;
        }

        /// What was told so far of the keeper that did not do as it was asked.
        fn told(&self) -> Vec<String> {
            let mut events = self.events.lock().unwrap().clone();
            events.retain(|(name, _fields, _line)| name.starts_with("gossip.members_met"));
            events
                .into_iter()
                .filter_map(|(_name, _fields, line)| line)
                .collect()
        }
    }

    /// The second member as handed over, last heard at the time.
    fn second_heard_at(heard_at: u64) -> Vec<(String, u64)> {
        vec![(SECOND_HANDLE.to_owned(), heard_at)]
    }

    #[tokio::test]
    async fn a_node_asks_for_the_members_met_once_and_hands_over_those_heard_since_at_most_once_a_minute()
     {
        let keeping = Keeping::unread("kept-pace").await;
        let now_ms = keeping.members.state.now_ms();
        let handed_over_as_often_as = async |times: usize| {
            found_within(
                KEEPER_RUNS_WITHIN,
                "handing over to the keeper",
                async || (keeping.keeper.handed_over().len() == times).then_some(()),
            )
            .await
            .or_fail_the_test();
            keeping.awaits_the_next_minute().await;
        };
        let running = tokio::spawn(Arc::clone(&keeping.members).read_then_hand_over());

        keeping.awaits_the_next_minute().await;
        for heard_at in now_ms..now_ms + 5 {
            keeping.hear_what_it_says(heard_at);
        }
        keeping.clock.move_forward(
            SPEC_HANDED_OVER_EVERY
                .checked_sub(Duration::from_millis(1))
                .unwrap(),
        );
        assert_eq!(keeping.keeper.told(), [("cards".to_owned(), vec![])]);
        keeping.clock.move_forward(Duration::from_millis(1));
        handed_over_as_often_as(1).await;
        keeping.hear_a_message(now_ms + 5);
        keeping.hear_a_message(now_ms + 6);
        keeping.clock.move_forward(SPEC_HANDED_OVER_EVERY);
        handed_over_as_often_as(2).await;
        keeping.clock.move_forward(SPEC_HANDED_OVER_EVERY);
        keeping.awaits_the_next_minute().await;

        assert_eq!(
            keeping.keeper.handed_over(),
            [second_heard_at(now_ms + 4), second_heard_at(now_ms + 6)]
        );
        assert_eq!(keeping.keeper.told().len(), 3);
        running.abort();
    }

    #[tokio::test]
    async fn members_that_a_keeper_does_not_take_are_handed_over_again_which_is_told_anew_once_it_took_some()
     {
        let keeping = Keeping::unread("kept-refused").await;
        let now_ms = keeping.members.state.now_ms();
        keeping.members.read().await;
        keeping.hear_what_it_says(now_ms);

        keeping.keeper.does_at("keep-cards", FAILS);
        keeping.members.hand_over().await;
        keeping.members.hand_over().await;
        assert_eq!(keeping.told().len(), 1);
        keeping.keeper.works_again_at("keep-cards");
        keeping.members.hand_over().await;
        keeping.members.hand_over().await;
        keeping.keeper.does_at("keep-cards", FAILS);
        keeping.hear_a_message(now_ms + 1);
        keeping.members.hand_over().await;

        assert_eq!(keeping.told().len(), 2);
        assert_eq!(
            keeping.keeper.handed_over(),
            [now_ms, now_ms, now_ms, now_ms + 1].map(second_heard_at)
        );
        keeping.members.hand_over_for_the_last_time().await;
        assert_eq!(keeping.told().len(), 3);
    }

    #[tokio::test]
    async fn a_member_is_handed_over_once_it_has_said_something_of_itself_whether_or_not_the_kept_were_read()
     {
        for cards_were_read in [false, true] {
            let keeping = Keeping::unread("kept-unsaid").await;
            let now_ms = keeping.members.state.now_ms();
            if !cards_were_read {
                keeping.keeper.does_at("cards", FAILS);
            }
            keeping.members.read().await;

            keeping.hear_a_message(now_ms);
            keeping.members.hand_over().await;
            assert_eq!(keeping.keeper.handed_over(), Vec::<Vec<_>>::new());
            keeping.hear_what_it_says(now_ms + 1);
            keeping.members.hand_over().await;

            assert_eq!(
                keeping.keeper.handed_over().last(),
                Some(&second_heard_at(now_ms + 1))
            );
        }
    }

    #[tokio::test]
    async fn a_keeper_given_up_before_its_answer_is_told_of_at_whatever_it_was_asked() {
        const GIVEN_UP: &str = "it was given up before it answered.";
        let asked: [(&str, &str, Ask); 3] = [
            (
                "cards",
                "the members met before this start could not be read, so only those met since are known",
                |members| tokio::spawn(async move { members.read().await }),
            ),
            (
                "keep-cards",
                "the members met could not be kept, and are handed over again",
                |members| tokio::spawn(async move { members.hand_over().await }),
            ),
            (
                "keep-cards",
                "the members met could not be kept as this session ended, so what it heard of them since they were last kept is lost",
                |members| tokio::spawn(async move { members.hand_over_for_the_last_time().await }),
            ),
        ];
        for (verb, left, ask) in asked {
            let keeping = Keeping::unread("kept-given-up").await;
            keeping.hear_what_it_says(keeping.members.state.now_ms());
            keeping.keeper.does_at(verb, NEVER_ANSWERS);
            let asking = ask(Arc::clone(&keeping.members));
            found_within(KEEPER_RUNS_WITHIN, "keeper that was asked", async || {
                (keeping.keeper.told().len() == 1).then_some(())
            })
            .await
            .or_fail_the_test();
            assert_eq!(keeping.told(), Vec::<String>::new());

            asking.abort();
            assert!(asking.await.unwrap_err().is_cancelled());

            let failed = format!("The program that keeps your keys failed at {verb}: {GIVEN_UP}");
            assert_eq!(keeping.told(), [format!("{left}: {failed}")]);
        }
    }
}
