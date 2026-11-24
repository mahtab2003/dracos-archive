//! SHA-256 + MD5 in pure Rust, and the `sha256sum` / `md5sum` applets.
//!
//! Parity target: busybox 1.36.1 + GNU (`-c` check mode included).
//! No external crates; the algorithms are the standard ones, verified
//! against the well-known `"abc"` test vectors in the unit tests below.

use crate::{err, io_err, parse_args, read_stdin, EXIT_USAGE};
use std::fs::File;
use std::io::{self, Read, Write};

// -------------------------------------------------------------- SHA-256 ---

const SHA256_K: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

/// Streaming SHA-256.
pub struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Sha256 {
    pub fn new() -> Self {
        Sha256 {
            state: [
                0x6a09_e667,
                0xbb67_ae85,
                0x3c6e_f372,
                0xa54f_f53a,
                0x510e_527f,
                0x9b05_688c,
                0x1f83_d9ab,
                0x5be0_cd19,
            ],
            buf: [0; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let need = 64 - self.buf_len;
            let take = need.min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let (block, rest) = data.split_at(64);
            let mut b = [0u8; 64];
            b.copy_from_slice(block);
            self.compress(&b);
            data = rest;
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h) = (
            self.state[0],
            self.state[1],
            self.state[2],
            self.state[3],
            self.state[4],
            self.state[5],
            self.state[6],
            self.state[7],
        );
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }

    pub fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.update(&[0x80]);
        while self.buf_len != 56 {
            self.update(&[0]);
        }
        self.update(&bit_len.to_be_bytes());
        let mut out = [0u8; 32];
        for (i, w) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
        }
        out
    }
}

/// One-shot SHA-256 hex digest.
pub fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    to_hex(&h.finalize())
}

// ----------------------------------------------------------------- MD5 ---

const MD5_S: [u32; 64] = [
    7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9,
    14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15,
    21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
];

const MD5_K: [u32; 64] = [
    0xd76a_a478,
    0xe8c7_b756,
    0x2420_70db,
    0xc1bd_ceee,
    0xf57c_0faf,
    0x4787_c62a,
    0xa830_4613,
    0xfd46_9501,
    0x6980_98d8,
    0x8b44_f7af,
    0xffff_5bb1,
    0x895c_d7be,
    0x6b90_1122,
    0xfd98_7193,
    0xa679_438e,
    0x49b4_0821,
    0xf61e_2562,
    0xc040_b340,
    0x265e_5a51,
    0xe9b6_c7aa,
    0xd62f_105d,
    0x0244_1453,
    0xd8a1_e681,
    0xe7d3_fbc8,
    0x21e1_cde6,
    0xc337_07d6,
    0xf4d5_0d87,
    0x455a_14ed,
    0xa9e3_e905,
    0xfcef_a3f8,
    0x676f_02d9,
    0x8d2a_4c8a,
    0xfffa_3942,
    0x8771_f681,
    0x6d9d_6122,
    0xfde5_380c,
    0xa4be_ea44,
    0x4bde_cfa9,
    0xf6bb_4b60,
    0xbebf_bc70,
    0x289b_7ec6,
    0xeaa1_27fa,
    0xd4ef_3085,
    0x0488_1d05,
    0xd9d4_d039,
    0xe6db_99e5,
    0x1fa2_7cf8,
    0xc4ac_5665,
    0xf429_2244,
    0x432a_ff97,
    0xab94_23a7,
    0xfc93_a039,
    0x655b_59c3,
    0x8f0c_cc92,
    0xffef_f47d,
    0x8584_5dd1,
    0x6fa8_7e4f,
    0xfe2c_e6e0,
    0xa301_4314,
    0x4e08_11a1,
    0xf753_7e82,
    0xbd3a_f235,
    0x2ad7_d2bb,
    0xeb86_d391,
];

/// Streaming MD5.
pub struct Md5 {
    state: [u32; 4],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Md5 {
    pub fn new() -> Self {
        Md5 {
            state: [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476],
            buf: [0; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let need = 64 - self.buf_len;
            let take = need.min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let (block, rest) = data.split_at(64);
            let mut b = [0u8; 64];
            b.copy_from_slice(block);
            self.compress(&b);
            data = rest;
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut m = [0u32; 16];
        for i in 0..16 {
            m[i] = u32::from_le_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        let (mut a, mut b, mut c, mut d) =
            (self.state[0], self.state[1], self.state[2], self.state[3]);
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | ((!b) & d), i),
                1 => ((d & b) | ((!d) & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let tmp = f.wrapping_add(a).wrapping_add(MD5_K[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(tmp.rotate_left(MD5_S[i]));
        }
        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
    }

    pub fn finalize(mut self) -> [u8; 16] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.update(&[0x80]);
        while self.buf_len != 56 {
            self.update(&[0]);
        }
        self.update(&bit_len.to_le_bytes());
        let mut out = [0u8; 16];
        for (i, w) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        out
    }
}

/// One-shot MD5 hex digest.
pub fn md5_hex(data: &[u8]) -> String {
    let mut h = Md5::new();
    h.update(data);
    to_hex(&h.finalize())
}

fn to_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

// -------------------------------------------------------------- applets ---

/// Shared driver for `sha256sum` / `md5sum`.
/// `digest` computes the hex digest of a reader's bytes.
fn sum_cmd(
    prog: &str,
    argv: &[String],
    hash_len: usize,
    digest: fn(&mut dyn Read) -> io::Result<String>,
) -> i32 {
    let args = match parse_args(
        argv,
        "",
        &[
            ("check", 'c'),
            ("status", 's'),
            ("quiet", 'q'),
            ("binary", 'b'),
            ("text", 't'),
        ],
    ) {
        Ok(a) => a,
        Err(e) => {
            err(prog, &e);
            return EXIT_USAGE;
        }
    };
    let check = args.has('c');
    let status = args.has('s');
    let quiet = args.has('q');
    // `-b`/`-t` are accepted and ignored (busybox prints the same
    // two-space form either way).
    let _ = (args.has('b'), args.has('t'));

    if check {
        return sum_check(prog, &args.args, hash_len, digest, status, quiet);
    }

    let files: Vec<String> = if args.args.is_empty() {
        vec!["-".to_string()]
    } else {
        args.args.clone()
    };
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    let mut rc = 0;
    for name in &files {
        let result: io::Result<String> = if name == "-" {
            let data = read_stdin();
            data.and_then(|d| {
                let mut cur = io::Cursor::new(d);
                digest(&mut cur)
            })
        } else {
            File::open(name).and_then(|mut f| digest(&mut f))
        };
        match result {
            Ok(hex) => {
                let _ = writeln!(out, "{hex}  {name}");
            }
            Err(e) => {
                rc = io_err(prog, name, &e);
            }
        }
    }
    let _ = out.flush();
    rc
}

/// `-c` check mode: read `"<hash>  <name>"` lines, verify each file.
fn sum_check(
    prog: &str,
    files: &[String],
    hash_len: usize,
    digest: fn(&mut dyn Read) -> io::Result<String>,
    status: bool,
    quiet: bool,
) -> i32 {
    let inputs: Vec<String> = if files.is_empty() {
        vec!["-".to_string()]
    } else {
        files.to_vec()
    };
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    let mut rc = 0;
    let mut bad_format = 0u64;
    let mut checked = 0u64;
    let mut failed = 0u64;
    for input in &inputs {
        let data: io::Result<Vec<u8>> = if input == "-" {
            read_stdin()
        } else {
            std::fs::read(input)
        };
        let data = match data {
            Ok(d) => d,
            Err(e) => return io_err(prog, input, &e),
        };
        for raw in crate::split_lines(&data) {
            let line = String::from_utf8_lossy(raw);
            let line = line.strip_suffix('\n').unwrap_or(&line);
            let (want, name) = match parse_sum_line(line, hash_len) {
                Some(v) => v,
                None => {
                    bad_format += 1;
                    continue;
                }
            };
            let got: io::Result<String> = if name == "-" {
                // `-c` over stdin input naming `-` re-reads stdin,
                // which is already consumed; GNU reports it as failed.
                Err(io::Error::new(io::ErrorKind::NotFound, "No such file"))
            } else {
                File::open(&name).and_then(|mut f| digest(&mut f))
            };
            checked += 1;
            match got {
                Ok(hex) if hex == want => {
                    if !status && !quiet {
                        let _ = writeln!(out, "{name}: OK");
                    }
                }
                Ok(_) => {
                    if !status {
                        let _ = writeln!(out, "{name}: FAILED");
                    }
                    failed += 1;
                    rc = 1;
                }
                Err(_) => {
                    if !status {
                        let _ = writeln!(out, "{name}: FAILED open or read");
                    }
                    failed += 1;
                    rc = 1;
                }
            }
        }
    }
    if bad_format > 0 {
        eprintln!(
            "{prog}: WARNING: {bad_format} line{} {} improperly formatted",
            if bad_format == 1 { "" } else { "s" },
            if bad_format == 1 { "is" } else { "are" }
        );
        rc = 1;
    }
    // busybox's summary warning (GNU's is "N computed checksum(s)
    // did NOT match" with no "of M"; busybox always says "N of M").
    // Open/read failures count as failed, as busybox counts them.
    // Suppressed by --status, like the per-file lines.
    if failed > 0 && !status {
        eprintln!("{prog}: WARNING: {failed} of {checked} computed checksums did NOT match");
    }
    let _ = out.flush();
    rc
}

/// Parse a check-mode line: `<hex>  <name>` (two spaces, or a space
/// followed by `*` for binary mode, or a single space). Returns
/// (hash, name).
fn parse_sum_line(line: &str, hash_len: usize) -> Option<(String, String)> {
    let bytes = line.as_bytes();
    if bytes.len() <= hash_len || !bytes[..hash_len].iter().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let hash = line[..hash_len].to_ascii_lowercase();
    let rest = &line[hash_len..];
    let name = if let Some(n) = rest.strip_prefix("  ") {
        n
    } else if let Some(n) = rest.strip_prefix(" *") {
        n
    } else if let Some(n) = rest.strip_prefix(' ') {
        n
    } else {
        return None;
    };
    if name.is_empty() {
        return None;
    }
    Some((hash, name.to_string()))
}

pub fn sha256sum(argv: &[String]) -> i32 {
    sum_cmd("sha256sum", argv, 64, |r| {
        let mut h = Sha256::new();
        let mut buf = [0u8; 8192];
        loop {
            let n = r.read(&mut buf)?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
        }
        Ok(to_hex(&h.finalize()))
    })
}

pub fn md5sum(argv: &[String]) -> i32 {
    sum_cmd("md5sum", argv, 32, |r| {
        let mut h = Md5::new();
        let mut buf = [0u8; 8192];
        loop {
            let n = r.read(&mut buf)?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
        }
        Ok(to_hex(&h.finalize()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        // Multi-block input (56-byte boundary + streaming).
        let long = vec![b'a'; 1000];
        let mut h = Sha256::new();
        h.update(&long[..333]);
        h.update(&long[333..]);
        assert_eq!(
            to_hex(&h.finalize()),
            "41edece42d63e8d9bf515a9ba6932e1c20cbc9f5a5d134645adb5db1b9737ea3"
        );
    }

    #[test]
    fn md5_vectors() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            md5_hex(b"message digest"),
            "f96b697d7cb7938d525a2f31aaf161d0"
        );
        assert_eq!(
            md5_hex(b"abcdefghijklmnopqrstuvwxyz"),
            "c3fcd3d76192e4007dfb496cca67e13b"
        );
        assert_eq!(
            md5_hex(b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789"),
            "d174ab98d277d9f5a5611c2c9f419d9f"
        );
        let long = vec![b'a'; 1000];
        let mut h = Md5::new();
        h.update(&long[..333]);
        h.update(&long[333..]);
        assert_eq!(to_hex(&h.finalize()), "cabe45dcc9ae5b66ba86600cca6b8ba8");
    }

    #[test]
    fn sum_line_parses() {
        assert_eq!(
            parse_sum_line(
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  abc.txt",
                64
            ),
            Some((
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".to_string(),
                "abc.txt".to_string()
            ))
        );
        assert_eq!(
            parse_sum_line("900150983cd24fb0d6963f7d28e17f72 *abc.txt", 32),
            Some((
                "900150983cd24fb0d6963f7d28e17f72".to_string(),
                "abc.txt".to_string()
            ))
        );
        assert!(parse_sum_line("not a sum line", 64).is_none());
        assert!(parse_sum_line("abcd  x", 64).is_none());
    }
}
