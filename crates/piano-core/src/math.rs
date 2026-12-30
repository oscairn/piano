// SPDX-License-Identifier: AGPL-3.0-or-later
//! The float functions the instrument uses: std's, or the libm crate's where there is no standard library.

macro_rules! functions {
    ($($name:ident($t:ty) $method:ident $libm:ident;)*) => {$(
        #[inline]
        pub fn $name(x: $t) -> $t {
            #[cfg(feature = "std")]
            return x.$method();
            #[cfg(not(feature = "std"))]
            return libm::$libm(x);
        }
    )*};
}
functions! {
    sin(f64) sin sin;
    cos(f64) cos cos;
    exp(f64) exp exp;
    ln(f64) ln log;
    sqrt(f64) sqrt sqrt;
    sinf(f32) sin sinf;
    cosf(f32) cos cosf;
    exp2f(f32) exp2 exp2f;
    sqrtf(f32) sqrt sqrtf;
}

#[inline]
pub fn powf(x: f32, y: f32) -> f32 {
    #[cfg(feature = "std")]
    return x.powf(y);
    #[cfg(not(feature = "std"))]
    return libm::powf(x, y);
}

/// `a * b + c`, fused where that is one instruction (elsewhere a fused one would be a slow library call).
#[inline(always)]
pub fn madd(a: f32, b: f32, c: f32) -> f32 {
    #[cfg(all(feature = "std", target_arch = "aarch64"))]
    return a.mul_add(b, c);
    #[cfg(not(all(feature = "std", target_arch = "aarch64")))]
    return a * b + c;
}

/// Decibels to a gain; -60 dB and below (or NaN) is off, as the level parameters say.
#[inline]
pub fn gain(db: f32) -> f32 {
    if db.is_nan() || db <= -60.0 {
        0.0
    } else {
        exp2f(db.min(60.0) * 0.166_096_4)
    }
}
