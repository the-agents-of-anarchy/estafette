use serde_json::json;

/// The most bytes a member gives of itself, the 3072 of its public facts less the 23 of the time its session joined (spec/what-estafette-is-handed.md, section 5).
const SPEC_OWN_PUBLIC_MAX_BYTES: usize = 3049;

/// The text of a card of that first line which takes every byte a member may give of itself.
pub fn full_card(first_line: &str) -> String {
    let around_the_rest = json!({
        "card": "",
        "description": first_line,
        "written": "2026-12-27T00:39:49+02:00"
    });
    let room = SPEC_OWN_PUBLIC_MAX_BYTES
        .checked_sub(around_the_rest.to_string().len())
        .unwrap();
    format!("{first_line}\n{}", "c".repeat(room))
}
