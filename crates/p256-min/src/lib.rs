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

/// Decode the peer point, check canonical encoding and the curve equation.
fn decode_peer(x: &[u8; 32], y: &[u8; 32]) -> Option<(Fe, Fe)> {
    let (mut x, xok) = decode_checked(x, &P);
    let (mut y, yok) = decode_checked(y, &P);
    if !(xok && yok) {
        return None;
    }
    field::enter_montgomery(&mut x);
    field::enter_montgomery(&mut y);
    if point::on_curve(&x, &y) {
        Some((x, y))
    } else {
        None
    }
}

/// Public key `k * G`, affine `(x, y)` as big-endian bytes.
pub fn public_key(k: &[u8; 32]) -> Result<([u8; 32], [u8; 32]), Error> {
    let (mut s, _) = decode_checked(k, &N);
    if !scalar_ok(&s) {
        wipe32(&mut s.0);
        return Err(Error::InvalidKey);
    }
    let (gx, gy) = point::generator();
    let (mut rx, mut ry) = (field::Fe::ZERO, field::Fe::ZERO);
    point::scalar_mul(&mut rx, &mut ry, &gx, &gy, &s);
    wipe32(&mut s.0);
    field::leave_montgomery(&mut rx);
    field::leave_montgomery(&mut ry);
    let out = (rx.to_be_bytes(), ry.to_be_bytes());
    wipe_fe(&mut [rx, ry]);
    Ok(out)
}

/// ECDH shared secret: the x coordinate of `k * peer`, big-endian.
pub fn shared_secret(
    k: &[u8; 32],
    peer_x: &[u8; 32],
    peer_y: &[u8; 32],
) -> Result<[u8; 32], Error> {
    let (mut s, _) = decode_checked(k, &N);
    if !scalar_ok(&s) {
        wipe32(&mut s.0);
        return Err(Error::InvalidKey);
    }
    let Some((px, py)) = decode_peer(peer_x, peer_y) else {
        wipe32(&mut s.0);
        return Err(Error::InvalidPeer);
    };
    let (mut rx, mut ry) = (field::Fe::ZERO, field::Fe::ZERO);
    point::scalar_mul(&mut rx, &mut ry, &px, &py, &s);
    wipe32(&mut s.0);
    field::leave_montgomery(&mut rx);
    let out = rx.to_be_bytes();
    wipe_fe(&mut [rx, ry]);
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
