//! The text by which a keeper and estafette tell each other of a network: that of the network's file, after a line with the network's name, which stands in no file.

use std::path::Path;

use toml::Table;

use crate::config::{ConfigError, MalformedProblem, NetworkConfig};
use crate::handle::Handle;

/// The key of the line that names the network.
const NAME_KEY: &str = "name";
const LINE_END: char = '\n';
/// The mark that an editor may put before a file's first line, and that no TOML text holds behind another line.
const BYTE_ORDER_MARK: char = '\u{feff}';

/// A network as a keeper's text or an invitation tells of it.
pub struct NetworkTold {
    /// The name it has where it is kept, none where nobody told one that a keeper is to be run with.
    pub name: Option<Handle>,
    pub config: NetworkConfig,
}

impl NetworkTold {
    /// Validates the text, with or without the line that names the network, naming the path or the thing that it was read from where it is refused.
    ///
    /// # Errors
    /// Returns a `ConfigError` when the name is outside the grammar of names, or the rest is not the text of a network's file.
    pub fn of_text(path: &Path, text: &str) -> Result<Self, ConfigError> {
        let (first_line, rest) = text.split_once(LINE_END).unwrap_or((text, ""));
        let Some(name) = name_on(first_line.trim_end()) else {
            return NetworkConfig::of_text(path, text).map(|config| Self { name: None, config });
        };
        let name = name.parse().map_err(|rule| ConfigError::Malformed {
            path: path.to_owned(),
            position: None,
            problem: MalformedProblem::WrongValue {
                expected: format!("a network's {NAME_KEY}: {rule}"),
            },
        })?;
        let at_its_lines = format!("{LINE_END}{}", rest.trim_start_matches(BYTE_ORDER_MARK));
        Ok(Self {
            name: Some(name),
            config: NetworkConfig::of_text(path, &at_its_lines)?,
        })
    }

    /// Whether the text names another network than this one.
    #[must_use]
    pub fn names_another_than(&self, network: &Handle) -> bool {
        self.name.as_ref().is_some_and(|told| told != network)
    }
}

/// The text of the network's file after the line that names the network.
#[must_use]
pub fn text_that_names(network: &Handle, text_of_its_file: &str) -> String {
    format!(
        "{NAME_KEY} = \"{}\"{LINE_END}{text_of_its_file}",
        network.as_str()
    )
}

/// The name on the line, none where the line is anything but one that names a network.
fn name_on(line: &str) -> Option<String> {
    let entry: Table = line.parse().ok()?;
    entry.get(NAME_KEY)?.as_str().map(str::to_owned)
}
