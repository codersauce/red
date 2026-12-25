//! Red adapter for document-window Felix sessions.

#[cfg(test)]
mod cm6;
mod macros;
mod native;
mod navigation;
mod prompt;
mod shell;

use super::*;
use crate::theme::SelectionForegroundPriority;
use anyhow::Context as _;
use felix_core::{History, HostAction, Range as FelixRange, Selections, Session};
use std::collections::HashMap;

const CLIPBOARD_SEPARATOR: &str = if cfg!(windows) { "\r\n" } else { "\n" };

fn felix_document_register_name(file: Option<&str>) -> String {
    let Some(file) = file else {
        return "[scratch]".into();
    };
    let path = std::path::Path::new(file);
    if let Some(relative) = std::env::current_dir()
        .ok()
        .and_then(|cwd| path.strip_prefix(cwd).ok())
    {
        return relative.to_string_lossy().into_owned();
    }
    if let Some(relative) = std::env::home_dir().and_then(|home| path.strip_prefix(home).ok()) {
        return std::path::Path::new("~")
            .join(relative)
            .to_string_lossy()
            .into_owned();
    }
    file.to_owned()
}

static NATIVE_KEYS: std::sync::LazyLock<crate::config::Keys> = std::sync::LazyLock::new(|| {
    let mut keys: crate::config::Keys = toml::from_str(include_str!("felix_bindings.toml"))
        .expect("invalid built-in Felix host bindings");
    let windows = keys.normal["Ctrl-w"].clone();
    let KeyAction::Nested(space) = keys.normal.get_mut(" ").unwrap() else {
        unreachable!("space is a prefix");
    };
    space.insert("w".into(), windows);
    keys
});

/// Helix typed commands that Felix runs instead of Red's command line.
pub(super) fn is_typed_command(name: &str) -> bool {
    matches!(
        name,
        "sort"
            | "goto"
            | "g"
            | "reflow"
            | "pipe"
            | "|"
            | "pipe-to"
            | "insert-output"
            | "append-output"
            | "earlier"
            | "ear"
            | "later"
            | "lat"
    )
}

pub(super) fn native_keys() -> &'static crate::config::Keys {
    &NATIVE_KEYS
}

#[derive(Clone, Copy)]
pub(super) enum Input<'a> {
    Key(&'a str),
    Replay(felix_core::ReplayStep<'a>),
    Bracketed(&'a str),
    ClipboardPaste(felix_core::Paste),
    ShellResult(felix_core::Shell, &'a [Option<String>]),
    Comment(felix_core::CommentMode),
    Sort { reverse: bool, insensitive: bool },
    ReplaceEach(&'a [String]),
    ClipboardReplace,
    ClipboardYank { primary: bool },
}

impl Input<'static> {
    fn clipboard_action(action: &Action) -> Option<Self> {
        Some(match action {
            Action::FelixClipboardBefore => Self::ClipboardPaste(felix_core::Paste::Before),
            Action::FelixClipboardAfter => Self::ClipboardPaste(felix_core::Paste::After),
            Action::FelixClipboardReplace => Self::ClipboardReplace,
            Action::FelixClipboardYank => Self::ClipboardYank { primary: false },
            Action::FelixClipboardYankPrimary => Self::ClipboardYank { primary: true },
            _ => return None,
        })
    }
}

pub(super) type Owner = (BufferId, WindowId, u64, u64);

#[derive(Default)]
struct FelixLanguageEdit {
    syntax_pairs: Option<crate::textobjects::FelixSyntax>,
    tab_width: usize,
    indents: Vec<(usize, usize)>,
    tokens: &'static [&'static str],
}

#[derive(Default)]
pub(super) struct FelixHost {
    definition_owners: HashMap<i64, Owner>,
    session: Session,
    native_prefix_owner: Option<Owner>,
    pub(super) preview: Option<CompletionPreview>,
    shell_job: Option<shell::ShellJob>,
    object_selections: HashMap<(BufferId, WindowId), (u64, Vec<Selections>)>,
    changed_files_job: Option<(i32, tokio::task::JoinHandle<()>)>,
    range_format_request: Option<(i64, Owner)>,
    highlight_request: Option<(i64, Owner)>,
    last_insert: felix_core::LastInsert,
    modified_docs: HashMap<WindowId, Vec<BufferId>>,
    accessed_docs: HashMap<WindowId, Vec<BufferId>>,
    modified_since_access: std::collections::HashSet<BufferId>,
    pub(super) recorder: felix_core::MacroRecorder,
    pub(super) playback: felix_core::MacroReplay,
    jumps: HashMap<WindowId, felix_core::Jumps<BufferId>>,
    indent: HashMap<BufferId, String>,
    selections: HashMap<(BufferId, WindowId), Selections>,
    generation: u64,
    // A Felix plan already specifies the active selections. Map other views and
    // jumps once against the committed text, using edits in application order.
    pending_rebase: Option<Vec<AppliedTextEdit>>,
    /// The document a window showed before a background edit temporarily
    /// selected another buffer. Cleared when the original view is restored.
    pub(super) edit_home: Option<BufferId>,
    registers: felix_core::Registers,
    pub(super) clipboard: Vec<String>,
    pub(super) primary_clipboard: Vec<String>,
    before: Option<Selections>,
    history: HashMap<(BufferId, String), (Selections, Selections)>,
    /// Document text when the current Insert session began or was checkpointed.
    insert_origin: Option<(BufferId, ropey::Rope)>,
}

/// Filter keys edit the live document. An accepted item belongs to the original request.
/// Keep inverse edits in application order so acceptance can restore that exact version.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct FilterSavepoint {
    pub(super) owner: Owner,
    text: ropey::Rope,
    selections: Selections,
    recipe: usize,
    inverse: Vec<(usize, usize, String)>,
}

pub(super) struct CompletionPreview {
    owner: Owner,
    pub(super) text: ropey::Rope,
    pub(super) tables: Option<markdown_tables::MarkdownTables>,
    pub(super) concealments: Option<display_layout::LineConcealments>,
    original: ropey::Rope,
    replacements: Vec<std::ops::Range<usize>>,
    replacement_len: usize,
    pub(super) carets: Vec<usize>,
    pub(super) primary: usize,
}

impl CompletionPreview {
    pub(super) fn projected_line(&self, line: usize) -> Option<usize> {
        let pos = self.original.try_line_to_char(line).ok()?;
        let mut mapped = pos;
        for range in &self.replacements {
            if pos <= range.start {
                break;
            }
            mapped -= range.len().min(pos - range.start);
            mapped += self.replacement_len;
            if pos < range.end {
                break;
            }
        }
        Some(self.text.char_to_line(mapped))
    }
}

fn felix_display_col(
    text: ropey::RopeSlice<'_>,
    offset: usize,
    tab_width: usize,
) -> (usize, usize) {
    let line = text.char_to_line(offset);
    let prefix: std::borrow::Cow<'_, str> = text.slice(text.line_to_char(line)..offset).into();
    (
        line,
        crate::config::EditingModel::Helix.source_width(&prefix, tab_width),
    )
}

/// Most logical lines occupy one Red buffer line. Ropey also indexes standalone
/// CR and Unicode separators, which Helix displays inside the logical line.
struct FelixVisualLines<'a> {
    editor: &'a Editor,
    text: ropey::RopeSlice<'a>,
    width: usize,
    tab_width: usize,
}

impl FelixVisualLines<'_> {
    fn segments(&self, line: std::ops::Range<usize>) -> Vec<display_layout::LineSegment> {
        let index = self.text.char_to_line(line.start);
        if self.text.char_to_line(line.end) == index {
            return self.editor.navigable_line_segments(index, self.width);
        }
        let contents = std::borrow::Cow::<str>::from(self.text.slice(line));
        let options = self
            .editor
            .break_indent_options_for_buffer_index(self.editor.buffer_manager.active_index());
        if self.editor.window().wrap {
            display_layout::wrap_line_segments(&contents, index, self.width, 0, options)
        } else {
            display_layout::nowrap_line_segment(&contents, index, usize::MAX, 0, &options)
        }
    }
}

impl felix_core::VisualLines for FelixVisualLines<'_> {
    fn position(&self, line: std::ops::Range<usize>, offset: usize) -> (usize, usize) {
        let prefix =
            std::borrow::Cow::<str>::from(self.text.slice(line.start..offset.min(line.end)));
        let col = self
            .editor
            .config
            .editing_model
            .source_width(&prefix, self.tab_width);
        let segments = self.segments(line);
        let row = segments
            .iter()
            .position(|s| s.contains_cursor_col(col))
            .unwrap_or(segments.len() - 1);
        (
            row,
            segments[row].screen_col_for_display_col(col, self.width),
        )
    }

    fn offset(&self, line: std::ops::Range<usize>, row: usize, column: usize) -> usize {
        let segments = self.segments(line.clone());
        let segment = &segments[row.min(segments.len() - 1)];
        let mapped = segment.display_col_for_screen_col(column);
        let col = if segment.projection.is_some() {
            mapped
        } else if segment.last_segment {
            mapped.min(segment.end_col)
        } else if segment.has_hidden_columns() {
            mapped.min(segment.last_visible_source_col())
        } else {
            mapped.min(segment.end_col.saturating_sub(1))
        };
        let source = std::borrow::Cow::<str>::from(self.text.slice(line.clone()));
        let grapheme =
            self.editor
                .config
                .editing_model
                .source_grapheme(&source, col, self.tab_width);
        let byte = source
            .grapheme_indices(true)
            .nth(grapheme)
            .map_or(source.len(), |(byte, _)| byte);
        line.start + self.text.slice(line).byte_to_char(byte)
    }
}

/// Selection captured before a host jump. `Ctrl-o` reads this view's list.
pub(super) struct FelixJumpOrigin {
    doc: BufferId,
    view: WindowId,
    selection: Selections,
}

impl Editor {
    /// Build a future only for Felix actions. Keeping its construction here keeps
    /// recursive Vim block replay within the standard 2 MiB input-thread stack.
    #[inline(never)]
    pub(super) fn felix_document_action<'a>(
        &'a mut self,
        action: &'a Action,
        buffer: &'a mut RenderBuffer,
        runtime: &'a mut Runtime,
    ) -> Option<BoxFuture<'a, anyhow::Result<bool>>> {
        match action {
            Action::FelixInput { key, owner } => Some(Box::pin(async move {
                self.execute_felix(Input::Key(key), *owner, buffer, runtime)
                    .await?;
                Ok(false)
            })),
            Action::FelixCompletionKey {
                item,
                key,
                owner,
                resolve,
            } => Some(Box::pin(async move {
                if self.felix_owner() != Some(*owner) {
                    return Ok(false);
                }
                if *resolve
                    && self
                        .resolve_completion_item(item, None, Some((*owner, *key)))
                        .await?
                {
                    self.close_completion_popup();
                    self.completion_snapshot = None;
                } else {
                    self.apply_completion(item, None, buffer, runtime).await?;
                    if self.is_insert()
                        && self
                            .felix_owner()
                            .is_some_and(|now| (now.0, now.1) == (owner.0, owner.1))
                    {
                        if let Some(action) = self.felix_input_action(key) {
                            let quit = Box::pin(self.handle_key_action(
                                &Event::Key(*key),
                                &action,
                                buffer,
                                runtime,
                            ))
                            .await?;
                            return Ok(quit);
                        }
                    }
                }
                self.render(buffer)?;
                Ok(false)
            })),
            Action::FelixPreviewCompletion => Some(Box::pin(async move {
                self.refresh_felix_preview();
                self.render(buffer)?;
                Ok(false)
            })),
            Action::FelixFormatRange
            | Action::FelixChangedFiles
            | Action::FelixSymbolHighlights
            | Action::FelixToggleComments
            | Action::FelixLineComments
            | Action::FelixBlockComments => Some(Box::pin(async move {
                if let Err(error) = self
                    .felix_native_document_command(action, buffer, runtime)
                    .await
                {
                    self.set_legacy_message(Some(error.to_string()));
                }
                self.render(buffer)?;
                Ok(false)
            })),
            Action::FelixDocumentDiagnostics => Some(Box::pin(async move {
                self.open_document_diagnostics_picker();
                self.render(buffer)?;
                Ok(false)
            })),
            Action::FelixTransposeWindow => Some(Box::pin(async move {
                self.update_window_layout(crate::window::WindowManager::transpose_active_split);
                self.render(buffer)?;
                Ok(false)
            })),
            Action::FelixSplitAtFile(vertical) => Some(Box::pin(async move {
                self.split_felix_file(*vertical, buffer, runtime).await?;
                Ok(false)
            })),
            Action::FelixSwapWindow(direction) => Some(Box::pin(async move {
                self.update_window_layout(|windows| windows.swap_adjacent(*direction));
                self.render(buffer)?;
                Ok(false)
            })),
            Action::FelixPaste { text, owner } => Some(Box::pin(async move {
                self.execute_felix(Input::Bracketed(text), *owner, buffer, runtime)
                    .await?;
                Ok(false)
            })),
            Action::FelixTypedCommand(name, args) => Some(Box::pin(async move {
                if let Err(error) = self
                    .execute_felix_typed_command(name, args, buffer, runtime)
                    .await
                {
                    self.set_legacy_message(Some(error));
                }
                self.render(buffer)?;
                Ok(false)
            })),
            Action::FelixCopyBetweenRegisters => Some(Box::pin(async move {
                if let Some(owner) = self.felix_owner() {
                    self.execute_felix(
                        Input::Key("<copy-between-registers>"),
                        owner,
                        buffer,
                        runtime,
                    )
                    .await?;
                }
                Ok(false)
            })),
            Action::FelixClipboardBefore
            | Action::FelixClipboardAfter
            | Action::FelixClipboardYank
            | Action::FelixClipboardYankPrimary
            | Action::FelixClipboardReplace => Some(Box::pin(async move {
                self.execute_felix_clipboard(action, buffer, runtime)
                    .await?;
                Ok(false)
            })),
            _ => None,
        }
    }

    pub(super) fn felix_active_selection(&self) -> Option<&Selections> {
        let (doc, view, _, _) = self.felix_owner()?;
        self.felix.selections.get(&(doc, view))
    }

    pub(super) fn set_felix_active_selection(&mut self, state: Selections) {
        if let Some((doc, view, _, _)) = self.felix_owner() {
            self.place_felix_cursor(&state);
            self.felix.selections.insert((doc, view), state);
        }
    }

    /// Run a Helix typed command from the command line.
    async fn execute_felix_typed_command(
        &mut self,
        name: &str,
        args: &str,
        frame: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> Result<(), String> {
        let owner = self
            .felix_owner()
            .ok_or("Typed command requires a document window")?;
        let run = |result: anyhow::Result<()>| result.map_err(|error| error.to_string());
        match name {
            "sort" => {
                let (mut reverse, mut insensitive) = (false, false);
                for flag in args.split_whitespace() {
                    let seen = match flag {
                        "-r" | "--reverse" => &mut reverse,
                        "-i" | "--insensitive" => &mut insensitive,
                        _ => return Err(format!("unrecognized flag '{flag}'")),
                    };
                    if *seen {
                        return Err(format!("flag '{flag}' specified more than once"));
                    }
                    *seen = true;
                }
                let input = Input::Sort {
                    reverse,
                    insensitive,
                };
                run(self.execute_felix(input, owner, frame, runtime).await)
            }
            "reflow" => {
                let width = match args.split_whitespace().collect::<Vec<_>>()[..] {
                    [] => self.comment_text_width(),
                    [width] => width.parse::<usize>().map_err(|error| error.to_string())?,
                    _ => return Err("reflow takes at most one argument".into()),
                };
                let rope = self.current_buffer().contents_snapshot();
                let selections = self
                    .felix_active_selection()
                    .cloned()
                    .ok_or("Typed command requires a document window")?;
                let options = textwrap::Options::new(width)
                    .word_splitter(textwrap::WordSplitter::NoHyphenation)
                    .word_separator(textwrap::WordSeparator::AsciiSpace);
                let fragments: Vec<String> = selections
                    .ranges()
                    .iter()
                    .map(|r| {
                        let fragment = rope.slice(r.start()..r.end()).to_string();
                        textwrap::refill(&fragment, options.clone())
                    })
                    .collect();
                run(self
                    .execute_felix(Input::ReplaceEach(&fragments), owner, frame, runtime)
                    .await)
            }
            "pipe" | "|" | "pipe-to" | "insert-output" | "append-output" => {
                if args.is_empty() {
                    return Err(format!("{name} requires a shell command"));
                }
                let kind = match name {
                    "pipe-to" => felix_core::Shell::PipeTo,
                    "insert-output" => felix_core::Shell::Insert,
                    "append-output" => felix_core::Shell::Append,
                    _ => felix_core::Shell::Pipe,
                };
                let selections = self
                    .felix_active_selection()
                    .cloned()
                    .ok_or("Typed command requires a document window")?;
                self.start_felix_shell(kind, args.into(), &selections)
            }
            "goto" | "g" => {
                let line = args
                    .parse::<usize>()
                    .map_err(|_| format!("{name} requires a line number"))?;
                if line > 0 {
                    // Capture the origin before centering moves the cursor.
                    // A missing selection falls back to that cursor.
                    let origin = self.felix_jump_origin();
                    // Center the destination as Red's own line jumps do.
                    self.position_at_line(line, GoToLinePosition::Center);
                    self.felix_goto_line(line, origin);
                }
                Ok(())
            }
            "earlier" | "ear" | "later" | "lat" => {
                let steps = match args {
                    "" => 1,
                    steps => steps
                        .parse::<usize>()
                        .map_err(|_| format!("{name} only accepts a number of steps"))?,
                };
                let key = if name.starts_with('e') {
                    "<a-u>"
                } else {
                    "<a-U>"
                };
                for _ in 0..steps {
                    run(self
                        .execute_felix(Input::Key(key), owner, frame, runtime)
                        .await)?;
                }
                Ok(())
            }
            _ => Err(format!("Unknown typed command '{name}'")),
        }
    }

    /// Push the current Helix selection so `Ctrl-o` can return to it.
    pub(super) fn felix_save_jump(&mut self) {
        let Some(origin) = self.felix_jump_origin() else {
            return;
        };
        self.felix_push_jump(origin);
    }

    /// Origin for an editor action, taken before that action moves the cursor.
    pub(super) fn felix_jump_origin(&self) -> Option<FelixJumpOrigin> {
        if let Some(stored) = self.felix_stored_jump() {
            return Some(stored);
        }
        if self.config.editing_model != crate::config::EditingModel::Helix {
            return None;
        }
        let (doc, view, _, _) = self.felix_owner()?;
        Some(FelixJumpOrigin {
            doc,
            view,
            selection: self.felix_selection_at_cursor(),
        })
    }

    /// Actions whose successful move should join the Helix jumplist.
    ///
    /// LSP, picker, link, buffer-cycle, and command jumps land here. The inner
    /// positioning move of `OpenLocation` and `MoveToFilePos` runs with history
    /// tracking off, so only the outer jump is recorded.
    pub(super) fn felix_action_records_jump(action: &Action) -> bool {
        matches!(
            action,
            Action::MoveTo(_, _)
                | Action::MoveToFilePos(_, _, _)
                | Action::GoToLine(_)
                | Action::OpenLocation(_, _)
                | Action::OpenFile(_)
                | Action::OpenBuffer(_)
                | Action::OpenBufferById(_)
                | Action::FollowLink
                | Action::NextBuffer
                | Action::PreviousBuffer
                | Action::AlternateBuffer
        )
    }

    /// Record `origin` on the window that actually moved.
    ///
    /// A split leaves the origin window where it was. Pushing there would make
    /// `Ctrl-o` in that window jump to a place the user never left. The new
    /// window gets the origin instead.
    pub(super) fn felix_save_recorded_jump(&mut self, origin: Option<FelixJumpOrigin>) {
        let Some(origin) = origin else {
            return;
        };
        let Some((doc, view, _, _)) = self.felix_owner() else {
            return;
        };
        let current = self
            .felix
            .selections
            .get(&(doc, view))
            .cloned()
            .unwrap_or_else(|| self.felix_selection_at_cursor());
        // A host jump collapses the selection to the cursor, so compare cursors:
        // a jump that leaves the cursor in place is not a move.
        let moved = doc != origin.doc || {
            let rope = self.current_buffer().contents_snapshot();
            let text = rope.slice(..);
            current.primary().cursor(text) != origin.selection.primary().cursor(text)
        };
        if !moved {
            return;
        }
        if view == origin.view {
            self.felix_push_jump(origin);
            return;
        }
        self.felix
            .jumps
            .entry(view)
            .or_default()
            .save(origin.doc, &origin.selection);
    }

    fn felix_stored_jump(&self) -> Option<FelixJumpOrigin> {
        if self.config.editing_model != crate::config::EditingModel::Helix {
            return None;
        }
        let (doc, view, _, _) = self.felix_owner()?;
        Some(FelixJumpOrigin {
            doc,
            view,
            selection: self.felix.selections.get(&(doc, view))?.clone(),
        })
    }

    fn felix_push_jump(&mut self, origin: FelixJumpOrigin) {
        self.felix
            .jumps
            .entry(origin.view)
            .or_default()
            .save(origin.doc, &origin.selection);
    }

    /// Helix's `:goto` and `:N`: save a jump, then move every selection to the
    /// start of `line` (1-based), never past the last line with content.
    ///
    /// `origin` is captured before the viewport moves. It uses the cursor when
    /// the view has no selection yet.
    pub(super) fn felix_goto_line(&mut self, line: usize, origin: Option<FelixJumpOrigin>) {
        if let Some(origin) = origin {
            self.felix_push_jump(origin);
        }
        let rope = self.current_buffer().contents_snapshot();
        let text = rope.slice(..);
        let last = text.len_lines() - 1;
        let max_line = if text.line(last).len_chars() == 0 {
            last.saturating_sub(1)
        } else {
            last
        };
        let pos = text.line_to_char(line.saturating_sub(1).min(max_line));
        self.set_felix_active_selection(Selections::single(text, FelixRange::at(text, pos)));
        self.snippet_session = None;
        self.felix.session.cancel_pending();
        self.felix.generation = self.felix.generation.wrapping_add(1);
    }

    /// A host jump already positioned the viewport. Start the next Felix edit
    /// at that destination without applying a second scroll operation.
    pub(super) fn sync_felix_host_jump(&mut self) {
        if self.config.editing_model != crate::config::EditingModel::Helix {
            return;
        }
        let Some((doc, view, _, _)) = self.felix_owner() else {
            return;
        };
        let state = self.felix_selection_at_cursor();
        self.felix.selections.insert((doc, view), state);
        self.snippet_session = None;
        self.felix.session.cancel_pending();
        self.felix.generation = self.felix.generation.wrapping_add(1);
    }

    /// Scrolling moves the cursor only when it would leave the viewport margin. Like a page
    /// motion, it then takes the primary selection along, so the cursor on screen is always
    /// the one that the next key edits.
    pub(super) fn felix_follow_scroll(&mut self) {
        if self.config.editing_model != crate::config::EditingModel::Helix {
            return;
        }
        self.check_bounds();
        let Some((doc, view, _, _)) = self.felix_owner() else {
            return;
        };
        let Some(selections) = self.felix.selections.get(&(doc, view)) else {
            return;
        };
        let buffer = self.current_buffer();
        let head = buffer.position_to_char_idx(self.cursor_text_position());
        let rope = buffer.contents_snapshot();
        let text = rope.slice(..);
        if selections.primary().cursor(text) == head {
            return;
        }
        let extend = self.felix.session.mode == felix_core::Mode::Select;
        let mut ranges = selections.ranges().to_vec();
        ranges[selections.primary_index()] = selections.primary().move_to(text, head, extend);
        let Some(next) = Selections::new(text, ranges, selections.primary_index()) else {
            return;
        };
        self.felix.selections.insert((doc, view), next);
        self.felix.generation = self.felix.generation.wrapping_add(1);
    }

    fn felix_selection_at_cursor(&self) -> Selections {
        let buffer = self.current_buffer();
        let pos = buffer.position_to_char_idx(self.cursor_text_position());
        let rope = buffer.contents_snapshot();
        let text = rope.slice(..);
        Selections::single(text, FelixRange::at(text, pos))
    }

    pub(super) fn restore_felix_view(&mut self) {
        self.snippet_session = None;
        let state = self
            .felix_active_selection()
            .cloned()
            .unwrap_or_else(|| self.felix_selection_at_cursor());
        self.set_felix_active_selection(state);
        self.felix.generation = self.felix.generation.wrapping_add(1);
        self.felix.session.cancel_pending();
    }

    pub(super) fn felix_prune_views(&mut self) {
        self.felix
            .shell_job
            .take_if(|job| self.window_manager.window(job.owner.1).is_none());
        self.felix
            .accessed_docs
            .retain(|view, _| self.window_manager.window(*view).is_some());
        self.felix
            .modified_since_access
            .retain(|doc| self.buffer_manager.iter().any(|b| b.id() == *doc));
        self.felix
            .modified_docs
            .retain(|view, _| self.window_manager.window(*view).is_some());
        self.felix
            .object_selections
            .retain(|(_, view), _| self.window_manager.window(*view).is_some());
        self.felix
            .selections
            .retain(|(_, view), _| self.window_manager.window(*view).is_some());
        self.felix
            .jumps
            .retain(|view, _| self.window_manager.window(*view).is_some());
    }

    pub(super) fn felix_forget_document(&mut self, doc: BufferId) {
        self.felix.shell_job.take_if(|job| job.owner.0 == doc);
        self.felix.object_selections.retain(|(id, _), _| *id != doc);
        self.felix.indent.remove(&doc);
        for jumps in self.felix.jumps.values_mut() {
            jumps.forget(doc);
        }
        self.felix.selections.retain(|(id, _), _| *id != doc);
        self.felix.history.retain(|(id, _), _| *id != doc);
    }

    pub(super) fn felix_pointer(&mut self, point: Point, add: bool, drag: bool) {
        let Some((doc, view, _, _)) = self.felix_owner() else {
            return;
        };
        let buffer = self.current_buffer();
        let pos = buffer.position_to_char_idx(TextPosition::new(
            point.y,
            self.grapheme_to_char_on_line(point.x, point.y),
        ));
        let rope = buffer.contents_snapshot();
        let text = rope.slice(..);
        let initial = self
            .felix
            .selections
            .get(&(doc, view))
            .cloned()
            .unwrap_or_else(|| Selections::single(text, FelixRange::at(text, pos)));
        let next = initial.pointer(
            text,
            pos,
            self.felix.session.mode == felix_core::Mode::Select,
            add,
            drag,
        );
        self.snippet_session = None;
        self.place_felix_cursor(&next);
        self.felix.selections.insert((doc, view), next);
        self.felix.session.cancel_pending();
        self.felix.generation = self.felix.generation.wrapping_add(1);
    }

    pub(super) fn rebase_felix_views(&mut self, edits: &[AppliedTextEdit]) {
        if let Some(pending) = &mut self.felix.pending_rebase {
            pending.extend_from_slice(edits);
            return;
        }
        let buffer = self.current_buffer();
        let id = buffer.id();
        let snapshot = buffer.contents_snapshot();
        let text = snapshot.slice(..);
        let changes = edits
            .iter()
            .map(|e| (e.start_char, e.end_char, e.new_char_len));
        for ((doc, _), selections) in &mut self.felix.selections {
            if *doc == id {
                *selections = selections.rebase(text, changes.clone());
            }
        }
        for jumps in self.felix.jumps.values_mut() {
            jumps.rebase(id, text, changes.clone());
        }
        // Workspace edits can temporarily show another buffer in the window.
        // Only an edit to the document the user is viewing restarts Felix input.
        if self.felix.edit_home.is_none_or(|home| home == id)
            && self
                .window_manager
                .active_window()
                .is_some_and(|window| window.buffer_index == self.buffer_manager.active_index())
        {
            self.felix.generation = self.felix.generation.wrapping_add(1);
            self.felix.session.cancel_pending();
        }
    }

    /// Keep selections on unchanged characters inside a rewritten line. Pure
    /// insertions and deletions can go directly through the shared transaction.
    pub(super) fn replace_felix_hunks(&mut self, hunks: &[crate::editing::LineHunk]) {
        let before = self.current_buffer().contents_snapshot();
        for hunk in hunks.iter().rev() {
            let start = hunk.old_chars.start;
            let old = before.slice(hunk.old_chars.clone());
            let apply = |editor: &mut Self, from, to, replacement: &str| {
                let doc = editor.current_buffer();
                let range =
                    TextRange::new(doc.char_idx_to_position(from), doc.char_idx_to_position(to));
                editor.replace_range(range, replacement);
            };
            if old.len_chars() == 0
                || hunk.new_text.is_empty()
                || hunk.old_lines.len() + hunk.new_lines.len() > 200
            {
                apply(self, start, hunk.old_chars.end, &hunk.new_text);
                continue;
            }
            let old = old.to_string();
            let diff = similar::TextDiff::configure()
                .timeout(std::time::Duration::from_millis(250))
                .diff_chars(old.as_str(), hunk.new_text.as_str());
            for (range, new) in crate::diff_ranges::changed_ranges(diff.ops())
                .into_iter()
                .rev()
            {
                let insert = diff.new_slices()[new].concat();
                apply(self, start + range.start, start + range.end, &insert);
            }
        }
        if self
            .window_manager
            .active_window()
            .is_some_and(|w| w.buffer_index == self.buffer_manager.active_index())
        {
            self.sync_felix_cursor();
        }
    }

    pub(super) fn sync_felix_cursor(&mut self) {
        if let Some(selection) = self.felix_active_selection().cloned() {
            self.place_felix_cursor(&selection);
        }
    }

    pub(super) fn restore_felix_history(&mut self, transaction: Option<&str>, undo: bool) {
        let Some((doc, view, _, _)) = self.felix_owner() else {
            return;
        };
        let recorded = transaction
            .and_then(|key| self.felix.history.get(&(doc, key.to_owned())))
            .map(|(before, after)| if undo { before } else { after });
        let state = recorded
            .or_else(|| self.felix.selections.get(&(doc, view)))
            .cloned();
        if let Some(state) = state {
            self.set_felix_active_selection(state);
        }
    }

    pub(super) fn felix_owner(&self) -> Option<Owner> {
        Some((
            self.current_buffer().id(),
            self.window_manager.active_stable_window_id()?,
            self.current_buffer().revision(),
            self.felix.generation,
        ))
    }

    fn projected_felix_completion(&self) -> Option<CompletionPreview> {
        let item = self.current_dialog.as_ref()?.selected_completion()?;
        let snapshot = self.completion_snapshot.as_ref()?;
        if !self.completion_snapshot_is_current(snapshot) {
            return None;
        }
        let edit = self.completion_main_edit(item, Some(snapshot))?;
        let buffer = self.current_buffer();
        let (mut text, selections) = match snapshot.felix_filter.as_deref() {
            Some(savepoint) => (savepoint.text.clone(), &savepoint.selections),
            None => (buffer.contents_snapshot(), self.felix_active_selection()?),
        };
        let offset = |position: LspPosition| {
            let line = text.get_line(position.line)?;
            let ch = line.try_utf16_cu_to_char(position.character).ok()?;
            (line.char_to_utf16_cu(ch) == position.character
                && (ch == 0 || !matches!(line.char(ch - 1), '\r' | '\n')))
            .then(|| text.line_to_char(position.line) + ch)
        };
        let (start, end) = (offset(edit.range.start)?, offset(edit.range.end)?);
        if start > end {
            return None;
        }
        let (ranges, state) = selections.completion_ranges(text.slice(..), start..end);
        let parsed = matches!(item.insert_text_format, Some(InsertTextFormat::Snippet))
            .then(|| snippet::parse_felix_snippet(&edit.new_text));
        let value = parsed
            .as_ref()
            .map_or(edit.new_text.as_str(), |s| s.text.as_str());
        let length = value.chars().count();
        let cursor = parsed
            .as_ref()
            .and_then(|s| {
                s.placeholders
                    .first()
                    .map(|p| p.end.saturating_sub(1).max(p.start))
                    .or(s.final_cursor)
            })
            .unwrap_or(length);
        let mut removed = 0;
        let mut carets = Vec::with_capacity(ranges.len());
        for (index, range) in ranges.iter().enumerate() {
            carets.push(range.start - removed + index * length + cursor);
            removed += range.len();
        }
        let original = text.clone();
        for range in ranges.iter().rev() {
            let at = range.start;
            text.remove(range.clone());
            text.insert(at, value);
        }
        let windows = self.window_manager.windows();
        let same_document = |window: &&crate::window::Window| {
            self.buffer_manager[window.buffer_index].id() == buffer.id()
        };
        let tables = windows
            .iter()
            .copied()
            .filter(same_document)
            .any(|w| self.markdown_tables_enabled(w));
        let conceal = windows
            .iter()
            .copied()
            .filter(same_document)
            .any(|w| self.markdown_conceal_enabled(w));
        let extended_marks = windows
            .iter()
            .copied()
            .filter(same_document)
            .any(|w| self.markdown_extended_marks_enabled(w));
        let markdown = ((tables || conceal)
            && text.len_bytes() <= markdown_tables::MAX_TABLE_DOCUMENT_BYTES)
            .then(|| text.to_string());
        Some(CompletionPreview {
            tables: markdown
                .as_deref()
                .filter(|_| tables)
                .map(markdown_tables::MarkdownTables::parse),
            concealments: markdown
                .as_deref()
                .filter(|_| conceal)
                .map(|source| markdown_conceal::conceal_preview(source, extended_marks)),
            owner: self.felix_owner()?,
            text,
            original,
            replacements: ranges,
            replacement_len: length,
            carets,
            primary: state.primary_index(),
        })
    }

    pub(super) fn refresh_felix_preview(&mut self) {
        self.felix.preview = self.projected_felix_completion();
    }

    pub(super) fn felix_preview(
        &self,
        window: &crate::window::Window,
    ) -> Option<&CompletionPreview> {
        let preview = self.felix.preview.as_ref()?;
        (self.buffer_manager[window.buffer_index].id() == preview.owner.0
            && self.felix_owner() == Some(preview.owner)
            && self
                .current_dialog
                .as_ref()?
                .selected_completion()
                .is_some())
        .then_some(preview)
    }

    pub(super) fn felix_completion_key(&self, event: &Event) -> Option<KeyAction> {
        let Event::Key(key) = event else { return None };
        if self.config.editing_model != crate::config::EditingModel::Helix
            || !self.is_insert()
            || self.panel_manager.focused_panel_id().is_some()
            || !self.current_dialog.as_ref()?.accepts_completion_updates()
        {
            return None;
        }
        let selected = self.current_dialog.as_ref()?.selected_completion();
        if self
            .felix
            .preview
            .as_ref()
            .is_some_and(|p| Some(p.owner) != self.felix_owner())
        {
            return Some(KeyAction::Single(Action::CloseDialog));
        }
        match (key.code, key.modifiers) {
            (KeyCode::Char('c'), KeyModifiers::CONTROL) => {
                Some(KeyAction::Single(Action::CloseDialog))
            }
            (KeyCode::Up | KeyCode::Down | KeyCode::Tab | KeyCode::BackTab, _)
            | (KeyCode::Char('n' | 'p'), KeyModifiers::CONTROL) => None,
            (KeyCode::Enter, KeyModifiers::NONE) if selected.is_some() => None,
            (KeyCode::Esc | KeyCode::Enter, KeyModifiers::NONE) if selected.is_none() => {
                Some(KeyAction::Multiple(vec![
                    Action::CloseDialog,
                    Action::FelixInput {
                        key: if key.code == KeyCode::Esc {
                            "<esc>"
                        } else {
                            "<enter>"
                        }
                        .into(),
                        owner: self.felix_owner()?,
                    },
                ]))
            }
            _ => Some(KeyAction::Single(Action::FelixCompletionKey {
                item: Box::new(selected?.clone()),
                key: *key,
                owner: self.felix_owner()?,
                resolve: true,
            })),
        }
    }

    async fn write_felix_clipboard(
        &mut self,
        name: char,
        values: Vec<String>,
    ) -> Result<(), String> {
        if !self.config.clipboard.enabled {
            return Err("Clipboard is disabled".into());
        }
        self.clipboard_source_panel = None;
        if name == '*' {
            self.clipboard
                .copy_primary(&values.join(CLIPBOARD_SEPARATOR), &mut self.stdout)
                .await
                .map_err(|err| format!("Primary clipboard write failed: {err}"))?;
            self.felix.primary_clipboard = values;
            return Ok(());
        }
        self.clipboard
            .copy_system_for_edit(&values.join(CLIPBOARD_SEPARATOR), &mut self.stdout)
            .await
            .map_err(|err| format!("Clipboard write failed: {err}"))?;
        self.felix.clipboard = values;
        Ok(())
    }

    async fn read_felix_clipboard(&mut self, name: char) -> Result<Option<Vec<String>>, String> {
        if !self.config.clipboard.enabled {
            return Err("Clipboard is disabled".into());
        }
        let (value, saved, write_only) = if name == '*' {
            let write_only =
                self.clipboard.primary_selection() == crate::clipboard::PrimarySelection::WriteOnly;
            (
                self.clipboard.read_primary().await,
                &self.felix.primary_clipboard,
                write_only,
            )
        } else {
            (
                self.clipboard.read_text().await,
                &self.felix.clipboard,
                self.clipboard.uses_saved_yank(),
            )
        };
        let value = value.map_err(|err| format!("Clipboard read failed: {err}"))?;
        Ok(match value {
            Some(external) if saved.is_empty() || saved.join(CLIPBOARD_SEPARATOR) != external => {
                Some(vec![external])
            }
            Some(_) => Some(saved.clone()),
            None if write_only && !saved.is_empty() => Some(saved.clone()),
            None => None,
        })
    }

    async fn push_felix_clipboard_query(
        &mut self,
        name: char,
        query: String,
    ) -> Result<(), String> {
        // A search must never prepend its history to text another application copied.
        let current = self.read_felix_clipboard(name).await?.unwrap_or_default();
        let saved = if name == '*' {
            &self.felix.primary_clipboard
        } else {
            &self.felix.clipboard
        };
        if current.join(CLIPBOARD_SEPARATOR) != saved.join(CLIPBOARD_SEPARATOR) {
            return Err(format!(
                "Failed to push to register {name}: clipboard does not match register contents"
            ));
        }
        let values = std::iter::once(query)
            .chain(saved.iter().cloned())
            .collect();
        self.write_felix_clipboard(name, values).await
    }

    pub(super) async fn execute_felix_clipboard(
        &mut self,
        action: &Action,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        let (Some(input), Some(owner)) = (Input::clipboard_action(action), self.felix_owner())
        else {
            return Ok(());
        };
        // Space clipboard bindings always target the system clipboard.
        self.felix.session.clear_selected_register();
        let result = self.execute_felix(input, owner, buffer, runtime).await;
        // A failed or empty clipboard operation also ends its key sequence.
        self.felix.session.cancel_pending();
        result
    }

    pub(super) fn cancel_unfocused_felix_input(&mut self) {
        if !self.felix.session.awaiting_input()
            && self.felix.session.count().is_none()
            && self.felix.session.selected_register().is_none()
        {
            return;
        }
        if self.current_dialog.is_none()
            && self.panel_manager.focused_panel_id().is_none()
            && !self.workspace_manager.is_active()
        {
            return;
        }
        if let Some((selections, top)) = self.felix.session.leave_document_input() {
            let text = self.current_buffer().contents_snapshot();
            let (line, col) = felix_display_col(
                text.slice(..),
                top.min(text.len_chars()),
                self.indentation().tab_width,
            );
            self.window_mut().vtop = line;
            self.window_mut().skipcol = if self.window().wrap { col } else { 0 };
            self.set_felix_active_selection(selections);
        }
    }

    /// Route the tail of a Red-owned document binding without starting a Vim count.
    pub(super) fn felix_native_prefix_event(&mut self, event: &Event) -> Option<KeyAction> {
        let owner = self.felix.native_prefix_owner?;
        let same_document = self.felix_owner() == Some(owner)
            && self.current_dialog.is_none()
            && self.panel_manager.focused_panel_id().is_none()
            && !self.workspace_manager.is_active();
        let pointer_press =
            matches!(event, Event::Mouse(mouse) if matches!(mouse.kind, MouseEventKind::Down(_)));
        if !same_document || pointer_press || self.waiting_key_action.is_none() {
            self.felix.native_prefix_owner = None;
            self.felix.session.cancel_pending();
            self.waiting_key_action = None;
            self.waiting_command = None;
            self.clear_keymap_hints();
            return None;
        }
        if matches!(event, Event::Paste(_)) {
            // The document paste consumes the count and dismisses the shared keymap.
            self.felix.native_prefix_owner = None;
            return None;
        }
        let Event::Key(key) = event else { return None };
        let name = Self::key_string_for_event(event);
        let Some(KeyAction::Nested(bindings)) = &self.waiting_key_action else {
            return None;
        };
        let binding = name.as_ref().and_then(|name| bindings.get(name));
        if (binding.is_none() || self.felix.session.count().is_some())
            && key.modifiers.is_empty()
            && matches!(key.code, KeyCode::Char(ch) if self.felix.session.push_count_digit(ch))
        {
            return Some(KeyAction::None);
        }
        let action = binding.cloned().unwrap_or(KeyAction::None);
        self.waiting_key_action = None;
        self.waiting_command = None;
        if !matches!(action, KeyAction::Nested(_)) {
            self.clear_keymap_hints();
            self.felix.native_prefix_owner = None;
            // Clipboard plans need the count while producing their edits.
            if !matches!(&action, KeyAction::Single(leaf) if Input::clipboard_action(leaf).is_some())
            {
                self.felix.session.cancel_pending();
            }
        }
        Some(action)
    }

    pub(super) fn felix_input_action(&mut self, key: &KeyEvent) -> Option<KeyAction> {
        if !self.felix.session.awaiting_input() {
            let bindings = if self.felix.session.mode == felix_core::Mode::Insert {
                &NATIVE_KEYS.insert
            } else {
                &NATIVE_KEYS.normal
            };
            let name = Self::key_string_for_event(&Event::Key(*key))?;
            let lookup = if name == "Space" { " " } else { &name };
            if let Some(action) = bindings.get(lookup) {
                if matches!(action, KeyAction::Nested(_)) {
                    self.felix.native_prefix_owner = self.felix_owner();
                } else {
                    self.felix.session.cancel_pending();
                }
                return Some(action.clone());
            }
        }
        let token = match key.code {
            KeyCode::Char(ch)
                if key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                let prefix = if key.modifiers.contains(KeyModifiers::CONTROL) {
                    "c"
                } else {
                    "a"
                };
                format!("<{prefix}-{ch}>")
            }
            KeyCode::Char(ch) => ch.to_string(),
            KeyCode::Esc => "<esc>".into(),
            KeyCode::Enter => "<enter>".into(),
            KeyCode::Tab if key.modifiers == KeyModifiers::SHIFT => "<backtab>".into(),
            code if key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                let prefix = match (
                    key.modifiers.contains(KeyModifiers::CONTROL),
                    key.modifiers.contains(KeyModifiers::ALT),
                ) {
                    (true, true) => "c-a",
                    (true, false) => "c",
                    _ => "a",
                };
                let shift = if key.modifiers.contains(KeyModifiers::SHIFT) {
                    "-s"
                } else {
                    ""
                };
                format!("<{prefix}{shift}-{code:?}>").to_lowercase()
            }
            KeyCode::Backspace if key.modifiers == KeyModifiers::SHIFT => "<s-backspace>".into(),
            KeyCode::Backspace => "<backspace>".into(),
            KeyCode::Left => "<left>".into(),
            KeyCode::Right => "<right>".into(),
            _ => format!("<{:?}>", key.code).to_lowercase(),
        };
        Some(KeyAction::Single(Action::FelixInput {
            key: token,
            owner: self.felix_owner()?,
        }))
    }

    pub(super) fn felix_code_action_range(&self) -> Option<crate::lsp::Range> {
        if self.config.editing_model != crate::config::EditingModel::Helix {
            return None;
        }
        let (doc, view, _, _) = self.felix_owner()?;
        let buf = self.current_buffer();
        let text = buf.contents_snapshot();
        let range = self.felix.selections.get(&(doc, view)).map_or_else(
            || {
                FelixRange::at(
                    text.slice(..),
                    buf.position_to_char_idx(self.cursor_text_position()),
                )
            },
            Selections::primary,
        );
        let pos = |offset| buf.position_to_lsp(buf.char_idx_to_position(offset));
        Some(crate::lsp::Range {
            start: pos(range.start()),
            end: pos(range.end()),
        })
    }

    fn place_felix_cursor(&mut self, selections: &Selections) {
        let buffer = self.current_buffer();
        let text = buffer.contents_snapshot();
        let offset = selections.primary().cursor(text.slice(..));
        let pos = buffer.char_idx_to_position(offset);
        self.move_to_insert_text_position(pos);
    }

    /// Evaluate Red's indentation queries on the text with every proposed break in place.
    /// The syntax cache checks its source as well as its revision. The document and its
    /// undo history are untouched until the host accepts the resulting edit plan.
    fn felix_break_indents(
        &mut self,
        rope: &ropey::Rope,
        initial: &Selections,
        key: &str,
        language: &str,
        indentation: Indentation,
    ) -> Vec<(usize, usize)> {
        let text = rope.slice(..);
        let change = matches!(key, "c" | "<a-c>")
            && self.felix.session.mode != felix_core::Mode::Insert
            && initial.ranges().iter().all(|r| {
                let at_line_start = |pos| text.line_to_char(text.char_to_line(pos)) == pos;
                r.end() > r.start() && at_line_start(r.start()) && at_line_start(r.end())
            });
        if !(change || matches!(key, "<enter>" | "<c-j>" | "o" | "O"))
            || rope.len_bytes() > crate::syntax_indent::MAX_BYTES
        {
            return Vec::new();
        }
        if change {
            // The new line replacing the changed lines.
            let mut source = rope.clone();
            for r in initial.ranges().iter().rev() {
                source.remove(r.start()..r.end());
                source.insert(r.start(), "\n");
            }
            let mut removed = 0;
            let sites: Vec<_> = initial
                .ranges()
                .iter()
                .map(|r| {
                    let line = source.char_to_line(r.start() - removed);
                    removed += r.end() - r.start() - 1;
                    (r.start(), line)
                })
                .collect();
            return self.felix_line_indents(&source, sites, language, indentation);
        }
        let mut sites: Vec<_> = initial
            .ranges()
            .iter()
            .map(|&range| match key {
                "o" | "O" => felix_core::open_line_site(text, range, key == "o").0,
                _ => range.cursor(text),
            })
            .collect();
        sites.sort_unstable();
        sites.dedup();
        let mut source = rope.clone();
        for &at in sites.iter().rev() {
            source.insert(at, "\n");
        }
        let lines: Vec<_> = sites
            .iter()
            .enumerate()
            .map(|(i, &at)| (at, source.char_to_line(at + i + 1)))
            .collect();
        self.felix_line_indents(&source, lines, language, indentation)
    }

    /// Syntax indentation, in columns, of each `(site, line)` in `source`.
    fn felix_line_indents(
        &mut self,
        source: &ropey::Rope,
        sites: Vec<(usize, usize)>,
        language: &str,
        indentation: Indentation,
    ) -> Vec<(usize, usize)> {
        let source = source.to_string();
        let id = self.current_buffer().id();
        let revision = self.current_buffer().revision();
        let unit = &self.felix.indent[&id];
        let shift_stops = crate::tab_stops::TabStops::from(if unit == "\t" {
            indentation.tab_width
        } else {
            unit.len()
        });
        sites
            .into_iter()
            .filter_map(|(at, line)| {
                let syntax = self
                    .syntax_indentation
                    .indent(crate::syntax_indent::IndentRequest {
                        id,
                        revision,
                        language,
                        source: &source,
                        line,
                        shift_stops: &shift_stops,
                        tab_width: &indentation.tab_stops,
                        reason: crate::syntax_indent::IndentReason::NewLine,
                    });
                let decision = if syntax == IndentDecision::Keep {
                    indent::indent_for_line(
                        Some(language),
                        &source,
                        line,
                        &shift_stops,
                        &indentation.tab_stops,
                    )
                } else {
                    syntax
                };
                match decision {
                    IndentDecision::Columns(columns) => Some((at, columns)),
                    IndentDecision::Keep => None,
                }
            })
            .collect()
    }

    fn plan_felix_key(
        &self,
        text: ropey::RopeSlice<'_>,
        initial: &Selections,
        key: &str,
        register: Option<&[String]>,
        replay: bool,
        language: &FelixLanguageEdit,
    ) -> felix_core::Plan {
        let tab_width = language.tab_width;
        let viewport_line = self.window().vtop.min(text.len_lines() - 1);
        let display_offset = |line, col| {
            if col == 0 {
                return text.line_to_char(line);
            }
            let source = text.line(line);
            let source = std::borrow::Cow::from(source);
            let grapheme = crate::config::EditingModel::Helix.source_grapheme(
                trim_line_ending(&source),
                col,
                tab_width,
            );
            text.line_to_char(line) + self.grapheme_to_char_on_line(grapheme, line)
        };
        let layout = FelixVisualLines {
            editor: self,
            text,
            width: self.active_content_width().max(1),
            tab_width,
        };
        let visual_rows = self.window().wrap
            || (matches!(
                key,
                "j" | "k"
                    | "<down>"
                    | "<up>"
                    | "<pagedown>"
                    | "<pageup>"
                    | "<c-u>"
                    | "<c-d>"
                    | "<c-f>"
                    | "<c-b>"
                    | "n"
                    | "N"
            ) || self.felix.session.prompt().is_some())
                && self.active_has_markdown_tables();
        let context = felix_core::Context {
            syntax_pairs: language.syntax_pairs.as_ref().map(|pairs| pairs as _),
            search_history: self.felix.registers.search_history(),
            register,
            tab_width,
            indent: &self.felix.indent[&self.current_buffer().id()],
            newline_indents: &language.indents,
            comment_tokens: language.tokens,
            page_height: self.vheight(),
            viewport_start: display_offset(viewport_line, self.window().skipcol),
            scrolloff: self.config.scrolloff.unwrap_or(5),
            visual_lines: visual_rows.then_some(&layout),
            insert_origin: self
                .felix
                .insert_origin
                .as_ref()
                .filter(|(doc, _)| *doc == self.current_buffer().id())
                .map(|(_, origin)| origin.slice(..)),
        };
        if replay {
            self.felix.session.replay_key(text, initial, key, &context)
        } else {
            self.felix.session.plan(text, initial, key, &context)
        }
    }

    pub(super) async fn execute_felix(
        &mut self,
        input: Input<'_>,
        owner: Owner,
        frame: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.felix_owner() == Some(owner),
            "document or selection changed before Helix input"
        );
        let id = (owner.0, owner.1);
        let removed_placeholders = match input {
            Input::Key(key) => self.prepare_felix_snippet_input(key),
            _ => false,
        };
        let rope = self.current_buffer().contents_snapshot();
        let text = rope.slice(..);
        let initial = self.felix.selections.get(&id).cloned().unwrap_or_else(|| {
            Selections::single(
                text,
                FelixRange::at(
                    text,
                    self.current_buffer()
                        .position_to_char_idx(self.cursor_text_position()),
                ),
            )
        });
        let active = self.buffer_manager.active_index();
        let indentation = self.indentation_for_buffer_index(active).clone();
        // Like Helix, indent plain text with a tab when neither the document
        // nor any language configuration says otherwise. Other unrecognized
        // files keep Red's default, since Helix may know their language.
        let plain_name = self.buffer_manager.get(active).is_some_and(|buffer| {
            let name = buffer.file.as_deref().unwrap_or_default();
            let name = std::path::Path::new(name);
            name.extension().is_none_or(|ext| {
                ext.eq_ignore_ascii_case("txt") || ext.eq_ignore_ascii_case("text")
            })
        });
        let plain = plain_name
            && self
                .configured_indentation_for_buffer_index(active)
                .is_none()
            && self
                .highlight_language_id_for_buffer_index(active)
                .is_none();
        let helix_unit = self
            .configured_indentation_for_buffer_index(active)
            .is_none()
            .then(|| self.highlight_language_id_for_buffer_index(active))
            .flatten()
            .and_then(|language| helix_indent_unit(&language));
        self.felix.indent.entry(id.0).or_insert_with(|| {
            felix_core::detect_indent(text).unwrap_or_else(|| {
                if plain {
                    "\t".into()
                } else if let Some(unit) = helix_unit {
                    unit.into()
                } else {
                    indentation.whitespace_for_columns(indentation.shift_width)
                }
            })
        });
        let mut language = FelixLanguageEdit {
            tab_width: indentation.tab_width,
            ..Default::default()
        };
        let key = match input {
            Input::Key(key) => Some(key),
            Input::Replay(step) => match step.event {
                felix_core::InsertEvent::Key(key) => Some(key.as_str()),
                _ => None,
            },
            _ => None,
        };
        if key.is_some_and(|key| self.felix.session.uses_syntax_pairs(key)) {
            if let Some(lang) =
                self.highlight_language_id_for_buffer_index(self.buffer_manager.active_index())
            {
                let doc = self
                    .buffer_manager
                    .active_buffer()
                    .context("missing syntax document")?;
                match self.syntax_textobjects.felix_syntax(doc, &lang, &initial) {
                    Ok(pairs) => language.syntax_pairs = pairs,
                    Err(error) => {
                        self.felix.session.cancel_pending();
                        self.set_legacy_message(Some(error.to_string()));
                        return self.render(frame);
                    }
                }
            }
        }
        if let Some((key, id)) = key
            .filter(|key| match self.felix.session.mode {
                felix_core::Mode::Insert => matches!(*key, "<enter>" | "<c-j>"),
                _ => matches!(*key, "o" | "O" | "J" | "<a-J>"),
            })
            .filter(|_| !self.felix.session.awaiting_input())
            .and_then(|key| self.current_language_id().map(|id| (key, id)))
        {
            language.tokens = match id.as_str() {
                "rust" => &["///", "//!", "//"],
                "blood" => &["///", "//"],
                "javascript" | "typescript" | "jsx" | "tsx" => &["//"],
                "bash" | "sh" | "fish" | "toml" | "yaml" | "python" | "py" | "powershell" => &["#"],
                "lua" => &["--"],
                _ => &[],
            };
            language.indents =
                self.felix_break_indents(&rope, &initial, key, &id, indentation.clone());
        }
        let named_read = key
            .filter(|_| {
                !matches!(input, Input::Replay(_))
                    || !self.felix.session.awaiting_register_argument()
            })
            .and_then(|key| self.felix.session.register_to_read(key));
        let values = match named_read {
            Some(name @ ('+' | '*')) => match self.read_felix_clipboard(name).await {
                Ok(values) => Some(std::borrow::Cow::Owned(values.unwrap_or_default())),
                Err(error) => {
                    self.felix.session.cancel_pending();
                    self.set_legacy_message(Some(error));
                    return self.render(frame);
                }
            },
            Some(name) => {
                let document = if name == '%' {
                    felix_document_register_name(self.current_buffer().path())
                } else {
                    String::new()
                };
                self.felix
                    .registers
                    .exists(name)
                    .then(|| self.felix.registers.read(name, text, &initial, &document))
            }
            None => None,
        };
        let plan_span = perf::PerfSpan::start("felix:plan");
        let mut plan = match input {
            Input::Key(key) => {
                self.plan_felix_key(text, &initial, key, values.as_deref(), false, &language)
            }
            Input::Replay(step) => match step.event {
                felix_core::InsertEvent::Key(key) => {
                    self.plan_felix_key(text, &initial, key, values.as_deref(), true, &language)
                }
                felix_core::InsertEvent::Completion(change) => {
                    self.felix.session.replay_completion(text, &initial, change)
                }
            },
            Input::ShellResult(kind, outputs) => {
                self.felix.session.shell_result(&initial, kind, outputs)
            }
            Input::Bracketed(value) => self.felix.session.bracketed_paste(text, &initial, value),
            Input::Sort {
                reverse,
                insensitive,
            } => self
                .felix
                .session
                .sort_selections(text, &initial, reverse, insensitive),
            Input::ReplaceEach(fragments) => self
                .felix
                .session
                .replace_each_selection(&initial, fragments.to_vec()),
            Input::Comment(mode) => {
                let (line, blocks) = native::comment_tokens(self.current_language_id().as_deref());
                self.felix
                    .session
                    .toggle_comments(text, &initial, mode, line, blocks)
            }
            Input::ClipboardYank { primary } => {
                let mut plan = self.plan_felix_key(text, &initial, "y", None, false, &language);
                let values = if primary {
                    vec![text
                        .slice(initial.primary().start()..initial.primary().end())
                        .to_string()]
                } else {
                    plan.register.take().unwrap_or_default()
                };
                plan.register = None;
                if let Err(error) = self.write_felix_clipboard('+', values).await {
                    self.set_legacy_message(Some(error));
                    return self.render(frame);
                }
                plan
            }
            Input::ClipboardPaste(_) | Input::ClipboardReplace => {
                let values = match self.read_felix_clipboard('+').await {
                    Ok(Some(values)) => values,
                    Ok(None) => return Ok(()),
                    Err(error) => {
                        self.set_legacy_message(Some(error));
                        return self.render(frame);
                    }
                };
                if let Input::ClipboardPaste(placement) = input {
                    self.felix.session.paste(text, &initial, &values, placement)
                } else {
                    self.plan_felix_key(text, &initial, "R", Some(&values), false, &language)
                }
            }
        };
        plan.next.update_shell_completions(
            |line| shell::completions(line, &self.statusline_git_cache.working_directory),
            || {
                self.felix
                    .registers
                    .previews()
                    .map(|(name, value)| format!("{name} {}", value.lines().next().unwrap_or("")))
                    .collect()
            },
        );
        plan.apply_macro_recording(&mut self.felix.recorder);
        // Complete a provider write before changing the document or opening undo history.
        if let Some(values) = plan
            .register
            .take_if(|_| matches!(plan.register_name, '+' | '*'))
        {
            let result = self.write_felix_clipboard(plan.register_name, values).await;
            if let Err(error) = result {
                self.felix.session.cancel_pending();
                self.set_legacy_message(Some(error));
                return self.render(frame);
            }
        }
        if let Some(query) = plan
            .search
            .take_if(|_| matches!(plan.search_name, '+' | '*'))
        {
            if let Err(error) = self
                .push_felix_clipboard_query(plan.search_name, query)
                .await
            {
                if !self.felix.session.awaiting_input() {
                    // Search from the selection changes the last register only after a successful push.
                    self.felix.session.cancel_pending();
                    self.set_legacy_message(Some(error));
                    return self.render(frame);
                }
                // Submitting a regex still runs the query when history could not be saved.
                plan.message.get_or_insert(error);
            }
        }
        drop(plan_span);
        let local_key = matches!(input, Input::Key(_))
            && plan.host.is_none()
            && self.felix.session.mode == plan.next.mode
            && !self.felix.session.awaiting_input()
            && !plan.next.awaiting_input()
            && plan.message.is_none()
            && self.felix.preview.is_none()
            && self.current_dialog.is_none();
        let viewport = plan
            .viewport_start
            .map(|offset| felix_display_col(text, offset, indentation.tab_width));
        if !plan.edits.is_empty() && self.current_buffer().directory.is_some() {
            self.set_legacy_message(Some("Directory buffers are read-only".into()));
            return self.render(frame);
        }
        if let Some(saved) = &plan.save_jump {
            self.felix.jumps.entry(id.1).or_default().save(id.0, saved);
        }
        let filtering = !removed_placeholders
            && !plan.edits.is_empty()
            && matches!(input, Input::Key(key) if key.chars().count() == 1 || key == "<backspace>")
            && self.current_dialog.as_ref().is_some_and(|d| {
                d.accepts_completion_updates() && d.selected_completion().is_none()
            })
            && self
                .completion_snapshot
                .as_ref()
                .is_some_and(|s| self.completion_snapshot_is_current(s));
        if filtering {
            let savepoint = self
                .completion_snapshot
                .as_mut()
                .unwrap()
                .felix_filter
                .get_or_insert_with(|| {
                    std::sync::Arc::new(FilterSavepoint {
                        owner,
                        text: rope.clone(),
                        selections: initial.clone(),
                        recipe: self.felix.last_insert.checkpoint(),
                        inverse: Vec::new(),
                    })
                });
            std::sync::Arc::make_mut(savepoint)
                .inverse
                .extend(plan.edits.iter().rev().map(|edit| {
                    (
                        edit.start,
                        edit.start + edit.insert.chars().count(),
                        text.slice(edit.start..edit.end).to_string(),
                    )
                }));
        }
        match input {
            Input::Key(key) if !self.felix.session.awaiting_register_argument() => self
                .felix
                .last_insert
                .record(key, self.felix.session.mode, plan.next.mode),
            Input::Replay(step) => plan.history = step.history(plan.history),
            _ => {}
        }
        if plan.history == History::InsertPaste {
            self.commit_felix_transaction(id.0, &initial);
        }
        if matches!(
            plan.history,
            History::Begin | History::Atomic | History::InsertPaste
        ) {
            self.begin_transaction("Helix edit");
            self.felix.before = None;
        }
        if !plan.edits.is_empty() && self.felix.before.is_none() {
            self.felix.before = Some(
                plan.history_selection
                    .take()
                    .unwrap_or_else(|| initial.clone()),
            );
        }
        if let Some(query) = &plan.search {
            self.felix
                .registers
                .push_query(plan.search_name, query.clone());
        }
        if let Some(values) = plan.register.take() {
            self.felix.registers.write(plan.register_name, values);
        }
        if !plan.edits.is_empty() {
            self.felix.selections.remove(&id);
            if plan.edits.len() > 1 {
                self.felix.pending_rebase = Some(Vec::with_capacity(plan.edits.len()));
            }
        }
        let apply_span = perf::PerfSpan::start("felix:apply");
        for edit in plan.edits.iter().rev() {
            let buffer = self.current_buffer();
            let range = TextRange::new(
                buffer.char_idx_to_position(edit.start),
                buffer.char_idx_to_position(edit.end),
            );
            self.replace_range(range, &edit.insert);
        }
        if let Some(edits) = self.felix.pending_rebase.take() {
            self.rebase_felix_views(&edits);
        }
        drop(apply_span);
        let selection_span = perf::PerfSpan::start("felix:select");
        let after = self.current_buffer().contents_snapshot();
        let selections = plan.selections(after.slice(..));
        self.felix.selections.insert(id, selections.clone());
        self.felix.generation = self.felix.generation.wrapping_add(1);
        self.mode = match plan.next.mode {
            felix_core::Mode::Insert => Mode::Insert,
            _ => Mode::Normal,
        };
        if plan.next.mode != felix_core::Mode::Insert {
            self.snippet_session = None;
            self.felix.insert_origin = None;
        } else if self.felix.session.mode != felix_core::Mode::Insert {
            self.felix.insert_origin = Some((id.0, rope.clone()));
        } else if matches!(plan.history, History::Checkpoint | History::InsertPaste) {
            self.felix.insert_origin = Some((id.0, after.clone()));
        }
        self.felix.session = plan.next;
        if let Some((line, col)) = viewport {
            let pos = self
                .current_buffer()
                .char_idx_to_position(selections.primary().cursor(after.slice(..)));
            self.window_mut().vtop = line.min(pos.line);
            self.window_mut().skipcol = if self.window().wrap { col } else { 0 };
            self.window_mut().cy = pos.line - self.window().vtop;
            self.window_mut().cx = self.char_to_grapheme_on_line(pos.character, pos.line);
        } else {
            self.place_felix_cursor(&selections);
        }
        drop(selection_span);
        if matches!(
            plan.history,
            History::Atomic | History::Commit | History::Checkpoint | History::InsertPaste
        ) {
            self.commit_felix_transaction(id.0, &selections);
        }
        if matches!(plan.history, History::Checkpoint | History::InsertPaste) {
            self.begin_transaction("Helix edit");
        }
        if let Some((kind, command)) = plan.shell {
            plan.message = self.start_felix_shell(kind, command, &initial).err();
        }
        if let Some(request) = plan.host {
            match request {
                HostAction::Undo(count) | HostAction::Redo(count) => {
                    for _ in 0..count {
                        let revision = self.current_buffer().revision();
                        if matches!(request, HostAction::Undo(_)) {
                            self.replay_transaction(HistoryDirection::Undo, frame, runtime)
                                .await?;
                        } else {
                            self.replay_transaction(HistoryDirection::Redo, frame, runtime)
                                .await?;
                        }
                        if self.current_buffer().revision() == revision {
                            break;
                        }
                    }
                }
                HostAction::Navigate(command) => {
                    // Keep infrequent host navigation off ordinary key-dispatch stack frames.
                    Box::pin(self.navigate_felix(command, &selections, frame, runtime)).await?
                }
                HostAction::SwitchBuffer { forward, count } => {
                    let len = self.buffer_manager.len();
                    let current = self.buffer_manager.active_index();
                    let step = count % len;
                    let delta = if forward { step } else { len - step };
                    let next = (current + delta) % len;
                    if next != current {
                        self.felix_save_jump();
                    }
                    self.set_current_buffer(frame, next).await?;
                    self.felix.session = Session::default();
                    self.mode = Mode::Normal;
                }
                HostAction::ReplayMacro { register, count } => {
                    self.play_felix_macro(register, count, frame, runtime)
                        .await?;
                }
                HostAction::RepeatInsert(count) => {
                    let recipe = self.felix.last_insert.clone();
                    for step in recipe.replay(count) {
                        let owner = self.felix_owner().context("missing repeat destination")?;
                        Box::pin(self.execute_felix(Input::Replay(step), owner, frame, runtime))
                            .await?;
                    }
                }
                HostAction::Jump { forward, count } => {
                    let dest = self.felix.jumps.entry(id.1).or_default().navigate(
                        id.0,
                        &selections,
                        forward,
                        count,
                    );
                    if let Some((doc, saved)) = dest {
                        if let Some(index) = self.buffer_manager.iter().position(|b| b.id() == doc)
                        {
                            if index != self.buffer_manager.active_index() {
                                self.set_current_buffer(frame, index).await?;
                            }
                            let text = self.current_buffer().contents_snapshot();
                            if let Some(current) = Selections::new(
                                text.slice(..),
                                saved.ranges().to_vec(),
                                saved.primary_index(),
                            ) {
                                self.set_felix_active_selection(current);
                            }
                        }
                    }
                }
                HostAction::Structure {
                    action,
                    repetitions,
                } => {
                    match self.felix_structural_selection(
                        id,
                        selections.clone(),
                        action,
                        repetitions,
                    ) {
                        Ok(Some(updated)) => {
                            // Helix's `]f`/`[c`/… motions push whenever a syntax
                            // tree is available. Expand and shrink do not.
                            if matches!(action, felix_core::Structure::Motion { .. }) {
                                self.felix_save_jump();
                            }
                            self.set_felix_active_selection(updated);
                        }
                        Ok(None) => {}
                        Err(error) => plan.message = Some(error.to_string()),
                    }
                }
                HostAction::SyntaxParentEnd => {
                    if self.snippet_session.is_some() {
                        self.navigate_snippet_placeholder(false);
                    } else if let Some(lang) = self
                        .highlight_language_id_for_buffer_index(self.buffer_manager.active_index())
                    {
                        let buffer = self
                            .buffer_manager
                            .active_buffer()
                            .context("missing syntax document")?;
                        if let Some(state) =
                            self.syntax_textobjects
                                .parent_ends(buffer, &lang, &selections)?
                        {
                            self.set_felix_active_selection(state);
                        }
                    }
                }
                HostAction::References => {
                    self.execute(
                        &Action::PluginCommand("LspReferences".into()),
                        frame,
                        runtime,
                    )
                    .await?;
                }
                HostAction::CommandLine => {
                    self.execute_enter_mode(Mode::Command, frame, runtime)
                        .await?;
                }
            }
        }
        if plan.host.is_none() || plan.message.is_some() {
            self.set_legacy_message(plan.message);
        }
        if filtering {
            let owner = self
                .felix_owner()
                .context("missing completion filter destination")?;
            let cursor = self.cursor_text_position();
            let snapshot = self
                .completion_snapshot
                .as_mut()
                .expect("filter retains menu");
            snapshot.cursor = Some(cursor);
            snapshot.revision = owner.2;
            // Keep current_range in request coordinates: resolution, preview, and
            // acceptance all use the original server item after rolling back the filter.
            std::sync::Arc::make_mut(snapshot.felix_filter.as_mut().unwrap()).owner = owner;
        }
        if removed_placeholders || !plan.edits.is_empty() {
            self.notify_change(runtime).await?;
        }
        if matches!(input, Input::Replay(_)) {
            Ok(())
        } else if local_key && !plan.edits.is_empty() {
            // An edit can be visible in several windows on the same buffer.
            self.render_edited_window_rows(frame)
        } else if local_key && initial != selections {
            // Wider selections can change rows outside both caret positions.
            // The row delta is safe only when both overlays fit their caret cell.
            let one_caret = |s: &Selections| {
                s.ranges().len() == 1 && s.primary().end() - s.primary().start() <= 1
            };
            self.check_bounds();
            let old_line = text.char_to_line(initial.primary().start());
            let new_line = text.char_to_line(selections.primary().start());
            if one_caret(&initial)
                && one_caret(&selections)
                && self.can_render_cursor_motion_delta()
                && !self.has_multi_cursor_session()
                && !self.has_inline_comments(id.0)
                && !self.cursor_line_wraps(old_line, new_line)
            {
                self.render_cursor_motion_delta(frame)
            } else {
                self.render_motion_frame(frame)
            }
        } else {
            self.render(frame)
        }
    }
}

/// Helix 25.07.1's default indent unit for the languages Red highlights, used
/// when neither the document nor the configuration sets one.
fn helix_indent_unit(language: &str) -> Option<&'static str> {
    Some(match language {
        "rust" | "python" | "fish" | "php" | "kotlin" | "zig" | "sql" => "    ",
        "go" | "c-sharp" | "c_sharp" | "csharp" => "\t",
        "markdown" | "typescript" | "tsx" | "javascript" | "json" | "toml" | "bash" | "yaml"
        | "c" | "cpp" | "java" | "lua" | "ruby" | "html" | "css" | "nix" | "elixir" => "  ",
        _ => return None,
    })
}

impl Editor {
    fn felix_structural_selection(
        &mut self,
        id: (BufferId, WindowId),
        mut selection: Selections,
        action: felix_core::Structure,
        repetitions: usize,
    ) -> anyhow::Result<Option<Selections>> {
        use felix_core::Structure;
        let Some(lang) =
            self.highlight_language_id_for_buffer_index(self.buffer_manager.active_index())
        else {
            if matches!(action, Structure::Motion { .. }) {
                anyhow::bail!("Syntax-tree is not available in current buffer");
            }
            return Ok(None);
        };
        let doc = self
            .buffer_manager
            .active_buffer()
            .context("missing syntax document")?;
        let (revision, history) = self.felix.object_selections.entry(id).or_default();
        if doc.revision() != *revision {
            *revision = doc.revision();
            history.clear();
        }
        let extend = self.felix.session.mode == felix_core::Mode::Select;
        for _ in 0..repetitions {
            if action == Structure::Shrink {
                if let Some(previous) = history.pop() {
                    let current = selection.ranges();
                    let contains_previous = previous.ranges().iter().all(|range| {
                        let index = current.partition_point(|outer| outer.end() <= range.start());
                        current.get(index).is_some_and(|outer| {
                            outer.start() <= range.start() && outer.end() >= range.end()
                        })
                    });
                    if contains_previous {
                        selection = previous;
                        continue;
                    }
                    history.clear();
                }
            }
            let Some(updated) = self
                .syntax_textobjects
                .felix_structure(doc, &lang, &selection, action, extend)?
            else {
                break;
            };
            if updated == selection {
                break;
            }
            if action == Structure::Expand {
                history.push(selection);
            }
            selection = updated;
        }
        Ok(Some(selection))
    }

    pub(super) async fn apply_felix_completion(
        &mut self,
        savepoint: Option<&FilterSavepoint>,
        main: &LspTextEdit,
        additional: &[LspTextEdit],
        format: Option<&InsertTextFormat>,
        commit_character: Option<char>,
        runtime: &mut Runtime,
    ) -> anyhow::Result<bool> {
        let (rope, before) = match savepoint {
            Some(filter) if Some(filter.owner) == self.felix_owner() => {
                (filter.text.clone(), filter.selections.clone())
            }
            Some(_) => return Ok(false),
            None => (
                self.current_buffer().contents_snapshot(),
                self.felix_active_selection()
                    .expect("active Felix completion")
                    .clone(),
            ),
        };
        let doc = self.current_buffer().id();
        let contents = rope.to_string();
        let contents = contents.as_str();
        let (start, end) = match text_edit_char_range(contents, &main.range) {
            Ok(range) => range,
            Err(err) => {
                self.set_legacy_message(Some(format!("invalid LSP completion edit: {err}")));
                return Ok(false);
            }
        };
        let (ranges, selection) = before.completion_ranges(rope.slice(..), start..end);
        let mut snippet = matches!(format, Some(InsertTextFormat::Snippet))
            .then(|| snippet::parse_felix_snippet(&main.new_text));
        if let (Some(snippet), Some(ch)) = (&mut snippet, commit_character) {
            snippet.insert_commit_character(ch);
        }
        let mut replacement = std::borrow::Cow::Borrowed(
            snippet
                .as_ref()
                .map_or(main.new_text.as_str(), |parsed| parsed.text.as_str()),
        );
        if let (None, Some(ch)) = (&snippet, commit_character) {
            replacement.to_mut().push(ch);
        }
        // Keep projected ranges in original character coordinates. Only edits
        // received from the server require UTF-16 conversion.
        let mut edits: Vec<_> = ranges
            .iter()
            .cloned()
            .map(|range| (range, replacement.as_ref(), true))
            .collect();
        for edit in additional {
            match text_edit_char_range(contents, &edit.range) {
                Ok((start, end)) => edits.push((start..end, &edit.new_text, false)),
                Err(err) => {
                    self.set_legacy_message(Some(format!("invalid LSP completion edit: {err}")));
                    return Ok(false);
                }
            }
        }
        edits.sort_by_key(|(range, _, _)| (range.start, range.end));
        if edits.windows(2).any(|pair| pair[0].0.end > pair[1].0.start) {
            self.set_legacy_message(Some(
                "invalid LSP completion edit: overlapping ranges".into(),
            ));
            return Ok(false);
        }
        if let Some(filter) = savepoint {
            for (start, end, value) in filter.inverse.iter().rev() {
                let buffer = self.current_buffer();
                let range = TextRange::new(
                    buffer.char_idx_to_position(*start),
                    buffer.char_idx_to_position(*end),
                );
                self.replace_range(range, value);
            }
            self.set_felix_active_selection(before.clone());
            self.felix.last_insert.restore(filter.recipe);
        }
        self.felix.last_insert.record_completion(
            &ranges,
            before.primary().cursor(rope.slice(..)),
            &replacement,
        );
        self.commit_felix_transaction(doc, &before);
        self.begin_transaction("Helix completion");
        self.felix.before = Some(before);
        let primary = selection.primary_index();
        self.set_felix_active_selection(selection);
        let mut bases = Vec::new();
        if snippet.is_some() {
            let (mut removed, mut inserted) = (0, 0);
            for (range, value, is_main) in &edits {
                if *is_main {
                    bases.push(range.start - removed + inserted);
                }
                removed += range.len();
                inserted += value.chars().count();
            }
        }
        for (range, value, _) in edits.into_iter().rev() {
            let buffer = self.current_buffer();
            let range = TextRange::new(
                buffer.char_idx_to_position(range.start),
                buffer.char_idx_to_position(range.end),
            );
            self.replace_range(range, value);
        }
        if let Some(snippet) = snippet {
            self.activate_snippet_instances(&bases, primary, &snippet, true);
            if snippet.placeholders.is_empty() {
                let text = self.current_buffer().contents_snapshot();
                let final_offset = snippet
                    .final_cursor
                    .unwrap_or_else(|| snippet.text.chars().count());
                let cursors = bases
                    .iter()
                    .map(|base| FelixRange::at(text.slice(..), base + final_offset))
                    .collect();
                if let Some(state) = Selections::new(text.slice(..), cursors, primary) {
                    self.set_felix_active_selection(state);
                }
            } else {
                self.select_felix_snippet_stop(false);
            }
        } else if let Some(selection) = self.felix_active_selection().cloned() {
            self.place_felix_cursor(&selection);
        }
        self.notify_change(runtime).await?;
        Ok(true)
    }

    fn commit_felix_transaction(&mut self, doc: BufferId, selections: &Selections) {
        let before = self.felix.before.take();
        if !self.commit_transaction(self.cursor_snapshot()) {
            return;
        }
        if let (Some(before), Some(tx)) = (
            before,
            self.current_buffer().undo_history.latest_transaction(),
        ) {
            self.felix
                .history
                .insert((doc, tx.id.clone()), (before, selections.clone()));
        }
    }

    // A cursor-line highlight can cover several screen rows on either side of a move.
    fn cursor_line_wraps(&self, old_line: usize, new_line: usize) -> bool {
        self.window().wrap
            && self.window_manager.active_window().is_some_and(|window| {
                self.layout_for_window(window)
                    .rows
                    .iter()
                    .any(|row| !row.first_segment && (row.line == old_line || row.line == new_line))
            })
    }

    pub(super) fn felix_status(&self) -> Option<String> {
        let (doc, view, _, _) = self.felix_owner()?;
        let (primary, total) = self
            .felix
            .selections
            .get(&(doc, view))
            .map_or((1, 1), |s| (s.primary_index() + 1, s.ranges().len()));
        let recording = self
            .felix
            .recorder
            .register()
            .map(|r| format!(" [{r}]"))
            .unwrap_or_default();
        Some(format!(
            "{} {primary}/{total}{recording}",
            match self.felix.session.mode {
                felix_core::Mode::Insert => "INS",
                felix_core::Mode::Select => "SEL",
                felix_core::Mode::Normal => "NOR",
            }
        ))
    }

    pub(super) fn render_felix_selections(
        &self,
        frame: &mut RenderBuffer,
        window: &crate::window::Window,
        terminal_rows: Option<&[usize]>,
    ) {
        let buffer = &self.buffer_manager[window.buffer_index];
        let Some(sel) = self.felix.selections.get(&(buffer.id(), window.id)) else {
            return;
        };
        let rope = buffer.contents_snapshot();
        let text = rope.slice(..);
        let tab_width = self.tab_width_for_buffer_index(window.buffer_index);
        let layout = self.layout_for_window(window);
        let (Some(first), Some(last)) = (layout.rows.first(), layout.rows.last()) else {
            return;
        };
        let visible = rope.line_to_char(first.line)..rope.line_to_char(last.line + 1);
        if self
            .window_manager
            .active_window()
            .is_some_and(|w| w.id == window.id)
        {
            for (index, range) in self.felix.session.word_labels().iter().enumerate() {
                let start = range.start();
                if start >= text.len_chars() {
                    continue;
                }
                for (offset, letter) in [
                    (start, index / 26),
                    (felix_core::boundary(text, start, true), index % 26),
                ] {
                    let pos = buffer.char_idx_to_position(offset);
                    let col = self.char_to_grapheme_on_line(pos.character, pos.line);
                    if let Some((x, y)) = self.buffer_to_window_coords(window, col, pos.line) {
                        let x = self.window_to_terminal_x(window, x);
                        let y = self.window_to_terminal_y(window, y);
                        if terminal_rows.is_some_and(|rows| rows.binary_search(&y).is_err()) {
                            continue;
                        }
                        if let Some(cell) = frame.cells.get_mut(y * frame.width + x) {
                            cell.c = char::from(b'a' + letter as u8);
                            cell.text.clear();
                            cell.text.push(cell.c);
                            cell.style = self.theme.synthetic_cursor_style(&cell.style);
                        }
                    }
                }
            }
        }
        let ranges = sel.ranges();
        let first_range = ranges.partition_point(|r| r.end() < visible.start);
        for range in ranges[first_range..]
            .iter()
            .take_while(|r| r.start() <= visible.end)
        {
            if range.end() > rope.len_chars() {
                continue;
            }
            let cursor = range.cursor(text);
            let caret = buffer.char_idx_to_position(cursor);
            let start = buffer.char_idx_to_position(range.start());
            let end = buffer.char_idx_to_position(range.end());
            let first = start.line.max(window.vtop);
            let last = end.line.min(window.vtop.saturating_add(window.size.1));
            for row in first..=last {
                let Some(line) = buffer.get(row) else {
                    continue;
                };
                let line = trim_line_ending(&line);
                let col = |idx| {
                    crate::config::EditingModel::Helix
                        .source_width(char_prefix(line, idx), tab_width)
                };
                let left = if row == start.line {
                    col(start.character)
                } else {
                    0
                };
                let right = if row == end.line {
                    col(end.character)
                } else {
                    crate::config::EditingModel::Helix.source_width(line, tab_width) + 1
                };
                // Source glyph spans exclude the cell after the last glyph.
                // Helix can select a newline and can place a cursor at EOF.
                let points_for = |left, right| {
                    let mut points =
                        self.display_col_range_points_in_layout(window, &layout, row, left, right);
                    let eol = crate::config::EditingModel::Helix.source_width(line, tab_width);
                    if let Some((x, y)) = (left <= eol && right > eol)
                        .then(|| self.buffer_to_window_coords(window, grapheme_len(line), row))
                        .flatten()
                    {
                        let point = Point::new(
                            self.window_to_terminal_x(window, x),
                            self.window_to_terminal_y(window, y),
                        );
                        if !points.contains(&point) {
                            points.push(point);
                        }
                    }
                    if let Some(rows) = terminal_rows {
                        points.retain(|point| rows.binary_search(&point.y).is_ok());
                    }
                    points
                };
                if left < right {
                    let points = points_for(left, right);
                    frame.apply_selection_for_points(
                        points,
                        &self.theme.editor_selection_style(),
                        &self.theme,
                        SelectionForegroundPriority::Selection,
                    );
                }
                if row == caret.line {
                    let x = col(caret.character);
                    let next = felix_core::boundary(text, cursor, true);
                    let to = buffer.char_idx_to_position(next);
                    let width = if to.line == row {
                        col(to.character).saturating_sub(x).max(1)
                    } else {
                        1
                    };
                    for pt in points_for(x, x + width) {
                        if let Some(cell) = frame.cells.get_mut(pt.y * frame.width + pt.x) {
                            cell.style = self.theme.synthetic_cursor_style(&cell.style);
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    pub(super) fn fixture_editor(text: &str) -> (Editor, RenderBuffer, Runtime) {
        named_fixture_editor("example.txt", text)
    }

    pub(super) fn named_fixture_editor(name: &str, text: &str) -> (Editor, RenderBuffer, Runtime) {
        let mut config =
            Config::from_user_toml_with_overrides("editing_model = 'helix'", &[]).unwrap();
        config.lsp.enabled = false;
        let lsp = Box::new(crate::LspManager::new(config.lsp.clone()));
        let buffers = vec![
            Buffer::new(Some(name.into()), text.into()),
            Buffer::new(Some("other.txt".into()), "other buffer\n".into()),
        ];
        let mut editor = Editor::with_size(lsp, 80, 24, config, Theme::default(), buffers).unwrap();
        editor.test_disable_terminal_output();
        editor.splash_dismissed = true;
        let frame = RenderBuffer::new(80, 24, &Style::default());
        let runtime = Runtime::new();
        (editor, frame, runtime)
    }

    #[tokio::test]
    async fn cursor_row_repaint_matches_full_frame_including_the_previous_selection() {
        let (mut editor, mut frame, mut runtime) = fixture_editor("ab界c\nsecond\n");
        editor.terminal_output_enabled = true;
        editor.render(&mut frame).unwrap();
        for key in ["l", "l", "j", "k", "h"] {
            let full_renders = editor.full_render_count;
            let owner = editor.felix_owner().unwrap();
            editor
                .execute_felix(Input::Key(key), owner, &mut frame, &mut runtime)
                .await
                .unwrap();
            assert_eq!(
                editor.full_render_count, full_renders,
                "full redraw after {key}"
            );
            let presented = frame.cells.clone();
            editor.render(&mut frame).unwrap();
            assert_eq!(presented, frame.cells, "presented frame after {key}");
        }
    }

    #[test]
    fn rewritten_lines_match_the_new_text_in_random_documents() {
        let mut texts = crate::diff_ranges::random_texts(3);
        let (mut editor, _, _) = fixture_editor("");
        for _ in 0..3_000 {
            let (before, after) = (texts.next().unwrap(), texts.next().unwrap());
            for text in [&before, &after] {
                editor.begin_transaction("reload file");
                editor.replace_reloaded_contents(text);
                editor.commit_transaction(editor.cursor_snapshot());
            }
            assert_eq!(
                editor.current_buffer().contents(),
                after,
                "{before:?} -> {after:?}"
            );
        }
    }

    #[tokio::test]
    async fn host_jumps_position_the_following_felix_edit() {
        for (jump, expected) in [
            (Action::GoToLine(3), "one\ntwo\n界Xthree\n"),
            (Action::MoveTo(2, 3), "one\ntwo\n界tXhree\n"),
        ] {
            let (mut editor, mut frame, mut runtime) = fixture_editor("one\ntwo\n界three\n");
            let owner = editor.felix_owner().unwrap();
            editor
                .execute_felix(Input::Key("l"), owner, &mut frame, &mut runtime)
                .await
                .unwrap();
            editor
                .execute(&jump, &mut frame, &mut runtime)
                .await
                .unwrap();
            for key in ["i", "X", "<esc>"] {
                let owner = editor.felix_owner().unwrap();
                editor
                    .execute_felix(Input::Key(key), owner, &mut frame, &mut runtime)
                    .await
                    .unwrap();
            }
            assert_eq!(editor.current_buffer().contents(), expected);
        }
    }

    #[tokio::test]
    async fn wheel_scrolling_never_separates_the_cursor_from_the_selection_it_edits() {
        let text = (1..=80)
            .map(|line| format!("{}row {line:02}\n", " ".repeat(2 * (line % 4))))
            .collect::<String>();
        for wrap in [true, false] {
            let (mut editor, mut frame, mut runtime) = fixture_editor(&text);
            editor.window_mut().wrap = wrap;
            editor.config.scrolloff = Some(3);
            editor.test_set_size(80, 12);
            helix_keys(&mut editor, "6j").await;
            let primary = |editor: &Editor| {
                let buffer = editor.current_buffer();
                let text = buffer.contents_snapshot();
                buffer.char_idx_to_position(
                    editor
                        .felix_active_selection()
                        .unwrap()
                        .primary()
                        .cursor(text.slice(..)),
                )
            };

            // The selected line stays inside the margin, so the selection stays too.
            editor
                .execute(&Action::ScrollDown, &mut frame, &mut runtime)
                .await
                .unwrap();
            assert_eq!(primary(&editor), TextPosition::new(6, 0), "wrap={wrap}");
            assert_eq!(cursor(&editor), primary(&editor), "wrap={wrap}");

            // The next notch would hide it. The cursor and the selection move together.
            editor
                .execute(&Action::ScrollDown, &mut frame, &mut runtime)
                .await
                .unwrap();
            assert_eq!(cursor(&editor).line, 9, "wrap={wrap}");
            assert_eq!(primary(&editor), cursor(&editor), "wrap={wrap}");
            helix_keys(&mut editor, "rZ").await;
            let lines = editor.current_buffer().contents();
            let lines = lines.lines().collect::<Vec<_>>();
            assert_eq!(lines[6], "      row 07", "wrap={wrap}");
            assert_eq!(lines[9], "Z   row 10", "wrap={wrap}");

            for _ in 0..2 {
                editor
                    .execute(&Action::ScrollUp, &mut frame, &mut runtime)
                    .await
                    .unwrap();
            }
            assert_eq!(primary(&editor), cursor(&editor), "wrap={wrap}");
        }
    }

    #[tokio::test]
    async fn wheel_scrolling_keeps_a_visible_selection_on_the_line_ending() {
        let (mut editor, mut frame, mut runtime) = fixture_editor(&"row\n".repeat(80));
        editor.config.scrolloff = Some(3);
        editor.test_set_size(80, 12);
        helix_keys(&mut editor, "6jglal").await;
        let before = editor.felix_active_selection().cloned();
        editor
            .execute(&Action::ScrollDown, &mut frame, &mut runtime)
            .await
            .unwrap();
        assert_eq!(editor.window().vtop, 3);
        assert_eq!(editor.felix_active_selection().cloned(), before);
    }

    #[tokio::test]
    async fn wheel_scrolling_extends_only_the_primary_selection_in_select_mode() {
        let text = "row\n".repeat(80);
        let (mut editor, mut frame, mut runtime) = fixture_editor(&text);
        editor.config.scrolloff = Some(3);
        editor.test_set_size(80, 12);
        helix_keys(&mut editor, "6jv").await;
        for _ in 0..2 {
            editor
                .execute(&Action::ScrollDown, &mut frame, &mut runtime)
                .await
                .unwrap();
        }
        let selection = editor.felix_active_selection().unwrap();
        assert_eq!(selection.ranges().len(), 1);
        assert_eq!(
            (selection.primary().start(), selection.primary().end()),
            (6 * 4, 9 * 4 + 1)
        );
    }

    #[tokio::test]
    async fn mouse_selects_each_zero_width_space_on_a_continuation_row() {
        let text = format!("{}\u{200b}\u{200b}z\n", "a".repeat(20));
        let (mut editor, mut frame, mut runtime) = fixture_editor(&text);
        editor.window_mut().wrap = true;
        let chrome = usize::from(editor.size.0) - editor.active_content_width();
        editor.test_set_size((20 + chrome) as u16, editor.size.1);
        let window = editor.window().clone();
        let left = editor.gutter_width_for_window(&window) + 1;
        for cell in 0..3 {
            let column = left + cell;
            assert_eq!(
                editor.buffer_to_window_coords(&window, 20 + cell, 0),
                Some((column, 1))
            );
            editor
                .execute_mouse_press(
                    editor.window_to_terminal_x(&window, column) as u16,
                    editor.window_to_terminal_y(&window, 1) as u16,
                    KeyModifiers::NONE,
                    &mut frame,
                    &mut runtime,
                )
                .await
                .unwrap();
            assert_eq!(editor.window().cx, 20 + cell);
        }
    }

    #[tokio::test]
    async fn clicking_a_partly_visible_joined_emoji_edits_the_whole_grapheme() {
        let (mut editor, mut frame, mut runtime) = fixture_editor("a👩‍💻B\t界C0123456789\n");
        editor.window_mut().wrap = false;
        editor.window_mut().vleft = 3; // The emoji spans unwrapped columns 1..5.
        let window = editor.window_manager.active_window().unwrap();
        let x = editor.window_to_terminal_x(window, editor.gutter_width_for_window(window) + 1);
        let y = editor.window_to_terminal_y(window, 0);
        editor
            .execute_mouse_press(
                x as u16,
                y as u16,
                KeyModifiers::NONE,
                &mut frame,
                &mut runtime,
            )
            .await
            .unwrap();
        for key in ["r", "X"] {
            let owner = editor.felix_owner().unwrap();
            editor
                .execute_felix(Input::Key(key), owner, &mut frame, &mut runtime)
                .await
                .unwrap();
        }
        assert_eq!(
            editor.current_buffer().contents_snapshot().to_string(),
            "aXB\t界C0123456789\n"
        );
    }

    #[tokio::test]
    async fn preview_leaves_unicode_document_and_undo_untouched_and_rejects_stale_selections() {
        let (mut editor, mut frame, mut runtime) = fixture_editor("😀foo foo\n");
        editor
            .execute(&Action::AddSampleInlineComment, &mut frame, &mut runtime)
            .await
            .unwrap();
        for key in ["%", "s", "f", "o", "o", "<enter>", "c", "F"] {
            let owner = editor.felix_owner().unwrap();
            editor
                .execute_felix(Input::Key(key), owner, &mut frame, &mut runtime)
                .await
                .unwrap();
        }
        editor.render(&mut frame).unwrap();
        let window = editor.window().clone();
        let comment = editor
            .layout_for_window(&window)
            .inline_comments
            .last()
            .unwrap()
            .row;
        let owner = editor.felix_owner();
        let selection = editor.felix_active_selection().cloned();
        let item = serde_json::from_value(json!({
            "label": "Felix", "textEdit": { "range": {
                "start": {"line": 0, "character": 2}, "end": {"line": 0, "character": 3}
            }, "newText": "a\nλ" }
        }))
        .unwrap();
        assert!(editor.show_completion_items(vec![item], editor.completion_snapshot()));
        assert!(editor
            .current_dialog
            .as_ref()
            .unwrap()
            .selected_completion()
            .is_none());
        let event = Event::Key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        let action = editor
            .handle_event_with_runtime(&event, None)
            .unwrap()
            .unwrap();
        editor
            .handle_key_action(&event, &action, &mut frame, &mut runtime)
            .await
            .unwrap();
        assert_eq!(
            editor.felix.preview.as_ref().unwrap().text.to_string(),
            "😀a\nλ a\nλ\n"
        );
        let (_, y) = editor.render_cursor_position().unwrap();
        assert!(y > editor.window_to_terminal_y(&window, comment));
        assert_eq!(editor.felix_owner(), owner);
        assert_eq!(editor.felix_active_selection(), selection.as_ref());
        assert_eq!(editor.current_buffer().contents(), "😀F F\n");
        editor
            .execute_felix(
                Input::Key("<left>"),
                owner.unwrap(),
                &mut frame,
                &mut runtime,
            )
            .await
            .unwrap();
        let window = editor.window_manager.active_window().unwrap();
        assert!(editor.felix_preview(window).is_none());
        let enter = Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(matches!(
            editor.felix_completion_key(&enter),
            Some(KeyAction::Single(Action::CloseDialog))
        ));
    }

    #[tokio::test]
    async fn multiline_completion_shifts_the_projected_table_in_both_splits() {
        let source = "f\n\n| Fruit | Value |\n| --- | --- |\n| **pear** | 7 |\n";
        let (mut editor, mut frame, mut runtime) = named_fixture_editor("food.md", source);
        editor
            .execute(&Action::SplitVertical, &mut frame, &mut runtime)
            .await
            .unwrap();
        let press = |code| Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
        editor
            .test_execute_event(press(KeyCode::Char('A')))
            .await
            .unwrap();
        let item = serde_json::from_value(json!({
            "label": "fruit", "textEdit": {"range": {"start": {"line": 0, "character": 0},
                "end": {"line": 0, "character": 1}}, "newText": "one\ntwo"}
        }))
        .unwrap();
        assert!(editor.show_completion_items(vec![item], editor.completion_snapshot()));
        editor
            .test_execute_event(press(KeyCode::Tab))
            .await
            .unwrap();
        editor.render(&mut frame).unwrap();
        let active = editor.window().clone();
        for window in editor.window_manager.windows() {
            let layout = editor.felix_preview_layout(window).unwrap().0;
            let shifted = layout
                .rows
                .iter()
                .find(|row| row.line == 5 && row.projection.is_some())
                .unwrap();
            let y = editor.window_to_terminal_y(window, shifted.row);
            let x = window.position.x + editor.gutter_width_for_window(window) + 1;
            let painted: String = frame.cells
                [y * frame.width + x..y * frame.width + x + editor.window_content_width(window)]
                .iter()
                .map(|cell| cell.c)
                .collect();
            assert!(painted.contains("│ pear"), "{painted}");
        }
        assert_eq!(editor.current_buffer().contents(), source);
        editor
            .test_execute_event(Event::Key(KeyEvent::new(
                KeyCode::Char('c'),
                KeyModifiers::CONTROL,
            )))
            .await
            .unwrap();
        assert!(editor.felix_preview(&active).is_none());
        assert_eq!(editor.current_buffer().contents(), source);
    }

    #[tokio::test]
    async fn incremental_search_reveals_a_hidden_target_and_restores_the_decorated_view_on_cancel()
    {
        let source = format!(
            "top\n{}| A | B |\n| --- | --- |\n| [label](https://needle.test) | b |\n",
            "filler\n".repeat(31)
        );
        let (mut editor, mut frame, mut runtime) = named_fixture_editor("link.md", &source);
        let press = |code| Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
        for ch in "31gg".chars() {
            editor
                .test_execute_event(press(KeyCode::Char(ch)))
                .await
                .unwrap();
        }
        editor
            .execute(&Action::AddSampleInlineComment, &mut frame, &mut runtime)
            .await
            .unwrap();
        for ch in "gg".chars() {
            editor
                .test_execute_event(press(KeyCode::Char(ch)))
                .await
                .unwrap();
        }
        for ending in [KeyCode::Esc, KeyCode::Enter] {
            for ch in "/needle".chars() {
                editor
                    .test_execute_event(press(KeyCode::Char(ch)))
                    .await
                    .unwrap();
            }
            editor.render(&mut frame).unwrap();
            let window = editor.window().clone();
            let layout = editor.layout_for_window(&window);
            assert!(layout.inline_comments.iter().any(|c| c.line == 30));
            let row = layout
                .rows
                .iter()
                .find(|r| r.line == 34 && r.projection.is_none())
                .unwrap();
            let y = editor.window_to_terminal_y(&window, row.row);
            let row_text: String = frame.cells[y * frame.width..(y + 1) * frame.width]
                .iter()
                .map(|cell| cell.c)
                .collect();
            assert!(row_text.contains("https://needle.test"), "{row_text}");
            editor.test_execute_event(press(ending)).await.unwrap();
            if ending == KeyCode::Esc {
                assert_eq!(
                    (editor.window().vtop, editor.cursor_text_position().line),
                    (0, 0)
                );
            } else {
                let sel = editor.felix_active_selection().unwrap().primary();
                assert_eq!(
                    editor
                        .current_buffer()
                        .contents_snapshot()
                        .slice(sel.start()..sel.end()),
                    "needle"
                );
            }
        }
    }

    #[tokio::test]
    async fn search_and_move_through_projected_table_with_inline_comment() {
        let source =
            "before\n| A | Name |\n| --- | --- |\n| 界 | target |\n| x | second |\nafter\n";
        let (mut editor, mut frame, mut runtime) = named_fixture_editor("example.md", source);
        for wrap in [false, true] {
            editor.window_mut().wrap = wrap;
            for key in ["g", "g", "/", "t", "a", "r", "g", "e", "t", "<enter>"] {
                let owner = editor.felix_owner().unwrap();
                editor
                    .execute_felix(Input::Key(key), owner, &mut frame, &mut runtime)
                    .await
                    .unwrap();
            }
            let window = editor.window().clone();
            let selection = editor.felix_active_selection().unwrap().primary();
            assert_eq!(
                editor
                    .current_buffer()
                    .contents_snapshot()
                    .slice(selection.start()..selection.end()),
                "target"
            );
            editor
                .execute(&Action::AddSampleInlineComment, &mut frame, &mut runtime)
                .await
                .unwrap();
            editor.render(&mut frame).unwrap();
            let layout = editor.layout_for_window(&window);
            assert!(layout
                .rows
                .iter()
                .any(|row| row.line == 3 && row.projection.is_some()));
            assert!(layout
                .inline_comments
                .iter()
                .any(|comment| comment.line == 3));
            let (x, y) = editor.render_cursor_position().unwrap();
            assert_eq!(frame.cells[y * frame.width + x].c, 't');
            for key in ["j", "k"] {
                let owner = editor.felix_owner().unwrap();
                editor
                    .execute_felix(Input::Key(key), owner, &mut frame, &mut runtime)
                    .await
                    .unwrap();
                assert_eq!(
                    editor.cursor_text_position().line,
                    if key == "j" { 4 } else { 3 }
                );
            }
            assert_eq!(editor.current_buffer().contents(), source);
        }
    }

    #[tokio::test]
    async fn split_selection_and_external_edit_follow_document_and_view() {
        let (mut editor, mut frame, mut runtime) = fixture_editor("éfoo foo\n");
        let original = editor.felix_owner().unwrap();
        for key in ["%", "s", "f", "o", "o", "<enter>"] {
            let owner = editor.felix_owner().unwrap();
            editor
                .execute_felix(Input::Key(key), owner, &mut frame, &mut runtime)
                .await
                .unwrap();
        }
        let state = editor.felix_active_selection().unwrap().clone();
        assert_eq!(state.ranges().len(), 2);
        editor
            .execute(&Action::SplitVertical, &mut frame, &mut runtime)
            .await
            .unwrap();
        let other = editor.felix_owner().unwrap();
        assert_ne!(other.1, original.1);
        assert_eq!(editor.felix_active_selection().unwrap(), &state);
        editor
            .execute_felix(Input::Key(","), other, &mut frame, &mut runtime)
            .await
            .unwrap();
        let stale = editor.felix_owner().unwrap();
        editor.begin_transaction("external replacement");
        editor.replace_range(
            TextRange::new(TextPosition::new(0, 0), TextPosition::new(0, 1)),
            "😀xx",
        );
        editor.commit_transaction(editor.cursor_snapshot());
        assert_eq!(
            editor.felix_active_selection().unwrap().ranges(),
            &[FelixRange { anchor: 3, head: 6 }]
        );
        assert!(editor
            .execute_felix(Input::Key("d"), stale, &mut frame, &mut runtime)
            .await
            .is_err());
        assert_eq!(editor.current_buffer().contents(), "😀xxfoo foo\n");
        let index = editor.window_manager.window_index(original.1).unwrap();
        editor.set_active_window(index);
        let ranges = editor.felix_active_selection().unwrap().ranges();
        assert_eq!(
            ranges,
            &[
                FelixRange { anchor: 3, head: 6 },
                FelixRange {
                    anchor: 7,
                    head: 10
                }
            ]
        );
        let request = editor.felix_code_action_range().unwrap();
        assert_eq!((request.start.character, request.end.character), (4, 7));
    }

    #[tokio::test]
    async fn language_server_edit_preserves_view_and_rejects_stale_response() {
        let (mut editor, mut frame, mut runtime) = fixture_editor("😀foo foo\n");
        let root = tempfile::tempdir().unwrap();
        for (index, file) in ["active.txt", "background.txt"].into_iter().enumerate() {
            editor.buffer_manager[index].file =
                Some(root.path().join(file).to_str().unwrap().into());
        }
        for key in ["%", "s", "f", "o", "o", "<enter>"] {
            let owner = editor.felix_owner().unwrap();
            editor
                .execute_felix(Input::Key(key), owner, &mut frame, &mut runtime)
                .await
                .unwrap();
        }
        let selection = editor.felix_active_selection().unwrap().clone();
        let owner = editor.felix_owner().unwrap();
        let make_action = |buffer: &Buffer, replacement: &str| {
            let uri = buffer.uri().unwrap().unwrap();
            let start = crate::lsp::Position {
                line: 0,
                character: 0,
            };
            Action::ApplyLspWorkspaceEdit {
                documents: vec![LspDocumentEdit {
                    uri: uri.clone(),
                    version: None,
                    edits: vec![LspTextEdit {
                        range: crate::lsp::Range { start, end: start },
                        new_text: replacement.into(),
                    }],
                }],
                expected_revisions: vec![(uri, buffer.revision())],
                command: None,
                source: None,
                label: "server insertion".into(),
            }
        };
        let background = make_action(&editor.buffer_manager[1], "other ");
        editor
            .execute(&background, &mut frame, &mut runtime)
            .await
            .unwrap();
        assert_eq!(editor.felix_owner(), Some(owner));
        assert_eq!(editor.felix_active_selection(), Some(&selection));
        assert_eq!(editor.buffer_manager[1].contents(), "other other buffer\n");
        let edit = make_action(editor.current_buffer(), "éé");
        editor
            .execute(&edit, &mut frame, &mut runtime)
            .await
            .unwrap();
        let moved = editor.felix_active_selection().unwrap().clone();
        assert_eq!(
            moved.ranges(),
            &[
                FelixRange { anchor: 3, head: 6 },
                FelixRange {
                    anchor: 7,
                    head: 10
                }
            ]
        );
        assert_eq!(editor.cursor_text_position(), TextPosition::new(0, 5));
        let revision = editor.current_buffer().revision();
        editor
            .execute(&edit, &mut frame, &mut runtime)
            .await
            .unwrap();
        assert_eq!(editor.current_buffer().revision(), revision);
        assert_eq!(editor.felix_active_selection(), Some(&moved));
        assert_eq!(editor.current_buffer().contents(), "éé😀foo foo\n");
    }

    #[tokio::test]
    async fn file_reload_preserves_selections_amid_separate_edits_on_one_line() {
        let (mut editor, mut frame, mut runtime) = fixture_editor("A foo B foo C\r\n");
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("example.txt");
        editor.current_buffer_mut().file = Some(path.to_str().unwrap().into());
        for key in ["%", "s", "f", "o", "o", "<enter>"] {
            let owner = editor.felix_owner().unwrap();
            editor
                .execute_felix(Input::Key(key), owner, &mut frame, &mut runtime)
                .await
                .unwrap();
        }
        let updated = "🎈A foo ééB foo C\r\n";
        std::fs::write(path, updated).unwrap();
        editor
            .execute(&Action::ReloadFile(false), &mut frame, &mut runtime)
            .await
            .unwrap();
        assert_eq!(editor.current_buffer().contents(), updated);
        assert_eq!(
            editor.felix_active_selection().unwrap().ranges(),
            &[
                FelixRange { anchor: 3, head: 6 },
                FelixRange {
                    anchor: 11,
                    head: 14
                }
            ]
        );
        assert_eq!(editor.cursor_text_position(), TextPosition::new(0, 5));
        assert!(!editor.current_buffer().is_dirty());
    }

    #[tokio::test]
    async fn completion_validates_additional_edits_against_every_cursor_before_changing_text() {
        let (mut editor, mut frame, mut runtime) = fixture_editor("😀\nfoo foo\n");
        for key in ["%", "s", "f", "o", "o", "<enter>", "c", "F"] {
            let owner = editor.felix_owner().unwrap();
            editor
                .execute_felix(Input::Key(key), owner, &mut frame, &mut runtime)
                .await
                .unwrap();
        }
        let edit = |line, start, end, value: &str| LspTextEdit {
            range: Range {
                start: LspPosition {
                    line,
                    character: start,
                },
                end: LspPosition {
                    line,
                    character: end,
                },
            },
            new_text: value.into(),
        };
        let request_selections = editor.felix_active_selection().unwrap().clone();
        let candidate = serde_json::from_value(json!({"label": "Filled"})).unwrap();
        assert!(editor.show_completion_items(vec![candidate], editor.completion_snapshot()));
        let owner = editor.felix_owner().unwrap();
        editor
            .execute_felix(Input::Key("i"), owner, &mut frame, &mut runtime)
            .await
            .unwrap();
        let filter = editor
            .completion_snapshot
            .as_ref()
            .unwrap()
            .felix_filter
            .clone()
            .unwrap();
        let state = editor.felix_active_selection().unwrap().clone();
        let owner = editor.felix_owner();
        let checkpoint = editor.felix.last_insert.checkpoint();
        let primary = edit(1, 0, 1, "Filled");
        let overlap = edit(1, 2, 3, "conflict");
        assert!(!editor
            .apply_felix_completion(
                Some(&filter),
                &primary,
                &[overlap],
                None,
                None,
                &mut runtime
            )
            .await
            .unwrap());
        assert_eq!(editor.felix_owner(), owner);
        assert_eq!(editor.felix_active_selection(), Some(&state));
        assert_eq!(editor.current_buffer().contents(), "😀\nFi Fi\n");
        assert_eq!(editor.felix.last_insert.checkpoint(), checkpoint);
        let extra = edit(0, 0, 2, "λ");
        assert!(editor
            .apply_felix_completion(Some(&filter), &primary, &[extra], None, None, &mut runtime)
            .await
            .unwrap());
        assert_eq!(editor.current_buffer().contents(), "λ\nFilled Filled\n");
        for key in ["!", "<esc>", "u"] {
            let owner = editor.felix_owner().unwrap();
            editor
                .execute_felix(Input::Key(key), owner, &mut frame, &mut runtime)
                .await
                .unwrap();
        }
        assert_eq!(editor.current_buffer().contents(), "😀\nF F\n");
        assert_eq!(editor.felix_active_selection(), Some(&request_selections));
    }

    #[tokio::test]
    async fn snippet_final_stop_preserves_both_insert_cursors_and_undo() {
        for separator in ["=", ""] {
            let (mut editor, mut frame, mut runtime) = fixture_editor("foo foo\n");
            for key in ["%", "s", "f", "o", "o", "<enter>", "c", "S"] {
                let owner = editor.felix_owner().unwrap();
                editor
                    .execute_felix(Input::Key(key), owner, &mut frame, &mut runtime)
                    .await
                    .unwrap();
            }
            let edit = LspTextEdit {
                range: Range {
                    start: LspPosition {
                        line: 0,
                        character: 0,
                    },
                    end: LspPosition {
                        line: 0,
                        character: 1,
                    },
                },
                new_text: format!("${{1:one}}{separator}${{2:two}}$0"),
            };
            assert!(editor
                .apply_felix_completion(
                    None,
                    &edit,
                    &[],
                    Some(&InsertTextFormat::Snippet),
                    None,
                    &mut runtime
                )
                .await
                .unwrap());
            for (key, expected) in [
                ("X", "X=two X=two"),
                ("<tab>", "X=two X=two"),
                ("Y", "X=Y X=Y"),
                ("<tab>", "X=Y X=Y"),
                ("!", "X=Y! X=Y!"),
                ("<esc>", "X=Y! X=Y!"),
                ("u", "S S"),
                ("u", "foo foo"),
            ] {
                let owner = editor.felix_owner().unwrap();
                editor
                    .execute_felix(Input::Key(key), owner, &mut frame, &mut runtime)
                    .await
                    .unwrap();
                assert_eq!(
                    editor.current_buffer().contents().trim_end(),
                    expected.replace('=', separator),
                    "{key}"
                );
                assert_eq!(editor.felix_active_selection().unwrap().ranges().len(), 2);
            }
        }
    }

    #[tokio::test]
    async fn clipboard_provider_failures_leave_the_document_and_registers_intact() {
        struct Unavailable;
        impl crate::clipboard::ClipboardProvider for Unavailable {
            fn get_text(&mut self) -> anyhow::Result<Option<String>> {
                anyhow::bail!("test read failure")
            }
            fn set_text(&mut self, _: &str) -> anyhow::Result<()> {
                anyhow::bail!("test write failure")
            }
        }
        let (mut editor, mut frame, mut runtime) = fixture_editor("aa bb\n");
        editor.test_set_clipboard(Box::new(Unavailable));
        editor.config.clipboard.enabled = true;
        for key in ["e", "y", "w", "v", "l", "\"", "+"] {
            let owner = editor.felix_owner().unwrap();
            editor
                .execute_felix(Input::Key(key), owner, &mut frame, &mut runtime)
                .await
                .unwrap();
        }
        let owner = editor.felix_owner().unwrap();
        let original = editor.felix_active_selection().unwrap().clone();
        let unnamed = editor.felix.registers.stored('"').map(<[_]>::to_vec);
        let history = editor.current_buffer().undo_history.current_index();
        editor.felix.clipboard = vec!["prior".into()];
        for input in [
            Input::Key("d"),
            Input::ClipboardYank { primary: false },
            Input::ClipboardPaste(felix_core::Paste::After),
            Input::ClipboardReplace,
        ] {
            editor
                .execute_felix(input, owner, &mut frame, &mut runtime)
                .await
                .unwrap();
            assert_eq!(editor.felix_owner(), Some(owner));
            assert_eq!(editor.felix_active_selection(), Some(&original));
            assert_eq!(editor.felix.session.mode, felix_core::Mode::Select);
            assert_eq!(editor.felix.registers.stored('"'), unnamed.as_deref());
            assert_eq!(editor.felix.clipboard, ["prior"]);
            assert_eq!(editor.current_buffer().contents(), "aa bb\n");
            assert_eq!(
                editor.current_buffer().undo_history.current_index(),
                history
            );
        }
    }

    #[tokio::test]
    async fn command_palette_copies_registers_without_a_default_binding() {
        let (mut editor, _, _) = fixture_editor("abc\n");
        let key = |ch| Event::Key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        for ch in "\"ay ?".chars() {
            editor.test_execute_event(key(ch)).await.unwrap();
        }
        assert!(editor.current_dialog.is_some());
        editor
            .test_execute_event(Event::Paste("copy_between_registers".into()))
            .await
            .unwrap();
        editor
            .test_execute_event(Event::Key(KeyEvent::new(
                KeyCode::Enter,
                KeyModifiers::NONE,
            )))
            .await
            .unwrap();
        assert_eq!(
            editor.felix.session.register_prompt(),
            Some("Copy from register")
        );
        editor.test_execute_event(key('a')).await.unwrap();
        assert_eq!(
            editor.felix.session.register_prompt(),
            Some("Copy into register")
        );
        editor.test_execute_event(key('b')).await.unwrap();
        assert_eq!(editor.felix.registers.stored('b').unwrap(), &["a"]);
        assert_eq!(editor.felix.session.register_prompt(), None);
    }

    #[tokio::test]
    async fn clipboard_search_history_preserves_external_changes_and_the_last_search_slot() {
        use crate::clipboard::{ClipboardProvider, MemoryClipboardProvider};
        let (mut editor, _, _) = fixture_editor("abc\n");
        let mut peer = MemoryClipboardProvider::with_text("system");
        editor.test_set_clipboard(Box::new(peer.clone()));
        editor.config.clipboard.enabled = true;
        let key = |ch| Event::Key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        for ch in "\"*y\"*/b".chars() {
            editor.test_execute_event(key(ch)).await.unwrap();
        }
        editor
            .test_execute_event(Event::Key(KeyEvent::new(
                KeyCode::Enter,
                KeyModifiers::NONE,
            )))
            .await
            .unwrap();
        let saved = ["b", "a"].join(CLIPBOARD_SEPARATOR);
        assert_eq!(
            peer.read_primary().await.unwrap().as_deref(),
            Some(saved.as_str())
        );
        for ch in "\"a*".chars() {
            editor.test_execute_event(key(ch)).await.unwrap();
        }
        assert_eq!(editor.felix.session.last_search_register(), 'a');
        let external = format!("{saved}EXTERNAL");
        peer.copy_primary(&external, &mut std::io::sink())
            .await
            .unwrap();
        for ch in "\"**".chars() {
            editor.test_execute_event(key(ch)).await.unwrap();
        }
        assert_eq!(
            peer.read_primary().await.unwrap().as_deref(),
            Some(external.as_str())
        );
        assert_eq!(editor.felix.session.last_search_register(), 'a');
        assert_eq!(peer.get_text().unwrap().as_deref(), Some("system"));
    }

    async fn chars(editor: &mut Editor, keys: &str) {
        for ch in keys.chars() {
            editor
                .test_execute_event(Event::Key(KeyEvent::new(
                    KeyCode::Char(ch),
                    KeyModifiers::NONE,
                )))
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn macro_replay_reads_external_keys_and_skips_sensitive_input() {
        let (mut editor, _, _) = fixture_editor("abc\n");
        let provider = crate::clipboard::MemoryClipboardProvider::default();
        let shared = provider.shared_text();
        editor.test_set_clipboard(Box::new(provider));
        editor.config.clipboard.enabled = true;
        chars(&mut editor, "\"+Ql").await;
        editor.current_dialog = Some(Box::new(InputPrompt::secret(
            &editor,
            "Secret",
            Action::Print,
        )));
        chars(&mut editor, "secret").await;
        editor.current_dialog = None;
        chars(&mut editor, "Q").await;
        assert_eq!(shared.lock().unwrap().as_deref(), Some("l"));
        *shared.lock().unwrap() = Some("rX<invalid>".into());
        chars(&mut editor, "\"+q").await;
        assert_eq!(editor.current_buffer().contents(), "abc\n");
        assert!(editor
            .last_error
            .as_deref()
            .unwrap()
            .starts_with("Invalid macro:"));
        *shared.lock().unwrap() = Some("rXlrY".into());
        chars(&mut editor, "\"+q").await;
        assert_eq!(editor.current_buffer().contents(), "aXY\n");
        assert!(!editor.felix.playback.active());
    }

    #[tokio::test]
    async fn named_registers_survive_a_document_switch_and_use_the_live_system_clipboard() {
        let (mut editor, _, _) = fixture_editor("abc\n");
        let provider = crate::clipboard::MemoryClipboardProvider::default();
        let shared = provider.shared_text();
        editor.test_set_clipboard(Box::new(provider));
        editor.config.clipboard.enabled = true;
        chars(&mut editor, "\"ayl\"+y").await;
        assert_eq!(shared.lock().unwrap().as_deref(), Some("b"));
        editor
            .test_execute_production_action(Action::NewBuffer)
            .await
            .unwrap();
        chars(&mut editor, "\"aP").await;
        assert_eq!(editor.current_buffer().contents(), "a\n");
        *shared.lock().unwrap() = Some("bXYZ".into());
        chars(&mut editor, "i").await;
        editor
            .test_execute_event(Event::Key(KeyEvent::new(
                KeyCode::Char('r'),
                KeyModifiers::CONTROL,
            )))
            .await
            .unwrap();
        chars(&mut editor, "+").await;
        assert_eq!(editor.current_buffer().contents(), "bXYZa\n");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn attached_clipboard_keeps_matching_fragments_and_reads_external_changes() {
        let (mut editor, _, _) = fixture_editor("a bb\n");
        let clipboard = crate::clipboard::ClientClipboard::default();
        clipboard.set_attached(true);
        editor.test_set_clipboard(Box::new(clipboard.clone()));
        editor.config.clipboard.enabled = true;
        let key = |ch| Event::Key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        for event in "%s[a-z]+".chars().map(key).chain([
            Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            key('y'),
            key(' '),
            key('y'),
        ]) {
            editor.test_execute_event(event).await.unwrap();
        }
        assert_eq!(clipboard.take_write().as_deref(), Some("a\nbb"));
        clipboard.finish_input();
        for (response, expected) in [
            (Ok(None), "a bb\n"),
            (Err("client failed".into()), "a bb\n"),
            (Ok(Some("a\nbb".into())), "aa bbbb\n"),
            (Ok(Some("ZZ".into())), "aZZ bbZZ\n"),
            (Ok(Some("a\nbbXYZ".into())), "aa\nbbXYZ bba\nbbXYZ\n"),
        ] {
            clipboard.begin_input(None);
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            clipboard.set_reader(tx, None);
            let reply =
                tokio::spawn(async move { rx.recv().await.unwrap().reply.send(response).unwrap() });
            for ch in [' ', 'p'] {
                editor.test_execute_event(key(ch)).await.unwrap();
            }
            reply.await.unwrap();
            clipboard.finish_input();
            assert_eq!(editor.current_buffer().contents(), expected);
            if expected != "a bb\n" {
                editor.test_execute_event(key('u')).await.unwrap();
            }
            assert_eq!(editor.felix.registers.stored('"').unwrap(), ["a", "bb"]);
        }
    }

    #[tokio::test]
    async fn clipboard_replace_repeats_external_text_with_document_line_endings() {
        let (mut editor, mut frame, mut runtime) = fixture_editor("aa bb\r\n");
        editor.test_set_clipboard(Box::new(
            crate::clipboard::MemoryClipboardProvider::with_text("x\ry\nz\r\n"),
        ));
        editor.config.clipboard.enabled = true;
        for key in ["%", "s", "[", "a", "b", "]", "+", "<enter>", "2"] {
            let owner = editor.felix_owner().unwrap();
            editor
                .execute_felix(Input::Key(key), owner, &mut frame, &mut runtime)
                .await
                .unwrap();
        }
        let owner = editor.felix_owner().unwrap();
        editor
            .execute_felix(Input::ClipboardReplace, owner, &mut frame, &mut runtime)
            .await
            .unwrap();
        let replacement = "x\r\ny\r\nz\r\n".repeat(2);
        assert_eq!(
            editor.current_buffer().contents(),
            format!("{replacement} {replacement}\r\n")
        );
        let owner = editor.felix_owner().unwrap();
        editor
            .execute_felix(Input::Key("u"), owner, &mut frame, &mut runtime)
            .await
            .unwrap();
        assert_eq!(editor.current_buffer().contents(), "aa bb\r\n");
        assert_eq!(editor.felix_active_selection().unwrap().ranges().len(), 2);
    }

    #[tokio::test]
    async fn explicit_clipboard_preserves_fragments_and_bracketed_paste_edits_all_ranges() {
        let (mut editor, mut frame, mut runtime) = fixture_editor("a bb\n");
        let provider = crate::clipboard::MemoryClipboardProvider::with_text("system");
        let storage = provider.shared_text();
        editor.test_set_clipboard(Box::new(provider));
        editor.config.clipboard.enabled = true;
        for key in ["%", "s", "[", "a", "b", "]", "+", "<enter>", "y"] {
            let owner = editor.felix_owner().unwrap();
            editor
                .execute_felix(Input::Key(key), owner, &mut frame, &mut runtime)
                .await
                .unwrap();
        }
        assert_eq!(storage.lock().unwrap().as_deref(), Some("system"));
        let owner = editor.felix_owner().unwrap();
        editor
            .execute_felix(
                Input::ClipboardYank { primary: false },
                owner,
                &mut frame,
                &mut runtime,
            )
            .await
            .unwrap();
        assert_eq!(
            storage.lock().unwrap().as_deref(),
            Some(["a", "bb"].join(CLIPBOARD_SEPARATOR).as_str())
        );
        let owner = editor.felix_owner().unwrap();
        editor
            .execute_felix(
                Input::ClipboardPaste(felix_core::Paste::After),
                owner,
                &mut frame,
                &mut runtime,
            )
            .await
            .unwrap();
        assert_eq!(editor.current_buffer().contents(), "aa bbbb\n");
        let event = Event::Paste("é".into());
        let action = editor
            .handle_event_with_runtime(&event, Some(&runtime))
            .unwrap()
            .unwrap();
        editor
            .handle_key_action(&event, &action, &mut frame, &mut runtime)
            .await
            .unwrap();
        assert_eq!(editor.current_buffer().contents(), "aéa bbébb\n");
    }

    #[tokio::test]
    async fn search_completion_pages_keep_the_selected_candidate_visible() {
        let (mut editor, mut frame, mut runtime) = fixture_editor("doc\n");
        for i in 0..23 {
            editor
                .felix
                .registers
                .push_query('/', format!("item{i:02}"));
        }
        for key in ["/", "<backtab>"] {
            let owner = editor.felix_owner().unwrap();
            editor
                .execute_felix(Input::Key(key), owner, &mut frame, &mut runtime)
                .await
                .unwrap();
        }
        let row = |y: usize| {
            frame.cells[y * 80..y * 80 + 6]
                .iter()
                .map(|c| c.c)
                .collect::<String>()
        };
        assert_eq!(row(13), "item20");
        assert_eq!(row(15), "item22");
        let selected = editor
            .theme
            .list_selection_style()
            .fallback_bg(&editor.theme.ui_style.popup.fallback_bg(&editor.theme.style));
        assert_eq!(frame.cells[15 * 80].style, selected);
        assert_ne!(frame.cells[13 * 80].style, selected);
        let owner = editor.felix_owner().unwrap();
        editor
            .execute_felix(Input::Key("<tab>"), owner, &mut frame, &mut runtime)
            .await
            .unwrap();
        assert_eq!(frame.cells[13 * 80].style, selected);
        assert_eq!(
            frame.cells[13 * 80 + 40..13 * 80 + 46]
                .iter()
                .map(|c| c.c)
                .collect::<String>(),
            "item10"
        );
    }

    #[tokio::test]
    async fn render_distinguishes_secondary_cursor_and_trailing_eof() {
        let (mut editor, _, _) = fixture_editor("ab\n");
        let text = editor.current_buffer().contents_snapshot();
        let state = Selections::new(
            text.slice(..),
            vec![
                FelixRange { anchor: 0, head: 2 },
                FelixRange { anchor: 3, head: 3 },
            ],
            1,
        )
        .unwrap();
        editor.set_felix_active_selection(state);
        let window = editor.window().clone();
        let mut frame = RenderBuffer::new(80, 24, &Style::default());
        editor.render_felix_selections(&mut frame, &window, None);
        let row = window.position.y + editor.window_content_top(&window);
        let col = window.position.x + editor.gutter_width_for_window(&window) + 1;
        let selected = &frame.cells[row * frame.width + col].style;
        let secondary = &frame.cells[row * frame.width + col + 1].style;
        let eof = &frame.cells[(row + 1) * frame.width + col].style;
        assert_ne!(selected, secondary);
        assert_eq!(eof, &editor.theme.synthetic_cursor_style(&Style::default()));
        assert_eq!(editor.cursor_text_position(), TextPosition::new(1, 0));
    }

    #[tokio::test]
    async fn native_prefixes_consume_counts_on_completion_cancel_and_paste() {
        let (mut editor, _, _) = fixture_editor("0123456789\n");
        let key = |ch| Event::Key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        let escape = Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        let window = Event::Key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));

        for prefix in [key(' '), window] {
            for event in [key('2'), prefix, key('3')] {
                editor.test_execute_event(event).await.unwrap();
            }
            assert_eq!(editor.felix.session.count(), Some(23));
            assert!(editor.waiting_key_action.is_some());
            editor.test_execute_event(escape.clone()).await.unwrap();
            assert_eq!(editor.felix.session.count(), None);
            assert!(editor.waiting_key_action.is_none());
        }
        for event in [key(' '), key('w'), key('n'), key('2'), escape.clone()] {
            editor.test_execute_event(event).await.unwrap();
        }
        assert_eq!(editor.felix.session.count(), None);
        assert!(editor.waiting_key_action.is_none());

        editor.config.clipboard.enabled = false;
        for event in [key('2'), key(' '), key('p')] {
            editor.test_execute_event(event).await.unwrap();
        }
        assert_eq!(editor.felix.session.count(), None);

        for event in [key('2'), key(' '), key('f')] {
            editor.test_execute_event(event).await.unwrap();
        }
        assert!(editor.current_dialog.is_some());
        editor.test_execute_event(escape).await.unwrap();
        editor.test_execute_event(key('l')).await.unwrap();
        assert_eq!(editor.window().cx, 1);

        for event in [key(' '), key('2'), Event::Paste("X".into()), key('l')] {
            editor.test_execute_event(event).await.unwrap();
        }
        assert_eq!(
            editor.current_buffer().contents_snapshot().to_string(),
            "0XX123456789\n"
        );
        assert_eq!(editor.window().cx, 3);
    }

    #[tokio::test]
    async fn asynchronous_picker_cancels_document_arguments_counts_and_search_previews() {
        let (mut editor, mut frame, mut runtime) = fixture_editor("start and target\n");
        let key = |ch| Event::Key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        for prefix in ["2", "2f", "mi", "/target"] {
            for ch in prefix.chars() {
                editor.test_execute_event(key(ch)).await.unwrap();
            }
            editor
                .execute(&Action::FilePicker, &mut frame, &mut runtime)
                .await
                .unwrap();
            assert!(editor.current_dialog.is_some());
            editor
                .test_execute_event(Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)))
                .await
                .unwrap();
            assert!(editor.current_dialog.is_none());
            assert!(!editor.felix.session.awaiting_input());
            assert_eq!(editor.felix.session.count(), None);
            editor.test_execute_event(key('l')).await.unwrap();
            assert_eq!(editor.window().cx, 1, "{prefix}");
            editor.test_execute_event(key('h')).await.unwrap();
        }
    }

    #[tokio::test]
    async fn native_prefix_cannot_open_a_picker_after_a_document_switch() {
        let (mut editor, mut frame, _) = fixture_editor("first document\n");
        let key = |ch| Event::Key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        for event in [key('2'), key(' ')] {
            editor.test_execute_event(event).await.unwrap();
        }
        editor.set_current_buffer(&mut frame, 1).await.unwrap();
        // f is a fresh find in the second document, rather than Space f in the first.
        editor.test_execute_event(key('f')).await.unwrap();
        assert!(editor.current_dialog.is_none());
        editor.test_execute_event(key('b')).await.unwrap();
        assert_eq!(editor.window().cx, 6);
        assert_eq!(editor.felix.session.count(), None);
    }

    #[tokio::test]
    async fn agreed_leader_actions_resolve_through_document_input() {
        let (mut editor, mut frame, mut runtime) = fixture_editor("abc");
        for (key, action) in [
            ('f', Action::FilePicker),
            ('a', Action::CodeAction),
            ('e', Action::PluginCommand("NeoTree".into())),
            ('=', Action::FormatDocument),
            ('d', Action::FelixDocumentDiagnostics),
        ] {
            let press = |c| Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
            let event = press(' ');
            let leader = editor
                .handle_event_with_runtime(&event, Some(&runtime))
                .unwrap()
                .unwrap();
            editor
                .handle_key_action(&event, &leader, &mut frame, &mut runtime)
                .await
                .unwrap();
            assert_eq!(
                editor
                    .handle_event_with_runtime(&press(key), Some(&runtime))
                    .unwrap(),
                Some(KeyAction::Single(action))
            );
        }
    }

    #[tokio::test]
    async fn change_two_matches_matches_reference_at_every_key() {
        let fixture: Vec<Value> = serde_json::from_str(include_str!(
            "../../scripts/felix/fixtures/change-two-matches.json"
        ))
        .unwrap();
        replay("change-two-matches", "foo foo\n", &fixture, None).await;
    }

    #[tokio::test]
    async fn motions_match_reference_at_every_key() {
        // CI supplies a fresh capture. The checked fixture also runs offline.
        let capture = match std::env::var_os("FELIX_SCENARIOS") {
            Some(path) => std::fs::read_to_string(path).expect("read live reference"),
            None => include_str!("../../scripts/felix/fixtures/motions.json").into(),
        };
        replay_suite(&capture).await;
    }

    #[tokio::test]
    async fn registers_match_reference_at_every_key() {
        replay_suite(include_str!("../../scripts/felix/fixtures/registers.json")).await;
    }

    #[tokio::test]
    async fn felix_native_highlights_select_utf16_ranges_and_discard_stale_responses() {
        let (mut editor, _, _) = named_fixture_editor("example.rs", "😀x x\r\n");
        chars(&mut editor, "3l").await;
        let owner = editor.felix_owner().unwrap();
        editor.felix.highlight_request = Some((23, owner));
        let highlight = |start, end| {
            json!({"range":{
                "start":{"line":0,"character":start},"end":{"line":0,"character":end}
            }})
        };
        let response = ResponseMessage {
            id: 23,
            result: json!([
                highlight(4, 5),
                highlight(2, 3),
                highlight(4, 5),
                highlight(1, 2),
                highlight(6, 8)
            ]),
            request: None,
        };
        assert!(editor.apply_felix_highlights(&response));
        let selected = editor.felix_active_selection().unwrap();
        assert_eq!(
            selected.ranges(),
            &[
                FelixRange { anchor: 1, head: 2 },
                FelixRange { anchor: 3, head: 4 }
            ]
        );
        assert_eq!(selected.primary_index(), 1);
        editor.felix.highlight_request = Some((23, owner));
        chars(&mut editor, "h").await;
        let moved = editor.felix_active_selection().unwrap().clone();
        assert!(editor.apply_felix_highlights(&response));
        assert_eq!(editor.felix_active_selection().unwrap(), &moved);
        assert!(!editor.apply_felix_highlights(&response));
        editor.felix.highlight_request = Some((24, editor.felix_owner().unwrap()));
        assert!(!editor.finish_felix_highlight_error(23, "unrelated"));
        assert!(editor.finish_felix_highlight_error(24, "server closed"));
        assert_eq!(editor.last_error.as_deref(), Some("server closed"));
    }

    #[tokio::test]
    async fn felix_native_changed_file_picker_opens_nested_untracked_file() {
        let root = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            assert!(std::process::Command::new("git")
                .arg("-C")
                .arg(root.path())
                .args(args)
                .output()
                .unwrap()
                .status
                .success());
        };
        git(&["init", "-q"]);
        std::fs::write(root.path().join(".gitignore"), "ignored\n").unwrap();
        std::fs::write(root.path().join("ignored"), "").unwrap();
        std::fs::create_dir(root.path().join("dir")).unwrap();
        std::fs::write(root.path().join("dir/needle.txt"), "found\n").unwrap();
        std::fs::write(root.path().join("staged"), "").unwrap();
        git(&["add", ".gitignore", "staged"]);
        let (mut editor, mut frame, mut runtime) = fixture_editor("current\n");
        editor.statusline_git_cache.working_directory = root.path().join("dir");
        for key in " gneedle".chars() {
            editor
                .process_editor_event(
                    Event::Key(KeyEvent::new(KeyCode::Char(key), KeyModifiers::NONE)),
                    &mut frame,
                    &mut runtime,
                    EventRenderMode::Immediate,
                )
                .await
                .unwrap();
        }
        let (_, job) = editor.felix.changed_files_job.take().unwrap();
        job.await.unwrap();
        editor
            .service_background(&mut frame, &mut runtime)
            .await
            .unwrap();
        assert!(editor.current_dialog.is_some());
        editor
            .test_execute_event(Event::Key(KeyEvent::new(
                KeyCode::Enter,
                KeyModifiers::NONE,
            )))
            .await
            .unwrap();
        assert_eq!(editor.current_buffer().contents(), "found\n");
        assert!(editor
            .current_buffer()
            .file
            .as_deref()
            .unwrap()
            .ends_with("dir/needle.txt"));
    }

    #[tokio::test]
    async fn felix_native_range_format_reports_reference_errors_and_preserves_selections() {
        let (mut editor, _, _) = fixture_editor("one one\n");
        chars(&mut editor, "=").await;
        assert_eq!(
            editor.last_error.as_deref(),
            Some("No configured language server supports range formatting")
        );
        chars(&mut editor, "%sone").await;
        editor
            .test_execute_event(Event::Key(KeyEvent::new(
                KeyCode::Enter,
                KeyModifiers::NONE,
            )))
            .await
            .unwrap();
        let before = editor.felix_active_selection().unwrap().clone();
        chars(&mut editor, "=").await;
        assert_eq!(
            editor.last_error.as_deref(),
            Some("format_selections only supports a single selection for now")
        );
        assert_eq!(editor.felix_active_selection(), Some(&before));
        assert_eq!(editor.current_buffer().contents(), "one one\n");
    }

    #[tokio::test]
    async fn felix_native_comments_match_reference_at_every_key() {
        replay_suite(include_str!("../../scripts/felix/fixtures/comments.json")).await;
    }

    #[tokio::test]
    async fn unbound_modified_keys_insert_their_character_in_insert_mode() {
        let (mut editor, _, _) = fixture_editor("x\n");
        chars(&mut editor, "a").await;
        for (code, modifiers) in [
            (KeyCode::Char('-'), KeyModifiers::ALT),
            (KeyCode::Char('C'), KeyModifiers::ALT | KeyModifiers::SHIFT),
            (KeyCode::Char('i'), KeyModifiers::CONTROL),
            (KeyCode::Char('('), KeyModifiers::ALT),
        ] {
            editor
                .test_execute_event(Event::Key(KeyEvent::new(code, modifiers)))
                .await
                .unwrap();
        }
        assert_eq!(editor.current_buffer().contents(), "x-Ci()\n");
    }

    async fn helix_keys(editor: &mut Editor, keys: &str) {
        for key in felix_core::parse_keys(keys).unwrap() {
            let mut event = super::macros::terminal_key(key);
            if matches!(event.code, KeyCode::Char(c) if c.is_uppercase()) {
                event.modifiers |= KeyModifiers::SHIFT;
            }
            editor.test_execute_event(Event::Key(event)).await.unwrap();
        }
    }

    #[tokio::test]
    async fn helix_typed_commands_edit_the_selections() {
        let cases = [
            ("b\nc\na\n", "%<A-s>:sort<ret>", "a\nb\nc\n"),
            ("b\nc\na\n", "%<A-s>:sort -r<ret>", "c\nb\na\n"),
            ("B\na\nC\n", "%<A-s>:sort -i<ret>", "a\nB\nC\n"),
            ("b a\n", "x:sort<ret>", "b a\n"),
            (
                "one two three four\n",
                "x:reflow 9<ret>",
                "one two\nthree\nfour\n",
            ),
            ("one\nthree\n", "x:goto 2<ret>d", "one\nhree\n"),
            ("one\ntwo\n", ":9<ret>d", "one\nwo\n"),
            ("abc\n", "ifoo<esc>:earlier<ret>", "abc\n"),
            ("abc\n", "ifoo<esc>u:later<ret>", "fooabc\n"),
        ];
        for (text, keys, expected) in cases {
            let (mut editor, _, _) = fixture_editor(text);
            helix_keys(&mut editor, keys).await;
            assert_eq!(
                editor.current_buffer().contents(),
                expected,
                "{keys:?} in {text:?}"
            );
        }
    }

    #[tokio::test]
    async fn helix_language_edits_match_helix() {
        // (file, text, keys, text after, primary (anchor, head) after)
        let cases = [
            // Helix indents Markdown with two spaces by default.
            ("example.md", "a\n", "<gt>", "  a\n", (2, 3)),
            // Backspace between an auto-pair deletes both characters.
            ("example.md", "#\n", "i(<backspace><esc>", "#\n", (0, 1)),
            // A tree-sitter motion with nothing to visit still sets its direction.
            ("example.md", "ab\n", "[f", "ab\n", (1, 0)),
            ("example.md", "abc\n", "lvh[f", "abc\n", (2, 3)),
            // Leaving an append on an opened blank line restores the selection.
            (
                "example.ts",
                "a;\n\nb\n",
                "gla<ret><esc>",
                "a;\n\n\nb\n",
                (1, 3),
            ),
        ];
        for (file, text, keys, expected, (anchor, head)) in cases {
            let (mut editor, _, _) = named_fixture_editor(file, text);
            helix_keys(&mut editor, keys).await;
            assert_eq!(
                editor.current_buffer().contents(),
                expected,
                "{keys:?} in {text:?}"
            );
            let primary = editor.felix_active_selection().unwrap().primary();
            assert_eq!(
                (primary.anchor, primary.head),
                (anchor, head),
                "{keys:?} in {text:?}"
            );
        }
    }

    #[tokio::test]
    async fn leaving_an_opened_blank_line_restores_its_indent_like_helix() {
        // Helix removes the whitespace of a line that the Insert session only opened.
        let cases = [
            ("\tindented\nnext\n", "o<esc>", "\tindented\n\nnext\n"),
            ("\tindented\nnext\n", "o<esc>u", "\tindented\nnext\n"),
            ("one\n\tindented\n", "jO<esc>", "one\n\n\tindented\n"),
            // An insertion at the start or end of the document is not restored.
            ("\tindented\n", "O<esc>", "\t\n\tindented\n"),
            ("\tlast", "o<esc>", "\tlast\n\t"),
            // Typed text keeps the indentation, rounded to whole indent units.
            ("\t x\n", "oz<esc>", "\t x\n\tz\n"),
        ];
        for (text, keys, expected) in cases {
            let (mut editor, _, _) = fixture_editor(text);
            for key in felix_core::parse_keys(keys).unwrap() {
                editor
                    .test_execute_event(Event::Key(super::macros::terminal_key(key)))
                    .await
                    .unwrap();
            }
            assert_eq!(
                editor.current_buffer().contents(),
                expected,
                "{keys:?} in {text:?}"
            );
        }
    }

    #[tokio::test]
    async fn plain_text_indents_with_a_tab_and_languages_keep_their_width() {
        let (mut editor, _, _) = fixture_editor("hello\n");
        chars(&mut editor, ">").await;
        assert_eq!(editor.current_buffer().contents(), "\thello\n");
        let (mut editor, _, _) = named_fixture_editor("example.py", "hello\n");
        chars(&mut editor, ">").await;
        assert_eq!(editor.current_buffer().contents(), "    hello\n");
        let (mut editor, _, _) = fixture_editor("a\n  b\n");
        chars(&mut editor, ">").await;
        assert_eq!(editor.current_buffer().contents(), "  a\n  b\n");
    }

    #[tokio::test]
    async fn macros_match_reference_at_every_key() {
        replay_suite(include_str!("../../scripts/felix/fixtures/macros.json")).await;
    }

    #[tokio::test]
    async fn oversized_syntax_documents_keep_selection_and_report_the_error() {
        let source = format!("(abc)\n{}", "// long line\n".repeat(165_000));
        let (mut editor, _, _) = named_fixture_editor("large.rs", &source);
        chars(&mut editor, "l").await;
        let original = editor.felix.selections.clone();
        for sequence in ["]f", "mdm"] {
            chars(&mut editor, sequence).await;
            assert_eq!(editor.felix.selections, original);
            assert_eq!(editor.current_buffer().contents(), source);
            assert!(!editor.felix.session.awaiting_input());
            assert!(editor
                .last_error
                .as_deref()
                .is_some_and(|m| m.contains("larger than")));
        }
    }

    #[tokio::test]
    async fn structure_matches_reference_at_every_key() {
        replay_suite(include_str!("../../scripts/felix/fixtures/structure.json")).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shell_jobs_reject_stale_selections_and_resume_only_their_own_macro() {
        let root = tempfile::tempdir().unwrap();
        let (mut editor, mut frame, mut runtime) = fixture_editor("abc\n");
        editor.statusline_git_cache.working_directory = root.path().into();
        let command = "while [ ! -e ready ]; do sleep .01; done; printf X";
        async fn submit(editor: &mut Editor) {
            editor
                .test_execute_event(Event::Key(KeyEvent::new(
                    KeyCode::Enter,
                    KeyModifiers::NONE,
                )))
                .await
                .unwrap();
        }
        async fn finish(editor: &mut Editor, frame: &mut RenderBuffer, runtime: &mut Runtime) {
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                while editor.felix.shell_job.is_some() {
                    editor.service_felix_shell(frame, runtime).await.unwrap();
                    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
                }
            })
            .await
            .unwrap();
        }
        chars(&mut editor, "|").await;
        editor
            .test_execute_event(Event::Paste(command.into()))
            .await
            .unwrap();
        submit(&mut editor).await;
        chars(&mut editor, "l").await;
        std::fs::write(root.path().join("ready"), []).unwrap();
        finish(&mut editor, &mut frame, &mut runtime).await;
        assert_eq!(editor.current_buffer().contents(), "abc\n");
        assert!(editor.last_error.as_deref().unwrap().contains("Discarded"));
        chars(&mut editor, "|").await;
        editor
            .test_execute_event(Event::Paste("printf elsewhere".into()))
            .await
            .unwrap();
        submit(&mut editor).await;
        chars(&mut editor, "gn").await;
        finish(&mut editor, &mut frame, &mut runtime).await;
        assert_eq!(editor.current_buffer().contents(), "other buffer\n");
        chars(&mut editor, "gp").await;
        assert_eq!(editor.current_buffer().contents(), "abc\n");
        editor
            .felix
            .registers
            .write('a', vec!["|printf X<ret>lrY".into()]);
        chars(&mut editor, "\"aq").await;
        assert!(editor.felix.shell_job.is_some());
        finish(&mut editor, &mut frame, &mut runtime).await;
        assert_eq!(editor.current_buffer().contents(), "aXY\n");
        editor
            .felix
            .registers
            .write('b', vec!["|sleep 30<ret>rN".into()]);
        chars(&mut editor, "\"bq").await;
        editor
            .test_execute_event(Event::Key(KeyEvent::new(
                KeyCode::Char('c'),
                KeyModifiers::CONTROL,
            )))
            .await
            .unwrap();
        assert!(editor.felix.shell_job.is_none());
        assert_eq!(editor.current_buffer().contents(), "aXY\n");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn closing_the_originating_split_stops_the_shell_process_and_frees_the_job() {
        let root = tempfile::tempdir().unwrap();
        let (mut editor, _, _) = fixture_editor("abc\n");
        editor.statusline_git_cache.working_directory = root.path().into();
        editor
            .test_execute_production_action(Action::SplitVertical)
            .await
            .unwrap();
        chars(&mut editor, "|").await;
        editor
            .test_execute_event(Event::Paste("echo $$ > child; exec sleep 30".into()))
            .await
            .unwrap();
        editor
            .test_execute_event(Event::Key(KeyEvent::new(
                KeyCode::Enter,
                KeyModifiers::NONE,
            )))
            .await
            .unwrap();
        let deadline = std::time::Duration::from_secs(5);
        let pid = tokio::time::timeout(deadline, async {
            loop {
                if let Ok(contents) = std::fs::read_to_string(root.path().join("child")) {
                    if let Ok(id) = contents.trim().parse::<i32>() {
                        break nix::unistd::Pid::from_raw(id);
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        editor
            .test_execute_production_action(Action::CloseWindow)
            .await
            .unwrap();
        assert!(editor.felix.shell_job.is_none());
        tokio::time::timeout(deadline, async {
            while nix::sys::signal::kill(pid, None).is_ok() {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("closing the split killed and reaped the child");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shell_matches_reference_at_every_key() {
        replay_suite(include_str!("../../scripts/felix/fixtures/shell.json")).await;
    }

    fn nav_range(editor: &Editor) -> FelixRange {
        let (doc, view, _, _) = editor.felix_owner().unwrap();
        editor.felix.selections[&(doc, view)].primary()
    }

    #[tokio::test]
    async fn navigation_diagnostics_convert_utf16_and_select_in_motion_order() {
        let (mut editor, _, _) = fixture_editor("a😀b\nlater\n");
        let uri = editor.current_uri().unwrap().unwrap();
        let diagnostic = |line, start, end| {
            serde_json::from_value(json!({
            "range":{"start":{"line":line,"character":start},"end":{"line":line,"character":end}},
            "message":"test diagnostic"
        })).unwrap()
        };
        // Server order can differ from document order.
        editor
            .diagnostics
            .insert(uri, vec![diagnostic(1, 0, 4), diagnostic(0, 3, 4)]);
        chars(&mut editor, "]d").await;
        assert_eq!(nav_range(&editor), FelixRange { anchor: 2, head: 3 });
        chars(&mut editor, "]D").await;
        assert_eq!(nav_range(&editor), FelixRange { anchor: 4, head: 8 });
        chars(&mut editor, "[D").await;
        assert_eq!(nav_range(&editor), FelixRange { anchor: 2, head: 3 });
    }

    #[tokio::test]
    async fn navigation_diff_uses_committed_base_and_unsaved_buffer() {
        let root = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            assert!(std::process::Command::new("git")
                .current_dir(root.path())
                .args(args)
                .output()
                .unwrap()
                .status
                .success())
        };
        git(&["init", "-q"]);
        git(&["config", "core.autocrlf", "false"]);
        let path = root.path().join("sample.txt");
        std::fs::write(&path, "top\nfirst\nmiddle\nlast\nend\n").unwrap();
        git(&["add", "sample.txt"]);
        git(&[
            "-c",
            "user.name=Felix",
            "-c",
            "user.email=felix@example.invalid",
            "commit",
            "-qm",
            "base",
        ]);
        std::fs::write(&path, "top\nsaved\nmiddle\nlast\nend\n").unwrap();
        git(&["add", "sample.txt"]);
        let (mut editor, _, _) =
            named_fixture_editor(path.to_str().unwrap(), "top\nsaved\nmiddle\nunsaved\nend\n");
        chars(&mut editor, "]g").await;
        assert_eq!(
            nav_range(&editor),
            FelixRange {
                anchor: 4,
                head: 10
            }
        );
        chars(&mut editor, "8]g").await;
        assert_eq!(
            nav_range(&editor),
            FelixRange {
                anchor: 17,
                head: 25
            }
        );
        chars(&mut editor, "[g").await;
        assert_eq!(
            nav_range(&editor),
            FelixRange {
                anchor: 10,
                head: 4
            }
        );
        chars(&mut editor, ";mig").await;
        let range = nav_range(&editor);
        assert_eq!((range.start(), range.end()), (4, 10));
    }

    #[tokio::test]
    async fn navigation_gf_resolves_a_quoted_path_relative_to_document() {
        let root = tempfile::tempdir().unwrap();
        let main = root.path().join("main.txt");
        let dest = root.path().join("second.txt");
        std::fs::write(&main, "\"second.txt\"\n").unwrap();
        std::fs::write(&dest, "destination\n").unwrap();
        let (mut editor, _, _) = named_fixture_editor(main.to_str().unwrap(), "\"second.txt\"\n");
        chars(&mut editor, "gf").await;
        assert_eq!(
            editor.current_buffer().contents_snapshot().to_string(),
            "destination\n"
        );
        chars(&mut editor, "ga").await;
        assert_eq!(
            editor.current_buffer().contents_snapshot().to_string(),
            "\"second.txt\"\n"
        );
    }

    #[tokio::test]
    async fn navigation_modified_history_and_alternate_are_view_local() {
        let (mut editor, _, _) = fixture_editor("text\n");
        chars(&mut editor, "iX").await;
        editor
            .test_execute_event(Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)))
            .await
            .unwrap();
        chars(&mut editor, "gn").await;
        assert_eq!(editor.current_file_name().as_deref(), Some("other.txt"));
        chars(&mut editor, "gm").await;
        assert_eq!(editor.current_file_name().as_deref(), Some("example.txt"));
        chars(&mut editor, " wv").await;
        // The new view has never left a document.
        chars(&mut editor, "ga").await;
        assert_eq!(editor.current_file_name().as_deref(), Some("example.txt"));
        chars(&mut editor, "gn").await;
        chars(&mut editor, " whga").await;
        // Switching the document in the right split did not replace the left
        // view's own most recently accessed document.
        assert_eq!(editor.current_file_name().as_deref(), Some("other.txt"));
    }

    #[tokio::test]
    async fn navigation_split_files_and_transpose_preserve_focused_window() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source.txt");
        let filename = "destination.txt";
        std::fs::write(&source, filename).unwrap();
        std::fs::write(root.path().join(filename), "target\n").unwrap();
        for (key, vertical) in [('f', false), ('F', true)] {
            let (mut editor, _, _) = named_fixture_editor(source.to_str().unwrap(), filename);
            let window_prefix =
                Event::Key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
            editor
                .test_execute_event(window_prefix.clone())
                .await
                .unwrap();
            chars(&mut editor, &key.to_string()).await;
            assert_eq!(editor.window_manager.windows().len(), 2);
            assert_eq!(
                editor.current_buffer().contents_snapshot().to_string(),
                "target\n"
            );
            let id = editor.window_manager.active_stable_window_id();
            let position = editor.window_manager.active_window().unwrap().position;
            assert_eq!(position.x > 0, vertical);
            editor.test_execute_event(window_prefix).await.unwrap();
            editor
                .test_execute_event(Event::Key(KeyEvent::new(
                    KeyCode::Char('t'),
                    KeyModifiers::CONTROL,
                )))
                .await
                .unwrap();
            assert_eq!(editor.window_manager.active_stable_window_id(), id);
            let transposed = editor.window_manager.active_window().unwrap().position;
            assert_eq!(transposed.x > 0, !vertical);
            chars(&mut editor, " wt").await;
            assert_eq!(
                editor.window_manager.active_window().unwrap().position,
                position
            );
        }
    }

    #[tokio::test]
    async fn navigation_jump_labels_are_drawn_and_removed_after_cancel() {
        let (mut editor, mut frame, mut runtime) = fixture_editor("one two three\n");
        editor.terminal_output_enabled = true;
        for key in ["g", "w"] {
            let owner = editor.felix_owner().unwrap();
            editor
                .execute_felix(Input::Key(key), owner, &mut frame, &mut runtime)
                .await
                .unwrap();
        }
        let text_frame = |frame: &RenderBuffer| frame.cells.iter().map(|c| c.c).collect::<String>();
        assert!(text_frame(&frame).contains("one aao abree"));
        let owner = editor.felix_owner().unwrap();
        editor
            .execute_felix(Input::Key("<esc>"), owner, &mut frame, &mut runtime)
            .await
            .unwrap();
        assert!(text_frame(&frame).contains("one two three"));
    }

    #[test]
    fn navigation_routes_lsp_location_links_for_all_destinations() {
        let (mut editor, _, _) = fixture_editor("abc\n");
        for method in [
            "textDocument/definition",
            "textDocument/declaration",
            "textDocument/typeDefinition",
            "textDocument/implementation",
        ] {
            let link = json!([{"targetUri":"file:///tmp/felix-lsp.rs","targetSelectionRange":{
                "start":{"line":4,"character":3},"end":{"line":4,"character":6}}}]);
            let response = InboundMessage::Message(ResponseMessage {
                id: 42,
                result: link,
                request: Some(crate::lsp::Request::new(method, json!({}))),
            });
            editor
                .felix
                .definition_owners
                .insert(42, editor.felix_owner().unwrap());
            let action = editor.handle_lsp_message(&response, Some(method.into()));
            assert!(
                matches!(action,Some(Action::OpenLocation(location,_)) if location.path.ends_with("felix-lsp.rs") && location.line==4 && location.column==3 && location.column_encoding==plugin::LocationColumnEncoding::Utf16)
            );
        }
    }

    #[tokio::test]
    async fn navigation_to_a_definition_without_a_server_leaves_nothing_pending() {
        let (mut editor, _, _) = fixture_editor("abc\n");
        chars(&mut editor, "gd").await;
        assert!(editor.pending_definition_requests.is_empty());
        assert!(editor.felix.definition_owners.is_empty());
        assert!(editor
            .last_error
            .as_deref()
            .is_some_and(|text| text.contains("no language server is available")));
    }

    #[tokio::test]
    async fn navigation_stale_lsp_destinations_are_discarded_and_multiple_hits_open_a_picker() {
        let (mut editor, _, _) = fixture_editor("abc\n");
        let method = "textDocument/implementation";
        let root = tempfile::tempdir().unwrap();
        let loc = |name: &str| {
            let path = root.path().join(name);
            std::fs::write(&path, "😀sample\n").unwrap();
            json!({"uri":crate::lsp::file_uri(&path).unwrap(),"range":{"start":{"line":0,"character":2},"end":{"line":0,"character":3}}})
        };
        let response = InboundMessage::Message(ResponseMessage {
            id: 24,
            result: json!([loc("a.rs"), loc("b.rs")]),
            request: Some(crate::lsp::Request::new(method, json!({}))),
        });
        editor
            .felix
            .definition_owners
            .insert(24, editor.felix_owner().unwrap());
        chars(&mut editor, "gn").await;
        assert!(editor
            .handle_lsp_message(&response, Some(method.into()))
            .is_none());
        assert!(editor.current_dialog.is_none());
        editor
            .felix
            .definition_owners
            .insert(24, editor.felix_owner().unwrap());
        assert!(matches!(
            editor.handle_lsp_message(&response, Some(method.into())),
            Some(Action::ShowDialog)
        ));
        assert!(editor.current_dialog.is_some());
        editor
            .test_execute_event(Event::Key(KeyEvent::new(
                KeyCode::Enter,
                KeyModifiers::NONE,
            )))
            .await
            .unwrap();
        assert_eq!(
            Path::new(&editor.current_file_name().unwrap())
                .file_name()
                .unwrap(),
            "a.rs"
        );
        assert_eq!(editor.cursor_text_position(), TextPosition::new(0, 1));
    }

    async fn ctrl(editor: &mut Editor, ch: char) {
        editor
            .test_execute_event(Event::Key(KeyEvent::new(
                KeyCode::Char(ch),
                KeyModifiers::CONTROL,
            )))
            .await
            .unwrap();
    }

    async fn alt(editor: &mut Editor, ch: char) {
        editor
            .test_execute_event(Event::Key(KeyEvent::new(
                KeyCode::Char(ch),
                KeyModifiers::ALT,
            )))
            .await
            .unwrap();
    }

    fn cursor(editor: &Editor) -> TextPosition {
        editor.cursor_text_position()
    }

    #[tokio::test]
    async fn helix_jumplist_returns_from_goto_last_modification() {
        let text: String = (1..=40).map(|n| format!("line {n}\n")).collect();
        let (mut editor, _, _) = fixture_editor(&text);
        chars(&mut editor, "ix").await;
        editor
            .test_execute_event(Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)))
            .await
            .unwrap();
        chars(&mut editor, "jjjjj").await;
        assert_eq!(cursor(&editor).line, 5);
        // Character motion does not populate the list, so Ctrl-o stays put.
        ctrl(&mut editor, 'o').await;
        assert_eq!(cursor(&editor).line, 5);

        chars(&mut editor, "g.").await;
        assert_ne!(
            cursor(&editor).line,
            5,
            "g. should leave the line it jumped from"
        );
        ctrl(&mut editor, 'o').await;
        assert_eq!(cursor(&editor).line, 5);

        chars(&mut editor, "gg").await;
        assert_eq!(cursor(&editor).line, 0);
        ctrl(&mut editor, 'o').await;
        assert_eq!(cursor(&editor).line, 5);
    }

    #[tokio::test]
    async fn helix_jumplist_ignores_jumps_that_do_not_land() {
        let text: String = (1..=20).map(|n| format!("line {n}\n")).collect();
        let (mut editor, _, _) = fixture_editor(&text);
        chars(&mut editor, "jjjjj").await;
        chars(&mut editor, "g.]d").await;
        chars(&mut editor, "jjj").await;
        assert_eq!(cursor(&editor).line, 8);
        ctrl(&mut editor, 'o').await;
        assert_eq!(cursor(&editor).line, 8);
    }

    #[tokio::test]
    async fn helix_jumplist_records_diagnostic_column_label_buffer_and_location_jumps() {
        let text: String = (0..12).map(|n| format!("line {n}\n")).collect();
        let (mut editor, _, _) = fixture_editor(&text);
        let uri = editor.current_uri().unwrap().unwrap();
        editor.diagnostics.insert(
            uri,
            vec![serde_json::from_value(json!({
                "range": {
                    "start": {"line": 9, "character": 0},
                    "end": {"line": 9, "character": 4}
                },
                "message": "later"
            }))
            .unwrap()],
        );
        chars(&mut editor, "jjjjj").await;
        assert_eq!(cursor(&editor).line, 5);
        chars(&mut editor, "]d").await;
        assert_eq!(cursor(&editor).line, 9);
        ctrl(&mut editor, 'o').await;
        assert_eq!(cursor(&editor).line, 5);

        let (mut editor, _, _) = fixture_editor("abcdefghijklmnopqrstuvwxyz\n");
        chars(&mut editor, "5g|").await;
        assert_eq!(cursor(&editor).character, 4);
        ctrl(&mut editor, 'o').await;
        assert_eq!(cursor(&editor), TextPosition::new(0, 0));

        let (mut editor, _, _) = fixture_editor("one two three\n");
        chars(&mut editor, "gwaa").await;
        assert_ne!(cursor(&editor).character, 0);
        ctrl(&mut editor, 'o').await;
        assert_eq!(cursor(&editor), TextPosition::new(0, 0));

        let (mut editor, _, _) = fixture_editor("a\nb\nc\nd\ne\nf\n");
        chars(&mut editor, "jjjj").await;
        assert_eq!(cursor(&editor).line, 4);
        chars(&mut editor, "gn").await;
        assert_eq!(
            std::path::Path::new(&editor.current_file_name().unwrap())
                .file_name()
                .unwrap(),
            "other.txt"
        );
        ctrl(&mut editor, 'o').await;
        assert_eq!(
            std::path::Path::new(&editor.current_file_name().unwrap())
                .file_name()
                .unwrap(),
            "example.txt"
        );
        assert_eq!(cursor(&editor).line, 4);

        let root = tempfile::tempdir().unwrap();
        let here = root.path().join("here.txt");
        let there = root.path().join("there.txt");
        let here_text = "h0\nh1\nh2\nh3\nh4\nh5\n";
        std::fs::write(&here, here_text).unwrap();
        std::fs::write(&there, "t0\nt1\nt2\nt3\n").unwrap();
        let (mut editor, _, _) = named_fixture_editor(here.to_str().unwrap(), here_text);
        chars(&mut editor, "jjjj").await;
        editor
            .test_execute_production_action(Action::OpenLocation(
                plugin::PluginLocation {
                    path: there.to_string_lossy().into_owned(),
                    line: 2,
                    column: 0,
                    column_encoding: plugin::LocationColumnEncoding::Utf8Byte,
                },
                plugin::OpenLocationTarget::Current,
            ))
            .await
            .unwrap();
        assert_eq!(
            std::path::Path::new(&editor.current_file_name().unwrap())
                .file_name()
                .unwrap(),
            "there.txt"
        );
        assert_eq!(cursor(&editor).line, 2);
        ctrl(&mut editor, 'o').await;
        assert_eq!(
            std::path::Path::new(&editor.current_file_name().unwrap())
                .file_name()
                .unwrap(),
            "here.txt"
        );
        assert_eq!(cursor(&editor).line, 4);
    }

    #[tokio::test]
    async fn helix_jumplist_records_syntax_and_change_motions_but_not_tree_expansion() {
        let source = "fn first(one: i32, two: i32) { say(\"a)b\", two); }\n// café\nstruct Last { value: i32 }\nfn second() {}\n";
        let (mut editor, _, _) = named_fixture_editor("example.rs", source);
        chars(&mut editor, "]f").await;
        assert_ne!(nav_range(&editor).start(), 0);
        ctrl(&mut editor, 'o').await;
        assert_eq!(nav_range(&editor).start(), 0);

        chars(&mut editor, "4l").await;
        let before = nav_range(&editor);
        alt(&mut editor, 'o').await;
        let expanded = nav_range(&editor);
        assert_ne!(expanded, before);
        ctrl(&mut editor, 'o').await;
        assert_eq!(nav_range(&editor), expanded);

        let root = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            assert!(std::process::Command::new("git")
                .current_dir(root.path())
                .args(args)
                .output()
                .unwrap()
                .status
                .success());
        };
        git(&["init", "-q"]);
        git(&["config", "core.autocrlf", "false"]);
        let path = root.path().join("sample.txt");
        std::fs::write(&path, "alpha\nbeta\n").unwrap();
        git(&["add", "sample.txt"]);
        git(&[
            "-c",
            "user.name=Felix",
            "-c",
            "user.email=felix@example.invalid",
            "commit",
            "-qm",
            "base",
        ]);
        let (mut editor, _, _) = named_fixture_editor(path.to_str().unwrap(), "alpha\nCHANGED\n");
        chars(&mut editor, "]g").await;
        assert_ne!(nav_range(&editor).start(), 0);
        ctrl(&mut editor, 'o').await;
        assert_eq!(nav_range(&editor).start(), 0);
    }

    async fn ex(editor: &mut Editor, command: &str) {
        editor
            .test_execute_event(Event::Key(KeyEvent::new(
                KeyCode::Char(':'),
                KeyModifiers::NONE,
            )))
            .await
            .unwrap();
        for ch in command.chars() {
            editor
                .test_execute_event(Event::Key(KeyEvent::new(
                    KeyCode::Char(ch),
                    KeyModifiers::NONE,
                )))
                .await
                .unwrap();
        }
        editor
            .test_execute_event(Event::Key(KeyEvent::new(
                KeyCode::Enter,
                KeyModifiers::NONE,
            )))
            .await
            .unwrap();
    }

    fn file_name(editor: &Editor) -> String {
        std::path::Path::new(&editor.current_file_name().unwrap())
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned()
    }

    fn show_picker(editor: &mut Editor, title: &str, action: Action) {
        let items = vec![PickerItem {
            id: "0".into(),
            label: title.into(),
            annotation: None,
            kind: Some("FilePath".into()),
            icon: None,
            detail: None,
            data: Value::Null,
            matches: Vec::new(),
            detail_matches: Vec::new(),
            preview: None,
        }];
        let picker = Picker::builder()
            .title(title)
            .structured_items(items)
            .select_action(move |_| action.clone())
            .build(editor);
        editor.current_dialog = Some(Box::new(picker));
    }

    async fn accept_picker(editor: &mut Editor) {
        editor
            .test_execute_event(Event::Key(KeyEvent::new(
                KeyCode::Enter,
                KeyModifiers::NONE,
            )))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn helix_jumplist_records_definition_references_and_picker_jumps() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("lib.rs");
        let text: String = (0..20).map(|n| format!("fn item_{n}() {{}}\n")).collect();
        std::fs::write(&source, &text).unwrap();
        let other = root.path().join("other.rs");
        std::fs::write(&other, "ref\n").unwrap();
        let (mut editor, _, _) = named_fixture_editor(source.to_str().unwrap(), &text);
        chars(&mut editor, "jjjjj").await;
        assert_eq!(cursor(&editor).line, 5);

        let uri = crate::lsp::file_uri(&source).unwrap();
        editor
            .felix
            .definition_owners
            .insert(7, editor.felix_owner().unwrap());
        let response = InboundMessage::Message(ResponseMessage {
            id: 7,
            result: json!({
                "uri": uri,
                "range": {
                    "start": {"line": 0, "character": 0},
                    "end": {"line": 0, "character": 2}
                }
            }),
            request: Some(crate::lsp::Request::new(
                "textDocument/definition",
                json!({}),
            )),
        });
        let action = editor
            .handle_lsp_message(&response, Some("textDocument/definition".into()))
            .expect("definition response");
        editor.test_execute_production_action(action).await.unwrap();
        assert_eq!(cursor(&editor).line, 0);
        ctrl(&mut editor, 'o').await;
        assert_eq!(cursor(&editor).line, 5);

        show_picker(
            &mut editor,
            "References",
            Action::OpenLocation(
                plugin::PluginLocation {
                    path: other.to_string_lossy().into_owned(),
                    line: 0,
                    column: 0,
                    column_encoding: plugin::LocationColumnEncoding::Utf8Byte,
                },
                plugin::OpenLocationTarget::Current,
            ),
        );
        accept_picker(&mut editor).await;
        assert_eq!(file_name(&editor), "other.rs");
        ctrl(&mut editor, 'o').await;
        assert_eq!(file_name(&editor), "lib.rs");
        assert_eq!(cursor(&editor).line, 5);

        let picked = root.path().join("picked.rs");
        std::fs::write(&picked, "picked\n").unwrap();
        chars(&mut editor, "jj").await;
        let before = cursor(&editor);
        show_picker(
            &mut editor,
            "Files",
            Action::OpenFile(picked.to_string_lossy().into_owned()),
        );
        accept_picker(&mut editor).await;
        assert_eq!(file_name(&editor), "picked.rs");
        ctrl(&mut editor, 'o').await;
        assert_eq!(file_name(&editor), "lib.rs");
        assert_eq!(cursor(&editor), before);
    }

    #[tokio::test]
    async fn helix_jumplist_records_goto_with_and_without_a_selection() {
        let text: String = (1..=20).map(|n| format!("line {n}\n")).collect();
        let (mut editor, _, _) = fixture_editor(&text);
        chars(&mut editor, "jjj").await;
        assert_eq!(cursor(&editor).line, 3);
        ex(&mut editor, "10").await;
        assert_eq!(cursor(&editor).line, 9);
        ctrl(&mut editor, 'o').await;
        assert_eq!(cursor(&editor).line, 3);

        let (mut editor, _, _) = fixture_editor(&text);
        chars(&mut editor, "jjj").await;
        let (doc, view, _, _) = editor.felix_owner().unwrap();
        editor.felix.selections.remove(&(doc, view));
        assert_eq!(cursor(&editor).line, 3);
        ex(&mut editor, "goto 12").await;
        assert_eq!(cursor(&editor).line, 11);
        ctrl(&mut editor, 'o').await;
        assert_eq!(cursor(&editor).line, 3);
    }

    #[tokio::test]
    async fn helix_jumplist_records_follow_link_and_buffer_cycling() {
        let source = "[later](#later)\n\n\n\n\n\n\n\n\n## later\n";
        let (mut editor, _, _) = named_fixture_editor("notes.md", source);
        editor
            .test_execute_production_action(Action::FollowLink)
            .await
            .unwrap();
        assert!(
            cursor(&editor).line > 0,
            "follow link should leave the link"
        );
        let destination = cursor(&editor).line;
        ctrl(&mut editor, 'o').await;
        assert_eq!(cursor(&editor).line, 0);
        assert_ne!(cursor(&editor).line, destination);

        let (mut editor, _, _) = fixture_editor("a\nb\nc\nd\ne\nf\n");
        chars(&mut editor, "jjjj").await;
        assert_eq!(cursor(&editor).line, 4);
        ex(&mut editor, "bn").await;
        assert_eq!(file_name(&editor), "other.txt");
        ctrl(&mut editor, 'o').await;
        assert_eq!(file_name(&editor), "example.txt");
        assert_eq!(cursor(&editor).line, 4);

        let (mut editor, _, _) = fixture_editor("a\nb\nc\nd\ne\nf\n");
        chars(&mut editor, "jjjj").await;
        ex(&mut editor, "bp").await;
        assert_eq!(file_name(&editor), "other.txt");
        ctrl(&mut editor, 'o').await;
        assert_eq!(file_name(&editor), "example.txt");
        assert_eq!(cursor(&editor).line, 4);
    }

    #[tokio::test]
    async fn helix_jumplist_records_links_followed_into_a_destination_pane() {
        let source = "[first](#first)\n[second](#second)\n\n\n\n## first\n\n\n\n\n## second\n";
        let (mut editor, _, _) = named_fixture_editor("notes.md", source);
        let origin = editor.window_manager.active_stable_window_id().unwrap();
        editor
            .test_execute_production_action(Action::FollowLinkInSplit)
            .await
            .unwrap();
        editor.set_active_window(editor.window_manager.window_index(origin).unwrap());
        let target = editor.markdown_link_destination().unwrap();
        chars(&mut editor, "j").await;
        assert_eq!(cursor(&editor).line, 1);
        editor
            .test_execute_production_action(Action::FollowLink)
            .await
            .unwrap();
        editor.set_active_window(editor.window_manager.window_index(target).unwrap());
        assert_eq!(cursor(&editor).line, 10);
        ctrl(&mut editor, 'o').await;
        assert_eq!(cursor(&editor).line, 5);
    }

    #[tokio::test]
    async fn helix_jumplist_records_alternate_buffer() {
        let (mut editor, _, _) = fixture_editor("a\nb\nc\nd\ne\nf\n");
        ex(&mut editor, "bn").await;
        assert_eq!(file_name(&editor), "other.txt");
        chars(&mut editor, "jj").await;
        let line = cursor(&editor).line;
        editor
            .test_execute_production_action(Action::AlternateBuffer)
            .await
            .unwrap();
        assert_eq!(file_name(&editor), "example.txt");
        ctrl(&mut editor, 'o').await;
        assert_eq!(file_name(&editor), "other.txt");
        assert_eq!(cursor(&editor).line, line);
    }

    #[tokio::test]
    async fn helix_jumplist_ignores_a_host_jump_that_keeps_the_cursor() {
        let text: String = (0..12).map(|n| format!("line {n}\n")).collect();
        let (mut editor, _, _) = fixture_editor(&text);
        chars(&mut editor, "jjjjj").await;
        chars(&mut editor, "gg").await;
        ctrl(&mut editor, 'o').await;
        assert_eq!(cursor(&editor).line, 5);
        // A word selection, then a host move to the cursor it already has.
        chars(&mut editor, "w").await;
        let here = cursor(&editor);
        editor
            .test_execute_production_action(Action::MoveTo(here.character, here.line + 1))
            .await
            .unwrap();
        assert_eq!(cursor(&editor), here);
        ctrl(&mut editor, 'i').await;
        assert_eq!(cursor(&editor).line, 0, "forward history should survive");
    }

    #[tokio::test]
    async fn helix_jumplist_split_does_not_leave_a_stale_origin_entry() {
        let root = tempfile::tempdir().unwrap();
        let here = root.path().join("here.txt");
        let there = root.path().join("there.txt");
        let here_text: String = (0..12).map(|n| format!("h{n}\n")).collect();
        std::fs::write(&here, &here_text).unwrap();
        std::fs::write(&there, "t0\nt1\nt2\n").unwrap();
        let (mut editor, _, _) = named_fixture_editor(here.to_str().unwrap(), &here_text);
        let origin = editor.window_manager.active_stable_window_id().unwrap();
        chars(&mut editor, "jjjjj").await;
        assert_eq!(cursor(&editor).line, 5);
        editor
            .test_execute_production_action(Action::OpenLocation(
                plugin::PluginLocation {
                    path: there.to_string_lossy().into_owned(),
                    line: 2,
                    column: 0,
                    column_encoding: plugin::LocationColumnEncoding::Utf8Byte,
                },
                plugin::OpenLocationTarget::Horizontal,
            ))
            .await
            .unwrap();
        assert_ne!(
            editor.window_manager.active_stable_window_id(),
            Some(origin)
        );
        assert_eq!(file_name(&editor), "there.txt");
        editor.set_active_window(editor.window_manager.window_index(origin).unwrap());
        assert_eq!(
            editor.window_manager.active_stable_window_id(),
            Some(origin)
        );
        assert_eq!(cursor(&editor).line, 5);
        chars(&mut editor, "j").await;
        assert_eq!(cursor(&editor).line, 6);
        ctrl(&mut editor, 'o').await;
        assert_eq!(
            editor.window_manager.active_stable_window_id(),
            Some(origin)
        );
        assert_eq!(cursor(&editor).line, 6);
        assert_eq!(file_name(&editor), "here.txt");
    }

    #[tokio::test]
    async fn increments_match_helix() {
        replay_suite(include_str!("../../scripts/felix/fixtures/increments.json")).await;
    }

    #[tokio::test]
    async fn navigation_matches_helix() {
        replay_suite(include_str!("../../scripts/felix/fixtures/navigation.json")).await;
    }

    async fn replay_suite(capture: &str) {
        let suite: Value = serde_json::from_str(capture).unwrap();
        let cases = suite["cases"].as_array().unwrap();
        assert!(!cases.is_empty());
        for case in cases {
            replay(
                case["name"].as_str().unwrap(),
                case["text"].as_str().unwrap(),
                case["events"].as_array().unwrap(),
                case["wrap_width"].as_u64().map(|width| width as usize),
            )
            .await;
        }
    }

    async fn replay(name: &str, text: &str, fixture: &[Value], wrap_width: Option<usize>) {
        assert!(!fixture.is_empty());
        let (mut editor, mut frame, mut runtime) = if name == "register-document-path" {
            named_fixture_editor("~/example.txt", text)
        } else if name.starts_with("structure-") || name.starts_with("comments-") {
            let file = fixture[0]["document"]
                .as_str()
                .unwrap()
                .trim_start_matches("~/");
            named_fixture_editor(file, text)
        } else {
            fixture_editor(text)
        };
        if let Some(width) = wrap_width {
            editor.window_mut().wrap = true;
            let chrome = usize::from(editor.size.0) - editor.active_content_width();
            editor.test_set_size((width + chrome) as u16, editor.size.1);
            assert_eq!(editor.active_content_width(), width);
        }
        let shell_root = name
            .starts_with("shell-")
            .then(|| tempfile::tempdir().unwrap());
        if let Some(root) = &shell_root {
            editor.statusline_git_cache.working_directory = root.path().into();
        }
        for (index, expected) in fixture.iter().enumerate() {
            let token = expected["key"].as_str().unwrap();
            let mut modifiers = KeyModifiers::NONE;
            let code = match token {
                "<f12>" => KeyCode::F(12),
                token if token.starts_with("<a-") || token.starts_with("<c-") => {
                    modifiers = if token.starts_with("<a-") {
                        KeyModifiers::ALT
                    } else {
                        KeyModifiers::CONTROL
                    };
                    match &token[3..token.len() - 1] {
                        "up" => KeyCode::Up,
                        "down" => KeyCode::Down,
                        "right" => KeyCode::Right,
                        "left" => KeyCode::Left,
                        "s-down" => {
                            modifiers |= KeyModifiers::SHIFT;
                            KeyCode::Down
                        }
                        "backspace" => KeyCode::Backspace,
                        "delete" => KeyCode::Delete,
                        _ => KeyCode::Char(token.chars().nth(3).unwrap()),
                    }
                }
                "<s-backspace>" => {
                    modifiers = KeyModifiers::SHIFT;
                    KeyCode::Backspace
                }
                "<backspace>" => KeyCode::Backspace,
                "<up>" => KeyCode::Up,
                "<down>" => KeyCode::Down,
                "<left>" => KeyCode::Left,
                "<right>" => KeyCode::Right,
                "<home>" => KeyCode::Home,
                "<end>" => KeyCode::End,
                "<delete>" => KeyCode::Delete,
                "<pageup>" => KeyCode::PageUp,
                "<pagedown>" => KeyCode::PageDown,
                "<esc>" => KeyCode::Esc,
                "<enter>" => KeyCode::Enter,
                "<tab>" => KeyCode::Tab,
                "<backtab>" => KeyCode::BackTab,
                _ => KeyCode::Char(token.chars().next().unwrap()),
            };
            if expected["shift"] == true {
                modifiers.insert(KeyModifiers::SHIFT);
            }
            let event = match expected.get("paste") {
                Some(value) => Event::Paste(value.as_str().unwrap().to_owned()),
                None => Event::Key(KeyEvent::new(code, modifiers)),
            };
            // F12 is bound only in the reference fixture to Helix's unbound static command.
            if name.starts_with("comments-")
                || name.contains("navigation-")
                || name.starts_with("shell-")
                || name.starts_with("macro-")
                || name.starts_with("structure-")
            {
                editor
                    .process_editor_event(
                        event.clone(),
                        &mut frame,
                        &mut runtime,
                        EventRenderMode::Immediate,
                    )
                    .await
                    .unwrap();
            } else {
                let action = if token == "<f12>" {
                    KeyAction::Single(Action::FelixCopyBetweenRegisters)
                } else {
                    editor
                        .handle_event_with_runtime(&event, Some(&runtime))
                        .unwrap()
                        .expect("document key")
                };
                editor
                    .handle_key_action(&event, &action, &mut frame, &mut runtime)
                    .await
                    .unwrap();
            }
            let (doc, view, _, _) = editor.felix_owner().unwrap();
            if name.starts_with("shell-") && editor.felix.shell_job.is_some() {
                tokio::time::timeout(std::time::Duration::from_secs(5), async {
                    while editor.felix.shell_job.is_some() {
                        editor
                            .service_felix_shell(&mut frame, &mut runtime)
                            .await
                            .unwrap();
                        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                    }
                })
                .await
                .expect("shell fixture completed");
            }
            let s = &editor.felix.selections[&(doc, view)];
            let mut actual = json!({"key":token,"document":format!("~/{}",std::path::Path::new(&editor.current_file_name().unwrap()).file_name().unwrap().to_string_lossy()),
                "text":editor.current_buffer().contents(),"ranges":s.ranges().iter().map(|r|[r.anchor,r.head]).collect::<Vec<_>>(),
                "primary":s.primary_index(),"mode":format!("{:?}",editor.felix.session.mode),
                "search":editor.felix.registers.exists('/').then(|| editor.felix.registers.search_history().iter().rev().collect::<Vec<_>>()),
                "unnamed":editor.felix.registers.stored('"'),
                "pending":editor.felix.session.pending_keys()});
            if name.starts_with("comments-") && editor.felix.native_prefix_owner.is_some() {
                actual["pending"] = json!(["space"]);
            }
            if let Event::Paste(value) = &event {
                actual["paste"] = json!(value);
            }
            if expected.get("prompt").is_some() {
                actual["prompt"] = json!(editor.felix.session.prompt().map(|(_, line, cursor)| {
                    let (candidates, selected) = editor.felix.session.prompt_completions().unwrap();
                    json!({"line":line,"cursor":cursor,"candidates":candidates,"selected":selected})
                }));
                if let Some((label, line, cursor)) = editor.felix.session.prompt() {
                    assert_eq!(
                        editor.render_cursor_position(),
                        Some((
                            label.len() + 1 + display_width(&line[..cursor]),
                            usize::from(editor.size.1) - 1
                        )),
                        "{name} input {} caret",
                        index + 1
                    );
                }
            }
            if name.starts_with("shell-") {
                actual["shell_prompt"] = json!(editor
                    .felix
                    .session
                    .prompt()
                    .map(|(_, line, cursor)| json!({"line":line,"cursor":cursor})));
                actual["shell_history"] = json!(editor.felix.registers.stored('|'));
            }
            if expected.get("shell_error").is_some() {
                actual["shell_error"] = json!(editor.last_error);
            }
            if expected.get("surround_error").is_some() {
                actual["surround_error"] = json!(editor.last_error);
            }
            if expected.get("macro_recording").is_some() {
                actual["macro_recording"] = json!(editor.felix.recorder.register());
                if expected.get("macro_status").is_some() {
                    actual["macro_status"] = json!(editor.last_error);
                }
                if expected.get("shift").is_some() {
                    actual["shift"] = json!(modifiers.contains(KeyModifiers::SHIFT));
                }
            }
            if expected.get("last_search_register").is_some() {
                actual["last_search_register"] = json!(editor.felix.session.last_search_register());
            }
            if let Some(slots) = expected["registers"].as_object() {
                actual["selected_register"] = json!(editor.felix.session.selected_register());
                actual["register_prompt"] = json!(editor.felix.session.register_prompt());
                actual["registers"] = Value::Object(
                    slots
                        .keys()
                        .map(|slot| {
                            (
                                slot.clone(),
                                json!(editor.felix.registers.stored(slot.chars().next().unwrap())),
                            )
                        })
                        .collect(),
                );
                if let Some(label) = editor.felix.session.register_prompt() {
                    assert!(
                        frame.cells[(frame.height - 1) * frame.width..]
                            .iter()
                            .map(|cell| cell.c)
                            .collect::<String>()
                            .contains(label),
                        "{name} key {token}: visible register prompt"
                    );
                }
            }
            if expected.get("last_insert").is_some() {
                actual["last_insert"] = json!(editor.felix.last_insert.keys());
            }
            if expected.get("viewport").is_some() {
                let window = editor.window().clone();
                let layout = editor.layout_for_window(&window);
                let first = layout.rows.first().unwrap();
                let text = editor.current_buffer().contents_snapshot();
                let anchor = text.line_to_char(first.line)
                    + text.line(first.line).byte_to_char(first.start_byte);
                actual["viewport"] = json!({"height":editor.vheight(),"anchor":anchor});
            }
            if expected.get("count").is_some() {
                actual["count"] = json!(editor.felix.session.count());
            }
            assert_eq!(
                &actual,
                expected,
                "{name}: divergence at input {} ({token})",
                index + 1
            );
        }
    }
}
