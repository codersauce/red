//! The assistant's answer: plain text in which some lines are steps.
//!
//! A step is a line that starts with `>`. Each one is handed over as soon as its
//! line is complete, so red acts while the rest of the answer still streams. One
//! request costs one model turn, where a tool call would cost two.

use super::reach::{self, Command};

/// Something the arrows can point at. Red finds out where it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Target {
    Window(u64),
    /// The line between two windows. With a handle, one that borders that window.
    Divider(Option<u64>),
    Cursor,
    StatusLine,
    /// An entry of the open menu or list, by command id.
    MenuEntry(String),
    /// A docked pane, such as the agent or the file tree.
    Panel(String),
}

impl Target {
    fn parse(text: &str) -> Option<Self> {
        let mut words = text.split_whitespace();
        let first = words.next()?;
        let second = words.next();
        Some(match first {
            "cursor" => Self::Cursor,
            "statusline" => Self::StatusLine,
            "divider" => Self::Divider(second.and_then(reach::window_handle)),
            _ => {
                if let Some(id) = first.strip_prefix("menu:") {
                    Self::MenuEntry(id.to_string())
                } else if let Some(id) = first.strip_prefix("panel:") {
                    Self::Panel(id.to_string())
                } else {
                    Self::Window(reach::window_handle(first)?)
                }
            }
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Step {
    Do(Command),
    Point {
        target: Target,
        label: String,
    },
    /// Another reading of the request, one key away.
    Offer {
        command: Command,
        label: String,
    },
    /// Take back everything the previous request did.
    Undo,
    /// Suggest continuing in the agent window.
    HandOver(String),
    /// The answer goes on and on. Red puts this in place of the rest.
    TooMany,
    /// A step red cannot read. The log says which.
    Refused {
        why: String,
        /// It could have done something that the next steps rely on.
        acts: bool,
    },
}

/// Splits a stream into steps and prose.
#[derive(Debug, Default)]
pub(crate) struct Script {
    prose: String,
    /// A line that may still turn out to be a step.
    held: String,
    in_step: bool,
    line_started: bool,
}

impl Script {
    /// The text for the user so far. It can hold `{key:command.id}` markers.
    pub fn prose(&self) -> &str {
        self.prose.trim_end()
    }

    pub fn push(&mut self, delta: &str) -> Vec<Step> {
        let mut steps = Vec::new();
        for c in delta.chars() {
            if c == '\n' {
                if std::mem::take(&mut self.in_step) {
                    steps.extend(read_step(&std::mem::take(&mut self.held)));
                } else if self.line_started || !self.prose.is_empty() {
                    self.prose.push('\n');
                }
                self.line_started = false;
            } else if self.in_step {
                self.held.push(c);
            } else if !self.line_started && c == '>' {
                self.in_step = true;
            } else if self.line_started || !c.is_whitespace() {
                self.line_started = true;
                self.prose.push(c);
            }
        }
        steps
    }

    /// Ends the answer, whose last line may lack a newline.
    pub fn finish(&mut self) -> Vec<Step> {
        self.push("\n")
    }
}

fn read_step(line: &str) -> Option<Step> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let (verb, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let rest = rest.trim();
    let labelled = || {
        rest.rsplit_once('|')
            .map(|(head, label)| (head.trim(), label.trim()))
            .filter(|(_, label)| !label.is_empty())
    };
    let step = match verb {
        "do" => reach::parse(rest).map(Step::Do),
        "offer" => labelled()
            .ok_or_else(|| "an offer needs a label".to_string())
            .and_then(|(command, label)| {
                Ok(Step::Offer {
                    command: reach::parse(command)?,
                    label: label.to_string(),
                })
            }),
        "point" => labelled()
            .and_then(|(target, label)| {
                Some(Step::Point {
                    target: Target::parse(target)?,
                    label: label.to_string(),
                })
            })
            .ok_or_else(|| "unknown target".to_string()),
        "undo" => Ok(Step::Undo),
        "agent" => Ok(Step::HandOver(
            rest.trim_start_matches('|').trim().to_string(),
        )),
        _ => Err("unknown step".to_string()),
    };
    Some(step.unwrap_or_else(|error| Step::Refused {
        why: format!("{line}: {error}"),
        acts: !["point", "offer"].contains(&verb),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn in_pieces(text: &str, size: usize) -> (Vec<Step>, String) {
        let mut script = Script::default();
        let chars: Vec<char> = text.chars().collect();
        let mut steps = Vec::new();
        for piece in chars.chunks(size) {
            steps.extend(script.push(&piece.iter().collect::<String>()));
        }
        steps.extend(script.finish());
        (steps, script.prose().to_string())
    }

    #[test]
    fn steps_and_prose_do_not_depend_on_how_the_stream_is_cut() {
        let text = ">do window.move_to_right w2\n>offer window.move_to_bottom w2 | Stack them\n\
                    The terminal is on the right.\nSecond line, 1 > 0.\n>point w2 | here";
        let whole = in_pieces(text, 4096);
        assert_eq!(whole.0.len(), 3);
        assert_eq!(
            whole.1,
            "The terminal is on the right.\nSecond line, 1 > 0."
        );
        for size in 1..9 {
            assert_eq!(in_pieces(text, size), whole);
        }
    }

    #[test]
    fn a_step_is_ready_when_its_line_ends_and_never_shows_as_text() {
        let mut script = Script::default();
        assert!(script.push(">do window.bal").is_empty());
        assert_eq!(script.prose(), "");
        assert_eq!(script.push("ance\nEv").len(), 1);
        assert_eq!(script.prose(), "Ev");
    }

    #[test]
    fn unknown_steps_are_refused_rather_than_guessed() {
        for (line, acts) in [
            (">do\n", true),
            (">do cursor.go_to main\n", true),
            (">run ls\n", true),
            (">point nowhere | x\n", false),
            (">point w1\n", false),
        ] {
            let steps = Script::default().push(line);
            assert!(
                matches!(steps.as_slice(), [Step::Refused { acts: found, .. }] if *found == acts),
                "{line}: {steps:?}"
            );
        }
    }
}
