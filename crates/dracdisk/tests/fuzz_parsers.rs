//! Phase 4 M7 — mutation fuzz for dracdisk's own parsers (security review).
//!
//! The parsers are ours (MBR/GPT partition tables, LUKS2 header, JSON),
//! so they are fuzzed: a deterministic PRNG mutates valid seed inputs
//! (byte flips, truncations, extensions) and every parse must return
//! `Ok` or `Err` — never panic, never hang, never index out of bounds.
//! A panic in any iteration fails this test, which is the point.
//!
//! Deterministic seed (xorshift64, fixed start) so a failure is
//! reproducible: re-run with the same seed and the same iteration
//! panics. No external crates — the workspace is std-only.
//!
//! Run: `cargo test -p dracdisk --release --test fuzz_parsers`
//! (also run on the VPS toolchain as part of the M7 gate).

use std::io::Cursor;

use dracdisk::crc32::crc32;
use dracdisk::gpt::parse_gpt;
use dracdisk::json;
use dracdisk::luks::parse_luks2_header;
use dracdisk::mbr::parse_mbr;
use dracdisk::sha256::sha256;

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
                // random byte overwrite
                let i = rng.below(data.len());
                data[i] = rng.byte();
            }
            1 if !data.is_empty() => {
                // truncate at a random point (may empty the input)
                let i = rng.below(data.len() + 1);
                data.truncate(i);
            }
            _ => {
                // extend with 1..=64 random bytes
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

/// Valid MBR seed: one Linux partition, correct 0x55AA signature.
fn seed_mbr() -> Vec<u8> {
    let mut s = vec![0u8; 512];
    // Partition entry 0 at offset 446: bootable, type 0x83, LBA 2048..22527.
    s[446] = 0x80;
    s[450] = 0x83;
    s[454..458].copy_from_slice(&2048u32.to_le_bytes());
    s[458..462].copy_from_slice(&20480u32.to_le_bytes());
    s[510] = 0x55;
    s[511] = 0xAA;
    s
}

/// Valid GPT seed: protective MBR + header + 128 entries, CRCs correct.
/// Layout mirrors what `gpt.rs` expects (see `parse_gpt`).
fn seed_gpt() -> Vec<u8> {
    let sector = 512usize;
    // 34 sectors: LBA0 MBR, LBA1 header, LBA2..33 entries (128 x 128 B).
    let mut img = vec![0u8; 34 * sector];
    // --- protective MBR at LBA 0 ---
    img[450] = 0xEE; // type
    img[454..458].copy_from_slice(&1u32.to_le_bytes());
    img[458..462].copy_from_slice(&33u32.to_le_bytes());
    img[510] = 0x55;
    img[511] = 0xAA;
    // --- entries at LBA 2: one Linux filesystem partition ---
    let entries_off = 2 * sector;
    let e = &mut img[entries_off..entries_off + 128];
    // type GUID 0FC63DAF-8483-4772-8E79-3D69D8477DE4, mixed-endian on disk.
    e[0..4].copy_from_slice(&0x0FC6_3DAFu32.to_le_bytes());
    e[4..6].copy_from_slice(&0x8483u16.to_le_bytes());
    e[6..8].copy_from_slice(&0x4772u16.to_le_bytes());
    e[8..16].copy_from_slice(&[0x8E, 0x79, 0x3D, 0x69, 0xD8, 0x47, 0x7D, 0xE4]);
    e[32..40].copy_from_slice(&34u64.to_le_bytes()); // first LBA
    e[40..48].copy_from_slice(&2047u64.to_le_bytes()); // last LBA
                                                       // name "rootfs" as UTF-16LE at offset 56.
    for (i, c) in "rootfs".encode_utf16().enumerate() {
        e[56 + 2 * i..58 + 2 * i].copy_from_slice(&c.to_le_bytes());
    }
    let entries_crc = crc32(&img[entries_off..entries_off + 128 * 128]);
    // --- header at LBA 1 ---
    let h = &mut img[sector..2 * sector];
    h[0..8].copy_from_slice(b"EFI PART");
    h[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes()); // revision 1.0
    h[12..16].copy_from_slice(&92u32.to_le_bytes()); // header size
    h[24..32].copy_from_slice(&1u64.to_le_bytes()); // my LBA
    h[32..40].copy_from_slice(&33u64.to_le_bytes()); // alternate LBA
    h[40..48].copy_from_slice(&34u64.to_le_bytes()); // first usable
    h[48..56].copy_from_slice(&2047u64.to_le_bytes()); // last usable
    h[72..80].copy_from_slice(&2u64.to_le_bytes()); // entries LBA
    h[80..84].copy_from_slice(&128u32.to_le_bytes()); // entries count
    h[84..88].copy_from_slice(&128u32.to_le_bytes()); // entry size
    h[88..92].copy_from_slice(&entries_crc.to_le_bytes());
    let header_crc = crc32(&h[0..92]);
    h[16..20].copy_from_slice(&header_crc.to_le_bytes());
    img
}

const TEST_JSON: &str = r#"{"keyslots":{"0":{"type":"luks2","key_size":64,"priority":0,"kdf":{"type":"argon2id","time":4,"memory":32,"cpus":1,"salt":"AA=="},"af":{"type":"luks1","stripes":4000,"hash":"sha256"},"area":{"offset":"32768","size":"258048","encryption":"aes-xts-plain64","key_size":64}}},"segments":{"0":{"type":"crypt","offset":"16777216","size":"268435456","encryption":"aes-xts-plain64","sector_size":4096}},"digests":{"0":{"type":"pbkdf2","keyslots":["0"],"segments":["0"],"hash":"sha256","iterations":1000,"salt":"AA==","digest":"AA=="}},"config":{"flags":[],"requirements":[]}}"#;

/// Valid LUKS2 seed: binary header + JSON area with a correct SHA-256
/// checksum. Layout copied from `luks.rs`'s own `build_test_header`
/// (spec layout, hand-written fields).
fn seed_luks2() -> Vec<u8> {
    let hdr_size: u64 = 16384;
    let mut data = vec![0u8; hdr_size as usize];
    data[0..6].copy_from_slice(b"LUKS\xba\xbe");
    data[6..8].copy_from_slice(&2u16.to_be_bytes());
    data[8..16].copy_from_slice(&hdr_size.to_be_bytes());
    data[16..24].copy_from_slice(&1u64.to_be_bytes()); // seqid
    data[24..29].copy_from_slice(b"test1");
    data[72..78].copy_from_slice(b"sha256");
    data[104..168].copy_from_slice(&[0xABu8; 64]); // salt
    data[168..204].copy_from_slice(b"12345678-1234-1234-1234-123456789abc");
    data[208..215].copy_from_slice(b"dracos\0");
    data[256..264].copy_from_slice(&0u64.to_be_bytes()); // hdr_offset
    data[4096..4096 + TEST_JSON.len()].copy_from_slice(TEST_JSON.as_bytes());
    let digest = sha256(&data);
    data[448..480].copy_from_slice(&digest);
    data
}

#[test]
fn fuzz_mbr_never_panics() {
    let seed = seed_mbr();
    // Sanity: the seed itself parses.
    assert!(parse_mbr(&seed).is_ok());
    let mut rng = Rng(0x4D42_5200_6E65_7665);
    let mut oks = 0;
    for _ in 0..ITERS {
        let input = mutate(&mut rng, &seed);
        if parse_mbr(&input).is_ok() {
            oks += 1;
        }
    }
    println!("mbr fuzz: {ITERS} iters, {oks} Ok");
}

#[test]
fn fuzz_gpt_never_panics() {
    let seed = seed_gpt();
    // Sanity: the seed itself parses.
    let mut cur = Cursor::new(seed.clone());
    assert!(parse_gpt(&mut cur, 512).is_ok());
    let mut rng = Rng(0x4750_5400_6E65_7665);
    let mut oks = 0;
    for _ in 0..ITERS {
        let input = mutate(&mut rng, &seed);
        let mut cur = Cursor::new(input);
        if parse_gpt(&mut cur, 512).is_ok() {
            oks += 1;
        }
    }
    println!("gpt fuzz: {ITERS} iters, {oks} Ok");
}

#[test]
fn fuzz_detect_table_never_panics() {
    // Same GPT seed through the public entry point (MBR -> GPT dispatch).
    let seed = seed_gpt();
    let mut rng = Rng(0x6465_7465_6374_7461);
    let mut oks = 0;
    for _ in 0..ITERS {
        let input = mutate(&mut rng, &seed);
        let path = std::env::temp_dir().join(format!(
            "dracdisk-fuzz-{}-{}.img",
            std::process::id(),
            rng.next()
        ));
        std::fs::write(&path, &input).unwrap();
        let r = dracdisk::detect_table(&path, 512);
        let _ = std::fs::remove_file(&path);
        if r.is_ok() {
            oks += 1;
        }
    }
    println!("detect_table fuzz: {ITERS} iters, {oks} Ok");
}

#[test]
fn fuzz_luks2_never_panics() {
    let seed = seed_luks2();
    // Sanity: the seed itself parses with a verified checksum.
    let h = parse_luks2_header(&seed).unwrap();
    assert_eq!(h.csum_verified, Some(true));
    let mut rng = Rng(0x4C55_4B53_3200_6E65);
    let mut oks = 0;
    for _ in 0..ITERS {
        let input = mutate(&mut rng, &seed);
        if parse_luks2_header(&input).is_ok() {
            oks += 1;
        }
    }
    println!("luks2 fuzz: {ITERS} iters, {oks} Ok");
}

#[test]
fn fuzz_json_never_panics() {
    let seed = TEST_JSON.as_bytes();
    assert!(json::parse(TEST_JSON).is_ok());
    let mut rng = Rng(0x4A53_4F4E_00F5_5A5A);
    let mut oks = 0;
    for _ in 0..ITERS {
        let input = mutate(&mut rng, seed);
        // The parser takes &str; lossy conversion keeps the input valid
        // UTF-8 while preserving the mutated byte stream's shape.
        let s = String::from_utf8_lossy(&input);
        if json::parse(&s).is_ok() {
            oks += 1;
        }
    }
    println!("json fuzz: {ITERS} iters, {oks} Ok");
}
