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

/// Inputs for a picker, including its preview grammar and saved history.
#[derive(Clone, Copy)]
pub struct PickerView<'a> {
    pub surface: SurfaceView<'a>,
    pub registry: &'a Arc<LanguageRegistry>,
    pub config: &'a PickerConfig,
    pub preferences: &'a PreferencesStore,
}

/// Supplies a read-only surface view during construction.
pub trait SurfaceSource {
    fn surface_view(&self) -> SurfaceView<'_>;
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
