//! Kitty, iTerm2 and Sixel bytes for one image.
//!
//! `ratatui-image` paints through ratatui widgets, and `viuer` writes straight
//! to stdout with its own cursor and detection. Neither can share Red's diffed
//! cell grid and placement ids, so the encoders are written here.

use base64::Engine as _;
use image::ImageEncoder as _;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct KittySourceRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// Source rectangle for the visible slice of an image, in transmitted pixels.
///
/// `None` means the whole image is on screen and no crop is required.
pub(crate) fn kitty_source_rect(
    pixel_w: u32,
    pixel_h: u32,
    total_rows: u16,
    first_index: u16,
    visible_rows: u16,
) -> Option<KittySourceRect> {
    if total_rows == 0 || visible_rows == 0 || pixel_h == 0 {
        return None;
    }
    if first_index == 0 && visible_rows >= total_rows {
        return None;
    }
    // Rows rarely hold a whole number of pixels, so round the two edges and not
    // the height of a row. That error would grow with every visible row.
    let edge = |row: u16| {
        let row = u64::from(row.min(total_rows));
        let pixels = row * u64::from(pixel_h) / u64::from(total_rows);
        u32::try_from(pixels).unwrap_or(pixel_h)
    };
    let y = edge(first_index).min(pixel_h - 1);
    let h = edge(first_index.saturating_add(visible_rows))
        .saturating_sub(y)
        .max(1);
    Some(KittySourceRect {
        x: 0,
        y,
        w: pixel_w.max(1),
        h,
    })
}

pub(crate) fn kitty_transmit(id: u32, rgba: &[u8], width: u32, height: u32) -> String {
    let payload = base64::engine::general_purpose::STANDARD.encode(rgba);
    chunk_kitty(&format!("a=t,f=32,s={width},v={height},i={id}"), &payload)
}

pub(crate) fn kitty_place(
    id: u32,
    placement_id: u32,
    cols: u16,
    rows: u16,
    source: Option<KittySourceRect>,
) -> String {
    let mut control = format!("a=p,i={id},p={placement_id}");
    if let Some(source) = source {
        control.push_str(&format!(
            ",x={},y={},w={},h={}",
            source.x, source.y, source.w, source.h
        ));
    }
    control.push_str(&format!(",c={cols},r={rows},q=2,z=-1"));
    format!("\u{1b}_G{control}\u{1b}\\")
}

/// Splits a transmission into the chunks the protocol allows. Every chunk asks
/// for silence (`q=2`): a terminal may answer any of them, and Red would read
/// that answer as typed text.
fn chunk_kitty(control: &str, payload: &str) -> String {
    const CHUNK: usize = 4096;
    let mut out = String::with_capacity(payload.len() + payload.len() / CHUNK * 16 + 64);
    let mut rest = payload;
    let mut control = format!("{control},");
    loop {
        // Base64 is ASCII, so any index is a character boundary.
        let (chunk, tail) = rest.split_at(rest.len().min(CHUNK));
        let more = u8::from(!tail.is_empty());
        out.push_str(&format!("\u{1b}_G{control}q=2,m={more};{chunk}\u{1b}\\"));
        if tail.is_empty() {
            return out;
        }
        rest = tail;
        control.clear();
    }
}

pub(crate) fn kitty_delete_placement(image_id: u32, placement_id: u32) -> String {
    // Lowercase `d=i` removes one placement and keeps the transmitted pixels.
    format!("\u{1b}_Ga=d,d=i,i={image_id},p={placement_id},q=2\u{1b}\\")
}

/// Uppercase `d=I` also frees the pixels.
pub(crate) fn kitty_delete_image(image_id: u32) -> String {
    format!("\u{1b}_Ga=d,d=I,i={image_id},q=2\u{1b}\\")
}

pub(crate) fn iterm_transmit(rgba: &[u8], width: u32, height: u32, cols: u16, rows: u16) -> String {
    let mut png = Vec::new();
    let encoded = image::codecs::png::PngEncoder::new(&mut png).write_image(
        rgba,
        width.max(1),
        height.max(1),
        image::ExtendedColorType::Rgba8,
    );
    if encoded.is_err() {
        return String::new();
    }
    let payload = base64::engine::general_purpose::STANDARD.encode(&png);
    format!(
        "\u{1b}]1337;File=inline=1;width={cols};height={rows};preserveAspectRatio=1:{payload}\u{7}"
    )
}

pub(crate) fn crop_rgba(
    rgba: &[u8],
    width: u32,
    height: u32,
    source: Option<KittySourceRect>,
) -> (u32, u32, Vec<u8>) {
    let Some(source) = source else {
        return (width.max(1), height.max(1), rgba.to_vec());
    };
    if width == 0 || height == 0 || source.w == 0 || source.h == 0 {
        return (width.max(1), height.max(1), rgba.to_vec());
    }
    let x = source.x.min(width.saturating_sub(1));
    let y = source.y.min(height.saturating_sub(1));
    let crop_w = source.w.min(width - x).max(1);
    let crop_h = source.h.min(height - y).max(1);
    let mut cropped = Vec::with_capacity((crop_w * crop_h * 4) as usize);
    for row in y..y + crop_h {
        let start = ((row * width + x) * 4) as usize;
        let end = start + (crop_w * 4) as usize;
        if let Some(slice) = rgba.get(start..end) {
            cropped.extend_from_slice(slice);
        }
    }
    (crop_w, crop_h, cropped)
}

pub(crate) fn sixel_transmit(rgba: &[u8], width: usize, height: usize) -> String {
    if width == 0 || height == 0 {
        return String::new();
    }
    let mut ids = vec![0u16; width * height];
    let mut used = [false; 216];
    for (index, id_slot) in ids.iter_mut().enumerate() {
        let pixel = index * 4;
        let id = color_id(
            rgba.get(pixel).copied().unwrap_or(0),
            rgba.get(pixel + 1).copied().unwrap_or(0),
            rgba.get(pixel + 2).copied().unwrap_or(0),
        );
        *id_slot = id;
        used[id as usize] = true;
    }
    // Without the 1:1, terminals draw a pixel twice as high as wide.
    let mut out = format!("\u{1b}P0;1;0q\"1;1;{width};{height}");
    for id in 0..216u16 {
        if !used[id as usize] {
            continue;
        }
        let (red, green, blue) = color_of(id);
        out.push_str(&format!(
            "#{id};2;{};{};{}",
            u16::from(red) * 100 / 255,
            u16::from(green) * 100 / 255,
            u16::from(blue) * 100 / 255
        ));
    }
    let mut band_start = 0;
    while band_start < height {
        let band_height = (height - band_start).min(6);
        let mut in_band = [false; 216];
        for id in &ids[band_start * width..(band_start + band_height) * width] {
            in_band[usize::from(*id)] = true;
        }
        for id in (0..216u16).filter(|id| in_band[usize::from(*id)]) {
            out.push_str(&format!("#{id}"));
            let mut col = 0;
            while col < width {
                let bits = |column: usize| {
                    let mut bits = 0u8;
                    for row in 0..band_height {
                        if ids[(band_start + row) * width + column] == id {
                            bits |= 1 << row;
                        }
                    }
                    bits
                };
                let value = bits(col);
                let mut run = 1;
                while col + run < width && bits(col + run) == value && run < 255 {
                    run += 1;
                }
                let sixel = char::from(0x3f + value);
                if run >= 3 {
                    out.push('!');
                    out.push_str(&run.to_string());
                    out.push(sixel);
                } else {
                    for _ in 0..run {
                        out.push(sixel);
                    }
                }
                col += run;
            }
            out.push('$');
        }
        band_start += 6;
        // A line break after the last band could scroll the screen.
        if band_start < height {
            out.push('-');
        }
    }
    out.push_str("\u{1b}\\");
    out
}

fn color_id(red: u8, green: u8, blue: u8) -> u16 {
    u16::from(quantize(red)) * 36 + u16::from(quantize(green)) * 6 + u16::from(quantize(blue))
}

fn quantize(channel: u8) -> u8 {
    ((u16::from(channel) * 5) / 255) as u8
}

fn color_of(id: u16) -> (u8, u8, u8) {
    let red = (id / 36) as u8;
    let green = ((id / 6) % 6) as u8;
    let blue = (id % 6) as u8;
    (red * 51, green * 51, blue * 51)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cropped_placement_keeps_pixels_per_row_as_the_scroll_offset_changes() {
        let pixel_h = 120u32;
        let total_rows = 12u16;
        let visible = 5u16;
        let per_row = pixel_h / u32::from(total_rows);
        let mut heights = Vec::new();
        for first in [0u16, 2, 4, 7] {
            let source = kitty_source_rect(80, pixel_h, total_rows, first, visible)
                .expect("a partial slice is cropped");
            assert_eq!(source.y, u32::from(first) * per_row, "{source:?}");
            assert_eq!(source.h, u32::from(visible) * per_row, "{source:?}");
            heights.push(source.h);
        }
        assert!(heights.windows(2).all(|pair| pair[0] == pair[1]));
    }

    #[test]
    fn every_kitty_chunk_asks_for_no_reply_and_together_they_carry_the_pixels() {
        let rgba: Vec<u8> = (0..64 * 64 * 4).map(|byte| byte as u8).collect();
        let sent = kitty_transmit(7, &rgba, 64, 64);
        let chunks: Vec<_> = sent
            .split_terminator("\u{1b}\\")
            .map(|chunk| {
                chunk
                    .strip_prefix("\u{1b}_G")
                    .unwrap()
                    .split_once(';')
                    .unwrap()
            })
            .collect();
        assert!(chunks.len() > 2);
        assert!(chunks[0].0.starts_with("a=t,f=32,s=64,v=64,i=7,"));
        let mut payload = String::new();
        for (index, (control, data)) in chunks.iter().enumerate() {
            assert!(control.contains("q=2"), "{control}");
            let more = if index + 1 == chunks.len() {
                "m=0"
            } else {
                "m=1"
            };
            assert!(control.ends_with(more), "{control}");
            assert!(data.len() <= 4096);
            payload.push_str(data);
        }
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(payload)
            .unwrap();
        assert_eq!(decoded, rgba);
        assert!(kitty_place(7, 1, 4, 2, None).contains("q=2,z=-1"));
    }

    #[test]
    fn sixel_and_iterm_payloads_carry_the_image() {
        let red = [255, 0, 0, 255];
        let sixel = sixel_transmit(&red, 1, 1);
        assert!(sixel.starts_with("\u{1b}P0;1;0q\"1;1;1;1#"));
        assert!(sixel.ends_with("\u{1b}\\"));
        // Bands of six rows, and no line break after the last one.
        let two_bands = sixel_transmit(&red.repeat(40 * 12), 40, 12);
        assert!(two_bands.starts_with("\u{1b}P0;1;0q\"1;1;40;12#"));
        assert!(
            two_bands.ends_with("#180!40~$-#180!40~$\u{1b}\\"),
            "{two_bands:?}"
        );

        let iterm = iterm_transmit(&red, 1, 1, 2, 2);
        assert!(iterm.starts_with("\u{1b}]1337;File=inline=1;"));
        assert!(iterm.contains("width=2"));
        assert!(iterm.ends_with('\u{7}'));
    }

    #[test]
    fn a_crop_reaches_the_bottom_when_rows_hold_a_fraction_of_a_pixel() {
        // 300 pixels over 16 rows are 18.75 for each row.
        for first in 1..16 {
            let below = kitty_source_rect(600, 300, 16, first, 16 - first).unwrap();
            assert_eq!(below.y + below.h, 300, "{first} rows above the view");
            let above = kitty_source_rect(600, 300, 16, 0, first).unwrap();
            assert_eq!((above.y, above.h), (0, below.y), "the parts meet");
            let exact = f64::from(16 - first) * 18.75;
            assert!((f64::from(below.h) - exact).abs() <= 1.0);
        }
        // Fewer pixels than rows still leave something to draw.
        let tiny = kitty_source_rect(4, 2, 16, 15, 1).unwrap();
        assert_eq!((tiny.y, tiny.h), (1, 1));
    }
}
