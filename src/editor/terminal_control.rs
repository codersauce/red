//! Handing a terminal the agent opened to the user, and back.
//!
//! The agent has control until the user takes it, and only the user can return it. Both
//! see everything on the screen. A title above the terminal always says who has control.

use super::{
    agent_watch::{CommandKey, Place},
    render_buffer::RenderBuffer,
    terminal_windows::TerminalPane,
    watch_effects::{glide, sparks, step, tint, typed, FAILURE, GREEN, RED, STEPS},
    Action, Editor, FocusTarget,
};
use crate::{
    agent_tools::terminal::TerminalAccess,
    buffer::BufferId,
    config::KeyAction,
    plugin::Runtime,
    theme::Style,
    unicode_utils::{display_width, truncate_display_width},
    window::Window,
};
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use std::{ops::Range, time::Instant};

/// Below this a title would leave too little of the terminal.
const MIN_HEIGHT: usize = 5;
/// Below this there is no room for the command under the title.
const MIN_HEIGHT_WITH_COMMAND: usize = 8;

/// Who the keys of an agent's terminal go to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Control {
    Agent,
    User,
    /// Nothing runs in it.
    Idle,
    /// A terminal of the user's that the agent may read.
    Read,
}

/// Everything the title shows. It is painted again only when this changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Title {
    name: String,
    mark: &'static str,
    status: String,
    control: Control,
    /// The user answered a question here, and the key takes them back.
    answered: bool,
    /// The user's own terminal, shared.
    own: bool,
    /// Address of the server that runs here.
    address: Option<String>,
    /// The conversation's other terminals, each with a sign for how it is doing.
    others: Vec<(CommandKey, &'static str)>,
    /// Step of the mark on its way to whoever has control now.
    slide: Option<u8>,
    glow: Glow,
}

/// What moves or shines in the window of an agent's terminal, besides the title's marks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Glow {
    /// The command, and how many of its characters are typed.
    command: Option<(String, usize)>,
    /// Rows below the command of the marker, and of the dot behind it.
    marker: usize,
    trail: Option<usize>,
    /// Steps left for the freshest output.
    ink: u8,
    failed: bool,
    party: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Press {
    Control,
    Show(CommandKey),
    Open(String),
}

struct Button {
    columns: Range<usize>,
    text: String,
    press: Press,
}

impl Title {
    /// Fits the text and the buttons into `width` columns.
    fn layout(&self, prefix: &str, width: usize) -> (String, Vec<Button>) {
        let (name, mark) = (&self.name, self.mark);
        let (brief, who, label) = match self.control {
            Control::Agent => (
                format!(" {mark} Agent has control"),
                format!(" {mark} {name} · Agent has control"),
                if self.own {
                    "Take back"
                } else {
                    "Take control"
                },
            ),
            Control::Read => (
                " The agent can read this".to_string(),
                format!(" {name} · The agent can read this"),
                "Stop sharing",
            ),
            Control::User => (
                " You have control".to_string(),
                format!(" {name} · You have control"),
                "Return",
            ),
            Control::Idle => {
                let who = format!(" {mark} {name}");
                (who.clone(), who, "Open shell")
            }
        };
        let label = if self.answered { "Go back" } else { label };
        // The agent reads what the user does here, so say that before the rest.
        let seen = if self.control == Control::User {
            format!("{who} · The agent can see it")
        } else {
            who.clone()
        };
        let full = if self.status.is_empty() {
            seen.clone()
        } else {
            format!("{seen} · {}", self.status)
        };
        let long = format!(" {label} · {prefix} Enter ");
        let short = format!(" {label} ");
        let mut links = Vec::new();
        if let Some(address) = &self.address {
            let shown = address.split("://").nth(1).unwrap_or(address);
            links.push((
                format!(" {} ↗ ", truncate_display_width(shown, 24)),
                Press::Open(address.clone()),
            ));
        }
        for (key, sign) in &self.others {
            links.push((format!(" {} {sign} ", key.id), Press::Show(key.clone())));
        }

        // The mark rests at the right end while the user has control.
        let end = width.saturating_sub(if self.control == Control::User { 3 } else { 1 });
        let room = |links: &[(String, Press)]| -> usize {
            links.iter().map(|(text, _)| display_width(text) + 1).sum()
        };
        let choices = [
            (&full, Some(&long), &links[..]),
            (&full, Some(&short), &links[..]),
            (&seen, Some(&short), &links[..]),
            (&full, Some(&short), &[]),
            (&seen, Some(&short), &[]),
            (&who, Some(&short), &[]),
            (&brief, Some(&short), &[]),
            (&brief, None, &[]),
        ];
        let (text, label, links) = choices
            .into_iter()
            .find(|(text, label, links)| {
                let button = label.map_or(0, |label| display_width(label) + 1);
                display_width(text) + 1 + room(links) + button <= end
            })
            .unwrap_or((&brief, None, &[]));

        let mut at = end;
        let mut buttons = Vec::new();
        let control = label.map(|label| (label.clone(), Press::Control));
        for (text, press) in control.into_iter().chain(links.iter().rev().cloned()) {
            at -= display_width(&text);
            buttons.push(Button {
                columns: at..at + display_width(&text),
                text,
                press,
            });
            at = at.saturating_sub(1);
        }
        (truncate_display_width(text, end), buttons)
    }

    /// Column of the sliding mark, and of the dots behind it.
    fn slide(&self, width: usize) -> Option<(usize, [Option<usize>; 2])> {
        let step = usize::from(self.slide?);
        let steps = usize::from(STEPS);
        let far = width.checked_sub(3)?;
        // Ease out, as the edit preview's marker does.
        let left = steps - step.min(steps);
        let gone = far - far * left * left / (steps * steps);
        let from_left = |gone: usize| {
            1 + if self.control == Control::User {
                gone
            } else {
                far - gone
            }
        };
        let behind = |by: usize| gone.checked_sub(by).map(from_left);
        Some((from_left(gone), [behind(2), behind(4)]))
    }
}

impl Editor {
    /// Rows above a terminal that say who has control of it and what runs.
    pub(super) fn agent_title_height(&self, window: &Window) -> usize {
        let pane = self
            .window_terminal(window)
            .and_then(|id| self.terminals.pane(id));
        let Some(pane) = pane.filter(|pane| pane.owned || pane.share.is_some()) else {
            return 0;
        };
        // The user's shell has a prompt of its own.
        let has_command = pane.owned
            && window.inner_height() >= MIN_HEIGHT_WITH_COMMAND
            && !(pane.agent.as_ref()).is_some_and(|key| self.agent_terminals.is_yours(key));
        usize::from(window.inner_height() >= MIN_HEIGHT) + usize::from(has_command)
    }

    fn agent_glow(&self, pane: &TerminalPane, key: &CommandKey, now: Instant) -> Glow {
        let still = self.config.agent.reduced_motion;
        let ending = self.agent_watch.ending(key, now, still);
        let ended = ending.as_ref().and_then(|ending| ending.at);
        let line = (ending.as_ref()).map_or(pane.label.as_str(), |ending| ending.line);
        let length = line.chars().count();
        let shown = if still || ending.is_none() || ended.is_some() {
            length
        } else {
            typed(length, pane.started(), now)
        };
        // It leaves for the first error in sight when the command fails.
        let target = pane.error_in_sight().map_or(0, |row| row + 1);
        let age = match ended {
            Some(at) if !still => step(now.saturating_duration_since(at)),
            _ => STEPS,
        };
        let (marker, trail) = glide(0, target, age);
        Glow {
            command: Some((line.to_string(), shown)),
            marker,
            trail,
            ink: pane.ink.strength(now),
            failed: ending.as_ref().is_some_and(|ending| ending.failed),
            party: ending.and_then(|ending| ending.party),
        }
    }

    fn agent_title(&self, id: BufferId, now: Instant) -> Option<Title> {
        let pane = self.terminals.pane(id)?;
        let still = self.config.agent.reduced_motion;
        let since = pane.handoff.map(|at| now.saturating_duration_since(at));
        let step = since.map(step).filter(|step| *step < STEPS && !still);
        if pane.share.is_some() {
            let control = self.terminal_control(pane)?;
            let is_agents = control == Control::Agent;
            let (mark, status) = pane.job_status(now);
            let slide = step.filter(|_| is_agents);
            return Some(Title {
                name: pane.name(),
                mark: if slide.is_some() { " " } else { mark },
                status: if is_agents { status } else { String::new() },
                control,
                own: true,
                answered: false,
                address: None,
                others: Vec::new(),
                slide,
                glow: Glow::default(),
            });
        }
        if !pane.owned {
            return None;
        }
        let (mark, status) = self
            .agent_watch
            .title(pane.agent.as_ref()?, now, still)
            .unwrap_or(("◇", pane.label.clone()));
        let key = pane.agent.as_ref()?;
        let control = self.terminal_control(pane)?;
        let others = self
            .agent_terminals
            .siblings(key)
            .into_iter()
            .filter(|other| other != key && self.has_agent_terminal(other))
            .map(|other| {
                let sign = self.agent_watch.sign(&other);
                (other, sign)
            })
            .collect();
        let slide = step.filter(|_| control != Control::Idle);
        Some(Title {
            mark: if slide.is_some() { " " } else { mark },
            name: key.id.clone(),
            status,
            control,
            answered: pane.answering && control != Control::User,
            own: false,
            address: self.agent_terminals.address(key).map(str::to_string),
            others,
            slide,
            glow: self.agent_glow(pane, key, now),
        })
    }

    /// Whether a title on screen no longer says what it should.
    pub(super) fn agent_titles_changed(&self, now: Instant) -> bool {
        self.window_manager
            .windows()
            .into_iter()
            .filter(|window| self.window_manager.is_presented(window.id))
            .filter(|window| self.agent_title_height(window) > 0)
            .filter_map(|window| self.window_terminal(window))
            .any(|id| {
                let painted = self.terminals.pane(id).map(|pane| &pane.painted_title);
                painted != Some(&self.agent_title(id, now))
            })
    }

    pub(super) fn render_agent_title(&mut self, buffer: &mut RenderBuffer, window: &Window) {
        self.render_agent_title_at(buffer, window, Instant::now());
    }

    pub(super) fn render_agent_title_at(
        &mut self,
        buffer: &mut RenderBuffer,
        window: &Window,
        now: Instant,
    ) {
        if self.agent_title_height(window) == 0 {
            return;
        }
        let Some(id) = self.window_terminal(window) else {
            return;
        };
        let Some(title) = self.agent_title(id, now) else {
            return;
        };
        let (left, row, width) = (window.position.x, window.position.y, window.inner_width());
        let base = self.theme.style.clone();
        let mut accent = self.theme.ui_style.popup_title.clone();
        accent.bold = true;
        let button_style = Style {
            fg: base.bg,
            bg: accent.fg.or(base.fg),
            bold: true,
            ..Style::default()
        };
        let link_style = Style {
            bold: false,
            ..accent.clone()
        };
        let (text, buttons) = title.layout(&self.terminal_prefix().0, width);
        let height = self.agent_title_height(window);
        buffer.fill_rect(left, row, width, height, ' ', &base, &self.theme);
        buffer.set_text(left, row, &text, &accent);
        let all = left..left + width;
        let glow = &title.glow;
        if let Some(party) = glow.party {
            let taken = buttons.iter().map(|button| button.columns.start).min();
            let free = left + display_width(&text)..left + taken.unwrap_or(width);
            sparks(buffer, free, row, party, &accent);
            tint(
                buffer,
                all.clone(),
                row,
                GREEN,
                (STEPS - party) * 9,
                &self.theme,
            );
        } else if glow.failed && title.control != Control::User {
            tint(buffer, all.clone(), row, RED, FAILURE, &self.theme);
        }
        if let Some((line, shown)) = glow.command.as_ref().filter(|_| height > 1) {
            let mut command: String = line.chars().take(*shown).collect();
            let typing = *shown < line.chars().count();
            command = truncate_display_width(&command, width.saturating_sub(5));
            if typing {
                command.push('▌');
            }
            let bold = Style {
                bold: true,
                ..base.clone()
            };
            buffer.set_text(left + 2, row + 1, "$", &self.theme.gutter_style);
            buffer.set_text(left + 4, row + 1, &command, &bold);
            if let Some(party) = glow.party {
                tint(
                    buffer,
                    all.clone(),
                    row + 1,
                    GREEN,
                    (STEPS - party) * 5,
                    &self.theme,
                );
            }
        }
        let is_yours = title.control == Control::User;
        if is_yours {
            tint(buffer, all, row, GREEN, FAILURE, &self.theme);
            if title.slide.is_none() && width > 2 {
                buffer.set_text(left + width - 2, row, "◆", &accent);
            }
        }
        for Button {
            columns,
            text,
            press,
        } in &buttons
        {
            let style = if *press == Press::Control {
                &button_style
            } else {
                &link_style
            };
            buffer.set_text(left + columns.start, row, text, style);
        }
        if let Some((mark, dots)) = title.slide(width) {
            // It passes behind the words, which stay readable.
            let is_free = |column: usize| {
                column > display_width(&text)
                    && !buttons
                        .iter()
                        .any(|button| button.columns.contains(&column))
            };
            let trail = dots.into_iter().flatten().map(|dot| (dot, "·"));
            for (column, part) in trail.chain([(mark, "◆")]) {
                if is_free(column) {
                    buffer.set_text(left + column, row, part, &accent);
                }
            }
        }
        if let Some(pane) = self.terminals.pane_mut(id) {
            pane.painted_title = Some(title);
        }
    }

    /// Paints what stands out in the output of an agent's terminal, once it is drawn.
    pub(super) fn render_agent_glow(&self, buffer: &mut RenderBuffer, window: &Window) {
        let height = self.agent_title_height(window);
        let pane = self
            .window_terminal(window)
            .and_then(|id| self.terminals.pane(id));
        let Some((pane, title)) = pane.and_then(|pane| Some((pane, pane.painted_title.as_ref()?)))
        else {
            return;
        };
        if !pane.owned || height == 0 {
            return;
        }
        let (left, top) = (window.position.x, window.position.y);
        let rows = window.inner_height().saturating_sub(height);
        let first = pane.session.position().top;
        let on_screen = |row: usize| row.checked_sub(first).filter(|row| *row < rows);
        let columns = left..left + window.inner_width();
        let fresh = pane.ink.rows(Instant::now());
        let fresh = fresh.map(|(row, strength)| (row, GREEN, strength));
        let errors = pane.errors.iter().flatten().map(|row| (*row, RED, FAILURE));
        for (row, color, strength) in fresh.chain(errors) {
            if let Some(row) = on_screen(row) {
                let row = top + height + row;
                tint(buffer, columns.clone(), row, color, strength, &self.theme);
            }
        }
        if height < 2 {
            return;
        }
        let mut accent = self.theme.ui_style.popup_title.clone();
        accent.bold = true;
        let glow = &title.glow;
        for (row, part) in [(glow.trail, "·"), (Some(glow.marker), "◆")] {
            if let Some(row) = row.filter(|row| *row <= rows) {
                buffer.set_text(left, top + 1 + row, part, &accent);
            }
        }
    }

    /// Handles the pointer on a title. `None` if it is somewhere else.
    pub(super) fn agent_title_mouse(
        &mut self,
        window: &Window,
        mouse: &MouseEvent,
    ) -> Option<Option<KeyAction>> {
        let row = usize::from(mouse.row).checked_sub(window.position.y)?;
        if row >= self.agent_title_height(window) {
            return None;
        }
        if mouse.kind != MouseEventKind::Down(MouseButton::Left) {
            return Some(None);
        }
        let id = self.window_terminal(window)?;
        let title = self.agent_title(id, Instant::now())?;
        let (_, buttons) = title.layout(&self.terminal_prefix().0, window.inner_width());
        let column = usize::from(mouse.column).checked_sub(window.position.x)?;
        self.focus_target(&FocusTarget::Window(window.id));
        let hit = buttons
            .into_iter()
            .find(|button| row == 0 && button.columns.contains(&column));
        let action = match hit.map(|button| button.press) {
            Some(Press::Control) => Action::ToggleTerminalControl,
            Some(Press::Open(address)) => Action::OpenExternalUrl(address),
            Some(Press::Show(key)) => {
                self.switch_agent_terminal(&key);
                Action::Refresh
            }
            None => Action::Refresh,
        };
        Some(Some(KeyAction::Single(action)))
    }

    /// Who has the terminal in the active window, if it can change hands.
    pub(super) fn active_terminal_control(&self) -> Option<Control> {
        let id = self.window_terminal(self.window())?;
        self.terminal_control(self.terminals.pane(id)?)
    }

    /// A terminal of the user's in the active window that an agent may use.
    pub(super) fn active_shared_terminal(&self) -> Option<BufferId> {
        let id = self.window_terminal(self.window())?;
        self.terminals.pane(id)?.share.as_ref().map(|_| id)
    }

    fn terminal_control(&self, pane: &TerminalPane) -> Option<Control> {
        if let Some(share) = &pane.share {
            return Some(match share.access {
                TerminalAccess::Run => Control::Agent,
                TerminalAccess::Read => Control::Read,
            });
        }
        let key = pane.agent.as_ref().filter(|_| pane.owned)?;
        if pane.exit_status().is_some() {
            // After its conversation, a terminal only shows what is left.
            return self.agent_terminals.has(key).then_some(Control::Idle);
        }
        Some(if pane.user_has_control() {
            Control::User
        } else {
            Control::Agent
        })
    }

    fn has_agent_terminal(&self, key: &CommandKey) -> bool {
        self.terminals.has_agent_pane(key) || self.agent_watch.has_screen(key)
    }

    /// Shows another terminal of the conversation in this window, or goes to its own.
    fn switch_agent_terminal(&mut self, key: &CommandKey) {
        let id = self.terminals.agent_pane(key).map(|pane| pane.buffer_id());
        match id {
            Some(id) if self.terminal_window(id).is_some() => {
                self.focus_agent_terminal(key);
            }
            Some(id) => {
                if let Some(index) = self.preview_buffer_index(id) {
                    self.select_buffer(index);
                }
            }
            None => self.open_command(key.clone(), Place::Here),
        }
    }

    /// Shows the next terminal of the same owner in this window.
    pub(super) fn next_terminal(&mut self) {
        let id = self.current_buffer().id();
        let Some(pane) = self.terminals.pane(id) else {
            return;
        };
        let Some(key) = pane.agent.clone() else {
            return self.next_own_terminal();
        };
        let all = self.agent_terminals.siblings(&key);
        let at = all.iter().position(|other| *other == key).unwrap_or(0);
        let next = (1..all.len())
            .map(|by| &all[(at + by) % all.len()])
            .find(|other| self.has_agent_terminal(other));
        match next {
            Some(next) => self.switch_agent_terminal(next),
            None => {
                self.set_legacy_message(Some("This conversation has no other terminal".to_string()))
            }
        }
    }

    /// Whether the user has control of the terminal behind a command.
    pub(super) fn user_controls(&mut self, key: &CommandKey) -> bool {
        self.terminals
            .agent_pane(key)
            .is_some_and(|pane| pane.exit_status().is_none() && pane.user_has_control())
    }

    /// Takes control from the agent, or returns it.
    pub(super) async fn change_terminal_control(
        &mut self,
        screen: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        if let Some(id) = self.active_shared_terminal() {
            self.resume_terminal(screen, runtime).await?;
            self.take_own_terminal_back(id);
            return self.render(screen);
        }
        let control = self.active_terminal_control();
        if control != Some(Control::User) && self.finish_answering() {
            return self.render(screen);
        }
        match control {
            None => {
                let own = self.window_terminal(self.window());
                let own = own.and_then(|id| Some((id, self.terminals.pane(id)?)));
                let own = own.filter(|(_, pane)| pane.agent.is_none());
                let own = own.map(|(id, pane)| (id, pane.name()));
                let message = match own {
                    Some((id, name)) if self.agent_pane.forget_terminal(id) => {
                        format!("Your earlier message no longer shares {name}")
                    }
                    Some((_, name)) => {
                        format!(
                            "This terminal is yours · mention {name} to share it with the agent"
                        )
                    }
                    None => "Only terminals can change hands".to_string(),
                };
                self.set_legacy_message(Some(message));
            }
            Some(control @ (Control::Agent | Control::Idle)) => {
                // Control is for typing, so follow the program again.
                self.resume_terminal(screen, runtime).await?;
                if control == Control::Idle {
                    self.take_idle_terminal();
                } else {
                    self.take_terminal_control(false);
                }
            }
            Some(Control::User | Control::Read) => self.return_terminal_control(),
        }
        self.render(screen)
    }

    /// Gives the user the keys of the terminal in the active window.
    fn take_terminal_control(&mut self, answering: bool) {
        let prefix = self.terminal_prefix().0;
        let id = self.current_buffer().id();
        let Some(pane) = self.terminals.pane_mut(id) else {
            return;
        };
        let message = match pane.session_mut().take_control() {
            Ok(()) => {
                pane.handoff = Some(Instant::now());
                pane.answering = answering;
                let back = if answering {
                    "goes back"
                } else {
                    "returns control"
                };
                format!(
                    "You have control · {prefix} Enter {back} · The agent can see this terminal"
                )
            }
            Err(error) => format!("Could not take control: {error:#}"),
        };
        self.name_terminal(id);
        self.set_legacy_message(Some(message));
    }

    fn take_idle_terminal(&mut self) {
        let id = self.current_buffer().id();
        let Some(key) = self.terminals.pane(id).and_then(|pane| pane.agent.clone()) else {
            return;
        };
        let prefix = self.terminal_prefix().0;
        let message = match self.open_own_shell(&key) {
            Ok(()) => {
                if let Some(pane) = self.terminals.pane_mut(id) {
                    pane.handoff = Some(Instant::now());
                }
                format!("Your shell · {prefix} Enter closes it · The agent can see this terminal")
            }
            Err(error) => format!("Could not open a shell: {error:#}"),
        };
        self.set_legacy_message(Some(message));
    }

    /// Takes the user back to where they were before they answered a question. The command
    /// can end right after the answer, so there may be no control left to return.
    fn finish_answering(&mut self) -> bool {
        let id = self.current_buffer().id();
        let pane = self.terminals.pane_mut(id);
        let answered = pane.is_some_and(|pane| std::mem::take(&mut pane.answering));
        if answered {
            self.leave_terminal();
        }
        answered
    }

    fn return_terminal_control(&mut self) {
        let id = self.current_buffer().id();
        let Some(pane) = self.terminals.pane_mut(id) else {
            return;
        };
        if let Some(key) = pane.agent.clone() {
            if self.agent_terminals.is_yours(&key) {
                let message = if pane.session_mut().is_busy() {
                    "Your shell still runs something · End that first"
                } else {
                    self.stop_agent_run(&key);
                    "The agent can use this terminal again"
                };
                self.set_legacy_message(Some(message.to_string()));
                return;
            }
        }
        pane.session_mut().return_control();
        pane.handoff = Some(Instant::now());
        let answered = std::mem::take(&mut pane.answering);
        self.name_terminal(id);
        self.set_legacy_message(Some("The agent has control again".to_string()));
        if answered {
            self.leave_terminal();
        }
    }

    /// Opens a command that asks something, ready for the user to answer.
    pub(super) fn answer_agent_terminal(&mut self, key: &CommandKey) {
        if !self.show_agent_terminal(key) {
            return;
        }
        let id = self.current_buffer().id();
        self.thaw(id);
        if self.active_terminal_control() == Some(Control::Agent) {
            self.take_terminal_control(true);
        }
    }

    /// Names a terminal after its program. The statusline then also says who has control.
    pub(super) fn name_terminal(&mut self, id: BufferId) {
        let Some(pane) = self.terminals.pane(id) else {
            return;
        };
        let title = pane.session.title();
        let mut name = match &pane.agent {
            Some(key) if pane.owned => {
                let line = truncate_display_width(&pane.label, 24);
                super::terminal_windows::terminal_name(&format!("{} · {line}", key.id))
            }
            _ => {
                let shown = if title.is_empty() { &pane.label } else { title };
                format!(
                    "{} {}",
                    super::terminal_windows::terminal_name(shown),
                    pane.name()
                )
            }
        };
        match &pane.share {
            Some(share) if share.access == TerminalAccess::Run => {
                name.push_str(" · Agent has control");
            }
            Some(_) => name.push_str(" · Agent can read"),
            None => {}
        }
        if pane.owned && pane.exit_status().is_none() {
            name.push_str(if pane.user_has_control() {
                " · You have control"
            } else {
                " · Agent has control"
            });
        }
        if let Some(index) = self.preview_buffer_index(id) {
            self.buffer_manager[index].set_display_name(name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn title(control: Control) -> Title {
        Title {
            name: "tests".to_string(),
            mark: "◇",
            status: "Running · 12s".to_string(),
            control,
            answered: false,
            own: false,
            address: None,
            others: Vec::new(),
            slide: None,
            glow: Glow::default(),
        }
    }

    fn drawn(title: &Title, width: usize) -> String {
        let (mut line, mut buttons) = title.layout("Ctrl-w", width);
        buttons.sort_by_key(|button| button.columns.start);
        for button in buttons {
            let gap = button.columns.start - display_width(&line);
            line.push_str(&" ".repeat(gap));
            line.push_str(&format!("[{}]", &button.text[1..button.text.len() - 1]));
        }
        assert!(display_width(&line) <= width, "{line}");
        line.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn the_title_always_says_who_has_control_and_drops_the_rest_to_fit() {
        for (control, width, expected) in [
            (
                Control::Agent,
                78,
                "◇ tests · Agent has control · Running · 12s [Take control · Ctrl-w Enter]",
            ),
            (
                Control::Agent,
                64,
                "◇ tests · Agent has control · Running · 12s [Take control]",
            ),
            (
                Control::Agent,
                48,
                "◇ tests · Agent has control [Take control]",
            ),
            (Control::Agent, 38, "◇ Agent has control [Take control]"),
            (Control::Agent, 26, "◇ Agent has control"),
            (Control::Agent, 10, "◇ Agent"),
            (
                Control::User,
                78,
                "tests · You have control · The agent can see it · Running · 12s [Return]",
            ),
            (
                Control::User,
                62,
                "tests · You have control · The agent can see it [Return]",
            ),
            (Control::User, 40, "tests · You have control [Return]"),
            (Control::User, 30, "You have control [Return]"),
            (Control::Idle, 50, "◇ tests · Running · 12s [Open shell]"),
        ] {
            assert_eq!(drawn(&title(control), width), expected, "{width}");
        }
    }

    #[test]
    fn a_title_lists_the_other_terminals_and_an_address_where_they_fit() {
        let key = |id: &str| CommandKey {
            session: "chat".to_string(),
            id: id.to_string(),
        };
        let mut title = title(Control::Agent);
        title.address = Some("http://localhost:5173/".to_string());
        title.others = vec![(key("build"), "✓"), (key("server"), "●")];
        assert_eq!(
            drawn(&title, 110),
            "◇ tests · Agent has control · Running · 12s [localhost:5173/ ↗] [build ✓] [server ●] [Take control]"
        );
        assert_eq!(
            drawn(&title, 64),
            "◇ tests · Agent has control · Running · 12s [Take control]"
        );
        let (_, buttons) = title.layout("Ctrl-w", 110);
        let press: Vec<_> = buttons.into_iter().map(|button| button.press).collect();
        assert_eq!(press[0], Press::Control);
        assert_eq!(press[1], Press::Show(key("server")));
        assert_eq!(press[3], Press::Open("http://localhost:5173/".to_string()));
    }

    #[test]
    fn the_mark_slides_to_whoever_has_control() {
        let at = |control, step| {
            let title = Title {
                slide: Some(step),
                ..title(control)
            };
            title.slide(50).unwrap().0
        };
        let to_you: Vec<_> = (0..=STEPS).map(|step| at(Control::User, step)).collect();
        assert_eq!((to_you[0], to_you[usize::from(STEPS)]), (1, 48));
        assert!(to_you.is_sorted(), "{to_you:?}");
        let back: Vec<_> = (0..=STEPS)
            .rev()
            .map(|step| at(Control::Agent, step))
            .collect();
        assert_eq!((back[0], back[usize::from(STEPS)]), (1, 48));
        assert!(back.is_sorted(), "{back:?}");
        assert!(title(Control::User).slide(50).is_none());
        let narrow = Title {
            slide: Some(3),
            ..title(Control::User)
        };
        assert!(narrow.slide(2).is_none());
    }
}
