//! The images on the screen: which ones a frame shows, what covers them, and
//! the escape sequences that turn the last frame's images into this one's.
//!
//! Surfaces report the image rows they paint. A frame that repaints only some
//! surfaces keeps the images of the others, as it keeps their cells.

use std::{collections::HashMap, sync::Arc};

use super::RenderBuffer;
use crate::{
    buffer::BufferId,
    color::Color,
    config::MarkdownImagesMode,
    images::{
        encode::{self, KittySourceRect},
        raster::{self, HalfblockCache},
        CellPixels, DecodedImage, GraphicsProtocol, ImageOutput, ImagePresentation, ImageSource,
        ImageStore, TerminalGraphics,
    },
    ui::ScreenRect,
    window::WindowId,
};

/// Pixels a Kitty terminal may hold for images that are not visible right now.
const TERMINAL_BUDGET: usize = 64 * 1024 * 1024;

/// A part of the screen that is repainted as a whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum ImageSurface {
    Window(WindowId),
    /// Docked panels keep their cells while only editor windows are repainted.
    Panels,
    /// The transcript of a docked panel, above its draft.
    Conversation,
    /// The dialog, which is above all the others.
    Dialog,
}

/// One image on one surface. It stays the same while the image scrolls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct ImageSlot {
    pub surface: ImageSurface,
    /// Tells apart the images of a surface, such as the buffer and line.
    pub item: (u64, usize),
}

impl ImageSlot {
    pub(super) fn in_window(window: WindowId, buffer: BufferId, line: usize) -> Self {
        Self {
            surface: ImageSurface::Window(window),
            item: (buffer.as_u64(), line),
        }
    }
}

/// One screen row of an image, as a surface paints it.
#[derive(Debug, Clone, Copy)]
pub(super) struct ImageRow {
    pub slot: ImageSlot,
    pub x: usize,
    pub y: usize,
    /// Size of the whole image in cells.
    pub cols: u16,
    pub rows: u16,
    /// This row's position within the image.
    pub index: u16,
}

/// Which surfaces a frame paints. The images of all others stay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Repaint {
    Everything,
    Windows,
    Window(WindowId),
}

impl Repaint {
    fn covers(self, surface: ImageSurface) -> bool {
        match self {
            Self::Everything => true,
            Self::Windows => matches!(surface, ImageSurface::Window(_)),
            Self::Window(id) => surface == ImageSurface::Window(id),
        }
    }
}

/// The visible rows of an image, before overlays cover parts of it.
struct StagedImage {
    slot: ImageSlot,
    x: u16,
    y: u16,
    cols: u16,
    total_rows: u16,
    first_index: u16,
    /// Rows painted so far. They are always next to each other.
    rows: u16,
    image: Arc<DecodedImage>,
    raster: Raster,
    /// The cells below the image before overlays painted over them. Only for
    /// protocols that can't clip an image.
    cells: Option<u64>,
    /// Overlays that were painted before the image, such as its own dialog.
    overlays_below: usize,
}

/// The pixels a terminal needs for an image at one size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Raster {
    content: u64,
    width: u32,
    height: u32,
    protocol: GraphicsProtocol,
    /// Columns and rows of an image that text cells show.
    in_text: Option<(u16, u16)>,
}

impl Raster {
    fn signature(self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.hash(&mut hasher);
        hasher.finish()
    }

    fn bytes(self) -> usize {
        self.width as usize * self.height as usize * 4
    }
}

impl StagedImage {
    fn rect(&self) -> ScreenRect {
        ScreenRect {
            x: usize::from(self.x),
            y: usize::from(self.y),
            width: usize::from(self.cols),
            height: usize::from(self.rows),
        }
    }

    /// The part of the raster that the visible rows show.
    fn source(&self) -> Option<KittySourceRect> {
        encode::kitty_source_rect(
            self.raster.width,
            self.raster.height,
            self.total_rows,
            self.first_index,
            self.rows,
        )
    }

    fn pixels(&self) -> Vec<u8> {
        raster::resample_rgba(&self.image, self.raster.width, self.raster.height)
    }
}

/// An image, or a piece of one, at its place on the screen.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Placement {
    raster: Raster,
    x: u16,
    y: u16,
    cols: u16,
    rows: u16,
    source: Option<KittySourceRect>,
}

struct PendingDraw {
    staged: usize,
    placement: Placement,
}

/// Whether the terminal has the pixels of an image.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pixels {
    Missing,
    /// They were sent, but maybe tmux dropped them.
    Uncertain,
    Sent,
}

/// Pixels that a Kitty terminal holds.
struct Resident {
    id: u32,
    pixels: Pixels,
    last_used: u64,
}

/// A visible piece of a decoded image, clipped against Red's own overlays.
pub struct NativeImage {
    pub signature: u64,
    pub origin: (u16, u16),
    pub size: (u16, u16),
    pub uv: [f32; 4],
    image: Arc<DecodedImage>,
}

impl NativeImage {
    pub fn rgba(&self) -> ([usize; 2], &[u8]) {
        (
            [self.image.width as usize, self.image.height as usize],
            &self.image.rgba,
        )
    }
}

pub(super) struct ImageFrame {
    staged: Vec<StagedImage>,
    pending: Vec<PendingDraw>,
    /// Set between the start of a frame and its output. Red also flushes cells
    /// outside of frames, and images must not change then.
    open: bool,
    count: u64,
    /// Kitty placements by image id and placement id.
    placed: HashMap<(u32, u32), Placement>,
    resident: HashMap<Raster, Resident>,
    next_id: u32,
    terminal_budget: usize,
    /// iTerm2 and Sixel images. They live in the cells they were drawn over.
    drawn: Vec<Placement>,
}

impl ImageFrame {
    fn new(next_id: u32) -> Self {
        Self {
            staged: Vec::new(),
            pending: Vec::new(),
            open: false,
            count: 0,
            placed: HashMap::new(),
            resident: HashMap::new(),
            next_id,
            terminal_budget: TERMINAL_BUDGET,
            drawn: Vec::new(),
        }
    }

    fn begin(&mut self, repaint: Repaint) {
        self.staged
            .retain(|image| !repaint.covers(image.slot.surface));
        self.pending.clear();
        self.open = true;
        self.count += 1;
    }

    fn observe(
        &mut self,
        row: ImageRow,
        image: &Arc<DecodedImage>,
        protocol: GraphicsProtocol,
        cell: CellPixels,
        overlays_below: usize,
        in_text: bool,
    ) {
        let (Ok(x), Ok(y)) = (u16::try_from(row.x), u16::try_from(row.y)) else {
            return;
        };
        if !self.open {
            return;
        }
        if let Some(staged) = self.staged.iter_mut().find(|image| image.slot == row.slot) {
            if row.index < staged.first_index {
                staged.x = x;
                staged.y = y;
                staged.first_index = row.index;
            }
            staged.rows = staged.rows.saturating_add(1);
            return;
        }
        let (width, height) = if protocol == GraphicsProtocol::Sixel {
            raster::sixel_pixel_size(row.cols, row.rows, cell)
        } else {
            raster::graphics_pixel_size(image, row.cols, row.rows, cell)
        };
        self.staged.push(StagedImage {
            slot: row.slot,
            x,
            y,
            cols: row.cols,
            total_rows: row.rows,
            first_index: row.index,
            rows: 1,
            image: Arc::clone(image),
            raster: Raster {
                content: image.content_hash(),
                width,
                height,
                protocol,
                in_text: in_text.then_some((row.cols, row.rows)),
            },
            cells: None,
            overlays_below,
        });
    }

    /// Writes the text cells that show one row of an image.
    fn paint_in_text(&mut self, buffer: &mut RenderBuffer, row: ImageRow, max_cols: usize) {
        let Some(image) = self.staged.iter().find(|image| image.slot == row.slot) else {
            return;
        };
        let id = image_id(&mut self.resident, &mut self.next_id, image.raster);
        let cols = usize::from(row.cols)
            .min(max_cols)
            .min(buffer.width.saturating_sub(row.x));
        for col in 0..cols {
            let (x, y) = (row.x + col, row.y);
            // There are marks for 297 columns, and none fit into the last one.
            let marked = (x + 1 < buffer.width)
                .then(|| encode::placeholder(row.index, col as u16))
                .flatten();
            let text = match (marked, col) {
                (Some(text), _) => text,
                // Nothing to its left to continue, so this column stays empty.
                (None, 0) => return,
                (None, _) => encode::NEXT_PLACEHOLDER.to_string(),
            };
            let Some(cell) = buffer.cells.get(y * buffer.width + x) else {
                return;
            };
            let style = crate::theme::Style {
                fg: Some(encode::placeholder_color(id)),
                bg: cell.style.bg,
                ..crate::theme::Style::default()
            };
            buffer.set_text(x, y, &text, &style);
        }
    }

    /// Remembers the cells below finished images, before overlays paint.
    fn seal(&mut self, buffer: &RenderBuffer) {
        for image in &mut self.staged {
            if image.cells.is_none() && image.raster.protocol != GraphicsProtocol::Kitty {
                image.cells = Some(hash_region(buffer, image.rect()));
            }
        }
    }

    /// Decides which pieces are visible once everything has painted. Returns
    /// whether the cells must all be written again to erase an old image.
    fn commit(&mut self, buffer: &RenderBuffer) -> bool {
        if !self.open {
            return false;
        }
        self.pending.clear();
        for (staged, image) in self.staged.iter().enumerate() {
            if image.raster.in_text.is_some() {
                continue;
            }
            let rect = image.rect();
            let source = image.source();
            let overlays = buffer
                .overlay_rects
                .get(image.overlays_below..)
                .unwrap_or_default();
            if image.raster.protocol != GraphicsProtocol::Kitty {
                let covered = image
                    .cells
                    .is_some_and(|cells| hash_region(buffer, rect) != cells)
                    || image_hidden_by_overlays(rect, overlays);
                if !covered {
                    self.pending.push(PendingDraw {
                        staged,
                        placement: placement(image.raster, rect, source),
                    });
                }
                continue;
            }
            // Some terminals draw Kitty images above cells, so a popup can't
            // cover them with a background color. Split the placement instead.
            let base = source.unwrap_or(KittySourceRect {
                x: 0,
                y: 0,
                w: image.raster.width,
                h: image.raster.height,
            });
            let mut pieces = uncovered_cell_rects(rect, overlays);
            pieces.sort_by_key(|piece| (piece.y, piece.x));
            for piece in pieces {
                let source = source_for_piece(rect, piece, base, image.raster.height);
                self.pending.push(PendingDraw {
                    staged,
                    placement: placement(image.raster, piece, source),
                });
            }
        }
        self.drawn
            .iter()
            .any(|old| !self.pending.iter().any(|draw| draw.placement == *old))
    }

    /// The sequences for everything that changed since the last frame. `force`
    /// sends all of it, for a screen that was written anew.
    fn payload(&mut self, force: bool, terminal: &TerminalGraphics) -> String {
        if !self.open {
            return String::new();
        }
        self.open = false;
        let mut out = String::new();
        if force {
            self.forget(terminal, &mut out);
        }
        let mut placed = HashMap::new();
        let mut drawn = Vec::new();
        let mut copies: HashMap<u32, u32> = HashMap::new();
        for image in &self.staged {
            let Some((cols, rows)) = image.raster.in_text else {
                continue;
            };
            let id = image_id(&mut self.resident, &mut self.next_id, image.raster);
            let Some(resident) = self.resident.get_mut(&image.raster) else {
                continue;
            };
            resident.last_used = self.count;
            if std::mem::replace(&mut resident.pixels, Pixels::Sent) != Pixels::Sent {
                out.push_str(&terminal.wrap(&transmit(id, image)));
                out.push_str(&terminal.wrap(&encode::kitty_place_in_text(id, cols, rows)));
            }
        }
        for draw in std::mem::take(&mut self.pending) {
            let placement = draw.placement;
            let image = &self.staged[draw.staged];
            let move_cursor = format!("\u{1b}[{};{}H", placement.y + 1, placement.x + 1);
            if placement.raster.protocol != GraphicsProtocol::Kitty {
                if !self.drawn.contains(&placement) {
                    out.push_str(&move_cursor);
                    out.push_str(&terminal.wrap(&encode_bitmap(image, &placement)));
                }
                drawn.push(placement);
                continue;
            }
            let id = image_id(&mut self.resident, &mut self.next_id, placement.raster);
            let Some(resident) = self.resident.get_mut(&placement.raster) else {
                continue;
            };
            resident.last_used = self.count;
            if std::mem::replace(&mut resident.pixels, Pixels::Sent) != Pixels::Sent {
                out.push_str(&terminal.wrap(&transmit(id, image)));
            }
            let copy = copies.entry(id).or_insert(0);
            *copy += 1;
            let key = (id, *copy);
            if self.placed.get(&key) != Some(&placement) {
                out.push_str(&move_cursor);
                out.push_str(&terminal.wrap(&encode::kitty_place(
                    key.0,
                    key.1,
                    placement.cols,
                    placement.rows,
                    placement.source,
                )));
            }
            placed.insert(key, placement);
        }
        for (image, copy) in self.placed.keys().filter(|key| !placed.contains_key(key)) {
            out.push_str(&terminal.wrap(&encode::kitty_delete_placement(*image, *copy)));
        }
        self.placed = placed;
        self.drawn = drawn;
        self.free_terminal_memory(terminal, &mut out);
        out
    }

    /// Deletes every image and forgets that the terminal ever had it.
    fn forget(&mut self, terminal: &TerminalGraphics, out: &mut String) {
        let staged = &self.staged;
        self.resident.retain(|raster, resident| {
            if std::mem::replace(&mut resident.pixels, Pixels::Missing) != Pixels::Missing {
                out.push_str(&terminal.wrap(&encode::kitty_delete_image(resident.id)));
            }
            // Cells on the screen still name these.
            raster.in_text.is_some() && staged.iter().any(|image| image.raster == *raster)
        });
        self.placed.clear();
        self.drawn.clear();
    }

    /// Sends images that text cells show once more. tmux drops what a window
    /// sends while another one is in front.
    fn resend_in_text(&mut self) {
        for (raster, resident) in &mut self.resident {
            if raster.in_text.is_some() && resident.pixels == Pixels::Sent {
                resident.pixels = Pixels::Uncertain;
            }
        }
    }

    fn free_terminal_memory(&mut self, terminal: &TerminalGraphics, out: &mut String) {
        let mut used: usize = self.resident.keys().map(|raster| raster.bytes()).sum();
        while used > self.terminal_budget {
            let Some(raster) = self
                .resident
                .iter()
                .filter(|(_, resident)| resident.last_used != self.count)
                .min_by_key(|(_, resident)| resident.last_used)
                .map(|(raster, _)| *raster)
            else {
                return;
            };
            if let Some(resident) = self.resident.remove(&raster) {
                out.push_str(&terminal.wrap(&encode::kitty_delete_image(resident.id)));
            }
            used -= raster.bytes();
        }
    }

    /// Where the images of this frame are, for every protocol.
    pub(super) fn rects(&self) -> impl Iterator<Item = ScreenRect> + '_ {
        self.staged.iter().map(StagedImage::rect)
    }

    pub(super) fn native_images(&self) -> Vec<NativeImage> {
        self.pending
            .iter()
            .map(|draw| {
                let placement = draw.placement;
                let width = placement.raster.width.max(1) as f32;
                let height = placement.raster.height.max(1) as f32;
                let uv = placement.source.map_or([0., 0., 1., 1.], |s| {
                    [
                        s.x as f32 / width,
                        s.y as f32 / height,
                        (s.x + s.w) as f32 / width,
                        (s.y + s.h) as f32 / height,
                    ]
                });
                NativeImage {
                    signature: placement.raster.signature(),
                    origin: (placement.x, placement.y),
                    size: (placement.cols, placement.rows),
                    uv,
                    image: Arc::clone(&self.staged[draw.staged].image),
                }
            })
            .collect()
    }
}

/// The number of an image in the terminal, which it keeps while it is in use.
fn image_id(resident: &mut HashMap<Raster, Resident>, next: &mut u32, raster: Raster) -> u32 {
    resident
        .entry(raster)
        .or_insert_with(|| {
            // 24 bits, so that the color of a text cell can name it.
            *next = (*next + 1) & 0x00ff_ffff;
            *next = (*next).max(1);
            Resident {
                id: *next,
                pixels: Pixels::Missing,
                last_used: 0,
            }
        })
        .id
}

fn transmit(id: u32, image: &StagedImage) -> String {
    let _span = crate::perf::PerfSpan::start("markdown_images:encode");
    let raster = image.raster;
    encode::kitty_transmit(id, &image.pixels(), raster.width, raster.height)
}

fn placement(raster: Raster, rect: ScreenRect, source: Option<KittySourceRect>) -> Placement {
    let cells = |value: usize| u16::try_from(value).unwrap_or(u16::MAX);
    Placement {
        raster,
        x: cells(rect.x),
        y: cells(rect.y),
        cols: cells(rect.width),
        rows: cells(rect.height),
        source,
    }
}

/// iTerm2 and Sixel have no source rectangle, so the bitmap itself is cropped.
fn encode_bitmap(image: &StagedImage, placement: &Placement) -> String {
    let _span = crate::perf::PerfSpan::start("markdown_images:encode");
    let (width, height, cropped) = encode::crop_rgba(
        &image.pixels(),
        image.raster.width,
        image.raster.height,
        placement.source,
    );
    if image.raster.protocol == GraphicsProtocol::Iterm2 {
        encode::iterm_transmit(&cropped, width, height, placement.cols, placement.rows)
    } else {
        encode::sixel_transmit(&cropped, width as usize, height as usize)
    }
}

/// Cell rectangles of `image` that do not intersect any overlay.
///
/// One popup yields at most four rectangles: above, below, left, and right.
fn uncovered_cell_rects(image: ScreenRect, overlays: &[ScreenRect]) -> Vec<ScreenRect> {
    let mut rects = vec![image];
    for overlay in overlays {
        let mut next = Vec::new();
        for rect in rects {
            next.extend(subtract_cell_rect(rect, *overlay));
        }
        rects = next;
    }
    rects.retain(|rect| rect.width > 0 && rect.height > 0);
    rects
}

fn subtract_cell_rect(image: ScreenRect, overlay: ScreenRect) -> Vec<ScreenRect> {
    if !rects_overlap(image, overlay) {
        return vec![image];
    }
    let image_right = image.x.saturating_add(image.width);
    let image_bottom = image.y.saturating_add(image.height);
    let overlap_left = overlay.x.max(image.x);
    let overlap_top = overlay.y.max(image.y);
    let overlap_right = overlay.x.saturating_add(overlay.width).min(image_right);
    let overlap_bottom = overlay.y.saturating_add(overlay.height).min(image_bottom);
    let mut pieces = Vec::new();
    if overlap_top > image.y {
        pieces.push(ScreenRect {
            x: image.x,
            y: image.y,
            width: image.width,
            height: overlap_top - image.y,
        });
    }
    if image_bottom > overlap_bottom {
        pieces.push(ScreenRect {
            x: image.x,
            y: overlap_bottom,
            width: image.width,
            height: image_bottom - overlap_bottom,
        });
    }
    let middle_height = overlap_bottom.saturating_sub(overlap_top);
    if overlap_left > image.x && middle_height > 0 {
        pieces.push(ScreenRect {
            x: image.x,
            y: overlap_top,
            width: overlap_left - image.x,
            height: middle_height,
        });
    }
    if image_right > overlap_right && middle_height > 0 {
        pieces.push(ScreenRect {
            x: overlap_right,
            y: overlap_top,
            width: image_right - overlap_right,
            height: middle_height,
        });
    }
    pieces
}

fn source_for_piece(
    image: ScreenRect,
    piece: ScreenRect,
    base: KittySourceRect,
    raster_h: u32,
) -> Option<KittySourceRect> {
    if image.width == 0 || image.height == 0 || base.w == 0 || base.h == 0 {
        return None;
    }
    if piece.x == image.x
        && piece.y == image.y
        && piece.width == image.width
        && piece.height == image.height
    {
        // A crop that starts at y=0 is still a crop. Dropping it makes Kitty
        // scale the whole transmitted image into the visible rows.
        let full_raster = base.x == 0 && base.y == 0 && base.h >= raster_h.max(1);
        return (!full_raster).then_some(base);
    }
    let x0 = base.x
        + u32::try_from(piece.x.saturating_sub(image.x)).unwrap_or(0) * base.w
            / u32::try_from(image.width).unwrap_or(1).max(1);
    let x1 = base.x
        + u32::try_from(piece.x.saturating_add(piece.width).saturating_sub(image.x)).unwrap_or(0)
            * base.w
            / u32::try_from(image.width).unwrap_or(1).max(1);
    let y0 = base.y
        + u32::try_from(piece.y.saturating_sub(image.y)).unwrap_or(0) * base.h
            / u32::try_from(image.height).unwrap_or(1).max(1);
    let y1 = base.y
        + u32::try_from(piece.y.saturating_add(piece.height).saturating_sub(image.y)).unwrap_or(0)
            * base.h
            / u32::try_from(image.height).unwrap_or(1).max(1);
    Some(KittySourceRect {
        x: x0.min(base.x.saturating_add(base.w.saturating_sub(1))),
        y: y0.min(base.y.saturating_add(base.h.saturating_sub(1))),
        w: x1.saturating_sub(x0).max(1).min(base.w),
        h: y1.saturating_sub(y0).max(1).min(base.h),
    })
}

/// True when `image` shares any cell with a floating surface.
pub(super) fn image_hidden_by_overlays(image: ScreenRect, overlays: &[ScreenRect]) -> bool {
    overlays
        .iter()
        .any(|overlay| rects_overlap(image, *overlay))
}

fn rects_overlap(left: ScreenRect, right: ScreenRect) -> bool {
    left.width > 0
        && left.height > 0
        && right.width > 0
        && right.height > 0
        && left.x < right.x.saturating_add(right.width)
        && right.x < left.x.saturating_add(left.width)
        && left.y < right.y.saturating_add(right.height)
        && right.y < left.y.saturating_add(left.height)
}

fn hash_region(buffer: &RenderBuffer, rect: ScreenRect) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    for y in rect.y..rect.y.saturating_add(rect.height) {
        for x in rect.x..rect.x.saturating_add(rect.width) {
            let cell = buffer
                .cells
                .get(y.saturating_mul(buffer.width).saturating_add(x));
            match cell {
                Some(cell) => {
                    cell.text.hash(&mut hasher);
                    hash_color(cell.style.fg, &mut hasher);
                    hash_color(cell.style.bg, &mut hasher);
                }
                None => 0u8.hash(&mut hasher),
            }
        }
    }
    hasher.finish()
}

fn hash_color(color: Option<Color>, hasher: &mut impl std::hash::Hasher) {
    use std::hash::Hash;
    match color {
        Some(Color::Rgb { r, g, b } | Color::Rgba { r, g, b, .. }) => (r, g, b).hash(hasher),
        None => 0u8.hash(hasher),
    }
}

/// Everything the editor needs to show images, in buffers and elsewhere.
pub(super) struct EditorImages {
    pub(super) terminal: TerminalGraphics,
    pub(super) store: ImageStore,
    pub(super) frame: ImageFrame,
    pub(super) markdown: super::markdown_images::MarkdownImages,
    halfblocks: HalfblockCache,
    terminal_epoch: u64,
}

impl EditorImages {
    pub(super) fn new() -> Self {
        let terminal = TerminalGraphics::from_env();
        Self {
            frame: ImageFrame::new(terminal.image_ids_after()),
            terminal,
            store: ImageStore::new(),
            markdown: super::markdown_images::MarkdownImages::default(),
            halfblocks: HalfblockCache::default(),
            terminal_epoch: 0,
        }
    }

    /// Changes whenever an image could need a different number of rows.
    pub(super) fn epoch(&self) -> u64 {
        self.terminal_epoch
            .wrapping_add(self.store.epoch())
            .wrapping_add(self.markdown.epoch())
    }

    /// Paints one row of `source` at the size its surface reserved for it. The
    /// row stays blank until the pixels are ready.
    pub(super) fn paint_row(
        &mut self,
        buffer: &mut RenderBuffer,
        source: &ImageSource,
        row: ImageRow,
        max_cols: usize,
        presentation: ImagePresentation,
    ) {
        let Some(image) = self.store.paint(source) else {
            return;
        };
        match presentation {
            ImagePresentation::Placeholder => {}
            // Graphics keep their cells blank. Block glyphs have their own
            // background and would punch holes into a picture below the text.
            ImagePresentation::Graphics(protocol) => {
                let overlays_below = match row.slot.surface {
                    ImageSurface::Dialog => buffer.overlay_rects.len(),
                    ImageSurface::Window(_) | ImageSurface::Panels | ImageSurface::Conversation => {
                        0
                    }
                };
                let in_text = protocol == GraphicsProtocol::Kitty && self.terminal.images_in_text();
                let cell = self.terminal.cell();
                self.frame
                    .observe(row, &image, protocol, cell, overlays_below, in_text);
                if in_text {
                    self.frame.paint_in_text(buffer, row, max_cols);
                }
            }
            ImagePresentation::Halfblocks => {
                let grid = self.halfblocks.samples(&image, row.cols, row.rows);
                for col in 0..usize::from(row.cols).min(max_cols) {
                    let (glyph, fg, bg) =
                        raster::quadrant_cell(&grid, col as u32, u32::from(row.index));
                    let mut encoded = [0u8; 4];
                    buffer.set_text(
                        row.x + col,
                        row.y,
                        glyph.encode_utf8(&mut encoded),
                        &crate::theme::Style {
                            fg: Some(fg),
                            bg: Some(bg),
                            ..crate::theme::Style::default()
                        },
                    );
                }
            }
        }
    }
}

impl super::Editor {
    /// Call when the terminal gets the focus, before drawing.
    pub(super) fn resend_hidden_images(&self) {
        self.images.borrow_mut().frame.resend_in_text();
    }

    /// Leaves out the images of a window that something else is drawn over.
    pub(super) fn drop_window_images(&self, window: WindowId) {
        let staged = &mut self.images.borrow_mut().frame.staged;
        staged.retain(|image| image.slot.surface != ImageSurface::Window(window));
    }

    pub(super) fn set_image_output(&self, output: ImageOutput) {
        self.images.borrow_mut().terminal.set_output(output);
    }

    pub(super) fn image_epoch(&self) -> u64 {
        self.images.borrow().epoch()
    }

    pub(super) fn probe_terminal_graphics(&self) {
        if self.config.markdown_images == MarkdownImagesMode::Off {
            return;
        }
        let mut images = self.images.borrow_mut();
        images.terminal_epoch = images.terminal_epoch.wrapping_add(1);
        images.terminal.probe();
    }

    /// Takes in images that finished loading. Returns whether to draw again.
    pub(super) fn poll_images(&self) -> bool {
        let mut images = self.images.borrow_mut();
        let news = images.terminal.poll_viewers();
        if news {
            images.terminal_epoch = images.terminal_epoch.wrapping_add(1);
        }
        images.store.poll() || news
    }

    pub(super) fn begin_image_frame(&self, repaint: Repaint) {
        let mut images = self.images.borrow_mut();
        images.frame.begin(repaint);
        images.store.begin_frame();
        if repaint == Repaint::Everything && images.terminal.refresh_cell_size() {
            images.terminal_epoch = images.terminal_epoch.wrapping_add(1);
        }
    }

    /// Call after a surface has painted its images and before anything paints
    /// on top of it.
    pub(super) fn seal_images(&self, buffer: &RenderBuffer) {
        self.images.borrow_mut().frame.seal(buffer);
    }

    /// The cells of images that disappear when one of them changes, other than under a
    /// layer that covers the image anyway.
    pub(super) fn cells_under_images(
        &self,
        buffer: &RenderBuffer,
        layer: ScreenRect,
    ) -> Vec<(usize, crate::ui::render_buffer::Cell)> {
        let images = self.images.borrow();
        let staged = images.frame.staged.iter();
        staged
            .filter(|image| image.raster.protocol != GraphicsProtocol::Kitty)
            .map(StagedImage::rect)
            .filter(|rect| !image_hidden_by_overlays(*rect, &[layer]))
            .flat_map(|rect| {
                (rect.y..(rect.y + rect.height).min(buffer.height)).flat_map(move |y| {
                    (rect.x..(rect.x + rect.width).min(buffer.width)).map(move |x| (x, y))
                })
            })
            .map(|(x, y)| y * buffer.width + x)
            .map(|index| (index, buffer.cells[index].clone()))
            .collect()
    }

    pub(super) fn commit_images(&mut self, buffer: &RenderBuffer) {
        if self.images.borrow_mut().frame.commit(buffer) {
            self.force_full_redraw = true;
        }
    }

    pub(super) fn write_images(&mut self, force: bool) -> anyhow::Result<()> {
        if !self.terminal_output_enabled {
            return Ok(());
        }
        let payload = {
            let images = &mut *self.images.borrow_mut();
            images.frame.payload(force, &images.terminal)
        };
        if !payload.is_empty() {
            std::io::Write::write_all(&mut self.stdout, payload.as_bytes())?;
        }
        Ok(())
    }

    /// Deletes the images before the terminal goes to another program.
    pub(super) fn clear_images(&mut self) -> anyhow::Result<()> {
        let mut payload = String::new();
        {
            let images = &mut *self.images.borrow_mut();
            images.frame.forget(&images.terminal, &mut payload);
        }
        if !payload.is_empty() {
            std::io::Write::write_all(&mut self.stdout, payload.as_bytes())?;
            std::io::Write::flush(&mut self.stdout)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Style;

    #[test]
    fn overlay_rects_hide_an_intersecting_image_and_ignore_the_rest() {
        let image = ScreenRect {
            x: 4,
            y: 2,
            width: 20,
            height: 8,
        };
        let popup = ScreenRect {
            x: 18,
            y: 8,
            width: 12,
            height: 4,
        };
        let elsewhere = ScreenRect {
            x: 0,
            y: 20,
            width: 6,
            height: 3,
        };
        let touching = ScreenRect {
            x: 24,
            y: 2,
            width: 4,
            height: 2,
        };
        assert!(image_hidden_by_overlays(image, &[elsewhere, popup]));
        assert!(!image_hidden_by_overlays(image, &[elsewhere, touching]));
        assert!(!image_hidden_by_overlays(
            ScreenRect {
                x: 0,
                y: 0,
                width: 0,
                height: 4,
            },
            &[image]
        ));
        let popup = ScreenRect {
            x: 8,
            y: 4,
            width: 6,
            height: 3,
        };
        let pieces = uncovered_cell_rects(image, &[popup]);
        assert!(pieces.len() <= 4, "{pieces:?}");
        assert!(!pieces.is_empty());
        for piece in &pieces {
            assert!(!rects_overlap(*piece, popup), "{piece:?}");
        }
    }

    /// A small terminal, with everything that a frame needs.
    struct Screen {
        frame: ImageFrame,
        terminal: TerminalGraphics,
        buffer: RenderBuffer,
        protocol: GraphicsProtocol,
        cols: u16,
    }

    impl Screen {
        fn new(protocol: GraphicsProtocol) -> Self {
            Self {
                frame: ImageFrame::new(0),
                terminal: TerminalGraphics::outside_tmux(),
                buffer: RenderBuffer::new(20, 20, &Style::default()),
                protocol,
                cols: 4,
            }
        }

        fn begin(&mut self, repaint: Repaint) {
            self.frame.begin(repaint);
            self.buffer.overlay_rects.clear();
        }

        /// Paints `visible` rows of an image that is 4 cells high from screen row `y`.
        fn paint(
            &mut self,
            surface: ImageSurface,
            image: &Arc<DecodedImage>,
            y: usize,
            visible: std::ops::Range<u16>,
        ) {
            let in_text = self.terminal.images_in_text();
            for (offset, index) in visible.enumerate() {
                let row = ImageRow {
                    slot: ImageSlot {
                        surface,
                        item: (image.content_hash(), 0),
                    },
                    x: 2,
                    y: y + offset,
                    cols: self.cols,
                    rows: 4,
                    index,
                };
                self.frame
                    .observe(row, image, self.protocol, CellPixels::default(), 0, in_text);
                if in_text {
                    let cols = usize::from(self.cols);
                    self.frame.paint_in_text(&mut self.buffer, row, cols);
                }
            }
            self.frame.seal(&self.buffer);
        }

        /// The output of the frame, and whether it repaints every cell.
        fn finish(&mut self) -> (String, bool) {
            let redraw = self.frame.commit(&self.buffer);
            (self.frame.payload(redraw, &self.terminal), redraw)
        }

        fn show(&mut self, image: &Arc<DecodedImage>, y: usize) -> String {
            self.begin(Repaint::Everything);
            self.paint(LEFT, image, y, 0..4);
            self.finish().0
        }
    }

    const LEFT: ImageSurface = ImageSurface::Window(WindowId(1));
    const RIGHT: ImageSurface = ImageSurface::Window(WindowId(2));
    const TRANSMIT: &str = "a=t,";
    const PLACE: &str = "a=p,";
    const DELETE_PLACEMENT: &str = "a=d,d=i,";
    const DELETE_IMAGE: &str = "a=d,d=I,";

    fn image(gray: u8) -> Arc<DecodedImage> {
        Arc::new(DecodedImage::new(40, 80, vec![gray; 40 * 80 * 4]))
    }

    fn count(output: &str, sequence: &str) -> usize {
        output.matches(sequence).count()
    }

    fn placement_rects(payload: &str) -> Vec<(u16, u16, u16, u16)> {
        let mut rects = Vec::new();
        let mut cursor_x = 1u16;
        let mut cursor_y = 1u16;
        for segment in payload.split('\u{1b}') {
            if let Some(rest) = segment.strip_prefix('[') {
                if let Some((position, _)) = rest.split_once('H') {
                    let mut parts = position.split(';');
                    if let (Some(y), Some(x)) = (parts.next(), parts.next()) {
                        cursor_y = y.parse().unwrap_or(1);
                        cursor_x = x.parse().unwrap_or(1);
                    }
                }
            }
            if segment.starts_with("_Ga=p") {
                let control = segment.split(';').next().unwrap_or(segment);
                let mut cols = 0u16;
                let mut rows = 0u16;
                for field in control.split(',') {
                    if let Some(value) = field.strip_prefix("c=") {
                        cols = value.parse().unwrap_or(0);
                    }
                    if let Some(value) = field.strip_prefix("r=") {
                        rows = value.parse().unwrap_or(0);
                    }
                }
                if cols > 0 && rows > 0 {
                    rects.push((
                        cursor_x.saturating_sub(1),
                        cursor_y.saturating_sub(1),
                        cols,
                        rows,
                    ));
                }
            }
        }
        rects
    }

    #[test]
    fn an_unchanged_image_sends_nothing_and_a_moved_one_no_pixels() {
        let mut screen = Screen::new(GraphicsProtocol::Kitty);
        let image = image(1);
        let shown = screen.show(&image, 3);
        assert_eq!((count(&shown, TRANSMIT), count(&shown, PLACE)), (1, 1));
        assert_eq!(screen.show(&image, 3), "");

        let moved = screen.show(&image, 9);
        assert_eq!((count(&moved, TRANSMIT), count(&moved, PLACE)), (0, 1));
        assert_eq!(count(&moved, "a=d"), 0, "the same placement moves");
        assert!(moved.contains("\u{1b}[10;3H"), "{moved}");

        screen.begin(Repaint::Everything);
        let (gone, _) = screen.finish();
        assert_eq!(count(&gone, DELETE_PLACEMENT), 1, "{gone}");

        // Its pixels are still in the terminal.
        let back = screen.show(&image, 3);
        assert_eq!((count(&back, TRANSMIT), count(&back, PLACE)), (0, 1));
    }

    #[test]
    fn a_frame_of_one_window_keeps_the_images_of_everything_else() {
        let mut screen = Screen::new(GraphicsProtocol::Kitty);
        let (left, right, panel) = (image(1), image(2), image(3));
        screen.begin(Repaint::Everything);
        screen.paint(LEFT, &left, 0, 0..4);
        screen.paint(RIGHT, &right, 5, 0..4);
        screen.paint(ImageSurface::Panels, &panel, 10, 0..4);
        assert_eq!(count(&screen.finish().0, PLACE), 3);

        screen.begin(Repaint::Window(WindowId(1)));
        screen.paint(LEFT, &left, 0, 0..4);
        assert_eq!(screen.finish().0, "");

        // The left window scrolled its image away.
        screen.begin(Repaint::Window(WindowId(1)));
        assert_eq!(count(&screen.finish().0, DELETE_PLACEMENT), 1);

        screen.begin(Repaint::Windows);
        assert_eq!(count(&screen.finish().0, DELETE_PLACEMENT), 1);
        assert_eq!(screen.frame.placed.len(), 1, "the panel's image is left");
    }

    #[test]
    fn the_same_image_in_two_places_is_sent_once() {
        let mut screen = Screen::new(GraphicsProtocol::Kitty);
        let image = image(1);
        screen.begin(Repaint::Everything);
        screen.paint(LEFT, &image, 0, 0..4);
        screen.paint(RIGHT, &image, 8, 0..4);
        let (shown, _) = screen.finish();
        assert_eq!((count(&shown, TRANSMIT), count(&shown, PLACE)), (1, 2));
        assert_eq!(placement_rects(&shown), [(2, 0, 4, 4), (2, 8, 4, 4)]);
    }

    #[test]
    fn a_popup_cuts_a_kitty_image_and_hides_the_others() {
        let popup = ScreenRect {
            x: 3,
            y: 5,
            width: 5,
            height: 1,
        };
        let image = image(1);
        let mut screen = Screen::new(GraphicsProtocol::Kitty);
        screen.show(&image, 4);
        screen.begin(Repaint::Everything);
        screen.paint(LEFT, &image, 4, 0..4);
        screen.buffer.note_overlay(popup);
        let (cut, redraw) = screen.finish();
        assert!(!redraw);
        assert_eq!(count(&cut, TRANSMIT), 0, "{cut}");
        // Above, left and below: the popup covers the right edge.
        assert_eq!(
            placement_rects(&cut),
            [(2, 4, 4, 1), (2, 5, 1, 1), (2, 6, 4, 2)]
        );
        assert_eq!(count(&screen.show(&image, 4), DELETE_PLACEMENT), 2);

        for protocol in [GraphicsProtocol::Sixel, GraphicsProtocol::Iterm2] {
            let mut screen = Screen::new(protocol);
            assert_ne!(screen.show(&image, 4), "");
            screen.begin(Repaint::Everything);
            screen.paint(LEFT, &image, 4, 0..4);
            screen.buffer.note_overlay(popup);
            assert_eq!(screen.finish(), (String::new(), true), "{protocol:?}");
        }
    }

    #[test]
    fn text_painted_over_a_bitmap_hides_it() {
        let mut screen = Screen::new(GraphicsProtocol::Sixel);
        let image = image(1);
        screen.show(&image, 4);
        screen.begin(Repaint::Everything);
        screen.paint(LEFT, &image, 4, 0..4);
        screen.buffer.set_text(3, 7, "x", &Style::default());
        assert_eq!(screen.finish(), (String::new(), true));
    }

    #[test]
    fn a_bitmap_that_moves_or_leaves_has_its_old_cells_written_again() {
        for protocol in [GraphicsProtocol::Sixel, GraphicsProtocol::Iterm2] {
            let mut screen = Screen::new(protocol);
            let image = image(1);
            screen.begin(Repaint::Everything);
            screen.paint(LEFT, &image, 4, 0..4);
            let (shown, redraw) = screen.finish();
            assert!(!shown.is_empty() && !redraw, "{protocol:?}");
            assert_eq!(screen.show(&image, 4), "", "{protocol:?}");

            screen.begin(Repaint::Everything);
            screen.paint(LEFT, &image, 5, 0..4);
            let (moved, redraw) = screen.finish();
            assert!(!moved.is_empty() && redraw, "{protocol:?}");

            screen.begin(Repaint::Everything);
            assert_eq!(screen.finish(), (String::new(), true), "{protocol:?}");
            screen.begin(Repaint::Everything);
            assert_eq!(screen.finish(), (String::new(), false), "{protocol:?}");
        }
    }

    #[test]
    fn a_clipped_image_shows_only_its_visible_rows() {
        let image = image(1);
        let mut screen = Screen::new(GraphicsProtocol::Kitty);
        for (visible, source) in [(0..2, "x=0,y=0,w=40,h=40"), (2..4, "x=0,y=40,w=40,h=40")] {
            screen.begin(Repaint::Everything);
            screen.paint(LEFT, &image, 1, visible);
            let (output, _) = screen.finish();
            assert!(output.contains(source), "{output}");
            assert_eq!(placement_rects(&output), [(2, 1, 4, 2)]);
        }
        let mut screen = Screen::new(GraphicsProtocol::Iterm2);
        screen.begin(Repaint::Everything);
        screen.paint(LEFT, &image, 1, 2..4);
        assert!(screen.finish().0.contains("height=2;"));
    }

    #[test]
    fn a_forced_redraw_deletes_and_sends_again() {
        let mut screen = Screen::new(GraphicsProtocol::Kitty);
        let image = image(1);
        screen.show(&image, 4);
        screen.begin(Repaint::Everything);
        screen.paint(LEFT, &image, 4, 0..4);
        screen.frame.commit(&screen.buffer);
        let again = screen.frame.payload(true, &screen.terminal);
        assert_eq!(count(&again, DELETE_IMAGE), 1, "{again}");
        assert_eq!((count(&again, TRANSMIT), count(&again, PLACE)), (1, 1));

        // An image that left the screen is deleted too.
        screen.begin(Repaint::Everything);
        screen.frame.commit(&screen.buffer);
        let gone = screen.frame.payload(true, &screen.terminal);
        assert_eq!(count(&gone, DELETE_IMAGE), 1, "{gone}");
        assert_eq!(count(&gone, PLACE), 0, "{gone}");
        assert!(screen.frame.placed.is_empty() && screen.frame.resident.is_empty());
    }

    #[test]
    fn old_pixels_leave_the_terminal_when_there_are_too_many() {
        let mut screen = Screen::new(GraphicsProtocol::Kitty);
        screen.frame.terminal_budget = 40 * 80 * 4;
        screen.show(&image(1), 0);
        let second = screen.show(&image(2), 0);
        assert!(second.contains("a=d,d=I,i=1,"), "{second}");
        assert_eq!(screen.frame.resident.len(), 1);
        assert_eq!(count(&screen.show(&image(1), 0), TRANSMIT), 1);
    }

    #[test]
    fn in_tmux_text_cells_show_the_image_where_the_text_goes() {
        let mut screen = Screen::new(GraphicsProtocol::Kitty);
        screen.terminal = TerminalGraphics::inside_tmux();
        let image = image(1);
        let named = |screen: &Screen, x: usize, y: usize| {
            let cell = &screen.buffer.cells[y * screen.buffer.width + x];
            (cell.text.clone(), cell.style.fg)
        };
        let shown = screen.show(&image, 4);
        assert_eq!((count(&shown, TRANSMIT), count(&shown, "a=p,U=1,")), (1, 1));
        assert_eq!(count(&shown, "\u{1b}_G"), count(&shown, "\u{1b}\u{1b}_G"));
        assert!(shown.starts_with("\u{1b}Ptmux;"), "no cursor movement");
        let id = screen.frame.resident.values().next().unwrap().id;
        let color = Some(encode::placeholder_color(id));
        assert_eq!(
            named(&screen, 2, 4),
            (encode::placeholder(0, 0).unwrap(), color)
        );
        assert_eq!(
            named(&screen, 5, 7),
            (encode::placeholder(3, 3).unwrap(), color)
        );

        // Moving and clipping are only text, and so is a popup above it.
        screen.buffer.reset(80, 24, &crate::theme::Style::default());
        screen.begin(Repaint::Everything);
        screen.paint(LEFT, &image, 0, 2..4);
        assert_eq!(screen.finish(), (String::new(), false));
        assert_eq!(named(&screen, 2, 0).0, encode::placeholder(2, 0).unwrap());

        // The cells keep naming the same image when it is sent once more.
        for again in [false, true] {
            screen.begin(Repaint::Window(WindowId(2)));
            screen.frame.commit(&screen.buffer);
            if !again {
                screen.frame.resend_in_text();
            }
            let sent = screen.frame.payload(again, &screen.terminal);
            assert_eq!(count(&sent, TRANSMIT), 1, "{sent}");
            assert!(sent.contains(&format!("i={id},")), "{sent}");
            assert_eq!(count(&sent, DELETE_IMAGE), usize::from(again));
        }
    }

    #[test]
    fn in_tmux_an_image_that_waits_to_be_sent_again_is_deleted_too() {
        let mut screen = Screen::new(GraphicsProtocol::Kitty);
        screen.terminal = TerminalGraphics::inside_tmux();
        screen.show(&image(1), 0);
        screen.frame.resend_in_text();
        let mut left = String::new();
        screen.frame.forget(&screen.terminal, &mut left);
        assert_eq!(count(&left, DELETE_IMAGE), 1, "{left}");
        left.clear();
        screen.frame.forget(&screen.terminal, &mut left);
        assert_eq!(left, "", "the terminal has none any more");
    }

    #[test]
    fn in_tmux_an_image_goes_on_where_the_marks_end() {
        let mut screen = Screen::new(GraphicsProtocol::Kitty);
        screen.terminal = TerminalGraphics::inside_tmux();
        screen.buffer = RenderBuffer::new(330, 20, &Style::default());
        screen.cols = 320;
        screen.show(&image(1), 0);
        let row = &screen.buffer.cells[330..660];
        assert_eq!(row[2 + 296].text, encode::placeholder(1, 296).unwrap());
        for col in 297..320 {
            assert_eq!(row[2 + col].text, encode::NEXT_PLACEHOLDER, "{col}");
            assert_eq!(row[2 + col].style.fg, row[2].style.fg, "{col}");
        }
        assert_eq!(row[2 + 320].text, " ");
    }

    #[test]
    fn in_tmux_the_last_column_continues_the_image_to_its_left() {
        let mut screen = Screen::new(GraphicsProtocol::Kitty);
        screen.terminal = TerminalGraphics::inside_tmux();
        for (width, texts) in [
            (
                6,
                vec![
                    encode::placeholder(1, 2).unwrap(),
                    encode::NEXT_PLACEHOLDER.into(),
                ],
            ),
            (3, vec![" ".to_string()]),
        ] {
            screen.buffer = RenderBuffer::new(width, 20, &Style::default());
            screen.show(&image(1), 0);
            let row = &screen.buffer.cells[width..2 * width];
            let last: Vec<_> = row[width - texts.len()..]
                .iter()
                .map(|cell| cell.text.to_string())
                .collect();
            assert_eq!(last, texts, "{width}");
        }
    }

    #[test]
    fn cells_flushed_between_frames_leave_images_alone() {
        let mut screen = Screen::new(GraphicsProtocol::Kitty);
        screen.show(&image(1), 4);
        assert_eq!(screen.frame.payload(false, &screen.terminal), "");
        assert_eq!(screen.frame.placed.len(), 1);
    }
}
