//! What is told of an invitation that is not taken.

/// How each refusal that wants an invitation ends: with the line that hands it over.
macro_rules! invitation_from_a_file {
    () => {
        ". `ESTAFETTE_INVITATION=\"$(cat <file>)\"` before the command puts it there from a file that only you can read; https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#add-a-second-machine shows how to bring one here"
    };
}
pub(crate) use invitation_from_a_file;

/// The refusal of an invitation to another network than the one that the command names.
pub fn refusal_of_an_invitation_to_another_network(named: &str, invited: &str) -> String {
    format!(
        "the invitation in ESTAFETTE_INVITATION is of another network than {named}: give the command the name {invited}, or put into ESTAFETTE_INVITATION the one that `estafette network show-invitation {named}` prints, or unset ESTAFETTE_INVITATION{}",
        invitation_from_a_file!()
    )
}
