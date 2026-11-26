#!/usr/bin/env python3
"""dracOS Phase 6 M7 — craft adversarial .drac packages for the gate.

Builds, from scratch (stdlib tarfile + the zstd CLI), packages that
must be REFUSED by `dracpkg verify` / `install`, each failing at a
different layer so a pass proves the check it is meant to test:

  bad-corrupt    a fully valid signed package with one byte flipped
                 in the zstd stream (framing/checksum layer).
  bad-unsigned   manifest + payload, no manifest.toml.sig entry
                 (signature layer: verify requires the sig entry).
  bad-traversal  payload entry `../evil` — SIGNED with the repo key
                 via openssl, so the refusal is provably the tar
                 path rule, not the signature (tar layer).
  bad-setuid     payload file mode 4755, likewise signed (tar
                 layer: setuid/setgid bits are rejected at read).

Every manifest carries a correct payload_sha256 / payload_size over
its payload entries (same digest as `dracpkg::package::
payload_digest`), so a crafted package cannot slip past on a
digest shortcut — the only thing wrong with it is the flaw named
in its filename. Filenames follow the manifest-identity rule
(`{name}_{version}_{arch}.drac`).

The traversal/setuid packages are signed with `openssl pkeyutl
-sign -rawin` (Ed25519) because `dracpkg sign` re-reads the tar
and would refuse them itself — the signature is over the exact
manifest bytes in the tar.

Usage:
  mk-bad-pkgs.py --key KEY.pem --out DIR
Requires: zstd CLI, openssl (Ed25519). Writes the four .drac
files into DIR (created if needed).
"""
import argparse
import hashlib
import io
import os
import subprocess
import sys
import tarfile
import tempfile

ARCH = "x86_64"
VERSION = "1.0.0"


def payload_digest(entries):
    """Mirror dracpkg::package::payload_digest (entries after the
    manifest + sig): sha256 over path NUL octal-mode NUL kind NUL
    size-be64 NUL data NUL per entry; size = file bytes total."""
    h = hashlib.sha256()
    total = 0
    for e in entries:
        path, mode, kind, data = e
        h.update(path.encode())
        h.update(b"\0")
        h.update(format(mode, "o").encode())
        h.update(b"\0")
        h.update(kind.encode())
        h.update(b"\0")
        h.update(len(data).to_bytes(8, "big"))
        h.update(b"\0")
        h.update(data)
        h.update(b"\0")
        if kind == "f":
            total += len(data)
    return h.hexdigest(), total


def manifest_text(name, digest, size):
    return (
        f'name = "{name}"\n'
        f'version = "{VERSION}"\n'
        f'arch = "{ARCH}"\n'
        f'description = "M7 adversarial fixture: {name}"\n'
        f'license = "GPL-3.0-or-later"\n'
        f'payload_sha256 = "{digest}"\n'
        f'payload_size = {size}\n'
    )


def build_tar(manifest, sig, payload):
    """payload: list of (path, mode, kind, data). kind 'f' file,
    'd' dir (data b''), 'l' symlink (data = target bytes)."""
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w", format=tarfile.USTAR_FORMAT) as tf:
        for path, data, mode in (("manifest.toml", manifest, 0o644),):
            info = tarfile.TarInfo(path)
            info.size = len(data)
            info.mode = mode
            info.mtime = 0
            tf.addfile(info, io.BytesIO(data))
        if sig is not None:
            info = tarfile.TarInfo("manifest.toml.sig")
            info.size = len(sig)
            info.mode = 0o644
            info.mtime = 0
            tf.addfile(info, io.BytesIO(sig))
        for path, mode, kind, data in payload:
            info = tarfile.TarInfo(path)
            info.mode = mode
            info.mtime = 0
            if kind == "d":
                info.type = tarfile.DIRTYPE
                info.size = 0
                tf.addfile(info)
            elif kind == "l":
                info.type = tarfile.SYMTYPE
                info.linkname = data.decode()
                info.size = 0
                tf.addfile(info)
            else:
                info.type = tarfile.REGTYPE
                info.size = len(data)
                tf.addfile(info, io.BytesIO(data))
    return buf.getvalue()


def zstd_compress(data, level=3):
    r = subprocess.run(["zstd", f"-{level}", "-q", "-c"],
                       input=data, capture_output=True)
    if r.returncode != 0:
        raise RuntimeError(f"zstd failed: {r.stderr.decode(errors='replace')}")
    return r.stdout


def openssl_sign(key_path, data):
    # NOTE: `openssl pkeyutl -rawin -in /dev/stdin` fails on OpenSSL 3.0.2:
    # pkeyutl sizes the input via fstat, a pipe reports st_size 0, and it
    # aborts with "Could not allocate 0 bytes for oneshot sign/verify
    # buffer" (verified on the VPS: pipe fails, regular file signs 64
    # bytes). Sign via a real temp file instead.
    with tempfile.NamedTemporaryFile(delete=False) as tf:
        tf.write(data)
        tmp = tf.name
    try:
        r = subprocess.run(
            ["openssl", "pkeyutl", "-sign", "-inkey", key_path,
             "-rawin", "-in", tmp],
            capture_output=True)
    finally:
        os.unlink(tmp)
    if r.returncode != 0 or len(r.stdout) != 64:
        raise RuntimeError(
            f"openssl sign failed (rc={r.returncode}): "
            f"{r.stderr.decode(errors='replace')}")
    return r.stdout


def write(out_dir, name, compressed):
    path = os.path.join(out_dir, f"{name}_{VERSION}_{ARCH}.drac")
    with open(path, "wb") as f:
        f.write(compressed)
    print(f"wrote {path} ({len(compressed)} bytes)")
    return path


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--key", required=True, help="repo signing key (PKCS#8 PEM)")
    ap.add_argument("--out", required=True, help="output directory")
    args = ap.parse_args()
    os.makedirs(args.out, exist_ok=True)

    # --- bad-corrupt: valid signed package, then one flipped byte ---
    payload = [("usr/bin/bad-corrupt", 0o755, "f", b"bad-corrupt 1.0.0\n")]
    digest, size = payload_digest(payload)
    manifest = manifest_text("bad-corrupt", digest, size).encode()
    sig = openssl_sign(args.key, manifest)
    good = zstd_compress(build_tar(manifest, sig, payload))
    bad = bytearray(good)
    bad[20] ^= 0xFF  # inside the zstd frame: checksum / data corruption
    write(args.out, "bad-corrupt", bytes(bad))

    # --- bad-unsigned: no sig entry at all ---
    payload = [("usr/bin/bad-unsigned", 0o755, "f", b"bad-unsigned 1.0.0\n")]
    digest, size = payload_digest(payload)
    manifest = manifest_text("bad-unsigned", digest, size).encode()
    write(args.out, "bad-unsigned",
          zstd_compress(build_tar(manifest, None, payload)))

    # --- bad-traversal: payload escapes the install root; signed ---
    payload = [("../evil", 0o644, "f", b"evil\n"),
               ("usr/bin/bad-traversal", 0o755, "f", b"bad-traversal 1.0.0\n")]
    digest, size = payload_digest(payload)
    manifest = manifest_text("bad-traversal", digest, size).encode()
    sig = openssl_sign(args.key, manifest)
    write(args.out, "bad-traversal",
          zstd_compress(build_tar(manifest, sig, payload)))

    # --- bad-setuid: payload file with the setuid bit; signed ---
    payload = [("usr/bin/bad-setuid", 0o4755, "f", b"bad-setuid 1.0.0\n")]
    digest, size = payload_digest(payload)
    manifest = manifest_text("bad-setuid", digest, size).encode()
    sig = openssl_sign(args.key, manifest)
    write(args.out, "bad-setuid",
          zstd_compress(build_tar(manifest, sig, payload)))
    return 0


if __name__ == "__main__":
    sys.exit(main())
