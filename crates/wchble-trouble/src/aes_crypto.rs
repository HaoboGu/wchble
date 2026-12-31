//! `embassy-crypto` AES-128 ECB and RFC 4493 CMAC drivers.
//!
//! Trouble's SMP needs AES-128 ECB and CMAC. With `aes-ch583` or `aes-ch592`,
//! encryption uses the CH582/CH583/CH592 radio AES block at `0x4000_C300` from
//! Host context (where the radio has been stopped) and reloads the key on every
//! operation because the RF IP may displace it between Host polls.
//!
//! When hardware AES reports a timeout, or when built with `aes-sw` alone (or
//! on non-RISC-V hosts), encryption uses an on-the-fly FIPS 197 AES-128
//! implementation with a Flash `.rodata` S-box and a 16-byte round-key state
//! instead of `wchble::crypto::Aes128`'s 176-byte expanded schedule. This keeps
//! worst-case SMP pairing stack usage low while leaving `wchble::crypto::Aes128`
//! unchanged for Link Layer CCM.
//!
//! Enabling `aes-sw` alongside `aes-ch583` or `aes-ch592` is additive: the
//! hardware engine remains primary with the low-stack software fallback.

use embassy_crypto::driver::{Aes128Cmac, Aes128Ecb, InOutBuf};
#[cfg(all(
    target_arch = "riscv32",
    any(feature = "aes-ch583", feature = "aes-ch592")
))]
use wchble::crypto::AesEngine;
#[cfg(all(target_arch = "riscv32", feature = "aes-ch583"))]
use wchble::rf::family::ch583::Ch583Aes as HardwareAes;
#[cfg(all(target_arch = "riscv32", feature = "aes-ch592"))]
use wchble::rf::family::ch592::Ch592Aes as HardwareAes;

/// FIPS 197 forward S-box kept in Flash `.rodata` (not `.highcode` SRAM).
const SBOX: [u8; 256] = [
    0x63, 0x7c, 0x77, 0x7b, 0xf2, 0x6b, 0x6f, 0xc5, 0x30, 0x01, 0x67, 0x2b, 0xfe, 0xd7, 0xab, 0x76,
    0xca, 0x82, 0xc9, 0x7d, 0xfa, 0x59, 0x47, 0xf0, 0xad, 0xd4, 0xa2, 0xaf, 0x9c, 0xa4, 0x72, 0xc0,
    0xb7, 0xfd, 0x93, 0x26, 0x36, 0x3f, 0xf7, 0xcc, 0x34, 0xa5, 0xe5, 0xf1, 0x71, 0xd8, 0x31, 0x15,
    0x04, 0xc7, 0x23, 0xc3, 0x18, 0x96, 0x05, 0x9a, 0x07, 0x12, 0x80, 0xe2, 0xeb, 0x27, 0xb2, 0x75,
    0x09, 0x83, 0x2c, 0x1a, 0x1b, 0x6e, 0x5a, 0xa0, 0x52, 0x3b, 0xd6, 0xb3, 0x29, 0xe3, 0x2f, 0x84,
    0x53, 0xd1, 0x00, 0xed, 0x20, 0xfc, 0xb1, 0x5b, 0x6a, 0xcb, 0xbe, 0x39, 0x4a, 0x4c, 0x58, 0xcf,
    0xd0, 0xef, 0xaa, 0xfb, 0x43, 0x4d, 0x33, 0x85, 0x45, 0xf9, 0x02, 0x7f, 0x50, 0x3c, 0x9f, 0xa8,
    0x51, 0xa3, 0x40, 0x8f, 0x92, 0x9d, 0x38, 0xf5, 0xbc, 0xb6, 0xda, 0x21, 0x10, 0xff, 0xf3, 0xd2,
    0xcd, 0x0c, 0x13, 0xec, 0x5f, 0x97, 0x44, 0x17, 0xc4, 0xa7, 0x7e, 0x3d, 0x64, 0x5d, 0x19, 0x73,
    0x60, 0x81, 0x4f, 0xdc, 0x22, 0x2a, 0x90, 0x88, 0x46, 0xee, 0xb8, 0x14, 0xde, 0x5e, 0x0b, 0xdb,
    0xe0, 0x32, 0x3a, 0x0a, 0x49, 0x06, 0x24, 0x5c, 0xc2, 0xd3, 0xac, 0x62, 0x91, 0x95, 0xe4, 0x79,
    0xe7, 0xc8, 0x37, 0x6d, 0x8d, 0xd5, 0x4e, 0xa9, 0x6c, 0x56, 0xf4, 0xea, 0x65, 0x7a, 0xae, 0x08,
    0xba, 0x78, 0x25, 0x2e, 0x1c, 0xa6, 0xb4, 0xc6, 0xe8, 0xdd, 0x74, 0x1f, 0x4b, 0xbd, 0x8b, 0x8a,
    0x70, 0x3e, 0xb5, 0x66, 0x48, 0x03, 0xf6, 0x0e, 0x61, 0x35, 0x57, 0xb9, 0x86, 0xc1, 0x1d, 0x9e,
    0xe1, 0xf8, 0x98, 0x11, 0x69, 0xd9, 0x8e, 0x94, 0x9b, 0x1e, 0x87, 0xe9, 0xce, 0x55, 0x28, 0xdf,
    0x8c, 0xa1, 0x89, 0x0d, 0xbf, 0xe6, 0x42, 0x68, 0x41, 0x99, 0x2d, 0x0f, 0xb0, 0x54, 0xbb, 0x16,
];

/// AES-128 round constants for rounds 1 through 10.
const RCON: [u8; 10] = [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1b, 0x36];

struct EcbDriver;

impl Aes128Ecb for EcbDriver {
    type Context = [u8; 16];

    fn init(key: &[u8; 16]) -> Self::Context {
        *key
    }

    fn encrypt_blocks(ctx: &Self::Context, blocks: InOutBuf<'_, '_, u8>) {
        let out = blocks.into_out_with_copied_in();
        if out.is_empty() {
            return;
        }
        let mut encryptor = BlockEncryptor::new(ctx);
        for block in out.as_chunks_mut::<16>().0 {
            encryptor.encrypt(block);
        }
    }

    fn decrypt_blocks(_ctx: &Self::Context, _blocks: InOutBuf<'_, '_, u8>) {
        // BLE SMP only uses raw AES encryption (CMAC and the h/f/g functions).
        panic!("AES-128 ECB decryption is not supported by this AES driver");
    }
}

embassy_crypto::aes128_ecb_impl!(EcbDriver);

struct CmacDriver;

impl Aes128Cmac for CmacDriver {
    type Context = CmacState;

    fn init(key: &[u8; 16]) -> Self::Context {
        CmacState::new(key)
    }

    fn update(ctx: &mut Self::Context, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        let key = ctx.key;
        let mut encryptor = BlockEncryptor::new(&key);
        ctx.update(data, &mut |block| encryptor.encrypt(block));
    }

    fn finalize(ctx: Self::Context, out: &mut [u8; 16]) {
        let mut encryptor = BlockEncryptor::new(&ctx.key);
        ctx.finalize(out, &mut |block| encryptor.encrypt(block));
    }

    fn reset(ctx: &mut Self::Context) {
        ctx.reset();
    }
}

embassy_crypto::aes128_cmac_impl!(CmacDriver);

/// Loads the radio hardware engine on first use and switches to software AES
/// only if the hardware reports a timeout.
struct BlockEncryptor<'a> {
    key: &'a [u8; 16],
    #[cfg(all(
        target_arch = "riscv32",
        any(feature = "aes-ch583", feature = "aes-ch592")
    ))]
    hw: Option<HardwareAes>,
    #[cfg(all(
        target_arch = "riscv32",
        any(feature = "aes-ch583", feature = "aes-ch592")
    ))]
    use_software: bool,
}

impl<'a> BlockEncryptor<'a> {
    fn new(key: &'a [u8; 16]) -> Self {
        Self {
            key,
            #[cfg(all(
                target_arch = "riscv32",
                any(feature = "aes-ch583", feature = "aes-ch592")
            ))]
            hw: None,
            #[cfg(all(
                target_arch = "riscv32",
                any(feature = "aes-ch583", feature = "aes-ch592")
            ))]
            use_software: false,
        }
    }

    fn encrypt(&mut self, block: &mut [u8; 16]) {
        #[cfg(all(
            target_arch = "riscv32",
            any(feature = "aes-ch583", feature = "aes-ch592")
        ))]
        if !self.use_software {
            let engine = self.hw.get_or_insert_with(|| HardwareAes::new(self.key));
            if engine.encrypt_block(block).is_ok() {
                return;
            }
            self.use_software = true;
        }
        software_encrypt_block(self.key, block);
    }
}

/// Low-stack FIPS 197 AES-128 block encryption with on-the-fly key expansion.
#[cfg_attr(
    all(
        target_arch = "riscv32",
        any(feature = "aes-ch583", feature = "aes-ch592")
    ),
    cold
)]
#[inline(never)]
fn software_encrypt_block(key: &[u8; 16], block: &mut [u8; 16]) {
    let mut rk0 = u32::from_le_bytes([key[0], key[1], key[2], key[3]]);
    let mut rk1 = u32::from_le_bytes([key[4], key[5], key[6], key[7]]);
    let mut rk2 = u32::from_le_bytes([key[8], key[9], key[10], key[11]]);
    let mut rk3 = u32::from_le_bytes([key[12], key[13], key[14], key[15]]);

    let mut s0 = u32::from_le_bytes([block[0], block[1], block[2], block[3]]) ^ rk0;
    let mut s1 = u32::from_le_bytes([block[4], block[5], block[6], block[7]]) ^ rk1;
    let mut s2 = u32::from_le_bytes([block[8], block[9], block[10], block[11]]) ^ rk2;
    let mut s3 = u32::from_le_bytes([block[12], block[13], block[14], block[15]]) ^ rk3;

    for (round, &rcon) in RCON.iter().enumerate() {
        // SubBytes + ShiftRows on column-major words (row r is byte r).
        let (t0, t1, t2, t3) = (sub_word(s0), sub_word(s1), sub_word(s2), sub_word(s3));
        s0 = (t0 & 0x0000_00ff) | (t1 & 0x0000_ff00) | (t2 & 0x00ff_0000) | (t3 & 0xff00_0000);
        s1 = (t1 & 0x0000_00ff) | (t2 & 0x0000_ff00) | (t3 & 0x00ff_0000) | (t0 & 0xff00_0000);
        s2 = (t2 & 0x0000_00ff) | (t3 & 0x0000_ff00) | (t0 & 0x00ff_0000) | (t1 & 0xff00_0000);
        s3 = (t3 & 0x0000_00ff) | (t0 & 0x0000_ff00) | (t1 & 0x00ff_0000) | (t2 & 0xff00_0000);

        if round < 9 {
            s0 = mix_column(s0);
            s1 = mix_column(s1);
            s2 = mix_column(s2);
            s3 = mix_column(s3);
        }

        // Advance round key in place: w0 ^= SubWord(RotWord(w3)) ^ [rcon, 0, 0, 0].
        rk0 ^= sub_word(rk3.rotate_right(8)) ^ u32::from(rcon);
        rk1 ^= rk0;
        rk2 ^= rk1;
        rk3 ^= rk2;

        s0 ^= rk0;
        s1 ^= rk1;
        s2 ^= rk2;
        s3 ^= rk3;
    }

    block[0..4].copy_from_slice(&s0.to_le_bytes());
    block[4..8].copy_from_slice(&s1.to_le_bytes());
    block[8..12].copy_from_slice(&s2.to_le_bytes());
    block[12..16].copy_from_slice(&s3.to_le_bytes());
}

#[inline]
fn sub_word(w: u32) -> u32 {
    let b = w.to_le_bytes();
    u32::from_le_bytes([
        SBOX[b[0] as usize],
        SBOX[b[1] as usize],
        SBOX[b[2] as usize],
        SBOX[b[3] as usize],
    ])
}

#[inline]
fn mix_column(w: u32) -> u32 {
    let r1 = w.rotate_right(8);
    let r2 = w.rotate_right(16);
    let r3 = w.rotate_right(24);
    let d = w ^ r1;
    let xtime_d = ((d & 0x7f7f_7f7f) << 1) ^ (((d & 0x8080_8080) >> 7) * 0x1b);
    xtime_d ^ r1 ^ r2 ^ r3
}

/// Compact streaming RFC 4493 AES-CMAC state, independent of the AES backend.
///
/// Subkeys K1 and K2 are derived on the fly in `finalize` rather than stored
/// in the context.
#[derive(Clone)]
pub(crate) struct CmacState {
    key: [u8; 16],
    state: [u8; 16],
    buf: [u8; 16],
    buf_len: u8,
}

impl CmacState {
    fn new(key: &[u8; 16]) -> Self {
        Self {
            key: *key,
            state: [0; 16],
            buf: [0; 16],
            buf_len: 0,
        }
    }

    fn reset(&mut self) {
        self.state = [0; 16];
        self.buf = [0; 16];
        self.buf_len = 0;
    }

    fn update(&mut self, mut data: &[u8], encrypt: &mut impl FnMut(&mut [u8; 16])) {
        if data.is_empty() {
            return;
        }
        if self.buf_len == 16 {
            // More data follows, so the buffered block is not the final block.
            absorb_block(&mut self.state, &self.buf, encrypt);
            self.buf_len = 0;
        }
        if self.buf_len > 0 {
            let start = usize::from(self.buf_len);
            let take = core::cmp::min(16 - start, data.len());
            self.buf[start..start + take].copy_from_slice(&data[..take]);
            self.buf_len += take as u8;
            data = &data[take..];
            if data.is_empty() {
                return;
            }
            // More data follows, so the filled buffer is not the final block.
            absorb_block(&mut self.state, &self.buf, encrypt);
            self.buf_len = 0;
        }
        while data.len() > 16 {
            let block: &[u8; 16] = data[..16].try_into().unwrap();
            absorb_block(&mut self.state, block, encrypt);
            data = &data[16..];
        }
        self.buf[..data.len()].copy_from_slice(data);
        self.buf_len = data.len() as u8;
    }

    fn finalize(&self, out: &mut [u8; 16], encrypt: &mut impl FnMut(&mut [u8; 16])) {
        // Compute K1 in `out`; double once more in place for K2 when the final
        // block is empty or incomplete.
        *out = [0u8; 16];
        encrypt(out);
        dbl_in_place(out);
        if self.buf_len == 16 {
            for i in 0..16 {
                out[i] ^= self.buf[i] ^ self.state[i];
            }
        } else {
            dbl_in_place(out);
            let len = usize::from(self.buf_len);
            for i in 0..len {
                out[i] ^= self.buf[i];
            }
            out[len] ^= 0x80;
            for i in 0..16 {
                out[i] ^= self.state[i];
            }
        }
        encrypt(out);
    }
}

fn absorb_block(state: &mut [u8; 16], block: &[u8; 16], encrypt: &mut impl FnMut(&mut [u8; 16])) {
    for i in 0..16 {
        state[i] ^= block[i];
    }
    encrypt(state);
}

/// Multiply a 128-bit big-endian block by x in GF(2^128) using the
/// RFC 4493 constant `Rb = 0x87`.
fn dbl_in_place(block: &mut [u8; 16]) {
    let msb = block[0] & 0x80;
    let mut carry = 0u8;
    for byte in block.iter_mut().rev() {
        let next_carry = *byte >> 7;
        *byte = (*byte << 1) | carry;
        carry = next_carry;
    }
    if msb != 0 {
        block[15] ^= 0x87;
    }
}

#[cfg(test)]
mod tests {
    use super::{software_encrypt_block, CmacState};
    use alloc::vec::Vec;

    const KEY: [u8; 16] = [
        0x2b, 0x7e, 0x15, 0x16, 0x28, 0xae, 0xd2, 0xa6, 0xab, 0xf7, 0x15, 0x88, 0x09, 0xcf, 0x4f,
        0x3c,
    ];

    fn hex(bytes: &[u8]) -> [u8; 16] {
        bytes.try_into().unwrap()
    }

    fn cmac(chunks: &[&[u8]]) -> [u8; 16] {
        let mut state = CmacState::new(&KEY);
        let mut encrypt = |block: &mut [u8; 16]| software_encrypt_block(&KEY, block);
        for chunk in chunks {
            state.update(chunk, &mut encrypt);
        }
        let mut out = [0u8; 16];
        state.finalize(&mut out, &mut encrypt);
        out
    }

    #[test]
    fn fips_197_appendix_b_and_c1_vectors() {
        // Appendix B
        let mut block = [
            0x32, 0x43, 0xf6, 0xa8, 0x88, 0x5a, 0x30, 0x8d, 0x31, 0x31, 0x98, 0xa2, 0xe0, 0x37,
            0x07, 0x34,
        ];
        software_encrypt_block(&KEY, &mut block);
        assert_eq!(
            block,
            [
                0x39, 0x25, 0x84, 0x1d, 0x02, 0xdc, 0x09, 0xfb, 0xdc, 0x11, 0x85, 0x97, 0x19, 0x6a,
                0x0b, 0x32,
            ]
        );

        // Appendix C.1 (AES-128)
        let key_c1 = [
            0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d,
            0x0e, 0x0f,
        ];
        let mut block_c1 = [
            0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
            0xee, 0xff,
        ];
        software_encrypt_block(&key_c1, &mut block_c1);
        assert_eq!(
            block_c1,
            [
                0x69, 0xc4, 0xe0, 0xd8, 0x6a, 0x7b, 0x04, 0x30, 0xd8, 0xcd, 0xb7, 0x80, 0x70, 0xb4,
                0xc5, 0x5a,
            ]
        );
    }

    #[test]
    fn rfc4493_example_1_empty() {
        let expected = hex(&[
            0xbb, 0x1d, 0x69, 0x29, 0xe9, 0x59, 0x37, 0x28, 0x7f, 0xa3, 0x7d, 0x12, 0x9b, 0x75,
            0x67, 0x46,
        ]);
        assert_eq!(cmac(&[]), expected);
        assert_eq!(cmac(&[&[]]), expected);
    }

    #[test]
    fn rfc4493_example_2_16_bytes() {
        let msg: &[u8] = &[
            0x6b, 0xc1, 0xbe, 0xe2, 0x2e, 0x40, 0x9f, 0x96, 0xe9, 0x3d, 0x7e, 0x11, 0x73, 0x93,
            0x17, 0x2a,
        ];
        let expected = hex(&[
            0x07, 0x0a, 0x16, 0xb4, 0x6b, 0x4d, 0x41, 0x44, 0xf7, 0x9b, 0xdd, 0x9d, 0xd0, 0x4a,
            0x28, 0x7c,
        ]);
        assert_eq!(cmac(&[msg]), expected);
        let split: Vec<&[u8]> = msg.chunks(3).collect();
        assert_eq!(cmac(&split), expected);
        let bytes: Vec<&[u8]> = msg.chunks(1).collect();
        assert_eq!(cmac(&bytes), expected);
    }

    #[test]
    fn rfc4493_example_3_40_bytes() {
        let msg: &[u8] = &[
            0x6b, 0xc1, 0xbe, 0xe2, 0x2e, 0x40, 0x9f, 0x96, 0xe9, 0x3d, 0x7e, 0x11, 0x73, 0x93,
            0x17, 0x2a, 0xae, 0x2d, 0x8a, 0x57, 0x1e, 0x03, 0xac, 0x9c, 0x9e, 0xb7, 0x6f, 0xac,
            0x45, 0xaf, 0x8e, 0x51, 0x30, 0xc8, 0x1c, 0x46, 0xa3, 0x5c, 0xe4, 0x11,
        ];
        let expected = hex(&[
            0xdf, 0xa6, 0x67, 0x47, 0xde, 0x9a, 0xe6, 0x30, 0x30, 0xca, 0x32, 0x61, 0x14, 0x97,
            0xc8, 0x27,
        ]);
        assert_eq!(cmac(&[msg]), expected);
        let split: Vec<&[u8]> = msg.chunks(7).collect();
        assert_eq!(cmac(&split), expected);
        let bytes: Vec<&[u8]> = msg.chunks(1).collect();
        assert_eq!(cmac(&bytes), expected);
    }

    #[test]
    fn rfc4493_example_4_64_bytes() {
        let msg: &[u8] = &[
            0x6b, 0xc1, 0xbe, 0xe2, 0x2e, 0x40, 0x9f, 0x96, 0xe9, 0x3d, 0x7e, 0x11, 0x73, 0x93,
            0x17, 0x2a, 0xae, 0x2d, 0x8a, 0x57, 0x1e, 0x03, 0xac, 0x9c, 0x9e, 0xb7, 0x6f, 0xac,
            0x45, 0xaf, 0x8e, 0x51, 0x30, 0xc8, 0x1c, 0x46, 0xa3, 0x5c, 0xe4, 0x11, 0xe5, 0xfb,
            0xc1, 0x19, 0x1a, 0x0a, 0x52, 0xef, 0xf6, 0x9f, 0x24, 0x45, 0xdf, 0x4f, 0x9b, 0x17,
            0xad, 0x2b, 0x41, 0x7b, 0xe6, 0x6c, 0x37, 0x10,
        ];
        let expected = hex(&[
            0x51, 0xf0, 0xbe, 0xbf, 0x7e, 0x3b, 0x9d, 0x92, 0xfc, 0x49, 0x74, 0x17, 0x79, 0x36,
            0x3c, 0xfe,
        ]);
        assert_eq!(cmac(&[msg]), expected);
        let split: Vec<&[u8]> = msg.chunks(5).collect();
        assert_eq!(cmac(&split), expected);
        let bytes: Vec<&[u8]> = msg.chunks(1).collect();
        assert_eq!(cmac(&bytes), expected);
    }

    #[test]
    fn cmac_state_is_compact() {
        assert_eq!(core::mem::size_of::<CmacState>(), 49);
    }

    #[test]
    fn reset_keeps_key_and_clears_message() {
        let msg: &[u8] = b"first message";
        let full_block: &[u8] = &[
            0x6b, 0xc1, 0xbe, 0xe2, 0x2e, 0x40, 0x9f, 0x96, 0xe9, 0x3d, 0x7e, 0x11, 0x73, 0x93,
            0x17, 0x2a,
        ];
        let expected_empty = cmac(&[]);
        let expected_msg = cmac(&[msg]);
        let expected_full = cmac(&[full_block]);
        let mut state = CmacState::new(&KEY);
        let mut encrypt = |block: &mut [u8; 16]| software_encrypt_block(&KEY, block);

        state.update(msg, &mut encrypt);
        state.reset();
        let mut out = [0u8; 16];
        state.finalize(&mut out, &mut encrypt);
        assert_eq!(out, expected_empty);

        state.update(full_block, &mut encrypt);
        state.reset();
        state.update(msg, &mut encrypt);
        state.finalize(&mut out, &mut encrypt);
        assert_eq!(out, expected_msg);

        state.reset();
        state.update(full_block, &mut encrypt);
        state.finalize(&mut out, &mut encrypt);
        assert_eq!(out, expected_full);
    }

    #[test]
    fn embassy_crypto_cmac_driver_matches_rfc4493_and_resets() {
        let msg: &[u8] = &[
            0x6b, 0xc1, 0xbe, 0xe2, 0x2e, 0x40, 0x9f, 0x96, 0xe9, 0x3d, 0x7e, 0x11, 0x73, 0x93,
            0x17, 0x2a, 0xae, 0x2d, 0x8a, 0x57, 0x1e, 0x03, 0xac, 0x9c, 0x9e, 0xb7, 0x6f, 0xac,
            0x45, 0xaf, 0x8e, 0x51, 0x30, 0xc8, 0x1c, 0x46, 0xa3, 0x5c, 0xe4, 0x11,
        ];
        let expected = hex(&[
            0xdf, 0xa6, 0x67, 0x47, 0xde, 0x9a, 0xe6, 0x30, 0x30, 0xca, 0x32, 0x61, 0x14, 0x97,
            0xc8, 0x27,
        ]);

        let mut mac = embassy_crypto::Aes128Cmac::new(&KEY);
        mac.update(&msg[..16]);
        mac.update(&msg[16..]);
        assert_eq!(mac.finalize(), expected);

        let mut mac = embassy_crypto::Aes128Cmac::new(&KEY);
        for byte in msg.chunks(1) {
            mac.update(byte);
        }
        assert_eq!(mac.finalize(), expected);

        // Trouble's f5 uses finalize_key(): clone + finalize, then reset and
        // reuse the same keyed MAC state.
        let mut mac = embassy_crypto::Aes128Cmac::new(&KEY);
        mac.update(msg);
        assert_eq!(mac.clone().finalize(), expected);
        mac.reset();
        mac.update(msg);
        assert_eq!(mac.finalize(), expected);
    }

    #[test]
    fn embassy_crypto_ecb_driver_encrypts_blocks() {
        let fips_key = [
            0x00u8, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d,
            0x0e, 0x0f,
        ];
        let plaintext = [
            0x00u8, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
            0xee, 0xff,
        ];
        let expected = [
            0x69u8, 0xc4, 0xe0, 0xd8, 0x6a, 0x7b, 0x04, 0x30, 0xd8, 0xcd, 0xb7, 0x80, 0x70, 0xb4,
            0xc5, 0x5a,
        ];
        let cipher = embassy_crypto::Aes128::new(&fips_key);

        let mut in_place = plaintext;
        cipher.encrypt_block(&mut in_place);
        assert_eq!(in_place, expected);

        let mut output = [0u8; 16];
        cipher
            .encrypt_blocks_to(&plaintext, &mut output)
            .expect("one complete block");
        assert_eq!(output, expected);
    }
}
