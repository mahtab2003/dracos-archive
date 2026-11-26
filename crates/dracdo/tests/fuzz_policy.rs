//! Mutation fuzz targets for the dracdo policy parser + protocol
//! decoder (plan §11). Same shape as the dracpkg fuzzers: a small
//! deterministic PRNG mutates a valid input and asserts the parser
//! never panics — it may accept or reject, but it must not crash.

use dracdo::{decode_password, decode_request, encode_password, encode_request, Policy};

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

const GOOD_POLICY: &str =
    "# comment\n\nalice root auth /bin/systemctl *\n%wheel root auth /usr/bin/id\n\
     drac drac nopass timeout=30 /bin/echo hello\n%ops * auth * *\n";

#[test]
fn fuzz_policy_parser() {
    let mut rng = Prng(0xD0A0);
    let mut data = GOOD_POLICY.as_bytes().to_vec();
    for _ in 0..3000 {
        mutate(&mut rng, &mut data);
        let text = String::from_utf8_lossy(&data);
        // Must never panic; accept or reject are both fine.
        let _ = Policy::parse(&text);
    }
}

#[test]
fn fuzz_request_decoder() {
    let mut rng = Prng(0xD0A1);
    let argv = vec![
        "/bin/systemctl".to_string(),
        "restart".to_string(),
        "dracdod.service".to_string(),
    ];
    let good = encode_request("root", &argv);
    let mut data = good;
    for _ in 0..3000 {
        mutate(&mut rng, &mut data);
        let _ = decode_request(&data);
    }
}

#[test]
fn fuzz_password_decoder() {
    let mut rng = Prng(0xD0A2);
    let good = encode_password("correct horse battery staple");
    let mut data = good;
    for _ in 0..1000 {
        mutate(&mut rng, &mut data);
        let _ = decode_password(&data);
    }
}
