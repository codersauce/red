//! Keeps Red and Revide running on glibc 2.34, the oldest version that Red's Linux packages
//! support.
//!
//! A program needs the glibc in which a function last changed, as the build machine knows
//! it. The functions here take the place of those that changed later:
//!
//! - `hypot` and `hypotf` in 2.35. `f64::hypot` calls the first, for example in merman, and
//!   `f32::hypot` the second.
//! - `atan2f` in 2.43, which `f32::atan2` calls.
//! - `acosf`, `acoshf`, `asinf`, `coshf` and `sinhf` in 2.43. Only Revide needs them.
//!
//! Each can go when the packages require that glibc or a newer one.
//! `scripts/check_release.py` fails when another function needs too much.

#[no_mangle]
extern "C" fn hypot(x: f64, y: f64) -> f64 {
    libm::hypot(x, y)
}

#[no_mangle]
extern "C" fn hypotf(x: f32, y: f32) -> f32 {
    libm::hypotf(x, y)
}

#[no_mangle]
extern "C" fn atan2f(y: f32, x: f32) -> f32 {
    libm::atan2f(y, x)
}

#[no_mangle]
extern "C" fn acosf(x: f32) -> f32 {
    libm::acosf(x)
}

#[no_mangle]
extern "C" fn acoshf(x: f32) -> f32 {
    libm::acoshf(x)
}

#[no_mangle]
extern "C" fn asinf(x: f32) -> f32 {
    libm::asinf(x)
}

#[no_mangle]
extern "C" fn coshf(x: f32) -> f32 {
    libm::coshf(x)
}

#[no_mangle]
extern "C" fn sinhf(x: f32) -> f32 {
    libm::sinhf(x)
}

#[cfg(test)]
mod tests {
    use std::f32::consts::{FRAC_PI_2, FRAC_PI_3, FRAC_PI_4, FRAC_PI_6, PI};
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

    #[test]
    fn hypotf_is_right_at_the_limits() {
        const INFINITY: f32 = f32::INFINITY;
        const NAN: f32 = f32::NAN;
        // The smallest number above zero.
        let tiny = f32::from_bits(1);
        for (x, y, expected) in [
            (3.0, 4.0, 5.0),
            (-3.0, 4.0, 5.0),
            (0.0, -0.0, 0.0),
            (0.0, -2.5, 2.5),
            // Their squares are too large or too small for a number.
            (3e30, 4e30, 5e30),
            (3e-30, 4e-30, 5e-30),
            (f32::MAX, 0.0, f32::MAX),
            (f32::MAX, 1.0, f32::MAX),
            (f32::MAX, f32::MAX, INFINITY),
            (tiny, 0.0, tiny),
            (3.0 * tiny, 4.0 * tiny, 5.0 * tiny),
            (1.0, 1.0, std::f32::consts::SQRT_2),
            (1.0, 1e-30, 1.0),
            // Infinity wins over NaN.
            (INFINITY, 1.0, INFINITY),
            (f32::NEG_INFINITY, NAN, INFINITY),
            (NAN, INFINITY, INFINITY),
        ] {
            for (x, y) in [(x, y), (y, x)] {
                for actual in [super::hypotf(x, y), std::hint::black_box(x).hypot(y)] {
                    let step = actual.to_bits().abs_diff(expected.to_bits());
                    assert!(
                        step <= 1,
                        "hypotf({x:e}, {y:e}) = {actual:e}, not {expected:e}"
                    );
                }
            }
        }
        for (x, y) in [(NAN, 1.0), (0.0, NAN), (NAN, NAN)] {
            assert!(super::hypotf(x, y).is_nan(), "hypotf({x}, {y})");
        }
    }

    #[test]
    fn atan2f_is_right_at_the_limits() {
        const INFINITY: f32 = f32::INFINITY;
        const NAN: f32 = f32::NAN;
        let tiny = f32::from_bits(1);
        for (y, x, expected) in [
            // The four quadrants, and the axes between them.
            (1.0, 1.0, FRAC_PI_4),
            (1.0, -1.0, 3.0 * FRAC_PI_4),
            (3.0, 4.0, 0.643_501_1),
            (3.0, -4.0, 2.498_091_5),
            (2.0, 0.0, FRAC_PI_2),
            (2.0, -0.0, FRAC_PI_2),
            // The sign of a zero counts.
            (0.0, 0.0, 0.0),
            (0.0, -0.0, PI),
            (0.0, 2.0, 0.0),
            (0.0, -2.0, PI),
            (INFINITY, 1.0, FRAC_PI_2),
            (INFINITY, -1.0, FRAC_PI_2),
            (1.0, INFINITY, 0.0),
            (1.0, f32::NEG_INFINITY, PI),
            (INFINITY, INFINITY, FRAC_PI_4),
            (INFINITY, f32::NEG_INFINITY, 3.0 * FRAC_PI_4),
            // Their quotient is too large or too small for a number.
            (f32::MAX, tiny, FRAC_PI_2),
            (tiny, f32::MAX, 0.0),
            (tiny, -f32::MAX, PI),
            (tiny, 1.0, tiny),
            (tiny, tiny, FRAC_PI_4),
        ] {
            // Below the axis, it is the same with the other sign, also for zero.
            for (y, expected) in [(y, expected), (-y, -expected)] {
                for actual in [super::atan2f(y, x), std::hint::black_box(y).atan2(x)] {
                    let step = actual.to_bits().abs_diff(expected.to_bits());
                    assert!(
                        step <= 1,
                        "atan2f({y:e}, {x:e}) = {actual:e}, not {expected:e}"
                    );
                }
            }
        }
        for (y, x) in [(NAN, 1.0), (0.0, NAN), (NAN, NAN), (NAN, INFINITY)] {
            assert!(super::atan2f(y, x).is_nan(), "atan2f({y}, {x})");
        }
    }

    #[test]
    fn functions_of_one_number_are_right_at_the_limits() {
        const INFINITY: f32 = f32::INFINITY;
        const NAN: f32 = f32::NAN;
        type Function = extern "C" fn(f32) -> f32;
        let check = |name: &str, function: Function, cases: &[(f32, f32)]| {
            for &(x, expected) in cases {
                let actual = function(std::hint::black_box(x));
                if expected.is_nan() {
                    assert!(actual.is_nan(), "{name}({x:e}) = {actual:e}");
                    continue;
                }
                let step = actual.to_bits().abs_diff(expected.to_bits());
                assert!(step <= 1, "{name}({x:e}) = {actual:e}, not {expected:e}");
            }
            assert!(function(NAN).is_nan(), "{name}(NaN)");
        };
        // Below zero, it is the same with the other sign, also for zero.
        let odd = |cases: &[(f32, f32)]| {
            let mirrored = cases.iter().map(|&(x, expected)| (-x, -expected));
            cases.iter().copied().chain(mirrored).collect::<Vec<_>>()
        };
        let tiny = f32::from_bits(1);

        check(
            "acosf",
            super::acosf,
            &[
                (1.0, 0.0),
                (0.5, FRAC_PI_3),
                (0.0, FRAC_PI_2),
                (-0.5, 2.094_395_2),
                (-1.0, PI),
                (1.1, NAN),
                (INFINITY, NAN),
            ],
        );
        check(
            "asinf",
            super::asinf,
            &odd(&[
                (0.0, 0.0),
                (tiny, tiny),
                (0.5, FRAC_PI_6),
                (1.0, FRAC_PI_2),
                (1.1, NAN),
            ]),
        );
        check(
            "acoshf",
            super::acoshf,
            &[
                (1.0, 0.0),
                (2.0, 1.316_958),
                (f32::MAX, 89.415_99),
                (INFINITY, INFINITY),
                (0.5, NAN),
                (-2.0, NAN),
            ],
        );
        // The last number before each of these two grows too large is about 89.4.
        check(
            "coshf",
            super::coshf,
            &[
                (0.0, 1.0),
                (tiny, 1.0),
                (1.0, 1.543_080_6),
                (-1.0, 1.543_080_6),
                (89.0, 2.244_806_4e38),
                (90.0, INFINITY),
                (-INFINITY, INFINITY),
            ],
        );
        check(
            "sinhf",
            super::sinhf,
            &odd(&[
                (0.0, 0.0),
                (tiny, tiny),
                (1.0, 1.175_201_2),
                (89.0, 2.244_806_4e38),
                (90.0, INFINITY),
                (INFINITY, INFINITY),
            ]),
        );
    }
}
