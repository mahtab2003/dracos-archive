//! Key file parsing for Ed25519.
//!
//! Two formats are supported, both read-only:
//! - **Public keys:** PEM `SubjectPublicKeyInfo` (`-----BEGIN PUBLIC
//!   KEY-----`), the format published in `repo/`.
//! - **Private keys:** either an unencrypted OpenSSH private key
//!   (`-----BEGIN OPENSSH PRIVATE KEY-----`, cipher `none`) or a
//!   PKCS#8 v1 private key (`-----BEGIN PRIVATE KEY-----`). The
//!   Phase 0 repo key is PKCS#8. Encrypted keys are refused —
//!   dracpkg never prompts for a passphrase, and a passphrase typed
//!   into a build tool would end up in shell history.
//!
//! The private key is returned as the 32-byte seed; it is the
//! caller's job to zero it after use (see `package::build_package`).

/// Parse a PEM SPKI public key, returning the raw 32-byte Ed25519 key.
pub fn parse_spki_pem(pem: &str) -> Result<[u8; 32], String> {
    let b64: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
    let der = base64_decode(&b64)?;
    // SPKI for Ed25519 is exactly 44 bytes:
    //   30 2a 30 05 06 03 2b 65 70 03 21 00 || 32-byte key
    if der.len() != 44 {
        return Err(format!("SPKI DER is {} bytes, expected 44", der.len()));
    }
    let prefix: [u8; 12] = [
        0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
    ];
    if der[..12] != prefix {
        return Err("SPKI is not an Ed25519 key".to_string());
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&der[12..]);
    Ok(key)
}

/// Parse an unencrypted OpenSSH private key file (PEM-armored
/// `openssh-key-v1`), returning the 32-byte Ed25519 seed.
pub fn parse_openssh_private_key(pem: &str) -> Result<[u8; 32], String> {
    let b64: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
    let raw = base64_decode(&b64)?;
    parse_openssh_private_key_bytes(&raw)
}

fn parse_openssh_private_key_bytes(raw: &[u8]) -> Result<[u8; 32], String> {
    const MAGIC: &[u8] = b"openssh-key-v1\0";
    if !raw.starts_with(MAGIC) {
        return Err("not an OpenSSH private key".to_string());
    }
    let mut cur = &raw[MAGIC.len()..];
    let cipher = read_string(&mut cur)?;
    if cipher != b"none" {
        return Err("encrypted OpenSSH keys are not supported".to_string());
    }
    let kdf = read_string(&mut cur)?;
    if kdf != b"none" {
        return Err("OpenSSH keys with a KDF are not supported".to_string());
    }
    let _kdf_opts = read_string(&mut cur)?;
    let _nkeys = read_u32(&mut cur)?;
    let pubkey = read_string(&mut cur)?;
    if !pubkey.starts_with(b"\0\0\0\x0bssh-ed25519") {
        return Err("OpenSSH key is not Ed25519".to_string());
    }
    let privblock = read_string(&mut cur)?;
    let mut p = privblock;
    let _check1 = read_u32(&mut p)?;
    let _check2 = read_u32(&mut p)?;
    let keytype = read_string(&mut p)?;
    if keytype != b"ssh-ed25519" {
        return Err("OpenSSH private key is not Ed25519".to_string());
    }
    let pub32 = read_string(&mut p)?;
    if pub32.len() != 32 {
        return Err("OpenSSH public part is not 32 bytes".to_string());
    }
    let priv64 = read_string(&mut p)?;
    if priv64.len() != 64 {
        return Err("OpenSSH private part is not 64 bytes".to_string());
    }
    // OpenSSH stores seed || public key.
    if priv64[32..] != *pub32 {
        return Err("OpenSSH key parts do not match".to_string());
    }
    let mut seed = [0u8; 32];
    seed.copy_from_slice(&priv64[..32]);
    Ok(seed)
}

fn read_u32(cur: &mut &[u8]) -> Result<u32, String> {
    if cur.len() < 4 {
        return Err("truncated OpenSSH key".to_string());
    }
    let v = u32::from_be_bytes(cur[..4].try_into().unwrap());
    *cur = &cur[4..];
    Ok(v)
}

fn read_string<'a>(cur: &mut &'a [u8]) -> Result<&'a [u8], String> {
    let len = read_u32(cur)? as usize;
    if cur.len() < len {
        return Err("truncated OpenSSH key".to_string());
    }
    let s = &cur[..len];
    *cur = &cur[len..];
    Ok(s)
}

/// Parse a PKCS#8 v1 private key file (PEM-armored `-----BEGIN
/// PRIVATE KEY-----`), returning the 32-byte Ed25519 seed.
/// This is the format the Phase 0 repo key is in, and the format
/// `openssl genpkey -algorithm ed25519` writes by default.
pub fn parse_pkcs8_private_key(pem: &str) -> Result<[u8; 32], String> {
    let b64: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
    let der = base64_decode(&b64)?;
    parse_pkcs8_private_key_der(&der)
}

fn parse_pkcs8_private_key_der(der: &[u8]) -> Result<[u8; 32], String> {
    // Minimal DER walk: SEQUENCE { INTEGER 0, SEQUENCE { OID
    // 1.3.101.112 }, OCTET STRING { OCTET STRING seed } }.
    let mut cur = der;
    let seq = read_der_tlv(&mut cur, 0x30)?;
    let mut inner = seq;
    let version = read_der_tlv(&mut inner, 0x02)?;
    if version != [0] {
        return Err("PKCS#8 version is not 0".to_string());
    }
    let alg = read_der_tlv(&mut inner, 0x30)?;
    // AlgorithmIdentifier for Ed25519: OID 1.3.101.112 (06 03 2b 65 70).
    if alg != [0x06, 0x03, 0x2b, 0x65, 0x70] {
        return Err("PKCS#8 key is not Ed25519".to_string());
    }
    let privkey = read_der_tlv(&mut inner, 0x04)?;
    let mut p = privkey;
    let seed = read_der_tlv(&mut p, 0x04)?;
    if seed.len() != 32 {
        return Err("PKCS#8 seed is not 32 bytes".to_string());
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(seed);
    Ok(out)
}

/// Read one DER TLV with the expected tag; returns the value bytes.
/// Only definite short/long forms with lengths < 2^16 are supported
/// (PKCS#8 Ed25519 keys are 48 bytes — far below that).
fn read_der_tlv<'a>(cur: &mut &'a [u8], tag: u8) -> Result<&'a [u8], String> {
    if cur.len() < 2 || cur[0] != tag {
        return Err(format!("DER: expected tag {tag:#04x}"));
    }
    let (len, hdr) = match cur[1] {
        0x80 => return Err("DER: indefinite length is not supported".to_string()),
        0x81 => {
            if cur.len() < 3 {
                return Err("DER: truncated length".to_string());
            }
            (cur[2] as usize, 3)
        }
        0x82 => {
            if cur.len() < 4 {
                return Err("DER: truncated length".to_string());
            }
            (u16::from_be_bytes([cur[2], cur[3]]) as usize, 4)
        }
        n if n < 0x80 => (n as usize, 2),
        _ => return Err("DER: unsupported length form".to_string()),
    };
    if cur.len() < hdr + len {
        return Err("DER: truncated value".to_string());
    }
    let value = &cur[hdr..hdr + len];
    *cur = &cur[hdr + len..];
    Ok(value)
}

/// Minimal base64 decoder (standard alphabet, padding allowed).
/// Rejects whitespace inside the data and non-alphabet characters.
pub fn base64_decode(s: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut acc: u32 = 0;
    let mut nbits = 0;
    for &b in s.as_bytes() {
        if b == b'=' {
            break;
        }
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err(format!("invalid base64 character {b:?}")),
        } as u32;
        acc = (acc << 6) | v;
        nbits += 6;
        if nbits >= 8 {
            nbits -= 8;
            out.push((acc >> nbits) as u8);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spki_roundtrip() {
        let pem = "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEAwy3X39oc/pf3TjZ0TJE4OHaPfmmoK1b3QM6XpSdSEZ8=\n-----END PUBLIC KEY-----\n";
        let key = parse_spki_pem(pem).unwrap();
        assert_eq!(
            crate::crypto::to_hex(&key),
            "c32dd7dfda1cfe97f74e36744c913838768f7e69a82b56f740ce97a52752119f"
        );
        assert!(
            parse_spki_pem("-----BEGIN PUBLIC KEY-----\nAAAA\n-----END PUBLIC KEY-----\n").is_err()
        );
    }

    #[test]
    fn base64_vectors() {
        assert_eq!(base64_decode("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(base64_decode("").unwrap(), b"");
        assert!(base64_decode("aGVsbG8*!").is_err());
    }

    #[test]
    fn pkcs8_parses_rfc1_seed() {
        // PKCS#8 DER for the RFC 8032 test-1 seed (public test data),
        // built the same way OpenSSL writes it.
        let mut der = hex_to_bytes("302e020100300506032b657004220420");
        der.extend_from_slice(&hex_to_bytes(
            "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
        ));
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            base64_encode(&der)
        );
        let seed = parse_pkcs8_private_key(&pem).unwrap();
        assert_eq!(
            crate::crypto::to_hex(&crate::ed25519::public_key(&seed)),
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
        );
        assert!(parse_pkcs8_private_key(
            "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n"
        )
        .is_err());
    }

    fn hex_to_bytes(s: &str) -> Vec<u8> {
        crate::crypto::from_hex(s).unwrap()
    }

    fn base64_encode(data: &[u8]) -> String {
        const ALPHABET: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in data.chunks(3) {
            let b = [
                chunk[0],
                *chunk.get(1).unwrap_or(&0),
                *chunk.get(2).unwrap_or(&0),
            ];
            let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
            out.push(ALPHABET[(n >> 18) as usize & 63] as char);
            out.push(ALPHABET[(n >> 12) as usize & 63] as char);
            out.push(if chunk.len() > 1 {
                ALPHABET[(n >> 6) as usize & 63] as char
            } else {
                '='
            });
            out.push(if chunk.len() > 2 {
                ALPHABET[n as usize & 63] as char
            } else {
                '='
            });
        }
        out
    }
}
