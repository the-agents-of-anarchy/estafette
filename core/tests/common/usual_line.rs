/// How the line begins that a session writes where a connection ends before the other side showed the network's secret, as one may beside a slow start.
const USUAL_LINE_OF_A_SLOW_START: &str =
    "a connection ended before the other side showed that it holds this network's secret. ";

/// What of the standard error stands beside the usual line of a slow start, the one line that may stand where nothing else is to be told.
pub fn told_beside_the_usual_line(standard_error: &str) -> String {
    standard_error
        .split_inclusive('\n')
        .filter(|line| !line.starts_with(USUAL_LINE_OF_A_SLOW_START))
        .collect()
}
