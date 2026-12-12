//! Cursor visuals consume logical positions only. Updating a theme or settings
//! never writes to the editor's cursor, document, or mode.
use eframe::egui::{emath::Rot2, *};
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

#[derive(Default)]
pub struct Effects {
    particles: VecDeque<Particle>,
    highlight: Option<(Pos2, f64)>,
    fraction: f32,
    seed: u32,
}
impl Effects {
    // A reproducible spread also keeps deterministic paint tests independent of wall time.
    fn sample(&mut self) -> f32 {
        self.seed = self.seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (self.seed >> 8) as f32 / 16777216.
    }

    pub fn jump(
        &mut self,
        settings: &CursorSettings,
        from: Pos2,
        to: Pos2,
        height: f32,
        color: Color32,
        now: f64,
    ) {
        if settings.vfx_mode.is_empty() || settings.vfx_opacity == 0. || from == to {
            return;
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
                _ => {}
            }
            if settings.vfx_particle_lifetime == 0. {
                continue;
            }
            for i in 0..n {
                let f = (i as f32 + 0.5) / n as f32;
                let angle = self.sample() * std::f32::consts::TAU;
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
                        self.sample(),
                        (Vec2::angled(angle) - 1.5 * direction).normalized(),
                        self.sample() * 1.6 - 0.8,
                    ),
                    Effect::PixieDust => (
                        self.sample(),
                        vec2(angle.cos() * 1.5, 1.2 + angle.sin().abs() * 3.),
                        self.sample() * 1.6 - 0.8,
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
        self.highlight.is_some() || !self.particles.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn draw(fx: &mut Effects, s: &CursorSettings, time: f64) -> Vec<Shape> {
        let ctx = Context::default();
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
        for (name, mode) in [
            ("sonicboom", Effect::SonicBoom),
            ("ripple", Effect::Ripple),
            ("wireframe", Effect::Wireframe),
            ("pixiedust", Effect::PixieDust),
            ("railgun", Effect::Railgun),
            ("torpedo", Effect::Torpedo),
        ] {
            let s: CursorSettings = toml::from_str(&format!("vfx_mode='{name}'")).unwrap();
            assert_eq!(s.vfx_mode, [mode]);
            let mut fx = Effects::default();
            fx.jump(&s, pos2(50., 10.), pos2(500., 90.), 20., Color32::RED, 1.);
            let shapes = draw(&mut fx, &s, 1.01);
            assert!(!shapes.is_empty(), "{name}");
            match (mode, &shapes[0]) {
                (Effect::Ripple, Shape::Circle(r)) => {
                    assert!(r.stroke.width > 0. && r.fill == Color32::TRANSPARENT)
                }
                (Effect::SonicBoom, Shape::Circle(r)) => assert!(r.fill.a() > 0),
                (Effect::Wireframe, Shape::Rect(r)) => assert!(r.stroke.width > 0.),
                (Effect::PixieDust, Shape::Rect(_))
                | (Effect::Railgun | Effect::Torpedo, Shape::Circle(_)) => {
                    assert!(shapes.len() > 1)
                }
                _ => panic!("wrong shape for {name}"),
            }
            assert!(draw(&mut fx, &s, 2.).is_empty());
            assert!(fx.particles.is_empty() && fx.highlight.is_none());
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
            fx.jump(&s, Pos2::ZERO, pos2(2048., 1024.), 16., Color32::RED, 0.);
        }
        assert_eq!(fx.particles.len(), MAX_PARTICLES);
        assert!(draw(&mut fx, &s, 10.).is_empty());
        s.vfx_particle_highlight_lifetime = 0.;
        s.vfx_particle_lifetime = 0.;
        fx.jump(&s, Pos2::ZERO, pos2(10., 500.), 16., Color32::RED, 10.);
        assert!(draw(&mut fx, &s, 10.).is_empty());
    }
}
