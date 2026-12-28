#![allow(clippy::needless_range_loop)]
//! Curve points and constant-time scalar multiplication.
//!
//! All working values live in one scratchpad `W` owned by `scalar_mul`;
//! the point routines address it by index, so they hold no field-element
//! locals of their own and in-place / aliased operands are free.

use crate::field::{add_at, cmov_at, enter_at, inv_at, is_zero, mul_at, sqr_at, sub_at, Fe};

/// Curve parameter `b` in the Montgomery domain.
const B: Fe = Fe([
    0x29c4_bddf,
    0xd89c_df62,
    0x7884_3090,
    0xacf0_05cd,
    0xf721_2ed6,
    0xe5a2_20ab,
    0x0487_4834,
    0xdc30_061d,
]);

const GX: Fe = Fe([
    0x18a9_143c,
    0x79e7_30d4,
    0x5fed_b601,
    0x75ba_95fc,
    0x7762_2510,
    0x79fb_732b,
    0xa537_55c6,
    0x1890_5f76,
]);

const GY: Fe = Fe([
    0xce95_560a,
    0xddf2_5357,
    0xba19_e45c,
    0x8b4a_b8e4,
    0xdd21_f325,
    0xd2e8_8688,
    0x2588_5d85,
    0x8571_ff18,
]);

pub fn generator() -> (Fe, Fe) {
    (GX, GY)
}

/// `y^2 == x^3 - 3x + b` and not `(0, 0)`. Inputs in Montgomery domain.
#[inline(never)]
pub fn on_curve(x: &Fe, y: &Fe) -> bool {
    // slots: 0 = x, 1 = y, 2 = lhs, 3 = rhs
    let mut w = [*x, *y, Fe::ZERO, Fe::ZERO];
    sqr_at(&mut w, 2, 1);
    sqr_at(&mut w, 3, 0);
    mul_at(&mut w, 3, 3, 0);
    sub_at(&mut w, 3, 3, 0);
    sub_at(&mut w, 3, 3, 0);
    sub_at(&mut w, 3, 3, 0);
    w[0] = B;
    add_at(&mut w, 3, 3, 0);
    let ok = w[2].ct_eq(&w[3]) && !(is_zero(x) && is_zero(y));
    crate::wipe_fe(&mut w);
    ok
}

// Scratchpad slots used by the ladder.
const X: usize = 0; // accumulator, Jacobian
const Y: usize = 1;
const Z: usize = 2;
const PX: usize = 3; // base point, affine
const PY: usize = 4;
const NY: usize = 5; // -py
const PU: usize = 6; // +-py selected for this bit
const SO: usize = 7; // odd scalar
const T0: usize = 8; // temporaries shared by double / add_mixed / to_affine
const T1: usize = 9;
const T2: usize = 10;
const T3: usize = 11;
const SLOTS: usize = 12;

type W = [Fe; SLOTS];

/// Jacobian doubling, `a = -3`. Complete for points on the curve.
#[inline(never)]
fn double(w: &mut W) {
    let (m, s, u, t) = (T0, T1, T2, T3);

    // m = 3 (x + z^2)(x - z^2)
    sqr_at(w, t, Z); // z^2
    add_at(w, m, X, t);
    sub_at(w, u, X, t);
    mul_at(w, s, m, u);
    add_at(w, m, s, s);
    add_at(w, m, m, s);

    // s = 4 x y^2
    sqr_at(w, u, Y);
    add_at(w, u, u, u); // 2 y^2
    mul_at(w, s, X, u);
    add_at(w, s, s, s);

    // u = 8 y^4
    mul_at(w, u, u, u);
    add_at(w, u, u, u);

    // z3 = 2 y z (before y is overwritten)
    mul_at(w, t, Y, Z);
    add_at(w, Z, t, t);

    // x3 = m^2 - 2 s
    sqr_at(w, t, m);
    sub_at(w, t, t, s);
    sub_at(w, t, t, s);

    // y3 = m (s - x3) - u
    sub_at(w, s, s, t);
    mul_at(w, s, s, m);
    sub_at(w, Y, s, u);
    w[X] = w[t];
}

/// Mixed Jacobian + affine addition with `(px, w[qy])`. Requires `P` not
/// infinity and `P != ±Q`, `Q` not infinity (guaranteed by the ladder's
/// invariants).
#[inline(never)]
fn add_mixed(w: &mut W, qy: usize) {
    let (t1, t2, t3, h2) = (T0, T1, T2, T3);

    // t1 = x2 z1^2
    sqr_at(w, h2, Z);
    mul_at(w, t2, h2, Z); // z1^3
    mul_at(w, t1, h2, PX);
    // t2 = y2 z1^3
    mul_at(w, t2, t2, qy);
    // h = u2 - u1
    sub_at(w, t1, t1, X);
    // r = s2 - s1
    sub_at(w, t2, t2, Y);
    // z3 = z1 h
    mul_at(w, Z, Z, t1);
    // h^2, h^3
    sqr_at(w, h2, t1);
    mul_at(w, t1, h2, t1);
    // x1 h^2
    mul_at(w, t3, h2, X);
    // x3 = r^2 - 2 x1 h^2 - h^3
    sqr_at(w, h2, t2);
    sub_at(w, h2, h2, t3);
    sub_at(w, h2, h2, t3);
    sub_at(w, X, h2, t1);
    // y3 = r (x1 h^2 - x3) - y1 h^3
    sub_at(w, t3, t3, X);
    mul_at(w, t3, t3, t2);
    mul_at(w, t1, t1, Y);
    sub_at(w, Y, t3, t1);
}

/// `(x, y, z) -> (x / z^2, y / z^3)`. If `z == 0`, result is `(0, 0)`.
#[inline(never)]
fn to_affine(w: &mut W) {
    let (zi, t) = (T0, T1);
    inv_at(w, zi, Z);
    sqr_at(w, t, zi);
    mul_at(w, X, X, t);
    mul_at(w, t, t, zi);
    mul_at(w, Y, Y, t);
}

/// `(rx, ry) = s * (px, py)`, affine in, affine out, Montgomery domain.
///
/// Constant-time signed binary ladder: `s` is replaced by the odd `s` or
/// `n - s` (with the point negated accordingly), then
/// `R = 2R ± P'` for bits 255 down to 1, selecting the sign with `cmov`.
#[inline(never)]
pub fn scalar_mul(rx: &mut Fe, ry: &mut Fe, px: &Fe, py: &Fe, s: &Fe) {
    use crate::field::N;

    let mut w = [Fe::ZERO; SLOTS];
    w[PX] = *px;
    w[PY] = *py;

    // s_odd = (s even) ? n - s : s
    {
        let mut b = 0u64;
        for i in 0..8 {
            let d = (N.0[i] as u64).wrapping_sub(s.0[i] as u64).wrapping_sub(b);
            w[SO].0[i] = d as u32;
            b = (d >> 63) & 1;
        }
    }
    let negate = (!s.0[0]) & 1;
    w[T0] = *s;
    cmov_at(&mut w, SO, T0, 1 - negate);

    sub_at(&mut w, NY, PU, PY); // PU is zero: -py

    // R = P' = (px, (-1)^negate py, 1)
    w[X] = w[PX];
    w[Y] = w[PY];
    w[Z] = Fe([1, 0, 0, 0, 0, 0, 0, 0]);
    enter_at(&mut w, Z);
    cmov_at(&mut w, Y, NY, negate);

    let mut i = 255;
    while i > 0 {
        let bit = (w[SO].0[i / 32] >> (i % 32)) & 1;
        // py_use = sbit(bit) * (-1)^negate * py
        w[PU] = Fe::ZERO;
        cmov_at(&mut w, PU, PY, bit ^ negate);
        cmov_at(&mut w, PU, NY, (1 - bit) ^ negate);

        double(&mut w);
        add_mixed(&mut w, PU);
        i -= 1;
    }

    to_affine(&mut w);
    *rx = w[X];
    *ry = w[Y];
    crate::wipe_fe(&mut w);
}
