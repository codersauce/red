//! Decoded pixels: fitting them into cells, resampling, and half-block cells.

use std::{
    collections::VecDeque,
    sync::{Arc, OnceLock, Weak},
};

use super::{CellPixels, PixelSize};
use crate::color::Color;

#[derive(Debug, Clone)]
pub(crate) struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    content_hash: OnceLock<u64>,
}

impl DecodedImage {
    pub(crate) fn new(width: u32, height: u32, rgba: Vec<u8>) -> Self {
        Self {
            width,
            height,
            rgba,
            content_hash: OnceLock::new(),
        }
    }

    pub(crate) fn size(&self) -> PixelSize {
        PixelSize {
            width: self.width,
            height: self.height,
        }
    }

    /// Hashing a large image takes milliseconds, so the thread that decoded it
    /// asks first.
    pub(crate) fn content_hash(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        *self.content_hash.get_or_init(|| {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            (self.width, self.height).hash(&mut hasher);
            self.rgba.hash(&mut hasher);
            hasher.finish()
        })
    }
}

/// Two samples per column and row, ready to paint as quadrant cells.
struct HalfblockGrid {
    source: Weak<DecodedImage>,
    cols: u16,
    rows: u16,
    samples: Arc<DecodedImage>,
}

/// Sampled grids for recent image and size pairs, so that redraws, documents
/// and splits don't sample again.
#[derive(Default)]
pub(crate) struct HalfblockCache(VecDeque<HalfblockGrid>);

impl HalfblockCache {
    const LIMIT: usize = 16;

    pub(crate) fn samples(
        &mut self,
        image: &Arc<DecodedImage>,
        cols: u16,
        rows: u16,
    ) -> Arc<DecodedImage> {
        let source = Arc::downgrade(image);
        if let Some(grid) = self
            .0
            .iter()
            .find(|grid| grid.source.ptr_eq(&source) && grid.cols == cols && grid.rows == rows)
        {
            return Arc::clone(&grid.samples);
        }
        let _span = crate::perf::PerfSpan::start("markdown_images:text_samples");
        let width = u32::from(cols).saturating_mul(2).max(1);
        let height = u32::from(rows).saturating_mul(2).max(1);
        let samples = Arc::new(DecodedImage::new(
            width,
            height,
            resample_rgba(image, width, height),
        ));
        if self.0.len() == Self::LIMIT {
            self.0.pop_front();
        }
        self.0.push_back(HalfblockGrid {
            source,
            cols,
            rows,
            samples: Arc::clone(&samples),
        });
        samples
    }
}

/// Cell grid that preserves aspect ratio.
///
/// Terminal cells are about twice as tall as they are wide, and each
/// half-block row carries two pixels. `rows` is capped by `max_rows`.
pub(crate) fn image_cell_grid(
    pixel_w: u32,
    pixel_h: u32,
    max_cols: usize,
    max_rows: usize,
    cell: CellPixels,
) -> (u16, u16) {
    if pixel_w == 0 || pixel_h == 0 || max_cols == 0 || max_rows == 0 {
        return (0, 0);
    }
    let max_cols = max_cols.min(usize::from(u16::MAX));
    let max_rows = max_rows.min(64);
    let cell_w = u64::from(cell.width.max(1));
    let cell_h = u64::from(cell.height.max(1));
    // Use the full viewport width when the picture is at least that wide.
    // A narrower picture stays at its pixel width so a tiny icon is not stretched
    // across the window.
    let mut cols = max_cols.min(pixel_w as usize).max(1);
    let mut rows = ((u64::from(pixel_h) * cols as u64 * cell_w) / (u64::from(pixel_w) * cell_h))
        .max(1) as usize;
    if rows > max_rows {
        rows = max_rows;
        cols = ((rows as u64 * u64::from(pixel_w) * cell_h) / (u64::from(pixel_h) * cell_w)).max(1)
            as usize;
        cols = cols.min(max_cols).max(1);
    }
    (cols as u16, rows.min(max_rows).max(1) as u16)
}

/// Pixel size of a graphics payload. Never larger than the source, and never
/// a cell-count bitmap. Kitty `c`/`r` fit this raster into the cell rectangle.
pub(crate) fn graphics_pixel_size(
    image: &DecodedImage,
    cols: u16,
    rows: u16,
    cell: CellPixels,
) -> (u32, u32) {
    let max_w = u32::from(cols)
        .saturating_mul(u32::from(cell.width.max(1)))
        .clamp(1, 4096);
    let max_h = u32::from(rows)
        .saturating_mul(u32::from(cell.height.max(1)))
        .clamp(1, 4096);
    fit_inside(image.width, image.height, max_w, max_h)
}

/// Pixel size of a Sixel image. A terminal draws its pixels one to one, so it has to
/// fill the cells itself.
pub(crate) fn sixel_pixel_size(cols: u16, rows: u16, cell: CellPixels) -> (u32, u32) {
    let pixels = |cells: u16, size: u16| (u32::from(cells) * u32::from(size)).clamp(1, 4096);
    (pixels(cols, cell.width), pixels(rows, cell.height))
}

/// One text cell. Quadrant block elements (same Unicode block as `▀`) give a
/// 2×2 sample. Sextants stay unused: the Legacy Computing block is missing
/// from many fonts, including some Nerd Fonts.
pub(crate) fn quadrant_cell(grid: &DecodedImage, col: u32, row: u32) -> (char, Color, Color) {
    let samples = [
        grid_pixel(grid, col * 2, row * 2),
        grid_pixel(grid, col * 2 + 1, row * 2),
        grid_pixel(grid, col * 2, row * 2 + 1),
        grid_pixel(grid, col * 2 + 1, row * 2 + 1),
    ];
    let mut darkest = samples[0];
    let mut lightest = samples[0];
    for sample in samples {
        if luminance(sample) < luminance(darkest) {
            darkest = sample;
        }
        if luminance(sample) > luminance(lightest) {
            lightest = sample;
        }
    }
    if color_distance(darkest, lightest) < 24 * 24 {
        return (
            ' ',
            Color::Rgb {
                r: lightest[0],
                g: lightest[1],
                b: lightest[2],
            },
            Color::Rgb {
                r: darkest[0],
                g: darkest[1],
                b: darkest[2],
            },
        );
    }
    let mut mask = 0u8;
    for (bit, sample) in samples.iter().enumerate() {
        if color_distance(*sample, lightest) <= color_distance(*sample, darkest) {
            mask |= 1 << bit;
        }
    }
    (
        quadrant_char(mask),
        Color::Rgb {
            r: lightest[0],
            g: lightest[1],
            b: lightest[2],
        },
        Color::Rgb {
            r: darkest[0],
            g: darkest[1],
            b: darkest[2],
        },
    )
}

fn quadrant_char(mask: u8) -> char {
    match mask & 0b1111 {
        0b0001 => '▘',
        0b0010 => '▝',
        0b0100 => '▖',
        0b1000 => '▗',
        0b0011 => '▀',
        0b1100 => '▄',
        0b0101 => '▌',
        0b1010 => '▐',
        0b1001 => '▚',
        0b0110 => '▞',
        0b0111 => '▛',
        0b1011 => '▜',
        0b1101 => '▙',
        0b1110 => '▟',
        0b1111 => '█',
        _ => ' ',
    }
}

fn grid_pixel(grid: &DecodedImage, x: u32, y: u32) -> [u8; 3] {
    if grid.width == 0 || grid.height == 0 {
        return [0, 0, 0];
    }
    let x = x.min(grid.width - 1);
    let y = y.min(grid.height - 1);
    let index = ((y * grid.width + x) * 4) as usize;
    let pixel = grid.rgba.get(index..index + 4).unwrap_or(&[0, 0, 0, 255]);
    [pixel[0], pixel[1], pixel[2]]
}

fn luminance(pixel: [u8; 3]) -> u16 {
    u16::from(pixel[0]) * 3 + u16::from(pixel[1]) * 6 + u16::from(pixel[2])
}

fn color_distance(left: [u8; 3], right: [u8; 3]) -> u32 {
    let red = i32::from(left[0]) - i32::from(right[0]);
    let green = i32::from(left[1]) - i32::from(right[1]);
    let blue = i32::from(left[2]) - i32::from(right[2]);
    (red * red + green * green + blue * blue) as u32
}

fn fit_inside(src_w: u32, src_h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    let max_w = max_w.max(1);
    let max_h = max_h.max(1);
    if src_w == 0 || src_h == 0 {
        return (1, 1);
    }
    let width = src_w.min(max_w).max(1);
    let height = src_h.min(max_h).max(1);
    if u64::from(src_w) * u64::from(height) > u64::from(src_h) * u64::from(width) {
        let height = ((u64::from(width) * u64::from(src_h)) / u64::from(src_w).max(1))
            .clamp(1, u64::from(max_h)) as u32;
        (width, height)
    } else {
        let width = ((u64::from(height) * u64::from(src_w)) / u64::from(src_h).max(1))
            .clamp(1, u64::from(max_w)) as u32;
        (width, height)
    }
}

pub(crate) fn resample_rgba(image: &DecodedImage, width: u32, height: u32) -> Vec<u8> {
    let width = width.max(1);
    let height = height.max(1);
    if image.width == 0 || image.height == 0 {
        return vec![0; (width * height * 4) as usize];
    }
    if width == image.width && height == image.height {
        return image.rgba.clone();
    }
    let Some(buffer) = image::RgbaImage::from_raw(image.width, image.height, image.rgba.clone())
    else {
        return nearest_rgba(image, width, height);
    };
    // Lanczos when shrinking, Catmull-Rom for a larger raster. Only Sixel needs that.
    let filter = if width < image.width || height < image.height {
        image::imageops::FilterType::Lanczos3
    } else {
        image::imageops::FilterType::CatmullRom
    };
    image::imageops::resize(&buffer, width, height, filter).into_raw()
}

fn nearest_rgba(image: &DecodedImage, width: u32, height: u32) -> Vec<u8> {
    let mut rgba = vec![0u8; (width * height * 4) as usize];
    for y in 0..height {
        for x in 0..width {
            let sx = (u64::from(x) * u64::from(image.width) / u64::from(width))
                .min(u64::from(image.width.saturating_sub(1))) as u32;
            let sy = (u64::from(y) * u64::from(image.height) / u64::from(height))
                .min(u64::from(image.height.saturating_sub(1))) as u32;
            let from = ((sy * image.width + sx) * 4) as usize;
            let to = ((y * width + x) * 4) as usize;
            if let Some(pixel) = image.rgba.get(from..from + 4) {
                rgba[to..to + 4].copy_from_slice(pixel);
            }
        }
    }
    rgba
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserves_rows_from_aspect_ratio_and_caps_height() {
        let (cols, rows) = image_cell_grid(200, 100, 80, 16, CellPixels::default());
        assert_eq!(rows, 16);
        assert_eq!(cols, 64);

        let (cols, rows) = image_cell_grid(100, 400, 80, 16, CellPixels::default());
        assert_eq!(rows, 16);
        assert_eq!(cols, 8);

        let (_, rows) = image_cell_grid(2, 2, 80, 16, CellPixels::default());
        assert_eq!(rows, 1);
        assert_eq!(
            image_cell_grid(0, 10, 80, 16, CellPixels::default()),
            (0, 0)
        );
    }

    #[test]
    fn resampling_mixes_neighbors_instead_of_copying_one_pixel() {
        let image = DecodedImage::new(
            2,
            2,
            vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
            ],
        );
        let nearest = nearest_rgba(&image, 1, 1);
        let mixed = resample_rgba(&image, 1, 1);
        assert_eq!(&nearest[..3], &[255, 0, 0]);
        assert_ne!(&mixed[..3], &[255, 0, 0]);
        let grid = DecodedImage::new(
            2,
            2,
            vec![
                255, 0, 0, 255, 255, 0, 0, 255, 0, 0, 255, 255, 0, 0, 255, 255,
            ],
        );
        let (glyph, fg, bg) = quadrant_cell(&grid, 0, 0);
        assert_eq!(glyph, '▀');
        assert_eq!(fg, Color::Rgb { r: 255, g: 0, b: 0 });
        assert_eq!(bg, Color::Rgb { r: 0, g: 0, b: 255 });
    }

    #[test]
    fn graphics_rasters_use_cell_pixels_not_cell_counts() {
        let image = DecodedImage::new(80, 40, vec![200; 80 * 40 * 4]);
        let cell = CellPixels::measured(10, 20);
        // 4 columns by 2 rows are 40x40 pixels, which fit the image as 40x20.
        assert_eq!(graphics_pixel_size(&image, 4, 2, cell), (40, 20));
        // Nothing scales a Sixel image, so it has the size of its cells, also if that is
        // more than its own.
        assert_eq!(sixel_pixel_size(20, 5, cell), (200, 100));
    }

    #[test]
    fn halfblock_samples_are_reused_for_each_image_and_size() {
        let mut cache = HalfblockCache::default();
        let first = Arc::new(DecodedImage::new(2, 2, vec![255; 16]));
        let mut rgba = first.rgba.clone();
        rgba[4] = 0;
        let second = Arc::new(DecodedImage::new(2, 2, rgba));
        assert_ne!(first.content_hash(), second.content_hash());
        let samples = cache.samples(&first, 1, 1);
        let other = cache.samples(&second, 1, 1);
        assert_ne!(samples.rgba, other.rgba);
        assert_eq!(cache.samples(&first, 2, 1).width, 4);
        assert!(Arc::ptr_eq(&samples, &cache.samples(&first, 1, 1)));
        assert!(Arc::ptr_eq(&other, &cache.samples(&second, 1, 1)));
    }
}
