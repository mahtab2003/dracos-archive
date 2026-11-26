//! `drackey` — the dracOS keychain CLI (Phase 7 M4).
//!
//! ```text
//! drackey init                          create ~/.drackey/vault
//! drackey unlock [--login USER]         derive the vault key, write the
//!                                       session key file (password on
//!                                       stdin in --login mode)
//! drackey lock [--login USER]           remove the session key file
//! drackey set NAME                      store a secret (value on stdin)
//! drackey get NAME                      print a secret
//! drackey list                          print entry names
//! drackey delete NAME                   remove an entry
//! drackey change-password               re-encrypt under a new password
//! ```
//!
//! Secrets are never passed on argv or in the environment: the vault
//! password comes from /dev/tty (echo off) when stdin is a terminal,
//! else from one stdin line; `set` reads its value the same way. When a
//! session key file exists and decrypts the vault, commands use it
//! and never prompt — that is what `unlock --login` at login time is
//! for. Exit codes: 0 ok, 1 operational error, 2 usage error
//! (project convention).

use dracaccount::sys as asys;
use drackey::{
    crypto, decrypt_vault, derive_key, encrypt_vault, parse_entries, parse_vault, read_key_file,
    read_vault, remove_key_file, resolve_self, resolve_user, root, serialize_entries,
    validate_name, validate_value, vault_path, write_key_file, write_vault, Entry, User,
    MIN_PASSWORD_LEN, PBKDF2_ITERATIONS, SALT_LEN,
};
use std::io::BufRead;
use std::path::Path;
use std::process::ExitCode;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn usage() -> ExitCode {
    println!("drackey {VERSION} — dracOS keychain");
    println!("Usage:");
    println!("  drackey init");
    println!("  drackey unlock [--login USER]");
    println!("  drackey lock [--login USER]");
    println!("  drackey set NAME        (secret value on stdin)");
    println!("  drackey get NAME");
    println!("  drackey list");
    println!("  drackey delete NAME");
    println!("  drackey change-password");
    ExitCode::SUCCESS
}

fn err(msg: &str) -> ExitCode {
    eprintln!("drackey: {msg}");
    ExitCode::FAILURE
}

fn usage_err(msg: &str) -> ExitCode {
    eprintln!("drackey: {msg}");
    eprintln!("Run `drackey --help` for usage.");
    ExitCode::from(2)
}

/// Write one audit event, best-effort: a broken audit log is
/// reported on stderr and never changes the exit status. Only the
/// fact is recorded — never a key, a password, or an entry value.
fn audit_key(user: &User, event: &str) {
    let actor = format!("{}({})", user.name, user.uid);
    if let Err(e) = draclog::audit::record(&actor, event, &user.name, "ok", "") {
        eprintln!("drackey: warning: audit log failed: {e}");
    }
}

/// Read a secret: /dev/tty with echo off when stdin is a terminal,
/// else one line from stdin. The stdin check matters: when stdin is
/// piped but a controlling terminal exists (e.g. under screen), the
/// tty read would block forever waiting for typed input and ignore
/// the piped password — that wedged the M5 e2e `drackey init` for 8+
/// minutes. Used for passwords and for `set` values.
fn read_secret(prompt: &str) -> Option<String> {
    use std::io::IsTerminal;
    if std::io::stdin().is_terminal() {
        if let Some(s) = asys::read_password_tty(prompt) {
            return Some(s);
        }
    }
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).ok()?;
    Some(line.trim_end_matches(['\r', '\n']).to_string())
}

/// Read one line from stdin, no prompt, no tty — the `--login`
/// channel (dracpam feeds the login password this way).
fn read_stdin_line() -> Option<String> {
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).ok()?;
    Some(line.trim_end_matches(['\r', '\n']).to_string())
}

/// Obtain the vault key for `user` (plus the vault's salt, which
/// the key was derived from and which a re-encryption must keep):
/// the session key file when it decrypts the vault, else the
/// password (prompted). The vault bytes must already be loaded;
/// `None` is returned (with a message) when there is no vault at all.
fn obtain_key(
    root: &Path,
    user: &User,
    vault_bytes: &[u8],
) -> Result<([u8; 32], [u8; SALT_LEN]), String> {
    let parsed = parse_vault(vault_bytes)?;
    if let Some(key) = read_key_file(root, user.uid) {
        if decrypt_vault(&key, vault_bytes).is_ok() {
            return Ok((key, parsed.salt));
        }
        // Stale or wrong session key: fall through to the password.
        // (The file may predate a change-password, or belong to a
        // vault that was re-created.)
    }
    let mut password = read_secret("Password: ").ok_or("cannot read password")?;
    let key = derive_key(password.as_bytes(), &parsed.salt, parsed.iterations);
    asys::zeroize_string(&mut password);
    match decrypt_vault(&key, vault_bytes) {
        Ok(_) => Ok((key, parsed.salt)),
        Err(_) => {
            let mut k = key;
            crypto::zeroize(&mut k);
            Err("incorrect password".to_string())
        }
    }
}

/// Load the user's entry store with an already-derived key.
fn load_store(key: &[u8; 32], vault_bytes: &[u8]) -> Result<Vec<Entry>, String> {
    let plain = decrypt_vault(key, vault_bytes)?;
    parse_entries(&plain)
}

/// Save the entry store under `key`, keeping the vault's `salt`
/// (the key was derived from it — a fresh salt would brick the
/// vault) with a fresh nonce, and, when a session key file exists,
/// refresh it to the same key so the session stays unlocked across
/// a re-encryption.
fn save_store(
    root: &Path,
    user: &User,
    key: &[u8; 32],
    salt: &[u8; SALT_LEN],
    entries: &[Entry],
) -> Result<(), String> {
    let plain = serialize_entries(entries)?;
    let bytes = encrypt_vault(key, salt, &plain)?;
    write_vault(user, &bytes)?;
    if read_key_file(root, user.uid).is_some() {
        write_key_file(root, user, key)?;
    }
    Ok(())
}

/// `init` done properly: keep the password until the vault is
/// written, because the salt is chosen at write time.
fn cmd_init(user: &User) -> ExitCode {
    if vault_path(user).exists() {
        return err("vault already exists — use change-password");
    }
    let mut p1 = match read_secret("New vault password: ") {
        Some(p) => p,
        None => return err("cannot read password"),
    };
    let mut p2 = match read_secret("Repeat vault password: ") {
        Some(p) => p,
        None => {
            asys::zeroize_string(&mut p1);
            return err("cannot read password");
        }
    };
    if p1 != p2 {
        asys::zeroize_string(&mut p1);
        asys::zeroize_string(&mut p2);
        return err("passwords do not match");
    }
    if p1.len() < MIN_PASSWORD_LEN {
        asys::zeroize_string(&mut p1);
        asys::zeroize_string(&mut p2);
        return err(&format!(
            "password must be at least {MIN_PASSWORD_LEN} characters"
        ));
    }
    let plain = match serialize_entries(&[]) {
        Ok(p) => p,
        Err(e) => {
            asys::zeroize_string(&mut p1);
            asys::zeroize_string(&mut p2);
            return err(&e);
        }
    };
    // Fresh salt, key derived under it, vault written, key zeroized.
    let salt = match asys::random_bytes(16) {
        Ok(s) => s,
        Err(e) => {
            asys::zeroize_string(&mut p1);
            asys::zeroize_string(&mut p2);
            return err(&format!("cannot read /dev/urandom: {e}"));
        }
    };
    let mut salt_arr = [0u8; 16];
    salt_arr.copy_from_slice(&salt);
    let mut key = derive_key(p1.as_bytes(), &salt_arr, PBKDF2_ITERATIONS);
    asys::zeroize_string(&mut p1);
    asys::zeroize_string(&mut p2);
    let nonce = match asys::random_bytes(12) {
        Ok(n) => n,
        Err(e) => {
            crypto::zeroize(&mut key);
            return err(&format!("cannot read /dev/urandom: {e}"));
        }
    };
    let mut nonce_arr = [0u8; 12];
    nonce_arr.copy_from_slice(&nonce);
    let bytes = drackey::encrypt_vault_with(&key, &plain, &salt_arr, &nonce_arr);
    crypto::zeroize(&mut key);
    match write_vault(user, &bytes) {
        Ok(()) => {
            println!("vault created at {}", vault_path(user).display());
            ExitCode::SUCCESS
        }
        Err(e) => err(&e),
    }
}

fn cmd_unlock(root: &Path, user: &User, login: bool) -> ExitCode {
    let vault_bytes = match read_vault(user) {
        Ok(Some(b)) => b,
        Ok(None) => {
            // No vault: in --login mode this is a silent no-op (the
            // user never ran `init`); interactively it is an error.
            if login {
                return ExitCode::SUCCESS;
            }
            return err("no vault — run drackey init first");
        }
        Err(e) => return err(&e),
    };
    let parsed = match parse_vault(&vault_bytes) {
        Ok(p) => p,
        Err(e) => return err(&e),
    };
    let mut password = if login {
        match read_stdin_line() {
            Some(p) => p,
            None => return err("cannot read password from stdin"),
        }
    } else {
        match read_secret("Password: ") {
            Some(p) => p,
            None => return err("cannot read password"),
        }
    };
    let mut key = derive_key(password.as_bytes(), &parsed.salt, parsed.iterations);
    asys::zeroize_string(&mut password);
    match decrypt_vault(&key, &vault_bytes) {
        Ok(_) => {}
        Err(_) => {
            crypto::zeroize(&mut key);
            return err("incorrect password");
        }
    }
    let rc = match write_key_file(root, user, &key) {
        Ok(()) => {
            if !login {
                println!("unlocked");
            }
            audit_key(user, "drackey.unlock");
            ExitCode::SUCCESS
        }
        Err(e) => err(&e),
    };
    crypto::zeroize(&mut key);
    rc
}

fn cmd_lock(root: &Path, user: &User) -> ExitCode {
    remove_key_file(root, user.uid);
    audit_key(user, "drackey.lock");
    ExitCode::SUCCESS
}

fn cmd_set(root: &Path, user: &User, name: &str) -> ExitCode {
    if let Err(e) = validate_name(name) {
        return err(&e);
    }
    let vault_bytes = match read_vault(user) {
        Ok(Some(b)) => b,
        Ok(None) => return err("no vault — run drackey init first"),
        Err(e) => return err(&e),
    };
    let (mut key, salt) = match obtain_key(root, user, &vault_bytes) {
        Ok((k, s)) => (k, s),
        Err(e) => return err(&e),
    };
    let mut entries = match load_store(&key, &vault_bytes) {
        Ok(e) => e,
        Err(e) => {
            crypto::zeroize(&mut key);
            return err(&e);
        }
    };
    let mut value = match read_secret("Value: ") {
        Some(v) => v,
        None => {
            crypto::zeroize(&mut key);
            return err("cannot read value");
        }
    };
    if let Err(e) = validate_value(&value) {
        asys::zeroize_string(&mut value);
        crypto::zeroize(&mut key);
        return err(&e);
    }
    match entries.iter_mut().find(|e| e.name == name) {
        Some(e) => e.value = value.clone(),
        None => entries.push(Entry {
            name: name.to_string(),
            value: value.clone(),
        }),
    }
    asys::zeroize_string(&mut value);
    let rc = match save_store(root, user, &key, &salt, &entries) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => err(&e),
    };
    crypto::zeroize(&mut key);
    rc
}

fn cmd_get(root: &Path, user: &User, name: &str) -> ExitCode {
    let vault_bytes = match read_vault(user) {
        Ok(Some(b)) => b,
        Ok(None) => return err("no vault — run drackey init first"),
        Err(e) => return err(&e),
    };
    let (mut key, _salt) = match obtain_key(root, user, &vault_bytes) {
        Ok((k, s)) => (k, s),
        Err(e) => return err(&e),
    };
    let entries = match load_store(&key, &vault_bytes) {
        Ok(e) => e,
        Err(e) => {
            crypto::zeroize(&mut key);
            return err(&e);
        }
    };
    crypto::zeroize(&mut key);
    match entries.iter().find(|e| e.name == name) {
        Some(e) => {
            println!("{}", e.value);
            ExitCode::SUCCESS
        }
        None => err(&format!("no entry '{name}'")),
    }
}

fn cmd_list(root: &Path, user: &User) -> ExitCode {
    let vault_bytes = match read_vault(user) {
        Ok(Some(b)) => b,
        Ok(None) => return err("no vault — run drackey init first"),
        Err(e) => return err(&e),
    };
    let (mut key, _salt) = match obtain_key(root, user, &vault_bytes) {
        Ok((k, s)) => (k, s),
        Err(e) => return err(&e),
    };
    let entries = match load_store(&key, &vault_bytes) {
        Ok(e) => e,
        Err(e) => {
            crypto::zeroize(&mut key);
            return err(&e);
        }
    };
    crypto::zeroize(&mut key);
    for e in entries {
        println!("{}", e.name);
    }
    ExitCode::SUCCESS
}

fn cmd_delete(root: &Path, user: &User, name: &str) -> ExitCode {
    let vault_bytes = match read_vault(user) {
        Ok(Some(b)) => b,
        Ok(None) => return err("no vault — run drackey init first"),
        Err(e) => return err(&e),
    };
    let (mut key, salt) = match obtain_key(root, user, &vault_bytes) {
        Ok((k, s)) => (k, s),
        Err(e) => return err(&e),
    };
    let mut entries = match load_store(&key, &vault_bytes) {
        Ok(e) => e,
        Err(e) => {
            crypto::zeroize(&mut key);
            return err(&e);
        }
    };
    let before = entries.len();
    entries.retain(|e| e.name != name);
    if entries.len() == before {
        crypto::zeroize(&mut key);
        return err(&format!("no entry '{name}'"));
    }
    let rc = match save_store(root, user, &key, &salt, &entries) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => err(&e),
    };
    crypto::zeroize(&mut key);
    rc
}

fn cmd_change_password(root: &Path, user: &User) -> ExitCode {
    let vault_bytes = match read_vault(user) {
        Ok(Some(b)) => b,
        Ok(None) => return err("no vault — run drackey init first"),
        Err(e) => return err(&e),
    };
    let (mut old_key, _salt) = match obtain_key(root, user, &vault_bytes) {
        Ok((k, s)) => (k, s),
        Err(e) => return err(&e),
    };
    let entries = match load_store(&old_key, &vault_bytes) {
        Ok(e) => e,
        Err(e) => {
            crypto::zeroize(&mut old_key);
            return err(&e);
        }
    };
    crypto::zeroize(&mut old_key);
    let mut p1 = match read_secret("New vault password: ") {
        Some(p) => p,
        None => return err("cannot read password"),
    };
    let mut p2 = match read_secret("Repeat vault password: ") {
        Some(p) => p,
        None => {
            asys::zeroize_string(&mut p1);
            return err("cannot read password");
        }
    };
    if p1 != p2 {
        asys::zeroize_string(&mut p1);
        asys::zeroize_string(&mut p2);
        return err("passwords do not match");
    }
    if p1.len() < MIN_PASSWORD_LEN {
        asys::zeroize_string(&mut p1);
        asys::zeroize_string(&mut p2);
        return err(&format!(
            "password must be at least {MIN_PASSWORD_LEN} characters"
        ));
    }
    let salt = match asys::random_bytes(16) {
        Ok(s) => s,
        Err(e) => {
            asys::zeroize_string(&mut p1);
            asys::zeroize_string(&mut p2);
            return err(&format!("cannot read /dev/urandom: {e}"));
        }
    };
    let mut salt_arr = [0u8; 16];
    salt_arr.copy_from_slice(&salt);
    let mut new_key = derive_key(p1.as_bytes(), &salt_arr, PBKDF2_ITERATIONS);
    asys::zeroize_string(&mut p1);
    asys::zeroize_string(&mut p2);
    let nonce = match asys::random_bytes(12) {
        Ok(n) => n,
        Err(e) => {
            crypto::zeroize(&mut new_key);
            return err(&format!("cannot read /dev/urandom: {e}"));
        }
    };
    let mut nonce_arr = [0u8; 12];
    nonce_arr.copy_from_slice(&nonce);
    let plain = match serialize_entries(&entries) {
        Ok(p) => p,
        Err(e) => {
            crypto::zeroize(&mut new_key);
            return err(&e);
        }
    };
    let bytes = drackey::encrypt_vault_with(&new_key, &plain, &salt_arr, &nonce_arr);
    let rc = match write_vault(user, &bytes) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => err(&e),
    };
    // Refresh the session key so the session stays unlocked under
    // the new password (only when a session was unlocked).
    if rc == ExitCode::SUCCESS && read_key_file(root, user.uid).is_some() {
        if let Err(e) = write_key_file(root, user, &new_key) {
            crypto::zeroize(&mut new_key);
            return err(&e);
        }
    }
    if rc == ExitCode::SUCCESS {
        audit_key(user, "drackey.change-password");
    }
    crypto::zeroize(&mut new_key);
    rc
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None | Some("--help") | Some("-h") => return usage(),
        Some("--version") | Some("-V") => {
            println!("drackey {VERSION}");
            return ExitCode::SUCCESS;
        }
        _ => {}
    }
    let root = root();
    let cmd = args[0].as_str();
    // --login USER applies to unlock/lock: the target user is named
    // explicitly (dracpam runs as root and names the login user).
    // All other commands act as the calling user.
    let parse_login = |args: &[String]| -> Result<(bool, Option<String>), ExitCode> {
        let mut login = false;
        let mut user: Option<String> = None;
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--login" => {
                    login = true;
                    i += 1;
                    if i >= args.len() {
                        return Err(usage_err("--login needs a username"));
                    }
                    user = Some(args[i].clone());
                }
                other => return Err(usage_err(&format!("unexpected argument '{other}'"))),
            }
            i += 1;
        }
        if login && user.is_none() {
            return Err(usage_err("--login needs a username"));
        }
        Ok((login, user))
    };
    match cmd {
        "init" => {
            if args.len() != 1 {
                return usage_err("init takes no arguments");
            }
            let user = match resolve_self(&root) {
                Ok(u) => u,
                Err(e) => return err(&e),
            };
            cmd_init(&user)
        }
        "unlock" | "lock" => {
            let (login, name) = match parse_login(&args) {
                Ok(v) => v,
                Err(e) => return e,
            };
            let user = match name {
                Some(n) => match resolve_user(&root, &n) {
                    Ok(u) => u,
                    Err(e) => return err(&e),
                },
                None => match resolve_self(&root) {
                    Ok(u) => u,
                    Err(e) => return err(&e),
                },
            };
            if cmd == "unlock" {
                cmd_unlock(&root, &user, login)
            } else {
                cmd_lock(&root, &user)
            }
        }
        "set" | "get" | "delete" => {
            if args.len() != 2 {
                return usage_err(&format!("{cmd} needs exactly one entry name"));
            }
            let user = match resolve_self(&root) {
                Ok(u) => u,
                Err(e) => return err(&e),
            };
            match cmd {
                "set" => cmd_set(&root, &user, &args[1]),
                "get" => cmd_get(&root, &user, &args[1]),
                _ => cmd_delete(&root, &user, &args[1]),
            }
        }
        "list" => {
            if args.len() != 1 {
                return usage_err("list takes no arguments");
            }
            let user = match resolve_self(&root) {
                Ok(u) => u,
                Err(e) => return err(&e),
            };
            cmd_list(&root, &user)
        }
        "change-password" => {
            if args.len() != 1 {
                return usage_err("change-password takes no arguments");
            }
            let user = match resolve_self(&root) {
                Ok(u) => u,
                Err(e) => return err(&e),
            };
            cmd_change_password(&root, &user)
        }
        other => usage_err(&format!("unknown command '{other}'")),
    }
}
