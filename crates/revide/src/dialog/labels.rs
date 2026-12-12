//! Static Settings labels. The editor, its previews and editable fields
//! retain egui's glyph positions for hit testing and selection.
use eframe::egui::*;
use std::sync::Arc;

pub(super) trait Labels {
    fn label_text(
        &self,
        pos: Pos2,
        anchor: Align2,
        text: impl AsRef<str>,
        font: FontId,
        ink: Color32,
    );
    fn label_galley(&self, pos: Pos2, galley: Arc<Galley>, ink: Color32);
}

impl Labels for Painter {
    fn label_text(
        &self,
        pos: Pos2,
        anchor: Align2,
        text: impl AsRef<str>,
        font: FontId,
        ink: Color32,
    ) {
        if !self.is_visible() {
            return;
        }
        let text = text.as_ref();
        #[cfg(target_os = "macos")]
        if font.family != FontFamily::Monospace && macos::paint(self, pos, anchor, text, &font, ink)
        {
            return;
        }
        self.text(pos, anchor, text, font, ink);
    }

    fn label_galley(&self, pos: Pos2, galley: Arc<Galley>, ink: Color32) {
        #[cfg(target_os = "macos")]
        if let [section] = galley.job.sections.as_slice() {
            // Use the existing wrap and truncation boundaries. Let AppKit
            // position the letters together within each displayed line.
            for row in &galley.rows {
                self.label_text(
                    pos + row.rect().left_center().to_vec2(),
                    Align2::LEFT_CENTER,
                    row.text(),
                    section.format.font_id.clone(),
                    ink,
                );
            }
            return;
        }
        self.galley(pos, galley, ink);
    }
}

/// Keep the normal layout and accessibility node for non-editable copy.
pub(super) fn caption(ui: &mut Ui, text: impl Into<String>, font: FontId, ink: Color32) {
    let label = Label::new(RichText::new(text).font(font).color(ink)).selectable(false);
    let (pos, galley, response) = label.layout_in_ui(ui);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Label, ui.is_enabled(), galley.text()));
    ui.painter().label_galley(pos, galley, ink);
}

#[cfg(target_os = "macos")]
mod macos {
    use super::*;
    use eframe::egui::cache::FramePublisher;
    use objc2::{runtime::AnyObject, AnyThread};
    use objc2_app_kit::{
        NSBitmapImageRep, NSColor, NSDeviceRGBColorSpace, NSFont, NSFontAttributeName,
        NSFontWeightRegular, NSFontWeightSemibold, NSForegroundColorAttributeName,
        NSGraphicsContext, NSStringDrawing,
    };
    use objc2_foundation::{NSDictionary, NSPoint, NSSize, NSString};

    // Cache white masks at the display's physical scale. Label color and
    // inactive-window opacity are applied by the painter, just like text.
    type Masks = FramePublisher<Id, TextureHandle>;
    const PAD: f32 = 2.;

    pub(super) fn paint(
        p: &Painter,
        pos: Pos2,
        anchor: Align2,
        text: &str,
        font: &FontId,
        ink: Color32,
    ) -> bool {
        let scale = p.ctx().pixels_per_point();
        if !p
            .clip_rect()
            .expand(font.size * 2.)
            .y_range()
            .contains(pos.y)
        {
            return true;
        }
        let strong = matches!(&font.family, FontFamily::Name(n) if n.as_ref()==crate::grid::STRONG);
        // AppKit applies a different smoothing curve to light glyphs on
        // dark backgrounds. Render the right mask before tinting it.
        let light = ink.intensity() > 0.5;
        let id = Id::new((
            "settings-label",
            text,
            font.size.to_bits(),
            strong,
            light,
            scale.to_bits(),
        ));
        let mask = p
            .ctx()
            .memory_mut(|m| m.caches.cache::<Masks>().get(&id).cloned());
        let mask = match mask {
            Some(mask) => mask,
            None => {
                let Some(image) = rasterize(text, font.size, strong, light, scale) else {
                    return false;
                };
                let limit = p.ctx().input(|i| i.max_texture_side);
                if image.size.iter().any(|x| *x > limit) {
                    return false;
                }
                p.ctx()
                    .load_texture("Settings label", image, TextureOptions::NEAREST)
            }
        };
        let size = mask.size_vec2() / scale;
        let origin = anchor.anchor_size(pos, size - Vec2::splat(PAD * 2.)).min - Vec2::splat(PAD);
        let origin = (origin * scale).round() / scale;
        p.image(
            mask.id(),
            Rect::from_min_size(origin, size),
            Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
            ink,
        );
        p.ctx()
            .memory_mut(|m| m.caches.cache::<Masks>().set(id, mask));
        true
    }

    fn rasterize(text: &str, pt: f32, strong: bool, light: bool, scale: f32) -> Option<ColorImage> {
        let string = NSString::from_str(text);
        // SAFETY: These are the immutable system font weights and NSString
        // drawing keys. Each attribute value has the type required by its key.
        let (attrs, size) = unsafe {
            let weight = if strong {
                NSFontWeightSemibold
            } else {
                NSFontWeightRegular
            };
            let font = NSFont::systemFontOfSize_weight(pt.into(), weight);
            let color = if light {
                NSColor::whiteColor()
            } else {
                NSColor::blackColor()
            };
            let attrs = NSDictionary::<NSString, AnyObject>::from_slices(
                &[NSFontAttributeName, NSForegroundColorAttributeName],
                &[&font, &color],
            );
            let size = string.sizeWithAttributes(Some(&attrs));
            (attrs, size)
        };
        let width = ((size.width as f32 + PAD * 2.) * scale).ceil() as usize;
        let height = ((size.height as f32 + PAD * 2.) * scale).ceil() as usize;
        if !(1..=4096).contains(&width) || !(1..=512).contains(&height) {
            return None;
        }
        // SAFETY: Null planes ask AppKit to allocate the packed, premultiplied
        // RGBA backing store. Dimensions and stride are bounded above.
        let bitmap = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(),std::ptr::null_mut(),width as isize,height as isize,
                8,4,true,false,NSDeviceRGBColorSpace,(width*4) as isize,32)?
        };
        bitmap.setSize(NSSize::new(
            width as f64 / scale as f64,
            height as f64 / scale as f64,
        ));
        let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&bitmap)?;
        NSGraphicsContext::saveGraphicsState_class();
        NSGraphicsContext::setCurrentContext(Some(&context));
        // SAFETY: Same validated attributes as the sizing call above.
        unsafe {
            string.drawAtPoint_withAttributes(NSPoint::new(PAD.into(), PAD.into()), Some(&attrs))
        };
        NSGraphicsContext::restoreGraphicsState_class();
        if bitmap.bytesPerRow() != (width * 4) as isize {
            return None;
        }
        let pixels = bitmap.bitmapData();
        if pixels.is_null() {
            return None;
        }
        // SAFETY: AppKit owns the pixels for the lifetime of bitmap, and
        // ColorImage copies them before bitmap is dropped.
        let bytes = unsafe { std::slice::from_raw_parts(pixels, width * height * 4) };
        let coverage = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|pixel| Color32::from_white_alpha(pixel[3]))
            .collect();
        Some(ColorImage::new([width, height], coverage))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn labels_use_device_scale_and_fit_their_physical_bounds() {
            for strong in [false, true] {
                for light in [false, true] {
                    for scale in [1., 2.] {
                        let image =
                            rasterize("Search Settings", 13., strong, light, scale).unwrap();
                        let mut ink = Rect::NOTHING;
                        for (i, pixel) in image.pixels.iter().enumerate() {
                            if pixel.a() > 30 {
                                ink.extend_with(pos2(
                                    (i % image.width()) as f32,
                                    (i / image.width()) as f32,
                                ));
                            }
                        }
                        assert!(ink.is_positive());
                        assert!(
                            ink.width() / scale > 86. && ink.width() / scale < 110.,
                            "{ink:?}"
                        );
                        assert!(ink.left() > 0. && ink.right() < image.width() as f32 - 1.);
                        assert!(ink.top() > 0. && ink.bottom() < image.height() as f32 - 1.);
                    }
                }
            }
        }

        #[test]
        fn repeated_label_reuses_texture_and_code_stays_on_the_text_grid() {
            let ctx = Context::default();
            let mut previous = None;
            for _ in 0..3 {
                let out = ctx.run(Default::default(), |ctx| {
                    let p = ctx.layer_painter(LayerId::background());
                    for font in [FontId::proportional(13.), FontId::monospace(13.)] {
                        p.label_text(
                            pos2(20., 30.),
                            Align2::LEFT_CENTER,
                            "Replay",
                            font,
                            Color32::BLACK,
                        );
                    }
                });
                let Shape::Mesh(label) = &out.shapes[0].shape else {
                    panic!("expected native label")
                };
                if let Some(id) = previous.replace(label.texture_id) {
                    assert_eq!(id, label.texture_id);
                }
                assert!(matches!(out.shapes[1].shape, Shape::Text(_)));
            }
        }
    }
}
