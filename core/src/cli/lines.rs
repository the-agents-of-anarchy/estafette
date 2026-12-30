use crate::handle::Handle;
use crate::program::Program;

const FIELD_SEPARATOR: char = '\t';
const LINE_END: &str = "\n";
/// Stands in a printed command for the host address line the reader has to supply.
pub(super) const HOST_LINE_PLACEHOLDER: &str = "<host address line>";

/// The command that adds a host to the network's file by the line the host prints.
pub(super) fn add_host_command(program: Program, network: &Handle) -> String {
    format!(
        "{program} network add-host {} '{HOST_LINE_PLACEHOLDER}'",
        network.as_str()
    )
}

/// Joins the fields into one tab-separated line.
pub fn tab_separated_line(fields: &[&str]) -> String {
    let escaped: Vec<String> = fields.iter().map(|field| escape_controls(field)).collect();
    escaped.join(&FIELD_SEPARATOR.to_string()) + LINE_END
}

/// The field with every control character, tab and newline included, spelled out so it cannot end a column or a line.
fn escape_controls(field: &str) -> String {
    let mut spelled = String::with_capacity(field.len());
    for character in field.chars() {
        if character.is_control() {
            spelled.extend(character.escape_default());
        } else {
            spelled.push(character);
        }
    }
    spelled
}
