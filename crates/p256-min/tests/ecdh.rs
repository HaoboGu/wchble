//! Known-answer, edge-case and differential tests for p256-min.

mod wycheproof;

use p256_min::{public_key, shared_secret, Error};

fn h(s: &str) -> [u8; 32] {
    let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    assert_eq!(s.len(), 64, "{s}");
    let mut b = [0u8; 32];
    for i in 0..32 {
        b[i] = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap();
    }
    b
}

fn hx(b: &[u8; 32]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

const N: [u8; 32] = [
    0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xbc, 0xe6, 0xfa, 0xad, 0xa7, 0x17, 0x9e, 0x84, 0xf3, 0xb9, 0xca, 0xc2, 0xfc, 0x63, 0x25, 0x51,
];
const P: [u8; 32] = [
    0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
];
const GX: &str = "6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296";
const GY: &str = "4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5";

fn small(v: u8) -> [u8; 32] {
    let mut b = [0u8; 32];
    b[31] = v;
    b
}

fn add_small(a: &[u8; 32], d: i32) -> [u8; 32] {
    let mut b = *a;
    let mut carry = d;
    for i in (0..32).rev() {
        let s = b[i] as i32 + carry;
        b[i] = s.rem_euclid(256) as u8;
        carry = s.div_euclid(256);
        if carry == 0 {
            break;
        }
    }
    b
}

// ---------------------------------------------------------------- BLE LESC

#[test]
fn ble_lesc_debug_key_and_p256_1() {
    let ska = h("3f49f6d4 a3c55f38 74c9b3e3 d2103f50 4aff607b eb40b799 5899b8a6 cd3c1abd");
    let skb = h("55188b3d 32f6bb9a 900afcfb eed4e72a 59cb9ac2 f19d7cfb 6b4fdd49 f47fc5fd");
    let pka = (
        h("20b003d2 f297be2c 5e2c83a7 e9f9a5b9 eff49111 acf4fddb cc030148 0e359de6"),
        h("dc809c49 652aeb6d 63329abf 5a52155c 766345c2 8fed3024 741c8ed0 1589d28b"),
    );
    let pkb = (
        h("1ea1f0f0 1faf1d96 09592284 f19e4c00 47b58afd 8615a69f 559077b2 2faaa190"),
        h("4c55f33e 429dad37 7356703a 9ab85160 472d1130 e28e3676 5f89aff9 15b1214a"),
    );
    let dh = h("ec0234a3 57c8ad05 341010a6 0a397d9b 99796b13 b4f866f1 868d34f3 73bfa698");
    assert_eq!(public_key(&ska).unwrap(), pka);
    assert_eq!(public_key(&skb).unwrap(), pkb);
    assert_eq!(shared_secret(&ska, &pkb.0, &pkb.1).unwrap(), dh);
    assert_eq!(shared_secret(&skb, &pka.0, &pka.1).unwrap(), dh);
}

#[test]
fn ble_lesc_p256_2() {
    let ska = h("06a51669 3c9aa31a 6084545d 0c5db641 b48572b9 7203ddff b7ac73f7 d0457663");
    let skb = h("529aa067 0d72cd64 97502ed4 73502b03 7e8803b5 c60829a5 a3caa219 505530ba");
    let pka = (
        h("2c31a47b 5779809e f44cb5ea af5c3e43 d5f8faad 4a8794cb 987e9b03 745c78dd"),
        h("91951218 3898dfbe cd52e240 8e43871f d0211091 17bd3ed4 eaf84377 43715d4f"),
    );
    let pkb = (
        h("f465e43f f23d3f1b 9dc7dfc0 4da87581 84dbc966 204796ec cf0d6cf5 e16500cc"),
        h("0201d048 bcbbd899 eeefc424 164e33c2 01c2b010 ca6b4d43 a8a155ca d8ecb279"),
    );
    let dh = h("ab85843a 2f6d883f 62e5684b 38e30733 5fe6e194 5ecd1960 4105c6f2 3221eb69");
    assert_eq!(public_key(&ska).unwrap(), pka);
    assert_eq!(public_key(&skb).unwrap(), pkb);
    assert_eq!(shared_secret(&ska, &pkb.0, &pkb.1).unwrap(), dh);
    assert_eq!(shared_secret(&skb, &pka.0, &pka.1).unwrap(), dh);
}

#[test]
fn rfc5903() {
    let i = h("C88F01F5 10D9AC3F 70A292DA A2316DE5 44E9AAB8 AFE84049 C62A9C57 862D1433");
    let gi = (
        h("DAD0B653 94221CF9 B051E1FE CA5787D0 98DFE637 FC90B9EF 945D0C37 72581180"),
        h("5271A046 1CDB8252 D61F1C45 6FA3E59A B1F45B33 ACCF5F58 389E0577 B8990BB3"),
    );
    let r = h("C6EF9C5D 78AE012A 011164AC B397CE20 88685D8F 06BF9BE0 B283AB46 476BEE53");
    let gr = (
        h("D12DFB52 89C8D4F8 1208B702 70398C34 2296970A 0BCCB74C 736FC755 4494BF63"),
        h("56FBF3CA 366CC23E 8157854C 13C58D6A AC23F046 ADA30F83 53E74F33 039872AB"),
    );
    let z = h("D6840F6B 42F6EDAF D13116E0 E1256520 2FEF8E9E CE7DCE03 812464D0 4B9442DE");
    assert_eq!(public_key(&i).unwrap(), gi);
    assert_eq!(public_key(&r).unwrap(), gr);
    assert_eq!(shared_secret(&i, &gr.0, &gr.1).unwrap(), z);
    assert_eq!(shared_secret(&r, &gi.0, &gi.1).unwrap(), z);
}

// ---------------------------------------------------------------- Wycheproof

#[test]
fn wycheproof_ecpoint() {
    let (mut valid, mut invalid, mut acceptable) = (0, 0, 0);
    for c in wycheproof::CASES {
        let r = shared_secret(&c.private, &c.x, &c.y);
        match c.result {
            0 => {
                let got = r.unwrap_or_else(|e| panic!("tc {}: unexpected {e:?}", c.tc_id));
                assert_eq!(hx(&got), hx(&c.shared), "tc {}", c.tc_id);
                let (x, y) = public_key(&c.private).unwrap();
                assert!(
                    shared_secret(&small(1), &x, &y).is_ok(),
                    "tc {} pubkey",
                    c.tc_id
                );
                valid += 1;
            }
            1 => {
                assert!(r.is_err(), "tc {}: invalid case accepted", c.tc_id);
                invalid += 1;
            }
            _ => {
                if let Ok(got) = r {
                    assert_eq!(hx(&got), hx(&c.shared), "tc {}", c.tc_id);
                }
                acceptable += 1;
            }
        }
    }
    println!("wycheproof: {valid} valid, {invalid} invalid, {acceptable} acceptable");
    assert_eq!(valid + invalid + acceptable, 346);
    assert_eq!(invalid, 16);
}

// ---------------------------------------------------------------- Edge cases

#[test]
fn scalar_edges() {
    let g = (h(GX), h(GY));
    assert_eq!(public_key(&[0; 32]), Err(Error::InvalidKey));
    assert_eq!(public_key(&N), Err(Error::InvalidKey));
    assert_eq!(public_key(&[0xff; 32]), Err(Error::InvalidKey));
    assert_eq!(public_key(&add_small(&N, 1)), Err(Error::InvalidKey));
    assert_eq!(shared_secret(&[0; 32], &g.0, &g.1), Err(Error::InvalidKey));
    assert_eq!(shared_secret(&N, &g.0, &g.1), Err(Error::InvalidKey));

    assert_eq!(public_key(&small(1)).unwrap(), g);
    assert_eq!(shared_secret(&small(1), &g.0, &g.1).unwrap(), g.0);

    let two_g = (
        h("7cf27b188d034f7e8a52380304b51ac3c08969e277f21b35a60b48fc47669978"),
        h("07775510db8ed040293d9ac69f7430dbba7dade63ce982299e04b79d227873d1"),
    );
    assert_eq!(public_key(&small(2)).unwrap(), two_g);

    let nm1 = add_small(&N, -1);
    let (x, y) = public_key(&nm1).unwrap();
    assert_eq!(x, g.0);
    let mut neg = [0u8; 32];
    let mut borrow = 0i32;
    for i in (0..32).rev() {
        let d = P[i] as i32 - g.1[i] as i32 - borrow;
        neg[i] = d.rem_euclid(256) as u8;
        borrow = if d < 0 { 1 } else { 0 };
    }
    assert_eq!(hx(&y), hx(&neg));

    assert_eq!(shared_secret(&nm1, &g.0, &g.1).unwrap(), g.0);
    assert_eq!(shared_secret(&nm1, &two_g.0, &two_g.1).unwrap(), two_g.0);
    let three = public_key(&small(3)).unwrap();
    assert_eq!(shared_secret(&small(3), &g.0, &g.1).unwrap(), three.0);
    let four = public_key(&small(4)).unwrap();
    assert_eq!(
        shared_secret(&small(2), &two_g.0, &two_g.1).unwrap(),
        four.0
    );
}

#[test]
fn peer_edges() {
    let k = small(7);
    let z = [0u8; 32];
    assert_eq!(shared_secret(&k, &z, &z), Err(Error::InvalidPeer));
    assert_eq!(shared_secret(&k, &P, &h(GY)), Err(Error::InvalidPeer));
    assert_eq!(shared_secret(&k, &h(GX), &P), Err(Error::InvalidPeer));
    assert_eq!(
        shared_secret(&k, &[0xff; 32], &[0xff; 32]),
        Err(Error::InvalidPeer)
    );
    assert_eq!(
        shared_secret(&k, &add_small(&P, 1), &h(GY)),
        Err(Error::InvalidPeer)
    );
    let mut y = h(GY);
    y[31] ^= 1;
    assert_eq!(shared_secret(&k, &h(GX), &y), Err(Error::InvalidPeer));
    assert_eq!(shared_secret(&k, &h(GX), &z), Err(Error::InvalidPeer));
    assert_eq!(shared_secret(&z, &z, &z), Err(Error::InvalidKey));
}

// ---------------------------------------------------------------- Differential

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn bytes(&mut self) -> [u8; 32] {
        let mut b = [0u8; 32];
        for c in b.chunks_mut(8) {
            c.copy_from_slice(&self.next().to_le_bytes());
        }
        b
    }
}

fn rc_public(k: &[u8; 32]) -> Option<([u8; 32], [u8; 32])> {
    use p256::elliptic_curve::sec1::ToSec1Point;
    let sk = p256::SecretKey::from_slice(k).ok()?;
    let p = sk.public_key().to_sec1_point(false);
    let mut x = [0u8; 32];
    let mut y = [0u8; 32];
    x.copy_from_slice(p.x()?);
    y.copy_from_slice(p.y()?);
    Some((x, y))
}

fn rc_ecdh(k: &[u8; 32], x: &[u8; 32], y: &[u8; 32]) -> Option<[u8; 32]> {
    use p256::elliptic_curve::sec1::FromSec1Point;
    let sk = p256::SecretKey::from_slice(k).ok()?;
    let mut enc = [0u8; 65];
    enc[0] = 4;
    enc[1..33].copy_from_slice(x);
    enc[33..].copy_from_slice(y);
    let pt = p256::Sec1Point::from_bytes(enc).ok()?;
    let aff: Option<p256::AffinePoint> = p256::AffinePoint::from_sec1_point(&pt).into();
    let aff = aff?;
    let ss = p256::ecdh::diffie_hellman(sk.to_nonzero_scalar(), aff);
    let mut out = [0u8; 32];
    out.copy_from_slice(ss.raw_secret_bytes());
    Some(out)
}

#[test]
fn differential_vs_rustcrypto() {
    let mut rng = Rng(0x5eed_2026_1229);
    let mut n = 0;
    while n < 300 {
        let a = rng.bytes();
        let b = rng.bytes();
        let (Some(pa), Some(pb)) = (rc_public(&a), rc_public(&b)) else {
            continue;
        };
        assert_eq!(public_key(&a).unwrap(), pa, "pub a {}", hx(&a));
        assert_eq!(public_key(&b).unwrap(), pb, "pub b {}", hx(&b));
        let sa = shared_secret(&a, &pb.0, &pb.1).unwrap();
        let sb = shared_secret(&b, &pa.0, &pa.1).unwrap();
        assert_eq!(sa, sb);
        assert_eq!(Some(sa), rc_ecdh(&a, &pb.0, &pb.1));
        n += 1;
    }
    let mut checked = 0;
    for _ in 0..300 {
        let k = rng.bytes();
        assert_eq!(
            public_key(&k).is_ok(),
            rc_public(&k).is_some(),
            "k {}",
            hx(&k)
        );
        let x = rng.bytes();
        let y = rng.bytes();
        let good = small(5);
        let ours = shared_secret(&good, &x, &y);
        let theirs = rc_ecdh(&good, &x, &y);
        assert_eq!(ours.ok(), theirs, "peer {},{}", hx(&x), hx(&y));
        checked += 1;
    }
    println!("differential: {n} exchanges, {checked} random peer encodings");
}

#[test]
fn differential_small_multiples() {
    let mut pts = vec![];
    for k in 1..=12u8 {
        pts.push((k, public_key(&small(k)).unwrap()));
    }
    for (k, _) in &pts {
        for (m, pm) in &pts {
            let got = shared_secret(&small(*k), &pm.0, &pm.1).unwrap();
            let want = rc_ecdh(&small(*k), &pm.0, &pm.1).unwrap();
            assert_eq!(got, want, "{k} * {m}G");
        }
    }
}
