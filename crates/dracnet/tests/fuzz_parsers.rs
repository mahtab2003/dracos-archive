//! Phase 5 M2 — mutation fuzz for dracnet's own parsers (security review).
//!
//! The DHCP and DNS parsers are ours, so they are fuzzed: a
//! deterministic PRNG mutates valid seed inputs (byte flips,
//! truncations, extensions) and every parse must return `Ok` or
//! `Err` — never panic, never hang, never index out of bounds. A
//! panic in any iteration fails this test, which is the point.
//!
//! Deterministic seed (xorshift64, fixed start) so a failure is
//! reproducible: re-run with the same seed and the same iteration
//! panics. No external crates — the workspace is std-only.
//!
//! Run: `cargo test -p dracnet --release --test fuzz_parsers`
//! (also run on the VPS toolchain as part of the M7 gate).

use dracnet::dhcp::{build_discover, parse_lease, parse_message, DHCPOFFER};
use dracnet::dns::{build_query, encode_name, parse_response, QTYPE_A};

/// Deterministic PRNG (xorshift64*), no external deps.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn byte(&mut self) -> u8 {
        self.next() as u8
    }
}

/// One mutation pass: 1..=8 random edits (byte set / truncate / extend).
fn mutate(rng: &mut Rng, seed: &[u8]) -> Vec<u8> {
    let mut data = seed.to_vec();
    let edits = 1 + rng.below(8);
    for _ in 0..edits {
        match rng.below(3) {
            0 if !data.is_empty() => {
                let i = rng.below(data.len());
                data[i] = rng.byte();
            }
            1 if !data.is_empty() => {
                let i = rng.below(data.len() + 1);
                data.truncate(i);
            }
            _ => {
                let n = 1 + rng.below(64);
                for _ in 0..n {
                    data.push(rng.byte());
                }
            }
        }
    }
    data
}

const ITERS: usize = 3000;

/// Valid DHCP OFFER seed (yiaddr 10.0.2.15, mask /24, router +
/// server 10.0.2.2, DNS 10.0.2.3, lease 86400 s).
fn seed_offer() -> Vec<u8> {
    let mut pkt = vec![0u8; 236];
    pkt[0] = 2; // BOOTREPLY
    pkt[1] = 1;
    pkt[2] = 6;
    pkt[4..8].copy_from_slice(&0x1234_5678u32.to_be_bytes());
    pkt[16..20].copy_from_slice(&[10, 0, 2, 15]);
    pkt[20..24].copy_from_slice(&[10, 0, 2, 2]);
    pkt[28..34].copy_from_slice(&[0x52, 0x54, 0x00, 0x12, 0x34, 0x56]);
    pkt.extend_from_slice(&[99, 130, 83, 99]);
    let mut opt = |code: u8, value: &[u8]| {
        pkt.push(code);
        pkt.push(value.len() as u8);
        pkt.extend_from_slice(value);
    };
    opt(53, &[DHCPOFFER]);
    opt(54, &[10, 0, 2, 2]);
    opt(51, &86400u32.to_be_bytes());
    opt(1, &[255, 255, 255, 0]);
    opt(3, &[10, 0, 2, 2]);
    opt(6, &[10, 0, 2, 3]);
    pkt.push(255);
    pkt
}

/// Valid DNS response seed (`example.com` A → 93.184.216.34, TTL
/// 300, answer name compressed to the question).
fn seed_response() -> Vec<u8> {
    let mut pkt = Vec::new();
    pkt.extend_from_slice(&0x1234u16.to_be_bytes());
    pkt.extend_from_slice(&0x8180u16.to_be_bytes());
    pkt.extend_from_slice(&1u16.to_be_bytes());
    pkt.extend_from_slice(&1u16.to_be_bytes());
    pkt.extend_from_slice(&0u16.to_be_bytes());
    pkt.extend_from_slice(&0u16.to_be_bytes());
    pkt.extend_from_slice(&encode_name("example.com").unwrap());
    pkt.extend_from_slice(&QTYPE_A.to_be_bytes());
    pkt.extend_from_slice(&1u16.to_be_bytes());
    pkt.extend_from_slice(&[0xC0, 0x0C]);
    pkt.extend_from_slice(&QTYPE_A.to_be_bytes());
    pkt.extend_from_slice(&1u16.to_be_bytes());
    pkt.extend_from_slice(&300u32.to_be_bytes());
    pkt.extend_from_slice(&4u16.to_be_bytes());
    pkt.extend_from_slice(&[93, 184, 216, 34]);
    pkt
}

#[test]
fn fuzz_dhcp_parsers() {
    let mut rng = Rng(0xD11C_9F00_5EED_0001);
    let discover = build_discover(0x1234_5678, &[0x52, 0x54, 0x00, 0x12, 0x34, 0x56]);
    let offer = seed_offer();
    let mut ok = 0usize;
    for i in 0..ITERS {
        let seed = if i % 2 == 0 { &discover } else { &offer };
        let data = mutate(&mut rng, seed);
        // Every parse must return Ok or Err — never panic.
        if parse_message(&data).is_ok() {
            ok += 1;
        }
        let _ = parse_lease(&data, 0x1234_5678, DHCPOFFER);
    }
    // Sanity: the unmutated seeds still parse (the fuzz loop ran
    // against real packets, not just noise).
    assert!(parse_message(&discover).is_ok());
    assert!(parse_lease(&offer, 0x1234_5678, DHCPOFFER).is_ok());
    assert!(ok > 0, "no mutated DHCP input parsed — seed may be wrong");
}

#[test]
fn fuzz_dns_parsers() {
    let mut rng = Rng(0xD11C_9F00_5EED_0002);
    let query = build_query(0x1234, "example.com", QTYPE_A).unwrap();
    let response = seed_response();
    let mut ok = 0usize;
    for i in 0..ITERS {
        let seed = if i % 2 == 0 { &query } else { &response };
        let data = mutate(&mut rng, seed);
        if parse_response(&data).is_ok() {
            ok += 1;
        }
    }
    assert!(parse_response(&response).is_ok());
    assert_eq!(parse_response(&response).unwrap().len(), 1);
    assert!(ok > 0, "no mutated DNS input parsed — seed may be wrong");
}
