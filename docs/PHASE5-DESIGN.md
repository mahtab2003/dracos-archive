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
- **M4 — QEMU integration:** QEMU user-net DHCP (built-in 10.0.2.0/24
  server), DNS via the host resolver, `dracwall` default-deny (inbound
  blocked, outbound + established allowed, loopback allowed), SSH login
  via hostfwd, WireGuard guest↔host tunnel, SNTP against the host.
- **M5 — Wi-Fi:** wpa_supplicant + `dracnet` wifi profiles. QEMU has
  no Wi-Fi radio, so this milestone verifies config parsing, profile
  handling and the wpa_supplicant control interface only; a real-radio
  test is owner-side debt (same class as the Pi real-hardware check,
  plan §12.5).
- **M6 — VPN clients + profiles + captive-portal detection + offline
  mode:** `dracnet vpn up/down`, profile switching, captive-portal HTTP
  probe, offline mode (all interfaces down, firewall stays up).
- **M7 — gate:** fuzz (DHCP/DNS parsers), break-it (malformed network
  input, killed dracnet, corrupt profile, firewall bypass attempts,
  power-cut mid-lease), security review (CVE re-check on pins, attack
  surface list), `docs/PHASE5-REPORT.md`, commit. Phase 5 DONE only
  when the gate passes.

## Known limits / debt carried into this phase

- glibc 2.44 has 5 CVEs, none exploitable as shipped (Phase 4 debt;
  upgrade to 2.45 is maintenance).
- xfs_admin CVE-2026-108472 has no upstream fix yet (Phase 4 debt;
  not setuid, not invoked).
- Real Wi-Fi radio test and real Pi boot remain owner-side checks.
- Disk 3.7 GB free (92%) at phase start — M3 must clean intermediates
  after each package (same rule as Phase 4 M3).
