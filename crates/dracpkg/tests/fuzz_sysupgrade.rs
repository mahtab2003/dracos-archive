//! Mutation fuzz target for the sysupgrade marker parser
//! (Phase 6 M5, plan §11). Same shape as the other dracpkg
//! fuzzers: a small deterministic PRNG mutates a valid marker and
//! asserts the parser never panics — it may accept or reject, but
//! it must not crash — and that an accepted marker re-renders to
//! the same marker. Run on the VPS as part of the M7 gate.

use dracpkg::sysupgrade;

const GOOD_MARKER: &str = "status = \"applied\"\nsnapshot = \"/var/lib/dracpkg/snapshots/sysupgrade-1793423456\"\nboots = 2\nstarted = 1793423456\npackage appfoo 1.0.0 2.0.0\npackage newdep - 0.5.0\n";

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

#[test]
fn fuzz_marker_parser() {
    let mut rng = Prng(0x5155_6006);
    for _ in 0..3000 {
        let mut bytes = GOOD_MARKER.as_bytes().to_vec();
        mutate(&mut rng, &mut bytes);
        let text = String::from_utf8_lossy(&bytes);
        // Must not panic; accept or reject.
        let _ = sysupgrade::parse_marker(&text);
        // An accepted marker must re-render to the same marker
        // (round-trip stability).
        if let Ok(marker) = sysupgrade::parse_marker(&text) {
            let back = sysupgrade::parse_marker(&sysupgrade::render_marker(&marker));
            assert_eq!(back.unwrap(), marker);
        }
    }
}
