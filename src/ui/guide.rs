//! The layer that floats over the editor while the user talks to it.
//!
//! It holds one exchange and the text being typed. It never changes the editor:
//! keys become a [`GuideKey`], and `editor::guide` does the rest.

use std::time::{Duration, Instant};

use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};
use unicode_segmentation::UnicodeSegmentation;

use super::{
    guide_light::Glow, ActionBar, ActionPriority, PromptBuffer, PromptInput, PromptKeyPolicy,
    RenderBuffer, ScreenRect, UiAction,
};
use crate::{
    text_layout::{LayoutOptions, TextLayout},
    theme::{Style, SurfacePalette, Theme},
    unicode_utils::{display_width, truncate_display_width},
};

/// The visible name, chosen by the user. Change it here only.
pub(crate) const NAME: &str = "Flare";

/// Opens the layer from anywhere, also from a focused terminal.
pub(crate) const KEY: &str = "Alt-g";

const MAX_WIDTH: usize = 62;
const MAX_ROWS: usize = 14;
const PLACEHOLDER: &str = "Ask how, or say what you want";
const MARKER: &str = "›";
/// An answer this late deserves a word.
const PATIENCE: Duration = Duration::from_secs(3);

/// What a key press in the layer asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GuideKey {
    /// The layer used it, or ignored it.
    Taken,
    Submit(String),
    Close,
    Stop,
    Undo,
    /// Run one of the offered alternatives.
    Offer(usize),
    HandOver,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum Phase {
    #[default]
    Idle,
    /// Sent, and nothing has come back yet.
    Waiting,
    Answering,
    Stopped,
    Failed(String),
}

/// Something red did. Written by red, so it is true whatever the answer says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Fact {
    pub done: bool,
    /// It was like that already, so the steps after it can go on. After any other step
    /// that is not done, nothing may change: it could be the wrong place.
    pub already: bool,
    /// Red still searches the project for this step, which then runs again.
    pub searching: bool,
    pub text: String,
    /// What the model hears instead, if the text has something in it that is only for
    /// the user, such as a path or a message with a terminal's title.
    pub told: Option<String>,
    /// The shortcut that does the same.
    pub key: Option<String>,
}

impl Fact {
    pub fn for_model(&self) -> String {
        let text = self.told.as_ref().unwrap_or(&self.text);
        // The next edit makes a line number wrong, and the model could use it again.
        let text = match text.split_once(", line ") {
            Some((what, line)) => {
                let rest = line.trim_start_matches(|c: char| c.is_ascii_digit());
                format!("{what}{rest}")
            }
            None => text.clone(),
        };
        match self.done {
            true => text,
            false => format!("{text} (this did not happen)"),
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Exchange {
    pub asked: String,
    /// The answer, with real shortcuts filled in.
    pub answer: String,
    pub facts: Vec<Fact>,
    /// Why it does not go on yet.
    pub note: Option<&'static str>,
    pub offers: Vec<String>,
    /// The assistant suggests the agent window for this.
    pub agent_offered: bool,
    pub phase: Phase,
    /// Whether `u` takes something back now. In a running answer it stops that first.
    pub can_undo: bool,
    /// A step of this request needs the user's key first.
    pub asks_first: bool,
}

impl Exchange {
    /// The answer, unless it cannot be true.
    ///
    /// The assistant writes before it can know what its commands did, and models
    /// then say "I closed it" about something that has not happened. If a step failed,
    /// or red still has to ask, red's own lines are the answer.
    pub fn shown_answer(&self) -> &str {
        let failed = self.facts.iter().any(|fact| !fact.done);
        if failed || self.asks_first {
            ""
        } else {
            &self.answer
        }
    }
}

pub(crate) struct GuideLayer {
    prompt: PromptBuffer,
    pub exchange: Exchange,
    /// False while a menu that the layer opened has the keyboard.
    pub has_keyboard: bool,
    /// Things to say that fit what is on the screen.
    pub suggestions: Vec<String>,
    /// When the question that is being answered was sent.
    pub asked_at: Option<Instant>,
    /// Without movement, waiting has to be put into words at once.
    pub still: bool,
    /// A question of red's own. The layer rather disappears than cover a part of it.
    pub yields_to: Vec<ScreenRect>,
    corner: usize,
    rect: ScreenRect,
    cursor: Option<(usize, usize)>,
}

impl Default for GuideLayer {
    fn default() -> Self {
        Self {
            prompt: PromptBuffer::new("")
                .with_key_policy(PromptKeyPolicy::EnterSendsWithShellHistory),
            exchange: Exchange::default(),
            has_keyboard: true,
            suggestions: Vec::new(),
            asked_at: None,
            still: false,
            yields_to: Vec::new(),
            corner: 0,
            rect: ScreenRect::default(),
            cursor: None,
        }
    }
}

/// One line of content: text pieces with their styles.
type Row = Vec<(String, Style)>;

impl GuideLayer {
    pub fn busy(&self) -> bool {
        matches!(self.exchange.phase, Phase::Waiting | Phase::Answering)
    }

    pub fn rect(&self) -> ScreenRect {
        self.rect
    }

    pub fn cursor(&self) -> Option<(usize, usize)> {
        self.cursor.filter(|_| self.has_keyboard)
    }

    /// The user is writing something.
    pub fn has_text(&self) -> bool {
        !self.prompt.text().is_empty()
    }

    /// Adds text in front of the cursor, for a key that turned out to be typing.
    pub fn type_text(&mut self, text: &str) {
        self.prompt.insert(text);
    }

    pub fn handle(&mut self, event: &Event) -> GuideKey {
        let empty = self.prompt.text().is_empty();
        if let Event::Key(key) = event {
            if key.kind == KeyEventKind::Release {
                return GuideKey::Taken;
            }
            let control = key.modifiers.contains(KeyModifiers::CONTROL);
            let plain = !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER);
            match key.code {
                KeyCode::Esc => return GuideKey::Close,
                KeyCode::Char('c' | 'C') if control => {
                    return if self.busy() {
                        GuideKey::Stop
                    } else {
                        GuideKey::Close
                    };
                }
                KeyCode::Tab if !self.exchange.asked.is_empty() => return GuideKey::HandOver,
                KeyCode::Tab => return GuideKey::Taken,
                KeyCode::Char('u') if plain && empty && self.exchange.can_undo => {
                    return GuideKey::Undo;
                }
                KeyCode::Char(digit @ '1'..='9') if plain && empty && !self.busy() => {
                    let index = digit as usize - '1' as usize;
                    if index < self.exchange.offers.len() {
                        return GuideKey::Offer(index);
                    }
                }
                _ => {}
            }
        }
        let layout = LayoutOptions::word(self.text_width());
        match self.prompt.handle_event_with_layout_options(event, layout) {
            PromptInput::Submit => self
                .prompt
                .take_submission()
                .map_or(GuideKey::Taken, |text| {
                    GuideKey::Submit(text.trim().to_string())
                }),
            PromptInput::Cancel => GuideKey::Close,
            PromptInput::Changed | PromptInput::Unhandled => GuideKey::Taken,
        }
    }

    fn text_width(&self) -> usize {
        self.rect.width.saturating_sub(5).max(8)
    }

    fn actions(&self) -> Vec<UiAction> {
        let essential =
            |id, key, label| UiAction::new(id, key, label).with_priority(ActionPriority::Essential);
        if !self.has_keyboard {
            return vec![essential("back", KEY, "back here")];
        }
        let mut actions = Vec::new();
        if self.busy() {
            actions.push(essential("stop", "Ctrl+c", "stop"));
            if self.exchange.can_undo && !self.has_text() {
                actions.push(essential("undo", "u", "undo"));
            }
        } else {
            if self.exchange.can_undo {
                actions.push(essential("undo", "u", "undo"));
            }
            actions.push(UiAction::new("send", "Enter", "send"));
        }
        if !self.exchange.asked.is_empty() {
            actions.push(UiAction::new("agent", "Tab", "agent"));
        }
        actions.push(essential("close", "Esc", "close"));
        actions
    }

    fn rows(&self, palette: &SurfacePalette, warm: &Style, width: usize) -> Vec<Row> {
        let exchange = &self.exchange;
        let mut rows = Vec::new();
        if exchange.asked.is_empty() {
            for suggestion in &self.suggestions {
                let text = truncate_display_width(&format!("“{suggestion}”"), width);
                let style = Style {
                    italic: true,
                    ..palette.muted.clone()
                };
                rows.push(vec![(text, style)]);
            }
            if let Phase::Failed(message) = &exchange.phase {
                rows.extend(wrapped(message, width, &palette.error, &palette.error));
            }
            return rows;
        }
        let answer = exchange.shown_answer();
        rows.extend(wrapped(answer, width, &palette.primary, &palette.accent));
        for fact in &exchange.facts {
            let (mark, mark_style) = if fact.done {
                ("✓ ", warm)
            } else {
                ("– ", &palette.muted)
            };
            // Below an answer they are the small print. Alone they are the answer.
            let (style, key_style) = if answer.is_empty() {
                (&palette.primary, &palette.accent)
            } else {
                (&palette.muted, &palette.muted)
            };
            if !fact.done {
                // The reason comes last, so it must not be cut off.
                let lines = wrapped(&fact.text, width.saturating_sub(2), style, style);
                for (index, line) in lines.into_iter().take(REASON_ROWS).enumerate() {
                    let lead = if index == 0 { mark } else { "  " };
                    let lead = (lead.to_string(), mark_style.clone());
                    rows.push(std::iter::once(lead).chain(line).collect());
                }
                continue;
            }
            let key = fact.key.as_deref().unwrap_or_default();
            let room = width.saturating_sub(2 + display_width(key) + 1);
            let text = truncate_display_width(&fact.text, room);
            let gap = width.saturating_sub(2 + display_width(&text) + display_width(key));
            rows.push(vec![
                (mark.to_string(), mark_style.clone()),
                (text, style.clone()),
                (" ".repeat(gap), style.clone()),
                (key.to_string(), key_style.clone()),
            ]);
        }
        let late = self
            .asked_at
            .is_some_and(|asked| asked.elapsed() >= PATIENCE);
        if let Some(note) = exchange.note {
            rows.push(vec![(note.to_string(), palette.muted.clone())]);
        } else if exchange.phase == Phase::Waiting && (self.still || late) {
            let words = if late {
                "still on it…"
            } else {
                "thinking…"
            };
            rows.push(vec![(words.to_string(), palette.muted.clone())]);
        }
        for (index, offer) in exchange.offers.iter().enumerate() {
            rows.push(vec![
                (format!("{} ", index + 1), warm.clone()),
                (
                    truncate_display_width(offer, width.saturating_sub(2)),
                    palette.primary.clone(),
                ),
            ]);
        }
        if exchange.agent_offered {
            rows.push(vec![
                ("Tab ".to_string(), warm.clone()),
                (
                    truncate_display_width("continue in the agent window", width - 4),
                    palette.primary.clone(),
                ),
            ]);
        }
        match &exchange.phase {
            Phase::Stopped => rows.push(vec![("Stopped.".to_string(), palette.muted.clone())]),
            Phase::Failed(message) => {
                rows.extend(wrapped(message, width, &palette.error, &palette.error));
            }
            _ => {}
        }
        rows
    }

    /// Whether there is room for it on a screen of this size.
    pub fn fits(width: usize, height: usize) -> bool {
        width >= 22 && height >= 7
    }

    /// Draws the layer where it hides least of `avoid`, and stays put if it can.
    ///
    /// `area` is the space above the status line. Each place to avoid has the weight
    /// of one of its cells.
    pub fn draw(
        &mut self,
        buffer: &mut RenderBuffer,
        theme: &Theme,
        area: ScreenRect,
        avoid: &[(ScreenRect, usize)],
    ) {
        self.cursor = None;
        let outer = MAX_WIDTH.min(area.width.saturating_sub(2));
        if !Self::fits(buffer.width, buffer.height) {
            self.rect = ScreenRect::default();
            return;
        }
        let glow = Glow::new(theme);
        let palette = SurfacePalette::new(theme, &theme.ui_style.popup).on_background(glow.surface);
        let warm = Style {
            fg: Some(glow.text()),
            ..palette.primary.clone()
        };
        let width = outer - 5;
        let input = self.prompt.layout(LayoutOptions::word(width - 2));
        let at = input.position(self.prompt.cursor()).unwrap_or_default();
        let input_rows = input.rows().len().clamp(1, (area.height - 4).min(3));
        let first_input = (at.row + 1).saturating_sub(input_rows);

        let mut rows = self.rows(&palette, &warm, width);
        // Soft top and bottom, the name, a gap above the input, and the footer.
        let most = MAX_ROWS.min(area.height.saturating_sub(5 + input_rows));
        if rows.len() > most {
            // The end matters more.
            rows.drain(..rows.len() - most);
        }
        let gap = usize::from(!rows.is_empty());
        let height = rows.len() + gap + input_rows + 4;
        self.rect = self.place(area, outer, height, avoid);
        let rect = self.rect;
        let covers = |other: &ScreenRect| {
            rect.x < other.x + other.width
                && other.x < rect.x + rect.width
                && rect.y < other.y + other.height
                && other.y < rect.y + rect.height
        };
        if self.yields_to.iter().any(covers) {
            self.rect = ScreenRect::default();
            return;
        }
        buffer.note_overlay(rect);

        // Half a cell of surface above and below makes it a card without a frame.
        let last = rect.y + rect.height - 1;
        for (y, half) in [(rect.y, "▄"), (last, "▀")] {
            for x in rect.x..rect.x + rect.width {
                let behind = buffer.cells[y * buffer.width + x].style.bg;
                let style = Style {
                    fg: Some(glow.surface),
                    bg: behind.or(theme.style.bg),
                    ..Style::default()
                };
                buffer.set_text(x, y, half, &style);
            }
        }
        buffer.fill_rect(
            rect.x,
            rect.y + 1,
            rect.width,
            rect.height - 2,
            ' ',
            &palette.surface,
            theme,
        );

        let left = rect.x + 2;
        let mut y = rect.y + 1;
        let name = Style {
            bold: true,
            ..warm.clone()
        };
        let title = format!("✦ {NAME}");
        buffer.set_text(left, y, &title, &name);
        if !self.exchange.asked.is_empty() {
            let used = display_width(&title) + 2;
            let asked = truncate_display_width(&self.exchange.asked, width - used);
            buffer.set_text(left + used, y, &asked, &palette.muted);
        }
        y += 1;
        for row in &rows {
            let mut x = left;
            for (text, style) in row {
                buffer.set_text(x, y, text, style);
                x += display_width(text);
            }
            y += 1;
        }
        y += gap;
        let actions = self.actions();
        ActionBar::new(&actions).render_right_aligned(
            buffer,
            left,
            last - 1,
            width,
            theme,
            &palette.muted,
        );
        buffer.set_text(left, y, MARKER, &name);
        if self.prompt.text().is_empty() {
            let hint = if self.exchange.asked.is_empty() {
                PLACEHOLDER
            } else {
                "Go on, or ask something else"
            };
            buffer.set_text(
                left + 2,
                y,
                &truncate_display_width(hint, width - 2),
                &palette.muted,
            );
        }
        for (offset, row) in input
            .rows()
            .iter()
            .skip(first_input)
            .take(input_rows)
            .enumerate()
        {
            buffer.set_text(left + 2, y + offset, &row.text, &palette.primary);
        }
        self.cursor = Some((left + 2 + at.column, y + at.row - first_input));
    }

    fn place(
        &mut self,
        area: ScreenRect,
        width: usize,
        height: usize,
        avoid: &[(ScreenRect, usize)],
    ) -> ScreenRect {
        let right = area.x + area.width - width;
        let bottom = area.y + area.height - height;
        let middle = area.x + (area.width - width) / 2;
        let at = |x, y| ScreenRect {
            x,
            y,
            width,
            height,
        };
        let spots = [
            at(right, bottom),
            at(right, area.y),
            at(middle, area.y),
            at(area.x, area.y),
            at(area.x, bottom),
            at(middle, bottom),
        ];
        let hidden = |spot: ScreenRect| {
            avoid
                .iter()
                .map(|(rect, weight)| overlap(spot, *rect) * weight)
                .sum::<usize>()
        };
        let best = (0..spots.len())
            // The current corner wins a tie, then the order above.
            .min_by_key(|index| (hidden(spots[*index]), *index != self.corner, *index))
            .unwrap_or_default();
        self.corner = best;
        spots[best]
    }
}

/// Cells that two rectangles share.
pub(super) fn overlap(a: ScreenRect, b: ScreenRect) -> usize {
    let length = |a: usize, a_size: usize, b: usize, b_size: usize| {
        (a + a_size).min(b + b_size).saturating_sub(a.max(b))
    };
    length(a.x, a.width, b.x, b.width) * length(a.y, a.height, b.y, b.height)
}

/// Wraps text and paints what is between backticks in `code`.
/// The most rows that one failed step takes, however much a program had to say.
const REASON_ROWS: usize = 4;

fn wrapped(text: &str, width: usize, plain: &Style, code: &Style) -> Vec<Row> {
    if text.is_empty() {
        return Vec::new();
    }
    // The layer has no bold type.
    let text = text.replace("**", "");
    let mut stripped = String::with_capacity(text.len());
    let mut is_code = Vec::new();
    let mut inside = false;
    for grapheme in text.graphemes(true) {
        if grapheme == "`" {
            inside = !inside;
        } else {
            stripped.push_str(grapheme);
            is_code.push(inside);
        }
    }
    TextLayout::new(&stripped, LayoutOptions::word(width))
        .rows()
        .iter()
        .map(|row| {
            let mut pieces: Row = Vec::new();
            for (offset, grapheme) in row.text.graphemes(true).enumerate() {
                let style = match is_code.get(row.source.start + offset) {
                    Some(true) => code,
                    _ => plain,
                };
                match pieces.last_mut() {
                    Some((text, last)) if last == style => text.push_str(grapheme),
                    _ => pieces.push((grapheme.to_string(), style.clone())),
                }
            }
            pieces
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyEvent;

    fn key(code: KeyCode) -> Event {
        Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn type_in(layer: &mut GuideLayer, text: &str) {
        for c in text.chars() {
            assert_eq!(layer.handle(&key(KeyCode::Char(c))), GuideKey::Taken);
        }
    }

    #[test]
    fn letters_are_text_until_there_is_something_to_undo() {
        let mut layer = GuideLayer::default();
        type_in(&mut layer, "u 1");
        assert_eq!(
            layer.handle(&key(KeyCode::Enter)),
            GuideKey::Submit("u 1".into())
        );
        layer.exchange = Exchange {
            asked: "u 1".into(),
            can_undo: true,
            offers: vec!["Stack them".into()],
            ..Exchange::default()
        };
        assert_eq!(layer.handle(&key(KeyCode::Char('u'))), GuideKey::Undo);
        assert_eq!(layer.handle(&key(KeyCode::Char('1'))), GuideKey::Offer(0));
        assert_eq!(layer.handle(&key(KeyCode::Tab)), GuideKey::HandOver);
        type_in(&mut layer, "2u");
        assert_eq!(layer.handle(&key(KeyCode::Esc)), GuideKey::Close);
    }

    #[test]
    fn a_running_answer_offers_undo_exactly_when_the_key_works() {
        for (can_undo, text) in [(true, ""), (true, "why"), (false, "")] {
            let mut layer = GuideLayer::default();
            type_in(&mut layer, text);
            layer.exchange.phase = Phase::Answering;
            layer.exchange.can_undo = can_undo;
            let offered = layer.actions().iter().any(|action| action.id == "undo");
            let works = layer.handle(&key(KeyCode::Char('u'))) == GuideKey::Undo;
            assert_eq!(offered, works, "{can_undo} {text:?}");
            assert_eq!(works, can_undo && text.is_empty());
        }
    }

    #[test]
    fn control_c_stops_an_answer_before_it_closes() {
        let mut layer = GuideLayer::default();
        let stop = Event::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
        layer.exchange.phase = Phase::Answering;
        assert_eq!(layer.handle(&stop), GuideKey::Stop);
        layer.exchange.phase = Phase::Stopped;
        assert_eq!(layer.handle(&stop), GuideKey::Close);
    }

    #[test]
    fn keeps_clear_of_the_cursor_and_does_not_wander() {
        let mut layer = GuideLayer::default();
        let theme = Theme::default();
        let mut buffer = RenderBuffer::new(100, 30, &Style::default());
        let area = ScreenRect {
            x: 0,
            y: 0,
            width: 100,
            height: 28,
        };
        let cursor = ScreenRect {
            x: 90,
            y: 25,
            width: 1,
            height: 1,
        };
        layer.draw(&mut buffer, &theme, area, &[(cursor, 1)]);
        assert_eq!(overlap(layer.rect(), cursor), 0);
        let before = layer.rect();
        layer.draw(&mut buffer, &theme, area, &[]);
        assert_eq!(layer.rect(), before);
        assert!(layer.cursor().is_some());
    }

    #[test]
    fn fits_on_any_screen() {
        let mut layer = GuideLayer::default();
        layer.type_text(&"a long question ".repeat(20));
        layer.exchange.asked = "why".into();
        layer.exchange.answer = "because ".repeat(200);
        for (width, height) in (1..70).flat_map(|w| (3..24).map(move |h| (w, h))) {
            let mut buffer = RenderBuffer::new(width, height, &Style::default());
            let area = ScreenRect {
                x: 0,
                y: 0,
                width,
                height: height - 2,
            };
            layer.draw(&mut buffer, &Theme::default(), area, &[]);
            let rect = layer.rect();
            assert!(rect.x + rect.width <= width && rect.y + rect.height <= area.height);
        }
    }
}
