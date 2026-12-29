//! Host-testable modules shared by the CH582 Trouble GATT firmware.
#![cfg_attr(not(test), no_std)]

#[cfg(feature = "secure")]
pub mod aes_crypto;
