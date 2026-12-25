//! Draws the layer and its arrows over a finished frame.

use std::time::Instant;

use crate::{
    editor::{render_buffer::RenderBuffer, Editor},
    guide::script::Target,
    ui::{
        guide::GuideLayer,
        guide_arrows::{self, Arrow},
        guide_light::FLY,
        ScreenRect,
    },
    window::WindowId,
};

/// A place that the assistant points at.
pub(super) struct Pointer {
    target: Target,
    label: String,
    /// When the light sets out for it.
    pub(super) since: Instant,
}

impl Pointer {
    pub(super) fn new(target: Target, label: String, last: Option<&Self>) -> Self {
        let now = Instant::now();
        let after_last = last.map(|last| last.since + FLY / 2);
        Self {
            target,
            label,
            since: after_last.map_or(now, |then| then.max(now)),
        }
    }
}

impl Editor {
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
        let avoid = self.better_uncovered(buffer, &arrows);
        self.guide.layer.exchange.can_undo = self.undo_is_offered();
        self.guide.layer.has_keyboard = self.guide.keys.away.is_none();
        let light = &self.guide.motion.light;
        let before = (light.is_waking(now) || light.is_leaving(now)).then(|| buffer.clone());
        self.guide.layer.yields_to = match self.guide.consent.asking {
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

    /// What the layer should not cover, with a weight per cell: the cursor first, then
    /// what an arrow points at, then an open menu.
    fn better_uncovered(
        &self,
        buffer: &RenderBuffer,
        arrows: &[(Arrow, Instant)],
    ) -> Vec<(ScreenRect, usize)> {
        // Of a menu, only what is written in it: it can be bigger than any free corner.
        let written = |(x, y): &(usize, usize)| {
            let cell = buffer.cells.get(y * buffer.width + x);
            cell.is_some_and(|cell| !cell.text.trim().is_empty())
        };
        let mut avoid: Vec<(ScreenRect, usize)> = buffer
            .overlay_rects
            .iter()
            .flat_map(|menu| {
                (menu.y..menu.y + menu.height)
                    .flat_map(|y| (menu.x..menu.x + menu.width).map(move |x| (x, y)))
            })
            .filter(written)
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
        avoid
    }

    pub(super) fn points_at_something(&self, buffer: &RenderBuffer) -> bool {
        let mut arrows = self.guide.arrows.iter();
        arrows.any(|pointer| self.guide_target(buffer, &pointer.target).is_some())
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
