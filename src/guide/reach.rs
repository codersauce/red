//! What the assistant can do: the commands of the Alt-x menu, and two of its own.
//!
//! Titles, descriptions, shortcuts and effects come from the menu's table, so a new
//! command is in reach as soon as it is in the menu. [`SPECIAL`] only holds what the
//! table does not say: which commands take arguments, and where the focus belongs.

use crate::{
    action::Action,
    command_palette::{CommandPaletteEntry, Effect},
    window::Direction,
};

/// Focuses a window by its handle. Red works out which key would have done it.
pub(crate) const FOCUS: &str = "window.focus";
/// Puts the cursor on a definition or a line. Red finds the place.
pub(crate) const GO_TO: &str = "cursor.go_to";
/// Opens a terminal, and the only command that also says where.
pub(crate) const NEW_TERMINAL: &str = "terminal.new";
pub(crate) const COMMAND_MENU: &str = "editor.command_palette";
pub(crate) const SHORTCUT_LIST: &str = "editor.keyboard_shortcuts";

/// Cells a resize may ask for at once.
const MAX_AMOUNT: u16 = 400;

/// What may follow the command's id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Takes {
    /// `[window]`
    Window,
    /// `[window] <cells>`
    Cells,
    /// `[window] [lines]`, where `all` means the whole definition just gone to
    Lines,
    /// `[window] [right|left|below|above]`
    Side,
    /// `| <search words>`
    Topic,
    /// `[window] | <name or line>`
    Place,
    Nothing,
}

/// Where the keyboard is after the command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FocusAfter {
    /// Stays where the user had it.
    Kept,
    /// Moves, because that is the point of the command.
    Moves,
    /// A menu takes it until it closes.
    Menu,
}

struct Reach {
    id: &'static str,
    takes: Takes,
    focus: FocusAfter,
}

const fn reach(id: &'static str, takes: Takes, focus: FocusAfter) -> Reach {
    Reach { id, takes, focus }
}

const SPECIAL: &[Reach] = &[
    reach("window.move_to_left", Takes::Window, FocusAfter::Kept),
    reach("window.move_to_right", Takes::Window, FocusAfter::Kept),
    reach("window.move_to_top", Takes::Window, FocusAfter::Kept),
    reach("window.move_to_bottom", Takes::Window, FocusAfter::Kept),
    reach("window.split_horizontal", Takes::Window, FocusAfter::Moves),
    reach("window.split_vertical", Takes::Window, FocusAfter::Moves),
    reach("window.wider", Takes::Cells, FocusAfter::Kept),
    reach("window.narrower", Takes::Cells, FocusAfter::Kept),
    reach("window.taller", Takes::Cells, FocusAfter::Kept),
    reach("window.shorter", Takes::Cells, FocusAfter::Kept),
    reach("window.close", Takes::Window, FocusAfter::Kept),
    reach("window.balance", Takes::Nothing, FocusAfter::Kept),
    reach("window.maximize", Takes::Window, FocusAfter::Kept),
    reach("window.toggle_zoom", Takes::Window, FocusAfter::Moves),
    reach(FOCUS, Takes::Window, FocusAfter::Moves),
    reach(GO_TO, Takes::Place, FocusAfter::Moves),
    // These act on the focused pane, so the focus must not go to a window first.
    reach("panel.answer_start", Takes::Nothing, FocusAfter::Kept),
    reach("panel.latest_output", Takes::Nothing, FocusAfter::Kept),
    reach("terminal.toggle", Takes::Nothing, FocusAfter::Moves),
    reach(NEW_TERMINAL, Takes::Side, FocusAfter::Moves),
    reach("view.enable_wrap", Takes::Window, FocusAfter::Kept),
    reach("view.disable_wrap", Takes::Window, FocusAfter::Kept),
    reach(
        "view.enable_relative_line_numbers",
        Takes::Nothing,
        FocusAfter::Kept,
    ),
    reach(
        "view.disable_relative_line_numbers",
        Takes::Nothing,
        FocusAfter::Kept,
    ),
    reach("edit.comment", Takes::Lines, FocusAfter::Kept),
    reach("edit.join", Takes::Lines, FocusAfter::Kept),
    reach("edit.join_keep_spaces", Takes::Lines, FocusAfter::Kept),
    reach("file.picker", Takes::Topic, FocusAfter::Menu),
    reach("buffer.list", Takes::Topic, FocusAfter::Menu),
    reach(COMMAND_MENU, Takes::Topic, FocusAfter::Menu),
    reach(SHORTCUT_LIST, Takes::Topic, FocusAfter::Menu),
];

/// What a command takes. The others act on a window, or ignore it.
pub(crate) fn takes(id: &str) -> Takes {
    SPECIAL
        .iter()
        .find(|reach| reach.id == id)
        .map_or(Takes::Window, |reach| reach.takes)
}

pub(crate) fn focus_after(id: &str, effect: Option<Effect>) -> FocusAfter {
    SPECIAL.iter().find(|reach| reach.id == id).map_or(
        match effect {
            Some(Effect::Looks | Effect::Focuses | Effect::Moves) => FocusAfter::Moves,
            Some(Effect::Opens) => FocusAfter::Menu,
            Some(Effect::Toggles | Effect::Edits | Effect::Lasts | Effect::Discards) | None => {
                FocusAfter::Kept
            }
        },
        |reach| reach.focus,
    )
}

/// Whether red asks the user before it runs a command with this effect.
///
/// A plugin does not say what its commands change, so those ask too. The editor adds
/// the cases that depend on what is open.
pub(crate) fn asks_first(effect: Option<Effect>) -> bool {
    match effect {
        Some(
            Effect::Looks
            | Effect::Focuses
            | Effect::Toggles
            | Effect::Moves
            | Effect::Edits
            | Effect::Opens,
        ) => false,
        Some(Effect::Lasts | Effect::Discards) | None => true,
    }
}

/// Whether the steps after a command act somewhere else when it worked.
pub(crate) fn leads_elsewhere(id: &str, effect: Option<Effect>) -> bool {
    matches!(effect, Some(Effect::Focuses | Effect::Moves))
        || [FOCUS, GO_TO, "window.only", "window.toggle_zoom"].contains(&id)
}

/// Whether a command opens a menu in order to choose where to go or what to change. When
/// there is nothing to choose, the steps after it have no place.
pub(crate) fn is_a_choice(id: &str) -> bool {
    [
        "file.picker",
        "buffer.list",
        "search.forward",
        "search.backward",
        "view.markdown_outline",
        "lsp.diagnostics",
        "lsp.errors",
        "lsp.rename",
        "lsp.code_action",
    ]
    .contains(&id)
}

/// One command the assistant asked for. The editor looks it up in the table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Command {
    pub id: String,
    /// Window handle, as in `w3`. The active window when absent.
    pub window: Option<u64>,
    pub cells: Option<u16>,
    /// All lines of the function or type that the step before went to.
    pub whole: bool,
    /// Where the new window goes, seen from the named one.
    pub side: Option<Direction>,
    pub topic: Option<String>,
}

impl Command {
    /// The table's action, with the requested number of cells.
    pub fn action(&self, entry: &CommandPaletteEntry) -> Action {
        let cells = usize::from(self.cells.unwrap_or(5));
        match entry.action {
            Action::ResizeWindowLeft(_) => Action::ResizeWindowLeft(cells),
            Action::ResizeWindowRight(_) => Action::ResizeWindowRight(cells),
            Action::ResizeWindowUp(_) => Action::ResizeWindowUp(cells),
            Action::ResizeWindowDown(_) => Action::ResizeWindowDown(cells),
            Action::ToggleCommentLines(lines) => {
                Action::ToggleCommentLines(self.cells.unwrap_or(lines))
            }
            Action::JoinLines(lines) => Action::JoinLines(self.cells.unwrap_or(lines)),
            Action::JoinLinesKeepSpaces(lines) => {
                Action::JoinLinesKeepSpaces(self.cells.unwrap_or(lines))
            }
            ref action => action.clone(),
        }
    }
}

/// Reads `<id> [w3] [20] [| search words]`.
pub(crate) fn parse(text: &str) -> Result<Command, String> {
    let (head, topic) = match text.split_once('|') {
        Some((head, topic)) => (head, Some(topic.trim()).filter(|topic| !topic.is_empty())),
        None => (text, None),
    };
    let mut words = head.split_whitespace();
    let id = words.next().ok_or("no command")?;
    let takes = takes(id);
    let mut command = Command {
        id: id.to_string(),
        window: None,
        cells: None,
        whole: false,
        side: None,
        topic: topic
            .filter(|_| matches!(takes, Takes::Topic | Takes::Place))
            .map(str::to_string),
    };
    for word in words {
        if let Some(window) = window_handle(word) {
            if matches!(
                takes,
                Takes::Window | Takes::Cells | Takes::Lines | Takes::Side | Takes::Place
            ) {
                command.window = Some(window);
            }
        } else if let (Takes::Cells | Takes::Lines, Ok(cells)) = (takes, word.parse::<u16>()) {
            command.cells = Some(cells.clamp(1, MAX_AMOUNT));
        } else if let (Takes::Side, Some(side)) = (takes, side(word)) {
            command.side = Some(side);
        } else if takes == Takes::Lines && word == "all" {
            command.whole = true;
        } else {
            return Err(format!("{id} does not take {word:?}"));
        }
    }
    if id == FOCUS && command.window.is_none() {
        return Err(format!("{id} needs a window"));
    }
    if id == GO_TO && command.topic.is_none() {
        return Err(format!("{id} needs a name or a line"));
    }
    Ok(command)
}

fn side(word: &str) -> Option<Direction> {
    Some(match word {
        "right" | "beside" => Direction::Right,
        "left" => Direction::Left,
        "below" | "bottom" | "down" => Direction::Down,
        "above" | "top" | "up" => Direction::Up,
        _ => return None,
    })
}

/// `w12` names the window with the stable id 12.
pub(crate) fn window_handle(word: &str) -> Option<u64> {
    word.strip_prefix('w')?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::action::Keys;

    #[test]
    fn special_commands_are_in_the_alt_x_table() {
        let entries = crate::command_palette::entries(&Keys::default(), &[]);
        for reach in SPECIAL
            .iter()
            .filter(|reach| ![FOCUS, GO_TO].contains(&reach.id))
        {
            assert!(
                entries.iter().any(|entry| entry.id == reach.id),
                "{} is missing from the table",
                reach.id
            );
        }
    }

    #[test]
    fn nothing_that_lasts_runs_without_asking() {
        let entries = crate::command_palette::entries(&Keys::default(), &[]);
        for id in [
            "file.save",
            "file.save_all",
            "file.save_and_quit",
            "file.quit",
            "file.force_quit",
            "file.reload",
            "buffer.delete",
            "editor.update",
        ] {
            let entry = entries.iter().find(|entry| entry.id == id).unwrap();
            assert!(asks_first(entry.effect), "{id}");
        }
        assert!(asks_first(None), "a plugin command");
    }

    #[test]
    fn reads_arguments_and_refuses_everything_else() {
        assert_eq!(
            parse("window.wider w3 20"),
            Ok(Command {
                id: "window.wider".into(),
                window: Some(3),
                cells: Some(20),
                whole: false,
                side: None,
                topic: None
            })
        );
        assert_eq!(
            parse("editor.command_palette | terminal")
                .unwrap()
                .topic
                .as_deref(),
            Some("terminal")
        );
        for refused in [
            "",
            "window.close please",
            "terminal.new rm -rf",
            "window.focus",
            "window.move_to_left 20",
        ] {
            assert!(parse(refused).is_err(), "{refused}");
        }
    }
}
