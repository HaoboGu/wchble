#![no_std]

//! Shared Embassy/Trouble Host driver glue for WCH BLE examples.
//!
//! Provides the cooperative `embassy-time-driver`, `ChaCha20Drbg`-backed
//! `embassy-crypto` RNG, and CH582/CH583/CH592 hardware-backed (or
//! pure-software low-stack) AES ECB/CMAC drivers.

#[cfg(test)]
extern crate alloc;

#[cfg(feature = "time-driver")]
pub mod time_driver;

#[cfg(feature = "rng")]
pub mod rng;

#[cfg(any(feature = "aes-ch583", feature = "aes-ch592", feature = "aes-sw"))]
pub mod aes_crypto;

#[cfg(feature = "client-att")]
pub mod client_att;

#[cfg(feature = "hogp")]
pub mod hogp;

#[cfg(feature = "bond-manager")]
pub mod bond_manager;
