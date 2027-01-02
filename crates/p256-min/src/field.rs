#![allow(clippy::needless_range_loop)]
//! 256-bit modular arithmetic on 8 little-endian `u32` limbs.
//!
//! The ladder keeps its whole working set in one `[Fe; N]` scratchpad and
//! addresses operands by index (`*_at` functions). Indices may alias freely,
//! which removes both the borrow-checker restrictions and the temporary
//! copies of in-place operations. The index wrappers are safe; only the
//! internal raw-pointer cores are `unsafe`, and they touch memory solely
//! through raw pointers, so an output that aliases an input never creates
//! overlapping references.

/// A 256-bit integer, little-endian limbs.
#[derive(Clone, Copy)]
pub struct Fe(pub [u32; 8]);

/// Field prime `p = 2^256 - 2^224 + 2^192 + 2^96 - 1`.
pub const P: Fe = Fe([
    0xffff_ffff,
    0xffff_ffff,
    0xffff_ffff,
    0x0000_0000,
    0x0000_0000,
    0x0000_0000,
    0x0000_0001,
    0xffff_ffff,
]);

/// Group order `n`.
pub const N: Fe = Fe([
    0xfc63_2551,
    0xf3b9_cac2,
    0xa717_9e84,
    0xbce6_faad,
    0xffff_ffff,
    0xffff_ffff,
    0x0000_0000,
    0xffff_ffff,
]);

/// `2^512 mod p`.
const R2: Fe = Fe([
    0x0000_0003,
    0x0000_0000,
    0xffff_ffff,
    0xffff_fffb,
    0xffff_fffe,
    0xffff_ffff,
    0xffff_fffd,
    0x0000_0004,
]);

type L = [u32; 8];

#[inline(always)]
unsafe fn ld(p: *const L, i: usize) -> u32 {
    p.cast::<u32>().add(i).read()
}

#[inline(always)]
unsafe fn st(p: *mut L, i: usize, v: u32) {
    p.cast::<u32>().add(i).write(v)
}

/// `z = x + y`, returns carry. `z` may alias `x` or `y`.
#[inline(always)]
unsafe fn add_raw(z: *mut L, x: *const L, y: *const L) -> u32 {
    let mut c = 0u64;
    for i in 0..8 {
        let s = ld(x, i) as u64 + ld(y, i) as u64 + c;
        st(z, i, s as u32);
        c = s >> 32;
    }
    c as u32
}

/// `z = x - y`, returns borrow. `z` may alias `x` or `y`.
#[inline(always)]
unsafe fn sub_raw(z: *mut L, x: *const L, y: *const L) -> u32 {
    let mut b = 0u64;
    for i in 0..8 {
        let d = (ld(x, i) as u64)
            .wrapping_sub(ld(y, i) as u64)
            .wrapping_sub(b);
        st(z, i, d as u32);
        b = (d >> 63) & 1;
    }
    b as u32
}

/// `z = c ? x : z`, constant-time in `c` (which must be 0 or 1). `z` may alias `x`.
#[inline(always)]
unsafe fn cmov_raw(z: *mut L, x: *const L, c: u32) {
    let mask = core::hint::black_box(0u32.wrapping_sub(c & 1));
    for i in 0..8 {
        let zi = ld(z, i);
        st(z, i, zi ^ (mask & (zi ^ ld(x, i))));
    }
}

/// `x < y`.
#[inline(always)]
pub fn lt(x: &Fe, y: &Fe) -> bool {
    let mut t = [0u32; 8];
    // SAFETY: three distinct, valid limb arrays.
    unsafe { sub_raw(&mut t, &x.0, &y.0) == 1 }
}

pub fn is_zero(x: &Fe) -> bool {
    let mut d = 0u32;
    for w in x.0.iter() {
        d |= *w;
    }
    d == 0
}

impl Fe {
    pub const ZERO: Fe = Fe([0; 8]);

    pub fn from_be_bytes(b: &[u8; 32]) -> Fe {
        let mut l = [0u32; 8];
        for i in 0..8 {
            let j = 28 - 4 * i;
            l[i] = u32::from_be_bytes([b[j], b[j + 1], b[j + 2], b[j + 3]]);
        }
        Fe(l)
    }

    pub fn to_be_bytes(self) -> [u8; 32] {
        let mut b = [0u8; 32];
        for i in 0..8 {
            let j = 28 - 4 * i;
            b[j..j + 4].copy_from_slice(&self.0[i].to_be_bytes());
        }
        b
    }

    /// Constant-time equality.
    pub fn ct_eq(&self, o: &Fe) -> bool {
        let mut d = 0u32;
        for i in 0..8 {
            d |= self.0[i] ^ o.0[i];
        }
        d == 0
    }
}

/// Montgomery multiplication mod p: `z = x * y * 2^-256 mod p`. CIOS.
/// `z` may alias `x` or `y` (the result is written only at the end).
///
/// `a[j] * b[i] + t + c <= (2^32-1)^2 + 2(2^32-1) = 2^64 - 1`, so the
/// `u64` accumulator never overflows.
#[inline(never)]
unsafe fn mont_mul_raw(z: *mut L, x: *const L, y: *const L) {
    let mut t = [0u32; 10];
    for i in 0..8 {
        let bi = ld(y, i) as u64;
        let mut c = 0u64;
        for j in 0..8 {
            let s = ld(x, j) as u64 * bi + t[j] as u64 + c;
            t[j] = s as u32;
            c = s >> 32;
        }
        let s = t[8] as u64 + c;
        t[8] = s as u32;
        t[9] = (s >> 32) as u32;

        // m = t[0] * n' mod 2^32, and n' = -p^-1 mod 2^32 = 1.
        let m = t[0] as u64;
        // Low limb of t[0] + m * p[0] is zero by construction; compute carry.
        let s = t[0] as u64 + m * P.0[0] as u64;
        let mut c = s >> 32;
        for j in 1..8 {
            let s = t[j] as u64 + m * P.0[j] as u64 + c;
            t[j - 1] = s as u32;
            c = s >> 32;
        }
        let s = t[8] as u64 + c;
        t[7] = s as u32;
        t[8] = t[9] + (s >> 32) as u32;
    }
    // t < 2p: subtract p if t >= p.
    let tl: L = [t[0], t[1], t[2], t[3], t[4], t[5], t[6], t[7]];
    let mut r = [0u32; 8];
    let borrow = sub_raw(&mut r, &tl, &P.0);
    let ge = t[8] | (1 - borrow); // t >= p
    for i in 0..8 {
        st(z, i, tl[i]);
    }
    cmov_raw(z, &r, ge);
}

/// `z = (x + y) mod p`, inputs in `[0, p)`. `z` may alias `x` or `y`.
#[inline(never)]
unsafe fn add_mod_raw(z: *mut L, x: *const L, y: *const L) {
    let carry = add_raw(z, x, y);
    let mut r = [0u32; 8];
    let borrow = sub_raw(&mut r, z, &P.0);
    let use_sub = carry | (1 - borrow);
    cmov_raw(z, &r, use_sub);
}

/// `z = (x - y) mod p`, inputs in `[0, p)`. `z` may alias `x` or `y`.
#[inline(never)]
unsafe fn sub_mod_raw(z: *mut L, x: *const L, y: *const L) {
    let borrow = sub_raw(z, x, y);
    let mut r = [0u32; 8];
    add_raw(&mut r, z, &P.0);
    cmov_raw(z, &r, borrow);
}

/// `z *= 2^256 mod p`. `z` may alias nothing else; in place.
#[inline(never)]
unsafe fn enter_raw(z: *mut L) {
    mont_mul_raw(z, z, &R2.0);
}

/// `z *= 2^-256 mod p`, in place.
#[inline(never)]
unsafe fn leave_raw(z: *mut L) {
    mont_mul_raw(z, z, &[1, 0, 0, 0, 0, 0, 0, 0]);
}

/// `z = x^-1` in the Montgomery domain (or 0 if `x == 0`), via `x^(p-2)`.
/// `z` may alias `x`; `scratch` must be distinct from both.
///
/// The exponent is public, so the bit-dependent multiplies may branch.
#[inline(never)]
unsafe fn inv_raw(z: *mut L, x: *const L, scratch: *mut L) {
    for i in 0..8 {
        st(scratch, i, ld(x, i));
    }
    for i in 0..8 {
        st(z, i, 0);
    }
    st(z, 0, 1);
    enter_raw(z);
    let mut i = 0;
    let mut limb = P.0[0] - 2;
    loop {
        for _ in 0..32 {
            if limb & 1 != 0 {
                mont_mul_raw(z, z, scratch);
            }
            mont_mul_raw(scratch, scratch, scratch);
            limb >>= 1;
        }
        if i == 7 {
            break;
        }
        i += 1;
        limb = P.0[i];
    }
}

// ---------------------------------------------------------------------------
// Index-addressed operations on a scratchpad. Any indices may be equal.
// ---------------------------------------------------------------------------

#[inline(always)]
fn ptr<const N: usize>(w: &mut [Fe; N], i: usize) -> *mut L {
    debug_assert!(i < N);
    // SAFETY: i < N.
    core::ptr::addr_of_mut!(w[i].0)
}

/// `w[z] = w[x] * w[y] * 2^-256 mod p`.
#[inline(always)]
pub fn mul_at<const N: usize>(w: &mut [Fe; N], z: usize, x: usize, y: usize) {
    let (pz, px, py) = (ptr(w, z), ptr(w, x), ptr(w, y));
    // SAFETY: all indices were bounds-checked; the raw core allows aliasing.
    unsafe { mont_mul_raw(pz, px, py) }
}

/// `w[z] = w[x]^2 * 2^-256 mod p`.
#[inline(always)]
pub fn sqr_at<const N: usize>(w: &mut [Fe; N], z: usize, x: usize) {
    mul_at(w, z, x, x)
}

/// `w[z] = (w[x] + w[y]) mod p`.
#[inline(always)]
pub fn add_at<const N: usize>(w: &mut [Fe; N], z: usize, x: usize, y: usize) {
    let (pz, px, py) = (ptr(w, z), ptr(w, x), ptr(w, y));
    // SAFETY: as in `mul_at`.
    unsafe { add_mod_raw(pz, px, py) }
}

/// `w[z] = (w[x] - w[y]) mod p`.
#[inline(always)]
pub fn sub_at<const N: usize>(w: &mut [Fe; N], z: usize, x: usize, y: usize) {
    let (pz, px, py) = (ptr(w, z), ptr(w, x), ptr(w, y));
    // SAFETY: as in `mul_at`.
    unsafe { sub_mod_raw(pz, px, py) }
}

/// `w[z] = c ? w[x] : w[z]`, constant-time in `c` (0 or 1).
#[inline(always)]
pub fn cmov_at<const N: usize>(w: &mut [Fe; N], z: usize, x: usize, c: u32) {
    let (pz, px) = (ptr(w, z), ptr(w, x));
    // SAFETY: as in `mul_at`.
    unsafe { cmov_raw(pz, px, c) }
}

/// `w[z] = w[x]^-1` in the Montgomery domain, using `w[scratch]` as temporary.
#[inline(always)]
pub fn inv_at<const N: usize>(w: &mut [Fe; N], z: usize, x: usize, scratch: usize) {
    debug_assert!(scratch != z && scratch != x);
    let (pz, px, ps) = (ptr(w, z), ptr(w, x), ptr(w, scratch));
    // SAFETY: all indices were bounds-checked and `scratch` is disjoint from `z` and `x`.
    unsafe { inv_raw(pz, px, ps) }
}

/// `w[z] *= 2^256 mod p`.
#[inline(always)]
pub fn enter_at<const N: usize>(w: &mut [Fe; N], z: usize) {
    let pz = ptr(w, z);
    // SAFETY: as in `mul_at`.
    unsafe { enter_raw(pz) }
}

/// In-place Montgomery conversion of a single element (used by the API layer).
#[inline(always)]
pub fn enter_montgomery(z: &mut Fe) {
    // SAFETY: single valid element; the raw core allows in-place use.
    unsafe { enter_raw(&mut z.0) }
}

/// In-place inverse Montgomery conversion of a single element.
#[inline(always)]
pub fn leave_montgomery(z: &mut Fe) {
    // SAFETY: as above.
    unsafe { leave_raw(&mut z.0) }
}
