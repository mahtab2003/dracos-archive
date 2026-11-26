# Phase 5 — Networking Complete — Design

Date: 2026-11-26 · Plan refs: §10 Phase 5, §5 Area G, §11.
Phase 4 DONE (storage complete, gate run 4 EXIT=0, commit cdaf965).
This phase makes networking real: `dracnet` (Rust manager over kernel
netlink), Wi-Fi (wpa_supplicant backend), firewall (`dracwall`, nftables
backend, default-deny inbound), SSH server/client, VPN clients
(WireGuard + OpenVPN), time sync (`dractime`, SNTP).

## Kernel config audit (M1 — this run)

Audited the live 6.18.65-dracos `.config` on the VPS
(`~/dracos/build/phase1/src/linux-6.18.65/.config`). Every symbol below
was verified to exist in the 6.18.65 Kconfig tree before being enabled
(Phase 4 lesson: `scripts/config --enable` on a nonexistent symbol
silently succeeds).

| Option | Before | Needed for |
|---|---|---|
| `WIREGUARD` | not set | **enable `=y`** — WireGuard VPN client. Verified in `drivers/net/Kconfig:75`: `select NET_UDP_TUNNEL, DST_CACHE, CRYPTO_LIB_CURVE25519, CRYPTO_LIB_CHACHA20POLY1305, CRYPTO_LIB_UTILS` — all auto-selected by `olddefconfig`. |
| `NF_TABLES` | not set | **enable `=y`** — nftables firewall backend for `dracwall` |
| `NF_TABLES_INET` | not set | **enable `=y`** — inet family (one ruleset, IPv4+IPv6) |
| `NF_TABLES_IPV4`, `NF_TABLES_IPV6` | not set | **enable `=y`** — ip/ip6 families (nft compat + tooling) |
| `NFT_CT` | not set | **enable `=y`** — conntrack matching (`ct state established,related accept`) |
| `NFT_LOG` | not set | **enable `=y`** — dropped-packet logging |
| `NFT_LIMIT` | not set | **enable `=y`** — rate limiting (SSH brute-force guard) |
| `NFT_MASQ`, `NFT_NAT` | not set | **enable `=y`** — NAT/masquerade (guest as router / hotspot later) |
| `NFT_REJECT` + `NFT_REJECT_INET` | not set | **enable `=y`** — reject verdicts |
| `NFT_COMPAT` | not set | **enable `=y`** — iptables-nft compat (packaged iptables CLI) |
| `NFT_FIB_INET` | not set | **enable `=y`** — fib lookups (`fib daddr type local`). **Correction found during M1:** `NFT_FIB_INET` depends on `NFT_FIB_IPV4` + `NFT_FIB_IPV6` (which select `NFT_FIB`) — enabling it alone is silently dropped by `olddefconfig`, so the script enables all three and greps each after the pass. |
| `TUN` | not set | **enable `=y`** — `/dev/net/tun` for OpenVPN |
| `NFT_COUNTER` | — | **does NOT exist in 6.18** — no `config NFT_COUNTER` in `net/netfilter/Kconfig`, no `nft_counter.c`; the `counter` statement is core to nf_tables. No action. |
| `NFT_CHAIN_NAT` | — | **does not exist** — NAT is `NFT_NAT` + base chains. No action. |
| `NF_CONNTRACK`, `NF_NAT`, `NF_NAT_MASQUERADE` | `=y` | already (needed by nft NAT) |
| `IP_NF_IPTABLES`, `IP6_NF_IPTABLES` | `=y` | already (legacy iptables backend, kept) |
| `IPV6`, `PACKET`, `XFRM`, `INET_TUNNEL` | `=y` | already (dual stack, DHCP raw-socket option, IPsec transport) |
| `CFG80211`, `MAC80211` | `=y` | already (Wi-Fi stack; no radio driver in QEMU — see M5) |
| `WIREGUARD_DEBUG` | not set | stays off |

All new options are `=y` (built-in), not `=m`: dracOS has no module
autoload yet (dracdev does not load modules), so anything the guest
needs at boot must be built in. `DEBUG_KERNEL` stays off.

The rebuild is incremental in the existing tree (2.9 GB, most objects
reused; wireguard + nftables are the new compiles). It runs in screen
`dracos-kernel-p5` with Phase 5 log names (`kernel-p5-x86_64.log*`) so
Phase 4 logs are not overwritten. The previous bzImage is kept as
`images/x86_64/bzImage-6.18.65-dracos-p4` (14 MB rollback copy) before
the new one is staged. `.config` is backed up as `.config.p4` first.
Disk at M1 start: 3.7 GB free (92%) — the binding constraint; the
incremental rebuild adds only new objects.

## Milestones

- **M1 — kernel network config + rebuild — DONE 2026-11-25 23:04 UTC:** audit above;
  `build/phase5/config-kernel-network.sh` (scripts/config tweaks +
  olddefconfig + verification greps); `build/phase5/build-kernel-network.sh`
  (incremental `make -j2 bzImage modules` in screen, Phase 5 logs,
  bzImage staging + modules_install as in Phase 4). Build EXIT=0, 0 errors,
  new bzImage 16,262,144 B staged; regression boot on the M6 image:
  `quota` scenario **70/70 PASS**, QEMU exit 0; in-guest `/proc/config.gz`
  verifies WIREGUARD/NF_TABLES/NFT_MASQ/NFT_NAT/TUN/NFT_FIB_INET all `=y`
  (new checker `build/phase5/check-kernel-config.py`).
- **M2 — `dracnet` Rust crate:** netlink link/address/route management
  (own FFI, no external crates — same rule as dracinit/dracdev/dracdisk),
  DHCPv4 client (own UDP implementation), DNS stub resolver (own UDP),
  network profiles (`/etc/dracnet/*.conf`), `dracwall` (nftables ruleset
  generation + apply via `nft`), `dractime` (SNTP client). Host tests +
  fuzz targets for the DHCP/DNS packet parsers (plan §11).
  **DHCP/DNS packet layer DONE 2026-11-25 (22:40 UTC):** `dhcp.rs`
  (DISCOVER/REQUEST builders, strict `parse_message`/`parse_lease`)
  + `dns.rs` (query builder, `parse_response` with bounded
  compression-pointer decoding) + `tests/fuzz_parsers.rs` (6,000
  mutated inputs, 0 panics). VPS: dracnet 37/37 + fuzz 2/2, fmt
  clean; workspace 336 passed / 0 failed.
  **Profiles / `dracwall` / `dractime` DONE 2026-11-25 (23:51 UTC):**
  `profile.rs` (strict `/etc/dracnet/*.conf` parser + `apply()` via
  netlink; `dracnet profile list/show/apply`), `wall.rs`
  (default-deny inet ruleset, SSH 5/min rate-limit, structural
  validation, `nft -c` before `nft -f`; `dracnet wall show/apply`),
  `time.rs` (SNTP request/parse, `settimeofday` FFI;
  `dracnet time query/set`). VPS: dracnet 71/71 + fuzz 2/2, fmt
  clean; workspace 370 passed / 0 failed / 3 ignored. Live smoke:
  `time query pool.ntp.org` offset +0.000829 s, delay 0.147 s;
  generated ruleset passes root `nft -c` (unprivileged `nft -c`
  exits 1 with no diagnostic on the VPS host — `apply` now says
  so). Sysroot dracnet 731,128 B. M2 DONE.
- **M3 — external tools build chain (from source, pinned + hashed):**
  iproute2 (`ip`), nftables (+ libmnl, libnftnl), wpa_supplicant
  (+ libnl), wireguard-tools (`wg`, + libmnl), SSH server/client
  (dropbear vs OpenSSH — OpenSSH needs OpenSSL, a heavy build on this
  VPS; decide in M3 after a disk check; dropbear is the lightweight
  candidate, OpenSSH the parity candidate), OpenVPN (OpenSSL or mbedTLS
  backend — decide in M3). `dractime` covers SNTP, so no chrony unless
  M2 shows a gap.
  **Decisions (M3a, 2026-11-26):** SSH = **dropbear** — full SSH
  server + client, bundles its own crypto, no OpenSSL build; the VPS
  disk budget (3.6 GB free) cannot afford OpenSSL, and dropbear is a
  legitimate upstream configuration, not a stub. OpenVPN = **2.7.8 +
  mbedTLS 3.6.8** (2.7 is the current stable line; 2.6 is winding
  down). wpa_supplicant = **internal TLS** (`CONFIG_TLS=internal`;
  covers WPA2-Personal + EAP-TLS/PEAP/TTLS). **No OpenSSL anywhere
  in M3** — nothing else needs it. These are recorded decisions, not
  debt; revisit only if a build shows a real gap.
  **M3a fetch DONE 2026-11-26 00:10 UTC** — `build/phase5/fetch-network-tools.sh`
  (log `m3a-fetch.log`, FETCH-EXIT=0): all 10 tarballs verified.
  Three fetch faults diagnosed + fixed this run: (1) MacPorts mirror
  404s for libmnl/libnftnl → second mirrors are the Debian orig
  tarballs; (2) Gentoo distfiles 404s for wpa_supplicant-2.12 and
  Debian/Ubuntu pools have no 2.12 yet → single-source (w1.fi) +
  tag check; (3) libnl tag is `libnl3_12_0`, not `libnl_3.12.0`
  (found via the GitHub releases API; the release also ships a
  `.sha256sum` asset, verified). Gentoo gitweb returns 503, so no
  Manifest cross-checks are used. Pins (also recorded in the script,
  re-verified on every re-run):

  | Package | Version | SHA256 (first 12) | Verification |
  |---|---|---|---|
  | iproute2 | 6.18.0 | 6ba520e1975e… | kernel.org ×2 mirrors |
  | libmnl | 1.0.5 | 274b9b919ef3… | netfilter.org + Debian orig |
  | libnftnl | 1.3.2 | c97abc3409f8… | netfilter.org + Debian orig |
  | nftables | 1.1.7 | a6fbf060d8d4… | netfilter.org + Ubuntu orig |
  | libnl | 3.12.0 | fc51ca7196f1… | GitHub + tag libnl3_12_0 (17bb7d19…) + .sha256sum asset |
  | wpa_supplicant | 2.12 | 08e23937e16d… | w1.fi + tag hostap_2_12 (02fe3bc6…) |
  | wireguard-tools | 1.0.20260223 | af459827b80b… | zx2c4 + FreeBSD distinfo pin + size 100472 |
  | dropbear | 2026.94 | e098034a8436… | matt.ucc.asn.au + dropbear.nl + SHA256SUM.asc |
  | mbedtls | 3.6.8 | bc54b818e87f… | GitHub + MacPorts + tag (80f40171…) |
  | openvpn | 2.7.8 | c070d1d2440b… | swupdate.openvpn.org + Debian orig |
  | libedit | 20260512-3.1 | 432d5e7ea8b0… | Debian orig + Ubuntu orig (byte-identical) + Debian .dsc published SHA256; upstream thrysoee.dk is bot-blocked for curl |
  | elfutils | 0.196 | fd5cc6b77ad6… | sourceware + Debian orig (byte-identical) + Debian .dsc 0.196-1 published SHA256; libelf only, for iproute2 BPF (added M3B2) |
  | libcap-ng | 0.8.5 | e4be07fdd234… | Debian orig + GitHub tag v0.8.5 archive + Debian .dsc 0.8.5-4 (all agree); for openvpn configure (added M3B2). RedHat release tarball is a DIFFERENT file — not used |
  Total 17.9 MB in `build/phase5/sources/` at M3a (now 13 tarballs, ~30 MB with elfutils + libcap-ng). Disk still 3.6 GB free
  (93%). Next: M3b build chain in screen (libmnl → libnftnl →
  libedit → nftables → libnl → iproute2 → wireguard-tools → mbedtls →
  openvpn → dropbear → wpa_supplicant), cleaning intermediates
  after each package.
  **M3b run 1 EXIT=1 2026-11-26 00:39 UTC (screen `dracos-network-m3b`,
  log `m3b-all.log`): libmnl, libnftnl, libnl, wgtools, dropbear DONE;
  FIVE faults, all diagnosed + fixed this run (commit pending):**
  (1) nftables configure hard-fails "No suitable version of libedit
  found" — the CLI is NOT auto-disabled without a readline library
  (the M3b header comment claimed otherwise — corrected). Fix: NEW
  `step_libedit` builds libedit 20260512-3.1 into the sysroot
  (tgetent lands on -ltinfo, the Phase 4 termlib; history_init run
  test + `el_init` export check); nftables gains a libedit.pc
  pre-check. Pin 432d5e7ea8b0… (Debian .dsc published hash; Debian
  orig == Ubuntu orig byte-identical; thrysoee.dk bot-blocks curl).
  (2) iproute2 configure rejects `CC=...` as an argument (usage +
  exit 1). Fix: CC from the environment; AND `make` needs
  `CC="$WRAP" HOSTCC=gcc-12` on the command line — the Makefile sets
  `CC := gcc` after `-include config.mk`, so the configure-recorded
  CC is lost for the build (silent host-gcc build otherwise).
  `--libbpf_force=off` (no libbpf in the sysroot).
  (3) mbedtls `make lib` builds STATIC libs only — the manual install
  failed on the missing .so. Fix: `make lib SHARED=1`.
  (4) openvpn: knock-on of (3) (mbedtls.pc missing) — no own fix.
  (5) wpa_supplicant link fails: undefined `crypto_bignum_*` /
  `crypto_ec_*` (sae.c, dragonfly.c, dpp.c, ieee802_11.c). Root cause
  verified in source: the internal crypto backend defines NONE of
  them — only OpenSSL/wolfSSL backends do. Fix: SAE (WPA3-Personal),
  EAP-PWD and DPP/DPP2 are DISABLED in the .config (commented out).
  Scope consequence, recorded as Phase 5 debt: **no WPA3-SAE** in
  this build — WPA2-Personal + EAP-TLS/PEAP/TTLS work. SAE needs a
  real crypto backend (OpenSSL/wolfSSL) — a future owner decision,
  not a silent stub. Also fixed: the dropbear step printed the
  generated host key (`head -1`, binary) into the build log — now
  prints only its byte count.
  **RESUME1 (M3B2) started 2026-11-26 00:52:22 UTC** in screen
  `dracos-network-m3b2` (fetch-network-tools.sh first for the libedit
  download, then `fetch libedit nftables iproute2 mbedtls openvpn wpa
  verify`).
  **M3B2 (run 2) EXIT=1 2026-11-26 ~01:05 UTC — FIVE faults, all
  diagnosed from the logs + source this run (commit 2ffe74d):**
  (1) nftables make fails in libtool: `/usr/lib64/libmnl.la is not a
  valid libtool archive` — every sysroot install records
  libdir='/usr/lib64' (the --prefix path, not the DESTDIR sysroot
  path) in its .la, and libnftnl.la bakes '/usr/lib64/libmnl.la'
  into dependency_libs. Fix: `fix_la()` rewrites the recorded paths
  to the sysroot path after every install (idempotent) and at the
  start of step_nftables (repairs already-installed libs).
  (2) iproute2 make fails `bpf_legacy.c: fatal error: libelf.h` although
  configure reported "ELF support: yes" — configure checks libelf via
  pkg-config, and pkg-config ALSO searches its built-in default path,
  so it found the HOST libelf.pc (PKG_CONFIG_SYSROOT_DIR only
  prefixes output paths; it does not hide host .pc files). Fix:
  the script now exports PKG_CONFIG_LIBDIR (replaces the default
  path) instead of PKG_CONFIG_PATH, AND elfutils 0.196 is built into
  the sysroot first (lib/ + libelf/ only — the full build pulls
  libdw + eu-* tools and 0.196's eu-stackprof wants C++20).
  (3) mbedtls functional test fails to COMPILE: `mbedtls_version_get_string()`
  takes a `char *` buffer in 3.x (2.x returned a string). Fix: the
  test program (library itself built fine).
  (4) openvpn configure hard-fails "libcap-ng package not found".
  Fix: libcap-ng 0.8.5 built into the sysroot first (step_libcapng).
  (5) wpa_supplicant link fails with ONLY `crypto_ecdh_*` undefined
  (15 refs, all OWE — rsn_supp/wpa.c + ap/ieee802_11.c +
  ap/sta_info.c; the run-1 sae.o/dpp.o refs in the log are the
  appended run-1 section, not run 2). Fix: CONFIG_OWE joins
  SAE/EAP-PWD/DPP as disabled. Scope consequence, recorded as
  Phase 5 debt: **no WPA3-SAE and no OWE** in this build — both need
  a real crypto backend (OpenSSL/wolfSSL); WPA2-Personal +
  EAP-TLS/PEAP/TTLS work.
  New pins (also in the scripts): elfutils 0.196 fd5cc6b77ad6…
  (sourceware + Debian orig agree byte-identical, Debian .dsc
  0.196-1 cross-check); libcap-ng 0.8.5 e4be07fdd234…
  (Debian orig + GitHub tag v0.8.5 archive + Debian .dsc 0.8.5-4
  all agree). NOTE: the RedHat release tarball (460 KB, ships
  generated configure) and the GitHub tag tarball / Debian orig
  (59 KB, source only) are DIFFERENT files — the tag tarball is
  used (triple-verified) and needs `autoreconf` (host
  autoconf/automake/libtool installed on the VPS 2026-11-26) plus
  an empty `NEWS` (automake requires it; the tag export has none).
  0.9.6 exists in Ubuntu 2026-09 but its upstream release tarball
  is unverified — 0.8.5 is what Debian 13 ships and satisfies
  openvpn >= 0.6.6.
  **RESUME2 (M3B3) started 2026-11-26 01:29:23 UTC** in screen
  `dracos-network-m3b3` (`fetch libcapng elfutils nftables iproute2
  mbedtls openvpn wpa verify`). First start 01:27 aborted: the VPS
  `sources/` still held the RedHat libcap-ng tarball from the
  investigation (hash 3ba5294d ≠ pin e4be07fd) — fetch + libcapng
  failed on the pin; replaced with the verified tag tarball and
  restarted. libcapng then failed at autoreconf (missing NEWS —
  fixed commit fc80ffd, for the next resume). fetch DONE (13/13
  pins); elfutils in flight at 01:31 UTC. libcapng + openvpn +
  verify remain for the next resume (M3B4) after this run finishes.
  **M3B3 (run 3) EXIT=1 2026-11-26 ~01:47 UTC — elfutils, iproute2,
  mbedtls, wpa DONE; TWO new faults:** (1) nftables built + linked
  fine (the .la fix works) but `assert_sysroot_only` failed: the
  staged `nft` needs libnftables.so.1, which is installed into
  STAGING, not the sysroot — the loader fell through to Ubuntu's
  /lib/x86_64-linux-gnu/libnftables, which drags in host
  libxtables/libjansson/libgmp. Fix (commit 358a714): LOADPATH =
  LIBPATH + staging lib dirs, used by the assert and all 16
  --version / functional-test loader invocations. Staging holds
  only our own libs, so it cannot mask host linkage. (2) openvpn
  configure FAILED (no libcap-ng yet — expected, M3B4's job).
  Verify inventory at M3B3 exit: everything OK except openvpn.
  **M3B4 (run 4) EXIT=1 2026-11-26 ~01:50 UTC — LIBCAPNG DONE
  (caps test OK) + NFTABLES DONE (clean, LOADPATH fix verified);
  ONE new fault:** openvpn configure "libpam required but missing"
  — the auth-pam plugin is on by default. Fix (commit a92d5dd):
  --disable-plugin-auth-pam (PAM is Phase 7's job; dracOS
  authenticates OpenVPN by certificate, not PAM).
  **M3B5 (run 5) EXIT=0 2026-11-26 ~01:54 UTC — OPENVPN DONE +
  NETWORK VERIFY DONE. M3 COMPLETE.** All 11 tools staged and
  sysroot-only verified under the loader: nftables v1.1.7, ip/tc
  iproute2-6.18.0, wg v1.0.20260223, OpenVPN 2.7.8 (mbed TLS
  3.6.8), wpa_supplicant v2.12 (+ wpa_cli, wpa_passphrase),
  dropbear/dbclient/dropbearkey; sysroot libs libmnl/libnftnl/
  libnl-3/libnl-genl-3/libmbedtls/libmbedx509/libmbedcrypto +
  libelf 0.196 + libcap-ng 0.8.5. Disk 3.5 GB free (93%). Next:
  M4 QEMU integration.
- **M4 — QEMU integration:** QEMU user-net DHCP (built-in 10.0.2.0/24
  server), DNS via the host resolver, `dracwall` default-deny (inbound
  blocked, outbound + established allowed, loopback allowed), SSH login
  via hostfwd, WireGuard guest↔host tunnel, SNTP against the host.
  **M4a DONE 2026-11-26 (DHCP exchange + DNS resolver, host-verified):**
  `dhcp::exchange` (DISCOVER→OFFER→REQUEST→ACK, one xid, 3 attempts
  per stage, 5 s recv timeout, NAK aborts at once) + `dhcp::obtain`
  (MAC via netlink); `dns::resolve`/`resolve_timeout` (A query,
  reply-id check, 2 attempts per address) + `first_nameserver()`;
  `profile::apply` for `mode = dhcp` runs the exchange and installs
  the leased address, default route via the router, and lease DNS
  (profile `dns` as fallback); CLI gains `dracnet dhcp <if>` and
  `dracnet dns <name> [server]`; profile apply now writes
  `/etc/resolv.conf` (or `$DRACNET_RESOLV_CONF` when set). VPS:
  dracnet 77/77 lib + 2/2 integration, 0 warnings, fmt clean
  (`build/phase5/verify-dracnet-m4a.sh` ALL PASS). **M4 prerequisite
  found this run: nothing mounts `/dev/pts` in the guest, so
  dropbear cannot allocate ptys until dracinit mounts devpts at
  boot.** (Correction: no kernel change is needed — 6.18 has no
  `CONFIG_DEVPTS_FS` symbol; `fs/devpts/Makefile` builds devpts
  whenever `CONFIG_UNIX98_PTYS=y`, which is already set.)
  **M4b dhcp-dns GREEN 2026-11-26 (21/21, exit 0):** two real bugs
  found by re-running the scenario after the first 10/13. (1)
  **Mutating netlink requests lacked `NLM_F_REQUEST`** — all six
  (`link_set_up`, `link_set_mtu`, `addr_add/del`, `route_add/del`)
  sent `NLM_F_ACK` only; the kernel ACKs error 0 but silently
  does not apply the change (proved by strace on the VPS host:
  `dracnet link set <veth> up` ACKed 0, link stayed DOWN;
  `ip link set up` brought it UP). The guest symptom was DHCP
  `ENETUNREACH` — the link was never up, so the `SO_BINDTODEVICE`
  fix could not help. Fix: `netlink::build_mutation_request()`
  always sets `NLM_F_REQUEST | NLM_F_ACK` + caller extras, used
  by all six call sites; regression test asserts the flags. Live
  host proof on a temporary veth pair (created + deleted same run):
  link up/down, addr add/del, route add/del all applied.
  (2) **`first_nameserver()` aborted on the resolv.conf comment
  line** — it used `?` on `strip_prefix("nameserver")`, so the
  `# generated by dracnet` header `render_resolv_conf` writes
  returned `None` and bare `dracnet dns example.com` failed with
  "no DNS server". Fix: pure `first_nameserver_in(text)` skips
  comments/blanks/unparsable lines, first valid nameserver wins,
  with a unit test on the exact rendered output. Diagnostic
  script: `build/phase5/debug-dhcp.py` (boots the image, runs
  link/DHCP probes step by step).
  **M4b wall GREEN 2026-11-26 (31/31, exit 0, run 3)** — after
  three more real bugs, all found by the scenario and fixed this
  run: (3) **dracinit never brought `lo` up** — the kernel leaves
  loopback DOWN and nothing in Core raised it, so the guest
  `dbclient` to 127.0.0.1 sent SYNs into a down device and timed
  out with ETIMEDOUT (proved by the debug run: `ip link` showed
  `lo state DOWN` after DHCP). Fix: `dracinit::sys::bring_up_loopback()`
  (ioctl SIOCSIFFLAGS, IFF_UP) called at boot after the devpts
  mount; unit test for the ifreq layout + ignored live test (run
  under sudo on the VPS host, passed). Driver check fixed too:
  iproute2 reports loopback as `state UNKNOWN` even when up, so
  the check matches `LOOPBACK,UP` in the flags, not the state
  word. (4) **Rootfs SSH layout was broken two ways** — the test
  private key `cp` ran unprivileged AFTER `chown 0:0` + `chmod
  700` made `/root/.ssh` root-only, so it died with Permission
  denied and (no `set -e`) the build printed "installed" anyway
  and packed an image with no key; and `/root` + `/home/drac`
  shipped as 2775 owned by the build host's uid 1000, so dropbear
  refused ALL pubkey auth (host SSH: "Permission denied
  (publickey,password)" for root and drac despite a correct
  authorized_keys). Fix in `build-rootfs-m4.sh`: `sudo cp` for
  the key, `chown 0:0`/`700` for `/root`, `chown 1000:1000`/`755`
  for `/home/drac`, plus staging + packed-archive assertions
  (the archive must contain the key). Found en route: numeric
  `chmod` does NOT clear the setgid bit on directories (this
  host's GNU coreutils 8.32: `chmod 700` on a 2775 dir yields
  2700 — only symbolic `g-s` clears it); the staging tree
  inherits setgid from its setgid parents, so the script now
  clears it explicitly. Also: unprivileged globs into root-owned
  0700 dirs expand to nothing, so the dropbear-key `chown`/`chmod
  .../*` globs now run under `sudo sh -c`. (5) **dbclient cannot
  read OpenSSH PEM keys** — it dies with "String too long" on the
  `ssh-keygen` key; the rootfs build now also installs a
  dropbear-format copy (`dropbearconvert openssh dropbear`) at
  `/root/.ssh/id_dropbear`, which the loopback check uses.
  (6) **`nft -f` APPENDS to an existing chain instead of
  replacing it** (verified on the VPS host with a scratch table:
  loading a port-80 ruleset over a port-22 one left BOTH in the
  chain) — so `dracnet wall apply` could never narrow the
  firewall. Fix: `wall::apply_with_nft` now runs `nft -c -f`
  (check), then `nft flush table inet dracwall` (missing table
  on first apply is ignored; the flushed state is fail-closed),
  then `nft -f`; the stub-nft unit test now expects the three
  calls in order. **M4b ssh GREEN 2026-11-26 (20/20, exit 0):**
  host SSH as root (uid 0) and as drac (uid 1000) via the 2222
  hostfwd, key auth, BatchMode.
  **M4b wireguard GREEN 2026-11-26 (26/26, exit 0, run 3)** — after
  the run-2 failure was diagnosed to a HOST firewall cause, not a
  dracOS bug: (7) **`dracnet time query 10.99.0.1:1123` failed
  EHOSTUNREACH although the tunnel was up** (handshake recorded,
  `ip route get 10.99.0.1` → `dev wg0 src 10.99.0.2`). Host pcap
  (`m4-debug-wg3-20261126-050838.pcap`, tcpdump `-i any`) proved
  the 48-byte NTP request arrives decrypted on wgtest and the host
  answers **ICMP host unreachable — admin prohibited**. Root cause:
  the VPS UFW (iptables-legacy, INPUT default DROP + final REJECT
  `--reject-with icmp-host-prohibited`) ACCEPTs only loopback,
  established traffic and TCP/22 — the guest's packets to
  10.0.2.2:51899 arrive on `lo` (so the handshake works) but the
  decrypted NTP packet arrives on wgtest and is rejected. The
  guest did everything right (route, handshake, encryption). Fix
  in the DRIVER, not the product and not the host firewall
  (untouched — no rule added): the tunnel-traffic check is now a
  TCP banner read (`bash -c 'exec 3<>/dev/tcp/10.99.0.1/22; ...
  echo BANNER=$banner'`) — TCP/22 is already ACCEPTed by the same
  UFW — and the debug run proved it reads
  `SSH-2.0-OpenSSH_8.9p1 Ubuntu-3ubuntu0.18` through the tunnel.
  The SNTP client itself is covered by the sntp scenario; restoring
  an SNTP-over-tunnel check would need an owner UFW decision, not
  a code change. Diagnostic scripts kept:
  `debug-wg-route.py` (route lookup), `debug-wg-pcap.py` (host
  tcpdump), `debug-wg-tcp.py` (banner probe). En route the debug
  script itself hit the known dracsh input-window race (Phase 3
  debt): a blind `sleep(8)` is shorter than the query's worst
  case (2 attempts x 5 s), so the next command's text leaked into
  the query's argument (`cannot resolve 10.99.0.1:1123wg`) — the
  scenario driver uses `run_rc` (expect, 60 s) and is not
  affected. **M4b sntp GREEN 2026-11-26 (21/21, exit 0):** SNTP
  query to the host test server offset +3606.06 s; `time set`
  moved the guest clock, delta exactly +3600 s vs host.
  **M4 COMPLETE 2026-11-26** — all five scenarios green
  (dhcp-dns 21/21, wall 31/31, ssh 20/20, wireguard 26/26,
  sntp 21/21). Next: M5 Wi-Fi (config/control-interface only).
- **M5 — Wi-Fi:** wpa_supplicant + `dracnet` wifi profiles. QEMU has
  no Wi-Fi radio, so this milestone verifies config parsing, profile
  handling and the wpa_supplicant control interface only; a real-radio
  test is owner-side debt (same class as the Pi real-hardware check,
  plan §12.5).
  **Crate DONE 2026-11-26:** `crates/dracnet/src/crypto.rs` (SHA-1 +
  HMAC-SHA1 + PBKDF2-HMAC-SHA1, pure Rust) and `src/wifi.rs`
  (`WifiNetwork`, `wpa_supplicant.conf` rendering with the PSK
  derived as hex — the passphrase is never stored or printed,
  `WpaCtrl` Unix-datagram control-interface client, strict
  `STATUS`/`SCAN_RESULTS`/`LIST_NETWORKS` parsers, `connect()`
  add/set/enable flow). CLI `dracnet wifi
  status|scan|scan-results|list|genconf|connect|disconnect`.
  Verify `build/phase5/verify-dracnet-m5.sh` **23/23 ALL PASS**
  (fake daemon `build/phase5/fake-wpa-supplicant.py` logs the exact
  `SET_NETWORK psk=<hex>` + `ENABLE_NETWORK 0` sequence). dracnet
  98/98 lib + 2/2 fuzz; workspace 399 passed / 0 failed / 4
  ignored, 0 warnings. PSK vectors cross-checked with Python
  hashlib and the M3-built `wpa_passphrase` (both agree). Next:
  QEMU scenario against the real wpa_supplicant in the guest.
  **QEMU scenario IN PROGRESS 2026-11-26:** `MAC80211_HWSIM` verified
  in `drivers/net/wireless/virtual/Kconfig` (depends only on
  `MAC80211=y`); `config-kernel-wifi.sh` + `build-kernel-wifi.sh`
  (commit f6ef24d); config applied on the VPS (`.config.p5` backup,
  M1 options re-verified); incremental rebuild started 05:47 UTC in
  screen `dracos-kernel-p5wifi` (hwsim.o built 05:48, objtool pass
  running 05:55 — slow under VPS RAM pressure, not stalled).
  **Lesson (M5 run 1, 2026-11-26): a crate verified on the host build
  is NOT in the guest until the sysroot target is rebuilt
  (`build/phase3/build-sysroot.sh build`) AND the rootfs is rebuilt
  (`build/phase5/build-rootfs-m4.sh`). The p5m4 image carried the
  M4-era dracnet (no `wifi` subcommand) and the first scenario run
  failed every wifi check on usage errors — diagnosed by `strings`
  on the extracted initrd binary. Always verify the sysroot binary
  carries a new subcommand before running its QEMU scenario.**
  Driver `build/phase5/test-m5-boot.py` (commit 5b1d99e, synced):
  boots the p5m4 image with `mac80211_hwsim.radios=2`, real
  wpa_supplicant + `dracnet wifi status/list/scan/scan-results`,
  `wpa_cli` cross-check, disconnect/connect cycle, genconf 64-hex
  PSK check. No association expected (no AP in the simulated
  medium) — the control-interface path is what is proven.
  **M5 DONE 2026-11-26 (this run): scenario run 5 38/38 PASS, EXIT=0.** Run 3 (22/23) failed the wpa_supplicant start RC=255 on a driver double-send: send_marked resent after a slow char-by-char echo and the duplicate instance died on the live control socket ('ctrl_iface exists and seems to be in use'); fixed by a 10 s echo wait + judging the start by outcome (RC=0 or a live socket). Run 4 (36/38) exposed two real dracnet bugs, both fixed and unit-tested this run: `wifi connect` ADD_NETWORK-ed a duplicate network on every call (now reuses the network already configured for the SSID, credentials re-applied from the profile; fake ADD_NETWORK returns id 7 so the reuse test discriminates) and `wifi status` printed no interface (now prints interface=<iface> first). Also fixed this run: the m5b sysroot build failed to compile on a missing `use std::io` in dracinit (E0433) — the /var/run fix had been 'unit-tested' without ever compiling the binary. Lesson: a fix is not tested until the binary that ships it builds and its tests run.
  **Health check 2026-11-26 06:02 UTC (this run):** rebuild still in
  the final link stage — objtool on vmlinux.o since 05:48, CPU time
  only 0:56 after 13:34 elapsed (D state, RAM pressure: 73 MB free,
  259 MB available) — progressing, not stalled; make log tail still
  `LD vmlinux.o`, 0 errors; screen `dracos-kernel-p5wifi` detached
  and alive; disk 3.4 GB free (93%). Next run: check completion →
  stage bzImage → run test-m5-boot.py.
- **M6 — VPN clients + profiles + captive-portal detection + offline
  mode:** `dracnet vpn up/down`, profile switching, captive-portal HTTP
  probe, offline mode (all interfaces down, firewall stays up).
  **M6a DONE 2026-11-26 (this run):** `crates/dracnet/src/vpn.rs`
  (`VpnProfile` strict parser — 44-char base64 keys validated to
  decode to 32 bytes, `render_wg_conf` for `wg setconf`, `VpnCtl`
  up/down/status via the M3 `wg` binary; `up` mirrors the M4-proven
  sequence: netlink `link_add_wireguard` → `wg setconf` (0600 temp
  file, deleted after) → address → one route per allowed-ips →
  link up; `down` deletes the interface) + `link_add_wireguard` /
  `link_del` netlink ops (`lib.rs`, pure builder
  `build_link_add_wireguard` in `netlink.rs`, shape-tested) +
  `crates/dracnet/src/portal.rs` (plain-HTTP probe, `classify`:
  2xx/4xx/5xx or same-host 3xx = Online, cross-host redirect or
  200-without-expected-marker = Portal, DNS/connect/timeout =
  Offline; HTTPS out of scope — no TLS stack, recorded as debt).
  CLI: `dracnet vpn show|genconf|up|down|status [if]`,
  `dracnet portal <url> [--expect MARKER] [--timeout SECS]`
  (exit 0 only when Online). Verify
  `build/phase5/verify-dracnet-m6a.sh` + fake portal server
  `build/phase5/fake-portal-server.py`. **Incident this run (my
  error, same as the M4b one):** a multi-source rsync
  (`crates/dracnet/ build/phase5/*.sh build/phase5/*.py ...:~/dracos/`)
  scattered the crate into the VPS repo root again — overwrote
  `~/dracos/Cargo.toml` with the dracnet manifest, created stray
  `~/dracos/src/` + `~/dracos/tests/`. Repaired this run: workspace
  Cargo.toml restored from local (md5-verified), strays removed,
  the two scripts moved to `build/phase5/`. The hard rule stands
  and I broke it twice now: **one rsync per destination, always
  with the full dest path — never two sources into a bare
  directory.**
  **M6b DONE 2026-11-26 (this run):** offline mode + profile
  switching. `profile::teardown` (flush addresses, delete
  userspace routes via the interface, link down; loopback refused)
  + `apply()` now starts with teardown, so every apply is a real
  switch (static→DHCP/static→static leaves no stale address or
  route; `mode = off` is teardown alone). New `offline.rs`:
  `dracnet offline on` (WireGuard tunnels deleted via
  `vpn::list_interfaces` + `down`, every other non-loopback
  interface torn down, Wi-Fi disconnected best-effort, loopback
  untouched, firewall NOT touched — nft rules are independent of
  link state), `offline off` (re-applies every profile in
  `/etc/dracnet` except `mode = off`; one bad profile fails the
  run but does not block the good ones; VPN tunnels stay down
  until `vpn up`), `offline status` (per-interface up/down +
  offline yes/no + firewall line). No on-disk offline flag —
  state is derived from the kernel. CLI `dracnet offline
  on|off|status`. Verify `build/phase5/verify-dracnet-m6b.sh`:
  **55/55 PASS** — live tests in a throwaway netns `dracnet-m6b`
  (never on the host's own interfaces: `offline on` would take
  down eth0 and the live VPN with it). **Two real bugs found
  and fixed this run (both pre-existing, in M2's netlink layer,
  never exercised until now):** (1) `route_add` sent protocol 2
  with a "RTPROT_BOOT" comment — 2 is RTPROT_KERNEL, so our
  routes showed as "proto kernel"; now RTPROT_STATIC (4), like
  `ip`. (2) `route_del` sent protocol 2 / type UNICAST — the
  kernel only matches a delete whose protocol/type are the
  UNSPEC wildcard (proven by strace of `ip route del` and by
  `ip route del ... proto static|kernel` both failing ESRCH on
  routes plain `ip route del` deletes); now protocol/type 0.
  (3) teardown skipped kernel-owned routes (`RTPROT_KERNEL` —
  connected, multicast ff00::/8, local): deleting ff00::/8
  returns ESRCH, which is how the second failure surfaced;
  `Route` gained a `protocol` field to tell them apart. New
  regression checks in the verify script: route add/del
  round-trip on dracnet-added and ip-added routes. Next: M6
  QEMU scenario (sysroot rebuild + rootfs rebuild + guest
  offline/DHCP/VPN/portal), then M7 gate.
  **M6 DONE 2026-11-26 (this run): QEMU scenario run 2 87/87 PASS,
  M6-EXIT=0** (driver `build/phase5/test-m6-boot.py`, image
  `initramfs-p5m6-6.18.65-dracos.cpio.gz` 29,274,117 B / 614 entries;
  rootfs builder `build/phase5/build-rootfs-m6.sh`, p5m4 script with
  p5m6 naming + `/etc/dracnet/vpn` dir + offline/vpn chroot smoke).
  Run 1 (81/85) found a REAL dracwall bug: the default wall dropped
  DHCP OFFERs — broadcast 10.0.2.2:67 → 255.255.255.255:68 never
  matches `ct state established` (conntrack cannot reverse the
  broadcast tuple) — so `offline off` failed EAGAIN ("Resource
  temporarily unavailable") while the kernel logged "dracwall
  drop" on the OFFER (serial-log proof). Fix: system rule
  `udp sport 67 udp dport 68 accept` in `wall.rs` render() (present
  in every config, not a user port) + unit tests
  (`dhcp_replies_accepted_in_every_config`; `empty_config_renders`
  now asserts no *user* port rules) + render check in
  `verify-dracnet-m6b.sh` (now 56/56). Run 1 also exposed a driver
  false positive (`vpn show` key check matched dracsh echo
  re-renders of the long profile printf — the check now filters
  ESC[K echo lines) and two chroot-harness gaps in
  `build-rootfs-m6.sh` (explicit PATH for `wg`/`nft`; bind-mount
  /proc + /dev — Rust/glibc child-spawn reads /proc/self/exe and
  /dev/null, absent in a bare chroot; proven by strace, guest
  unaffected since dracinit mounts them at boot). Run 2 proves:
  DHCP 10.0.2.15 + static↔DHCP switching (stale address gone both
  ways), portal 204/302/200±marker/dead-port, VPN up + tunnel
  banner + handshake + status, offline on (wg0 deleted, eth0 down,
  dracwall stays) + offline off (DHCP back, DNS works, VPN stays
  down until explicit `vpn up`). Next: M7 gate.
- **M7 — gate:** fuzz (DHCP/DNS parsers), break-it (malformed network
  input, killed dracnet, corrupt profile, firewall bypass attempts,
  power-cut mid-lease), security review (CVE re-check on pins, attack
  surface list), `docs/PHASE5-REPORT.md`, commit. Phase 5 DONE only
  when the gate passes.
  **Gate infrastructure DONE 2026-11-26 (this run):**
  `crates/dracnet/tests/fuzz_parsers_m7.rs` (7 tests, 21,000 mutated
  inputs: profile + VPN-profile + wifi STATUS/SCAN_RESULTS/
  LIST_NETWORKS + portal URL + SNTP reply + portal classify +
  wall `validate_script` with the required-lines invariant;
  local 7/7, fmt clean) + `build/phase5/test-m7-boot.py`
  (scenarios `breakit` / `powercut`, reusing the M4 driver) +
  `build/phase5/run-m7-gate.sh` (workspace → fmt → fuzz M2 → fuzz
  M7 → breakit → powercut) + `fake-portal-server.py` gains a
  `slow` mode (20 s before answering, for the killed-probe case).
  **Real finding fixed before the gate run (code inspection,
  2026-11-26): profile-name path traversal.** `dracnet profile
  show/apply` and `dracnet vpn show/genconf/up` (plus `wifi
  connect/genconf`) built the path as
  `dir.join(format!("{name}.conf"))` with no validation, so
  `dracnet profile show ../../../etc/dracnet/eth0` read an
  arbitrary `.conf` file and `dracnet vpn genconf` with the same
  trick printed a private key. Fix: `profile::valid_profile_name`
  + `profile::profile_path` (plain stem only: `[A-Za-z0-9_.-]`,
  not `.`/`..`, no `/`, no NUL) used at all 7 call sites in
  `main.rs`, with unit test `profile_path_rejects_traversal`
  (local lib 23/23 profile tests pass). The break-it driver
  carries the traversal names as regression checks. Note: the
  6 local-only lib failures (dhcp/dns fake-server + live NTP
  tests) are pre-existing sandbox failures — verified identical
  on the clean tree — the VPS gate run is the arbiter.
  **Gate run 1 started 2026-11-26 09:20 UTC in screen `dracos-m7-gate`** (log `build/phase5/m7-gate.log`); next run checks M7-GATE-EXIT.

## Known limits / debt carried into this phase

- glibc 2.44 has 5 CVEs, none exploitable as shipped (Phase 4 debt;
  upgrade to 2.45 is maintenance).
- xfs_admin CVE-2026-108472 has no upstream fix yet (Phase 4 debt;
  not setuid, not invoked).
- Real Wi-Fi radio test and real Pi boot remain owner-side checks.
- Disk 3.7 GB free (92%) at phase start — M3 must clean intermediates
  after each package (same rule as Phase 4 M3).
