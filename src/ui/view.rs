//! Geometry and configuration used to instantiate a terminal surface.

use crate::{
    config::PickerConfig, highlighter::LanguageRegistry, preferences::PreferencesStore,
    theme::Theme,
};
use std::sync::Arc;

#[derive(Clone, Copy)]
/// Appearance and available cell dimensions for a transient surface.
pub struct SurfaceView<'a> {
    pub theme: &'a Theme,
    pub width: usize,
    pub height: usize,
}

pub(crate) struct AnchoredView<'a> {
    pub surface: SurfaceView<'a>,
    pub anchor: (usize, usize),
    pub offset: usize,
}

impl AnchoredView<'_> {
    pub fn layout(&self) -> super::OverlayLayout {
        super::OverlayLayout {
            viewport: super::ScreenRect {
                x: 0,
                y: 0,
                width: self.surface.width,
                height: self.surface.height,
            },
            anchor: self.anchor,
            avoid_rows: None,
            protected_rows: None,
        }
    }
}

/// Surface extents already include the anchor offset. Only terminal resize
/// supplies a raw height that needs the offset applied.
pub(super) struct AnchoredViewport {
    layout: super::OverlayLayout,
    offset: usize,
}

impl From<AnchoredView<'_>> for AnchoredViewport {
    fn from(view: AnchoredView<'_>) -> Self {
        Self {
            layout: view.layout(),
            offset: view.offset,
        }
    }
}

impl AnchoredViewport {
    pub fn width(&self) -> usize {
        self.layout.viewport.width
    }
    pub fn resize(&mut self, width: usize, height: usize) {
        self.layout.viewport.width = width;
        self.layout.viewport.height = height.saturating_add(self.offset);
    }

    pub fn update(&mut self, layout: super::OverlayLayout) -> bool {
        self.offset = 0;
        std::mem::replace(&mut self.layout, layout) != layout
    }

    pub fn geometry(&self, width: usize, desired_height: usize) -> (usize, usize, usize) {
        self.layout.popup_geometry(width, desired_height)
    }
}

/// Inputs for a picker, including its preview grammar and saved history.
#[derive(Clone, Copy)]
pub struct PickerView<'a> {
    pub surface: SurfaceView<'a>,
    pub registry: &'a Arc<LanguageRegistry>,
    pub config: &'a PickerConfig,
    pub preferences: &'a PreferencesStore,
    /// Grammar of document windows; Helix adds split-open keys to pickers.
    pub editing_model: crate::config::EditingModel,
}

/// Supplies a read-only surface view during construction.
pub trait SurfaceSource {
    fn surface_view(&self) -> SurfaceView<'_>;

    /// The whole editor, where a surface is not about the active split.
    fn full_surface_view(&self) -> SurfaceView<'_> {
        self.surface_view()
    }
}

impl SurfaceSource for SurfaceView<'_> {
    fn surface_view(&self) -> SurfaceView<'_> {
        *self
    }
}

impl<T: std::ops::Deref + ?Sized> SurfaceSource for T
where
    T::Target: SurfaceSource,
{
    fn surface_view(&self) -> SurfaceView<'_> {
        (**self).surface_view()
    }

    fn full_surface_view(&self) -> SurfaceView<'_> {
        (**self).full_surface_view()
    }
}

/// Supplies a read-only picker view during construction.
pub trait PickerSource {
    fn picker_view(&self) -> PickerView<'_>;
}

impl PickerSource for PickerView<'_> {
    fn picker_view(&self) -> PickerView<'_> {
        *self
    }
}

impl<T: std::ops::Deref + ?Sized> PickerSource for T
where
    T::Target: PickerSource,
{
    fn picker_view(&self) -> PickerView<'_> {
        (**self).picker_view()
    }
}

#[cfg(test)]
impl SurfaceView<'static> {
    pub(crate) fn test_terminal(width: usize, height: usize) -> Self {
        static THEME: std::sync::LazyLock<Theme> = std::sync::LazyLock::new(Theme::default);
        Self {
            width,
            height: height.saturating_sub(2),
            theme: &THEME,
        }
    }
}
