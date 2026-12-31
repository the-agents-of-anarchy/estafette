/// The guide as a person reads it.
const GUIDE: &str = include_str!("../../../guide/README.md");
/// The heading over the guide's table of what a person types since the keeper took the files.
const HEADING_OF_THE_TABLE: &str = "### What you type since 0.7.0\n";
/// The rows of a table that name its columns and draw the line beneath them.
const ROWS_OF_THE_HEAD: usize = 2;

/// A line that a person typed before 0.7.0, and the one that the guide has typed in its place.
pub struct OldLine {
    pub before: &'static str,
    pub now: &'static str,
}

impl OldLine {
    /// The line in a row of the table, whose two cells hold one command each.
    fn in_row(row: &'static str) -> Self {
        let (before, now) = row
            .strip_prefix("| `")
            .and_then(|cells| cells.strip_suffix("` |"))
            .and_then(|cells| cells.split_once("` | `"))
            .unwrap_or_else(|| panic!("no row of two commands: {row}"));
        Self { before, now }
    }
}

/// Every line of the guide's table, which has at least one.
#[track_caller]
pub fn old_lines_of_the_guide() -> Vec<OldLine> {
    let (_, beneath_the_heading) = GUIDE.split_once(HEADING_OF_THE_TABLE).unwrap();
    let lines: Vec<OldLine> = beneath_the_heading
        .lines()
        .skip_while(|line| !line.starts_with('|'))
        .take_while(|line| line.starts_with('|'))
        .skip(ROWS_OF_THE_HEAD)
        .map(OldLine::in_row)
        .collect();
    assert!(!lines.is_empty(), "the guide's table has no row");
    lines
}
