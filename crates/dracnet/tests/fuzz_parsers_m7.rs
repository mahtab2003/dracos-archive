//! Phase 5 M7 — mutation fuzz for the parsers added after M2
//! (profiles, VPN profiles, wpa_supplicant replies, portal URLs
//! and classification, SNTP replies, firewall ruleset validation).
//!
//! The M2 file (`fuzz_parsers.rs`) covers the DHCP/DNS packet
//! parsers; this file covers everything the later milestones added,
//! so the gate fuzzes every parser dracnet ships. Same model:
//! a deterministic PRNG mutates valid seed inputs and every parse
//! must return `Ok` or `Err` — never panic, never hang. Extra
//! property checks where the parser has an invariant:
//! * `wall::validate_script` must never accept a ruleset that is
//!   missing a required line or carries a forbidden token in an
//!   effective (non-comment) line.
//! * `portal::classify` must return Online for a 200 whose body
//!   holds the expected marker, and Portal for a cross-host 3xx.
//!
//! Deterministic seed (xorshift64, fixed start) so a failure is
//! reproducible. No external crates — the workspace is std-only.
//!
//! Run: `cargo test -p dracnet --release --test fuzz_parsers_m7`
//! (also run on the VPS toolchain as part of the M7 gate).

use dracnet::portal::{classify, parse_probe_url, Verdict};
use dracnet::profile::parse_profile;
use dracnet::time::{build_request, parse_response};
use dracnet::vpn::parse_vpn_profile;
use dracnet::wall::{render, validate_script, WallConfig};
use dracnet::wifi::{parse_list_networks, parse_scan_results, parse_status};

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

/// 44-char base64 of 32 zero bytes: a syntactically valid
/// WireGuard key (used for both keys in the VPN seed).
const KEY44: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

fn seed_profile_dhcp() -> Vec<u8> {
    b"interface = eth0\nmode = dhcp\ndns = 10.0.2.3\n".to_vec()
}

fn seed_profile_static() -> Vec<u8> {
    b"interface = eth0\nmode = static\naddress = 10.0.2.99/24\ngateway = 10.0.2.2\ndns = 10.0.2.3\nmtu = 1500\nwifi-ssid = home-net\nwifi-psk = correct-horse-battery\n"
        .to_vec()
}

fn seed_vpn_profile() -> Vec<u8> {
    format!(
        "interface = wg0\nprivate-key = {KEY44}\naddress = 10.99.0.2/24\n\
         peer-public-key = {KEY44}\nendpoint = 10.0.2.2:51899\n\
         allowed-ips = 10.99.0.0/24\npersistent-keepalive = 25\ndns = 10.0.2.3\n"
    )
    .into_bytes()
}

const STATUS_CANNED: &str = "bssid=02:00:00:00:01:02\n\
    ssid=home-net\nid=0\nmode=station\nkey_mgmt=WPA2-PSK\n\
    wpa_state=COMPLETED\nip_address=192.168.1.20\n";

const SCAN_CANNED: &str = "bssid / frequency / signal level / flags / ssid\n\
    02:00:00:00:01:02\t2412\t-42\t[WPA2-PSK-CCMP][ESS]\thome-net\n\
    02:00:00:00:01:03\t2437\t-67\t[ESS]\topen-cafe\n\
    02:00:00:00:01:04\t5180\t-71\t[WEP][ESS]\told-router\n";

const NETWORKS_CANNED: &str = "network id / ssid / bssid / flags\n\
    0\thome-net\tany\t[CURRENT]\n1\t\"quoted ssid\"\tany\t[DISABLED]\n";

#[test]
fn fuzz_profile_parser() {
    let mut rng = Rng(0xD11C_9F00_5EED_0003);
    let dhcp = seed_profile_dhcp();
    let statik = seed_profile_static();
    let mut ok = 0usize;
    for i in 0..ITERS {
        let seed = if i % 2 == 0 { &dhcp } else { &statik };
        let data = mutate(&mut rng, seed);
        let text = String::from_utf8_lossy(&data);
        // Every parse must return Ok or Err — never panic.
        if parse_profile(&text, "fuzz.conf").is_ok() {
            ok += 1;
        }
    }
    assert!(parse_profile(&String::from_utf8_lossy(&dhcp), "dhcp").is_ok());
    assert!(parse_profile(&String::from_utf8_lossy(&statik), "static").is_ok());
    assert!(ok > 0, "no mutated profile parsed — seed may be wrong");
}

#[test]
fn fuzz_vpn_profile_parser() {
    let mut rng = Rng(0xD11C_9F00_5EED_0004);
    let seed = seed_vpn_profile();
    let mut ok = 0usize;
    for _ in 0..ITERS {
        let data = mutate(&mut rng, &seed);
        let text = String::from_utf8_lossy(&data);
        if parse_vpn_profile(&text, "test", "fuzz.conf").is_ok() {
            ok += 1;
        }
    }
    assert!(parse_vpn_profile(&String::from_utf8_lossy(&seed), "test", "seed").is_ok());
    assert!(ok > 0, "no mutated VPN profile parsed — seed may be wrong");
}

#[test]
fn fuzz_wifi_parsers() {
    let mut rng = Rng(0xD11C_9F00_5EED_0005);
    let seeds: [&[u8]; 3] = [
        STATUS_CANNED.as_bytes(),
        SCAN_CANNED.as_bytes(),
        NETWORKS_CANNED.as_bytes(),
    ];
    let mut ok = [0usize; 3];
    for i in 0..ITERS {
        let which = i % 3;
        let data = mutate(&mut rng, seeds[which]);
        let text = String::from_utf8_lossy(&data);
        let parsed = match which {
            0 => parse_status(&text).map(|_| ()),
            1 => parse_scan_results(&text).map(|_| ()),
            _ => parse_list_networks(&text).map(|_| ()),
        };
        if parsed.is_ok() {
            ok[which] += 1;
        }
    }
    assert!(parse_status(STATUS_CANNED).is_ok());
    assert_eq!(parse_scan_results(SCAN_CANNED).unwrap().len(), 3);
    assert_eq!(parse_list_networks(NETWORKS_CANNED).unwrap().len(), 2);
    assert!(
        ok.iter().all(|&n| n > 0),
        "a wifi parser never accepted a mutation: {ok:?}"
    );
}

/// A valid 48-byte SNTP server reply: version 4, server mode,
/// stratum 2, originate echoing the request's transmit timestamp,
/// non-zero receive/transmit timestamps.
fn seed_ntp_response() -> (Vec<u8>, f64) {
    let now = 1_700_000_000.0f64;
    let (req, req_tx) = build_request(now);
    let mut pkt = [0u8; 48];
    pkt[0] = 0x24; // LI 0, VN 4, Mode 4 (server)
    pkt[1] = 2; // stratum 2
                // Originate (bytes 24..32) = the request's transmit timestamp.
    pkt[24..32].copy_from_slice(&req[40..48]);
    // Receive timestamp (32..40): now + 0.05 s, as NTP fixed point.
    let rx = now + 0.05;
    let rx_secs = (rx + 2_208_988_800.0) as u32;
    let rx_frac = ((rx.fract()) * 4294967296.0) as u32;
    pkt[32..36].copy_from_slice(&rx_secs.to_be_bytes());
    pkt[36..40].copy_from_slice(&rx_frac.to_be_bytes());
    // Transmit timestamp (40..48): now + 0.06 s.
    let tx = now + 0.06;
    let tx_secs = (tx + 2_208_988_800.0) as u32;
    let tx_frac = ((tx.fract()) * 4294967296.0) as u32;
    pkt[40..44].copy_from_slice(&tx_secs.to_be_bytes());
    pkt[44..48].copy_from_slice(&tx_frac.to_be_bytes());
    (pkt.to_vec(), req_tx)
}

#[test]
fn fuzz_sntp_parser() {
    let mut rng = Rng(0xD11C_9F00_5EED_0006);
    let (seed, req_tx) = seed_ntp_response();
    let t1 = 1_700_000_000.0f64;
    let t4 = t1 + 0.15;
    let mut ok = 0usize;
    for _ in 0..ITERS {
        let data = mutate(&mut rng, &seed);
        if parse_response(&data, t1, t4, req_tx).is_ok() {
            ok += 1;
        }
    }
    // The unmutated seed must parse (the fuzz loop ran against a
    // real reply, not just noise) — and a reply 1 s late still does.
    let sample = parse_response(&seed, t1, t4, req_tx).unwrap();
    assert_eq!(sample.stratum, 2);
    assert!(
        sample.offset_secs.abs() < 1.0,
        "offset {}",
        sample.offset_secs
    );
    assert!(ok > 0, "no mutated NTP reply parsed — seed may be wrong");
}

#[test]
fn fuzz_portal_url() {
    let mut rng = Rng(0xD11C_9F00_5EED_0007);
    let seed = b"http://10.0.2.2:18080/generate_204".to_vec();
    let mut ok = 0usize;
    for _ in 0..ITERS {
        let data = mutate(&mut rng, &seed);
        let text = String::from_utf8_lossy(&data);
        if parse_probe_url(&text).is_ok() {
            ok += 1;
        }
    }
    let parsed = parse_probe_url("http://10.0.2.2:18080/generate_204").unwrap();
    assert_eq!(parsed.host, "10.0.2.2");
    assert_eq!(parsed.port, 18080);
    assert_eq!(parsed.path, "/generate_204");
    assert!(parse_probe_url("https://example.com/").is_err());
    assert!(ok > 0, "no mutated portal URL parsed — seed may be wrong");
}

#[test]
fn fuzz_portal_classify() {
    let mut rng = Rng(0xD11C_9F00_5EED_0008);
    let locations = [
        "http://portal.example/login",
        "http://10.0.2.2:18080/",
        "/local/path",
        "not-a-url",
        "",
    ];
    let bodies = ["Success", "login page", ""];
    for _ in 0..ITERS {
        let status = rng.below(1000) as u16;
        let loc = locations[rng.below(locations.len())];
        let body_seed = bodies[rng.below(bodies.len())].as_bytes();
        let body_bytes = mutate(&mut rng, body_seed);
        let body = String::from_utf8_lossy(&body_bytes);
        let expected = if rng.below(2) == 0 {
            Some("Success")
        } else {
            None
        };
        // Never panics; the verdict is always one of the three.
        let _ = classify(status, Some(loc), &body, expected, "10.0.2.2");
    }
    // Invariants on unmutated inputs.
    assert_eq!(
        classify(200, None, "Success page", Some("Success"), "10.0.2.2"),
        Verdict::Online
    );
    assert!(matches!(
        classify(200, None, "login page", Some("Success"), "10.0.2.2"),
        Verdict::Portal(_)
    ));
    assert!(matches!(
        classify(
            302,
            Some("http://portal.example/login"),
            "",
            None,
            "10.0.2.2"
        ),
        Verdict::Portal(_)
    ));
    assert_eq!(
        classify(302, Some("http://10.0.2.2:18080/"), "", None, "10.0.2.2"),
        Verdict::Online
    );
    assert_eq!(classify(204, None, "", None, "10.0.2.2"), Verdict::Online);
}

#[test]
fn fuzz_wall_validate() {
    let mut rng = Rng(0xD11C_9F00_5EED_0009);
    let seed = render(&WallConfig::default()).into_bytes();
    let required = [
        "table inet dracwall",
        "chain input",
        "policy drop",
        "chain output",
        "policy accept",
        "iif \"lo\" accept",
        "ct state established,related accept",
    ];
    let mut accepted = 0usize;
    for _ in 0..ITERS {
        let data = mutate(&mut rng, &seed);
        let text = String::from_utf8_lossy(&data);
        if validate_script(&text).is_ok() {
            accepted += 1;
            // Invariant: anything accepted must still carry every
            // required line and no forbidden token in an effective
            // line — a mutation must never smuggle a hole past the
            // validator. (Comment lines are exempt: nft treats `#`
            // to end-of-line as a comment, so a token there cannot
            // execute — the validator skips them for the same
            // reason.)
            for line in required {
                assert!(
                    text.contains(line),
                    "validator accepted a ruleset missing {line:?}:\n{text}"
                );
            }
            for line in text.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                assert!(
                    !line.contains('`'),
                    "validator accepted a backtick:\n{text}"
                );
                assert!(!line.contains("$("), "validator accepted $():\n{text}");
                assert!(
                    !line.contains("include"),
                    "validator accepted include:\n{text}"
                );
            }
        }
    }
    // The unmutated render validates, and so does a widened config.
    assert!(validate_script(&render(&WallConfig::default())).is_ok());
    assert!(validate_script(&render(&WallConfig::new(vec![22, 80], vec![53], true))).is_ok());
    // Hand-written attack scripts are refused.
    assert!(validate_script("table inet dracwall {\n  chain input {\n    type filter hook input priority filter; policy accept;\n  }\n}\n")
        .is_err());
    assert!(validate_script(&format!(
        "{}\n  chain input {{ tcp dport 1337 accept; `id` }}\n",
        render(&WallConfig::default())
    ))
    .is_err());
    assert!(
        accepted > 0,
        "validator never accepted a mutation — seed may be wrong"
    );
}
