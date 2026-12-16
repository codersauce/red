//! Three scheduling paths share the same editor, grid painter and wgpu backend.
mod custom;
mod hosted;
#[path = "../../shared/lab.rs"]
mod lab;

use eframe::{egui, egui_wgpu::WgpuConfiguration};
use egui::{
    pos2, vec2, Align2, Color32, Context, FontData, FontDefinitions, FontFamily, FontId, LayerId,
    Rect,
};
use lab::{Frame, Lab};
use winit::event::{ElementState, WindowEvent};

const SIZE: [f32; 2] = [1120., 740.];
const MENLO: [&str; 4] = ["Menlo", "Menlo-Bold", "Menlo-Italic", "Menlo-BoldItalic"];

fn main() -> eframe::Result {
    lab::init();
    let mode = std::env::var("LAB_EGUI").unwrap_or_else(|_| "optimized".into());
    let queue = match std::env::var("LAB_QUEUE").as_deref() {
        Ok("1") => 1,
        Ok("2") => 2,
        Err(_) if mode == "control" => 2,
        Err(_) => 1,
        _ => panic!("LAB_QUEUE must be 1 or 2"),
    };
    let config = WgpuConfiguration {
        desired_maximum_frame_latency: Some(queue),
        ..Default::default()
    };
    eprintln!("egui-lab {mode} queue={queue}");
    match mode.as_str() {
        "control" | "optimized" => hosted::run(config, mode == "control"),
        "custom" => custom::run(config),
        _ => panic!("LAB_EGUI must be control, optimized or custom"),
    }
}

fn fonts(ctx: &Context) {
    let menlo = std::fs::read("/System/Library/Fonts/Menlo.ttc").expect("Menlo is required");
    let mut defs = FontDefinitions::default();
    let mut fallback = defs.families[&FontFamily::Monospace].clone();
    if let Ok(bytes) = std::fs::read("/System/Library/Fonts/Supplemental/Arial Unicode.ttf") {
        defs.font_data
            .insert("Arial Unicode".into(), FontData::from_owned(bytes).into());
        fallback.insert(0, "Arial Unicode".into());
    }
    for (index, name) in MENLO.into_iter().enumerate() {
        let mut data = FontData::from_owned(menlo.clone());
        data.index = index as u32;
        defs.font_data.insert(name.into(), data.into());
        let mut stack = fallback.clone();
        stack.insert(0, name.into());
        defs.families.insert(FontFamily::Name(name.into()), stack);
    }
    ctx.set_fonts(defs);
}

fn rgb(color: u32) -> Color32 {
    Color32::from_rgb((color >> 16) as u8, (color >> 8) as u8, color as u8)
}

fn paint(ctx: &Context, frame: &Frame) {
    draw_grid(ctx, frame);
    lab::painted(frame.seq);
}

fn draw_grid(ctx: &Context, frame: &Frame) {
    let p = ctx.layer_painter(LayerId::background());
    p.rect_filled(p.clip_rect(), 0., rgb(0x181818));
    let point =
        |x: usize, y: usize| pos2(10. + 10. * x as f32, 13. + 21. * y as f32 + frame.offset());
    for (y, row) in frame.rows.iter().enumerate() {
        for run in row {
            let bounds = Rect::from_min_max(point(run.col, y), point(run.col + run.width, y + 1));
            p.rect_filled(bounds, 0., rgb(run.bg));
        }
    }
    for (y, row) in frame.rows.iter().enumerate() {
        for run in row {
            if run.text.trim().is_empty() {
                continue;
            }
            let name = MENLO[usize::from(run.bold) + 2 * usize::from(run.italic)];
            let font = FontId::new(16., FontFamily::Name(name.into()));
            p.text(
                point(run.col, y) + vec2(0., 10.5),
                Align2::LEFT_CENTER,
                &run.text,
                font,
                rgb(run.fg),
            );
        }
    }
    let (x, y) = frame.cursor;
    p.rect_filled(
        Rect::from_min_size(point(x, y), vec2(2., 21.)),
        0.,
        rgb(0xff8800),
    );
}

fn is_lab_key(ch: char) -> bool {
    matches!(ch, 'h' | 'j' | 'k' | 'l' | 'i' | 'a' | 'x')
}

/// Consume both press and release before winit asks egui for a redraw.
/// Only a press sends input. Publication from Red wakes the renderer.
fn dispatch(lab: &Lab, event: &WindowEvent) -> bool {
    let WindowEvent::KeyboardInput {
        event,
        is_synthetic: false,
        ..
    } = event
    else {
        return false;
    };
    let Some(text) = event
        .text
        .as_deref()
        .or_else(|| event.logical_key.to_text())
    else {
        return false;
    };
    if text.len() != 1 {
        return false;
    }
    let ch = text.as_bytes()[0] as char;
    if !is_lab_key(ch) {
        return false;
    }
    if event.state == ElementState::Pressed {
        lab.send(ch);
    }
    true
}

#[test]
fn paint_uses_red_columns_and_draws_backgrounds_before_text() {
    let ctx = Context::default();
    fonts(&ctx);
    let first = lab::Run {
        col: 0,
        width: 4,
        text: "東京".to_owned(),
        fg: 0xabcdef,
        bg: 0x333333,
        bold: false,
        italic: false,
    };
    let second = lab::Run {
        col: 4,
        width: 1,
        text: "a".into(),
        bold: true,
        italic: true,
        ..first.clone()
    };
    let frame = Frame {
        seq: 0,
        rows: vec![vec![first, second]],
        cursor: (4, 0),
    };
    let output = ctx.run(egui::RawInput::default(), |ctx| draw_grid(ctx, &frame));
    use egui::Shape;
    let shapes = output.shapes.iter().map(|s| &s.shape).collect::<Vec<_>>();
    let [_, Shape::Rect(a), Shape::Rect(b), Shape::Text(t1), Shape::Text(t2), Shape::Rect(cursor)] =
        shapes.as_slice()
    else {
        panic!("unexpected grid shape order")
    };
    assert_eq!(a.rect.width(), 40.);
    assert_eq!(a.rect.right(), b.rect.left());
    assert_eq!(t1.pos.x, 10.);
    assert_eq!(t2.pos.x, 50.);
    assert_eq!(
        cursor.rect,
        Rect::from_min_size(pos2(50., 13.), vec2(2., 21.))
    );
    assert_eq!(cursor.fill, rgb(0xff8800));
}
