//! Where the guide's light goes.
//!
//! Compares the editor before and after a step, remembers which places changed, and
//! paints them on the next frames. Steps never wait for any of this.

use std::{
    ops::Range,
    time::{Duration, Instant},
};

use ropey::Rope;

use super::undo::latest_change;
use crate::{
    buffer::BufferId,
    editor::{render_buffer::RenderBuffer, Editor, FocusTarget},
    guide::sight::SeenWindow,
    ui::{
        guide::Phase,
        guide_arrows::Arrow,
        guide_light::{self, Glow, Layer, Light, Lit, Mood, Tone, FLY},
        ScreenRect,
    },
    window::WindowId,
};

/// Streamed text can arrive faster than it is worth painting.
const FRAME: Duration = Duration::from_millis(30);
/// Two things that change together light up one after the other.
const APART: Duration = Duration::from_millis(130);
/// How long the flash on a target takes to settle.
const SETTLE: Duration = Duration::from_millis(500);
/// How far the rest of the screen steps back while the user talks to the layer.
const STEP_BACK: f32 = 0.24;
/// Breathing needs fewer frames than flying.
const BREATH_FRAME: Duration = Duration::from_millis(60);
/// More places at once would be a flicker.
const MOST_PLACES: usize = 3;

#[derive(Default)]
pub(super) struct Motion {
    pub light: Light,
    touches: Vec<Touch>,
    moving: bool,
    drawn: Option<Instant>,
    surprised: bool,
    #[cfg(all(test, unix, feature = "terminal"))]
    lit: Vec<(Place, Tone)>,
}

struct Touch {
    place: Place,
    tone: Tone,
    since: Instant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Place {
    Window(WindowId),
    Lines(WindowId, Range<usize>),
}

/// What a step can change on the screen.
pub(super) struct Look {
    windows: Vec<SeenPlace>,
    focus: Option<FocusTarget>,
    texts: Vec<(BufferId, Option<String>, Rope)>,
}

struct SeenPlace {
    id: WindowId,
    buffer: Option<BufferId>,
    rect: ScreenRect,
    line: usize,
}

#[derive(Debug, PartialEq, Eq)]
enum Surprise {
    Snow,
    Sparks,
}

/// A few days of the year deserve something.
fn surprise(month: u32, day: u32) -> Option<Surprise> {
    match (month, day) {
        (12, 24..=26) => Some(Surprise::Snow),
        (12, 31) | (1, 1) => Some(Surprise::Sparks),
        _ => None,
    }
}

/// The lines of `after` that are not in `before`, as one range.
fn changed_lines(before: &Rope, after: &Rope) -> Range<usize> {
    let same_start = before
        .lines()
        .zip(after.lines())
        .take_while(|(old, new)| old == new)
        .count();
    let (old, new) = (before.len_lines(), after.len_lines());
    let most = old.min(new).saturating_sub(same_start);
    let same_end = (1..=most)
        .take_while(|back| before.line(old - back) == after.line(new - back))
        .count();
    // Where lines were only removed, the one that took their place.
    same_start..(new - same_end).max(same_start + 1)
}

impl Motion {
    pub fn wake(&mut self, now: Instant) {
        self.light.wake(now);
        if self.light.still || std::mem::replace(&mut self.surprised, true) {
            return;
        }
        use chrono::Datelike;
        let today = chrono::Local::now().date_naive();
        match surprise(today.month(), today.day()) {
            Some(Surprise::Snow) => self.light.snow(now),
            Some(Surprise::Sparks) => self.light.burst(now),
            None => {}
        }
    }

    pub fn leave(&mut self, now: Instant) {
        self.light.leave(now);
        self.touches.clear();
    }

    fn touch(&mut self, place: Place, tone: Tone) {
        let now = Instant::now();
        #[cfg(all(test, unix, feature = "terminal"))]
        self.lit.push((place.clone(), tone));
        self.touches
            .retain(|touch| touch.place != place && !touch.is_over(now));
        let after_last = self.touches.last().map(|touch| touch.since + APART);
        self.touches.push(Touch {
            place,
            tone,
            since: after_last.map_or(now, |then| then.max(now)),
        });
    }

    #[cfg(all(test, unix, feature = "terminal"))]
    pub fn places(&self) -> Vec<(Place, Tone)> {
        self.touches
            .iter()
            .map(|touch| (touch.place.clone(), touch.tone))
            .collect()
    }

    /// Everything that lit up since the last call, however long ago that was.
    #[cfg(all(test, unix, feature = "terminal"))]
    pub fn take_lit(&mut self) -> Vec<(Place, Tone)> {
        std::mem::take(&mut self.lit)
    }

    #[cfg(all(test, unix, feature = "terminal"))]
    pub fn no_surprises(&mut self) {
        self.surprised = true;
    }
}

impl Touch {
    /// The longest it can take, whatever it turns out to cover on the screen.
    fn is_over(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.since) > FLY + Duration::from_millis(1300)
    }
}

impl Editor {
    pub(super) fn guide_look(&self) -> Look {
        Look {
            windows: self
                .window_manager
                .windows()
                .into_iter()
                .map(|window| SeenPlace {
                    id: window.id,
                    buffer: self
                        .buffer_manager
                        .get(window.buffer_index)
                        .map(|buffer| buffer.id()),
                    rect: ScreenRect {
                        x: window.position.x,
                        y: window.position.y,
                        width: window.size.0,
                        height: window.size.1,
                    },
                    line: window.cursor_line(),
                })
                .collect(),
            focus: self.current_focus_target(),
            texts: self
                .buffer_manager
                .iter()
                .filter(|buffer| !buffer.terminal)
                .map(|buffer| {
                    (
                        buffer.id(),
                        latest_change(buffer),
                        buffer.contents_snapshot(),
                    )
                })
                .collect(),
        }
    }

    /// Sends the light to what changed since `before`.
    pub(super) fn light_up_changes(&mut self, before: &Look, named: Option<u64>, tone: Tone) {
        for place in self.changed_places(before, named) {
            self.guide.motion.touch(place, tone);
        }
        self.guide.dirty = true;
    }

    /// The most telling change only: text, then a new window, then a moved one, then
    /// the focus, then the cursor.
    fn changed_places(&self, before: &Look, named: Option<u64>) -> Vec<Place> {
        let after = self.guide_look();
        let active = self.window_manager.active_stable_window_id();
        let edited: Vec<Place> = after
            .texts
            .iter()
            .filter_map(|(id, change, text)| {
                let (_, old_change, old_text) = before.texts.iter().find(|old| old.0 == *id)?;
                if change == old_change {
                    return None;
                }
                let mut shows: Vec<_> = after
                    .windows
                    .iter()
                    .filter(|window| window.buffer == Some(*id))
                    .map(|window| window.id)
                    .collect();
                shows.sort_by_key(|window| Some(*window) != active);
                Some(Place::Lines(*shows.first()?, changed_lines(old_text, text)))
            })
            .take(MOST_PLACES)
            .collect();
        if !edited.is_empty() {
            return edited;
        }
        let was = |id| before.windows.iter().find(|old| old.id == id);
        let opened: Vec<Place> = after
            .windows
            .iter()
            .filter(|window| was(window.id).is_none())
            .map(|window| Place::Window(window.id))
            .take(MOST_PLACES)
            .collect();
        if !opened.is_empty() {
            return opened;
        }
        let named = named.map(WindowId);
        let moved = |window: &&SeenPlace| was(window.id).is_some_and(|old| old.rect != window.rect);
        let mut moved: Vec<_> = after.windows.iter().filter(moved).collect();
        moved.sort_by_key(|window| (Some(window.id) != named, Some(window.id) != active));
        if let Some(window) = moved.first() {
            return vec![Place::Window(window.id)];
        }
        let Some(window) = after
            .windows
            .iter()
            .find(|window| Some(window.id) == active)
        else {
            return Vec::new();
        };
        let old = was(window.id);
        if old.is_some_and(|old| old.line != window.line || old.buffer != window.buffer) {
            return vec![Place::Lines(window.id, window.line..window.line + 1)];
        }
        if before.focus != after.focus && !self.panel_manager.has_focused_panel() {
            return vec![Place::Window(window.id)];
        }
        Vec::new()
    }

    /// Where a changed place is in this frame.
    fn lit(&self, place: &Place) -> Option<Lit> {
        let id = match place {
            Place::Window(id) | Place::Lines(id, _) => *id,
        };
        let window = self
            .window_manager
            .window(id)
            .filter(|window| self.window_manager.is_presented(window.id))?;
        let (x, y) = (window.position.x, window.position.y);
        let Place::Lines(_, lines) = place else {
            return Some(Lit::Window(ScreenRect {
                x,
                y,
                width: window.size.0,
                height: window.size.1,
            }));
        };
        let top = y + self.window_content_top(window);
        let height = self.window_content_height(window);
        let rows: Vec<_> = self
            .layout_for_window(window)
            .rows
            .iter()
            .filter(|segment| segment.row < height && lines.contains(&segment.line))
            .map(|segment| ScreenRect {
                x,
                y: top + segment.row,
                width: window.inner_width(),
                height: 1,
            })
            .collect();
        (!rows.is_empty()).then_some(Lit::Rows(rows))
    }

    /// Whether the next frame would look different from this one.
    fn guide_moves(&self, now: Instant) -> bool {
        let motion = &self.guide.motion;
        !motion.light.still
            && (motion.light.moves(now)
                || motion.touches.iter().any(|touch| !touch.is_over(now))
                || self
                    .guide
                    .arrows
                    .iter()
                    .any(|arrow| now.saturating_duration_since(arrow.since) <= FLY + SETTLE))
    }

    pub(super) fn paint_guide_when_due(&mut self, buffer: &mut RenderBuffer) -> anyhow::Result<()> {
        if self.guide_frame_is_due() {
            self.guide.dirty = false;
            self.guide.motion.drawn = Some(Instant::now());
            self.render(buffer)?;
        }
        Ok(())
    }

    /// Whether to paint now. Nothing is painted while nothing moves.
    fn guide_frame_is_due(&mut self) -> bool {
        let now = Instant::now();
        let moving = self.guide_moves(now);
        // One more frame at the end, without any light left.
        self.guide.dirty |= moving != self.guide.motion.moving;
        self.guide.motion.moving = moving;
        let waiting = self.guide.open && self.guide.layer.exchange.phase == Phase::Waiting;
        let wait = if self.guide.dirty || moving {
            FRAME
        } else if waiting && !self.guide.motion.light.still {
            BREATH_FRAME
        } else if waiting {
            Duration::from_millis(500)
        } else {
            return false;
        };
        self.guide
            .motion
            .drawn
            .is_none_or(|drawn| now.saturating_duration_since(drawn) >= wait)
    }

    pub(super) fn guide_is_moving(&self) -> bool {
        self.guide.motion.moving
    }

    fn guide_mood(&self) -> Mood {
        if self.guide.consent.asking.is_some() || self.guide.keys.away.is_some() {
            Mood::Quiet
        } else if self.guide.layer.exchange.phase == Phase::Waiting {
            Mood::Thinking
        } else {
            Mood::Listening
        }
    }

    /// Everything that shines, over a frame that already has the layer in it.
    pub(super) fn paint_guide_light(
        &mut self,
        buffer: &mut RenderBuffer,
        before: Option<&RenderBuffer>,
        arrows: &[(Arrow, Instant)],
        now: Instant,
    ) {
        let glow = Glow::new(&self.theme);
        let layer = self.guide.layer.rect();
        let home = guide_light::anchor(layer);
        let mood = self.guide_mood();
        let talking = self.guide.open
            && mood != Mood::Quiet
            && self.current_dialog.is_none()
            && self.guide.layer.exchange.facts.is_empty()
            && arrows.is_empty();
        let origin = self.surface_cursor_position();
        let light = &mut self.guide.motion.light;
        light.dim_to(if talking { STEP_BACK } else { 0.0 }, now);
        let drawn = Layer {
            rect: layer,
            before,
            from: origin,
        };
        light.draw(buffer, &glow, drawn, mood, now);
        if self.guide.consent.asking.is_some() {
            // A serious question has the screen to itself.
            return;
        }

        let still = self.guide.motion.light.still;
        for (arrow, since) in arrows {
            if now < *since {
                continue;
            }
            let flight = if still {
                1.0
            } else {
                guide_light::progress(*since, now, FLY)
            };
            if flight < 1.0 {
                if let Some(to) = Lit::Window(arrow.target).target(layer) {
                    guide_light::fly(buffer, &glow, Tone::Ember, home, to, flight);
                }
            } else {
                let settled = if still {
                    1.0
                } else {
                    guide_light::progress(*since + FLY, now, SETTLE)
                };
                guide_light::point_out(buffer, &glow, arrow.target, settled, layer);
            }
        }

        self.guide
            .motion
            .touches
            .retain(|touch| !still && !touch.is_over(now));
        for touch in &self.guide.motion.touches {
            if now < touch.since {
                continue;
            }
            let Some(lit) = self.lit(&touch.place) else {
                continue;
            };
            let age = now.saturating_duration_since(touch.since);
            // Warm light travels to the place. Taken back, it comes home from there.
            let glowing = match touch.tone {
                Tone::Ember => age.checked_sub(FLY),
                Tone::Ash => Some(age),
            };
            if let Some(age) = glowing.filter(|age| *age <= lit.lasts()) {
                lit.draw(buffer, &glow, touch.tone, age, layer);
            }
            if let Some(place) = lit.target(layer) {
                let (from, to) = match touch.tone {
                    Tone::Ember => (home, place),
                    Tone::Ash => (place, home),
                };
                let flight = guide_light::progress(touch.since, now, FLY);
                guide_light::fly(buffer, &glow, touch.tone, from, to, flight);
            }
        }
    }

    /// Two things to say that fit what is on the screen.
    pub(super) fn guide_suggestions(&self) -> Vec<String> {
        let windows = self.guide_sight().windows;
        let terminal = windows.iter().find(|window| window.kind == "terminal");
        let other = |t: &SeenWindow| windows.iter().find(|w| w.handle != t.handle).cloned();
        let layout = match terminal.and_then(|t| Some((t, other(t)?))) {
            Some((terminal, other)) if terminal.x == other.x => "put the terminal beside my file",
            Some(_) => "put the terminal below my file",
            None if windows.len() > 1 => "make these windows the same size",
            None if cfg!(feature = "terminal") => "open a terminal beside my file",
            None => "split this window",
        };
        let has_main = self.buffer_manager.iter().any(|buffer| {
            buffer.path().is_some()
                && buffer
                    .contents_snapshot()
                    .lines()
                    .take(5000)
                    .any(|line| line.as_str().is_some_and(|line| line.contains("fn main(")))
        });
        let mut others = vec!["how do I search the project?", "which keys split a window?"];
        if has_main {
            others.insert(0, "take me to the main function");
        }
        let other = others[self.guide.request.turn as usize % others.len()];
        vec![layout.to_string(), other.to_string()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_lines_that_differ() {
        let changed = |before: &str, after: &str| {
            changed_lines(&Rope::from_str(before), &Rope::from_str(after))
        };
        assert_eq!(changed("a\nb\nc\nd\n", "a\n// b\n// c\nd\n"), 1..3);
        assert_eq!(changed("a\nb\nc\n", "a\nc\n"), 1..2);
        assert_eq!(changed("a\nc\n", "a\nb\nc\n"), 1..2);
        assert_eq!(changed("a", "b"), 0..1);
        assert_eq!(changed("x\nx\nx\n", "x\nx\n"), 2..3);
    }

    #[test]
    fn only_a_few_days_are_special() {
        assert_eq!(surprise(12, 24), Some(Surprise::Snow));
        assert_eq!(surprise(1, 1), Some(Surprise::Sparks));
        assert_eq!(surprise(6, 3), None);
        assert_eq!(surprise(12, 23), None);
    }
}
