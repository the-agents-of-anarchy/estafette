//! Where the guide is read, for a sentence that sends a person there.

/// Where the guide is read, before the name of one of its sections.
pub const GUIDE_ADDRESS: &str =
    "https://github.com/the-agents-of-anarchy/estafette/tree/main/guide";
/// The guide's section that tells how to set up a host.
const GUIDE_SECTION_ON_A_HOST: &str = "#set-up-a-host";

/// The guide's section that brings the invitation to a machine that lacks it.
pub const GUIDE_SECTION_ON_A_SECOND_MACHINE: &str = "#add-a-second-machine";

/// That the guide shows how to set up a host and to start it, for a sentence that names no command for that.
#[must_use]
pub fn as_the_guide_shows() -> String {
    format!("as {GUIDE_ADDRESS}{GUIDE_SECTION_ON_A_HOST} shows")
}
