//! The programs a shell script calls, read from its text, so that a list of them is judged alike on every system.

use std::collections::BTreeSet;
use std::iter::Peekable;
use std::str::Chars;

/// The words the scripts begin a command with that the shell itself carries out.
const CARRIED_OUT_BY_THE_SHELL: [&str; 22] = [
    ":", "[", "break", "cd", "command", "continue", "echo", "exec", "exit", "export", "kill",
    "local", "printf", "pwd", "read", "readonly", "return", "set", "shift", "trap", "umask",
    "unset",
];
/// The words after which a command begins still.
const OPENS_A_COMMAND: [&str; 9] = [
    "!", "do", "elif", "else", "if", "then", "until", "while", "{",
];
/// The words that close what others opened, after which no command begins.
const CLOSES_COMMANDS: [&str; 4] = ["done", "esac", "fi", "}"];
/// The words that run the command given after them.
const RUNS_THE_COMMAND_AFTER_IT: [&str; 3] = ["command", "exec", "nohup"];

/// The names of the programs that a script of the shell or of bash calls, a word of a variable's value standing as it is written.
///
/// # Panics
///
/// Where the script holds what this does not read: a here-document, a command between backquotes, or a quote or bracket left open. The commands that `trap` is given as text are passed over.
pub fn programs_called_by(script: &str) -> BTreeSet<String> {
    let mut reader = Reader {
        rest: script.chars().peekable(),
        called: BTreeSet::new(),
        functions: BTreeSet::new(),
    };
    reader.read_commands(Ends::WithTheScript);
    let Reader {
        mut called,
        functions,
        ..
    } = reader;
    called.retain(|word| {
        !functions.contains(word) && !CARRIED_OUT_BY_THE_SHELL.contains(&word.as_str())
    });
    called
}

/// What ends a run of commands.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ends {
    WithTheScript,
    AtItsBracket,
}

enum Token {
    /// A word without its quotes, and whether it is written with none and with no expansion.
    Word {
        text: String,
        is_plain: bool,
    },
    /// Where a file is read from or written to, whose name follows.
    Redirection,
    /// A line end, `;`, `&`, `&&`, `|` or `||`.
    Separator,
    EndOfAnArm,
    Opening,
    Closing,
    End,
}

struct Reader<'script> {
    rest: Peekable<Chars<'script>>,
    called: BTreeSet<String>,
    functions: BTreeSet<String>,
}

impl Reader<'_> {
    fn read_commands(&mut self, ends: Ends) {
        let mut subshells_open = 0_usize;
        let mut a_command_begins = true;
        loop {
            match self.next_token() {
                Token::End => {
                    assert!(ends == Ends::WithTheScript, "a bracket is left open");
                    return;
                }
                Token::Closing => {
                    if ends == Ends::AtItsBracket && subshells_open == 0 {
                        return;
                    }
                    subshells_open = subshells_open
                        .checked_sub(1)
                        .expect("a bracket closes that none opened");
                    a_command_begins = false;
                }
                Token::Opening => subshells_open = subshells_open.saturating_add(1),
                Token::Separator => a_command_begins = true,
                Token::EndOfAnArm => a_command_begins = self.read_label_of_an_arm(),
                Token::Redirection => drop(self.next_token()),
                Token::Word { text, is_plain } if a_command_begins => {
                    a_command_begins = self.read_first_word(text, is_plain);
                }
                Token::Word { .. } => {}
            }
        }
    }

    /// Takes the word a command begins with, and returns whether one begins still.
    fn read_first_word(&mut self, text: String, is_plain: bool) -> bool {
        if is_assignment(&text) {
            return true;
        }
        if is_plain {
            match text.as_str() {
                word if OPENS_A_COMMAND.contains(&word) => return true,
                word if CLOSES_COMMANDS.contains(&word) => return false,
                "for" => return false,
                "case" => {
                    drop((self.next_token(), self.next_token()));
                    return self.read_label_of_an_arm();
                }
                "[[" => {
                    self.pass_over_a_test();
                    return false;
                }
                _ => {}
            }
            if self.rest.next_if_eq(&'(').is_some() {
                assert_eq!(self.rest.next(), Some(')'), "{text} opens a bracket");
                self.functions.insert(text);
                return true;
            }
        }
        if text.starts_with('-') {
            return false;
        }
        let runs_another = RUNS_THE_COMMAND_AFTER_IT.contains(&text.as_str());
        self.called.insert(text);
        runs_another
    }

    /// Passes over the label of an arm of a `case`, and returns whether a command begins after it, which none does where the `case` ends in its place.
    fn read_label_of_an_arm(&mut self) -> bool {
        loop {
            match self.next_token() {
                Token::Closing => return true,
                Token::Word {
                    text,
                    is_plain: true,
                } if text == "esac" => return false,
                Token::End => panic!("a case is left open"),
                Token::Word { .. }
                | Token::Separator
                | Token::Opening
                | Token::Redirection
                | Token::EndOfAnArm => {}
            }
        }
    }

    fn pass_over_a_test(&mut self) {
        loop {
            match self.next_token() {
                Token::Word { text, .. } if text == "]]" => return,
                Token::End => panic!("a test is left open"),
                Token::Word { .. }
                | Token::Separator
                | Token::Opening
                | Token::Closing
                | Token::Redirection
                | Token::EndOfAnArm => {}
            }
        }
    }

    fn next_token(&mut self) -> Token {
        loop {
            let Some(&next) = self.rest.peek() else {
                return Token::End;
            };
            match next {
                ' ' | '\t' => drop(self.rest.next()),
                '\\' if self.a_line_is_carried_on() => {}
                '#' => while self.rest.next_if(|&letter| letter != '\n').is_some() {},
                '\n' => {
                    self.rest.next();
                    return Token::Separator;
                }
                ';' => {
                    self.rest.next();
                    return match self.rest.next_if_eq(&';') {
                        Some(_) => Token::EndOfAnArm,
                        None => Token::Separator,
                    };
                }
                '&' | '|' => {
                    self.rest.next();
                    self.rest.next_if_eq(&next);
                    return Token::Separator;
                }
                '(' => {
                    self.rest.next();
                    return Token::Opening;
                }
                ')' => {
                    self.rest.next();
                    return Token::Closing;
                }
                '<' | '>' => {
                    self.rest.next();
                    assert!(
                        next == '>' || self.rest.peek() != Some(&'<'),
                        "a here-document is not read"
                    );
                    self.rest.next_if(|&letter| letter == '>' || letter == '&');
                    return Token::Redirection;
                }
                _ => {
                    if let Some(word) = self.read_word() {
                        return word;
                    }
                }
            }
        }
    }

    /// Passes over a `\` and the line end it takes away, and returns whether they stood here.
    fn a_line_is_carried_on(&mut self) -> bool {
        let mut ahead = self.rest.clone();
        let stands = ahead.next() == Some('\\') && ahead.next() == Some('\n');
        if stands {
            self.rest = ahead;
        }
        stands
    }

    /// Reads a word up to what parts it from the next, or nothing where it is the number of a redirection.
    fn read_word(&mut self) -> Option<Token> {
        let mut text = String::new();
        let mut is_plain = true;
        while let Some(letter) = self.rest.next_if(|letter| {
            !matches!(
                letter,
                ' ' | '\t' | '\n' | ';' | '&' | '|' | '(' | ')' | '<' | '>'
            )
        }) {
            is_plain &= !matches!(letter, '\\' | '\'' | '"' | '$');
            match letter {
                '\\' => text.extend(self.rest.next().filter(|&escaped| escaped != '\n')),
                '\'' => self.read_single_quoted(&mut text),
                '"' => self.read_double_quoted(&mut text),
                '$' => self.read_expansion(&mut text),
                '`' => panic!("a command between backquotes is not read"),
                _ => text.push(letter),
            }
        }
        let is_number_of_a_redirection = is_plain
            && text.chars().all(|letter| letter.is_ascii_digit())
            && matches!(self.rest.peek(), Some('<' | '>'));
        (!is_number_of_a_redirection).then_some(Token::Word { text, is_plain })
    }

    fn read_single_quoted(&mut self, text: &mut String) {
        loop {
            match self.rest.next() {
                Some('\'') => return,
                Some(letter) => text.push(letter),
                None => panic!("a quote is left open"),
            }
        }
    }

    fn read_double_quoted(&mut self, text: &mut String) {
        loop {
            match self.rest.next() {
                Some('"') => return,
                Some('\\') => text.extend(self.rest.next()),
                Some('$') => self.read_expansion(text),
                Some('`') => panic!("a command between backquotes is not read"),
                Some(letter) => text.push(letter),
                None => panic!("a quote is left open"),
            }
        }
    }

    /// Reads what follows a `$`: the commands of a substitution, and the substitutions within an expansion between braces.
    fn read_expansion(&mut self, text: &mut String) {
        text.push('$');
        if self.rest.next_if_eq(&'(').is_some() {
            if self.rest.next_if_eq(&'(').is_some() {
                self.pass_over_a_sum();
            } else {
                self.read_commands(Ends::AtItsBracket);
            }
        } else if self.rest.next_if_eq(&'{').is_some() {
            self.read_braces(text);
        }
    }

    fn pass_over_a_sum(&mut self) {
        let mut open = 2_usize;
        while open > 0 {
            match self.rest.next() {
                Some('(') => open = open.saturating_add(1),
                Some(')') => open = open.saturating_sub(1),
                Some(_) => {}
                None => panic!("a sum is left open"),
            }
        }
    }

    fn read_braces(&mut self, text: &mut String) {
        loop {
            match self.rest.next() {
                Some('}') => return,
                Some('\\') => text.extend(self.rest.next()),
                Some('\'') => self.read_single_quoted(text),
                Some('"') => self.read_double_quoted(text),
                Some('$') => self.read_expansion(text),
                Some(letter) => text.push(letter),
                None => panic!("a brace is left open"),
            }
        }
    }
}

/// Whether the word gives a variable its value.
fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _value)| {
        name.starts_with(|letter: char| letter.is_ascii_alphabetic() || letter == '_')
            && name
                .chars()
                .all(|letter| letter.is_ascii_alphanumeric() || letter == '_')
    })
}
