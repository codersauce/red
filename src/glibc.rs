//! Keeps Red running on glibc 2.34, the oldest version that its Linux packages support.
//!
//! A program needs the glibc in which a function last changed, as the build machine knows
//! it. `hypot` got a new version in 2.35, and `f64::hypot` calls it, for example in merman.
//! This one takes its place. It can go when the packages require glibc 2.35 or newer.
//! `scripts/check_release.py` fails when another function needs too much.

#[no_mangle]
extern "C" fn hypot(x: f64, y: f64) -> f64 {
    libm::hypot(x, y)
}

#[cfg(test)]
mod tests {
    use std::f64::consts::SQRT_2;

    const INFINITY: f64 = f64::INFINITY;
    const NAN: f64 = f64::NAN;

    #[test]
    fn hypot_is_right_at_the_limits() {
        // The smallest number above zero.
        let tiny = f64::from_bits(1);
        for (x, y, expected) in [
            (3.0, 4.0, 5.0),
            (-3.0, 4.0, 5.0),
            (0.0, -0.0, 0.0),
            (0.0, -2.5, 2.5),
            // Their squares are too large or too small for a number.
            (3e300, 4e300, 5e300),
            (3e-300, 4e-300, 5e-300),
            (f64::MAX, 0.0, f64::MAX),
            (f64::MAX, 1.0, f64::MAX),
            (f64::MAX, f64::MAX, INFINITY),
            (tiny, 0.0, tiny),
            (3.0 * tiny, 4.0 * tiny, 5.0 * tiny),
            (1.0, 1.0, SQRT_2),
            (1.0, 1e-300, 1.0),
            // Infinity wins over NaN.
            (INFINITY, 1.0, INFINITY),
            (f64::NEG_INFINITY, NAN, INFINITY),
            (NAN, INFINITY, INFINITY),
        ] {
            for (x, y) in [(x, y), (y, x)] {
                for actual in [super::hypot(x, y), std::hint::black_box(x).hypot(y)] {
                    let step = actual.to_bits().abs_diff(expected.to_bits());
                    assert!(
                        step <= 1,
                        "hypot({x:e}, {y:e}) = {actual:e}, not {expected:e}"
                    );
                }
            }
        }
        for (x, y) in [(NAN, 1.0), (0.0, NAN), (NAN, NAN)] {
            assert!(super::hypot(x, y).is_nan(), "hypot({x}, {y})");
        }
    }
}
