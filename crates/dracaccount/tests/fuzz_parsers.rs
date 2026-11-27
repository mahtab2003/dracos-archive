//! Phase 7 M7 — mutation fuzz for the account-DB parsers (security
//! review). The design doc claims these parsers are fuzzed, but no
//! fuzz test existed for `dracaccount` until the M7 gate — this file
//! closes that gap. Same shape as the dracpkg/dracdo fuzzers: a small
//! deterministic PRNG mutates valid seed inputs and asserts the
//! parser never panics — it may accept or reject, but it must not
//! crash. `hash_password`/`verify_password` are NOT fuzzed here:
//! they call glibc `crypt(3)` and need a real salt, not random bytes.
//!
//! Run: `cargo test -p dracaccount --release --test fuzz_parsers`

use dracaccount::{
    check_password_policy, constant_time_eq, is_locked, parse_group, parse_passwd, parse_shadow,
    render_group, render_passwd, render_shadow, validate_name,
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

const GOOD_PASSWD: &str = "root:x:0:0:root:/root:/bin/dracsh\ndrac:x:1000:1000:Drac User:/home/drac:/bin/dracsh\nnobody:x:65534:65534:nobody:/nonexistent:/usr/sbin/nologin\n";
const GOOD_SHADOW: &str = "root:$6$salt$hash:19000:0:99999:7:::\ndrac:!:19000:0:99999:7:::\nnobody:*:19000:0:99999:7:::\n";
const GOOD_GROUP: &str = "root:x:0:\nwheel:x:60000:drac,root\nusers:x:100:drac\n";

#[test]
fn fuzz_passwd_parser() {
    // The good seed must parse and round-trip first: a failure here
    // is a bug in the seed, not in the fuzzer.
    let entries = parse_passwd(GOOD_PASSWD).expect("good passwd seed parses");
    assert_eq!(entries.len(), 3);
    assert_eq!(render_passwd(&entries), GOOD_PASSWD);
    let mut rng = Prng(0xD9AC_0701);
    let mut oks = 0;
    for _ in 0..3000 {
        let mut data = GOOD_PASSWD.as_bytes().to_vec();
        mutate(&mut rng, &mut data);
        let text = String::from_utf8_lossy(&data);
        if parse_passwd(&text).is_ok() {
            oks += 1;
        }
    }
    println!("passwd fuzz: 3000 iters, {oks} Ok");
}

#[test]
fn fuzz_shadow_parser() {
    let entries = parse_shadow(GOOD_SHADOW).expect("good shadow seed parses");
    assert_eq!(entries.len(), 3);
    assert_eq!(render_shadow(&entries), GOOD_SHADOW);
    let mut rng = Prng(0xD9AC_0702);
    let mut oks = 0;
    for _ in 0..3000 {
        let mut data = GOOD_SHADOW.as_bytes().to_vec();
        mutate(&mut rng, &mut data);
        let text = String::from_utf8_lossy(&data);
        if parse_shadow(&text).is_ok() {
            oks += 1;
        }
    }
    println!("shadow fuzz: 3000 iters, {oks} Ok");
}

#[test]
fn fuzz_group_parser() {
    let entries = parse_group(GOOD_GROUP).expect("good group seed parses");
    assert_eq!(entries.len(), 3);
    assert_eq!(render_group(&entries), GOOD_GROUP);
    let mut rng = Prng(0xD9AC_0703);
    let mut oks = 0;
    for _ in 0..3000 {
        let mut data = GOOD_GROUP.as_bytes().to_vec();
        mutate(&mut rng, &mut data);
        let text = String::from_utf8_lossy(&data);
        if parse_group(&text).is_ok() {
            oks += 1;
        }
    }
    println!("group fuzz: 3000 iters, {oks} Ok");
}

#[test]
fn fuzz_name_and_policy() {
    // validate_name / check_password_policy / is_locked /
    // constant_time_eq are pure string functions on the same
    // attacker-controlled surface (usernames, passwords, hashes).
    assert!(validate_name("drac").is_ok());
    assert!(check_password_policy("dracos42", "drac").is_ok());
    assert!(is_locked("!"));
    assert!(constant_time_eq("abc", "abc"));
    let mut rng = Prng(0xD9AC_0704);
    for _ in 0..3000 {
        let mut data = b"dracos42".to_vec();
        mutate(&mut rng, &mut data);
        let text = String::from_utf8_lossy(&data);
        let _ = validate_name(&text);
        let _ = check_password_policy(&text, "drac");
        let _ = check_password_policy("dracos42", &text);
        let _ = is_locked(&text);
        let _ = constant_time_eq(&text, "dracos42");
    }
    println!("name/policy fuzz: 3000 iters, no panic");
}
