//! Which programs a test started in a home and has not seen the end of, before which nobody may take that home away.

use std::io;
use std::sync::{Arc, Mutex, PoisonError};

/// The programs that run in one home, each by its label, shared by the home and by each of them.
#[derive(Clone, Default)]
pub struct ProgramsOfAHome {
    labels: Arc<Mutex<Vec<String>>>,
}

/// The place of one program in its home, which it leaves when this is dropped.
pub struct PlaceInAHome {
    label: String,
    home: ProgramsOfAHome,
}

impl ProgramsOfAHome {
    /// Gives a program of the label its place here.
    pub fn enter(&self, label: &str) -> PlaceInAHome {
        self.with_labels(|labels| labels.push(label.to_owned()));
        PlaceInAHome {
            label: label.to_owned(),
            home: self.clone(),
        }
    }

    /// Fails naming each program that a test still holds here, whose end nobody has waited for.
    pub fn none_left(&self) -> io::Result<()> {
        let left = self.with_labels(|labels| labels.join(", "));
        if left.is_empty() {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "the home goes before what was started in it has ended: {left}"
            )))
        }
    }

    fn with_labels<Told>(&self, act: impl FnOnce(&mut Vec<String>) -> Told) -> Told {
        act(&mut self.labels.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl Drop for PlaceInAHome {
    fn drop(&mut self) {
        self.home.with_labels(|labels| {
            if let Some(place) = labels.iter().position(|label| *label == self.label) {
                labels.swap_remove(place);
            }
        });
    }
}
