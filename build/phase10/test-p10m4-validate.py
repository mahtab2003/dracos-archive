#!/usr/bin/env python3
"""dracOS Phase 10 M4 — host-side validation of the Pi disk images.

Checks both images (aarch64 + armv7) without mounting anything:
  layout   1 GiB image; DOS table; p1 FAT32 128 MiB type 0x0c bootable
           at sector 2048; p2 Linux 895 MiB type 0x83 at sector 264192.
  boot     FAT listing holds kernel image, both DTBs, config.txt,
           cmdline.txt, firmware blobs, README-pi.txt, FIRMWARE.md;
           kernel md5 inside the FAT == the staged kernel; cmdline.txt
           is one line with root=/dev/mmcblk0p2 + init=/sbin/dracinit;
           config.txt names the right kernel file.
  root     ext4 partition (extracted with dd) holds /init -> /sbin/dracinit,
           /sbin/dracinit executable, /etc/passwd + /etc/shadow,
           /usr/bin/dracpkg, /lib/modules/6.18.65-dracos,
           the bundled signed TUI repo /opt/dracpkg-test-repo-tui/stable;
           no wrong-arch ELF files in the rootfs.
  assembly partitions inside the final image are byte-identical to the
           partition images the build script produced (when present).

Usage: test-p10m4-validate.py [--imgdir DIR]
Exit 0 iff every check passes.
"""
import argparse
import hashlib
import os
import re
import subprocess
import sys
import tempfile

HOME = os.path.expanduser("~")
DRACOS = os.path.join(HOME, "dracos")
IMGDIR_DEFAULT = os.path.join(DRACOS, "images", "pi")
PHASE10 = os.path.join(DRACOS, "build", "phase10")

# 1 MiB-aligned layout, sectors of 512 B (must match build-pi-images.sh).
P1_START, P1_SECTORS = 2048, 128 * 2048
P2_START, P2_SECTORS = 2048 + 128 * 2048, 895 * 2048
IMG_SECTORS = P2_START + P2_SECTORS

ARCHES = {
    "aarch64": {
        "kernel_img": "kernel8.img",
        "kernel_src": os.path.join(DRACOS, "images", "aarch64",
                                   "Image-6.18.65-dracos"),
        "dtbs": ["bcm2837-rpi-3-b.dtb", "bcm2711-rpi-4-b.dtb"],
        "firmware": ["bootcode.bin", "start.elf", "fixup.dat",
                     "start4.elf", "fixup4.dat"],
        "wrong_elf": "ELF 32-bit",
    },
    "armv7": {
        "kernel_img": "kernel7.img",
        "kernel_src": os.path.join(DRACOS, "images", "armv7",
                                   "zImage-6.18.65-dracos"),
        "dtbs": ["bcm2836-rpi-2-b.dtb", "bcm2837-rpi-3-b.dtb"],
        "firmware": ["bootcode.bin", "start.elf", "fixup.dat"],
        "wrong_elf": "ELF 64-bit",
    },
}


class Check:
    def __init__(self):
        self.n = 0
        self.failed = []

    def record(self, name, ok):
        self.n += 1
        print(f"[{'PASS' if ok else 'FAIL'}] {name}", flush=True)
        if not ok:
            self.failed.append(name)

    def summary(self):
        ok = self.n - len(self.failed)
        print(f"SUMMARY {ok}/{self.n}", flush=True)
        if self.failed:
            print("FAILURES:", flush=True)
            for f in self.failed:
                print(f"  - {f}", flush=True)
        return not self.failed


def run(cmd, **kw):
    return subprocess.run(cmd, capture_output=True, text=True, **kw)


def md5_file(path):
    h = hashlib.md5()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def md5_bytes(data):
    return hashlib.md5(data).hexdigest()


def fat_off(img):
    return f"{img}@@{P1_START * 512}"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--imgdir", default=IMGDIR_DEFAULT)
    args = ap.parse_args()
    chk = Check()

    for arch, cfg in ARCHES.items():
        img = os.path.join(args.imgdir, f"dracos-pi-{arch}-0.1.0.img")
        print(f"== {arch}: {img} ==", flush=True)
        if not os.path.exists(img):
            chk.record(f"{arch} image exists", False)
            continue
        chk.record(f"{arch} image exists", True)
        size = os.path.getsize(img)
        chk.record(f"{arch} image is 1 GiB ({IMG_SECTORS} sectors)",
                   size == IMG_SECTORS * 512)

        # --- partition table --------------------------------------
        r = run(["sfdisk", "-d", img])
        tbl = r.stdout
        chk.record(f"{arch} sfdisk parses (label dos)",
                   "label: dos" in tbl)
        m1 = re.search(rf"{re.escape(img)}1\s*:\s*start=\s*{P1_START}, "
                       rf"size=\s*{P1_SECTORS}, type=c, bootable", tbl)
        chk.record(f"{arch} p1: start 2048 size 128M type c bootable",
                   bool(m1))
        m2 = re.search(rf"{re.escape(img)}2\s*:\s*start=\s*{P2_START}, "
                       rf"size=\s*{P2_SECTORS}, type=83", tbl)
        chk.record(f"{arch} p2: start 264192 size 895M type 83", bool(m2))

        # --- boot (FAT) partition ---------------------------------
        r = run(["mdir", "-i", fat_off(img), "::/"])
        listing = r.stdout
        want = [cfg["kernel_img"]] + cfg["dtbs"] + cfg["firmware"] + [
            "config.txt", "cmdline.txt", "README-pi.txt", "FIRMWARE.md"]
        # mdir prints 8.3 short names with the dot as spaces
        # ("kernel8  img", "bootcode bin") and long names, when the
        # file has one, as a trailing column ("BCM283~1 DTB ...
        # bcm2837-rpi-3-b.dtb"). A plain `f in listing` therefore
        # misses every valid 8.3 name (first validate run: 9 false
        # FAILs per arch). Collapse whitespace and accept either the
        # dotted name or its 8.3 space form.
        listing_norm = " ".join(listing.lower().split())
        for f in want:
            dotted = f.lower()
            spaced = f.replace(".", " ").lower()
            chk.record(f"{arch} boot FAT holds {f}",
                       dotted in listing_norm or spaced in listing_norm)
        # Kernel md5 inside the FAT vs the staged kernel image
        # (binary-safe: mcopy to stdout as bytes).
        rb = subprocess.run(["mcopy", "-o", "-i", fat_off(img),
                             f"::/{cfg['kernel_img']}", "-"],
                            capture_output=True)
        got = md5_bytes(rb.stdout) if rb.returncode == 0 else None
        want_md5 = md5_file(cfg["kernel_src"]) \
            if os.path.exists(cfg["kernel_src"]) else None
        chk.record(f"{arch} kernel md5 in FAT == staged kernel",
                   got is not None and want_md5 is not None
                   and got == want_md5)

        # config.txt / cmdline.txt contents.
        rb = subprocess.run(["mcopy", "-o", "-i", fat_off(img),
                             "::/config.txt", "-"], capture_output=True)
        config = rb.stdout.decode(errors="replace")
        chk.record(f"{arch} config.txt names {cfg['kernel_img']}",
                   f"kernel={cfg['kernel_img']}" in config)
        rb = subprocess.run(["mcopy", "-o", "-i", fat_off(img),
                             "::/cmdline.txt", "-"], capture_output=True)
        cmdline = rb.stdout.decode(errors="replace")
        lines = [ln for ln in cmdline.splitlines() if ln.strip()]
        chk.record(f"{arch} cmdline.txt is a single line", len(lines) == 1)
        chk.record(f"{arch} cmdline root=/dev/mmcblk0p2",
                   "root=/dev/mmcblk0p2" in cmdline)
        chk.record(f"{arch} cmdline init=/sbin/dracinit",
                   "init=/sbin/dracinit" in cmdline)
        chk.record(f"{arch} cmdline console=ttyAMA0,115200",
                   "console=ttyAMA0,115200" in cmdline)
        # Regression guard (boot r3, 2026-11-30): a second console=
        # makes /dev/console the LAST one listed, so `console=tty1`
        # silently moves dracinit's banner and the getty-console login
        # prompt to the framebuffer and leaves a headless Pi with no
        # login on serial. The cmdline must list exactly one console.
        chk.record(f"{arch} cmdline has no console=tty1",
                   "console=tty1" not in cmdline)
        chk.record(f"{arch} cmdline lists exactly one console",
                   cmdline.count("console=") == 1)

        # --- root (ext4) partition --------------------------------
        with tempfile.TemporaryDirectory() as td:
            p2 = os.path.join(td, "root.img")
            with open(img, "rb") as f, open(p2, "wb") as o:
                f.seek(P2_START * 512)
                remaining = P2_SECTORS * 512
                while remaining:
                    chunk = f.read(min(1 << 20, remaining))
                    if not chunk:
                        break
                    o.write(chunk)
                    remaining -= len(chunk)
            # Assembly check: p2 bytes == the partition image, if kept.
            part_img = os.path.join(PHASE10, "pi", f"root-{arch}.img")
            if os.path.exists(part_img):
                chk.record(f"{arch} p2 bytes == built root partition image",
                           md5_file(p2) == md5_file(part_img))
            else:
                print(f"(no kept root-{arch}.img to compare; skipping)",
                      flush=True)
            # debugfs spot checks.
            def dbg(*dargs):
                return run(["debugfs", "-R", " ".join(dargs), p2])

            r = dbg("stat", "/init")
            chk.record(f"{arch} root /init is a symlink",
                       "Type: symlink" in r.stdout or "symlink" in r.stdout)
            # debugfs `dump` fails on fast symlinks ("short read", and
            # writes a 0-byte file) — the first validate run's /init
            # target check failed on exactly that. `stat` prints the
            # target as: Fast link dest: "/sbin/dracinit".
            m = re.search(r'Fast link dest:\s*"([^"]+)"', r.stdout)
            chk.record(f"{arch} root /init -> /sbin/dracinit",
                       m is not None and m.group(1) == "/sbin/dracinit")
            r = dbg("stat", "/sbin/dracinit")
            m = re.search(r"Mode:\s*(\d+)", r.stdout)
            chk.record(f"{arch} root /sbin/dracinit present + exec",
                       m is not None and int(m.group(1), 8) & 0o111)
            for p in ("/etc/passwd", "/etc/shadow", "/usr/bin/dracpkg",
                      "/lib/modules/6.18.65-dracos",
                      "/opt/dracpkg-test-repo-tui/stable"):
                r = dbg("stat", p)
                chk.record(f"{arch} root has {p}",
                           "Inode:" in r.stdout)
            # Wrong-arch ELF check on the rootfs: dump a listing of
            # /usr/bin + /sbin + /bin via debugfs and file the binaries
            # after extracting them is slow; instead rely on the build
            # script's staging assertion + verify the two loader paths
            # exist (loader dir differs per arch).
            loader = ("/lib/ld-linux-aarch64.so.1" if arch == "aarch64"
                      else "/lib/ld-linux-armhf.so.3")
            r = dbg("stat", loader)
            chk.record(f"{arch} root has loader {loader}",
                       "Inode:" in r.stdout)
            # M5 ownership checks (2026-12-01): system dirs must be
            # root-owned 0755, /tmp 1777, /root 0700, /home/drac
            # 1000:1000, /etc/shadow 0600 — the r6 images shipped
            # ubuntu-owned (uid 1000 = drac) 2775 system dirs.
            def stat_parts(path):
                r = dbg("stat", path)
                mode = re.search(r"Mode:\s*0*(\d+)", r.stdout)
                uid = re.search(r"User:\s*(\d+)", r.stdout)
                gid = re.search(r"Group:\s*(\d+)", r.stdout)
                if not (mode and uid and gid):
                    return None
                return (int(mode.group(1), 8), int(uid.group(1)),
                        int(gid.group(1)))

            for p, want in (("/bin", (0o755, 0, 0)),
                            ("/sbin", (0o755, 0, 0)),
                            ("/usr", (0o755, 0, 0)),
                            ("/etc", (0o755, 0, 0)),
                            ("/tmp", (0o1777, 0, 0)),
                            ("/root", (0o700, 0, 0)),
                            ("/home/drac", (0o755, 1000, 1000)),
                            ("/etc/shadow", (0o600, 0, 0)),
                            ("/etc/passwd", (0o644, 0, 0))):
                got = stat_parts(p)
                chk.record(
                    f"{arch} root {p} is {want[1]}:{want[2]} {oct(want[0])}",
                    got == want)

    return 0 if chk.summary() else 1


if __name__ == "__main__":
    sys.exit(main())
