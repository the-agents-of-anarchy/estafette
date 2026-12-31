//! The directory that a test has for its own, which goes once no program that the test started in it runs any more.

use std::ffi::OsStr;
use std::io;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use super::fail_unless_already_failing;
use remove_scratch::remove_scratch;

#[path = "remove_scratch.rs"]
pub mod remove_scratch;

/// A directory removed with all beneath it when dropped, which fails the test with each failure on the way: those its owner kept, each program that still runs in it by its label, and the removal's own.
pub struct TestHome {
    path: PathBuf,
    /// The programs that the test started here and has not seen the end of.
    pub programs: ProgramsOfAHome,
    failures: Vec<String>,
}

/// The programs that run in one home, each by its label, shared by the home and by each of them; a home alone makes one.
#[derive(Clone)]
pub struct ProgramsOfAHome {
    labels: Arc<Mutex<Vec<String>>>,
}

/// The place of one program in its home, which it leaves when this is dropped.
pub struct PlaceInAHome {
    label: String,
    home: ProgramsOfAHome,
}

impl TestHome {
    /// The home at the path, where a directory stands that the test alone uses.
    pub fn at(path: PathBuf) -> Self {
        Self {
            path,
            programs: ProgramsOfAHome {
                labels: Arc::default(),
            },
            failures: Vec::new(),
        }
    }

    /// Keeps the failure of a step that the owner took, if it failed, to be told as the home goes.
    pub fn keep_the_failure_of(&mut self, step: io::Result<()>) {
        self.failures
            .extend(step.err().map(|failure| failure.to_string()));
    }

    /// Fails naming each program that a test still holds here, whose end nobody has waited for.
    fn no_program_is_left(&self) -> io::Result<()> {
        let left = self.programs.with_labels(|labels| labels.join(", "));
        if left.is_empty() {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "{}: the home goes before what was started in it has ended: {left}",
                self.path.display()
            )))
        }
    }
}

impl Deref for TestHome {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.path
    }
}

impl AsRef<Path> for TestHome {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

impl AsRef<OsStr> for TestHome {
    fn as_ref(&self) -> &OsStr {
        self.path.as_os_str()
    }
}

impl Drop for TestHome {
    fn drop(&mut self) {
        self.keep_the_failure_of(self.no_program_is_left());
        self.keep_the_failure_of(remove_scratch(&self.path));
        if !self.failures.is_empty() {
            fail_unless_already_failing(&self.failures.join("; "));
        }
    }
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
