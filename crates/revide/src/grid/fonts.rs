//! Resolve the primary family once. All styles share the same cell geometry.
use eframe::egui::{Context, FontData, FontDefinitions, FontFamily, FontId};
use fontdb::{Database, Family, Query, Style, Weight};

const ITALIC: &str = "revide.italic";
const BOLD: &str = "revide.bold";
const BOLD_ITALIC: &str = "revide.bold-italic";

const PREVIEW: &str = "revide.preview";
pub const STRONG: &str = "revide.ui.strong";

fn system_fonts() -> &'static Database {
    static DB: std::sync::OnceLock<Database> = std::sync::OnceLock::new();
    DB.get_or_init(|| {
        let mut db = Database::new();
        db.load_system_fonts();
        db
    })
}

pub fn installed_fonts() -> Vec<String> {
    let mut names: Vec<_> = system_fonts()
        .faces()
        .filter(|f| f.monospaced || f.families[0].0.contains("Mono"))
        .map(|face| face.families[0].0.clone())
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

pub fn install(ctx: &Context, preferred: Option<&str>, weight: u16) {
    let db = system_fonts();
    let mut defs = definitions(db, preferred, Weight(weight));
    let families = ["Helvetica Neue", "Segoe UI", "Noto Sans", "DejaVu Sans"].map(Family::Name);
    let stack = defs.families[&FontFamily::Proportional].clone();
    for (name, family, weight) in [
        ("revide.ui", FontFamily::Proportional, Weight::NORMAL),
        (STRONG, FontFamily::Name(STRONG.into()), Weight::BOLD),
    ] {
        let mut names = stack.clone();
        #[cfg(target_os = "macos")]
        let native = super::macos_fonts::face(weight == Weight::BOLD);
        #[cfg(not(target_os = "macos"))]
        let native = None;
        if let Some(font) = native.or_else(|| {
            db.query(&Query {
                families: &families,
                weight,
                ..Default::default()
            })
            .and_then(|id| load(db, id))
            .map(std::sync::Arc::new)
        }) {
            defs.font_data.insert(name.into(), font);
            names.insert(0, name.into());
        }
        defs.families.insert(family, names);
    }
    ctx.set_fonts(defs);
}

/// Draft faces share the editor's fallback stack but cannot change its grid.
pub fn preview_fonts(ctx: &Context, choice: Option<(Option<&str>, u16)>) {
    let mut defs = ctx.fonts(|f| f.lock().fonts.definitions().clone());
    defs.font_data.retain(|k, _| !k.starts_with(PREVIEW));
    defs.families
        .retain(|k, _| !matches!(k, FontFamily::Name(n) if n.starts_with(PREVIEW)));
    if let Some((preferred, weight)) = choice {
        let draft = build_stack(system_fonts(), preferred, Weight(weight), true);
        for (family, names) in &draft.families {
            let key = match family {
                FontFamily::Proportional => continue,
                FontFamily::Monospace => PREVIEW.to_owned(),
                FontFamily::Name(n) => format!("{PREVIEW}.{n}"),
            };
            defs.font_data
                .insert(key.clone(), draft.font_data[&names[0]].clone());
            let mut stack = defs.families[&FontFamily::Monospace].clone();
            if key != PREVIEW {
                stack.insert(0, PREVIEW.to_owned());
            }
            stack.insert(0, key.clone());
            defs.families.insert(FontFamily::Name(key.into()), stack);
        }
    }
    ctx.set_fonts(defs);
    ctx.request_repaint();
}

fn load(db: &Database, id: fontdb::ID) -> Option<FontData> {
    db.with_face_data(id, |data, index| {
        let mut font = FontData::from_owned(data.to_vec());
        font.index = index;
        font
    })
}

fn definitions(db: &Database, preferred: Option<&str>, weight: Weight) -> FontDefinitions {
    build_stack(db, preferred, weight, false)
}

fn build_stack(
    db: &Database,
    preferred: Option<&str>,
    weight: Weight,
    primary_only: bool,
) -> FontDefinitions {
    let mut defs = FontDefinitions::default();
    let mut names = Vec::new();
    let mut primary = None;
    for family in preferred.into_iter().chain([
        "Menlo",
        "Cascadia Mono",
        "Cascadia Code",
        "Consolas",
        "DejaVu Sans Mono",
        "JetBrainsMono Nerd Font",
        "Symbols Nerd Font Mono",
        "Hiragino Sans",
        "Arial Unicode MS",
        "PingFang SC",
        "Noto Sans CJK SC",
        "Yu Gothic",
        "Apple Symbols",
        "Segoe UI Symbol",
        "Noto Sans Symbols 2",
        "Microsoft YaHei",
        "Malgun Gothic",
    ]) {
        if names.iter().any(|name| name == family) {
            continue;
        }
        let Some(id) = db.query(&Query {
            families: &[Family::Name(family)],
            weight: if primary.is_none() {
                weight
            } else {
                Weight::NORMAL
            },
            ..Default::default()
        }) else {
            continue;
        };
        if let Some(font) = load(db, id) {
            primary.get_or_insert((family, id));
            names.push(family.to_owned());
            defs.font_data.insert(family.into(), font.into());
            if primary_only {
                break;
            }
        }
    }
    let stack = defs.families.get_mut(&FontFamily::Monospace).unwrap();
    stack.splice(0..0, names);

    // fontdb returns the closest face, even when a style is entirely absent.
    // Only advertise real variants. Keep the regular stack behind each one
    // for icons, CJK and other glyphs missing from the selected face.
    let Some((family, base)) = primary else {
        return defs;
    };
    let base = db.face(base).unwrap();
    let stack = stack.clone();
    for (name, bold, italic) in [
        (ITALIC, false, true),
        (BOLD, true, false),
        (BOLD_ITALIC, true, true),
    ] {
        let Some(id) = db.query(&Query {
            families: &[Family::Name(family)],
            weight: if bold { Weight::BOLD } else { base.weight },
            style: if italic { Style::Italic } else { Style::Normal },
            stretch: base.stretch,
        }) else {
            continue;
        };
        let face = db.face(id).unwrap();
        // A lone medium italic is not a bold italic, and a lone bold
        // italic must not make otherwise regular text look bold.
        let heavier = face.weight >= Weight::SEMIBOLD && face.weight > base.weight;
        if (face.style != Style::Normal) != italic || heavier != bold {
            continue;
        }
        if let Some(font) = load(db, id) {
            defs.font_data.insert(name.into(), font.into());
            let mut fonts = stack.clone();
            fonts.insert(0, name.into());
            defs.families.insert(FontFamily::Name(name.into()), fonts);
        }
    }
    defs
}

pub(super) struct Faces {
    pub regular: FontId,
    italic: Option<FontId>,
    bold: Option<FontId>,
    bold_italic: Option<FontId>,
}

pub(super) struct Face<'a> {
    pub font: &'a FontId,
    pub synthetic_italic: bool,
    pub synthetic_bold: bool,
}

impl Faces {
    pub fn new(ctx: &Context, size: f32) -> Self {
        let families = ctx.fonts(|fonts| fonts.families());
        let variant = |name: &str| {
            families
                .iter()
                .find(|f| matches!(f, FontFamily::Name(n) if n.as_ref() == name))
                .map(|family| FontId::new(size, family.clone()))
        };
        Self {
            regular: FontId::monospace(size),
            italic: variant(ITALIC),
            bold: variant(BOLD),
            bold_italic: variant(BOLD_ITALIC),
        }
    }

    pub fn preview(ctx: &Context, size: f32) -> Self {
        let available = ctx.fonts(|f| f.families());
        let regular = FontFamily::Name(PREVIEW.into());
        if !available.contains(&regular) {
            return Self::new(ctx, size);
        }
        let face = |name| {
            let f = FontFamily::Name(format!("{PREVIEW}.{name}").into());
            available.contains(&f).then(|| FontId::new(size, f))
        };
        Self {
            regular: FontId::new(size, regular),
            italic: face(ITALIC),
            bold: face(BOLD),
            bold_italic: face(BOLD_ITALIC),
        }
    }

    pub fn select(&self, style: &red::theme::Style) -> Face<'_> {
        let (font, synthetic_italic, synthetic_bold) = match (style.italic, style.bold) {
            (true, true) if let Some(font) = &self.bold_italic => (font, false, false),
            (true, bold) if let Some(font) = &self.italic => (font, false, bold),
            (italic, true) if let Some(font) = &self.bold => (font, italic, false),
            (italic, bold) => (&self.regular, italic, bold),
        };
        Face {
            font,
            synthetic_italic,
            synthetic_bold,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{LayerId, Pos2, Rect, Shape, Vec2};
    use red::{
        headless::{LinePatch, StyledSpan},
        theme::Style as TextStyle,
    };

    // Reuse egui's bundled fonts as fixtures so CI needs no system fonts.
    // Give each weight different data to catch queries that always return 400.
    fn fixture(variants: &[(Weight, Style)]) -> Database {
        let defs = FontDefinitions::default();
        let mut db = Database::new();
        for &(weight, style) in variants {
            let family = if weight == Weight::MEDIUM {
                FontFamily::Proportional
            } else {
                FontFamily::Monospace
            };
            let data = &defs.font_data[&defs.families[&family][0]];
            let mut src = Database::new();
            src.load_font_data(data.font.to_vec());
            let mut face = src.faces().next().unwrap().clone();
            face.id = fontdb::ID::dummy();
            face.families[0].0 = "Test Mono".into();
            face.weight = weight;
            face.style = style;
            db.push_face_info(face);
        }
        db
    }

    #[test]
    fn styled_text_and_cursor_use_one_native_face_per_cell() {
        let db = fixture(&[
            (Weight::NORMAL, Style::Normal),
            (Weight::NORMAL, Style::Italic),
            (Weight::MEDIUM, Style::Normal),
            (Weight::MEDIUM, Style::Italic),
            (Weight::BOLD, Style::Normal),
            (Weight::BOLD, Style::Italic),
        ]);
        let defs = definitions(&db, Some("Test Mono"), Weight::MEDIUM);
        let medium = &defs.font_data[&defs.families[&FontFamily::Proportional][0]].font;
        for name in ["Test Mono", ITALIC] {
            assert!(&defs.font_data[name].font == medium);
        }
        for name in [ITALIC, BOLD, BOLD_ITALIC] {
            let stack = &defs.families[&FontFamily::Name(name.into())];
            assert_eq!(stack[0], name);
            assert_eq!(stack[1..], defs.families[&FontFamily::Monospace]);
        }
        let ctx = Context::default();
        ctx.set_fonts(defs);
        ctx.begin_pass(Default::default());
        let grid = crate::grid::Grid::new(
            &ctx,
            Rect::from_min_size(Pos2::ZERO, Vec2::splat(400.)),
            21.5,
        );
        let painter = ctx.layer_painter(LayerId::background());
        let line = LinePatch {
            row: 0,
            text: "f:(i".into(),
            spans: [
                ('f', true, false),
                (':', false, false),
                ('(', false, true),
                ('i', true, true),
            ]
            .into_iter()
            .map(|(c, italic, bold)| StyledSpan {
                text: c.to_string(),
                style: TextStyle {
                    italic,
                    bold,
                    ..Default::default()
                },
            })
            .collect(),
        };
        grid.paint_lines(&painter, std::iter::once((&line, 0.)));
        grid.paint_cursor_glyph(
            &painter,
            Rect::from_min_size(grid.pos(0, 0), grid.cell),
            "f",
            &line.spans[0].style,
            1.,
        );
        let mut families = Vec::new();
        for shape in ctx.end_pass().shapes {
            if let Shape::Text(text) = shape.shape {
                let format = &text.galley.job.sections[0].format;
                assert!(!format.italics, "native face was slanted twice");
                let col = families.len() % 4;
                assert_eq!(
                    grid.coords(text.pos + text.galley.size() * 0.5),
                    (col as u16, 0)
                );
                families.push(format.font_id.family.to_string());
            }
        }
        assert_eq!(families, [ITALIC, "Monospace", BOLD, BOLD_ITALIC, ITALIC]);
    }

    #[test]
    fn missing_styles_synthesize_only_the_missing_trait() {
        for (variant, expected, shear, overdraw) in [
            (None, "Monospace", true, true),
            (Some((Weight::MEDIUM, Style::Oblique)), ITALIC, false, true),
            (Some((Weight::BOLD, Style::Normal)), BOLD, true, false),
            (
                Some((Weight::BOLD, Style::Italic)),
                BOLD_ITALIC,
                false,
                false,
            ),
        ] {
            let mut variants = vec![(Weight::NORMAL, Style::Normal)];
            variants.extend(variant);
            let db = fixture(&variants);
            let ctx = Context::default();
            ctx.set_fonts(definitions(&db, Some("Test Mono"), Weight::NORMAL));
            ctx.begin_pass(Default::default());
            let faces = Faces::new(&ctx, 16.);
            let face = faces.select(&TextStyle {
                italic: true,
                bold: true,
                ..Default::default()
            });
            assert_eq!(face.font.family.to_string(), expected);
            assert_eq!(
                (face.synthetic_italic, face.synthetic_bold),
                (shear, overdraw)
            );
            let italic = faces.select(&TextStyle {
                italic: true,
                ..Default::default()
            });
            assert_eq!(italic.synthetic_italic, expected != ITALIC);
            let _ = ctx.end_pass();
        }
    }
}
