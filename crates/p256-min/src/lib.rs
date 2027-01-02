#![no_std]
//! Minimal, low-stack NIST P-256 (secp256r1) ECDH for 32-bit MCUs.
//!
//! Field arithmetic uses 8 little-endian `u32` limbs in the Montgomery domain,
//! with CIOS Montgomery multiplication (for P-256, `-p^-1 mod 2^32 == 1`).
//! Scalar multiplication is a constant-time signed binary double-and-add
//! ladder in Jacobian coordinates (the ladder used by `p256-m`), with no
//! precomputed tables. The working set is a handful of field elements and the
//! hot functions are `#[inline(never)]` so no single stack frame collects all
//! temporaries.
//!
//! The optional `embassy-crypto` feature implements and registers
//! `embassy_crypto::driver::P256Ecdh`.

mod field;
mod point;

use field::{Fe, N, P};

/// Why an ECDH operation was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The private scalar is zero or not below the group order `n`.
    InvalidKey,
    /// The peer point is not a canonical affine point on the curve.
    InvalidPeer,
}

/// Overwrite `buf` with zeros in a way the compiler may not elide.
#[inline(never)]
pub(crate) fn wipe32(buf: &mut [u32]) {
    for w in buf.iter_mut() {
        // SAFETY: `w` is a valid, aligned, dereferenceable `u32`.
        unsafe { core::ptr::write_volatile(w, 0) };
    }
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
}

#[inline(never)]
pub(crate) fn wipe_fe(v: &mut [Fe]) {
    for f in v.iter_mut() {
        wipe32(&mut f.0);
    }
}

/// Decode a big-endian 32-byte integer; returns limbs and whether it is < `m`.
fn decode_checked(bytes: &[u8; 32], m: &Fe) -> (Fe, bool) {
    let v = Fe::from_be_bytes(bytes);
    let lt = field::lt(&v, m);
    (v, lt)
}

/// `true` if `k` is a canonical nonzero scalar (`1 <= k < n`).
fn scalar_ok(k: &Fe) -> bool {
    field::lt(k, &N) && !field::is_zero(k)
}

/// Decode the peer point into `(out_x, out_y)`, checking canonical encoding and the curve equation.
#[inline(never)]
fn decode_peer_into(x: &[u8; 32], y: &[u8; 32], out_x: &mut Fe, out_y: &mut Fe) -> bool {
    let (mut px, xok) = decode_checked(x, &P);
    let (mut py, yok) = decode_checked(y, &P);
    if !(xok && yok) {
        return false;
    }
    field::enter_montgomery(&mut px);
    field::enter_montgomery(&mut py);
    if point::on_curve(&px, &py) {
        *out_x = px;
        *out_y = py;
        true
    } else {
        false
    }
}

/// Public key `k * G`, affine `(x, y)` as big-endian bytes.
pub fn public_key(k: &[u8; 32]) -> Result<([u8; 32], [u8; 32]), Error> {
    let mut w = [Fe::ZERO; point::SLOTS];
    let (s, _) = decode_checked(k, &N);
    w[point::SO] = s;
    if !scalar_ok(&w[point::SO]) {
        wipe_fe(&mut w);
        return Err(Error::InvalidKey);
    }
    let (gx, gy) = point::generator();
    w[point::PX] = gx;
    w[point::PY] = gy;
    point::scalar_mul_in_place(&mut w);
    field::leave_montgomery(&mut w[point::X]);
    field::leave_montgomery(&mut w[point::Y]);
    let out = (w[point::X].to_be_bytes(), w[point::Y].to_be_bytes());
    wipe_fe(&mut w);
    Ok(out)
}

/// ECDH shared secret: the x coordinate of `k * peer`, big-endian.
pub fn shared_secret(
    k: &[u8; 32],
    peer_x: &[u8; 32],
    peer_y: &[u8; 32],
) -> Result<[u8; 32], Error> {
    let mut w = [Fe::ZERO; point::SLOTS];
    let (s, _) = decode_checked(k, &N);
    w[point::SO] = s;
    if !scalar_ok(&w[point::SO]) {
        wipe_fe(&mut w);
        return Err(Error::InvalidKey);
    }
    let (px, py) = w.split_at_mut(point::PY);
    if !decode_peer_into(peer_x, peer_y, &mut px[point::PX], &mut py[0]) {
        wipe_fe(&mut w);
        return Err(Error::InvalidPeer);
    }
    point::scalar_mul_in_place(&mut w);
    field::leave_montgomery(&mut w[point::X]);
    let out = w[point::X].to_be_bytes();
    wipe_fe(&mut w);
    Ok(out)
}

/// `embassy-crypto` driver registration.
#[cfg(feature = "embassy-crypto")]
pub mod embassy {
    use embassy_crypto::driver::{P256Ecdh, P256Point, P256Scalar};
    use embassy_crypto::Error;

    /// Driver type registered with `embassy-crypto`.
    pub struct Driver;

    impl P256Ecdh for Driver {
        fn public_key(k: &P256Scalar) -> Result<P256Point, Error> {
            match super::public_key(&k.0) {
                Ok((x, y)) => Ok(P256Point { x, y }),
                Err(_) => Err(Error::InvalidKey),
            }
        }

        fn shared_secret(k: &P256Scalar, peer: &P256Point) -> Result<[u8; 32], Error> {
            // The driver contract: an invalid peer point is `InvalidKey`.
            super::shared_secret(&k.0, &peer.x, &peer.y).map_err(|_| Error::InvalidKey)
        }
    }

    embassy_crypto::p256_ecdh_impl!(Driver);
}
