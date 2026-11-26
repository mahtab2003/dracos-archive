//! Ed25519 signatures in pure Rust (RFC 8032), no external crates.
//!
//! Field arithmetic is radix-2^51 (5 limbs, `u128` intermediates),
//! points are in extended coordinates, scalar arithmetic is mod L
//! via shift-and-subtract reduction. The scalar multiplication is
//! double-and-add-always with a constant-time limb select, so the
//! timing does not depend on secret scalar bits.
//!
//! Verified against: RFC 8032 test vectors 1 and 2, OpenSSL-generated
//! signatures (see tests), and the Phase 0 repo index signature
//! (`repo/stable/x86_64/index.json.sig`, verified independently with
//! `openssl pkeyutl -verify` before this code existed).

use crate::crypto::sha512;

// ---------------------------------------------------------- field -----

const MASK51: u64 = (1u64 << 51) - 1;
/// p = 2^255 - 19, as 51-bit limbs (little-endian).
const P_LIMBS: [u64; 5] = [
    (1 << 51) - 19,
    (1 << 51) - 1,
    (1 << 51) - 1,
    (1 << 51) - 1,
    (1 << 51) - 1,
];

/// A field element mod p, 5 limbs of 51 bits, always fully reduced
/// (value < p) after every operation that returns one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Fe([u64; 5]);

impl Fe {
    fn zero() -> Fe {
        Fe([0; 5])
    }
    fn one() -> Fe {
        Fe([1, 0, 0, 0, 0])
    }

    /// Carry-propagate so every limb is < 2^51, folding 2^255 = 19.
    fn carry(h: &mut [u64; 5]) {
        for _ in 0..2 {
            let mut c: u64;
            for i in 0..4 {
                c = h[i] >> 51;
                h[i] &= MASK51;
                h[i + 1] = h[i + 1].wrapping_add(c);
            }
            c = h[4] >> 51;
            h[4] &= MASK51;
            h[0] = h[0].wrapping_add(c * 19);
        }
    }

    /// Fully reduce: value < 2^255, so at most one subtraction of p.
    fn normalize(mut h: [u64; 5]) -> [u64; 5] {
        Fe::carry(&mut h);
        // Compute h - p; keep it iff no borrow (h >= p).
        let mut diff = [0u64; 5];
        let mut borrow: i64 = 0;
        for i in 0..5 {
            let v = h[i] as i64 - P_LIMBS[i] as i64 - borrow;
            if v < 0 {
                diff[i] = (v + (1i64 << 51)) as u64;
                borrow = 1;
            } else {
                diff[i] = v as u64;
                borrow = 0;
            }
        }
        if borrow == 0 {
            diff
        } else {
            h
        }
    }

    fn add(&self, other: &Fe) -> Fe {
        let mut h = [0u64; 5];
        for i in 0..5 {
            h[i] = self.0[i] + other.0[i];
        }
        Fe(Fe::normalize(h))
    }

    fn sub(&self, other: &Fe) -> Fe {
        // Add 2p first so the subtraction cannot borrow.
        let mut h = [0u64; 5];
        for i in 0..5 {
            h[i] = self.0[i] + 2 * P_LIMBS[i] - other.0[i];
        }
        Fe(Fe::normalize(h))
    }

    fn neg(&self) -> Fe {
        Fe::zero().sub(self)
    }

    fn mul(&self, other: &Fe) -> Fe {
        let mut t = [0u128; 10];
        for i in 0..5 {
            for j in 0..5 {
                t[i + j] += self.0[i] as u128 * other.0[j] as u128;
            }
        }
        Fe::reduce_wide(t)
    }

    fn sq(&self) -> Fe {
        self.mul(self)
    }

    /// Reduce a 10-limb (51-bit radix) product mod p.
    fn reduce_wide(mut t: [u128; 10]) -> Fe {
        // Carry-propagate all 10 limbs.
        let mut c: u128 = 0;
        for i in 0..10 {
            let v = t[i] + c;
            t[i] = v & MASK51 as u128;
            c = v >> 51;
        }
        // c is the coefficient of 2^510; 2^510 = 19^2 mod p.
        // Fold the high five limbs: 2^255 = 19.
        let mut h = [0u64; 5];
        let mut carry: u128 = 361 * c;
        for i in 0..5 {
            let v = t[i] + 19 * t[i + 5] + carry;
            h[i] = (v & MASK51 as u128) as u64;
            carry = v >> 51;
        }
        // Any leftover carry is a multiple of 2^255: fold it too.
        h[0] = h[0].wrapping_add((carry * 19) as u64);
        Fe(Fe::normalize(h))
    }

    fn invert(&self) -> Fe {
        // x^(p-2) by square-and-multiply; p-2 = 2^255 - 21.
        let mut e = [0u64; 4];
        e[0] = 0xFFFF_FFFF_FFFF_FFEB;
        e[1] = 0xFFFF_FFFF_FFFF_FFFF;
        e[2] = 0xFFFF_FFFF_FFFF_FFFF;
        e[3] = 0x7FFF_FFFF_FFFF_FFFF;
        Fe::pow(self, &e)
    }

    /// `self^exp`, exp as 4 little-endian u64 limbs.
    fn pow(&self, exp: &[u64; 4]) -> Fe {
        let mut result = Fe::one();
        for i in (0..256).rev() {
            result = result.sq();
            if (exp[i / 64] >> (i % 64)) & 1 == 1 {
                result = result.mul(self);
            }
        }
        result
    }

    /// Constant-time select: `bit` 0 -> self, 1 -> other.
    fn cmov(&self, other: &Fe, bit: u64) -> Fe {
        let mask = bit.wrapping_neg();
        let mut h = [0u64; 5];
        for i in 0..5 {
            h[i] = self.0[i] ^ ((self.0[i] ^ other.0[i]) & mask);
        }
        Fe(h)
    }

    /// 1 iff the value is odd (after full reduction).
    fn is_odd(&self) -> bool {
        self.0[0] & 1 == 1
    }

    fn from_bytes(bytes: &[u8; 32]) -> Option<Fe> {
        let mut h = [0u64; 5];
        h[0] = load_le64(bytes, 0) & MASK51;
        h[1] = (load_le64(bytes, 6) >> 3) & MASK51;
        h[2] = (load_le64(bytes, 12) >> 6) & MASK51;
        h[3] = (load_le64(bytes, 19) >> 1) & MASK51;
        h[4] = (load_le64(bytes, 25) >> 4) & MASK51;
        // Reject non-canonical encodings (>= p).
        let mut borrow: i64 = 0;
        for i in 0..5 {
            let v = h[i] as i64 - P_LIMBS[i] as i64 - borrow;
            borrow = if v < 0 { 1 } else { 0 };
        }
        if borrow == 0 {
            return None;
        }
        Some(Fe(h))
    }

    fn to_bytes(&self) -> [u8; 32] {
        let h = Fe::normalize(self.0);
        let mut w = [0u64; 4];
        w[0] = h[0] | (h[1] << 51);
        w[1] = (h[1] >> 13) | (h[2] << 38);
        w[2] = (h[2] >> 26) | (h[3] << 25);
        w[3] = (h[3] >> 39) | (h[4] << 12);
        let mut out = [0u8; 32];
        for i in 0..4 {
            out[i * 8..i * 8 + 8].copy_from_slice(&w[i].to_le_bytes());
        }
        out
    }
}

/// Load up to 8 bytes little-endian, zero-padding past the end.
fn load_le64(bytes: &[u8; 32], off: usize) -> u64 {
    let mut v: u64 = 0;
    for i in 0..8 {
        if off + i < 32 {
            v |= (bytes[off + i] as u64) << (8 * i);
        }
    }
    v
}

/// d = -121665/121666 mod p, computed at runtime (no magic constant).
fn curve_d() -> Fe {
    use std::sync::OnceLock;
    static D: OnceLock<Fe> = OnceLock::new();
    *D.get_or_init(|| {
        let n = Fe([121665, 0, 0, 0, 0]);
        let d = Fe([121666, 0, 0, 0, 0]);
        n.mul(&d.invert()).neg()
    })
}

/// sqrt(-1) mod p = 2^((p-1)/4), computed at runtime.
fn sqrt_neg_one() -> Fe {
    use std::sync::OnceLock;
    static I: OnceLock<Fe> = OnceLock::new();
    *I.get_or_init(|| {
        // (p-1)/4 = 2^253 - 5.
        let e: [u64; 4] = [
            0xFFFF_FFFF_FFFF_FFFB,
            0xFFFF_FFFF_FFFF_FFFF,
            0xFFFF_FFFF_FFFF_FFFF,
            0x1FFF_FFFF_FFFF_FFFF,
        ];
        Fe([2, 0, 0, 0, 0]).pow(&e)
    })
}

// ---------------------------------------------------------- points ----

/// Extended coordinates: x = X/Z, y = Y/Z, T = XY/Z.
#[derive(Clone, Copy, Debug)]
struct Point {
    x: Fe,
    y: Fe,
    t: Fe,
    z: Fe,
}

impl Point {
    fn identity() -> Point {
        Point {
            x: Fe::zero(),
            y: Fe::one(),
            t: Fe::zero(),
            z: Fe::one(),
        }
    }

    fn add(&self, other: &Point) -> Point {
        let d = curve_d();
        let a = self.x.mul(&other.x);
        let b = self.y.mul(&other.y);
        let c = self.t.mul(&other.t).mul(&d);
        let dd = self.z.mul(&other.z);
        let e = self
            .x
            .add(&self.y)
            .mul(&other.x.add(&other.y))
            .sub(&a)
            .sub(&b);
        let f = dd.sub(&c);
        let g = dd.add(&c);
        let h = b.add(&a); // a = -1, so B - a*A = B + A
        Point {
            x: e.mul(&f),
            y: g.mul(&h),
            t: e.mul(&h),
            z: f.mul(&g),
        }
    }

    fn double(&self) -> Point {
        let a = self.x.sq();
        let b = self.y.sq();
        let c = self.z.sq().add(&self.z.sq());
        let d = a.neg(); // a_curve = -1
        let e = self.x.add(&self.y).sq().sub(&a).sub(&b);
        let g = d.add(&b);
        let f = g.sub(&c);
        let h = d.sub(&b);
        Point {
            x: e.mul(&f),
            y: g.mul(&h),
            t: e.mul(&h),
            z: f.mul(&g),
        }
    }

    /// Double-and-add-always with constant-time select on the bit.
    fn scalar_mul(&self, scalar: &[u8; 32]) -> Point {
        let mut acc = Point::identity();
        for i in (0..256).rev() {
            acc = acc.double();
            let bit = ((scalar[i / 8] >> (i % 8)) & 1) as u64;
            let added = acc.add(self);
            acc = Point {
                x: acc.x.cmov(&added.x, bit),
                y: acc.y.cmov(&added.y, bit),
                t: acc.t.cmov(&added.t, bit),
                z: acc.z.cmov(&added.z, bit),
            };
        }
        acc
    }

    fn compress(&self) -> [u8; 32] {
        let zinv = self.z.invert();
        let x = self.x.mul(&zinv);
        let y = self.y.mul(&zinv);
        let mut out = y.to_bytes();
        if x.is_odd() {
            out[31] |= 0x80;
        }
        out
    }

    fn decompress(bytes: &[u8; 32]) -> Option<Point> {
        let sign = bytes[31] >> 7 == 1;
        let mut y_bytes = *bytes;
        y_bytes[31] &= 0x7F;
        let y = Fe::from_bytes(&y_bytes)?;
        // x = sqrt((y^2 - 1) / (d y^2 + 1))
        let d = curve_d();
        let yy = y.sq();
        let u = yy.sub(&Fe::one());
        let v = d.mul(&yy).add(&Fe::one());
        let v3 = v.sq().mul(&v);
        let v7 = v3.mul(&v3).mul(&v);
        // x = (u v^3) (u v^7)^((p-5)/8); (p-5)/8 = 2^252 - 3.
        let e: [u64; 4] = [
            0xFFFF_FFFF_FFFF_FFFD,
            0xFFFF_FFFF_FFFF_FFFF,
            0xFFFF_FFFF_FFFF_FFFF,
            0x0FFF_FFFF_FFFF_FFFF,
        ];
        let mut x = u.mul(&v3).mul(&u.mul(&v7).pow(&e));
        // If v x^2 == -u, multiply by sqrt(-1); if neither u nor -u, invalid.
        let check = v.mul(&x.sq());
        if check == u.neg() {
            x = x.mul(&sqrt_neg_one());
        } else if check != u {
            return None;
        }
        if x.is_odd() != sign {
            x = x.neg();
        }
        Some(Point {
            x,
            y,
            t: x.mul(&y),
            z: Fe::one(),
        })
    }
}

/// The base point, decoded from its compressed form (RFC 8032 §5.1.5).
fn base_point() -> Point {
    let mut b = [0x66u8; 32];
    b[0] = 0x58;
    Point::decompress(&b).expect("base point must decompress")
}

// ---------------------------------------------------------- scalars ---

/// L = 2^252 + 27742317777372353535851937790883648493 (group order),
/// as 4 little-endian u64 limbs.
const L_LIMBS: [u64; 4] = [
    0x5812_631a_5cf5_d3ed,
    0x14de_f9de_a2f7_9cd6,
    0x0000_0000_0000_0000,
    0x1000_0000_0000_0000,
];

fn cmp_512(a: &[u64; 8], b: &[u64; 8]) -> std::cmp::Ordering {
    for i in (0..8).rev() {
        if a[i] != b[i] {
            return a[i].cmp(&b[i]);
        }
    }
    std::cmp::Ordering::Equal
}

fn sub_512(a: &[u64; 8], b: &[u64; 8]) -> [u64; 8] {
    let mut out = [0u64; 8];
    let mut borrow: u64 = 0;
    for i in 0..8 {
        let (r1, b1) = a[i].overflowing_sub(b[i]);
        let (r2, b2) = r1.overflowing_sub(borrow);
        out[i] = r2;
        borrow = (b1 || b2) as u64;
    }
    out
}

fn shl_l(shift: usize) -> [u64; 8] {
    let mut out = [0u64; 8];
    let word = shift / 64;
    let bits = shift % 64;
    for i in 0..4 {
        if word + i < 8 {
            out[word + i] |= L_LIMBS[i] << bits;
        }
        if bits != 0 && word + i + 1 < 8 {
            out[word + i + 1] |= L_LIMBS[i] >> (64 - bits);
        }
    }
    out
}

/// Reduce a 512-bit number (8 LE u64 limbs) mod L.
fn sc_reduce_512(v: &[u64; 8]) -> [u64; 4] {
    let mut x = *v;
    // Shifts 0..=259: L is 253 bits, so L << 259 is the largest
    // multiple that still fits in 512 bits (top bit 511). Shift 260
    // would drop the top bit and corrupt the reduction.
    for shift in (0..=259).rev() {
        let t = shl_l(shift);
        if cmp_512(&x, &t) != std::cmp::Ordering::Less {
            x = sub_512(&x, &t);
        }
    }
    [x[0], x[1], x[2], x[3]]
}

/// Reduce a 64-byte SHA-512 output mod L.
fn sc_reduce(bytes: &[u8; 64]) -> [u64; 4] {
    let mut v = [0u64; 8];
    for i in 0..8 {
        v[i] = u64::from_le_bytes(bytes[i * 8..i * 8 + 8].try_into().unwrap());
    }
    sc_reduce_512(&v)
}

fn sc_to_bytes(s: &[u64; 4]) -> [u8; 32] {
    let mut out = [0u8; 32];
    for i in 0..4 {
        out[i * 8..i * 8 + 8].copy_from_slice(&s[i].to_le_bytes());
    }
    out
}

fn sc_from_bytes(bytes: &[u8; 32]) -> [u64; 4] {
    let mut s = [0u64; 4];
    for i in 0..4 {
        s[i] = u64::from_le_bytes(bytes[i * 8..i * 8 + 8].try_into().unwrap());
    }
    s
}

fn sc_lt_l(s: &[u64; 4]) -> bool {
    for i in (0..4).rev() {
        if s[i] != L_LIMBS[i] {
            return s[i] < L_LIMBS[i];
        }
    }
    false // equal to L is not < L
}

/// (a + b) mod L, a and b < L.
fn sc_add(a: &[u64; 4], b: &[u64; 4]) -> [u64; 4] {
    let mut out = [0u64; 4];
    let mut carry: u64 = 0;
    for i in 0..4 {
        let (r1, c1) = a[i].overflowing_add(b[i]);
        let (r2, c2) = r1.overflowing_add(carry);
        out[i] = r2;
        carry = (c1 || c2) as u64;
    }
    // At most one subtraction of L (sum < 2L).
    let mut wide = [0u64; 8];
    wide[0..4].copy_from_slice(&out);
    wide[4] = carry;
    let lwide = {
        let mut t = [0u64; 8];
        t[0..4].copy_from_slice(&L_LIMBS);
        t
    };
    if cmp_512(&wide, &lwide) != std::cmp::Ordering::Less {
        let r = sub_512(&wide, &lwide);
        [r[0], r[1], r[2], r[3]]
    } else {
        out
    }
}

/// (a * b) mod L, a and b < L.
fn sc_mul(a: &[u64; 4], b: &[u64; 4]) -> [u64; 4] {
    let mut wide = [0u64; 8];
    for i in 0..4 {
        let mut carry: u64 = 0;
        for j in 0..4 {
            let t = a[i] as u128 * b[j] as u128 + wide[i + j] as u128 + carry as u128;
            wide[i + j] = t as u64;
            carry = (t >> 64) as u64;
        }
        let mut k = i + 4;
        while carry != 0 {
            let t = wide[k] as u128 + carry as u128;
            wide[k] = t as u64;
            carry = (t >> 64) as u64;
            k += 1;
        }
    }
    sc_reduce_512(&wide)
}

// ------------------------------------------------------------- API ----

fn clamp_scalar(h: &[u8; 64]) -> [u8; 32] {
    let mut a = [0u8; 32];
    a.copy_from_slice(&h[..32]);
    a[0] &= 248;
    a[31] &= 127;
    a[31] |= 64;
    a
}

/// Public key for a 32-byte seed.
pub fn public_key(seed: &[u8; 32]) -> [u8; 32] {
    let h = sha512(seed);
    let a = clamp_scalar(&h);
    base_point().scalar_mul(&a).compress()
}

/// Sign `msg` with a 32-byte seed. Deterministic (RFC 8032).
pub fn sign(seed: &[u8; 32], msg: &[u8]) -> [u8; 64] {
    let h = sha512(seed);
    let a_bytes = clamp_scalar(&h);
    let a = sc_from_bytes(&a_bytes);
    let a_pub = base_point().scalar_mul(&a_bytes).compress();

    let mut r_input = Vec::with_capacity(32 + msg.len());
    r_input.extend_from_slice(&h[32..]);
    r_input.extend_from_slice(msg);
    let r = sc_reduce(&sha512(&r_input));
    let r_bytes = sc_to_bytes(&r);
    let r_point = base_point().scalar_mul(&r_bytes).compress();

    let mut k_input = Vec::with_capacity(64 + msg.len());
    k_input.extend_from_slice(&r_point);
    k_input.extend_from_slice(&a_pub);
    k_input.extend_from_slice(msg);
    let k = sc_reduce(&sha512(&k_input));

    let s = sc_add(&r, &sc_mul(&k, &a));
    let mut sig = [0u8; 64];
    sig[..32].copy_from_slice(&r_point);
    sig[32..].copy_from_slice(&sc_to_bytes(&s));
    sig
}

/// Verify an Ed25519 signature. False on any malformed input.
pub fn verify(pubkey: &[u8; 32], msg: &[u8], sig: &[u8; 64]) -> bool {
    let a_point = match Point::decompress(pubkey) {
        Some(p) => p,
        None => return false,
    };
    let mut r_bytes = [0u8; 32];
    r_bytes.copy_from_slice(&sig[..32]);
    let r_point = match Point::decompress(&r_bytes) {
        Some(p) => p,
        None => return false,
    };
    let mut s_bytes = [0u8; 32];
    s_bytes.copy_from_slice(&sig[32..]);
    let s = sc_from_bytes(&s_bytes);
    if !sc_lt_l(&s) {
        return false;
    }
    let mut k_input = Vec::with_capacity(64 + msg.len());
    k_input.extend_from_slice(&r_bytes);
    k_input.extend_from_slice(pubkey);
    k_input.extend_from_slice(msg);
    let k = sc_reduce(&sha512(&k_input));

    let left = base_point().scalar_mul(&s_bytes);
    let right = r_point.add(&a_point.scalar_mul(&sc_to_bytes(&k)));
    left.compress() == right.compress()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::from_hex;

    fn h(s: &str) -> Vec<u8> {
        from_hex(s).unwrap()
    }

    #[test]
    fn rfc8032_test1_empty_message() {
        let seed = h("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60");
        let mut seed32 = [0u8; 32];
        seed32.copy_from_slice(&seed);
        let pubkey = public_key(&seed32);
        assert_eq!(
            crate::crypto::to_hex(&pubkey),
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
        );
        let sig = sign(&seed32, b"");
        assert_eq!(
            crate::crypto::to_hex(&sig),
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b"
        );
        let mut sig64 = [0u8; 64];
        sig64.copy_from_slice(&h("e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b"));
        assert!(verify(&pubkey, b"", &sig64));
        // Same seed, message "abc" — signature produced by OpenSSL
        // (independent cross-check of `sign`, since OpenSSL refuses
        // empty input for the oneshot operation).
        assert_eq!(
            crate::crypto::to_hex(&sign(&seed32, b"abc")),
            "80d724b01e7ca260f4cc7f8de7c95f73cfac615bab1f762b6435b6ec26c8cf6d2c758dae2f87399a8eeda1cbcd2835ac5ba66d6ecaa3aba5e567a751053dc207"
        );
    }

    #[test]
    fn rfc8032_test2_and_openssl_vectors() {
        let seed = h("4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb");
        let mut seed32 = [0u8; 32];
        seed32.copy_from_slice(&seed);
        let pubkey = public_key(&seed32);
        assert_eq!(
            crate::crypto::to_hex(&pubkey),
            "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c"
        );
        // RFC 8032 test 2, message 0x72 — signature produced by OpenSSL.
        let mut sig64 = [0u8; 64];
        sig64.copy_from_slice(&h("92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00"));
        assert!(verify(&pubkey, &[0x72], &sig64));
        assert_eq!(
            crate::crypto::to_hex(&sign(&seed32, &[0x72])),
            crate::crypto::to_hex(&sig64)
        );
        // "hello dracos" — signature produced by OpenSSL.
        let mut sig2 = [0u8; 64];
        sig2.copy_from_slice(&h("10a9267117155ad2db8ab406e541093c5813609412781b85507c072acef36b12ef7a9a5fada4bf1b069c390b181118ce9e4790b8eda152dfb45397d2ac083605"));
        assert!(verify(&pubkey, b"hello dracos", &sig2));
    }

    #[test]
    fn phase0_repo_index_signature() {
        // The exact index.json bytes + signature from Phase 0, verified
        // independently with `openssl pkeyutl -verify` before this code
        // existed. This pins the repo's trust root to this verifier.
        let index = b"{\n  \"repo\": \"dracos\",\n  \"channel\": \"stable\",\n  \"arch\": \"x86_64\",\n  \"generated\": \"2026-11-24\",\n  \"packages\": [\n    {\n      \"name\": \"hello-drac\",\n      \"version\": \"0.1.0\",\n      \"arch\": \"x86_64\",\n      \"file\": \"pool/hello-drac_0.1.0_x86_64.drac\",\n      \"sha256\": \"7ff855fb0b5c087018fed3acd2c7eed5345b47f4cbce42973c8db9d9f900e33d\",\n      \"size\": 352\n    }\n  ]\n}\n";
        let pubkey = h("c32dd7dfda1cfe97f74e36744c913838768f7e69a82b56f740ce97a52752119f");
        let mut pub32 = [0u8; 32];
        pub32.copy_from_slice(&pubkey);
        let mut sig64 = [0u8; 64];
        sig64.copy_from_slice(&h("e162fdad319ecf4e730de14cc567c4bacbe9151d39f9a70501e0437bdb5a979a6d8e7cbe5da796be6c0a2570f0765f4d6bf76813c710b00ec6f9358bf5623007"));
        assert!(verify(&pub32, index, &sig64));
    }

    #[test]
    fn tampering_is_rejected() {
        let seed = [7u8; 32];
        let pubkey = public_key(&seed);
        let sig = sign(&seed, b"package manifest");
        let mut bad = sig;
        bad[0] ^= 1;
        assert!(!verify(&pubkey, b"package manifest", &bad));
        let mut bad2 = sig;
        bad2[63] ^= 0x40;
        assert!(!verify(&pubkey, b"package manifest", &bad2));
        assert!(!verify(&pubkey, b"package manifest!", &sig));
        let other_pub = public_key(&[8u8; 32]);
        assert!(!verify(&other_pub, b"package manifest", &sig));
        // S >= L must fail even for an otherwise well-formed signature.
        let mut big_s = sig;
        big_s[32..].copy_from_slice(
            &L_LIMBS
                .iter()
                .flat_map(|w| w.to_le_bytes())
                .collect::<Vec<u8>>(),
        );
        assert!(!verify(&pubkey, b"package manifest", &big_s));
        // Non-canonical public key (>= p) rejected.
        let mut bad_pub = [0xffu8; 32];
        bad_pub[31] = 0x7f;
        assert!(!verify(&bad_pub, b"x", &sig));
    }

    #[test]
    fn sign_verify_roundtrip_randomish() {
        for seed_byte in [0u8, 1, 42, 200, 255] {
            let seed = [seed_byte; 32];
            let pubkey = public_key(&seed);
            for msg in [&b""[..], b"a", b"manifest.toml contents here"] {
                let sig = sign(&seed, msg);
                assert!(verify(&pubkey, msg, &sig));
            }
        }
    }

    #[test]
    fn field_arithmetic_spot_checks() {
        // d * 121666 == -121665 (definition of d).
        let d = curve_d();
        let n = Fe([121666, 0, 0, 0, 0]);
        let neg = Fe([121665, 0, 0, 0, 0]).neg();
        assert_eq!(d.mul(&n), neg);
        // Inversion: x * x^-1 == 1 for a nontrivial x.
        let x = Fe([123456789, 987654321, 555, 999999, 42]);
        assert_eq!(x.mul(&x.invert()), Fe::one());
        // sqrt(-1)^2 == -1.
        let i = sqrt_neg_one();
        assert_eq!(i.sq(), Fe::one().neg());
    }
}
