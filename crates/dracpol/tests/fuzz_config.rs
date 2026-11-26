//! Mutation fuzz for the dracpol config parser (Phase 7 M5).
//! Same shape as the dracpkg/dracnet fuzzers: a small deterministic
//! PRNG mutates a valid config and asserts the parser + decision
//! never panic — they may accept or reject, but must not crash.

use dracpol::{Caller, Policy};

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

const GOOD_CONFIG: &str = "# comment\nreboot %wheel auth\nshutdown %wheel auth\npoweroff root allow\nbackup bob allow\n* * deny\n";

fn caller() -> Caller {
    Caller {
        name: "drac".to_string(),
        uid: 1000,
        gid: 1000,
        groups: vec!["wheel".to_string()],
    }
}

#[test]
fn fuzz_config_parse_and_decide() {
    let mut rng = Prng(0xD9AC_901);
    for _ in 0..3000 {
        let mut data = GOOD_CONFIG.as_bytes().to_vec();
        mutate(&mut rng, &mut data);
        if let Ok(policy) = Policy::parse(&String::from_utf8_lossy(&data)) {
            // A parsed policy must decide without panicking, for any
            // action string the fuzzer can produce.
            let _ = policy.decide("reboot", &caller());
            let _ = policy.decide("", &caller());
            let _ = policy.decide("a.b-c_d", &caller());
        }
    }
}

#[test]
fn fuzz_config_long_input() {
    let mut rng = Prng(0x5EED_CA11);
    // A large input must be rejected (or parsed) without panicking
    // and without unbounded work: the size cap is the guard.
    let mut data = vec![b'a'; 200_000];
    mutate(&mut rng, &mut data);
    let _ = Policy::parse(&String::from_utf8_lossy(&data));
}
