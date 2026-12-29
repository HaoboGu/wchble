//! The embassy-crypto driver: registration symbols and error mapping.

use embassy_crypto::driver::{P256Ecdh, P256Point, P256Scalar};
use embassy_crypto::Error;
use p256_min::embassy::Driver;

fn h(s: &str) -> [u8; 32] {
    let mut b = [0u8; 32];
    for i in 0..32 {
        b[i] = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap();
    }
    b
}

#[test]
fn driver_ble_vector_and_errors() {
    let ska = P256Scalar(h(
        "3f49f6d4a3c55f3874c9b3e3d2103f504aff607beb40b7995899b8a6cd3c1abd",
    ));
    let pka = Driver::public_key(&ska).unwrap();
    assert_eq!(
        pka.x,
        h("20b003d2f297be2c5e2c83a7e9f9a5b9eff49111acf4fddbcc0301480e359de6")
    );
    assert_eq!(
        pka.y,
        h("dc809c49652aeb6d63329abf5a52155c766345c28fed3024741c8ed01589d28b")
    );
    let skb = P256Scalar(h(
        "55188b3d32f6bb9a900afcfbeed4e72a59cb9ac2f19d7cfb6b4fdd49f47fc5fd",
    ));
    let pkb = Driver::public_key(&skb).unwrap();
    let dh = h("ec0234a357c8ad05341010a60a397d9b99796b13b4f866f1868d34f373bfa698");
    assert_eq!(Driver::shared_secret(&ska, &pkb).unwrap(), dh);
    assert_eq!(Driver::shared_secret(&skb, &pka).unwrap(), dh);

    assert_eq!(
        Driver::public_key(&P256Scalar([0; 32])),
        Err(Error::InvalidKey)
    );
    assert_eq!(
        Driver::public_key(&P256Scalar([0xff; 32])),
        Err(Error::InvalidKey)
    );
    // Invalid peer points are reported as InvalidKey by the driver contract.
    let zero = P256Point {
        x: [0; 32],
        y: [0; 32],
    };
    assert_eq!(Driver::shared_secret(&ska, &zero), Err(Error::InvalidKey));
    let mut off = pkb;
    off.y[31] ^= 1;
    assert_eq!(Driver::shared_secret(&ska, &off), Err(Error::InvalidKey));
    assert_eq!(
        Driver::shared_secret(&P256Scalar([0; 32]), &pkb),
        Err(Error::InvalidKey)
    );

    // Through the public embassy-crypto API, which dispatches to the registered driver.
    let sk = embassy_crypto::p256::SecretKey::from_bytes(&ska.0).unwrap();
    let pk = sk.public_key().unwrap();
    assert_eq!(pk.x(), &pka.x);
}

#[test]
fn symbols_registered() {
    // Referencing the exported symbols proves the registration linked.
    extern "Rust" {
        fn _embassy_crypto_p256_ecdh_public_key(k: &P256Scalar) -> Result<P256Point, Error>;
        fn _embassy_crypto_p256_ecdh_shared_secret(
            k: &P256Scalar,
            p: &P256Point,
        ) -> Result<[u8; 32], Error>;
    }
    let k = P256Scalar(h(
        "c88f01f510d9ac3f70a292daa2316de544e9aab8afe84049c62a9c57862d1433",
    ));
    // SAFETY: signatures match the unitrait registration of P256Ecdh.
    let pk = unsafe { _embassy_crypto_p256_ecdh_public_key(&k) }.unwrap();
    assert_eq!(
        pk.x,
        h("dad0b65394221cf9b051e1feca5787d098dfe637fc90b9ef945d0c3772581180")
    );
    let g = P256Point {
        x: h("6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296"),
        y: h("4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5"),
    };
    let s = unsafe { _embassy_crypto_p256_ecdh_shared_secret(&k, &g) }.unwrap();
    assert_eq!(s, pk.x);
}
