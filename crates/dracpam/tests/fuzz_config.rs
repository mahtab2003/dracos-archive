//! Mutation fuzz target for the dracpam config parser (Phase 7 M2,
//! plan §11). Same shape as the dracpkg fuzzers: a small deterministic
//! PRNG mutates the valid default config and asserts the parser never
//! panics — it may accept or reject, but it must not crash. Run on the
//! VPS as part of the M7 gate; also runnable locally with `cargo test`.

use dracpam::{Config, Facility};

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
                // Flip a byte.
                let i = (rng.next() as usize) % data.len();
                data[i] ^= 1u8 << (rng.next() % 8);
            }
            1 => {
                // Truncate.
                let at = (rng.next() as usize) % (data.len() + 1);
                data.truncate(at);
            }
            _ => {
                // Insert a random byte.
                let i = (rng.next() as usize) % (data.len() + 1);
                data.insert(i, rng.next() as u8);
            }
        }
    }
}

#[test]
fn fuzz_config_parser() {
    let mut rng = Prng(0xD2AC_9A47);
    let good = dracpam::DEFAULT_CONFIG.as_bytes().to_vec();
    for _ in 0..3000 {
        let mut data = good.clone();
        mutate(&mut rng, &mut data);
        let text = String::from_utf8_lossy(&data);
        // Must never panic; accept or reject.
        let _ = Config::parse(&text);
    }
}

#[test]
fn fuzz_config_stack_lookup() {
    // A parsed (possibly mutated) config must answer stack lookups
    // without panicking, for known and unknown services/facilities.
    let mut rng = Prng(0x5EED_CA11);
    let good = dracpam::DEFAULT_CONFIG.as_bytes().to_vec();
    let facilities = [
        Facility::Auth,
        Facility::Account,
        Facility::Session,
        Facility::Password,
    ];
    for _ in 0..1000 {
        let mut data = good.clone();
        mutate(&mut rng, &mut data);
        let text = String::from_utf8_lossy(&data);
        if let Ok(cfg) = Config::parse(&text) {
            for svc in ["login", "dracdo", "passwd", "nosuchservice", ""] {
                for f in facilities {
                    let _ = cfg.stack(svc, f);
                }
            }
        }
    }
}
