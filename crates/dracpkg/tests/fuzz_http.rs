//! Mutation fuzz targets for the dracpkg repo client (Phase 6,
//! M3). The HTTP response parser and the URL parser both consume
//! network-supplied bytes, so mutated inputs must never panic —
//! they may accept or reject, but they must not crash. Same shape
//! as `fuzz_parsers.rs`; run on the VPS as part of the M7 gate.

use dracpkg::client::{parse_http_response, parse_url};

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

const GOOD_RESPONSE: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 27\r\nTransfer-Encoding: chunked\r\n\r\n";

const GOOD_CHUNKED: &[u8] = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6;ext=x\r\n world\r\n0\r\nX-Trailer: y\r\n\r\n";

const GOOD_URLS: &[&str] = &[
    "https://dracos-repo.vercel.app/stable/x86_64/index.json",
    "http://127.0.0.1:8000/stable/x86_64/pool/a_0.1.0_x86_64.drac",
    "http://[::1]:8080/x",
    "file:///tmp/repo/stable/x86_64/index.json",
    "file://repo/stable",
];

#[test]
fn fuzz_http_response_parser() {
    let mut rng = Prng(0xD9AC_0605);
    let seeds: [&[u8]; 2] = [GOOD_RESPONSE, GOOD_CHUNKED];
    for _ in 0..3000 {
        let mut data = seeds[(rng.next() as usize) % seeds.len()].to_vec();
        mutate(&mut rng, &mut data);
        let _ = parse_http_response(&data);
    }
}

#[test]
fn fuzz_url_parser() {
    let mut rng = Prng(0xD9AC_0606);
    for _ in 0..3000 {
        let mut data = GOOD_URLS[(rng.next() as usize) % GOOD_URLS.len()]
            .as_bytes()
            .to_vec();
        mutate(&mut rng, &mut data);
        if let Ok(text) = std::str::from_utf8(&data) {
            let _ = parse_url(text);
        }
    }
}
