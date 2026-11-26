//! Pure-Rust crypto for the `drackey` vault (no external crates).
//!
//! SHA-256 is copied from `dracpkg::crypto` (same workspace, same
//! algorithm and test vectors). On top of it: HMAC-SHA256 (RFC 4231),
//! PBKDF2-HMAC-SHA256 (RFC 2898), ChaCha20 and Poly1305 (RFC 8439),
//! composed into the AEAD_CHACHA20_POLY1305 construction (RFC 8439
//! §2.8). Every primitive is tested against the RFC vectors; the
//! vectors below were cross-checked against Python `hashlib` /
//! `cryptography` 3.4.8 on the build host (see the M4 verify log) —
//! the PBKDF2 tail in particular was corrected from memory against
//! `hashlib.pbkdf2_hmac` before these tests were written.

// -------------------------------------------------------------- SHA-256 ---

/// Streaming SHA-256 (FIPS 180-4).
pub struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

const SHA256_K: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

impl Sha256 {
    pub fn new() -> Self {
        Sha256 {
            state: [
                0x6a09_e667,
                0xbb67_ae85,
                0x3c6e_f372,
                0xa54f_f53a,
                0x510e_527f,
                0x9b05_688c,
                0x1f83_d9ab,
                0x5be0_cd19,
            ],
            buf: [0; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let need = 64 - self.buf_len;
            let take = need.min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut b = [0u8; 64];
            b.copy_from_slice(&data[..64]);
            self.compress(&b);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h) = (
            self.state[0],
            self.state[1],
            self.state[2],
            self.state[3],
            self.state[4],
            self.state[5],
            self.state[6],
            self.state[7],
        );
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }

    pub fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.update(&[0x80]);
        while self.buf_len != 56 {
            self.update(&[0]);
        }
        self.update(&bit_len.to_be_bytes());
        let mut out = [0u8; 32];
        for (i, w) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
        }
        out
    }
}

/// One-shot SHA-256 digest.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(data);
    h.finalize()
}

pub fn to_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

// --------------------------------------------------------- HMAC + PBKDF2 ---

/// HMAC-SHA256 (RFC 2104). Keys longer than the 64-byte block are
/// hashed first, as the RFC requires.
pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        let hashed = sha256(key);
        k[..32].copy_from_slice(&hashed);
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0u8; 64];
    let mut opad = [0u8; 64];
    for i in 0..64 {
        ipad[i] = k[i] ^ 0x36;
        opad[i] = k[i] ^ 0x5c;
    }
    let mut inner = Sha256::new();
    inner.update(&ipad);
    inner.update(msg);
    let inner_hash = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(&opad);
    outer.update(&inner_hash);
    outer.finalize()
}

/// PBKDF2-HMAC-SHA256 (RFC 2898). `iterations` must be >= 1;
/// `out_len` may be any length (blocks are concatenated, last one
/// truncated). A zero `out_len` returns an empty vector.
pub fn pbkdf2_hmac_sha256(
    password: &[u8],
    salt: &[u8],
    iterations: u32,
    out_len: usize,
) -> Vec<u8> {
    assert!(iterations >= 1, "PBKDF2 iterations must be >= 1");
    let mut out = Vec::with_capacity(out_len);
    let mut block_idx: u32 = 1;
    while out.len() < out_len {
        // U1 = PRF(password, salt || INT_32_BE(block_idx)).
        let mut msg = Vec::with_capacity(salt.len() + 4);
        msg.extend_from_slice(salt);
        msg.extend_from_slice(&block_idx.to_be_bytes());
        let mut u = hmac_sha256(password, &msg);
        let mut t = u;
        for _ in 1..iterations {
            u = hmac_sha256(password, &u);
            for i in 0..32 {
                t[i] ^= u[i];
            }
        }
        // Zeroize the running U value (it is key material).
        zeroize(&mut u);
        let take = (out_len - out.len()).min(32);
        out.extend_from_slice(&t[..take]);
        zeroize(&mut t);
        block_idx = block_idx.wrapping_add(1);
    }
    out
}

// -------------------------------------------------------------- ChaCha20 ---

fn chacha_quarter_round(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    s[a] = s[a].wrapping_add(s[b]);
    s[d] ^= s[a];
    s[d] = s[d].rotate_left(16);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] ^= s[c];
    s[b] = s[b].rotate_left(12);
    s[a] = s[a].wrapping_add(s[b]);
    s[d] ^= s[a];
    s[d] = s[d].rotate_left(8);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] ^= s[c];
    s[b] = s[b].rotate_left(7);
}

/// One ChaCha20 block (RFC 8439 §2.3): 64 bytes of keystream for the
/// given key, 32-bit counter and 96-bit nonce.
pub fn chacha20_block(key: &[u8; 32], counter: u32, nonce: &[u8; 12]) -> [u8; 64] {
    let mut s = [0u32; 16];
    s[0] = 0x6170_7865;
    s[1] = 0x3320_646e;
    s[2] = 0x7962_2d32;
    s[3] = 0x6b20_6574;
    for i in 0..8 {
        s[4 + i] = u32::from_le_bytes([key[i * 4], key[i * 4 + 1], key[i * 4 + 2], key[i * 4 + 3]]);
    }
    s[12] = counter;
    for i in 0..3 {
        s[13 + i] = u32::from_le_bytes([
            nonce[i * 4],
            nonce[i * 4 + 1],
            nonce[i * 4 + 2],
            nonce[i * 4 + 3],
        ]);
    }
    let initial = s;
    for _ in 0..10 {
        // Column rounds.
        chacha_quarter_round(&mut s, 0, 4, 8, 12);
        chacha_quarter_round(&mut s, 1, 5, 9, 13);
        chacha_quarter_round(&mut s, 2, 6, 10, 14);
        chacha_quarter_round(&mut s, 3, 7, 11, 15);
        // Diagonal rounds.
        chacha_quarter_round(&mut s, 0, 5, 10, 15);
        chacha_quarter_round(&mut s, 1, 6, 11, 12);
        chacha_quarter_round(&mut s, 2, 7, 8, 13);
        chacha_quarter_round(&mut s, 3, 4, 9, 14);
    }
    let mut out = [0u8; 64];
    for i in 0..16 {
        let v = s[i].wrapping_add(initial[i]);
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    out
}

/// ChaCha20 encryption/decryption (XOR with the keystream, counter
/// starting at `initial_counter`). Same function both ways.
pub fn chacha20_xor(
    key: &[u8; 32],
    initial_counter: u32,
    nonce: &[u8; 12],
    data: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut counter = initial_counter;
    for chunk in data.chunks(64) {
        let block = chacha20_block(key, counter, nonce);
        counter = counter.wrapping_add(1);
        for (i, &b) in chunk.iter().enumerate() {
            out.push(b ^ block[i]);
        }
    }
    out
}

// -------------------------------------------------------------- Poly1305 ---

// Poly1305 arithmetic in three 44-bit limbs held in u128 (RFC 8439
// §2.5). p = 2^130 - 5, so 2^130 == 5 (mod p), 2^132 == 20 and
// 2^176 == 20 * 2^44 (mod p) — the multiply step folds the two
// overhanging limbs back with factor 20; the per-block reduction
// folds limb 2's bits >= 42 back with factor 5.
const MASK44: u128 = (1u128 << 44) - 1;
const MASK42: u128 = (1u128 << 42) - 1;

/// Poly1305 one-time MAC (RFC 8439 §2.5). `key` is the 32-byte
/// one-time key (r || s); returns the 16-byte tag.
pub fn poly1305(msg: &[u8], key: &[u8; 32]) -> [u8; 16] {
    // r: first 16 bytes, clamped.
    let mut rbytes = [0u8; 16];
    rbytes.copy_from_slice(&key[..16]);
    rbytes[3] &= 15;
    rbytes[7] &= 15;
    rbytes[11] &= 15;
    rbytes[15] &= 15;
    rbytes[4] &= 252;
    rbytes[8] &= 252;
    rbytes[12] &= 252;
    let rv = u128::from_le_bytes(rbytes);
    let r0 = rv & MASK44;
    let r1 = (rv >> 44) & MASK44;
    let r2 = rv >> 88;

    let mut h0: u128 = 0;
    let mut h1: u128 = 0;
    let mut h2: u128 = 0;

    for chunk in msg.chunks(16) {
        // Block number: the chunk as a little-endian integer plus the
        // 0x01 byte just past its end (2^(8*len)).
        let mut b17 = [0u8; 17];
        b17[..chunk.len()].copy_from_slice(chunk);
        b17[chunk.len()] = 1;
        let low = u128::from_le_bytes(b17[..16].try_into().unwrap());
        let n0 = low & MASK44;
        let n1 = (low >> 44) & MASK44;
        // Bits 88..128 from `low`, bits 128..135 from b17[16] (only
        // bit 128 can be set: the 0x01 byte sits at offset <= 16).
        let n2 = (low >> 88) | ((b17[16] as u128) << 40);

        h0 += n0;
        h1 += n1;
        h2 += n2;

        // h *= r (mod p), with the overhang folded back.
        let c0 = h0 * r0;
        let c1 = h0 * r1 + h1 * r0;
        let c2 = h0 * r2 + h1 * r1 + h2 * r0;
        let c3 = h1 * r2 + h2 * r1;
        let c4 = h2 * r2;
        let mut d0 = c0 + 20 * c3;
        let mut d1 = c1 + 20 * c4;
        let mut d2 = c2;
        // Carry-propagate, then fold limb 2's bits >= 42 (2^130 == 5).
        d1 += d0 >> 44;
        d0 &= MASK44;
        d2 += d1 >> 44;
        d1 &= MASK44;
        let t = d2 >> 42;
        d2 &= MASK42;
        d0 += 5 * t;
        d1 += d0 >> 44;
        d0 &= MASK44;
        d2 += d1 >> 44;
        d1 &= MASK44;
        h0 = d0;
        h1 = d1;
        h2 = d2;
    }

    // Final reduction: acc is < 2^130 + 2^88; if acc >= p (2^130 - 5)
    // subtract p. acc + 5 >= 2^130 exactly when acc >= p.
    let mut g0 = h0 + 5;
    let mut g1 = h1 + (g0 >> 44);
    g0 &= MASK44;
    let g2 = h2 + (g1 >> 44);
    g1 &= MASK44;
    if g2 >> 42 != 0 {
        // acc >= p: use acc - p == (acc + 5) - 2^130.
        h0 = g0;
        h1 = g1;
        h2 = g2 & MASK42;
    }

    // Tag = low 128 bits of (acc + s).
    let s = u128::from_le_bytes(key[16..32].try_into().unwrap());
    let acc128 = h0 | (h1 << 44) | ((h2 & ((1u128 << 40) - 1)) << 88);
    acc128.wrapping_add(s).to_le_bytes()
}

/// Constant-time equality for byte slices of equal length (tag
/// comparison must not leak the position of the first difference).
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

// ------------------------------------------------------- AEAD (RFC 8439 §2.8) ---

fn poly1305_pad16(out: &mut Vec<u8>, len: usize) {
    let rem = len % 16;
    if rem != 0 {
        out.extend(std::iter::repeat(0u8).take(16 - rem));
    }
}

/// AEAD_CHACHA20_POLY1305 encryption (RFC 8439 §2.8). Returns
/// ciphertext || 16-byte tag.
pub fn aead_encrypt(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], plaintext: &[u8]) -> Vec<u8> {
    // Poly1305 one-time key: first 32 bytes of the counter-0 block.
    let block0 = chacha20_block(key, 0, nonce);
    let mut poly_key = [0u8; 32];
    poly_key.copy_from_slice(&block0[..32]);
    let ciphertext = chacha20_xor(key, 1, nonce, plaintext);
    let mut mac_data = Vec::with_capacity(aad.len() + ciphertext.len() + 64);
    mac_data.extend_from_slice(aad);
    poly1305_pad16(&mut mac_data, aad.len());
    mac_data.extend_from_slice(&ciphertext);
    poly1305_pad16(&mut mac_data, ciphertext.len());
    mac_data.extend_from_slice(&(aad.len() as u64).to_le_bytes());
    mac_data.extend_from_slice(&(ciphertext.len() as u64).to_le_bytes());
    let tag = poly1305(&mac_data, &poly_key);
    zeroize(&mut poly_key);
    let mut out = ciphertext;
    out.extend_from_slice(&tag);
    out
}

/// AEAD_CHACHA20_POLY1305 decryption. `Err` on a bad tag (or a
/// truncated input) — the plaintext is never returned unauthenticated.
pub fn aead_decrypt(
    key: &[u8; 32],
    nonce: &[u8; 12],
    aad: &[u8],
    ciphertext_and_tag: &[u8],
) -> Result<Vec<u8>, String> {
    if ciphertext_and_tag.len() < 16 {
        return Err("ciphertext too short for a ChaCha20-Poly1305 tag".to_string());
    }
    let (ciphertext, tag) = ciphertext_and_tag.split_at(ciphertext_and_tag.len() - 16);
    let block0 = chacha20_block(key, 0, nonce);
    let mut poly_key = [0u8; 32];
    poly_key.copy_from_slice(&block0[..32]);
    let mut mac_data = Vec::with_capacity(aad.len() + ciphertext.len() + 64);
    mac_data.extend_from_slice(aad);
    poly1305_pad16(&mut mac_data, aad.len());
    mac_data.extend_from_slice(ciphertext);
    poly1305_pad16(&mut mac_data, ciphertext.len());
    mac_data.extend_from_slice(&(aad.len() as u64).to_le_bytes());
    mac_data.extend_from_slice(&(ciphertext.len() as u64).to_le_bytes());
    let expected = poly1305(&mac_data, &poly_key);
    zeroize(&mut poly_key);
    if !constant_time_eq(&expected, tag) {
        return Err("ChaCha20-Poly1305 authentication failed".to_string());
    }
    Ok(chacha20_xor(key, 1, nonce, ciphertext))
}

/// Overwrite a byte buffer in place (volatile, so the compiler may
/// not elide it), then clear it. Same pattern as
/// `dracaccount::sys::zeroize_string`, for key material.
pub fn zeroize(buf: &mut [u8]) {
    unsafe {
        let p = buf.as_mut_ptr();
        for i in 0..buf.len() {
            std::ptr::write_volatile(p.add(i), 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        to_hex(bytes)
    }

    #[test]
    fn sha256_vectors() {
        assert_eq!(
            hex(&sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let mut h = Sha256::new();
        for _ in 0..1000 {
            h.update(&[b'a'; 1000]);
        }
        assert_eq!(
            hex(&h.finalize()),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn hmac_sha256_rfc4231() {
        // Test case 1.
        assert_eq!(
            hex(&hmac_sha256(&[0x0b; 20], b"Hi There")),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
        // Test case 2.
        assert_eq!(
            hex(&hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        // Test case 3 (key and data longer than the block size
        // combined — the value below is RFC 4231 §4.4, confirmed
        // against Python hashlib on the build host).
        assert_eq!(
            hex(&hmac_sha256(&[0xaa; 20], &[0xdd; 50])),
            "773ea91e36800e46854db8ebd09181a72959098b3ef8c122d9635514ced565fe"
        );
    }

    #[test]
    fn pbkdf2_sha256_vectors() {
        // 1 iteration and 4096 iterations, cross-checked against
        // Python hashlib.pbkdf2_hmac on the build host.
        assert_eq!(
            hex(&pbkdf2_hmac_sha256(b"password", b"salt", 1, 32)),
            "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b"
        );
        assert_eq!(
            hex(&pbkdf2_hmac_sha256(b"password", b"salt", 4096, 32)),
            "c5e478d59288c841aa530db6845c4c8d962893a001ce4e11a4963873aa98134a"
        );
        // Multi-block output (dkLen 64) is just the concatenation.
        let dk = pbkdf2_hmac_sha256(b"password", b"salt", 1, 64);
        assert_eq!(
            hex(&dk[..32]),
            "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b"
        );
        assert_eq!(dk.len(), 64);
    }

    #[test]
    fn chacha20_rfc8439_242() {
        // §2.4.2: key 00..1f, nonce 00:00:00:00:00:00:00:4a:00:00:00:00,
        // counter 1, "sunscreen" plaintext. NOTE the nonce here has
        // no 0x09 byte — that byte belongs to the §2.3.2 block-function
        // vector; the two are easy to conflate.
        let mut key = [0u8; 32];
        for (i, b) in key.iter_mut().enumerate() {
            *b = i as u8;
        }
        let nonce = [0, 0, 0, 0, 0, 0, 0, 0x4a, 0, 0, 0, 0];
        let pt = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.";
        let ct = chacha20_xor(&key, 1, &nonce, pt);
        assert_eq!(
            hex(&ct),
            "6e2e359a2568f98041ba0728dd0d6981e97e7aec1d4360c20a27afccfd9fae0bf91b65c5524733ab8f593dabcd62b3571639d624e65152ab8f530c359f0861d807ca0dbf500d6a6156a38e088a22b65e52bc514d16ccf806818ce91ab77937365af90bbf74a35be6b40b8eedf2785e42874d"
        );
        // Decryption is the same operation.
        assert_eq!(chacha20_xor(&key, 1, &nonce, &ct), pt.to_vec());
        // The counter-1 keystream itself (§2.4.2 "Keystream").
        let block = chacha20_block(&key, 1, &nonce);
        assert_eq!(
            hex(&block[..32]),
            "224f51f3401bd9e12fde276fb8631ded8c131f823d2c06e27e4fcaec9ef3cf78"
        );
    }

    #[test]
    fn poly1305_rfc8439_252() {
        // §2.5.2: key 85d6be78..., message "Cryptographic Forum
        // Research Group" -> tag a8061dc1305136c6c22b8baf0c0127a9.
        let mut key = [0u8; 32];
        let raw = [
            0x85, 0xd6, 0xbe, 0x78, 0x57, 0x55, 0x6d, 0x33, 0x7f, 0x44, 0x52, 0xfe, 0x42, 0xd5,
            0x06, 0xa8, 0x01, 0x03, 0x80, 0x8a, 0xfb, 0x0d, 0xb2, 0xfd, 0x4a, 0xbf, 0xf6, 0xaf,
            0x41, 0x49, 0xf5, 0x1b,
        ];
        key.copy_from_slice(&raw);
        assert_eq!(
            hex(&poly1305(b"Cryptographic Forum Research Group", &key)),
            "a8061dc1305136c6c22b8baf0c0127a9"
        );
        // Empty message: the tag is just s.
        assert_eq!(
            hex(&poly1305(b"", &key)),
            "0103808afb0db2fd4abff6af4149f51b"
        );
    }

    #[test]
    fn aead_rfc8439_282() {
        // §2.8.2: the full AEAD vector (plaintext, AAD, key, nonce).
        let mut key = [0u8; 32];
        for (i, b) in key.iter_mut().enumerate() {
            *b = (0x80 + i) as u8;
        }
        let nonce = [
            0x07, 0, 0, 0, 0x40, 0x41, 0x42, 0x43, 0x44, 0x45, 0x46, 0x47,
        ];
        let aad = [
            0x50, 0x51, 0x52, 0x53, 0xc0, 0xc1, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7,
        ];
        let pt = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.";
        let ct = aead_encrypt(&key, &nonce, &aad, pt);
        assert_eq!(
            hex(&ct),
            "d31a8d34648e60db7b86afbc53ef7ec2a4aded51296e08fea9e2b5a736ee62d63dbea45e8ca9671282fafb69da92728b1a71de0a9e060b2905d6a5b67ecd3b3692ddbd7f2d778b8c9803aee328091b58fab324e4fad675945585808b4831d7bc3ff4def08e4b7a9de576d26586cec64b61161ae10b594f09e26a7e902ecbd0600691"
        );
        assert_eq!(aead_decrypt(&key, &nonce, &aad, &ct).unwrap(), pt.to_vec());
        // Tamper with the ciphertext: authentication must fail and
        // no plaintext may come back.
        let mut bad = ct.clone();
        bad[0] ^= 1;
        assert!(aead_decrypt(&key, &nonce, &aad, &bad).is_err());
        // Tamper with the tag.
        let mut bad2 = ct.clone();
        let n = bad2.len();
        bad2[n - 1] ^= 1;
        assert!(aead_decrypt(&key, &nonce, &aad, &bad2).is_err());
        // Wrong AAD.
        assert!(aead_decrypt(&key, &nonce, b"other aad", &ct).is_err());
        // Truncated input.
        assert!(aead_decrypt(&key, &nonce, &aad, &ct[..20]).is_err());
        assert!(aead_decrypt(&key, &nonce, &aad, &[]).is_err());
    }

    #[test]
    fn aead_roundtrip_random_lengths() {
        // Lengths around the 16-byte Poly1305 block and 64-byte
        // ChaCha block boundaries, incl. empty plaintext/AAD.
        let key = [0x42u8; 32];
        let nonce = [0x11u8; 12];
        for len in [0usize, 1, 15, 16, 17, 31, 32, 33, 63, 64, 65, 100, 1000] {
            let pt: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
            let aad: Vec<u8> = (0..(len % 7)).map(|i| (i + 3) as u8).collect();
            let ct = aead_encrypt(&key, &nonce, &aad, &pt);
            assert_eq!(ct.len(), len + 16);
            assert_eq!(aead_decrypt(&key, &nonce, &aad, &ct).unwrap(), pt);
        }
    }
}
