//! egui 0.32 takes font bytes without variation coordinates. Resolve the
//! system's text faces once, keeping the instances only in process memory.
use allsorts::{
    binary::read::ReadScope,
    font_data::FontData as Source,
    tables::{variable_fonts::fvar::FvarTable, Fixed, FontTableProvider},
    tag, variations,
};
use eframe::egui::FontData;
use objc2_app_kit::{NSFont, NSFontVariationAttribute, NSFontWeightRegular, NSFontWeightSemibold};
use objc2_core_text::kCTFontURLAttribute;
use objc2_foundation::{NSDictionary, NSNumber, NSString, NSURL};
use std::sync::{Arc, OnceLock};

pub(super) fn face(semibold: bool) -> Option<Arc<FontData>> {
    static FACES: OnceLock<Option<[Arc<FontData>; 2]>> = OnceLock::new();
    FACES
        .get_or_init(|| Some([load(false)?, load(true)?]))
        .as_ref()
        .map(|pair| pair[usize::from(semibold)].clone())
}

fn load(semibold: bool) -> Option<Arc<FontData>> {
    // SAFETY: AppKit and Core Text export these immutable font constants.
    let (weight, url, variation) = unsafe {
        (
            if semibold {
                NSFontWeightSemibold
            } else {
                NSFontWeightRegular
            },
            kCTFontURLAttribute,
            NSFontVariationAttribute,
        )
    };
    let desc = NSFont::systemFontOfSize_weight(13., weight).fontDescriptor();
    let path = desc
        .objectForKey(&NSString::from_str(&url.to_string()))?
        .downcast::<NSURL>()
        .ok()?
        .to_file_path()?;
    let axes = desc
        .objectForKey(variation)?
        .downcast::<NSDictionary>()
        .ok()?;
    let data = std::fs::read(path).ok()?;
    let font = ReadScope::new(&data).read::<Source>().ok()?;
    let provider = font.table_provider(0).ok()?;
    let table = provider.read_table_data(tag::FVAR).ok()?;
    let fvar = ReadScope::new(&table).read::<FvarTable>().ok()?;
    let coords: Vec<_> = fvar
        .axes()
        .map(|axis| {
            axes.objectForKey(&NSNumber::new_u32(axis.axis_tag))
                .and_then(|v| v.downcast::<NSNumber>().ok())
                .map_or(axis.default_value, |v| Fixed::from(v.as_f64()))
        })
        .collect();
    let (bytes, _) = variations::instance(&provider, &coords).ok()?;
    Some(Arc::new(FontData::from_owned(bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Context, FontFamily};

    #[test]
    fn settings_use_two_distinct_system_faces_outside_the_editor_stack() {
        let ctx = Context::default();
        crate::grid::fonts(&ctx, Some("Menlo"), 400);
        ctx.begin_pass(Default::default());
        let regular = face(false).expect("macOS text face");
        let strong = face(true).expect("macOS semibold text face");
        assert!(regular.font != strong.font);
        ctx.fonts(|fonts| {
            let fonts = fonts.lock();
            let defs = fonts.fonts.definitions();
            let editor = &defs.families[&FontFamily::Monospace];
            for (family, face) in [
                (FontFamily::Proportional, regular),
                (FontFamily::Name(crate::grid::STRONG.into()), strong),
            ] {
                let name = &defs.families[&family][0];
                assert!(Arc::ptr_eq(&defs.font_data[name], &face));
                assert!(!editor.contains(name));
            }
        });
        let _ = ctx.end_pass();
    }
}
