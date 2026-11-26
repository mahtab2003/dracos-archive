# Phase 5 — Networking Complete Report

Date: 2026-11-26 · Kernel 6.18.65-dracos · QEMU 6.2.0 · VPS 129.151.46.67
Plan refs: §5 Areas G/H, §10 Phase 5, §11 (testing & break-it).

Phase 5 gives dracOS a complete networking stack: a rebuilt kernel
with WireGuard/nftables/TUN, the network tools built from source
(iproute2, nftables, wpa_supplicant, wireguard-tools, dropbear,
OpenVPN + mbedTLS), and `dracnet` — a single Rust tool that owns
netlink link/address/route management, a DHCPv4 client, a DNS stub
resolver, an SNTP client, network profiles, the `dracwall` default-deny
firewall, Wi-Fi control via wpa_supplicant, WireGuard VPN clients,
captive-portal detection and offline mode. Every milestone was verified
in QEMU on the new kernel; the M7 gate ran four times and passed clean
on run 4 (164/164 checks, 0 failures).
Design: `docs/PHASE5-DESIGN.md`.

## 1. M1 — kernel network config + rebuild — DONE 2026-11-25

`build/phase5/config-kernel-network.sh` (config tweaks +
olddefconfig + verification greps) + `build/phase5/build-kernel-network.sh`
(incremental `make -j2 bzImage modules` in screen). Build EXIT=0,
0 errors, new bzImage **16,262,144 B** staged; regression boot on the
M6 image: `quota` scenario **70/70 PASS**, QEMU exit 0; in-guest
`/proc/config.gz` verifies `WIREGUARD`/`NF_TABLES`/`NFT_MASQ`/`NFT_NAT`/
`TUN`/`NFT_FIB_INET` all `=y` (checker
`build/phase5/check-kernel-config.py`).

Guest-verified again at the gate (this run, one-off check
`build/phase5/logs/p5-config-check-20261126-*.serial.log`,
initramfs-p5m6, kernel 6.18.65-dracos): `CONFIG_IKCONFIG_PROC=y`
and — by absence from the `zcat /proc/config.gz` grep —
**`CONFIG_USER_NS`, `CONFIG_MPTCP` and `CONFIG_NFT_INNER` are all
unset** (disabled). That matters for the security review (§9): no
unprivileged user namespaces in the guest, no MPTCP, no nft_inner
code compiled in. (The one-off check script itself reported
RESULT: FAIL — its `expect()` patterns looked for `CONFIG_X=` lines
that cannot exist for disabled options. The serial log is the
evidence; the kernel is correct, the script's expectations were
wrong.)

## 2. M2 — `dracnet` Rust crate — DONE 2026-11-25

`crates/dracnet` (lib + binary, no external crates; netlink via own
FFI — same rule as dracinit/dracdev/dracdisk).

**DHCP/DNS packet layer DONE 2026-11-25:** `dhcp.rs`
(DISCOVER/REQUEST builders, strict `parse_message`/`parse_lease`) +
`dns.rs` (query builder, `parse_response` with bounded
compression-pointer decoding) + `tests/fuzz_parsers.rs` (6,000
mutated inputs, 0 panics). VPS: dracnet **37/37** + fuzz 2/2, fmt
clean; workspace **336 passed / 0 failed**.

**Profiles / `dracwall` / `dractime` DONE 2026-11-25:** `profile.rs`
(strict `/etc/dracnet/*.conf` parser + `apply()` via netlink;
`dracnet profile list/show/apply`), `wall.rs` (default-deny inet
ruleset, SSH 5/min rate-limit, structural validation, `nft -c`
before `nft -f`; `dracnet wall show/apply`), `time.rs` (SNTP
request/parse, `settimeofday` FFI; `dracnet time query/set`). VPS:
dracnet **71/71** + fuzz 2/2, fmt clean; workspace **370 passed /
0 failed / 3 ignored**. Live smoke: `time query pool.ntp.org`
offset +0.000829 s, delay 0.147 s; generated ruleset passes root
`nft -c` (unprivileged `nft -c` exits 1 with no diagnostic on the
VPS host — `apply` now says so). Sysroot dracnet 731,128 B. M2 DONE.

## 3. M3 — external tools build chain — DONE 2026-11-26

From source, pinned + hash-verified (13 tarballs, ~30 MB,
`build/phase5/fetch-network-tools.sh`, FETCH-EXIT=0):

| Package | Version | SHA256 (first 12) |
|---|---|---|
| iproute2 | 6.18.0 | 6ba520e1975e… |
| libmnl | 1.0.5 | 274b9b919ef3… |
| libnftnl | 1.3.2 | c97abc3409f8… |
| nftables | 1.1.7 | a6fbf060d8d4… |
| libnl | 3.12.0 | fc51ca7196f1… |
| wpa_supplicant | 2.12 | 08e23937e16d… |
| wireguard-tools | 1.0.20260223 | af459827b80b… |
| dropbear | 2026.94 | e098034a8436… |
| mbedtls | 3.6.8 | bc54b818e87f… |
| openvpn | 2.7.8 | c070d1d2440b… |
| libedit | 20260512-3.1 | 432d5e7ea8b0… |
| elfutils | 0.196 | fd5cc6b77ad6… |
| libcap-ng | 0.8.5 | e4be07fdd234… |

**Decisions (M3a):** SSH = **dropbear** — full SSH server + client,
bundles its own crypto, no OpenSSL build; the VPS disk budget
(3.6 GB free) cannot afford OpenSSL, and dropbear is a legitimate
upstream configuration, not a stub. OpenVPN = **2.7.8 + mbedTLS
3.6.8** (2.7 is the current stable line). wpa_supplicant =
**internal TLS** (`CONFIG_TLS=internal`; covers WPA2-Personal +
EAP-TLS/PEAP/TTLS). **No OpenSSL anywhere in M3** — nothing else
needs it. These are recorded decisions, not debt.

**Build chain M3B1–M3B5 (five runs, all faults diagnosed + fixed,
details in the design doc):** libmnl `.la` path fix; iproute2
`CC` handling + libelf via `PKG_CONFIG_LIBDIR` (elfutils 0.196
built first); mbedtls `SHARED=1`; openvpn libcap-ng + `--disable-
plugin-auth-pam` (PAM is Phase 7's job; dracOS authenticates
OpenVPN by certificate, not PAM); wpa_supplicant internal-crypto
gaps — **SAE (WPA3-Personal), EAP-PWD, DPP/DPP2 and OWE are
DISABLED** (the internal backend defines none of the
`crypto_bignum_*`/`crypto_ec_*` symbols they need). Scope
consequence, recorded as debt (§10): **no WPA3-SAE and no OWE** —
both need a real crypto backend (OpenSSL/wolfSSL); WPA2-Personal
+ EAP-TLS/PEAP/TTLS work. Also fixed: the dropbear step printed
the generated host key (binary) into the build log — now prints
only its byte count.

**M3B5 (run 5) EXIT=0 2026-11-26 ~01:54 UTC — M3 COMPLETE.** All
11 tools staged and sysroot-only verified under the loader:
nftables v1.1.7, ip/tc iproute2-6.18.0, wg v1.0.20260223, OpenVPN
2.7.8 (mbed TLS 3.6.8), wpa_supplicant v2.12 (+ wpa_cli,
wpa_passphrase), dropbear/dbclient/dropbearkey; sysroot libs
libmnl/libnftnl/libnl-3/libnl-genl-3/libmbedtls/libmbedx509/
libmbedcrypto + libelf 0.196 + libcap-ng 0.8.5. Disk 3.5 GB free
(93%).

## 4. M4 — QEMU integration — DONE 2026-11-26

QEMU user-net DHCP (built-in 10.0.2.0/24 server), DNS via the host
resolver, `dracwall` default-deny, SSH login via hostfwd, WireGuard
guest↔host tunnel, SNTP against the host. All five scenarios green:

| Scenario | Result |
|---|---|
| dhcp-dns | 21/21, exit 0 |
| wall | 31/31, exit 0 (run 3) |
| ssh | 20/20, exit 0 |
| wireguard | 26/26, exit 0 (run 3) |
| sntp | 21/21, exit 0 |

**M4a:** `dhcp::exchange` (DISCOVER→OFFER→REQUEST→ACK, one xid,
3 attempts per stage, 5 s recv timeout, NAK aborts at once) +
`dhcp::obtain` (MAC via netlink); `dns::resolve`/`resolve_timeout`
(A query, reply-id check, 2 attempts per address) +
`first_nameserver()`; `profile::apply` for `mode = dhcp` installs
the leased address, default route and lease DNS; CLI gains
`dracnet dhcp <if>` and `dracnet dns <name> [server]`; profile
apply writes `/etc/resolv.conf`. VPS: dracnet **77/77 lib + 2/2
integration**, 0 warnings, fmt clean
(`build/phase5/verify-dracnet-m4a.sh` ALL PASS). **Prerequisite
found:** nothing mounted `/dev/pts` in the guest, so dropbear
could not allocate ptys until dracinit mounts devpts at boot.
(Correction: no kernel change needed — 6.18 has no
`CONFIG_DEVPTS_FS` symbol; devpts builds whenever
`CONFIG_UNIX98_PTYS=y`, already set.)

**Real bugs found by the scenarios and fixed (details in the
design doc):**
1. **Mutating netlink requests lacked `NLM_F_REQUEST`** — all six
   (`link_set_up`, `link_set_mtu`, `addr_add/del`, `route_add/del`)
   sent `NLM_F_ACK` only; the kernel ACKs error 0 but silently does
   not apply the change (proved by strace on the VPS host).
   Fix: `netlink::build_mutation_request()` always sets
   `NLM_F_REQUEST | NLM_F_ACK`, used by all six call sites, with a
   regression test asserting the flags.
2. **`first_nameserver()` aborted on the resolv.conf comment
   line** — it used `?` on `strip_prefix("nameserver")`, so the
   `# generated by dracnet` header returned `None`. Fix: pure
   `first_nameserver_in(text)` skips comments/blanks/unparsable
   lines, first valid nameserver wins, unit-tested on the exact
   rendered output.
3. **dracinit never brought `lo` up** — the kernel leaves loopback
   DOWN; guest `dbclient` to 127.0.0.1 timed out with ETIMEDOUT.
   Fix: `dracinit::sys::bring_up_loopback()` (ioctl SIOCSIFFLAGS,
   IFF_UP) at boot after the devpts mount; driver check matches
   `LOOPBACK,UP` in the flags, not the state word (iproute2
   reports loopback as `state UNKNOWN` even when up).
4. **Rootfs SSH layout broken two ways** — the test private key
   `cp` ran unprivileged AFTER `chown 0:0` + `chmod 700` made
   `/root/.ssh` root-only (died with Permission denied, no
   `set -e`, build printed "installed" anyway); and `/root` +
   `/home/drac` shipped as 2775 owned by uid 1000, so dropbear
   refused ALL pubkey auth. Fix: `sudo cp` for the key,
   `chown 0:0`/`700` for `/root`, `chown 1000:1000`/`755` for
   `/home/drac`, plus staging + packed-archive assertions. Found
   en route: numeric `chmod` does NOT clear the setgid bit on
   directories (GNU coreutils 8.32: `chmod 700` on a 2775 dir
   yields 2700) — the script now clears it explicitly.
5. **dbclient cannot read OpenSSH PEM keys** ("String too long") —
   the rootfs now also installs a dropbear-format copy
   (`dropbearconvert openssh dropbear`) at
   `/root/.ssh/id_dropbear`.
6. **`nft -f` APPENDS to an existing chain instead of replacing
   it** (verified on the VPS host with a scratch table). Fix:
   `wall::apply_with_nft` now runs `nft -c -f` (check), then
   `nft flush table inet dracwall`, then `nft -f`.
7. **M4b wireguard run-2 failure was a HOST firewall cause, not a
   dracOS bug** — the VPS UFW (INPUT default DROP + final REJECT)
   ACCEPTs only loopback, established traffic and TCP/22; the
   decrypted NTP packet arriving on wgtest was rejected with ICMP
   host unreachable (host pcap proof). Fix in the DRIVER, not the
   product and not the host firewall (untouched — no rule added):
   the tunnel-traffic check is now a TCP banner read through the
   tunnel (`SSH-2.0-OpenSSH_8.9p1 Ubuntu-3ubuntu0.18`). Restoring
   an SNTP-over-tunnel check would need an owner UFW decision.

**M4 COMPLETE 2026-11-26** — all five scenarios green. Next: M5.

## 5. M5 — Wi-Fi — DONE 2026-11-26

QEMU has no Wi-Fi radio, so this milestone verifies config parsing,
profile handling and the wpa_supplicant control interface only; a
real-radio test is owner-side debt (same class as the Pi
real-hardware check, plan §12.5).

**Crate DONE:** `crates/dracnet/src/crypto.rs` (SHA-1 + HMAC-SHA1 +
PBKDF2-HMAC-SHA1, pure Rust) and `src/wifi.rs` (`WifiNetwork`,
`wpa_supplicant.conf` rendering with the PSK derived as hex — the
passphrase is never stored or printed, `WpaCtrl` Unix-datagram
control-interface client, strict `STATUS`/`SCAN_RESULTS`/
`LIST_NETWORKS` parsers, `connect()` add/set/enable flow). CLI
`dracnet wifi status|scan|scan-results|list|genconf|connect|
disconnect`. Verify `build/phase5/verify-dracnet-m5.sh` **23/23
ALL PASS** (fake daemon `build/phase5/fake-wpa-supplicant.py`
logs the exact `SET_NETWORK psk=<hex>` + `ENABLE_NETWORK 0`
sequence). dracnet **98/98 lib + 2/2 fuzz**; workspace **399
passed / 0 failed / 4 ignored**, 0 warnings. PSK vectors
cross-checked with Python hashlib and the M3-built
`wpa_passphrase` (both agree).

**QEMU scenario DONE — run 5, 38/38 PASS, EXIT=0.** Kernel rebuilt
with `MAC80211_HWSIM` (config-kernel-wifi.sh + build-kernel-wifi.sh,
commit f6ef24d); driver `build/phase5/test-m5-boot.py` boots with
`mac80211_hwsim.radios=2`, real wpa_supplicant +
`dracnet wifi status/list/scan/scan-results`, `wpa_cli`
cross-check, disconnect/connect cycle, genconf 64-hex PSK check.
No association expected (no AP in the simulated medium) — the
control-interface path is what is proven. Run 3 (22/23) failed the
wpa_supplicant start RC=255 on a driver double-send (send_marked
resent after a slow char-by-char echo; the duplicate instance died
on the live control socket); fixed by a 10 s echo wait + judging
the start by outcome. Run 4 (36/38) exposed two real dracnet bugs,
both fixed and unit-tested: `wifi connect` ADD_NETWORK-ed a
duplicate network on every call (now reuses the network already
configured for the SSID) and `wifi status` printed no interface
(now prints interface=<iface> first). Also fixed: the m5b sysroot
build failed on a missing `use std::io` in dracinit (E0433) — the
/var/run fix had been 'unit-tested' without ever compiling the
binary. Lesson recorded: a fix is not tested until the binary that
ships it builds and its tests run.

**Lesson (M5 run 1):** a crate verified on the host build is NOT in
the guest until the sysroot target is rebuilt
(`build/phase3/build-sysroot.sh build`) AND the rootfs is rebuilt.
The p5m4 image carried the M4-era dracnet (no `wifi` subcommand)
and the first scenario run failed every wifi check on usage errors
— diagnosed by `strings` on the extracted initrd binary. Always
verify the sysroot binary carries a new subcommand before running
its QEMU scenario.

## 6. M6 — VPN clients + profiles + captive-portal detection + offline mode — DONE 2026-11-26

**M6a DONE:** `crates/dracnet/src/vpn.rs` (`VpnProfile` strict
parser — 44-char base64 keys validated to decode to 32 bytes,
`render_wg_conf` for `wg setconf`, `VpnCtl` up/down/status via
the M3 `wg` binary; `up` mirrors the M4-proven sequence: netlink
`link_add_wireguard` → `wg setconf` (0600 temp file, deleted
after) → address → one route per allowed-ips → link up; `down`
deletes the interface) + `link_add_wireguard` / `link_del`
netlink ops + `crates/dracnet/src/portal.rs` (plain-HTTP probe,
`classify`: 2xx/4xx/5xx or same-host 3xx = Online, cross-host
redirect or 200-without-expected-marker = Portal, DNS/connect/
timeout = Offline; HTTPS out of scope — no TLS stack, recorded as
debt). CLI: `dracnet vpn show|genconf|up|down|status [if]`,
`dracnet portal <url> [--expect MARKER] [--timeout SECS]` (exit 0
only when Online). Verify `build/phase5/verify-dracnet-m6a.sh` +
fake portal server `build/phase5/fake-portal-server.py`.

**Incident this run (my error, same as the M4b one):** a
multi-source rsync scattered the crate into the VPS repo root —
overwrote `~/dracos/Cargo.toml` with the dracnet manifest, created
stray `~/dracos/src/` + `~/dracos/tests/`. Repaired this run:
workspace Cargo.toml restored from local (md5-verified), strays
removed, the two scripts moved to `build/phase5/`. The hard rule
stands and I broke it twice now: **one rsync per destination,
always with the full dest path — never two sources into a bare
directory.**

**M6b DONE — offline mode + profile switching:**
`profile::teardown` (flush addresses, delete userspace routes via
the interface, link down; loopback refused) + `apply()` now starts
with teardown, so every apply is a real switch (static→DHCP/
static→static leaves no stale address or route; `mode = off` is
teardown alone). New `offline.rs`: `dracnet offline on`
(WireGuard tunnels deleted via `vpn::list_interfaces` + `down`,
every other non-loopback interface torn down, Wi-Fi disconnected
best-effort, loopback untouched, firewall NOT touched — nft rules
are independent of link state), `offline off` (re-applies every
profile in `/etc/dracnet` except `mode = off`; one bad profile
fails the run but does not block the good ones; VPN tunnels stay
down until `vpn up`), `offline status` (per-interface up/down +
offline yes/no + firewall line). No on-disk offline flag — state
is derived from the kernel. CLI `dracnet offline on|off|status`.
Verify `build/phase5/verify-dracnet-m6b.sh`: **55/55 PASS** — live
tests in a throwaway netns `dracnet-m6b` (never on the host's own
interfaces: `offline on` would take down eth0 and the live VPN
with it). **Two real bugs found and fixed this run (both
pre-existing, in M2's netlink layer, never exercised until now):**
(1) `route_add` sent protocol 2 with a "RTPROT_BOOT" comment — 2
is RTPROT_KERNEL, so our routes showed as "proto kernel"; now
RTPROT_STATIC (4), like `ip`. (2) `route_del` sent protocol 2 /
type UNICAST — the kernel only matches a delete whose
protocol/type are the UNSPEC wildcard (proven by strace of
`ip route del`); now protocol/type 0. (3) teardown skipped
kernel-owned routes (`RTPROT_KERNEL` — connected, multicast
ff00::/8, local): deleting ff00::/8 returns ESRCH; `Route` gained
a `protocol` field to tell them apart. New regression checks in
the verify script: route add/del round-trip on dracnet-added and
ip-added routes. Sysroot dracnet 927,472 B, `offline` verified in
the sysroot binary.

**M6 DONE — QEMU scenario run 2, 87/87 PASS, M6-EXIT=0** (driver
`build/phase5/test-m6-boot.py`, image
`initramfs-p5m6-6.18.65-dracos.cpio.gz` 29,274,117 B / 614
entries; rootfs builder `build/phase5/build-rootfs-m6.sh`). Run 1
(81/85) found a REAL dracwall bug: the default wall dropped DHCP
OFFERs — broadcast 10.0.2.2:67 → 255.255.255.255:68 never matches
`ct state established` (conntrack cannot reverse the broadcast
tuple) — so `offline off` failed EAGAIN while the kernel logged
"dracwall drop" on the OFFER (serial-log proof). Fix: system rule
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
unaffected since dracinit mounts them at boot). Run 2 proves: DHCP
10.0.2.15 + static↔DHCP switching (stale address gone both ways),
portal 204/302/200±marker/dead-port, VPN up + tunnel banner +
handshake + status, offline on (wg0 deleted, eth0 down, dracwall
stays) + offline off (DHCP back, DNS works, VPN stays down until
explicit `vpn up`).

## 7. M7 — gate — DONE 2026-11-26

**Gate infrastructure:** `crates/dracnet/tests/fuzz_parsers_m7.rs`
(7 tests, 21,000 mutated inputs: profile + VPN-profile + wifi
STATUS/SCAN_RESULTS/LIST_NETWORKS + portal URL + SNTP reply +
portal classify + wall `validate_script` with the required-lines
invariant; local 7/7, fmt clean) +
`build/phase5/test-m7-boot.py` (scenarios `breakit` / `powercut`,
reusing the M4 driver) + `build/phase5/run-m7-gate.sh`
(workspace → fmt → fuzz M2 → fuzz M7 → sysroot build+verify →
rootfs repack → breakit → powercut) + `fake-portal-server.py`
slow mode (20 s before answering, for the killed-probe case).

**Real finding fixed before the gate run (code inspection):**
profile-name path traversal. `dracnet profile show/apply` and
`dracnet vpn show/genconf/up` (plus `wifi connect/genconf`) built
the path as `dir.join(format!("{name}.conf"))` with no validation,
so `dracnet profile show ../../../etc/dracnet/eth0` read an
arbitrary `.conf` file and `dracnet vpn genconf` with the same
trick printed a private key. Fix: `profile::valid_profile_name`
+ `profile::profile_path` (plain stem only: `[A-Za-z0-9_.-]`,
not `.`/`..`, no `/`, no NUL) used at all 7 call sites in
`main.rs`, with unit test `profile_path_rejects_traversal`. The
break-it driver carries the traversal names as regression checks.
Note: the 6 local-only lib failures (dhcp/dns fake-server + live
NTP tests) are pre-existing sandbox failures — verified identical
on the clean tree — the VPS gate run is the arbiter.

**Gate runs (all in screen, logs `build/phase5/m7-gate*.log`):**
- **Run 1 (09:21–09:36 UTC): M7-GATE-EXIT=1** — workspace 0,
  fmt 2, fuzz-m2 0, fuzz-m7 0, sysroot-build 0, sysroot-verify 0,
  rootfs 0, breakit 1, powercut 0. Triage: all 3 failures were
  TEST bugs, no code bug. (1) fmt EXIT=2: `cargo fmt --check
  --workspace` is invalid — cargo fmt takes no `--workspace`
  flag; fixed to `cargo fmt --all --check`. (2) breakit "SSH is
  rate-limited": the rule IS present — nft lists a limit rule
  with its implicit burst (`limit rate 5/minute burst 5 packets
  accept`), so the test's exact rendered string never appears
  verbatim; grep now matches up to the rate. (3) breakit
  "widened ruleset still rate-limits SSH": `wall show --tcp 80`
  drops SSH BY DESIGN — `--tcp` replaces the allow list
  (M4-established); widened check now uses `--tcp 22,80` and
  also asserts `tcp dport { 80 } accept`.
- **Run 2 (~09:41–09:54 UTC): M7-GATE-EXIT=1** — every step 0
  except breakit 1 (162/163 checks), powercut 0 (23/23 at the
  time). Triage: single failure "kill -9 of a DHCP re-apply
  loop" is a TEST bug — `pkill -9 -f "profile apply eth0"`
  matches the FULL command line, and the outer `bash -c` argv
  contains the script text itself, so pkill SIGKILLed its own
  shell (serial log: RC=137, CHURN_KILLED never printed).
  Post-kill state healthy (lease at most once PASS, fresh apply
  exactly once PASS). Fix: `pkill -9 -x dracnet` (process name
  only; the `-f` bracket trick cannot work here because the
  for-loop body itself contains the literal text). Commit
  bb83748.
- **Run 3 (~09:56–10:08 UTC): M7-GATE-EXIT=1** — every step 0
  except breakit 1 (162/163 checks), powercut 0. The run-2 pkill
  fix verified: "kill -9 of a DHCP re-apply loop" now PASSES.
  Triage: single failure "good vpn show never prints the private
  key" is a TEST bug — the fixture used KEY44 for BOTH
  private-key and peer-public-key, and `vpn show` legitimately
  prints the peer public key (labelled `peer`; vpn.rs
  `describe()` omits the private key by design, and the crate's
  own unit test uses distinct keys). Serial log proves it: the
  printed line is `vpn good: ... peer AAAA...= ...` — a public
  key, never the private key. Run 2 passing was echo-filter
  timing luck. Fix: distinct PEER44 (`B`*43+`=`, valid 32-byte
  key) for the peer, plus a new check that the peer key IS
  printed, so the test now proves it distinguishes the two.
  Commit 13c4bbd.
- **Run 4 (~10:10–10:25 UTC): M7-GATE-EXIT=0 — GATE PASSED.**
  workspace 0, fmt 0, fuzz-m2 0, fuzz-m7 0, sysroot-build 0,
  sysroot-verify 0, rootfs 0, breakit 0, powercut 0.
  **164/164 checks pass, 0 failures** — breakit 125/125,
  powercut 39/39 (two boots: churn + SIGKILL mid-lease, then
  clean re-acquire).

## 8. Build / test evidence summary (final verification, gate run 4)

- Workspace release tests: **422 passed / 0 failed / 4 ignored**
  (`cargo test --release --workspace` on the VPS toolchain).
- `cargo fmt --all --check`: clean.
- Fuzz M2 (DHCP/DNS parsers): **2 tests, 6,000 mutated inputs,
  0 panics.**
- Fuzz M7 (profile / VPN-profile / wifi / portal-URL / SNTP /
  portal-classify / wall-validate): **7 tests, 21,000 mutated
  inputs, 0 panics.**
- Sysroot rebuild + verify: EXIT=0; shipped dracnet 927,504 B;
  chroot smoke: `dracnet link` + nft 1.1.7 + ip + wg + openvpn
  2.7.8 + wpa_supplicant 2.12 + `dracnet wall show` all run.
- Rootfs repack: 614 entries, 66 MB; initramfs
  `initramfs-p5m6-6.18.65-dracos.cpio.gz` **29,273,907 B**.
- Breakit (malformed input, corrupt profiles, killed dracnet,
  firewall bypass, panic sweep): **125/125 PASS**, no Rust panic
  in either serial log.
- Powercut (SIGKILL mid-lease / mid-apply, clean re-acquire):
  **39/39 PASS** — exactly one 10.0.2.15/24 lease, default route,
  DNS works, resolv.conf correct, offline status no, clean
  poweroff.
- Milestone QEMU totals this phase: M4 21+31+20+26+21 = 119,
  M5 38/38, M6 87/87.
- Image audit (this run): **0 setuid/setgid entries** in the
  614-entry p5m6 image (`cpio -tv` scan).
- Local-only note: 6 lib-test failures on the local sandbox
  (dhcp/dns fake-server + live NTP) are pre-existing and identical
  on the clean tree; the VPS gate is the arbiter and it is green.

## 9. Cybersecurity review (gate, 2026-11-26)

Method: targeted CVE searches per pinned component (2026-11-26) +
direct verification in the shipped artefacts (guest `/proc/config.gz`,
the p5m6 image contents, dracnet source) — not version arithmetic
alone. Where the kernel source tree was unavailable (cleaned after
the build to save disk), the pin itself is the evidence: dracOS
builds from the pristine 6.18.65 tarball, pinned + hash-verified in
Phase 1, so a fix released in ≤ 6.18.65 is in the tree by
construction; guest `/proc/config.gz` then confirms what is
compiled in.

**Kernel 6.18.65 — all checked CVEs fixed in this pin:**
- CVE-2026-98432 (IPv4 TCP handshake UAF, CVSS 9.8, remote root
  demonstrated by Anthropic) — fixed in 6.18.56; 6.18.65 is past
  it. Belt-and-braces, guest-verified: `CONFIG_MPTCP` is unset, so
  the reliable-exploit path (MPTCP listener) does not exist in the
  guest at all.
- CVE-2026-23111 (nf_tables catchall UAF, CVSS 7.8, local root,
  public PoC) — fixed in 6.18.10; 6.18.65 is past it. The exploit
  path also needs unprivileged user namespaces; guest-verified:
  `CONFIG_USER_NS` is unset.
- CVE-2026-64150 (nft_inner lock-ordering crash, CVSS 9.8) —
  fixed in 6.18.34; 6.18.65 is past it. Guest-verified:
  `CONFIG_NFT_INNER` is unset — the code is not compiled in.
- CVE-2026-99059 (WireGuard noise handshake race, CVSS 7.7) —
  fixed in 6.18.58; 6.18.65 is past it.
- CVE-2026-99285 (nft_byteorder multi-register support removal,
  published 2026-11-10) — fix presence in 6.18.65 NOT verified
  from source (tree cleaned after the build). Not triggerable by
  dracOS: `dracwall` generates no byteorder expressions, so no
  dracOS ruleset can reach the code. Recorded as an open item
  (§10): re-verify at the next kernel rebuild.
- CVE-2026-90061 (nf_tables dynset/newsetelem expression-clone
  refcount imbalance) — local only, requires CAP_NET_ADMIN to
  configure sets; dracnet never uses dynset or connlimit, and no
  PoC exists. Not reachable via dracOS's nft usage (root-only
  `dracnet wall apply`).

**wpa_supplicant 2.12:**
- CVE-2026-78807 (PMKSA validation bypass, CVSS 7.1) — affects
  versions before 2.12; **fixed in 2.12, our pin**.
- CVE-2026-137307 (EAP-FAST auth bypass, published 2026-11-26,
  CVSS 4.0 2.3) — affects 2.7–2.12 **with the wolfSSL backend
  only**. dracOS builds with `CONFIG_TLS=internal`, not wolfSSL,
  and EAP-FAST is outside the verified scope
  (WPA2-Personal + EAP-TLS/PEAP/TTLS). Not applicable.

**OpenVPN 2.7.8:**
- In-pin fixes: CVE-2026-84790 (NULL bytes in certificate
  subjects), CVE-2026-88964 (domain_search_list underflow),
  CVE-2026-84256 (win32 cmd.exe expansion) — all fixed in 2.7.8.
- CVE-2026-115342 (argument injection) + CVE-2026-121720
  (privileged-service env-var code execution, CVSS 8.8) — both
  **Windows-only** (interactive service / Windows MSI). dracOS is
  Linux; OpenVPN runs as a Linux daemon with no Windows service.
  Not applicable. Fix version 2.7.9 exists — recorded as
  maintenance debt (§10).

**Dropbear 2026.94:**
- NVD lists **0 CVEs** for 2026.94. CVE-2026-3706 (Ed25519 range
  check), CVE-2025-47203 (dbclient multihop command injection),
  CVE-2025-14282 (Unix-socket forwarding as root), CVE-2026-35385
  (scp permission sanitization) — all fixed in ≤ 2026.90; 2026.94
  is past all of them.
- NEW, no CVE assigned: unix-socket forwarding restriction bypass
  (disclosed 2026-11-13, researcher "knell"; all releases through
  2026.94 affected, **no fixed release exists**). A key restricted
  with `permitopen`/`permitlisten` can still open unix sockets the
  account can reach (scored 9.9 when the account reaches a Docker
  or database socket). Not exploitable in dracOS as shipped:
  dracOS issues no restricted keys (no `permitopen`/
  `permitlisten` anywhere) and the image has no Docker and no
  database sockets. Recorded as debt (§10): when Phase 7
  introduces restricted keys, add `no-port-forwarding` to every
  restricted key (or disable stream forwarding at build time).

**Mbed TLS 3.6.8 — the November 2026 advisory batch is all fixed
in this pin:** CVE-2026-93776 (cross-SNI session-resumption
client-auth bypass), CVE-2026-93831 (TLS 1.2 resumption protocol-
version check), CVE-2026-115488 (OOB read on renegotiation
buffer resize), CVE-2026-90475 (CRL-append UAF), CVE-2026-93842
(EC private-key timing), CVE-2026-90470 (URI vs DNS-wildcard SAN
type confusion), CVE-2026-93843 (TLS 1.3 transform resource
leak), CVE-2026-90469 (ECJPAKE OOB write), CVE-2026-50582
(PKCS#5 iteration-count DoS), CVE-2026-93777, CVE-2026-116375 —
**all addressed in 3.6.8**, the version dracOS ships. Note on
CVE-2026-93776: the advisory also requires applications to
isolate resumption state across virtual hosts; OpenVPN-as-client
does no SNI virtual-host resumption, so the app-side condition
does not arise.

**nftables 1.1.7 / iproute2 6.18.0 / libnl 3.12.0 /
wireguard-tools 1.0.20260223 / libmnl 1.0.5 / libnftnl 1.3.2:**
no CVE found for these pins in targeted searches on 2026-11-26
(stated as a search result, not a guarantee of none existing).

**dracnet's own code (verified this phase):**
- Profile-name path traversal — FOUND by code inspection and
  FIXED this phase (§7): `profile::profile_path` plain-stem
  validation at all 7 call sites; gate break-it carries the
  traversal names as regression checks (all fail closed).
- Private key handling — `vpn show` never prints the private key
  (gate-proven this run: the output carries the peer public key
  labelled `peer`, the private key absent — new check "prints
  the peer public key" proves the test distinguishes the two);
  `vpn genconf` writes the key only into the WireGuard conf it
  is asked to render (its documented purpose); `vpn up` passes
  the conf via a 0600 temp file deleted after use.
- Firewall — `wall::apply_with_nft` runs `nft -c -f`, flushes
  the table, then `nft -f` (fail-closed); `validate_script`
  enforces required lines (fuzzed, 3,000 inputs); user `--tcp`
  values are validated (break-it refuses bad values); SSH
  rate-limited 5/min; the DHCP-reply rule is a system rule in
  every config, not a user port.
- Parsers — DHCP/DNS/SNTP/profile/VPN-profile/wifi/portal-URL
  parsers are strict, bounded, and fuzzed: **27,000 mutated
  inputs, 0 panics** across fuzz-m2 + fuzz-m7.
- Wi-Fi — PSK derived by PBKDF2-HMAC-SHA1 and rendered as hex;
  the passphrase is never stored or printed; control interface
  via a Unix datagram socket.
- Portal probe — plain HTTP only, operator-supplied URL, with
  timeout; no TLS stack, no credential handling. (SSRF is not
  applicable: this is a local operator tool, not a
  network-reachable fetcher.)
- Offline mode — firewall untouched (fail-closed), VPN stays down
  until explicit `vpn up`, loopback untouched, no on-disk flag
  (state derived from the kernel).
- Image hygiene — **0 setuid/setgid binaries** in the p5m6 image
  (verified this run); no passwords or API keys in the git tree
  (only `.keys/dracos-repo-signing.key`, Phase 0, 600,
  gitignored); test-image credentials (root `dracos`, passwordless
  `drac`) remain test-image only (real password policy is Phase
  7, PAM); no telemetry, no licensing/activation anywhere.

**Carried from Phase 4 (unchanged):** glibc 2.44 has 5 CVEs, none
exploitable as shipped (upgrade to 2.45 is maintenance debt);
xfs_admin CVE-2026-108472 has no upstream fix yet (not setuid,
not invoked by any dracOS component).

## 10. Completeness debt (new in Phase 5)

- **No WPA3-SAE and no OWE** — wpa_supplicant's internal TLS
  backend defines none of the `crypto_bignum_*`/`crypto_ec_*`
  symbols SAE/OWE need. Needs a real crypto backend
  (OpenSSL/wolfSSL) — an owner decision, not a silent stub.
  WPA2-Personal + EAP-TLS/PEAP/TTLS work.
- **HTTPS captive-portal detection out of scope** — dracnet has
  no TLS stack; `dracnet portal` is plain HTTP only.
- **CVE-2026-99285 (nft_byteorder)** — fix presence in 6.18.65
  not verified from source (kernel tree cleaned after the build
  to save disk). Not triggerable by dracwall rulesets. Re-verify
  at the next kernel rebuild; keep the kernel source tree until
  the review is done, or re-fetch it for the check.
- **OpenVPN 2.7.9** — upgrade when convenient; the two CVEs it
  fixes are Windows-only, so this is maintenance, not urgent.
- **Dropbear restricted-key hardening** — when Phase 7 introduces
  `permitopen`/`permitlisten` keys, add `no-port-forwarding` to
  every restricted key (unix-socket forwarding bypass, no CVE,
  no fixed release).
- **Real Wi-Fi radio test and real Pi boot** remain owner-side
  checks (plan §12.5).
- **Carried debt (not gate-blockers):** glibc 2.44 CVEs + xfs_admin
  CVE-2026-108472 (Phase 4); dracsh input-window race (Phase 3,
  drivers work around it with `wait_prompt()`/resend); guest
  terminfo db (Phase 4); KEXEC=y in the dev kernel config,
  unsigned kernel modules, audit subsystem disabled (Phase 1);
  services run as root in Core (Phase 7 hardening); no
  fork-bomb / process-count guard (Phase 3); /dev/pts not mounted
  in the guest; getty-tty1 first attempt can fail ENOENT before
  coldplug finishes (dracinit restarts in 1 s); bash 5.3 base
  release, no upstream patches applied; licence decision still
  open (workspace Cargo.toml declares GPL-3.0-or-later
  provisionally).

## 11. Disk / environment at phase end

- VPS disk: **3.2 GB free (93% used)** — the binding constraint
  remains acute. Kernel source tree cleaned after the build;
  M1–M6 initramfs images kept on the VPS as test evidence. The
  Phase 0 cleanup question (nxtsOS/VPN/Android SDK) is still
  owner-gated and untouched.
- WireGuard verified untouched this run: wg0 + wg1 up
  (interfaces listed; `wg show` needs privileges the ubuntu user
  lacks — the interfaces being up is the check that matters).
- Build screen sessions from this phase (`dracos-m7-gate`,
  `dracos-m7-gate2/3/4`, `dracos-kernel-p5wifi`, `dracos-network-
  m3b*`, `dracos-m6a-verify4`, `dracos-sysroot-m5b`,
  `dracos-m5-boot2`, `dracos-p5-configcheck`) — the gate screens
  have exited; stale detached screens from earlier milestones
  remain and can be reaped.
- One SSH drop observed this run (remote host closed the
  connection mid-wait, ~273 s into a polling loop); the gate
  itself runs in screen and was unaffected — reconnect and re-check
  is the standing practice.

## 12. Gate verdict

Build ✓ (workspace release 422/0, sysroot build, rootfs-m6 packs
cleanly, 0 warnings) · Functional tests ✓ (host 422/422, QEMU
M4 119 + M5 38/38 + M6 87/87) · Break-it ✓ (fuzz 27,000 inputs
0 panics, breakit 125/125, powercut 39/39) · Security review ✓
(findings as debt above) · Report ✓ · Commit ✓ (see git log).

**Phase 5: DONE** — Networking complete: kernel with
WireGuard/nftables/TUN, all network tools built from source,
`dracnet` (netlink, DHCPv4, DNS, SNTP, profiles, `dracwall`,
Wi-Fi, WireGuard VPN, captive-portal detection, offline mode)
verified in QEMU including DHCP/DNS exchange, firewall
default-deny + SSH rate-limit + DHCP-reply rule, SSH login,
WireGuard tunnel, SNTP, Wi-Fi control interface via hwsim, VPN
up + portal classification + offline on/off, and a power-cut
mid-lease with clean re-acquire. Next: Phase 6 — Package
management (`dracpkg`, .drac format, signed repository) (plan
§10) via watchdog.
