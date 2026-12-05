use std::io::{self, BufRead, BufReader, Read};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

/// The first lines the pipe writes, at most the count and each with its line end, fewer when the pipe closes first, read on a thread of its own and handed back within the bound, failing naming the count and the bound when the pipe is still open and short of the count by then; the pipe is dropped once the lines are read.
pub fn first_lines_within(
    pipe: impl Read + Send + 'static,
    count: usize,
    within: Duration,
) -> io::Result<Vec<String>> {
    let (read, read_seen) = mpsc::channel();
    std::thread::spawn(move || drop(read.send(lines_of(pipe, count))));
    match read_seen.recv_timeout(within) {
        Ok(lines) => lines,
        Err(RecvTimeoutError::Timeout) => Err(io::Error::other(format!(
            "the pipe had not written {count} lines nor closed within {within:?}"
        ))),
        Err(RecvTimeoutError::Disconnected) => Err(io::Error::other(
            "the thread reading the pipe ended without an answer",
        )),
    }
}

/// The first lines the pipe writes, at most the count, each with its line end.
fn lines_of(pipe: impl Read, count: usize) -> io::Result<Vec<String>> {
    let mut reader = BufReader::new(pipe);
    let mut lines = Vec::new();
    while lines.len() < count {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        lines.push(line);
    }
    Ok(lines)
}
