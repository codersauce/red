//! Structured fuzzy picker with query editing, history, previews, status, and live updates.
//!
//! [`Picker`] separates authoritative [`PickerItem`] identity and metadata from rendered
//! rows. Filtering may be local or supplied by a live plugin callback; update IDs prevent
//! responses for an older picker instance from mutating the active dialog.
//!
//! Query and cursor operations are grapheme-aware, while alignment and clipping use
//! terminal display columns. Selection actions are returned to the editor or plugin
//! owner and never applied directly by this module.

use super::picker_items::PickerItems;
use crate::ui::PickerSource;

pub use crate::plugin_contract::dialogs::{
    LegacyPickerOptions, PickerIcon, PickerItem, PickerItemLayout, PickerKeyAction, PickerOptions,
    PickerPresentation, PickerPreview, PickerUpdate,
};
use crossterm::event::{
    self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};
use fuzzy_matcher::skim::SkimMatcherV2;
use rayon::prelude::*;
use ropey::{Rope, RopeSlice};
use serde_json::{json, Value};
use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    cmp::Reverse,
    collections::{HashMap, VecDeque},
    io::{self, BufRead as _, BufReader, Read as _, Seek as _, SeekFrom},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Instant, SystemTime},
};
use unicode_segmentation::UnicodeSegmentation;

use crate::{
    action::{Action, KeyAction},
    color::Color,
    config::{PickerIconStyle, PickerIconsConfig, PickerInputPosition},
    highlighter::{style_info_to_highlight_spans, HighlightSpan, Highlighter, LanguageRegistry},
    keyboard::is_word_backspace,
    local_paths::local_path,
    plugin_contract::dialogs::{PickerCallback, PickerHandle},
    theme::{SelectionForegroundPriority, Style, Theme, Tone},
    ui::RenderBuffer,
    unicode_utils::{
        byte_to_char, char_slice, delete_last_word, display_width, fit_display_width,
        is_printable_ascii, truncate_display_width,
    },
    utils::get_workspace_path,
};

use super::{
    first_prompt_line,
    picker_matching::{match_path, path_match_highlights, PathCandidate},
    spinner_frame, ActionBar, ActionPriority, Component, Dialog, IconCatalog, List, Placeholder,
    RowClicks, RowStyles, ScreenRect, UiAction, QUERY_MARKER, ROW_PREFIX_WIDTH,
    SPINNER_FRAME_INTERVAL_MS, WHEEL_ROWS,
};

type SelectAction = Box<dyn Fn(String) -> Action + Send>;
type FilterAction = Box<dyn Fn(&PickerItem, &str) -> Option<i64> + Send + Sync>;
type FilterTieBreaker = Box<dyn Fn(&PickerItem) -> usize + Send + Sync>;
type FilterHighlightAction = Box<dyn Fn(&PickerItem, &str) -> PickerFilterHighlights + Send>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum PickerMatchKind {
    Exact,
    ExactIgnoreCase,
    Filename,
    Fuzzy,
}

fn default_filter_score(
    matcher: &SkimMatcherV2,
    label: &str,
    query: &str,
) -> Option<(PickerMatchKind, Reverse<i64>)> {
    default_path_filter_score(matcher, PathCandidate::from_path(label), label, query)
}

fn default_item_filter_score(
    matcher: &SkimMatcherV2,
    item: &PickerItem,
    query: &str,
) -> Option<(PickerMatchKind, Reverse<i64>)> {
    let Some(path) = picker_item_search_path(item) else {
        return default_filter_score(matcher, &item.label, query);
    };
    default_path_filter_score(
        matcher,
        PathCandidate::new(path, &item.label, item.annotation.as_deref()),
        &item.label,
        query,
    )
}

fn picker_item_search_path(item: &PickerItem) -> Option<&str> {
    item.data
        .get("search_path")
        .and_then(Value::as_str)
        .or_else(|| (item.kind.as_deref() == Some("FilePath")).then_some(item.id.as_str()))
}

fn default_path_filter_score(
    matcher: &SkimMatcherV2,
    candidate: PathCandidate<'_>,
    label: &str,
    query: &str,
) -> Option<(PickerMatchKind, Reverse<i64>)> {
    let matched = match_path(matcher, candidate, query)?;
    let (kind, score) = if label == query {
        (PickerMatchKind::Exact, matched.score)
    } else if label.eq_ignore_ascii_case(query) {
        (PickerMatchKind::ExactIgnoreCase, matched.score)
    } else if candidate.has_parent() {
        matched
            .filename_score
            .map_or((PickerMatchKind::Fuzzy, matched.score), |filename_score| {
                (PickerMatchKind::Filename, filename_score)
            })
    } else {
        (PickerMatchKind::Fuzzy, matched.score)
    };
    Some((kind, Reverse(score)))
}

pub(crate) const MIN_HORIZONTAL_PREVIEW_PANE_WIDTH: usize = 40;
const MAX_PREVIEW_HIGHLIGHT_BYTES: usize = 64 * 1024;
const MAX_COMPLETE_LOCATION_PREVIEW_BYTES: u64 = 32 * 1024;
const MAX_CACHED_PREVIEW_HIGHLIGHT_SPANS: usize = 4_096;
pub(crate) const MAX_UNFOCUSED_PREVIEW_BYTES: u64 = 256 * 1024;
const MAX_LOCATION_PREVIEW_SCAN_BYTES: usize = 8 * 1024 * 1024;
const LOCATION_PREVIEW_CACHE_CAPACITY: usize = 8;
const COMMAND_COLUMN_GAP: usize = 2;
const PICKER_ICON_WIDTH: usize = 2;
const PICKER_ITEM_PREFIX_WIDTH: usize = 2 + PICKER_ICON_WIDTH;
const MIN_TREE_GUIDE_LABEL_WIDTH: usize = 8;
const MAX_PICKER_TREE_DEPTH: usize = 64;
const PARALLEL_FILTER_MIN_ITEMS: usize = 1_024;
const MAX_FILTER_HISTORY_ENTRIES: usize = 8;
const MAX_FILTER_HISTORY_ITEMS_PER_ENTRY: usize = 16_384;
const INTRINSIC_COLUMN_GAP: usize = 2;
const INTRINSIC_FOOTER_GAP: usize = 4;
/// Divider cells kept between the left corner and the first filter badge.
const BADGE_DIVIDER_LEAD: usize = 1;
const RESET_FILTERS_BUTTON: &str = " F6 Reset filters ";

impl PickerIcon {
    fn text(&self, style: PickerIconStyle) -> &str {
        match self {
            Self::Text(text) | Self::Styled { text, .. } => text,
            Self::Symbol { kind, .. } => IconCatalog::symbol(kind, style).glyph,
        }
    }

    fn role(&self) -> Option<&str> {
        match self {
            Self::Text(_) => None,
            Self::Styled { role, .. } | Self::Symbol { role, .. } => role.as_deref(),
        }
    }
}

struct CachedPreviewHighlights {
    language: String,
    source: String,
    source_start: usize,
    spans: Arc<[HighlightSpan]>,
}

struct PreviewHighlighter {
    highlighter: RefCell<Option<Highlighter>>,
    registry: Arc<LanguageRegistry>,
}

impl PreviewHighlighter {
    fn new(theme: &Theme, registry: Arc<LanguageRegistry>) -> Self {
        Self {
            highlighter: RefCell::new(
                Highlighter::with_registry(theme, Arc::clone(&registry)).ok(),
            ),
            registry,
        }
    }

    fn language_for_location(
        &self,
        path: &str,
        text: RopeSlice<'_>,
        input: red_filetype::Input<'_>,
    ) -> Option<String> {
        let detected = self.registry.resolve_filetype(Some(path), text, input);
        self.registry
            .provider_for(detected.syntax_name()?)
            .map(str::to_owned)
    }

    fn highlight(&self, language: &str, text: &str) -> Vec<HighlightSpan> {
        let mut highlighter = self.highlighter.borrow_mut();
        let Some(highlighter) = highlighter.as_mut() else {
            return Vec::new();
        };
        style_info_to_highlight_spans(highlighter.highlight(language, text).unwrap_or_default())
    }
}

struct PreviewLine<'a> {
    text: &'a str,
    start: usize,
    end: usize,
}

struct CachedLocationPreview {
    path: String,
    language: Option<String>,
    modified: Option<SystemTime>,
    len: u64,
    text: Arc<str>,
    line_starts: Vec<usize>,
    first_line: usize,
    source_offset: u64,
    requested_start: usize,
    requested_height: usize,
    complete: bool,
}

mod themes;
pub(crate) use themes::{ThemeBrowser, ThemeCatalogEntry, ThemeSettings};

pub struct Picker {
    id: Option<i32>,
    callback_handle: Option<PickerHandle>,
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    items: Vec<String>,
    list: List,
    list_bounds: Option<PickerRect>,
    dialog: Dialog,
    matcher: SkimMatcherV2,
    select_action: Option<SelectAction>,
    filter_action: Option<FilterAction>,
    incremental_filter: bool,
    filtered_query: Option<String>,
    /// Recent exact queries retained only while the authoritative items remain unchanged.
    filtered_history: VecDeque<(String, Vec<usize>)>,
    filter_tie_breaker: Option<FilterTieBreaker>,
    filter_highlight_action: Option<FilterHighlightAction>,
    search: String,
    empty_message: Option<String>,
    empty_is_error: bool,
    accept_label: &'static str,
    theme: Theme,
    live: bool,
    dynamic_items: Option<PickerItems>,
    background_filter: bool,
    visible_dynamic_items: Vec<usize>,
    command_column_widths: Cell<Option<CommandColumns>>,
    label_first_column_widths: Cell<Option<LabelFirstColumns>>,
    tree_prefixes: RefCell<Option<Arc<[String]>>>,
    external_filter: bool,
    status: Option<String>,
    badges: Vec<String>,
    filter_reset_enabled: bool,
    busy_since: Option<Instant>,
    busy_frame: u64,
    key_actions: Vec<PickerKeyAction>,
    native_actions: Vec<UiAction>,
    reserved_annotation_width: usize,
    show_preview: bool,
    preview: Option<PickerPreview>,
    item_preview_root: Option<PathBuf>,
    placeholder: Option<String>,
    preview_scroll: isize,
    /// Offsets the drawn preview can reach, so scrolling never runs past its ends.
    preview_scroll_range: Cell<(isize, isize)>,
    clicks: RowClicks<String>,
    preview_highlighter: PreviewHighlighter,
    preview_highlight_cache: RefCell<Option<CachedPreviewHighlights>>,
    preview_text_cache: RefCell<VecDeque<Arc<CachedLocationPreview>>>,
    location_preview_overrides: HashMap<String, Rope>,
    wrap_preview: bool,
    history_key: Option<String>,
    history: Vec<String>,
    history_navigation: Option<PickerHistoryNavigation>,
    input_position: PickerInputPosition,
    icons: PickerIconsConfig,
    tree_guides: bool,
    item_layout: PickerItemLayout,
    presentation: PickerPresentation,
    viewport_width: usize,
    viewport_height: usize,
    content_sizing: Option<PickerContentSizing>,
    status_on_query_line: bool,
}

#[derive(Debug, Clone, Copy)]
struct PickerContentSizing {
    min_width: Option<usize>,
    max_width: usize,
    max_rows: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PickerHistoryNavigation {
    original: String,
    position: usize,
}

type PickerRect = ScreenRect;

#[derive(Debug, Clone, Copy)]
enum PickerDivider {
    Horizontal { y: usize },
    Vertical { x: usize, y: usize, height: usize },
}

#[derive(Debug, Clone, Copy)]
struct PickerPreviewLayout {
    rect: PickerRect,
    divider: PickerDivider,
}

#[derive(Debug, Clone, Copy)]
struct PickerLayout {
    results: PickerRect,
    preview: Option<PickerPreviewLayout>,
    separator_y: usize,
    query_y: usize,
    action_y: Option<usize>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct CommandColumns {
    category: usize,
    title: usize,
    shortcut: usize,
    colon: usize,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct LabelFirstColumns {
    label: usize,
    annotation: usize,
    detail: usize,
    position_line: usize,
    position_column: usize,
}

impl LabelFirstColumns {
    fn position_width(self) -> usize {
        if self.position_line == 0 || self.position_column == 0 {
            0
        } else {
            self.position_line + 1 + self.position_column
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct PickerTreeNode<'a> {
    id: &'a str,
    parent_id: Option<&'a str>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct PickerFilterHighlights {
    pub label: Vec<[usize; 2]>,
    pub annotation: Vec<[usize; 2]>,
}

impl Picker {
    pub(crate) const RESET_FILTERS_ACTION: &str = "reset_filters";
    pub(crate) const RESET_FILTERS_KEY: &str = "F6";

    fn geometry_for_viewport(
        total_width: usize,
        total_height: usize,
        presentation: PickerPresentation,
    ) -> PickerRect {
        let (width, height, x, y) = match presentation {
            PickerPresentation::Default => {
                let width = total_width * 80 / 100;
                let height = total_height * 80 / 100;
                let x = (total_width / 2).saturating_sub(width / 2);
                let y = (total_height / 2).saturating_sub(height / 2);
                (width, height, x, y)
            }
            PickerPresentation::Compact => {
                let width = (total_width * 45 / 100)
                    .clamp(32, 52)
                    .min(total_width.saturating_sub(2));
                let height = (total_height * 45 / 100)
                    .clamp(8, 14)
                    .min(total_height.saturating_sub(1));
                let x = total_width.saturating_sub(width + 2);
                let y = total_height.saturating_sub(height + 1) / 2;
                (width, height, x, y)
            }
        };

        PickerRect {
            x,
            y,
            width,
            height,
        }
    }

    pub fn new(
        title: Option<String>,
        host: &(impl PickerSource + ?Sized),
        items: &[String],
        id: Option<i32>,
    ) -> Self {
        let view = host.picker_view();

        let presentation = PickerPresentation::Default;
        let geometry =
            Self::geometry_for_viewport(view.surface.width, view.surface.height, presentation);

        let item_style = view.surface.theme.ui_style.picker_item.clone();
        let selected_style = view.surface.theme.selected_style(
            &item_style,
            &view.surface.theme.ui_style.picker_selected_item,
            SelectionForegroundPriority::Selection,
        );

        let dialog = Dialog::new(
            title,
            geometry.x,
            geometry.y,
            geometry.width,
            geometry.height.saturating_sub(1),
            super::dialog::SurfaceRole::Popup,
        );
        let list = List::new(
            geometry.x + 1,
            geometry.y + 1,
            geometry.width,
            geometry.height.saturating_sub(3),
            // TODO: remove the clone
            items.to_vec(),
            &item_style,
            &selected_style,
        );

        Picker {
            id,
            callback_handle: None,
            x: geometry.x,
            y: geometry.y,
            width: geometry.width,
            height: geometry.height,
            items: items.to_vec(),
            list,
            list_bounds: None,
            dialog,
            matcher: SkimMatcherV2::default(),
            select_action: None,
            filter_action: None,
            incremental_filter: false,
            filtered_query: None,
            filtered_history: VecDeque::new(),
            filter_tie_breaker: None,
            filter_highlight_action: None,
            search: String::new(),
            empty_message: None,
            empty_is_error: false,
            accept_label: "select",
            theme: view.surface.theme.clone(),
            live: false,
            dynamic_items: None,
            background_filter: false,
            visible_dynamic_items: Vec::new(),
            command_column_widths: Cell::new(None),
            label_first_column_widths: Cell::new(None),
            tree_prefixes: RefCell::new(None),
            external_filter: false,
            status: None,
            badges: Vec::new(),
            filter_reset_enabled: false,
            busy_since: None,
            busy_frame: 0,
            key_actions: Vec::new(),
            native_actions: Vec::new(),
            reserved_annotation_width: 0,
            show_preview: true,
            preview: None,
            item_preview_root: None,
            placeholder: None,
            preview_scroll: 0,
            preview_scroll_range: Cell::new((isize::MIN, isize::MAX)),
            clicks: RowClicks::default(),
            preview_highlighter: PreviewHighlighter::new(view.surface.theme, view.registry.clone()),
            preview_highlight_cache: RefCell::new(None),
            preview_text_cache: RefCell::new(VecDeque::new()),
            location_preview_overrides: HashMap::new(),
            wrap_preview: false,
            history_key: None,
            history: Vec::new(),
            history_navigation: None,
            input_position: view.config.input_position,
            icons: view.config.icons,
            tree_guides: view.config.tree_guides,
            item_layout: PickerItemLayout::Default,
            presentation,
            viewport_width: view.surface.width,
            viewport_height: view.surface.height,
            content_sizing: None,
            status_on_query_line: false,
        }
    }

    fn resize_to_viewport(&mut self, total_width: usize, total_height: usize) {
        self.viewport_width = total_width;
        self.viewport_height = total_height;
        let geometry = self.content_sizing.map_or_else(
            || Self::geometry_for_viewport(total_width, total_height, self.presentation),
            |sizing| {
                let available_width = total_width.saturating_sub(2);
                let min_width = sizing.min_width.unwrap_or(48).min(available_width);
                let desired_width = sizing.min_width.map_or(sizing.max_width, |_| {
                    self.intrinsic_content_width()
                        .clamp(min_width, sizing.max_width.max(min_width))
                });
                let width = desired_width.min(available_width).max(min_width);
                let item_count = self
                    .dynamic_items
                    .as_ref()
                    .map(PickerItems::len)
                    .unwrap_or_else(|| self.items.len());
                let rows = item_count.clamp(4, sizing.max_rows.max(4));
                let height = rows.saturating_add(4).min(total_height.saturating_sub(1));
                PickerRect {
                    x: total_width.saturating_sub(width.saturating_add(2)) / 2,
                    y: total_height.saturating_sub(height.saturating_add(1)) / 2,
                    width,
                    height,
                }
            },
        );
        self.x = geometry.x;
        self.y = geometry.y;
        self.width = geometry.width;
        self.height = geometry.height;
        self.dialog.x = geometry.x;
        self.dialog.y = geometry.y;
        self.dialog.width = geometry.width;
        self.dialog.height = geometry.height.saturating_sub(1);
        self.sync_list_bounds();
    }

    fn intrinsic_content_width(&self) -> usize {
        let item_width = self.dynamic_items.as_ref().map_or_else(
            || {
                self.items
                    .iter()
                    .map(|item| PICKER_ITEM_PREFIX_WIDTH + display_width(item))
                    .max()
                    .unwrap_or_default()
            },
            |items| {
                items
                    .iter()
                    .map(|item| {
                        let annotation_width = item
                            .annotation
                            .as_deref()
                            .filter(|annotation| !annotation.is_empty())
                            .map_or(0, |annotation| {
                                INTRINSIC_COLUMN_GAP
                                    + display_width(annotation)
                                    + item
                                        .data
                                        .get("annotation_right_margin")
                                        .and_then(Value::as_u64)
                                        .and_then(|margin| usize::try_from(margin).ok())
                                        .unwrap_or_default()
                            });
                        let detail_width = item
                            .detail
                            .as_deref()
                            .filter(|detail| !detail.is_empty())
                            .map_or(0, |detail| INTRINSIC_COLUMN_GAP + display_width(detail));
                        PICKER_ITEM_PREFIX_WIDTH
                            + display_width(&item.label)
                            + annotation_width
                            + detail_width
                    })
                    .max()
                    .unwrap_or_default()
            },
        );
        let prompt_width = 3 + self.placeholder.as_deref().map_or(0, display_width);
        let status_width = self.status.as_deref().map_or(0, |status| {
            display_width(status) + 2 + usize::from(self.busy_since.is_some()) * 2
        });
        let footer_width = if prompt_width > 3 && status_width > 0 {
            prompt_width + INTRINSIC_FOOTER_GAP + status_width
        } else {
            prompt_width.max(status_width)
        };
        let badges_width = self.badges_text().map_or(0, |badges| {
            BADGE_DIVIDER_LEAD + display_width(&badges) + INTRINSIC_FOOTER_GAP + status_width
        });
        let footer_width = footer_width.max(badges_width);
        item_width.max(footer_width)
    }

    pub(crate) fn apply_theme(&mut self, theme: &Theme) {
        let item_style = theme.ui_style.picker_item.clone();
        let selected_style = theme.selected_style(
            &item_style,
            &theme.ui_style.picker_selected_item,
            SelectionForegroundPriority::Selection,
        );
        self.list.set_styles(&item_style, &selected_style);
        self.theme = theme.clone();
        self.preview_highlighter =
            PreviewHighlighter::new(theme, Arc::clone(&self.preview_highlighter.registry));
        *self.preview_highlight_cache.borrow_mut() = None;
    }

    fn set_presentation_for_viewport(
        &mut self,
        presentation: PickerPresentation,
        viewport_width: usize,
        viewport_height: usize,
    ) {
        self.presentation = presentation;
        self.resize_to_viewport(viewport_width, viewport_height);
    }

    pub fn new_dynamic(
        title: Option<String>,
        host: &(impl PickerSource + ?Sized),
        items: Vec<PickerItem>,
        id: i32,
        options: PickerOptions,
    ) -> Self {
        let view = host.picker_view();

        let mut picker = Self::new(title, &view, &[], Some(id));
        picker.live = true;
        picker.visible_dynamic_items = (0..items.len()).collect();
        picker.list.set_item_count(items.len());
        picker.dynamic_items = Some(items.into());
        picker.install_path_filter_highlights();
        picker.external_filter = options.external_filter;
        picker.placeholder = options.placeholder;
        picker.status = options.status;
        picker.badges = options.badges;
        picker.set_busy(options.busy);
        picker.key_actions = options.actions;
        picker.preview = options.preview;
        picker.item_layout = options.item_layout;
        picker.search = options.initial_query;
        picker.set_presentation_for_viewport(
            options.presentation,
            view.surface.width,
            view.surface.height,
        );
        if !picker.external_filter {
            let query = picker.search.clone();
            picker.filter(&query);
        }
        if let Some(selection) = options.initial_selection {
            picker.select_dynamic_id(&selection);
        }
        picker
    }

    pub fn new_callback(
        title: Option<String>,
        host: &(impl PickerSource + ?Sized),
        items: Vec<PickerItem>,
        handle: PickerHandle,
        options: PickerOptions,
    ) -> Self {
        let mut picker = Self::new_dynamic(title, host, items, handle.get(), options);
        picker.callback_handle = Some(handle);
        picker
    }

    pub fn set_history(&mut self, key: impl Into<String>, history: Vec<String>) {
        self.history_key = Some(key.into());
        self.history = history;
        self.history_navigation = None;
    }

    pub fn new_live(
        title: Option<String>,
        host: &(impl PickerSource + ?Sized),
        items: &[String],
        id: Option<i32>,
        initial_selection: Option<&str>,
    ) -> Self {
        let mut picker = Self::new(title, host, items, id);
        picker.live = true;
        if let Some(initial_selection) = initial_selection {
            picker.list.set_selected_item(initial_selection);
        }
        picker
    }

    pub fn new_live_with_options(
        title: Option<String>,
        host: &(impl PickerSource + ?Sized),
        items: &[String],
        id: Option<i32>,
        options: LegacyPickerOptions,
    ) -> Self {
        let view = host.picker_view();

        let mut picker = Self::new_live(
            title,
            &view,
            items,
            id,
            options.initial_selection.as_deref(),
        );
        picker.set_presentation_for_viewport(
            options.presentation,
            view.surface.width,
            view.surface.height,
        );
        picker
    }

    pub fn builder() -> PickerBuilder {
        PickerBuilder::new()
    }

    fn install_path_filter_highlights(&mut self) {
        if self.filter_highlight_action.is_some()
            || !self.dynamic_items.as_ref().is_some_and(|items| {
                items
                    .iter()
                    .any(|item| picker_item_search_path(item).is_some())
            })
        {
            return;
        }
        let matcher = SkimMatcherV2::default();
        self.filter_highlight_action = Some(Box::new(move |item, query| {
            if let Some(path) = picker_item_search_path(item) {
                path_match_highlights(
                    &matcher,
                    PathCandidate::new(path, &item.label, item.annotation.as_deref()),
                    query,
                )
            } else {
                path_match_highlights(&matcher, PathCandidate::from_path(&item.label), query)
            }
        }));
    }

    pub fn filter(&mut self, term: &str) {
        let _span = crate::perf::PerfSpan::start("picker:filter");
        if self.background_filter {
            return;
        }
        if let Some(items) = &self.dynamic_items {
            let can_reuse_history =
                !self.external_filter && (self.incremental_filter || self.filter_action.is_none());
            let cached = (can_reuse_history && !term.is_empty())
                .then(|| {
                    self.filtered_history
                        .iter()
                        .position(|(query, _)| query == term)
                })
                .flatten()
                .and_then(|index| self.filtered_history.remove(index))
                .map(|(_, matches)| matches);
            let previous = if let Some(matches) = cached {
                std::mem::replace(&mut self.visible_dynamic_items, matches)
            } else if self.external_filter || term.is_empty() {
                let previous = std::mem::take(&mut self.visible_dynamic_items);
                self.visible_dynamic_items.extend(0..items.len());
                previous
            } else {
                let filter_action = self.filter_action.as_ref();
                let filter_tie_breaker = self.filter_tie_breaker.as_ref();
                let matcher = &self.matcher;
                let score_item = |index: usize| {
                    let item = &items[index];
                    filter_action
                        .as_ref()
                        .map_or_else(
                            || default_item_filter_score(matcher, item, term),
                            |filter| {
                                filter(item, term)
                                    .map(|score| (PickerMatchKind::Fuzzy, Reverse(score)))
                            },
                        )
                        .map(|score| {
                            let tie_breaker = filter_tie_breaker
                                .as_ref()
                                .map_or(0, |tie_breaker| tie_breaker(item));
                            (index, score, tie_breaker)
                        })
                };
                let can_reuse_matches = (self.incremental_filter || self.filter_action.is_none())
                    && self
                        .filtered_query
                        .as_deref()
                        .is_some_and(|previous| !previous.is_empty() && term.starts_with(previous));
                let mut matches = if self.incremental_filter
                    && (if can_reuse_matches {
                        self.visible_dynamic_items.len()
                    } else {
                        items.len()
                    }) >= PARALLEL_FILTER_MIN_ITEMS
                {
                    if can_reuse_matches {
                        self.visible_dynamic_items
                            .par_iter()
                            .filter_map(|index| score_item(*index))
                            .collect::<Vec<_>>()
                    } else {
                        (0..items.len())
                            .into_par_iter()
                            .filter_map(score_item)
                            .collect()
                    }
                } else if can_reuse_matches {
                    self.visible_dynamic_items
                        .iter()
                        .copied()
                        .filter_map(score_item)
                        .collect()
                } else {
                    (0..items.len()).filter_map(score_item).collect()
                };
                matches.sort_unstable_by_key(|(index, score, tie_breaker)| {
                    (*score, *tie_breaker, *index)
                });
                std::mem::replace(
                    &mut self.visible_dynamic_items,
                    matches.into_iter().map(|(index, _, _)| index).collect(),
                )
            };
            if can_reuse_history {
                if let Some(query) = self.filtered_query.take().filter(|query| !query.is_empty()) {
                    if previous.len() <= MAX_FILTER_HISTORY_ITEMS_PER_ENTRY {
                        self.filtered_history.push_front((query, previous));
                        self.filtered_history.truncate(MAX_FILTER_HISTORY_ENTRIES);
                    }
                }
            }
            self.filtered_query = Some(term.to_string());
            self.list.set_item_count(self.visible_dynamic_items.len());
            self.command_column_widths.set(None);
            self.label_first_column_widths.set(None);
            return;
        }
        if term.is_empty() {
            self.list.set_items(self.items.clone());
            return;
        }

        let mut new_items = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(index, item)| {
                default_filter_score(&self.matcher, item, term).map(|score| (index, score))
            })
            .collect::<Vec<_>>();
        new_items.sort_unstable_by_key(|(index, score)| (*score, *index));

        let new_items = new_items
            .into_iter()
            .map(|(index, _)| self.items[index].clone())
            .collect::<Vec<_>>();
        self.list.set_items(new_items);
    }

    pub fn replace_items(&mut self, items: Vec<String>) {
        self.replace_static_items(items, None);
    }

    pub fn replace_items_with_preview_root(&mut self, items: Vec<String>, root: PathBuf) {
        self.replace_static_items(items, Some(root));
    }

    fn replace_static_items(&mut self, items: Vec<String>, root: Option<PathBuf>) {
        let previous = self.selected_item();
        self.item_preview_root = root;
        self.dynamic_items = None;
        self.tree_prefixes.get_mut().take();
        self.filtered_query = None;
        self.filtered_history.clear();
        self.visible_dynamic_items.clear();
        self.items = items;
        let search = self.search.clone();
        self.filter(&search);
        self.reset_preview_scroll_if_selection_changed(previous);
    }

    /// File-picker queries are fulfilled by a worker; keystrokes only edit text.
    pub(crate) fn enable_background_filter(&mut self) {
        self.background_filter = true;
    }

    pub(crate) fn apply_background_items(
        &mut self,
        items: PickerItems,
        order: Vec<usize>,
        root: PathBuf,
        selected: Option<usize>,
    ) {
        let previous = self.selected_item();
        self.item_preview_root = Some(root);
        let retired = self.dynamic_items.replace(items);
        if let Some(retired) = retired {
            rayon::spawn(move || drop(retired));
        }
        self.visible_dynamic_items = order;
        self.list.set_item_count(self.visible_dynamic_items.len());
        self.list.set_selected_index(selected.unwrap_or(0));
        self.command_column_widths.set(None);
        self.label_first_column_widths.set(None);
        self.reset_preview_scroll_if_selection_changed(previous);
    }

    pub fn replace_structured_items(&mut self, items: Vec<PickerItem>) {
        self.replace_structured_items_with_optional_preview_root(items, None);
    }

    /// Resolves previews only for the selected row instead of allocating one per file.
    #[cfg(test)]
    pub(crate) fn replace_structured_items_with_preview_root(
        &mut self,
        items: Vec<PickerItem>,
        root: PathBuf,
    ) {
        self.replace_structured_items_with_optional_preview_root(items, Some(root));
    }

    fn replace_structured_items_with_optional_preview_root(
        &mut self,
        items: Vec<PickerItem>,
        preview_root: Option<PathBuf>,
    ) {
        let previous = self.selected_item();
        self.item_preview_root = preview_root;
        self.items.clear();
        self.dynamic_items = Some(items.into());
        self.tree_prefixes.get_mut().take();
        self.install_path_filter_highlights();
        self.filtered_query = None;
        self.filtered_history.clear();
        let search = self.search.clone();
        self.filter(&search);
        self.resize_to_viewport(self.viewport_width, self.viewport_height);
        self.reset_preview_scroll_if_selection_changed(previous);
    }

    #[cfg(test)]
    pub(crate) fn dynamic_items_for_test(&self) -> Vec<&PickerItem> {
        self.dynamic_items
            .as_ref()
            .map(|items| items.iter().collect())
            .unwrap_or_default()
    }

    pub fn apply_update(&mut self, id: i32, update: PickerUpdate) -> bool {
        if self.id != Some(id) || self.dynamic_items.is_none() {
            return false;
        }
        match update {
            PickerUpdate::Items(items) => {
                let previous = self.selected_item();
                let selected_id = self.selected_dynamic_item().map(|item| item.id.clone());
                self.dynamic_items = Some(items.into());
                self.tree_prefixes.get_mut().take();
                self.install_path_filter_highlights();
                self.filtered_query = None;
                self.filtered_history.clear();
                let query = self.search.clone();
                self.filter(&query);
                self.resize_to_viewport(self.viewport_width, self.viewport_height);
                if let Some(selected_id) = selected_id {
                    self.select_dynamic_id(&selected_id);
                }
                self.reset_preview_scroll_if_selection_changed(previous);
            }
            PickerUpdate::PreviewContents(contents) => {
                let known = self.location_preview_overrides.len();
                for (path, contents) in contents {
                    self.location_preview_overrides
                        .entry(path)
                        .or_insert(contents);
                }
                if self.location_preview_overrides.len() > known {
                    self.preview_text_cache.borrow_mut().clear();
                }
            }
            PickerUpdate::Query(query) => {
                let previous = self.selected_item();
                self.reset_history_navigation();
                self.search = query;
                let query = self.search.clone();
                self.filter(&query);
                self.reset_preview_scroll_if_selection_changed(previous);
            }
            PickerUpdate::Selection(id) => self.select_dynamic_id(&id),
            PickerUpdate::Status(status) => self.status = status,
            PickerUpdate::Badges(badges) => self.set_badges(badges),
            PickerUpdate::Busy(busy) => self.set_busy(busy),
            PickerUpdate::Preview(preview) => self.preview = preview,
        }
        true
    }

    fn selected_dynamic_item(&self) -> Option<&PickerItem> {
        self.list
            .selected_index()
            .and_then(|index| self.visible_dynamic_items.get(index))
            .and_then(|index| self.dynamic_items.as_ref()?.get(*index))
    }

    pub(crate) fn select_dynamic_id(&mut self, id: &str) {
        let Some(items) = self.dynamic_items.as_ref() else {
            return;
        };
        if let Some(index) = self
            .visible_dynamic_items
            .iter()
            .position(|index| items[*index].id == id)
        {
            self.list.set_selected_index(index);
        }
    }

    pub fn set_empty_message(&mut self, message: Option<String>) {
        self.empty_message = message;
        self.empty_is_error = false;
    }

    pub(crate) fn set_empty_error(&mut self, message: impl Into<String>) {
        self.empty_message = Some(message.into());
        self.empty_is_error = true;
    }

    /// Names what Enter does in the footer.
    pub(crate) fn set_accept_label(&mut self, label: &'static str) {
        self.accept_label = label;
    }

    fn placeholder_row(&self) -> Placeholder<'_> {
        match &self.empty_message {
            Some(message) if self.empty_is_error => Placeholder::Error(message),
            Some(message) => Placeholder::Info(message),
            None if self.busy_since.is_some() => Placeholder::Info("Loading…"),
            None if self.search.is_empty() => Placeholder::Info("No items"),
            None => Placeholder::Info("No matches"),
        }
    }

    pub fn set_status(&mut self, status: Option<String>) {
        self.status = status;
    }

    /// Replaces the active-filter labels shown on the footer divider.
    pub fn set_badges(&mut self, badges: Vec<String>) {
        let reset_changed =
            self.filter_reset_enabled && self.badges.is_empty() != badges.is_empty();
        self.badges = badges;
        if reset_changed {
            self.sync_list_bounds();
        }
    }

    pub(crate) fn enable_filter_reset(&mut self) {
        self.filter_reset_enabled = true;
        self.key_actions
            .retain(|action| action.action != Self::RESET_FILTERS_ACTION);
        self.sync_list_bounds();
    }

    pub(super) fn is_filter_reset_event(&self, event: &Event) -> bool {
        if !self.filter_reset_enabled {
            return false;
        }
        match event {
            Event::Key(key) => {
                key.code == KeyCode::F(6)
                    && key.kind == KeyEventKind::Press
                    && key.modifiers.is_empty()
            }
            Event::Mouse(mouse) if mouse.kind == MouseEventKind::Down(MouseButton::Left) => self
                .filter_reset_rect(self.layout())
                .is_some_and(|rect| rect.contains(mouse.column.into(), mouse.row.into())),
            _ => false,
        }
    }

    /// Keeps file previews aligned with structurally shared open-buffer contents.
    pub(crate) fn set_location_preview_contents(&mut self, contents: HashMap<String, Rope>) {
        self.location_preview_overrides = contents;
        self.preview_text_cache.borrow_mut().clear();
    }

    pub(crate) fn set_busy(&mut self, busy: bool) {
        if busy {
            if self.busy_since.is_none() {
                self.busy_since = Some(Instant::now());
                self.busy_frame = 0;
            }
        } else {
            self.busy_since = None;
            self.busy_frame = 0;
        }
    }

    pub(crate) fn query(&self) -> &str {
        &self.search
    }

    pub(crate) fn selected_item(&self) -> Option<String> {
        if let Some(item) = self.selected_dynamic_item() {
            return Some(item.id.clone());
        }
        if self.list.is_empty() {
            return None;
        }
        Some(self.list.selected_item())
    }

    fn selected_value(&self) -> Option<Value> {
        if let Some(item) = self.selected_dynamic_item() {
            return serde_json::to_value(item).ok();
        }
        self.selected_item().map(Value::String)
    }

    fn reset_preview_scroll_if_selection_changed(
        &mut self,
        previous: Option<String>,
    ) -> Option<String> {
        let selected = self.selected_item();
        if selected == previous {
            return None;
        }
        self.preview_scroll = 0;
        self.preview_scroll_range.set((isize::MIN, isize::MAX));
        selected
    }

    fn scroll_preview(&mut self, rows: isize) -> Option<KeyAction> {
        let (first, last) = self.preview_scroll_range.get();
        self.preview_scroll = self.preview_scroll.saturating_add(rows).clamp(first, last);
        Some(KeyAction::Single(Action::Refresh))
    }

    /// The visible result under the pointer.
    fn result_at(&self, mouse: &MouseEvent) -> Option<usize> {
        let results = self.layout().results;
        let row = usize::from(mouse.row);
        if !results.contains(mouse.column.into(), row) {
            return None;
        }
        let index = self.list.top_index() + row - results.y;
        (index < self.list.len()).then_some(index)
    }

    /// Whether this click accepts the selected result, as Enter does. Wrappers with their
    /// own Enter behavior check this before passing the event on.
    pub(super) fn is_accept_click(&self, event: &Event) -> bool {
        let Event::Mouse(mouse) = event else {
            return false;
        };
        mouse.kind == MouseEventKind::Down(MouseButton::Left)
            && self
                .result_at(mouse)
                .is_some_and(|index| self.list.selected_index() == Some(index))
            && self
                .selected_item()
                .is_some_and(|item| self.clicks.completes(&item))
    }

    fn handle_mouse(&mut self, mouse: &MouseEvent) -> Option<KeyAction> {
        let rows = match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                let index = self.result_at(mouse)?;
                let previous = self.selected_item();
                self.list.set_selected_index(index);
                if let Some(item) = self.selected_item() {
                    self.clicks.record(item);
                }
                return self.notify_selection_changed(previous);
            }
            MouseEventKind::ScrollUp => -WHEEL_ROWS,
            MouseEventKind::ScrollDown => WHEEL_ROWS,
            _ => return None,
        };
        self.clicks.clear();
        let layout = self.layout();
        let (x, y) = (usize::from(mouse.column), usize::from(mouse.row));
        if layout
            .preview
            .is_some_and(|preview| preview.rect.contains(x, y))
        {
            return self.scroll_preview(rows);
        }
        if !layout.results.contains(x, y) {
            return None;
        }
        let previous = self.selected_item();
        self.list.move_by(rows);
        self.notify_selection_changed(previous)
    }

    fn notify_selection_changed(&mut self, previous: Option<String>) -> Option<KeyAction> {
        self.reset_preview_scroll_if_selection_changed(previous)?;
        if !self.live {
            return None;
        }

        if let Some(handle) = self.callback_handle {
            return self.selected_dynamic_item().cloned().map(|item| {
                KeyAction::Single(Action::NotifyPicker(
                    handle,
                    Box::new(PickerCallback::Changed(item)),
                ))
            });
        }

        let id = self.id?;
        Some(KeyAction::Single(Action::NotifyPlugins(
            format!("picker:changed:{id}"),
            self.selected_value().unwrap_or(Value::Null),
        )))
    }

    fn notify_query_changed(&self) -> Option<KeyAction> {
        self.dynamic_items.as_ref()?;
        if let Some(handle) = self.callback_handle {
            return Some(KeyAction::Single(Action::NotifyPicker(
                handle,
                Box::new(PickerCallback::Query(self.search.clone())),
            )));
        }
        let id = self.id?;
        Some(KeyAction::Single(Action::NotifyPlugins(
            format!("picker:query:{id}"),
            json!(self.search),
        )))
    }

    fn reset_history_navigation(&mut self) {
        self.history_navigation = None;
    }

    fn set_search(&mut self, search: String) {
        self.search = search;
        let query = self.search.clone();
        self.filter(&query);
    }

    pub(super) fn finish_selection(&self, action: Action) -> KeyAction {
        let mut actions = Vec::new();
        if let Some(record_action) = self.record_history_action() {
            actions.push(record_action);
        }
        if self.callback_handle.is_some() {
            actions.push(action);
            actions.push(Action::CloseDialog);
        } else {
            actions.push(Action::CloseDialog);
            actions.push(action);
        }

        KeyAction::Multiple(actions)
    }

    fn record_history_action(&self) -> Option<Action> {
        let key = self.history_key.clone()?;
        if self.search.trim().is_empty() {
            return None;
        }
        Some(Action::RecordPickerHistory {
            key,
            query: self.search.clone(),
        })
    }

    fn navigate_history_back(&mut self) -> Option<KeyAction> {
        if self.history.is_empty() {
            return None;
        }

        let previous = self.selected_item();
        let mut navigation =
            self.history_navigation
                .take()
                .unwrap_or_else(|| PickerHistoryNavigation {
                    original: self.search.clone(),
                    position: self.history.len(),
                });
        navigation.position = navigation.position.saturating_sub(1);
        let search = self.history[navigation.position].clone();
        self.set_search(search);
        self.history_navigation = Some(navigation);
        self.changed_actions(previous)
    }

    fn navigate_history_forward(&mut self) -> Option<KeyAction> {
        let mut navigation = self.history_navigation.take()?;

        let previous = self.selected_item();
        if navigation.position + 1 < self.history.len() {
            navigation.position += 1;
            let search = self.history[navigation.position].clone();
            self.set_search(search);
            self.history_navigation = Some(navigation);
        } else {
            let search = navigation.original.clone();
            navigation.position = self.history.len();
            self.set_search(search);
            self.history_navigation = Some(navigation);
        }
        self.changed_actions(previous)
    }

    fn changed_actions(&mut self, previous: Option<String>) -> Option<KeyAction> {
        let mut actions = Vec::new();
        if let Some(KeyAction::Single(action)) = self.notify_query_changed() {
            actions.push(action);
        }
        if let Some(KeyAction::Single(action)) = self.notify_selection_changed(previous) {
            actions.push(action);
        }
        match actions.len() {
            0 => None,
            1 => Some(KeyAction::Single(actions.remove(0))),
            _ => Some(KeyAction::Multiple(actions)),
        }
    }

    fn custom_action(&self, event: &event::KeyEvent) -> Option<KeyAction> {
        self.dynamic_items.as_ref()?;
        let key = normalized_key(event)?;
        let action = self.key_actions.iter().find(|action| {
            action
                .key
                .split(" / ")
                .any(|binding| binding.trim().to_ascii_lowercase().replace("ctrl-", "c-") == key)
        })?;
        self.notify_action(&action.action)
    }

    fn notify_action(&self, action: &str) -> Option<KeyAction> {
        if let Some(handle) = self.callback_handle {
            return Some(KeyAction::Single(Action::NotifyPicker(
                handle,
                Box::new(PickerCallback::Action {
                    action: action.to_owned(),
                    item: self.selected_dynamic_item().cloned(),
                    query: self.search.clone(),
                }),
            )));
        }
        let id = self.id?;
        Some(KeyAction::Single(Action::NotifyPlugins(
            format!("picker:action:{id}"),
            json!({
                "action": action,
                "item": self.selected_value(),
                "query": self.search,
            }),
        )))
    }

    fn notify_cancelled(&self) -> Option<KeyAction> {
        if !self.live {
            return Some(KeyAction::Single(Action::CloseDialog));
        }
        if let Some(handle) = self.callback_handle {
            return Some(KeyAction::Multiple(vec![
                Action::NotifyPicker(handle, Box::new(PickerCallback::Cancelled)),
                Action::CloseDialog,
            ]));
        }
        let Some(id) = self.id else {
            return Some(KeyAction::Single(Action::CloseDialog));
        };
        Some(KeyAction::Multiple(vec![
            Action::NotifyPlugins(format!("picker:cancelled:{id}"), json!(null)),
            Action::CloseDialog,
        ]))
    }

    fn theme_color(&self, key: &str) -> Option<Color> {
        self.theme.colors.get(key).copied()
    }

    fn semantic_foreground(&self, base: &Style, semantic: Option<Style>, selected: bool) -> Style {
        let Some(semantic) = semantic else {
            return base.clone();
        };
        let style = Style {
            fg: semantic.fg.or(base.fg),
            bg: base.bg,
            bold: base.bold || semantic.bold,
            italic: base.italic || semantic.italic,
            underline: base.underline || semantic.underline,
        };
        if selected {
            self.theme.ensure_text_contrast(&style)
        } else {
            style
        }
    }

    fn row_styles(&self, selected: bool) -> RowStyles {
        RowStyles::new(&self.theme, &self.theme.ui_style.picker_item, selected)
    }

    fn result_label_style(&self, base: &Style) -> Style {
        base.clone()
    }

    fn color_style(&self, keys: &[&str]) -> Option<Style> {
        keys.iter().find_map(|key| {
            self.theme_color(key).map(|fg| Style {
                fg: Some(fg),
                ..Style::default()
            })
        })
    }

    fn tone_style(&self, tone: Tone) -> Option<Style> {
        self.theme.tone_color(tone).map(|fg| Style {
            fg: Some(fg),
            ..Style::default()
        })
    }

    fn role_style(&self, role: &str) -> Option<Style> {
        match role.to_ascii_lowercase().as_str() {
            "file" | "filepath" | "filematch" | "folder" | "buffer" => self
                .color_style(&["peekViewResult.fileForeground", "symbolIcon.fileForeground"])
                .or_else(|| self.theme.get_style("string.other.link")),
            "command" | "action" | "codeaction" | "theme" | "accent" => {
                Some(self.theme.ui_style.picker_prompt.clone())
            }
            "success" | "preferred" | "proceed" | "added" | "created" | "staged" => self
                .tone_style(Tone::Success)
                .or_else(|| self.theme.get_style("markup.inserted")),
            "warning" | "warn" | "modified" | "amend" | "permission" => self
                .tone_style(Tone::Warning)
                .or_else(|| self.theme.get_style("markup.changed")),
            "error" | "failed" | "deleted" | "conflict" | "destructive" => self
                .tone_style(Tone::Error)
                .or_else(|| self.theme.get_style("markup.deleted")),
            "info" | "reference" | "match" | "search" => self
                .tone_style(Tone::Info)
                .or_else(|| Some(self.theme.ui_style.picker_prompt.clone())),
            "hint" => self
                .tone_style(Tone::Hint)
                .or_else(|| Some(self.theme.ui_style.muted.clone())),
            "gitbranch" | "gitremote" => self
                .color_style(&[
                    "gitDecoration.submoduleResourceForeground",
                    "editorInfo.foreground",
                    "peekViewResult.fileForeground",
                ])
                .or_else(|| Some(self.theme.ui_style.picker_prompt.clone())),
            "gittag" | "gitstash" => self
                .color_style(&[
                    "gitDecoration.modifiedResourceForeground",
                    "editorWarning.foreground",
                ])
                .or_else(|| self.theme.get_style("markup.changed")),
            "gitcommit" => self
                .color_style(&[
                    "gitDecoration.untrackedResourceForeground",
                    "descriptionForeground",
                ])
                .or_else(|| Some(self.theme.ui_style.muted.clone())),
            "gitworktree" => self
                .color_style(&["peekViewResult.fileForeground", "symbolIcon.fileForeground"])
                .or_else(|| self.theme.get_style("string.other.link")),
            "muted" | "cancel" | "close" => Some(self.theme.ui_style.muted.clone()),
            _ => symbol_kind_scope(role).and_then(|scope| self.theme.get_style(scope)),
        }
    }

    fn result_icon_style(&self, item: &PickerItem, base: &Style, selected: bool) -> Style {
        if !self.icons.color {
            return base.clone();
        }
        if item.icon.is_none() {
            if let Some(path) = item_file_path(item) {
                let semantic = IconCatalog::file(path, self.icons.style)
                    .color
                    .map(|fg| Style {
                        fg: Some(fg),
                        ..Style::default()
                    })
                    .or_else(|| self.role_style("file"));
                return self.semantic_foreground(base, semantic, selected);
            }
        }
        let role = item
            .icon
            .as_ref()
            .and_then(PickerIcon::role)
            .or(item.kind.as_deref());
        self.semantic_foreground(base, role.and_then(|role| self.role_style(role)), selected)
    }

    fn item_icon<'a>(&self, item: &'a PickerItem) -> &'a str {
        if self.icons.style == PickerIconStyle::None {
            return "";
        }
        if item.icon.is_none() {
            if let Some(path) = item_file_path(item) {
                return IconCatalog::file(path, self.icons.style).glyph;
            }
        }
        item.icon
            .as_ref()
            .map(|icon| icon.text(self.icons.style))
            .unwrap_or_else(|| {
                item.kind
                    .as_deref()
                    .map(|kind| IconCatalog::symbol(kind, self.icons.style).glyph)
                    .unwrap_or_default()
            })
    }

    fn tree_node(item: &PickerItem) -> Option<PickerTreeNode<'_>> {
        if item.data.get("tree").and_then(Value::as_bool) != Some(true) {
            return None;
        }
        let symbol = item.data.get("symbol")?;
        Some(PickerTreeNode {
            id: symbol
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or(item.id.as_str()),
            parent_id: symbol.get("parent_id").and_then(Value::as_str),
        })
    }

    /// Computes stable Snacks-style ancestry guides once per authoritative item set.
    fn tree_prefixes(&self, items: &PickerItems) -> Option<Arc<[String]>> {
        if self.background_filter {
            return None;
        }
        if !self.tree_guides {
            return None;
        }
        if let Some(prefixes) = self.tree_prefixes.borrow().as_ref() {
            return (!prefixes.is_empty()).then(|| Arc::clone(prefixes));
        }

        let nodes = items.iter().map(Self::tree_node).collect::<Vec<_>>();
        if nodes.iter().all(Option::is_none) {
            self.tree_prefixes
                .replace(Some(Arc::<[String]>::from(Vec::<String>::new())));
            return None;
        }

        let node_indices = nodes
            .iter()
            .enumerate()
            .filter_map(|(index, node)| node.as_ref().map(|node| (node.id, index)))
            .collect::<HashMap<_, _>>();
        let mut last_siblings = HashMap::new();
        for (index, node) in nodes.iter().enumerate() {
            if let Some(node) = node {
                last_siblings.insert(node.parent_id, index);
            }
        }
        let (vertical, middle, last) = if self.icons.style == PickerIconStyle::Ascii {
            ("| ", "|-", "`-")
        } else {
            ("│ ", "├╴", "└╴")
        };

        let mut prefixes = vec![String::new(); items.len()];
        for (index, node) in nodes.iter().enumerate() {
            let Some(mut current) = node.as_ref().copied() else {
                continue;
            };
            let mut current_index = index;
            let mut segments = Vec::new();
            for depth in 0..MAX_PICKER_TREE_DEPTH {
                let is_last = last_siblings.get(&current.parent_id) == Some(&current_index);
                segments.push(if depth == 0 {
                    if is_last {
                        last
                    } else {
                        middle
                    }
                } else if is_last {
                    "  "
                } else {
                    vertical
                });
                let Some(parent_id) = current.parent_id else {
                    break;
                };
                let Some(parent_index) = node_indices.get(parent_id).copied() else {
                    break;
                };
                if parent_index == current_index {
                    break;
                }
                let Some(parent) = nodes[parent_index] else {
                    break;
                };
                current = parent;
                current_index = parent_index;
            }
            segments.reverse();
            prefixes[index] = segments.concat();
        }

        let prefixes: Arc<[String]> = prefixes.into();
        self.tree_prefixes.replace(Some(Arc::clone(&prefixes)));
        Some(prefixes)
    }

    fn visible_tree_prefix(
        prefixes: Option<&[String]>,
        index: usize,
        content_width: usize,
    ) -> &str {
        let Some(prefix) = prefixes.and_then(|prefixes| prefixes.get(index)) else {
            return "";
        };
        let available = content_width.saturating_sub(MIN_TREE_GUIDE_LABEL_WIDTH.min(content_width));
        display_width_tail(prefix, available)
    }

    fn tree_position(item: &PickerItem) -> Option<(&str, &str)> {
        if item.data.get("tree").and_then(Value::as_bool) != Some(true) {
            return None;
        }
        let (line, column) = item.detail.as_deref()?.split_once(':')?;
        (!line.is_empty()
            && !column.is_empty()
            && line.bytes().all(|digit| digit.is_ascii_digit())
            && column.bytes().all(|digit| digit.is_ascii_digit()))
        .then_some((line, column))
    }

    fn draw_item_prefix(
        &self,
        buffer: &mut RenderBuffer,
        position: (usize, usize),
        item: &PickerItem,
        tree_prefix: &str,
        row_style: &Style,
        selected: bool,
    ) {
        let (x, y) = position;
        let mut icon_x = x + ROW_PREFIX_WIDTH;
        if !tree_prefix.is_empty() {
            let semantic = self
                .color_style(&[
                    "tree.indentGuidesStroke",
                    "editorIndentGuide.background",
                    "editorIndentGuide.background1",
                ])
                .or_else(|| Some(self.theme.ui_style.muted.clone()));
            let guide_style = self.semantic_foreground(row_style, semantic, selected);
            buffer.set_text(icon_x, y, tree_prefix, &guide_style);
            icon_x += display_width(tree_prefix);
        }
        let icon = fit_display_width(self.item_icon(item), PICKER_ICON_WIDTH);
        let icon_style = self.result_icon_style(item, row_style, selected);
        buffer.set_text(icon_x, y, &icon, &icon_style);
    }

    fn result_annotation_style(&self, base: &Style, selected: bool) -> Style {
        self.semantic_foreground(base, Some(self.theme.gutter_style.clone()), selected)
    }

    fn result_content_style(&self, base: &Style, selected: bool) -> Style {
        let semantic = self
            .theme_color("peekViewResult.lineForeground")
            .map(|fg| Style {
                fg: Some(fg),
                ..Style::default()
            })
            .or_else(|| Some(self.theme.ui_style.muted.clone()));
        self.semantic_foreground(base, semantic, selected)
    }

    fn result_match_style(&self, base: &Style) -> Style {
        let themed = self
            .theme
            .find_match_highlight_style
            .as_ref()
            .or(self.theme.find_match_style.as_ref());
        self.match_style(base, themed, "peekViewResult.matchHighlightBackground")
    }

    fn match_style(&self, base: &Style, themed: Option<&Style>, role: &str) -> Style {
        Style {
            fg: themed.and_then(|style| style.fg).or(base.fg),
            bg: self
                .theme_color(role)
                .or_else(|| themed.and_then(|style| style.bg))
                .or(base.bg),
            bold: base.bold || themed.is_some_and(|style| style.bold),
            italic: base.italic || themed.is_some_and(|style| style.italic),
            underline: base.underline || themed.is_some_and(|style| style.underline),
        }
    }

    fn result_filter_match_style(&self, base: &Style) -> Style {
        let foreground = self
            .theme_color("list.highlightForeground")
            .or(self.theme.ui_style.picker_prompt.fg)
            .or(base.fg);
        let mut style = self.theme.ensure_text_contrast(&Style {
            fg: foreground,
            bg: base.bg,
            bold: base.bold,
            italic: base.italic,
            underline: base.underline,
        });
        if style.fg == base.fg {
            style.bold = true;
        }
        style
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_text_with_matches(
        &self,
        buffer: &mut RenderBuffer,
        x: usize,
        y: usize,
        text: &str,
        width: usize,
        style: &Style,
        match_style: &Style,
        matches: &[[usize; 2]],
    ) -> usize {
        if is_printable_ascii(text) {
            let visible = &text[..text.len().min(width)];
            buffer.set_printable_ascii(x, y, visible, style);
            for [start, end] in matches {
                if start >= end || *start >= visible.len() {
                    continue;
                }
                let end = (*end).min(visible.len());
                buffer.set_printable_ascii(x + *start, y, &visible[*start..end], match_style);
            }
            return visible.len();
        }

        let visible = truncate_display_width(text, width);
        buffer.set_text(x, y, &visible, style);
        let visible_width = display_width(&visible);

        for [start, end] in matches {
            if start >= end {
                continue;
            }
            let prefix = char_slice(text, /*start*/ 0, *start);
            let match_text = char_slice(text, *start, *end);
            let match_x = display_width(prefix);
            if match_x >= width {
                continue;
            }
            let match_text = truncate_display_width(match_text, width - match_x);
            buffer.set_text(x + match_x, y, &match_text, match_style);
        }

        visible_width
    }

    fn show_filter_reset(&self) -> bool {
        self.filter_reset_enabled
            && !self.badges.is_empty()
            && self.width >= RESET_FILTERS_BUTTON.len()
    }

    fn filter_reset_rect(&self, layout: PickerLayout) -> Option<ScreenRect> {
        if !self.show_filter_reset() {
            return None;
        }
        let width = RESET_FILTERS_BUTTON.len();
        Some(ScreenRect {
            x: self.x + 1 + self.width - width,
            y: layout.action_y?,
            width,
            height: 1,
        })
    }

    fn layout(&self) -> PickerLayout {
        let action_rows = usize::from(self.height >= 6);
        let action_y = (action_rows > 0).then_some(self.y + self.height.saturating_sub(1));
        let content_y = match self.input_position {
            PickerInputPosition::Top => self.y + 3,
            PickerInputPosition::Bottom => self.y + 1,
        };
        let content = PickerRect {
            x: self.x + 1,
            y: content_y,
            width: self.width,
            height: self.height.saturating_sub(3 + action_rows),
        };
        let separator_y = match self.input_position {
            PickerInputPosition::Top => self.y + 2,
            PickerInputPosition::Bottom => self.y + self.height.saturating_sub(2 + action_rows),
        };
        let query_y = match self.input_position {
            PickerInputPosition::Top => self.y + 1,
            PickerInputPosition::Bottom => self.y + self.height.saturating_sub(1 + action_rows),
        };

        let Some(preview) = self.preview_layout(content) else {
            return PickerLayout {
                results: content,
                preview: None,
                separator_y,
                query_y,
                action_y,
            };
        };

        let results = match (self.input_position, preview.divider) {
            (_, PickerDivider::Vertical { x, .. }) => PickerRect {
                x: content.x,
                y: content.y,
                width: x.saturating_sub(content.x),
                height: content.height,
            },
            (PickerInputPosition::Top, PickerDivider::Horizontal { y }) => PickerRect {
                x: content.x,
                y: content.y,
                width: content.width,
                height: y.saturating_sub(content.y),
            },
            (PickerInputPosition::Bottom, PickerDivider::Horizontal { y }) => {
                let results_y = y.saturating_add(1);
                PickerRect {
                    x: content.x,
                    y: results_y,
                    width: content.width,
                    height: content
                        .y
                        .saturating_add(content.height)
                        .saturating_sub(results_y),
                }
            }
        };

        PickerLayout {
            results,
            preview: Some(preview),
            separator_y,
            query_y,
            action_y,
        }
    }

    fn preview_layout(&self, content: PickerRect) -> Option<PickerPreviewLayout> {
        if !self.has_preview() {
            return None;
        }
        if content.width / 2 >= MIN_HORIZONTAL_PREVIEW_PANE_WIDTH
            && content.width.saturating_sub(content.width / 2) >= MIN_HORIZONTAL_PREVIEW_PANE_WIDTH
        {
            let divider_x = self.x + self.width / 2;
            let preview_x = divider_x + 1;
            return Some(PickerPreviewLayout {
                rect: PickerRect {
                    x: preview_x,
                    y: content.y,
                    width: (self.x + self.width + 1).saturating_sub(preview_x),
                    height: content.height,
                },
                divider: PickerDivider::Vertical {
                    x: divider_x,
                    y: content.y,
                    height: content.height,
                },
            });
        }

        let split_rows = content.height.saturating_sub(1);
        if split_rows == 0 {
            return Some(PickerPreviewLayout {
                rect: PickerRect {
                    x: content.x,
                    y: content.y,
                    width: content.width,
                    height: 0,
                },
                divider: PickerDivider::Horizontal { y: content.y },
            });
        }

        let results_height = split_rows.div_ceil(2);
        let preview_height = split_rows.saturating_sub(results_height);
        match self.input_position {
            PickerInputPosition::Top => {
                let divider_y = content.y + results_height;
                Some(PickerPreviewLayout {
                    rect: PickerRect {
                        x: content.x,
                        y: divider_y + 1,
                        width: content.width,
                        height: preview_height,
                    },
                    divider: PickerDivider::Horizontal { y: divider_y },
                })
            }
            PickerInputPosition::Bottom => Some(PickerPreviewLayout {
                rect: PickerRect {
                    x: content.x,
                    y: content.y,
                    width: content.width,
                    height: preview_height,
                },
                divider: PickerDivider::Horizontal {
                    y: content.y + preview_height,
                },
            }),
        }
    }

    fn sync_list_bounds(&mut self) {
        let rect = self.layout().results;
        if self.list_bounds == Some(rect) {
            return;
        }
        self.list
            .set_bounds(rect.x, rect.y, rect.width, rect.height);
        self.list_bounds = Some(rect);
    }

    fn preview_page_height(&self) -> usize {
        self.layout()
            .preview
            .map(|preview| preview.rect.height.max(1))
            .unwrap_or_else(|| self.height.saturating_sub(3).max(1))
    }

    fn draw_separator(&self, buffer: &mut RenderBuffer, y: usize) {
        let border_style = &self.theme.ui_style.popup_border;
        buffer.set_char(self.x, y, '├', border_style, &self.theme);
        buffer.set_char(self.x + self.width + 1, y, '┤', border_style, &self.theme);
        buffer.set_text(self.x + 1, y, &"─".repeat(self.width), border_style);
    }

    fn draw_preview_divider(&self, buffer: &mut RenderBuffer, divider: PickerDivider) {
        match divider {
            PickerDivider::Horizontal { y } => self.draw_separator(buffer, y),
            PickerDivider::Vertical { x, y, height } => {
                for offset in 0..height {
                    buffer.set_char(
                        x,
                        y + offset,
                        '│',
                        &self.theme.ui_style.popup_border,
                        &self.theme,
                    );
                }
            }
        }
    }

    fn prompt_status(&self) -> Option<String> {
        let command_status = self
            .selected_dynamic_item()
            .filter(|item| item.kind.as_deref() == Some("Command"))
            .map(|item| {
                let description = item
                    .data
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let total = self.dynamic_items.as_ref().map_or(0, PickerItems::len);
                let visible = self.visible_dynamic_items.len();
                if description.is_empty() {
                    format!("{visible}/{total} commands")
                } else {
                    format!("{description} · {visible}/{total} commands")
                }
            });
        let file_status = self
            .selected_dynamic_item()
            .filter(|item| item.kind.as_deref() == Some("FilePath"))
            .map(|_| {
                let total = self.dynamic_items.as_ref().map_or(0, PickerItems::len);
                let visible = self.visible_dynamic_items.len();
                format!("{visible}/{total}")
            });
        command_status
            .as_deref()
            .or(self.status.as_deref())
            .or(file_status.as_deref())
            .map(|status| {
                if let Some(since) = self.busy_since {
                    format!(
                        "{} {status}",
                        spinner_frame(since.elapsed().as_millis() as u64)
                    )
                } else {
                    status.to_string()
                }
            })
            .map(|status| truncate_display_width(&status, self.width.saturating_sub(4)))
            .map(|status| format!(" {status} "))
    }

    fn prompt_query_width(&self, status: Option<&str>) -> usize {
        let inline_status_width = status
            .filter(|_| self.status_on_query_line)
            .map_or(0, display_width);
        self.width
            .saturating_sub(2)
            .saturating_sub(inline_status_width)
    }

    /// Joins filter badges into the padded divider label, or `None` when no filter is active.
    fn badges_text(&self) -> Option<String> {
        (!self.badges.is_empty()).then(|| format!(" {} ", self.badges.join("  ")))
    }

    /// Draws as many whole badges as fit before the divider's status text.
    fn draw_badges(&self, buffer: &mut RenderBuffer, y: usize, reserved: usize) {
        let available = self.width.saturating_sub(BADGE_DIVIDER_LEAD + reserved + 1);
        let mut shown = Vec::new();
        for badge in &self.badges {
            shown.push(badge.as_str());
            if display_width(&format!(" {} ", shown.join("  "))) > available {
                shown.pop();
                break;
            }
        }
        if shown.is_empty() {
            return;
        }
        let text = format!(" {} ", shown.join("  "));
        let border = &self.theme.ui_style.popup_border;
        let accent = self
            .role_style("warning")
            .unwrap_or_else(|| self.theme.ui_style.picker_prompt.clone());
        let style = Style {
            fg: accent.fg.or(self.theme.ui_style.picker_prompt.fg),
            bg: border.bg,
            bold: true,
            ..Style::default()
        };
        buffer.set_text(self.x + 1 + BADGE_DIVIDER_LEAD, y, &text, &style);
    }

    fn draw_prompt(&self, buffer: &mut RenderBuffer, layout: PickerLayout) {
        self.draw_separator(buffer, layout.separator_y);
        let status = self.prompt_status();
        let separator_status_width = status
            .as_deref()
            .filter(|_| !self.status_on_query_line)
            .map_or(0, display_width);
        self.draw_badges(buffer, layout.separator_y, separator_status_width);
        let query_width = self.prompt_query_width(status.as_deref());
        buffer.set_text(
            self.x + 1,
            layout.query_y,
            QUERY_MARKER,
            &self.theme.ui_style.picker_prompt,
        );

        if self.search.is_empty() {
            if let Some(placeholder) = &self.placeholder {
                let placeholder = truncate_display_width(placeholder, query_width);
                buffer.set_text(
                    self.x + 3,
                    layout.query_y,
                    &placeholder,
                    &self.theme.ui_style.picker_item,
                );
            }
        } else {
            let visible_query = display_width_tail(&self.search, query_width);
            buffer.set_text(
                self.x + 3,
                layout.query_y,
                visible_query,
                &self.theme.ui_style.picker_prompt,
            );
        }

        if let Some(status) = status {
            let status_x = self.x + self.width + 1 - display_width(&status);
            buffer.set_text(
                status_x,
                if self.status_on_query_line {
                    layout.query_y
                } else {
                    layout.separator_y
                },
                &status,
                &self.theme.ui_style.picker_prompt,
            );
        }
    }

    fn draw_dynamic_items(&self, buffer: &mut RenderBuffer, rect: PickerRect) {
        let Some(items) = self.dynamic_items.as_ref() else {
            return;
        };
        let content_width = rect.width.saturating_sub(PICKER_ITEM_PREFIX_WIDTH);
        let command_columns = self.command_columns(items, content_width);
        let tree_prefixes = self.tree_prefixes(items);
        let label_first_columns = (self.item_layout == PickerItemLayout::LabelFirst)
            .then(|| self.label_first_columns(items, content_width));
        let selected = self.list.selected_index();
        let top = self.list.top_index();
        for (offset, index) in self
            .visible_dynamic_items
            .iter()
            .skip(top)
            .take(rect.height)
            .enumerate()
        {
            let item = &items[*index];
            let item_index = top + offset;
            let is_selected = selected == Some(item_index);
            let row = self.row_styles(is_selected);
            let filter_highlights = self
                .filter_highlight_action
                .as_ref()
                .filter(|_| !self.search.is_empty())
                .map(|highlight| highlight(item, &self.search));
            let derived_label_matches = filter_highlights
                .as_ref()
                .map(|highlights| highlights.label.as_slice())
                .filter(|matches| !matches.is_empty());
            let label_matches = derived_label_matches.unwrap_or(&item.matches);
            let y = rect.y + offset;
            row.paint(buffer, rect.x, y, rect.width);
            let row_style = row.text;

            let tree_prefix =
                Self::visible_tree_prefix(tree_prefixes.as_deref(), *index, content_width);
            let tree_width = display_width(tree_prefix);
            self.draw_item_prefix(
                buffer,
                (rect.x, y),
                item,
                tree_prefix,
                &row_style,
                is_selected,
            );
            let x = rect.x + PICKER_ITEM_PREFIX_WIDTH + tree_width;
            if item.kind.as_deref() == Some("Command") {
                let category = item.annotation.as_deref().unwrap_or_default().trim_end();
                if command_columns.category > 0 {
                    let annotation_style = self.result_annotation_style(&row_style, is_selected);
                    let visible = truncate_display_width(category, command_columns.category);
                    buffer.set_text(x, y, &visible, &annotation_style);
                }

                let category_gap = usize::from(command_columns.category > 0) * COMMAND_COLUMN_GAP;
                let label_x = x + command_columns.category + category_gap;
                let label_style = self.result_label_style(&row_style);
                let match_style = if derived_label_matches.is_some() {
                    self.result_filter_match_style(&label_style)
                } else {
                    self.result_match_style(&label_style)
                };
                self.draw_text_with_matches(
                    buffer,
                    label_x,
                    y,
                    &item.label,
                    command_columns.title,
                    &label_style,
                    &match_style,
                    label_matches,
                );

                let content_style = self.result_content_style(&row_style, is_selected);
                let detail_match_style = self.result_match_style(&content_style);
                let mut detail_x = label_x + command_columns.title;
                if command_columns.shortcut > 0 {
                    detail_x += COMMAND_COLUMN_GAP;
                    let shortcut = item
                        .data
                        .get("primary_shortcut")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    self.draw_text_with_matches(
                        buffer,
                        detail_x,
                        y,
                        shortcut,
                        command_columns.shortcut,
                        &content_style,
                        &detail_match_style,
                        &item.detail_matches,
                    );
                    detail_x += command_columns.shortcut;
                }
                if command_columns.colon > 0 {
                    detail_x += COMMAND_COLUMN_GAP;
                    let colon = item
                        .data
                        .get("colon")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    self.draw_text_with_matches(
                        buffer,
                        detail_x,
                        y,
                        colon,
                        command_columns.colon,
                        &content_style,
                        &detail_match_style,
                        &item.detail_matches,
                    );
                }
                continue;
            }

            if let Some(columns) = label_first_columns {
                let label_style = self.result_label_style(&row_style);
                let label_match_style = if derived_label_matches.is_some() {
                    self.result_filter_match_style(&label_style)
                } else {
                    self.result_match_style(&label_style)
                };
                self.draw_text_with_matches(
                    buffer,
                    x,
                    y,
                    &item.label,
                    columns.label.saturating_sub(tree_width),
                    &label_style,
                    &label_match_style,
                    label_matches,
                );
                let mut column_x = rect.x + PICKER_ITEM_PREFIX_WIDTH + columns.label;
                if columns.annotation > 0 {
                    column_x += INTRINSIC_COLUMN_GAP;
                    let style = self.result_annotation_style(&row_style, is_selected);
                    let matches = filter_highlights
                        .as_ref()
                        .map(|highlights| highlights.annotation.as_slice())
                        .unwrap_or_default();
                    self.draw_text_with_matches(
                        buffer,
                        column_x,
                        y,
                        item.annotation.as_deref().unwrap_or_default(),
                        columns.annotation,
                        &style,
                        &self.result_filter_match_style(&style),
                        matches,
                    );
                    column_x += columns.annotation;
                }
                if columns.detail > 0 {
                    column_x += INTRINSIC_COLUMN_GAP;
                    let style = self.result_content_style(&row_style, is_selected);
                    self.draw_text_with_matches(
                        buffer,
                        column_x,
                        y,
                        item.detail.as_deref().unwrap_or_default(),
                        columns.detail,
                        &style,
                        &self.result_match_style(&style),
                        &item.detail_matches,
                    );
                }
                if columns.position_width() > 0 {
                    if let Some((line, column)) = Self::tree_position(item) {
                        let position = format!(
                            "{line:>line_width$}:{column:>column_width$}",
                            line_width = columns.position_line,
                            column_width = columns.position_column,
                        );
                        let style = self.result_content_style(&row_style, is_selected);
                        self.draw_text_with_matches(
                            buffer,
                            rect.x + rect.width - columns.position_width(),
                            y,
                            &position,
                            columns.position_width(),
                            &style,
                            &self.result_match_style(&style),
                            &item.detail_matches,
                        );
                    }
                }
                continue;
            }

            let content_width = content_width.saturating_sub(tree_width);
            let detail_separator_width = 2;
            let min_primary_width = if item.kind.as_deref() == Some("FileMatch") {
                let max_primary_width = content_width.saturating_sub(detail_separator_width + 8);
                (content_width * 2 / 5)
                    .max(display_width(&item.label))
                    .min(max_primary_width)
            } else {
                content_width.min(8)
            };
            let max_detail_width =
                content_width.saturating_sub(min_primary_width + detail_separator_width);
            let detail_width = item
                .detail
                .as_deref()
                .filter(|detail| !detail.is_empty())
                .map(|detail| display_width(detail).min(max_detail_width))
                .unwrap_or_default();
            let separator_width = usize::from(detail_width > 0) * detail_separator_width;
            let primary_width = content_width.saturating_sub(detail_width + separator_width);
            let label_x = x;
            let right_aligned_annotation =
                item.data.get("annotation_align").and_then(Value::as_str) == Some("right");
            let full_annotation = item.annotation.as_deref().filter(|value| !value.is_empty());
            let compact_annotation = item
                .data
                .get("compact_annotation")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty());
            let annotation_right_margin = item
                .data
                .get("annotation_right_margin")
                .and_then(Value::as_u64)
                .and_then(|margin| usize::try_from(margin).ok())
                .unwrap_or_default()
                .min(primary_width);
            let desired_label_width = display_width(&item.label).min(primary_width);
            let annotation_capacity = primary_width.saturating_sub(
                desired_label_width + INTRINSIC_COLUMN_GAP + annotation_right_margin,
            );
            let (annotation, using_compact_annotation) = if right_aligned_annotation {
                match full_annotation {
                    Some(annotation) if display_width(annotation) <= annotation_capacity => {
                        (Some(annotation), false)
                    }
                    Some(annotation) => (
                        compact_annotation.or(Some(annotation)),
                        compact_annotation.is_some(),
                    ),
                    None => (None, false),
                }
            } else {
                (full_annotation, false)
            };
            let annotation_width = annotation
                .filter(|_| right_aligned_annotation)
                .map_or(0, |annotation| {
                    display_width(annotation).min(annotation_capacity)
                });
            let annotation_gap = usize::from(annotation_width > 0) * INTRINSIC_COLUMN_GAP;
            let label_available = if annotation_width > 0 {
                primary_width
                    .saturating_sub(annotation_width + annotation_gap + annotation_right_margin)
            } else {
                primary_width
            };
            let label_width = display_width(&item.label).min(label_available);
            let label_style = self.result_label_style(&row_style);
            let match_style = if derived_label_matches.is_some() {
                self.result_filter_match_style(&label_style)
            } else {
                self.result_match_style(&label_style)
            };
            let used = self.draw_text_with_matches(
                buffer,
                label_x,
                y,
                &item.label,
                label_width,
                &label_style,
                &match_style,
                label_matches,
            );
            let annotation_remaining = primary_width.saturating_sub(used);

            if let Some(annotation) = annotation {
                if right_aligned_annotation && annotation_width > 0 {
                    let annotation_style = self.result_annotation_style(&row_style, is_selected);
                    let annotation_match_style = self.result_filter_match_style(&annotation_style);
                    let annotation_matches = if using_compact_annotation {
                        &[]
                    } else {
                        filter_highlights
                            .as_ref()
                            .map(|highlights| highlights.annotation.as_slice())
                            .unwrap_or_default()
                    };
                    self.draw_text_with_matches(
                        buffer,
                        label_x
                            + primary_width
                                .saturating_sub(annotation_width + annotation_right_margin),
                        y,
                        annotation,
                        annotation_width,
                        &annotation_style,
                        &annotation_match_style,
                        annotation_matches,
                    );
                } else if annotation_remaining > 1 {
                    let annotation_style = self.result_annotation_style(&row_style, is_selected);
                    let annotation_match_style = self.result_filter_match_style(&annotation_style);
                    let annotation_matches = filter_highlights
                        .as_ref()
                        .map(|highlights| highlights.annotation.as_slice())
                        .unwrap_or_default();
                    self.draw_text_with_matches(
                        buffer,
                        label_x + used + 1,
                        y,
                        annotation,
                        annotation_remaining.saturating_sub(1),
                        &annotation_style,
                        &annotation_match_style,
                        annotation_matches,
                    );
                }
            }

            if let Some(detail) = item.detail.as_deref().filter(|value| !value.is_empty()) {
                let detail_x = x + primary_width + separator_width;

                let content_style = self.result_content_style(&row_style, is_selected);
                let match_style = self.result_match_style(&content_style);
                self.draw_text_with_matches(
                    buffer,
                    detail_x,
                    y,
                    detail,
                    detail_width,
                    &content_style,
                    &match_style,
                    &item.detail_matches,
                );
            }
        }
    }

    /// Use every filtered row, not just the current page, so scrolling does not
    /// move the columns. Labels take priority over annotations and descriptions;
    /// document-symbol positions occupy a stable right-aligned numeric gutter.
    fn label_first_columns(&self, items: &PickerItems, content_width: usize) -> LabelFirstColumns {
        let reserved = self.reserved_annotation_width;
        if reserved > 0 && content_width > reserved + INTRINSIC_COLUMN_GAP {
            return LabelFirstColumns {
                label: content_width - reserved - INTRINSIC_COLUMN_GAP,
                annotation: reserved,
                ..Default::default()
            };
        }
        let mut columns = self.label_first_column_widths.get().unwrap_or_else(|| {
            let mut columns = LabelFirstColumns::default();
            let tree_prefixes = self.tree_prefixes(items);
            for index in self
                .visible_dynamic_items
                .iter()
                .take(if self.background_filter {
                    256
                } else {
                    usize::MAX
                })
            {
                let item = &items[*index];
                let tree_width = tree_prefixes
                    .as_ref()
                    .and_then(|prefixes| prefixes.get(*index))
                    .map_or(0, |prefix| display_width(prefix));
                columns.label = columns
                    .label
                    .max(display_width(&item.label).saturating_add(tree_width));
                columns.annotation = columns
                    .annotation
                    .max(item.annotation.as_deref().map_or(0, display_width));
                if let Some((line, column)) = Self::tree_position(item) {
                    columns.position_line = columns.position_line.max(line.len());
                    columns.position_column = columns.position_column.max(column.len());
                } else {
                    columns.detail = columns
                        .detail
                        .max(item.detail.as_deref().map_or(0, display_width));
                }
            }
            self.label_first_column_widths.set(Some(columns));
            columns
        });
        columns.label = columns.label.min(content_width);
        let mut remaining = content_width.saturating_sub(columns.label);
        let position_width = columns.position_width();
        if position_width > 0 {
            if position_width + INTRINSIC_COLUMN_GAP <= remaining {
                remaining -= position_width + INTRINSIC_COLUMN_GAP;
            } else {
                columns.position_line = 0;
                columns.position_column = 0;
            }
        }
        if columns.annotation > 0 && columns.annotation + INTRINSIC_COLUMN_GAP <= remaining {
            remaining -= columns.annotation + INTRINSIC_COLUMN_GAP;
        } else {
            columns.annotation = 0;
        }
        let available_detail = remaining.saturating_sub(INTRINSIC_COLUMN_GAP);
        if available_detail < columns.detail.min(8) {
            columns.detail = 0;
        } else {
            columns.detail = columns.detail.min(available_detail);
        }
        columns
    }

    fn command_columns(&self, items: &PickerItems, content_width: usize) -> CommandColumns {
        // File indexes contain only FilePath rows. Do not scan a million rows
        // on the UI thread looking for command metadata that cannot be present.
        if self.background_filter {
            return CommandColumns::default();
        }
        let mut columns = self.command_column_widths.get().unwrap_or_else(|| {
            let mut columns = CommandColumns::default();
            for item in self
                .visible_dynamic_items
                .iter()
                .filter_map(|index| items.get(*index))
                .filter(|item| item.kind.as_deref() == Some("Command"))
            {
                let category = item.annotation.as_deref().unwrap_or_default().trim_end();
                let shortcut = item
                    .data
                    .get("primary_shortcut")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let colon = item
                    .data
                    .get("colon")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                columns.category = columns.category.max(display_width(category));
                columns.title = columns.title.max(display_width(&item.label));
                columns.shortcut = columns.shortcut.max(display_width(shortcut));
                columns.colon = columns.colon.max(display_width(colon));
            }
            self.command_column_widths.set(Some(columns));
            columns
        });

        let category_gap = usize::from(columns.category > 0) * COMMAND_COLUMN_GAP;
        let primary_width = columns.category + category_gap + columns.title;
        if primary_width > content_width {
            let remaining = content_width.saturating_sub(columns.title);
            columns.category = if remaining > COMMAND_COLUMN_GAP {
                columns.category.min(remaining - COMMAND_COLUMN_GAP)
            } else {
                0
            };
        }

        let category_gap = usize::from(columns.category > 0) * COMMAND_COLUMN_GAP;
        columns.title = columns
            .title
            .min(content_width.saturating_sub(columns.category + category_gap));
        let mut remaining =
            content_width.saturating_sub(columns.category + category_gap + columns.title);
        let has_shortcut = columns.shortcut > 0;
        if columns.shortcut > 0 {
            let required = COMMAND_COLUMN_GAP + columns.shortcut;
            if required <= remaining {
                remaining -= required;
            } else {
                columns.shortcut = 0;
            }
        }
        if columns.colon > 0 {
            let required = COMMAND_COLUMN_GAP + columns.colon;
            if required > remaining || (has_shortcut && columns.shortcut == 0) {
                columns.colon = 0;
            }
        }
        columns
    }

    fn draw_plain_items(&self, buffer: &mut RenderBuffer, rect: PickerRect) {
        let selected = self.list.selected_index();
        let top = self.list.top_index();
        let x = rect.x + 2;
        let content_width = rect.width.saturating_sub(2);

        for (offset, item) in self
            .list
            .items()
            .iter()
            .skip(top)
            .take(rect.height)
            .enumerate()
        {
            let item_index = top + offset;
            let y = rect.y + offset;
            let is_selected = selected == Some(item_index);
            let row = self.row_styles(is_selected);
            row.paint(buffer, rect.x, y, rect.width);
            let visible = fit_display_width(item, content_width);
            buffer.set_text(x, y, &visible, &row.text);
        }
    }

    fn draw_preview(
        &self,
        buffer: &mut RenderBuffer,
        preview: &PickerPreview,
        layout: PickerPreviewLayout,
    ) -> anyhow::Result<()> {
        self.draw_preview_divider(buffer, layout.divider);
        let preview_x = layout.rect.x;
        let preview_width = layout.rect.width;
        let preview_height = layout.rect.height;
        if preview_width == 0 || preview_height == 0 {
            return Ok(());
        }

        for offset in 0..preview_height {
            buffer.fill_ascii_spaces(
                preview_x,
                layout.rect.y + offset,
                preview_width,
                &self.theme.ui_style.picker_item,
            );
        }

        let wrapped;
        let location_preview;
        let (text, focus_line, byte_matches, cached_line_starts, window_first_line, language) =
            match preview {
                PickerPreview::Text {
                    text,
                    language: None,
                } if self.wrap_preview => {
                    wrapped = super::wrap_text(text, preview_width).rows.join("\n");
                    (wrapped.as_str(), None, &[][..], None, None, None)
                }
                PickerPreview::Text { text, .. } => {
                    (text.as_str(), None, &[][..], None, None, None)
                }
                PickerPreview::Location {
                    path,
                    line,
                    matches,
                    ..
                } => {
                    location_preview =
                        self.location_preview(path, *line, self.preview_scroll, preview_height);
                    (
                        location_preview.text.as_ref(),
                        *line,
                        matches.as_slice(),
                        Some(location_preview.line_starts.as_slice()),
                        (!location_preview.complete).then_some(location_preview.first_line),
                        location_preview.language.as_deref(),
                    )
                }
            };
        let line_count = cached_line_starts.map_or_else(|| text.lines().count(), <[usize]>::len);
        let centered_start = focus_line
            .unwrap_or_default()
            .saturating_sub(preview_height / 2)
            .min(line_count.saturating_sub(preview_height));
        let max_start = line_count.saturating_sub(preview_height);
        let start = if window_first_line.is_some() {
            0
        } else {
            centered_start
                .saturating_add_signed(self.preview_scroll)
                .min(max_start)
        };
        self.preview_scroll_range
            .set(if window_first_line.is_some() {
                // A partly read file has no known end, so only its start is a bound.
                let centered = focus_line
                    .unwrap_or_default()
                    .saturating_sub(preview_height / 2);
                (-(centered as isize), isize::MAX)
            } else {
                let centered = centered_start as isize;
                (-centered, max_start as isize - centered)
            });
        let lines = cached_line_starts.map_or_else(
            || preview_lines(text, start, preview_height),
            |line_starts| preview_lines_with_starts(text, line_starts, start, preview_height),
        );
        let highlight_spans = self.preview_highlight_spans(preview, text, &lines, language);
        for (offset, line) in lines.iter().enumerate() {
            let line_index = window_first_line.unwrap_or_default() + start + offset;
            let focused = focus_line == Some(line_index);
            let mut line_style = self.theme.ui_style.picker_item.clone();
            if focused {
                let selection = Style {
                    bg: self
                        .theme
                        .line_highlight_style
                        .as_ref()
                        .and_then(|style| style.bg)
                        .or(self.theme.ui_style.picker_selected_item.bg),
                    ..self.theme.ui_style.picker_selected_item.clone()
                };
                line_style = self.theme.selected_style(
                    &line_style,
                    &selection,
                    SelectionForegroundPriority::Selection,
                );
            }
            let y = layout.rect.y + offset;
            if is_printable_ascii(line.text) {
                if focused {
                    buffer.fill_ascii_spaces(preview_x, y, preview_width, &line_style);
                }
                let visible = &line.text[..line.text.len().min(preview_width)];
                buffer.set_printable_ascii(preview_x, y, visible, &line_style);
            } else {
                let visible = fit_display_width(line.text, preview_width);
                buffer.set_text(preview_x, y, &visible, &line_style);
            }
            self.draw_preview_syntax(
                buffer,
                preview_x,
                y,
                preview_width,
                line,
                &line_style,
                &highlight_spans,
                focused,
            );

            if focused {
                let match_style = self.preview_match_style(&line_style);
                let char_matches = byte_matches
                    .iter()
                    .map(|[start, end]| {
                        [
                            byte_to_char(line.text, floor_char_boundary(line.text, *start)),
                            byte_to_char(line.text, floor_char_boundary(line.text, *end)),
                        ]
                    })
                    .collect::<Vec<_>>();
                self.draw_preview_match_overlays(
                    buffer,
                    preview_x,
                    y,
                    line.text,
                    preview_width,
                    &match_style,
                    &char_matches,
                );
            }
        }
        Ok(())
    }

    fn location_preview(
        &self,
        path: &str,
        focus_line: Option<usize>,
        preview_scroll: isize,
        preview_height: usize,
    ) -> Arc<CachedLocationPreview> {
        let override_contents = self.location_preview_overrides.get(path);
        let metadata = (override_contents.is_none() && may_preview(path))
            .then(|| std::fs::metadata(path).ok())
            .flatten();
        let modified = metadata
            .as_ref()
            .and_then(|metadata| metadata.modified().ok());
        let len = override_contents.map_or_else(
            || metadata.as_ref().map_or(0, std::fs::Metadata::len),
            |contents| u64::try_from(contents.len_bytes()).unwrap_or(u64::MAX),
        );
        let requested_start = location_preview_start(
            focus_line,
            preview_scroll,
            preview_height,
            override_contents.map(rope_preview_line_count),
        );
        let mut cache = self.preview_text_cache.borrow_mut();
        let cached_index = cache.iter().position(|cached| {
            cached.path == path
                && cached.modified == modified
                && cached.len == len
                && (cached.complete
                    || (cached.requested_start == requested_start
                        && cached.requested_height == preview_height))
        });
        if let Some(cached) = cached_index.and_then(|index| cache.remove(index)) {
            let result = Arc::clone(&cached);
            cache.push_front(cached);
            return result;
        }

        let complete = len <= MAX_COMPLETE_LOCATION_PREVIEW_BYTES;
        let checkpoint = override_contents.is_none().then(|| {
            cache
                .iter()
                .filter(|cached| {
                    modified.is_some()
                        && cached.path == path
                        && cached.modified == modified
                        && cached.len == len
                        && cached.first_line <= requested_start
                        && (cached.first_line == 0 || cached.source_offset > 0)
                })
                .max_by_key(|cached| cached.first_line)
                .map(|cached| (cached.first_line, cached.source_offset))
        });
        let (text, first_line, source_offset) = override_contents.map_or_else(
            || {
                read_location_preview(
                    path,
                    complete,
                    focus_line,
                    preview_scroll,
                    preview_height,
                    checkpoint.flatten(),
                )
                .unwrap_or_else(|error| {
                    (
                        format!("Unable to preview {path}: {error}"),
                        requested_start,
                        0,
                    )
                })
            },
            |contents| {
                read_rope_location_preview(
                    contents,
                    complete,
                    focus_line,
                    preview_scroll,
                    preview_height,
                )
            },
        );
        let text = Arc::<str>::from(text);
        let line_starts = preview_line_starts(&text);
        // Detect once per cached document, never from the currently visible
        // rows. Large in-memory documents already have a cheap rope snapshot.
        let language = if let Some(previous) = cache
            .iter()
            .find(|c| c.path == path && c.modified == modified && c.len == len)
        {
            previous.language.clone()
        } else if let Some(contents) = override_contents {
            self.preview_highlighter.language_for_location(
                path,
                contents.slice(..),
                red_filetype::Input::Foreground,
            )
        } else if complete {
            self.preview_highlighter.language_for_location(
                path,
                text.as_ref().into(),
                red_filetype::Input::Complete,
            )
        } else {
            // The window may begin thousands of lines into a file. Only a
            // bounded prefix, read from line one, is valid for detection.
            let mut header = Vec::new();
            if let Ok(file) = open_location_preview(path) {
                let _ = file.take(16 * 1024).read_to_end(&mut header);
            }
            let prefix = String::from_utf8_lossy(&header);
            self.preview_highlighter.language_for_location(
                path,
                prefix.as_ref().into(),
                red_filetype::Input::Prefix,
            )
        };
        let preview = Arc::new(CachedLocationPreview {
            path: path.to_string(),
            language,
            modified,
            len,
            text,
            line_starts,
            first_line,
            source_offset,
            requested_start,
            requested_height: preview_height,
            complete,
        });
        if override_contents.is_some() || metadata.is_some() {
            cache.retain(|cached| {
                cached.path != path || (cached.modified == modified && cached.len == len)
            });
            cache.push_front(Arc::clone(&preview));
            cache.truncate(LOCATION_PREVIEW_CACHE_CAPACITY);
        }
        preview
    }

    fn preview_highlight_spans(
        &self,
        preview: &PickerPreview,
        text: &str,
        lines: &[PreviewLine<'_>],
        location_language: Option<&str>,
    ) -> Arc<[HighlightSpan]> {
        let Some(first) = lines.first() else {
            return Arc::from([]);
        };
        let Some(last) = lines.last() else {
            return Arc::from([]);
        };
        let start = first.start;
        let end = floor_char_boundary(
            text,
            last.end
                .min(start.saturating_add(MAX_PREVIEW_HIGHLIGHT_BYTES)),
        );
        if start >= end {
            return Arc::from([]);
        }

        let language = match preview {
            PickerPreview::Text { language, .. } => language.as_deref().and_then(|name| {
                self.preview_highlighter
                    .registry
                    .id_for_injection_name(name)
            }),
            PickerPreview::Location { .. } => location_language,
        };
        let Some(language) = language else {
            return Arc::from([]);
        };
        // A tmux string or comment can continue from above the visible rows.
        let start = if language == "tmux" && end <= MAX_PREVIEW_HIGHLIGHT_BYTES {
            0
        } else {
            start
        };
        let source = &text[start..end];
        if let Some(cached) = self.preview_highlight_cache.borrow().as_ref() {
            if cached.language == language
                && cached.source_start == start
                && cached.source == source
            {
                return Arc::clone(&cached.spans);
            }
        }

        let mut spans = self.preview_highlighter.highlight(language, source);
        for span in &mut spans {
            span.start += start;
            span.end += start;
        }
        let spans: Arc<[HighlightSpan]> = Arc::from(spans);
        if spans.len() <= MAX_CACHED_PREVIEW_HIGHLIGHT_SPANS {
            *self.preview_highlight_cache.borrow_mut() = Some(CachedPreviewHighlights {
                language: language.to_owned(),
                source: source.to_string(),
                source_start: start,
                spans: Arc::clone(&spans),
            });
        }
        spans
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_preview_syntax(
        &self,
        buffer: &mut RenderBuffer,
        x: usize,
        y: usize,
        width: usize,
        line: &PreviewLine<'_>,
        line_style: &Style,
        spans: &[HighlightSpan],
        selected: bool,
    ) {
        if spans.is_empty() || line.text.is_empty() {
            return;
        }

        let ascii = is_printable_ascii(line.text);
        let visible_end = if ascii {
            line.text.len().min(width)
        } else {
            truncate_display_width(line.text, width).len()
        };
        for span in spans
            .iter()
            .filter(|span| span.end > line.start && span.start < line.end)
        {
            let start = span.start.saturating_sub(line.start).min(visible_end);
            let end = span
                .end
                .saturating_sub(line.start)
                .min(line.text.len())
                .min(visible_end);
            if start >= end {
                continue;
            }

            let start = floor_char_boundary(line.text, start);
            let end = floor_char_boundary(line.text, end);
            if start >= end {
                continue;
            }

            let segment_x = if ascii {
                start
            } else {
                display_width(&line.text[..start])
            };
            if segment_x >= width {
                continue;
            }
            let mut style = merge_preview_style(line_style, &span.style);
            if selected {
                style = self.theme.ensure_text_contrast(&style);
            }
            if ascii {
                buffer.set_printable_ascii(x + segment_x, y, &line.text[start..end], &style);
            } else {
                let segment = truncate_display_width(&line.text[start..end], width - segment_x);
                buffer.set_text(x + segment_x, y, &segment, &style);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_preview_match_overlays(
        &self,
        buffer: &mut RenderBuffer,
        x: usize,
        y: usize,
        text: &str,
        width: usize,
        match_style: &Style,
        matches: &[[usize; 2]],
    ) {
        for [start, end] in matches {
            if start >= end {
                continue;
            }
            let prefix = char_slice(text, /*start*/ 0, *start);
            let match_text = char_slice(text, *start, *end);
            let match_x = display_width(prefix);
            if match_x >= width {
                continue;
            }
            let match_text = truncate_display_width(match_text, width - match_x);
            buffer.set_text(x + match_x, y, &match_text, match_style);
        }
    }

    fn preview_match_style(&self, base: &Style) -> Style {
        let themed = self
            .theme
            .find_match_style
            .as_ref()
            .or(self.theme.find_match_highlight_style.as_ref());
        self.match_style(base, themed, "peekViewEditor.matchHighlightBackground")
    }
}

fn symbol_kind_scope(kind: &str) -> Option<&'static str> {
    match kind {
        "Array" | "Object" => Some("variable.other"),
        "Boolean" | "Null" | "Number" | "String" => Some("constant.language"),
        "Class" => Some("entity.name.type.class"),
        "Constructor" => Some("entity.name.function.constructor"),
        "Enum" | "EnumMember" => Some("entity.name.type.enum"),
        "Event" => Some("entity.name.function"),
        "Field" | "Property" => Some("variable.other.member"),
        "File" | "Folder" => Some("string.other.link"),
        "Function" => Some("entity.name.function"),
        "Interface" | "Trait" => Some("entity.name.type.interface"),
        "Key" => Some("support.type.property-name"),
        "Keyword" => Some("keyword"),
        "Method" => Some("entity.name.function.member"),
        "Module" | "Namespace" | "Package" => Some("entity.name.namespace"),
        "Operator" => Some("keyword.operator"),
        "Reference" => Some("variable.other"),
        "Snippet" | "Text" => Some("string"),
        "Struct" => Some("entity.name.type.struct"),
        "Constant" => Some("variable.other.constant"),
        "Unit" | "Value" => Some("constant.other"),
        "Variable" => Some("variable.other"),
        "TypeParameter" => Some("entity.name.type.parameter"),
        _ => None,
    }
}

pub(crate) fn picker_kind_icon(kind: &str, style: PickerIconStyle) -> &'static str {
    match style {
        PickerIconStyle::Unicode => unicode_picker_kind_icon(kind),
        PickerIconStyle::NerdFont => nerd_font_picker_kind_icon(kind),
        PickerIconStyle::Ascii => ascii_picker_kind_icon(kind),
        PickerIconStyle::None => "",
    }
}

fn item_file_path(item: &PickerItem) -> Option<&str> {
    match item.kind.as_deref()? {
        "FilePath" => Some(
            item.data
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or(&item.id),
        ),
        "FileMatch" => item
            .data
            .get("location")
            .and_then(|location| location.get("path"))
            .and_then(Value::as_str)
            .or(match item.preview.as_ref() {
                Some(PickerPreview::Location { path, .. }) => Some(path.as_str()),
                _ => None,
            }),
        _ => None,
    }
}

pub(crate) fn picker_file_icon(path: &str, style: PickerIconStyle) -> &'static str {
    let extension = picker_file_extension(path);
    match style {
        PickerIconStyle::Unicode => match extension {
            "c" | "h" => "Ⓒ",
            "cpp" | "cc" | "cxx" | "hpp" => "C+",
            "css" | "scss" | "sass" => "♯",
            "fish" | "sh" | "zsh" => "$",
            "html" | "htm" | "xml" => "<>",
            "js" | "cjs" | "mjs" => "JS",
            "json" | "jsonc" => "{}",
            "lua" => "☾",
            "md" | "markdown" | "mdx" => "M↓",
            "py" => "Py",
            "rs" => "ⓡ",
            "toml" => "ⓣ",
            "ts" => "TS",
            "tsx" | "jsx" => "TX",
            "yaml" | "yml" => "Y",
            "lock" => "▣",
            _ => "▤",
        },
        PickerIconStyle::NerdFont => picker_file_devicon(path).0,
        PickerIconStyle::Ascii => match extension {
            "c" | "h" => "C",
            "cpp" | "cc" | "cxx" | "hpp" => "C+",
            "css" | "scss" | "sass" => "#",
            "fish" | "sh" | "zsh" => "$",
            "html" | "htm" | "xml" => "<>",
            "js" | "cjs" | "mjs" => "JS",
            "json" | "jsonc" => "{}",
            "lua" => "L",
            "md" | "markdown" | "mdx" => "MD",
            "py" => "Py",
            "rs" => "Rs",
            "toml" => "T",
            "ts" => "TS",
            "tsx" | "jsx" => "TX",
            "yaml" | "yml" => "Y",
            "lock" => "L",
            _ => "F",
        },
        PickerIconStyle::None => "",
    }
}

pub(crate) fn picker_file_icon_color(path: &str) -> Option<Color> {
    picker_file_devicon(path)
        .1
        .map(|(r, g, b)| Color::Rgb { r, g, b })
}

/// The filename-first, extension-second subset of nvim-web-devicons used by
/// Red's common picker file types. Unknown files use Snacks' generic fallback.
fn picker_file_devicon(path: &str) -> (&'static str, Option<(u8, u8, u8)>) {
    let filename = picker_file_name(path);
    let filename_icon = if matches_ignore_ascii_case(filename, &["readme", "readme.md"]) {
        Some(("󰂺", (237, 237, 237)))
    } else if matches_ignore_ascii_case(filename, &["license", "license.md", "unlicense"]) {
        Some(("", (208, 191, 65)))
    } else if matches_ignore_ascii_case(filename, &["copying", "copying.lesser"]) {
        Some(("", (203, 203, 65)))
    } else if matches_ignore_ascii_case(filename, &[".gitignore", ".gitattributes"]) {
        Some(("", (245, 77, 39)))
    } else if filename.eq_ignore_ascii_case("dockerfile") {
        Some(("󰡨", (69, 142, 230)))
    } else if matches_ignore_ascii_case(filename, &["makefile", "gnumakefile"]) {
        Some(("", (109, 128, 134)))
    } else if filename.eq_ignore_ascii_case("package.json") {
        Some(("", (232, 39, 75)))
    } else if filename.eq_ignore_ascii_case("tsconfig.json") {
        Some(("", (81, 154, 186)))
    } else if matches_ignore_ascii_case(filename, &["go.mod", "go.sum"]) {
        Some(("", (0, 173, 216)))
    } else if filename.eq_ignore_ascii_case("gemfile") {
        Some(("", (112, 21, 22)))
    } else if filename.eq_ignore_ascii_case("justfile") {
        Some(("", (109, 128, 134)))
    } else {
        None
    };
    if let Some((icon, color)) = filename_icon {
        return (icon, Some(color));
    }

    let (icon, color) = match picker_file_extension(path) {
        "c" => ("", (89, 158, 255)),
        "h" | "hpp" => ("", (160, 116, 196)),
        "cc" => ("", (243, 75, 125)),
        "cpp" | "cxx" => ("", (81, 154, 186)),
        "conf" | "ini" => ("", (109, 128, 134)),
        "cs" => ("󰌛", (89, 103, 6)),
        "css" => ("", (102, 51, 153)),
        "sass" | "scss" => ("", (245, 83, 133)),
        "erl" | "hrl" => ("", (184, 57, 152)),
        "ex" | "exs" => ("", (160, 116, 196)),
        "env" => ("", (250, 247, 67)),
        "fish" | "sh" => ("", (77, 90, 94)),
        "zsh" => ("", (137, 224, 81)),
        "fs" | "fsx" => ("", (81, 154, 186)),
        "gif" | "jpeg" | "jpg" | "png" | "webp" => ("", (160, 116, 196)),
        "go" => ("", (0, 173, 216)),
        "gql" | "graphql" => ("", (229, 53, 171)),
        "htm" => ("", (227, 76, 38)),
        "html" => ("", (228, 77, 38)),
        "java" => ("", (204, 62, 68)),
        "js" | "cjs" => ("", (203, 203, 65)),
        "mjs" => ("", (241, 224, 90)),
        "json" | "jsonc" => ("", (203, 203, 65)),
        "jsx" => ("", (32, 194, 227)),
        "kt" | "kts" => ("", (127, 82, 255)),
        "lock" => ("", (187, 187, 187)),
        "log" => ("󰌱", (221, 221, 221)),
        "lua" => ("", (81, 160, 207)),
        "markdown" => ("", (221, 221, 221)),
        "md" => ("", (221, 221, 221)),
        "mdx" => ("", (81, 154, 186)),
        "pdf" => ("", (179, 11, 0)),
        "php" => ("", (160, 116, 196)),
        "py" => ("", (255, 188, 3)),
        "rb" => ("", (112, 21, 22)),
        "rs" => ("", (222, 165, 132)),
        "sql" => ("", (218, 216, 216)),
        "svelte" => ("", (255, 62, 0)),
        "swift" => ("", (227, 121, 51)),
        "toml" => ("", (156, 66, 33)),
        "ts" => ("", (81, 154, 186)),
        "tsx" => ("", (19, 84, 191)),
        "txt" => ("󰈙", (137, 224, 81)),
        "vue" => ("", (141, 193, 73)),
        "xml" => ("󰗀", (227, 121, 51)),
        "yaml" | "yml" => ("", (215, 0, 0)),
        "zig" => ("", (246, 154, 27)),
        _ => return ("󰈔", None),
    };
    (icon, Some(color))
}

fn picker_file_extension(path: &str) -> &str {
    let file = picker_file_name(path);
    file.rsplit_once('.')
        .map(|(_, extension)| extension)
        .unwrap_or_default()
}

fn picker_file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn matches_ignore_ascii_case(value: &str, candidates: &[&str]) -> bool {
    candidates
        .iter()
        .any(|candidate| value.eq_ignore_ascii_case(candidate))
}

fn unicode_picker_kind_icon(kind: &str) -> &'static str {
    match kind {
        "Array" => "[]",
        "Boolean" => "◐",
        "Class" => "○",
        "Color" => "◉",
        "Constant" => "π",
        "Constructor" => "◇",
        "Enum" => "ℰ",
        "EnumMember" => "ℯ",
        "Event" => "↯",
        "Field" => "◆",
        "File" | "FilePath" | "FileMatch" => "▤",
        "Folder" => "▸",
        "Function" => "λ",
        "Interface" | "Trait" => "◌",
        "Key" => "⌁",
        "Keyword" => "κ",
        "Method" => "ƒ",
        "Module" => "□",
        "Namespace" => "§",
        "Null" | "Unit" => "∅",
        "Number" => "#",
        "Object" => "◈",
        "Operator" => "±",
        "Package" | "Struct" => "▦",
        "Property" => "◇",
        "Reference" => "→",
        "Snippet" => "✂",
        "String" => "″",
        "Text" => "≡",
        "TypeParameter" => "𝑇",
        "Value" => "=",
        "Variable" => "𝑥",
        "Buffer" => "▣",
        "Command" => "⌘",
        "CommandAgent" => "✦",
        "CommandBuffer" => "▣",
        "CommandDebug" => "⚙",
        "CommandEdit" => "✎",
        "CommandEditor" => "⌘",
        "CommandExtensions" => "▦",
        "CommandFile" => "▤",
        "CommandGit" => "⑂",
        "CommandLsp" => "λ",
        "CommandPanel" => "▥",
        "CommandSearch" => "⌕",
        "CommandView" => "◉",
        "CommandWindow" => "□",
        "Theme" => "◐",
        "Match" | "Search" => "⌕",
        "CodeAction" | "Action" => "◇",
        "Preferred" | "Proceed" | "Success" | "Added" | "Created" | "Staged" => "✓",
        "Warning" | "Warn" | "Modified" | "Permission" | "Amend" => "⚠",
        "Error" | "Failed" | "Deleted" | "Conflict" | "Destructive" => "✗",
        "Info" => "ℹ",
        "Hint" => "◆",
        "Diagnostic" => "●",
        "Cancel" | "Close" => "×",
        "GitCommit" => "●",
        "GitBranch" => "⌁",
        "GitTag" => "◆",
        "GitStash" => "≡",
        "GitRemote" => "↗",
        "GitWorktree" => "▦",
        "Unknown" => "?",
        _ => "",
    }
}

fn nerd_font_picker_kind_icon(kind: &str) -> &'static str {
    match kind {
        "Array" => "",
        "Boolean" => "󰨙",
        "Class" => "",
        "Color" => "",
        "Constant" => "󰏿",
        "Constructor" => "",
        "Enum" | "EnumMember" => "",
        "Event" => "",
        "Field" | "Property" => "",
        "File" | "FilePath" | "FileMatch" => "",
        "Folder" => "",
        "Function" | "Method" => "󰊕",
        "Interface" => "",
        "Key" | "Text" | "Value" => "",
        "Keyword" => "",
        "Module" | "Package" => "",
        "Namespace" => "󰦮",
        "Null" => "",
        "Number" => "󰎠",
        "Object" => "",
        "Operator" => "",
        "Reference" => "",
        "Snippet" => "󱄽",
        "String" => "",
        "Struct" => "󰆼",
        "TypeParameter" => "",
        "Unit" => "",
        "Variable" => "󰀫",
        "Buffer" => "󰓩",
        "Command" => "",
        "CommandAgent" => "󰚩",
        "CommandBuffer" => "󰓩",
        "CommandDebug" => "",
        "CommandEdit" => "",
        "CommandEditor" => "",
        "CommandExtensions" => "",
        "CommandFile" => "",
        "CommandGit" => "",
        "CommandLsp" => "",
        "CommandPanel" => "",
        "CommandSearch" => "",
        "CommandView" => "",
        "CommandWindow" => "",
        "Theme" => "",
        "Match" | "Search" => "",
        "CodeAction" | "Action" => "",
        "Preferred" | "Proceed" | "Success" | "Added" | "Created" | "Staged" => "",
        "Warning" | "Warn" | "Modified" | "Permission" | "Amend" => "",
        "Error" | "Failed" | "Deleted" | "Conflict" | "Destructive" => "",
        "Info" => "",
        "Hint" => "",
        "Diagnostic" => "",
        "Cancel" | "Close" => "󰅖",
        "GitCommit" => "",
        "GitBranch" => "",
        "GitTag" => "",
        "GitStash" => "",
        "GitRemote" => "",
        "GitWorktree" => "",
        "Trait" => "",
        "Unknown" => "",
        _ => "",
    }
}

fn ascii_picker_kind_icon(kind: &str) -> &'static str {
    match kind {
        "File" | "FilePath" | "FileMatch" => "F",
        "Folder" => "D",
        "Buffer" => "B",
        "Command" => ">",
        "CommandAgent" => "A",
        "CommandBuffer" => "B",
        "CommandDebug" => "D",
        "CommandEdit" => "E",
        "CommandEditor" => ":",
        "CommandExtensions" => "X",
        "CommandFile" => "F",
        "CommandGit" => "G",
        "CommandLsp" => "L",
        "CommandPanel" => "P",
        "CommandSearch" => "/",
        "CommandView" => "V",
        "CommandWindow" => "W",
        "Theme" => "T",
        "Match" | "Search" => "/",
        "Reference" => "->",
        "Function" | "Method" => "fn",
        "Class" => "C",
        "Interface" | "Trait" => "I",
        "Struct" => "S",
        "Enum" | "EnumMember" => "E",
        "Module" | "Namespace" | "Package" => "M",
        "Variable" | "Field" | "Property" => "v",
        "Constant" => "c",
        "TypeParameter" => "T",
        "CodeAction" | "Action" => "*",
        "Preferred" | "Proceed" | "Success" | "Added" | "Created" | "Staged" => "+",
        "Warning" | "Warn" | "Modified" | "Permission" | "Amend" => "!",
        "Error" | "Failed" | "Deleted" | "Conflict" | "Destructive" => "x",
        "Info" => "i",
        "Hint" => "h",
        "Diagnostic" => "d",
        "Cancel" | "Close" => "x",
        "GitCommit" => "o",
        "GitBranch" => "b",
        "GitTag" => "t",
        "GitStash" => "s",
        "GitRemote" => "r",
        "GitWorktree" => "w",
        "Unknown" => "?",
        _ => "",
    }
}

fn floor_char_boundary(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

fn preview_lines(text: &str, start_line: usize, max_lines: usize) -> Vec<PreviewLine<'_>> {
    let line_starts = preview_line_starts(text);
    preview_lines_with_starts(text, &line_starts, start_line, max_lines)
}

fn preview_line_starts(text: &str) -> Vec<usize> {
    crate::text_position::line_starts(text)
        .filter(|&offset| offset < text.len())
        .collect()
}

fn preview_lines_with_starts<'a>(
    text: &'a str,
    line_starts: &[usize],
    start_line: usize,
    max_lines: usize,
) -> Vec<PreviewLine<'a>> {
    line_starts
        .iter()
        .copied()
        .enumerate()
        .skip(start_line)
        .take(max_lines)
        .map(|(line_index, start)| {
            let end = line_starts
                .get(line_index + 1)
                .copied()
                .unwrap_or(text.len());
            let line = text[start..end]
                .strip_suffix('\n')
                .unwrap_or(&text[start..end]);
            let line = line.strip_suffix('\r').unwrap_or(line);
            PreviewLine {
                text: line,
                start,
                end: start + line.len(),
            }
        })
        .collect()
}

fn location_preview_start(
    focus_line: Option<usize>,
    preview_scroll: isize,
    preview_height: usize,
    line_count: Option<usize>,
) -> usize {
    let max_start = line_count.map(|line_count| line_count.saturating_sub(preview_height));
    let centered = focus_line
        .unwrap_or_default()
        .saturating_sub(preview_height / 2);
    let centered = max_start.map_or(centered, |max_start| centered.min(max_start));
    let start = centered.saturating_add_signed(preview_scroll);
    max_start.map_or(start, |max_start| start.min(max_start))
}

fn rope_preview_line_count(contents: &Rope) -> usize {
    if contents.len_chars() == 0 {
        return 0;
    }
    contents
        .len_lines()
        .saturating_sub(usize::from(contents.char(contents.len_chars() - 1) == '\n'))
}

fn read_rope_location_preview(
    contents: &Rope,
    complete: bool,
    focus_line: Option<usize>,
    preview_scroll: isize,
    preview_height: usize,
) -> (String, usize, u64) {
    if complete {
        return (contents.to_string(), 0, 0);
    }

    let line_count = rope_preview_line_count(contents);
    let start_line =
        location_preview_start(focus_line, preview_scroll, preview_height, Some(line_count));
    let max_lines = preview_height
        .max(1)
        .min(MAX_UNFOCUSED_PREVIEW_BYTES as usize);
    let max_line_bytes = (MAX_UNFOCUSED_PREVIEW_BYTES as usize / max_lines).saturating_sub(1);
    let mut text = String::new();
    for line_index in start_line..start_line.saturating_add(max_lines).min(line_count) {
        push_bounded_rope_line(&mut text, contents.line(line_index), max_line_bytes);
    }
    let source_offset = if start_line < contents.len_lines() {
        u64::try_from(contents.line_to_byte(start_line)).unwrap_or(u64::MAX)
    } else {
        u64::try_from(contents.len_bytes()).unwrap_or(u64::MAX)
    };
    (text, start_line, source_offset)
}

fn push_bounded_rope_line(text: &mut String, line: RopeSlice<'_>, max_line_bytes: usize) {
    let has_line_ending = line
        .get_char(line.len_chars().saturating_sub(1))
        .is_some_and(|character| character == '\n');
    let mut copied: usize = 0;
    for character in line.chars().take_while(|character| *character != '\n') {
        let character_bytes = character.len_utf8();
        if copied.saturating_add(character_bytes) > max_line_bytes {
            break;
        }
        text.push(character);
        copied += character_bytes;
    }
    if has_line_ending {
        text.push('\n');
    }
}

fn read_location_preview(
    path: &str,
    complete: bool,
    focus_line: Option<usize>,
    preview_scroll: isize,
    preview_height: usize,
    checkpoint: Option<(usize, u64)>,
) -> io::Result<(String, usize, u64)> {
    if complete {
        let mut bytes = Vec::with_capacity(MAX_UNFOCUSED_PREVIEW_BYTES as usize);
        open_location_preview(path)?
            .take(MAX_UNFOCUSED_PREVIEW_BYTES)
            .read_to_end(&mut bytes)?;
        return String::from_utf8(bytes)
            .map(|text| (text, 0, 0))
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error));
    }

    let requested_start = location_preview_start(
        focus_line,
        preview_scroll,
        preview_height,
        /*line_count*/ None,
    );
    let scan_until = focus_line.map_or(0, |line| {
        line.saturating_add(preview_height / 2).saturating_add(1)
    });
    let mut scan_remaining = MAX_LOCATION_PREVIEW_SCAN_BYTES;
    let (text, line_count, source_offset) = read_location_window(
        path,
        requested_start,
        preview_height,
        scan_until,
        checkpoint,
        &mut scan_remaining,
    )?;
    let Some(line_count) = line_count else {
        return Ok((text, requested_start, source_offset));
    };
    let actual_start =
        location_preview_start(focus_line, preview_scroll, preview_height, Some(line_count));
    if actual_start == requested_start {
        return Ok((text, actual_start, source_offset));
    }
    // The corrected window reopens from the nearest checkpoint and needs a fresh scan budget.
    let mut scan_remaining = MAX_LOCATION_PREVIEW_SCAN_BYTES;
    read_location_window(
        path,
        actual_start,
        preview_height,
        /*scan_until*/ 0,
        checkpoint.filter(|(line, _)| *line <= actual_start),
        &mut scan_remaining,
    )
    .map(|(text, _, source_offset)| (text, actual_start, source_offset))
}

fn read_location_window(
    path: &str,
    start_line: usize,
    preview_height: usize,
    scan_until: usize,
    checkpoint: Option<(usize, u64)>,
    scan_remaining: &mut usize,
) -> io::Result<(String, Option<usize>, u64)> {
    let mut reader = BufReader::new(open_location_preview(path)?);
    let (checkpoint_line, checkpoint_offset) = checkpoint
        .filter(|(line, _)| *line <= start_line)
        .unwrap_or((0, 0));
    reader.seek(SeekFrom::Start(checkpoint_offset))?;
    let skipped = checkpoint_line
        + skip_location_lines(&mut reader, start_line - checkpoint_line, scan_remaining)?;
    if skipped < start_line {
        return Ok((String::new(), Some(skipped), reader.stream_position()?));
    }
    let source_offset = reader.stream_position()?;

    let max_lines = preview_height
        .max(1)
        .min(MAX_UNFOCUSED_PREVIEW_BYTES as usize);
    let max_line_bytes = (MAX_UNFOCUSED_PREVIEW_BYTES as usize / max_lines).saturating_sub(1);
    let mut text = String::new();
    let mut line_count = skipped;
    for _ in 0..max_lines {
        let Some(line) = read_location_line(&mut reader, max_line_bytes, scan_remaining)? else {
            return Ok((text, Some(line_count), source_offset));
        };
        text.push_str(&line);
        line_count += 1;
    }

    let remaining = scan_until.saturating_sub(line_count);
    if remaining == 0 {
        return Ok((text, None, source_offset));
    }
    let scanned = skip_location_lines(&mut reader, remaining, scan_remaining)?;
    if scanned < remaining {
        return Ok((text, Some(line_count + scanned), source_offset));
    }
    Ok((text, None, source_offset))
}

/// Files on this computer and on the project's own share have a preview. Others show when
/// the user opens them.
fn may_preview(path: &str) -> bool {
    local_path(Path::new(path), &get_workspace_path()).is_some()
}

fn open_location_preview(path: &str) -> io::Result<std::fs::File> {
    if !may_preview(path) {
        return Err(io::Error::other(
            "it is on another computer. Open it to see it",
        ));
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;

        options.custom_flags(nix::libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("location preview target is not a regular file: {path}"),
        ));
    }
    Ok(file)
}

fn location_preview_scan_limit() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("location preview scan exceeds {MAX_LOCATION_PREVIEW_SCAN_BYTES} bytes"),
    )
}

fn skip_location_lines(
    reader: &mut BufReader<std::fs::File>,
    target: usize,
    scan_remaining: &mut usize,
) -> io::Result<usize> {
    let mut skipped = 0;
    let mut partial = false;
    while skipped < target {
        if *scan_remaining == 0 {
            return Err(location_preview_scan_limit());
        }
        let (consumed, lines, ends_line) = {
            let bytes = reader.fill_buf()?;
            if bytes.is_empty() {
                return Ok(skipped + usize::from(partial));
            }
            let bytes = &bytes[..bytes.len().min(*scan_remaining)];
            let mut lines = 0;
            let mut consumed = bytes.len();
            for (index, byte) in bytes.iter().enumerate() {
                if *byte == b'\n' {
                    lines += 1;
                    if skipped + lines == target {
                        consumed = index + 1;
                        break;
                    }
                }
            }
            (consumed, lines, bytes[consumed - 1] == b'\n')
        };
        reader.consume(consumed);
        *scan_remaining -= consumed;
        skipped += lines;
        partial = !ends_line;
    }
    Ok(skipped)
}

fn read_location_line(
    reader: &mut BufReader<std::fs::File>,
    max_line_bytes: usize,
    scan_remaining: &mut usize,
) -> io::Result<Option<String>> {
    let mut line = Vec::new();
    let mut has_bytes = false;
    loop {
        if *scan_remaining == 0 {
            return Err(location_preview_scan_limit());
        }
        let (consumed, line_end, copy) = {
            let bytes = reader.fill_buf()?;
            if bytes.is_empty() {
                return has_bytes.then(|| valid_preview_text(line)).transpose();
            }
            let bytes = &bytes[..bytes.len().min(*scan_remaining)];
            let line_end = bytes.iter().position(|byte| *byte == b'\n');
            let content_end = line_end.unwrap_or(bytes.len());
            let copy = content_end.min(max_line_bytes.saturating_sub(line.len()));
            (line_end.map_or(bytes.len(), |end| end + 1), line_end, copy)
        };
        if copy > 0 {
            line.extend_from_slice(&reader.buffer()[..copy]);
        }
        reader.consume(consumed);
        *scan_remaining -= consumed;
        has_bytes = true;
        if line_end.is_some() {
            let mut line = valid_preview_text(line)?;
            line.push('\n');
            return Ok(Some(line));
        }
    }
}

fn valid_preview_text(bytes: Vec<u8>) -> io::Result<String> {
    match std::str::from_utf8(&bytes) {
        Ok(_) => String::from_utf8(bytes)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
        Err(error) if error.error_len().is_none() => {
            std::str::from_utf8(&bytes[..error.valid_up_to()])
                .map(str::to_string)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
        }
        Err(error) => Err(io::Error::new(io::ErrorKind::InvalidData, error)),
    }
}

fn merge_preview_style(base: &Style, syntax: &Style) -> Style {
    Style {
        fg: syntax.fg.or(base.fg),
        bg: syntax.bg.or(base.bg),
        bold: base.bold || syntax.bold,
        italic: base.italic || syntax.italic,
        underline: base.underline || syntax.underline,
    }
}

/// What a double click sends, so every picker accepts exactly as it does for Enter.
pub(super) const ENTER: Event = Event::Key(KeyEvent {
    code: KeyCode::Enter,
    modifiers: KeyModifiers::NONE,
    kind: KeyEventKind::Press,
    state: crossterm::event::KeyEventState::NONE,
});

impl Component for Picker {
    fn shortcut_context(&self) -> &str {
        self.dialog.title().unwrap_or("Picker")
    }
    fn surface_actions(&self) -> Vec<UiAction> {
        if !self.native_actions.is_empty() {
            return self.native_actions.clone();
        }
        let mut actions = vec![UiAction::new("select", "Enter", self.accept_label)
            .with_priority(ActionPriority::Essential)];
        actions.extend(self.key_actions.iter().map(|action| {
            UiAction::new(
                format!("custom:{}", action.action),
                action.key.replace("Ctrl-", "Ctrl+").replace("Alt-", "Alt+"),
                action.label.as_deref().unwrap_or(&action.action),
            )
            .with_priority(ActionPriority::Secondary)
        }));
        if self.filter_reset_enabled {
            actions.push(UiAction::new(
                Self::RESET_FILTERS_ACTION,
                Self::RESET_FILTERS_KEY,
                "reset filters",
            ));
        }
        actions
            .push(UiAction::new("cancel", "Esc", "close").with_priority(ActionPriority::Essential));
        actions.extend(super::picker_reference_actions());
        actions
    }
    fn tick(&mut self) -> anyhow::Result<bool> {
        let Some(since) = self.busy_since else {
            return Ok(false);
        };
        let frame = since.elapsed().as_millis() as u64 / SPINNER_FRAME_INTERVAL_MS;
        if frame == self.busy_frame {
            return Ok(false);
        }
        self.busy_frame = frame;
        Ok(true)
    }

    fn update_picker(&mut self, id: i32, update: PickerUpdate) -> bool {
        self.apply_update(id, update)
    }

    fn picker_id(&self) -> Option<i32> {
        self.id
    }

    fn picker_handle(&self) -> Option<PickerHandle> {
        self.callback_handle
    }

    fn resize(&mut self, viewport_width: usize, viewport_height: usize) -> bool {
        self.resize_to_viewport(viewport_width, viewport_height);
        true
    }

    fn set_theme(&mut self, theme: &Theme) {
        self.apply_theme(theme);
    }

    fn handle_event(&mut self, ev: &event::Event) -> Option<KeyAction> {
        if self.is_filter_reset_event(ev) {
            return self.notify_action(Self::RESET_FILTERS_ACTION);
        }
        if matches!(ev, Event::Key(key) if key.kind == KeyEventKind::Release) {
            return None;
        }
        self.sync_list_bounds();
        if self.is_accept_click(ev) {
            self.clicks.clear();
            return self.handle_event(&ENTER);
        }
        match ev {
            Event::Mouse(mouse) => self.handle_mouse(mouse),
            Event::Paste(text) => {
                self.reset_history_navigation();
                let previous = self.selected_item();
                let pasted = first_prompt_line(text);
                self.set_search(format!("{}{}", self.search, pasted));
                self.changed_actions(previous)
            }
            Event::Key(event) => {
                if event.modifiers.contains(KeyModifiers::CONTROL) {
                    match event.code {
                        KeyCode::Char('h') => return self.navigate_history_back(),
                        KeyCode::Char('l') => return self.navigate_history_forward(),
                        _ => {}
                    }
                }
                if let Some(action) = self.custom_action(event) {
                    return Some(action);
                }
                match event.code {
                    KeyCode::Char('p') if event.modifiers == KeyModifiers::ALT => {
                        Some(self.toggle_preview())
                    }
                    KeyCode::F(4) if event.modifiers.is_empty() => Some(self.toggle_preview()),
                    KeyCode::Char('j' | 'n') if event.modifiers.contains(KeyModifiers::CONTROL) => {
                        let previous = self.selected_item();
                        self.list.move_down();
                        self.notify_selection_changed(previous)
                    }
                    KeyCode::Char('k' | 'p') if event.modifiers.contains(KeyModifiers::CONTROL) => {
                        let previous = self.selected_item();
                        self.list.move_up();
                        self.notify_selection_changed(previous)
                    }
                    KeyCode::Char('f') if event.modifiers.contains(KeyModifiers::CONTROL) => {
                        if self.dynamic_items.is_some() && self.has_preview() {
                            let page_height = self.preview_page_height();
                            self.scroll_preview(page_height as isize)
                        } else {
                            let previous = self.selected_item();
                            self.list.page_down();
                            self.notify_selection_changed(previous)
                        }
                    }
                    KeyCode::Char('b') if event.modifiers.contains(KeyModifiers::CONTROL) => {
                        if self.dynamic_items.is_some() && self.has_preview() {
                            let page_height = self.preview_page_height();
                            self.scroll_preview(-(page_height as isize))
                        } else {
                            let previous = self.selected_item();
                            self.list.page_up();
                            self.notify_selection_changed(previous)
                        }
                    }
                    KeyCode::Char('d') if event.modifiers.contains(KeyModifiers::CONTROL) => {
                        let previous = self.selected_item();
                        self.list.page_down();
                        self.preview_scroll = 0;
                        self.notify_selection_changed(previous)
                    }
                    KeyCode::Char('u') if event.modifiers.contains(KeyModifiers::CONTROL) => {
                        let previous = self.selected_item();
                        self.list.page_up();
                        self.preview_scroll = 0;
                        self.notify_selection_changed(previous)
                    }
                    KeyCode::PageDown => {
                        let previous = self.selected_item();
                        self.list.page_down();
                        self.notify_selection_changed(previous)
                    }
                    KeyCode::PageUp => {
                        let previous = self.selected_item();
                        self.list.page_up();
                        self.notify_selection_changed(previous)
                    }
                    KeyCode::Down => {
                        let previous = self.selected_item();
                        self.list.move_down();
                        self.notify_selection_changed(previous)
                    }
                    KeyCode::Up => {
                        let previous = self.selected_item();
                        self.list.move_up();
                        self.notify_selection_changed(previous)
                    }
                    KeyCode::Char('c') if event.modifiers.contains(KeyModifiers::CONTROL) => {
                        self.notify_cancelled()
                    }
                    KeyCode::Esc => self.notify_cancelled(),
                    KeyCode::Backspace => {
                        self.reset_history_navigation();
                        let previous = self.selected_item();
                        if is_word_backspace(*event) {
                            delete_last_word(&mut self.search);
                        } else if let Some((start, _)) =
                            self.search.grapheme_indices(true).next_back()
                        {
                            self.search.truncate(start);
                        }
                        let search = self.search.clone();
                        self.filter(&search);
                        self.changed_actions(previous)
                    }
                    KeyCode::Enter => {
                        if self.list.is_empty() {
                            return None;
                        }
                        let action = if let Some(select_action) = &self.select_action {
                            let item = self
                                .selected_dynamic_item()
                                .map_or_else(|| self.list.selected_item(), |item| item.id.clone());
                            select_action(item)
                        } else if let Some(handle) = self.callback_handle {
                            Action::NotifyPicker(
                                handle,
                                Box::new(PickerCallback::Selected(
                                    self.selected_dynamic_item()?.clone(),
                                )),
                            )
                        } else if self.dynamic_items.is_some() {
                            Action::NotifyPlugins(
                                format!("picker:selected:{}", self.id.unwrap_or_default()),
                                self.selected_value().unwrap_or(Value::Null),
                            )
                        } else {
                            Action::Picked(self.list.selected_item(), self.id)
                        };

                        Some(self.finish_selection(action))
                    }
                    KeyCode::Char(c)
                        if !event
                            .modifiers
                            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                    {
                        self.reset_history_navigation();
                        let previous = self.selected_item();
                        let search = format!("{}{c}", self.search);
                        self.set_search(search);
                        self.changed_actions(previous)
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn draw(&self, buffer: &mut RenderBuffer) -> anyhow::Result<()> {
        let layout = self.layout();
        self.dialog.draw(buffer, &self.theme);
        if self.dynamic_items.is_some() {
            self.draw_dynamic_items(buffer, layout.results);
        } else {
            self.draw_plain_items(buffer, layout.results);
        }
        if self.list.is_empty() {
            let PickerRect {
                x,
                y,
                width,
                height,
            } = layout.results;
            if height > 0 {
                self.placeholder_row().paint(
                    buffer,
                    &self.theme,
                    &self.theme.ui_style.picker_item,
                    x,
                    y,
                    width,
                );
            }
        }

        self.draw_prompt(buffer, layout);

        if let (Some(preview), Some(preview_layout)) = (self.current_preview(), layout.preview) {
            self.draw_preview(buffer, preview.as_ref(), preview_layout)?;
        }
        if let Some(y) = layout.action_y {
            let mut actions = self.surface_actions();
            if self.filter_reset_enabled {
                actions.retain(|action| action.id != Self::RESET_FILTERS_ACTION);
            }
            let reset = self.filter_reset_rect(layout);
            ActionBar::new(&actions).render(
                buffer,
                self.x + 1,
                y,
                self.width - reset.map_or(0, |rect| rect.width),
                &self.theme,
                &self.theme.ui_style.popup,
            );
            if let Some(rect) = reset {
                let style = Style {
                    bold: true,
                    bg: self.theme.ui_style.popup.bg,
                    ..self.theme.ui_style.picker_prompt.clone()
                };
                buffer.set_text(rect.x, rect.y, RESET_FILTERS_BUTTON, &style);
            }
        }

        Ok(())
    }

    fn cursor_position(&self) -> Option<(usize, usize)> {
        let status = self.prompt_status();
        let query_width = self.prompt_query_width(status.as_deref());
        let visible_query = display_width_tail(&self.search, query_width);
        let cx = self.x + 3 + display_width(visible_query).min(query_width.saturating_sub(1));
        let cy = self.layout().query_y;

        Some((cx, cy))
    }
}

fn display_width_tail(text: &str, max_width: usize) -> &str {
    if is_printable_ascii(text) {
        return &text[text.len().saturating_sub(max_width)..];
    }

    let mut width = 0;
    let mut start = text.len();
    for (index, grapheme) in text.grapheme_indices(true).rev() {
        let grapheme_width = display_width(grapheme);
        if width + grapheme_width > max_width {
            break;
        }
        width += grapheme_width;
        start = index;
    }
    &text[start..]
}

impl Picker {
    fn toggle_preview(&mut self) -> KeyAction {
        self.show_preview = !self.show_preview;
        self.sync_list_bounds();
        KeyAction::Single(Action::Refresh)
    }

    fn has_preview(&self) -> bool {
        self.show_preview
            && (self.preview.is_some()
                || self
                    .selected_dynamic_item()
                    .is_some_and(|item| item.preview.is_some())
                || (self.item_preview_root.is_some() && self.list.selected_index().is_some()))
    }

    fn current_preview(&self) -> Option<Cow<'_, PickerPreview>> {
        if let Some(preview) = self.preview.as_ref() {
            return Some(Cow::Borrowed(preview));
        }
        if let Some(preview) = self
            .selected_dynamic_item()
            .and_then(|item| item.preview.as_ref())
        {
            return Some(Cow::Borrowed(preview));
        }

        let root = self.item_preview_root.as_ref()?;
        let item = if let Some(item) = self.selected_dynamic_item() {
            item.id.as_str()
        } else {
            let selected = self.list.selected_index()?;
            self.list.items().get(selected)?.as_str()
        };
        Some(Cow::Owned(PickerPreview::Location {
            path: root.join(item).to_string_lossy().into_owned(),
            line: None,
            column: None,
            matches: Vec::new(),
        }))
    }
}

fn normalized_key(event: &event::KeyEvent) -> Option<String> {
    let name = match event.code {
        KeyCode::Char(c) => c.to_string(),
        KeyCode::Enter => "enter".to_string(),
        KeyCode::Tab => "tab".to_string(),
        KeyCode::BackTab => "backtab".to_string(),
        KeyCode::F(number) => format!("f{number}"),
        _ => return None,
    };
    let mut prefixes = Vec::new();
    if event.modifiers.contains(KeyModifiers::CONTROL) {
        prefixes.push("c");
    }
    if event.modifiers.contains(KeyModifiers::ALT) {
        prefixes.push("alt");
    }
    if event.modifiers.contains(KeyModifiers::SHIFT) {
        prefixes.push("shift");
    }
    prefixes.push(&name);
    Some(prefixes.join("-"))
}

pub struct PickerBuilder {
    title: Option<String>,
    items: Vec<String>,
    structured_items: Option<Vec<PickerItem>>,
    id: Option<i32>,
    select_action: Option<SelectAction>,
    filter_action: Option<FilterAction>,
    incremental_filter: bool,
    filter_tie_breaker: Option<FilterTieBreaker>,
    filter_highlight_action: Option<FilterHighlightAction>,
    placeholder: Option<String>,
    status: Option<String>,
    busy: bool,
    wrap_preview: bool,
    history_key: Option<String>,
    location_preview_contents: HashMap<String, Rope>,
    content_sizing: Option<PickerContentSizing>,
    status_on_query_line: bool,
    item_layout: PickerItemLayout,
    initial_selection: Option<String>,
}

impl Default for PickerBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl PickerBuilder {
    pub fn new() -> Self {
        PickerBuilder {
            title: None,
            items: vec![],
            structured_items: None,
            id: None,
            select_action: None,
            filter_action: None,
            incremental_filter: false,
            filter_tie_breaker: None,
            filter_highlight_action: None,
            placeholder: None,
            status: None,
            busy: false,
            wrap_preview: false,
            history_key: None,
            location_preview_contents: HashMap::new(),
            content_sizing: None,
            status_on_query_line: false,
            item_layout: PickerItemLayout::Default,
            initial_selection: None,
        }
    }

    pub fn title(mut self, title: &str) -> Self {
        self.title = Some(title.to_string());
        self
    }

    pub fn items(mut self, items: Vec<String>) -> Self {
        self.items = items;
        self
    }

    /// Supplies precomputed picker rows with stable IDs and structured display fields.
    pub fn structured_items(mut self, items: Vec<PickerItem>) -> Self {
        self.structured_items = Some(items);
        self
    }

    /// Selects a structured row by id after the picker is built.
    pub fn initial_selection(mut self, id: impl Into<String>) -> Self {
        self.initial_selection = Some(id.into());
        self
    }

    /// Selects how structured rows divide space between names and metadata.
    pub fn item_layout(mut self, item_layout: PickerItemLayout) -> Self {
        self.item_layout = item_layout;
        self
    }

    #[allow(unused)]
    pub fn id(mut self, id: i32) -> Self {
        self.id = Some(id);
        self
    }

    pub fn select_action(mut self, action: impl Fn(String) -> Action + Send + 'static) -> Self {
        self.select_action = Some(Box::new(action));
        self
    }

    /// Sets the scorer used to filter structured picker rows for the current query.
    pub fn filter_action(
        mut self,
        filter: impl Fn(&PickerItem, &str) -> Option<i64> + Send + Sync + 'static,
    ) -> Self {
        self.filter_action = Some(Box::new(filter));
        self
    }

    /// Reuses prior matches when an extended query cannot match previously rejected rows.
    ///
    /// Custom scorers may opt in only when their matching predicate is prefix-monotonic.
    pub(crate) fn incremental_filter(mut self) -> Self {
        self.incremental_filter = true;
        self
    }

    /// Sets an ascending secondary sort key for structured rows with equal filter scores.
    pub fn filter_tie_breaker(
        mut self,
        tie_breaker: impl Fn(&PickerItem) -> usize + Send + Sync + 'static,
    ) -> Self {
        self.filter_tie_breaker = Some(Box::new(tie_breaker));
        self
    }

    /// Sets a query highlighter evaluated only for rows that are being rendered.
    pub(crate) fn filter_highlight_action(
        mut self,
        highlight: impl Fn(&PickerItem, &str) -> PickerFilterHighlights + Send + 'static,
    ) -> Self {
        self.filter_highlight_action = Some(Box::new(highlight));
        self
    }

    /// Sets the prompt hint shown while the picker query is empty.
    pub fn placeholder(mut self, placeholder: impl Into<String>) -> Self {
        self.placeholder = Some(placeholder.into());
        self
    }

    /// Sets the picker footer status shown before any live updates arrive.
    pub fn status(mut self, status: impl Into<String>) -> Self {
        self.status = Some(status.into());
        self
    }

    /// Starts the picker with its asynchronous busy indicator active.
    pub fn busy(mut self, busy: bool) -> Self {
        self.busy = busy;
        self
    }

    /// Wrap explanatory text at the current preview width while preserving file locations.
    pub(crate) fn wrap_preview(mut self) -> Self {
        self.wrap_preview = true;
        self
    }

    pub fn history_key(mut self, key: impl Into<String>) -> Self {
        self.history_key = Some(key.into());
        self
    }

    /// Uses structurally shared editor snapshots instead of disk contents for location previews.
    pub(crate) fn location_preview_contents(mut self, contents: HashMap<String, Rope>) -> Self {
        self.location_preview_contents = contents;
        self
    }

    /// Fits an editor-owned picker to its rows while retaining a bounded, readable width.
    pub(crate) fn content_sized(mut self, max_width: usize, max_rows: usize) -> Self {
        self.content_sizing = Some(PickerContentSizing {
            min_width: None,
            max_width,
            max_rows,
        });
        self
    }

    /// Derives picker width from its complete item set and footer without resizing on filters.
    pub(crate) fn fit_content_width(mut self, min_width: usize) -> Self {
        if let Some(sizing) = &mut self.content_sizing {
            sizing.min_width = Some(min_width);
        }
        self
    }

    /// Places compact status text on the query row instead of cutting the separator line.
    pub(crate) fn status_on_query_line(mut self) -> Self {
        self.status_on_query_line = true;
        self
    }

    pub fn build(self, host: &(impl PickerSource + ?Sized)) -> Picker {
        let view = host.picker_view();

        let title = self.title;
        let structured_items = self.structured_items;
        let items = if structured_items.is_some() {
            Vec::new()
        } else {
            self.items
        };
        let id = self.id;
        let select_action = self.select_action;
        let filter_action = self.filter_action;
        let incremental_filter = self.incremental_filter;
        let filter_tie_breaker = self.filter_tie_breaker;
        let filter_highlight_action = self.filter_highlight_action;
        let placeholder = self.placeholder;
        let status = self.status;
        let busy = self.busy;
        let history_key = self.history_key;
        let location_preview_contents = self.location_preview_contents;
        let content_sizing = self.content_sizing;
        let status_on_query_line = self.status_on_query_line;
        let item_layout = self.item_layout;
        let initial_selection = self.initial_selection;

        let mut picker = Picker::new(title, &view, &items, id);
        if let Some(structured_items) = structured_items {
            picker.visible_dynamic_items = (0..structured_items.len()).collect();
            picker.list.set_item_count(structured_items.len());
            picker.dynamic_items = Some(structured_items.into());
        }
        if let Some(select_action) = select_action {
            picker.select_action = Some(select_action);
        }
        picker.filter_action = filter_action;
        picker.incremental_filter = incremental_filter;
        picker.filter_tie_breaker = filter_tie_breaker;
        picker.filter_highlight_action = filter_highlight_action;
        picker.install_path_filter_highlights();
        picker.wrap_preview = self.wrap_preview;
        picker.placeholder = placeholder;
        picker.status = status;
        picker.set_busy(busy);
        if let Some(history_key) = history_key {
            let history = view.preferences.picker_history(&history_key).to_vec();
            picker.set_history(history_key, history);
        }
        picker.location_preview_overrides = location_preview_contents;
        picker.content_sizing = content_sizing;
        picker.status_on_query_line = status_on_query_line;
        picker.item_layout = item_layout;
        picker.resize_to_viewport(view.surface.width, view.surface.height);
        if let Some(selection) = initial_selection {
            picker.select_dynamic_id(&selection);
        }

        picker
    }
}

#[cfg(test)]
mod tests {
    use crate::ui::WHEEL_ROWS;
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    use std::{
        collections::HashMap,
        sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        },
    };

    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    use ropey::Rope;
    use serde_json::json;

    use super::{
        picker_file_icon, picker_file_icon_color, picker_kind_icon, PickerFilterHighlights,
        PICKER_ICON_WIDTH,
    };
    use crate::{
        action::{Action, KeyAction},
        buffer::Buffer,
        color::{contrast_ratio, Color},
        config::{Config, PickerIconStyle, PickerInputPosition},
        editor::Editor,
        lsp::LspManager,
        plugin_contract::dialogs::{PickerCallback, PickerHandle},
        theme::{SelectionForegroundPriority, Style, Theme, TokenStyle},
        ui::{
            Component, LegacyPickerOptions, Picker, PickerIcon, PickerItem, PickerOptions,
            PickerPresentation, PickerPreview, PickerUpdate, RenderBuffer,
        },
        unicode_utils::display_width,
    };

    fn test_editor() -> Editor {
        test_editor_with_theme(Theme::default())
    }

    fn test_editor_with_theme(theme: Theme) -> Editor {
        let config = Config::default();
        test_editor_with_config_and_size(config, theme, 80, 24)
    }

    fn test_editor_with_theme_and_size(theme: Theme, width: usize, height: usize) -> Editor {
        test_editor_with_config_and_size(Config::default(), theme, width, height)
    }

    fn test_editor_with_config_and_size(
        config: Config,
        theme: Theme,
        width: usize,
        height: usize,
    ) -> Editor {
        let lsp = Box::new(LspManager::new(config.lsp.clone()));
        let buffer = Buffer::new(None, String::new());

        Editor::with_size(lsp, width, height, config, theme, vec![buffer]).unwrap()
    }

    fn key(code: KeyCode, modifiers: KeyModifiers) -> Event {
        Event::Key(KeyEvent::new(code, modifiers))
    }

    fn select(picker: &mut Picker) -> Option<KeyAction> {
        picker.handle_event(&key(KeyCode::Enter, KeyModifiers::NONE))
    }

    fn render_row(buffer: &RenderBuffer, y: usize) -> String {
        buffer.cells[y * buffer.width..(y + 1) * buffer.width]
            .iter()
            .map(|cell| cell.c)
            .collect()
    }

    fn display_column(row: &str, needle: &str) -> Option<usize> {
        row.find(needle).map(|index| display_width(&row[..index]))
    }

    fn dynamic_item(id: &str, label: &str) -> PickerItem {
        PickerItem {
            id: id.to_string(),
            icon: None,
            label: label.to_string(),
            kind: None,
            annotation: None,
            detail: None,
            data: json!({ "path": format!("{label}.rs") }),
            matches: vec![],
            detail_matches: vec![],
            preview: None,
        }
    }

    fn document_symbol_item(
        id: &str,
        parent_id: Option<&str>,
        label: &str,
        line: usize,
        column: usize,
    ) -> PickerItem {
        let mut item = dynamic_item(id, label);
        item.kind = Some("Function".to_string());
        item.detail = Some(format!("{line}:{column}"));
        item.data = json!({
            "tree": true,
            "symbol": {
                "id": id,
                "parent_id": parent_id,
            }
        });
        item
    }

    #[test]
    fn ctrl_h_and_ctrl_l_browse_picker_query_history() {
        let editor = test_editor();
        let items = vec![
            "src/main.rs".to_string(),
            "src/lib.rs".to_string(),
            "README.md".to_string(),
        ];
        let mut picker = Picker::new(Some("Find Files".to_string()), &editor, &items, None);
        picker.set_history("find_files", vec!["src".to_string(), "readme".to_string()]);
        picker.handle_event(&key(KeyCode::Char('d'), KeyModifiers::NONE));
        picker.handle_event(&key(KeyCode::Char('r'), KeyModifiers::NONE));

        picker.handle_event(&key(KeyCode::Char('h'), KeyModifiers::CONTROL));
        assert_eq!(picker.search, "readme");
        assert_eq!(picker.list.items(), &vec!["README.md".to_string()]);

        picker.handle_event(&key(KeyCode::Char('h'), KeyModifiers::CONTROL));
        assert_eq!(picker.search, "src");
        assert_eq!(
            picker.list.items(),
            &vec!["src/main.rs".to_string(), "src/lib.rs".to_string()]
        );

        picker.handle_event(&key(KeyCode::Char('l'), KeyModifiers::CONTROL));
        assert_eq!(picker.search, "readme");

        picker.handle_event(&key(KeyCode::Char('l'), KeyModifiers::CONTROL));
        assert_eq!(picker.search, "dr");
    }

    #[test]
    fn typing_after_history_navigation_resets_history_browse_state() {
        let editor = test_editor();
        let items = vec!["alpha".to_string(), "bravo".to_string()];
        let mut picker = Picker::new(Some("Items".to_string()), &editor, &items, None);
        picker.set_history("items", vec!["alpha".to_string()]);

        picker.handle_event(&key(KeyCode::Char('h'), KeyModifiers::CONTROL));
        picker.handle_event(&key(KeyCode::Char('z'), KeyModifiers::NONE));

        assert_eq!(picker.search, "alphaz");
        assert_eq!(
            picker.handle_event(&key(KeyCode::Char('l'), KeyModifiers::CONTROL)),
            None
        );
        assert_eq!(picker.search, "alphaz");
    }

    #[test]
    fn paste_updates_picker_query_once_without_accepting_newline() {
        let editor = test_editor();
        let items = vec!["alpha".to_string(), "bravo".to_string()];
        let mut picker = Picker::new(Some("Items".to_string()), &editor, &items, None);

        picker.handle_event(&Event::Paste("alp\r\nbravo".to_string()));

        assert_eq!(picker.search, "alp");
        assert_eq!(picker.list.items(), &vec!["alpha".to_string()]);
    }

    #[test]
    fn backspace_removes_one_complete_grapheme_from_picker_query() {
        let editor = test_editor();
        let mut picker = Picker::new(Some("Items".to_string()), &editor, &[], None);
        picker.search = "prefix👨‍👩‍👧".to_string();

        picker.handle_event(&key(KeyCode::Backspace, KeyModifiers::NONE));

        assert_eq!(picker.search, "prefix");
    }

    #[test]
    fn word_backspace_refilters_and_detaches_picker_history() {
        let editor = test_editor();
        let items = vec!["alpha beta".into(), "alpha gamma".into(), "other".into()];
        for modifiers in [KeyModifiers::ALT, KeyModifiers::CONTROL] {
            let mut picker = Picker::new(Some("Items".into()), &editor, &items, None);
            picker.set_history("items", vec!["alpha beta".into()]);
            picker.handle_event(&key(KeyCode::Char('h'), KeyModifiers::CONTROL));
            assert_eq!(picker.search, "alpha beta");
            picker.handle_event(&Event::Key(KeyEvent::new_with_kind(
                KeyCode::Backspace,
                modifiers,
                crossterm::event::KeyEventKind::Release,
            )));
            assert_eq!(picker.search, "alpha beta");
            picker.handle_event(&key(KeyCode::Backspace, modifiers));
            assert_eq!(picker.search, "alpha ");
            assert_eq!(picker.list.items().len(), 2);
            assert_eq!(
                picker.handle_event(&key(KeyCode::Char('l'), KeyModifiers::CONTROL)),
                None
            );
            assert_eq!(picker.search, "alpha ");
        }
    }

    #[test]
    fn word_backspace_notifies_live_picker_query_once() {
        let editor = test_editor();
        let handle = PickerHandle::from_raw(42);
        for modifiers in [KeyModifiers::ALT, KeyModifiers::CONTROL] {
            let mut picker = Picker::new_callback(
                Some("Live".into()),
                &editor,
                vec![],
                handle,
                PickerOptions::default(),
            );
            picker.set_search("first second".into());
            let expected =
                Action::NotifyPicker(handle, Box::new(PickerCallback::Query("first ".into())));
            let actions = match picker.handle_event(&key(KeyCode::Backspace, modifiers)) {
                Some(KeyAction::Single(action)) => vec![action],
                Some(KeyAction::Multiple(actions)) => actions,
                other => panic!("missing query callback: {other:?}"),
            };
            assert_eq!(
                actions.iter().filter(|action| **action == expected).count(),
                1
            );
        }
    }

    #[test]
    fn control_c_cancels_and_unhandled_alt_keys_do_not_append_to_picker_query() {
        let editor = test_editor();
        let mut picker = Picker::new(Some("Items".to_string()), &editor, &[], None);
        picker.search = "prefix".to_string();

        assert_eq!(
            picker.handle_event(&key(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Some(KeyAction::Single(Action::CloseDialog))
        );
        assert_eq!(
            picker.handle_event(&key(KeyCode::Char('x'), KeyModifiers::ALT)),
            None
        );

        assert_eq!(picker.search, "prefix");
    }

    #[test]
    fn history_navigation_notifies_external_filter_picker_query_changes() {
        let editor = test_editor();
        let mut picker = Picker::new_dynamic(
            Some("Symbols".to_string()),
            &editor,
            vec![dynamic_item("alpha", "alpha"), dynamic_item("beta", "beta")],
            11,
            PickerOptions {
                external_filter: true,
                ..PickerOptions::default()
            },
        );
        picker.set_history("picker:11", vec!["needle".to_string()]);

        assert_eq!(
            picker.handle_event(&key(KeyCode::Char('h'), KeyModifiers::CONTROL)),
            Some(KeyAction::Single(Action::NotifyPlugins(
                "picker:query:11".to_string(),
                json!("needle"),
            )))
        );
        assert_eq!(picker.search, "needle");
    }

    #[test]
    fn accepting_picker_records_non_empty_query_history() {
        let editor = test_editor();
        let items = vec!["src/main.rs".to_string()];
        let mut picker = Picker::new(Some("Find Files".to_string()), &editor, &items, None);
        picker.set_history("find_files", Vec::new());
        picker.handle_event(&key(KeyCode::Char('s'), KeyModifiers::NONE));

        assert_eq!(
            select(&mut picker),
            Some(KeyAction::Multiple(vec![
                Action::RecordPickerHistory {
                    key: "find_files".to_string(),
                    query: "s".to_string(),
                },
                Action::CloseDialog,
                Action::Picked("src/main.rs".to_string(), None),
            ]))
        );
    }

    #[test]
    fn ctrl_j_and_ctrl_n_move_picker_selection_down() {
        let editor = test_editor();
        let items = vec![
            "alpha".to_string(),
            "bravo".to_string(),
            "charlie".to_string(),
        ];
        let mut picker = Picker::new(Some("Files".to_string()), &editor, &items, None);

        picker.handle_event(&key(KeyCode::Char('j'), KeyModifiers::CONTROL));
        picker.handle_event(&key(KeyCode::Char('n'), KeyModifiers::CONTROL));

        assert_eq!(
            select(&mut picker),
            Some(KeyAction::Multiple(vec![
                Action::CloseDialog,
                Action::Picked("charlie".to_string(), None),
            ]))
        );
    }

    #[test]
    fn ctrl_k_and_ctrl_p_move_picker_selection_up() {
        let editor = test_editor();
        let items = vec![
            "alpha".to_string(),
            "bravo".to_string(),
            "charlie".to_string(),
        ];
        let mut picker = Picker::new(Some("Files".to_string()), &editor, &items, None);

        picker.handle_event(&key(KeyCode::Down, KeyModifiers::NONE));
        picker.handle_event(&key(KeyCode::Down, KeyModifiers::NONE));
        picker.handle_event(&key(KeyCode::Char('p'), KeyModifiers::CONTROL));
        picker.handle_event(&key(KeyCode::Char('k'), KeyModifiers::CONTROL));

        assert_eq!(
            select(&mut picker),
            Some(KeyAction::Multiple(vec![
                Action::CloseDialog,
                Action::Picked("alpha".to_string(), None),
            ]))
        );
    }

    #[test]
    fn ctrl_f_pages_picker_selection_down() {
        let editor = test_editor();
        let items = (0..20)
            .map(|index| format!("item-{index:02}"))
            .collect::<Vec<_>>();
        let mut picker = Picker::new(Some("Files".to_string()), &editor, &items, None);

        picker.handle_event(&key(KeyCode::Char('f'), KeyModifiers::CONTROL));

        assert_eq!(
            select(&mut picker),
            Some(KeyAction::Multiple(vec![
                Action::CloseDialog,
                Action::Picked("item-13".to_string(), None),
            ]))
        );
    }

    fn mouse(kind: MouseEventKind, column: usize, row: usize) -> Event {
        Event::Mouse(MouseEvent {
            kind,
            column: column as u16,
            row: row as u16,
            modifiers: KeyModifiers::NONE,
        })
    }

    #[test]
    fn a_click_selects_and_a_double_click_accepts_like_enter() {
        let editor = test_editor();
        let build = || {
            Picker::builder()
                .items(vec!["one".into(), "two".into(), "three".into()])
                .id(7)
                .build(&editor)
        };
        let mut picker = build();
        let rect = picker.layout().results;
        let click = |row| {
            mouse(
                MouseEventKind::Down(MouseButton::Left),
                rect.x + 3,
                rect.y + row,
            )
        };

        assert_eq!(picker.handle_event(&click(1)), None);
        assert_eq!(picker.selected_item().as_deref(), Some("two"));
        // Clicking a different row only moves the selection.
        assert_eq!(picker.handle_event(&click(2)), None);
        assert_eq!(picker.selected_item().as_deref(), Some("three"));

        let mut by_key = build();
        by_key.list.set_selected_index(2);
        assert_eq!(picker.handle_event(&click(2)), select(&mut by_key));

        // A slow second click stays a selection, and so does one on empty space.
        let mut picker = build();
        picker.handle_event(&click(1));
        picker.clicks.expire();
        assert_eq!(picker.handle_event(&click(1)), None);
        let mut picker = build();
        assert_eq!(picker.handle_event(&click(3)), None);
        assert_eq!(picker.handle_event(&click(3)), None);
        assert_eq!(picker.selected_item().as_deref(), Some("one"));
    }

    #[test]
    fn a_double_click_does_not_open_a_row_that_replaced_the_clicked_one() {
        let editor = test_editor();
        let mut picker = Picker::builder()
            .items(vec!["alpha".into(), "beta".into()])
            .build(&editor);
        let rect = picker.layout().results;
        let click = mouse(MouseEventKind::Down(MouseButton::Left), rect.x + 3, rect.y);
        picker.handle_event(&click);
        picker.filter("beta");
        assert_eq!(picker.selected_item().as_deref(), Some("beta"));
        assert_eq!(picker.handle_event(&click), None);
    }

    #[test]
    fn the_wheel_scrolls_whichever_pane_is_under_the_pointer() {
        let editor = test_editor();
        let text = (0..200).map(|n| format!("line {n}\n")).collect::<String>();
        let items = (0..40)
            .map(|n| PickerItem {
                preview: Some(PickerPreview::Text {
                    text: text.clone(),
                    language: None,
                }),
                ..dynamic_item(&n.to_string(), &format!("item {n}"))
            })
            .collect::<Vec<_>>();
        let mut picker = Picker::builder().structured_items(items).build(&editor);
        let mut buffer = RenderBuffer::new(80, 24, &Style::default());
        picker.draw(&mut buffer).unwrap();
        let layout = picker.layout();
        let (list, preview) = (layout.results, layout.preview.unwrap().rect);

        picker.handle_event(&mouse(MouseEventKind::ScrollDown, list.x, list.y));
        assert_eq!(picker.selected_item().as_deref(), Some("3"));
        picker.handle_event(&mouse(MouseEventKind::ScrollUp, list.x, list.y));
        assert_eq!(picker.selected_item().as_deref(), Some("0"));

        picker.draw(&mut buffer).unwrap();
        // Scrolling past the top is not remembered, so the next step moves at once.
        for _ in 0..5 {
            picker.handle_event(&mouse(MouseEventKind::ScrollUp, preview.x, preview.y));
        }
        assert_eq!(picker.preview_scroll, 0);
        picker.handle_event(&mouse(MouseEventKind::ScrollDown, preview.x, preview.y));
        assert_eq!(picker.preview_scroll, WHEEL_ROWS);
        for _ in 0..200 {
            picker.handle_event(&mouse(MouseEventKind::ScrollDown, preview.x, preview.y));
        }
        assert_eq!(
            picker.preview_scroll,
            200 - isize::try_from(preview.height).unwrap()
        );
        assert_eq!(picker.selected_item().as_deref(), Some("0"));
    }

    #[test]
    fn changing_selection_resets_dynamic_preview_scroll() {
        let editor = test_editor();
        let mut first = dynamic_item("alpha", "alpha");
        first.preview = Some(PickerPreview::Text {
            text: "alpha preview".to_string(),
            language: None,
        });
        let mut second = dynamic_item("bravo", "bravo");
        second.preview = Some(PickerPreview::Text {
            text: "bravo preview".to_string(),
            language: None,
        });
        let mut picker = Picker::new_dynamic(
            Some("Symbols".to_string()),
            &editor,
            vec![first, second],
            11,
            PickerOptions::default(),
        );

        picker.handle_event(&key(KeyCode::Char('f'), KeyModifiers::CONTROL));
        assert!(picker.preview_scroll > 0);

        picker.handle_event(&key(KeyCode::Down, KeyModifiers::NONE));

        assert_eq!(picker.preview_scroll, 0);
    }

    #[test]
    fn ctrl_b_pages_picker_selection_up() {
        let editor = test_editor();
        let items = (0..20)
            .map(|index| format!("item-{index:02}"))
            .collect::<Vec<_>>();
        let mut picker = Picker::new(Some("Files".to_string()), &editor, &items, None);

        picker.handle_event(&key(KeyCode::Char('f'), KeyModifiers::CONTROL));
        picker.handle_event(&key(KeyCode::Char('b'), KeyModifiers::CONTROL));

        assert_eq!(
            select(&mut picker),
            Some(KeyAction::Multiple(vec![
                Action::CloseDialog,
                Action::Picked("item-00".to_string(), None),
            ]))
        );
    }

    #[test]
    fn page_down_key_pages_picker_selection_down() {
        let editor = test_editor();
        let items = (0..20)
            .map(|index| format!("item-{index:02}"))
            .collect::<Vec<_>>();
        let mut picker = Picker::new(Some("Files".to_string()), &editor, &items, None);

        picker.handle_event(&key(KeyCode::PageDown, KeyModifiers::NONE));

        assert_eq!(
            select(&mut picker),
            Some(KeyAction::Multiple(vec![
                Action::CloseDialog,
                Action::Picked("item-13".to_string(), None),
            ]))
        );
    }

    #[test]
    fn page_up_key_pages_picker_selection_up() {
        let editor = test_editor();
        let items = (0..20)
            .map(|index| format!("item-{index:02}"))
            .collect::<Vec<_>>();
        let mut picker = Picker::new(Some("Files".to_string()), &editor, &items, None);

        picker.handle_event(&key(KeyCode::PageDown, KeyModifiers::NONE));
        picker.handle_event(&key(KeyCode::PageUp, KeyModifiers::NONE));

        assert_eq!(
            select(&mut picker),
            Some(KeyAction::Multiple(vec![
                Action::CloseDialog,
                Action::Picked("item-00".to_string(), None),
            ]))
        );
    }

    #[test]
    fn plain_j_n_p_still_filter_picker_items() {
        let editor = test_editor();
        let items = vec![
            "kay".to_string(),
            "jupiter".to_string(),
            "juniper".to_string(),
        ];
        let mut picker = Picker::new(Some("Files".to_string()), &editor, &items, None);

        picker.handle_event(&key(KeyCode::Char('j'), KeyModifiers::NONE));
        picker.handle_event(&key(KeyCode::Char('n'), KeyModifiers::NONE));
        picker.handle_event(&key(KeyCode::Char('p'), KeyModifiers::NONE));

        assert_eq!(
            select(&mut picker),
            Some(KeyAction::Multiple(vec![
                Action::CloseDialog,
                Action::Picked("juniper".to_string(), None),
            ]))
        );
    }

    #[test]
    fn replace_items_reapplies_current_search() {
        let editor = test_editor();
        let mut picker = Picker::new(Some("Files".to_string()), &editor, &[], None);

        picker.handle_event(&key(KeyCode::Char('s'), KeyModifiers::NONE));
        picker.handle_event(&key(KeyCode::Char('r'), KeyModifiers::NONE));
        picker.handle_event(&key(KeyCode::Char('c'), KeyModifiers::NONE));
        picker.replace_items(vec!["src/main.rs".to_string(), "README.md".to_string()]);

        assert_eq!(
            select(&mut picker),
            Some(KeyAction::Multiple(vec![
                Action::CloseDialog,
                Action::Picked("src/main.rs".to_string(), None),
            ]))
        );
    }

    #[test]
    fn picker_draws_empty_message_when_no_items_are_visible() {
        let editor = test_editor();
        let mut picker = Picker::new(Some("Files".to_string()), &editor, &[], None);
        picker.set_empty_message(Some("Loading files...".to_string()));
        let mut buffer = RenderBuffer::new(80, 24, &Style::default());

        picker.draw(&mut buffer).unwrap();

        assert!(render_row(&buffer, picker.y + 1).contains("Loading files..."));
    }

    #[test]
    fn every_picker_names_enter_and_esc_at_any_width() {
        for width in [40, 60, 100, 160] {
            let editor = test_editor_with_theme_and_size(Theme::default(), width, 24);
            for presentation in [PickerPresentation::Default, PickerPresentation::Compact] {
                let mut picker = Picker::new_live_with_options(
                    Some("Files".into()),
                    &editor,
                    &["one".to_string()],
                    None,
                    LegacyPickerOptions {
                        initial_selection: None,
                        presentation,
                    },
                );
                picker.set_accept_label("open");
                let mut buffer = RenderBuffer::new(width, 24, &Style::default());
                picker.draw(&mut buffer).unwrap();
                let footer = render_row(&buffer, picker.layout().action_y.unwrap());
                assert!(footer.contains("Enter open"), "{width}: {footer}");
                assert!(footer.contains("Esc close"), "{width}: {footer}");
                assert!(!footer.contains('+'), "{width}: {footer}");
            }
        }
    }

    #[test]
    fn an_empty_picker_says_whether_it_is_loading_empty_or_failed() {
        let editor = test_editor();
        let mut picker = Picker::new(Some("Files".into()), &editor, &["one".to_string()], None);
        let first_row = |picker: &Picker| {
            let mut buffer = RenderBuffer::new(80, 24, &Style::default());
            picker.draw(&mut buffer).unwrap();
            render_row(&buffer, picker.layout().results.y)
        };
        assert!(first_row(&picker).contains("one"));
        picker.set_search("zzz".into());
        assert!(first_row(&picker).contains("No matches"));
        picker.set_busy(true);
        assert!(first_row(&picker).contains("Loading…"));
        picker.set_empty_error("Could not load");
        assert!(first_row(&picker).contains("Could not load"));
    }

    #[test]
    fn picker_status_does_not_overwrite_the_query() {
        let editor = test_editor();
        let mut picker = Picker::new(
            /*title*/ Some("Find in Files".to_string()),
            &editor,
            /*items*/ &[],
            /*id*/ None,
        );
        picker.search = "ProjectSearch".to_string();
        picker.status = Some("Searching (0/500) [regex preview]".to_string());
        let mut buffer =
            RenderBuffer::new(/*width*/ 80, /*height*/ 24, &Style::default());

        picker.draw(&mut buffer).unwrap();

        let (separator_y, prompt_y) = (picker.layout().separator_y, picker.layout().query_y);
        assert!(render_row(&buffer, separator_y).contains("Searching (0/500)"));
        assert!(render_row(&buffer, prompt_y).contains("ProjectSearch"));
        assert!(!render_row(&buffer, prompt_y).contains("Searching"));
    }

    #[test]
    fn filter_badges_share_the_divider_with_the_status() {
        let editor = test_editor();
        let mut picker = Picker::new(Some("Find in Files".to_string()), &editor, &[], None);
        picker.status = Some("Type to search".to_string());
        picker.set_badges(vec!["+hidden".to_string(), "+ignored".to_string()]);
        let mut buffer = RenderBuffer::new(80, 24, &Style::default());

        picker.draw(&mut buffer).unwrap();

        let separator = render_row(&buffer, picker.layout().separator_y);
        assert!(
            separator.contains("├─ +hidden  +ignored ─") && separator.contains(" Type to search ┤"),
            "{separator}"
        );

        picker.set_badges(Vec::new());
        let mut buffer = RenderBuffer::new(80, 24, &Style::default());
        picker.draw(&mut buffer).unwrap();
        assert!(!render_row(&buffer, picker.layout().separator_y).contains("+hidden"));
    }

    #[test]
    fn filter_badges_that_would_reach_the_status_are_dropped_whole() {
        let editor = test_editor();
        let mut picker = Picker::new(Some("Find in Files".to_string()), &editor, &[], None);
        picker.width = 36;
        picker.status = Some("123 matches (limit reached)".to_string());
        picker.set_badges(vec!["+hidden".to_string(), "+ignored".to_string()]);
        let mut buffer = RenderBuffer::new(80, 24, &Style::default());

        picker.draw(&mut buffer).unwrap();

        let separator = render_row(&buffer, picker.layout().separator_y);
        assert!(
            separator.contains("123 matches (limit reached)"),
            "{separator}"
        );
        assert!(!separator.contains("+ign"), "{separator}");
    }

    #[test]
    fn picker_can_place_query_input_at_top() {
        let mut config = Config::default();
        config.picker.input_position = PickerInputPosition::Top;
        let editor = test_editor_with_config_and_size(config, Theme::default(), 80, 24);
        let items = vec!["alpha".to_string(), "bravo".to_string()];
        let mut picker = Picker::new(Some("Files".to_string()), &editor, &items, None);
        picker.search = "needle".to_string();
        let mut buffer = RenderBuffer::new(80, 24, &Style::default());

        picker.draw(&mut buffer).unwrap();

        let layout = picker.layout();
        assert!(render_row(&buffer, layout.query_y).contains("needle"));
        assert!(render_row(&buffer, layout.results.y).contains("alpha"));
        assert_eq!(picker.cursor_position().unwrap().1, layout.query_y);
    }

    #[test]
    fn preview_shortcuts_toggle_layout_without_losing_picker_state() {
        let editor = test_editor_with_theme_and_size(Theme::default(), 120, 24);
        let first = dynamic_item("one", "result-one.rs");
        let mut second = dynamic_item("two", "result-two.rs");
        second.preview = Some(PickerPreview::Text {
            text: "preview text".to_string(),
            language: None,
        });
        let mut picker = Picker::new_dynamic(
            Some("Files".to_string()),
            &editor,
            vec![first, second],
            15,
            PickerOptions {
                initial_query: "result".to_string(),
                initial_selection: Some("two".to_string()),
                ..PickerOptions::default()
            },
        );
        let split_width = picker.layout().results.width;
        let full_width = picker.width;

        for (event, preview_visible, result_width) in [
            (
                key(KeyCode::Char('p'), KeyModifiers::ALT),
                false,
                full_width,
            ),
            (key(KeyCode::F(4), KeyModifiers::NONE), true, split_width),
        ] {
            assert_eq!(
                picker.handle_event(&event),
                Some(KeyAction::Single(Action::Refresh))
            );
            let layout = picker.layout();
            assert_eq!(layout.preview.is_some(), preview_visible);
            assert_eq!(layout.results.width, result_width);
            assert_eq!(picker.list_bounds, Some(layout.results));
            assert_eq!(picker.search, "result");
            assert_eq!(picker.selected_dynamic_item().unwrap().id, "two");
        }
    }

    #[test]
    fn narrow_top_input_picker_stacks_files_then_preview() {
        let mut config = Config::default();
        config.picker.input_position = PickerInputPosition::Top;
        let editor = test_editor_with_config_and_size(config, Theme::default(), 50, 24);
        let mut item = dynamic_item("a", "result.rs");
        item.preview = Some(PickerPreview::Text {
            text: "preview text".to_string(),
            language: None,
        });
        let picker = Picker::new_dynamic(
            Some("Find in Files".to_string()),
            &editor,
            vec![item],
            15,
            PickerOptions::default(),
        );
        let mut buffer = RenderBuffer::new(50, 24, &Style::default());

        picker.draw(&mut buffer).unwrap();

        let layout = picker.layout();
        let preview = layout.preview.expect("preview layout");
        assert!(matches!(
            preview.divider,
            super::PickerDivider::Horizontal { .. }
        ));
        assert!(layout.results.y < preview.rect.y);
        assert!(render_row(&buffer, layout.results.y).contains("result.rs"));
        assert!(render_row(&buffer, preview.rect.y).contains("preview text"));
    }

    #[test]
    fn narrow_bottom_input_picker_stacks_preview_then_files() {
        let editor = test_editor_with_config_and_size(Config::default(), Theme::default(), 50, 24);
        let mut item = dynamic_item("a", "result.rs");
        item.preview = Some(PickerPreview::Text {
            text: "preview text".to_string(),
            language: None,
        });
        let picker = Picker::new_dynamic(
            Some("Find in Files".to_string()),
            &editor,
            vec![item],
            15,
            PickerOptions::default(),
        );
        let mut buffer = RenderBuffer::new(50, 24, &Style::default());

        picker.draw(&mut buffer).unwrap();

        let layout = picker.layout();
        let preview = layout.preview.expect("preview layout");
        assert!(matches!(
            preview.divider,
            super::PickerDivider::Horizontal { .. }
        ));
        assert!(preview.rect.y < layout.results.y);
        assert!(render_row(&buffer, preview.rect.y).contains("preview text"));
        assert!(render_row(&buffer, layout.results.y).contains("result.rs"));
    }

    #[test]
    fn picker_resize_preserves_query_and_recomputes_preview_layout() {
        let editor = test_editor_with_theme_and_size(Theme::default(), 120, 24);
        let mut item = dynamic_item("a", "result.rs");
        item.preview = Some(PickerPreview::Text {
            text: "preview text".to_string(),
            language: None,
        });
        let mut picker = Picker::new_dynamic(
            Some("Find in Files".to_string()),
            &editor,
            vec![item],
            15,
            PickerOptions {
                initial_query: "result".to_string(),
                ..PickerOptions::default()
            },
        );

        let wide_layout = picker.layout();
        assert!(matches!(
            wide_layout.preview.unwrap().divider,
            super::PickerDivider::Vertical { .. }
        ));

        assert!(picker.resize(80, 24));

        let narrow_layout = picker.layout();
        assert_eq!(picker.search, "result");
        assert_eq!(picker.width, 64);
        assert!(matches!(
            narrow_layout.preview.unwrap().divider,
            super::PickerDivider::Horizontal { .. }
        ));
    }

    #[test]
    fn compact_picker_uses_smaller_right_aligned_geometry() {
        let editor = test_editor_with_theme_and_size(Theme::default(), 120, 30);
        let items = vec!["Kanso Ink".to_string(), "Mocha".to_string()];
        let mut picker = Picker::new_live_with_options(
            Some("Themes".to_string()),
            &editor,
            &items,
            Some(21),
            LegacyPickerOptions {
                initial_selection: Some("Mocha".to_string()),
                presentation: PickerPresentation::Compact,
            },
        );

        assert_eq!(picker.width, 52);
        assert!((8..=14).contains(&picker.height));
        assert!(picker.height < editor.vheight() * 80 / 100);
        assert_eq!(picker.x, 66);
        assert!(picker.x > editor.vwidth() / 2);
        assert_eq!(
            select(&mut picker),
            Some(KeyAction::Multiple(vec![
                Action::CloseDialog,
                Action::Picked("Mocha".to_string(), Some(21)),
            ]))
        );
    }

    #[test]
    fn compact_picker_long_query_keeps_tail_cursor_and_right_border_visible() {
        let editor = test_editor();
        let mut picker = Picker::new_dynamic(
            Some("Items".to_string()),
            &editor,
            vec![dynamic_item("item", "item")],
            22,
            PickerOptions {
                initial_query: "prefix-0123456789-ABCDEFGHIJ-漢字-TAIL".to_string(),
                presentation: PickerPresentation::Compact,
                ..PickerOptions::default()
            },
        );
        let mut buffer = RenderBuffer::new(80, 24, &Style::default());

        picker.draw(&mut buffer).unwrap();

        let query_y = picker.layout().query_y;
        let row = render_row(&buffer, query_y);
        assert!(row.contains("TAIL"), "query row was: {row:?}");
        assert_eq!(row.chars().last(), Some('│'));
        let (cursor_x, cursor_y) = picker.cursor_position().unwrap();
        assert_eq!(cursor_y, query_y);
        assert!(cursor_x < 80);
        assert!(cursor_x <= picker.x + picker.width);

        assert!(picker.resize(48, 14));
        let mut buffer = RenderBuffer::new(48, 14, &Style::default());
        picker.draw(&mut buffer).unwrap();
        let row = render_row(&buffer, picker.layout().query_y);
        assert!(row.contains("TAIL"), "resized query row was: {row:?}");
        assert_eq!(row.chars().last(), Some('│'));
        assert!(picker.cursor_position().unwrap().0 < 48);
    }

    #[test]
    fn compact_picker_reserves_border_space_in_tiny_viewports() {
        let editor = test_editor_with_theme_and_size(Theme::default(), 32, 10);
        let picker = Picker::new_dynamic(
            Some("Items".to_string()),
            &editor,
            vec![dynamic_item("item", "item")],
            23,
            PickerOptions {
                presentation: PickerPresentation::Compact,
                ..PickerOptions::default()
            },
        );
        let mut buffer = RenderBuffer::new(32, 10, &Style::default());

        picker.draw(&mut buffer).unwrap();

        assert!(picker.x + picker.width + 2 <= 32);
        assert!(picker.y + picker.height < 10);
        let top = render_row(&buffer, picker.y);
        let bottom = render_row(&buffer, picker.y + picker.height);
        assert_eq!(top.chars().last(), Some('╮'));
        assert_eq!(bottom.chars().last(), Some('╯'));
    }

    #[test]
    fn picker_preview_does_not_overlap_result_rows() {
        let editor = test_editor_with_theme_and_size(Theme::default(), 120, 24);
        let mut item = dynamic_item("a", &"result".repeat(20));
        item.detail = Some("src/main.rs:10:2".to_string());
        item.preview = Some(PickerPreview::Text {
            text: "preview text".to_string(),
            language: None,
        });
        let picker = Picker::new_dynamic(
            /*title*/ Some("Find in Files".to_string()),
            &editor,
            vec![item],
            /*id*/ 15,
            PickerOptions::default(),
        );
        let mut buffer =
            RenderBuffer::new(/*width*/ 80, /*height*/ 24, &Style::default());

        picker.draw(&mut buffer).unwrap();

        let divider_x = picker.x + picker.width / 2;
        let result_row = render_row(&buffer, picker.y + 1);
        assert_eq!(result_row.chars().nth(divider_x), Some('│'));
        let result = result_row.chars().take(divider_x).collect::<String>();
        assert!(result.contains("src/main.rs:10:2"));
        let preview = result_row.chars().skip(divider_x + 1).collect::<String>();
        assert!(preview.contains("preview text"));
        assert!(!preview.contains("result"));
    }

    #[test]
    fn dynamic_picker_styles_result_parts_and_preserves_selection_background() {
        let file_color = Color::Rgb { r: 1, g: 2, b: 3 };
        let location_color = Color::Rgb { r: 4, g: 5, b: 6 };
        let content_color = Color::Rgb { r: 7, g: 8, b: 9 };
        let selection_color = Color::Rgb {
            r: 10,
            g: 11,
            b: 12,
        };
        let match_color = Color::Rgb {
            r: 13,
            g: 14,
            b: 15,
        };
        let mut theme = Theme::default();
        theme
            .colors
            .insert("peekViewResult.fileForeground".to_string(), file_color);
        theme
            .colors
            .insert("peekViewResult.lineForeground".to_string(), content_color);
        theme.colors.insert(
            "peekViewResult.selectionBackground".to_string(),
            selection_color,
        );
        theme.colors.insert(
            "peekViewResult.matchHighlightBackground".to_string(),
            match_color,
        );
        theme.gutter_style.fg = Some(location_color);
        let editor = test_editor_with_theme(theme.clone());
        let item = PickerItem {
            id: "result".to_string(),
            icon: None,
            label: "src/main.rs".to_string(),
            kind: Some("File".to_string()),
            annotation: Some(":7:3".to_string()),
            detail: Some("let needle = 1".to_string()),
            data: json!({}),
            matches: vec![],
            detail_matches: vec![[4, 10]],
            preview: None,
        };
        let picker = Picker::new_dynamic(
            /*title*/ Some("Find in Files".to_string()),
            &editor,
            vec![dynamic_item("selected", "selected"), item],
            /*id*/ 16,
            PickerOptions::default(),
        );
        let mut buffer =
            RenderBuffer::new(/*width*/ 120, /*height*/ 24, &Style::default());

        picker.draw(&mut buffer).unwrap();

        let selected_row_start = (picker.y + 1) * buffer.width + picker.x + 5;
        let row_start = (picker.y + 2) * buffer.width + picker.x + 5;
        let icon_start = (picker.y + 2) * buffer.width + picker.x + 3;
        let annotation_start = row_start + "src/main.rs ".len();
        let detail_start =
            (picker.y + 2) * buffer.width + picker.x + picker.width + 1 - "let needle = 1".len();
        assert_eq!(buffer.cells[icon_start].style.fg, Some(file_color));
        assert_eq!(
            buffer.cells[row_start].style.fg,
            theme.ui_style.picker_item.fg
        );
        assert_eq!(
            buffer.cells[annotation_start].style.fg,
            Some(location_color)
        );
        assert_eq!(buffer.cells[detail_start].style.fg, Some(content_color));
        let selected_bg = buffer.cells[selected_row_start].style.bg.unwrap();
        let surface_bg = theme.ui_style.picker_item.bg.unwrap();
        assert!(contrast_ratio(selected_bg, surface_bg) >= 3.0);
        assert_ne!(selected_bg, selection_color);
        assert_eq!(buffer.cells[detail_start + 4].style.bg, Some(match_color));
    }

    #[test]
    fn picker_builder_prioritizes_editor_owned_primary_labels() {
        let editor = test_editor_with_theme_and_size(Theme::default(), 80, 24);
        let label = "load_review_requested_pull_requests_for_scope";
        let mut item = dynamic_item("symbol", label);
        item.detail = Some("crates/editor/src/really/long/document.rs:174:10".into());
        let picker = Picker::builder()
            .title("Document Symbols")
            .structured_items(vec![item])
            .item_layout(super::PickerItemLayout::LabelFirst)
            .build(&editor);
        let mut buffer = RenderBuffer::new(80, 24, &Style::default());

        picker.draw(&mut buffer).unwrap();

        let row = render_row(&buffer, picker.layout().results.y);
        assert!(row.contains(label), "{row:?}");
    }

    #[test]
    fn document_symbol_picker_draws_tree_guides_and_aligns_numeric_positions() {
        let editor = test_editor_with_theme_and_size(Theme::default(), 140, 24);
        let picker = Picker::new_dynamic(
            Some("Document Symbols".to_string()),
            &editor,
            vec![
                document_symbol_item("outer", None, "outer", 7, 2),
                document_symbol_item("first", Some("outer"), "first_child", 28, 21),
                document_symbol_item("second", Some("outer"), "second_child", 109, 3),
                document_symbol_item("tail", None, "tail", 150, 5),
            ],
            41,
            PickerOptions {
                item_layout: super::PickerItemLayout::LabelFirst,
                ..PickerOptions::default()
            },
        );
        let mut buffer = RenderBuffer::new(140, 24, &Style::default());
        picker.draw(&mut buffer).unwrap();

        let rect = picker.layout().results;
        let rows = (0..4)
            .map(|index| render_row(&buffer, rect.y + index))
            .collect::<Vec<_>>();
        assert!(rows[0].contains("├╴"), "{:?}", rows[0]);
        assert!(rows[1].contains("│ ├╴"), "{:?}", rows[1]);
        assert!(rows[2].contains("│ └╴"), "{:?}", rows[2]);
        assert!(rows[3].contains("└╴"), "{:?}", rows[3]);
        for (row, expected) in rows.iter().zip(["  7: 2", " 28:21", "109: 3", "150: 5"]) {
            assert!(row.contains(expected), "{row:?}");
            assert_eq!(display_column(row, ":"), display_column(&rows[0], ":"));
        }
        assert_eq!(
            display_column(&rows[0], ":").unwrap() + 3,
            rect.x + rect.width
        );
    }

    #[test]
    fn disabled_picker_tree_guides_keep_positions_aligned() {
        let mut config = Config::default();
        config.picker.tree_guides = false;
        let editor = test_editor_with_config_and_size(config, Theme::default(), 100, 20);
        let picker = Picker::new_dynamic(
            Some("Document Symbols".to_string()),
            &editor,
            vec![
                document_symbol_item("first", None, "first_symbol", 7, 2),
                document_symbol_item("second", None, "second_symbol", 150, 21),
            ],
            42,
            PickerOptions {
                item_layout: super::PickerItemLayout::LabelFirst,
                ..PickerOptions::default()
            },
        );
        let mut buffer = RenderBuffer::new(100, 20, &Style::default());
        picker.draw(&mut buffer).unwrap();

        let rect = picker.layout().results;
        let first = render_row(&buffer, rect.y);
        let second = render_row(&buffer, rect.y + 1);
        assert!(!first.contains('├') && !first.contains('└'), "{first:?}");
        assert_eq!(
            display_column(&first, "first_symbol"),
            Some(rect.x + super::PICKER_ITEM_PREFIX_WIDTH)
        );
        assert!(first.contains("  7: 2"), "{first:?}");
        assert!(second.contains("150:21"), "{second:?}");
        assert_eq!(display_column(&first, ":"), display_column(&second, ":"));
    }

    #[test]
    fn document_symbol_positions_stop_at_the_preview_divider() {
        let editor = test_editor_with_theme_and_size(Theme::default(), 140, 24);
        let mut first = document_symbol_item("first", None, "first_symbol", 7, 2);
        first.preview = Some(PickerPreview::Text {
            text: "preview source".to_string(),
            language: None,
        });
        let picker = Picker::new_dynamic(
            Some("Document Symbols".to_string()),
            &editor,
            vec![
                first,
                document_symbol_item("second", None, "second_symbol", 150, 21),
            ],
            45,
            PickerOptions {
                item_layout: super::PickerItemLayout::LabelFirst,
                ..PickerOptions::default()
            },
        );
        let mut buffer = RenderBuffer::new(140, 24, &Style::default());
        picker.draw(&mut buffer).unwrap();

        let rect = picker.layout().results;
        let row = render_row(&buffer, rect.y);
        assert!(row.contains("  7: 2│preview source"), "{row:?}");
        assert_eq!(
            buffer.cells[rect.y * buffer.width + rect.x + rect.width].c,
            '│'
        );
    }

    #[test]
    fn document_symbol_tree_guides_preserve_names_in_narrow_viewports() {
        let editor = test_editor_with_theme_and_size(Theme::default(), 34, 18);
        let picker = Picker::new_dynamic(
            Some("Document Symbols".to_string()),
            &editor,
            vec![document_symbol_item(
                "first",
                None,
                "start_structured_turn",
                125,
                21,
            )],
            46,
            PickerOptions {
                item_layout: super::PickerItemLayout::LabelFirst,
                ..PickerOptions::default()
            },
        );
        let mut buffer = RenderBuffer::new(34, 18, &Style::default());
        picker.draw(&mut buffer).unwrap();

        let rect = picker.layout().results;
        let row = render_row(&buffer, rect.y);
        assert!(row.contains("└╴"), "{row:?}");
        assert!(row.contains("start_structured_turn"), "{row:?}");
        assert!(!row.contains("125:21"), "{row:?}");
        assert_eq!(
            buffer.cells[rect.y * buffer.width + rect.x + rect.width].c,
            '│'
        );
    }

    #[test]
    fn document_symbol_tree_guides_update_with_batched_items() {
        let editor = test_editor_with_theme_and_size(Theme::default(), 100, 20);
        let mut picker = Picker::new_dynamic(
            Some("Document Symbols".to_string()),
            &editor,
            vec![document_symbol_item("first", None, "first_symbol", 7, 2)],
            43,
            PickerOptions {
                item_layout: super::PickerItemLayout::LabelFirst,
                ..PickerOptions::default()
            },
        );
        let mut buffer = RenderBuffer::new(100, 20, &Style::default());
        picker.draw(&mut buffer).unwrap();
        assert!(render_row(&buffer, picker.layout().results.y).contains("└╴"));

        assert!(picker.apply_update(
            43,
            PickerUpdate::Items(vec![
                document_symbol_item("first", None, "first_symbol", 7, 2),
                document_symbol_item("second", None, "second_symbol", 150, 21),
            ]),
        ));
        let mut updated = RenderBuffer::new(100, 20, &Style::default());
        picker.draw(&mut updated).unwrap();
        let rect = picker.layout().results;
        assert!(render_row(&updated, rect.y).contains("├╴"));
        assert!(render_row(&updated, rect.y + 1).contains("└╴"));

        picker.filter("second");
        let mut filtered = RenderBuffer::new(100, 20, &Style::default());
        picker.draw(&mut filtered).unwrap();
        let row = render_row(&filtered, picker.layout().results.y);
        assert!(row.contains("└╴"), "{row:?}");
        assert!(row.contains("150:21"), "{row:?}");
    }

    #[test]
    fn document_symbol_tree_guides_use_ascii_fallback() {
        let mut config = Config::default();
        config.picker.icons.style = PickerIconStyle::Ascii;
        let editor = test_editor_with_config_and_size(config, Theme::default(), 100, 20);
        let picker = Picker::new_dynamic(
            Some("Document Symbols".to_string()),
            &editor,
            vec![
                document_symbol_item("first", None, "first_symbol", 7, 2),
                document_symbol_item("second", None, "second_symbol", 150, 21),
            ],
            44,
            PickerOptions {
                item_layout: super::PickerItemLayout::LabelFirst,
                ..PickerOptions::default()
            },
        );
        let mut buffer = RenderBuffer::new(100, 20, &Style::default());
        picker.draw(&mut buffer).unwrap();

        let rect = picker.layout().results;
        assert!(render_row(&buffer, rect.y).contains("|-"));
        assert!(render_row(&buffer, rect.y + 1).contains("`-"));
    }

    #[test]
    fn label_first_picker_keeps_model_names_and_aligns_secondary_columns() {
        let editor = test_editor_with_theme_and_size(Theme::default(), 120, 30);
        let labels = ["GPT-5.6-Sol-OAI", "GPT-5.6-Sol", "漢字 model"];
        let items = labels
            .iter()
            .enumerate()
            .map(|(index, label)| {
                let mut item = dynamic_item(&index.to_string(), label);
                item.annotation = (index == 1).then(|| "Current".to_string());
                item.detail = Some(format!(
                    "Description {index} that should yield to the full model name"
                ));
                item
            })
            .collect();
        let mut picker = Picker::new_dynamic(
            Some("Agent model".into()),
            &editor,
            items,
            24,
            PickerOptions {
                item_layout: super::PickerItemLayout::LabelFirst,
                presentation: PickerPresentation::Compact,
                ..PickerOptions::default()
            },
        );
        let mut buffer = RenderBuffer::new(120, 30, &Style::default());
        picker.draw(&mut buffer).unwrap();
        let rows = (0..labels.len())
            .map(|index| render_row(&buffer, picker.layout().results.y + index))
            .collect::<Vec<_>>();
        let assert_label = |buffer: &RenderBuffer, x: usize, y: usize, label: &str| {
            let mut column = x;
            for character in label.chars() {
                assert_eq!(buffer.cells[y * buffer.width + column].c, character);
                column += display_width(&character.to_string());
            }
        };
        // RenderBuffer stores a continuation cell for each wide character.
        // Compare cell positions, not the display width of that debug string.
        let description_column = |row: &str| {
            row.find("Description")
                .map(|index| row[..index].chars().count())
        };
        for (index, (row, label)) in rows.iter().zip(labels).enumerate() {
            assert_label(
                &buffer,
                picker.layout().results.x + super::PICKER_ITEM_PREFIX_WIDTH,
                picker.layout().results.y + index,
                label,
            );
            assert_eq!(description_column(row), description_column(&rows[0]));
        }
        assert!(rows[1].contains("Current"));
        assert!(picker.resize(40, 30));
        let mut narrow = RenderBuffer::new(40, 30, &Style::default());
        picker.draw(&mut narrow).unwrap();
        for (index, label) in labels.into_iter().enumerate() {
            let row = render_row(&narrow, picker.layout().results.y + index);
            assert_label(
                &narrow,
                picker.layout().results.x + super::PICKER_ITEM_PREFIX_WIDTH,
                picker.layout().results.y + index,
                label,
            );
            assert!(!row.contains("Description"), "{row:?}");
        }
        assert!(picker.resize(22, 30));
        let mut tiny = RenderBuffer::new(22, 30, &Style::default());
        picker.draw(&mut tiny).unwrap();
        let row = render_row(&tiny, picker.layout().results.y);
        assert!(row.contains(labels[0]), "{row:?}");
        assert!(!row.contains("Current"));
        assert!(row.ends_with('│'), "{row:?}");
    }

    #[test]
    fn loading_picker_updates_keep_the_query_and_visible_selection() {
        let editor = test_editor();
        let mut picker = Picker::new_dynamic(
            Some("Agent model".into()),
            &editor,
            vec![],
            27,
            PickerOptions {
                busy: true,
                status: Some("Loading models…".into()),
                item_layout: super::PickerItemLayout::LabelFirst,
                ..PickerOptions::default()
            },
        );
        assert!(picker.apply_update(27, PickerUpdate::Query("second".into())));
        assert!(picker.apply_update(
            27,
            PickerUpdate::Items(vec![
                dynamic_item("first", "First"),
                dynamic_item("second", "Second")
            ])
        ));
        assert!(picker.apply_update(27, PickerUpdate::Selection("first".into())));
        assert!(picker.apply_update(27, PickerUpdate::Busy(false)));
        assert_eq!(picker.search, "second");
        assert_eq!(picker.selected_dynamic_item().unwrap().id, "second");
        assert!(picker.busy_since.is_none());
    }

    #[test]
    fn label_first_picker_checkmark_uses_existing_prefix_space() {
        let editor = test_editor_with_theme_and_size(Theme::default(), 120, 30);
        let mut first = dynamic_item("first", "GPT-5.6-Sol-OAI");
        first.detail = Some("Description one".into());
        let mut current = dynamic_item("current", "GPT-5.6-Sol");
        current.icon = Some(PickerIcon::Text("✓".into()));
        current.detail = Some("Description two".into());
        let picker = Picker::new_dynamic(
            Some("Agent model".into()),
            &editor,
            vec![first, current],
            26,
            PickerOptions {
                item_layout: super::PickerItemLayout::LabelFirst,
                presentation: PickerPresentation::Compact,
                ..PickerOptions::default()
            },
        );
        let mut buffer = RenderBuffer::new(120, 30, &Style::default());
        picker.draw(&mut buffer).unwrap();
        let rect = picker.layout().results;
        let first = render_row(&buffer, rect.y);
        let current = render_row(&buffer, rect.y + 1);
        assert_eq!(buffer.cells[rect.y * buffer.width + rect.x].c, '›');
        assert_eq!(
            buffer.cells[(rect.y + 1) * buffer.width + rect.x + 2].c,
            '✓'
        );
        let description_x = rect.x
            + super::PICKER_ITEM_PREFIX_WIDTH
            + display_width("GPT-5.6-Sol-OAI")
            + super::INTRINSIC_COLUMN_GAP;
        assert_eq!(display_column(&first, "Description"), Some(description_x));
        assert_eq!(display_column(&current, "Description"), Some(description_x));
        assert!(!current.contains("Current"));
    }

    #[test]
    fn label_first_picker_columns_stay_aligned_across_pages() {
        let editor = test_editor_with_theme_and_size(Theme::default(), 120, 18);
        let mut items = (0..24)
            .map(|index| {
                let mut item = dynamic_item(&index.to_string(), &format!("Model {index}"));
                item.detail = Some("Description".into());
                item
            })
            .collect::<Vec<_>>();
        items[20].label = "Longest model on the next page".into();
        let mut picker = Picker::new_dynamic(
            None,
            &editor,
            items,
            25,
            PickerOptions {
                item_layout: super::PickerItemLayout::LabelFirst,
                ..PickerOptions::default()
            },
        );
        let width = picker
            .layout()
            .results
            .width
            .saturating_sub(super::PICKER_ITEM_PREFIX_WIDTH);
        assert!(picker.label_first_column_widths.get().is_none());
        let columns = picker.label_first_columns(picker.dynamic_items.as_ref().unwrap(), width);
        assert!(picker.label_first_column_widths.get().is_some());
        picker.list.set_selected_index(20);
        assert_eq!(
            columns,
            picker.label_first_columns(picker.dynamic_items.as_ref().unwrap(), width)
        );
        assert_eq!(
            columns.label,
            display_width("Longest model on the next page")
        );
        picker.filter("Model 1");
        assert!(picker.label_first_column_widths.get().is_none());
        assert!(
            picker
                .label_first_columns(picker.dynamic_items.as_ref().unwrap(), width)
                .label
                < columns.label
        );
    }

    #[test]
    fn dynamic_picker_preserves_label_before_truncating_annotation() {
        let editor = test_editor_with_theme_and_size(Theme::default(), 100, 30);
        let mut item = dynamic_item("macchiato", "Catppuccin Macchiato");
        item.annotation = Some("catppuccin-macchiato.json".to_string());
        item.detail = Some("embedded".to_string());
        let picker = Picker::new_dynamic(
            Some("Themes".to_string()),
            &editor,
            vec![item],
            17,
            PickerOptions {
                presentation: PickerPresentation::Compact,
                ..PickerOptions::default()
            },
        );
        let mut buffer = RenderBuffer::new(100, 30, &Style::default());

        picker.draw(&mut buffer).unwrap();

        let row = render_row(&buffer, picker.y + 1);
        assert!(row.contains("Catppuccin Macchiato "));
        assert!(!row.contains("Catppuccin Macchiatocatppuccin"));
        assert!(!row.contains("catppuccin-macchiato.json"));
        assert!(row.contains("embedded"));
    }

    #[test]
    fn file_match_rows_keep_the_filename_visible_before_match_text() {
        let editor = test_editor();
        let mut item = dynamic_item("match", "default_config.toml");
        item.kind = Some("FileMatch".to_string());
        item.annotation = Some("crates/config/:10:2".to_string());
        item.detail = Some(
            "# Name of the VSCode theme to use. The theme file should remain readable".to_string(),
        );
        item.data = json!({
            "location": {
                "path": "crates/config/default_config.toml"
            }
        });
        let picker = Picker::new_dynamic(
            Some("Find in Files".to_string()),
            &editor,
            vec![item],
            20,
            PickerOptions::default(),
        );
        let mut buffer = RenderBuffer::new(80, 24, &Style::default());

        picker.draw(&mut buffer).unwrap();

        let row = render_row(&buffer, picker.y + 1);
        assert!(row.contains("default_config.toml"), "{row:?}");
        assert!(row.contains("# Name of"), "{row:?}");
    }

    #[test]
    fn structured_command_picker_aligns_fields_filters_noise_and_selects_by_id() {
        let editor = test_editor_with_theme_and_size(Theme::default(), 120, 24);
        let items = vec![
            PickerItem {
                id: "git.open".to_string(),
                icon: None,
                label: "Open Git dashboard".to_string(),
                kind: Some("Command".to_string()),
                annotation: Some("Git   ".to_string()),
                detail: Some("Space G    :GitDashboard".to_string()),
                data: json!({
                    "description": "Inspect workspace changes",
                    "aliases": ["source control"],
                    "shortcuts": ["Space G"],
                    "primary_shortcut": "Space G",
                    "colon": ":GitDashboard",
                }),
                matches: Vec::new(),
                detail_matches: Vec::new(),
                preview: None,
            },
            PickerItem {
                id: "other.open".to_string(),
                icon: None,
                label: "Open dashboard".to_string(),
                kind: Some("Command".to_string()),
                annotation: Some("Other ".to_string()),
                detail: Some("           :Other".to_string()),
                data: json!({
                    "description": "Get information together",
                    "aliases": [],
                    "shortcuts": [],
                    "primary_shortcut": "",
                    "colon": ":Other",
                }),
                matches: Vec::new(),
                detail_matches: Vec::new(),
                preview: None,
            },
            PickerItem {
                id: "tree.toggle".to_string(),
                icon: None,
                label: "Toggle file tree".to_string(),
                kind: Some("Command".to_string()),
                annotation: Some("File  ".to_string()),
                detail: Some("Ctrl-e".to_string()),
                data: json!({
                    "description": "Show or hide the workspace file tree",
                    "aliases": [],
                    "shortcuts": ["Ctrl-e"],
                    "primary_shortcut": "Ctrl-e",
                    "colon": null,
                }),
                matches: Vec::new(),
                detail_matches: Vec::new(),
                preview: None,
            },
        ];
        let mut picker = Picker::builder()
            .title("Commands")
            .structured_items(items)
            .filter_action(crate::command_palette::filter_score)
            .select_action(Action::Print)
            .placeholder("Type a command")
            .build(&editor);
        let mut buffer = RenderBuffer::new(120, 24, &Style::default());

        picker.draw(&mut buffer).unwrap();
        let first = render_row(&buffer, picker.y + 1);
        let second = render_row(&buffer, picker.y + 2);
        let third = render_row(&buffer, picker.y + 3);
        assert!(first.contains("Git    Open Git dashboard"), "{first:?}");
        assert!(second.contains("Other  Open dashboard"), "{second:?}");
        assert!(third.contains("File   Toggle file tree"), "{third:?}");
        assert!(first.contains("Space G  :GitDashboard"), "{first:?}");
        assert_eq!(
            display_column(&first, ":GitDashboard"),
            display_column(&second, ":Other")
        );
        assert_eq!(
            display_column(&first, "Space G"),
            display_column(&third, "Ctrl-e")
        );
        assert!(render_row(&buffer, picker.layout().separator_y)
            .contains("Inspect workspace changes · 3/3 commands"));

        picker.set_search("other".to_string());
        picker.draw(&mut buffer).unwrap();
        let other = render_row(&buffer, picker.y + 1);
        assert!(other.contains("Other  Open dashboard  :Other"), "{other:?}");

        picker.set_search("git".to_string());
        picker.draw(&mut buffer).unwrap();

        assert_eq!(picker.visible_dynamic_items.len(), 1);
        assert!(render_row(&buffer, picker.y + 1).contains("Open Git dashboard"));
        assert!(!render_row(&buffer, picker.y + 2).contains("Open dashboard"));
        assert_eq!(
            select(&mut picker),
            Some(KeyAction::Multiple(vec![
                Action::CloseDialog,
                Action::Print("git.open".to_string()),
            ]))
        );
    }

    #[test]
    fn structured_command_picker_drops_colon_commands_before_truncating_actions() {
        let editor = test_editor_with_theme_and_size(Theme::default(), 80, 24);
        let items = vec![
            PickerItem {
                id: "agent.cancel".to_string(),
                icon: None,
                label: "Cancel agent request".to_string(),
                kind: Some("Command".to_string()),
                annotation: Some("Agent ".to_string()),
                detail: Some("Space A         :AgentCancel".to_string()),
                data: json!({
                    "shortcuts": ["Space A"],
                    "primary_shortcut": "Space A",
                    "colon": ":AgentCancel",
                }),
                matches: Vec::new(),
                detail_matches: Vec::new(),
                preview: None,
            },
            PickerItem {
                id: "buffer.next".to_string(),
                icon: None,
                label: "Next buffer".to_string(),
                kind: Some("Command".to_string()),
                annotation: Some("Buffer".to_string()),
                detail: Some("Space Space +1  :bn".to_string()),
                data: json!({
                    "shortcuts": ["Space Space", "Space n"],
                    "primary_shortcut": "Space Space +1",
                    "colon": ":bn",
                }),
                matches: Vec::new(),
                detail_matches: Vec::new(),
                preview: None,
            },
            PickerItem {
                id: "edit.join-preserve".to_string(),
                icon: None,
                label: "Join lines without trimming".to_string(),
                kind: Some("Command".to_string()),
                annotation: Some("Edit  ".to_string()),
                detail: Some("g J             :join!".to_string()),
                data: json!({
                    "shortcuts": ["g J"],
                    "primary_shortcut": "g J",
                    "colon": ":join!",
                }),
                matches: Vec::new(),
                detail_matches: Vec::new(),
                preview: None,
            },
        ];
        let picker = Picker::builder()
            .title("Commands")
            .structured_items(items)
            .build(&editor);
        let mut buffer = RenderBuffer::new(80, 24, &Style::default());

        picker.draw(&mut buffer).unwrap();

        let first = render_row(&buffer, picker.y + 1);
        let second = render_row(&buffer, picker.y + 2);
        let third = render_row(&buffer, picker.y + 3);
        assert!(first.contains("Agent   Cancel agent request"), "{first:?}");
        assert!(second.contains("Buffer  Next buffer"), "{second:?}");
        assert!(
            third.contains("Edit    Join lines without trimming"),
            "{third:?}"
        );
        assert!(first.contains("Space A"), "{first:?}");
        assert!(second.contains("Space Space +1"), "{second:?}");
        assert!(third.contains("g J"), "{third:?}");
        assert_eq!(
            display_column(&first, "Space A"),
            display_column(&second, "Space Space +1")
        );
        assert_eq!(
            display_column(&first, "Space A"),
            display_column(&third, "g J")
        );
        assert!(!first.contains(":AgentCancel"), "{first:?}");
        assert!(!second.contains(":bn"), "{second:?}");
        assert!(!third.contains(":join!"), "{third:?}");
    }

    #[test]
    fn structured_command_picker_hides_shortcuts_when_actions_need_the_space() {
        let editor = test_editor_with_theme_and_size(Theme::default(), 64, 24);
        let items = vec![
            PickerItem {
                id: "buffer.next".to_string(),
                icon: None,
                label: "Next buffer".to_string(),
                kind: Some("Command".to_string()),
                annotation: Some("Buffer".to_string()),
                detail: Some("Space Space +1  :bn".to_string()),
                data: json!({
                    "shortcuts": ["Space Space", "Space n"],
                    "primary_shortcut": "Space Space +1",
                    "colon": ":bn",
                }),
                matches: Vec::new(),
                detail_matches: Vec::new(),
                preview: None,
            },
            PickerItem {
                id: "edit.join-preserve".to_string(),
                icon: None,
                label: "Join lines without trimming".to_string(),
                kind: Some("Command".to_string()),
                annotation: Some("Edit  ".to_string()),
                detail: Some("g J             :join!".to_string()),
                data: json!({
                    "shortcuts": ["g J"],
                    "primary_shortcut": "g J",
                    "colon": ":join!",
                }),
                matches: Vec::new(),
                detail_matches: Vec::new(),
                preview: None,
            },
        ];
        let picker = Picker::builder()
            .title("Commands")
            .structured_items(items)
            .build(&editor);
        let mut buffer = RenderBuffer::new(64, 24, &Style::default());

        picker.draw(&mut buffer).unwrap();

        let first = render_row(&buffer, picker.y + 1);
        let second = render_row(&buffer, picker.y + 2);
        assert!(first.contains("Buffer  Next buffer"), "{first:?}");
        assert!(
            second.contains("Edit    Join lines without trimming"),
            "{second:?}"
        );
        assert!(!first.contains("Space Space +1"), "{first:?}");
        assert!(!second.contains("g J"), "{second:?}");
        assert!(!first.contains(":bn"), "{first:?}");
        assert!(!second.contains(":join!"), "{second:?}");
    }

    #[test]
    fn picker_theme_update_restyles_open_picker_without_losing_query() {
        let editor = test_editor();
        let mut picker = Picker::new_dynamic(
            Some("Themes".to_string()),
            &editor,
            vec![dynamic_item("theme", "Lackluster")],
            18,
            PickerOptions::default(),
        );
        picker.search = "lack".to_string();
        let popup_bg = Color::Rgb { r: 1, g: 2, b: 3 };
        let border_fg = Color::Rgb { r: 4, g: 5, b: 6 };
        let prompt_fg = Color::Rgb { r: 7, g: 8, b: 9 };
        let mut theme = Theme::default();
        theme.ui_style.popup.bg = Some(popup_bg);
        theme.ui_style.popup_border.fg = Some(border_fg);
        theme.ui_style.picker_prompt.fg = Some(prompt_fg);

        picker.set_theme(&theme);
        let mut buffer = RenderBuffer::new(80, 24, &Style::default());
        picker.draw(&mut buffer).unwrap();

        let border = &buffer.cells[picker.y * buffer.width + picker.x];
        let prompt = &buffer.cells[picker.layout().query_y * buffer.width + picker.x + 3];
        assert_eq!(picker.search, "lack");
        assert_eq!(border.style.fg, Some(border_fg));
        assert_eq!(prompt.style.fg, Some(prompt_fg));
        assert_eq!(picker.theme.ui_style.popup.bg, Some(popup_bg));
    }

    #[test]
    fn location_preview_can_use_an_unsaved_buffer_snapshot() {
        let editor = test_editor();
        let path = "/tmp/red-unsaved-preview.py".to_string();
        let contents = "value = 'unsaved'\n".to_string();
        let picker = Picker::builder()
            .structured_items(vec![dynamic_item("diagnostic", "diagnostic")])
            .location_preview_contents(HashMap::from([(path.clone(), Rope::from_str(&contents))]))
            .build(&editor);

        let preview = picker.location_preview(&path, Some(0), 0, 10);

        assert_eq!(preview.text.as_ref(), contents);
        assert!(preview.complete);
        assert_eq!(preview.first_line, 0);
    }

    #[test]
    fn callback_picker_location_preview_uses_an_open_buffer_snapshot() {
        let editor = test_editor();
        let path = "/tmp/red-callback-unsaved-preview.rs".to_string();
        let mut item = dynamic_item(&path, "unsaved.rs");
        item.kind = Some("FilePath".to_string());
        item.preview = Some(PickerPreview::Location {
            path: path.clone(),
            line: Some(0),
            column: Some(0),
            matches: Vec::new(),
        });
        let mut picker = Picker::new_callback(
            Some("Buffers".to_string()),
            &editor,
            vec![item],
            PickerHandle::from_raw(49),
            PickerOptions::default(),
        );
        picker.set_location_preview_contents(HashMap::from([(
            path.clone(),
            Rope::from_str("let unsaved = true;\n"),
        )]));

        let preview = picker.location_preview(&path, Some(0), 0, 10);

        assert_eq!(preview.text.as_ref(), "let unsaved = true;\n");
    }

    #[test]
    fn unsaved_contents_reach_a_picker_that_opened_before_its_items() {
        let editor = test_editor();
        let path = "/tmp/red-late-unsaved-preview.rs".to_string();
        let handle = PickerHandle::from_raw(50);
        let mut picker = Picker::new_callback(
            Some("Document Symbols".to_string()),
            &editor,
            Vec::new(),
            handle,
            PickerOptions::default(),
        );
        let contents = Rope::from_str("let unsaved = true;\n");

        assert!(picker.apply_update(
            handle.get(),
            PickerUpdate::PreviewContents(HashMap::from([(path.clone(), contents)])),
        ));

        let preview = picker.location_preview(&path, Some(0), 0, 10);
        assert_eq!(preview.text.as_ref(), "let unsaved = true;\n");
    }

    #[test]
    fn unsaved_buffer_snapshot_keeps_large_location_preview_bounded() {
        const FOCUS_LINE: usize = 4_000;

        let editor = test_editor();
        let path = "/tmp/red-large-unsaved-preview.py".to_string();
        let mut contents = String::new();
        for line in 0..5_000 {
            if line == FOCUS_LINE {
                contents.push_str("unsaved diagnostic location\n");
            } else {
                contents.push_str(&format!("line {line:04} {}\n", "x".repeat(64)));
            }
        }
        assert!(contents.len() > super::MAX_UNFOCUSED_PREVIEW_BYTES as usize);
        let picker = Picker::builder()
            .structured_items(vec![dynamic_item("diagnostic", "diagnostic")])
            .location_preview_contents(HashMap::from([(path.clone(), Rope::from_str(&contents))]))
            .build(&editor);

        let preview = picker.location_preview(&path, Some(FOCUS_LINE), 0, 10);

        assert!(!preview.complete);
        assert!(preview.text.len() <= super::MAX_UNFOCUSED_PREVIEW_BYTES as usize);
        assert!(preview.text.contains("unsaved diagnostic location"));
        assert_eq!(preview.first_line, FOCUS_LINE - 5);
    }

    #[test]
    fn diagnostic_kinds_have_icons_in_every_visible_icon_style() {
        assert_eq!(picker_kind_icon("Info", PickerIconStyle::Unicode), "ℹ");
        assert_eq!(picker_kind_icon("Hint", PickerIconStyle::NerdFont), "");
        assert_eq!(picker_kind_icon("Diagnostic", PickerIconStyle::Ascii), "d");
        assert_eq!(picker_kind_icon("Error", PickerIconStyle::None), "");
    }

    #[test]
    fn command_area_kinds_have_icons_in_every_visible_icon_style() {
        for (kind, nerd_font, unicode, ascii) in [
            ("CommandAgent", "󰚩", "✦", "A"),
            ("CommandBuffer", "󰓩", "▣", "B"),
            ("CommandDebug", "", "⚙", "D"),
            ("CommandEdit", "", "✎", "E"),
            ("CommandEditor", "", "⌘", ":"),
            ("CommandExtensions", "", "▦", "X"),
            ("CommandFile", "", "▤", "F"),
            ("CommandGit", "", "⑂", "G"),
            ("CommandLsp", "", "λ", "L"),
            ("CommandPanel", "", "▥", "P"),
            ("CommandSearch", "", "⌕", "/"),
            ("CommandView", "", "◉", "V"),
            ("CommandWindow", "", "□", "W"),
        ] {
            for (style, expected) in [
                (PickerIconStyle::NerdFont, nerd_font),
                (PickerIconStyle::Unicode, unicode),
                (PickerIconStyle::Ascii, ascii),
            ] {
                let actual = picker_kind_icon(kind, style);
                assert_eq!(actual, expected, "{kind} in {style:?}");
                assert!(display_width(actual) <= PICKER_ICON_WIDTH);
            }
            assert_eq!(picker_kind_icon(kind, PickerIconStyle::None), "");
        }
    }

    #[test]
    fn semantic_picker_icon_round_trips_through_json() {
        let icon = PickerIcon::Symbol {
            kind: "CommandGit".to_string(),
            role: Some("Command".to_string()),
        };
        let encoded = serde_json::to_value(&icon).unwrap();

        assert_eq!(
            encoded,
            json!({
                "kind": "CommandGit",
                "role": "Command",
            })
        );
        assert_eq!(serde_json::from_value::<PickerIcon>(encoded).unwrap(), icon);
    }

    #[test]
    fn semantic_picker_icon_follows_the_configured_icon_style() {
        for (style, expected) in [
            (PickerIconStyle::NerdFont, ""),
            (PickerIconStyle::Unicode, "⑂"),
            (PickerIconStyle::Ascii, "G"),
        ] {
            let mut config = Config::default();
            config.picker.icons.style = style;
            let editor = test_editor_with_config_and_size(config, Theme::default(), 80, 24);
            let mut item = dynamic_item("git", "Open Git dashboard");
            item.kind = Some("Command".to_string());
            item.icon = Some(PickerIcon::Symbol {
                kind: "CommandGit".to_string(),
                role: Some("Command".to_string()),
            });
            let picker = Picker::new_dynamic(
                Some("Commands".to_string()),
                &editor,
                vec![item],
                18,
                PickerOptions::default(),
            );
            let mut buffer = RenderBuffer::new(80, 24, &Style::default());

            picker.draw(&mut buffer).unwrap();

            let row = render_row(&buffer, picker.y + 1);
            assert!(row.contains(expected), "{style:?}: {row:?}");
            assert!(row.contains("Open Git dashboard"), "{style:?}: {row:?}");
            assert!(picker
                .prompt_status()
                .is_some_and(|status| status.contains("1/1 commands")));
        }
    }

    #[test]
    fn dynamic_picker_uses_symbol_kind_theme_scope_for_icon() {
        let function_color = Color::Rgb {
            r: 31,
            g: 32,
            b: 33,
        };
        let mut theme = Theme::default();
        theme.token_styles.push(TokenStyle {
            name: Some("functions".to_string()),
            scope: vec!["entity.name.function".to_string()],
            style: Style {
                fg: Some(function_color),
                ..Style::default()
            },
        });
        let editor = test_editor_with_theme(theme);
        let mut item = dynamic_item("render", "render");
        item.kind = Some("Function".to_string());
        let picker = Picker::new_dynamic(
            Some("Workspace Symbols".to_string()),
            &editor,
            vec![dynamic_item("selected", "selected"), item],
            18,
            PickerOptions::default(),
        );
        let mut buffer = RenderBuffer::new(80, 24, &Style::default());

        picker.draw(&mut buffer).unwrap();

        let icon_start = (picker.y + 2) * buffer.width + picker.x + 3;
        let label_start = (picker.y + 2) * buffer.width + picker.x + 5;
        assert_eq!(buffer.cells[icon_start].text, "󰊕");
        assert_eq!(buffer.cells[icon_start].style.fg, Some(function_color));
        assert_eq!(
            buffer.cells[label_start].style.fg,
            editor.theme.ui_style.picker_item.fg
        );
    }

    #[test]
    fn picker_icon_style_switches_between_unicode_ascii_and_hidden() {
        for (style, expected, unexpected) in [
            (PickerIconStyle::Unicode, "λ", "fn"),
            (PickerIconStyle::Ascii, "fn", "λ"),
            (PickerIconStyle::None, "render", "λ"),
        ] {
            let mut config = Config::default();
            config.picker.icons.style = style;
            let editor = test_editor_with_config_and_size(config, Theme::default(), 80, 24);
            let mut item = dynamic_item("render", "render");
            item.kind = Some("Function".to_string());
            let picker = Picker::new_dynamic(
                Some("Workspace Symbols".to_string()),
                &editor,
                vec![item],
                18,
                PickerOptions::default(),
            );
            let mut buffer = RenderBuffer::new(80, 24, &Style::default());

            picker.draw(&mut buffer).unwrap();

            let row = render_row(&buffer, picker.y + 1);
            assert!(row.contains(expected), "{style:?}: {row:?}");
            assert!(!row.contains(unexpected), "{style:?}: {row:?}");
        }
    }

    #[test]
    fn file_icons_follow_extension_and_configured_icon_style() {
        assert_eq!(
            picker_file_icon("crates/husk/src/lib.rs", PickerIconStyle::Unicode),
            "ⓡ"
        );
        assert_eq!(
            picker_file_icon("default_config.toml", PickerIconStyle::NerdFont),
            ""
        );
        assert_eq!(
            picker_file_icon("Cargo.lock", PickerIconStyle::NerdFont),
            ""
        );
        assert_eq!(
            picker_file_icon("README.md", PickerIconStyle::NerdFont),
            "󰂺"
        );
        assert_eq!(
            picker_file_icon("AGENTS.md", PickerIconStyle::NerdFont),
            ""
        );
        assert_eq!(picker_file_icon("LICENSE", PickerIconStyle::NerdFont), "");
        assert_eq!(
            picker_file_icon("src/plugin.hk", PickerIconStyle::NerdFont),
            "󰈔"
        );
        assert_eq!(
            picker_file_icon("docs/README.md", PickerIconStyle::Ascii),
            "MD"
        );
        assert_eq!(picker_file_icon("LICENSE", PickerIconStyle::Unicode), "▤");
        assert_eq!(
            picker_file_icon_color("src/lib.rs"),
            Some(Color::Rgb {
                r: 222,
                g: 165,
                b: 132,
            })
        );
    }

    #[test]
    fn file_rows_with_stable_ids_use_the_path_for_their_icon() {
        let editor = test_editor();
        let mut item = dynamic_item("buffer:41", "main.rs");
        item.kind = Some("FilePath".to_string());
        item.data = json!({
            "path": "/workspace/src/main.rs",
            "search_path": "src/main.rs",
        });
        let picker = Picker::new_dynamic(
            Some("Buffers".to_string()),
            &editor,
            vec![item.clone()],
            41,
            PickerOptions::default(),
        );

        assert_eq!(
            picker.item_icon(&item),
            picker_file_icon("/workspace/src/main.rs", editor.picker_icons().style)
        );
    }

    #[test]
    fn explicit_picker_icon_uses_its_role_without_coloring_the_label() {
        let error_color = Color::Rgb {
            r: 220,
            g: 40,
            b: 50,
        };
        let mut theme = Theme::default();
        theme
            .colors
            .insert("editorError.foreground".to_string(), error_color);
        let editor = test_editor_with_theme(theme.clone());
        let mut item = dynamic_item("danger", "Discard changes");
        item.icon = Some(PickerIcon::Styled {
            text: "−".to_string(),
            role: Some("error".to_string()),
        });
        let picker = Picker::new_dynamic(
            Some("Confirm".to_string()),
            &editor,
            vec![dynamic_item("selected", "Cancel"), item],
            19,
            PickerOptions::default(),
        );
        let mut buffer = RenderBuffer::new(80, 24, &Style::default());

        picker.draw(&mut buffer).unwrap();

        let icon_start = (picker.y + 2) * buffer.width + picker.x + 3;
        let label_start = (picker.y + 2) * buffer.width + picker.x + 5;
        assert_eq!(buffer.cells[icon_start].text, "−");
        assert_eq!(buffer.cells[icon_start].style.fg, Some(error_color));
        assert_eq!(
            buffer.cells[label_start].style.fg,
            theme.ui_style.picker_item.fg
        );
    }

    #[test]
    fn picker_preview_highlights_the_focused_line_and_utf8_byte_match() {
        let line_color = Color::Rgb {
            r: 21,
            g: 22,
            b: 23,
        };
        let match_color = Color::Rgb {
            r: 24,
            g: 25,
            b: 26,
        };
        let mut theme = Theme {
            line_highlight_style: Some(Style {
                bg: Some(line_color),
                ..Style::default()
            }),
            ..Theme::default()
        };
        theme.colors.insert(
            "peekViewEditor.matchHighlightBackground".to_string(),
            match_color,
        );
        let editor = test_editor_with_theme_and_size(theme.clone(), 120, 24);
        let line = "let caf\u{e9} = needle;";
        let match_start = line.find("needle").unwrap();
        let match_end = match_start + "needle".len();
        let path =
            std::env::temp_dir().join(format!("red-picker-preview-{}.txt", std::process::id()));
        std::fs::write(&path, line).unwrap();
        let mut item = dynamic_item("result", "src/main.rs");
        item.preview = Some(PickerPreview::Location {
            path: path.to_string_lossy().into_owned(),
            line: Some(0),
            column: Some(match_start),
            matches: vec![[match_start, match_end]],
        });
        let picker = Picker::new_dynamic(
            /*title*/ Some("Find in Files".to_string()),
            &editor,
            vec![item],
            /*id*/ 17,
            PickerOptions::default(),
        );
        let mut buffer =
            RenderBuffer::new(/*width*/ 120, /*height*/ 24, &Style::default());

        picker.draw(&mut buffer).unwrap();

        let preview_x = picker.x + picker.width / 2 + 1;
        let preview_y = picker.y + 1;
        let line_cell = &buffer.cells[preview_y * buffer.width + preview_x];
        let match_x = preview_x + display_width(&line[..match_start]);
        let match_cell = &buffer.cells[preview_y * buffer.width + match_x];
        let expected_line_style = theme.selected_style(
            &theme.ui_style.picker_item,
            &Style {
                bg: Some(line_color),
                ..theme.ui_style.picker_selected_item.clone()
            },
            SelectionForegroundPriority::Selection,
        );
        assert_eq!(line_cell.style.bg, expected_line_style.bg);
        assert_eq!(match_cell.c, 'n');
        assert_eq!(match_cell.style.bg, Some(match_color));

        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn picker_location_preview_uses_path_for_syntax_highlighting() {
        let keyword_color = Color::Rgb {
            r: 31,
            g: 32,
            b: 33,
        };
        let mut theme = Theme::default();
        theme.token_styles.push(TokenStyle {
            name: Some("keyword".to_string()),
            scope: vec!["keyword".to_string()],
            style: Style {
                fg: Some(keyword_color),
                ..Style::default()
            },
        });
        let editor = test_editor_with_theme_and_size(theme.clone(), 120, 24);
        let path = std::env::temp_dir().join(format!(
            "red-picker-preview-syntax-{}.rs",
            std::process::id()
        ));
        std::fs::write(&path, "let value = 1;").unwrap();
        let mut item = dynamic_item("result", "src/main.rs");
        item.preview = Some(PickerPreview::Location {
            path: path.to_string_lossy().into_owned(),
            line: Some(0),
            column: None,
            matches: vec![],
        });
        let picker = Picker::new_dynamic(
            Some("Find in Files".to_string()),
            &editor,
            vec![item],
            18,
            PickerOptions::default(),
        );
        let mut buffer = RenderBuffer::new(120, 24, &Style::default());

        picker.draw(&mut buffer).unwrap();

        let preview_x = picker.x + picker.width / 2 + 1;
        let preview_y = picker.y + 1;
        let keyword_cell = &buffer.cells[preview_y * buffer.width + preview_x];
        assert_eq!(keyword_cell.c, 'l');
        assert_eq!(keyword_cell.style.fg, Some(keyword_color));

        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn location_preview_reuses_cache_and_invalidates_changed_files() {
        let editor = test_editor();
        let picker = Picker::new(/*title*/ None, &editor, &[], /*id*/ None);
        let path = std::env::temp_dir().join(format!(
            "red-picker-preview-cache-{}.txt",
            uuid::Uuid::new_v4()
        ));
        let path_text = path.to_string_lossy();
        std::fs::write(&path, "first preview").unwrap();

        let first = picker.location_preview(
            &path_text, /*focus_line*/ None, /*preview_scroll*/ 0,
            /*preview_height*/ 8,
        );
        let cached = picker.location_preview(
            &path_text, /*focus_line*/ None, /*preview_scroll*/ 0,
            /*preview_height*/ 8,
        );
        assert!(Arc::ptr_eq(&first, &cached));

        std::fs::write(&path, "updated preview text").unwrap();
        let updated = picker.location_preview(
            &path_text, /*focus_line*/ None, /*preview_scroll*/ 0,
            /*preview_height*/ 8,
        );
        assert!(!Arc::ptr_eq(&first, &updated));
        assert_eq!(updated.text.as_ref(), "updated preview text");

        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn complete_location_preview_rejects_an_incomplete_trailing_utf8_sequence() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("invalid-utf8.txt");
        let mut contents = vec![b'x'; super::MAX_UNFOCUSED_PREVIEW_BYTES as usize - 1];
        contents.push(0xc3);
        std::fs::write(&path, contents).unwrap();

        let error = super::read_location_preview(
            &path.to_string_lossy(),
            /*complete*/ true,
            /*focus_line*/ None,
            /*preview_scroll*/ 0,
            /*preview_height*/ 8,
            /*checkpoint*/ None,
        )
        .unwrap_err();

        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn location_preview_keeps_recent_files_and_evicts_the_oldest() {
        let editor = test_editor();
        let picker = Picker::new(/*title*/ None, &editor, &[], /*id*/ None);
        let root =
            std::env::temp_dir().join(format!("red-picker-preview-lru-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let paths = (0..=super::LOCATION_PREVIEW_CACHE_CAPACITY)
            .map(|index| root.join(format!("preview-{index}.txt")))
            .collect::<Vec<_>>();
        for (index, path) in paths.iter().enumerate() {
            std::fs::write(path, format!("preview {index}\nsecond line")).unwrap();
        }

        let first_path = paths[0].to_string_lossy();
        let first = picker.location_preview(
            &first_path,
            /*focus_line*/ None,
            /*preview_scroll*/ 0,
            /*preview_height*/ 8,
        );
        assert_eq!(first.line_starts, vec![0, "preview 0\n".len()]);
        for path in paths
            .iter()
            .skip(1)
            .take(super::LOCATION_PREVIEW_CACHE_CAPACITY - 1)
        {
            picker.location_preview(
                &path.to_string_lossy(),
                /*focus_line*/ None,
                /*preview_scroll*/ 0,
                /*preview_height*/ 8,
            );
        }
        let cached = picker.location_preview(
            &first_path,
            /*focus_line*/ None,
            /*preview_scroll*/ 0,
            /*preview_height*/ 8,
        );
        assert!(Arc::ptr_eq(&first, &cached));

        for path in paths.iter().skip(1) {
            picker.location_preview(
                &path.to_string_lossy(),
                /*focus_line*/ None,
                /*preview_scroll*/ 0,
                /*preview_height*/ 8,
            );
        }
        let evicted = picker.location_preview(
            &first_path,
            /*focus_line*/ None,
            /*preview_scroll*/ 0,
            /*preview_height*/ 8,
        );
        assert!(!Arc::ptr_eq(&first, &evicted));

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn moderately_large_location_previews_only_read_visible_rows() {
        let editor = test_editor();
        let picker = Picker::new(/*title*/ None, &editor, &[], /*id*/ None);
        let path = std::env::temp_dir().join(format!(
            "red-picker-visible-preview-{}.rs",
            uuid::Uuid::new_v4()
        ));
        let contents = (0..1_024)
            .map(|line| format!("let value_{line:04} = \"{}\";\n", "x".repeat(32)))
            .collect::<String>();
        assert!(contents.len() > super::MAX_COMPLETE_LOCATION_PREVIEW_BYTES as usize);
        assert!(contents.len() < super::MAX_UNFOCUSED_PREVIEW_BYTES as usize);
        std::fs::write(&path, contents).unwrap();

        let preview = picker.location_preview(
            &path.to_string_lossy(),
            /*focus_line*/ None,
            /*preview_scroll*/ 0,
            /*preview_height*/ 8,
        );

        assert!(!preview.complete);
        assert_eq!(preview.text.lines().count(), 8);
        assert!(preview.text.starts_with("let value_0000"));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn focused_location_preview_keeps_large_utf8_files_bounded() {
        let editor = test_editor();
        let picker = Picker::new(/*title*/ None, &editor, &[], /*id*/ None);
        let path = std::env::temp_dir().join(format!(
            "red-picker-preview-prefix-{}.txt",
            uuid::Uuid::new_v4()
        ));
        let mut contents = "top line\n".to_string();
        contents.push_str(
            &"x".repeat(super::MAX_UNFOCUSED_PREVIEW_BYTES as usize - contents.len() - 1),
        );
        contents.push('é');
        contents.push_str("\nfocused tail\n");
        std::fs::write(&path, &contents).unwrap();
        let path_text = path.to_string_lossy();

        let prefix = picker.location_preview(
            &path_text, /*focus_line*/ None, /*preview_scroll*/ 0,
            /*preview_height*/ 8,
        );
        assert!(!prefix.complete);
        assert!(prefix.text.len() < super::MAX_UNFOCUSED_PREVIEW_BYTES as usize);
        assert!(prefix.text.starts_with("top line\n"));

        let focused = picker.location_preview(
            &path_text,
            /*focus_line*/ Some(2),
            /*preview_scroll*/ 0,
            /*preview_height*/ 8,
        );
        assert!(!focused.complete);
        assert!(focused.text.len() <= super::MAX_UNFOCUSED_PREVIEW_BYTES as usize);
        assert!(std::str::from_utf8(focused.text.as_bytes()).is_ok());
        assert!(focused.text.contains("focused tail"));

        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn scrolling_an_unfocused_location_preview_keeps_large_files_bounded() {
        let editor = test_editor();
        let picker = Picker::new(/*title*/ None, &editor, &[], /*id*/ None);
        let path = std::env::temp_dir().join(format!(
            "red-picker-preview-scroll-{}.txt",
            uuid::Uuid::new_v4()
        ));
        let contents = format!(
            "{}\nscrolled tail\n",
            "x".repeat(super::MAX_UNFOCUSED_PREVIEW_BYTES as usize)
        );
        std::fs::write(&path, &contents).unwrap();
        let path_text = path.to_string_lossy();

        let prefix = picker.location_preview(
            &path_text, /*focus_line*/ None, /*preview_scroll*/ 0,
            /*preview_height*/ 8,
        );
        let scrolled = picker.location_preview(
            &path_text, /*focus_line*/ None, /*preview_scroll*/ 1,
            /*preview_height*/ 8,
        );

        assert!(!prefix.complete);
        assert!(!scrolled.complete);
        assert!(scrolled.text.len() <= super::MAX_UNFOCUSED_PREVIEW_BYTES as usize);
        assert!(scrolled.text.contains("scrolled tail"));
        assert_eq!(scrolled.first_line, 0);

        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn focused_location_preview_preserves_absolute_lines_scroll_and_cache_window() {
        let editor = test_editor();
        let picker = Picker::new(/*title*/ None, &editor, &[], /*id*/ None);
        let path = std::env::temp_dir().join(format!(
            "red-picker-preview-window-{}.txt",
            uuid::Uuid::new_v4()
        ));
        let mut contents = "é".repeat(super::MAX_UNFOCUSED_PREVIEW_BYTES as usize / 2);
        contents.push('\n');
        for line in 1..=64 {
            contents.push_str(&format!("line {line}\n"));
        }
        std::fs::write(&path, contents).unwrap();
        let path_text = path.to_string_lossy();

        let focused = picker.location_preview(
            &path_text,
            /*focus_line*/ Some(40),
            /*preview_scroll*/ 0,
            /*preview_height*/ 8,
        );
        let cached = picker.location_preview(
            &path_text,
            /*focus_line*/ Some(40),
            /*preview_scroll*/ 0,
            /*preview_height*/ 8,
        );
        let scrolled = picker.location_preview(
            &path_text,
            /*focus_line*/ Some(40),
            /*preview_scroll*/ 8,
            /*preview_height*/ 8,
        );
        let near_end = picker.location_preview(
            &path_text,
            /*focus_line*/ Some(64),
            /*preview_scroll*/ -8,
            /*preview_height*/ 8,
        );
        let utf8_prefix = picker.location_preview(
            &path_text,
            /*focus_line*/ Some(0),
            /*preview_scroll*/ 0,
            /*preview_height*/ 8,
        );

        assert!(Arc::ptr_eq(&focused, &cached));
        assert!(!Arc::ptr_eq(&focused, &scrolled));
        assert!(std::str::from_utf8(utf8_prefix.text.as_bytes()).is_ok());
        assert!(utf8_prefix.text.len() <= super::MAX_UNFOCUSED_PREVIEW_BYTES as usize);
        assert_eq!(focused.first_line, 36);
        assert_eq!(focused.text.lines().next(), Some("line 36"));
        assert!(focused.text.lines().any(|line| line == "line 40"));
        assert_eq!(scrolled.first_line, 44);
        assert_eq!(scrolled.text.lines().next(), Some("line 44"));
        assert_eq!(near_end.first_line, 49);
        assert_eq!(near_end.text.lines().next(), Some("line 49"));
        assert!(near_end.text.len() <= super::MAX_UNFOCUSED_PREVIEW_BYTES as usize);

        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn scrolling_a_large_location_preview_reuses_bounded_source_offsets() {
        const LINE_BYTES: usize = 1024;
        const LINE_COUNT: usize = 10 * 1024;
        const FOCUS_LINE: usize = 7 * 1024;

        let editor = test_editor();
        let picker = Picker::new(/*title*/ None, &editor, &[], /*id*/ None);
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("offset-cache.txt");
        let mut contents = String::with_capacity(LINE_BYTES * LINE_COUNT);
        for line in 0..LINE_COUNT {
            let label = format!("line {line:05} ");
            contents.push_str(&label);
            contents.push_str(&"x".repeat(LINE_BYTES - label.len() - 1));
            contents.push('\n');
        }
        std::fs::write(&path, contents).unwrap();
        let path = path.to_string_lossy();

        let first = picker.location_preview(
            &path,
            /*focus_line*/ Some(FOCUS_LINE),
            /*preview_scroll*/ 0,
            /*preview_height*/ 8,
        );
        let next = picker.location_preview(
            &path,
            /*focus_line*/ Some(FOCUS_LINE),
            /*preview_scroll*/ 1024,
            /*preview_height*/ 8,
        );
        let later = picker.location_preview(
            &path,
            /*focus_line*/ Some(FOCUS_LINE),
            /*preview_scroll*/ 2048,
            /*preview_height*/ 8,
        );
        let back = picker.location_preview(
            &path,
            /*focus_line*/ Some(FOCUS_LINE),
            /*preview_scroll*/ 0,
            /*preview_height*/ 8,
        );

        assert_eq!(first.first_line, FOCUS_LINE - 4);
        assert_eq!(first.source_offset, (first.first_line * LINE_BYTES) as u64);
        assert_eq!(next.first_line, FOCUS_LINE + 1020);
        assert_eq!(next.source_offset, (next.first_line * LINE_BYTES) as u64);
        assert_eq!(later.first_line, FOCUS_LINE + 2044);
        assert_eq!(later.source_offset, (later.first_line * LINE_BYTES) as u64);
        assert!(later.text.starts_with("line 09212 "));
        assert!(!later.text.contains("location preview scan exceeds"));
        assert!(Arc::ptr_eq(&first, &back));
    }

    #[cfg(unix)]
    #[test]
    fn location_preview_rejects_fifos_without_blocking_and_keeps_regular_symlinks() {
        use nix::{sys::stat::Mode, unistd::mkfifo};
        use std::os::unix::fs::symlink;

        let editor = test_editor();
        let picker = Picker::new(/*title*/ None, &editor, &[], /*id*/ None);
        let root = tempfile::tempdir().unwrap();
        let fifo = root.path().join("blocked.fifo");
        let fifo_link = root.path().join("blocked-link.fifo");
        let regular = root.path().join("regular.txt");
        let regular_link = root.path().join("regular-link.txt");
        mkfifo(&fifo, Mode::S_IRUSR | Mode::S_IWUSR).unwrap();
        symlink(&fifo, &fifo_link).unwrap();
        std::fs::write(&regular, "regular preview\n").unwrap();
        symlink(&regular, &regular_link).unwrap();

        for path in [&fifo, &fifo_link] {
            let preview = picker.location_preview(
                &path.to_string_lossy(),
                /*focus_line*/ Some(0),
                /*preview_scroll*/ 0,
                /*preview_height*/ 8,
            );
            assert!(preview.text.contains("not a regular file"));
        }

        let regular = picker.location_preview(
            &regular_link.to_string_lossy(),
            /*focus_line*/ Some(0),
            /*preview_scroll*/ 0,
            /*preview_height*/ 8,
        );
        assert_eq!(regular.text.as_ref(), "regular preview\n");
    }

    #[test]
    fn location_preview_bounds_huge_lines_and_extreme_line_indexes() {
        let editor = test_editor();
        let picker = Picker::new(/*title*/ None, &editor, &[], /*id*/ None);
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("huge-line.txt");
        std::fs::write(
            &path,
            "x".repeat(super::MAX_LOCATION_PREVIEW_SCAN_BYTES + 1),
        )
        .unwrap();
        let path = path.to_string_lossy();

        for focus_line in [0, usize::MAX] {
            let preview = picker.location_preview(
                &path,
                Some(focus_line),
                /*preview_scroll*/ 0,
                /*preview_height*/ 8,
            );
            assert!(preview.text.contains("location preview scan exceeds"));
            assert!(preview.text.contains("8388608 bytes"));
        }
    }

    #[test]
    fn location_preview_retries_a_bounded_near_eof_window_with_a_fresh_scan_budget() {
        const LINE_BYTES: usize = 1024;
        const LINE_COUNT: usize = 5 * 1024;

        let editor = test_editor();
        let picker = Picker::new(/*title*/ None, &editor, &[], /*id*/ None);
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("near-eof.txt");
        let mut contents = String::with_capacity(LINE_BYTES * LINE_COUNT);
        for line in 0..LINE_COUNT {
            let label = format!("line {line:04} ");
            contents.push_str(&label);
            contents.push_str(&"x".repeat(LINE_BYTES - label.len() - 1));
            contents.push('\n');
        }
        assert_eq!(contents.len(), 5 * 1024 * 1024);
        std::fs::write(&path, contents).unwrap();

        let preview = picker.location_preview(
            &path.to_string_lossy(),
            /*focus_line*/ Some(LINE_COUNT - 1),
            /*preview_scroll*/ 0,
            /*preview_height*/ 8,
        );

        assert_eq!(preview.first_line, LINE_COUNT - 8);
        assert!(preview.text.starts_with("line 5112 "));
        assert!(preview
            .text
            .lines()
            .any(|line| line.starts_with("line 5119 ")));
        assert!(!preview.text.contains("location preview scan exceeds"));
        assert!(preview.text.len() <= super::MAX_UNFOCUSED_PREVIEW_BYTES as usize);
    }

    #[cfg(unix)]
    #[test]
    fn local_locations_have_a_preview() {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), "contents\n").unwrap();
        let path = file.path().to_str().unwrap();
        let editor = test_editor();
        let picker = Picker::new(/*title*/ None, &editor, &[], /*id*/ None);
        assert_eq!(
            &*picker.location_preview(path, None, 0, 8).text,
            "contents\n"
        );
        // The same file here, written like a share.
        let preview = picker.location_preview(&format!("/{path}"), None, 0, 8);
        assert!(
            preview.text.contains("on another computer"),
            "{}",
            preview.text
        );
    }

    #[test]
    fn preview_lines_only_materializes_the_requested_window() {
        let text = "zero\r\none\ntwé\nthree\nfour";

        let lines = super::preview_lines(text, /*start_line*/ 1, /*max_lines*/ 2);

        assert_eq!(
            lines.iter().map(|line| line.text).collect::<Vec<_>>(),
            vec!["one", "twé"]
        );
        assert_eq!(lines[0].start, "zero\r\n".len());
        assert_eq!(lines[1].end, "zero\r\none\ntwé".len());
    }

    #[test]
    fn preview_syntax_highlighting_is_bounded_for_a_long_visible_line() {
        let mut theme = Theme::default();
        theme.token_styles.push(TokenStyle {
            name: Some("keyword".to_string()),
            scope: vec!["keyword".to_string()],
            style: Style {
                bold: true,
                ..Style::default()
            },
        });
        let editor = test_editor_with_theme_and_size(theme, 120, 24);
        let picker = Picker::new(/*title*/ None, &editor, &[], /*id*/ None);
        let text = format!(
            "let value = \"{}\";",
            "x".repeat(super::MAX_PREVIEW_HIGHLIGHT_BYTES * 2)
        );
        let preview = PickerPreview::Text {
            text: text.clone(),
            language: Some("rust".to_string()),
        };
        let lines = super::preview_lines(&text, /*start_line*/ 0, /*max_lines*/ 1);

        let spans = picker.preview_highlight_spans(&preview, &text, &lines, None);

        assert!(!spans.is_empty());
        assert!(spans
            .iter()
            .all(|span| span.end <= super::MAX_PREVIEW_HIGHLIGHT_BYTES));
    }

    #[test]
    fn tmux_location_preview_styles_continued_strings_after_scrolling() {
        let theme = crate::theme::parse_vscode_theme("themes/red-light.json").unwrap();
        let string = theme.get_style("string").unwrap();
        let editor = test_editor_with_theme_and_size(theme, 120, 24);
        let picker = Picker::new(None, &editor, &[], None);
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("tmux.conf");
        let text = "set -g status-left 'first \\\nset-option'\n";
        std::fs::write(&path, text).unwrap();
        let path = path.to_str().unwrap().to_owned();
        let location = picker.location_preview(&path, Some(1), 0, 1);
        assert_eq!(location.language.as_deref(), Some("tmux"));
        let preview = PickerPreview::Location {
            path,
            line: Some(1),
            column: None,
            matches: vec![],
        };
        let lines = super::preview_lines(&location.text, 1, 1);
        let spans = picker.preview_highlight_spans(
            &preview,
            &location.text,
            &lines,
            location.language.as_deref(),
        );
        assert!(spans
            .iter()
            .any(|span| span.start == lines[0].start && span.style == string));
    }

    #[test]
    fn a_short_preview_still_checks_all_five_initial_lines() {
        let editor = test_editor();
        let picker = Picker::new(None, &editor, &[], None);
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config");
        std::fs::write(
            &path,
            format!("plain\n\n\n\n# header\n{}", "x = 1\n".repeat(6000)),
        )
        .unwrap();
        let first = picker.location_preview(path.to_str().unwrap(), None, 0, 2);
        assert_eq!(first.text.lines().count(), 2);
        assert!(!first.complete);
        assert_eq!(first.language.as_deref(), Some("conf"));
        let scrolled = picker.location_preview(path.to_str().unwrap(), Some(3000), 0, 4);
        assert_eq!(scrolled.language, first.language);
    }

    #[test]
    fn scrolled_location_uses_the_original_prefix_not_the_first_visible_line() {
        let editor = test_editor();
        let picker = Picker::new(None, &editor, &[], None);
        let temp = tempfile::tempdir().unwrap();
        for (name, header, expected) in [
            ("config", "\n\n\n\n# header\n", Some("conf")),
            ("other", "plain\n", None),
        ] {
            let path = temp.path().join(name);
            let source = format!(
                "{header}{}{}",
                "plain\n".repeat(200),
                "# viewport only\n".repeat(4096)
            );
            std::fs::write(&path, source).unwrap();
            let location = picker.location_preview(path.to_str().unwrap(), Some(2100), 0, 8);
            assert!(!location.complete && location.first_line > 5);
            assert!(location.text.starts_with("# viewport only"));
            assert_eq!(location.language.as_deref(), expected);
        }
    }

    #[test]
    fn shebang_preview_uses_document_prefix_and_invalidates_cached_language() {
        let mut theme = Theme::default();
        theme.token_styles.push(TokenStyle {
            name: Some("keyword".into()),
            scope: vec!["keyword".into()],
            style: Style {
                bold: true,
                ..Style::default()
            },
        });
        let editor = test_editor_with_theme_and_size(theme, 120, 24);
        let picker = Picker::new(None, &editor, &[], None);
        let preview = PickerPreview::Location {
            path: "script".into(),
            line: None,
            column: None,
            matches: vec![],
        };
        let text = "#!/bin/bash\nif true; then echo hi; fi\n";
        let language = |s: &str| {
            picker.preview_highlighter.language_for_location(
                "script",
                s.into(),
                red_filetype::Input::Complete,
            )
        };
        let lines = super::preview_lines(text, 1, 1);
        assert!(!picker
            .preview_highlight_spans(&preview, text, &lines, language(text).as_deref())
            .is_empty());
        let changed = text.replacen("#!/bin/bash", "# plain txt", 1);
        let lines = super::preview_lines(&changed, 1, 1);
        assert!(picker
            .preview_highlight_spans(&preview, &changed, &lines, language(&changed).as_deref())
            .is_empty());
        let lines = super::preview_lines(text, 0, 2);
        assert!(picker
            .preview_highlight_spans(&preview, text, &lines, None)
            .is_empty());
    }

    #[test]
    fn preview_syntax_highlighting_rebases_visible_window_offsets() {
        let mut theme = Theme::default();
        theme.token_styles.push(TokenStyle {
            name: Some("keyword".to_string()),
            scope: vec!["keyword".to_string()],
            style: Style {
                bold: true,
                ..Style::default()
            },
        });
        let editor = test_editor_with_theme_and_size(theme, 120, 24);
        let picker = Picker::new(/*title*/ None, &editor, &[], /*id*/ None);
        let text = "// above the preview\nlet value = true;\n";
        let preview = PickerPreview::Text {
            text: text.to_string(),
            language: Some("rust".to_string()),
        };
        let lines = super::preview_lines(text, /*start_line*/ 1, /*max_lines*/ 1);

        let spans = picker.preview_highlight_spans(&preview, text, &lines, None);

        let keyword_start = text.find("let").unwrap();
        assert!(spans
            .iter()
            .any(|span| span.start == keyword_start && span.end == keyword_start + "let".len()));
    }

    #[test]
    fn preview_syntax_cache_reuses_exact_source_and_invalidates_on_changes() {
        let mut theme = Theme::default();
        theme.token_styles.push(TokenStyle {
            name: Some("keyword".to_string()),
            scope: vec!["keyword".to_string()],
            style: Style {
                bold: true,
                ..Style::default()
            },
        });
        let editor = test_editor_with_theme_and_size(theme.clone(), 120, 24);
        let mut picker = Picker::new(/*title*/ None, &editor, &[], /*id*/ None);
        let text = "let first = true;\n";
        let preview = PickerPreview::Text {
            text: text.to_string(),
            language: Some("rust".to_string()),
        };
        let lines = super::preview_lines(text, /*start_line*/ 0, /*max_lines*/ 1);

        let first = picker.preview_highlight_spans(&preview, text, &lines, None);
        let repeated = picker.preview_highlight_spans(&preview, text, &lines, None);
        assert!(!first.is_empty());
        assert!(Arc::ptr_eq(&first, &repeated));

        let updated = "fn second() {}\n";
        let updated_preview = PickerPreview::Text {
            text: updated.to_string(),
            language: Some("rust".to_string()),
        };
        let updated_lines =
            super::preview_lines(updated, /*start_line*/ 0, /*max_lines*/ 1);
        let changed =
            picker.preview_highlight_spans(&updated_preview, updated, &updated_lines, None);
        assert!(!Arc::ptr_eq(&first, &changed));

        picker.apply_theme(&theme);
        assert!(picker.preview_highlight_cache.borrow().is_none());
        let rethemed =
            picker.preview_highlight_spans(&updated_preview, updated, &updated_lines, None);
        assert!(!Arc::ptr_eq(&changed, &rethemed));
    }

    #[test]
    fn picker_text_preview_uses_explicit_language_for_syntax_highlighting() {
        let keyword_color = Color::Rgb {
            r: 34,
            g: 35,
            b: 36,
        };
        let mut theme = Theme::default();
        theme.token_styles.push(TokenStyle {
            name: Some("keyword".to_string()),
            scope: vec!["keyword".to_string()],
            style: Style {
                fg: Some(keyword_color),
                ..Style::default()
            },
        });
        let editor = test_editor_with_theme_and_size(theme.clone(), 120, 24);
        let mut item = dynamic_item("result", "inline");
        item.preview = Some(PickerPreview::Text {
            text: "fn main() {}".to_string(),
            language: Some("rust".to_string()),
        });
        let picker = Picker::new_dynamic(
            Some("Symbols".to_string()),
            &editor,
            vec![item],
            19,
            PickerOptions::default(),
        );
        let mut buffer = RenderBuffer::new(120, 24, &Style::default());

        picker.draw(&mut buffer).unwrap();

        let preview_x = picker.x + picker.width / 2 + 1;
        let preview_y = picker.y + 1;
        let keyword_cell = &buffer.cells[preview_y * buffer.width + preview_x];
        assert_eq!(keyword_cell.c, 'f');
        assert_eq!(keyword_cell.style.fg, Some(keyword_color));
    }

    #[test]
    fn picker_text_preview_unknown_language_uses_plain_style() {
        let keyword_color = Color::Rgb {
            r: 37,
            g: 38,
            b: 39,
        };
        let mut theme = Theme::default();
        theme.token_styles.push(TokenStyle {
            name: Some("keyword".to_string()),
            scope: vec!["keyword".to_string()],
            style: Style {
                fg: Some(keyword_color),
                ..Style::default()
            },
        });
        let plain_color = theme.ui_style.picker_item.fg;
        let editor = test_editor_with_theme_and_size(theme, 120, 24);
        let mut item = dynamic_item("result", "inline");
        item.preview = Some(PickerPreview::Text {
            text: "fn main() {}".to_string(),
            language: Some("not-a-language".to_string()),
        });
        let picker = Picker::new_dynamic(
            Some("Symbols".to_string()),
            &editor,
            vec![item],
            20,
            PickerOptions::default(),
        );
        let mut buffer = RenderBuffer::new(120, 24, &Style::default());

        picker.draw(&mut buffer).unwrap();

        let preview_x = picker.x + picker.width / 2 + 1;
        let preview_y = picker.y + 1;
        let keyword_cell = &buffer.cells[preview_y * buffer.width + preview_x];
        assert_eq!(keyword_cell.c, 'f');
        assert_eq!(keyword_cell.style.fg, plain_color);
    }

    #[test]
    fn picker_preview_match_overlay_preserves_syntax_outside_match() {
        let line_color = Color::Rgb {
            r: 41,
            g: 42,
            b: 43,
        };
        let match_color = Color::Rgb {
            r: 44,
            g: 45,
            b: 46,
        };
        let keyword_color = Color::Rgb {
            r: 47,
            g: 48,
            b: 49,
        };
        let mut theme = Theme {
            line_highlight_style: Some(Style {
                bg: Some(line_color),
                ..Style::default()
            }),
            ..Theme::default()
        };
        theme.colors.insert(
            "peekViewEditor.matchHighlightBackground".to_string(),
            match_color,
        );
        theme.token_styles.push(TokenStyle {
            name: Some("keyword".to_string()),
            scope: vec!["keyword".to_string()],
            style: Style {
                fg: Some(keyword_color),
                ..Style::default()
            },
        });
        let editor = test_editor_with_theme_and_size(theme.clone(), 120, 24);
        let line = "let value = needle;";
        let match_start = line.find("needle").unwrap();
        let match_end = match_start + "needle".len();
        let path = std::env::temp_dir().join(format!(
            "red-picker-preview-overlay-{}.rs",
            std::process::id()
        ));
        std::fs::write(&path, line).unwrap();
        let mut item = dynamic_item("result", "src/main.rs");
        item.preview = Some(PickerPreview::Location {
            path: path.to_string_lossy().into_owned(),
            line: Some(0),
            column: Some(match_start),
            matches: vec![[match_start, match_end]],
        });
        let picker = Picker::new_dynamic(
            Some("Find in Files".to_string()),
            &editor,
            vec![item],
            21,
            PickerOptions::default(),
        );
        let mut buffer = RenderBuffer::new(120, 24, &Style::default());

        picker.draw(&mut buffer).unwrap();

        let preview_x = picker.x + picker.width / 2 + 1;
        let preview_y = picker.y + 1;
        let keyword_cell = &buffer.cells[preview_y * buffer.width + preview_x];
        let match_x = preview_x + display_width(&line[..match_start]);
        let match_cell = &buffer.cells[preview_y * buffer.width + match_x];
        let expected_line_style = theme.selected_style(
            &theme.ui_style.picker_item,
            &Style {
                bg: Some(line_color),
                ..theme.ui_style.picker_selected_item.clone()
            },
            SelectionForegroundPriority::Selection,
        );
        assert_eq!(keyword_cell.style.bg, expected_line_style.bg);
        assert!(
            contrast_ratio(
                keyword_cell.style.fg.unwrap(),
                keyword_cell.style.bg.unwrap()
            ) >= 4.5
        );
        assert_eq!(match_cell.c, 'n');
        assert_eq!(match_cell.style.bg, Some(match_color));

        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn live_picker_notifies_when_selection_changes() {
        let editor = test_editor();
        let items = vec!["alpha".to_string(), "bravo".to_string()];
        let mut picker =
            Picker::new_live(Some("Themes".to_string()), &editor, &items, Some(7), None);

        assert_eq!(
            picker.handle_event(&key(KeyCode::Down, KeyModifiers::NONE)),
            Some(KeyAction::Single(Action::NotifyPlugins(
                "picker:changed:7".to_string(),
                json!("bravo"),
            )))
        );
    }

    #[test]
    fn live_picker_notifies_when_cancelled() {
        let editor = test_editor();
        let items = vec!["alpha".to_string()];
        let mut picker =
            Picker::new_live(Some("Themes".to_string()), &editor, &items, Some(7), None);

        assert_eq!(
            picker.handle_event(&key(KeyCode::Esc, KeyModifiers::NONE)),
            Some(KeyAction::Multiple(vec![
                Action::NotifyPlugins("picker:cancelled:7".to_string(), json!(null)),
                Action::CloseDialog,
            ]))
        );
    }

    #[test]
    fn callback_picker_emits_typed_owner_scoped_actions_without_event_names() {
        let editor = test_editor();
        let first = dynamic_item("alpha", "Alpha");
        let second = dynamic_item("bravo", "Bravo");
        let handle = PickerHandle::from_raw(42);
        let mut picker = Picker::new_callback(
            Some("Themes".to_string()),
            &editor,
            vec![first.clone(), second.clone()],
            handle,
            PickerOptions::default(),
        );

        assert_eq!(
            picker.handle_event(&key(KeyCode::Down, KeyModifiers::NONE)),
            Some(KeyAction::Single(Action::NotifyPicker(
                handle,
                Box::new(PickerCallback::Changed(second)),
            )))
        );

        let mut cancelled = Picker::new_callback(
            Some("Themes".to_string()),
            &editor,
            vec![first.clone()],
            handle,
            PickerOptions::default(),
        );
        assert_eq!(
            cancelled.handle_event(&key(KeyCode::Esc, KeyModifiers::NONE)),
            Some(KeyAction::Multiple(vec![
                Action::NotifyPicker(handle, Box::new(PickerCallback::Cancelled)),
                Action::CloseDialog,
            ]))
        );

        let mut selected = Picker::new_callback(
            Some("Themes".to_string()),
            &editor,
            vec![first.clone()],
            handle,
            PickerOptions::default(),
        );
        assert_eq!(
            select(&mut selected),
            Some(KeyAction::Multiple(vec![
                Action::NotifyPicker(handle, Box::new(PickerCallback::Selected(first))),
                Action::CloseDialog,
            ]))
        );
    }

    #[test]
    fn live_picker_honors_initial_selection() {
        let editor = test_editor();
        let items = vec!["alpha".to_string(), "bravo".to_string()];
        let mut picker = Picker::new_live(
            Some("Themes".to_string()),
            &editor,
            &items,
            Some(7),
            Some("bravo"),
        );

        assert_eq!(
            select(&mut picker),
            Some(KeyAction::Multiple(vec![
                Action::CloseDialog,
                Action::Picked("bravo".to_string(), Some(7)),
            ]))
        );
    }

    #[test]
    fn dynamic_picker_returns_the_structured_item() {
        let editor = test_editor();
        let items = vec![dynamic_item("a", "alpha"), dynamic_item("b", "bravo")];
        let options = PickerOptions {
            initial_selection: Some("b".to_string()),
            ..PickerOptions::default()
        };
        let mut picker = Picker::new_dynamic(
            /*title*/ Some("Files".to_string()),
            &editor,
            items,
            /*id*/ 9,
            options,
        );

        let Some(KeyAction::Multiple(actions)) = select(&mut picker) else {
            panic!("expected selection actions");
        };
        assert_eq!(actions[0], Action::CloseDialog);
        assert_eq!(
            actions[1],
            Action::NotifyPlugins(
                "picker:selected:9".to_string(),
                serde_json::to_value(dynamic_item("b", "bravo")).unwrap(),
            )
        );
    }

    #[test]
    fn external_filter_emits_query_without_filtering_items() {
        let editor = test_editor();
        let items = vec![dynamic_item("a", "alpha"), dynamic_item("b", "bravo")];
        let options = PickerOptions {
            external_filter: true,
            ..PickerOptions::default()
        };
        let mut picker =
            Picker::new_dynamic(/*title*/ None, &editor, items, /*id*/ 11, options);

        assert_eq!(
            picker.handle_event(&key(KeyCode::Char('z'), KeyModifiers::NONE)),
            Some(KeyAction::Single(Action::NotifyPlugins(
                "picker:query:11".to_string(),
                json!("z"),
            )))
        );
        assert_eq!(picker.visible_dynamic_items.len(), 2);
    }

    #[test]
    fn callback_picker_filters_and_ranks_locally_while_emitting_queries() {
        let editor = test_editor();
        let handle = PickerHandle::from_raw(12);
        let items = vec![
            dynamic_item("scattered", "EventProcessorWithHumanOutput"),
            dynamic_item("embedded", "ApprovalPromptContext"),
            dynamic_item("unrelated", "WorkspaceSymbol"),
            dynamic_item("exact", "Prompt"),
        ];
        let mut picker = Picker::new_callback(
            /*title*/ Some("Workspace Symbols".to_string()),
            &editor,
            items,
            handle,
            PickerOptions::default(),
        );

        let mut action = None;
        for character in "Prompt".chars() {
            action = picker.handle_event(&key(KeyCode::Char(character), KeyModifiers::NONE));
        }

        assert_eq!(
            action,
            Some(KeyAction::Single(Action::NotifyPicker(
                handle,
                Box::new(PickerCallback::Query("Prompt".to_string())),
            )))
        );
        let labels = visible_picker_labels(&picker);
        assert_eq!(labels.first(), Some(&"Prompt"));
        assert!(labels.contains(&"ApprovalPromptContext"));
        assert!(labels.contains(&"EventProcessorWithHumanOutput"));
        assert!(!labels.contains(&"WorkspaceSymbol"));
    }

    #[test]
    fn replacing_dynamic_items_preserves_selection_by_id() {
        let editor = test_editor();
        let items = vec![dynamic_item("a", "alpha"), dynamic_item("b", "bravo")];
        let mut picker = Picker::new_dynamic(
            /*title*/ None,
            &editor,
            items,
            /*id*/ 12,
            PickerOptions::default(),
        );
        picker.handle_event(&key(KeyCode::Down, KeyModifiers::NONE));

        picker.apply_update(
            /*id*/ 12,
            PickerUpdate::Items(vec![
                dynamic_item("b", "renamed"),
                dynamic_item("c", "charlie"),
            ]),
        );

        assert_eq!(
            picker.selected_dynamic_item().map(|item| item.id.as_str()),
            Some("b")
        );
    }

    #[test]
    fn dynamic_picker_selection_can_follow_an_async_item_update() {
        let editor = test_editor();
        let mut picker = Picker::new_dynamic(
            None,
            &editor,
            vec![dynamic_item("custom", "Add custom source")],
            13,
            PickerOptions::default(),
        );
        picker.apply_update(
            13,
            PickerUpdate::Items(vec![
                dynamic_item("go", "Go language support"),
                dynamic_item("swift", "Swift language support"),
                dynamic_item("custom", "Add custom source"),
            ]),
        );

        picker.apply_update(13, PickerUpdate::Selection("go".to_string()));

        assert_eq!(
            picker.selected_dynamic_item().map(|item| item.id.as_str()),
            Some("go")
        );
    }

    #[test]
    fn content_sized_picker_keeps_primary_rows_full_width_without_a_preview() {
        let editor = test_editor_with_theme_and_size(Theme::default(), 180, 50);
        let mut go = dynamic_item("go", "Go language support");
        go.annotation = Some("Official · v0.1.0".to_string());
        go.data = json!({
            "annotation_align": "right",
            "annotation_right_margin": 2,
            "compact_annotation": "v0.1.0",
        });
        let mut picker = Picker::builder()
            .title("Language packs")
            .structured_items(vec![
                go,
                dynamic_item("swift", "Swift language support"),
                dynamic_item("custom", "+ Add custom source…"),
            ])
            .placeholder("Search language packs")
            .status("2 packs")
            .content_sized(88, 14)
            .fit_content_width(56)
            .status_on_query_line()
            .build(&editor);
        let mut buffer = RenderBuffer::new(180, 50, &Style::default());

        picker.draw(&mut buffer).unwrap();

        assert_eq!(picker.width, 56);
        assert_eq!(picker.height, 8);
        assert!(picker.layout().preview.is_none());
        let result_row = render_row(&buffer, picker.layout().results.y);
        assert!(result_row.contains("Go language support"));
        assert!(result_row
            .trim_end()
            .trim_end_matches('│')
            .trim_end()
            .ends_with("Official · v0.1.0"));
        assert!(result_row.contains("Official · v0.1.0  │"));
        assert!(render_row(&buffer, picker.layout().results.y + 2).contains("+ Add custom source…"));
        assert!(!render_row(&buffer, picker.layout().separator_y).contains("2 packs"));
        assert!(render_row(&buffer, picker.layout().query_y).contains("2 packs"));

        picker.filter("go");
        assert_eq!(picker.width, 56);
    }

    #[test]
    fn content_sized_picker_stays_inside_a_small_viewport() {
        let editor = test_editor_with_theme_and_size(Theme::default(), 42, 12);
        let picker = Picker::builder()
            .title("Language packs")
            .structured_items(vec![
                dynamic_item("go", "Go language support"),
                dynamic_item("swift", "Swift language support"),
                dynamic_item("custom", "+ Add custom source…"),
            ])
            .content_sized(88, 14)
            .fit_content_width(56)
            .build(&editor);
        let mut buffer = RenderBuffer::new(42, 12, &Style::default());

        picker.draw(&mut buffer).unwrap();

        assert!(picker.width <= 40);
        assert!(picker.height <= 10);
        assert!(picker.dialog.x + picker.width + 2 <= 42);
        assert!(picker.dialog.y + picker.dialog.height + 2 <= 12);
    }

    #[test]
    fn narrow_intrinsic_picker_preserves_names_before_collapsing_metadata() {
        let editor = test_editor_with_theme_and_size(Theme::default(), 42, 12);
        let mut go = dynamic_item("go", "Go language support");
        go.annotation = Some("Official · v0.1.0".to_string());
        go.data = json!({
            "annotation_align": "right",
            "annotation_right_margin": 2,
            "compact_annotation": "v0.1.0",
        });
        let picker = Picker::builder()
            .title("Language packs")
            .structured_items(vec![go])
            .content_sized(88, 14)
            .fit_content_width(56)
            .build(&editor);
        let mut buffer = RenderBuffer::new(42, 12, &Style::default());

        picker.draw(&mut buffer).unwrap();

        let row = render_row(&buffer, picker.layout().results.y);
        assert!(row.contains("Go language support"));
        assert!(row.contains("v0.1.0"));
        assert!(!row.contains("Official"));
    }

    #[test]
    fn filtering_dynamic_items_keeps_references_to_the_original_items() {
        let editor = test_editor();
        let items = vec![dynamic_item("a", "alpha"), dynamic_item("b", "bravo")];
        let mut picker = Picker::new_dynamic(
            /*title*/ None,
            &editor,
            items,
            /*id*/ 22,
            PickerOptions::default(),
        );
        let original_label = picker.dynamic_items.as_ref().unwrap()[1].label.as_ptr();

        picker.filter("br");

        let selected = picker.selected_dynamic_item().unwrap();
        assert_eq!(selected.id, "b");
        assert_eq!(selected.label.as_ptr(), original_label);
        assert!(picker.list.items().is_empty());
    }

    #[test]
    fn structured_picker_refinement_restores_candidates_when_the_query_broadens() {
        let editor = test_editor();
        let mut picker = Picker::new_dynamic(
            /*title*/ None,
            &editor,
            vec![
                dynamic_item("needle", "needle"),
                dynamic_item("nearby", "nearby"),
                dynamic_item("other", "other"),
            ],
            /*id*/ 26,
            PickerOptions::default(),
        );

        picker.filter("ne");
        assert_eq!(visible_picker_labels(&picker), ["needle", "nearby"]);
        picker.filter("need");
        assert_eq!(visible_picker_labels(&picker), ["needle"]);
        picker.filter("ne");
        assert_eq!(visible_picker_labels(&picker), ["needle", "nearby"]);
        picker.filter("");
        assert_eq!(
            visible_picker_labels(&picker),
            ["needle", "nearby", "other"]
        );
    }

    #[test]
    fn custom_picker_filters_can_add_matches_when_a_query_is_extended() {
        let editor = test_editor();
        let mut picker = Picker::builder()
            .structured_items(vec![
                dynamic_item("first", "first"),
                dynamic_item("second", "second"),
            ])
            .filter_action(|item, query| match (item.id.as_str(), query) {
                ("first", "n") | ("second", "ne") => Some(10),
                _ => None,
            })
            .build(&editor);

        picker.filter("n");
        assert_eq!(visible_picker_labels(&picker), ["first"]);
        picker.filter("ne");
        assert_eq!(visible_picker_labels(&picker), ["second"]);
    }

    #[test]
    fn replacing_picker_items_invalidates_previous_refinement_candidates() {
        let editor = test_editor();
        let mut picker = Picker::new_dynamic(
            /*title*/ None,
            &editor,
            vec![dynamic_item("old", "needle")],
            /*id*/ 27,
            PickerOptions::default(),
        );

        picker.filter("ne");
        picker.filter("need");
        picker.replace_structured_items(vec![
            dynamic_item("other", "other"),
            dynamic_item("new", "needlework"),
        ]);
        picker.filter("needle");

        assert_eq!(visible_picker_labels(&picker), ["needlework"]);
    }

    fn visible_picker_labels(picker: &Picker) -> Vec<&str> {
        match &picker.dynamic_items {
            Some(items) => picker
                .visible_dynamic_items
                .iter()
                .map(|index| items[*index].label.as_str())
                .collect(),
            None => picker.list.items().iter().map(String::as_str).collect(),
        }
    }

    #[test]
    fn dynamic_file_rows_search_and_highlight_their_workspace_relative_parent() {
        let editor = test_editor();
        let mut first = dynamic_item("buffer:41", "main.rs");
        first.kind = Some("FilePath".to_string());
        first.annotation = Some("src/editor".to_string());
        first.data = json!({
            "path": "/workspace/src/editor/main.rs",
            "search_path": "src/editor/main.rs",
        });
        let mut second = dynamic_item("buffer:42", "main.rs");
        second.kind = Some("FilePath".to_string());
        second.annotation = Some("docs".to_string());
        second.data = json!({
            "path": "/workspace/docs/main.rs",
            "search_path": "docs/main.rs",
        });
        let mut scratch = dynamic_item("buffer:9", "[No Name]");
        scratch.kind = Some("Buffer".to_string());
        let mut picker = Picker::new_dynamic(
            Some("Buffers".to_string()),
            &editor,
            vec![first, second, scratch],
            12,
            PickerOptions::default(),
        );

        picker.filter("editor");

        assert_eq!(visible_picker_labels(&picker), ["main.rs"]);
        let selected = picker.selected_dynamic_item().unwrap();
        let highlights = picker.filter_highlight_action.as_ref().unwrap()(selected, "editor");
        assert!(highlights.label.is_empty());
        assert!(!highlights.annotation.is_empty());

        picker.filter("docs/main");
        assert_eq!(visible_picker_labels(&picker), ["main.rs"]);
        assert_eq!(picker.selected_dynamic_item().unwrap().id, "buffer:42");

        picker.filter("no name");
        assert_eq!(visible_picker_labels(&picker), ["[No Name]"]);
    }

    #[test]
    fn named_path_rows_preserve_parent_and_position_search() {
        let editor = test_editor();
        let mut reference = dynamic_item("reference", "main.rs:5:4");
        reference.kind = Some("Reference".to_string());
        reference.annotation = Some("src/editor".to_string());
        reference.data = json!({ "search_path": "src/editor/main.rs:5:4" });
        let mut worktree = dynamic_item("worktree", "red.feature");
        worktree.kind = Some("GitWorktree".to_string());
        worktree.annotation = Some("/workspace/code".to_string());
        worktree.data = json!({ "search_path": "/workspace/code/red.feature" });
        let mut picker = Picker::new_dynamic(
            Some("Locations".to_string()),
            &editor,
            vec![reference, worktree],
            31,
            PickerOptions {
                item_layout: super::PickerItemLayout::LabelFirst,
                ..PickerOptions::default()
            },
        );

        picker.filter("editor/main");
        assert_eq!(visible_picker_labels(&picker), ["main.rs:5:4"]);
        let selected = picker.selected_dynamic_item().unwrap();
        let highlights = picker.filter_highlight_action.as_ref().unwrap()(selected, "editor");
        assert!(!highlights.annotation.is_empty());

        picker.filter(":5:4");
        assert_eq!(visible_picker_labels(&picker), ["main.rs:5:4"]);

        picker.filter("code/red.feature");
        assert_eq!(visible_picker_labels(&picker), ["red.feature"]);
    }

    #[test]
    fn async_named_path_rows_install_parent_highlights() {
        let editor = test_editor();
        let mut picker = Picker::new_dynamic(
            Some("References".to_string()),
            &editor,
            vec![],
            32,
            PickerOptions::default(),
        );
        assert!(picker.filter_highlight_action.is_none());
        let mut reference = dynamic_item("reference", "main.rs:5:4");
        reference.kind = Some("Reference".to_string());
        reference.annotation = Some("src/editor".to_string());
        reference.data = json!({ "search_path": "src/editor/main.rs:5:4" });

        assert!(picker.apply_update(32, PickerUpdate::Items(vec![reference])));
        picker.filter("editor");

        let selected = picker.selected_dynamic_item().unwrap();
        let highlights = picker.filter_highlight_action.as_ref().unwrap()(selected, "editor");
        assert!(!highlights.annotation.is_empty());
    }

    #[test]
    fn default_picker_ranks_exact_names_before_fuzzy_matches() {
        let editor = test_editor();
        let cases: &[(&str, &[&str], &[&str])] = &[
            (
                "draw",
                &[
                    "DrawTail",
                    "DrawBullet",
                    "DrawShip",
                    "DrawTextCenter",
                    "Draw",
                ],
                &[
                    "Draw",
                    "DrawTail",
                    "DrawBullet",
                    "DrawShip",
                    "DrawTextCenter",
                ],
            ),
            (
                "Draw",
                &["DrawTail", "DrawBullet", "Draw"],
                &["Draw", "DrawTail", "DrawBullet"],
            ),
            (
                "spawn",
                &["spawn_wave", "spawn_asteroid", "spawn"],
                &["spawn", "spawn_wave", "spawn_asteroid"],
            ),
            (
                "draw",
                &["draw_tail", "DRAW", "Draw", "draw"],
                &["draw", "Draw", "DRAW", "draw_tail"],
            ),
            (
                "Draw",
                &["draw", "DrawTail", "Draw", "DRAW"],
                &["Draw", "DrawTail"],
            ),
            (
                "DRAW",
                &["Draw", "DRAW_TAIL", "DRAW", "draw"],
                &["DRAW", "DRAW_TAIL"],
            ),
            (
                "",
                &["DrawTail", "Draw", "draw"],
                &["DrawTail", "Draw", "draw"],
            ),
            (
                "recap",
                &[
                    "/workspace/codex.fcoury-recap/src/lib.rs",
                    "/workspace/codex.fcoury-recap/src/thread_recap.rs",
                    "/workspace/codex.fcoury-recap/src/recap.rs",
                    "/workspace/codex.fcoury-recap/src/app.rs",
                ],
                &[
                    "/workspace/codex.fcoury-recap/src/recap.rs",
                    "/workspace/codex.fcoury-recap/src/thread_recap.rs",
                    "/workspace/codex.fcoury-recap/src/lib.rs",
                    "/workspace/codex.fcoury-recap/src/app.rs",
                ],
            ),
            (
                "recap",
                &[
                    r"C:\workspace\codex.fcoury-recap\src\lib.rs",
                    r"C:\workspace\codex.fcoury-recap\src\thread_recap.rs",
                    r"C:\workspace\codex.fcoury-recap\src\recap.rs",
                ],
                &[
                    r"C:\workspace\codex.fcoury-recap\src\recap.rs",
                    r"C:\workspace\codex.fcoury-recap\src\thread_recap.rs",
                    r"C:\workspace\codex.fcoury-recap\src\lib.rs",
                ],
            ),
            (
                "routing",
                &[
                    "/workspace/routing/src/lib.rs",
                    "/workspace/other/src/app.rs",
                ],
                &["/workspace/routing/src/lib.rs"],
            ),
            (
                "src/recap",
                &["/workspace/lib/recap.rs", "/workspace/src/recap.rs"],
                &["/workspace/src/recap.rs"],
            ),
            (
                "Recap",
                &[
                    "/workspace/recap/src/recap.rs",
                    "/workspace/recap/src/Recap.rs",
                ],
                &["/workspace/recap/src/Recap.rs"],
            ),
        ];

        for &(query, labels, expected) in cases {
            let items = labels
                .iter()
                .map(|label| (*label).to_string())
                .collect::<Vec<_>>();
            let mut plain = Picker::new(/*title*/ None, &editor, &items, /*id*/ None);
            let mut structured = Picker::new_dynamic(
                /*title*/ None,
                &editor,
                labels
                    .iter()
                    .map(|label| dynamic_item(label, label))
                    .collect(),
                /*id*/ 23,
                PickerOptions::default(),
            );

            for picker in [&mut plain, &mut structured] {
                picker.filter(query);
                assert_eq!(visible_picker_labels(picker), expected, "query {query:?}");
                picker.filter("");
                assert_eq!(visible_picker_labels(picker), labels);
            }
        }
    }

    #[test]
    fn incremental_picker_filter_only_scores_previous_matches() {
        let editor = test_editor();
        let calls = Arc::new(AtomicUsize::new(0));
        let filter_calls = Arc::clone(&calls);
        let mut picker = Picker::builder()
            .structured_items(vec![
                dynamic_item("alpha", "alpha"),
                dynamic_item("alpine", "alpine"),
                dynamic_item("beta", "beta"),
                dynamic_item("alphabet", "alphabet"),
            ])
            .filter_action(move |item, query| {
                filter_calls.fetch_add(1, Ordering::Relaxed);
                item.label.contains(query).then_some(1)
            })
            .incremental_filter()
            .build(&editor);

        picker.filter("al");
        assert_eq!(calls.swap(0, Ordering::Relaxed), 4);
        assert_eq!(
            visible_picker_labels(&picker),
            ["alpha", "alpine", "alphabet"]
        );

        picker.filter("alp");
        assert_eq!(calls.swap(0, Ordering::Relaxed), 3);
        assert_eq!(
            visible_picker_labels(&picker),
            ["alpha", "alpine", "alphabet"]
        );

        picker.filter("alph");
        assert_eq!(calls.swap(0, Ordering::Relaxed), 3);
        assert_eq!(visible_picker_labels(&picker), ["alpha", "alphabet"]);

        picker.filter("alpha");
        assert_eq!(calls.swap(0, Ordering::Relaxed), 2);
        assert_eq!(visible_picker_labels(&picker), ["alpha", "alphabet"]);
    }

    #[test]
    fn incremental_picker_reuses_recent_exact_queries_without_rescoring() {
        let editor = test_editor();
        let calls = Arc::new(AtomicUsize::new(0));
        let filter_calls = Arc::clone(&calls);
        let mut picker = Picker::builder()
            .structured_items(vec![
                dynamic_item("alpha", "alpha"),
                dynamic_item("alpine", "alpine"),
                dynamic_item("beta", "beta"),
            ])
            .filter_action(move |item, query| {
                filter_calls.fetch_add(1, Ordering::Relaxed);
                item.label.contains(query).then_some(1)
            })
            .incremental_filter()
            .build(&editor);

        picker.filter("al");
        picker.filter("alp");
        calls.store(0, Ordering::Relaxed);

        picker.filter("al");
        assert_eq!(calls.swap(0, Ordering::Relaxed), 0);
        assert_eq!(visible_picker_labels(&picker), ["alpha", "alpine"]);

        picker.filter("alp");
        assert_eq!(calls.swap(0, Ordering::Relaxed), 0);
        assert_eq!(visible_picker_labels(&picker), ["alpha", "alpine"]);
    }

    #[test]
    fn incremental_picker_history_is_bounded_and_invalidated_by_new_items() {
        let editor = test_editor();
        let calls = Arc::new(AtomicUsize::new(0));
        let filter_calls = Arc::clone(&calls);
        let mut picker = Picker::builder()
            .structured_items(vec![
                dynamic_item("alpha", "alpha"),
                dynamic_item("beta", "beta"),
            ])
            .filter_action(move |item, query| {
                filter_calls.fetch_add(1, Ordering::Relaxed);
                item.label.contains(query).then_some(1)
            })
            .incremental_filter()
            .build(&editor);

        for index in 0..super::MAX_FILTER_HISTORY_ENTRIES + 3 {
            picker.set_search(format!("missing{index}"));
        }
        assert_eq!(
            picker.filtered_history.len(),
            super::MAX_FILTER_HISTORY_ENTRIES
        );

        picker.set_search("al".to_string());
        picker.set_search("be".to_string());
        calls.store(0, Ordering::Relaxed);
        picker.replace_structured_items(vec![
            dynamic_item("alpine", "alpine"),
            dynamic_item("berry", "berry"),
        ]);
        assert_eq!(calls.swap(0, Ordering::Relaxed), 2);
        assert_eq!(visible_picker_labels(&picker), ["berry"]);

        picker.set_search("al".to_string());
        assert_eq!(calls.swap(0, Ordering::Relaxed), 2);
        assert_eq!(visible_picker_labels(&picker), ["alpine"]);
    }

    #[test]
    fn incremental_picker_does_not_retain_oversized_prior_result_sets() {
        let editor = test_editor();
        let item_count = super::MAX_FILTER_HISTORY_ITEMS_PER_ENTRY + 1;
        let items = (0..item_count)
            .map(|index| dynamic_item(&format!("item-{index}"), "alpha"))
            .collect();
        let mut picker = Picker::builder()
            .structured_items(items)
            .filter_action(|item, query| item.label.contains(query).then_some(1))
            .incremental_filter()
            .build(&editor);

        picker.filter("a");
        assert_eq!(picker.visible_dynamic_items.len(), item_count);
        picker.filter("al");

        assert!(picker
            .filtered_history
            .iter()
            .all(|(query, _)| query != "a"));
    }

    #[test]
    fn incremental_picker_parallel_filter_preserves_stable_order_and_narrowing() {
        let editor = test_editor();
        let calls = Arc::new(AtomicUsize::new(0));
        let filter_calls = Arc::clone(&calls);
        let item_count = super::PARALLEL_FILTER_MIN_ITEMS * 3;
        let items = (0..item_count)
            .map(|index| {
                let label = if index % 2 == 0 { "alpha" } else { "beta" };
                dynamic_item(&format!("item-{index:04}"), label)
            })
            .collect();
        let mut picker = Picker::builder()
            .structured_items(items)
            .filter_action(move |item, query| {
                filter_calls.fetch_add(1, Ordering::Relaxed);
                item.label.contains(query).then_some(1)
            })
            .incremental_filter()
            .build(&editor);

        picker.filter("a");
        assert_eq!(calls.swap(0, Ordering::Relaxed), item_count);

        picker.filter("al");
        assert_eq!(calls.swap(0, Ordering::Relaxed), item_count);
        assert_eq!(
            picker.visible_dynamic_items,
            (0..item_count).step_by(2).collect::<Vec<_>>(),
        );

        picker.filter("alp");
        assert_eq!(calls.swap(0, Ordering::Relaxed), item_count / 2);
    }

    #[test]
    fn incremental_picker_filter_rescores_all_rows_when_the_query_broadens() {
        let editor = test_editor();
        let calls = Arc::new(AtomicUsize::new(0));
        let filter_calls = Arc::clone(&calls);
        let mut picker = Picker::builder()
            .structured_items(vec![
                dynamic_item("alpha", "alpha"),
                dynamic_item("alpine", "alpine"),
                dynamic_item("beta", "beta"),
            ])
            .filter_action(move |item, query| {
                filter_calls.fetch_add(1, Ordering::Relaxed);
                item.label.contains(query).then_some(1)
            })
            .incremental_filter()
            .build(&editor);

        picker.filter("alp");
        calls.store(0, Ordering::Relaxed);

        picker.filter("a");
        assert_eq!(calls.swap(0, Ordering::Relaxed), 3);
        assert_eq!(visible_picker_labels(&picker), ["alpha", "alpine", "beta"]);

        picker.filter("be");
        assert_eq!(calls.swap(0, Ordering::Relaxed), 3);
        assert_eq!(visible_picker_labels(&picker), ["beta"]);
    }

    #[test]
    fn incremental_picker_filter_includes_new_rows_after_items_are_replaced() {
        let editor = test_editor();
        let calls = Arc::new(AtomicUsize::new(0));
        let filter_calls = Arc::clone(&calls);
        let mut picker = Picker::builder()
            .structured_items(vec![
                dynamic_item("alpha", "alpha"),
                dynamic_item("beta", "beta"),
            ])
            .filter_action(move |item, query| {
                filter_calls.fetch_add(1, Ordering::Relaxed);
                item.label.contains(query).then_some(1)
            })
            .incremental_filter()
            .build(&editor);
        picker.set_search("al".to_string());
        calls.store(0, Ordering::Relaxed);

        picker.replace_structured_items(vec![
            dynamic_item("alpine", "alpine"),
            dynamic_item("beta", "beta"),
        ]);

        assert_eq!(calls.swap(0, Ordering::Relaxed), 2);
        assert_eq!(visible_picker_labels(&picker), ["alpine"]);
    }

    #[test]
    fn custom_picker_scorers_keep_control_of_matching_and_order() {
        let editor = test_editor();
        let mut picker = Picker::builder()
            .structured_items(vec![
                dynamic_item("Draw", "Draw"),
                dynamic_item("draw", "draw"),
                dynamic_item("draw_tail", "draw_tail"),
                dynamic_item("unrelated", "unrelated"),
            ])
            .filter_action(|item, _| match item.id.as_str() {
                "unrelated" => Some(300),
                "draw_tail" => Some(200),
                "Draw" => Some(100),
                _ => None,
            })
            .build(&editor);

        picker.filter("draw");

        assert_eq!(
            visible_picker_labels(&picker),
            ["unrelated", "draw_tail", "Draw"],
        );
    }

    #[test]
    fn custom_picker_tie_breakers_are_not_overridden_by_exact_names() {
        let editor = test_editor();
        let mut picker = Picker::builder()
            .structured_items(vec![
                dynamic_item("long", "draw"),
                dynamic_item("a", "draw_tail"),
            ])
            .filter_action(|_, _| Some(1))
            .filter_tie_breaker(|item| item.id.len())
            .build(&editor);

        picker.filter("draw");

        assert_eq!(visible_picker_labels(&picker), ["draw_tail", "draw"]);
    }

    #[test]
    fn external_picker_filter_preserves_server_order() {
        let editor = test_editor();
        let mut picker = Picker::new_dynamic(
            /*title*/ None,
            &editor,
            vec![
                dynamic_item("tail", "draw_tail"),
                dynamic_item("exact", "draw"),
            ],
            /*id*/ 24,
            PickerOptions {
                external_filter: true,
                initial_query: "draw".to_string(),
                ..PickerOptions::default()
            },
        );

        picker.filter("draw");
        assert_eq!(visible_picker_labels(&picker), ["draw_tail", "draw"]);

        assert!(picker.apply_update(
            /*id*/ 24,
            PickerUpdate::Items(vec![
                dynamic_item("other", "unrelated"),
                dynamic_item("exact", "draw"),
            ]),
        ));
        assert_eq!(visible_picker_labels(&picker), ["unrelated", "draw"]);
    }

    #[test]
    fn later_picker_batches_promote_exact_names_and_preserve_selection() {
        let editor = test_editor();
        let mut items = (0..64)
            .map(|index| {
                let name = format!("DrawThing{index:02}");
                dynamic_item(&name, &name)
            })
            .collect::<Vec<_>>();
        let mut picker = Picker::new_dynamic(
            /*title*/ None,
            &editor,
            items.clone(),
            /*id*/ 25,
            PickerOptions {
                initial_query: "draw".to_string(),
                ..PickerOptions::default()
            },
        );
        let selected_id = picker.selected_dynamic_item().unwrap().id.clone();
        items.push(dynamic_item("Draw", "Draw"));

        assert!(picker.apply_update(/*id*/ 25, PickerUpdate::Items(items)));

        assert_eq!(picker.visible_dynamic_items.len(), 65);
        assert_eq!(visible_picker_labels(&picker)[0], "Draw");
        assert_eq!(
            picker.visible_dynamic_items[1..],
            (0..64).collect::<Vec<_>>()
        );
        assert_eq!(picker.selected_dynamic_item().unwrap().id, selected_id);
    }

    #[test]
    fn structured_picker_can_break_equal_score_ties_with_an_item_key() {
        let editor = test_editor();
        let items = vec![
            dynamic_item("long/path/alpha", "alpha"),
            dynamic_item("alpha", "alpha"),
        ];
        let mut picker = Picker::builder()
            .structured_items(items)
            .filter_action(|_, _| Some(1))
            .filter_tie_breaker(|item| item.id.len())
            .build(&editor);

        picker.filter("a");

        assert_eq!(
            picker.selected_dynamic_item().map(|item| item.id.as_str()),
            Some("alpha")
        );
    }

    #[test]
    fn structured_picker_only_derives_filter_highlights_for_visible_rows() {
        let editor = test_editor();
        let calls = Arc::new(AtomicUsize::new(0));
        let highlight_calls = Arc::clone(&calls);
        let items = (0..100)
            .map(|index| dynamic_item(&format!("item-{index}"), &format!("item {index}")))
            .collect();
        let mut picker = Picker::builder()
            .structured_items(items)
            .filter_action(|_, _| Some(1))
            .filter_highlight_action(move |_, _| {
                highlight_calls.fetch_add(1, Ordering::Relaxed);
                PickerFilterHighlights::default()
            })
            .build(&editor);
        picker.set_search("i".to_string());
        let mut buffer = RenderBuffer::new(80, 24, &Style::default());

        picker.draw(&mut buffer).unwrap();

        assert_eq!(
            calls.load(Ordering::Relaxed),
            picker.layout().results.height
        );
        assert!(calls.load(Ordering::Relaxed) < 100);
    }

    #[test]
    fn structured_command_columns_stay_aligned_across_scrolled_pages() {
        let editor = test_editor_with_theme_and_size(Theme::default(), 200, 12);
        let mut items = (0..24)
            .map(|index| {
                let mut item =
                    dynamic_item(&format!("command-{index}"), &format!("Action {index}"));
                item.kind = Some("Command".to_string());
                item.annotation = Some("Edit".to_string());
                item.data = json!({ "primary_shortcut": "Ctrl-x", "colon": ":Action" });
                item
            })
            .collect::<Vec<_>>();
        items[20].label = "The much longer action that only appears on the next page".to_string();
        let mut picker = Picker::builder().structured_items(items).build(&editor);
        let content_width = picker.layout().results.width.saturating_sub(1);

        let first_page =
            picker.command_columns(picker.dynamic_items.as_ref().unwrap(), content_width);
        assert!(picker.command_column_widths.get().is_some());
        picker.list.set_selected_index(20);
        let next_page =
            picker.command_columns(picker.dynamic_items.as_ref().unwrap(), content_width);

        assert_eq!(first_page, next_page);
        assert_eq!(
            first_page.title,
            display_width("The much longer action that only appears on the next page")
        );

        picker.filter("Action 1");
        assert!(picker.command_column_widths.get().is_none());
    }

    #[test]
    fn dynamic_picker_emits_custom_key_actions() {
        let editor = test_editor();
        let items = vec![dynamic_item("a", "alpha")];
        let options: PickerOptions = serde_json::from_value(json!({
            "actions": [
                { "key": "Alt-p / F4", "id": "openSplit" },
                { "key": "c-n", "id": "openSplit" },
                { "key": "c-p", "id": "openSplit" }
            ]
        }))
        .unwrap();
        let mut picker =
            Picker::new_dynamic(/*title*/ None, &editor, items, /*id*/ 13, options);

        for event in [
            key(KeyCode::Char('p'), KeyModifiers::ALT),
            key(KeyCode::F(4), KeyModifiers::NONE),
            key(KeyCode::Char('n'), KeyModifiers::CONTROL),
            key(KeyCode::Char('p'), KeyModifiers::CONTROL),
        ] {
            assert_eq!(
                picker.handle_event(&event),
                Some(KeyAction::Single(Action::NotifyPlugins(
                    "picker:action:13".to_string(),
                    json!({
                        "action": "openSplit",
                        "item": dynamic_item("a", "alpha"),
                        "query": "",
                    }),
                )))
            );
        }
    }

    #[test]
    fn rejects_camel_case_picker_options() {
        let result = serde_json::from_value::<PickerOptions>(json!({
            "externalFilter": true
        }));

        assert!(result.is_err());
    }

    #[test]
    fn picker_draw_uses_theme_ui_styles() {
        let mut theme = Theme::default();
        theme.ui_style.popup = Style {
            fg: Some(Color::Rgb { r: 1, g: 2, b: 3 }),
            bg: Some(Color::Rgb { r: 4, g: 5, b: 6 }),
            ..Default::default()
        };
        theme.ui_style.popup_border = Style {
            fg: Some(Color::Rgb { r: 7, g: 8, b: 9 }),
            bg: Some(Color::Rgb {
                r: 10,
                g: 11,
                b: 12,
            }),
            ..Default::default()
        };
        theme.ui_style.picker_item = Style {
            fg: Some(Color::Rgb {
                r: 13,
                g: 14,
                b: 15,
            }),
            bg: Some(Color::Rgb {
                r: 16,
                g: 17,
                b: 18,
            }),
            ..Default::default()
        };
        theme.ui_style.picker_selected_item = Style {
            fg: Some(Color::Rgb {
                r: 19,
                g: 20,
                b: 21,
            }),
            bg: Some(Color::Rgb {
                r: 22,
                g: 23,
                b: 24,
            }),
            ..Default::default()
        };
        theme.ui_style.picker_prompt = Style {
            fg: Some(Color::Rgb {
                r: 25,
                g: 26,
                b: 27,
            }),
            bg: Some(Color::Rgb {
                r: 28,
                g: 29,
                b: 30,
            }),
            ..Default::default()
        };

        let editor = test_editor_with_theme(theme.clone());
        let items = vec!["alpha".to_string(), "bravo".to_string()];
        let mut picker = Picker::new(Some("Files".to_string()), &editor, &items, None);
        picker.search = "needle".to_string();
        let mut buffer = RenderBuffer::new(80, 24, &theme.style);

        picker.draw(&mut buffer).unwrap();

        let border_cell = &buffer.cells[picker.y * buffer.width + picker.x];
        assert_eq!(border_cell.style, theme.ui_style.popup_border);

        let selected_cell = &buffer.cells[(picker.y + 1) * buffer.width + picker.x + 3];
        assert_eq!(
            selected_cell.style,
            theme.selected_style(
                &theme.ui_style.picker_item,
                &theme.ui_style.picker_selected_item,
                SelectionForegroundPriority::Selection,
            )
        );

        let item_cell = &buffer.cells[(picker.y + 2) * buffer.width + picker.x + 3];
        assert_eq!(item_cell.style, theme.ui_style.picker_item);

        let prompt_cell = &buffer.cells[picker.layout().query_y * buffer.width + picker.x + 3];
        assert_eq!(prompt_cell.style, theme.ui_style.picker_prompt);
    }
}
