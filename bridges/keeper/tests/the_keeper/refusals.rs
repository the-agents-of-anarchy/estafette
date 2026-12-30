//! What the keeper makes of the disk where it is asked for what is not there yet, point 6 of spec/the-program-keeps-no-identity-file.md.

use super::*;

#[test]
fn cards_given_through_a_missing_directory_are_kept_where_it_leads_and_it_is_not_made() {
    let home = Home::empty("cards-through");
    let given = home.root.join("missing/../cards");
    let home = home.with_variable(CARDS_VARIABLE, given.to_str().unwrap());

    let made = printed_by(&home.keeper(&["new-key", "anna"]));

    assert_eq!(printed_by(&home.keeper(&["key", "anna"])), made);
    assert!(home.root.join("cards/local/anna.key").exists());
    assert!(!home.root.join("missing").exists());
}
