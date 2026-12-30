/// What stands in a sentence in place of a word that may hold a secret.
pub const NOT_SHOWN: &str = "<an argument which may hold a secret, not shown>";

/// A whole line of a host, as `run-infrastructure` prints it.
pub const HOST_LINE: &str = "estafette-host-1:01abababababababababababababababababababababababababababababababab1768747470733a2f2f72656c61792e6578616d706c652e2f";

/// A word of a command line, and whether a sentence of either program may repeat it.
pub struct WordNearASecret {
    pub typed: &'static str,
    pub may_be_told: bool,
}

/// A word that no sentence repeats.
const fn hidden(typed: &'static str) -> WordNearASecret {
    WordNearASecret {
        typed,
        may_be_told: false,
    }
}

/// A word that comes near to a secret and holds none.
const fn told(typed: &'static str) -> WordNearASecret {
    WordNearASecret {
        typed,
        may_be_told: true,
    }
}

/// Each kind of word that may be a secret or a part of one, and those that come near to it.
pub const WORDS_NEAR_A_SECRET: [WordNearASecret; 9] = [
    hidden("estafette-key-1:0011"),
    hidden("estafette-owner-1:0011"),
    hidden("estafette-invite-1:0011"),
    hidden("estafette-host-setup-1:0011"),
    hidden(
        "estafette-key-1:0123456789 0123456789 0123456789 0123456789 0123456789 0123456789 0123",
    ),
    hidden("0123456789ab"),
    told("0123456789a"),
    told(HOST_LINE),
    told("estafette-key-1:"),
];

impl WordNearASecret {
    /// The word as a sentence tells it, or what stands in its place.
    pub const fn told_or<'told>(&self, in_its_place: &'told str) -> &'told str {
        if self.may_be_told {
            self.typed
        } else {
            in_its_place
        }
    }
}
