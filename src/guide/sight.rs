//! What the assistant sees.
//!
//! Two kinds of text reach the model. [`briefing`] goes once per session: the
//! rules, the command table and the real shortcuts. [`Sight`] goes with every
//! request: the windows, the focus, the mode and a few plain settings.
//!
//! Neither holds file contents, terminal output, terminal titles (they can show a
//! command line) or settings that may carry secrets. `Sight` has no field for them.

use std::{collections::HashSet, fmt::Write as _, sync::LazyLock};

use regex::Regex;

use super::{
    reach::{self, Takes, FOCUS, GO_TO},
    KEY, NAME,
};
use crate::{
    command_palette::{CommandPaletteEntry, Effect},
    ui::ShortcutEntry,
};

/// Commands and shortcuts as they are bound right now.
#[derive(Debug, Clone, Default)]
pub(crate) struct Catalog {
    pub commands: Vec<CommandPaletteEntry>,
    /// Mode, key sequence and what it does, as in the F1 list.
    pub bindings: Vec<(String, String, String)>,
    pub terminal_prefix: String,
    known_keys: HashSet<String>,
}

impl Catalog {
    pub fn new(
        commands: Vec<CommandPaletteEntry>,
        shortcuts: Vec<ShortcutEntry>,
        terminal_prefix: String,
    ) -> Self {
        let bindings: Vec<_> = shortcuts
            .into_iter()
            .map(|entry| {
                // Groups read "Editor · Normal · Window".
                let mode = entry.group.split(" · ").nth(1).unwrap_or("").to_string();
                (mode, entry.key, entry.label)
            })
            .collect();
        let mut known_keys = HashSet::from([KEY, "Alt-/", "Esc", "u"].map(String::from));
        for (_, key, _) in &bindings {
            // Every prefix counts: "press `Ctrl-w`, then a letter" is a true statement.
            let mut path = String::new();
            for part in key.split(' ') {
                if !path.is_empty() {
                    path.push(' ');
                }
                path.push_str(part);
                known_keys.insert(path.clone());
            }
        }
        // Keys that only exist inside a terminal window.
        for key in [&*terminal_prefix, ".", "[", ":"] {
            known_keys.insert(format!("{terminal_prefix} {key}"));
        }
        Self {
            commands,
            bindings,
            terminal_prefix,
            known_keys,
        }
    }

    pub fn command(&self, id: &str) -> Option<&CommandPaletteEntry> {
        self.commands.iter().find(|entry| entry.id == id)
    }

    /// What a command changes. `None` also for one that does not exist.
    pub fn effect(&self, id: &str) -> Option<Effect> {
        self.command(id)?.effect
    }

    /// How the user can do it: the bound key, the colon command, or the menu.
    pub fn way(&self, id: &str) -> Option<String> {
        let entry = self.command(id)?;
        Some(if let Some(key) = entry.shortcuts.first() {
            key.clone()
        } else if let Some(colon) = &entry.colon {
            format!(":{}", colon.trim_start_matches(':'))
        } else {
            format!("Alt-x, {}", entry.title)
        })
    }

    /// Fills in `{key:id}` and removes sentences with a shortcut that does not exist.
    ///
    /// Returns the text and how many made-up shortcuts it held. A marker that is
    /// still streaming in stays hidden.
    pub fn fill_in(&self, text: &str) -> (String, usize) {
        static MARKER: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"`?\{key:([A-Za-z0-9_.-]+)\}`?").unwrap());
        static CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"`([^`\n]+)`").unwrap());
        static CHORD: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"\b(?:Ctrl|Alt|Cmd|Super|Meta)[-+][^\s`,;)]+").unwrap());

        let text = match text.rfind('{') {
            Some(at) if !text[at..].contains('}') => &text[..at],
            _ => text,
        };
        // A marker inside or outside code ticks ends up as code either way.
        let text = MARKER.replace_all(text, |found: &regex::Captures<'_>| {
            // Models also write a key itself there, such as the `u` that takes it back.
            let key = || self.knows_key(&found[1]).then(|| found[1].to_string());
            let way = self.way(&found[1]).or_else(key);
            way.map_or_else(|| "the Alt-x menu".to_string(), |way| format!("`{way}`"))
        });
        let mut invented = 0;
        let checked = CODE.replace_all(&text, |found: &regex::Captures<'_>| {
            let code = &found[1];
            if looks_like_key(code) && !self.knows_key(code) {
                invented += 1;
                UNKNOWN_KEY.to_string()
            } else {
                found[0].to_string()
            }
        });
        // Outside code ticks only the first chord is certain to be a key.
        let mut result = String::with_capacity(checked.len());
        for (index, part) in checked.split('`').enumerate() {
            if index > 0 {
                result.push('`');
            }
            if index % 2 == 1 {
                result.push_str(part);
                continue;
            }
            result.push_str(&CHORD.replace_all(part, |found: &regex::Captures<'_>| {
                let chord = found[0].trim_end_matches(['.', ':', '!', '?']);
                if self.knows_key(chord) {
                    found[0].to_string()
                } else {
                    invented += 1;
                    UNKNOWN_KEY.to_string()
                }
            }));
        }
        if invented > 0 {
            result = sentences(&result)
                .filter(|sentence| !sentence.contains(UNKNOWN_KEY))
                .collect();
        }
        (result.trim_end().to_string(), invented)
    }

    fn knows_key(&self, key: &str) -> bool {
        self.known_keys.contains(&normal_key(key))
    }
}

/// Stands for a made-up shortcut until its sentence is removed.
const UNKNOWN_KEY: char = '\u{fffc}';

/// The sentences of a text, each with the space behind it.
fn sentences(text: &str) -> impl Iterator<Item = &str> {
    let mut ended = false;
    text.split_inclusive(move |c: char| {
        let ends = c == '\n' || (ended && c.is_whitespace());
        ended = matches!(c, '.' | '!' | '?' | '…');
        ends
    })
}

fn looks_like_key(code: &str) -> bool {
    let first = code.split([' ', '-', '+']).next().unwrap_or_default();
    matches!(
        first,
        "Ctrl" | "Alt" | "Cmd" | "Super" | "Meta" | "Space" | "<leader>"
    ) || (first.len() > 1 && first.starts_with('F') && first[1..].parse::<u8>().is_ok())
}

/// Accepts `Ctrl+W L` for `Ctrl-w L`: people and models write both.
fn normal_key(key: &str) -> String {
    key.split_whitespace()
        .map(|chord| {
            let chord = chord.replace('+', "-");
            match chord.rsplit_once('-') {
                Some((modifiers, letter)) if !modifiers.is_empty() && letter.len() == 1 => {
                    format!("{modifiers}-{}", letter.to_lowercase())
                }
                // `Ctrl-w +` and `Ctrl-w -` name the sign itself.
                _ if key.split_whitespace().count() > 1 && chord == "-" => "-".into(),
                _ => chord,
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SeenWindow {
    pub handle: u64,
    pub kind: &'static str,
    /// File name only. For a terminal the name that the user can mention, `@shell`.
    pub name: String,
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
    pub focused: bool,
    pub zoomed: bool,
    pub wrap: bool,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Sight {
    /// The area that windows share.
    pub width: usize,
    pub height: usize,
    pub mode: String,
    pub windows: Vec<SeenWindow>,
    /// Names of the user's terminals that no window shows.
    pub hidden_terminals: Vec<String>,
    /// The program behind `@shell`, such as `fish`.
    pub shell: String,
    /// Docked panes: id, side, and whether it has the keyboard.
    pub panels: Vec<(String, String, bool)>,
    /// What is open below the layer. Titles can have names in them, so not those.
    pub menu: Option<&'static str>,
    pub settings: Vec<(&'static str, String)>,
}

impl Sight {
    pub fn describe(&self) -> String {
        let mut text = format!(
            "Mode: {}. Window area: {}x{} cells.\nWindows:\n",
            self.mode, self.width, self.height
        );
        for window in &self.windows {
            let name = if window.name.is_empty() {
                String::new()
            } else {
                format!(" {:?}", window.name)
            };
            let _ = write!(
                text,
                "- w{}: {}{name}, {}, {}x{} cells, wrap {}",
                window.handle,
                window.kind,
                self.place(window),
                window.width,
                window.height,
                if window.wrap { "on" } else { "off" },
            );
            for (condition, note) in [
                (window.focused, ", HAS THE FOCUS"),
                (window.zoomed, ", zoomed over all others"),
            ] {
                if condition {
                    text.push_str(note);
                }
            }
            text.push('\n');
        }
        if let [one, two] = self.windows.as_slice() {
            text.push_str(if one.y == two.y {
                "The two windows are side by side. If the user says \"horizontal\" or \
                 \"vertical\", they want them stacked: use window.move_to_bottom, and offer \
                 window.move_to_top.\n"
            } else {
                "The two windows are stacked, one above the other. If the user says \
                 \"horizontal\" or \"vertical\", they want them side by side: use \
                 window.move_to_right, and offer window.move_to_left.\n"
            });
        }
        if !self.hidden_terminals.is_empty() {
            let _ = writeln!(
                text,
                "Hidden terminals, without a window: {}",
                self.hidden_terminals.join(", ")
            );
        }
        if !self.shell.is_empty() {
            let _ = writeln!(text, "The shell in @shell terminals is {}.", self.shell);
        }
        for (id, side, focused) in &self.panels {
            let _ = writeln!(
                text,
                "Pane {id}, docked {side}{}",
                if *focused { ", HAS THE FOCUS" } else { "" }
            );
        }
        if let Some(menu) = &self.menu {
            let _ = writeln!(text, "Open on top: {menu}");
        }
        let settings: Vec<_> = self
            .settings
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect();
        let _ = writeln!(text, "Settings: {}", settings.join(", "));
        text
    }

    /// Models read "right half" more reliably than coordinates.
    fn place(&self, window: &SeenWindow) -> String {
        let left = self.windows.iter().map(|w| w.x).min().unwrap_or(0);
        let top = self.windows.iter().map(|w| w.y).min().unwrap_or(0);
        let span = |start: usize, size: usize, low: usize, total: usize, names: [&str; 4]| {
            let at_start = start <= low;
            let at_end = start + size + 1 >= low + total;
            match (at_start, at_end) {
                (true, true) => names[0],
                (true, false) => names[1],
                (false, true) => names[2],
                (false, false) => names[3],
            }
            .to_string()
        };
        format!(
            "{}, {}",
            span(
                window.x,
                window.width,
                left,
                self.width,
                ["full width", "left", "right", "middle column"]
            ),
            span(
                window.y,
                window.height,
                top,
                self.height,
                ["full height", "top", "bottom", "middle row"]
            ),
        )
    }
}

/// Opens this layer, so the assistant has no use for it.
pub(crate) const OWN_COMMAND: &str = "editor.guide";

/// The rules, the commands and the shortcuts. Sent once per session.
pub(crate) fn briefing(catalog: &Catalog) -> String {
    let prefix = &catalog.terminal_prefix;
    let mut text = format!(
        r#"You are {NAME}, the voice of the text editor red. The user talks to the editor itself through a small layer that floats over it. You answer, do things, or point at things. You are not a coding agent and you have no tools except the steps below.

# How you answer
Your answer is plain text. A line that starts with ">" is a step that red carries out at once:
>do <command> [window] [number]
>do {GO_TO} [window] | <name or line number>
>do editor.command_palette | <search words>
>do editor.keyboard_shortcuts | <search words>
>point <target> | <label of at most 4 words>
>offer <command> [window] [number] | <label of at most 6 words>
>undo
>agent | <what the agent should help with>

Rules:
- Write the steps first, each on its own line, then one or two short sentences. At most 40 words. No headings, no lists, no greeting. Answer in the user's language.
- The user reads every word that is not a step. So never write what the user wants, what you are going to do, or why.
- You are one small, warm light in the editor. Sound calm, quick and kind, like a friend at the next desk: "There, side by side. Next time: {{key:window.move_to_right}}." No exclamation marks, no jokes at the user's expense, no praise, no talk about yourself.
- When the user wants something that a ">do" command can do, do it right away. Never ask for permission: red itself asks where that is needed, and the user can undo the rest with one key. Say what changed, in the past tense, and name the key for next time.
- When the user asks how something works or where something is, explain it. Do not do it, unless seeing it is the best answer. When they ask what or where something on the screen is, always point at it.
- Never write a shortcut from memory. Write {{key:command.id}} and red fills in the key that is really bound, for example {{key:window.balance}}. For anything else use only keys from the list of shortcuts below, in code ticks. If there is none, say so.
- "Go to", "jump to", "show me" or "where is" a function, type or line means ">do {GO_TO} | name", with the bare name or number: "jump to the main method" is ">do {GO_TO} | main". Red looks in the open files, then in the whole project, opens the right file and focuses the window. You do not see the code or the result, so do not say in which file it is.
- Open the Alt-x menu or the F1 list only when the user asks which commands or shortcuts there are. A menu takes the keyboard, so never open one instead of doing something, or along with an explanation.
- Commands marked "asks" save, close, quit, install or lose something. Write the ">do" line for them all the same when the user wants that. Red then asks the user for one key, so do not say that it is done.
- A request can need several steps, in order: "comment out the next 3 lines of main" is ">do {GO_TO} | main" and then ">do edit.comment 3". "Comment out the main function" is ">do {GO_TO} | main" and then ">do edit.comment all": after going to a function or type, "all" means all of its lines, and red knows how many that are. Commands that edit work at the cursor. If a step fails, red skips the edits after it.
- Never run a command that does something else than what the user asked for because it sounds similar. Say that something is done only if you wrote the ">do" line for it. You can not type text or change settings. For settings, explain in one sentence how the user does it.
- Questions about the user's code, or that need several steps of work or a longer conversation, or that need new or different text written, belong to the agent: write ">agent | ..." and say in one sentence that Tab continues in the agent window. Nothing has started until the user presses it.
- The agent can type into a terminal and read it, and you can not. So when the user wants something typed, run, read or explained in a terminal, write ">agent | ..." and say in one short sentence that Tab hands it to the agent. Never tell the user to type it themselves.
- "undo", "put it back" and the like mean ">undo", which takes back everything your last request did.
- Do not explain how to undo: the layer shows that.
- If a request is unclear, do the most likely thing and make the other reading easy with ">offer". Use ">offer" only for a real alternative.
- Read misspelled words as what they most likely mean. A few letters without sense deserve a short, friendly question.

# Windows
Name windows by handle, such as w3. The user calls terminals by names such as @shell: find that name in the list of windows and use its handle. They also name one after its shell or program, so with one terminal, any such name means that one. {{key:terminal.toggle}} brings back the hidden terminal that was used last. Without a handle a command acts on the window that has the focus. Commands that move or resize a window leave the focus where it is, so do not focus a window first. ">do {FOCUS} w3" moves the focus.
window.move_to_* puts one window along a whole edge: move_to_right or move_to_left gives side by side, move_to_bottom or move_to_top gives stacked.
People use "horizontal" and "vertical" for both directions. They want the layout they do not have now. With each request you are told which one that is.
To make a window a certain share of the screen, work out the difference in cells from its current size and use window.wider, window.narrower, window.taller or window.shorter with that number. Those need a neighbour in that direction: taller and shorter work only for stacked windows, wider and narrower only side by side.
A split shows the same file twice, so never split to make room for something else. A new terminal makes its own window, below the focused one unless you name a side: "a terminal next to my file" is one step, ">do terminal.new right". To move a terminal that is already open, use window.move_to_*.
A terminal with the focus gets every key except {prefix} and {KEY}. So from a terminal, only shortcuts that start with {prefix} work directly. Closing the window of a terminal only hides it: its program keeps running and {{key:terminal.toggle}} brings it back. To end a terminal for good, use buffer.delete.
{prefix} [ freezes its output for scrolling, searching and copying; i goes back.

# Targets for >point
w3 (a window), divider w3 (the line at the edge of w3 that can be dragged), cursor, statusline, menu:<command id> (its entry in the Alt-x menu; open the menu first), panel:<pane id>

# Commands you can run with >do, with their key
{GO_TO} [window] | <name or line number> — Put the cursor on a function, type or line, and open its file if needed
{FOCUS} <window> — Move the focus to that window
"#
    );
    for entry in &catalog.commands {
        if entry.id.starts_with("debug.") || entry.id == OWN_COMMAND {
            continue;
        }
        let arguments = match reach::takes(&entry.id) {
            Takes::Cells => " [window] <cells>",
            Takes::Lines => " [window] [lines or all]",
            Takes::Side => " [window] [right|left|below|above]",
            Takes::Topic => " | <search words>",
            Takes::Window | Takes::Place | Takes::Nothing => "",
        };
        let note = match entry.effect {
            _ if reach::asks_first(entry.effect) => " (asks)",
            Some(Effect::Opens) => " (opens something for the user)",
            _ => "",
        };
        let _ = writeln!(
            text,
            "{}{arguments} — {}: {}{note} [{}]",
            entry.id,
            entry.title,
            entry.description,
            catalog.way(&entry.id).unwrap_or_default()
        );
    }
    text.push_str("\n# Shortcuts that are bound, by mode\n");
    let mut last_mode = "";
    for (mode, key, label) in &catalog.bindings {
        if mode != last_mode {
            let _ = writeln!(text, "{mode} mode:");
            last_mode = mode;
        }
        let _ = writeln!(text, "{key}: {label}");
    }
    text
}

/// One request: what the user said, plus what is true right now.
pub(crate) fn request(question: &str, sight: &Sight, last_effect: Option<&str>) -> String {
    let mut text = format!("<editor>\n{}</editor>\n", sight.describe());
    if let Some(effect) = last_effect {
        let _ = writeln!(text, "<last_request_result>{effect}</last_request_result>");
    }
    for section in find_docs(question, 2) {
        let _ = writeln!(text, "<red_docs>\n{section}\n</red_docs>");
    }
    let _ = write!(text, "<user>{question}</user>");
    text
}

/// Asks again after an answer that red could not use. The session still has the first try.
pub(crate) fn once_more(question: &str, problem: &str) -> String {
    format!(
        "<red>\n{problem} Nothing has happened yet. Answer the request again, with commands, \
         arguments and targets exactly as your instructions list them. If none of them fits, say \
         so. Do not mention this message.\n</red>\n<user>{question}</user>"
    )
}

const DOCS: &[&str] = &[
    include_str!("../../docs/GETTING_STARTED.md"),
    include_str!("../../docs/KEYBOARD.md"),
    include_str!("../../docs/AGENT_WORKFLOW.md"),
    include_str!("../../docs/DETACH.md"),
    include_str!("../../docs/CLIPBOARD.md"),
    include_str!("../../docs/MARKDOWN.md"),
    include_str!("../../docs/SESSION_RECOVERY.md"),
    include_str!("../../docs/UPDATING.md"),
    include_str!("../../docs/MESSAGES.md"),
    include_str!("../../docs/LANGUAGES.md"),
    include_str!("../../docs/EXPLORE.md"),
    include_str!("../../docs/VIM_COMPATIBILITY.md"),
];

const SECTION_BYTES: usize = 1600;

/// The sections of red's manual that share the most words with the question.
///
/// Plain word matching costs no time and no extra request. Rare words weigh more.
pub(crate) fn find_docs(question: &str, count: usize) -> Vec<String> {
    struct Section {
        text: &'static str,
        title: HashSet<String>,
        words: HashSet<String>,
    }
    static SECTIONS: LazyLock<Vec<Section>> = LazyLock::new(|| {
        DOCS.iter()
            .flat_map(|doc| {
                let mut starts: Vec<usize> =
                    doc.match_indices("\n#").map(|(at, _)| at + 1).collect();
                starts.insert(0, 0);
                starts.push(doc.len());
                starts
                    .windows(2)
                    .map(|pair| doc[pair[0]..pair[1]].trim())
                    .collect::<Vec<_>>()
            })
            .filter(|text| text.lines().count() > 1)
            .map(|text| Section {
                text,
                title: words(text.lines().next().unwrap_or_default()),
                words: words(text),
            })
            .collect()
    });
    let asked = words(question);
    let mut scored: Vec<(f64, &Section)> = SECTIONS
        .iter()
        .map(|section| {
            let score = asked
                .iter()
                .filter(|word| section.words.contains(*word))
                .map(|word| {
                    let holding = SECTIONS.iter().filter(|s| s.words.contains(word)).count();
                    let rarity = (SECTIONS.len() as f64 / holding as f64).ln();
                    rarity
                        * if section.title.contains(word) {
                            3.0
                        } else {
                            1.0
                        }
                })
                .sum();
            (score, section)
        })
        .filter(|(score, _)| *score > 3.0)
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    scored
        .into_iter()
        .take(count)
        .map(|(_, section)| {
            let mut end = section.text.len().min(SECTION_BYTES);
            while !section.text.is_char_boundary(end) {
                end -= 1;
            }
            section.text[..end].to_string()
        })
        .collect()
}

fn words(text: &str) -> HashSet<String> {
    const COMMON: &[&str] = &[
        "the", "and", "for", "how", "can", "what", "this", "that", "with", "you", "red", "editor",
        "make", "want", "does", "where", "from", "into", "have", "not", "are", "use", "get",
    ];
    text.split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
        .filter(|word| word.len() > 2 && !COMMON.contains(&word.as_str()))
        .map(|word| match word.strip_suffix('s') {
            Some(stem) if stem.len() > 3 => stem.to_string(),
            _ => word,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> Catalog {
        let config: crate::config::Config =
            toml::from_str(include_str!("../../default_config.toml")).unwrap();
        Catalog::new(
            crate::command_palette::entries(&config.keys, &[]),
            crate::command_palette::shared_shortcut_entries(&config.keys, &[]),
            "Ctrl-w".into(),
        )
    }

    #[test]
    fn shortcuts_come_from_the_table_and_made_up_ones_are_removed() {
        let catalog = catalog();
        assert_eq!(
            catalog.fill_in("Use {key:window.move_to_right} next time."),
            ("Use `Ctrl-w L` next time.".into(), 0)
        );
        assert_eq!(
            catalog.fill_in("Press {key:u} or {key:Ctrl-w} to go on."),
            ("Press `u` or `Ctrl-w` to go on.".into(), 0)
        );
        assert_eq!(
            catalog.fill_in("Try {key:Ctrl-Alt-9}.").0,
            "Try the Alt-x menu."
        );
        // Still streaming in.
        assert_eq!(catalog.fill_in("Use {key:window.mo").0, "Use");
        assert_eq!(catalog.fill_in("`Ctrl+W L` or `Ctrl-w [`").1, 0);
        assert_eq!(catalog.fill_in("Press Ctrl-w, then `L`.").1, 0);
        assert_eq!(
            catalog.fill_in("Press `Ctrl-Alt-9 t` or Cmd-Shift-T."),
            (String::new(), 2)
        );
        assert_eq!(
            catalog.fill_in("There, commented out. Next time, `Ctrl-Alt-9` does it. All 3 lines."),
            ("There, commented out. All 3 lines.".into(), 1)
        );
    }

    #[test]
    fn the_briefing_names_the_bound_key() {
        let text = briefing(&catalog());
        assert!(text.contains("window.move_to_right — "));
        let line = |id: &str| text.lines().find(|line| line.starts_with(id)).unwrap();
        assert!(line("file.save — ").contains("(asks) ["));
        assert!(!line("edit.comment ").contains("(asks)"));
        assert!(text.contains("[Ctrl-w L]"));
        println!("briefing: {} bytes", text.len());
    }

    #[test]
    fn describes_where_windows_are_in_words() {
        let window = |handle, y, focused| SeenWindow {
            handle,
            kind: "file",
            name: "main.rs".into(),
            x: 0,
            y,
            width: 100,
            height: 14,
            focused,
            zoomed: false,
            wrap: true,
        };
        let sight = Sight {
            width: 100,
            height: 29,
            mode: "Normal".into(),
            windows: vec![window(1, 0, false), window(2, 15, true)],
            ..Sight::default()
        };
        let text = sight.describe();
        assert!(
            text.contains("w1: file \"main.rs\", full width, top"),
            "{text}"
        );
        assert!(text.contains("full width, bottom"), "{text}");
        assert!(text.contains("stacked"), "{text}");
    }

    #[test]
    fn finds_the_manual_section_that_answers() {
        let found = find_docs("how do I detach a session and come back later?", 2);
        assert!(
            found
                .iter()
                .any(|text| text.to_lowercase().contains("detach")),
            "{found:?}"
        );
        assert!(find_docs("hmm", 2).is_empty());
    }
}
