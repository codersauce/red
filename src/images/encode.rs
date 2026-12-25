//! Kitty, iTerm2 and Sixel bytes for one image.
//!
//! `ratatui-image` paints through ratatui widgets, and `viuer` writes straight
//! to stdout with its own cursor and detection. Neither can share Red's diffed
//! cell grid and placement ids, so the encoders are written here.

use base64::Engine as _;
use image::ImageEncoder as _;

use crate::color::Color;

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

/// Prepares an image that text cells show, wherever they end up on the screen.
/// See [`placeholder`].
pub(crate) fn kitty_place_in_text(id: u32, cols: u16, rows: u16) -> String {
    format!("\u{1b}_Ga=p,U=1,i={id},c={cols},r={rows},q=2\u{1b}\\")
}

/// The text of the cell that shows one cell of an image. The marks above the
/// character name the row and the column, its color names the image.
pub(crate) fn placeholder(row: u16, col: u16) -> Option<String> {
    Some(String::from_iter([
        '\u{10EEEE}',
        position_mark(row)?,
        position_mark(col)?,
    ]))
}

/// A cell that continues the image cell to its left, for columns without a mark. And for
/// the last one of the screen: Red draws with line wrapping off, and tmux then puts marks
/// there on the cell before it.
pub(crate) const NEXT_PLACEHOLDER: &str = "\u{10EEEE}";

pub(crate) fn placeholder_color(id: u32) -> Color {
    let [_, r, g, b] = id.to_be_bytes();
    Color::Rgb { r, g, b }
}

/// The combining marks that stand for 0, 1, 2 and so on in the Kitty protocol.
#[rustfmt::skip]
const POSITION_MARKS: &[(u32, u32)] = &[
    (0x0305, 0x0305), (0x030d, 0x030d), (0x030e, 0x030e), (0x0310, 0x0310),
    (0x0312, 0x0312), (0x033d, 0x033f), (0x0346, 0x0346), (0x034a, 0x034c),
    (0x0350, 0x0352), (0x0357, 0x0357), (0x035b, 0x035b), (0x0363, 0x036f),
    (0x0483, 0x0487), (0x0592, 0x0595), (0x0597, 0x0599), (0x059c, 0x05a1),
    (0x05a8, 0x05a9), (0x05ab, 0x05ac), (0x05af, 0x05af), (0x05c4, 0x05c4),
    (0x0610, 0x0617), (0x0657, 0x065b), (0x065d, 0x065e), (0x06d6, 0x06dc),
    (0x06df, 0x06e2), (0x06e4, 0x06e4), (0x06e7, 0x06e8), (0x06eb, 0x06ec),
    (0x0730, 0x0730), (0x0732, 0x0733), (0x0735, 0x0736), (0x073a, 0x073a),
    (0x073d, 0x073d), (0x073f, 0x0741), (0x0743, 0x0743), (0x0745, 0x0745),
    (0x0747, 0x0747), (0x0749, 0x074a), (0x07eb, 0x07f1), (0x07f3, 0x07f3),
    (0x0816, 0x0819), (0x081b, 0x0823), (0x0825, 0x0827), (0x0829, 0x082d),
    (0x0951, 0x0951), (0x0953, 0x0954), (0x0f82, 0x0f83), (0x0f86, 0x0f87),
    (0x135d, 0x135f), (0x17dd, 0x17dd), (0x193a, 0x193a), (0x1a17, 0x1a17),
    (0x1a75, 0x1a7c), (0x1b6b, 0x1b6b), (0x1b6d, 0x1b73), (0x1cd0, 0x1cd2),
    (0x1cda, 0x1cdb), (0x1ce0, 0x1ce0), (0x1dc0, 0x1dc1), (0x1dc3, 0x1dc9),
    (0x1dcb, 0x1dcc), (0x1dd1, 0x1de6), (0x1dfe, 0x1dfe), (0x20d0, 0x20d1),
    (0x20d4, 0x20d7), (0x20db, 0x20dc), (0x20e1, 0x20e1), (0x20e7, 0x20e7),
    (0x20e9, 0x20e9), (0x20f0, 0x20f0), (0x2cef, 0x2cf1), (0x2de0, 0x2dff),
    (0xa66f, 0xa66f), (0xa67c, 0xa67d), (0xa6f0, 0xa6f1), (0xa8e0, 0xa8f1),
    (0xaab0, 0xaab0), (0xaab2, 0xaab3), (0xaab7, 0xaab8), (0xaabe, 0xaabf),
    (0xaac1, 0xaac1), (0xfe20, 0xfe26), (0x10a0f, 0x10a0f), (0x10a38, 0x10a38),
    (0x1d185, 0x1d189), (0x1d1aa, 0x1d1ad), (0x1d242, 0x1d244),
];

fn position_mark(index: u16) -> Option<char> {
    let mut left = u32::from(index);
    for (first, last) in POSITION_MARKS {
        let count = last - first + 1;
        if left < count {
            return char::from_u32(first + left);
        }
        left -= count;
    }
    None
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
    fn every_cell_of_an_image_has_its_own_text_of_one_cell() {
        let marks: Vec<_> = (0..u16::MAX).map_while(position_mark).collect();
        assert_eq!(marks.len(), 297);
        assert_eq!(marks[..3], ['\u{305}', '\u{30d}', '\u{30e}']);
        assert_eq!(marks[296], '\u{1d244}');
        for (index, mark) in marks.iter().enumerate() {
            assert!(!marks[..index].contains(mark));
            let text = placeholder(index as u16, 0).unwrap();
            assert_eq!(crate::unicode_utils::display_width(&text), 1);
        }
        assert_eq!(placeholder(297, 0), None);
        let color = Color::Rgb { r: 1, g: 2, b: 3 };
        assert_eq!(placeholder_color(0x0001_0203), color);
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
