//! A session started with the file of its card, section 2 of spec/what-estafette-is-handed.md, through the shipped binary.

use super::*;

/// The option that gives a session the file of its card.
pub const CARD_OPTION: &str = "--card";
pub const CARD_TEXT: &str = "ana, tests\n\nAsk me about: grammars\n";

impl Home {
    /// Writes the text to a file of that name in this home and gives its whole path.
    pub fn write_card_text(&self, file_name: &str, text: &str) -> String {
        let path = self.root.join(file_name);
        fs::write(&path, text).unwrap();
        path.into_os_string().into_string().unwrap()
    }

    /// A session that takes part as cleo, on the machine where the name ana has its key.
    pub fn cleo_where_ana_can_join(&self) -> Session {
        let mut cleo = self.start_session("cleo", &[]);
        cleo.take_part_as("cleo");
        let made = self.run(&["create-card", LOCAL, "ana"]);
        assert!(made.status.success(), "{made:?}");
        cleo
    }
}

impl Session {
    /// What this session is told of the other one once that one is here.
    pub fn told_of(&mut self, name: &str) -> Value {
        self.wait_until_here(name);
        self.call("peers", &json!({"name": name}))
    }
}

#[test]
fn reads_in_the_help_what_the_card_does_what_estafette_is_handed_section_2() {
    let home = Home::empty("card-help");

    assert_eq!(
        home.told_in_the_help_of_mcp(&format!("{CARD_OPTION} <PATH>")),
        "--card <PATH> Show the others the text of this file as the card of whoever joins, beside `--name <NAME>` of that name alone; its path is absolute and its name ends in `card.md`"
    );
}

#[test]
fn beside_its_name_shows_the_card_to_another_member_what_estafette_is_handed_section_2() {
    let home = Home::empty("card-named");
    let mut cleo = home.cleo_where_ana_can_join();
    let card = home.write_card_text("ana.card.md", CARD_TEXT);

    let mut ana = home.start_session("ana", &[NAME_OPTION, "ana", CARD_OPTION, &card]);
    ana.shake_hands();

    let told = cleo.told_of("ana");
    assert_eq!(told["card"], json!(CARD_TEXT), "{told}");
}

#[test]
fn whose_path_is_refused_is_here_without_a_card_and_reads_why_in_the_note_what_estafette_is_handed_section_7()
 {
    let home = Home::empty("card-refused");
    let mut cleo = home.cleo_where_ana_can_join();
    let misnamed = home.write_card_text("notes.md", CARD_TEXT);

    for refused in [misnamed.as_str(), "ana.card.md"] {
        let mut ana = home.start_session("ana", &[NAME_OPTION, "ana", CARD_OPTION, refused]);
        ana.shake_hands();
        ana.wait_until_here("cleo");
        let told = cleo.told_of("ana");
        let own = ana.call("peers", &json!({}));

        assert_eq!(told["status"], json!("here"), "{told}");
        assert_eq!(told.get("card"), None, "{told}");
        assert_eq!(told.get("description"), None, "{told}");
        assert!(
            own["note"].as_str().unwrap().ends_with(&format!(
                "A card's file is given by its whole path and its name ends in card.md; {refused} is not."
            )),
            "{own}"
        );
    }
}

#[test]
fn without_a_name_shows_the_card_of_whoever_joins_what_estafette_is_handed_section_2() {
    let home = Home::empty("card-alone");
    let mut cleo = home.cleo_where_ana_can_join();
    let card = home.write_card_text("whoever.card.md", CARD_TEXT);

    let mut ben = home.start_session("ben", &[CARD_OPTION, &card]);
    ben.take_part_as("ben");

    let told = cleo.told_of("ben");
    assert_eq!(told["card"], json!(CARD_TEXT), "{told}");
}

#[test]
fn whose_agent_joins_under_another_name_shows_none_of_that_card_what_estafette_is_handed_section_2()
{
    let home = Home::empty("card-of-another");
    let mut cleo = home.start_session("cleo", &[]);
    cleo.take_part_as("cleo");
    let card = home.write_card_text("ana.card.md", CARD_TEXT);

    let mut ben = home.start_session("ben", &[NAME_OPTION, "ana", CARD_OPTION, &card]);
    ben.take_part_as("ben");

    let told = cleo.told_of("ben");
    assert_eq!(told["status"], json!("here"), "{told}");
    assert_eq!(told.get("card"), None, "{told}");
    assert_eq!(told.get("description"), None, "{told}");
}
