//! Painting of editor, plugin, diagnostic, and window state into a [`RenderBuffer`].
//!
//! This module translates the editor's logical layout into terminal cells and computes
//! incremental frame output. It owns clipping, style precedence, gutter and window
//! chrome, wrapped rows, cursor placement, and terminal attribute transitions. It does
//! not mutate buffer text or decide input behavior.
//!
//! Rendering caches are keyed by stable buffer identity inputs and content revisions.
//! Any feature that changes visible state without changing text must also advance the
//! editor's render generation or request an explicit render.

use crate::tab_stops::TabStops;
use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

use chrono::Local;
use crossterm::{
    cursor::{self, MoveTo},
    style, terminal, QueueableCommand as _,
};
use unicode_segmentation::UnicodeSegmentation as _;

use crate::{
    color::{blend_color, ensure_minimum_contrast, Color},
    config::{CursorShape, FormattingProvider, KeyAction, PickerIconStyle, StatuslineSection},
    editor::RenderCommand,
    local_paths::{local_place, real_place},
    lsp::{Diagnostic, DiagnosticSeverity},
    notification::{NotificationCounts, NotificationState, Severity},
    plugin::{rpc::RpcStatuslineSide, DecorationAnchor},
    splash,
    theme::{SelectionForegroundPriority, Style, SurfacePalette, Theme, Tone},
    ui::{statusline_section_icon, statusline_slot_style, IconCatalog, ScreenRect},
    undo::{TextPosition, TextRange},
    unicode_utils::{
        char_prefix, display_width, document_cell_width, fit_display_width, grapheme_len,
        is_control_grapheme, is_printable_ascii, trim_line_ending, truncate_display_width,
        truncate_display_width_from_end, truncate_display_width_with_marker, TruncationSide,
    },
    utils::{
        expand_user_path, get_workspace_path, git_checkout_root, git_directory, git_stays_local,
    },
    window::WindowId,
};

use super::{
    adjust_color_brightness, diagnostic_foreground, diagnostic_priority,
    display_layout::{DisplayLayout, InlineCommentContent, LineSegment},
    inline_comments::InlineCommentConnector,
    render_buffer::Change,
    Editor, Mode, PendingGitStatus, Point, Rect, RenderBuffer, StatuslineGitChanges, StyleCursor,
    GUTTER_SIGN_COLUMN_WIDTH, MAX_HIGHLIGHT_SLICE_BYTES,
};

fn diagnostic_row(diagnostics: &[&Diagnostic], available_width: usize) -> Option<String> {
    let diagnostic = diagnostics.first()?;
    if available_width == 0 {
        return None;
    }

    let indicator = "■".repeat(diagnostics.len());
    let message = diagnostic.message.replace('\n', " ");
    let message = message.trim();
    let row = if message.is_empty() {
        indicator
    } else {
        format!("{indicator} {message}")
    };

    if display_width(&row) <= available_width {
        return Some(fit_display_width(&row, available_width));
    }

    if available_width == 1 {
        return Some(truncate_display_width(&row, available_width));
    }

    let mut row = truncate_display_width(&row, available_width - 1);
    row.push('…');
    Some(fit_display_width(&row, available_width))
}

fn notification_badge(counts: NotificationCounts, width: usize, has_message: bool) -> String {
    let mut parts = Vec::new();
    if counts.needs_acknowledgment > 0 {
        parts.push(format!(
            "{} need{} attention",
            counts.needs_acknowledgment,
            if counts.needs_acknowledgment == 1 {
                "s"
            } else {
                ""
            }
        ));
    }
    if counts.unseen > 0 {
        parts.push(format!("{} missed", counts.unseen));
    }
    if counts.running > 1 || (counts.running > 0 && (!has_message || !parts.is_empty())) {
        parts.push(format!("{} running", counts.running));
    }
    if parts.is_empty() {
        return String::new();
    }
    let full = format!("[{} · :messages]", parts.join(" · "));
    let reserve = if has_message { 16 } else { 0 };
    if display_width(&full) + reserve <= width {
        return full;
    }
    let pending = counts.needs_acknowledgment + counts.unseen + counts.running;
    if pending > 0 {
        let compact = format!("[{pending}]");
        if display_width(&compact) + usize::from(has_message) < width {
            return compact;
        }
    }
    String::new()
}

fn notification_summary(text: &str, width: usize) -> String {
    if width >= 10 && display_width(text) > width {
        format!("{}…", truncate_display_width(text, width - 1))
    } else {
        truncate_display_width(text, width)
    }
}

fn diagnostics_by_visible_line(
    diagnostics: &[Diagnostic],
    visible_start: usize,
    visible_end: usize,
) -> HashMap<usize, Vec<&Diagnostic>> {
    let mut by_line: HashMap<usize, Vec<&Diagnostic>> = diagnostics
        .iter()
        .filter(|diagnostic| (visible_start..=visible_end).contains(&diagnostic.range.start.line))
        .fold(HashMap::new(), |mut by_line, diagnostic| {
            by_line
                .entry(diagnostic.range.start.line)
                .or_default()
                .push(diagnostic);
            by_line
        });
    for diagnostics in by_line.values_mut() {
        diagnostics.sort_by(|left, right| {
            diagnostic_priority(right.severity.as_ref())
                .cmp(&diagnostic_priority(left.severity.as_ref()))
        });
    }
    by_line
}

fn statusline_file_name(name: &str, current_folder: &Path) -> String {
    let name = name.strip_prefix("./").unwrap_or(name);
    Path::new(name)
        .strip_prefix(current_folder)
        .unwrap_or_else(|_| Path::new(name))
        .to_string_lossy()
        .into_owned()
}

#[derive(Clone)]
struct StatuslineSegment {
    text: String,
    style: Style,
    accents: Vec<StatuslineAccent>,
    truncation_side: TruncationSide,
}

#[derive(Clone)]
struct StatuslineAccent {
    column: usize,
    text: String,
    color: Color,
    minimum_contrast: Option<f32>,
}

fn rpc_statusline_segment(text: &str, style: &Style) -> StatuslineSegment {
    StatuslineSegment {
        text: statusline_icon_label("", text),
        style: style.clone(),
        accents: Vec::new(),
        truncation_side: TruncationSide::Right,
    }
}

struct StatuslineContext<'a> {
    mode: String,
    filename: String,
    file_path: Option<String>,
    position: String,
    syntax: Option<String>,
    git_branch: Option<String>,
    diagnostics: Option<(usize, usize)>,
    git_changes: Option<StatuslineGitChanges>,
    lsp_status: Option<String>,
    current_symbol: Option<String>,
    selection: Option<String>,
    recording: Option<char>,
    search_matches: Option<(usize, usize)>,
    indentation: String,
    encoding: &'static str,
    line_endings: &'static str,
    read_only: bool,
    modified: bool,
    external_file_change: Option<super::ExternalFileChange>,
    workspace: String,
    relative_path: Option<String>,
    buffer_index: String,
    window_index: String,
    file_size: String,
    agent_activity: Option<String>,
    formatter: Option<&'a str>,
    clock: String,
}

fn statusline_segment(
    section: StatuslineSection,
    context: &StatuslineContext<'_>,
    theme: &Theme,
    icon_style: PickerIconStyle,
    color_icons: bool,
) -> Option<StatuslineSegment> {
    let truncation_side = match section {
        StatuslineSection::Filename | StatuslineSection::RelativePath => TruncationSide::Left,
        _ => TruncationSide::Right,
    };
    let (text, accents) = match section {
        StatuslineSection::Mode => (format!(" {} ", context.mode), Vec::new()),
        StatuslineSection::GitBranch => {
            let branch = context.git_branch.as_deref()?;
            let glyph = match icon_style {
                PickerIconStyle::NerdFont => "",
                PickerIconStyle::Unicode => "⑂",
                PickerIconStyle::Ascii => "git",
                PickerIconStyle::None => "",
            };
            (statusline_icon_label(glyph, branch), Vec::new())
        }
        StatuslineSection::Filename => {
            let text = format!(" {} ", context.filename);
            let accents = context
                .external_file_change
                .and_then(|change| {
                    let marker = if change == super::ExternalFileChange::Deleted {
                        "[DELETED]"
                    } else {
                        "[CONFLICT]"
                    };
                    let offset = text.find(marker)?;
                    let color = theme.tone_color_or_default(Tone::Warning);
                    Some(StatuslineAccent {
                        column: display_width(&text[..offset]),
                        text: marker.to_string(),
                        color,
                        minimum_contrast: None,
                    })
                })
                .into_iter()
                .collect();
            (text, accents)
        }
        StatuslineSection::Syntax => {
            let syntax = context.syntax.as_deref()?;
            let icon = IconCatalog::file(
                context.file_path.as_deref().unwrap_or(&context.filename),
                icon_style,
            );
            let accents = (color_icons && !icon.glyph.is_empty())
                .then_some(icon.color)
                .flatten()
                .map(|color| StatuslineAccent {
                    column: 1,
                    text: icon.glyph.to_string(),
                    color,
                    minimum_contrast: None,
                })
                .into_iter()
                .collect();
            (statusline_icon_label(icon.glyph, syntax), accents)
        }
        StatuslineSection::Position => (context.position.clone(), Vec::new()),
        StatuslineSection::Diagnostics => {
            let (errors, warnings) = context.diagnostics?;
            statusline_diagnostics_label(errors, warnings, icon_style, color_icons, theme)?
        }
        StatuslineSection::GitChanges => {
            let changes = context.git_changes?;
            let text = format!(
                "+{} ~{} -{}",
                changes.added, changes.modified, changes.deleted
            );
            (
                statusline_icon_label(
                    statusline_section_icon(StatuslineSection::GitChanges, icon_style),
                    &text,
                ),
                Vec::new(),
            )
        }
        StatuslineSection::LspStatus => (
            statusline_icon_label(
                statusline_section_icon(StatuslineSection::LspStatus, icon_style),
                context.lsp_status.as_deref()?,
            ),
            Vec::new(),
        ),
        StatuslineSection::CurrentSymbol => (
            statusline_icon_label(
                statusline_section_icon(StatuslineSection::CurrentSymbol, icon_style),
                context.current_symbol.as_deref()?,
            ),
            Vec::new(),
        ),
        StatuslineSection::Selection => (
            statusline_icon_label(
                statusline_section_icon(StatuslineSection::Selection, icon_style),
                context.selection.as_deref()?,
            ),
            Vec::new(),
        ),
        StatuslineSection::Recording => {
            let label = format!("recording @{}", context.recording?);
            (
                statusline_icon_label(
                    statusline_section_icon(StatuslineSection::Recording, icon_style),
                    &label,
                ),
                Vec::new(),
            )
        }
        StatuslineSection::SearchMatches => {
            let (current, total) = context.search_matches?;
            let label = format!("{current}/{total}");
            (
                statusline_icon_label(
                    statusline_section_icon(StatuslineSection::SearchMatches, icon_style),
                    &label,
                ),
                Vec::new(),
            )
        }
        StatuslineSection::Indentation => (
            statusline_icon_label(
                statusline_section_icon(StatuslineSection::Indentation, icon_style),
                &context.indentation,
            ),
            Vec::new(),
        ),
        StatuslineSection::Encoding => (
            statusline_icon_label(
                statusline_section_icon(StatuslineSection::Encoding, icon_style),
                context.encoding,
            ),
            Vec::new(),
        ),
        StatuslineSection::LineEndings => (
            statusline_icon_label(
                statusline_section_icon(StatuslineSection::LineEndings, icon_style),
                context.line_endings,
            ),
            Vec::new(),
        ),
        StatuslineSection::ReadOnly => {
            if !context.read_only {
                return None;
            }
            (
                statusline_icon_label(
                    statusline_section_icon(StatuslineSection::ReadOnly, icon_style),
                    "RO",
                ),
                Vec::new(),
            )
        }
        StatuslineSection::Modified => {
            if !context.modified && context.external_file_change.is_none() {
                return None;
            }
            let label = match context.external_file_change {
                Some(super::ExternalFileChange::Deleted) => "deleted on disk",
                Some(_) => "conflict",
                None => "modified",
            };
            (
                statusline_icon_label(
                    statusline_section_icon(StatuslineSection::Modified, icon_style),
                    label,
                ),
                Vec::new(),
            )
        }
        StatuslineSection::Workspace => (
            statusline_icon_label(
                statusline_section_icon(StatuslineSection::Workspace, icon_style),
                &context.workspace,
            ),
            Vec::new(),
        ),
        StatuslineSection::RelativePath => (
            statusline_icon_label(
                statusline_section_icon(StatuslineSection::RelativePath, icon_style),
                context.relative_path.as_deref()?,
            ),
            Vec::new(),
        ),
        StatuslineSection::BufferIndex => (
            statusline_icon_label(
                statusline_section_icon(StatuslineSection::BufferIndex, icon_style),
                &context.buffer_index,
            ),
            Vec::new(),
        ),
        StatuslineSection::WindowIndex => (
            statusline_icon_label(
                statusline_section_icon(StatuslineSection::WindowIndex, icon_style),
                &context.window_index,
            ),
            Vec::new(),
        ),
        StatuslineSection::FileSize => (
            statusline_icon_label(
                statusline_section_icon(StatuslineSection::FileSize, icon_style),
                &context.file_size,
            ),
            Vec::new(),
        ),
        StatuslineSection::AgentActivity => (
            statusline_icon_label(
                statusline_section_icon(StatuslineSection::AgentActivity, icon_style),
                context.agent_activity.as_deref()?,
            ),
            Vec::new(),
        ),
        StatuslineSection::Formatter => (
            statusline_icon_label(
                statusline_section_icon(StatuslineSection::Formatter, icon_style),
                context.formatter?,
            ),
            Vec::new(),
        ),
        StatuslineSection::Clock => (
            statusline_icon_label(
                statusline_section_icon(StatuslineSection::Clock, icon_style),
                &context.clock,
            ),
            Vec::new(),
        ),
    };

    Some(StatuslineSegment {
        text,
        style: Style::default(),
        accents,
        truncation_side,
    })
}

fn statusline_diagnostics_label(
    errors: usize,
    warnings: usize,
    style: PickerIconStyle,
    color_icons: bool,
    theme: &Theme,
) -> Option<(String, Vec<StatuslineAccent>)> {
    if errors == 0 && warnings == 0 {
        return None;
    }

    let error_color = theme.tone_color_or_default(Tone::Error);
    let warning_color = theme.tone_color_or_default(Tone::Warning);
    let (error_marker, warning_marker, marker_gap, count_gap) = match style {
        PickerIconStyle::NerdFont => ("", "", "  ", " "),
        PickerIconStyle::Unicode => ("●", "▲", "  ", " "),
        PickerIconStyle::Ascii | PickerIconStyle::None => ("E", "W", " ", ""),
    };

    let mut text = String::from(" ");
    let mut accents = Vec::with_capacity(2);
    let mut has_badge = false;
    for (marker, count, color) in [
        (error_marker, errors, error_color),
        (warning_marker, warnings, warning_color),
    ] {
        if count == 0 {
            continue;
        }
        if has_badge {
            text.push_str(marker_gap);
        }
        let column = display_width(&text);
        text.push_str(marker);
        if color_icons && style != PickerIconStyle::None {
            accents.push(StatuslineAccent {
                column,
                text: marker.to_string(),
                color,
                minimum_contrast: Some(3.0),
            });
        }
        text.push_str(count_gap);
        text.push_str(&count.to_string());
        has_badge = true;
    }
    text.push(' ');

    Some((text, accents))
}

fn statusline_icon_label(glyph: &str, label: &str) -> String {
    if glyph.is_empty() {
        format!(" {label} ")
    } else {
        format!(" {glyph} {label} ")
    }
}

fn statusline_segments(
    sections: impl IntoIterator<Item = StatuslineSection>,
    context: &StatuslineContext<'_>,
    theme: &Theme,
    icon_style: PickerIconStyle,
    color_icons: bool,
) -> Vec<StatuslineSegment> {
    sections
        .into_iter()
        // Hidden sections must not shift the remaining sections into different color slots.
        .enumerate()
        .filter_map(|(index, section)| {
            let mut segment = statusline_segment(section, context, theme, icon_style, color_icons)?;
            segment.style = statusline_slot_style(theme, index);
            Some(segment)
        })
        .collect()
}

fn draw_statusline_left(
    buffer: &mut RenderBuffer,
    y: usize,
    limit: usize,
    segments: &[StatuslineSegment],
    base_style: &Style,
    separator: char,
) {
    let separator = separator.to_string();
    let separator_width = display_width(&separator);
    let mut x = 0;

    for (index, segment) in segments.iter().enumerate() {
        if x >= limit {
            break;
        }
        let next_style = segments
            .get(index + 1)
            .map(|next| &next.style)
            .unwrap_or(base_style);
        let has_separator = segment.style.bg != next_style.bg;
        let text_width = display_width(&segment.text);
        let desired_width = text_width + if has_separator { separator_width } else { 0 };
        let remaining = limit - x;
        if desired_width > remaining {
            let text = truncate_statusline_segment(segment, remaining);
            let visible_width = display_width(&text);
            draw_statusline_segment(buffer, x, y, &text, visible_width, segment);
            break;
        }

        draw_statusline_segment(buffer, x, y, &segment.text, text_width, segment);
        x += text_width;
        if has_separator {
            let transition = Style {
                fg: segment.style.bg,
                bg: next_style.bg,
                ..Default::default()
            };
            buffer.set_text(x, y, &separator, &transition);
            x += separator_width;
        }
    }
}

fn draw_statusline_right(
    buffer: &mut RenderBuffer,
    y: usize,
    width: usize,
    mut segments: Vec<StatuslineSegment>,
    base_style: &Style,
    separator: char,
) -> usize {
    let separator = separator.to_string();
    let separator_width = display_width(&separator);
    while segments.len() > 1
        && statusline_right_width(&segments, base_style, separator_width) > width
    {
        segments.remove(0);
    }
    if let Some(segment) = segments.first_mut() {
        let leading_width = if segment.style.bg != base_style.bg {
            separator_width
        } else {
            0
        };
        let available_text = width.saturating_sub(leading_width);
        if display_width(&segment.text) > available_text {
            segment.text = truncate_statusline_segment(segment, available_text);
        }
    }

    let total_width = statusline_right_width(&segments, base_style, separator_width).min(width);
    let start = width - total_width;
    let mut x = start;
    let mut previous_style = base_style;
    for segment in &segments {
        if segment.style.bg != previous_style.bg {
            let transition = Style {
                fg: segment.style.bg,
                bg: previous_style.bg,
                ..Default::default()
            };
            buffer.set_text(x, y, &separator, &transition);
            x += separator_width;
        }
        let text_width = display_width(&segment.text);
        draw_statusline_segment(buffer, x, y, &segment.text, text_width, segment);
        x += text_width;
        previous_style = &segment.style;
    }
    start
}

fn truncate_statusline_segment(segment: &StatuslineSegment, width: usize) -> String {
    match segment.truncation_side {
        TruncationSide::Left => {
            truncate_display_width_with_marker(&segment.text, width, "…", TruncationSide::Left)
        }
        TruncationSide::Right => truncate_display_width(&segment.text, width),
    }
}

fn statusline_right_width(
    segments: &[StatuslineSegment],
    base_style: &Style,
    separator_width: usize,
) -> usize {
    let mut previous_style = base_style;
    segments.iter().fold(0, |width, segment| {
        let transition = if segment.style.bg != previous_style.bg {
            separator_width
        } else {
            0
        };
        previous_style = &segment.style;
        width + transition + display_width(&segment.text)
    })
}

fn draw_statusline_segment(
    buffer: &mut RenderBuffer,
    x: usize,
    y: usize,
    text: &str,
    visible_width: usize,
    segment: &StatuslineSegment,
) {
    buffer.set_text(x, y, text, &segment.style);
    for accent in &segment.accents {
        let accent_width = display_width(&accent.text);
        if accent.column.saturating_add(accent_width) > visible_width {
            continue;
        }
        let color = match (accent.minimum_contrast, segment.style.bg) {
            (Some(minimum_contrast), Some(background)) => {
                ensure_minimum_contrast(accent.color, background, minimum_contrast)
            }
            _ => accent.color,
        };
        let accent_style = Style {
            fg: Some(color),
            ..segment.style.clone()
        };
        buffer.set_text(x + accent.column, y, &accent.text, &accent_style);
    }
}

fn statusline_directory_identity(path: &Path) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;

        let metadata = fs::metadata(path).ok()?;
        Some((metadata.dev(), metadata.ino()))
    }

    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

fn statusline_git_search_dir(
    file: Option<&str>,
    previous: Option<&Path>,
    previous_identity: Option<(u64, u64)>,
) -> (PathBuf, Option<(u64, u64)>) {
    let Some(file) = file else {
        let directory = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        return (directory, None);
    };
    let path = expand_user_path(file).unwrap_or_else(|_| PathBuf::from(file));
    let path = if path.is_absolute() {
        path
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let search_dir = if path.is_dir() {
        path
    } else {
        path.parent().unwrap_or(&path).to_path_buf()
    };
    let identity = statusline_directory_identity(&search_dir);
    if let (Some(previous), Some(identity)) = (previous, identity) {
        if Some(identity) == previous_identity
            && (previous == search_dir || statusline_directory_identity(previous) == Some(identity))
        {
            return (previous.to_path_buf(), Some(identity));
        }
    }
    (search_dir.canonicalize().unwrap_or(search_dir), identity)
}

fn git_head_path(search_dir: &Path) -> Option<PathBuf> {
    let git = git_directory(git_checkout_root(search_dir)?)?;
    local_place(Path::new("HEAD"), &real_place(&git))
}

/// Read the full branch name or short detached commit from a checkout or worktree.
pub fn git_branch_from_head(search_dir: &Path) -> Option<String> {
    let head = fs::read_to_string(git_head_path(search_dir)?).ok()?;
    let head = head.trim();
    let branch = head
        .strip_prefix("ref: refs/heads/")
        .or_else(|| head.strip_prefix("ref: "))
        .unwrap_or_else(|| head.get(..head.len().min(8)).unwrap_or(head));
    (!branch.is_empty()).then(|| branch.to_owned())
}

fn compact_git_branch(branch: &str) -> String {
    const MAX_WIDTH: usize = 25;
    if display_width(branch) <= MAX_WIDTH {
        return branch.to_string();
    }
    let parts = branch.split('/').collect::<Vec<_>>();
    let compact = if parts.len() >= 3 {
        parts[..parts.len() - 1]
            .iter()
            .map(|part| part.chars().next().unwrap_or('?').to_string())
            .chain(std::iter::once(parts[parts.len() - 1].to_string()))
            .collect::<Vec<_>>()
            .join("/")
    } else {
        branch.to_string()
    };
    if display_width(&compact) <= MAX_WIDTH {
        compact
    } else {
        let mut compact = truncate_display_width(&compact, MAX_WIDTH - 1);
        compact.push('…');
        compact
    }
}

fn git_repository_root(search_dir: &Path) -> Option<PathBuf> {
    git_checkout_root(search_dir)
        .filter(|root| git_stays_local(root))
        .map(Path::to_path_buf)
}

async fn git_changes_from_status(repository_root: PathBuf) -> Option<StatuslineGitChanges> {
    let args = ["status", "--porcelain=v1", "--untracked-files=normal"];
    let args = crate::git_scope::limited(&repository_root, &args)
        .await
        .ok()?;
    let mut command = tokio::process::Command::new("git");
    command
        .arg("-C")
        .arg(repository_root)
        .args(args)
        // Nobody asked for this run, so it must not lock out the user's own.
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(std::process::Stdio::null());
    let output = super::git_status_output(command, Duration::from_secs(30))
        .await
        .ok()?;
    output
        .status
        .success()
        .then(|| git_changes_from_porcelain(&String::from_utf8_lossy(&output.stdout)))
        .flatten()
}

fn git_changes_from_porcelain(status: &str) -> Option<StatuslineGitChanges> {
    let mut changes = StatuslineGitChanges::default();
    for line in status.lines() {
        let bytes = line.as_bytes();
        if bytes.len() < 2 {
            continue;
        }
        let (index, worktree) = (bytes[0], bytes[1]);
        if (index == b'?' && worktree == b'?') || index == b'A' || worktree == b'A' {
            changes.added += 1;
        } else if index == b'D' || worktree == b'D' {
            changes.deleted += 1;
        } else {
            changes.modified += 1;
        }
    }
    (changes.added + changes.modified + changes.deleted > 0).then_some(changes)
}

fn statusline_relative_path(file: Option<&str>, workspace_root: &Path) -> Option<String> {
    let file = file?;
    let path = expand_user_path(file).ok()?;
    let absolute = if path.is_absolute() {
        path
    } else {
        get_workspace_path().join(path)
    };
    Some(
        absolute
            .strip_prefix(workspace_root)
            .unwrap_or(&absolute)
            .to_string_lossy()
            .into_owned(),
    )
}

fn statusline_workspace_name(workspace_root: &Path) -> String {
    workspace_root
        .file_name()
        .and_then(OsStr::to_str)
        .filter(|name| !name.is_empty())
        .unwrap_or("workspace")
        .to_string()
}

fn statusline_file_is_read_only(file: Option<&str>) -> bool {
    file.and_then(|file| expand_user_path(file).ok())
        .and_then(|path| fs::metadata(path).ok())
        .is_some_and(|metadata| metadata.permissions().readonly())
}

fn statusline_file_size(bytes: usize) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    let bytes = bytes as f64;
    if bytes >= GIB {
        format!("{:.1} GB", bytes / GIB)
    } else if bytes >= MIB {
        format!("{:.1} MB", bytes / MIB)
    } else if bytes >= KIB {
        format!("{:.1} KB", bytes / KIB)
    } else {
        format!("{} B", bytes as usize)
    }
}

fn statusline_symbol_at(buffer: &crate::buffer::Buffer, cursor_line: usize) -> Option<String> {
    let first_line = cursor_line.saturating_sub(199);
    (first_line..=cursor_line)
        .rev()
        .filter_map(|line| buffer.get(line))
        .find_map(|line| statusline_symbol_from_declaration(trim_line_ending(&line)))
}

fn statusline_symbol_from_declaration(line: &str) -> Option<String> {
    let mut declaration = line.trim_start();
    if let Some(heading) = declaration.strip_prefix('#') {
        let heading = heading.trim_start_matches('#').trim();
        return (!heading.is_empty()).then(|| heading.to_string());
    }
    for prefix in ["pub(crate) ", "pub(super) ", "pub ", "export ", "default "] {
        if let Some(rest) = declaration.strip_prefix(prefix) {
            declaration = rest;
            break;
        }
    }
    if let Some(rest) = declaration.strip_prefix("const fn ") {
        declaration = rest;
        let name = declaration
            .split(|character: char| {
                !(character.is_alphanumeric() || matches!(character, '_' | ':' | '-'))
            })
            .next()
            .unwrap_or_default();
        return (!name.is_empty()).then(|| name.to_string());
    }
    for prefix in ["async ", "unsafe "] {
        if let Some(rest) = declaration.strip_prefix(prefix) {
            declaration = rest;
        }
    }
    for keyword in [
        "fn ",
        "def ",
        "function ",
        "class ",
        "struct ",
        "enum ",
        "trait ",
        "interface ",
        "type ",
        "mod ",
    ] {
        if let Some(rest) = declaration.strip_prefix(keyword) {
            let name = rest
                .split(|character: char| {
                    !(character.is_alphanumeric() || matches!(character, '_' | ':' | '-'))
                })
                .next()
                .unwrap_or_default();
            return (!name.is_empty()).then(|| name.to_string());
        }
    }
    if let Some(rest) = declaration.strip_prefix("impl ") {
        let name = rest
            .split(|character: char| matches!(character, '{' | '<') || character.is_whitespace())
            .next()
            .unwrap_or_default();
        return (!name.is_empty()).then(|| format!("impl {name}"));
    }
    for keyword in ["const ", "let ", "var "] {
        let Some(rest) = declaration.strip_prefix(keyword) else {
            continue;
        };
        let (name, value) = rest.split_once('=')?;
        if value.contains("=>") || value.trim_start().starts_with("function") {
            let name = name.trim();
            return (!name.is_empty()).then(|| name.to_string());
        }
    }
    None
}

fn decoration_local_x(
    decoration: &crate::plugin::Decoration,
    segment: &super::display_layout::LineSegment,
    line_width: usize,
    line_is_blank: bool,
    content_width: usize,
) -> Option<usize> {
    match decoration.anchor {
        DecorationAnchor::Column => {
            if !segment.first_segment && !decoration.repeat_linebreak {
                return None;
            }

            if !segment.first_segment && decoration.repeat_linebreak {
                Some(decoration.column)
            } else if decoration.only_whitespace && line_is_blank {
                (decoration.column >= segment.start_col)
                    .then(|| decoration.column.saturating_sub(segment.start_col))
            } else if segment.contains_display_col(decoration.column) {
                Some(segment.visual_offset + segment.visible_columns_before(decoration.column))
            } else {
                None
            }
        }
        DecorationAnchor::Eol => {
            if segment.end_col < line_width {
                return None;
            }

            Some(segment.visual_offset + segment.visible_columns_before(line_width))
        }
        DecorationAnchor::RightAlign => {
            if segment.end_col < line_width {
                return None;
            }

            let decoration_width = display_width(&decoration.text);
            Some(content_width.saturating_sub(decoration_width))
        }
    }
}

use super::display_layout::leading_whitespace_display_width;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TerminalCellStyle {
    fg: Color,
    bg: Color,
    bold: bool,
    italic: bool,
    underline: bool,
}

impl TerminalCellStyle {
    fn resolve(style: &Style, theme: &Style) -> Self {
        let (fg, bg) = resolve_cell_colors(style, theme);
        Self {
            fg,
            bg,
            bold: style.bold,
            italic: style.italic,
            underline: style.underline,
        }
    }

    fn queue_delta(
        self,
        output: &mut impl io::Write,
        previous: Option<Self>,
    ) -> anyhow::Result<()> {
        if previous.is_none_or(|old| old.bg != self.bg) {
            output.queue(style::SetBackgroundColor(self.bg.into()))?;
        }
        if previous.is_none_or(|old| old.fg != self.fg) {
            output.queue(style::SetForegroundColor(self.fg.into()))?;
        }
        if previous.is_none_or(|old| old.bold != self.bold) {
            output.queue(style::SetAttribute(if self.bold {
                style::Attribute::Bold
            } else {
                style::Attribute::NormalIntensity
            }))?;
        }
        if previous.is_none_or(|old| old.italic != self.italic) {
            output.queue(style::SetAttribute(if self.italic {
                style::Attribute::Italic
            } else {
                style::Attribute::NoItalic
            }))?;
        }
        if previous.is_none_or(|old| old.underline != self.underline) {
            output.queue(style::SetAttribute(if self.underline {
                style::Attribute::Underlined
            } else {
                style::Attribute::NoUnderline
            }))?;
        }
        Ok(())
    }
}

/// Encode changed cells while retaining only frame-local terminal state.
/// Every frame establishes its first style, so external terminal users cannot
/// invalidate a cross-frame style cache.
fn queue_diff_cells(
    output: &mut impl io::Write,
    change_set: &[Change<'_>],
    theme: &Style,
    terminal_width: usize,
) -> anyhow::Result<()> {
    let _span = crate::perf::PerfSpan::start("render:encode_and_queue");
    crate::perf::increment("terminal:changed_cells", change_set.len() as u64);
    let mut previous_style = None;
    let mut cursor_position = None;
    let mut text = String::new();
    let mut i = 0;
    while i < change_set.len() {
        let change = &change_set[i];
        let (x, y) = (change.x, change.y);
        let cell_style = &change.cell.style;
        let terminal_style = TerminalCellStyle::resolve(cell_style, theme);
        if cursor_position != Some((x, y)) {
            output.queue(MoveTo(x as u16, y as u16))?;
        }
        terminal_style.queue_delta(output, previous_style)?;
        previous_style = Some(terminal_style);

        let mut next_x = x;
        text.clear();
        while i < change_set.len() {
            let change = &change_set[i];
            if change.y != y || change.x != next_x || change.cell.style != *cell_style {
                break;
            }
            let cell_text = terminal_safe_cell_text(&change.cell.text);
            let cell_width = display_width(cell_text).max(1);
            text.push_str(cell_text);
            next_x += cell_width;
            i += 1;
            while cell_width > 1 && i < change_set.len() {
                let padding = &change_set[i];
                if padding.y != y || padding.x >= next_x || padding.cell.text != " " {
                    break;
                }
                i += 1;
            }
        }
        // A blank suffix can be erased in three bytes instead of printing
        // hundreds of spaces. EL uses the current background color and does
        // not advance the cursor. Never erase beyond this changed run.
        let visible = text.trim_end_matches(' ');
        let trailing_spaces = text.len() - visible.len();
        if next_x == terminal_width && trailing_spaces > 3 {
            if !visible.is_empty() {
                output.queue(style::Print(visible))?;
            }
            output.queue(terminal::Clear(terminal::ClearType::UntilNewLine))?;
            cursor_position = Some((next_x - trailing_spaces, y));
        } else {
            output.queue(style::Print(text.as_str()))?;
            cursor_position = Some((next_x, y));
        }
    }
    Ok(())
}

fn terminal_safe_cell_text(text: &str) -> &str {
    if !is_printable_ascii(text) && text.chars().any(char::is_control) {
        "�"
    } else {
        text
    }
}

pub(super) fn resolve_cell_colors(cell_style: &Style, theme_style: &Style) -> (Color, Color) {
    let theme_bg = theme_style.bg.unwrap_or(Color::Rgb { r: 0, g: 0, b: 0 });
    let theme_fg = theme_style.fg.unwrap_or(Color::Rgb {
        r: 255,
        g: 255,
        b: 255,
    });
    let fg = cell_style
        .fg
        .map_or(theme_fg, |fg| blend_color(fg, theme_bg));
    let bg = cell_style
        .bg
        .map_or(theme_bg, |bg| blend_color(bg, theme_bg));

    (fg, bg)
}

#[derive(Clone, Copy)]
struct SourceSegmentGeometry<'a> {
    model: crate::config::EditingModel,
    x: usize,
    y: usize,
    width: usize,
    tab_width: &'a TabStops,
}

fn render_source_segment(
    buffer: &mut RenderBuffer,
    segment: &LineSegment,
    line: &str,
    geometry: SourceSegmentGeometry<'_>,
    styles: &mut StyleCursor<'_>,
    theme_style: &Style,
    theme: &Theme,
) {
    let clear = |start: usize, width: usize, buffer: &mut RenderBuffer| {
        if matches!(theme_style.bg, Some(Color::Rgba { .. })) {
            buffer.fill_rect(start, geometry.y, width, 1, ' ', theme_style, theme);
        } else {
            buffer.fill_ascii_spaces(start, geometry.y, width, theme_style);
        }
    };
    let text = &line[segment.start_byte..segment.end_byte];
    if segment.concealed.is_empty()
        && segment.column_changes.is_empty()
        && text.bytes().all(|byte| (b' '..=b'~').contains(&byte))
    {
        let skipped = segment
            .start_col
            .saturating_sub(segment.start_grapheme_col)
            .min(text.len());
        let first_column = segment.start_grapheme_col + skipped;
        let local_x = segment.visual_offset + first_column.saturating_sub(segment.start_col);
        let visible = &text[skipped
            ..text
                .len()
                .min(skipped.saturating_add(geometry.width.saturating_sub(local_x)))];
        if local_x > 0 {
            clear(geometry.x, local_x.min(geometry.width), buffer);
        }
        let filled = local_x.saturating_add(visible.len()).min(geometry.width);
        if filled < geometry.width {
            clear(geometry.x + filled, geometry.width - filled, buffer);
        }
        if styles.is_empty() {
            buffer.set_printable_ascii(geometry.x + local_x, geometry.y, visible, theme_style);
            return;
        }
        let mut offset = 0;
        while offset < visible.len() {
            let source = segment.source_offset + segment.start_byte + skipped + offset;
            let style = styles.style_at(source).unwrap_or(theme_style);
            let end = styles
                .next_change()
                .map(|boundary| offset + boundary.saturating_sub(source).max(1))
                .unwrap_or(visible.len())
                .min(visible.len());
            buffer.set_printable_ascii(
                geometry.x + local_x + offset,
                geometry.y,
                &visible[offset..end],
                style,
            );
            offset = end;
        }
        return;
    }

    clear(geometry.x, geometry.width, buffer);
    let mut grapheme_col = segment.start_grapheme_col;
    let mut byte_offset = 0;
    let mut skip_until_col = None;
    while byte_offset < text.len() {
        let remaining = &text[byte_offset..];
        let Some(grapheme) = remaining.graphemes(true).next() else {
            break;
        };
        let width = geometry
            .model
            .source_cell_width(grapheme, grapheme_col, geometry.tab_width);
        if let Some(end_col) = skip_until_col {
            grapheme_col += width;
            byte_offset += grapheme.len();
            if grapheme_col >= end_col {
                skip_until_col = None;
            }
            continue;
        }
        if let Some((replacement, end_col)) = segment.replacement_at(grapheme_col) {
            let local_x = segment.visual_offset + segment.visible_columns_before(grapheme_col);
            if local_x < geometry.width {
                let source = segment.source_offset + segment.start_byte + byte_offset;
                let style = styles.style_at(source).unwrap_or(theme_style);
                let drawn = truncate_display_width(&replacement, geometry.width - local_x);
                if !drawn.is_empty() {
                    buffer.set_text(geometry.x + local_x, geometry.y, &drawn, style);
                }
            }
            grapheme_col += width;
            byte_offset += grapheme.len();
            if grapheme_col < end_col {
                skip_until_col = Some(end_col);
            }
            continue;
        }
        if grapheme_col < segment.start_col || segment.hides_source_column(grapheme_col) {
            grapheme_col += width;
            byte_offset += grapheme.len();
            continue;
        }
        let local_x = segment.visual_offset + segment.visible_columns_before(grapheme_col);
        if local_x >= geometry.width {
            break;
        }
        let source = segment.source_offset + segment.start_byte + byte_offset;
        let style = styles.style_at(source).unwrap_or(theme_style);
        if grapheme.len() == 1 && matches!(grapheme.as_bytes()[0], b' '..=b'~') {
            let available = remaining.len().min(geometry.width - local_x);
            let boundary = styles
                .next_change()
                .map(|boundary| boundary.saturating_sub(source).max(1))
                .unwrap_or(available);
            let limit = available.min(boundary);
            let mut length = remaining.as_bytes()[..limit]
                .iter()
                .position(|byte| !matches!(byte, b' '..=b'~'))
                .unwrap_or(limit);
            if let Some(hidden_at) = segment.next_concealed_column_after(grapheme_col) {
                length = length.min(hidden_at.saturating_sub(grapheme_col)).max(1);
            }
            // An ASCII base may become part of the following non-ASCII
            // grapheme, such as e plus an accent or a keycap sequence.
            if length < remaining.len()
                && !remaining.as_bytes()[length].is_ascii()
                && remaining[length - 1..]
                    .graphemes(true)
                    .next()
                    .is_some_and(|joined| joined.len() > 1)
            {
                length -= 1;
            }
            if length > 0 {
                buffer.set_printable_ascii(
                    geometry.x + local_x,
                    geometry.y,
                    &remaining[..length],
                    style,
                );
                grapheme_col += length;
                byte_offset += length;
                continue;
            }
        }
        if is_control_grapheme(grapheme) {
            // The terminal would drop or run the character. Its cell must still be visible,
            // because the cursor can stop there and edits change it.
            buffer.set_text(geometry.x + local_x, geometry.y, "·", style);
        } else if grapheme == "\t" || (width > 0 && display_width(grapheme) == 0) {
            let cells = segment.visible_columns_before(grapheme_col + width)
                - segment.visible_columns_before(grapheme_col);
            buffer.fill_ascii_spaces(
                geometry.x + local_x,
                geometry.y,
                cells.min(geometry.width - local_x),
                style,
            );
        } else {
            buffer.set_text(geometry.x + local_x, geometry.y, grapheme, style);
        }
        grapheme_col += width;
        byte_offset += grapheme.len();
    }
}

impl Editor {
    pub(crate) fn terminal_cursor_state(&self) -> crate::terminal_output::CursorState {
        // Native windows receive the real caret even in Normal mode. A modal
        // workspace that suppresses the editor block must still hide it.
        let block_in_grid = self.uses_synthetic_block_cursor()
            && (!self.native_window || self.workspace_manager.is_active());
        let position = (self.is_focused && !block_in_grid)
            .then(|| self.render_cursor_position())
            .flatten()
            .filter(|&(x, y)| x < usize::from(self.size.0) && y < usize::from(self.size.1));
        let surface = self
            .last_rendered_cursor_surface
            .as_ref()
            .unwrap_or(&self.theme.style);
        crate::terminal_output::CursorState {
            position,
            shape: self.active_cursor_shape(),
            color: Some(
                self.guide_cursor_color()
                    .unwrap_or_else(|| self.theme.terminal_cursor_color(surface)),
            ),
        }
    }

    fn update_terminal_cursor_surface(
        &mut self,
        buffer: &RenderBuffer,
        cursor_position: Option<(usize, usize)>,
    ) {
        self.last_rendered_cursor_surface = cursor_position
            .and_then(|(x, y)| {
                (x < buffer.width && y < buffer.height)
                    .then(|| buffer.cells.get(y * buffer.width + x))
                    .flatten()
            })
            .map(|cell| cell.style.clone());
    }

    /// Returns the cells changed since the last rendered frame. The previous
    /// frame is updated after its diff has been sent to the terminal, so later
    /// partial renders can continue to draw into the caller-owned buffer.
    fn render_buffer_changes<'a>(&mut self, buffer: &'a RenderBuffer) -> Vec<Change<'a>> {
        let _span = crate::perf::PerfSpan::start("render:compare_cells");
        let previous = self.previous_render_buffer.get_or_insert_with(|| {
            RenderBuffer::new(buffer.width, buffer.height, &Style::default())
        });

        if previous.width != buffer.width || previous.height != buffer.height {
            previous.reset(buffer.width, buffer.height, &Style::default());
        }

        if self.force_full_redraw {
            return buffer
                .cells
                .iter()
                .enumerate()
                .map(|(position, cell)| Change {
                    x: position % buffer.width,
                    y: position / buffer.width,
                    cell,
                })
                .collect();
        }

        buffer.diff(previous)
    }

    /// Sends the cells that differ from the last frame and remembers them.
    pub(super) fn flush_frame(&mut self, buffer: &RenderBuffer) -> anyhow::Result<()> {
        let changes = self.render_buffer_changes(buffer);
        self.render_diff(&changes)?;
        self.commit_render_buffer_changes(&changes);
        Ok(())
    }

    fn commit_render_buffer_changes(&mut self, changes: &[Change<'_>]) {
        if !self.terminal_output_enabled {
            self.last_detached_changed_rows.clear();
            for change in changes {
                if self.last_detached_changed_rows.last() != Some(&change.y) {
                    self.last_detached_changed_rows.push(change.y);
                }
            }
        }
        self.previous_render_buffer
            .as_mut()
            .expect("render buffer diff requires a previous frame")
            .apply_changes(changes);
        self.force_full_redraw = false;
        self.last_rendered_viewport = self.rendered_viewport();
        if self.terminal_output_enabled {
            self.notification_frame_presented(Instant::now());
        }
    }

    /// Renders the entire editor state to the terminal
    /// This is the main entry point for all rendering operations
    pub fn render(&mut self, buffer: &mut RenderBuffer) -> anyhow::Result<()> {
        if let Some(message) = self.clipboard_notice.take() {
            self.set_quiet_message(Some(message));
        }
        if self.render_is_deferred() {
            self.request_motion_render(super::MotionRender::Full);
            return Ok(());
        }
        self.begin_image_frame(super::image_frame::Repaint::Everything);
        self.reserve_draft_images();
        self.reserve_conversation_images();

        buffer.shortcut_help_regions.clear();
        buffer.overlay_rects.clear();
        let _span = crate::perf::PerfSpan::start("render:full");
        #[cfg(test)]
        {
            self.full_render_count += 1;
        }
        let prepare_span = crate::perf::PerfSpan::start("render:prepare");
        self.update_gutter_width();
        self.apply_panel_layout();
        if self.force_full_redraw {
            buffer.reset(
                usize::from(self.size.0),
                usize::from(self.size.1),
                &self.theme.style,
            );
        }
        self.fix_cursor_pos();
        self.check_bounds();
        if let Some(layout) = self
            .current_dialog
            .as_ref()
            .and_then(|dialog| dialog.inline_comment_id())
            .and_then(|id| self.inline_comment_overlay_layout(id))
        {
            if let Some(dialog) = &mut self.current_dialog {
                dialog.update_overlay_layout(layout);
            }
        }
        drop(prepare_span);
        // Render all windows
        let windows_span = crate::perf::PerfSpan::start("render:windows");
        let window_count = self.window_manager.window_count();
        for window_id in 0..window_count {
            self.render_window(buffer, window_id)?;
        }
        drop(windows_span);

        // Render window separators
        self.render_all_window_separators(buffer)?;

        // Startup splash over the pristine scratch window (docs/SPLASH.md)
        self.render_splash(buffer);
        self.paint_agent_preview(buffer)?;

        self.refresh_transcript_jump_keys();
        self.panel_manager.set_mermaid(self.conversation_mermaid());
        let mut active_panel_dividers = Vec::with_capacity(3);
        if let Some(super::DividerDrag {
            target: super::DividerResizeTarget::Panel { id, .. },
            ..
        }) = self.divider_drag.as_ref()
        {
            active_panel_dividers.push(id.as_str());
        }
        if let Some(mode) = self.pane_resize_mode.as_ref() {
            for target in [mode.vertical.as_ref(), mode.horizontal.as_ref()]
                .into_iter()
                .flatten()
            {
                if let super::DividerResizeTarget::Panel { id, .. } = target {
                    active_panel_dividers.push(id.as_str());
                }
            }
        }
        let panels_span = crate::perf::PerfSpan::start("render:panels");
        self.panel_manager.render_with_active_dividers(
            buffer,
            &self.theme,
            &active_panel_dividers,
            self.config.window_borders_ascii,
        );
        self.paint_conversation_images(buffer);
        self.paint_panel_draft_images(buffer);
        drop(panels_span);

        // Render global UI elements
        let chrome_span = crate::perf::PerfSpan::start("render:chrome");
        self.draw_statusline(buffer);
        // A modal workspace replaces editor chrome but remains below dialogs
        // and overlays so prompts and transient menus stay interactive.
        if self.workspace_manager.is_active() {
            buffer.shortcut_help_regions.clear();
        }
        self.workspace_manager
            .render(buffer, &self.theme, self.picker_icons());
        if self.workspace_manager.is_active() {
            let (context, _) = self.workspace_manager.shortcut_actions();
            for help in &mut buffer.shortcut_help_regions {
                help.context.clone_from(&context);
            }
        }
        if let Some(tutorial) = &self.tutorial_controller {
            let shortcut = self.tutorial_shortcut();
            crate::ui::draw_tutorial_coach(buffer, &self.theme, tutorial, shortcut.as_deref());
        }
        // Render all plugins
        self.render_from_plugins(buffer)?;
        drop(chrome_span);

        // Update overlay positions and render them
        let overlays_span = crate::perf::PerfSpan::start("render:overlays+cursor");
        let cursor_position = self.update_and_render_overlays(buffer)?;
        self.render_learn_coach(buffer);
        // Modal content and its action menu must be above plugin paint commands
        // and floating overlays, which may otherwise erase text or borders.
        self.render_dialog(buffer)?;
        // The final row belongs to the editor, including inside modal workspaces.
        self.draw_commandline(buffer);

        self.shortcut_help_regions
            .clone_from(&buffer.shortcut_help_regions);
        if let Some(help) = &self.keyboard_shortcuts {
            help.render(buffer, &self.theme)?;
        }
        let cursor_position = self.render_guide(buffer).unwrap_or(cursor_position);
        self.update_terminal_cursor_surface(buffer, cursor_position);
        self.render_cursor_cell(buffer, cursor_position);
        self.last_rendered_cursor_position = cursor_position;
        drop(overlays_span);

        // Graphics are emitted after cells. Drop any image a popup has covered
        // so the placement cannot hide that popup, and rewrite the frame when
        // the set of visible images changes.
        self.commit_images(buffer);
        // Flush changes to terminal
        let diff_span = crate::perf::PerfSpan::start("render:diff+flush");
        self.present_frame(buffer)?;
        drop(diff_span);
        self.last_rendered_window = self.window_manager.active_stable_window_id();
        self.render_generation = self.render_generation.wrapping_add(1);

        Ok(())
    }

    pub(crate) fn uses_synthetic_block_cursor(&self) -> bool {
        #[cfg(feature = "helix")]
        if self.felix_prompt().is_some() {
            return false;
        }

        let dialog_allows_editor_cursor = self
            .current_dialog
            .as_ref()
            .map(|dialog| dialog.allows_event_passthrough())
            .unwrap_or(true);

        self.is_focused
            && !self.guide_has_keyboard()
            && self.focused_terminal().is_none()
            && dialog_allows_editor_cursor
            && !self.has_term()
            && !self.panel_manager.has_focused_panel()
            && !self.is_waiting_for_key_sequence()
            && matches!(
                self.mode,
                Mode::Normal | Mode::Visual | Mode::VisualLine | Mode::VisualBlock
            )
    }

    fn render_cursor_cell(
        &self,
        buffer: &mut RenderBuffer,
        cursor_position: Option<(usize, usize)>,
    ) {
        if self.native_window
            || self.workspace_manager.is_active()
            || !self.uses_synthetic_block_cursor()
        {
            return;
        }

        let Some((x, y)) = cursor_position else {
            return;
        };
        if x >= buffer.width || y >= buffer.height {
            return;
        }

        let pos = y * buffer.width + x;
        let Some(cell) = buffer.cells.get_mut(pos) else {
            return;
        };

        let cursor_style = self.theme.synthetic_cursor_style(&cell.style);
        cell.style = cursor_style;
    }

    pub(crate) fn render_motion_frame(&mut self, buffer: &mut RenderBuffer) -> anyhow::Result<()> {
        if self.render_is_deferred() {
            self.request_motion_render(super::MotionRender::Window);
            return Ok(());
        }
        if !self.can_reuse_editor_surfaces() {
            return self.render(buffer);
        }
        let _span = crate::perf::PerfSpan::start("render:motion_frame");
        self.render_editor_frame(buffer, /*all_windows*/ false)
    }

    /// Repaint editor-owned decorations without rebuilding unchanged docked panes.
    pub(crate) fn render_editor_windows_frame(
        &mut self,
        buffer: &mut RenderBuffer,
    ) -> anyhow::Result<()> {
        if self.render_is_deferred() {
            self.request_motion_render(super::MotionRender::EditorWindows);
            return Ok(());
        }
        if !self.can_reuse_editor_surfaces() {
            return self.render(buffer);
        }
        let _span = crate::perf::PerfSpan::start("render:editor_windows");
        self.render_editor_frame(buffer, /*all_windows*/ true)
    }

    fn can_reuse_editor_surfaces(&self) -> bool {
        let has_visible_overlay = self.overlay_manager.has_visible_content();
        let has_docked_panels = (self.current_dialog.is_some() || has_visible_overlay)
            && (self
                .panel_manager
                .reserved_left_width(usize::from(self.size.0))
                > 0
                || self
                    .panel_manager
                    .reserved_right_width(usize::from(self.size.0))
                    > 0
                || self
                    .panel_manager
                    .reserved_top_height(usize::from(self.size.1))
                    > 0
                || self
                    .panel_manager
                    .reserved_bottom_height(usize::from(self.size.1))
                    > 0);
        self.previous_render_buffer.is_some()
            && self.learn_session.is_none()
            && !self.force_full_redraw
            && self.last_rendered_window == self.window_manager.active_stable_window_id()
            && self.current_dialog.as_ref().is_none_or(|dialog| {
                dialog.allows_event_passthrough() && !has_docked_panels
            })
            && self.keyboard_shortcuts.is_none()
            && !self.guide_is_open()
            && !self.keymap_hints_visible
            && !self.panel_manager.has_focused_panel()
            && !self.workspace_manager.is_active()
            // Editor-window frames repaint overlays themselves; only preserved panes
            // need a complete frame when a floating overlay can overlap them.
            && (!has_visible_overlay || !has_docked_panels)
            && self.render_commands.is_empty()
            && !self.has_term()
    }

    fn render_editor_frame(
        &mut self,
        buffer: &mut RenderBuffer,
        all_windows: bool,
    ) -> anyhow::Result<()> {
        self.begin_image_frame(if all_windows {
            super::image_frame::Repaint::Windows
        } else {
            super::image_frame::Repaint::Window(self.window().id)
        });
        buffer.overlay_rects.clear();
        self.update_gutter_width();
        self.fix_cursor_pos();
        if all_windows {
            for window_id in 0..self.window_manager.window_count() {
                self.render_window(buffer, window_id)?;
            }
            self.render_all_window_separators(buffer)?;
        } else {
            self.render_window(buffer, self.window_manager.active_window_id())?;
        }
        self.paint_agent_preview(buffer)?;
        self.render_ui_chrome(buffer)?;
        let cursor_position = self.update_and_render_overlays(buffer)?;
        self.render_learn_coach(buffer);
        self.render_dialog(buffer)?;
        self.shortcut_help_regions
            .clone_from(&buffer.shortcut_help_regions);
        self.update_terminal_cursor_surface(buffer, cursor_position);
        self.render_cursor_cell(buffer, cursor_position);
        self.last_rendered_cursor_position = cursor_position;

        self.commit_images(buffer);
        self.present_frame(buffer)?;
        self.last_rendered_window = self.window_manager.active_stable_window_id();
        self.render_generation = self.render_generation.wrapping_add(1);

        Ok(())
    }

    pub(crate) fn can_render_cursor_motion_delta(&self) -> bool {
        self.terminal_output_enabled
            && !self.blood_is_moving()
            && self.visible_inline_suggestion().is_none()
            && self.can_reuse_editor_surfaces()
            && self.last_rendered_viewport.is_some()
            && self.last_rendered_viewport == self.rendered_viewport()
            && !self.relative_line_numbers_enabled()
            && self.uses_synthetic_block_cursor()
            && self.current_dialog.is_none()
            && !self.panel_manager.has_focused_panel()
            && !self.is_visual()
            && self.active_search.is_none()
            && (self.search_term.is_empty()
                || !self.config.search.hlsearch
                || self.search_highlights_suppressed)
            && !self.overlay_manager.has_visible_content()
            && !self.active_buffer_has_diagnostics()
    }

    fn active_buffer_has_diagnostics(&self) -> bool {
        if !self.config.show_diagnostics {
            return false;
        }
        let Ok(Some(uri)) = self.current_buffer().uri() else {
            return false;
        };

        self.diagnostics
            .get(&uri)
            .is_some_and(|diagnostics| !diagnostics.is_empty())
    }

    pub(crate) fn render_cursor_motion_delta(
        &mut self,
        buffer: &mut RenderBuffer,
    ) -> anyhow::Result<()> {
        if self.render_is_deferred() {
            self.request_motion_render(super::MotionRender::Cursor);
            return Ok(());
        }
        if self.explore.enabled {
            return self.render_motion_frame(buffer);
        }
        let _span = crate::perf::PerfSpan::start("render:motion_delta");
        self.update_gutter_width();
        self.fix_cursor_pos();

        if self.last_rendered_viewport != self.rendered_viewport() {
            return self.render_motion_frame(buffer);
        }

        let new_cursor_position = self.render_cursor_position();
        let active_window_id = self.window_manager.active_window_id();
        let matching_bracket_rows = self
            .window_manager
            .window_at_index(active_window_id)
            .cloned()
            .map(|window| {
                self.matching_bracket_points(&window)
                    .into_iter()
                    .map(|point| point.y)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let mut rows = Vec::with_capacity(
            4 + self.last_rendered_bracket_rows.len() + matching_bracket_rows.len(),
        );
        if let Some((_, y)) = self.last_rendered_cursor_position {
            rows.push(y);
        }
        if let Some((_, y)) = new_cursor_position {
            rows.push(y);
        }
        rows.extend(self.last_rendered_bracket_rows.iter().copied());
        rows.extend(matching_bracket_rows.iter().copied());

        let status_y = (self.size.1 as usize).saturating_sub(2);
        let command_y = (self.size.1 as usize).saturating_sub(1);
        rows.push(status_y);
        rows.push(command_y);

        // The content renderer walks one forward-only StyleCursor across the
        // rows, so they must be unique and in increasing order; a duplicate
        // row (same-row motion) or an earlier row (upward motion) would
        // otherwise re-render after its spans were already consumed, losing
        // its syntax highlighting.
        rows.sort_unstable();
        rows.dedup();

        if self.force_full_redraw
            || self
                .previous_render_buffer
                .as_ref()
                .is_none_or(|frame| (frame.width, frame.height) != (buffer.width, buffer.height))
        {
            return self.render(buffer);
        }
        self.render_window_rows(buffer, active_window_id, &rows)?;
        #[cfg(feature = "helix")]
        if self.config.editing_model == crate::config::EditingModel::Helix {
            if let Some(window) = self.window_manager.window_at_index(active_window_id) {
                self.render_felix_selections(buffer, window, Some(&rows));
            }
        }
        self.draw_statusline(buffer);
        self.draw_commandline(buffer);
        self.update_terminal_cursor_surface(buffer, new_cursor_position);
        self.render_cursor_cell(buffer, new_cursor_position);

        // The last successful flush already owns the cells we need for comparison.
        let previous = self
            .previous_render_buffer
            .as_ref()
            .expect("validated frame");
        let changes = buffer.diff_rows(previous, &rows);
        self.render_diff(&changes)?;
        self.commit_render_buffer_changes(&changes);
        self.last_rendered_cursor_position = new_cursor_position;
        self.last_rendered_bracket_rows = matching_bracket_rows;
        self.render_generation = self.render_generation.wrapping_add(1);

        Ok(())
    }

    /// Repaint document-aware editor windows while reusing unchanged docked
    /// surfaces. The shared frame path falls back to a full render when an
    /// overlay, layout invalidation, or other surface makes reuse unsafe.
    pub(super) fn render_edited_window_rows(
        &mut self,
        buffer: &mut RenderBuffer,
    ) -> anyhow::Result<()> {
        self.render_editor_windows_frame(buffer)
    }

    fn render_window_rows(
        &mut self,
        buffer: &mut RenderBuffer,
        window_id: usize,
        terminal_rows: &[usize],
    ) -> anyhow::Result<()> {
        let window_data = self.window_manager.window_at_index(window_id).cloned();
        let Some(window) = window_data else {
            return Ok(());
        };
        if !self.window_manager.is_presented(window.id) {
            return Ok(());
        }

        let local_rows = terminal_rows
            .iter()
            .filter_map(|row| row.checked_sub(window.position.y))
            .filter_map(|row| row.checked_sub(self.window_content_top(&window)))
            .filter(|row| *row < self.window_content_height(&window))
            .collect::<Vec<_>>();
        if local_rows.is_empty() {
            return Ok(());
        }

        self.render_gutter_rows_in_window(buffer, &window, window_id, &local_rows);
        self.render_main_content_in_window(buffer, &window, Some(&local_rows))?;
        self.render_line_highlight_rows_in_window(buffer, &window, &local_rows);
        self.render_matching_brackets_in_window(buffer, &window, Some(terminal_rows));

        Ok(())
    }

    fn render_gutter_rows_in_window(
        &mut self,
        buffer: &mut RenderBuffer,
        window: &crate::window::Window,
        window_id: usize,
        local_rows: &[usize],
    ) {
        let layout = self.layout_for_window(window);
        let window_buffer = &self.buffer_manager[window.buffer_index];
        let mut line_count = window_buffer.navigable_line_count();
        if self.window_manager.active_window_id() == window_id && self.is_insert() {
            line_count = line_count.max(window.vtop + window.cy + 1);
        }

        for &row in local_rows {
            self.render_gutter_row_in_window(buffer, window, &layout, line_count, row);
        }
    }

    fn render_gutter_row_in_window(
        &self,
        buffer: &mut RenderBuffer,
        window: &crate::window::Window,
        layout: &DisplayLayout,
        line_count: usize,
        row: usize,
    ) {
        if self.buffer_manager[window.buffer_index].directory.is_some() {
            // Only the normal one-cell text inset remains in directory windows.
            buffer.set_text(
                window.position.x,
                self.window_to_terminal_y(window, row),
                " ",
                &self.theme.style,
            );
            return;
        }
        let lane_width = self.inline_comment_lane_width(window);
        let lane_x =
            window.position.x + self.gutter_width_for_buffer_index(window.buffer_index) + 1;
        let term_y = self.window_to_terminal_y(window, row);
        if let Some(comment) = layout.inline_comment_row(row) {
            let style = &self.theme.style;
            let width = self.gutter_width_for_window(window) + 1;
            buffer.fill_rect(window.position.x, term_y, width, 1, ' ', style, &self.theme);
            if lane_width > 0 && comment.content != InlineCommentContent::TopEdge {
                let guide = if comment.starts_connection {
                    match (self.config.window_borders_ascii, lane_width >= 4) {
                        (false, true) => "╭───",
                        (false, false) => "╭─",
                        (true, true) => "+---",
                        (true, false) => "+-",
                    }
                } else if self.config.window_borders_ascii {
                    ":"
                } else {
                    "┆"
                };
                buffer.set_text(
                    lane_x,
                    term_y,
                    guide,
                    &if self.inline_comment_is_current_at(window, comment.line, false) {
                        self.theme.current_inline_comment_guide_style()
                    } else {
                        self.theme.inline_comment_guide_style()
                    },
                );
            }
            return;
        }
        let number_width = self.line_number_width_for_window(window);
        let gutter_style = self.theme.gutter_style.fallback_bg(&self.theme.style);
        let segment = layout.row(row).filter(|segment| segment.first_segment);
        let cursor_line = window.vtop + window.cy;
        let is_cursor_line =
            segment.is_some_and(|segment| segment.line < line_count && segment.line == cursor_line);
        let line_number = segment
            .filter(|segment| segment.line < line_count)
            .map(|segment| {
                if self.relative_line_numbers_enabled() {
                    if is_cursor_line {
                        segment.line + 1
                    } else {
                        segment.line.abs_diff(cursor_line)
                    }
                } else {
                    segment.line + 1
                }
            });
        let number_text = line_number
            .map(|line_number| {
                if self.relative_line_numbers_enabled() && is_cursor_line {
                    format!("{line_number:<number_width$} ")
                } else {
                    format!("{line_number:>number_width$} ")
                }
            })
            .unwrap_or_else(|| " ".repeat(number_width + 1));
        let text = format!("{}{number_text}", " ".repeat(GUTTER_SIGN_COLUMN_WIDTH));
        let term_x = window.position.x;
        buffer.set_text(term_x, term_y, &text, &gutter_style);
        if is_cursor_line {
            buffer.set_text(
                term_x + GUTTER_SIGN_COLUMN_WIDTH,
                term_y,
                &number_text,
                &self.theme.current_line_number_style(),
            );
        }

        if lane_width > 0 {
            buffer.fill_rect(
                lane_x,
                term_y,
                lane_width,
                1,
                ' ',
                &self.theme.style,
                &self.theme,
            );
            if let Some(connector) = layout
                .row(row)
                .and_then(|segment| self.inline_comment_connector_for_segment(window, segment))
            {
                let current = layout.row(row).is_some_and(|segment| {
                    self.inline_comment_is_current_at(window, segment.line, true)
                });
                self.render_inline_comment_connector(
                    buffer, lane_x, term_y, lane_width, connector, current,
                );
            }
        }

        let Some(segment) = segment else {
            return;
        };
        let Some(sign) = self
            .gutter_sign_manager
            .visible_sign(window.buffer_index, segment.line)
        else {
            return;
        };
        buffer.set_text(
            term_x,
            term_y,
            &sign.text,
            &sign.style.fallback_bg(&gutter_style),
        );
    }

    fn render_inline_comment_connector(
        &self,
        buffer: &mut RenderBuffer,
        x: usize,
        y: usize,
        lane_width: usize,
        connector: InlineCommentConnector,
        current: bool,
    ) {
        use InlineCommentConnector::{End, Middle, Single, Start};

        let ascii = self.config.window_borders_ascii;
        let full = lane_width >= 4;
        let text = match (ascii, full, connector) {
            (false, true, Single) => "╰─›",
            (false, true, Start) => "├─›",
            (false, true, End) => "╰──",
            (false, _, Middle) => "│",
            (false, false, Single | Start) => "›",
            (false, false, End) => "╰",
            (true, true, Single) => "`->",
            (true, true, Start) => "+->",
            (true, true, End) => "`--",
            (true, _, Middle) => "|",
            (true, false, Single | Start) => ">",
            (true, false, End) => "`",
        };
        let guide = if current {
            self.theme.current_inline_comment_guide_style()
        } else {
            self.theme.inline_comment_guide_style()
        };
        buffer.set_text(x, y, text, &guide);
        if matches!(connector, Single | Start) {
            buffer.set_text(
                x + if full { 2 } else { 0 },
                y,
                if ascii { ">" } else { "›" },
                &self.theme.inline_comment_arrow_style(),
            );
        }
    }

    fn window_highlight_spans(
        &mut self,
        window: &crate::window::Window,
        layout: &DisplayLayout,
    ) -> anyhow::Result<Vec<super::HighlightSpan>> {
        // A collapsed block can bring later source lines onto the screen.
        // Retain the usual screenful of context for soft-wrapped lines.
        let visible = layout
            .rows
            .last()
            .map_or(0, |last| last.line.saturating_sub(window.vtop) + 1);
        let height = visible.max(self.window_content_height(window));
        self.viewport_highlight_spans(window.buffer_index, window.vtop, height)
    }

    /// Paints the full layout or an ordered subset of its physical rows.
    fn render_main_content_in_window(
        &mut self,
        buffer: &mut RenderBuffer,
        window: &crate::window::Window,
        local_rows: Option<&[usize]>,
    ) -> anyhow::Result<()> {
        let layout = self.layout_for_window(window);
        let style_info = self.window_highlight_spans(window, &layout)?;
        let theme_style = self.theme.style.clone();
        let mut style_cursor = StyleCursor::new(&style_info);
        let gutter_width = self.gutter_width_for_window(window);
        let content_start = gutter_width + 1;
        let content_width = self.window_content_width(window);
        let tab_width = self.tab_stops_for_buffer_index(window.buffer_index).clone();
        let mut cached_line: Option<(usize, String)> = None;

        let term_x = self.window_to_terminal_x(window, content_start);
        let row_count = local_rows.map_or(layout.rows.len(), <[usize]>::len);
        for index in 0..row_count {
            let segment = if let Some(rows) = local_rows {
                let row = rows[index];
                if let Some(comment) = layout.inline_comment_row(row) {
                    self.render_inline_comment_row_in_window(buffer, window, comment);
                    continue;
                }
                let Some(segment) = layout.row(row) else {
                    let term_y = self.window_to_terminal_y(window, row);
                    self.fill_line_in_window(buffer, term_x, term_y, content_width, &theme_style);
                    continue;
                };
                segment
            } else {
                &layout.rows[index]
            };
            let term_y = self.window_to_terminal_y(window, segment.row);
            if self.paint_markdown_block_segment(
                buffer,
                window,
                segment,
                term_x,
                term_y,
                content_width,
            ) {
                continue;
            }
            if segment.image.is_some() {
                self.paint_markdown_image_segment(
                    buffer,
                    window,
                    segment,
                    term_x,
                    term_y,
                    content_width,
                );
                continue;
            }
            if self.render_projected_segment_in_window(buffer, window, segment) {
                continue;
            }
            if cached_line.as_ref().map(|(line, _)| *line) != Some(segment.line) {
                cached_line = self.buffer_manager[window.buffer_index]
                    .get(segment.line)
                    .map(|line| (segment.line, line));
            }
            let Some((_, line)) = cached_line.as_ref() else {
                self.fill_line_in_window(buffer, term_x, term_y, content_width, &theme_style);
                continue;
            };
            let line = trim_line_ending(line);
            render_source_segment(
                buffer,
                segment,
                line,
                SourceSegmentGeometry {
                    model: self.config.editing_model,
                    x: term_x,
                    y: term_y,
                    width: content_width,
                    tab_width: &tab_width,
                },
                &mut style_cursor,
                &theme_style,
                &self.theme,
            );
            self.paint_markdown_html_segment(buffer, window, segment, line);
            self.paint_markdown_alert_segment(buffer, window, segment, line);
            self.render_decorations_for_segment(
                buffer,
                window,
                segment,
                line,
                content_start,
                content_width,
            );
        }
        self.seal_images(buffer);

        if local_rows.is_none() {
            for comment in &layout.inline_comments {
                self.render_inline_comment_row_in_window(buffer, window, comment);
            }

            for y in layout.screen_height()..self.window_content_height(window) {
                let term_y = self.window_to_terminal_y(window, y);
                self.fill_line_in_window(buffer, term_x, term_y, content_width, &self.theme.style);
            }
        }
        Ok(())
    }

    /// A list of suggestions or a preview leaves the cursor in the text, so the line keeps its
    /// background there.
    fn highlights_cursor_line(&self, window: &crate::window::Window) -> bool {
        window.active
            && !self.is_visual()
            && self
                .current_dialog
                .as_ref()
                .is_none_or(|dialog| dialog.allows_event_passthrough())
    }

    fn render_line_highlight_rows_in_window(
        &mut self,
        buffer: &mut RenderBuffer,
        window: &crate::window::Window,
        local_rows: &[usize],
    ) {
        if !self.highlights_cursor_line(window) {
            return;
        }
        let Some(ref style) = self.theme.line_highlight_style else {
            return;
        };
        let Some(bg) = style.bg else {
            return;
        };

        let layout = self.layout_for_window(window);
        let buffer_y = window.vtop + window.cy;
        let gutter_width = self.gutter_width_for_window(window);
        let start_x = window.position.x + gutter_width + 1;
        let end_x = window.position.x + window.inner_width() - 1;

        for segment in layout
            .rows
            .iter()
            .filter(|segment| segment.line == buffer_y && local_rows.contains(&segment.row))
        {
            let term_y = self.window_to_terminal_y(window, segment.row);
            buffer.set_default_bg_for_range(
                Point::new(start_x, term_y),
                Point::new(end_x, term_y),
                &bg,
                &self.theme,
            );
        }
    }

    /// Renders a single window
    /// Whether the startup splash should render this frame. Visibility is
    /// recomputed per render; once its conditions fail after it has been
    /// shown, the splash is latched off for the rest of the session.
    fn splash_should_render(&mut self) -> bool {
        if self.zoomed_pane.is_some() {
            return false;
        }
        if self.splash_dismissed {
            return false;
        }
        if !self.config.splash.unwrap_or(true) || self.config.startup_file_count != 0 {
            return false;
        }
        let pristine = self.window_manager.windows().len() == 1
            && self.buffer_manager.len() == 1
            && self.buffer_manager[0].is_unnamed()
            && self.buffer_manager[0].is_blank()
            && !self.buffer_manager[0].is_dirty();
        if !pristine {
            if self.splash_shown {
                self.splash_dismissed = true;
            }
            return false;
        }
        true
    }

    fn render_splash(&mut self, buffer: &mut RenderBuffer) {
        if !self.splash_should_render() {
            return;
        }
        let window_data = {
            let windows = self.window_manager.windows();
            let active = self.window_manager.active_window_id();
            windows.get(active).map(|window| (*window).clone())
        };
        let Some(window) = window_data else {
            return;
        };
        let content_width = self.window_content_width(&window);
        let content_height = self.window_content_height(&window);
        let Some(block) = splash::block(content_width, content_height, env!("CARGO_PKG_VERSION"))
        else {
            return;
        };
        self.splash_shown = true;
        let palette = splash::palette(&self.theme);
        let block_width = block.iter().map(splash::Line::width).max().unwrap_or(0);
        let content_start = self.gutter_width_for_window(&window) + 1;
        let x0 = self.window_to_terminal_x(&window, content_start)
            + content_width.saturating_sub(block_width) / 2;
        let top = content_height.saturating_sub(block.len()) / 2;
        for (row, line) in block.iter().enumerate() {
            let term_y = self.window_to_terminal_y(&window, top + row);
            let mut x = x0;
            for span in &line.spans {
                buffer.set_text(x, term_y, &span.text, palette.style(span.role));
                x += span.text.chars().count();
            }
        }
    }

    /// Draw a separate viewport from the actual edited buffer. Reuse Red's syntax
    /// and layout engine without activating this window or changing the user's view.
    fn paint_agent_preview(&mut self, buffer: &mut RenderBuffer) -> anyhow::Result<()> {
        if self.paint_agent_watch(buffer) {
            return Ok(());
        }
        let Some((mut window, target)) = self.agent_preview() else {
            return Ok(());
        };
        let target = target.clone();
        // The preview takes the place of what the window shows.
        self.drop_window_images(window.id);
        let width = window.inner_width();
        let x = window.position.x;
        let y = window.position.y;
        let frame = self.agent_follow.frame;
        // Reserve a title even when the breadcrumb plugin is disabled.
        if self.window_content_top(&window) == 0 {
            window.position.y += 1;
            window.size.1 -= 1;
        }
        buffer.fill_rect(
            x,
            y,
            width,
            window.size.1,
            ' ',
            &self.theme.style,
            &self.theme,
        );
        self.render_main_content_in_window(buffer, &window, None)?;
        let layout = self.layout_for_window(&window);
        let gutter = self.gutter_width_for_window(&window) + 1;
        let mut accent = self.theme.ui_style.popup_title.clone();
        accent.bold = true;
        let mut marker_row = None;
        for segment in &layout.rows {
            let row = self.window_to_terminal_y(&window, segment.row);
            let added = target.lines.iter().any(|h| h.contains(&segment.line));
            let deleted = target
                .lines
                .iter()
                .any(|h| h.is_empty() && h.start == segment.line);
            let sign = if added {
                "+"
            } else if deleted {
                "−"
            } else {
                " "
            };
            let digits = gutter.saturating_sub(3);
            let label = format!("{:>digits$}{sign} ", segment.line + 1);
            if gutter >= 3 {
                buffer.set_text(
                    x + 1,
                    row,
                    &truncate_display_width_from_end(&label, gutter - 1),
                    &self.theme.gutter_style,
                );
            }
            if added || deleted {
                let tint = if added {
                    Color::Rgba {
                        r: 54,
                        g: 192,
                        b: 127,
                        a: 32 + (10 - frame) * 6,
                    }
                } else {
                    Color::Rgba {
                        r: 212,
                        g: 82,
                        b: 80,
                        a: 44,
                    }
                };
                for col in x..x + width {
                    buffer.set_bg(col, row, &tint, &self.theme);
                }
            }
            if segment.line == target.anchor {
                marker_row = Some(row);
            }
        }
        if let Some(row) = marker_row {
            let start = self.window_to_terminal_y(&window, 0);
            let at = row
                .saturating_sub(usize::from(5u8.saturating_sub(frame)))
                .max(start);
            if frame < 8 && at > start {
                buffer.set_text(x, at - 1, "·", &accent);
            }
            buffer.set_text(x, at, "◆", &accent);
            self.agent_watch.set_marker(at - y);
        }
        let icon = if target.created && target.saved {
            match frame {
                0..=1 => "·",
                2..=3 => "✧",
                4..=6 => "✦",
                7..=8 => "✧",
                _ => "+",
            }
        } else {
            "◆"
        };
        let state = if !target.saved {
            "Unsaved"
        } else if target.created {
            "Created"
        } else {
            "Saved"
        };
        let chip = self.agent_watch.chip(Instant::now());
        let mut summary = format!(" · {state} +{} −{}", target.added, target.removed);
        summary.push_str(chip.as_deref().unwrap_or_default());
        self.agent_watch.painted_chip(chip);
        let mut title = format!(
            " {icon} {}{}",
            truncate_display_width_from_end(
                &target.name,
                width.saturating_sub(3 + display_width(&summary))
            ),
            summary
        );
        for hint in ["  Alt-q ask", "  Alt-j/k jump"] {
            if display_width(&title) + hint.len() <= width {
                title.push_str(hint);
            }
        }
        buffer.set_text(x, y, &fit_display_width(&title, width), &accent);
        Ok(())
    }

    fn render_window(&mut self, buffer: &mut RenderBuffer, window_id: usize) -> anyhow::Result<()> {
        // Clone the window data to avoid borrowing issues
        if let Some(window) = self.window_manager.window_at_index(window_id).cloned() {
            if !self.window_manager.is_presented(window.id) {
                return Ok(());
            }
            // Who has control replaces what a plugin says about the window.
            if self.agent_title_height(&window) > 0 {
                self.render_agent_title(buffer, &window);
            } else {
                self.render_window_bar(buffer, &window);
            }
            if self.render_terminal_window(buffer, &window) {
                return Ok(());
            }

            // Render the gutter for this window
            self.render_gutter_in_window(buffer, &window, window_id)?;

            // Render the window content with proper boundaries
            self.render_main_content_in_window(buffer, &window, None)?;

            // Render overlays within window bounds
            self.render_overlays_in_window(buffer, &window)?;
            self.render_inline_prediction_in_window(buffer, &window)?;
            #[cfg(feature = "helix")]
            self.render_felix_preview(buffer, &window)?;
            self.paint_explore_chrome(buffer, &window)?;
        }

        Ok(())
    }

    #[cfg(feature = "helix")]
    pub(super) fn felix_preview_layout(
        &self,
        window: &crate::window::Window,
    ) -> Option<(DisplayLayout, Vec<String>, usize)> {
        let preview = self.felix_preview(window)?;
        let height = self.window_content_height(window);
        let count = preview.text.len_lines();
        let vtop = preview.projected_line(window.vtop)?;
        let lines: Vec<_> = (vtop..count.min(vtop.saturating_add(height)))
            .map(|line| preview.text.line(line).to_string())
            .collect();
        let config = super::LayoutConfig {
            content_width: self.window_content_width(window),
            height,
            wrap: window.wrap,
            vtop,
            vleft: window.vleft,
            skipcol: window.skipcol,
            break_indent: self.break_indent_options_for_buffer_index(window.buffer_index),
        };
        let messages = self.inline_comment_display_messages_for_window(
            window.id,
            &self.buffer_manager[window.buffer_index],
        );
        let comments = messages
            .iter()
            .filter_map(|(line, message)| Some((preview.projected_line(*line)?, message.as_str())))
            .collect::<Vec<_>>();
        let tables = preview
            .tables
            .as_ref()
            .filter(|_| self.markdown_tables_enabled(window))
            .map(|tables| {
                tables.layout(
                    self.window_content_width(window),
                    self.tab_stops_for_buffer_index(window.buffer_index),
                    window.wrap,
                    self.config.window_borders_ascii,
                    self.config.editing_model,
                )
            });
        // A completion may insert newlines before another table or place several
        // carets inside one. Compute the reveal range in the preview document.
        let reveal = preview.text.char_to_line(*preview.carets.first()?)
            ..preview.text.char_to_line(*preview.carets.last()?) + 1;
        let (content_width, height) = (config.content_width, config.height);
        let layout = super::display_layout::layout_lines_with_tables(
            &lines,
            count,
            config,
            tables.as_ref(),
            window.active.then_some(&reveal),
            preview
                .concealments
                .as_ref()
                .filter(|_| self.markdown_conceal_enabled(window)),
            window.active.then_some(&reveal),
            None,
            None,
        )
        .with_inline_comments(&comments, content_width, height);
        Some((layout, lines, vtop))
    }

    #[cfg(feature = "helix")]
    fn felix_preview_caret(
        &self,
        window: &crate::window::Window,
        layout: &DisplayLayout,
        offset: usize,
    ) -> Option<(usize, usize)> {
        let preview = self.felix_preview(window)?;
        let row = preview.text.char_to_line(offset);
        let prefix = preview.text.slice(preview.text.line_to_char(row)..offset);
        let col = self.config.editing_model.source_width(
            &std::borrow::Cow::from(prefix),
            self.tab_width_for_buffer_index(window.buffer_index),
        );
        let segment = layout.segment_for_cursor(row, col)?;
        let width = self.window_content_width(window);
        if col < segment.start_col || col - segment.start_col >= width {
            return None;
        }
        Some((
            window.position.x
                + self.gutter_width_for_window(window)
                + 1
                + segment.screen_col_for_display_col(col, width),
            self.window_to_terminal_y(window, segment.row),
        ))
    }

    #[cfg(feature = "helix")]
    fn render_felix_preview(
        &mut self,
        frame: &mut RenderBuffer,
        window: &crate::window::Window,
    ) -> anyhow::Result<()> {
        let Some((layout, lines, vtop)) = self.felix_preview_layout(window) else {
            return Ok(());
        };
        let width = self.window_content_width(window);
        let x = window.position.x + self.gutter_width_for_window(window) + 1;
        let source_layout = self.layout_for_window(window);
        let language = self.highlight_language_id_for_buffer_index(window.buffer_index);
        let code = lines.concat();
        let spans = if code.len() <= MAX_HIGHLIGHT_SLICE_BYTES {
            self.highlight_spans_for_language(language.as_deref(), &code)?
        } else {
            Vec::new()
        };
        let mut styles = StyleCursor::new(&spans);
        for segment in &layout.rows {
            if self.render_projected_segment_in_window(frame, window, segment) {
                continue;
            }
            let line = &lines[segment.line - vtop];
            // Preserve decorations on source rows outside the preview.
            if source_layout.row(segment.row).is_some_and(|source| {
                source.line == segment.line
                    && source.projection.is_none()
                    && source.column_changes == segment.column_changes
                    && source.start_byte == segment.start_byte
                    && source.end_byte == segment.end_byte
            }) && self.buffer_manager[window.buffer_index]
                .get(segment.line)
                .as_deref()
                == Some(line.as_str())
            {
                continue;
            }
            render_source_segment(
                frame,
                segment,
                trim_line_ending(line),
                SourceSegmentGeometry {
                    model: self.config.editing_model,
                    x,
                    y: self.window_to_terminal_y(window, segment.row),
                    width,
                    tab_width: self.tab_stops_for_buffer_index(window.buffer_index),
                },
                &mut styles,
                &self.theme.style,
                &self.theme,
            );
        }
        for comment in &layout.inline_comments {
            self.render_inline_comment_row_in_window(frame, window, comment);
        }
        let background = self.theme.style.clone();
        for row in layout.screen_height()..source_layout.screen_height() {
            self.fill_line_in_window(
                frame,
                x,
                self.window_to_terminal_y(window, row),
                width,
                &background,
            );
        }
        if !window.active {
            return Ok(());
        }
        if let Some(preview) = self.felix_preview(window) {
            for &caret in &preview.carets {
                if let Some((x, y)) = self.felix_preview_caret(window, &layout, caret) {
                    if let Some(cell) = frame.cells.get_mut(y * frame.width + x) {
                        cell.style = self.theme.synthetic_cursor_style(&cell.style);
                    }
                }
            }
        }
        Ok(())
    }

    fn render_inline_prediction_in_window(
        &mut self,
        buffer: &mut RenderBuffer,
        window: &crate::window::Window,
    ) -> anyhow::Result<()> {
        let layout = self.layout_for_window(window);
        if layout.inline_prediction.is_empty() {
            return Ok(());
        }
        let spans = self.window_highlight_spans(window, &layout)?;
        let mut styles = StyleCursor::new(&spans);
        let normal = self.theme.style.clone();
        let ghost = Style {
            fg: self
                .theme
                .colors
                .get("editorGhostText.foreground")
                .copied()
                .or_else(|| self.theme.get_style("comment").and_then(|style| style.fg))
                .or(self.theme.ui_style.muted.fg)
                .or(normal.fg),
            bg: normal.bg,
            italic: true,
            ..Style::default()
        };
        let width = self.window_content_width(window);
        let start_x = self.window_to_terminal_x(window, self.gutter_width_for_window(window) + 1);
        let tab_width = self.tab_stops_for_buffer_index(window.buffer_index).clone();
        for row in &layout.inline_prediction {
            let y = self.window_to_terminal_y(window, row.row);
            self.fill_line_in_window(buffer, start_x, y, width, &normal);
            let mut x = row.visual_offset;
            let mut col = row.display_col;
            for (offset, grapheme) in row.text.grapheme_indices(true) {
                let projected = row.projected_start + offset;
                let style = if row.insertion.contains(&projected) {
                    &ghost
                } else {
                    let source = if projected >= row.insertion.end {
                        projected - row.insertion.len()
                    } else {
                        projected
                    };
                    styles
                        .style_at(row.source_offset + source)
                        .unwrap_or(&normal)
                };
                let cells = if grapheme == "\t" {
                    tab_width.advance(col)
                } else {
                    document_cell_width(grapheme)
                };
                if x.saturating_add(cells) > width {
                    break;
                }
                if is_control_grapheme(grapheme) {
                    buffer.set_text(start_x + x, y, "·", style);
                } else if grapheme == "\t" {
                    buffer.set_text(start_x + x, y, &" ".repeat(cells), style);
                } else {
                    buffer.set_text(start_x + x, y, grapheme, style);
                }
                x += cells;
                col += cells;
            }
        }
        Ok(())
    }

    fn render_window_bar(&self, buffer: &mut RenderBuffer, window: &crate::window::Window) {
        if let Some(directory) = &self.buffer_manager[window.buffer_index].directory {
            self.render_directory_header(buffer, window, directory);
            return;
        }
        let bar_width = window
            .inner_width()
            .saturating_sub(self.explore_sidebar_columns(window));
        if bar_width == 0 {
            return;
        }
        let Some(rendered) = self.window_bar_manager.render(window.id, bar_width) else {
            return;
        };

        let mut base_style = rendered.style.resolve(&self.theme);
        base_style.fg = base_style.fg.or(self.theme.style.fg);
        base_style.bg = base_style.bg.or(self.theme.style.bg);
        let blank = " ".repeat(bar_width);
        buffer.set_text(window.position.x, window.position.y, &blank, &base_style);

        let mut x = window.position.x;
        let end = window.position.x + bar_width;
        for segment in rendered.segments {
            if x >= end {
                break;
            }
            let mut style = segment.style.resolve(&self.theme);
            style.fg = style.fg.or(base_style.fg);
            style.bg = style.bg.or(base_style.bg);
            buffer.set_text(x, window.position.y, &segment.text, &style);
            x += display_width(&segment.text);
        }
    }

    fn render_directory_header(
        &self,
        buffer: &mut RenderBuffer,
        window: &crate::window::Window,
        directory: &crate::buffer::directory::Directory,
    ) {
        let width = window
            .inner_width()
            .saturating_sub(self.explore_sidebar_columns(window));
        let height = self.window_content_top(window);
        if height == 0 || width == 0 {
            return;
        }
        let palette = SurfacePalette::new(&self.theme, &self.theme.ui_style.dialog);
        let (x, y) = (window.position.x, window.position.y);
        buffer.fill_rect(x, y, width, height, ' ', &palette.surface, &self.theme);
        let (rail, line) = if self.config.window_borders_ascii {
            ("|", "-")
        } else {
            ("┃", "━")
        };
        let title = " red  /  DIRECTORY ";
        let title = truncate_display_width(title, width.saturating_sub(1));
        buffer.set_text(x, y, rail, &palette.accent);
        buffer.set_text(x + 1, y, &title, &palette.accent);

        let count = format!(" NAME ↑ · ITEMS {} ", directory.entries.len());
        let count_width = display_width(&count);
        let title_end = 1 + display_width(&title);
        if width > title_end + count_width + 2 {
            let count_x = width - count_width;
            buffer.set_text(
                x + title_end,
                y,
                &line.repeat(count_x - title_end),
                &palette.divider,
            );
            buffer.set_text(x + count_x, y, &count, &palette.secondary);
        }

        if height > 1 {
            let path = Path::new(&directory.path);
            let path = std::env::home_dir()
                .and_then(|home| {
                    path.strip_prefix(home)
                        .ok()
                        .map(|p| format!("~/{}", p.display()))
                })
                .unwrap_or_else(|| directory.path.clone());
            let path = truncate_display_width_with_marker(
                &path.escape_debug().to_string(),
                width.saturating_sub(3),
                "…",
                TruncationSide::Left,
            );
            buffer.set_text(x, y + 1, rail, &palette.accent);
            buffer.set_text(x + 2, y + 1, &path, &palette.primary);
        }
        if height > 2 {
            let help = if width >= 70 {
                " Enter Open   ./ Refresh   ../ Parent   - Up   R Reload   / Search"
            } else {
                " ↵ Open   - Up   R Reload   / Find"
            };
            buffer.set_text(x, y + 2, rail, &palette.divider);
            buffer.set_text(
                x + 1,
                y + 2,
                &truncate_display_width(help, width.saturating_sub(1)),
                &palette.secondary,
            );
        }
        if height > 3 {
            buffer.set_text(x, y + 3, &line.repeat(width), &palette.divider);
        }
    }

    /// Render all window separators based on the split tree
    fn render_all_window_separators(&mut self, buffer: &mut RenderBuffer) -> anyhow::Result<()> {
        if !self.window_manager.presents_dividers() {
            return Ok(());
        }
        let separator_style = Style {
            fg: Some(Color::Rgb {
                r: 100,
                g: 100,
                b: 100,
            }),
            bg: None,
            bold: false,
            italic: false,
            underline: false,
        };
        let mut active_dividers = Vec::with_capacity(3);
        if let Some(super::DividerDrag {
            target: super::DividerResizeTarget::Window { divider },
            ..
        }) = self.divider_drag.as_ref()
        {
            if let Some(span) = self.window_manager.divider_span(divider) {
                active_dividers.push(span);
            }
        }
        if let Some(mode) = self.pane_resize_mode.as_ref() {
            for target in [mode.vertical.as_ref(), mode.horizontal.as_ref()]
                .into_iter()
                .flatten()
            {
                if let super::DividerResizeTarget::Window { divider } = target {
                    if let Some(span) = self.window_manager.divider_span(divider) {
                        active_dividers.push(span);
                    }
                }
            }
        }
        let active_separator_style = (!active_dividers.is_empty()).then(|| {
            self.theme
                .active_divider_style(&separator_style, &self.theme.style)
        });

        // Get terminal size for bounds checking
        let (term_width, term_height) = (self.size.0 as usize, self.size.1 as usize);

        // Get all windows to find separators
        let windows = self.window_manager.windows();
        if windows.len() <= 1 {
            return Ok(());
        }

        // Use ASCII or Unicode characters based on configuration
        let use_ascii = self.config.window_borders_ascii;

        let left_positions = windows
            .iter()
            .map(|window| window.position.x)
            .collect::<HashSet<_>>();
        let top_positions = windows
            .iter()
            .map(|window| window.position.y)
            .collect::<HashSet<_>>();

        // Group each shared edge and its full extent in one pass. Looking up
        // the adjacent left/top position avoids comparing every window pair.
        let mut vertical_lines = HashMap::<usize, (usize, usize)>::new();
        let mut horizontal_lines = HashMap::<usize, (usize, usize)>::new();
        for window in &windows {
            let right = window.position.x + window.size.0;
            if left_positions.contains(&right.saturating_add(1)) {
                let extent = vertical_lines
                    .entry(right)
                    .or_insert((window.position.y, window.position.y + window.size.1));
                extent.0 = extent.0.min(window.position.y);
                extent.1 = extent.1.max(window.position.y + window.size.1);
            }

            let bottom = window.position.y + window.size.1;
            if top_positions.contains(&bottom.saturating_add(1)) {
                let extent = horizontal_lines
                    .entry(bottom)
                    .or_insert((window.position.x, window.position.x + window.size.0));
                extent.0 = extent.0.min(window.position.x);
                extent.1 = extent.1.max(window.position.x + window.size.0);
            }
        }

        // Pass 1: Draw basic segments into a temporary grid
        let mut temp_grid: HashMap<(usize, usize), char> = HashMap::new();

        // Draw vertical lines
        for (x, (y_start, y_end)) in &vertical_lines {
            for y in *y_start..*y_end {
                temp_grid.insert((*x, y), if use_ascii { '|' } else { '│' });
            }
        }

        // Draw horizontal lines, marking overlaps as cross
        for (y, (x_start, x_end)) in &horizontal_lines {
            for x in *x_start..*x_end {
                if let Some(existing) = temp_grid.get(&(x, *y)) {
                    if *existing == '|' || *existing == '│' {
                        // Overlap - mark as cross
                        temp_grid.insert((x, *y), if use_ascii { '+' } else { '┼' });
                    }
                } else {
                    temp_grid.insert((x, *y), if use_ascii { '-' } else { '─' });
                }
            }
        }

        // Helper functions to check if a character has vertical/horizontal components
        let has_vertical_component = |c: char| -> bool {
            matches!(
                c,
                '│' | '|' | '┼' | '+' | '├' | '┤' | '┬' | '┴' | '┌' | '┐' | '└' | '┘'
            )
        };

        let has_horizontal_component = |c: char| -> bool {
            matches!(
                c,
                '─' | '-' | '┼' | '+' | '┬' | '┴' | '├' | '┤' | '┌' | '┐' | '└' | '┘'
            )
        };

        // Pass 2: Refine intersections based on adjacent cells and draw each
        // final character directly, avoiding a second full grid allocation.
        for (x, y) in temp_grid.keys() {
            // Check adjacent cells
            let connects_up = if *y > 0 {
                temp_grid
                    .get(&(*x, y.saturating_sub(1)))
                    .map(|&c| has_vertical_component(c))
                    .unwrap_or(false)
            } else {
                false
            };

            let connects_down = if *y < term_height - 1 {
                temp_grid
                    .get(&(*x, y + 1))
                    .map(|&c| has_vertical_component(c))
                    .unwrap_or(false)
            } else {
                false
            };

            let connects_left = if *x > 0 {
                temp_grid
                    .get(&(x.saturating_sub(1), *y))
                    .map(|&c| has_horizontal_component(c))
                    .unwrap_or(false)
            } else {
                false
            };

            let connects_right = if *x < term_width - 1 {
                temp_grid
                    .get(&(x + 1, *y))
                    .map(|&c| has_horizontal_component(c))
                    .unwrap_or(false)
            } else {
                false
            };

            // Select the appropriate character based on connections
            let junction_char = if use_ascii {
                // ASCII mode
                if connects_up || connects_down || connects_left || connects_right {
                    if (connects_up || connects_down) && (connects_left || connects_right) {
                        '+' // Any junction or cross
                    } else if connects_up || connects_down {
                        '|' // Vertical line
                    } else {
                        '-' // Horizontal line
                    }
                } else {
                    '+' // Isolated point (shouldn't happen)
                }
            } else {
                // Unicode mode
                match (connects_up, connects_down, connects_left, connects_right) {
                    // Four-way cross
                    (true, true, true, true) => '┼',
                    // T-junctions
                    (true, true, true, false) => '┤', // T-junction right
                    (true, true, false, true) => '├', // T-junction left
                    (true, false, true, true) => '┴', // T-junction bottom
                    (false, true, true, true) => '┬', // T-junction top
                    // Corners
                    (true, false, false, true) => '└', // Corner bottom-left
                    (true, false, true, false) => '┘', // Corner bottom-right
                    (false, true, false, true) => '┌', // Corner top-left
                    (false, true, true, false) => '┐', // Corner top-right
                    // Straight lines
                    (true, true, false, false) => '│', // Vertical only
                    (false, false, true, true) => '─', // Horizontal only
                    // Single connections (line ends)
                    (true, false, false, false) => '│', // Vertical from top
                    (false, true, false, false) => '│', // Vertical to bottom
                    (false, false, true, false) => '─', // Horizontal from left
                    (false, false, false, true) => '─', // Horizontal to right
                    // No connections (shouldn't happen in practice)
                    (false, false, false, false) => '·', // Isolated point
                }
            };

            let style = if active_dividers.iter().any(|span| span.contains(*x, *y)) {
                active_separator_style.as_ref().unwrap_or(&separator_style)
            } else {
                &separator_style
            };
            buffer.set_char(*x, *y, junction_char, style, &self.theme);
        }

        Ok(())
    }

    fn render_from_plugins(&mut self, buffer: &mut RenderBuffer) -> anyhow::Result<()> {
        while let Some(cmd) = self.render_commands.pop_front() {
            match cmd {
                RenderCommand::BufferText { x, y, text, style } => {
                    buffer.set_text(x, y, &text, &style);
                    buffer.note_overlay(ScreenRect {
                        x,
                        y,
                        width: display_width(&text),
                        height: 1,
                    });
                }
            }
        }

        Ok(())
    }

    fn update_and_render_overlays(
        &mut self,
        buffer: &mut RenderBuffer,
    ) -> anyhow::Result<Option<(usize, usize)>> {
        let cursor_position = self.render_cursor_position();
        if !self.overlay_manager.has_visible_content() {
            return Ok(cursor_position);
        }
        let cursor_pos = cursor_position.map(|(x, y)| Point::new(x, y));

        // Update positions for all overlays
        self.overlay_manager.update_positions(
            self.size.0 as usize,
            self.size.1 as usize,
            cursor_pos,
        );

        // Render all dirty overlays
        self.overlay_manager.render_all(buffer);

        Ok(cursor_position)
    }

    /// Use the same projection for full frames and cursor-only row repaints.
    fn render_projected_segment_in_window(
        &mut self,
        buffer: &mut RenderBuffer,
        window: &crate::window::Window,
        segment: &LineSegment,
    ) -> bool {
        let Some(projection) = &segment.projection else {
            return false;
        };
        let term_y = self.window_to_terminal_y(window, segment.row);
        let term_x = self.window_to_terminal_x(window, self.gutter_width_for_window(window) + 1);
        let content_width = self.window_content_width(window);
        let theme_style = self.theme.style.clone();
        self.fill_line_in_window(buffer, term_x, term_y, content_width, &theme_style);
        for glyph in &projection.glyphs {
            let mut style = if glyph.style.chrome {
                self.theme.gutter_style.fallback_bg(&theme_style)
            } else if glyph.style.code {
                self.theme
                    .get_style("markup.raw.block.markdown")
                    .unwrap_or_else(|| theme_style.clone())
                    .fallback_bg(&theme_style)
            } else if glyph.style.link {
                self.theme
                    .get_style("markup.underline.link.markdown")
                    .unwrap_or_else(|| theme_style.clone())
                    .fallback_bg(&theme_style)
            } else {
                theme_style.clone()
            };
            style.bold |= glyph.style.bold;
            style.italic |= glyph.style.italic;
            style.underline |= glyph.style.link;
            let mut column = glyph.column;
            for grapheme in glyph.text.graphemes(true) {
                let width = display_width(grapheme);
                if column >= segment.projection_left
                    && column + width <= segment.projection_left + content_width
                {
                    buffer.set_text(
                        term_x + column - segment.projection_left,
                        term_y,
                        grapheme,
                        &style,
                    );
                }
                column += width;
            }
        }
        if projection.width > segment.projection_left + content_width && content_width >= 4 {
            buffer.set_text(
                term_x + content_width - 1,
                term_y,
                if self.config.window_borders_ascii {
                    ">"
                } else {
                    "›"
                },
                &self.theme.gutter_style,
            );
        }
        if segment.projection_left > 0 && content_width >= 4 {
            buffer.set_text(
                term_x,
                term_y,
                if self.config.window_borders_ascii {
                    "<"
                } else {
                    "‹"
                },
                &self.theme.gutter_style,
            );
        }
        true
    }

    fn render_inline_comment_row_in_window(
        &mut self,
        buffer: &mut RenderBuffer,
        window: &crate::window::Window,
        comment: &super::display_layout::InlineCommentRow,
    ) {
        let term_y = self.window_to_terminal_y(window, comment.row);
        let content_start = self.gutter_width_for_window(window) + 1;
        let term_x = self.window_to_terminal_x(window, content_start);
        let content_width = self.window_content_width(window);
        let editor_style = self.theme.style.clone();
        let comment_style = if self.inline_comment_is_current_at(window, comment.line, false) {
            self.theme.current_inline_comment_style()
        } else {
            self.theme.inline_comment_style()
        };
        let block_width = comment.block_width.min(content_width);
        self.fill_line_in_window(buffer, term_x, term_y, content_width, &editor_style);
        let half_block = match comment.content {
            InlineCommentContent::TopEdge => Some('▄'),
            InlineCommentContent::BottomEdge => Some('▀'),
            InlineCommentContent::Text(_) => None,
        };
        if let Some(glyph) = half_block.filter(|_| !self.config.window_borders_ascii) {
            let edge_style = Style {
                fg: comment_style.bg,
                bg: editor_style.bg,
                ..Style::default()
            };
            buffer.fill_rect(
                term_x,
                term_y,
                block_width,
                1,
                glyph,
                &edge_style,
                &self.theme,
            );
            return;
        }
        self.fill_line_in_window(buffer, term_x, term_y, block_width, &comment_style);
        buffer.set_text(
            term_x + comment.text_offset,
            term_y,
            comment.content.text(),
            &comment_style,
        );
    }

    fn render_decorations_for_segment(
        &self,
        buffer: &mut RenderBuffer,
        window: &crate::window::Window,
        segment: &super::display_layout::LineSegment,
        line: &str,
        content_start: usize,
        content_width: usize,
    ) {
        let mut decorations = self
            .decoration_manager
            .decorations_for_line(window.buffer_index, segment.line)
            .peekable();
        if decorations.peek().is_none() {
            return;
        }

        let tab_width = self.active_tab_stops();
        let leading_width = leading_whitespace_display_width(line, tab_width);
        let line_is_blank = line.trim().is_empty();
        let line_width = self.config.editing_model.source_width(line, tab_width);

        for decoration in decorations {
            let Some(mut local_x) = decoration_local_x(
                decoration,
                segment,
                line_width,
                line_is_blank,
                content_width,
            ) else {
                continue;
            };

            if local_x >= content_width {
                continue;
            }

            let term_y = self.window_to_terminal_y(window, segment.row);
            for grapheme in decoration.text.graphemes(true) {
                if local_x >= content_width {
                    break;
                }

                let grapheme_width = display_width(grapheme).max(1);
                // Cells inside the
                // break-indent virtual area (`line_col` of None) display
                // nothing and count as whitespace, so indent guides repeat
                // there like in vim; cells showing wrapped text are past the
                // leading whitespace and must not be painted over.
                let line_col = (local_x >= segment.visual_offset)
                    .then(|| segment.display_col_for_screen_col(local_x));
                let over_whitespace = line_is_blank
                    || line_col.is_none()
                    || line_col.is_some_and(|c| c < leading_width);
                if !decoration.only_whitespace || over_whitespace {
                    let term_x = self.window_to_terminal_x(window, content_start + local_x);
                    buffer.set_text(term_x, term_y, grapheme, &decoration.style);
                }

                local_x += grapheme_width;
            }
        }
    }

    /// Fill a line with the given style within window bounds
    fn fill_line_in_window(
        &self,
        buffer: &mut RenderBuffer,
        x: usize,
        y: usize,
        width: usize,
        style: &Style,
    ) {
        buffer.fill_rect(x, y, width, 1, ' ', style, &self.theme);
    }

    /// Renders overlays like selections, search highlights, diagnostics within a window
    fn render_overlays_in_window(
        &mut self,
        buffer: &mut RenderBuffer,
        window: &crate::window::Window,
    ) -> anyhow::Result<()> {
        // Only render overlays if this window is active
        if !window.active {
            return Ok(());
        }

        // Render diagnostics within window bounds
        self.render_diagnostics_in_window(buffer, window)?;

        // Render current line highlight
        if self.highlights_cursor_line(window) {
            if let Some(ref style) = self.theme.line_highlight_style {
                let Some(bg) = style.bg else {
                    return Ok(());
                };
                let layout = self.layout_for_window(window);
                let buffer_y = window.vtop + window.cy;
                for segment in layout.rows.iter().filter(|segment| {
                    segment.line == buffer_y && segment.row < self.window_content_height(window)
                }) {
                    let term_y = self.window_to_terminal_y(window, segment.row);
                    let gutter_width = self.gutter_width_for_window(window);
                    let start_x = window.position.x + gutter_width + 1;
                    let end_x = window.position.x + window.inner_width() - 1;

                    buffer.set_default_bg_for_range(
                        Point::new(start_x, term_y),
                        Point::new(end_x, term_y),
                        &bg,
                        &self.theme,
                    );
                }
            }
        }

        self.render_search_highlights_in_window(buffer, window)?;
        self.render_matching_brackets_in_window(buffer, window, None);

        #[cfg(feature = "helix")]
        self.render_felix_selections(buffer, window, None);

        let multi_cursor_ranges = self
            .multi_cursor_render_ranges(self.buffer_manager[window.buffer_index].id(), window.id);
        for (range, collapsed) in multi_cursor_ranges {
            let Some(line) = self.buffer_manager[window.buffer_index].get(range.start.line) else {
                continue;
            };
            let line = trim_line_ending(&line);
            let tab_width = self.tab_stops_for_buffer_index(window.buffer_index);
            let start_col = self
                .config
                .editing_model
                .source_width(char_prefix(line, range.start.character), tab_width);
            let end_col = if collapsed {
                let next_character = (range.start.character + 1).min(line.chars().count());
                self.config
                    .editing_model
                    .source_width(char_prefix(line, next_character), tab_width)
                    .max(start_col + 1)
            } else {
                self.config
                    .editing_model
                    .source_width(char_prefix(line, range.end.character), tab_width)
            };
            let points = self.display_col_range_points_in_window(
                window,
                range.start.line,
                start_col,
                end_col,
            );
            if collapsed {
                for point in points {
                    let position = point.y * buffer.width + point.x;
                    if let Some(cell) = buffer.cells.get_mut(position) {
                        cell.style = self.theme.synthetic_cursor_style(&cell.style);
                    }
                }
            } else {
                buffer.apply_selection_for_points(
                    points,
                    &self.theme.editor_selection_style(),
                    &self.theme,
                    SelectionForegroundPriority::Selection,
                );
            }
        }

        if let Some(range) = self.selected_snippet_range() {
            let selection_style = self.theme.editor_selection_style();
            for line_index in range.start.line..=range.end.line {
                let Some(line) = self.buffer_manager[window.buffer_index].get(line_index) else {
                    continue;
                };
                let line = trim_line_ending(&line);
                let start = if line_index == range.start.line {
                    range.start.character
                } else {
                    0
                };
                let end = if line_index == range.end.line {
                    range.end.character
                } else {
                    line.chars().count()
                };
                if end <= start {
                    continue;
                }
                let tab_width = self.tab_stops_for_buffer_index(window.buffer_index);
                let start_col = self
                    .config
                    .editing_model
                    .source_width(char_prefix(line, start), tab_width);
                let end_col = self
                    .config
                    .editing_model
                    .source_width(char_prefix(line, end), tab_width);
                let points =
                    self.display_col_range_points_in_window(window, line_index, start_col, end_col);
                buffer.apply_selection_for_points(
                    points,
                    &selection_style,
                    &self.theme,
                    SelectionForegroundPriority::Selection,
                );
            }
        }

        // Render selection last so its contrast guarantee is not overwritten by search highlights.
        if self.is_visual() && window.active {
            self.update_selection();

            if let Some(selection) = self.selection {
                let points = self.selected_cells_in_window(&Some(selection), window);
                // Reuse the actual painted endpoints, including tabs and wraps.
                // A rectangular selection has no single linear text range.
                if self.native_window && self.mode != Mode::VisualBlock {
                    buffer.visual_selection = points.first().copied().zip(points.last().copied());
                }
                buffer.apply_selection_for_points(
                    points,
                    &self.theme.editor_selection_style(),
                    &self.theme,
                    SelectionForegroundPriority::Selection,
                );
            }
        }

        Ok(())
    }

    pub(crate) fn matching_bracket_positions(&mut self) -> Option<[TextPosition; 2]> {
        if !matches!(
            self.mode,
            Mode::Normal | Mode::Insert | Mode::Visual | Mode::VisualLine | Mode::VisualBlock
        ) {
            return None;
        }

        let cursor = self.cursor_text_position();
        let buffer = self.buffer_manager.active_buffer()?;
        let bracket = if crate::matchit::BracketMatchCache::is_configured_delimiter(
            buffer,
            cursor,
            &self.config.matchit,
        ) {
            cursor
        } else if matches!(self.mode, Mode::Insert) {
            let previous = TextPosition::new(cursor.line, cursor.character.checked_sub(1)?);
            crate::matchit::BracketMatchCache::is_configured_delimiter(
                buffer,
                previous,
                &self.config.matchit,
            )
            .then_some(previous)?
        } else {
            return None;
        };
        let language = self.buffer_language_id(buffer);
        let matching = crate::matchit::BracketMatchCache::matching_position(
            &mut self.bracket_match_cache,
            buffer,
            bracket,
            &self.config.matchit,
            language.as_deref(),
        )?;

        Some([bracket, matching])
    }

    fn matching_bracket_points(&mut self, window: &crate::window::Window) -> Vec<Point> {
        if !window.active || self.current_dialog.is_some() {
            return Vec::new();
        }
        let Some(positions) = self.matching_bracket_positions() else {
            return Vec::new();
        };

        let mut points = Vec::with_capacity(positions.len());
        for position in positions {
            let Some(line) = self
                .buffer_manager
                .get(window.buffer_index)
                .and_then(|buffer| buffer.get(position.line))
            else {
                continue;
            };
            let line = trim_line_ending(&line);
            let tab_width = self.tab_stops_for_buffer_index(window.buffer_index);
            let start_col = self
                .config
                .editing_model
                .source_width(char_prefix(line, position.character), tab_width);
            let end_col = self.config.editing_model.source_width(
                char_prefix(line, position.character.saturating_add(1)),
                tab_width,
            );
            points.extend(self.display_col_range_points_in_window(
                window,
                position.line,
                start_col,
                end_col,
            ));
        }

        points
    }

    fn render_matching_brackets_in_window(
        &mut self,
        buffer: &mut RenderBuffer,
        window: &crate::window::Window,
        terminal_rows: Option<&[usize]>,
    ) {
        let mut points = self.matching_bracket_points(window);
        if terminal_rows.is_none() {
            self.last_rendered_bracket_rows = points.iter().map(|point| point.y).collect();
            self.last_rendered_bracket_rows.sort_unstable();
            self.last_rendered_bracket_rows.dedup();
        }
        if let Some(terminal_rows) = terminal_rows {
            points.retain(|point| terminal_rows.contains(&point.y));
        }
        if points.is_empty() {
            return;
        }

        // A software block cursor replaces its cell's background. Decorating
        // that cell first would make cursor contrast depend on a hidden fill.
        let block_cursor = self
            .uses_synthetic_block_cursor()
            .then(|| self.render_cursor_position())
            .flatten();
        for point in points {
            if block_cursor == Some((point.x, point.y))
                || point.x >= buffer.width
                || point.y >= buffer.height
            {
                continue;
            }
            if let Some(cell) = buffer.cells.get_mut(point.y * buffer.width + point.x) {
                cell.style = self.theme.matched_bracket_style(&cell.style);
            }
        }
    }

    fn render_search_highlights_in_window(
        &mut self,
        buffer: &mut RenderBuffer,
        window: &crate::window::Window,
    ) -> anyhow::Result<()> {
        if !window.active {
            return Ok(());
        }

        let current_match = self
            .active_search
            .as_ref()
            .and_then(|search| search.preview);
        let pattern = self
            .active_search
            .as_ref()
            .map(|search| search.draft.text())
            .filter(|draft| !draft.is_empty())
            .or_else(|| {
                (self.config.search.hlsearch
                    && !self.search_highlights_suppressed
                    && !self.search_term.is_empty())
                .then_some(self.search_term.as_str())
            })
            .map(str::to_string);
        let Some(pattern) = pattern else {
            return Ok(());
        };

        let layout = self.layout_for_window(window);
        let Some(visible_start) = layout.rows.first().map(|segment| segment.line) else {
            return Ok(());
        };
        let Some(visible_end) = layout.rows.last().map(|segment| segment.line) else {
            return Ok(());
        };
        if self
            .buffer_manager
            .get(window.buffer_index)
            .is_some_and(|buffer| {
                buffer.line_range_byte_len(visible_start, visible_end.saturating_add(1))
                    > MAX_HIGHLIGHT_SLICE_BYTES
                    && (visible_start..=visible_end).any(|line| {
                        buffer.line_range_byte_len(line, line.saturating_add(1))
                            > MAX_HIGHLIGHT_SLICE_BYTES
                    })
            })
        {
            return Ok(());
        }

        let matches = match self.search_matches(&pattern) {
            Ok(matches) => matches,
            Err(_) => return Ok(()),
        };
        let first_visible = matches.partition_point(|match_| match_.end_y < visible_start);
        let current_start = current_match.map(|match_| (match_.start_x, match_.start_y));
        let cursor_start = (!self.is_search()).then(|| {
            (
                self.grapheme_to_char_on_line(self.window().cx, self.buffer_line()),
                self.buffer_line(),
            )
        });
        let selection_style = self.theme.editor_selection_style();
        let match_bg = self
            .theme
            .find_match_style
            .as_ref()
            .and_then(|style| style.bg);
        let highlight_bg = self
            .theme
            .find_match_highlight_style
            .as_ref()
            .and_then(|style| style.bg)
            .or(match_bg);
        let tab_width = self.tab_stops_for_buffer_index(window.buffer_index);
        let content_start = self.gutter_width_for_window(window) + 1;
        let content_width = self.window_content_width(window);
        let mut cached_line: Option<(usize, String, bool, std::ops::Range<usize>)> = None;
        for match_ in matches[first_visible..]
            .iter()
            .copied()
            .take_while(|match_| match_.start_y <= visible_end)
        {
            let is_current = current_start
                .or(cursor_start)
                .is_some_and(|start| start == (match_.start_x, match_.start_y));
            let bg = if is_current { match_bg } else { highlight_bg };
            let start_y = match_.start_y.max(visible_start);
            let end_y = match_.end_y.min(visible_end);

            for line_index in start_y..=end_y {
                if cached_line.as_ref().map(|(line, _, _, _)| *line) != Some(line_index) {
                    let line = self
                        .buffer_manager
                        .get(window.buffer_index)
                        .and_then(|buffer| buffer.get(line_index))
                        .unwrap_or_default();
                    let ascii_columns = is_printable_ascii(trim_line_ending(&line));
                    let first_segment = layout
                        .rows
                        .partition_point(|segment| segment.line < line_index);
                    let last_segment = first_segment
                        + layout.rows[first_segment..]
                            .partition_point(|segment| segment.line == line_index);
                    cached_line =
                        Some((line_index, line, ascii_columns, first_segment..last_segment));
                }
                let Some((_, line, ascii_columns, segments)) = cached_line.as_ref() else {
                    continue;
                };
                let line = trim_line_ending(line);
                let start_x = if line_index == match_.start_y {
                    match_.start_x
                } else {
                    0
                };
                let end_x = if line_index == match_.end_y {
                    match_.end_x
                } else {
                    line.chars().count()
                };
                if end_x <= start_x {
                    continue;
                }

                let (start_col, end_col) = if *ascii_columns {
                    (start_x, end_x)
                } else {
                    (
                        self.config
                            .editing_model
                            .source_width(char_prefix(line, start_x), tab_width),
                        self.config
                            .editing_model
                            .source_width(char_prefix(line, end_x), tab_width),
                    )
                };
                if let Some(bg) = bg {
                    for segment in &layout.rows[segments.clone()] {
                        if segment.projection.is_some() {
                            for point in self
                                .display_col_range_points_in_window(
                                    window, line_index, start_col, end_col,
                                )
                                .into_iter()
                                .filter(|point| {
                                    point.y == self.window_to_terminal_y(window, segment.row)
                                })
                            {
                                buffer.set_bg_for_range(point, point, &bg, &self.theme);
                            }
                            continue;
                        }
                        let terminal_y = self.window_to_terminal_y(window, segment.row);
                        for (local_start, local_end) in
                            segment.visible_screen_spans(start_col, end_col)
                        {
                            if local_start >= content_width {
                                continue;
                            }
                            let local_end = local_end.min(content_width);
                            if local_end <= local_start {
                                continue;
                            }
                            buffer.set_bg_for_range(
                                Point::new(
                                    self.window_to_terminal_x(window, content_start + local_start),
                                    terminal_y,
                                ),
                                Point::new(
                                    self.window_to_terminal_x(
                                        window,
                                        content_start + local_end - 1,
                                    ),
                                    terminal_y,
                                ),
                                &bg,
                                &self.theme,
                            );
                        }
                    }
                } else {
                    let points = self
                        .display_col_range_points_in_window(window, line_index, start_col, end_col);
                    buffer.apply_selection_for_points(
                        points,
                        &selection_style,
                        &self.theme,
                        SelectionForegroundPriority::Selection,
                    );
                }
            }
        }

        Ok(())
    }

    pub(super) fn display_col_range_points_in_window(
        &self,
        window: &crate::window::Window,
        line_index: usize,
        start_col: usize,
        end_col: usize,
    ) -> Vec<Point> {
        let layout = self.layout_for_window(window);
        self.display_col_range_points_in_layout(window, &layout, line_index, start_col, end_col)
    }

    pub(super) fn display_col_range_points_in_layout(
        &self,
        window: &crate::window::Window,
        layout: &DisplayLayout,
        line_index: usize,
        start_col: usize,
        end_col: usize,
    ) -> Vec<Point> {
        if end_col <= start_col {
            return Vec::new();
        }
        let gutter_width = self.gutter_width_for_window(window);
        let content_start = gutter_width + 1;
        let content_width = self.window_content_width(window);
        let mut points = Vec::new();

        for segment in layout
            .rows
            .iter()
            .filter(|segment| segment.line == line_index)
        {
            if let Some(projection) = &segment.projection {
                for glyph in &projection.glyphs {
                    if !glyph
                        .source
                        .as_ref()
                        .is_some_and(|source| source.start < end_col && start_col < source.end)
                    {
                        continue;
                    }
                    for column in glyph.column..glyph.column + glyph.width {
                        if column < segment.projection_left
                            || column >= segment.projection_left + content_width
                        {
                            continue;
                        }
                        points.push(Point::new(
                            self.window_to_terminal_x(
                                window,
                                content_start + column - segment.projection_left,
                            ),
                            self.window_to_terminal_y(window, segment.row),
                        ));
                    }
                }
                continue;
            }
            for (local_start, local_end) in segment.visible_screen_spans(start_col, end_col) {
                if local_start >= content_width {
                    continue;
                }
                let local_end = local_end.min(content_width);
                for local_x in local_start..local_end {
                    points.push(Point::new(
                        self.window_to_terminal_x(window, content_start + local_x),
                        self.window_to_terminal_y(window, segment.row),
                    ));
                }
            }
        }

        points
    }

    /// Renders a single diagnostic entry
    fn render_line_diagnostics(
        &self,
        buffer: &mut RenderBuffer,
        diagnostics: &[&Diagnostic],
        y: usize,
        x: usize,
        available_width: usize,
        style: &Style,
    ) -> anyhow::Result<()> {
        if let Some(row) = diagnostic_row(diagnostics, available_width) {
            buffer.set_text(x, y, &row, style);
        }

        Ok(())
    }

    /// Renders diagnostic information within a specific window
    fn render_diagnostics_in_window(
        &mut self,
        buffer: &mut RenderBuffer,
        window: &crate::window::Window,
    ) -> anyhow::Result<()> {
        if !self.config.show_diagnostics {
            return Ok(());
        }
        // Get the buffer for this window
        let window_buffer = &self.buffer_manager[window.buffer_index];

        // Get current buffer URI
        let Some(uri) = window_buffer.uri()? else {
            return Ok(());
        };

        // Get diagnostics for current buffer
        let Some(diagnostics) = self.diagnostics.get(&uri) else {
            return Ok(());
        };

        let layout = self.layout_for_window(window);
        let Some(visible_start) = layout.rows.first().map(|segment| segment.line) else {
            return Ok(());
        };
        let Some(visible_end) = layout.rows.last().map(|segment| segment.line) else {
            return Ok(());
        };
        let diagnostics_by_line =
            diagnostics_by_visible_line(diagnostics, visible_start, visible_end);

        // Render diagnostics for visible lines in this window
        for (line_num, diagnostics) in diagnostics_by_line {
            let severity = diagnostics
                .first()
                .and_then(|diagnostic| diagnostic.severity.as_ref());
            let diagnostic_style = Style {
                fg: diagnostic_foreground(&self.theme, severity),
                bg: adjust_color_brightness(self.theme.style.bg, 10),
                italic: true,
                ..Style::default()
            };
            let Some(segment) = layout
                .rows
                .iter()
                .rev()
                .find(|segment| segment.line == line_num)
            else {
                continue;
            };

            // Get the line content to determine where to place the diagnostic
            let Some(line) = window_buffer.get(line_num) else {
                continue;
            };

            // Calculate diagnostic indicator position within window
            let gutter_width = self.gutter_width_for_window(window);
            let line_width = self.config.editing_model.source_width(
                trim_line_ending(&line),
                self.tab_stops_for_buffer_index(window.buffer_index),
            );
            if segment.projection.is_none() && line_width > segment.end_col {
                continue;
            }
            let content_end = gutter_width
                + 1
                + segment.projection.as_ref().map_or_else(
                    || segment.visual_offset + segment.visible_columns_before(line_width),
                    |projection| projection.width.saturating_sub(segment.projection_left),
                );
            let content_end = content_end
                .max(gutter_width + 1 + self.markdown_alert_label_end(window, segment, &line));
            let indicator_x = content_end + 5; // Add some padding

            // Skip if diagnostic would be outside window
            if indicator_x >= window.inner_width() {
                continue;
            }

            // Available width for diagnostic message within window
            let available_width = window.inner_width() - indicator_x;
            if available_width < 3 {
                // Minimum space for indicator
                continue;
            }

            // Convert to terminal coordinates
            let term_x = self.window_to_terminal_x(window, indicator_x);
            let term_y = self.window_to_terminal_y(window, segment.row);

            // Render diagnostic indicator and truncated message
            self.render_line_diagnostics(
                buffer,
                &diagnostics[..],
                term_y,
                term_x,
                available_width,
                &diagnostic_style,
            )?;
        }

        Ok(())
    }

    /// Convert selected cells to window-relative coordinates
    fn selected_cells_in_window(
        &self,
        selection: &Option<Rect>,
        window: &crate::window::Window,
    ) -> Vec<Point> {
        let Some(selection) = selection else {
            return vec![];
        };

        let mut cells = Vec::new();
        // One set of columns for every row: tabs and wide characters put the same
        // column at a different character of each row.
        let block_columns = self.visual_block_columns();

        for y in selection.y0..=selection.y1 {
            let (start_x, end_x) = match self.mode {
                Mode::Visual => {
                    if y == selection.y0 && y == selection.y1 {
                        (selection.x0, selection.x1)
                    } else if y == selection.y0 {
                        (selection.x0, self.last_cell_for_line(y))
                    } else if y == selection.y1 {
                        (0, selection.x1)
                    } else {
                        (0, self.last_cell_for_line(y))
                    }
                }
                Mode::VisualLine => (0, self.last_cell_for_line(y)),
                Mode::VisualBlock => (
                    selection.x0.min(selection.x1),
                    selection.x0.max(selection.x1),
                ),
                _ => unreachable!(),
            };

            let Some(line) = self.buffer_manager[window.buffer_index].get(y) else {
                continue;
            };
            let line = trim_line_ending(&line);
            let tab_width = self.tab_stops_for_buffer_index(window.buffer_index);
            let columns = block_columns.clone().unwrap_or_else(|| {
                let model = self.config.editing_model;
                model.source_column(line, start_x, tab_width)
                    ..model.source_column(line, end_x.saturating_add(1), tab_width)
            });
            let (start_col, end_col) = (columns.start, columns.end);
            cells.extend(self.display_col_range_points_in_window(window, y, start_col, end_col));
            if (line.is_empty() && start_x == 0 && end_x == 0)
                || (self.mode == Mode::Visual && end_x >= grapheme_len(line))
            {
                // Source segments stop before their line-ending cell. Paint that
                // cell explicitly when the inclusive selection reaches it.
                let column = self.config.editing_model.source_width(line, tab_width);
                let layout = self.layout_for_window(window);
                if let Some(segment) = layout.segment_for_cursor(y, column) {
                    let local_x = segment
                        .screen_col_for_display_col(column, self.window_content_width(window));
                    if local_x < self.window_content_width(window) {
                        cells.push(Point::new(
                            self.window_to_terminal_x(
                                window,
                                self.gutter_width_for_window(window) + 1 + local_x,
                            ),
                            self.window_to_terminal_y(window, segment.row),
                        ));
                    }
                }
            }
        }

        cells
    }

    /// Renders UI chrome (gutter, statusline, command line)
    fn render_ui_chrome(&mut self, buffer: &mut RenderBuffer) -> anyhow::Result<()> {
        // Don't render global gutter - each window renders its own gutter
        // self.render_gutter(buffer)?;

        // Render status line
        self.draw_statusline(buffer);

        // Render command line if needed
        self.draw_commandline(buffer);

        Ok(())
    }

    fn render_dialog(&mut self, buffer: &mut RenderBuffer) -> anyhow::Result<()> {
        self.render_signature_help(buffer)?;
        if let Some(current_dialog) = &self.current_dialog {
            if current_dialog.has_shortcut_context() {
                buffer.shortcut_help_regions.clear();
            }
            let first_region = buffer.shortcut_help_regions.len();
            current_dialog.draw(buffer)?;
            for help in &mut buffer.shortcut_help_regions[first_region..] {
                help.context = current_dialog.shortcut_context().to_owned();
            }
        }
        self.paint_dialog_draft_images(buffer);

        if self.keymap_hints_visible {
            if let Some(KeyAction::Nested(mappings)) = &self.waiting_key_action {
                let hints = self.keymap_hints_for_waiting(mappings);
                crate::ui::draw_keymap_hints(
                    buffer,
                    &self.theme,
                    &self.keymap_hint_prefix.join(" "),
                    &hints,
                )?;
            }
        }

        Ok(())
    }

    pub fn render_diff(&mut self, change_set: &[Change<'_>]) -> anyhow::Result<()> {
        if !self.terminal_output_enabled {
            self.draw_cursor_preserving_cursor_goal()?;
            return Ok(());
        }

        if change_set.is_empty() {
            self.write_images(false)?;
            self.draw_cursor_preserving_cursor_goal()?;
            self.flush_terminal_output()?;
            return Ok(());
        }

        // Unsupported terminals ignore this private mode. Keep the end marker
        // outside the fallible body so an interrupted frame cannot leave a
        // supporting terminal displaying a frozen screen.
        let resend_images = self.force_full_redraw;
        let result = (|| -> anyhow::Result<()> {
            self.stdout.queue(terminal::BeginSynchronizedUpdate)?;
            self.stdout.queue(cursor::Hide)?;
            self.stdout.queue(terminal::DisableLineWrap)?;
            queue_diff_cells(
                &mut self.stdout,
                change_set,
                &self.theme.style,
                usize::from(self.size.0),
            )?;
            self.write_images(resend_images)?;
            self.draw_cursor_preserving_cursor_goal()?;
            Ok(())
        })();
        let restore_wrap = self.stdout.queue(terminal::EnableLineWrap).map(|_| ());
        let end_frame = self
            .stdout
            .queue(terminal::EndSynchronizedUpdate)
            .map(|_| ());
        let flush = self.flush_terminal_output();
        if result.is_err() || restore_wrap.is_err() || end_frame.is_err() || flush.is_err() {
            self.force_full_redraw = true;
        }
        result?;
        restore_wrap?;
        end_frame?;
        flush?;
        Ok(())
    }

    pub fn draw_statusline(&mut self, buffer: &mut RenderBuffer) {
        if self.size.0 == 0 || self.size.1 < 2 {
            return;
        }

        let preview = self.agent_preview().map(|(window, _)| window);
        let left_sections = self.config.statusline.left.clone();
        let right_sections = self.config.statusline.right.clone();
        let configured = |candidate| {
            left_sections
                .iter()
                .chain(&right_sections)
                .any(|section| *section == candidate)
        };

        let (
            filename,
            file_path,
            dirty,
            external_file_change,
            position,
            buffer_index,
            cursor_line,
            byte_len,
            line_endings,
        ) = if let Some(window) = preview
            .as_ref()
            .or_else(|| self.window_manager.active_window())
        {
            let window_buffer = &self.buffer_manager[window.buffer_index];
            let dirty = window_buffer.is_dirty();
            let window_count = self.window_manager.window_count();
            let window_indicator =
                if window_count > 1 && !configured(StatuslineSection::WindowIndex) {
                    format!(
                        " [{}/{}] ",
                        self.window_manager.active_window_id() + 1,
                        window_count
                    )
                } else {
                    " ".to_string()
                };
            (
                window_buffer.name().to_string(),
                window_buffer.file.clone(),
                dirty,
                window_buffer.external_file_change(),
                format!(
                    " {}:{}{}",
                    window.vtop + window.cy + 1,
                    window.cx + 1,
                    window_indicator
                ),
                window.buffer_index,
                window.vtop + window.cy,
                window_buffer.byte_len(),
                if configured(StatuslineSection::LineEndings)
                    && window_buffer
                        .get(0)
                        .is_some_and(|line| line.ends_with("\r\n"))
                {
                    "CRLF"
                } else {
                    "LF"
                },
            )
        } else {
            let current = self.current_buffer();
            (
                current.name().to_string(),
                current.file.clone(),
                current.is_dirty(),
                current.external_file_change(),
                format!(
                    " {}:{} ",
                    self.window().vtop + self.window().cy + 1,
                    self.window().cx + 1
                ),
                self.buffer_manager.active_index(),
                self.window().vtop + self.window().cy,
                current.byte_len(),
                if configured(StatuslineSection::LineEndings)
                    && current.get(0).is_some_and(|line| line.ends_with("\r\n"))
                {
                    "CRLF"
                } else {
                    "LF"
                },
            )
        };

        let term_width = self.size.0 as usize;
        let y = self.size.1 as usize - 2;
        buffer.fill_ascii_spaces(0, y, term_width, &self.theme.statusline_style.inner_style);

        let wants_git = configured(StatuslineSection::GitBranch)
            || configured(StatuslineSection::GitChanges)
            || configured(StatuslineSection::Workspace)
            || configured(StatuslineSection::RelativePath);
        if wants_git {
            self.refresh_statusline_git(
                file_path.as_deref(),
                configured(StatuslineSection::GitChanges),
            );
        }
        let current_folder = self.statusline_git_cache.working_directory.clone();
        let workspace_root = if configured(StatuslineSection::Workspace)
            || configured(StatuslineSection::RelativePath)
        {
            self.statusline_git_cache
                .repository_root
                .clone()
                .or_else(|| {
                    file_path
                        .as_deref()
                        .and_then(|file| self.lsp.workspace_root_for_file(file))
                })
                .unwrap_or_else(|| current_folder.clone())
        } else {
            current_folder.clone()
        };
        let mut filename = statusline_file_name(&filename, &current_folder);
        if filename.is_empty() && self.buffer_manager[buffer_index].directory.is_some() {
            filename.push('.');
        }
        if let Some(change) = external_file_change {
            filename.push_str(if change == super::ExternalFileChange::Deleted {
                " [DELETED]"
            } else {
                " [CONFLICT]"
            });
        }
        if let Some(destination) = self.markdown_link_destination() {
            if let Some(index) = self.window_manager.window_index(destination) {
                filename.push_str(&format!(" [links → {}]", index + 1));
            }
        }
        let diagnostics = configured(StatuslineSection::Diagnostics)
            .then(|| self.statusline_diagnostic_counts(buffer_index))
            .flatten();
        let current_symbol = configured(StatuslineSection::CurrentSymbol)
            .then(|| statusline_symbol_at(&self.buffer_manager[buffer_index], cursor_line))
            .flatten();
        let selection = configured(StatuslineSection::Selection)
            .then(|| self.statusline_selection_label())
            .flatten();
        let search_matches = configured(StatuslineSection::SearchMatches)
            .then(|| self.statusline_search_position())
            .flatten();
        let lsp_status = configured(StatuslineSection::LspStatus)
            .then(|| {
                file_path
                    .as_deref()
                    .and_then(|file| self.lsp.server_name_for_file(file))
            })
            .flatten();
        let formatter = configured(StatuslineSection::Formatter)
            .then(|| {
                let file = file_path.as_deref()?;
                if self.config.formatting.provider != FormattingProvider::Lsp {
                    if let Some(definition) = self.formatter_definition_for_file(file) {
                        let path = expand_user_path(file).ok()?;
                        if crate::formatter::is_available(definition, &path) {
                            return Some(if definition.name.trim().is_empty() {
                                definition.command.as_str()
                            } else {
                                definition.name.as_str()
                            });
                        }
                        if self.config.formatting.provider == FormattingProvider::External {
                            return Some("no fmt");
                        }
                    }
                }
                self.lsp.server_capabilities_for_file(file).map(|_| {
                    if self.lsp.supports_document_formatting(file) {
                        "fmt"
                    } else {
                        "no fmt"
                    }
                })
            })
            .flatten();
        let agent_activity = configured(StatuslineSection::AgentActivity)
            .then(|| self.statusline_agent_activity())
            .flatten();
        let syntax = configured(StatuslineSection::Syntax)
            .then(|| self.filetype_label(buffer_index))
            .flatten();
        let show_modified_separately = configured(StatuslineSection::Modified);
        let read_only = configured(StatuslineSection::ReadOnly)
            && statusline_file_is_read_only(file_path.as_deref());
        let relative_path = configured(StatuslineSection::RelativePath)
            .then(|| statusline_relative_path(file_path.as_deref(), &workspace_root))
            .flatten();
        let context = StatuslineContext {
            mode: if self.pane_resize_mode.is_some() {
                "RESIZE".to_string()
            } else if self.focused_terminal().is_some() || self.guide_covers_terminal() {
                "TERMINAL".to_string()
            } else if let Some(multi_cursor) = self.multi_cursor_status_label() {
                multi_cursor
            } else {
                format_mode_name(&self.mode)
            },
            filename: if dirty && !show_modified_separately {
                format!("{filename} [+]")
            } else {
                filename
            },
            file_path,
            position,
            syntax,
            git_branch: self.statusline_git_cache.branch.clone(),
            diagnostics,
            git_changes: self.statusline_git_cache.changes,
            lsp_status,
            current_symbol,
            selection,
            recording: self
                .file_vim
                .session
                .recording()
                .map(|r| r.to_ascii_lowercase()),
            search_matches,
            indentation: if configured(StatuslineSection::Indentation) {
                let indentation = self.indentation();
                if indentation.expand_tab {
                    format!("spaces:{}", indentation.shift_width)
                } else {
                    format!("tabs:{}", indentation.tab_width)
                }
            } else {
                String::new()
            },
            encoding: "utf-8",
            line_endings,
            read_only,
            modified: dirty,
            external_file_change,
            workspace: if configured(StatuslineSection::Workspace) {
                statusline_workspace_name(&workspace_root)
            } else {
                String::new()
            },
            relative_path,
            buffer_index: if configured(StatuslineSection::BufferIndex) {
                format!("{}/{}", buffer_index + 1, self.buffer_manager.len().max(1))
            } else {
                String::new()
            },
            window_index: if configured(StatuslineSection::WindowIndex) {
                format!(
                    "{}/{}",
                    self.window_manager.active_window_id() + 1,
                    self.window_manager.window_count().max(1)
                )
            } else {
                String::new()
            },
            file_size: if configured(StatuslineSection::FileSize) {
                statusline_file_size(byte_len)
            } else {
                String::new()
            },
            agent_activity,
            formatter,
            clock: if configured(StatuslineSection::Clock) {
                Local::now().format("%H:%M").to_string()
            } else {
                String::new()
            },
        };

        let base_style = self.theme.statusline_style.inner_style.clone();
        let icons = self.config.statusline.icons;
        let mut left = statusline_segments(
            left_sections,
            &context,
            &self.theme,
            icons.style,
            icons.color,
        );
        left.extend(
            self.plugin_registry
                .rpc_statuslines(RpcStatuslineSide::Left)
                .map(|text| rpc_statusline_segment(text, &base_style)),
        );
        let mut right = statusline_segments(
            right_sections,
            &context,
            &self.theme,
            icons.style,
            icons.color,
        );
        right.reverse();
        right.splice(
            ..0,
            self.plugin_registry
                .rpc_statuslines(RpcStatuslineSide::Right)
                .map(|text| rpc_statusline_segment(text, &base_style)),
        );

        let left_separator = self.theme.statusline_style.outer_chars[1];
        let right_separator = self.theme.statusline_style.outer_chars[2];
        let right_start =
            draw_statusline_right(buffer, y, term_width, right, &base_style, right_separator);
        // Revide paints its button in this gap. Leave custom sections and
        // terminal layouts untouched, and give zoom hints precedence.
        let mut end = right_start;
        self.update.hint_position = None;
        if self.native_window && self.update.reserve_hint && self.zoomed_pane.is_none() && end >= 18
        {
            end -= 11;
            self.update.hint_position = Some((end, y));
        }
        draw_statusline_left(buffer, y, end, &left, &base_style, left_separator);
        if self.zoomed_pane.is_some() {
            let hint = truncate_display_width(" ZOOM · Ctrl-w z ", term_width);
            buffer.set_text(
                term_width.saturating_sub(display_width(&hint)),
                y,
                &hint,
                &base_style,
            );
        }
    }

    pub(super) fn render_dirty_rpc_statusline(
        &mut self,
        buffer: &mut RenderBuffer,
    ) -> anyhow::Result<()> {
        if self.plugin_registry.take_rpc_statusline_dirty() {
            self.render(buffer)?;
        }
        Ok(())
    }

    fn refresh_statusline_git(&mut self, file: Option<&str>, load_changes: bool) {
        const CACHE_TTL: Duration = Duration::from_secs(2);

        let (search_dir, search_directory_identity) = statusline_git_search_dir(
            file,
            self.statusline_git_cache.search_dir.as_deref(),
            self.statusline_git_cache.search_directory_identity,
        );
        let now = Instant::now();
        let cache_is_fresh = self.statusline_git_cache.search_dir.as_ref() == Some(&search_dir)
            && self
                .statusline_git_cache
                .refreshed_at
                .is_some_and(|refreshed| now.duration_since(refreshed) < CACHE_TTL)
            && (!load_changes || self.statusline_git_cache.changes_loaded);
        if cache_is_fresh {
            return;
        }

        let repository_root = git_repository_root(&search_dir);
        let branch = repository_root
            .as_deref()
            .and_then(git_branch_from_head)
            .map(|branch| compact_git_branch(&branch));
        self.refresh_statusline_git_changes(repository_root.as_deref().filter(|_| load_changes));
        self.statusline_git_cache.search_dir = Some(search_dir);
        self.statusline_git_cache.search_directory_identity = search_directory_identity;
        self.statusline_git_cache.repository_root = repository_root;
        self.statusline_git_cache.branch = branch;
        self.statusline_git_cache.changes_loaded = load_changes;
        self.statusline_git_cache.refreshed_at = Some(now);
    }

    /// Counts the changes in the background, however long that takes. The last
    /// counts for the same repository stay on the screen meanwhile.
    fn refresh_statusline_git_changes(&mut self, repository_root: Option<&Path>) {
        let cache = &mut self.statusline_git_cache;
        if cache.changes_root.as_deref() != repository_root {
            cache.changes_root = repository_root.map(Path::to_path_buf);
            cache.changes = None;
            cache.pending_changes = None;
        }
        let (Some(root), Ok(runtime)) = (repository_root, tokio::runtime::Handle::try_current())
        else {
            return;
        };
        if cache.pending_changes.is_some() {
            return;
        }
        let root = root.to_path_buf();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let task = runtime.spawn(async move {
            let _ = sender.send(git_changes_from_status(root).await);
        });
        cache.pending_changes = Some((PendingGitStatus(task), receiver));
    }

    /// Whether new counts have arrived that the status line doesn't show yet.
    pub(super) fn poll_statusline_git_changes(&mut self) -> bool {
        use tokio::sync::oneshot::error::TryRecvError;
        let cache = &mut self.statusline_git_cache;
        let Some((_, receiver)) = cache.pending_changes.as_mut() else {
            return false;
        };
        let changes = match receiver.try_recv() {
            Ok(changes) => changes,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Closed) => None,
        };
        cache.pending_changes = None;
        // A slow count is as fresh as its end, or showing it would start the next.
        cache.refreshed_at = Some(Instant::now());
        std::mem::replace(&mut cache.changes, changes) != changes
    }

    /// Runs an uncached production Git refresh for reproducible performance fixtures.
    #[doc(hidden)]
    pub fn benchmark_git_repository_discovery(&mut self, file: &str) -> Option<(&Path, &str)> {
        self.statusline_git_cache.refreshed_at = None;
        self.refresh_statusline_git(Some(file), false);
        self.statusline_git_cache
            .repository_root
            .as_deref()
            .zip(self.statusline_git_cache.branch.as_deref())
    }

    fn statusline_diagnostic_counts(&self, buffer_index: usize) -> Option<(usize, usize)> {
        if !self.config.show_diagnostics || self.diagnostics.is_empty() {
            return None;
        }
        let uri = self
            .buffer_manager
            .get(buffer_index)?
            .uri()
            .ok()
            .flatten()?;
        let diagnostics = self.diagnostics.get(&uri)?;
        let (mut errors, mut warnings) = (0, 0);
        for diagnostic in diagnostics {
            match diagnostic.severity.as_ref() {
                Some(DiagnosticSeverity::Error) => errors += 1,
                Some(DiagnosticSeverity::Warning) => warnings += 1,
                _ => {}
            }
        }
        (errors + warnings > 0).then_some((errors, warnings))
    }

    fn statusline_selection_label(&self) -> Option<String> {
        let selection = self.selection?;
        let (_, y0, _, y1) = selection.into();
        if self.mode == Mode::VisualLine || y0 != y1 {
            return Some(format!("{} lines", y0.abs_diff(y1) + 1));
        }
        self.selected_text()
            .map(|text| format!("{} chars", text.chars().count()))
    }

    fn statusline_search_position(&mut self) -> Option<(usize, usize)> {
        let preview = self
            .active_search
            .as_ref()
            .and_then(|search| search.preview);
        let pattern = self
            .active_search
            .as_ref()
            .map(|search| search.draft.text())
            .filter(|pattern| !pattern.is_empty())
            .or_else(|| (!self.search_term.is_empty()).then_some(self.search_term.as_str()))?
            .to_string();
        let matches = self.search_matches(&pattern).ok()?;
        if matches.is_empty() {
            return None;
        }
        let current = preview
            .map(|preview| (preview.start_y, preview.start_x))
            .unwrap_or((
                self.buffer_line(),
                self.grapheme_to_char_on_line(self.window().cx, self.buffer_line()),
            ));
        let index = matches
            .partition_point(|match_| (match_.start_y, match_.start_x) < current)
            .min(matches.len().saturating_sub(1));
        Some((index + 1, matches.len()))
    }

    /// Shows the agent's turn state only while there is something to report.
    pub(super) fn statusline_agent_activity(&self) -> Option<String> {
        use super::agent_manager::AgentTurnPhase;
        let phase = match self.agent_manager.turn_phase()? {
            AgentTurnPhase::Running if self.config.agent.follow_tool_calls => "agent following",
            AgentTurnPhase::Running => "agent working",
            AgentTurnPhase::Stopping => "agent stopping",
        };
        Some(match self.agent_manager.queued_prompt_count() {
            0 => phase.to_string(),
            queued => format!("{phase} · {queued} queued"),
        })
    }

    pub fn draw_commandline(&mut self, buffer: &mut RenderBuffer) {
        self.notification_frame_candidate = None;
        self.inline_completion_notice.clear_hit();
        self.server_setup.clear_hit();
        let style = self.theme.style.clone();
        let width = self.size.0 as usize;
        if width == 0 || self.size.1 == 0 {
            return;
        }

        let y = self.size.1 as usize - 1;
        buffer.fill_ascii_spaces(0, y, width, &style);

        #[cfg(feature = "helix")]
        if self.draw_felix_prompt(buffer) {
            return;
        }

        if !self.has_term() {
            let wc = if let Some(ref waiting_command) = self.waiting_command {
                waiting_command.clone()
            } else if let Some(ref repeater) = self.repeater {
                format!("{}", repeater)
            } else {
                String::new()
            };
            let wc_width = if wc.is_empty() { 0 } else { 10.min(width) };

            let now = Instant::now();
            let mut counts = self.notifications.inbox_counts(now);
            let status = self
                .transient_message
                .as_ref()
                .filter(|status| now < status.until);
            let primary = self.notifications.primary(now);
            let (message, severity, summary_offset) =
                if let Some(fallback) = &self.notification_fallback {
                    counts.active += 1;
                    counts.needs_acknowledgment += 1;
                    (
                        format!("! {fallback} [not retained]"),
                        Some(Severity::Error),
                        0,
                    )
                } else if let Some(status) = status {
                    let text = if status.severity == Severity::Info {
                        status.text.clone()
                    } else {
                        format!("{} {}", status.severity.marker(), status.text)
                    };
                    (text, Some(status.severity), 0)
                } else if let Some(record) = primary {
                    let prefix = if record.is_running() {
                        format!(
                            "{} ",
                            crate::ui::spinner_frame(
                                self.notification_animation_start.elapsed().as_millis() as u64
                            )
                        )
                    } else if record.severity != Severity::Info {
                        format!("{} ", record.severity.marker())
                    } else {
                        String::new()
                    };
                    let source = if matches!(
                        record.source,
                        crate::notification::NotificationSource::Editor
                    ) {
                        String::new()
                    } else {
                        format!("{}: ", record.source.label())
                    };
                    let percentage = match record.state {
                        NotificationState::Running {
                            percentage: Some(value),
                        } => format!(" ({value}%)"),
                        _ => String::new(),
                    };
                    let age = (!record.is_running())
                        .then(|| {
                            super::notifications::relative_notice_age(
                                record.updated_at,
                                SystemTime::now(),
                            )
                        })
                        .flatten()
                        .map(|age| format!(" ({age})"))
                        .unwrap_or_default();
                    (
                        format!(
                            "{prefix}{source}{}{percentage}{age}",
                            record.content.summary
                        ),
                        Some(record.severity),
                        display_width(&prefix) + display_width(&source),
                    )
                } else {
                    (String::new(), None, 0)
                };
            let available = width.saturating_sub(wc_width);
            let has_message = !message.is_empty() || self.inline_completion_notice_available();
            let candidate = primary
                .filter(|record| {
                    self.notification_fallback.is_none()
                        && status.is_none()
                        && matches!(record.state, NotificationState::Notice)
                })
                .and_then(|record| {
                    super::notifications::NotificationExposureKey::for_record(record).map(|key| {
                        (
                            key,
                            summary_offset + display_width(&record.content.summary).clamp(1, 8),
                        )
                    })
                });
            if candidate.is_some() {
                counts.unseen = counts.unseen.saturating_sub(1);
            }
            let mut badge = notification_badge(counts, available, has_message);
            let mut badge_width = display_width(&badge);
            let mut message_width =
                available.saturating_sub(badge_width + usize::from(badge_width > 0));
            if let Some((key, required_width)) = candidate {
                if message_width >= required_width {
                    self.notification_frame_candidate = Some(key);
                } else {
                    counts.unseen += 1;
                    badge = notification_badge(counts, available, has_message);
                    badge_width = display_width(&badge);
                    message_width =
                        available.saturating_sub(badge_width + usize::from(badge_width > 0));
                }
            }
            let mut message_style = style.clone();
            let tone = match severity {
                Some(Severity::Error) => Some(Tone::Error),
                Some(Severity::Warning) => Some(Tone::Warning),
                Some(Severity::Success) => Some(Tone::Success),
                Some(Severity::Info) | None => None,
            };
            if let Some(color) = tone.and_then(|tone| self.theme.tone_color(tone)) {
                message_style.fg = Some(color);
                message_style = self.theme.ensure_text_contrast(&message_style);
            }
            if message.is_empty() {
                if self.inline_completion_notice_available() {
                    self.draw_inline_completion_notice(buffer, message_width, y);
                } else {
                    self.draw_server_setup(buffer, message_width, y);
                }
            } else {
                buffer.set_text(
                    0,
                    y,
                    &notification_summary(&message, message_width),
                    &message_style,
                );
            }
            if badge_width > 0 {
                let mut badge_style = style.clone();
                badge_style.fg = self.theme.ui_style.muted.fg.or(style.fg);
                buffer.set_text(available - badge_width, y, &badge, &badge_style);
            }

            if wc_width > 0 {
                let wc = fit_display_width(&wc, wc_width);
                buffer.set_text(width.saturating_sub(wc_width), y, &wc, &style);
            }

            return;
        }

        let (prefix, text, _) = self.prompt_view();
        let cmdline = format!("{}{}", prefix, text);
        buffer.set_text(0, y, &cmdline, &style);
        let badge = notification_badge(self.notifications.counts(Instant::now()), width, false);
        let badge_width = display_width(&badge);
        if badge_width > 0 && display_width(&cmdline).saturating_add(badge_width + 2) <= width {
            let mut badge_style = style.clone();
            badge_style.fg = self.theme.ui_style.muted.fg.or(style.fg);
            buffer.set_text(width - badge_width, y, &badge, &badge_style);
        }
    }

    /// Renders the gutter with line numbers for a specific window
    fn render_gutter_in_window(
        &mut self,
        buffer: &mut RenderBuffer,
        window: &crate::window::Window,
        window_id: usize,
    ) -> anyhow::Result<()> {
        let layout = self.layout_for_window(window);
        let window_buffer = &self.buffer_manager[window.buffer_index];
        let mut line_count = window_buffer.navigable_line_count();
        if self.window_manager.active_window_id() == window_id && self.is_insert() {
            line_count = line_count.max(window.vtop + window.cy + 1);
        }

        for y in 0..self.window_content_height(window) {
            self.render_gutter_row_in_window(buffer, window, &layout, line_count, y);
        }

        Ok(())
    }

    pub fn draw_cursor(&mut self) -> anyhow::Result<()> {
        self.draw_cursor_with_goal_refresh(true)
    }

    pub(crate) fn draw_cursor_preserving_cursor_goal(&mut self) -> anyhow::Result<()> {
        self.draw_cursor_with_goal_refresh(false)
    }

    fn draw_cursor_with_goal_refresh(&mut self, refresh_goal: bool) -> anyhow::Result<()> {
        if refresh_goal {
            self.refresh_cursor_goal();
        }
        self.fix_cursor_pos();

        if self.render_is_deferred() {
            self.request_motion_render(super::MotionRender::Cursor);
            return Ok(());
        }
        if !self.terminal_output_enabled {
            return Ok(());
        }

        let state = self.terminal_cursor_state();
        state.queue(&mut self.stdout)?;
        #[cfg(test)]
        {
            self.pending_terminal_cursor = Some(state.position.map_or(
                super::TerminalCursorState::Hidden,
                super::TerminalCursorState::Visible,
            ));
        }

        Ok(())
    }

    pub(crate) fn render_cursor_position(&self) -> Option<(usize, usize)> {
        if self.guide_has_keyboard() {
            return self.guide_cursor_position();
        }
        self.surface_cursor_position()
    }

    /// The cursor below the guide layer.
    pub(super) fn surface_cursor_position(&self) -> Option<(usize, usize)> {
        if self.keyboard_shortcuts.is_some() {
            return None;
        }
        if let Some(current_dialog) = &self.current_dialog {
            if let Some(cursor_position) = current_dialog.cursor_position() {
                return Some(cursor_position);
            }
            if !current_dialog.allows_event_passthrough() {
                return None;
            }
        }

        if self.panel_manager.has_focused_panel() && !self.has_term() {
            return self
                .panel_manager
                .focused_text_panel_cursor_position(self.size.0 as usize, self.size.1 as usize);
        }

        #[cfg(feature = "helix")]
        if let Some(column) = self.felix_prompt_caret() {
            return Some((column, usize::from(self.size.1).saturating_sub(1)));
        }

        if self.has_term() {
            Some((
                self.prompt_view().2,
                (self.size.1 as usize).saturating_sub(1),
            ))
        } else if let Some(cursor) = self.terminal_window_cursor() {
            cursor
        } else {
            let window = self.window();
            #[cfg(feature = "helix")]
            if let Some(preview) = self.felix_preview(window) {
                let (layout, _, _) = self.felix_preview_layout(window)?;
                return self.felix_preview_caret(window, &layout, preview.carets[preview.primary]);
            }
            let buffer_y = window.vtop + window.cy;

            // Calculate the actual display column for the cursor
            let display_col = if let Some(line) =
                self.buffer_manager[window.buffer_index].get(buffer_y)
            {
                let line = trim_line_ending(&line);
                match self.config.editing_model {
                    #[cfg(feature = "helix")]
                    crate::config::EditingModel::Helix => self.config.editing_model.source_column(
                        line,
                        window.cx,
                        self.tab_stops_for_buffer_index(window.buffer_index),
                    ),
                    _ => self.display_col_for_cursor_goal(line, window.cursor_goal),
                }
            } else {
                window.cx
            };

            let layout = self.layout_for_window(window);
            let segment = layout.segment_for_cursor(buffer_y, display_col)?;
            let gutter_width = self.gutter_width_for_window(window);
            let term_x = window.position.x
                + gutter_width
                + 1
                + segment
                    .screen_col_for_display_col(display_col, self.window_content_width(window));
            let term_y = self.window_to_terminal_y(window, segment.row);
            Some((term_x, term_y))
        }
    }

    /// Returns the inclusive terminal rows occupied by the visible part of a text range.
    pub(crate) fn render_text_range_rows_in_window(
        &self,
        window_id: WindowId,
        range: TextRange,
    ) -> Option<(usize, usize)> {
        let window = self.window_manager.window(window_id)?;
        if !self.window_manager.is_presented(window_id) {
            return None;
        }
        let layout = self.layout_for_window(window);
        let last_line = range.end.line.saturating_sub(usize::from(
            range.end.character == 0 && range.end.line > range.start.line,
        ));
        let first = layout
            .rows
            .iter()
            .find(|segment| (range.start.line..=last_line).contains(&segment.line))?;
        let last = layout
            .rows
            .iter()
            .rev()
            .find(|segment| (range.start.line..=last_line).contains(&segment.line))?;
        Some((
            self.window_to_terminal_y(window, first.row),
            self.window_to_terminal_y(window, last.row),
        ))
    }

    pub(crate) fn active_cursor_shape(&self) -> CursorShape {
        #[cfg(feature = "helix")]
        if self.felix_prompt().is_some() {
            return self.config.cursor.insert;
        }

        if self.guide_has_keyboard() {
            return self.config.cursor.insert;
        }
        if self.is_waiting_for_key_sequence() {
            return self.config.cursor.waiting;
        }
        if let Some(shape) = self.terminal_window_cursor_shape() {
            return shape.into();
        }

        let mode = if let Some(dialog) = self.current_dialog.as_ref() {
            dialog.cursor_mode().unwrap_or(self.mode)
        } else {
            self.panel_manager
                .focused_text_panel_cursor_mode()
                .unwrap_or(self.mode)
        };
        match mode {
            Mode::Normal => self.config.cursor.normal,
            Mode::Command => self.config.cursor.command,
            Mode::Insert => self.config.cursor.insert,
            Mode::Search => self.config.cursor.search,
            Mode::Visual => self.config.cursor.visual,
            Mode::VisualLine => self.config.cursor.visual_line,
            Mode::VisualBlock => self.config.cursor.visual_block,
        }
    }

    fn update_gutter_width(&mut self) {
        self.window_mut().vx = self.gutter_width() + 1;
    }
}

fn format_mode_name(mode: &Mode) -> String {
    match mode {
        Mode::Normal => "NORMAL".to_string(),
        Mode::Insert => "INSERT".to_string(),
        Mode::Command => "COMMAND".to_string(),
        Mode::Search => "SEARCH".to_string(),
        Mode::Visual => "VISUAL".to_string(),
        Mode::VisualLine => "V-LINE".to_string(),
        Mode::VisualBlock => "V-BLOCK".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        buffer::{Buffer, ExternalFileChange},
        config::Config,
        editor::{display_layout::LineSegment, HighlightSpan},
        lsp::{LspManager, Position, Range},
        plugin::{Decoration, DecorationAnchor},
        theme::Theme,
        ui::CompletionUI,
    };
    use std::process::Command;

    fn rendering_test_editor(source: Buffer) -> Editor {
        let config = Config::default();
        let lsp = Box::new(LspManager::new(config.lsp.clone()));
        let mut editor =
            Editor::with_size(lsp, 60, 12, config, Theme::default(), vec![source]).unwrap();
        editor.test_disable_terminal_output();
        editor
    }

    #[test]
    fn markdown_inline_code_background_survives_full_and_partial_line_highlights() {
        let mut editor = rendering_test_editor(Buffer::new(
            Some("inline.md".to_string()),
            "plain `code` tail\n".to_string(),
        ));
        editor.apply_theme("red.json").unwrap();
        let mut frame = RenderBuffer::new(60, 12, &editor.theme.style);
        editor.render(&mut frame).unwrap();
        let window = editor.window_manager.active_window().unwrap().clone();
        let start = editor.gutter_width_for_window(&window) + 1;
        let code_background = frame.cells[start + 7].style.bg;
        let line_background = editor.theme.line_highlight_style.as_ref().unwrap().bg;
        assert_ne!(code_background, editor.theme.style.bg);
        assert_ne!(code_background, line_background);
        assert_eq!(frame.cells[start + 1].style.bg, line_background);

        editor
            .render_main_content_in_window(&mut frame, &window, Some(&[0]))
            .unwrap();
        editor.render_line_highlight_rows_in_window(&mut frame, &window, &[0]);
        assert_eq!(frame.cells[start + 7].style.bg, code_background);
        assert_eq!(frame.cells[start + 1].style.bg, line_background);
    }

    #[test]
    fn a_list_of_suggestions_keeps_the_background_of_the_cursor_line() {
        let mut editor =
            rendering_test_editor(Buffer::new(Some("a.txt".to_string()), "co\n".to_string()));
        editor.apply_theme("red.json").unwrap();
        editor.mode = Mode::Insert;
        let item = serde_json::from_value(serde_json::json!({ "label": "count" })).unwrap();
        assert!(editor.show_completion_items(vec![item], editor.completion_snapshot()));
        let window = editor.window_manager.active_window().unwrap().clone();
        let end = window.inner_width() - 2;
        let line_background = editor.theme.line_highlight_style.as_ref().unwrap().bg;

        let mut frame = RenderBuffer::new(60, 12, &editor.theme.style);
        editor.render(&mut frame).unwrap();
        assert_eq!(frame.cells[end].style.bg, line_background);

        let mut frame = RenderBuffer::new(60, 12, &editor.theme.style);
        editor.render_line_highlight_rows_in_window(&mut frame, &window, &[0]);
        assert_eq!(frame.cells[end].style.bg, line_background);
    }

    #[test]
    fn empty_overlays_defer_positioning_until_content_becomes_visible() {
        let mut editor = rendering_test_editor(Buffer::new(None, "source\n".into()));
        editor.overlay_manager.create_overlay(
            "idle-progress".into(),
            crate::plugin::OverlayConfig {
                align: crate::plugin::OverlayAlignment::Top,
                x_padding: 0,
                ..crate::plugin::OverlayConfig::default()
            },
        );
        let mut frame = RenderBuffer::new(60, 12, &editor.theme.style);

        editor.render(&mut frame).unwrap();
        let overlay = editor
            .overlay_manager
            .get_overlay_mut("idle-progress")
            .unwrap();
        assert_eq!(overlay.position, None);
        overlay.update_content(vec![("progress".into(), Style::default())]);

        editor.render(&mut frame).unwrap();
        let overlay = editor
            .overlay_manager
            .get_overlay_mut("idle-progress")
            .unwrap();
        assert_eq!(overlay.position, Some(Point::new(/*x*/ 52, /*y*/ 0)));
        assert!(!overlay.is_dirty());
        assert_eq!(
            frame.cells[52..60]
                .iter()
                .map(|cell| cell.c)
                .collect::<String>(),
            "progress"
        );
    }

    #[test]
    fn modal_dialogs_cover_plugin_text_and_floating_overlays() {
        let mut editor = rendering_test_editor(Buffer::new(None, "source\n".into()));
        let layout = crate::ui::OverlayLayout {
            viewport: crate::ui::ScreenRect {
                x: 0,
                y: 0,
                width: 60,
                height: 10,
            },
            anchor: (5, 0),
            avoid_rows: None,
            protected_rows: None,
        };
        editor.current_dialog = Some(Box::new(
            crate::ui::HoverInfo::new(
                &editor,
                "Modal text must stay readable".into(),
                crate::ui::HoverInfoFormat::Plaintext,
                Vec::new(),
            )
            .with_inline_source(uuid::Uuid::new_v4(), layout),
        ));
        let mut expected = RenderBuffer::new(60, 12, &editor.theme.style);
        editor
            .current_dialog
            .as_ref()
            .unwrap()
            .draw(&mut expected)
            .unwrap();
        let first = expected
            .cells
            .iter()
            .position(|cell| cell.c == '╭')
            .unwrap();
        let (left, top) = (first % 60, first / 60);
        let right = left
            + expected.cells[first..(top + 1) * 60]
                .iter()
                .position(|cell| cell.c == '╮')
                .unwrap();
        let bottom = (top..10)
            .find(|row| expected.cells[row * 60 + left].c == '╰')
            .unwrap();
        editor.render_commands.push_back(RenderCommand::BufferText {
            x: 0,
            y: top + 1,
            text: "X".repeat(60),
            style: Style::default(),
        });
        editor
            .overlay_manager
            .create_overlay(
                "over-dialog".into(),
                crate::plugin::OverlayConfig {
                    align: crate::plugin::OverlayAlignment::Top,
                    x_padding: 0,
                    y_padding: top + 2,
                    relative: "editor".into(),
                    ..crate::plugin::OverlayConfig::default()
                },
            )
            .update_content(vec![("Z".repeat(60), Style::default())]);
        let mut actual = RenderBuffer::new(60, 12, &editor.theme.style);
        editor.render(&mut actual).unwrap();
        for row in top..=bottom {
            assert_eq!(
                &actual.cells[row * 60 + left..=row * 60 + right],
                &expected.cells[row * 60 + left..=row * 60 + right],
                "modal row {row} was overwritten"
            );
        }
    }

    #[test]
    fn partial_inline_comment_repaint_fills_only_the_padded_block() {
        let mut editor = rendering_test_editor(Buffer::new(None, "alpha\nbeta\n".to_string()));
        editor.window_mut().cy = 1;
        editor.add_sample_inline_comment();
        editor.inline_comments[0].message = "note".to_string();
        editor.layout_cache.borrow_mut().clear();
        let window = editor.window_manager.active_window().unwrap().clone();
        let layout = editor.layout_for_window(&window);
        let rows = layout
            .inline_comments
            .iter()
            .map(|comment| comment.row)
            .collect::<Vec<_>>();
        let mut frame = RenderBuffer::new(60, 12, &editor.theme.inline_comment_style());
        editor.render_gutter_rows_in_window(&mut frame, &window, 0, &rows);
        editor
            .render_main_content_in_window(&mut frame, &window, Some(&rows))
            .unwrap();
        let background = editor.theme.current_inline_comment_style().bg;
        let content_start = editor.gutter_width_for_window(&window) + 1;
        for comment in &layout.inline_comments {
            let y = editor.window_to_terminal_y(&window, comment.row);
            let cells = &frame.cells[y * 60..(y + 1) * 60];
            assert!(cells[..content_start]
                .iter()
                .all(|cell| cell.style.bg == editor.theme.style.bg));
            let block_cells = &cells[content_start..content_start + comment.block_width];
            match &comment.content {
                InlineCommentContent::Text(_) => {
                    assert!(block_cells.iter().all(|cell| cell.style.bg == background))
                }
                InlineCommentContent::TopEdge | InlineCommentContent::BottomEdge => {
                    let glyph = if comment.content == InlineCommentContent::TopEdge {
                        '▄'
                    } else {
                        '▀'
                    };
                    assert!(block_cells.iter().all(|cell| cell.c == glyph
                        && cell.style.fg == background
                        && cell.style.bg == editor.theme.style.bg));
                }
            }
            assert!(cells[content_start + comment.block_width..]
                .iter()
                .all(|cell| cell.style.bg == editor.theme.style.bg));
            let expected = if comment.starts_connection {
                "╭"
            } else if comment.content == InlineCommentContent::TopEdge {
                " "
            } else {
                "┆"
            };
            assert_eq!(
                cells[content_start - editor.inline_comment_lane_width(&window)].text,
                expected
            );
        }
    }

    #[test]
    fn workspace_render_keeps_commandline_messages_visible() {
        let mut editor = rendering_test_editor(Buffer::new(None, String::new()));
        editor.workspace_manager.open(
            "git-dashboard".to_string(),
            crate::plugin::WorkspaceConfig {
                title: "Git".to_string(),
                ..crate::plugin::WorkspaceConfig::default()
            },
        );
        editor.workspace_manager.update(
            "git-dashboard",
            crate::plugin::WorkspaceModel {
                footer: vec![crate::plugin::PanelSegment {
                    text: "s stage  q close".to_string(),
                    style: None,
                    semantic: None,
                }],
                ..crate::plugin::WorkspaceModel::default()
            },
            &editor.theme,
        );
        editor.set_legacy_message(Some("fatal: index.lock already exists".to_string()));
        let mut buffer = RenderBuffer::new(60, 12, &Style::default());

        editor.render(&mut buffer).unwrap();

        let commandline = buffer
            .cells
            .chunks(buffer.width)
            .last()
            .unwrap()
            .iter()
            .map(|cell| cell.text.as_str())
            .collect::<String>();
        assert!(commandline.contains("fatal: index.lock already exists"));
        assert!(!commandline.contains("s stage"));
        let actionline = buffer
            .cells
            .chunks(buffer.width)
            .nth(buffer.height - 2)
            .unwrap()
            .iter()
            .map(|cell| cell.text.as_str())
            .collect::<String>();
        assert!(actionline.contains("s stage"), "{actionline}");
    }

    #[test]
    fn focused_agent_composer_uses_its_prompt_local_cursor_shape() {
        use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

        let mut config = Config::default();
        config.cursor.normal = CursorShape::SteadyBlock;
        config.cursor.insert = CursorShape::SteadyBar;
        let lsp = Box::new(LspManager::new(config.lsp.clone()));
        let mut editor = Editor::with_size(
            lsp,
            60,
            12,
            config,
            Theme::default(),
            vec![Buffer::new(None, "background".to_string())],
        )
        .unwrap();
        editor.test_create_text_panel(
            "agent",
            crate::plugin::PanelConfig {
                side: crate::plugin_contract::PanelSide::Right,
                width: 32,
                composer: Some(crate::plugin::TextPanelComposerConfig {
                    placeholder: "Ask".to_string(),
                    rows: 2,
                }),
                ..crate::plugin::PanelConfig::default()
            },
        );
        assert!(editor.test_focus_text_panel_composer("agent"));

        assert_eq!(editor.active_cursor_shape(), CursorShape::SteadyBar);
        editor.panel_manager.handle_focused_text_input(
            &Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            60,
        );
        assert_eq!(editor.active_cursor_shape(), CursorShape::SteadyBlock);
    }

    fn rendered_rows(buffer: &RenderBuffer) -> Vec<String> {
        buffer
            .cells
            .chunks(buffer.width)
            .map(|row| row.iter().map(|cell| cell.text.as_str()).collect())
            .collect()
    }

    fn diagnostic(message: &str) -> Diagnostic {
        Diagnostic {
            range: Range {
                start: Position {
                    line: 0,
                    character: 0,
                },
                end: Position {
                    line: 0,
                    character: 1,
                },
            },
            severity: None,
            code: None,
            source: None,
            message: message.to_string(),
            related_information: None,
            data: None,
            tags: None,
        }
    }

    fn diagnostic_with_severity(message: &str, severity: DiagnosticSeverity) -> Diagnostic {
        let mut diagnostic = diagnostic(message);
        diagnostic.severity = Some(severity);
        diagnostic
    }

    fn statusline_test_theme() -> Theme {
        let mut theme = Theme::default();
        theme.statusline_style.inner_style = Style {
            fg: Some(Color::Rgb {
                r: 220,
                g: 220,
                b: 220,
            }),
            bg: Some(Color::Rgb {
                r: 20,
                g: 30,
                b: 40,
            }),
            ..Style::default()
        };
        theme.statusline_style.outer_style = Style {
            fg: Some(Color::Rgb { r: 0, g: 0, b: 0 }),
            bg: Some(Color::Rgb {
                r: 80,
                g: 180,
                b: 220,
            }),
            ..Style::default()
        };
        theme.colors.insert(
            "editorError.foreground".to_string(),
            Color::Rgb {
                r: 242,
                g: 85,
                b: 90,
            },
        );
        theme.colors.insert(
            "editorWarning.foreground".to_string(),
            Color::Rgb {
                r: 213,
                g: 164,
                b: 88,
            },
        );
        theme
    }

    fn rendered_statusline(editor: &mut Editor, width: usize, height: usize) -> RenderBuffer {
        let mut buffer = RenderBuffer::new(width, height, &Style::default());
        editor.draw_statusline(&mut buffer);
        buffer
    }

    fn statusline_cell<'a>(
        buffer: &'a RenderBuffer,
        height: usize,
        text: &str,
    ) -> &'a super::super::render_buffer::Cell {
        buffer.cells[(height - 2) * buffer.width..(height - 1) * buffer.width]
            .iter()
            .find(|cell| cell.text == text)
            .unwrap_or_else(|| panic!("statusline cell {text:?} was not rendered"))
    }

    fn segment(start_col: usize, end_col: usize, first_segment: bool) -> LineSegment {
        LineSegment {
            line: 0,
            row: 0,
            start_col,
            end_col,
            start_grapheme: 0,
            end_grapheme: 0,
            start_byte: 0,
            end_byte: 0,
            start_grapheme_col: start_col,
            source_offset: 0,
            projection: None,
            projection_left: 0,
            first_segment,
            last_segment: true,
            visual_offset: 0,
            concealed: Vec::new(),
            column_changes: Vec::new(),
            replacements: Vec::new(),
            image: None,
            block: None,
        }
    }

    #[test]
    fn ascii_source_spans_preserve_overlapping_highlight_boundaries() {
        let theme = Theme::default();
        let outer = Style {
            fg: Some(Color::Rgb { r: 1, g: 2, b: 3 }),
            ..Style::default()
        };
        let inner = Style {
            fg: Some(Color::Rgb { r: 4, g: 5, b: 6 }),
            ..Style::default()
        };
        let later = Style {
            fg: Some(Color::Rgb { r: 7, g: 8, b: 9 }),
            ..Style::default()
        };
        let spans = vec![
            HighlightSpan {
                start: 20,
                end: 27,
                order: 0,
                priority: 7,
                style: outer.clone(),
            },
            HighlightSpan {
                start: 22,
                end: 25,
                order: 1,
                priority: 3,
                style: inner,
            },
            HighlightSpan {
                start: 22,
                end: 25,
                order: 2,
                priority: 3,
                style: later.clone(),
            },
        ];
        let mut cursor = StyleCursor::new(&spans);
        let mut source = segment(0, 8, true);
        source.end_byte = 8;
        source.source_offset = 20;
        let mut buffer = RenderBuffer::new(10, 1, &theme.style);

        render_source_segment(
            &mut buffer,
            &source,
            "abcdefgh",
            SourceSegmentGeometry {
                model: Default::default(),
                x: 0,
                y: 0,
                width: 10,
                tab_width: &4.into(),
            },
            &mut cursor,
            &theme.style,
            &theme,
        );

        assert_eq!(rendered_rows(&buffer), vec!["abcdefgh  "]);
        assert!(buffer.cells[..2].iter().all(|cell| cell.style == outer));
        assert!(buffer.cells[2..5].iter().all(|cell| cell.style == later));
        assert!(buffer.cells[5..7].iter().all(|cell| cell.style == outer));
        assert!(buffer.cells[7..]
            .iter()
            .all(|cell| cell.style == theme.style));
    }

    #[cfg(feature = "helix")]
    #[test]
    fn wrapped_helix_cells_match_painted_text_cursor_and_selection() {
        use crate::editor::display_layout::{wrap_line_segments, BreakIndentOptions};
        let text = "a👩‍💻\u{200b}b\tx界y";
        let rows = wrap_line_segments(
            text,
            0,
            10,
            0,
            BreakIndentOptions {
                enabled: false,
                tab_width: 4.into(),
                model: crate::config::EditingModel::Helix,
            },
        );
        let theme = Theme::default();
        let mut buffer = RenderBuffer::new(10, 2, &theme.style);
        assert_eq!(rows.len(), 2);
        for (y, row) in rows.iter().enumerate() {
            render_source_segment(
                &mut buffer,
                row,
                text,
                SourceSegmentGeometry {
                    model: crate::config::EditingModel::Helix,
                    x: 0,
                    y,
                    width: 10,
                    tab_width: &4.into(),
                },
                &mut StyleCursor::new(&[]),
                &theme.style,
                &theme,
            );
        }
        assert_eq!(buffer.cells[5].text, " ");
        assert_eq!(buffer.cells[6].text, "b");
        assert_eq!(buffer.cells[8].text, "x");
        assert_eq!(buffer.cells[10].text, "界");
        assert_eq!(buffer.cells[12].text, "y");
        // The zero-width space owns one cursor stop after the emoji.
        assert_eq!(rows[0].screen_col_for_display_col(5, 10), 5);
        assert_eq!(rows[0].display_col_for_screen_col(5), 5);
        assert_eq!(rows[0].visible_screen_spans(1, 5), [(1, 5)]);
        assert_eq!(rows[0].visible_screen_spans(5, 6), [(5, 6)]);
        let mut marker = decoration(DecorationAnchor::Column, "|");
        marker.column = 6;
        assert_eq!(
            decoration_local_x(&marker, &rows[0], rows[1].end_col, false, 10),
            Some(6)
        );
    }

    #[test]
    fn ascii_source_repaint_clears_stale_cells_and_wrapped_indentation() {
        let theme = Theme::default();
        let stale = Style {
            bold: true,
            ..Style::default()
        };
        let mut buffer = RenderBuffer::new(12, 1, &stale);
        buffer.set_text(0, 0, "XXXXXXXXXXXX", &stale);
        let mut source = segment(0, 3, false);
        source.end_byte = 3;
        source.visual_offset = 2;
        let mut cursor = StyleCursor::new(&[]);

        render_source_segment(
            &mut buffer,
            &source,
            "abc",
            SourceSegmentGeometry {
                model: Default::default(),
                x: 1,
                y: 0,
                width: 10,
                tab_width: &4.into(),
            },
            &mut cursor,
            &theme.style,
            &theme,
        );

        assert_eq!(rendered_rows(&buffer), vec!["X  abc     X"]);
        assert!(buffer.cells[1..11]
            .iter()
            .all(|cell| cell.style == theme.style));
        assert_eq!(buffer.cells[0].style, stale);
        assert_eq!(buffer.cells[11].style, stale);
    }

    #[test]
    fn unicode_and_tabs_preserve_grapheme_widths_outside_ascii_fast_path() {
        let theme = Theme::default();
        let accented = "e\u{301}";
        let line = format!("a\t界{accented}");
        let wide_style = Style {
            italic: true,
            ..Style::default()
        };
        let wide_start = line.find('界').unwrap();
        let spans = vec![HighlightSpan {
            start: wide_start,
            end: wide_start + '界'.len_utf8(),
            order: 0,
            priority: '界'.len_utf8(),
            style: wide_style.clone(),
        }];
        let mut cursor = StyleCursor::new(&spans);
        let mut source = segment(0, 7, true);
        source.end_byte = line.len();
        let mut buffer = RenderBuffer::new(10, 1, &theme.style);

        render_source_segment(
            &mut buffer,
            &source,
            &line,
            SourceSegmentGeometry {
                model: Default::default(),
                x: 0,
                y: 0,
                width: 10,
                tab_width: &4.into(),
            },
            &mut cursor,
            &theme.style,
            &theme,
        );

        assert_eq!(buffer.cells[0].text, "a");
        assert!(buffer.cells[1..4].iter().all(|cell| cell.text == " "));
        assert_eq!(buffer.cells[4].text, "界");
        assert_eq!(buffer.cells[5].text, " ");
        assert_eq!(buffer.cells[4].style, wide_style);
        assert_eq!(buffer.cells[5].style, wide_style);
        assert_eq!(buffer.cells[6].text, accented);
        assert!(buffer.cells[7..].iter().all(|cell| cell.text == " "));
    }

    #[test]
    fn wireproxy_ansi_log_controls_never_enter_rendered_cells() {
        const LINE: &str = "\u{1b}[2m2026-09-19T16:33:34Z\u{1b}[0m \
            \u{1b}[32mINFO\u{1b}[0m starting wireproxy \
            \u{1b}[3mlisten\u{1b}[0;2m=\u{1b}[0m127.0.0.1:27999";
        const EXPECTED: &str = "·[2m2026-09-19T16:33:34Z·[0m \
            ·[32mINFO·[0m starting wireproxy \
            ·[3mlisten·[0;2m=·[0m127.0.0.1:27999";
        let theme = Theme::default();
        let width = display_width(EXPECTED);
        let mut source = segment(0, width, true);
        source.end_byte = LINE.len();
        let mut cursor = StyleCursor::new(&[]);
        let mut buffer = RenderBuffer::new(width + 2, 1, &theme.style);
        let width = buffer.width;

        render_source_segment(
            &mut buffer,
            &source,
            LINE,
            SourceSegmentGeometry {
                model: Default::default(),
                x: 0,
                y: 0,
                width,
                tab_width: &4.into(),
            },
            &mut cursor,
            &theme.style,
            &theme,
        );

        let rendered = rendered_rows(&buffer).pop().unwrap();
        assert_eq!(rendered.trim_end(), EXPECTED);
        assert!(buffer
            .cells
            .iter()
            .all(|cell| !cell.text.chars().any(char::is_control)));
    }

    #[test]
    fn mixed_source_ascii_runs_preserve_combining_keycap_and_style_boundaries() {
        let theme = Theme::default();
        let line = "prefix e\u{301} middle 1\u{fe0f}\u{20e3} 👩‍💻 tail";
        let middle = Style {
            bold: true,
            ..Style::default()
        };
        let tail = Style {
            italic: true,
            ..Style::default()
        };
        let middle_start = line.find("middle").unwrap();
        let tail_start = line.find("tail").unwrap();
        let spans = vec![
            HighlightSpan {
                start: middle_start,
                end: middle_start + "middle".len(),
                order: 0,
                priority: "middle".len(),
                style: middle.clone(),
            },
            HighlightSpan {
                start: tail_start,
                end: line.len(),
                order: 1,
                priority: "tail".len(),
                style: tail.clone(),
            },
        ];
        let mut cursor = StyleCursor::new(&spans);
        let mut source = segment(0, display_width(line), true);
        source.end_byte = line.len();
        let mut buffer = RenderBuffer::new(40, 1, &theme.style);

        render_source_segment(
            &mut buffer,
            &source,
            line,
            SourceSegmentGeometry {
                model: Default::default(),
                x: 0,
                y: 0,
                width: 40,
                tab_width: &4.into(),
            },
            &mut cursor,
            &theme.style,
            &theme,
        );

        assert_eq!(buffer.cells[7].text, "e\u{301}");
        assert!(buffer.cells[9..15].iter().all(|cell| cell.style == middle));
        assert_eq!(buffer.cells[16].text, "1\u{fe0f}\u{20e3}");
        assert_eq!(buffer.cells[19].text, "👩‍💻");
        assert!(buffer.cells[22..26].iter().all(|cell| cell.style == tail));
    }

    fn decoration(anchor: DecorationAnchor, text: &str) -> Decoration {
        Decoration {
            buffer_index: Some(0),
            anchor,
            line: 0,
            column: 0,
            text: text.to_string(),
            style: Style::default(),
            priority: 0,
            repeat_linebreak: false,
            only_whitespace: false,
        }
    }

    #[test]
    fn diagnostic_row_fits_available_display_width() {
        let diagnostic = diagnostic("wide 👋 diagnostic 世界 message");
        let diagnostics = vec![&diagnostic];
        let row = diagnostic_row(&diagnostics, 12).unwrap();

        assert_eq!(display_width(&row), 12);
        assert!(row.ends_with('…'));
    }

    #[test]
    fn diagnostic_row_handles_cramped_width() {
        let diagnostic = diagnostic("message");
        let diagnostics = vec![&diagnostic, &diagnostic, &diagnostic];
        let row = diagnostic_row(&diagnostics, 2).unwrap();

        assert_eq!(display_width(&row), 2);
    }

    #[test]
    fn wrapped_diagnostic_does_not_overwrite_indented_continuation() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("wrapped-diagnostic.rs");
        let line = format!("{}{}SOURCE_TAIL", " ".repeat(12), "x".repeat(50));
        let source = Buffer::new(
            Some(path.to_string_lossy().into_owned()),
            format!("{line}\nfollowing source\n"),
        );
        let mut editor = rendering_test_editor(source);
        editor.config.show_diagnostics = true;
        let uri = editor.current_buffer().uri().unwrap().unwrap();
        editor
            .diagnostics
            .insert(uri, vec![diagnostic("wrapped diagnostic")]);
        let mut buffer = RenderBuffer::new(60, 12, &Style::default());

        editor.render(&mut buffer).unwrap();

        let window = editor.window_manager.active_window().unwrap().clone();
        let layout = editor.layout_for_window(&window);
        let continuation = layout
            .rows
            .iter()
            .rev()
            .find(|segment| segment.line == 0)
            .unwrap();
        assert!(!continuation.first_segment);
        assert!(continuation.visual_offset > 5);
        let rows = rendered_rows(&buffer);
        let row = &rows[continuation.row];
        assert!(
            row.contains("SOURCE_TAIL"),
            "diagnostic overwrote source: {row}"
        );
        let source_end = row.find("SOURCE_TAIL").unwrap() + "SOURCE_TAIL".len();
        let diagnostic_start = row.find('■').expect("diagnostic should remain visible");
        assert!(
            diagnostic_start > source_end,
            "diagnostic overlaps source: {row}"
        );
    }

    #[test]
    fn wrapped_diagnostic_is_hidden_when_continuation_has_no_room() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("cramped-diagnostic.rs");
        let line = format!("{}{}SOURCE_TAIL", " ".repeat(12), "x".repeat(75));
        let source = Buffer::new(
            Some(path.to_string_lossy().into_owned()),
            format!("{line}\nfollowing source\n"),
        );
        let mut editor = rendering_test_editor(source);
        let uri = editor.current_buffer().uri().unwrap().unwrap();
        editor
            .diagnostics
            .insert(uri, vec![diagnostic("cramped diagnostic")]);
        let mut buffer = RenderBuffer::new(60, 12, &Style::default());

        editor.render(&mut buffer).unwrap();

        let window = editor.window_manager.active_window().unwrap().clone();
        let layout = editor.layout_for_window(&window);
        let continuation = layout
            .rows
            .iter()
            .rev()
            .find(|segment| segment.line == 0)
            .unwrap();
        assert!(!continuation.first_segment);
        let rows = rendered_rows(&buffer);
        let row = &rows[continuation.row];
        assert!(
            row.contains("SOURCE_TAIL"),
            "diagnostic overwrote source: {row}"
        );
        assert!(
            !row.contains('■'),
            "cramped diagnostic should be hidden: {row}"
        );
        assert!(rows.iter().any(|line| line.contains("following source")));
    }

    #[test]
    fn diagnostics_grouping_ignores_offscreen_lines() {
        let mut first_visible = diagnostic("first visible");
        first_visible.range.start.line = 4;
        let mut second_visible = diagnostic("second visible");
        second_visible.range.start.line = 4;
        let mut offscreen = diagnostic("offscreen");
        offscreen.range.start.line = 400;
        let diagnostics = vec![offscreen, first_visible, second_visible];

        let by_line = diagnostics_by_visible_line(&diagnostics, 3, 8);

        assert_eq!(by_line.len(), 1);
        assert_eq!(by_line[&4].len(), 2);
        assert_eq!(by_line[&4][0].message, "first visible");
        assert_eq!(by_line[&4][1].message, "second visible");
    }

    #[test]
    fn git_porcelain_changes_are_grouped_for_the_statusline() {
        let changes = git_changes_from_porcelain(
            " M src/editor.rs\nA  src/new.rs\nD  src/old.rs\n?? notes.txt\n",
        )
        .unwrap();

        assert_eq!(
            changes,
            StatuslineGitChanges {
                added: 2,
                modified: 1,
                deleted: 1,
            }
        );
        assert_eq!(git_changes_from_porcelain(""), None);
    }

    #[test]
    fn current_symbol_recognizes_common_declarations() {
        assert_eq!(
            statusline_symbol_from_declaration("pub async fn render_frame() {"),
            Some("render_frame".to_string())
        );
        assert_eq!(
            statusline_symbol_from_declaration("const fn capacity() -> usize {"),
            Some("capacity".to_string())
        );
        assert_eq!(
            statusline_symbol_from_declaration("const openPanel = () => {}"),
            Some("openPanel".to_string())
        );
        assert_eq!(
            statusline_symbol_from_declaration("## Configuration"),
            Some("Configuration".to_string())
        );
    }

    #[test]
    fn file_sizes_use_compact_binary_units() {
        assert_eq!(statusline_file_size(42), "42 B");
        assert_eq!(statusline_file_size(1536), "1.5 KB");
        assert_eq!(statusline_file_size(2 * 1024 * 1024), "2.0 MB");
    }

    #[test]
    fn edited_window_rows_commit_a_single_complete_frame() {
        let source = Buffer::new(None, "hello\nworld\n".to_string());
        let mut editor = rendering_test_editor(source);
        let mut buffer = RenderBuffer::new(60, 12, &Style::default());

        editor.render(&mut buffer).unwrap();
        let previous_generation = editor.render_generation;

        editor.render_edited_window_rows(&mut buffer).unwrap();

        assert_eq!(
            editor.render_generation,
            previous_generation.wrapping_add(1),
            "edited rows must commit a final frame instead of forcing a second viewport render"
        );
        assert_eq!(
            editor.previous_render_buffer.as_ref().unwrap().cells,
            buffer.cells,
            "the committed frame must match the visible render buffer"
        );
        assert_eq!(
            editor.last_rendered_cursor_position,
            editor.render_cursor_position(),
            "the committed frame must update the rendered cursor"
        );
    }

    #[test]
    fn reopening_a_shorter_commit_buffer_does_not_reuse_stale_layout_bytes() {
        let name = "[Git Commit].gitcommit";
        let mut editor = rendering_test_editor(Buffer::new(Some(name.to_string()), "x".repeat(61)));
        let mut buffer = RenderBuffer::new(60, 12, &Style::default());

        editor.render(&mut buffer).unwrap();
        editor.buffer_manager[0] = Buffer::new(Some(name.to_string()), "y".repeat(60));

        editor.render(&mut buffer).unwrap();

        assert!(rendered_rows(&buffer)
            .iter()
            .any(|row| row.contains("yyyy")));
    }

    #[test]
    fn edited_window_rows_preserve_completion_dialog() {
        let source = Buffer::new(None, "hello\nworld\n".to_string());
        let mut editor = rendering_test_editor(source);
        let mut completion = CompletionUI::new();
        let item = serde_json::from_value(serde_json::json!({ "label": "alpha" })).unwrap();
        completion.show(vec![item], 0, 0);
        editor.current_dialog = Some(Box::new(completion));
        let mut buffer = RenderBuffer::new(60, 12, &Style::default());

        editor.render(&mut buffer).unwrap();
        let full_renders = editor.full_render_count;
        assert!(rendered_rows(&buffer)
            .iter()
            .any(|row| row.contains("alpha")));

        editor.render_edited_window_rows(&mut buffer).unwrap();

        assert_eq!(
            editor.full_render_count, full_renders,
            "passthrough completion must reuse editor surfaces rather than repaint every surface"
        );
        assert!(
            rendered_rows(&buffer)
                .iter()
                .any(|row| row.contains("alpha")),
            "edited window rows must repaint the active completion dialog"
        );
    }

    #[test]
    fn edited_window_rows_preserve_signature_help_without_full_repaint() {
        let source = Buffer::new(None, "outer(value)\nsecond line\n".to_string());
        let mut editor = rendering_test_editor(source);
        editor.mode = crate::editor::Mode::Insert;
        editor.window_mut().cx = "outer(".len();
        editor.signature_help.show_for_test(
            serde_json::from_value(serde_json::json!({
                "signatures": [{
                    "label": "outer(value: usize)",
                    "parameters": [{ "label": "value: usize" }]
                }]
            }))
            .unwrap(),
        );
        editor
            .overlay_manager
            .create_overlay(
                "progress".to_string(),
                crate::plugin::OverlayConfig {
                    align: crate::plugin::OverlayAlignment::Bottom,
                    ..crate::plugin::OverlayConfig::default()
                },
            )
            .update_content(vec![("indexing workspace".to_string(), Style::default())]);
        let mut buffer = RenderBuffer::new(60, 12, &Style::default());
        editor.render(&mut buffer).unwrap();
        let full_renders = editor.full_render_count;
        assert!(rendered_rows(&buffer)
            .iter()
            .any(|row| row.contains("outer(value: usize)")));
        assert!(rendered_rows(&buffer)
            .iter()
            .any(|row| row.contains("indexing workspace")));

        editor.render_edited_window_rows(&mut buffer).unwrap();

        assert_eq!(editor.full_render_count, full_renders);
        assert!(rendered_rows(&buffer)
            .iter()
            .any(|row| row.contains("outer(value: usize)")));
        assert!(rendered_rows(&buffer)
            .iter()
            .any(|row| row.contains("indexing workspace")));
    }

    #[test]
    fn edited_window_rows_keep_full_repaint_for_overlays_over_docked_panes() {
        let source = Buffer::new(None, "hello\nworld\n".to_string());
        let mut editor = rendering_test_editor(source);
        editor.panel_manager.create_panel(
            "files".to_string(),
            crate::plugin::PanelConfig {
                width: 12,
                ..crate::plugin::PanelConfig::default()
            },
        );
        editor
            .overlay_manager
            .create_overlay(
                "progress".to_string(),
                crate::plugin::OverlayConfig::default(),
            )
            .update_content(vec![("indexing workspace".to_string(), Style::default())]);
        let mut buffer = RenderBuffer::new(60, 12, &Style::default());
        editor.render(&mut buffer).unwrap();
        let full_renders = editor.full_render_count;

        editor.render_edited_window_rows(&mut buffer).unwrap();

        assert_eq!(editor.full_render_count, full_renders + 1);
        assert!(rendered_rows(&buffer)
            .iter()
            .any(|row| row.contains("indexing workspace")));
    }

    #[test]
    fn edited_window_rows_keep_full_repaint_for_completion_over_docked_panes() {
        let source = Buffer::new(None, "hello\nworld\n".to_string());
        let mut editor = rendering_test_editor(source);
        editor.panel_manager.create_panel(
            "files".to_string(),
            crate::plugin::PanelConfig {
                width: 12,
                ..crate::plugin::PanelConfig::default()
            },
        );
        let mut completion = CompletionUI::new();
        let item = serde_json::from_value(serde_json::json!({ "label": "alpha" })).unwrap();
        completion.show(vec![item], 0, 0);
        editor.current_dialog = Some(Box::new(completion));
        let mut buffer = RenderBuffer::new(60, 12, &Style::default());

        editor.render(&mut buffer).unwrap();
        let full_renders = editor.full_render_count;

        editor.render_edited_window_rows(&mut buffer).unwrap();

        assert_eq!(
            editor.full_render_count,
            full_renders + 1,
            "completion that can overlap preserved panes must repaint every surface"
        );
    }

    #[test]
    fn edited_window_rows_preserve_all_visible_diagnostics() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("diagnostics.rs");
        let source = Buffer::new(
            Some(path.to_string_lossy().into_owned()),
            "first\nsecond\nthird\n".to_string(),
        );
        let mut editor = rendering_test_editor(source);
        editor.config.show_diagnostics = true;
        let uri = editor.current_buffer().uri().unwrap().unwrap();
        let first = diagnostic("first visible diagnostic");
        let mut second = diagnostic("second visible diagnostic");
        second.range.start.line = 1;
        second.range.end.line = 1;
        editor.diagnostics.insert(uri, vec![first, second]);
        let mut buffer = RenderBuffer::new(60, 12, &Style::default());

        editor.render(&mut buffer).unwrap();
        let rows = rendered_rows(&buffer);
        assert!(rows
            .iter()
            .any(|row| row.contains("first visible diagnostic")));
        assert!(rows
            .iter()
            .any(|row| row.contains("second visible diagnostic")));

        editor.render_edited_window_rows(&mut buffer).unwrap();

        let rows = rendered_rows(&buffer);
        assert!(
            rows.iter()
                .any(|row| row.contains("first visible diagnostic")),
            "edited window rows must repaint the first visible diagnostic"
        );
        assert!(
            rows.iter()
                .any(|row| row.contains("second visible diagnostic")),
            "edited window rows must repaint diagnostics beyond the cursor line"
        );
    }

    #[test]
    fn statusline_file_name_omits_dot_slash_prefix() {
        assert_eq!(
            statusline_file_name("./src/color.rs", Path::new("workspace")),
            "src/color.rs"
        );
    }

    #[test]
    fn statusline_file_name_omits_current_folder_prefix() {
        let current_folder = Path::new("workspace");
        let file = current_folder.join("src").join("color.rs");

        assert_eq!(
            statusline_file_name(&file.to_string_lossy(), current_folder),
            Path::new("src")
                .join("color.rs")
                .to_string_lossy()
                .into_owned()
        );
    }

    #[test]
    fn statusline_file_name_preserves_paths_outside_current_folder() {
        let current_folder = Path::new("workspace");
        let outside = Path::new("workspace-other").join("src").join("color.rs");

        assert_eq!(
            statusline_file_name(&outside.to_string_lossy(), current_folder),
            outside.to_string_lossy()
        );
        assert_eq!(
            statusline_file_name("[No Name]", current_folder),
            "[No Name]"
        );
    }

    #[test]
    fn statusline_file_paths_elide_from_the_left() {
        let segment = StatuslineSegment {
            text: " src/deeply/nested/app_server_session.rs ".to_string(),
            style: Style::default(),
            accents: Vec::new(),
            truncation_side: TruncationSide::Left,
        };

        let truncated = truncate_statusline_segment(&segment, 18);

        assert_eq!(display_width(&truncated), 18);
        assert!(truncated.starts_with('…'));
        assert!(truncated.ends_with("session.rs "));
    }

    #[test]
    fn rendered_statusline_uses_a_current_folder_relative_filename() {
        const WIDTH: usize = 100;
        const HEIGHT: usize = 5;

        let current_folder = get_workspace_path();
        let relative = Path::new("src").join("editor").join("rendering.rs");
        let source = Buffer::new(
            Some(
                current_folder
                    .join(&relative)
                    .to_string_lossy()
                    .into_owned(),
            ),
            String::new(),
        );
        let mut config = Config::default();
        config.statusline.left = vec![StatuslineSection::Filename];
        config.statusline.right.clear();
        let lsp = Box::new(LspManager::new(config.lsp.clone()));
        let mut editor =
            Editor::with_size(lsp, WIDTH, HEIGHT, config, Theme::default(), vec![source]).unwrap();

        let row = editor.test_statusline_row();

        assert!(row.contains(&relative.to_string_lossy().into_owned()));
        assert!(!row.contains(&current_folder.to_string_lossy().into_owned()));
    }

    #[test]
    fn rendered_statusline_marks_external_conflicts_with_the_warning_color() {
        const WIDTH: usize = 80;
        const HEIGHT: usize = 5;

        let mut source = Buffer::new(Some("document.rs".to_string()), "before\n".to_string());
        source.set_external_file_change(Some(ExternalFileChange::Modified));
        let mut config = Config::default();
        config.statusline.left = vec![StatuslineSection::Filename, StatuslineSection::Modified];
        config.statusline.right.clear();
        let mut theme = Theme::default();
        let warning = Color::Rgb {
            r: 242,
            g: 181,
            b: 75,
        };
        theme
            .colors
            .insert("editorWarning.foreground".to_string(), warning);
        let lsp = Box::new(LspManager::new(config.lsp.clone()));
        let mut editor =
            Editor::with_size(lsp, WIDTH, HEIGHT, config, theme, vec![source]).unwrap();

        let frame = rendered_statusline(&mut editor, WIDTH, HEIGHT);
        let row = editor.test_statusline_row();

        assert!(row.contains("[CONFLICT]"));
        assert!(row.contains("conflict"));
        assert_eq!(statusline_cell(&frame, HEIGHT, "[").style.fg, Some(warning));
    }

    #[test]
    fn rendered_statusline_marks_clean_deleted_files() {
        let mut source = Buffer::new(Some("document.rs".to_string()), "before\n".to_string());
        source.set_external_file_change(Some(ExternalFileChange::Deleted));
        let mut config = Config::default();
        config.statusline.left = vec![StatuslineSection::Filename, StatuslineSection::Modified];
        config.statusline.right.clear();
        let lsp = Box::new(LspManager::new(config.lsp.clone()));
        let mut editor =
            Editor::with_size(lsp, 80, 5, config, Theme::default(), vec![source]).unwrap();

        let row = editor.test_statusline_row();

        assert!(row.contains("[DELETED]"));
        assert!(row.contains("deleted on disk"));
    }

    #[test]
    fn rendered_statusline_preserves_the_end_of_a_long_filename() {
        const WIDTH: usize = 20;
        const HEIGHT: usize = 5;

        let source = Buffer::new(
            Some("src/deeply/nested/app_server_session.rs".to_string()),
            String::new(),
        );
        let mut config = Config::default();
        config.statusline.left = vec![StatuslineSection::Filename];
        config.statusline.right.clear();
        let lsp = Box::new(LspManager::new(config.lsp.clone()));
        let mut editor =
            Editor::with_size(lsp, WIDTH, HEIGHT, config, Theme::default(), vec![source]).unwrap();

        let row = editor.test_statusline_row();

        assert_eq!(display_width(&row), WIDTH);
        assert!(row.starts_with('…'));
        assert!(row.ends_with("session.rs "));
    }

    #[test]
    fn configurable_statusline_sections_render_in_the_requested_sides() {
        let mut config = Config::default();
        config.statusline.left = vec![StatuslineSection::Syntax, StatuslineSection::Mode];
        config.statusline.right = vec![StatuslineSection::Position, StatuslineSection::Filename];
        config.statusline.icons.style = PickerIconStyle::Ascii;
        let lsp = Box::new(LspManager::new(config.lsp.clone()));
        let source = Buffer::new(
            Some("config.toml".to_string()),
            "theme = 'red'\n".to_string(),
        );
        let mut editor =
            Editor::with_size(lsp, 60, 12, config, Theme::default(), vec![source]).unwrap();
        let row = editor.test_statusline_row();

        let syntax = row.find("T toml").expect("syntax belongs on the left");
        let mode = row.find("NORMAL").expect("mode belongs after syntax");
        let filename = row
            .find("config.toml")
            .expect("filename belongs on the right");
        let position = row.rfind("1:1").expect("position belongs at the edge");
        assert!(syntax < mode);
        assert!(mode < filename);
        assert!(filename < position);
    }

    #[test]
    fn contextual_statusline_color_is_between_base_and_prominent_bands() {
        let base = Style {
            fg: Some(Color::Rgb {
                r: 220,
                g: 220,
                b: 220,
            }),
            bg: Some(Color::Rgb {
                r: 20,
                g: 30,
                b: 40,
            }),
            ..Style::default()
        };
        let prominent = Style {
            fg: Some(Color::Rgb { r: 0, g: 0, b: 0 }),
            bg: Some(Color::Rgb {
                r: 80,
                g: 180,
                b: 220,
            }),
            ..Style::default()
        };

        let mut theme = Theme::default();
        theme.statusline_style.inner_style = base.clone();
        theme.statusline_style.outer_style = prominent.clone();
        let contextual = statusline_slot_style(&theme, 1);

        assert_ne!(contextual.bg, base.bg);
        assert_ne!(contextual.bg, prominent.bg);
        assert!(contextual.bold);
    }

    #[test]
    fn statusline_colors_are_assigned_by_edge_position() {
        let mut theme = Theme::default();
        theme.statusline_style.inner_style = Style {
            fg: Some(Color::Rgb {
                r: 220,
                g: 220,
                b: 220,
            }),
            bg: Some(Color::Rgb {
                r: 20,
                g: 30,
                b: 40,
            }),
            ..Style::default()
        };
        theme.statusline_style.outer_style = Style {
            fg: Some(Color::Rgb { r: 0, g: 0, b: 0 }),
            bg: Some(Color::Rgb {
                r: 80,
                g: 180,
                b: 220,
            }),
            ..Style::default()
        };

        let edge = statusline_slot_style(&theme, 0);
        let second = statusline_slot_style(&theme, 1);
        let third = statusline_slot_style(&theme, 2);
        let fourth = statusline_slot_style(&theme, 3);

        assert_eq!(edge, theme.statusline_style.outer_style);
        assert_ne!(second.bg, edge.bg);
        assert_ne!(second.bg, third.bg);
        assert_eq!(third, theme.statusline_style.inner_style);
        assert_eq!(fourth, theme.statusline_style.inner_style);
    }

    #[test]
    fn statusline_diagnostics_hide_empty_severities_and_color_visible_markers() {
        let theme = statusline_test_theme();

        let (text, accents) =
            statusline_diagnostics_label(1, 2, PickerIconStyle::NerdFont, true, &theme)
                .expect("nonzero diagnostics should render");
        assert_eq!(text, "  1   2 ");
        assert_eq!(accents.len(), 2);
        assert_eq!(accents[0].text, "");
        assert_eq!(accents[1].text, "");

        let (errors_only, accents) =
            statusline_diagnostics_label(3, 0, PickerIconStyle::Unicode, true, &theme)
                .expect("errors should render without an empty warning badge");
        assert_eq!(errors_only, " ● 3 ");
        assert_eq!(accents.len(), 1);

        let (warnings_only, accents) =
            statusline_diagnostics_label(0, 4, PickerIconStyle::Ascii, false, &theme)
                .expect("warnings should render without an empty error badge");
        assert_eq!(warnings_only, " W4 ");
        assert!(accents.is_empty());

        let (icon_free, accents) =
            statusline_diagnostics_label(2, 1, PickerIconStyle::None, true, &theme)
                .expect("icon-free diagnostics should retain portable labels");
        assert_eq!(icon_free, " E2 W1 ");
        assert!(accents.is_empty());

        assert!(
            statusline_diagnostics_label(0, 0, PickerIconStyle::NerdFont, true, &theme).is_none()
        );
    }

    #[test]
    fn statusline_diagnostic_accents_respect_segment_truncation() {
        let theme = statusline_test_theme();
        let (text, accents) =
            statusline_diagnostics_label(1, 2, PickerIconStyle::NerdFont, true, &theme).unwrap();
        let segment = StatuslineSegment {
            text: text.clone(),
            style: statusline_slot_style(&theme, 1),
            accents,
            truncation_side: TruncationSide::Right,
        };
        let truncated = truncate_display_width(&text, 5);
        let mut buffer = RenderBuffer::new(5, 1, &Style::default());

        draw_statusline_segment(&mut buffer, 0, 0, &truncated, 5, &segment);

        assert!(buffer.cells.iter().any(|cell| cell.text == ""));
        assert!(buffer.cells.iter().all(|cell| cell.text != ""));
    }

    #[test]
    fn hidden_left_statusline_sections_preserve_configured_slot_styles() {
        const WIDTH: usize = 80;
        const HEIGHT: usize = 12;

        let mut config = Config::default();
        config.statusline.left = vec![
            StatuslineSection::Mode,
            StatuslineSection::Diagnostics,
            StatuslineSection::Filename,
        ];
        config.statusline.right.clear();
        let theme = statusline_test_theme();
        let lsp = Box::new(LspManager::new(config.lsp.clone()));
        let source = Buffer::new(Some("zeta.py".to_string()), "value = 1\n".to_string());
        let mut editor =
            Editor::with_size(lsp, WIDTH, HEIGHT, config, theme.clone(), vec![source]).unwrap();
        editor.config.show_diagnostics = true;
        let uri = editor.current_buffer().uri().unwrap().unwrap();

        let clean = rendered_statusline(&mut editor, WIDTH, HEIGHT);
        assert_eq!(
            statusline_cell(&clean, HEIGHT, "z").style,
            statusline_slot_style(&theme, 2),
            "filename should keep its configured style when diagnostics are absent"
        );

        editor.diagnostics.insert(
            uri,
            vec![
                diagnostic_with_severity("error", DiagnosticSeverity::Error),
                diagnostic_with_severity("warning", DiagnosticSeverity::Warning),
            ],
        );
        let diagnosed = rendered_statusline(&mut editor, WIDTH, HEIGHT);
        assert_eq!(
            statusline_cell(&diagnosed, HEIGHT, "z").style,
            statusline_slot_style(&theme, 2),
            "filename should keep its configured style when diagnostics are present"
        );

        let diagnostic_style = statusline_slot_style(&theme, 1);
        let diagnostic_background = diagnostic_style.bg.unwrap();
        let expected_error = ensure_minimum_contrast(
            theme.colors["editorError.foreground"],
            diagnostic_background,
            3.0,
        );
        let expected_warning = ensure_minimum_contrast(
            theme.colors["editorWarning.foreground"],
            diagnostic_background,
            3.0,
        );
        assert_eq!(
            statusline_cell(&diagnosed, HEIGHT, "").style.fg,
            Some(expected_error)
        );
        assert_eq!(
            statusline_cell(&diagnosed, HEIGHT, "").style.fg,
            Some(expected_warning)
        );

        editor.diagnostics.clear();
        let mut cleared = diagnosed;
        editor.draw_statusline(&mut cleared);
        assert_eq!(cleared.cells, clean.cells);
    }

    #[test]
    fn hidden_right_statusline_sections_preserve_configured_slot_styles() {
        const WIDTH: usize = 80;
        const HEIGHT: usize = 12;

        let mut config = Config::default();
        config.statusline.left.clear();
        config.statusline.right = vec![
            StatuslineSection::Position,
            StatuslineSection::Diagnostics,
            StatuslineSection::Filename,
        ];
        let theme = statusline_test_theme();
        let lsp = Box::new(LspManager::new(config.lsp.clone()));
        let source = Buffer::new(Some("zeta.py".to_string()), "value = 1\n".to_string());
        let mut editor =
            Editor::with_size(lsp, WIDTH, HEIGHT, config, theme.clone(), vec![source]).unwrap();
        editor.config.show_diagnostics = true;
        let uri = editor.current_buffer().uri().unwrap().unwrap();

        let clean = rendered_statusline(&mut editor, WIDTH, HEIGHT);
        assert_eq!(
            statusline_cell(&clean, HEIGHT, "z").style,
            statusline_slot_style(&theme, 2)
        );

        editor.diagnostics.insert(
            uri,
            vec![diagnostic_with_severity(
                "warning",
                DiagnosticSeverity::Warning,
            )],
        );
        let diagnosed = rendered_statusline(&mut editor, WIDTH, HEIGHT);
        assert_eq!(
            statusline_cell(&diagnosed, HEIGHT, "z").style,
            statusline_slot_style(&theme, 2)
        );

        editor.diagnostics.clear();
        let mut cleared = diagnosed;
        editor.draw_statusline(&mut cleared);
        assert_eq!(cleared.cells, clean.cells);
    }

    #[test]
    fn hidden_git_statusline_sections_leave_no_color_band_or_separator() {
        const WIDTH: usize = 80;
        const HEIGHT: usize = 5;

        let directory = tempfile::tempdir().unwrap();
        let directory = directory.path().canonicalize().unwrap();
        let filename = directory.join("zeta.md").to_string_lossy().into_owned();
        let mut theme = statusline_test_theme();
        theme.statusline_style.outer_chars = [' ', '>', '<', ' '];

        for right in [false, true] {
            let mut config = Config::default();
            config.statusline.left.clear();
            config.statusline.right.clear();
            let sections = vec![
                StatuslineSection::Mode,
                StatuslineSection::Diagnostics,
                StatuslineSection::GitBranch,
                StatuslineSection::Filename,
            ];
            if right {
                config.statusline.right = sections;
            } else {
                config.statusline.left = sections;
            }
            let lsp = Box::new(LspManager::new(config.lsp.clone()));
            let source = Buffer::new(Some(filename.clone()), String::new());
            let mut editor =
                Editor::with_size(lsp, WIDTH, HEIGHT, config, theme.clone(), vec![source]).unwrap();
            editor.statusline_git_cache.working_directory = directory.clone();

            let frame = rendered_statusline(&mut editor, WIDTH, HEIGHT);
            assert!(editor.statusline_git_cache.branch.is_none());
            assert_eq!(
                statusline_cell(&frame, HEIGHT, "z").style,
                theme.statusline_style.inner_style
            );
            let separator = statusline_cell(&frame, HEIGHT, if right { "<" } else { ">" });
            assert_eq!(separator.style.fg, theme.statusline_style.outer_style.bg);
            assert_eq!(separator.style.bg, theme.statusline_style.inner_style.bg);
            assert_eq!(
                editor.test_statusline_row().trim(),
                if right {
                    "zeta.md < NORMAL"
                } else {
                    "NORMAL > zeta.md"
                }
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_slow_git_status_does_not_hold_up_the_screen() {
        const WIDTH: usize = 80;
        const HEIGHT: usize = 5;

        let directory = tempfile::tempdir().unwrap();
        let directory = directory.path().canonicalize().unwrap();
        let hook = directory.join(".git/slow");
        for args in [
            vec!["init", "-q"],
            vec!["config", "core.fsmonitor", hook.to_str().unwrap()],
        ] {
            assert!(Command::new("git")
                .arg("-C")
                .arg(&directory)
                .args(args)
                .status()
                .unwrap()
                .success());
        }
        // Git says that it runs, and waits until it's released. It gives up after a
        // while, because nobody could release it if the editor waited for it.
        let running = directory.join(".git/running");
        let release = directory.join(".git/release");
        let script = format!(
            "#!/bin/sh\n: > '{}'\nfor i in $(seq 200); do test -e '{}' && break; sleep 0.1; done\nexit 1\n",
            running.display(),
            release.display()
        );
        crate::test_program::write_program(&hook, script);
        let filename = directory.join("new.md");
        fs::write(&filename, "new").unwrap();

        let mut config = Config::default();
        config.lsp.servers.clear();
        config.statusline.left = vec![StatuslineSection::GitChanges];
        config.statusline.right.clear();
        let mut editor = Editor::with_size(
            Box::new(LspManager::new(config.lsp.clone())),
            WIDTH,
            HEIGHT,
            config,
            statusline_test_theme(),
            vec![Buffer::new(
                Some(filename.to_string_lossy().into_owned()),
                "new".to_string(),
            )],
        )
        .unwrap();
        editor.test_disable_terminal_output();

        let started = Instant::now();
        rendered_statusline(&mut editor, WIDTH, HEIGHT);
        while !running.exists() {
            assert!(started.elapsed() < Duration::from_secs(30), "no Git");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let row = editor.test_statusline_row();
        assert!(
            !editor.poll_statusline_git_changes() && !row.contains("+1"),
            "the screen waited for Git"
        );
        fs::write(&release, "").unwrap();

        let mut frame = RenderBuffer::new(WIDTH, HEIGHT, &Style::default());
        let mut runtime = crate::plugin::Runtime::new();
        while !editor.test_statusline_row().contains("+1") {
            assert!(started.elapsed() < Duration::from_secs(60), "no changes");
            tokio::time::sleep(Duration::from_millis(20)).await;
            editor
                .service_background(&mut frame, &mut runtime)
                .await
                .unwrap();
        }
    }

    #[test]
    fn git_branch_reads_regular_and_worktree_head_files() {
        let repository = tempfile::tempdir().unwrap();
        fs::create_dir(repository.path().join(".git")).unwrap();
        fs::write(
            repository.path().join(".git/HEAD"),
            "ref: refs/heads/feature/statusline\n",
        )
        .unwrap();
        let nested = repository.path().join("src/editor");
        fs::create_dir_all(&nested).unwrap();

        assert_eq!(
            git_branch_from_head(&nested).as_deref(),
            Some("feature/statusline")
        );

        let worktree = tempfile::tempdir().unwrap();
        let git_dir = tempfile::tempdir().unwrap();
        fs::write(
            worktree.path().join(".git"),
            format!("gitdir: {}\n", git_dir.path().display()),
        )
        .unwrap();
        fs::write(git_dir.path().join("HEAD"), "0123456789abcdef\n").unwrap();

        assert_eq!(
            git_branch_from_head(worktree.path()).as_deref(),
            Some("01234567")
        );

        // The same place, written like a share.
        #[cfg(unix)]
        {
            let elsewhere = tempfile::tempdir().unwrap();
            let pointer = format!("gitdir: /{}\n", git_dir.path().display());
            fs::write(elsewhere.path().join(".git"), pointer).unwrap();
            assert_eq!(git_branch_from_head(elsewhere.path()), None);
            assert_eq!(git_repository_root(elsewhere.path()), None);

            // The same with links.
            let folder = elsewhere.path().canonicalize().unwrap();
            let head = format!("{}/HEAD", git_dir.path().display());
            fs::remove_file(folder.join(".git")).unwrap();
            fs::create_dir(folder.join(".git")).unwrap();
            for (slash, branch) in [("", Some("01234567")), ("/", None)] {
                std::os::unix::fs::symlink(format!("{slash}{head}"), folder.join(".git/HEAD"))
                    .unwrap();
                assert_eq!(git_branch_from_head(&folder).as_deref(), branch);
                fs::remove_file(folder.join(".git/HEAD")).unwrap();
            }
        }

        let linked_source = worktree.path().join("src/main.rs");
        fs::create_dir_all(linked_source.parent().unwrap()).unwrap();
        fs::write(&linked_source, "fn main() {}\n").unwrap();
        let linked_source = linked_source.to_string_lossy().into_owned();
        let mut editor = rendering_test_editor(Buffer::new(
            Some(linked_source.clone()),
            "fn main() {}\n".into(),
        ));
        let discovered = editor
            .benchmark_git_repository_discovery(&linked_source)
            .unwrap();

        assert_eq!(discovered.0, worktree.path().canonicalize().unwrap());
        assert_eq!(discovered.1, "01234567");
    }

    #[test]
    fn git_repository_refresh_detects_new_nested_repositories() {
        let directory = tempfile::tempdir().unwrap();
        fs::create_dir(directory.path().join(".git")).unwrap();
        fs::write(
            directory.path().join(".git/HEAD"),
            "ref: refs/heads/outer\n",
        )
        .unwrap();
        let nested = directory.path().join("packages/inner");
        let source = nested.join("src/main.rs");
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::write(&source, "fn main() {}\n").unwrap();
        let source = source.to_string_lossy().into_owned();
        let mut editor =
            rendering_test_editor(Buffer::new(Some(source.clone()), "fn main() {}\n".into()));

        let outer = editor.benchmark_git_repository_discovery(&source).unwrap();
        assert_eq!(outer.0, directory.path().canonicalize().unwrap());
        assert_eq!(outer.1, "outer");

        fs::create_dir(nested.join(".git")).unwrap();
        fs::write(nested.join(".git/HEAD"), "ref: refs/heads/inner\n").unwrap();
        let inner = editor.benchmark_git_repository_discovery(&source).unwrap();

        assert_eq!(inner.0, nested.canonicalize().unwrap());
        assert_eq!(inner.1, "inner");
    }

    #[cfg(unix)]
    #[test]
    fn git_repository_refresh_invalidates_retargeted_directory_symlinks() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().unwrap();
        let first = directory.path().join("first");
        let second = directory.path().join("second");
        for (repository, branch) in [(&first, "first"), (&second, "second")] {
            fs::create_dir_all(repository.join(".git")).unwrap();
            fs::create_dir_all(repository.join("src")).unwrap();
            fs::write(
                repository.join(".git/HEAD"),
                format!("ref: refs/heads/{branch}\n"),
            )
            .unwrap();
            fs::write(repository.join("src/main.rs"), "fn main() {}\n").unwrap();
        }
        let alias = directory.path().join("active");
        symlink(&first, &alias).unwrap();
        let source = alias.join("src/main.rs").to_string_lossy().into_owned();
        let mut editor =
            rendering_test_editor(Buffer::new(Some(source.clone()), "fn main() {}\n".into()));

        let initial = editor.benchmark_git_repository_discovery(&source).unwrap();
        assert_eq!(initial.0, first.canonicalize().unwrap());
        assert_eq!(initial.1, "first");

        fs::remove_file(&alias).unwrap();
        symlink(&second, &alias).unwrap();
        let updated = editor.benchmark_git_repository_discovery(&source).unwrap();

        assert_eq!(updated.0, second.canonicalize().unwrap());
        assert_eq!(updated.1, "second");
    }

    #[cfg(unix)]
    #[test]
    fn git_repository_refresh_invalidates_renamed_physical_directories() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().unwrap();
        let repository = directory.path().join("original");
        fs::create_dir_all(repository.join(".git")).unwrap();
        fs::create_dir_all(repository.join("src")).unwrap();
        fs::write(repository.join(".git/HEAD"), "ref: refs/heads/moving\n").unwrap();
        fs::write(repository.join("src/main.rs"), "fn main() {}\n").unwrap();
        let alias = directory.path().join("active");
        symlink(&repository, &alias).unwrap();
        let source = alias.join("src/main.rs").to_string_lossy().into_owned();
        let mut editor =
            rendering_test_editor(Buffer::new(Some(source.clone()), "fn main() {}\n".into()));
        let initial = editor.benchmark_git_repository_discovery(&source).unwrap();
        assert_eq!(initial.0, repository.canonicalize().unwrap());

        let renamed = directory.path().join("renamed");
        fs::rename(&repository, &renamed).unwrap();
        fs::remove_file(&alias).unwrap();
        symlink(&renamed, &alias).unwrap();
        let updated = editor.benchmark_git_repository_discovery(&source).unwrap();

        assert_eq!(updated.0, renamed.canonicalize().unwrap());
        assert_eq!(updated.1, "moving");
    }

    #[test]
    fn long_git_branch_keeps_hierarchy_and_identity_compact() {
        assert_eq!(
            compact_git_branch("feature/frontend/configurable-statusline-with-icons"),
            "f/f/configurable-statusl…"
        );
    }

    #[test]
    fn statusline_preserves_the_edge_position_on_a_narrow_terminal() {
        let mut config = Config::default();
        config.statusline.left = vec![StatuslineSection::Mode, StatuslineSection::Filename];
        config.statusline.right = vec![StatuslineSection::Position, StatuslineSection::Syntax];
        let lsp = Box::new(LspManager::new(config.lsp.clone()));
        let source = Buffer::new(
            Some("config.toml".to_string()),
            "value = true\n".to_string(),
        );
        let mut editor =
            Editor::with_size(lsp, 8, 5, config, Theme::default(), vec![source]).unwrap();

        let row = editor.test_statusline_row();

        assert_eq!(display_width(&row), 8);
        assert!(row.ends_with(" 1:1 "), "{row:?}");
    }

    #[test]
    fn eol_decoration_renders_only_on_final_segment() {
        let decoration = decoration(DecorationAnchor::Eol, " => PathBuf");

        assert_eq!(
            decoration_local_x(&decoration, &segment(0, 8, true), 16, false, 20),
            None
        );
        assert_eq!(
            decoration_local_x(&decoration, &segment(8, 16, false), 16, false, 20),
            Some(8)
        );
    }

    #[test]
    fn right_aligned_decoration_uses_display_width() {
        let decoration = decoration(DecorationAnchor::RightAlign, "=> 👋");

        assert_eq!(
            decoration_local_x(&decoration, &segment(0, 8, true), 8, false, 12),
            Some(7)
        );
    }

    #[test]
    fn search_highlight_skips_common_matches_on_an_oversized_wrapped_line() {
        let config = Config::default();
        let lsp = Box::new(LspManager::new(config.lsp.clone()));
        let contents = format!("{}\n", "x".repeat(MAX_HIGHLIGHT_SLICE_BYTES + 1));
        let source = Buffer::new(Some("large.txt".to_string()), contents);
        let mut editor =
            Editor::with_size(lsp, 80, 24, config, Theme::default(), vec![source]).unwrap();
        editor.search_term = "x".to_string();
        let window = editor.window_manager.active_window().unwrap().clone();
        let mut buffer = RenderBuffer::new(80, 24, &Style::default());

        editor
            .render_search_highlights_in_window(&mut buffer, &window)
            .unwrap();

        assert!(editor.search_match_cache.is_none());
    }

    #[test]
    fn search_highlight_ranges_preserve_tabs_controls_unicode_and_wrapping() {
        let config = Config::default();
        let lsp = Box::new(LspManager::new(config.lsp.clone()));
        let source = Buffer::new(
            None,
            "x\u{0007}alpha\n\talpha\n👋 alpha\nabcdefghijklalpha\n".to_string(),
        );
        let mut editor =
            Editor::with_size(lsp, 18, 12, config, Theme::default(), vec![source]).unwrap();
        let highlight = Color::Rgb {
            r: 91,
            g: 122,
            b: 153,
        };
        editor.theme.find_match_style = Some(Style {
            bg: Some(highlight),
            ..Style::default()
        });
        editor.search_term = "alpha".to_string();
        let window = editor.window_manager.active_window().unwrap().clone();
        let tab_width = editor.tab_stops_for_buffer_index(window.buffer_index);
        let expected: HashSet<_> = (0..4)
            .flat_map(|line_index| {
                let line = editor.current_buffer().get(line_index).unwrap();
                let start = line.find("alpha").unwrap();
                let start_col =
                    crate::unicode_utils::display_width_with_tabs(&line[..start], tab_width);
                editor.display_col_range_points_in_window(
                    &window,
                    line_index,
                    start_col,
                    start_col + "alpha".len(),
                )
            })
            .map(|point| (point.x, point.y))
            .collect();
        assert!(!expected.is_empty());

        let mut buffer = RenderBuffer::new(18, 12, &Style::default());
        editor
            .render_search_highlights_in_window(&mut buffer, &window)
            .unwrap();

        let actual: HashSet<_> = buffer
            .cells
            .iter()
            .enumerate()
            .filter(|(_, cell)| cell.style.bg == Some(highlight))
            .map(|(index, _)| (index % buffer.width, index / buffer.width))
            .collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn window_zoom_partial_frames_do_not_repaint_hidden_windows() {
        let config = Config::default();
        let lsp = Box::new(LspManager::new(config.lsp.clone()));
        let source = Buffer::new(None, "visible-marker\n".to_string());
        let hidden = Buffer::new(None, "hidden-marker\n".to_string());
        let mut editor =
            Editor::with_size(lsp, 80, 24, config, Theme::default(), vec![source, hidden]).unwrap();
        editor.test_disable_terminal_output();
        editor.window_manager.split_vertical(1).unwrap();
        editor.window_manager.set_active(0);
        editor.select_window_buffer();
        editor.toggle_pane_zoom();
        let mut buffer = RenderBuffer::new(80, 24, &Style::default());
        editor.render(&mut buffer).unwrap();
        editor.render_editor_windows_frame(&mut buffer).unwrap();
        let content = buffer.cells[..80 * 22]
            .iter()
            .map(|cell| cell.text.as_str())
            .collect::<String>();
        assert!(content.contains("visible-marker"));
        assert!(!content.contains("hidden-marker"));
        assert!(!content.contains('│'));
        editor.clear_pane_zoom();
        editor.render(&mut buffer).unwrap();
        let content = buffer.cells[..80 * 22]
            .iter()
            .map(|cell| cell.text.as_str())
            .collect::<String>();
        assert!(content.contains("hidden-marker"));
    }

    #[test]
    fn per_window_render_leaves_separator_to_split_renderer() {
        let config = Config {
            window_borders_ascii: true,
            ..Config::default()
        };
        let lsp = Box::new(LspManager::new(config.lsp.clone()));
        let source = Buffer::new(None, "content\n".to_string());
        let mut editor =
            Editor::with_size(lsp, 40, 10, config, Theme::default(), vec![source]).unwrap();
        editor.window_manager.split_vertical(0).unwrap();
        let left = editor.window_manager.window_at_index(0).unwrap();
        let separator_x = left.position.x + left.size.0;
        let separator_height = left.size.1;
        let mut buffer = RenderBuffer::new(40, 10, &Style::default());

        editor.render_window(&mut buffer, 0).unwrap();

        assert!(
            (0..separator_height).all(|y| buffer.cells[y * buffer.width + separator_x].c == ' ')
        );

        editor.render_all_window_separators(&mut buffer).unwrap();

        assert!(
            (0..separator_height).all(|y| buffer.cells[y * buffer.width + separator_x].c == '|')
        );
    }

    #[test]
    fn nested_split_separators_preserve_unicode_junctions() {
        let config = Config::default();
        let lsp = Box::new(LspManager::new(config.lsp.clone()));
        let source = Buffer::new(None, "content\n".to_string());
        let mut editor =
            Editor::with_size(lsp, 40, 10, config, Theme::default(), vec![source]).unwrap();
        editor.window_manager.split_vertical(0).unwrap();
        editor.window_manager.set_active(0);
        editor.window_manager.split_horizontal(0).unwrap();
        editor.window_manager.set_active(0);
        editor.window_manager.split_vertical(0).unwrap();
        let windows = editor.window_manager.windows();
        let top_left = windows[0];
        let top_right = windows[1];
        let bottom_left = windows[2];
        let inner_x = top_left.position.x + top_left.size.0;
        let outer_x = bottom_left.position.x + bottom_left.size.0;
        let horizontal_y = top_right.position.y + top_right.size.1;
        let mut buffer = RenderBuffer::new(40, 10, &Style::default());

        editor.render_all_window_separators(&mut buffer).unwrap();

        let cell = |x: usize, y: usize| buffer.cells[y * buffer.width + x].c;
        assert_eq!(cell(inner_x, 1), '│');
        assert_eq!(cell(outer_x, 1), '│');
        assert_eq!(cell(1, horizontal_y), '─');
        assert_eq!(cell(inner_x, horizontal_y), '┴');
        assert_eq!(cell(outer_x, horizontal_y), '┤');
    }

    #[test]
    fn active_split_dividers_use_the_theme_accent_in_ascii_and_unicode() {
        let accent = Color::Rgb {
            r: 203,
            g: 166,
            b: 247,
        };

        for use_ascii in [false, true] {
            for vertical in [false, true] {
                let config = Config {
                    window_borders_ascii: use_ascii,
                    ..Config::default()
                };
                let lsp = Box::new(LspManager::new(config.lsp.clone()));
                let source = Buffer::new(None, "content\n".to_string());
                let mut theme = Theme::default();
                theme.colors.insert("sash.hoverBorder".to_string(), accent);
                let mut editor =
                    Editor::with_size(lsp, 40, 10, config, theme, vec![source]).unwrap();
                let (x, y, expected) = if vertical {
                    editor.window_manager.split_vertical(0).unwrap();
                    (19, 2, if use_ascii { '|' } else { '│' })
                } else {
                    editor.window_manager.split_horizontal(0).unwrap();
                    (5, 3, if use_ascii { '-' } else { '─' })
                };
                let divider = editor
                    .window_manager
                    .divider_at_position(x, y)
                    .expect("the visible split must be draggable");
                editor.divider_drag = Some(super::super::DividerDrag {
                    target: super::super::DividerResizeTarget::Window {
                        divider: divider.clone(),
                    },
                    last_position: Point::new(x, y),
                });
                let mut buffer = RenderBuffer::new(40, 10, &Style::default());

                editor.render_all_window_separators(&mut buffer).unwrap();

                let active = &buffer.cells[y * buffer.width + x];
                assert_eq!(active.c, expected);
                assert_eq!(active.style.fg, Some(accent));
                assert!(active.style.bold);

                editor.divider_drag = None;
                editor.render_all_window_separators(&mut buffer).unwrap();

                let released = &buffer.cells[y * buffer.width + x];
                assert_eq!(released.c, expected);
                assert_eq!(
                    released.style.fg,
                    Some(Color::Rgb {
                        r: 100,
                        g: 100,
                        b: 100,
                    }),
                );
                assert!(!released.style.bold);

                let target = super::super::DividerResizeTarget::Window { divider };
                editor.pane_resize_mode = Some(super::super::PaneResizeMode {
                    vertical: vertical.then_some(target.clone()),
                    horizontal: (!vertical).then_some(target),
                });
                editor.render_all_window_separators(&mut buffer).unwrap();

                let keyboard_active = &buffer.cells[y * buffer.width + x];
                assert_eq!(keyboard_active.c, expected);
                assert_eq!(keyboard_active.style.fg, Some(accent));
                assert!(keyboard_active.style.bold);
            }
        }
    }

    #[test]
    fn active_nested_divider_preserves_junctions_and_unrelated_split_styles() {
        let accent = Color::Rgb {
            r: 203,
            g: 166,
            b: 247,
        };
        let config = Config::default();
        let lsp = Box::new(LspManager::new(config.lsp.clone()));
        let source = Buffer::new(None, "content\n".to_string());
        let mut theme = Theme::default();
        theme.colors.insert("sash.hoverBorder".to_string(), accent);
        let mut editor = Editor::with_size(lsp, 40, 10, config, theme, vec![source]).unwrap();
        editor.window_manager.split_vertical(0).unwrap();
        editor.window_manager.set_active(0);
        editor.window_manager.split_horizontal(0).unwrap();
        editor.window_manager.set_active(0);
        editor.window_manager.split_vertical(0).unwrap();
        let windows = editor.window_manager.windows();
        let top_left = windows[0];
        let top_right = windows[1];
        let bottom_left = windows[2];
        let inner_x = top_left.position.x + top_left.size.0;
        let outer_x = bottom_left.position.x + bottom_left.size.0;
        let horizontal_y = top_right.position.y + top_right.size.1;
        let divider = editor
            .window_manager
            .divider_at_position(/*x*/ 1, horizontal_y)
            .expect("the nested horizontal separator must be draggable");
        editor.divider_drag = Some(super::super::DividerDrag {
            target: super::super::DividerResizeTarget::Window { divider },
            last_position: Point::new(/*x*/ 1, horizontal_y),
        });
        let mut buffer = RenderBuffer::new(40, 10, &Style::default());

        editor.render_all_window_separators(&mut buffer).unwrap();

        let cell = |x: usize, y: usize| &buffer.cells[y * buffer.width + x];
        assert_eq!(cell(1, horizontal_y).c, '─');
        assert_eq!(cell(1, horizontal_y).style.fg, Some(accent));
        assert_eq!(cell(inner_x, horizontal_y).c, '┴');
        assert_eq!(cell(inner_x, horizontal_y).style.fg, Some(accent));
        assert_eq!(cell(outer_x, horizontal_y).c, '┤');
        assert_ne!(cell(outer_x, horizontal_y).style.fg, Some(accent));
        assert_eq!(cell(inner_x, 1).c, '│');
        assert_ne!(cell(inner_x, 1).style.fg, Some(accent));
    }

    #[test]
    fn theme_change_repaints_cells_with_unchanged_unresolved_styles() {
        let config = Config::default();
        let lsp = Box::new(LspManager::new(config.lsp.clone()));
        let source = Buffer::new(None, String::new());
        let mut editor =
            Editor::with_size(lsp, 4, 2, config, Theme::default(), vec![source]).unwrap();
        let buffer = RenderBuffer::new(4, 2, &Style::default());
        editor.previous_render_buffer = Some(buffer.clone());
        editor.force_full_redraw = true;

        let changes = editor.render_buffer_changes(&buffer);

        assert_eq!(changes.len(), buffer.width * buffer.height);
        editor.commit_render_buffer_changes(&changes);
        assert!(!editor.force_full_redraw);
    }

    #[test]
    fn queue_cell_attributes_sets_and_clears_tracked_attributes() {
        let mut output = Vec::new();

        TerminalCellStyle::resolve(
            &Style {
                bold: true,
                italic: true,
                underline: true,
                ..Style::default()
            },
            &Style::default(),
        )
        .queue_delta(&mut output, None)
        .unwrap();

        let output = String::from_utf8(output).unwrap();
        assert!(
            output.contains("\x1b[4m"),
            "underline style should emit underline"
        );
        assert!(
            output.contains("\x1b[1m"),
            "bold style should emit bold attribute"
        );
        assert!(
            output.contains("\x1b[3m"),
            "italic style should emit italic attribute"
        );

        let mut output = Vec::new();
        TerminalCellStyle::resolve(&Style::default(), &Style::default())
            .queue_delta(&mut output, None)
            .unwrap();

        let output = String::from_utf8(output).unwrap();
        assert!(
            output.contains("\x1b[22m"),
            "plain style should clear bold/dim intensity"
        );
        assert!(
            output.contains("\x1b[23m"),
            "plain style should clear italic attribute"
        );
        assert!(
            output.contains("\x1b[24m"),
            "plain style should clear underline"
        );
    }

    #[test]
    fn terminal_diff_reuses_style_and_position_without_losing_wide_cells() {
        let first = Style {
            fg: Some(Color::Rgb { r: 1, g: 2, b: 3 }),
            bg: Some(Color::Rgb { r: 4, g: 5, b: 6 }),
            ..Style::default()
        };
        let second = Style {
            fg: Some(Color::Rgb { r: 7, g: 8, b: 9 }),
            ..first.clone()
        };
        let emphasized = Style {
            bold: true,
            italic: true,
            ..second.clone()
        };
        let mut buffer = RenderBuffer::new(8, 2, &Style::default());
        for (x, style) in [
            (0, &first),
            (1, &second),
            (2, &emphasized),
            (3, &first),
            (6, &first),
        ] {
            buffer.set_text(x, 0, "x", style);
        }
        buffer.set_text(0, 1, "界z", &first);
        let changes = [0, 1, 2, 3, 6, 8, 9, 10]
            .into_iter()
            .map(|index| Change {
                x: index % 8,
                y: index / 8,
                cell: &buffer.cells[index],
            })
            .collect::<Vec<_>>();
        let mut output = Vec::new();
        queue_diff_cells(&mut output, &changes, &Style::default(), buffer.width).unwrap();
        let mut expected = Vec::new();
        expected.queue(MoveTo(0, 0)).unwrap();
        TerminalCellStyle::resolve(&first, &Style::default())
            .queue_delta(&mut expected, None)
            .unwrap();
        expected.queue(style::Print("x")).unwrap();
        expected
            .queue(style::SetForegroundColor(second.fg.unwrap().into()))
            .unwrap()
            .queue(style::Print("x"))
            .unwrap()
            .queue(style::SetAttribute(style::Attribute::Bold))
            .unwrap()
            .queue(style::SetAttribute(style::Attribute::Italic))
            .unwrap()
            .queue(style::Print("x"))
            .unwrap()
            .queue(style::SetForegroundColor(first.fg.unwrap().into()))
            .unwrap()
            .queue(style::SetAttribute(style::Attribute::NormalIntensity))
            .unwrap()
            .queue(style::SetAttribute(style::Attribute::NoItalic))
            .unwrap()
            .queue(style::Print("x"))
            .unwrap()
            .queue(MoveTo(6, 0))
            .unwrap()
            .queue(style::Print("x"))
            .unwrap()
            .queue(MoveTo(0, 1))
            .unwrap()
            .queue(style::Print("界z"))
            .unwrap();
        assert_eq!(output, expected);
        let output = String::from_utf8(output).unwrap();
        assert_eq!(output.matches("\x1b[22m").count(), 2);
        assert_eq!(output.matches("\x1b[23m").count(), 2);
        assert_eq!(output.matches("\x1b[1m").count(), 1);
        assert_eq!(output.matches("\x1b[3m").count(), 1);
        assert!(output.contains("\x1b[1;1H"));
        assert!(output.contains("\x1b[1;7H"));
        assert!(output.contains("\x1b[2;1H界z"));
        assert_eq!(output.matches('H').count(), 3);
    }

    #[test]
    fn terminal_diff_erases_only_a_complete_blank_suffix() {
        let background = Style {
            bg: Some(Color::Rgb {
                r: 10,
                g: 20,
                b: 30,
            }),
            ..Style::default()
        };
        let mut buffer = RenderBuffer::new(20, 2, &background);
        buffer.set_text(0, 0, "界A", &background);
        let changes = buffer
            .cells
            .iter()
            .enumerate()
            .map(|(index, cell)| Change {
                x: index % buffer.width,
                y: index / buffer.width,
                cell,
            })
            .collect::<Vec<_>>();
        let mut output = Vec::new();
        queue_diff_cells(&mut output, &changes, &Style::default(), buffer.width).unwrap();
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains("界A\x1b[K\x1b[2;1H\x1b[K"));
        let mut background_command = Vec::new();
        background_command
            .queue(style::SetBackgroundColor(background.bg.unwrap().into()))
            .unwrap();
        assert!(output.contains(std::str::from_utf8(&background_command).unwrap()));
        assert!(!output.contains("    "));

        let interior = changes
            .iter()
            .filter(|change| change.y == 1 && (3..15).contains(&change.x))
            .map(|change| Change {
                x: change.x,
                y: change.y,
                cell: change.cell,
            })
            .collect::<Vec<_>>();
        let mut output = Vec::new();
        queue_diff_cells(&mut output, &interior, &Style::default(), buffer.width).unwrap();
        let output = String::from_utf8(output).unwrap();
        assert!(!output.contains("\x1b[K"));
        assert!(output.ends_with(&" ".repeat(12)));
    }

    #[test]
    fn terminal_diff_never_prints_control_payloads_from_a_cell() {
        let mut buffer = RenderBuffer::new(1, 1, &Style::default());
        for payload in [
            "\u{1b}[31m",
            "\u{1b}]52;c;payload\u{0007}",
            "\u{1b}Ppayload\u{1b}\\",
            "\u{009b}31m",
            "\u{0007}",
        ] {
            buffer.cells[0].c = payload.chars().next().unwrap();
            buffer.cells[0].text = payload.to_string();
            let changes = [Change {
                x: 0,
                y: 0,
                cell: &buffer.cells[0],
            }];
            let mut output = Vec::new();

            queue_diff_cells(&mut output, &changes, &Style::default(), buffer.width).unwrap();

            let output = String::from_utf8(output).unwrap();
            assert!(!output.contains(payload), "unsafe payload: {payload:?}");
            assert!(output.ends_with('�'));
        }
    }

    #[test]
    fn terminal_style_delta_compares_resolved_theme_colors() {
        let theme = Style {
            fg: Some(Color::Rgb { r: 1, g: 2, b: 3 }),
            ..Style::default()
        };
        let implicit = TerminalCellStyle::resolve(&Style::default(), &theme);
        let explicit = TerminalCellStyle::resolve(&theme, &theme);
        assert_eq!(implicit, explicit);
        let mut output = Vec::new();
        explicit.queue_delta(&mut output, Some(implicit)).unwrap();
        assert!(output.is_empty());
    }

    struct CapturedOutput {
        bytes: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
        fail_at: Option<usize>,
    }

    impl io::Write for CapturedOutput {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let mut output = self.bytes.lock().unwrap();
            if let Some(limit) = self.fail_at {
                if output.len() >= limit {
                    self.fail_at = None;
                    return Err(io::Error::other("injected frame write failure"));
                }
                let count = bytes.len().min(limit - output.len());
                output.extend_from_slice(&bytes[..count]);
                return Ok(count);
            }
            output.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn resize_experience_native_cursor_moves_before_it_is_shown() {
        let mut editor = rendering_test_editor(Buffer::new(None, "text".into()));
        editor.mode = Mode::Insert;
        editor.terminal_output_enabled = true;
        let bytes = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        editor.stdout = std::io::BufWriter::new(Box::new(CapturedOutput {
            bytes: bytes.clone(),
            fail_at: None,
        }) as super::super::TerminalOutput);
        let source = RenderBuffer::new_with_contents(4, 1, Style::default(), vec!["test".into()]);
        let changes = source
            .cells
            .iter()
            .enumerate()
            .map(|(x, cell)| Change { x, y: 0, cell })
            .collect::<Vec<_>>();

        editor.render_diff(&changes).unwrap();

        let output = String::from_utf8(bytes.lock().unwrap().clone()).unwrap();
        let (x, y) = editor.render_cursor_position().unwrap();
        let cursor_move = format!("\x1b[{};{}H", y + 1, x + 1);
        assert!(output.rfind(&cursor_move).unwrap() < output.rfind("\x1b[?25h").unwrap());
        assert_eq!(output.matches("\x1b]12;").count(), 1);
        assert!(output.starts_with("\x1b[?2026h\x1b[?25l"));
        assert!(output.ends_with("\x1b[?2026l"));
    }

    #[test]
    fn resize_experience_empty_surface_keeps_native_cursor_hidden() {
        let mut editor = rendering_test_editor(Buffer::new(None, "text".into()));
        editor.mode = Mode::Insert;
        editor.size = (0, 0);
        editor.terminal_output_enabled = true;
        let bytes = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        editor.stdout = std::io::BufWriter::new(Box::new(CapturedOutput {
            bytes: bytes.clone(),
            fail_at: None,
        }) as super::super::TerminalOutput);

        editor.render_diff(&[]).unwrap();

        let output = String::from_utf8(bytes.lock().unwrap().clone()).unwrap();
        assert!(output.ends_with("\x1b[?25l"));
        assert!(!output.contains("\x1b[?25h"));
    }

    #[test]
    fn synchronized_terminal_frames_end_on_success_and_write_failure() {
        for fail_at in [None, Some(40)] {
            let mut editor = rendering_test_editor(Buffer::new(None, "text".into()));
            editor.terminal_output_enabled = true;
            let bytes = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            editor.stdout = std::io::BufWriter::with_capacity(
                1,
                Box::new(CapturedOutput {
                    bytes: bytes.clone(),
                    fail_at,
                }) as super::super::TerminalOutput,
            );
            let source =
                RenderBuffer::new_with_contents(4, 1, Style::default(), vec!["test".into()]);
            let changes = source
                .cells
                .iter()
                .enumerate()
                .map(|(x, cell)| Change { x, y: 0, cell })
                .collect::<Vec<_>>();
            let result = editor.render_diff(&changes);
            let output = String::from_utf8(bytes.lock().unwrap().clone()).unwrap();
            assert!(output.starts_with("\x1b[?2026h"));
            assert!(output.ends_with("\x1b[?7h\x1b[?2026l"));
            assert_eq!(output.matches("\x1b[?2026h").count(), 1);
            assert_eq!(output.matches("\x1b[?2026l").count(), 1);
            if fail_at.is_some() {
                assert!(result
                    .unwrap_err()
                    .to_string()
                    .contains("injected frame write failure"));
                assert!(editor.force_full_redraw);
            } else {
                result.unwrap();
            }
        }
    }
}
