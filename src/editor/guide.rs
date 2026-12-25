//! Connects the guide layer to the editor.
//!
//! The layer turns keys into wishes, and the assistant turns its answer into steps.
//! Both end up here, in [`Editor::service_guide`], which runs between two inputs and
//! is the only place where the guide changes the editor. It uses red's own commands
//! from the Alt-x table, never simulated keys.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEventKind};

use super::{
    agent_edit_decision::TYPING_PAUSE, agent_watch::Place, render_buffer::RenderBuffer,
    save::ALREADY_FORMATTED, shared_terminals::replace_mentions, terminal_windows::default_shell,
    Action, ActiveBufferView, Editor, EditorEventSnapshot, FocusTarget, KeyAction, Mode,
    PluginRequest, PluginSnapshots,
};
use crate::{
    buffer::BufferId,
    color::Color,
    command_palette::{self, CommandPaletteEntry, Effect},
    guide::{
        reach::{
            self, Command, FocusAfter, Takes, COMMAND_MENU, FOCUS, GO_TO, NEW_TERMINAL,
            SHORTCUT_LIST,
        },
        script::{Script, Step, Target},
        sight::{self, Catalog, SeenWindow, Sight},
        voice::{Choice, Heard, Say, Voice},
        KEY, NAME,
    },
    log,
    plugin::Runtime,
    ui::{
        guide::{Exchange, Fact, GuideKey, GuideLayer, Phase},
        guide_arrows::{self, Arrow},
        guide_light::{Glow, Tone, FLY},
        Confirmation, ConfirmationChoice, ScreenRect,
    },
    undo::HistoryDirection,
    window::{Direction, WindowArrangement, WindowId},
};
use ropey::Rope;

#[path = "guide_motion.rs"]
mod motion;

use motion::{Look, Motion};

/// Streamed text can arrive faster than it is worth painting.
const FRAME: Duration = Duration::from_millis(30);
/// `u` and digits act at once only if no letter follows: "use tabs" starts with one.
pub(super) const KEY_OR_WORD: Duration = Duration::from_millis(280);
/// Longer sessions get slower. A fresh one starts between two requests.
const TURNS_PER_SESSION: u32 = 12;
/// An unused session ends after this time with the layer closed.
const KEEP_WARM: Duration = Duration::from_secs(600);
const REMEMBERED_EXCHANGES: usize = 6;
/// A model that repeats itself must not fill the screen or start a shell each time.
const MOST_STEPS: usize = 20;
const MOST_TERMINALS: usize = 3;
const CLOSE: &str = "window.close";
pub(super) const FORMAT: &str = "lsp.format";
const CLOSE_OTHERS: &str = "window.only";
/// How long a language server may take to answer, or a menu to open.
pub(super) const LATE: Duration = Duration::from_secs(4);
/// How long a search through the project may take.
pub(super) const SEARCH: Duration = Duration::from_secs(10);
/// They can open the browser.
const LINKS: [&str; 2] = ["editor.follow_link", "editor.follow_link_in_split"];
const SAVE_AND_QUIT: &str = "file.save_and_quit";

/// A definition, for as long as its buffer has this revision.
pub(super) struct Definition {
    file: BufferId,
    revision: u64,
    name: String,
    line: usize,
    lines: usize,
}

/// A buffer, its revision, and the line and column of the cursor.
pub(super) type TextPlace = (BufferId, u64, usize, usize);

/// Who has the keyboard while the layer is open but does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Away {
    /// A menu that the guide opened. The layer takes over again when it closes.
    Menu(Mode),
    /// The user clicked into the editor and keeps the layer beside their work.
    Editor,
}

#[derive(Default)]
pub(super) struct GuideState {
    layer: GuideLayer,
    open: bool,
    away: Option<Away>,
    wishes: VecDeque<GuideKey>,
    held_key: Option<HeldKey>,
    /// When the user last typed in the layer.
    typed_at: Option<Instant>,
    voice: Option<Voice>,
    model: String,
    session_turns: u32,
    catalog: Catalog,
    turn: u64,
    running: Option<Running>,
    /// Steps that are not carried out yet: one before them has no result so far, or the
    /// user is busy in the editor.
    queue: VecDeque<Step>,
    /// How many steps this answer had so far, and how many of them opened a terminal.
    steps: (usize, usize),
    offers: Vec<Command>,
    /// Commands that wait for the user's key, in order.
    held: Vec<Held>,
    /// The dialog that asks for that key is open. Each question has a number, so that
    /// an answer can only count for the commands that it was given for.
    asking: Option<u64>,
    questions: u64,
    /// What the last question said, and the unsaved work that existed then.
    said: (String, Vec<Unsaved>),
    /// The user agreed to something that was not true any more, so red asks again.
    outdated: bool,
    /// Commands that the user agreed to.
    approved: VecDeque<Held>,
    /// One of them lasts, so nothing of this request can be taken back.
    lasting: bool,
    search: Option<Search>,
    /// The model could not be reached. The next question or opening tries again.
    lost: bool,
    /// A step did not work, so later ones must not edit: they would hit another place.
    broken: bool,
    /// A step went to a pane that shows no file. An edit has to say where then.
    off_file: bool,
    /// This request opened a menu. Which file or place comes next is the user's choice.
    chooses: bool,
    /// The definition that this request went to last.
    definition: Option<Definition>,
    /// Where the cursor of each window with a file is, as the last step left it. `None`
    /// after someone else moved it or changed the text: then nobody knows which lines
    /// the next edit was meant for, until a step goes to a place again.
    places: HashMap<WindowId, Option<TextPlace>>,
    late: Option<Late>,
    /// Until when a menu that a command asked for may still appear.
    opening: Option<Instant>,
    quit: bool,
    arrows: Vec<Pointer>,
    motion: Motion,
    checkpoint: Option<Checkpoint>,
    last_effect: Option<String>,
    conversation: VecDeque<(String, String)>,
    dirty: bool,
    drawn: Option<Instant>,
    closed_at: Option<Instant>,
}

/// A place that the assistant points at.
pub(super) struct Pointer {
    pub(super) target: Target,
    pub(super) label: String,
    /// When the light sets out for it.
    pub(super) since: Instant,
}

/// The request that is being answered.
pub(super) struct Running {
    pub(super) script: Script,
    pub(super) ended: bool,
}

/// A letter that is a shortcut if no word follows.
pub(super) struct HeldKey {
    pub(super) pressed: Instant,
    typed: char,
    pub(super) wish: GuideKey,
    /// The time is over. A busy editor may not have read the next letter yet, so the
    /// shortcut counts when red has looked for input once more.
    pub(super) due: bool,
}

/// A command that waits for the user, with the buffer that its window showed.
pub(super) struct Held {
    pub(super) command: Command,
    pub(super) buffer: Option<BufferId>,
}

/// A look through the project for a definition, outside of the editor's loop.
pub(super) struct Search {
    pub(super) place: String,
    pub(super) until: Instant,
    /// Ends it early.
    pub(super) stop: Arc<AtomicBool>,
    pub(super) task: tokio::task::JoinHandle<FoundFiles>,
    pub(super) found: Option<FoundFiles>,
}

/// The project's root, and the files in it that have the definition.
type FoundFiles = (PathBuf, Vec<PathBuf>);

impl Drop for Search {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// A command whose result comes from a language server or another program.
pub(super) struct Late {
    pub(super) until: Instant,
    pub(super) before: String,
    pub(super) window: WindowId,
    pub(super) buffer: BufferId,
    pub(super) text: Option<String>,
    pub(super) fact: usize,
    /// Whether the result is a place worth naming.
    pub(super) place: bool,
    /// For a save, the files that have to be on disk afterwards.
    pub(super) saves: Option<Vec<BufferId>>,
    /// A formatter that finds nothing to change has done its work. This is the message
    /// from before, since a new one says that it failed.
    pub(super) formats: Option<Option<String>>,
    pub(super) look: Look,
}

/// How things were before a request changed them.
pub(super) struct Checkpoint {
    pub(super) turn: u64,
    arrangement: WindowArrangement,
    /// What each window showed. A closed one needs it to come back.
    shown: Vec<(WindowId, BufferId)>,
    /// The text of each of these windows and the line of its cursor.
    texts: HashMap<WindowId, (Rope, usize)>,
    /// Terminals and empty buffers that the request opened.
    pub(super) opened: Vec<BufferId>,
    /// Where the cursor was in windows that the request moved it in.
    pub(super) jumped: Vec<Jumped>,
    /// Commands that undo themselves when they run again.
    pub(super) toggled: Vec<Toggled>,
    edited: Vec<Edited>,
    /// False until something changed that can be taken back.
    pub(super) changed: bool,
    /// The layout before the request, and as it left it. What it did not change is not
    /// taken back, and what the user changed since is theirs.
    was: Layout,
    left: Layout,
}

pub(super) struct Toggled {
    pub(super) window: WindowId,
    pub(super) action: Action,
    /// What it was switched to. If it is something else now, the user did that.
    pub(super) left: Option<bool>,
}

/// What `u` takes back besides text and cursors.
#[derive(Debug, Clone, PartialEq)]
struct Layout {
    splits: String,
    zoomed: Option<FocusTarget>,
    relative_line_numbers: Option<bool>,
    focus: Option<FocusTarget>,
    /// Without room for a split, a terminal takes the window of another one.
    terminals: HashMap<WindowId, BufferId>,
}

/// A buffer whose text a request changed, as places in its undo history.
struct Edited {
    buffer: BufferId,
    before: Option<String>,
    after: Option<String>,
}

/// A window in which a request moved the cursor.
pub(super) struct Jumped {
    pub(super) window: WindowId,
    pub(super) from: Spot,
    /// What it showed afterwards.
    pub(super) landed: BufferId,
}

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

// Keys and drawing -------------------------------------------------------------

impl Editor {
    pub(in crate::editor) fn guide_is_open(&self) -> bool {
        self.guide.open
    }

    pub(in crate::editor) fn guide_has_keyboard(&self) -> bool {
        self.guide.open && self.guide.away.is_none()
    }

    pub(in crate::editor) fn guide_covers_terminal(&self) -> bool {
        self.guide_has_keyboard()
            && self.active_live_terminal().is_some()
            && !self.panel_manager.has_focused_panel()
    }

    pub(in crate::editor) fn guide_cursor_position(&self) -> Option<(usize, usize)> {
        if self.guide.motion.light.is_waking(Instant::now()) {
            return None;
        }
        self.guide.layer.cursor()
    }

    /// The text cursor is part of the light while the layer has the keyboard.
    pub(in crate::editor) fn guide_cursor_color(&self) -> Option<Color> {
        self.guide_has_keyboard()
            .then(|| Glow::new(&self.theme).ember)
    }

    pub(in crate::editor) fn toggle_guide(&mut self) {
        if self.guide_has_keyboard() {
            self.close_guide();
            return;
        }
        if !GuideLayer::fits(usize::from(self.size.0), usize::from(self.size.1)) {
            self.set_legacy_message(Some(format!("{NAME} needs a larger screen")));
            return;
        }
        self.close_guide_menu();
        self.waiting_key_action = None;
        self.waiting_command = None;
        self.clear_keymap_hints();
        let motion = &mut self.guide.motion;
        motion.light.still = self.config.agent.reduced_motion;
        if !self.guide.open {
            motion.wake(Instant::now());
        }
        self.guide.layer.still = self.config.agent.reduced_motion;
        self.guide.layer.suggestions = self.guide_suggestions();
        self.guide.open = true;
        self.guide.lost = false;
        self.guide.away = None;
        self.guide.closed_at = None;
        self.guide.dirty = true;
    }

    /// Whether something that a command opened takes the user's keys: a menu, a dialog or
    /// the mode for resizing.
    pub(super) fn menu_is_open(&self) -> bool {
        self.current_dialog.is_some()
            || self.keyboard_shortcuts.is_some()
            || self.pane_resize_mode.is_some()
    }

    /// Closes a menu that the guide opened, so that it never waits behind the layer.
    pub(super) fn close_guide_menu(&mut self) {
        if matches!(self.guide.away, Some(Away::Menu(_))) {
            self.current_dialog = None;
            self.keyboard_shortcuts = None;
            self.pane_resize_mode = None;
            self.guide.away = None;
        }
    }

    pub(super) fn close_guide(&mut self) {
        self.guide.open = false;
        self.guide.away = None;
        self.guide.held_key = None;
        self.guide.closed_at = Some(Instant::now());
        self.guide.arrows.clear();
        self.guide.motion.leave(Instant::now());
        self.stop_guide();
        self.guide.dirty = true;
    }

    pub(super) fn stop_guide(&mut self) {
        self.guide.outdated = false;
        self.guide.held.clear();
        self.guide.approved.clear();
        self.guide.queue.clear();
        self.guide.search = None;
        self.guide.late = None;
        if self.guide.asking.take().is_some() {
            // Its commands are gone, so there is nothing left to agree to.
            self.current_dialog = None;
        }
        self.guide.layer.exchange.asks_first = false;
        if self.guide.running.take().is_some() {
            if let Some(voice) = &self.guide.voice {
                voice.say(Say::Stop);
            }
            self.guide.layer.exchange.phase = Phase::Stopped;
            self.guide.dirty = true;
        }
    }

    /// The first look at every event. `None` leaves it to the rest of the editor.
    pub(in crate::editor) fn guide_event(&mut self, event: &Event) -> Option<Option<KeyAction>> {
        if self.opens_guide(event) {
            self.toggle_guide();
            self.service_background_before_next_input = true;
            return Some(None);
        }
        let pressed = matches!(event, Event::Key(key) if key.kind != KeyEventKind::Release);
        if pressed && self.guide.motion.light.skip() {
            self.guide.dirty = true;
        }
        if !self.guide.open {
            return None;
        }
        match event {
            Event::Mouse(mouse) => {
                let rect = self.guide.layer.rect();
                let (x, y) = (usize::from(mouse.column), usize::from(mouse.row));
                let inside = (rect.x..rect.x + rect.width).contains(&x)
                    && (rect.y..rect.y + rect.height).contains(&y);
                // A question keeps the keyboard until it is answered.
                let asking = self.guide.asking.is_some();
                if matches!(mouse.kind, MouseEventKind::Down(_)) && !asking {
                    self.guide.dirty = true;
                    if inside {
                        self.guide.away = None;
                    } else if self.guide.away.is_none() {
                        self.guide.away = Some(Away::Editor);
                        self.give_up_late_result();
                    }
                }
                inside.then_some(None)
            }
            Event::Key(_) | Event::Paste(_) if self.guide.away.is_none() => {
                self.guide_key(event);
                self.guide.dirty = true;
                self.service_background_before_next_input = true;
                Some(None)
            }
            _ => None,
        }
    }

    /// The key opens the layer unless the user bound it to something else, in Normal mode
    /// or in the current one.
    pub(in crate::editor) fn opens_guide(&self, event: &Event) -> bool {
        if !matches!(event, Event::Key(key) if key.kind == KeyEventKind::Press)
            || Self::key_string_for_event(event).as_deref() != Some(KEY)
        {
            return false;
        }
        let keys = &self.config.keys;
        let is_free = |keys: &HashMap<String, KeyAction>| {
            keys.get(KEY)
                .is_none_or(|action| *action == KeyAction::Single(Action::Guide))
        };
        let in_mode = match self.mode {
            Mode::Insert => is_free(&keys.insert),
            Mode::Command => is_free(&keys.command),
            Mode::Visual => is_free(&keys.visual),
            Mode::VisualLine => is_free(&keys.visual) && is_free(&keys.visual_line),
            Mode::VisualBlock => is_free(&keys.visual) && is_free(&keys.visual_block),
            _ => true,
        };
        // Without AI there is nothing to open, and a program may have a use for the key.
        let for_program =
            self.config.disable_ai && !self.guide.open && self.focused_terminal().is_some();
        is_free(&keys.normal) && in_mode && !for_program
    }

    pub(super) fn guide_key(&mut self, event: &Event) {
        if let Event::Key(key) = event {
            if key.kind == KeyEventKind::Release {
                return;
            }
            if key.code == KeyCode::F(1) {
                // The footer names this key, as in every other surface.
                self.open_keyboard_shortcuts(None, None);
                self.guide.away = Some(Away::Menu(self.mode));
                return;
            }
        }
        if let Some(HeldKey { typed, wish, .. }) = self.guide.held_key.take() {
            let more_text = matches!(
                event,
                Event::Paste(_)
                    | Event::Key(KeyEvent {
                        code: KeyCode::Char(_) | KeyCode::Backspace | KeyCode::Enter,
                        modifiers: KeyModifiers::NONE | KeyModifiers::SHIFT,
                        ..
                    })
            );
            if more_text {
                self.guide.layer.type_text(&typed.to_string());
            } else {
                self.guide.wishes.push_back(wish);
            }
        }
        let wish = self.guide.layer.handle(event);
        self.guide.motion.light.typed(Instant::now());
        self.guide.typed_at = (wish == GuideKey::Taken).then(Instant::now);
        match (&wish, event) {
            (GuideKey::Taken, _) => {}
            // These two only touch the layer, so they need not wait.
            (GuideKey::Close, _) => self.close_guide(),
            (GuideKey::Stop, _) => self.stop_guide(),
            (
                GuideKey::Undo | GuideKey::Offer(_),
                Event::Key(KeyEvent {
                    code: KeyCode::Char(typed),
                    ..
                }),
            ) => {
                self.guide.held_key = Some(HeldKey {
                    pressed: Instant::now(),
                    typed: *typed,
                    wish,
                    due: false,
                });
            }
            _ => self.guide.wishes.push_back(wish),
        }
    }

    /// Draws the layer and the arrows on top of everything else. Returns where the
    /// cursor goes when the layer has the keyboard.
    pub(in crate::editor) fn render_guide(
        &mut self,
        buffer: &mut RenderBuffer,
    ) -> Option<Option<(usize, usize)>> {
        let now = Instant::now();
        if !self.guide.open && !self.guide.motion.light.is_leaving(now) {
            return None;
        }
        if !GuideLayer::fits(buffer.width, buffer.height) {
            // Without a place on the screen it must not keep the keyboard.
            self.close_guide();
            self.guide.motion.light.skip();
            return None;
        }
        let area = ScreenRect {
            x: 0,
            y: 0,
            width: buffer.width,
            height: buffer.height.saturating_sub(2),
        };
        let arrows: Vec<(Arrow, Instant)> = self
            .guide
            .arrows
            .iter()
            .filter_map(|pointer| {
                let arrow = Arrow {
                    target: self.guide_target(buffer, &pointer.target)?,
                    label: pointer.label.clone(),
                };
                Some((arrow, pointer.since))
            })
            .collect();
        // Weights per hidden cell: the cursor first, then what an arrow points at,
        // then an open menu.
        // Of a menu, only what is written in it: it can be bigger than any free corner.
        let mut avoid: Vec<(ScreenRect, usize)> = buffer
            .overlay_rects
            .iter()
            .flat_map(|menu| {
                (menu.y..menu.y + menu.height)
                    .flat_map(|y| (menu.x..menu.x + menu.width).map(move |x| (x, y)))
            })
            .filter(|(x, y)| {
                buffer
                    .cells
                    .get(y * buffer.width + x)
                    .is_some_and(|cell| !cell.text.trim().is_empty())
            })
            .map(|(x, y)| {
                let cell = ScreenRect {
                    x,
                    y,
                    width: 1,
                    height: 1,
                };
                (cell, 1)
            })
            .collect();
        avoid.extend(
            arrows
                .iter()
                .map(|(arrow, _)| arrow.target)
                .filter(|target| target.width.min(target.height) <= 1)
                .map(|target| (target, 20)),
        );
        if let Some((x, y)) = self.surface_cursor_position() {
            avoid.push((
                ScreenRect {
                    x: x.saturating_sub(10),
                    y: y.saturating_sub(1),
                    width: 20,
                    height: 3,
                },
                50,
            ));
        }
        self.guide.layer.exchange.can_undo = self.guide_can_undo();
        self.guide.layer.has_keyboard = self.guide.away.is_none();
        let light = &self.guide.motion.light;
        let before = (light.is_waking(now) || light.is_leaving(now)).then(|| buffer.clone());
        self.guide.layer.yields_to = match self.guide.asking {
            Some(_) => buffer.overlay_rects.clone(),
            None => Vec::new(),
        };
        self.guide.layer.draw(buffer, &self.theme, area, &avoid);
        if self.guide.layer.rect().width == 0 {
            return None;
        }
        let images = self.cells_under_images(buffer, self.guide.layer.rect());
        self.paint_guide_light(buffer, before.as_ref(), &arrows, now);
        // Any change to its cells makes such an image vanish.
        for (index, cell) in images {
            buffer.cells[index] = cell;
        }
        // A label comes last, when the light has arrived.
        let arrived: Vec<Arrow> = arrows
            .into_iter()
            .filter(|(_, since)| self.guide.motion.light.still || now >= *since + FLY)
            .map(|(arrow, _)| arrow)
            .collect();
        for label in guide_arrows::draw(buffer, &self.theme, &arrived, &[self.guide.layer.rect()]) {
            buffer.note_overlay(label);
        }
        self.guide_has_keyboard()
            .then(|| self.guide_cursor_position())
    }

    /// Where a target is in this frame. `None` when it is not on the screen.
    pub(super) fn guide_target(
        &self,
        buffer: &RenderBuffer,
        target: &Target,
    ) -> Option<ScreenRect> {
        let rect = |x, y, width, height| ScreenRect {
            x,
            y,
            width,
            height,
        };
        let bottom = buffer.height.saturating_sub(2);
        match target {
            Target::Window(handle) => {
                let window = self.window_manager.window(WindowId(*handle))?;
                self.window_manager.is_presented(window.id).then(|| {
                    rect(
                        window.position.x,
                        window.position.y,
                        window.size.0,
                        window.size.1,
                    )
                })
            }
            Target::Divider(handle) => {
                let named = handle.map(WindowId);
                let active = self.window_manager.active_stable_window_id();
                let mut windows = self.window_manager.windows();
                windows.retain(|window| named.is_none_or(|id| window.id == id));
                windows.sort_by_key(|window| Some(window.id) != active);
                windows.iter().find_map(|window| {
                    let (x, y) = (window.position.x, window.position.y);
                    let (width, height) = window.size;
                    [
                        Some((x + width, y + height / 2)),
                        x.checked_sub(1).map(|x| (x, y + height / 2)),
                        Some((x + width / 2, y + height)),
                        y.checked_sub(1).map(|y| (x + width / 2, y)),
                    ]
                    .into_iter()
                    .flatten()
                    .find_map(|(x, y)| {
                        let divider = self.window_manager.divider_at_position(x, y)?;
                        let (x, y, width, height) =
                            self.window_manager.divider_span(&divider)?.cells();
                        Some(rect(x, y, width, height))
                    })
                })
            }
            Target::Cursor => {
                let (x, y) = self.surface_cursor_position()?;
                Some(rect(x, y, 1, 1))
            }
            Target::StatusLine => Some(rect(0, bottom, buffer.width, 1)),
            Target::MenuEntry(id) => {
                if self.current_dialog.is_none() && self.keyboard_shortcuts.is_none() {
                    return None;
                }
                let title = &self.guide.catalog.command(id)?.title;
                buffer.overlay_rects.iter().rev().find_map(|menu| {
                    (menu.y..menu.y + menu.height).find_map(|y| {
                        let start = y * buffer.width + menu.x;
                        let row: String = buffer
                            .cells
                            .get(start..start + menu.width)?
                            .iter()
                            .map(|cell| cell.text.as_str())
                            .collect();
                        row.contains(title.as_str())
                            .then(|| rect(menu.x, y, menu.width, 1))
                    })
                })
            }
            Target::Panel(id) => self
                .panel_manager
                .panel_placements(buffer.width, buffer.height)
                .into_iter()
                .find(|placement| placement.id == *id)
                .map(|placement| rect(placement.x, placement.y, placement.width, placement.height)),
        }
    }
}

// Sight ------------------------------------------------------------------------

impl Editor {
    pub(super) fn refresh_guide_catalog(&mut self, runtime: &Runtime) {
        let commands = self.plugin_registry.registered_commands(runtime);
        let keys = &self.config.keys;
        #[cfg(feature = "helix")]
        let keys = if self.config.editing_model == crate::config::EditingModel::Helix {
            super::felix::native_keys()
        } else {
            keys
        };
        self.guide.catalog = Catalog::new(
            command_palette::entries_for_model(keys, &commands, self.config.editing_model),
            command_palette::shared_shortcut_entries(keys, &commands),
            self.config.terminal.prefix.clone(),
        );
    }

    /// Everything the assistant learns about the editor. No text from a buffer or a
    /// terminal, and no setting that is not named here.
    pub(super) fn guide_sight(&self) -> Sight {
        let panel_focused = self.panel_manager.has_focused_panel();
        let active = self.window_manager.active_stable_window_id();
        let file_name = |path: &str| {
            std::path::Path::new(path)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
        };
        let windows = self
            .window_manager
            .windows()
            .into_iter()
            .filter_map(|window| {
                let buffer = self.buffer_manager.get(window.buffer_index)?;
                let (kind, name) = if buffer.terminal {
                    let pane = self.terminals.pane(buffer.id());
                    let own = pane.filter(|pane| pane.agent.is_none());
                    ("terminal", own.map(|pane| pane.name()).unwrap_or_default())
                } else if buffer.directory.is_some() {
                    ("directory", String::new())
                } else if let Some(path) = buffer.path() {
                    ("file", file_name(path))
                } else {
                    ("scratch", String::new())
                };
                Some(SeenWindow {
                    handle: window.id.0,
                    kind,
                    name,
                    x: window.position.x,
                    y: window.position.y,
                    width: window.size.0,
                    height: window.size.1,
                    focused: !panel_focused && Some(window.id) == active,
                    zoomed: self.zoomed_pane == Some(FocusTarget::Window(window.id)),
                    wrap: window.wrap,
                })
            })
            .collect::<Vec<_>>();
        let is_shown = |name: &String| windows.iter().any(|window| window.name == *name);
        let hidden_terminals: Vec<_> = self
            .terminals
            .own_terminals()
            .map(|pane| pane.name())
            .filter(|name| !is_shown(name))
            .collect();
        let has_shell = self.terminals.own_terminals().any(|pane| pane.is_shell());
        let span = |start: fn(&SeenWindow) -> usize, end: fn(&SeenWindow) -> usize| {
            let first = windows.iter().map(start).min().unwrap_or(0);
            windows.iter().map(end).max().unwrap_or(0) - first
        };
        let config = &self.config;
        let on = |value: Option<bool>, default: bool| {
            if value.unwrap_or(default) {
                "on"
            } else {
                "off"
            }
            .to_string()
        };
        let focused_panel = self.panel_manager.focused_panel_id();
        let menu = if self.keyboard_shortcuts.is_some() {
            Some("the list of shortcuts (F1)")
        } else {
            self.current_dialog.as_ref().map(|_| "a menu or a dialog")
        };
        Sight {
            width: span(|w| w.x, |w| w.x + w.width),
            height: span(|w| w.y, |w| w.y + w.height),
            mode: if self.active_live_terminal().is_some() && !panel_focused {
                "Terminal".to_string()
            } else {
                format!("{:?}", self.mode)
            },
            windows,
            hidden_terminals,
            shell: if has_shell {
                file_name(&default_shell())
            } else {
                String::new()
            },
            panels: self
                .panel_manager
                .panel_placements(usize::from(self.size.0), usize::from(self.size.1))
                .into_iter()
                .filter_map(|placement| {
                    let (side, _) = self.panel_manager.panel_layout(&placement.id)?;
                    let focused = focused_panel == Some(placement.id.as_str());
                    Some((placement.id, format!("{side:?}").to_lowercase(), focused))
                })
                .collect(),
            menu,
            settings: vec![
                ("theme", file_name(&config.theme)),
                (
                    "editing_model",
                    format!("{:?}", config.editing_model).to_lowercase(),
                ),
                ("wrap", on(config.wrap, true)),
                (
                    "relative_line_numbers",
                    on(config.relative_line_numbers, false),
                ),
                (
                    "mouse_scroll_lines",
                    config.mouse_scroll_lines.unwrap_or(3).to_string(),
                ),
                ("scrolloff", config.scrolloff.unwrap_or(0).to_string()),
                (
                    "wrap_window_navigation",
                    on(config.wrap_window_navigation, false),
                ),
                ("show_diagnostics", on(Some(config.show_diagnostics), true)),
                ("terminal.prefix", config.terminal.prefix.clone()),
                (
                    "terminal.scrollback_lines",
                    config.terminal.scrollback_lines.to_string(),
                ),
            ],
        }
    }
}

impl Editor {
    /// What the model is told of it. Some file names are secret already.
    pub(super) fn guide_told_sight(&self) -> Sight {
        let mut sight = self.guide_sight();
        for window in &mut sight.windows {
            if window.kind == "file" && self.is_secret_name(&window.name) {
                window.name.clear();
            }
        }
        sight
    }

    /// Follows the same setting as the agent's tools.
    fn is_secret_name(&self, name: &str) -> bool {
        !self.config.agent.allow_sensitive_paths
            && !name.is_empty()
            && crate::workspace_access::agent_context_path_is_sensitive(std::path::Path::new(name))
    }

    /// Red's own lines name files. For the model, not the secret names.
    pub(super) fn without_secret_names(&self, text: &str) -> String {
        const INSTEAD: &str = "a private file";
        let mut text = text.to_string();
        for file in self.buffer_manager.iter() {
            let name = file.name().rsplit('/').next().unwrap_or_default();
            if self.is_secret_name(name) {
                text = text.replace(name, INSTEAD);
            }
        }
        // A file that was closed or deleted.
        text.split_inclusive(' ')
            .map(|word| {
                let name = word.trim_matches(|c: char| " ,;:()“”\"".contains(c));
                if self.is_secret_name(name) {
                    word.replace(name, INSTEAD)
                } else {
                    word.to_string()
                }
            })
            .collect()
    }
}

// Requests ---------------------------------------------------------------------

impl Editor {
    /// Does what the layer and the assistant asked for since the last call.
    pub(super) async fn service_guide(
        &mut self,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        if !self.guide.open
            && self.guide.voice.is_none()
            && !self.guide.dirty
            && !self.guide_is_moving()
        {
            return Ok(());
        }
        // Boxed: this future would otherwise enlarge the main loop's.
        if let Err(error) = Box::pin(self.service_guide_now(buffer, runtime)).await {
            // An error here would end the editor, and the user's work with it.
            log!("guide: {error:#}");
            self.stop_guide();
            self.guide.layer.exchange.phase = Phase::Failed(format!("{error:#}"));
            self.guide.dirty = true;
        }
        Ok(())
    }

    /// Whether a command that the user agreed to ended the editor.
    pub(super) fn guide_quits(&mut self) -> bool {
        std::mem::take(&mut self.guide.quit)
    }

    async fn service_guide_now(
        &mut self,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        let needs_voice = self.guide.voice.is_none() && !self.guide.lost;
        if self.guide.open && needs_voice && !self.config.disable_ai {
            // Started before the first question, so it is ready when that is typed.
            self.start_guide_voice(runtime);
        }
        if self
            .guide
            .closed_at
            .is_some_and(|closed| closed.elapsed() > KEEP_WARM)
        {
            self.guide.voice = None;
            self.guide.closed_at = None;
        }
        if let Some(Away::Menu(mode)) = self.guide.away {
            if !self.menu_is_open() {
                // A menu entry may have started something that needs the keyboard.
                let free = self.mode == mode && !self.has_term();
                self.guide.away = (!free).then_some(Away::Editor);
                self.guide.dirty = true;
            }
        }
        self.watch_guide_menu();
        if let Some(key) = self.guide.held_key.take_if(|key| key.due) {
            self.guide.wishes.push_back(key.wish);
        }
        if let Some(key) = &mut self.guide.held_key {
            key.due = key.pressed.elapsed() >= KEY_OR_WORD;
        }
        while let Some(wish) = self.guide.wishes.pop_front() {
            self.guide.dirty = true;
            match wish {
                GuideKey::Submit(question) => self.ask_guide(question, runtime),
                GuideKey::Undo => {
                    let fact = self.undo_guide(buffer, runtime).await?;
                    self.guide.last_effect = Some(self.without_secret_names(&fact.for_model()));
                    let exchange = &mut self.guide.layer.exchange;
                    exchange.answer.clear();
                    exchange.offers.clear();
                    exchange.facts = vec![fact];
                    self.guide.offers.clear();
                    self.guide.arrows.clear();
                }
                GuideKey::Offer(index) => {
                    let Some(command) = self.guide.offers.get(index).cloned() else {
                        continue;
                    };
                    self.guide.arrows.clear();
                    self.guide.broken = false;
                    self.guide.off_file = false;
                    self.guide.chooses = false;
                    self.guide.places = self.text_places();
                    self.settle_lasting();
                    let exchange = &mut self.guide.layer.exchange;
                    exchange.answer.clear();
                    exchange.facts.clear();
                    self.do_for_guide(command, buffer, runtime).await?;
                    self.guide.last_effect = self.guide_effects();
                }
                GuideKey::HandOver => self.hand_guide_over(buffer, runtime).await?,
                GuideKey::Taken | GuideKey::Close | GuideKey::Stop => {}
            }
        }
        self.hear_guide(buffer, runtime).await?;
        self.continue_guide(buffer, runtime).await?;
        self.ask_for_guide(buffer)?;

        if self.guide_frame_is_due() {
            self.guide.dirty = false;
            self.guide.drawn = Some(Instant::now());
            self.render(buffer)?;
        }
        Ok(())
    }

    /// `u` must not promise to take back something that lasts.
    pub(super) fn settle_lasting(&mut self) {
        if std::mem::take(&mut self.guide.lasting) {
            self.guide.checkpoint = None;
        }
    }

    pub(super) fn start_guide_voice(&mut self, runtime: &Runtime) {
        self.guide.lost = false;
        self.refresh_guide_catalog(runtime);
        self.guide.session_turns = 0;
        self.guide.voice = Some(Voice::start(
            Choice::new(&self.config.agent),
            sight::briefing(&self.guide.catalog),
        ));
    }

    pub(super) fn ask_guide(&mut self, question: String, runtime: &Runtime) {
        self.stop_guide();
        self.settle_lasting();
        self.guide.offers.clear();
        self.guide.arrows.clear();
        self.guide.broken = false;
        self.guide.off_file = false;
        self.guide.chooses = false;
        self.guide.outdated = false;
        self.guide.steps = (0, 0);
        self.guide.definition = None;
        self.guide.places = self.text_places();
        self.guide.layer.exchange = Exchange {
            asked: question.clone(),
            phase: Phase::Waiting,
            ..Exchange::default()
        };
        self.guide.layer.asked_at = Some(Instant::now());
        if self.config.disable_ai {
            self.guide.layer.exchange.phase =
                Phase::Failed("AI is turned off in the settings (disable_ai).".into());
            return;
        }
        let mut last = self.guide.last_effect.take();
        if self.guide.session_turns == 0 {
            // A new session knows nothing of what was said before.
            if let Some((asked, answered)) = self.guide.conversation.back() {
                let effect = last.unwrap_or_default();
                last = Some(format!(
                    "Before this, the user said {asked:?} and you answered {answered:?}. {effect}"
                ));
            }
        }
        let text = sight::request(&question, &self.guide_told_sight(), last.as_deref());
        self.guide.turn += 1;
        let ask = |turn| Say::Ask {
            turn,
            text: text.clone(),
        };
        let turn = self.guide.turn;
        if !self
            .guide
            .voice
            .as_ref()
            .is_some_and(|voice| voice.say(ask(turn)))
        {
            self.start_guide_voice(runtime);
            if let Some(voice) = &self.guide.voice {
                voice.say(ask(turn));
            }
        }
        self.guide.session_turns += 1;
        self.guide.running = Some(Running {
            script: Script::default(),
            ended: false,
        });
    }

    pub(super) async fn hear_guide(
        &mut self,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        while let Some(heard) = self.guide.voice.as_mut().and_then(Voice::poll) {
            match heard {
                Heard::Ready(model) => {
                    log!("guide: ready with {model}");
                    self.guide.model = model;
                }
                Heard::Text { turn, text } if turn == self.guide.turn => {
                    let Some(running) = &mut self.guide.running else {
                        continue;
                    };
                    let steps = running.script.push(&text);
                    self.follow_guide(steps, buffer, runtime).await?;
                }
                Heard::Done { turn } if turn == self.guide.turn => {
                    let Some(running) = &mut self.guide.running else {
                        continue;
                    };
                    let steps = running.script.finish();
                    running.ended = true;
                    self.follow_guide(steps, buffer, runtime).await?;
                    if self.guide.session_turns >= TURNS_PER_SESSION {
                        self.start_guide_voice(runtime);
                    }
                }
                Heard::Text { .. } | Heard::Done { .. } => {}
                Heard::Lost(message) => {
                    log!("guide: session lost: {message}");
                    self.guide.voice = None;
                    self.guide.lost = true;
                    self.guide.dirty = true;
                    let answering = self.guide.running.take().is_some();
                    if answering {
                        // Half an answer is nothing to agree to.
                        self.guide.held.clear();
                        self.guide.queue.clear();
                        self.guide.search = None;
                        self.guide.layer.exchange.asks_first = false;
                    }
                    if answering || self.guide.layer.exchange.asked.is_empty() {
                        self.guide.layer.exchange.phase = Phase::Failed(message);
                    }
                    // Not in a loop: the next question starts a new session.
                    break;
                }
            }
        }
        Ok(())
    }

    async fn follow_guide(
        &mut self,
        steps: Vec<Step>,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        for step in steps {
            let (all, terminals) = &mut self.guide.steps;
            *all += 1;
            let opens = matches!(&step, Step::Do(command) if command.id == NEW_TERMINAL);
            *terminals += usize::from(opens);
            if *all > MOST_STEPS || *terminals > MOST_TERMINALS {
                if *all <= MOST_STEPS + 1 {
                    // The rest of this answer does not count.
                    *all = MOST_STEPS + 2;
                    self.guide.queue.push_back(Step::TooMany);
                }
                break;
            }
            self.guide.queue.push_back(step);
        }
        self.continue_guide(buffer, runtime).await
    }

    /// Carries out the steps that are complete and shows the text so far. Stops at a
    /// step whose result is not there yet, because the next one can depend on it.
    pub(super) async fn continue_guide(
        &mut self,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        let note = loop {
            self.look_for_late_result();
            if self.guide.late.is_some() {
                break None;
            }
            if self.look_for_search_result().await {
                break Some("looking through the project…");
            }
            let left = !self.guide.approved.is_empty()
                || !self.guide.queue.is_empty()
                || !self.guide.held.is_empty();
            if left && self.guide.away == Some(Away::Editor) {
                // The user's next key must not go to another mode, line or window.
                break Some("I'll go on when you are back.");
            }
            if let Some(held) = self.guide.approved.pop_front() {
                self.guide.dirty = true;
                self.do_approved(held, buffer, runtime).await?;
                continue;
            }
            let Some(step) = self.guide.queue.pop_front() else {
                break None;
            };
            self.guide.dirty = true;
            match step {
                Step::Do(command) => {
                    self.do_for_guide(command, buffer, runtime).await?;
                    if self.guide.running.is_none() {
                        // The rest of an offer that had to wait.
                        self.guide.last_effect = self.guide_effects();
                    }
                }
                Step::Undo => {
                    let fact = self.undo_guide(buffer, runtime).await?;
                    self.guide.broken |= !fact.done;
                    self.note_guide_fact(fact);
                }
                Step::Point { target, label } => {
                    let now = Instant::now();
                    let after_last = self.guide.arrows.last().map(|last| last.since + FLY / 2);
                    self.guide.arrows.push(Pointer {
                        target,
                        label,
                        since: after_last.map_or(now, |then| then.max(now)),
                    });
                }
                Step::Offer { command, .. } if self.guide.offers.contains(&command) => {}
                Step::Offer { command, label } => {
                    self.guide.offers.push(command);
                    self.guide.layer.exchange.offers.push(label);
                }
                Step::HandOver(_) => self.guide.layer.exchange.agent_offered = true,
                Step::TooMany => {
                    log!("guide: too many steps in one answer");
                    self.guide.broken = true;
                    self.guide.held.clear();
                    self.guide.layer.exchange.asks_first = false;
                    self.note_guide_fact(Fact {
                        done: false,
                        text: "Stopped: too many steps at once".into(),
                        ..Fact::default()
                    });
                }
                Step::Refused { why, acts } => {
                    log!("guide: refused {why}");
                    if acts {
                        self.guide.broken = true;
                        self.note_guide_fact(Fact {
                            done: false,
                            text: "Red could not read one of the steps".into(),
                            ..Fact::default()
                        });
                    }
                }
            }
        };
        let writing = !self.guide.held.is_empty()
            && self.guide.running.is_none()
            && self.guide.layer.has_text();
        let note = note.or(writing.then_some("I'll ask you first, when this line is empty."));
        if self.guide.layer.exchange.note != note {
            self.guide.layer.exchange.note = note;
            self.guide.dirty = true;
        }
        let Some(running) = &mut self.guide.running else {
            return Ok(());
        };
        let (answer, _) = self.guide.catalog.fill_in(running.script.prose());
        let exchange = &mut self.guide.layer.exchange;
        if !answer.is_empty() || !exchange.facts.is_empty() {
            exchange.phase = Phase::Answering;
        }
        if exchange.answer != answer {
            exchange.answer = answer;
            self.guide.dirty = true;
        }
        let settled = self.guide.late.is_none() && self.guide.search.is_none();
        if running.ended && self.guide.queue.is_empty() && settled {
            self.finish_guide_turn();
        }
        Ok(())
    }

    /// Runs a command, or holds it back until the user agrees.
    pub(super) async fn do_for_guide(
        &mut self,
        mut command: Command,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        let own = [FOCUS, GO_TO].contains(&command.id.as_str());
        let entry = self.guide.catalog.command(&command.id);
        if command.id == sight::OWN_COMMAND {
            return Ok(());
        }
        if entry.is_none() && !own {
            self.guide.broken = true;
            self.note_guide_fact(Fact {
                done: false,
                text: "Red has no command for that".into(),
                ..Fact::default()
            });
            return Ok(());
        }
        let effect = entry.and_then(|entry| entry.effect);
        let entry_title = entry.map(|entry| entry.title.clone());
        let asks = !own && (reach::asks_first(effect) || self.needs_consent(&command));
        if let Some(why) = self.why_not_now(&command) {
            self.note_guide_fact(not_done(entry_title, why));
            return Ok(());
        }
        // What comes after a held command has to wait too, to keep the order.
        if asks || !self.guide.held.is_empty() {
            if command.window.is_none() {
                // The focus can move before the user answers. After some steps, only
                // running them shows where this one acts.
                command.window = if self.held_steps_lead_elsewhere() {
                    let goes_to = self.focus_after_held();
                    goes_to
                        .filter(|id| !acts_on_text(&command.id, effect) || self.shows_file(*id))
                        .map(|id| id.0)
                } else if acts_on_text(&command.id, effect) {
                    self.guide_file_windows(None).first().map(|(id, _)| id.0)
                } else {
                    self.window_manager.active_stable_window_id().map(|id| id.0)
                };
            }
            let buffer = self.buffer_in(command.window);
            self.guide.held.push(Held { command, buffer });
            self.guide.layer.exchange.asks_first = true;
            return Ok(());
        }
        let fact = self.run_guide_command(&command, buffer, runtime).await?;
        if self.guide.search.is_some() {
            // It runs again with what the search finds.
            self.guide.queue.push_front(Step::Do(command));
        } else {
            self.note_guide_fact(fact);
        }
        Ok(())
    }

    /// Why a command must not run now: something is to change, and the steps before it
    /// did not lead to a place that is certain.
    pub(super) fn why_not_now(&self, command: &Command) -> Option<&'static str> {
        let effect = self.guide.catalog.command(&command.id);
        let effect = effect.and_then(|entry| entry.effect);
        let own = [FOCUS, GO_TO].contains(&command.id.as_str());
        let edits = effect == Some(Effect::Edits)
            || ["lsp.rename", "lsp.code_action"].contains(&command.id.as_str());
        let asks = !own && (reach::asks_first(effect) || self.needs_consent(command));
        let closes = [CLOSE, CLOSE_OTHERS].contains(&command.id.as_str());
        if self.guide.broken && (edits || asks || (closes && command.window.is_none())) {
            Some("not done, because of the step before")
        } else if self.guide.chooses && (edits || asks || command.id == GO_TO) {
            Some("not done. Choose in the menu, then ask again")
        } else if self.guide.off_file && edits && command.window.is_none() {
            Some("not done, because the focus is not on a file")
        } else {
            None
        }
    }

    pub(super) fn held_steps_lead_elsewhere(&self) -> bool {
        self.guide.held.iter().any(|held| {
            let entry = self.guide.catalog.command(&held.command.id);
            let effect = entry.and_then(|entry| entry.effect);
            reach::leads_elsewhere(&held.command.id, effect)
        })
    }

    /// The window that the held steps go to, if that is certain before they run. Then
    /// the question can name it, and what runs in it.
    pub(super) fn focus_after_held(&self) -> Option<WindowId> {
        let mut at = self.window_manager.active_stable_window_id()?;
        for held in &self.guide.held {
            let id = held.command.id.as_str();
            let side = match id {
                "window.left" => Direction::Left,
                "window.right" => Direction::Right,
                "window.up" => Direction::Up,
                "window.down" => Direction::Down,
                FOCUS => {
                    at = WindowId(held.command.window?);
                    continue;
                }
                _ => {
                    let entry = self.guide.catalog.command(id);
                    let effect = entry.and_then(|entry| entry.effect);
                    let lays_out = entry.is_some_and(|entry| entry.category == "Window");
                    if lays_out || reach::leads_elsewhere(id, effect) {
                        return None;
                    }
                    continue;
                }
            };
            // From another window this shows only later, and the same key can also go to
            // a side pane.
            let from = held.command.window.map_or(at, WindowId);
            let active = self.window_manager.active_stable_window_id();
            if Some(from) != active || self.panel_manager.any_visible() {
                return None;
            }
            let index = self.window_manager.find_window_in_direction(side)?;
            at = self.window_manager.windows().get(index)?.id;
        }
        Some(at)
    }

    pub(super) fn shows_file(&self, window: WindowId) -> bool {
        let files = self.guide_file_windows(None);
        files.iter().any(|(id, _)| *id == window)
    }

    pub(super) fn buffer_in(&self, window: Option<u64>) -> Option<BufferId> {
        let window = self.window_manager.window(WindowId(window?))?;
        let buffer = self.buffer_manager.get(window.buffer_index)?;
        Some(buffer.id())
    }

    /// Waits for a search. Returns whether it is still going on.
    pub(super) async fn look_for_search_result(&mut self) -> bool {
        let Some(search) = self.guide.search.as_mut().filter(|s| s.found.is_none()) else {
            return false;
        };
        if !search.task.is_finished() {
            if search.until <= Instant::now() {
                // It ends soon, with what it has.
                search.stop.store(true, Ordering::Relaxed);
            }
            return true;
        }
        let found = (&mut search.task).await;
        search.found = Some(found.unwrap_or_default());
        self.guide.dirty = true;
        false
    }

    /// The user went on in the editor, so a change from now on can be theirs.
    pub(super) fn give_up_late_result(&mut self) {
        let Some(late) = self.guide.late.take() else {
            return;
        };
        self.guide.broken = true;
        if let Some(fact) = self.guide.layer.exchange.facts.get_mut(late.fact) {
            fact.text = format!("{}: not done yet when you went on", fact.text);
        }
    }

    /// Finishes a command whose result arrives after it ran.
    pub(super) fn look_for_late_result(&mut self) {
        let Some(late) = &self.guide.late else {
            return;
        };
        let changed = self.late_print(late.window, late.buffer) != late.before;
        // Formatting changes the text before the file is written, and that can fail.
        let (over, worked) = match &late.saves {
            Some(files) => {
                let over = !self.save_is_pending(files);
                (over, over && !self.has_unsaved(files))
            }
            None if changed => (true, true),
            None => match &late.formats {
                Some(message) => {
                    let over = !self.is_formatting(late.buffer);
                    (over, over && *message == self.last_error)
                }
                None => (false, false),
            },
        };
        if !over && late.until > Instant::now() {
            return;
        }
        let late = self.guide.late.take().expect("checked above");
        self.guide.dirty = true;
        // Red refuses the answer of a language server if someone else changed the text in
        // the meantime, so this is the work of the step.
        let now = self.text_places();
        for (window, place) in &mut self.guide.places {
            let new = now.get(window).copied().flatten();
            let ours = |id| id == late.buffer || late.saves.iter().flatten().any(|one| *one == id);
            if place.is_some() && new.is_some_and(|new| *window == late.window || ours(new.0)) {
                *place = new;
            }
        }
        if changed {
            self.note_guide_change(late.window, late.buffer, late.text);
            self.light_up_changes(&late.look, None, Tone::Ember);
        }
        if worked {
            let name = self.guide_window_name(late.window);
            let line = self
                .window_manager
                .window(late.window)
                .map_or(0, |window| window.cursor_line() + 1);
            if let Some(fact) = self.guide.layer.exchange.facts.get_mut(late.fact) {
                fact.done = true;
                if late.formats.is_some() && !changed {
                    fact.text = format!("{}: nothing to change", fact.text);
                } else if late.place {
                    fact.text = format!("{}, line {line} of {name}", fact.text);
                }
            }
        } else {
            self.guide.broken = true;
            let message = self.message_after_command().map(|(_, text)| text);
            if let Some(fact) = self.guide.layer.exchange.facts.get_mut(late.fact) {
                let why = message.unwrap_or_else(|| match late.saves {
                    Some(_) => "not saved yet".into(),
                    None => "nothing changed".into(),
                });
                fact.told = Some(fact.text.clone());
                fact.text = format!("{}: {why}", fact.text);
            }
        }
    }

    /// Whether a save still waits for a language server to format the text.
    pub(super) fn save_is_pending(&self, files: &[BufferId]) -> bool {
        files.iter().any(|id| self.has_pending_format_save(*id))
    }

    /// Whether a language server still has to answer a request to format a file.
    pub(super) fn is_formatting(&self, file: BufferId) -> bool {
        let mut pending = self.pending_lsp_edit_requests.values();
        pending.any(|edit| edit.buffer_id == file && edit.save.is_none())
    }

    pub(super) fn has_unsaved(&self, files: &[BufferId]) -> bool {
        self.buffer_manager
            .iter()
            .any(|file| files.contains(&file.id()) && file.is_dirty())
    }

    // Asking first ---------------------------------------------------------------

    /// Asks once for everything that a request holds back.
    pub(super) fn ask_for_guide(&mut self, buffer: &mut RenderBuffer) -> anyhow::Result<()> {
        let covered = self.current_dialog.is_some()
            || self.keyboard_shortcuts.is_some()
            || matches!(self.guide.away, Some(Away::Menu(_)));
        if self.guide.asking.is_some() {
            if !covered {
                // Closed without an answer, for example with the guide's own key.
                self.decline_for_guide();
            }
            return Ok(());
        }
        // Under the user's typing, the next letter could be taken for an answer.
        let typing = self.guide.away == Some(Away::Editor)
            || self.guide.layer.has_text()
            || self.guide.held_key.is_some()
            || self
                .guide
                .typed_at
                .is_some_and(|at| at.elapsed() < TYPING_PAUSE);
        if self.guide.held.is_empty() || self.guide.running.is_some() || covered || typing {
            return Ok(());
        }
        let asked: Vec<Asked> = self
            .guide
            .held
            .iter()
            .map(|held| self.what_it_asks(&held.command))
            .collect();
        self.guide.said = (question_text(&asked), self.unsaved(None));
        let mut text = question_text(&asked);
        if std::mem::take(&mut self.guide.outdated) {
            text = format!("This has changed since you were asked.\n\n{text}");
        }
        let loses = asked.iter().any(|one| one.weight == Weight::Loses);
        // A letter is quick, and right for what does no harm.
        let letter = asked.iter().all(|one| one.weight < Weight::Unknown);
        let accept = match asked.as_slice() {
            [one] => one.title.clone(),
            _ => "Do all of this".to_string(),
        };
        self.guide.questions += 1;
        let question = self.guide.questions;
        let answer = |accepted| Action::GuideAnswer { question, accepted };
        let mut dialog = Confirmation::new_choices(
            self,
            NAME,
            text,
            vec![
                ConfirmationChoice::new("Not now", Some('n'), answer(false)),
                ConfirmationChoice::new(accept, letter.then_some('y'), answer(true)),
            ],
            0,
            0,
        )
        .must_be_read();
        if loses {
            dialog = dialog.destructive();
        }
        if !letter {
            // What a letter cannot accept, pasted keys must not accept either.
            dialog = dialog.needs_a_pause();
        }
        self.current_dialog = Some(Box::new(dialog));
        self.guide.asking = Some(question);
        self.guide.away = Some(Away::Menu(self.mode));
        self.render(buffer)
    }

    /// What the question says about one command.
    fn what_it_asks(&self, command: &Command) -> Asked {
        let window = command.window.map(WindowId);
        let name = window.map(|id| self.guide_window_name(id));
        let Some(entry) = self.guide.catalog.command(&command.id) else {
            let place = command.topic.clone().or(name).unwrap_or_default();
            let line = place.parse::<usize>().is_ok();
            let title = format!("Go to {}{place}", if line { "line " } else { "" });
            return Asked {
                line: title.clone(),
                title,
                notes: Vec::new(),
                weight: Weight::Harmless,
            };
        };
        let named = names_its_window(entry);
        let unit = match reach::takes(&command.id) {
            Takes::Cells => "cell",
            _ => "line",
        };
        let amount = match command.cells {
            Some(1) => Some(format!("1 {unit}")),
            Some(count) => Some(format!("{count} {unit}s")),
            None => command.whole.then(|| "all of its lines".to_string()),
        };
        let there = command.window.is_none() && acts_on_text(&command.id, entry.effect);
        let name = name.filter(|_| named);
        let name = name.or(there.then(|| "in the file that it goes to".to_string()));
        let closes = command.window.is_none() && command.id == CLOSE;
        let name = name.or(closes.then(|| "the one that it goes to".to_string()));
        let details: Vec<_> = name.into_iter().chain(amount).collect();
        let line = if details.is_empty() {
            entry.title.clone()
        } else {
            format!("{}: {}", entry.title, details.join(", "))
        };

        let mut notes = Vec::new();
        let mut weight = match entry.effect {
            Some(Effect::Discards) => Weight::Discards,
            Some(Effect::Lasts) => Weight::Lasts,
            Some(_) => Weight::Harmless,
            None => Weight::Unknown,
        };
        let running = self.busy_terminals_closed_by(command);
        if !running.is_empty() {
            let back = self.guide.catalog.way("terminal.toggle");
            notes.push(format!(
                "Still running: {}. It goes on in the background, and {} brings it back.",
                running.join(", "),
                back.unwrap_or_else(|| ":terminal".into()),
            ));
        }
        if command.id == CLOSE_OTHERS && self.panel_manager.any_visible() {
            notes.push("The side panes close too, and u can't reopen those.".into());
        }
        if LINKS.contains(&command.id.as_str()) {
            notes.push(match self.link_can_leave(command) {
                Some(true) => "This link opens outside of red.".into(),
                _ => "This link may open outside of red.".into(),
            });
        }
        if weight == Weight::Discards {
            let lost: Vec<_> = self.lost_by(command).into_iter().map(|one| one.2).collect();
            if !lost.is_empty() {
                weight = Weight::Loses;
                notes.push(format!("Unsaved changes are lost: {}", lost.join(", ")));
            }
        }
        if weight == Weight::Unknown {
            notes.push(format!(
                "{} This comes from a plugin, so u may not take it back.",
                entry.description
            ));
        }
        Asked {
            title: entry.title.clone(),
            line,
            notes,
            weight,
        }
    }

    /// Buffers with changes that are not on disk.
    pub(super) fn unsaved(&self, only: Option<WindowId>) -> Vec<Unsaved> {
        let only = only
            .and_then(|id| self.window_manager.window(id))
            .map(|window| window.buffer_index);
        self.buffer_manager
            .iter()
            .enumerate()
            .filter(|(index, buffer)| {
                buffer.is_dirty() && !buffer.terminal && only.is_none_or(|only| only == *index)
            })
            .map(|(_, buffer)| {
                let name = buffer.name();
                let name = name.rsplit('/').next().unwrap_or(name).to_string();
                (buffer.id(), buffer.revision(), name)
            })
            .collect()
    }

    /// The unsaved work that a command throws away.
    fn lost_by(&self, command: &Command) -> Vec<Unsaved> {
        let entry = self.guide.catalog.command(&command.id);
        let Some(entry) = entry.filter(|entry| entry.effect == Some(Effect::Discards)) else {
            return Vec::new();
        };
        let window = command.window.map(WindowId);
        self.unsaved(window.filter(|_| names_its_window(entry)))
    }

    /// Whether a command throws away something that did not exist when the user was asked.
    fn loses_something_new(&self, command: &Command) -> bool {
        let known = &self.guide.said.1;
        self.lost_by(command).iter().any(|one| !known.contains(one))
    }

    /// A language server or an agent can change a file while the question is open.
    fn question_is_outdated(&self) -> bool {
        let held = &self.guide.held;
        let asked: Vec<_> = held
            .iter()
            .map(|held| self.what_it_asks(&held.command))
            .collect();
        question_text(&asked) != self.guide.said.0
            || held
                .iter()
                .any(|held| self.loses_something_new(&held.command))
    }

    fn decline_for_guide(&mut self) {
        self.guide.asking = None;
        let held = std::mem::take(&mut self.guide.held);
        self.note_skipped(held);
        self.guide.last_effect = self.guide_effects();
        self.guide.dirty = true;
    }

    /// Says which commands did not run.
    fn note_skipped(&mut self, held: impl IntoIterator<Item = Held>) {
        let titles: Vec<_> = held
            .into_iter()
            .filter_map(|held| {
                let entry = self.guide.catalog.command(&held.command.id)?;
                Some(entry.title.clone())
            })
            .collect();
        if !titles.is_empty() {
            self.note_guide_fact(Fact {
                done: false,
                text: format!("Not done: {}", titles.join(", ")),
                ..Fact::default()
            });
        }
    }

    /// The user's answer in the dialog. Returns whether the editor quits.
    pub(in crate::editor) async fn answer_for_guide(
        &mut self,
        question: u64,
        accepted: bool,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<bool> {
        if self.guide.asking != Some(question) {
            return Ok(false);
        }
        if !accepted {
            self.decline_for_guide();
            return Ok(false);
        }
        if self.question_is_outdated() {
            self.guide.asking = None;
            self.guide.away = None;
            self.guide.outdated = true;
            self.guide.dirty = true;
            return Ok(false);
        }
        self.guide.asking = None;
        self.guide.quit = false;
        // The dialog is closed, and the layer has the keyboard again.
        self.guide.away = None;
        // What the assistant wrote was written before any of this happened.
        self.guide.layer.exchange.answer.clear();
        self.guide.layer.exchange.asks_first = false;
        self.guide.approved = std::mem::take(&mut self.guide.held).into();
        self.continue_guide(buffer, runtime).await?;
        self.guide.dirty = true;
        Ok(self.guide_quits())
    }

    /// Runs the next command that the user agreed to. One that did not work, such as a
    /// failed save, keeps the others from running.
    pub(super) async fn do_approved(
        &mut self,
        held: Held,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        let Held {
            command,
            buffer: expected,
        } = &held;
        let why = self.why_not_now(command).filter(|_| !self.guide.broken);
        if let Some(why) = why {
            let title = self.guide.catalog.command(&command.id);
            let title = title.map(|entry| entry.title.clone());
            self.guide.broken = true;
            self.note_guide_fact(not_done(title, why));
            let rest = std::mem::take(&mut self.guide.approved);
            self.note_skipped(rest);
            self.guide.last_effect = self.guide_effects();
            return Ok(());
        }
        if !self.guide.broken && self.buffer_in(command.window) != *expected {
            self.guide.broken = true;
            self.note_guide_fact(Fact {
                done: false,
                text: "That window shows something else now".into(),
                ..Fact::default()
            });
        }
        // Only now it shows which window that is, and that something runs there.
        let surprise = command.window.is_none()
            && [CLOSE, CLOSE_OTHERS].contains(&command.id.as_str())
            && !self.busy_terminals_closed_by(command).is_empty();
        if !self.guide.broken && (surprise || self.loses_something_new(command)) {
            // A file can also get its changes while the steps before are running.
            let mut held = held;
            if surprise {
                let window = self.window_manager.active_stable_window_id();
                held.command.window = window.map(|id| id.0);
                held.buffer = self.buffer_in(held.command.window);
            }
            self.guide.held = std::iter::once(held)
                .chain(std::mem::take(&mut self.guide.approved))
                .collect();
            self.guide.outdated = true;
            self.guide.layer.exchange.asks_first = true;
            return Ok(());
        }
        if self.guide.broken {
            let rest = std::mem::take(&mut self.guide.approved);
            self.note_skipped(std::iter::once(held).chain(rest));
        } else {
            let entry = self.guide.catalog.command(&command.id);
            let effect = entry.and_then(|entry| entry.effect);
            self.guide.lasting |= reach::asks_first(effect) || command.id == CLOSE_OTHERS;
            let before = self.unsaved(None);
            let fact = self.run_guide_command(command, buffer, runtime).await?;
            // The user agreed to this step, so they know what it changed. But not what
            // someone else had changed in the same file before it.
            let mut own = self.unsaved(None);
            let known = &mut self.guide.said.1;
            own.retain(|now| {
                let old = before.iter().find(|old| old.0 == now.0);
                old.is_none_or(|old| old != now && known.contains(old))
            });
            known.extend(own);
            if self.guide.search.is_some() {
                self.guide.approved.push_front(held);
                return Ok(());
            }
            self.note_guide_fact(fact);
            if self.guide.quit {
                self.guide.approved.clear();
            }
        }
        self.guide.last_effect = self.guide_effects();
        Ok(())
    }

    /// Gives the keyboard to a menu that a command opened, also if it comes late.
    pub(super) fn watch_guide_menu(&mut self) {
        let Some(until) = self.guide.opening else {
            return;
        };
        let open = self.current_dialog.is_some() || self.keyboard_shortcuts.is_some();
        if open && self.guide.away.is_none() {
            self.guide.away = Some(Away::Menu(self.mode));
        }
        if open || until <= Instant::now() {
            self.guide.opening = None;
        }
    }

    pub(super) fn guide_effects(&self) -> Option<String> {
        let effects: Vec<_> = self
            .guide
            .layer
            .exchange
            .facts
            .iter()
            .map(Fact::for_model)
            .collect();
        (!effects.is_empty()).then(|| self.without_secret_names(&effects.join("; ")))
    }

    pub(super) fn note_guide_fact(&mut self, fact: Fact) {
        let still = self.guide.motion.light.still;
        if fact.done && !still && self.preferences.greet_from_guide() {
            // The first thing it ever did for this user.
            self.guide.motion.light.burst(Instant::now());
        }
        self.guide.layer.exchange.facts.push(fact);
    }

    fn finish_guide_turn(&mut self) {
        let Some(running) = self.guide.running.take() else {
            return;
        };
        self.guide.dirty = true;
        let exchange = &mut self.guide.layer.exchange;
        exchange.phase = Phase::Idle;
        if exchange.answer.is_empty() && exchange.facts.is_empty() && !exchange.asks_first {
            let (_, invented) = self.guide.catalog.fill_in(running.script.prose());
            exchange.answer = if invented > 0 {
                // All it had to say was a shortcut that does not exist.
                let menu = self.guide.catalog.way("editor.command_palette");
                let menu = menu.map_or("The menu of all commands".into(), |key| format!("`{key}`"));
                format!("I don't know the key for that. {menu} finds commands by name.")
            } else {
                "I have no answer to that. Can you say it another way?".into()
            };
        }
        self.guide
            .conversation
            .push_back((exchange.asked.clone(), exchange.shown_answer().to_string()));
        if self.guide.conversation.len() > REMEMBERED_EXCHANGES {
            self.guide.conversation.pop_front();
        }
        self.guide.last_effect = if self.guide.held.is_empty() {
            self.guide_effects()
        } else {
            Some("Red is asking the user for permission".into())
        };
    }

    /// Opens the agent window with this conversation as a draft. Sending it is up to
    /// the user.
    /// The user may say `@fish` for the shell that red calls `@shell`.
    fn with_terminal_names(&self, text: &str) -> String {
        let shell = default_shell();
        let shell = shell.rsplit('/').next().unwrap_or_default();
        replace_mentions(text, |name| {
            let means_shell =
                name.eq_ignore_ascii_case(shell) && self.terminals.own_terminal(name).is_none();
            let mut own: Vec<_> = self.terminals.own_terminals().collect();
            own.retain(|pane| pane.is_shell());
            match own.last() {
                Some(pane) if means_shell => pane.name(),
                _ => format!("@{name}"),
            }
        })
    }

    /// What the agent gets as a draft that the user can still change.
    pub(super) fn guide_handover(&self) -> String {
        let mut prompt = format!("I started this in the editor's {NAME} layer:\n\n");
        let exchange = &self.guide.layer.exchange;
        let current = (exchange.asked.clone(), exchange.shown_answer().to_string());
        let mut earlier: Vec<_> = self.guide.conversation.iter().collect();
        if earlier.last() == Some(&&current) {
            earlier.pop();
        }
        // A mention lets the agent read that terminal. Only what the user hands over now
        // may do that, not what they or the model said before.
        let quoted = |text: &str| replace_mentions(text, str::to_string);
        for (asked, answered) in earlier {
            prompt.push_str(&format!("Me: {}\n", quoted(asked)));
            if !answered.is_empty() {
                prompt.push_str(&format!("{NAME}: {}\n", quoted(answered)));
            }
        }
        let (asked, answered) = &current;
        prompt.push_str(&format!("Me: {}\n", self.with_terminal_names(asked)));
        if !answered.is_empty() {
            prompt.push_str(&format!("{NAME}: {}\n", quoted(answered)));
        }
        prompt.push_str("\nPlease take it from here. ");
        prompt
    }

    pub(super) async fn hand_guide_over(
        &mut self,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        self.plugin_registry
            .ensure_command_registered(runtime, "AgentOpen")
            .await;
        if runtime.command_plugin("AgentOpen").is_none() {
            self.guide.layer.exchange.phase =
                Phase::Failed("The agent window is not available.".into());
            return Ok(());
        }
        let prompt = self.guide_handover();
        self.close_guide();
        self.end_typing_for_guide(buffer, runtime).await?;
        if !self.is_normal() {
            self.execute_with_tracking(&Action::EnterMode(Mode::Normal), buffer, runtime, false)
                .await?;
        }
        self.execute_plugin_command(buffer, runtime, "AgentOpen")
            .await?;
        // The pane is created by a request, so the draft has to wait in the same queue.
        runtime.send_request(PluginRequest::Action(Action::StageInlineAssistHandoff {
            request_id: None,
            comment_followup: None,
            prompt,
            expected_draft: None,
        }));
        Ok(())
    }
}

fn refused(text: &str) -> Fact {
    Fact {
        text: text.to_string(),
        ..Fact::default()
    }
}

pub(super) fn not_done(title: Option<String>, why: &str) -> Fact {
    let title = title.unwrap_or_else(|| "Going there".into());
    Fact {
        text: format!("{title}: {why}"),
        ..Fact::default()
    }
}

/// How much a command deserves a look before the user agrees.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Weight {
    Harmless,
    Lasts,
    /// A plugin's command does not say what it changes.
    Unknown,
    Discards,
    /// There is unsaved work that it throws away now.
    Loses,
}

/// One command in a question.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Asked {
    title: String,
    line: String,
    notes: Vec<String>,
    weight: Weight,
}

/// The whole question: the most serious command first, then everything in order.
fn question_text(asked: &[Asked]) -> String {
    let full = |one: &Asked| {
        let mut lines = vec![one.line.clone()];
        lines.extend(one.notes.iter().cloned());
        lines.join("\n")
    };
    if let [one] = asked {
        return full(one);
    }
    let most = asked.iter().map(|one| one.weight).max();
    let worst = asked.iter().find(|one| Some(one.weight) == most);
    let mut text = worst.map(full).unwrap_or_default();
    text.push_str("\n\nEverything, in this order:");
    let mut number = 0;
    for same in asked.chunk_by(|a, b| a == b) {
        number += 1;
        text.push_str(&format!("\n{number}. {}", same[0].line));
        if same.len() > 1 {
            text.push_str(&format!(" ({} times)", same.len()));
        }
        if Some(&same[0]) != worst {
            for note in &same[0].notes {
                text.push_str(&format!("\n   {note}"));
            }
        }
    }
    text
}

/// A buffer with changes that are not on disk: its id, revision and name.
pub(super) type Unsaved = (BufferId, u64, String);

/// Whether a question about this command says which window or file it is for.
fn names_its_window(entry: &CommandPaletteEntry) -> bool {
    ["Window", "Buffer"].contains(&entry.category.as_str()) || acts_on_text(&entry.id, entry.effect)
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

/// The newest change in a buffer's undo history. `None` is the text as it was opened.
pub(super) fn latest_change(buffer: &crate::buffer::Buffer) -> Option<String> {
    let latest = buffer.undo_history.latest_transaction()?;
    Some(latest.id.clone())
}

/// Commands that make no sense in a terminal. Without a named window they go to a file.
pub(super) fn acts_on_text(id: &str, effect: Option<Effect>) -> bool {
    matches!(effect, Some(Effect::Edits | Effect::Moves))
        || ["file.save", "file.reload", "file.save_and_quit"].contains(&id)
        || (effect == Some(Effect::Opens) && id.starts_with("lsp."))
}

// Commands and undo ------------------------------------------------------------

impl Editor {
    /// What a command can change, for comparing before and after.
    pub(super) fn guide_fingerprint(&self) -> String {
        let windows: Vec<_> = self
            .window_manager
            .windows()
            .into_iter()
            .map(|window| {
                let shows = self.buffer_manager.get(window.buffer_index);
                // What a program prints is not the work of a command.
                let file = shows.filter(|buffer| !buffer.terminal);
                (
                    (window.id, window.position, window.size, window.wrap),
                    shows.map(|buffer| buffer.id()),
                    file.map(|buffer| (buffer.is_dirty(), window.cursor_line(), window.cx)),
                )
            })
            .collect();
        format!(
            "{windows:?} {:?} {:?} {:?} {:?}",
            self.guide_texts(),
            self.current_focus_target(),
            self.zoomed_pane,
            self.config.relative_line_numbers,
        )
    }

    /// Where the next step acts: the focused pane, its buffer and the cursor.
    pub(super) fn guide_place(&self) -> (Option<FocusTarget>, BufferId, usize, usize) {
        let (window, shows) = (self.window(), self.current_buffer());
        let cursor = match shows.terminal {
            true => (0, 0),
            false => (window.cursor_line(), window.cx),
        };
        (self.current_focus_target(), shows.id(), cursor.0, cursor.1)
    }

    /// After a step that moved the focus: whether an edit has a file to act on.
    fn note_guide_place(&mut self) {
        let window = self.window_manager.active_stable_window_id();
        let on_file = !self.panel_manager.has_focused_panel()
            && self
                .guide_file_windows(None)
                .first()
                .is_some_and(|(id, _)| Some(*id) == window);
        self.guide.off_file = !on_file;
    }

    /// The same for the one window and buffer that a late result can arrive in.
    pub(super) fn late_print(&self, window: WindowId, buffer: BufferId) -> String {
        let shown = self.window_manager.window(window).map(|window| {
            let shows = self.buffer_manager.get(window.buffer_index);
            (
                window.cursor_line(),
                window.cx,
                shows.map(|buffer| buffer.id()),
            )
        });
        let text = self
            .buffer_manager
            .iter()
            .find(|file| file.id() == buffer)
            .map(|file| (latest_change(file), file.is_dirty()));
        format!("{shown:?} {text:?}")
    }

    /// Where each buffer is in its undo history.
    fn guide_texts(&self) -> Vec<(BufferId, Option<String>)> {
        self.buffer_manager
            .iter()
            .filter(|buffer| !buffer.terminal)
            .map(|buffer| (buffer.id(), latest_change(buffer)))
            .collect()
    }

    pub(super) fn text_places(&self) -> HashMap<WindowId, Option<TextPlace>> {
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

    /// Before a step: whatever is not as the last one left it was someone else's doing.
    pub(super) fn check_places(&mut self) {
        let mut now = self.text_places();
        for (window, place) in &mut now {
            if self.guide.places.get(window) != Some(place) {
                *place = None;
            }
        }
        self.guide.places = now;
    }

    /// After a step: what changed is its work, but it does not make a place certain again
    /// unless it went to one.
    pub(super) fn note_places(&mut self, went_to_one: bool) {
        let active = self.window_manager.active_stable_window_id();
        let now = self.text_places();
        let before = std::mem::replace(&mut self.guide.places, now);
        let shown = self.shown_buffers();
        for (window, place) in &mut self.guide.places {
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
        let known = self.guide.definition.as_ref()?;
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

    fn remember_definition(&mut self, found: &crate::explore::NamedDefinition) {
        let file = self.current_buffer();
        self.guide.definition = Some(Definition {
            file: file.id(),
            revision: file.revision(),
            name: found.name.clone(),
            line: found.line,
            lines: found.lines,
        });
    }

    pub(super) async fn run_guide_command(
        &mut self,
        command: &Command,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<Fact> {
        self.check_places();
        let turn = self.guide.turn;
        // Something that changed nothing must not replace what `u` takes back.
        let earlier = self
            .guide
            .checkpoint
            .take_if(|checkpoint| checkpoint.turn != turn);
        let effect = self.guide.catalog.command(&command.id).map(|c| c.effect);
        let display_only =
            effect.is_none_or(|e| matches!(e, Some(Effect::Looks | Effect::Toggles)));
        // Another window must not go on with what was being typed in this one.
        let leaves = reach::focus_after(&command.id, effect.flatten()) != FocusAfter::Kept
            || [CLOSE, CLOSE_OTHERS].contains(&command.id.as_str());
        if leaves || !display_only {
            self.end_typing_for_guide(buffer, runtime).await?;
        }
        self.remember_for_guide();
        let before = self.event_snapshot();
        let texts = self.guide_texts();
        let looks = self.guide_fingerprint();
        let look = self.guide_look();
        let known: HashSet<BufferId> = self.buffer_manager.iter().map(|b| b.id()).collect();
        let was_deferred = self.defer_motion_render;
        let result = Box::pin(self.try_guide_command(command, buffer, runtime)).await;
        self.defer_motion_render = was_deferred;
        let fact = result.unwrap_or_else(|error| self.guide_command_failed(command, &error));
        self.note_places(command.id == GO_TO && fact.done);
        let opened = self.buffers_opened_since(&known);
        for (id, text) in texts {
            self.note_guide_edit(id, text);
        }
        let changed = self.guide_fingerprint() != looks;
        if changed {
            self.light_up_changes(&look, command.window, Tone::Ember);
        }
        if let Some(checkpoint) = &mut self.guide.checkpoint {
            checkpoint.opened.extend(opened);
            checkpoint.changed |= changed;
            let nothing = !checkpoint.changed && checkpoint.toggled.is_empty();
            if nothing && self.guide.late.is_none() && earlier.is_some() {
                self.guide.checkpoint = earlier;
            }
        }
        self.note_guide_windows();
        self.tell_plugins_of_guide(before, runtime).await?;
        // For every command alike, so that none can be forgotten: a step that did not
        // work leaves the next one in a place that the model did not mean.
        let waits = self.guide.late.is_some() || self.guide.search.is_some();
        self.guide.broken |= !fact.done && !fact.already && !waits;
        Ok(fact)
    }

    /// By key, a command that fails shows a message. Here it is a step that failed.
    fn guide_command_failed(&mut self, command: &Command, error: &anyhow::Error) -> Fact {
        log!("guide: {} failed: {error:#}", command.id);
        self.guide.search = None;
        let entry = self.guide.catalog.command(&command.id);
        let title = entry.map_or_else(|| "That".to_string(), |entry| entry.title.clone());
        Fact {
            done: false,
            already: false,
            text: format!("{title}: {error:#}"),
            told: Some(title),
            key: None,
        }
    }

    /// Terminals and empty buffers that a command left behind.
    fn buffers_opened_since(&self, known: &HashSet<BufferId>) -> Vec<BufferId> {
        self.buffer_manager
            .iter()
            .filter(|buffer| buffer.terminal || buffer.file.is_none())
            .map(|buffer| buffer.id())
            .filter(|id| !known.contains(id))
            .collect()
    }

    /// What the user is typing becomes their own undo step. It has to end before the
    /// place in the history is noted, or `u` would take it back too.
    pub(super) async fn end_typing_for_guide(
        &mut self,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        // Helix has a session of its own, and only its Escape ends an insertion there.
        // The first one may only cancel a key that waits for another.
        #[cfg(feature = "helix")]
        if self.config.editing_model == crate::config::EditingModel::Helix {
            for _ in 0..2 {
                let Some(owner) = self.felix_owner().filter(|_| self.is_insert()) else {
                    break;
                };
                let key = "<esc>".to_string();
                self.execute_with_tracking(
                    &Action::FelixInput { key, owner },
                    buffer,
                    runtime,
                    false,
                )
                .await?;
            }
            return Ok(());
        }
        if self.is_insert() {
            self.execute_with_tracking(&Action::EnterMode(Mode::Normal), buffer, runtime, false)
                .await?;
        }
        Ok(())
    }

    /// Notes that a buffer's text changed since `before`, so that undo can go back.
    pub(super) fn note_guide_edit(&mut self, id: BufferId, before: Option<String>) {
        let Some(after) = self
            .buffer_manager
            .iter()
            .find(|buffer| buffer.id() == id)
            .map(latest_change)
        else {
            return;
        };
        let Some(checkpoint) = &mut self.guide.checkpoint else {
            return;
        };
        if after == before {
            return;
        }
        match checkpoint.edited.iter_mut().find(|edit| edit.buffer == id) {
            Some(edit) if edit.after == before => edit.after = after,
            // Someone else changed it in between. Then undo is not offered.
            Some(_) => {}
            None => checkpoint.edited.push(Edited {
                buffer: id,
                before,
                after,
            }),
        }
    }

    /// Takes over a change that arrived after its command.
    pub(super) fn note_guide_change(
        &mut self,
        window: WindowId,
        buffer: BufferId,
        text: Option<String>,
    ) {
        self.note_guide_edit(buffer, text);
        let shows = self
            .window_manager
            .window(window)
            .and_then(|window| self.buffer_manager.get(window.buffer_index))
            .map(|buffer| buffer.id());
        self.note_guide_windows();
        if let Some(checkpoint) = &mut self.guide.checkpoint {
            checkpoint.changed = true;
            let jump = checkpoint
                .jumped
                .iter_mut()
                .find(|jump| jump.window == window);
            if let (Some(jump), Some(shows)) = (jump, shows) {
                jump.landed = shows;
            }
        }
    }

    /// Windows that show files: the named one first, then the active one.
    pub(super) fn guide_file_windows(&self, named: Option<u64>) -> Vec<(WindowId, usize)> {
        let active = self.window_manager.active_stable_window_id();
        let mut files: Vec<(WindowId, usize)> = self
            .window_manager
            .windows()
            .into_iter()
            .filter(|window| {
                self.buffer_manager
                    .get(window.buffer_index)
                    .is_some_and(|buffer| !buffer.terminal && buffer.directory.is_none())
            })
            .map(|window| (window.id, window.buffer_index))
            .collect();
        // From a terminal, the window that the user came from is the likely one.
        let last = match &self.terminals.return_to {
            Some(FocusTarget::Window(id)) => Some(*id),
            _ => None,
        };
        files.sort_by_key(|(id, _)| (named != Some(id.0), Some(*id) != active, Some(*id) != last));
        files
    }

    async fn try_guide_command(
        &mut self,
        command: &Command,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<Fact> {
        let target = match command.window.map(WindowId) {
            Some(id) if self.window_manager.window(id).is_none() => {
                return Ok(refused("That window is not open any more"));
            }
            target => target,
        };
        let before = self.guide_fingerprint();
        let origin = self.current_focus_target();
        let foreign = self.current_dialog.is_some() || self.keyboard_shortcuts.is_some();

        if command.id == FOCUS {
            let id = target.expect("parsing requires a window");
            let key = self.guide_focus_key(id);
            self.focus_target(&FocusTarget::Window(id));
            self.render(buffer)?;
            self.note_guide_windows();
            let name = self.guide_window_name(id);
            let arrived = self.current_focus_target() == Some(FocusTarget::Window(id));
            self.note_guide_place();
            return Ok(if !arrived {
                refused(&format!("The focus cannot go to {name}"))
            } else if self.guide_fingerprint() == before {
                Fact {
                    already: true,
                    ..refused(&format!("The focus is already on {name}"))
                }
            } else {
                Fact {
                    done: true,
                    already: false,
                    text: format!("Focus on {name}"),
                    told: None,
                    key,
                }
            });
        }

        if command.id == GO_TO {
            return self.guide_go_to(command, buffer, runtime).await;
        }

        let Some(entry) = self.guide.catalog.command(&command.id).cloned() else {
            return Ok(refused("That command is not available here"));
        };
        let focus = reach::focus_after(&command.id, entry.effect);
        if focus == FocusAfter::Menu && foreign && !matches!(self.guide.away, Some(Away::Menu(_))) {
            // Another menu would replace it, with what the user typed there.
            return Ok(refused("Close what is open in the editor first"));
        }
        let target = target.or_else(|| {
            acts_on_text(&command.id, entry.effect)
                .then(|| self.guide_file_windows(None).first().map(|(id, _)| *id))
                .flatten()
        });
        let was_deferred = std::mem::replace(&mut self.defer_motion_render, true);
        if reach::takes(&command.id) != Takes::Nothing || command.id == "window.balance" {
            // Window commands act on a focused pane when there is one.
            self.panel_manager.focus_editor();
            if let Some(index) = target.and_then(|id| self.window_manager.window_index(id)) {
                self.set_active_window(index);
            }
        }
        if focus == FocusAfter::Menu {
            self.defer_motion_render = was_deferred;
            return self.open_guide_menu(command, &entry, buffer, runtime).await;
        }
        let window = self.window().id;
        let closing = self.guide_window_name(window);
        let from = self.guide_spot();
        let (acted_on, text) = (from.view.id, latest_change(self.current_buffer()));
        let certain = self.guide.places.get(&window).is_some_and(Option::is_some);
        let action = if entry.effect == Some(Effect::Edits) && !command.whole && !certain {
            self.defer_motion_render = was_deferred;
            return Ok(refused(&format!(
                "{}: not done, because the cursor or the text changed in the meantime",
                entry.title
            )));
        } else if command.whole {
            let Some(lines) = self.defined_lines() else {
                self.defer_motion_render = was_deferred;
                return Ok(refused("Go to a function or type first"));
            };
            let sized = Command {
                cells: Some(lines),
                ..command.clone()
            };
            sized.action(&entry)
        } else {
            match command.action(&entry) {
                // "Comment these lines" means the selected ones.
                Action::ToggleCommentLines(_) if command.cells.is_none() && self.is_visual() => {
                    Action::ToggleCommentSelection
                }
                action => action,
            }
        };
        // Going to the window that it acts on is not yet what the user asked for.
        let untouched = self.guide_fingerprint();
        let place = self.guide_place();
        let earlier_message = self.last_error.take();
        let result = match command.side.filter(|_| command.id == NEW_TERMINAL) {
            Some(side) => {
                self.clear_pane_zoom();
                self.open_terminal_at(None, Place::Beside(side), buffer)
                    .await
                    .map(|()| false)
            }
            None => self.execute(&action, buffer, runtime).await,
        };
        let message = self.message_after_command();
        if message.is_none() {
            self.last_error = earlier_message;
        }
        let acted = self.guide_fingerprint() != untouched;
        let arrived = self.guide_place() != place;
        let focuses = entry.effect == Some(Effect::Focuses);
        let leads = focuses || entry.effect == Some(Effect::Moves);
        let landed = self.current_buffer().id();
        let line = self.buffer_line() + 1;
        let switched_to = self.toggle_state(window, &action);
        if let Some(checkpoint) = &mut self.guide.checkpoint {
            if entry.effect == Some(Effect::Toggles) {
                checkpoint.toggled.push(Toggled {
                    window,
                    action: action.clone(),
                    left: switched_to,
                });
            }
            if matches!(entry.effect, Some(Effect::Moves | Effect::Edits)) {
                match checkpoint.jumped.iter_mut().find(|j| j.window == window) {
                    Some(jump) => jump.landed = landed,
                    None => checkpoint.jumped.push(Jumped {
                        window,
                        from,
                        landed,
                    }),
                }
            }
        }
        let back = focus == FocusAfter::Kept || (focuses && !arrived);
        if let (true, Some(origin)) = (back, &origin) {
            self.focus_target(origin);
        }
        if focuses && ![NEW_TERMINAL, "terminal.toggle"].contains(&command.id.as_str()) {
            self.note_guide_place();
        } else if leads {
            self.guide.off_file = false;
        }
        self.defer_motion_render = was_deferred;
        self.guide.quit |= result?;
        self.render(buffer)?;
        self.note_guide_windows();
        if entry.effect.is_none() {
            // A plugin may open a picker a moment later.
            self.guide.opening = Some(Instant::now() + LATE);
        }

        let changed = self.guide_fingerprint() != before;
        let saves = match command.id.as_str() {
            "file.save" | SAVE_AND_QUIT => Some(vec![acted_on]),
            "file.save_all" => Some(
                self.buffer_manager
                    .iter()
                    .filter(|file| !file.terminal)
                    .map(|file| file.id())
                    .collect(),
            ),
            _ => None,
        };
        let problem = message.as_ref().is_some_and(|(problem, _)| *problem);
        let save_waits = saves
            .as_ref()
            .is_some_and(|files| !problem && self.save_is_pending(files));
        let mut key = entry.shortcuts.first().cloned().or_else(|| {
            let colon = entry.colon.as_ref()?;
            Some(format!(":{}", colon.trim_start_matches(':')))
        });
        let mut title = entry.title.clone();
        if command.id == CLOSE {
            title = format!("{title}: {closing}");
        }
        if let Some(side) = command.side {
            let (place, mover) = match side {
                Direction::Right => ("on the right", Some("window.move_to_right")),
                Direction::Left => ("on the left", Some("window.move_to_left")),
                Direction::Up => ("above", Some("window.move_to_top")),
                Direction::Down => ("below", None),
            };
            title = format!("{title} {place}");
            // With more windows the second key would move it along the whole edge.
            let mover = mover.and_then(|id| self.guide.catalog.way(id));
            key = match (key, mover) {
                (Some(_), Some(_)) if self.window_manager.windows().len() != 2 => None,
                (Some(open), Some(mover)) => Some(format!("{open}, {mover}")),
                (key, _) => key,
            };
        }
        let title = &title;
        let formatted = command.id == FORMAT
            && message
                .as_ref()
                .is_some_and(|(_, text)| text.starts_with(ALREADY_FORMATTED));
        let said = |fallback: &str| {
            let why = message.as_ref().map_or(fallback, |(_, text)| text);
            format!("{title}: {why}")
        };
        let (done, text_shown) = match entry.effect {
            Some(Effect::Moves | Effect::Edits) if acted => {
                let name = self.guide_window_name(window);
                (true, format!("{title}, line {line} of {name}"))
            }
            Some(Effect::Edits) if formatted => (true, said("")),
            Some(Effect::Moves | Effect::Edits)
                if message.is_none()
                    && command.id.starts_with("lsp.")
                    && (command.id != FORMAT || self.is_formatting(acted_on)) =>
            {
                (false, title.clone())
            }
            Some(Effect::Toggles) => (true, title.clone()),
            Some(Effect::Focuses) if arrived => (true, title.clone()),
            Some(Effect::Looks) if changed || command.id.starts_with("debug.") => {
                (true, title.clone())
            }
            // These leave no other trace than the message.
            Some(Effect::Looks) if message.as_ref().is_some_and(|(problem, _)| !problem) => {
                (true, said(""))
            }
            Some(
                Effect::Looks | Effect::Focuses | Effect::Moves | Effect::Edits | Effect::Opens,
            ) => (false, said("nothing to change")),
            Some(Effect::Lasts | Effect::Discards) | None => {
                let unsaved = saves.as_ref().is_some_and(|files| self.has_unsaved(files));
                let stays = matches!(action, Action::Quit(_)) || command.id == SAVE_AND_QUIT;
                let failed = unsaved || (stays && !self.guide.quit) || problem;
                match (&message, failed) {
                    // Formatting before a save can take a moment.
                    _ if save_waits => (false, title.clone()),
                    (_, false) if acts_on_text(&command.id, entry.effect) => {
                        (true, format!("{title}: {}", self.guide_window_name(window)))
                    }
                    (None, false) => (true, title.clone()),
                    _ => (!failed, said("it did not work")),
                }
            }
        };
        // The message can have paths and terminal titles in it. Those stay here.
        let told = message
            .as_ref()
            .filter(|(_, why)| text_shown.ends_with(why.as_str()))
            .map(|_| title.clone());
        if !done && text_shown == *title {
            self.guide.late = Some(Late {
                until: Instant::now() + LATE,
                before: self.late_print(window, acted_on),
                window,
                buffer: acted_on,
                text,
                fact: self.guide.layer.exchange.facts.len(),
                place: matches!(entry.effect, Some(Effect::Moves | Effect::Edits)),
                saves,
                formats: (command.id == FORMAT).then(|| self.last_error.clone()),
                look: self.guide_look(),
            });
        }
        // A link can open in a split while the focus stays where it is.
        self.guide.broken |= done && leads && !arrived;
        Ok(Fact {
            done,
            already: entry.effect == Some(Effect::Looks) && !problem,
            text: text_shown,
            told,
            key,
        })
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
        let line = name.trim_start_matches("line ").parse::<usize>().ok();
        let files = self.guide_file_windows(command.window);
        let Some((first, first_index)) = files.first().copied() else {
            return Ok(Fact {
                done: false,
                already: false,
                text: "No file is open in a window".into(),
                told: None,
                key: self.guide.catalog.way("file.picker"),
            });
        };

        if let Some(line) = line {
            self.guide_land(first, None, line.max(1), 0, buffer, runtime)
                .await?;
            let (at, file) = (self.buffer_line() + 1, self.guide_window_name(first));
            if at != line.max(1) {
                return Ok(refused(&format!(
                    "{file} has no line {line}. Its last one is {at}"
                )));
            }
            return Ok(Fact {
                done: true,
                text: format!("Line {at} of {file}"),
                ..Fact::default()
            });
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

        let from = self
            .buffer_manager
            .get(first_index)
            .and_then(|buffer| buffer.path())
            .map(std::path::PathBuf::from)
            .and_then(|path| std::path::absolute(path).ok());
        let here = std::env::current_dir()?;
        let from = from.unwrap_or_else(|| here.join("-"));
        let search = self.guide.search.take().filter(|s| s.place == place);
        let cut_short = search
            .as_ref()
            .is_some_and(|search| search.stop.load(Ordering::Relaxed));
        let Some((root, mut paths)) = search.and_then(|mut search| search.found.take()) else {
            let registry = self.highlighter.registry().as_ref().clone();
            let wanted = name.to_string();
            let stop = Arc::new(AtomicBool::new(false));
            let stopped = stop.clone();
            let task = tokio::task::spawn_blocking(move || {
                let root = from
                    .parent()
                    .and_then(crate::explore::repo_root)
                    .unwrap_or(here);
                let paths =
                    crate::explore::files_defining(&root, &from, &registry, &wanted, &stopped);
                (root, paths)
            });
            self.guide.search = Some(Search {
                place,
                until: Instant::now() + SEARCH,
                stop,
                task,
                found: None,
            });
            // Nobody sees this. The command runs again when the search is over.
            return Ok(Fact::default());
        };
        // Open files come first and decide themselves: they can have changes that are not
        // on disk, and no window has to show them.
        let files = self.buffer_manager.iter().enumerate();
        let (open, mut defining): (Vec<_>, Vec<_>) = files
            .filter(|(_, file)| !file.terminal && file.directory.is_none())
            .filter_map(|(index, file)| {
                let path = std::path::absolute(file.file.as_deref()?).ok()?;
                // As the search names it, also where a link leads to the project.
                let path = path.canonicalize().unwrap_or(path);
                let defines = self.exact_definition(index, name).is_some();
                Some((path.clone(), defines.then_some(path)))
            })
            .unzip();
        paths.retain(|path| {
            !open
                .iter()
                .any(|open| crate::utils::same_file_path(open, path))
        });
        defining.extend(paths.into_iter().map(Some));
        paths = defining.into_iter().flatten().collect();
        if let Some(only_in) = only_in {
            paths.retain(|path| path.ends_with(only_in));
        }
        let local = |path: &std::path::Path| {
            let path = path.strip_prefix(&root).unwrap_or(path);
            path.to_string_lossy().into_owned()
        };
        let name_of = |path: &std::path::Path| {
            let name = path.file_name().unwrap_or_default();
            name.to_string_lossy().into_owned()
        };
        let Some(path) = paths.first() else {
            // Names that only contain the word. Going to one of them would answer a
            // question that nobody asked.
            similar.dedup();
            for (window, name) in similar.into_iter().take(3) {
                self.offer_guide_place(Some(window), name.clone(), format!("Go to {name}"));
            }
            return Ok(Fact {
                done: false,
                text: if cut_short {
                    format!("No “{name}” found within {} seconds", SEARCH.as_secs())
                } else {
                    format!("No “{name}” in this project")
                },
                ..Fact::default()
            });
        };
        self.guide_land(first, Some(path), 1, 0, buffer, runtime)
            .await?;
        let Some(found) = self.exact_definition(self.buffer_manager.active_index(), name) else {
            // The file changed since the search.
            return Ok(Fact {
                done: false,
                already: false,
                text: format!("No “{name}” in {} any more", local(path)),
                told: Some(format!("No “{name}” in {} any more", name_of(path))),
                key: None,
            });
        };
        let line = found.line + 1;
        self.guide_land(first, None, line, found.column, buffer, runtime)
            .await?;
        self.remember_definition(&found);
        for other in paths.iter().skip(1).take(3) {
            let other = local(other);
            self.offer_guide_place(
                None,
                format!("{name} in {other}"),
                format!("{name} in {other}"),
            );
        }
        Ok(Fact {
            done: true,
            already: false,
            text: format!("Opened {}, line {line}", local(path)),
            told: Some(format!("Opened {}, line {line}", name_of(path))),
            key: None,
        })
    }

    /// Never a name that is only similar.
    fn exact_definition(
        &self,
        index: usize,
        name: &str,
    ) -> Option<crate::explore::NamedDefinition> {
        let found = self.definitions_in_buffer(index, name);
        found.into_iter().next().filter(|one| one.exact)
    }

    fn definitions_in_buffer(
        &self,
        index: usize,
        name: &str,
    ) -> Vec<crate::explore::NamedDefinition> {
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
        path: Option<&std::path::Path>,
        line: usize,
        column: usize,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        self.guide.off_file = false;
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
        let landed = self.current_buffer().id();
        if let Some(checkpoint) = &mut self.guide.checkpoint {
            match checkpoint
                .jumped
                .iter_mut()
                .find(|jump| jump.window == window)
            {
                Some(jump) => jump.landed = landed,
                None => checkpoint.jumped.push(Jumped {
                    window,
                    from,
                    landed,
                }),
            }
        }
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
        Fact {
            done: true,
            text: format!("{name}, line {at} of {file}{more}"),
            ..Fact::default()
        }
    }

    fn offer_guide_place(&mut self, window: Option<WindowId>, topic: String, label: String) {
        self.guide.layer.exchange.offers.push(label);
        self.guide.offers.push(Command {
            id: GO_TO.into(),
            window: window.map(|id| id.0),
            cells: None,
            whole: false,
            side: None,
            topic: Some(topic),
        });
    }

    /// Whether Enter in the open menu of commands runs one that Flare asks about.
    pub(super) fn enter_would_need_consent(&mut self) -> bool {
        let enter = Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        // This only says what the key stands for.
        let Some(KeyAction::Multiple(actions)) = self
            .current_dialog
            .as_mut()
            .and_then(|menu| menu.handle_event(&enter))
        else {
            return false;
        };
        actions.iter().any(|action| {
            if matches!(
                action,
                Action::CloseDialog | Action::RecordPickerHistory { .. }
            ) {
                return false;
            }
            let entry = self.guide.catalog.commands.iter();
            let Some(entry) = entry.into_iter().find(|entry| entry.action == *action) else {
                return true;
            };
            reach::asks_first(entry.effect)
                || reach::parse(&entry.id).is_ok_and(|command| self.needs_consent(&command))
        })
    }

    async fn open_guide_menu(
        &mut self,
        command: &Command,
        entry: &CommandPaletteEntry,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<Fact> {
        let topic = command.topic.clone().unwrap_or_default();
        let mode = self.mode;
        self.keyboard_shortcuts = None;
        let action = match command.id.as_str() {
            SHORTCUT_LIST if !topic.is_empty() => Action::SearchKeyboardShortcuts(topic.clone()),
            _ => entry.action.clone(),
        };
        let earlier_message = self.last_error.take();
        self.execute(&action, buffer, runtime).await?;
        let message = self.message_after_command();
        if message.is_none() {
            self.last_error = earlier_message;
        }
        if command.id != SHORTCUT_LIST && !topic.is_empty() {
            if let Some(menu) = &mut self.current_dialog {
                menu.handle_event(&Event::Paste(topic));
            }
            if command.id == COMMAND_MENU && self.enter_would_need_consent() {
                // One key would run it, without the question that Flare has to ask.
                self.execute(&action, buffer, runtime).await?;
            }
        }
        let resizes = action == Action::EnterPaneResizeMode;
        let open = self.menu_is_open() || self.mode != mode || self.has_term();
        // Without a message it may still come.
        let chooses = !resizes && (open || message.is_none());
        // It only said something. Where the user would have chosen a place or a change,
        // that is a step that failed.
        let nothing_to_choose = !open && message.is_some() && reach::is_a_choice(&command.id);
        self.guide.chooses |= chooses && command.id != SHORTCUT_LIST;
        if open {
            self.guide.away = Some(Away::Menu(mode));
        } else {
            self.guide.opening = Some(Instant::now() + LATE);
        }
        self.render(buffer)?;
        self.note_guide_windows();
        Ok(Fact {
            done: open
                || !(nothing_to_choose || message.as_ref().is_some_and(|(problem, _)| *problem)),
            already: false,
            text: match message {
                Some((_, text)) if !open => format!("{}: {text}", entry.title),
                _ => entry.title.clone(),
            },
            told: Some(entry.title.clone()),
            key: entry.shortcuts.first().cloned(),
        })
    }

    pub(super) fn guide_window_name(&self, id: WindowId) -> String {
        self.guide_sight()
            .windows
            .into_iter()
            .find(|window| window.handle == id.0)
            .map(|window| match window.kind {
                "file" => window.name,
                "terminal" if !window.name.is_empty() => window.name,
                kind => format!("the {kind}"),
            })
            .unwrap_or_default()
    }

    /// The key that would have moved the focus there, if one press does it.
    fn guide_focus_key(&self, target: WindowId) -> Option<String> {
        let index = self.window_manager.window_index(target)?;
        [
            (Direction::Left, "window.left"),
            (Direction::Right, "window.right"),
            (Direction::Up, "window.up"),
            (Direction::Down, "window.down"),
        ]
        .into_iter()
        .find(|(direction, _)| {
            self.window_manager.find_window_in_direction(*direction) == Some(index)
        })
        .and_then(|(_, id)| self.guide.catalog.command(id)?.shortcuts.first().cloned())
    }

    /// Takes a checkpoint before the first change of a request.
    pub(super) fn remember_for_guide(&mut self) {
        if self
            .guide
            .checkpoint
            .as_ref()
            .is_some_and(|checkpoint| checkpoint.turn == self.guide.turn)
        {
            return;
        }
        self.guide.checkpoint = Some(Checkpoint {
            turn: self.guide.turn,
            arrangement: self.window_manager.arrangement(),
            shown: self.shown_buffers(),
            texts: self.shown_texts(),
            opened: Vec::new(),
            jumped: Vec::new(),
            toggled: Vec::new(),
            edited: Vec::new(),
            changed: false,
            was: self.guide_layout(),
            left: self.guide_layout(),
        });
    }

    fn shown_texts(&self) -> HashMap<WindowId, (Rope, usize)> {
        let files = self.guide_file_windows(None).into_iter();
        files
            .filter_map(|(id, index)| {
                let line = self.window_manager.window(id)?.cursor_line();
                let text = self.buffer_manager[index].contents_snapshot();
                Some((id, (text, line)))
            })
            .collect()
    }

    /// Windows that came back show the place from before. The text can have changed
    /// while they were closed.
    fn correct_reopened_windows(&mut self, checkpoint: &Checkpoint, open: &[WindowId]) {
        for (id, index) in self.guide_file_windows(None) {
            let Some((before, line)) = checkpoint.texts.get(&id).filter(|_| !open.contains(&id))
            else {
                continue;
            };
            let file = &self.buffer_manager[index];
            let line = line_after_changes(before, *line, &file.contents_snapshot());
            let (pos, top) = (file.pos, file.vtop);
            let at = self.window_manager.window_index(id);
            let mut windows = self.window_manager.windows_mut();
            let Some(window) = at.and_then(|at| windows.get_mut(at)) else {
                continue;
            };
            if let Some(line) = line {
                window.vtop = line.saturating_sub(window.cy);
                window.cy = line - window.vtop;
            } else {
                // As for any file that a window shows again.
                let vx = window.vx;
                window.show_buffer(index, pos, top, vx);
            }
        }
    }

    pub(super) fn shown_buffers(&self) -> Vec<(WindowId, BufferId)> {
        self.window_manager
            .windows()
            .into_iter()
            .filter_map(|window| {
                let buffer = self.buffer_manager.get(window.buffer_index)?;
                Some((window.id, buffer.id()))
            })
            .collect()
    }

    /// Whether `u` would show this buffer again, so it has to stay.
    pub(in crate::editor) fn guide_can_bring_back(&self, id: BufferId) -> bool {
        self.guide.checkpoint.as_ref().is_some_and(|checkpoint| {
            checkpoint.shown.iter().any(|(_, buffer)| *buffer == id) && self.guide_can_undo()
        })
    }

    /// Running programs in the windows that a command would close.
    fn busy_terminals_closed_by(&self, command: &Command) -> Vec<String> {
        let target = command
            .window
            .map(WindowId)
            .or_else(|| self.window_manager.active_stable_window_id());
        let closes = |window: WindowId| match command.id.as_str() {
            CLOSE => Some(window) == target,
            CLOSE_OTHERS => Some(window) != target,
            _ => false,
        };
        let shown = self.shown_buffers();
        let stays = |buffer| {
            shown
                .iter()
                .any(|(window, other)| *other == buffer && !closes(*window))
        };
        let mut ids: Vec<BufferId> = Vec::new();
        for (window, buffer) in &shown {
            if closes(*window) && !stays(*buffer) && !ids.contains(buffer) {
                ids.push(*buffer);
            }
        }
        ids.into_iter()
            .filter_map(|id| self.busy_terminal_name(id))
            .collect()
    }

    /// What depends on the moment: a window that closes with something the user could
    /// miss, or a link to somewhere else.
    pub(super) fn needs_consent(&self, command: &Command) -> bool {
        (LINKS.contains(&command.id.as_str()) && self.link_can_leave(command) != Some(false))
            || !self.busy_terminals_closed_by(command).is_empty()
            || (command.id == CLOSE_OTHERS && self.panel_manager.any_visible())
    }

    /// Whether the link that a command would follow leads out of the editor. `None` if
    /// that shows only once red has gone to its window and to Normal mode.
    fn link_can_leave(&self, command: &Command) -> Option<bool> {
        let here = self.window_manager.active_stable_window_id();
        let named = command.window.map(WindowId);
        let target = named.or_else(|| self.guide_file_windows(None).first().map(|(id, _)| *id));
        (self.mode == Mode::Normal && target == here).then(|| self.link_leaves_editor())
    }

    fn guide_layout(&self) -> Layout {
        Layout {
            splits: self.window_manager.shape(),
            zoomed: self.zoomed_pane.clone(),
            relative_line_numbers: self.config.relative_line_numbers,
            focus: self.current_focus_target(),
            terminals: self
                .shown_buffers()
                .into_iter()
                .filter(|(_, buffer)| self.terminals.pane(*buffer).is_some())
                .collect(),
        }
    }

    pub(super) fn note_guide_windows(&mut self) {
        let left = self.guide_layout();
        if let Some(checkpoint) = &mut self.guide.checkpoint {
            checkpoint.left = left;
        }
    }

    /// Which way a display option is switched in a window.
    pub(super) fn toggle_state(&self, window: WindowId, action: &Action) -> Option<bool> {
        let window = self.window_manager.window(window)?;
        match action {
            Action::ToggleWrap => Some(window.wrap),
            Action::ToggleMarkdownTables => window.markdown_tables,
            Action::ToggleMarkdownConceal => window.markdown_conceal,
            Action::ToggleMarkdownExtendedMarks => window.markdown_extended_marks,
            Action::ToggleMarkdownMermaid => window.markdown_mermaid,
            Action::ToggleMarkdownFrontmatter => window.markdown_frontmatter,
            Action::ToggleMarkdownMath => window.markdown_math,
            _ => None,
        }
    }

    fn is_as_toggled(&self, toggled: &Toggled) -> bool {
        self.toggle_state(toggled.window, &toggled.action) == toggled.left
    }

    pub(super) fn guide_can_undo(&self) -> bool {
        self.guide.checkpoint.as_ref().is_some_and(|checkpoint| {
            let (was, left) = (&checkpoint.was, &checkpoint.left);
            (checkpoint.changed || checkpoint.toggled.iter().any(|one| self.is_as_toggled(one)))
                    && !self.guide.lasting
                    && self.guide.late.is_none()
                    // If the user changed the splits again, going back would undo that too.
                    && (was.splits == left.splits || left.splits == self.window_manager.shape())
                    // Text that was changed again since belongs to the user.
                    && checkpoint.edited.iter().all(|edit| {
                        self.buffer_manager
                            .iter()
                            .find(|buffer| buffer.id() == edit.buffer)
                            .is_some_and(|buffer| {
                                latest_change(buffer) == edit.after
                                    && !buffer.undo_history.is_transaction_active()
                                    && buffer.undo_history.way_to(edit.before.as_deref()).is_some()
                            })
                    })
        })
    }

    /// Focus, layout and undo change without an action, so plugins would miss them.
    pub(super) async fn tell_plugins_of_guide(
        &mut self,
        before: EditorEventSnapshot,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        self.notify_editor_event_changes(before, runtime, "Guide", PluginSnapshots::CheckForChanges)
            .await
    }

    /// Takes back everything the last request did.
    pub(super) async fn undo_guide(
        &mut self,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<Fact> {
        let before = self.event_snapshot();
        let look = self.guide_look();
        let restored = self.restore_for_guide(buffer, runtime).await;
        let fact = restored.unwrap_or_else(|error| {
            log!("guide: undo failed: {error:#}");
            Fact {
                done: false,
                already: false,
                text: format!("Could not take back everything: {error:#}"),
                told: Some("Undo".into()),
                key: None,
            }
        });
        if fact.done {
            self.light_up_changes(&look, None, Tone::Ash);
        }
        self.tell_plugins_of_guide(before, runtime).await?;
        Ok(fact)
    }

    /// Goes back in the undo history of each buffer that the request edited, with red's
    /// own undo, so that language servers and plugins follow.
    async fn revert_guide_edits(
        &mut self,
        edits: Vec<Edited>,
        jumped: &[Jumped],
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        for edit in edits {
            let Some(index) = self
                .buffer_manager
                .iter()
                .position(|file| file.id() == edit.buffer)
            else {
                continue;
            };
            // Undo moves the cursor of its window to the change. That window gets its
            // place back later, or right here if the request never moved it.
            let moved = |window: &&crate::window::Window| {
                let known = jumped.iter().any(|jump| jump.window == window.id);
                window.buffer_index == index && known
            };
            let windows = self.window_manager.windows();
            let window = windows.iter().position(moved);
            let other = windows
                .iter()
                .position(|window| window.buffer_index == index);
            let borrowed = window.is_none();
            let window = window.or(other);
            self.panel_manager.focus_editor();
            if let Some(window) = window {
                self.set_active_window(window);
            }
            let place = borrowed.then(|| self.guide_spot());
            let hidden = window.is_none().then(|| {
                (
                    self.buffer_manager.active_index(),
                    self.active_buffer_view(),
                )
            });
            if hidden.is_some() {
                self.set_current_buffer(buffer, index).await?;
            }
            let way = self
                .current_buffer()
                .undo_history
                .way_to(edit.before.as_deref());
            if let Some((direction, steps)) = way {
                let action = match direction {
                    HistoryDirection::Undo => Action::Undo,
                    HistoryDirection::Redo => Action::Redo,
                };
                for _ in 0..steps {
                    self.execute_with_tracking(&action, buffer, runtime, false)
                        .await?;
                }
            }
            if let (Some(_), Some(place)) = (window, place) {
                self.return_to_guide_spot(place);
            }
            if let Some((index, view)) = hidden {
                self.set_current_buffer(buffer, index).await?;
                self.restore_active_view(view);
            }
        }
        Ok(())
    }

    async fn restore_for_guide(
        &mut self,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<Fact> {
        let can_undo = self.guide_can_undo();
        let Some(mut checkpoint) = self.guide.checkpoint.take().filter(|_| can_undo) else {
            return Ok(Fact {
                done: false,
                text: "There is nothing of mine to undo".into(),
                ..Fact::default()
            });
        };
        self.close_guide_menu();
        let now = self.guide_layout();
        for toggled in checkpoint.toggled.iter().rev() {
            if !self.is_as_toggled(toggled) {
                continue;
            }
            if let Some(index) = self.window_manager.window_index(toggled.window) {
                self.set_active_window(index);
                self.execute_with_tracking(&toggled.action, buffer, runtime, false)
                    .await?;
            }
        }
        let edited = std::mem::take(&mut checkpoint.edited);
        self.revert_guide_edits(edited, &checkpoint.jumped, buffer, runtime)
            .await?;
        for jump in std::mem::take(&mut checkpoint.jumped) {
            if let Some(index) = self.window_manager.window_index(jump.window) {
                self.panel_manager.focus_editor();
                self.set_active_window(index);
                // If the user opened another file there since, leave that alone.
                if [jump.from.view.id, jump.landed].contains(&self.current_buffer().id()) {
                    // An ordinary switch first, so that plugins and the language
                    // server hear about it.
                    let index = self
                        .buffer_manager
                        .iter()
                        .position(|file| file.id() == jump.from.view.id);
                    if let Some(index) = index {
                        if index != self.buffer_manager.active_index() {
                            self.set_current_buffer(buffer, index).await?;
                        }
                    }
                    self.return_to_guide_spot(jump.from);
                }
            }
        }
        let closed: HashMap<WindowId, usize> = checkpoint
            .shown
            .iter()
            .filter_map(|(window, buffer)| Some((*window, self.preview_buffer_index(*buffer)?)))
            .collect();
        let (was, left) = (&checkpoint.was, &checkpoint.left);
        for (window, terminal) in &was.terminals {
            let shows = now.terminals.get(window);
            let replaced = shows != Some(terminal) && shows == left.terminals.get(window);
            let at = self.window_manager.window_index(*window);
            let index = self.preview_buffer_index(*terminal);
            if let (true, Some(at), Some(index)) = (replaced, at, index) {
                self.show_in_window(at, index, /*behind*/ false);
            }
        }
        if was.splits != left.splits {
            let open: Vec<_> = self.shown_buffers().into_iter().map(|one| one.0).collect();
            self.update_window_layout(|windows| {
                windows.restore_arrangement(&checkpoint.arrangement, &closed)
            });
            self.correct_reopened_windows(&checkpoint, &open);
        }
        // Terminals and empty buffers that the request opened go too, unless something
        // runs in them.
        let opened: Vec<BufferId> = self
            .buffer_manager
            .iter()
            .filter(|buffer| checkpoint.opened.contains(&buffer.id()))
            // Neither what the agent took over nor what the user wrote into since.
            .filter(|buffer| {
                let pane = self.terminals.pane(buffer.id());
                pane.is_none_or(|pane| pane.agent.is_none()) && !buffer.is_dirty()
            })
            .map(|buffer| buffer.id())
            .collect();
        let mut kept = false;
        for id in opened {
            let shown = self.window_manager.windows().iter().any(|window| {
                self.buffer_manager
                    .get(window.buffer_index)
                    .is_some_and(|buffer| buffer.id() == id)
            });
            if shown || self.terminal_is_busy(id) {
                kept = true;
            } else {
                self.terminals.end(id);
                self.drop_hidden_buffer(id);
            }
        }
        // Of the rest, only what the request changed and the user has not touched since.
        let focus = if now.focus == left.focus {
            &was.focus
        } else {
            &now.focus
        };
        if let Some(focus) = focus {
            self.focus_target(focus);
        }
        let zoomed = if now.zoomed == left.zoomed {
            &was.zoomed
        } else {
            &now.zoomed
        };
        self.clear_pane_zoom();
        self.zoomed_pane = zoomed.clone();
        if now.relative_line_numbers == left.relative_line_numbers {
            self.config.relative_line_numbers = was.relative_line_numbers;
        }
        self.layout_cache.borrow_mut().clear();
        self.force_full_redraw = true;
        self.render(buffer)?;
        Ok(Fact {
            done: true,
            text: if kept {
                "Back as before. The busy terminal keeps running".into()
            } else {
                "Back as before".into()
            },
            ..Fact::default()
        })
    }
}

#[cfg(all(test, unix, feature = "terminal"))]
#[path = "guide_tests.rs"]
mod tests;
