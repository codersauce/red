//! Goes to places in the text, and knows whether they are still certain.
//!
//! A place counts only for the text that it was found in. After a change it is looked up
//! again, or the step stops.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use ropey::Rope;

use super::{
    done,
    late::{Late, SEARCH},
    refused,
};
use crate::{
    buffer::BufferId,
    editor::{render_buffer::RenderBuffer, Action, ActiveBufferView, Editor, FocusTarget},
    explore::NamedDefinition,
    guide::reach::{Command, GO_TO},
    plugin::Runtime,
    ui::guide::Fact,
    utils::same_file_path,
    window::WindowId,
};

/// What a request knows about places in the text.
#[derive(Default)]
pub(super) struct Places {
    /// The definition that it went to last.
    definition: Option<Definition>,
    /// Where the cursor of each window with a file is, as the last step left it. `None`
    /// after someone else moved it or changed the text: then nobody knows which lines
    /// the next edit was meant for, until a step goes to a place again.
    cursors: HashMap<WindowId, Option<TextPlace>>,
}

impl Places {
    /// Whether the cursor of a window is where the last step left it.
    pub(super) fn is_certain(&self, window: WindowId) -> bool {
        self.cursors.get(&window).is_some_and(Option::is_some)
    }
}

/// A definition, for as long as its buffer has this revision.
struct Definition {
    file: BufferId,
    revision: u64,
    name: String,
    line: usize,
    lines: usize,
}

/// A buffer, its revision, and the line and column of the cursor.
type TextPlace = (BufferId, u64, usize, usize);

/// A place to come back to.
pub(super) struct Spot {
    pub(super) view: ActiveBufferView,
    /// The place counts for this text only.
    text: Rope,
    line: usize,
    /// Helix keeps its selections apart from the cursor.
    #[cfg(feature = "helix")]
    selected: Option<felix_core::Selections>,
}

impl Editor {
    /// Something begins that the user just asked for, so the cursors are where they want
    /// them.
    pub(super) fn trust_places(&mut self) {
        self.guide.places.cursors = self.text_places();
    }

    fn text_places(&self) -> HashMap<WindowId, Option<TextPlace>> {
        let files = self.guide_file_windows(None).into_iter();
        files
            .filter_map(|(id, index)| {
                let window = self.window_manager.window(id)?;
                let file = &self.buffer_manager[index];
                let place = (file.id(), file.revision(), window.cursor_line(), window.cx);
                Some((id, Some(place)))
            })
            .collect()
    }

    /// A result came late. Red refuses the answer of a language server if someone else
    /// changed the text in the meantime, so what changed is the work of the step.
    pub(super) fn note_late_places(&mut self, late: &Late) {
        let now = self.text_places();
        let ours = |id| id == late.buffer || late.saves.iter().flatten().any(|one| *one == id);
        for (window, place) in &mut self.guide.places.cursors {
            let new = now.get(window).copied().flatten();
            if place.is_some() && new.is_some_and(|new| *window == late.window || ours(new.0)) {
                *place = new;
            }
        }
    }

    /// Before a step: whatever is not as the last one left it was someone else's doing.
    pub(super) fn check_places(&mut self) {
        let mut now = self.text_places();
        for (window, place) in &mut now {
            if self.guide.places.cursors.get(window) != Some(place) {
                *place = None;
            }
        }
        self.guide.places.cursors = now;
    }

    /// After a step: what changed is its work, but it does not make a place certain again
    /// unless it went to one.
    pub(super) fn note_places(&mut self, went_to_one: bool) {
        let active = self.window_manager.active_stable_window_id();
        let now = self.text_places();
        let before = std::mem::replace(&mut self.guide.places.cursors, now);
        let shown = self.shown_buffers();
        for (window, place) in &mut self.guide.places.cursors {
            let file = place.map(|place| place.0);
            // A new window shows the place of the one that it was split from.
            let lost = match before.get(window) {
                Some(known) => known.is_none(),
                None => shown.iter().any(|(other, buffer)| {
                    Some(*buffer) == file && before.get(other).is_some_and(Option::is_none)
                }),
            };
            if lost && !(went_to_one && Some(*window) == active) {
                *place = None;
            }
        }
    }

    /// How many lines the definition has that the cursor is on, if that is certain.
    pub(super) fn defined_lines(&self) -> Option<u16> {
        let known = self.guide.places.definition.as_ref()?;
        let file = self.current_buffer();
        if file.id() != known.file {
            return None;
        }
        let (line, lines) = if file.revision() == known.revision {
            (known.line, known.lines)
        } else {
            // An edit can make it longer or shorter, or take it away.
            let index = self.buffer_manager.active_index();
            let mut found = self.definitions_in_buffer(index, &known.name);
            found.retain(|one| one.exact);
            let [one] = found.as_slice() else {
                return None;
            };
            (one.line, one.lines)
        };
        u16::try_from(lines)
            .ok()
            .filter(|_| line == self.buffer_line())
    }

    fn remember_definition(&mut self, found: &NamedDefinition) {
        let file = self.current_buffer();
        self.guide.places.definition = Some(Definition {
            file: file.id(),
            revision: file.revision(),
            name: found.name.clone(),
            line: found.line,
            lines: found.lines,
        });
    }

    /// Goes to a definition or a line. Looks in the windows that show files first, then
    /// in the project, and opens the file it finds there.
    ///
    /// The place is a line number, a name, or `name in path`.
    pub(super) async fn guide_go_to(
        &mut self,
        command: &Command,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<Fact> {
        let place = command.topic.clone().unwrap_or_default();
        let (name, only_in) = match place.split_once(" in ") {
            Some((name, path)) => (name.trim(), Some(path.trim())),
            None => (place.as_str(), None),
        };
        let name = name.trim_matches(['`', '"', '(', ')', ' ']);
        let files = self.guide_file_windows(command.window);
        let Some((window, shown)) = files.first().copied() else {
            return Ok(Fact {
                key: self.guide.catalog.way("file.picker"),
                ..refused("No file is open in a window")
            });
        };
        if let Ok(line) = name.trim_start_matches("line ").parse::<usize>() {
            return self.go_to_line(window, line, buffer, runtime).await;
        }

        let mut similar = Vec::new();
        if only_in.is_none() {
            for (window, index) in files {
                let found = self.definitions_in_buffer(index, name);
                match found.first() {
                    Some(one) if one.exact => {
                        self.guide_land(window, None, one.line + 1, one.column, buffer, runtime)
                            .await?;
                        self.remember_definition(one);
                        return Ok(self.guide_landed(&one.name, found.len()));
                    }
                    _ => similar.extend(found.into_iter().map(|one| (window, one.name))),
                }
            }
        }

        let Some(found) = self.search_project(&place, name, shown)? else {
            // Nobody sees this. The command runs again when the search is over.
            return Ok(Fact::default());
        };
        let mut paths = self.files_that_define(name, found.paths);
        if let Some(only_in) = only_in {
            paths.retain(|path| path.ends_with(only_in));
        }
        if !paths.is_empty() {
            return self
                .open_definition(window, name, &paths, &found.root, buffer, runtime)
                .await;
        }
        // Names that only contain the word. Going to one of them would answer a question
        // that nobody asked.
        similar.dedup();
        for (window, name) in similar.into_iter().take(3) {
            self.offer_guide_place(Some(window), name.clone(), format!("Go to {name}"));
        }
        Ok(refused(if found.cut_short {
            format!("No “{name}” found within {} seconds", SEARCH.as_secs())
        } else {
            format!("No “{name}” in this project")
        }))
    }

    async fn go_to_line(
        &mut self,
        window: WindowId,
        line: usize,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<Fact> {
        self.guide_land(window, None, line.max(1), 0, buffer, runtime)
            .await?;
        let (at, file) = (self.buffer_line() + 1, self.guide_window_name(window));
        Ok(if at == line.max(1) {
            done(format!("Line {at} of {file}"))
        } else {
            refused(format!("{file} has no line {line}. Its last one is {at}"))
        })
    }

    /// The files that have a definition, from those that a search found on disk. Open
    /// files come first and decide themselves: they can have changes that are not on
    /// disk, and no window has to show them.
    fn files_that_define(&self, name: &str, mut on_disk: Vec<PathBuf>) -> Vec<PathBuf> {
        let files = self.buffer_manager.iter().enumerate();
        let (open, defining): (Vec<_>, Vec<_>) = files
            .filter(|(_, file)| !file.terminal && file.directory.is_none())
            .filter_map(|(index, file)| {
                let path = std::path::absolute(file.file.as_deref()?).ok()?;
                // As the search names it, also where a link leads to the project.
                let path = path.canonicalize().unwrap_or(path);
                let defines = self.exact_definition(index, name).is_some();
                Some((path.clone(), defines.then_some(path)))
            })
            .unzip();
        on_disk.retain(|path| !open.iter().any(|open| same_file_path(open, path)));
        defining.into_iter().flatten().chain(on_disk).collect()
    }

    /// Opens the first of the files that have a definition, and offers the others.
    async fn open_definition(
        &mut self,
        window: WindowId,
        name: &str,
        paths: &[PathBuf],
        root: &Path,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<Fact> {
        let local = |path: &Path| {
            let path = path.strip_prefix(root).unwrap_or(path);
            path.to_string_lossy().into_owned()
        };
        let path = &paths[0];
        let (shown, file) = (local(path), path.file_name().unwrap_or_default());
        let file = file.to_string_lossy();
        self.guide_land(window, Some(path), 1, 0, buffer, runtime)
            .await?;
        let Some(found) = self.exact_definition(self.buffer_manager.active_index(), name) else {
            // The file changed since the search.
            return Ok(Fact {
                told: Some(format!("No “{name}” in {file} any more")),
                ..refused(format!("No “{name}” in {shown} any more"))
            });
        };
        let line = found.line + 1;
        self.guide_land(window, None, line, found.column, buffer, runtime)
            .await?;
        self.remember_definition(&found);
        for other in paths.iter().skip(1).take(3) {
            let place = format!("{name} in {}", local(other));
            self.offer_guide_place(None, place.clone(), place);
        }
        Ok(Fact {
            told: Some(format!("Opened {file}, line {line}")),
            ..done(format!("Opened {shown}, line {line}"))
        })
    }

    /// Never a name that is only similar.
    fn exact_definition(&self, index: usize, name: &str) -> Option<NamedDefinition> {
        let found = self.definitions_in_buffer(index, name);
        found.into_iter().next().filter(|one| one.exact)
    }

    fn definitions_in_buffer(&self, index: usize, name: &str) -> Vec<NamedDefinition> {
        let file = &self.buffer_manager[index];
        self.buffer_language_id(file)
            .or_else(|| file.file_type())
            .and_then(|language| {
                crate::explore::definitions_named(
                    &self.highlighter.registry(),
                    &language,
                    &file.contents(),
                    name,
                )
            })
            .unwrap_or_default()
    }

    /// Moves the cursor in a window, after opening a file there if one is given, and
    /// remembers where the window was for undo.
    async fn guide_land(
        &mut self,
        window: WindowId,
        path: Option<&Path>,
        line: usize,
        column: usize,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        self.guide.request.so_far.off_file = false;
        self.focus_target(&FocusTarget::Window(window));
        let from = self.guide_spot();
        if let Some(path) = path {
            let path = path.to_string_lossy().into_owned();
            self.execute(&Action::OpenFile(path), buffer, runtime)
                .await?;
        } else {
            let text = self.current_buffer().get(line - 1).unwrap_or_default();
            let column = crate::unicode_utils::char_to_grapheme(&text, column);
            self.execute(&Action::MoveTo(column, line), buffer, runtime)
                .await?;
        }
        self.note_guide_jump(window, from);
        self.note_guide_windows();
        Ok(())
    }

    pub(super) fn guide_spot(&self) -> Spot {
        Spot {
            view: self.active_buffer_view(),
            text: self.current_buffer().contents_snapshot(),
            line: self.buffer_line(),
            #[cfg(feature = "helix")]
            selected: self.felix_active_selection().cloned(),
        }
    }

    pub(super) fn return_to_guide_spot(&mut self, spot: Spot) {
        let text = self.current_buffer().contents_snapshot();
        if self.current_buffer().id() != spot.view.id {
            return;
        }
        // Without a certain place, the cursor stays where it is.
        let Some(line) = line_after_changes(&spot.text, spot.line, &text) else {
            return;
        };
        self.restore_active_view(spot.view);
        if line != spot.line {
            let window = self.window_mut();
            window.vtop = line.saturating_sub(window.cy);
            window.cy = line - window.vtop;
            self.check_bounds();
        }
        #[cfg(feature = "helix")]
        if let Some(selected) = spot.selected.filter(|_| text == spot.text) {
            self.set_felix_active_selection(selected);
        }
    }

    fn guide_landed(&self, name: &str, count: usize) -> Fact {
        let at = self.buffer_line() + 1;
        let file = self
            .window_manager
            .active_stable_window_id()
            .map(|id| self.guide_window_name(id))
            .unwrap_or_default();
        let more = match count {
            1 => String::new(),
            count => format!(" (first of {count})"),
        };
        done(format!("{name}, line {at} of {file}{more}"))
    }

    fn offer_guide_place(&mut self, window: Option<WindowId>, topic: String, label: String) {
        let command = Command {
            id: GO_TO.into(),
            window: window.map(|id| id.0),
            cells: None,
            whole: false,
            side: None,
            topic: Some(topic),
        };
        self.offer_step(command, label);
    }
}

/// Where a line is after the text changed, if that is certain: everything up to it is as
/// before, or it is the only line with that text, then and now.
pub(super) fn line_after_changes(before: &Rope, line: usize, after: &Rope) -> Option<usize> {
    if before == after {
        return Some(line);
    }
    let end = before.line_to_char(before.len_lines().min(line + 1));
    if line + 1 < before.len_lines()
        && end <= after.len_chars()
        && before.slice(..end) == after.slice(..end)
    {
        return Some(line);
    }
    let text = before.get_line(line)?;
    let only = |rope: &Rope| {
        let mut same = rope.lines().enumerate().filter(|(_, one)| *one == text);
        let first = same.next().map(|(at, _)| at);
        first.filter(|_| same.next().is_none())
    };
    if text.chars().all(char::is_whitespace) {
        return None;
    }
    only(before)?;
    only(after)
}
