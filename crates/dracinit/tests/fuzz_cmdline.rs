//! Phase 9 M3 — mutation fuzz for dracinit's command-line and
//! cryptdevice parsers (security review).
//!
//! The kernel command line is attacker-influenced input on a
//! multi-boot machine (anyone who can edit the bootloader entry
//! controls it), so both parsers are fuzzed: a deterministic
//! PRNG mutates valid seed inputs and every parse must return
//! `Ok` or `Err` — never panic, never hang.
//!
//! Deterministic seed (xorshift64, fixed start) so a failure
//! is reproducible. No external crates — the workspace is
//! std-only.
//!
//! Run: `cargo test -p dracinit --release --test fuzz_cmdline`

use dracinit::cmdline::parse_cmdline;
use dracinit::early::parse_cryptdevice;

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

/// One mutation pass: 1..=8 random edits (byte set / truncate
/// / extend).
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
                let i = rng.below(data.len() + 1);
                data.insert(i, rng.byte());
            }
        }
    }
    data
}

#[test]
fn fuzz_cmdline_never_panics() {
    let seeds: &[&[u8]] = &[
        b"root=/dev/vda2 ro dracos.target=multi-user.target dracos.log=debug",
        b"root=UUID=1111-2222 ro dracos.root=UUID=abcd-efgh",
        b"root=/dev/mapper/dracos-root cryptdevice=UUID=abcd:dracos-root rw",
        b"single quiet console=ttyS0,115200",
        b"",
        b"dracos.rescue=1 dracos.log=bogus",
    ];
    let mut rng = Rng(0x5c2e_81b4_3a07_d916);
    for _ in 0..2000 {
        let seed = seeds[rng.below(seeds.len())];
        let data = mutate(&mut rng, seed);
        let text = String::from_utf8_lossy(&data);
        let opts = parse_cmdline(&text);
        // The parsed values feed early boot; reading them must
        // not panic either.
        let _ = opts.root.as_deref().unwrap_or("");
        let _ = opts.crypt_root.as_deref().unwrap_or("");
        let _ = opts.target.as_str();
    }
}

#[test]
fn fuzz_cryptdevice_never_panics() {
    let seeds: &[&[u8]] = &[
        b"UUID=abcd-1234",
        b"UUID=abcd-1234:cryptroot",
        b"/dev/vda3",
        b"/dev/nvme0n1p2:root",
        b"",
        b"UUID=",
        b":",
    ];
    let mut rng = Rng(0x1d7f_4a92_c805_6e3b);
    for _ in 0..2000 {
        let seed = seeds[rng.below(seeds.len())];
        let data = mutate(&mut rng, seed);
        let text = String::from_utf8_lossy(&data);
        let _ = parse_cryptdevice(text.trim());
    }
}
