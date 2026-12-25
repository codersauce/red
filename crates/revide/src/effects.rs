//! Cursor visuals consume logical positions only. Updating a theme or settings
//! never writes to the editor's cursor, document, or mode.
mod blood;
mod page;
mod portal;
mod print;
mod shatter;
mod silk;
mod tesla;
mod wake;

pub(crate) use blood::{pulse, Pulse, CREAM};
pub use page::Page;

use eframe::egui::{emath::Rot2, *};
use print::Dice;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
#[value(rename_all = "lower")]
pub enum Effect {
    #[serde(alias = "")]
    None,
    SonicBoom,
    Ripple,
    Wireframe,
    Railgun,
    Torpedo,
    PixieDust,
    Blood,
    Portal,
    Tesla,
    Silk,
    Wake,
    Shatter,
}

fn modes<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Effect>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Modes {
        One(Effect),
        Many(Vec<Effect>),
    }
    Ok(match Modes::deserialize(d)? {
        Modes::One(mode) => vec![mode],
        Modes::Many(list) => list,
    })
}

/// Names and units match the Neovide cursor settings, without the global prefix.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct CursorSettings {
    pub antialiasing: bool,
    pub animation_length: f64,
    pub short_animation_length: f64,
    pub animate_in_insert_mode: bool,
    pub animate_command_line: bool,
    pub trail_size: f64,
    pub unfocused_outline_width: f64,
    pub smooth_blink: bool,
    pub cell_color_fallback: bool,
    #[serde(deserialize_with = "modes")]
    pub vfx_mode: Vec<Effect>,
    pub vfx_opacity: f64,
    pub vfx_particle_lifetime: f64,
    pub vfx_particle_highlight_lifetime: f64,
    pub vfx_particle_density: f64,
    pub vfx_particle_speed: f64,
    pub vfx_particle_phase: f64,
    pub vfx_particle_curl: f64,
}

impl Default for CursorSettings {
    fn default() -> Self {
        Self {
            antialiasing: true,
            animation_length: 0.15,
            short_animation_length: 0.04,
            animate_in_insert_mode: true,
            animate_command_line: true,
            trail_size: 1.0,
            unfocused_outline_width: 0.125,
            smooth_blink: false,
            cell_color_fallback: false,
            vfx_mode: vec![],
            vfx_opacity: 200.,
            vfx_particle_lifetime: 0.5,
            vfx_particle_highlight_lifetime: 0.2,
            vfx_particle_density: 0.7,
            vfx_particle_speed: 10.,
            vfx_particle_phase: 1.5,
            vfx_particle_curl: 1.,
        }
    }
}
impl CursorSettings {
    pub fn has(&self, effect: Effect) -> bool {
        self.vfx_mode.contains(&effect)
    }

    /// Blood keeps its own red. Every other effect follows the theme.
    pub fn ink(&self, theme: Color32) -> Color32 {
        if self.has(Effect::Blood) {
            blood::CRIMSON
        } else {
            theme
        }
    }

    pub fn validate(&mut self) -> anyhow::Result<()> {
        for (name, value, max) in [
            ("animation_length", self.animation_length, 5.),
            ("short_animation_length", self.short_animation_length, 5.),
            ("trail_size", self.trail_size, 1.),
            ("unfocused_outline_width", self.unfocused_outline_width, 1.),
            ("vfx_opacity", self.vfx_opacity, 255.),
            ("vfx_particle_lifetime", self.vfx_particle_lifetime, 10.),
            (
                "vfx_particle_highlight_lifetime",
                self.vfx_particle_highlight_lifetime,
                10.,
            ),
            ("vfx_particle_density", self.vfx_particle_density, 100.),
            ("vfx_particle_speed", self.vfx_particle_speed, 1000.),
        ] {
            anyhow::ensure!(
                (0. ..=max).contains(&value),
                "cursor.{name} must be between 0 and {max}"
            );
        }
        for (name, value) in [
            ("vfx_particle_phase", self.vfx_particle_phase),
            ("vfx_particle_curl", self.vfx_particle_curl),
        ] {
            anyhow::ensure!(
                value.abs() <= 100.,
                "cursor.{name} must be between -100 and 100"
            );
        }
        let mut unique = Vec::new();
        for effect in &self.vfx_mode {
            if *effect != Effect::None && !unique.contains(effect) {
                unique.push(*effect);
            }
        }
        self.vfx_mode = unique;
        Ok(())
    }
}

// Bounded even when a key is held down at a high repeat rate.
const MAX_PARTICLES: usize = 1024;
struct Particle {
    start: Pos2,
    velocity: Vec2,
    angular_speed: f32,
    born: f64,
    lifetime: f32,
    color: Color32,
    dust: bool,
}

/// One cursor move in screen points. Both ends are cell centers.
#[derive(Clone, Copy)]
pub struct Jump {
    pub from: Pos2,
    pub to: Pos2,
    pub cell: Vec2,
    pub color: Color32,
    pub now: f64,
    /// Seconds the cursor itself takes to arrive.
    pub duration: f64,
}
impl Jump {
    /// Distance in line heights.
    fn rows(&self) -> f32 {
        self.from.distance(self.to) / self.cell.y
    }
}

/// How an effect wants the cursor itself drawn this frame.
pub enum Body {
    /// As usual, with the stretch if it is enabled.
    Plain,
    /// The effect has drawn it on the way to its cell.
    Drawn,
    /// It is in its cell already. The effect shows the way there.
    Arrived,
    /// It has arrived, but its block is still changing shape.
    Shaped(Rect),
}

const MAX_STAINS: usize = 4;
const MAX_WAKES: usize = 3;

#[derive(Default)]
pub struct Effects {
    particles: VecDeque<Particle>,
    highlight: Option<(Pos2, f64)>,
    fraction: f32,
    dice: Dice,
    blood: VecDeque<blood::Blood>,
    /// Whether the last move was long enough for the drop to carry it.
    flying: bool,
    /// A bolt or a ribbon stands in for the stretch on this move.
    led: bool,
    portal: Option<portal::Portal>,
    tesla: Option<tesla::Tesla>,
    struck: Option<f64>,
    silk: Option<silk::Silk>,
    wakes: Vec<wake::Wake>,
    shatter: shatter::Shatter,
}
impl Effects {
    /// Forget cursor movement. Letters that are already falling belong to an
    /// edit, and follow the text rather than the cursor.
    pub fn settle(&mut self) {
        *self = Self {
            shatter: std::mem::take(&mut self.shatter),
            struck: self.struck,
            dice: self.dice,
            ..Self::default()
        };
    }

    pub fn clear(&mut self) {
        self.settle();
        self.shatter.clear();
    }

    /// Compare the screens on both sides of an edit.
    pub fn edited(&mut self, before: &Page, after: &Page, now: f64) {
        self.shatter.edited(before, after, &mut self.dice, now);
    }

    pub fn rehearse(&mut self, page: &Page, row: usize, returning: bool, now: f64) {
        self.shatter.rehearse(page, row, returning, now);
    }

    fn start(&mut self, settings: &CursorSettings, jump: Jump) {
        self.flying = false;
        self.led =
            jump.rows() > 0.95 && (settings.has(Effect::Tesla) || settings.has(Effect::Silk));
        self.portal = None;
        for mode in &settings.vfx_mode {
            // Each effect gets its own sequence, so mixing never changes one.
            let mut dice = self.dice.fork();
            match mode {
                Effect::Blood => {
                    if let Some(blood) = blood::Blood::new(jump, &mut dice) {
                        self.flying = true;
                        self.blood.truncate(MAX_STAINS - 1);
                        self.blood.push_front(blood);
                    }
                }
                Effect::Portal => self.portal = portal::Portal::new(jump, &mut dice),
                Effect::Tesla => {
                    let calm = self.struck.is_some_and(|last| jump.now - last < 1.);
                    if let Some(tesla) = tesla::Tesla::new(jump, calm, &mut dice) {
                        self.tesla = Some(tesla);
                        self.struck = Some(jump.now);
                    }
                }
                Effect::Silk => self
                    .silk
                    .get_or_insert_with(|| silk::Silk::new(&jump))
                    .pull(&jump, settings.vfx_particle_lifetime),
                Effect::Wake => {
                    let side = dice.swing().signum();
                    if let Some(wake) = wake::Wake::new(jump, side) {
                        if self.wakes.len() == MAX_WAKES {
                            self.wakes.remove(0);
                        }
                        self.wakes.push(wake);
                    }
                }
                _ => {}
            }
        }
    }

    pub fn jump(&mut self, settings: &CursorSettings, jump: Jump) {
        let Jump {
            from,
            to,
            cell: Vec2 { y: height, .. },
            color,
            now,
            ..
        } = jump;
        if settings.vfx_mode.is_empty() || settings.vfx_opacity == 0. || from == to {
            return;
        }
        if settings.vfx_particle_lifetime > 0. {
            self.start(settings, jump);
        }
        let distance = to.distance(from) / height;
        let direction = (to - from).normalized();
        let count = distance * settings.vfx_particle_density as f32 + self.fraction;
        self.fraction = count.fract();
        let n = (count as usize).min(MAX_PARTICLES / 3);
        for mode in &settings.vfx_mode {
            match mode {
                Effect::None => continue,
                Effect::SonicBoom | Effect::Ripple | Effect::Wireframe => {
                    self.highlight = Some((to, now));
                    continue;
                }
                Effect::Railgun | Effect::Torpedo | Effect::PixieDust => {}
                _ => continue,
            }
            if settings.vfx_particle_lifetime == 0. {
                continue;
            }
            for i in 0..n {
                let f = (i as f32 + 0.5) / n as f32;
                let angle = self.dice.roll() * std::f32::consts::TAU;
                let (position, velocity, spin) = match mode {
                    Effect::Railgun => {
                        let phase = f * distance * settings.vfx_particle_phase as f32;
                        (
                            f,
                            Rot2::from_angle(phase) * direction * 2.,
                            std::f32::consts::PI,
                        )
                    }
                    Effect::Torpedo => (
                        self.dice.roll(),
                        (Vec2::angled(angle) - 1.5 * direction).normalized(),
                        self.dice.roll() * 1.6 - 0.8,
                    ),
                    Effect::PixieDust => (
                        self.dice.roll(),
                        vec2(angle.cos() * 1.5, 1.2 + angle.sin().abs() * 3.),
                        self.dice.roll() * 1.6 - 0.8,
                    ),
                    _ => unreachable!(),
                };
                if self.particles.len() == MAX_PARTICLES {
                    self.particles.pop_front();
                }
                self.particles.push_back(Particle {
                    start: from.lerp(to, position),
                    velocity: velocity * settings.vfx_particle_speed as f32,
                    angular_speed: spin * settings.vfx_particle_curl as f32,
                    born: now,
                    lifetime: settings.vfx_particle_lifetime as f32 * (0.18 + 0.82 * f),
                    color,
                    dust: *mode == Effect::PixieDust,
                });
            }
        }
    }

    /// Move the text itself. Paint this first, straight over the grid.
    pub fn paint_text(&mut self, p: &Painter, s: &CursorSettings, page: &Page, now: f64) -> bool {
        self.wakes.retain(|wake| wake.live(s, now));
        wake::paint(&self.wakes, p, s, page, now);
        let falling = self.shatter.paint(p, s, page, now);
        falling || !self.wakes.is_empty()
    }

    /// Draw the cursor for an effect that replaces its flight.
    pub fn body(&self, p: &Painter, s: &CursorSettings, rect: Rect, now: f64) -> Body {
        if let Some(portal) = &self.portal {
            return if portal.fly(p, s, rect, now) {
                Body::Drawn
            } else {
                Body::Plain
            };
        }
        let Some(blood) = self.blood.front().filter(|_| self.flying) else {
            return if self.led { Body::Arrived } else { Body::Plain };
        };
        if blood.fly(p, now) {
            return Body::Drawn;
        }
        blood.land(rect, now).map_or(Body::Plain, Body::Shaped)
    }

    /// Return whether a later frame can still show particles or an arrival effect.
    pub fn paint(
        &mut self,
        p: &Painter,
        s: &CursorSettings,
        cell: Vec2,
        color: Color32,
        now: f64,
    ) -> bool {
        let alpha = s.vfx_opacity as f32 / 255.;
        if let Some((center, born)) = self.highlight {
            let life = if s.vfx_particle_highlight_lifetime == 0. {
                s.vfx_particle_lifetime
            } else {
                s.vfx_particle_highlight_lifetime
            };
            let elapsed = now - born;
            if elapsed >= life {
                self.highlight = None;
            } else {
                let t = (elapsed / life).clamp(0., 1.) as f32;
                let radius = cell.y * (0.32 + 1.33 * t * (2. - t));
                let tint = color.gamma_multiply(alpha * (1. - t * t));
                let stroke = Stroke::new(cell.y * (0.16 - 0.09 * t), tint);
                for mode in &s.vfx_mode {
                    match mode {
                        Effect::Ripple => {
                            p.circle_stroke(center, radius, stroke);
                        }
                        Effect::SonicBoom => {
                            p.circle_filled(center, radius, tint);
                        }
                        Effect::Wireframe => {
                            p.rect_stroke(
                                Rect::from_center_size(center, Vec2::splat(radius * 2.)),
                                0.,
                                stroke,
                                StrokeKind::Middle,
                            );
                        }
                        _ => {}
                    }
                }
            }
        }
        self.particles.retain(|particle| {
            let t = (now - particle.born).max(0.) as f32;
            if t >= particle.lifetime {
                return false;
            }
            let fade = 1. - t / particle.lifetime;
            // Integrate rotating velocity analytically. This gives identical paths
            // at different refresh rates and after delayed frames.
            let half = 0.5 * particle.angular_speed * t;
            let arc = if half.abs() < 0.0001 {
                1.
            } else {
                half.sin() / half
            };
            let at = particle.start + (Rot2::from_angle(half) * particle.velocity) * (arc * t);
            let tint = particle.color.gamma_multiply(fade * alpha);
            if particle.dust {
                p.rect_filled(
                    Rect::from_center_size(at, Vec2::splat(cell.x * 0.22)),
                    0.,
                    tint,
                );
            } else {
                p.circle_stroke(at, cell.x * 0.25 * fade, (cell.y * 0.15 * fade, tint));
            }
            true
        });
        self.blood.retain(|blood| blood.paint(p, s, now));
        self.silk.take_if(|silk| !silk.paint(p, s, now));
        self.portal.take_if(|portal| !portal.paint(p, s, now));
        self.tesla.take_if(|tesla| !tesla.paint(p, s, now));
        self.highlight.is_some()
            || !self.particles.is_empty()
            || !self.blood.is_empty()
            || self.silk.is_some()
            || self.portal.is_some()
            || self.tesla.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn jump(fx: &mut Effects, s: &CursorSettings, from: Pos2, to: Pos2, now: f64) {
        fx.jump(
            s,
            Jump {
                from,
                to,
                cell: vec2(10., 20.),
                color: Color32::RED,
                now,
                duration: 0.15,
            },
        );
    }

    fn draw(fx: &mut Effects, s: &CursorSettings, time: f64) -> Vec<Shape> {
        draw_in(&Context::default(), fx, s, time)
    }

    fn draw_in(ctx: &Context, fx: &mut Effects, s: &CursorSettings, time: f64) -> Vec<Shape> {
        ctx.begin_pass(RawInput::default());
        fx.paint(
            &ctx.layer_painter(LayerId::background()),
            s,
            vec2(10., 20.),
            Color32::RED,
            time,
        );
        ctx.end_pass()
            .shapes
            .into_iter()
            .map(|entry| entry.shape)
            .collect()
    }

    #[test]
    fn every_named_effect_draws_and_expires() {
        let ctx = Context::default();
        for (name, mode) in [
            ("sonicboom", Effect::SonicBoom),
            ("ripple", Effect::Ripple),
            ("wireframe", Effect::Wireframe),
            ("pixiedust", Effect::PixieDust),
            ("railgun", Effect::Railgun),
            ("torpedo", Effect::Torpedo),
            ("blood", Effect::Blood),
            ("portal", Effect::Portal),
            ("tesla", Effect::Tesla),
            ("silk", Effect::Silk),
        ] {
            let s: CursorSettings = toml::from_str(&format!("vfx_mode='{name}'")).unwrap();
            assert_eq!(s.vfx_mode, [mode]);
            let mut fx = Effects::default();
            jump(&mut fx, &s, pos2(50., 10.), pos2(500., 90.), 1.);
            let shapes = draw(&mut fx, &s, 1.05);
            assert!(!shapes.is_empty(), "{name}");
            match (mode, &shapes[0]) {
                (Effect::Ripple, Shape::Circle(r)) => {
                    assert!(r.stroke.width > 0. && r.fill == Color32::TRANSPARENT)
                }
                (Effect::SonicBoom, Shape::Circle(r)) => assert!(r.fill.a() > 0),
                (Effect::Wireframe, Shape::Rect(r)) => assert!(r.stroke.width > 0.),
                (Effect::Blood | Effect::Silk, Shape::Mesh(mesh)) => assert!(!mesh.is_empty()),
                (Effect::Portal, Shape::Ellipse(ring)) => assert!(ring.radius.min_elem() > 0.),
                (Effect::Tesla, Shape::Path(bolt)) => assert!(bolt.points.len() > 2),
                (Effect::PixieDust, Shape::Rect(_))
                | (Effect::Railgun | Effect::Torpedo, Shape::Circle(_)) => {
                    assert!(shapes.len() > 1)
                }
                _ => panic!("wrong shape for {name}"),
            }
            // Watch every frame. An effect must stop asking for more of them.
            for frame in 0..300 {
                draw_in(&ctx, &mut fx, &s, 1.05 + f64::from(frame) / 60.);
            }
            assert!(draw(&mut fx, &s, 6.1).is_empty(), "{name}");
            assert!(fx.particles.is_empty() && fx.highlight.is_none());
            assert!(fx.blood.is_empty() && fx.silk.is_none(), "{name}");
            assert!(fx.portal.is_none() && fx.tesla.is_none(), "{name}");
        }
    }

    #[test]
    fn mixing_trails_is_bounded_and_zero_lifetime_is_safe() {
        let mut s = CursorSettings {
            vfx_mode: vec![
                Effect::Railgun,
                Effect::Torpedo,
                Effect::PixieDust,
                Effect::Railgun,
                Effect::Ripple,
            ],
            vfx_particle_density: 100.,
            ..Default::default()
        };
        s.validate().unwrap();
        assert_eq!(s.vfx_mode.len(), 4);
        let mut fx = Effects::default();
        for _ in 0..20 {
            jump(&mut fx, &s, Pos2::ZERO, pos2(2048., 1024.), 0.);
        }
        assert_eq!(fx.particles.len(), MAX_PARTICLES);
        assert!(draw(&mut fx, &s, 10.).is_empty());
        s.vfx_particle_highlight_lifetime = 0.;
        s.vfx_particle_lifetime = 0.;
        jump(&mut fx, &s, Pos2::ZERO, pos2(10., 500.), 10.);
        assert!(draw(&mut fx, &s, 10.).is_empty());
    }

    #[test]
    fn new_effects_leave_typing_and_a_zero_lifetime_alone() {
        let mut s = CursorSettings {
            vfx_mode: vec![
                Effect::Blood,
                Effect::Portal,
                Effect::Tesla,
                Effect::Wake,
                Effect::Shatter,
            ],
            ..Default::default()
        };
        let mut fx = Effects::default();
        jump(&mut fx, &s, pos2(50., 10.), pos2(60., 10.), 1.);
        assert!(draw(&mut fx, &s, 1.02).is_empty());
        assert!(fx.wakes.is_empty() && !fx.flying && fx.struck.is_none());
        s.vfx_particle_lifetime = 0.;
        jump(&mut fx, &s, pos2(50., 10.), pos2(500., 400.), 2.);
        assert!(draw(&mut fx, &s, 2.02).is_empty());
        assert!(fx.wakes.is_empty() && !fx.flying && fx.struck.is_none());
    }

    #[test]
    fn a_low_opacity_fades_every_part_of_the_blood() {
        let s = CursorSettings {
            vfx_mode: vec![Effect::Blood],
            vfx_opacity: 25.,
            ..Default::default()
        };
        let mut fx = Effects::default();
        jump(&mut fx, &s, pos2(50., 10.), pos2(500., 400.), 1.);
        for time in [1.1, 1.3, 1.6, 2.2] {
            for shape in draw(&mut fx, &s, time) {
                let strongest = match &shape {
                    Shape::Mesh(mesh) => mesh.vertices.iter().map(|v| v.color.a()).max(),
                    Shape::Circle(circle) => Some(circle.fill.a()),
                    _ => None,
                };
                assert!(strongest.unwrap() <= 40, "{strongest:?} at {time}");
            }
        }
    }

    #[test]
    fn repeated_lightning_never_strobes() {
        let s = CursorSettings {
            vfx_mode: vec![Effect::Tesla],
            ..Default::default()
        };
        let mut fx = Effects::default();
        let mut flashes = Vec::new();
        for n in 0..8 {
            let at = 1. + f64::from(n) * 0.1;
            jump(&mut fx, &s, pos2(50., 10.), pos2(500., 400.), at);
            flashes.push(fx.tesla.as_ref().unwrap().flashes());
        }
        assert_eq!(flashes, [3, 1, 1, 1, 1, 1, 1, 1]);
    }
}
