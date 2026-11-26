//! Mutation fuzz targets for the drackey vault + entry-store parsers
//! (plan §11). Same shape as the dracpkg/dracdo fuzzers: a small
//! deterministic PRNG mutates a valid input and asserts the parser
//! never panics — it may accept or reject, but it must not crash.
//! A mutated vault must also never *decrypt* to a different
//! plaintext: the AEAD tag binds every byte.

use drackey::{
    crypto, decrypt_vault, encrypt_vault_with, parse_entries, parse_vault, serialize_entries,
    Entry, NONCE_LEN, SALT_LEN,
};

struct Prng(u64);

impl Prng {
    fn next(&mut self) -> u64 {
        // xorshift64*.
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}

fn mutate(rng: &mut Prng, data: &mut Vec<u8>) {
    let n = 1 + (rng.next() % 8) as usize;
    for _ in 0..n {
        if data.is_empty() {
            data.push(rng.next() as u8);
            continue;
        }
        match rng.next() % 3 {
            0 => {
                let i = (rng.next() as usize) % data.len();
                data[i] ^= 1u8 << (rng.next() % 8);
            }
            1 => {
                let at = (rng.next() as usize) % (data.len() + 1);
                data.truncate(at);
            }
            _ => {
                let i = (rng.next() as usize) % (data.len() + 1);
                data.insert(i, rng.next() as u8);
            }
        }
    }
}

fn good_vault() -> (Vec<u8>, [u8; 32]) {
    let key = [0x42u8; 32];
    let entries = vec![
        Entry {
            name: "wifi-home".to_string(),
            value: "correct horse battery staple".to_string(),
        },
        Entry {
            name: "api-token".to_string(),
            value: "tok_123".to_string(),
        },
    ];
    let plain = serialize_entries(&entries).unwrap();
    let vault = encrypt_vault_with(&key, &plain, &[0x11u8; SALT_LEN], &[0x22u8; NONCE_LEN]);
    (vault, key)
}

#[test]
fn fuzz_vault_bytes() {
    let (good, key) = good_vault();
    // The unmutated vault must decrypt to the original store.
    let plain = decrypt_vault(&key, &good).unwrap();
    assert_eq!(parse_entries(&plain).unwrap().len(), 2);
    let mut rng = Prng(0xD0AC);
    for _ in 0..3000 {
        let mut v = good.clone();
        mutate(&mut rng, &mut v);
        // Must not panic. A mutation may be rejected at parse time
        // (bad magic / iterations) or at authentication time — but
        // it must never yield a *different* plaintext.
        match decrypt_vault(&key, &v) {
            Ok(p) => {
                assert_eq!(p, plain, "mutated vault decrypted to different plaintext");
                // And the parse of that plaintext must not panic.
                let _ = parse_entries(&p);
            }
            Err(_) => {}
        }
        // parse_vault alone must not panic either.
        let _ = parse_vault(&v);
    }
}

#[test]
fn fuzz_entry_store_bytes() {
    let entries = vec![
        Entry {
            name: "a".to_string(),
            value: "1".to_string(),
        },
        Entry {
            name: "bb".to_string(),
            value: "22".to_string(),
        },
    ];
    let good = serialize_entries(&entries).unwrap();
    let mut rng = Prng(0xD0B1);
    for _ in 0..3000 {
        let mut v = good.clone();
        mutate(&mut rng, &mut v);
        // Must not panic; an accepted parse must re-serialize
        // identically (canonical form).
        if let Ok(parsed) = parse_entries(&v) {
            let again = serialize_entries(&parsed).unwrap();
            assert_eq!(parse_entries(&again).unwrap(), parsed);
        }
    }
    // Zeroize the key material the harness touched (hygiene — the
    // vault key is a test constant, but the pattern is the point).
    let mut k = [0x42u8; 32];
    crypto::zeroize(&mut k);
    assert_eq!(k, [0u8; 32]);
}
