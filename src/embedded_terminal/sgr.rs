//! Turns Ghostty's VT-formatted text into plain text plus style ranges.
//!
//! Only SGR changes the result. Other escape sequences are dropped, so a transcript
//! never contains control characters a program chose.

use std::ops::Range;

use crate::{color::Color, theme::Style};

/// Attributes that resolve to a Red style once the cell's colors are known.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct Attributes {
    pub fg: Option<Color>,
    pub bg: Option<Color>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub faint: bool,
    pub inverse: bool,
    pub invisible: bool,
}

impl Attributes {
    /// `default` supplies the colors behind an inverted, faint or hidden cell.
    pub fn resolve(&self, default: (Color, Color)) -> Style {
        let (mut fg, mut bg) = (self.fg, self.bg);
        if self.inverse {
            (fg, bg) = (Some(bg.unwrap_or(default.1)), Some(fg.unwrap_or(default.0)));
        }
        if self.faint {
            fg = Some(midpoint(fg.unwrap_or(default.0), bg.unwrap_or(default.1)));
        }
        if self.invisible {
            fg = Some(bg.unwrap_or(default.1));
        }
        Style {
            fg,
            bg,
            bold: self.bold,
            italic: self.italic,
            underline: self.underline,
        }
    }
}

fn midpoint(a: Color, b: Color) -> Color {
    let channels = |color| match color {
        Color::Rgb { r, g, b } | Color::Rgba { r, g, b, .. } => [r, g, b],
    };
    let ([ar, ag, ab], [br, bg, bb]) = (channels(a), channels(b));
    Color::Rgb {
        r: ar.midpoint(br),
        g: ag.midpoint(bg),
        b: ab.midpoint(bb),
    }
}

/// `palette` resolves indexed colors. Unstyled text gets no span.
#[cfg_attr(not(feature = "terminal"), allow(dead_code))]
pub(super) fn parse(
    input: &str,
    default: (Color, Color),
    palette: impl Fn(u8) -> Color,
) -> (String, Vec<(Range<usize>, Style)>) {
    let mut text = String::with_capacity(input.len());
    let mut spans: Vec<(Range<usize>, Style)> = Vec::new();
    let mut attributes = Attributes::default();
    let mut rest = input;
    while !rest.is_empty() {
        let plain = rest.find('\x1b').unwrap_or(rest.len());
        let start = text.len();
        text.extend(
            rest[..plain]
                .chars()
                .filter(|c| *c == '\n' || !c.is_control()),
        );
        if text.len() > start && attributes != Attributes::default() {
            let style = attributes.resolve(default);
            match spans.last_mut() {
                Some((range, last)) if range.end == start && *last == style => {
                    range.end = text.len();
                }
                _ => spans.push((start..text.len(), style)),
            }
        }
        rest = &rest[plain..];
        if rest.is_empty() {
            break;
        }
        let (length, sgr) = escape_sequence(rest);
        if let Some(parameters) = sgr {
            apply(&mut attributes, parameters, &palette);
        }
        rest = &rest[length..];
    }
    (text, spans)
}

/// Length of the escape sequence at the start of `input`, and its SGR parameters.
fn escape_sequence(input: &str) -> (usize, Option<&str>) {
    let bytes = input.as_bytes();
    match bytes.get(1) {
        Some(b'[') => {
            let Some(end) = bytes[2..].iter().position(|b| (0x40..=0x7e).contains(b)) else {
                return (input.len(), None);
            };
            let parameters = &input[2..2 + end];
            (3 + end, (bytes[2 + end] == b'm').then_some(parameters))
        }
        // Strings (OSC, DCS, APC, PM, SOS) run to BEL or ST.
        Some(b']' | b'P' | b'_' | b'^' | b'X') => {
            let bell = input.find('\x07').map(|at| at + 1);
            let st = input[2..].find("\x1b\\").map(|at| at + 4);
            (
                [bell, st]
                    .into_iter()
                    .flatten()
                    .min()
                    .unwrap_or(input.len()),
                None,
            )
        }
        // Intermediate bytes, as in the charset selection `ESC ( B`, then a final one.
        Some(0x20..=0x2f) => {
            let end = bytes[2..].iter().position(|b| !(0x20..=0x2f).contains(b));
            match end {
                Some(end) if bytes[2 + end].is_ascii() => (3 + end, None),
                Some(end) => (2 + end, None),
                None => (input.len(), None),
            }
        }
        Some(byte) if byte.is_ascii() => (2, None),
        _ => (1, None),
    }
}

fn apply(attributes: &mut Attributes, parameters: &str, palette: &impl Fn(u8) -> Color) {
    let mut groups = parameters.split(';');
    while let Some(group) = groups.next() {
        let mut parts = group.split(':');
        let code = parts.next().unwrap_or_default();
        let value: u16 = if code.is_empty() {
            0
        } else {
            code.parse().unwrap_or(u16::MAX)
        };
        match value {
            0 => *attributes = Attributes::default(),
            1 => attributes.bold = true,
            2 => attributes.faint = true,
            3 => attributes.italic = true,
            4 => attributes.underline = parts.next() != Some("0"),
            7 => attributes.inverse = true,
            8 => attributes.invisible = true,
            21 => attributes.underline = true,
            22 => (attributes.bold, attributes.faint) = (false, false),
            23 => attributes.italic = false,
            24 => attributes.underline = false,
            27 => attributes.inverse = false,
            28 => attributes.invisible = false,
            30..=37 => attributes.fg = Some(palette((value - 30) as u8)),
            40..=47 => attributes.bg = Some(palette((value - 40) as u8)),
            90..=97 => attributes.fg = Some(palette((value - 82) as u8)),
            100..=107 => attributes.bg = Some(palette((value - 92) as u8)),
            39 => attributes.fg = None,
            49 => attributes.bg = None,
            38 | 48 | 58 => {
                let inline: Vec<&str> = parts.collect();
                let color = if inline.is_empty() {
                    extended_color(&mut groups, palette)
                } else {
                    // `38:2::r:g:b` carries an empty colorspace before the channels.
                    let skip = usize::from(inline[0] == "2" && inline.len() > 4);
                    let mut values = inline
                        .iter()
                        .enumerate()
                        .filter_map(|(at, value)| (skip == 0 || at != 1).then_some(*value));
                    extended_color(&mut values, palette)
                };
                match value {
                    38 => attributes.fg = color.or(attributes.fg),
                    48 => attributes.bg = color.or(attributes.bg),
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

fn extended_color<'a>(
    values: &mut impl Iterator<Item = &'a str>,
    palette: &impl Fn(u8) -> Color,
) -> Option<Color> {
    match values.next()? {
        "5" => values.next()?.parse().ok().map(palette),
        "2" => {
            let mut channel = || values.next()?.parse().ok();
            Some(Color::Rgb {
                r: channel()?,
                g: channel()?,
                b: channel()?,
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHITE: Color = Color::Rgb {
        r: 200,
        g: 200,
        b: 200,
    };
    const BLACK: Color = Color::Rgb { r: 0, g: 0, b: 0 };

    fn run(input: &str) -> (String, Vec<(Range<usize>, Style)>) {
        parse(input, (WHITE, BLACK), |index| Color::Rgb {
            r: index,
            g: 0,
            b: 0,
        })
    }

    #[test]
    fn styles_cover_only_their_text() {
        let (text, spans) = run("a\x1b[1;31mred\x1b[0m日\n\x1b[38;2;1;2;3mx\x1b[39my");
        assert_eq!(text, "ared日\nxy");
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].0, 1..4);
        assert!(spans[0].1.bold);
        assert_eq!(spans[0].1.fg, Some(Color::Rgb { r: 1, g: 0, b: 0 }));
        assert_eq!(&text[spans[1].0.clone()], "x");
        assert_eq!(spans[1].1.fg, Some(Color::Rgb { r: 1, g: 2, b: 3 }));
    }

    #[test]
    fn inverse_and_faint_use_the_default_colors() {
        let (_, spans) = run("\x1b[7mi\x1b[27;2mf");
        assert_eq!((spans[0].1.fg, spans[0].1.bg), (Some(BLACK), Some(WHITE)));
        let faint = Color::Rgb {
            r: 100,
            g: 100,
            b: 100,
        };
        assert_eq!((spans[1].1.fg, spans[1].1.bg), (Some(faint), None));
    }

    #[test]
    fn colon_colors_and_unknown_sequences() {
        let (text, spans) = run("\x1b]8;;http://x\x1b\\\x1b[48:2::9:8:7ma\x1b[38:5:4mb\x1b(B\r\n");
        assert_eq!(text, "ab\n");
        assert_eq!(spans[0].1.bg, Some(Color::Rgb { r: 9, g: 8, b: 7 }));
        assert_eq!(spans[1].1.fg, Some(Color::Rgb { r: 4, g: 0, b: 0 }));
    }

    #[test]
    fn truncated_sequences_do_not_panic() {
        for input in [
            "\x1b",
            "\x1b[",
            "\x1b[38;5",
            "\x1b]0;t",
            "\x1b日",
            "\x1b[38;2;1mz",
        ] {
            run(input);
        }
    }
}
