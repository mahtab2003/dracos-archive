//! Mutation fuzz target for the installed-package DB parser
//! (Phase 6 M4, plan §11). Same shape as the other dracpkg
//! fuzzers: a small deterministic PRNG mutates a valid record and
//! asserts the parser never panics — it may accept or reject, but
//! it must not crash. Run on the VPS as part of the M7 gate.

use dracpkg::install;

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

const GOOD_DB: &str = "# dracpkg installed package v1\nname = \"hello-drac\"\nversion = \"0.1.0\"\narch = \"x86_64\"\ngroup = \"drac-core\"\ndepends = [\"draclog (>= 0.1.0)\"]\nprovides = [\"hello\"]\nfile 755 aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa usr/bin/hello\nlink usr/bin/hlink hello\nfile 644 bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb usr/share/doc\\ with\\ space/readme.txt\n";

#[test]
fn fuzz_db_parser() {
    let mut rng = Prng(0xD34C_DB);
    for _ in 0..3000 {
        let mut bytes = GOOD_DB.as_bytes().to_vec();
        mutate(&mut rng, &mut bytes);
        let text = String::from_utf8_lossy(&bytes);
        // Must not panic; accept or reject.
        let _ = install::parse_db(&text);
        // A parsed record must re-render to something that parses
        // to the same record (round-trip stability).
        if let Ok(pkg) = install::parse_db(&text) {
            let back = install::parse_db(&install::render_db(&pkg));
            assert_eq!(back.unwrap(), pkg);
        }
    }
}

#[test]
fn fuzz_db_escapes() {
    let mut rng = Prng(0xE5C4_9E);
    for _ in 0..3000 {
        let mut bytes = GOOD_DB.as_bytes().to_vec();
        mutate(&mut rng, &mut bytes);
        let text = String::from_utf8_lossy(&bytes);
        for line in text.lines() {
            // Must not panic on any line.
            let _ = install::split_escaped(line);
        }
    }
}
