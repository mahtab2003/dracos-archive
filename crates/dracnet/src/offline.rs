//! Offline mode (Phase 5, M6b).
//!
//! `dracnet offline on` takes the machine off the network: every
//! WireGuard tunnel is deleted, every other non-loopback interface
//! is torn down (addresses flushed, routes removed, link down) and
//! any associated Wi-Fi is disconnected. Loopback is never touched.
//! The firewall is **not** touched — the dracwall nftables rules
//! live independently of link state, so they keep filtering while
//! the machine is offline (that is the point: offline must not
//! silently drop the firewall).
//!
//! `dracnet offline off` restores the network by re-applying every
//! profile in `/etc/dracnet` (except `mode = off` ones, which
//! describe interfaces that stay down). VPN tunnels are **not**
//! restored automatically — a tunnel is explicit state and comes
//! back with `dracnet vpn up <name>`.
//!
//! There is no on-disk offline flag: `is_offline` derives the
//! state from the kernel (no non-loopback interface up), so a
//! reboot or a crashed dracnet can never leave a stale flag behind.

use crate::profile::{self, Applied};
use crate::{profile::Mode, Netlink};
use std::io;
use std::path::Path;
use std::process::Command;

/// Take the machine offline. Returns the actions taken, in order.
pub fn set_offline(nl: &mut Netlink) -> io::Result<Vec<String>> {
    let mut actions = Vec::new();
    // WireGuard tunnels first: deleting the interface drops the
    // routes its allowed-ips added.
    let wg_ifaces = crate::vpn::list_interfaces()?;
    let links = nl.list_links()?;
    for iface in &wg_ifaces {
        crate::vpn::down(nl, iface)?;
        actions.push(format!("vpn {iface} down (interface deleted)"));
    }
    for link in &links {
        if link.is_loopback() || wg_ifaces.iter().any(|w| w == &link.name) {
            continue;
        }
        // Wi-Fi: ask wpa_supplicant to disconnect. No daemon (or no
        // control socket) means nothing is associated, so any error
        // here is ignored — the link teardown below is what matters.
        if let Ok(ctrl) = crate::wifi::WpaCtrl::open(&crate::wifi::WpaCtrl::ctrl_dir(), &link.name)
        {
            let _ = ctrl.disconnect();
        }
        actions.append(&mut profile::teardown(nl, &link.name)?);
    }
    Ok(actions)
}

/// Restore the network by re-applying every profile in `dir`
/// (except `mode = off` ones). One bad profile must not hide the
/// rest: returns the profiles that applied (with what each did) and
/// the failures separately, so the caller can report both and exit
/// non-zero when anything failed.
pub fn restore(nl: &mut Netlink, dir: &Path) -> (Vec<(String, Applied)>, Vec<(String, String)>) {
    let mut applied = Vec::new();
    let mut failures = Vec::new();
    let entries = match profile::load_dir(dir) {
        Ok(e) => e,
        Err(e) => {
            failures.push(("(profile dir)".to_string(), e.to_string()));
            return (applied, failures);
        }
    };
    for (name, result) in entries {
        match result {
            Ok(prof) => {
                if prof.mode == Mode::Off {
                    // A `mode = off` profile describes an interface
                    // that stays down — nothing to restore.
                    continue;
                }
                match profile::apply(nl, &prof) {
                    Ok(a) => applied.push((name, a)),
                    Err(e) => failures.push((name, e.to_string())),
                }
            }
            Err(e) => failures.push((name, e.to_string())),
        }
    }
    (applied, failures)
}

/// True when no non-loopback interface is up — the definition of
/// "offline" for this module. Loopback is always up and never
/// counts.
pub fn is_offline(nl: &mut Netlink) -> io::Result<bool> {
    Ok(nl
        .list_links()?
        .iter()
        .filter(|l| !l.is_loopback())
        .all(|l| !l.is_up()))
}

/// Whether the dracwall nftables table is currently loaded.
/// `None` when `nft` cannot be run (not installed, or it errored)
/// — "unknown", not "not applied".
pub fn firewall_up() -> Option<bool> {
    let out = Command::new("nft")
        .args(["list", "ruleset"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).contains("table inet dracwall"))
}
