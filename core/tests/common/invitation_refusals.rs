//! What is told of an invitation that is not taken.

/// How each refusal that wants an invitation ends: with the line that hands it over.
macro_rules! invitation_from_a_file {
    () => {
        ". `ESTAFETTE_INVITATION=\"$(cat <file>)\"` before the command puts it there from a file that only you can read; https://github.com/the-agents-of-anarchy/estafette/tree/main/guide#add-a-second-machine shows how to bring one here"
    };
}
pub(crate) use invitation_from_a_file;
