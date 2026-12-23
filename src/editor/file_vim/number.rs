//! Number edits for Vim file mappings, including the selection extent needed by dot.

use super::{Editor, FileGeometry, RenderBuffer, Runtime};
use vimlet::{
    ByteOffset, Command, DocumentView, HostCommand, MotionResolver, OperationKind, Replacement,
    Selection, Shape, TextRange, Transaction,
};

pub(super) const ADJUST_NUMBER: u64 = 2;

#[derive(Clone, Copy)]
pub(super) struct NumberChange {
    decrement: bool,
    progressive: bool,
    visual: Option<Extent>,
}

#[derive(Clone, Copy)]
struct Extent {
    shape: Shape,
    rows: usize,
    count: usize,
    columns: usize,
}

impl Editor {
    pub(in crate::editor) async fn adjust_number(
        &mut self,
        delta: i32,
        progressive: bool,
        buffer: &mut RenderBuffer,
        runtime: &mut Runtime,
    ) -> anyhow::Result<()> {
        if self.config.editing_model != crate::config::EditingModel::Vim
            || !(self.is_normal() || self.is_visual())
            || delta == 0
        {
            return Ok(());
        }
        let before = self.file_version();
        let visual = if self.is_visual() {
            let rope = crate::editing::RopeText(self.current_buffer().contents_snapshot());
            let geometry = FileGeometry(self.active_tab_stops().clone());
            let view = self.file_view(&rope, &geometry);
            view.selection
                .map(|s| Extent::capture(view, s, delta.unsigned_abs() as usize))
        } else {
            None
        };
        let previous = self.file_vim.number_change.replace(NumberChange {
            decrement: delta < 0,
            progressive,
            visual,
        });
        let host = HostCommand {
            id: ADJUST_NUMBER,
            repeatable: true,
        };
        let mut input = vimlet::Input::key(vimlet::Key::Ctrl(if delta < 0 { 'x' } else { 'a' }));
        input.binding = vimlet::Binding::Command(Command::new(
            vimlet::Action::Host(host),
            delta.unsigned_abs() as usize,
        ));
        // The selection is still in the document view, but this command ends in Normal.
        self.file_vim.state.sync_mode(vimlet::Mode::Normal);
        let result = self.drive_file_vim(input, None, buffer, runtime).await;
        if before == self.file_version() {
            self.file_vim.number_change = previous;
        }
        result
    }
}

impl Extent {
    fn capture(view: DocumentView<'_>, selection: Selection, count: usize) -> Self {
        let resolver = MotionResolver::from_view(view);
        let start = selection.anchor.0.min(selection.cursor.0);
        let end = selection.anchor.0.max(selection.cursor.0);
        let rows = view.text.line_index(end) - view.text.line_index(start);
        let columns = match selection.shape {
            Shape::Line => 0,
            Shape::Block { .. } => resolver.block_columns(selection).len() - 1,
            Shape::Character if rows == 0 => resolver.column(end) - resolver.column(start),
            Shape::Character => resolver.column(end),
        };
        Self {
            shape: selection.shape,
            rows,
            columns,
            count,
        }
    }

    fn restore(self, view: DocumentView<'_>) -> Selection {
        let resolver = MotionResolver::from_view(view);
        let line = view.text.line_index(view.cursor.0);
        let last = view.text.line_offset(line + self.rows);
        let relative = self.rows == 0 || matches!(self.shape, Shape::Block { .. });
        let column = self.columns
            + if relative {
                resolver.column(view.cursor.0)
            } else {
                0
            };
        Selection {
            anchor: view.cursor,
            cursor: ByteOffset(resolver.at_column(last, column)),
            shape: self.shape,
        }
    }
}

impl NumberChange {
    pub(super) fn edit(self, view: DocumentView<'_>, count: usize) -> OperationKind {
        let selection = view
            .selection
            .or_else(|| self.visual.map(|s| s.restore(view)));
        let resolver = MotionResolver::from_view(view);
        let text = view.text;
        let mut cursor = view.cursor;
        let ranges = if let Some(s) = selection {
            let start = s.anchor.0.min(s.cursor.0);
            let end = s.anchor.0.max(s.cursor.0);
            let ranges = match s.shape {
                Shape::Block { .. } => resolver.block_range(s).ranges,
                Shape::Line => vec![TextRange::new(text.line_start(start), text.line_end(end))],
                Shape::Character => vec![TextRange::new(start, resolver.next(end))],
            };
            cursor = ranges[0].start;
            ranges
        } else {
            vec![TextRange::new(
                text.line_start(cursor.0),
                text.line_end(cursor.0),
            )]
        };

        let mut replacements = Vec::new();
        // A count before dot overrides a Normal change, but Visual keeps its step.
        let count = self.visual.map_or(count, |s| s.count);
        let step = if self.decrement {
            -(count as i128)
        } else {
            count as i128
        };
        let mut delta = step;
        for range in ranges {
            let mut start = range.start.0;
            while start < range.end.0 {
                let end = text.line_end(start).min(range.end.0);
                let from = if selection.is_some() {
                    0
                } else {
                    cursor.0 - start
                };
                if let Some(mut edit) = adjust(&text.slice(start, end), from, delta) {
                    edit.range.start.0 += start;
                    edit.range.end.0 += start;
                    if selection.is_none() {
                        cursor = ByteOffset(edit.range.start.0 + edit.text.len() - 1);
                    }
                    replacements.push(edit);
                    if self.progressive {
                        delta += step;
                    }
                }
                if end == range.end.0 {
                    break;
                }
                start = text.next_line(start);
            }
        }
        if replacements.is_empty() {
            return OperationKind::Move {
                cursor,
                selection: None,
            };
        }
        OperationKind::Edit {
            replacements,
            cursor,
            selection: None,
            transaction: Transaction::Atomic,
        }
    }
}

// Scan whole tokens so a cursor on a prefix or a hex letter includes the leading digits.
// Visual callers pass only the selected slice, even when it cuts through a number.
fn adjust(line: &str, from: usize, delta: i128) -> Option<Replacement> {
    let bytes = line.as_bytes();
    let mut pos = 0;
    while pos < bytes.len() {
        if !bytes[pos].is_ascii_digit() {
            pos += 1;
            continue;
        }
        let mut start = pos;
        let radix = match &bytes[pos..] {
            [b'0', b'x' | b'X', d, ..] if d.is_ascii_hexdigit() => 16,
            [b'0', b'b' | b'B', b'0' | b'1', ..] => 2,
            _ => 10,
        };
        if radix != 10 {
            pos += 2;
        } else if start > 0 && bytes[start - 1] == b'-' {
            start -= 1;
        }
        let digits = pos;
        while pos < bytes.len() && (bytes[pos] as char).is_digit(radix) {
            pos += 1;
        }
        if pos <= from {
            continue;
        }
        let raw = &line[digits..pos];
        let width = if radix != 10 || raw.starts_with('0') {
            raw.len()
        } else {
            0
        };
        let value = u64::from_str_radix(raw, radix).unwrap_or(u64::MAX);
        let prefix = &line[start..digits];
        let text = if radix == 10 {
            let signed = if prefix == "-" {
                -i128::from(value)
            } else {
                i128::from(value)
            };
            let sum = signed + delta;
            let limit = i128::from(u64::MAX);
            let wrapped = if sum.abs() > limit {
                sum - sum.signum() * (2 * limit + 1)
            } else {
                sum
            };
            let sign = if wrapped < 0 { "-" } else { "" };
            format!("{sign}{:0width$}", wrapped.abs())
        } else {
            let value = value.wrapping_add(delta as u64);
            let upper = line[start..pos]
                .bytes()
                .rev()
                .find(u8::is_ascii_alphabetic)
                .is_some_and(|b| b.is_ascii_uppercase());
            match radix {
                2 => format!("{prefix}{value:0width$b}"),
                _ if upper => format!("{prefix}{value:0width$X}"),
                _ => format!("{prefix}{value:0width$x}"),
            }
        };
        return Some(Replacement {
            range: TextRange::new(start, pos),
            text,
        });
    }
    None
}
