//! A session handed its member's key and the file of its card, points 1 and 7a of "A key is handed in" beside decisions 1 and 6 of "A member shows a card", through the shipped binary.

use super::full_card::full_card;
use super::given_its_card_at_the_start::CARD_TEXT;
use super::handed_its_key::handed_text_of_the_card_file;
use super::*;

/// The name, which no card file here has, that a session handed ana's key joins under.
const BEN: &str = "ben";
const FIRST_LINE_OF_BENS_CARD: &str = "ben, tests";

impl Home {
    /// This home with cleo taking part in it and ana's key, by whose card file cleo finds its member, handed to every session started from here on.
    fn beside_cleo_and_handed_anas_key(self) -> (Self, Session) {
        let cleo = self.cleo_where_ana_can_join();
        let key =
            handed_text_of_the_card_file(&self.root.join(CARDS_OF_LOCAL_FROM_HOME).join("ana.key"));
        (self.with_the_key_variable_at(&key), cleo)
    }
}

#[test]
fn shows_the_card_it_is_started_with() {
    let (home, mut cleo) = Home::empty("key-card-start").beside_cleo_and_handed_anas_key();
    let card = home.write_card_text("ben.card.md", CARD_TEXT);

    let mut ben =
        home.start_session_beside_the_keeper(BEN, &[NAME_OPTION, BEN, CARD_OPTION, &card]);
    ben.shake_hands();

    let told = cleo.told_of(BEN);
    assert_eq!(told["card"], json!(CARD_TEXT), "{told}");
    assert_eq!(told_beside_the_usual_line(&ben.standard_error()), "");
}

#[test]
fn shows_the_card_its_agent_gives_to_join() {
    let (home, mut cleo) = Home::empty("key-card-join").beside_cleo_and_handed_anas_key();
    let card = home.write_card_text("ben.card.md", CARD_TEXT);
    let mut ben = home.start_session_beside_the_keeper(BEN, &[]);
    ben.shake_hands();

    let joined = ben.call("join", &json!({"name": BEN, "card": card}));

    assert_eq!(joined["joined"], json!(BEN), "{joined}");
    let told = cleo.told_of(BEN);
    assert_eq!(told["card"], json!(CARD_TEXT), "{told}");
    assert_eq!(told_beside_the_usual_line(&ben.standard_error()), "");
}

#[test]
fn shows_a_card_that_leaves_room_for_the_time_of_the_join_alone_and_is_refused_one_byte_more_with_the_numbers()
 {
    let (home, mut cleo) = Home::empty("key-card-full").beside_cleo_and_handed_anas_key();
    let full = full_card(FIRST_LINE_OF_BENS_CARD);
    let room = full.len() - format!("{FIRST_LINE_OF_BENS_CARD}\n").len();
    let past_it = home.write_card_text("past.card.md", &format!("{full}c"));
    let card = home.write_card_text("ben.card.md", &full);
    let mut ben = home.start_session_beside_the_keeper(BEN, &[]);
    ben.shake_hands();

    let refused = ben.call("join", &json!({"name": BEN, "card": past_it}));
    let joined = ben.call("join", &json!({"name": BEN, "card": card}));

    assert_eq!(
        refused,
        json!({
            "code": "card_refused",
            "message": format!(
                "The card {past_it} takes {} bytes on its way and there is room for {room}; shorten it by 1. Nothing was joined.",
                room + 1
            )
        })
    );
    assert_eq!(joined["joined"], json!(BEN), "{joined}");
    let told = cleo.told_of(BEN);
    assert_eq!(told["card"], json!(full), "{told}");
}
