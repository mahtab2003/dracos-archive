//! `drackey` — the dracOS keychain (Phase 7 M4).
//!
//! One vault per user, `~/.drackey/vault` (0600):
//!
//! ```text
//! magic "DRACKEY1" (8) || salt (16) || iterations u32 LE || nonce (12)
//! || ChaCha20-Poly1305 ciphertext || tag (16)
//! ```
//!
//! The 256-bit vault key is PBKDF2-HMAC-SHA256(password, salt,
//! 100,000 iterations). The header (magic + salt + iterations) plus
//! the nonce is the AEAD associated data, so the KDF parameters and
//! the nonce cannot be swapped without failing authentication. The
//! strict serialization of the entry store (see
//! [`serialize_entries`] / [`parse_entries`]).
//!
//! Unlock at login (design decision 6): the dracpam session module
//! runs `drackey unlock --login <user>` with the login password on
//! stdin; on success the derived key is written to
//! `/run/user/<uid>/drackey.key` (0600, owned by the user, tmpfs).
//! Later `drackey` commands use that session key when it decrypts
//! the vault, and fall back to prompting for the password. `lock`
//! (or the session module at logout) removes the key file.
//!
//! Known limitation, stated plainly in the design doc: the session
//! key protects the vault *at rest*; root on the running system can
//! read `/run/user/<uid>/drackey.key` — the same as any in-memory
//! key on a single-user machine. That is the design goal, not a
//! vulnerability.
//!
//! Test hooks (never set in production): `DRACKEY_ROOT` replaces
//! `/` for the passwd database, home directories and `/run/user`;
//! `DRACKEY_UID` replaces the calling uid for identity resolution.
//! Both exist so the e2e script can run against a fixture root
//! without touching the live system — the same pattern as
//! `DRAC_ACCOUNT_ROOT` (M1) and `DRACKEY_BIN` (dracpam).

pub mod crypto;

use dracaccount::sys as asys;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Vault magic (8 bytes, format version 1).
pub const VAULT_MAGIC: &[u8; 8] = b"DRACKEY1";
/// PBKDF2 iterations for the vault key.
pub const PBKDF2_ITERATIONS: u32 = 100_000;
/// PBKDF2 salt length (bytes).
pub const SALT_LEN: usize = 16;
/// ChaCha20-Poly1305 nonce length (bytes).
pub const NONCE_LEN: usize = 12;
/// AEAD tag length (bytes).
pub const TAG_LEN: usize = 16;
/// Vault header length: magic + salt + iterations.
pub const HEADER_LEN: usize = 8 + SALT_LEN + 4;
/// Minimum vault password length (matches the M2 dracpam policy).
pub const MIN_PASSWORD_LEN: usize = 8;
/// Maximum entries in one vault.
pub const MAX_ENTRIES: usize = 4096;
/// Maximum entry-name length (bytes).
pub const MAX_NAME_LEN: usize = 256;
/// Maximum entry-value length (bytes).
pub const MAX_VALUE_LEN: usize = 65536;
/// Maximum decrypted entry-store size (bytes).
pub const MAX_PLAINTEXT_LEN: usize = 1024 * 1024;
/// Maximum vault file size (bytes): header + nonce + plaintext + tag.
pub const MAX_VAULT_LEN: usize = HEADER_LEN + NONCE_LEN + MAX_PLAINTEXT_LEN + TAG_LEN;
/// Accepted KDF iteration range when *reading* a vault: wide enough
/// for future upgrades, narrow enough to bound a DoS via a crafted
/// header (an attacker who can write the vault can already deny
/// service by corrupting it; this bound only limits CPU burn).
pub const MIN_ITERATIONS: u32 = 1_000;
pub const MAX_ITERATIONS: u32 = 1_000_000;

/// One keychain entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub value: String,
}

/// A resolved user: uid, primary gid and home directory, read from
/// the passwd database under `root`.
#[derive(Clone, Debug)]
pub struct User {
    pub name: String,
    pub uid: u32,
    pub gid: u32,
    pub home: PathBuf,
}

// ------------------------------------------------------------- identity ---

/// The filesystem root the keychain operates under: `DRACKEY_ROOT`
/// in tests, `/` in production.
pub fn root() -> PathBuf {
    match std::env::var("DRACKEY_ROOT") {
        Ok(v) if !v.is_empty() => PathBuf::from(v),
        _ => PathBuf::from("/"),
    }
}

/// Resolve a user by name from the passwd database under `root`.
pub fn resolve_user(root: &Path, name: &str) -> Result<User, String> {
    let db = dracaccount::AccountDb::open(root)
        .map_err(|e| format!("cannot open account database: {e}"))?;
    let entry = db
        .find_user(name)
        .ok_or_else(|| format!("no such user '{name}'"))?;
    Ok(User {
        name: entry.name.clone(),
        uid: entry.uid,
        gid: entry.gid,
        home: PathBuf::from(&entry.home),
    })
}

/// Resolve the *calling* user: `DRACKEY_UID` in tests, the real uid
/// otherwise; the passwd entry for that uid under `root`.
pub fn resolve_self(root: &Path) -> Result<User, String> {
    let uid = match std::env::var("DRACKEY_UID") {
        Ok(v) if !v.is_empty() => v
            .parse::<u32>()
            .map_err(|_| format!("DRACKEY_UID '{v}' is not a uid"))?,
        _ => asys::ruid(),
    };
    let text = fs::read_to_string(root.join("etc/passwd"))
        .map_err(|e| format!("cannot read passwd database: {e}"))?;
    let entries = dracaccount::parse_passwd(&text)
        .map_err(|e| format!("cannot parse passwd database: {e}"))?;
    let entry = entries
        .iter()
        .find(|e| e.uid == uid)
        .ok_or_else(|| format!("no passwd entry for uid {uid}"))?;
    Ok(User {
        name: entry.name.clone(),
        uid: entry.uid,
        gid: entry.gid,
        home: PathBuf::from(&entry.home),
    })
}

/// Path of `user`'s vault: `<home>/.drackey/vault`.
pub fn vault_path(user: &User) -> PathBuf {
    user.home.join(".drackey").join("vault")
}

/// Path of `uid`'s session key: `<root>/run/user/<uid>/drackey.key`.
pub fn key_path(root: &Path, uid: u32) -> PathBuf {
    root.join("run")
        .join("user")
        .join(uid.to_string())
        .join("drackey.key")
}

// --------------------------------------------------------- entry store ---

/// Validate an entry name: 1..=256 bytes, no NUL / CR / LF (the
/// serialization is length-prefixed, so any other byte is legal —
/// names are UTF-8 strings, not paths).
pub fn validate_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("entry name must not be empty".to_string());
    }
    if name.len() > MAX_NAME_LEN {
        return Err(format!("entry name longer than {MAX_NAME_LEN} bytes"));
    }
    if name.bytes().any(|b| b == 0 || b == b'\n' || b == b'\r') {
        return Err("entry name must not contain NUL, CR or LF".to_string());
    }
    Ok(())
}

/// Validate an entry value: at most 64 KiB, no NUL (values are
/// passed on stdin lines and printed as text).
pub fn validate_value(value: &str) -> Result<(), String> {
    if value.len() > MAX_VALUE_LEN {
        return Err(format!("entry value longer than {MAX_VALUE_LEN} bytes"));
    }
    if value.bytes().any(|b| b == 0) {
        return Err("entry value must not contain NUL".to_string());
    }
    Ok(())
}

/// Serialize the entry store: `count u32 LE`, then per entry
/// `name_len u32 LE || name || value_len u32 LE || value`. Entries
/// are stored sorted by name (canonical form — the vault bytes are
/// deterministic for a given store, salt and nonce).
pub fn serialize_entries(entries: &[Entry]) -> Result<Vec<u8>, String> {
    if entries.len() > MAX_ENTRIES {
        return Err(format!("more than {MAX_ENTRIES} entries"));
    }
    let mut sorted: Vec<&Entry> = entries.iter().collect();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    let mut out = Vec::new();
    out.extend_from_slice(&(sorted.len() as u32).to_le_bytes());
    for e in sorted {
        validate_name(&e.name)?;
        validate_value(&e.value)?;
        out.extend_from_slice(&(e.name.len() as u32).to_le_bytes());
        out.extend_from_slice(e.name.as_bytes());
        out.extend_from_slice(&(e.value.len() as u32).to_le_bytes());
        out.extend_from_slice(e.value.as_bytes());
    }
    if out.len() > MAX_PLAINTEXT_LEN {
        return Err("entry store exceeds 1 MiB".to_string());
    }
    Ok(out)
}

/// Parse the entry store. Strict: exact consumption, entry count
/// and lengths bounded, no duplicate names, valid UTF-8 throughout.
/// Any deviation is an error — a truncated or tampered plaintext
/// must never yield a partial store.
pub fn parse_entries(bytes: &[u8]) -> Result<Vec<Entry>, String> {
    if bytes.len() > MAX_PLAINTEXT_LEN {
        return Err("entry store exceeds 1 MiB".to_string());
    }
    let mut cur = Cursor { b: bytes, pos: 0 };
    let count = cur.u32()? as usize;
    if count > MAX_ENTRIES {
        return Err(format!("entry count {count} exceeds {MAX_ENTRIES}"));
    }
    let mut entries = Vec::with_capacity(count);
    let mut prev_name: Option<String> = None;
    for _ in 0..count {
        let name_len = cur.u32()? as usize;
        if name_len == 0 || name_len > MAX_NAME_LEN {
            return Err(format!("bad entry-name length {name_len}"));
        }
        let name_bytes = cur.take(name_len)?;
        let name = String::from_utf8(name_bytes.to_vec())
            .map_err(|_| "entry name is not valid UTF-8".to_string())?;
        validate_name(&name)?;
        if let Some(prev) = &prev_name {
            if *prev >= name {
                return Err("entry names out of order or duplicated".to_string());
            }
        }
        prev_name = Some(name.clone());
        let value_len = cur.u32()? as usize;
        if value_len > MAX_VALUE_LEN {
            return Err(format!("bad entry-value length {value_len}"));
        }
        let value_bytes = cur.take(value_len)?;
        let value = String::from_utf8(value_bytes.to_vec())
            .map_err(|_| "entry value is not valid UTF-8".to_string())?;
        validate_value(&value)?;
        entries.push(Entry { name, value });
    }
    if cur.pos != bytes.len() {
        return Err("trailing bytes after the entry store".to_string());
    }
    Ok(entries)
}

struct Cursor<'a> {
    b: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn u32(&mut self) -> Result<u32, String> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if self.pos + n > self.b.len() {
            return Err("truncated entry store".to_string());
        }
        let s = &self.b[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
}

// ------------------------------------------------------------ vault file ---

/// Derive the vault key from a password and salt.
pub fn derive_key(password: &[u8], salt: &[u8; SALT_LEN], iterations: u32) -> [u8; 32] {
    let dk = crypto::pbkdf2_hmac_sha256(password, salt, iterations, 32);
    let mut key = [0u8; 32];
    key.copy_from_slice(&dk);
    key
}

/// Encrypt an entry store into vault bytes. Fresh salt + nonce from
/// `/dev/urandom` on every call — re-encrypting the same store
/// never produces the same file.
/// Re-encrypt a vault under an already-derived `key`, keeping the
/// vault's `salt` and choosing a fresh random nonce. The salt MUST be
/// the one the key was derived from: a fresh salt here would write a
/// header the key can never be re-derived from, bricking the vault
/// (that bug shipped in M4's first cut and was caught by the VPS
/// verify). First encryptions (init / change-password) use
/// [`encrypt_vault_with`] with a fresh salt and a key derived from it.
pub fn encrypt_vault(
    key: &[u8; 32],
    salt: &[u8; SALT_LEN],
    plaintext: &[u8],
) -> Result<Vec<u8>, String> {
    if plaintext.len() > MAX_PLAINTEXT_LEN {
        return Err("entry store exceeds 1 MiB".to_string());
    }
    let nonce =
        asys::random_bytes(NONCE_LEN).map_err(|e| format!("cannot read /dev/urandom: {e}"))?;
    let mut nonce_arr = [0u8; NONCE_LEN];
    nonce_arr.copy_from_slice(&nonce);
    Ok(encrypt_vault_with(key, plaintext, salt, &nonce_arr))
}

/// Deterministic form of [`encrypt_vault`] (fixed salt/nonce) — for
/// tests and the fuzz harness only; production always randomizes.
/// Layout: header (magic + salt + iterations) || nonce ||
/// ciphertext || tag. The AEAD associated data is header || nonce,
/// so a swapped nonce fails authentication just like swapped KDF
/// parameters do.
pub fn encrypt_vault_with(
    key: &[u8; 32],
    plaintext: &[u8],
    salt: &[u8; SALT_LEN],
    nonce: &[u8; NONCE_LEN],
) -> Vec<u8> {
    let mut header = Vec::with_capacity(HEADER_LEN);
    header.extend_from_slice(VAULT_MAGIC);
    header.extend_from_slice(salt);
    header.extend_from_slice(&PBKDF2_ITERATIONS.to_le_bytes());
    let mut aad = header.clone();
    aad.extend_from_slice(nonce);
    let mut out = header;
    out.extend_from_slice(nonce);
    out.extend_from_slice(&crypto::aead_encrypt(key, nonce, &aad, plaintext));
    out
}

/// Parse a vault file: strict header checks, then AEAD decryption
/// (the tag authenticates the ciphertext *and* the header + nonce).
/// The iteration count comes from the header and is bounded by
/// [`MIN_ITERATIONS`] / [`MAX_ITERATIONS`]; the caller derives the
/// key with the returned params.
pub struct ParsedVault {
    pub salt: [u8; SALT_LEN],
    pub iterations: u32,
    pub nonce: [u8; NONCE_LEN],
    pub ciphertext_and_tag: Vec<u8>,
}

pub fn parse_vault(bytes: &[u8]) -> Result<ParsedVault, String> {
    if bytes.len() > MAX_VAULT_LEN {
        return Err(format!("vault larger than {MAX_VAULT_LEN} bytes"));
    }
    if bytes.len() < HEADER_LEN + NONCE_LEN + TAG_LEN {
        return Err("vault too short".to_string());
    }
    if &bytes[..8] != VAULT_MAGIC {
        return Err("bad vault magic (not a drackey vault)".to_string());
    }
    let mut salt = [0u8; SALT_LEN];
    salt.copy_from_slice(&bytes[8..8 + SALT_LEN]);
    let iterations = u32::from_le_bytes(bytes[8 + SALT_LEN..HEADER_LEN].try_into().unwrap());
    if !(MIN_ITERATIONS..=MAX_ITERATIONS).contains(&iterations) {
        return Err(format!("vault iteration count {iterations} out of range"));
    }
    let mut nonce = [0u8; NONCE_LEN];
    nonce.copy_from_slice(&bytes[HEADER_LEN..HEADER_LEN + NONCE_LEN]);
    let ciphertext_and_tag = bytes[HEADER_LEN + NONCE_LEN..].to_vec();
    Ok(ParsedVault {
        salt,
        iterations,
        nonce,
        ciphertext_and_tag,
    })
}

/// Decrypt a vault file with a derived key. Returns the plaintext
/// entry store (still serialized — call [`parse_entries`] on it).
pub fn decrypt_vault(key: &[u8; 32], bytes: &[u8]) -> Result<Vec<u8>, String> {
    let v = parse_vault(bytes)?;
    let aad = &bytes[..HEADER_LEN + NONCE_LEN];
    crypto::aead_decrypt(key, &v.nonce, aad, &v.ciphertext_and_tag)
        .map_err(|_| "vault authentication failed (wrong password or tampered vault)".to_string())
}

/// Read a user's vault file. `Ok(None)` when there is no vault yet
/// (the user never ran `init`) — callers treat that as "nothing to
/// unlock", never as an error.
pub fn read_vault(user: &User) -> Result<Option<Vec<u8>>, String> {
    read_vault_at(&vault_path(user))
}

/// Path of `user`'s vault under an alternate root:
/// `<root><home>/.drackey/vault`. (`Path::join` with an absolute
/// `home` would discard `root`, so the leading `/` is stripped
/// first. With `root` = `/` this is exactly `vault_path`.)
/// Views that take a root (e.g. the settings TUI's Keychain view)
/// must use this, never `read_vault`: the unrooted read follows the
/// user's REAL home, so a test fixture's rows would report host
/// state — and as a non-root caller even reading under /root fails
/// EACCES, which `read_vault` reports as an error, not "no vault".
pub fn vault_path_under(root: &Path, user: &User) -> PathBuf {
    let home = user.home.strip_prefix("/").unwrap_or(&user.home);
    root.join(home).join(".drackey").join("vault")
}

/// Read the vault bytes at an explicit path: `Ok(None)` when the
/// file is absent, `Err` for any other read failure (permissions
/// included — callers must not mistake an unreadable vault for a
/// missing one).
pub fn read_vault_at(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::read(path) {
        Ok(bytes) => {
            if bytes.len() > MAX_VAULT_LEN {
                return Err(format!("vault larger than {MAX_VAULT_LEN} bytes"));
            }
            Ok(Some(bytes))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

/// Write vault bytes atomically: temp file in the same directory
/// (0600, created with O_EXCL), fsync, rename, fsync the directory.
/// When run as root for another user, the file and its parent
/// directory are chowned to that user afterwards.
pub fn write_vault(user: &User, bytes: &[u8]) -> Result<(), String> {
    let dir = user.home.join(".drackey");
    if !dir.exists() {
        // create_dir_all: the home itself may not exist yet in
        // tests (fixture homes live under a temp root). The mode
        // is then forced to 0700 below, so the result never
        // depends on the umask.
        fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    // Refuse to write through a symlink (never follow one on write).
    let md =
        fs::symlink_metadata(&dir).map_err(|e| format!("cannot stat {}: {e}", dir.display()))?;
    if md.file_type().is_symlink() {
        return Err(format!(
            "{} is a symlink — refusing to write",
            dir.display()
        ));
    }
    if md.permissions().mode() & 0o777 != 0o700 {
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("cannot chmod {}: {e}", dir.display()))?;
    }
    atomic_write(&vault_path(user), bytes, 0o600)?;
    if asys::euid() == 0 {
        asys::chown_path(&dir, user.uid, user.gid)
            .map_err(|e| format!("cannot chown {}: {e}", dir.display()))?;
        asys::chown_path(&vault_path(user), user.uid, user.gid)
            .map_err(|e| format!("cannot chown vault: {e}"))?;
    }
    Ok(())
}

/// Atomic file write used by the vault and the session key file:
/// temp file next to the target, exact mode from creation (never
/// umask-dependent), fsync, rename, fsync the parent directory.
fn atomic_write(path: &Path, bytes: &[u8], mode: u32) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("{} has no parent directory", path.display()))?;
    let tmp = parent.join(format!(
        ".tmp-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&tmp)
            .map_err(|e| format!("cannot create {}: {e}", tmp.display()))?;
        f.write_all(bytes)
            .map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
        f.sync_all()
            .map_err(|e| format!("cannot fsync {}: {e}", tmp.display()))?;
    }
    fs::rename(&tmp, path).map_err(|e| format!("cannot rename to {}: {e}", path.display()))?;
    asys::fsync_dir(parent).map_err(|e| format!("cannot fsync {}: {e}", parent.display()))?;
    Ok(())
}

// ----------------------------------------------------------- session key ---

/// Write a derived vault key to the session key file
/// `<root>/run/user/<uid>/drackey.key` (0600, owned by `uid`).
/// The per-user directory is created 0700 (owned by `uid`) when
/// missing. Returns `Err` when the directory cannot be created —
/// e.g. a non-root caller with no `/run/user/<uid>` yet.
pub fn write_key_file(root: &Path, user: &User, key: &[u8; 32]) -> Result<(), String> {
    let dir = root.join("run").join("user").join(user.uid.to_string());
    if !dir.exists() {
        // create_dir_all: /run/user may not exist yet under a test
        // root. The mode is forced to 0700 below.
        fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("cannot chmod {}: {e}", dir.display()))?;
        if asys::euid() == 0 {
            asys::chown_path(&dir, user.uid, user.gid)
                .map_err(|e| format!("cannot chown {}: {e}", dir.display()))?;
        }
    }
    atomic_write(&key_path(root, user.uid), key, 0o600)?;
    if asys::euid() == 0 {
        asys::chown_path(&key_path(root, user.uid), user.uid, user.gid)
            .map_err(|e| format!("cannot chown session key file: {e}"))?;
    }
    Ok(())
}

/// Read the session key file, but only when it is exactly what it
/// should be: 32 bytes, mode 0600, owned by `uid`. Anything else
/// returns `None` (the caller falls back to prompting for the
/// password) — a tampered key file must never be used, and must
/// never break the command that only wanted a key.
pub fn read_key_file(root: &Path, uid: u32) -> Option<[u8; 32]> {
    let path = key_path(root, uid);
    let md = fs::metadata(&path).ok()?;
    if md.len() != 32 || md.permissions().mode() & 0o777 != 0o600 || md.uid() != uid {
        return None;
    }
    let bytes = fs::read(&path).ok()?;
    if bytes.len() != 32 {
        return None;
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&bytes);
    Some(key)
}

/// Remove the session key file. Best effort: missing file is not an
/// error (logout after a failed unlock, or a `lock` with nothing
/// unlocked, must both succeed silently).
pub fn remove_key_file(root: &Path, uid: u32) {
    let _ = fs::remove_file(key_path(root, uid));
}

/// Zeroize a derived key in place.
pub fn zeroize_key(key: &mut [u8; 32]) {
    crypto::zeroize(key);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_key() -> [u8; 32] {
        [0x42; 32]
    }

    fn sample_entries() -> Vec<Entry> {
        vec![
            Entry {
                name: "wifi-home".to_string(),
                value: "correct horse battery staple".to_string(),
            },
            Entry {
                name: "api-token".to_string(),
                value: "tok_123".to_string(),
            },
        ]
    }

    #[test]
    fn entries_roundtrip_sorted() {
        // Input order is irrelevant: serialization sorts by name.
        let entries = sample_entries();
        let bytes = serialize_entries(&entries).unwrap();
        let back = parse_entries(&bytes).unwrap();
        let mut want = entries.clone();
        want.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(back, want);
    }

    #[test]
    fn entries_empty_and_unicode() {
        assert_eq!(
            parse_entries(&serialize_entries(&[]).unwrap()).unwrap(),
            vec![]
        );
        let entries = vec![Entry {
            name: "münchen-🔑".to_string(),
            value: "v✓".to_string(),
        }];
        assert_eq!(
            parse_entries(&serialize_entries(&entries).unwrap()).unwrap(),
            entries
        );
    }

    #[test]
    fn entries_parse_rejects() {
        let good = serialize_entries(&sample_entries()).unwrap();
        // Trailing byte.
        let mut bad = good.clone();
        bad.push(0);
        assert!(parse_entries(&bad).is_err());
        // Truncated.
        assert!(parse_entries(&good[..good.len() - 2]).is_err());
        // Duplicate name (hand-built: count 2, same name twice).
        let mut dup = Vec::new();
        dup.extend_from_slice(&2u32.to_le_bytes());
        for (n, v) in [("a", "1"), ("a", "2")] {
            dup.extend_from_slice(&(n.len() as u32).to_le_bytes());
            dup.extend_from_slice(n.as_bytes());
            dup.extend_from_slice(&(v.len() as u32).to_le_bytes());
            dup.extend_from_slice(v.as_bytes());
        }
        assert!(parse_entries(&dup).is_err());
        // Out-of-order names.
        let mut ooo = Vec::new();
        ooo.extend_from_slice(&2u32.to_le_bytes());
        for (n, v) in [("b", "1"), ("a", "2")] {
            ooo.extend_from_slice(&(n.len() as u32).to_le_bytes());
            ooo.extend_from_slice(n.as_bytes());
            ooo.extend_from_slice(&(v.len() as u32).to_le_bytes());
            ooo.extend_from_slice(v.as_bytes());
        }
        assert!(parse_entries(&ooo).is_err());
        // Declared count larger than the data.
        let mut over = Vec::new();
        over.extend_from_slice(&4097u32.to_le_bytes());
        assert!(parse_entries(&over).is_err());
        // Empty name.
        assert!(validate_name("").is_err());
        assert!(validate_name("a\nb").is_err());
        assert!(validate_name(&"x".repeat(257)).is_err());
        assert!(validate_value(&"x".repeat(65537)).is_err());
    }

    #[test]
    fn vault_roundtrip_and_tamper() {
        let key = test_key();
        let plain = serialize_entries(&sample_entries()).unwrap();
        let salt = [0x11u8; SALT_LEN];
        let nonce = [0x22u8; NONCE_LEN];
        let vault = encrypt_vault_with(&key, &plain, &salt, &nonce);
        assert_eq!(vault.len(), HEADER_LEN + NONCE_LEN + plain.len() + TAG_LEN);
        assert_eq!(&vault[..8], VAULT_MAGIC);
        let back = decrypt_vault(&key, &vault).unwrap();
        assert_eq!(back, plain);
        assert_eq!(parse_entries(&back).unwrap(), {
            let mut e = sample_entries();
            e.sort_by(|a, b| a.name.cmp(&b.name));
            e
        });
        // Wrong key.
        let mut wrong = key;
        wrong[0] ^= 1;
        assert!(decrypt_vault(&wrong, &vault).is_err());
        // Tampered salt (header is AAD): authentication fails.
        let mut bad = vault.clone();
        bad[10] ^= 1;
        assert!(decrypt_vault(&key, &bad).is_err());
        // Tampered iterations (also AAD).
        let mut bad = vault.clone();
        bad[HEADER_LEN - 1] ^= 1;
        assert!(decrypt_vault(&key, &bad).is_err());
        // Tampered nonce (also AAD).
        let mut bad = vault.clone();
        bad[HEADER_LEN + 2] ^= 1;
        assert!(decrypt_vault(&key, &bad).is_err());
        // Tampered ciphertext.
        let mut bad = vault.clone();
        bad[HEADER_LEN + NONCE_LEN + 2] ^= 1;
        assert!(decrypt_vault(&key, &bad).is_err());
        // Bad magic / short / huge iterations.
        let mut bad = vault.clone();
        bad[0] = b'X';
        assert!(parse_vault(&bad).is_err());
        assert!(parse_vault(&vault[..20]).is_err());
        let mut bad = vault.clone();
        bad[8 + SALT_LEN..HEADER_LEN].copy_from_slice(&0u32.to_le_bytes());
        assert!(parse_vault(&bad).is_err());
        // Fresh-nonce path produces a different file for the same
        // plaintext, and still decrypts (the salt stays the vault's).
        let vault2 = encrypt_vault(&key, &salt, &plain).unwrap();
        assert_ne!(vault, vault2);
        assert_eq!(decrypt_vault(&key, &vault2).unwrap(), plain);
    }

    #[test]
    fn reencrypt_keeps_vault_openable_from_password() {
        // Regression: M4's first cut re-encrypted with a fresh salt
        // while the key was derived from the old salt, bricking the
        // vault on the first `set` (caught by the VPS verify: 22
        // e2e failures). A re-encrypted vault must open from the
        // password plus the salt in its own header.
        let password = b"correct horse battery staple";
        let salt = [0x33u8; SALT_LEN];
        let key = derive_key(password, &salt, PBKDF2_ITERATIONS);
        let plain = serialize_entries(&sample_entries()).unwrap();
        let vault = encrypt_vault_with(&key, &plain, &salt, &[0x44u8; NONCE_LEN]);
        let vault2 = encrypt_vault(&key, &salt, &plain).unwrap();
        assert_ne!(vault, vault2); // fresh nonce -> different bytes
        let parsed = parse_vault(&vault2).unwrap();
        assert_eq!(parsed.salt, salt);
        let key2 = derive_key(password, &parsed.salt, parsed.iterations);
        assert_eq!(decrypt_vault(&key2, &vault2).unwrap(), plain);
    }

    #[test]
    fn derive_key_matches_pbkdf2() {
        // derive_key is PBKDF2-HMAC-SHA256 with the vault params.
        let salt = [0xabu8; SALT_LEN];
        let key = derive_key(b"password", &salt, 1);
        let expect = crypto::pbkdf2_hmac_sha256(b"password", &salt, 1, 32);
        assert_eq!(key.to_vec(), expect);
    }

    #[test]
    fn key_file_roundtrip_in_tempdir() {
        // Exercise write/read/remove with a fake root. When the test
        // process runs as root the chown paths run too and the file
        // is owned by the fixture uid; as a non-root user (the VPS
        // runs tests as uid 1001) the chown is skipped, so the
        // fixture user must be the caller itself — a key file for
        // another uid could never be read back (read_key_file
        // requires the file to be owned by its uid), exactly as in
        // production, where the login-time writer runs as root.
        let uid = if asys::euid() == 0 {
            60001
        } else {
            asys::ruid()
        };
        let root = std::env::temp_dir().join(format!("drackey-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let user = User {
            name: "drac".to_string(),
            uid,
            gid: uid,
            home: root.join("home/drac"),
        };
        let mut key = [0x77u8; 32];
        write_key_file(&root, &user, &key).unwrap();
        let path = key_path(&root, uid);
        let md = fs::metadata(&path).unwrap();
        assert_eq!(md.permissions().mode() & 0o777, 0o600);
        assert_eq!(md.uid(), uid);
        assert_eq!(read_key_file(&root, uid).unwrap(), key);
        // Wrong mode -> refused.
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read_key_file(&root, uid).is_none());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        // Wrong length -> refused.
        fs::write(&path, [0u8; 16]).unwrap();
        assert!(read_key_file(&root, uid).is_none());
        crypto::zeroize(&mut key);
        remove_key_file(&root, uid);
        assert!(!path.exists());
        remove_key_file(&root, uid); // missing file is fine
        let _ = fs::remove_dir_all(&root);
    }
}
