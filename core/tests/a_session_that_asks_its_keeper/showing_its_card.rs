//! The card of a session whose member its keeper keeps, shown as any other member's is.

use super::*;

const CARD_TEXT: &str = "anna, tests\n\nAsk me about: grammars\n";

#[test]
fn shows_the_card_it_was_given_at_its_start_or_by_its_agent_at_the_join() {
    let home = Home::empty("card");
    let card = home.root.join("anna.card.md");
    fs::write(&card, CARD_TEXT).unwrap();
    let card = card.to_str().unwrap();
    let mut carol = home.session_past_the_stand_in("carol");
    carol.take_a_new_card_as("carol");

    for (name, options, join) in [
        (
            "anna",
            &[NO_DEBUG, CARD_OPTION, card][..],
            json!({"name": "anna", "new": true}),
        ),
        (
            "ben",
            &[NO_DEBUG][..],
            json!({"name": "ben", "new": true, "card": card}),
        ),
    ] {
        let mut member = home.session(name, options);
        let joined = member.call("join", &join);
        assert_eq!(joined["joined"], json!(name), "{joined}");

        let told = carol.told_of(name);
        assert_eq!(told["card"], json!(CARD_TEXT), "{told}");
        assert_eq!(home.times_asked(&format!("new-key {name}")), 1);
    }
}
