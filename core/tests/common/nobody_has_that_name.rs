use estafette::keeper::KEEPER_FLAG;

use crate::real_keeper::real_keeper;

/// What `test-send` beside the keeper that is built with it says where no member has the name it was given.
pub fn nobody_has_that_name() -> String {
    format!(
        "the message was not delivered: No present member has that name, so nothing was sent. `estafette show-peers {KEEPER_FLAG} '{}'` lists who is in the network now.\n",
        real_keeper().display()
    )
}
