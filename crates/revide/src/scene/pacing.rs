//! Limit animation wakes independently of editor updates and input events.
use eframe::egui::{Context, Id};
use std::time::{Duration, Instant};

// Aim for one sample per 120 Hz refresh. Slower displays keep their vsync.
// The timer runs from the start of the root update, including time spent
// preparing the grid and cursor, so they share one deadline.
pub(crate) const FRAME: Duration = Duration::from_nanos(1_000_000_000 / 120);

#[derive(Clone, Copy)]
struct Paint {
    start: Instant,
    scheduled: Duration,
    animated: bool,
}

fn paint_id() -> Id {
    Id::new("revide-scene-paint")
}

pub(crate) fn begin(ctx: &Context) {
    let paint = Paint {
        start: Instant::now(),
        scheduled: Duration::MAX,
        animated: false,
    };
    ctx.data_mut(|data| *data.get_temp_mut_or_default::<Option<Paint>>(paint_id()) = Some(paint));
}

/// Was the last editor paint animating? A blink deadline by itself
/// must not turn an ordinary redraw into an animation opportunity.
pub(crate) fn animating(ctx: &Context) -> bool {
    ctx.data(|data| {
        data.get_temp::<Option<Paint>>(paint_id())
            .flatten()
            .is_some_and(|paint| paint.animated)
    })
}

pub(crate) fn animate(ctx: &Context) {
    schedule(ctx, FRAME, true);
}

/// Sample short typing trails at 60 Hz so their redraws leave room for the
/// next edit. Keep the final wake within the usual frame of the end time.
pub(crate) fn typing_trail(ctx: &Context, remaining: f64) {
    let interval = Duration::from_secs_f64(remaining).clamp(FRAME, FRAME * 2);
    schedule(ctx, interval, true);
}

pub(crate) fn after(ctx: &Context, interval: Duration) {
    schedule(ctx, interval, false);
}

fn schedule(ctx: &Context, interval: Duration, animated: bool) {
    let elapsed = ctx.data_mut(|data| {
        let Some(paint) = data.get_temp_mut_or_default::<Option<Paint>>(paint_id()) else {
            return Some(Duration::ZERO);
        };
        paint.animated |= animated;
        // A scroll, a cursor trail and its particles can all draw on one pass.
        if interval >= paint.scheduled {
            return None;
        }
        paint.scheduled = interval;
        Some(paint.start.elapsed())
    });
    let Some(elapsed) = elapsed else { return };
    let predicted = ctx.input(|i| Duration::try_from_secs_f32(i.predicted_dt).unwrap_or_default());
    // egui 0.32 subtracts predicted_dt and requests two passes for a zero
    // argument. Preserve the intended delay and only request one pass.
    ctx.request_repaint_after(delay(interval, elapsed, predicted));
}

fn delay(interval: Duration, elapsed: Duration, predicted: Duration) -> Duration {
    let remaining = interval.saturating_sub(elapsed);
    (predicted + remaining).max(Duration::from_nanos(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{RawInput, ViewportId};

    #[test]
    fn typing_yields_to_faster_motion_and_finishes_on_time() {
        let ctx = Context::default();
        let scheduled = || {
            ctx.data(|data| {
                data.get_temp::<Option<Paint>>(paint_id())
                    .flatten()
                    .unwrap()
                    .scheduled
            })
        };
        let _ = ctx.run(Default::default(), |ctx| {
            begin(ctx);
            typing_trail(ctx, 0.04);
            assert!(animating(ctx));
            assert_eq!(scheduled(), FRAME * 2);
            animate(ctx);
            typing_trail(ctx, 0.04);
            assert_eq!(scheduled(), FRAME);

            begin(ctx);
            typing_trail(ctx, 0.012);
            assert_eq!(scheduled(), Duration::from_millis(12));
            typing_trail(ctx, 0.001);
            assert_eq!(scheduled(), FRAME);
        });
    }

    #[test]
    fn a_near_blink_deadline_is_not_motion() {
        let ctx = Context::default();
        let _ = ctx.run(Default::default(), |ctx| {
            begin(ctx);
            after(ctx, Duration::from_millis(1));
            assert!(!animating(ctx));
            // Even when the earlier blink already scheduled the next frame.
            animate(ctx);
            assert!(animating(ctx));
        });
        let _ = ctx.run(Default::default(), begin);
        assert!(!animating(&ctx));
    }

    #[test]
    fn scroll_and_cursor_share_one_wake() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };
        let ctx = Context::default();
        for _ in 0..3 {
            let _ = ctx.run(RawInput::default(), |_| {});
        }
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        ctx.set_request_repaint_callback(move |_| {
            counter.fetch_add(1, Ordering::Relaxed);
        });
        let _ = ctx.run(RawInput::default(), |ctx| {
            begin(ctx);
            assert!(!animating(ctx));
            animate(ctx);
            assert!(animating(ctx));
            animate(ctx);
            after(ctx, Duration::from_millis(550));
        });
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        let _ = ctx.run(RawInput::default(), |_| {});
        assert!(!ctx.has_requested_repaint());
    }

    #[test]
    fn one_animation_pass_includes_paint_time_and_yields_to_editor_updates() {
        let ctx = Context::default();
        for _ in 0..3 {
            let _ = ctx.run(RawInput::default(), |_| {});
        }
        let spent = Duration::from_millis(3);
        for hz in [60., 120.] {
            let predicted_dt = 1. / hz;
            let output = ctx.run(
                RawInput {
                    predicted_dt,
                    ..Default::default()
                },
                |ctx| {
                    ctx.request_repaint_after(delay(
                        FRAME,
                        spent,
                        Duration::from_secs_f32(predicted_dt),
                    ));
                },
            );
            assert_eq!(
                output.viewport_output[&ViewportId::ROOT].repaint_delay,
                FRAME - spent
            );
            ctx.request_repaint_after(Duration::from_micros(1));
            let next = ctx.run(RawInput::default(), |_| {});
            assert_eq!(
                next.viewport_output[&ViewportId::ROOT].repaint_delay,
                Duration::MAX
            );
        }
        assert_eq!(delay(FRAME, FRAME * 2, FRAME), FRAME);
        assert!(!delay(FRAME, FRAME, Duration::ZERO).is_zero());
    }
}
