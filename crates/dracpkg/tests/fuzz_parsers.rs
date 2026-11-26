//! Mutation fuzz targets for the dracpkg parsers (plan §11).
//! Same shape as the dracnet fuzzers: a small deterministic PRNG
//! mutates a valid input and asserts the parser never panics — it
//! may accept or reject, but it must not crash. Run on the VPS as
//! part of the M7 gate; also runnable locally with `cargo test`.

use dracpkg::groups;
use dracpkg::manifest;
use dracpkg::repo;
use dracpkg::tar;
use dracpkg::version::{Constraint, Version};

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
            // Truncation may have emptied the input; refill one byte
            // so later operations stay defined.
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

const GOOD_MANIFEST: &str = "name = \"hello-drac\"\nversion = \"0.1.0\"\narch = \"x86_64\"\ndescription = \"Phase 0 repo-spike dummy package\"\nlicense = \"GPL-3.0-or-later\"\ndepends = [\"draclog (>= 0.1.0)\"]\nprovides = [\"hello\"]\ngroup = \"drac-core\"\npayload_sha256 = \"7ff855fb0b5c087018fed3acd2c7eed5345b47f4cbce42973c8db9d9f900e33d\"\npayload_size = 352\n";

fn good_tar() -> Vec<u8> {
    let entries = vec![
        tar::Entry {
            path: "manifest.toml".to_string(),
            kind: tar::EntryKind::File,
            mode: 0o644,
            size: 5,
            data: b"hello".to_vec(),
        },
        tar::Entry {
            path: "usr/share/x".to_string(),
            kind: tar::EntryKind::File,
            mode: 0o755,
            size: 3,
            data: b"bin".to_vec(),
        },
    ];
    tar::write_tar(&entries).unwrap()
}

#[test]
fn fuzz_manifest_parser() {
    let mut rng = Prng(0xD9AC_0601);
    for _ in 0..2000 {
        let mut data = GOOD_MANIFEST.as_bytes().to_vec();
        mutate(&mut rng, &mut data);
        if let Ok(text) = std::str::from_utf8(&data) {
            let _ = manifest::parse_manifest(text, None);
        }
    }
}

#[test]
fn fuzz_tar_reader() {
    let mut rng = Prng(0xD9AC_0602);
    for _ in 0..2000 {
        let mut data = good_tar();
        mutate(&mut rng, &mut data);
        let _ = tar::read_tar(&data);
    }
}

#[test]
fn fuzz_version_and_constraints() {
    let mut rng = Prng(0xD9AC_0603);
    let seeds = [
        "0.1.0",
        "1.2.3",
        "10.20.30",
        "dracnet (>= 0.1.0)",
        "foo",
        "x (= 1.0.0)",
    ];
    for _ in 0..2000 {
        let mut data = seeds[(rng.next() as usize) % seeds.len()]
            .as_bytes()
            .to_vec();
        mutate(&mut rng, &mut data);
        if let Ok(text) = std::str::from_utf8(&data) {
            let _ = Version::parse(text);
            let _ = Constraint::parse(text);
        }
    }
}

const GOOD_INDEX: &str = "{\n  \"repo\": \"dracos\",\n  \"channel\": \"stable\",\n  \"arch\": \"x86_64\",\n  \"generated\": \"2026-11-24\",\n  \"packages\": [\n    {\n      \"name\": \"hello-drac\",\n      \"version\": \"0.1.0\",\n      \"arch\": \"x86_64\",\n      \"file\": \"pool/hello-drac_0.1.0_x86_64.drac\",\n      \"sha256\": \"7ff855fb0b5c087018fed3acd2c7eed5345b47f4cbce42973c8db9d9f900e33d\",\n      \"size\": 352\n    }\n  ]\n}\n";

#[test]
fn fuzz_index_json() {
    // The index comes from the network, so its parser is attack
    // surface: mutated inputs must never panic, only accept/reject.
    let mut rng = Prng(0xD9AC_0604);
    for _ in 0..3000 {
        let mut data = GOOD_INDEX.as_bytes().to_vec();
        mutate(&mut rng, &mut data);
        if let Ok(text) = std::str::from_utf8(&data) {
            let _ = repo::parse_json(text);
            let _ = repo::parse_index(text);
        }
    }
}

const GOOD_GROUPS: &str = "[drac-gui]\npackages = [\"hello-drac\"]\n\n[drac-tui]\npackages = [\"draclog\", \"hello-drac\"]\n";

#[test]
fn fuzz_groups_toml() {
    // groups.toml comes from the network with the index, so its
    // parser is attack surface too: mutated inputs must never
    // panic, only accept/reject.
    let mut rng = Prng(0xD9AC_0605);
    for _ in 0..3000 {
        let mut data = GOOD_GROUPS.as_bytes().to_vec();
        mutate(&mut rng, &mut data);
        if let Ok(text) = std::str::from_utf8(&data) {
            let _ = groups::parse_groups(text);
        }
    }
}
