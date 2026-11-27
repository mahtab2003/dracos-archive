//! dracnet — dracOS network tool (Phase 5, M2/M4/M5).
//!
//! Usage:
//!   dracnet link
//!   dracnet link set <if> up|down
//!   dracnet addr
//!   dracnet addr add <if> <addr>/<prefix>
//!   dracnet addr del <if> <addr>/<prefix>
//!   dracnet route
//!   dracnet route add [default|<dst>/<prefix>] via <gw> [dev <if>] [metric N]
//!   dracnet route del [default|<dst>/<prefix>] via <gw> [dev <if>]
//!   dracnet dhcp <if>
//!   dracnet dns <name> [server]
//!   dracnet profile list|show <name>|apply <name>
//!   dracnet wall show|apply [--tcp 22,80] [--udp 53] [--no-log]
//!   dracnet time query <server>|set <server>
//!   dracnet wifi status <if>|scan <if>|scan-results <if>|list <if>
//!   dracnet wifi genconf <profile>|connect <if> <profile>|disconnect <if>
//!   dracnet vpn show <name>|genconf <name>|up <name>|down <if>|status [if]
//!   dracnet portal <url> [--expect MARKER] [--timeout SECS]
//!   dracnet offline on|off|status
//!   dracnet tui
//!
//! Read operations need no privileges; `set`/`add`/`del`/`apply`
//! need `CAP_NET_ADMIN` (root in the guest); `time set` needs
//! `CAP_SYS_TIME`. Profiles live in `/etc/dracnet` or
//! `$DRACNET_PROFILE_DIR`. VPN profiles live in `/etc/dracnet/vpn`
//! or `$DRACNET_VPN_DIR`. A profile apply (or `dracnet dhcp`)
//! writes the DNS servers it learned to `/etc/resolv.conf` — or to
//! `$DRACNET_RESOLV_CONF` when set, so host tests never touch the
//! host's resolver config. Wi-Fi talks to wpa_supplicant over its
//! control socket in `/var/run/wpa_supplicant`, or
//! `$DRACNET_WPA_CTRL_DIR` when set. `portal` exits 0 only when the
//! probe verdict is Online, so it works as a connectivity check.
//! `offline on` tears every non-loopback interface down (tunnels
//! deleted) and leaves the firewall up; `offline off` re-applies
//! the profiles — VPN tunnels stay down until `vpn up`.

use dracnet::dns;
use dracnet::offline;
use dracnet::portal::{self, Verdict};
use dracnet::profile::{self, PROFILE_DIR};
use dracnet::time;
use dracnet::vpn;
use dracnet::wall::{self, WallConfig};
use dracnet::wifi;
use dracnet::{parse_cidr, Addr, Link, Netlink, Route};
use std::net::IpAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

fn usage() -> ! {
    eprintln!("usage:");
    eprintln!("  dracnet link");
    eprintln!("  dracnet link set <if> up|down");
    eprintln!("  dracnet addr");
    eprintln!("  dracnet addr add <if> <addr>/<prefix>");
    eprintln!("  dracnet addr del <if> <addr>/<prefix>");
    eprintln!("  dracnet route");
    eprintln!("  dracnet route add [default|<dst>/<prefix>] via <gw> [dev <if>] [metric N]");
    eprintln!("  dracnet route del [default|<dst>/<prefix>] via <gw> [dev <if>]");
    eprintln!("  dracnet dhcp <if>");
    eprintln!("  dracnet dns <name> [server]");
    eprintln!("  dracnet profile list|show <name>|apply <name>");
    eprintln!("  dracnet wall show|apply [--tcp 22,80] [--udp 53] [--no-log]");
    eprintln!("  dracnet time query <server>|set <server>");
    eprintln!("  dracnet wifi status <if>|scan <if>|scan-results <if>|list <if>");
    eprintln!("  dracnet wifi genconf <profile>|connect <if> <profile>|disconnect <if>");
    eprintln!("  dracnet vpn show <name>|genconf <name>|up <name>|down <if>|status [if]");
    eprintln!("  dracnet portal <url> [--expect MARKER] [--timeout SECS]");
    eprintln!("  dracnet offline on|off|status");
    eprintln!("  dracnet tui");
    std::process::exit(2);
}

/// Print the firewall state line shared by `offline on` and
/// `offline status`: the firewall is independent of link state,
/// so it must still be up after going offline.
fn print_firewall_line() {
    match offline::firewall_up() {
        Some(true) => println!("firewall: up (dracwall rules present)"),
        Some(false) => println!("firewall: not applied"),
        None => println!("firewall: unknown (nft unavailable)"),
    }
}

/// Where resolv.conf is written after a DHCP lease or profile
/// apply: /etc/resolv.conf, or $DRACNET_RESOLV_CONF when set.
fn resolv_conf_path() -> PathBuf {
    std::env::var("DRACNET_RESOLV_CONF")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/etc/resolv.conf"))
}

/// Write the rendered resolv.conf (if any) and report what was
/// applied, in the same shape for `profile apply` and `dhcp`.
fn report_applied(applied: &profile::Applied) -> Result<(), Box<dyn std::error::Error>> {
    for action in &applied.actions {
        println!("{action}");
    }
    if let Some(resolv) = &applied.resolv_conf {
        let path = resolv_conf_path();
        std::fs::write(&path, resolv)?;
        println!("-- wrote {} --", path.display());
        print!("{resolv}");
    }
    Ok(())
}

fn format_hwaddr(hw: &[u8]) -> String {
    hw.iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(":")
}

fn print_link(l: &Link) {
    let mtu = l
        .mtu
        .map(|m| m.to_string())
        .unwrap_or_else(|| "-".to_string());
    let hw = if l.hwaddr.is_empty() {
        "-".to_string()
    } else {
        format_hwaddr(&l.hwaddr)
    };
    println!(
        "{:>3} {:<10} {:<32} mtu {} hw {}",
        l.index,
        l.name,
        l.flag_string(),
        mtu,
        hw
    );
}

fn print_addr(a: &Addr) {
    let label = a.label.clone().unwrap_or_else(|| format!("if{}", a.index));
    println!("{:<10} {}/{} {}", label, a.address, a.prefixlen, a.index);
}

fn print_route(r: &Route) {
    let dst = match r.dst {
        Some(d) => format!("{d}/{}", r.dst_len),
        None => "default".to_string(),
    };
    let gw = r.gateway.map(|g| format!("via {g}")).unwrap_or_default();
    let dev = r.oif.map(|i| format!("dev if{i}")).unwrap_or_default();
    let metric = r.metric.map(|m| format!("metric {m}")).unwrap_or_default();
    println!("{:<20} {:<18} {:<12} {}", dst, gw, dev, metric.trim_end());
}

/// Parse the tail of a `route add|del` command: `[default|dst/len]
/// via <gw> [dev <if>] [metric N]`.
fn parse_route_args(
    args: &[String],
) -> (
    Option<(IpAddr, u8)>,
    Option<IpAddr>,
    Option<String>,
    Option<u32>,
) {
    let mut dst: Option<(IpAddr, u8)> = None;
    let mut gateway: Option<IpAddr> = None;
    let mut dev: Option<String> = None;
    let mut metric: Option<u32> = None;
    let mut i = 0;
    if !args.is_empty() && args[0] != "via" {
        if args[0] != "default" {
            match parse_cidr(&args[0]) {
                Ok(c) => dst = Some(c),
                Err(e) => {
                    eprintln!("dracnet: {e}");
                    usage();
                }
            }
        }
        i = 1;
    }
    while i < args.len() {
        match args[i].as_str() {
            "via" => {
                i += 1;
                if i >= args.len() {
                    usage();
                }
                match args[i].parse::<IpAddr>() {
                    Ok(g) => gateway = Some(g),
                    Err(_) => {
                        eprintln!("dracnet: invalid gateway '{}'", args[i]);
                        usage();
                    }
                }
            }
            "dev" => {
                i += 1;
                if i >= args.len() {
                    usage();
                }
                dev = Some(args[i].clone());
            }
            "metric" => {
                i += 1;
                if i >= args.len() {
                    usage();
                }
                match args[i].parse::<u32>() {
                    Ok(m) => metric = Some(m),
                    Err(_) => {
                        eprintln!("dracnet: invalid metric '{}'", args[i]);
                        usage();
                    }
                }
            }
            other => {
                eprintln!("dracnet: unexpected argument '{other}'");
                usage();
            }
        }
        i += 1;
    }
    (dst, gateway, dev, metric)
}

fn profile_dir() -> PathBuf {
    std::env::var("DRACNET_PROFILE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(PROFILE_DIR))
}

/// Parse a comma-separated port list from a `--tcp`/`--udp` flag.
fn parse_ports(text: &str) -> Vec<u16> {
    let mut out = Vec::new();
    for part in text.split(',') {
        match part.trim().parse::<u16>() {
            Ok(p) => out.push(p),
            Err(_) => {
                eprintln!("dracnet: invalid port '{part}'");
                usage();
            }
        }
    }
    out
}

/// Parse `wall` flags after the subcommand: `[--tcp LIST] [--udp LIST] [--no-log]`.
fn parse_wall_flags(args: &[String]) -> WallConfig {
    let mut tcp: Option<Vec<u16>> = None;
    let mut udp: Option<Vec<u16>> = None;
    let mut log_drops = true;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--tcp" => {
                i += 1;
                if i >= args.len() {
                    usage();
                }
                tcp = Some(parse_ports(&args[i]));
            }
            "--udp" => {
                i += 1;
                if i >= args.len() {
                    usage();
                }
                udp = Some(parse_ports(&args[i]));
            }
            "--no-log" => log_drops = false,
            other => {
                eprintln!("dracnet: unexpected wall argument '{other}'");
                usage();
            }
        }
        i += 1;
    }
    let base = WallConfig::default();
    WallConfig::new(
        tcp.unwrap_or(base.allow_tcp),
        udp.unwrap_or(base.allow_udp),
        log_drops,
    )
}

fn cmd_tui(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("dracnet tui 0.1.0 — dracOS network manager front-end");
        println!("usage: dracnet tui");
        println!("  Interfaces / Profiles / Firewall views. u/d brings an interface up/down, p applies a profile, f toggles the firewall, o goes offline, q quits.");
        return 0;
    }
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("dracnet tui 0.1.0");
        return 0;
    }
    // Terminal first: refuse a non-tty before any load, so nothing
    // (profile parsing, netlink) can shadow the refusal (the M5
    // sysroot smoke failure class).
    if let Err(e) = dractui::Terminal::check_tty() {
        eprintln!("dracnet tui: {e}");
        return 1;
    }
    if !args.is_empty() {
        usage();
    }
    dracnet::tui::run(dracnet::tui::TuiArgs {
        profile_dir: profile_dir(),
        resolv_conf: resolv_conf_path(),
    })
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        usage();
    }
    match args[0].as_str() {
        "tui" => {
            std::process::exit(cmd_tui(&args[1..]));
        }
        "dhcp" => {
            let iface = args.get(1).map(|s| s.as_str()).unwrap_or_else(|| usage());
            let prof = profile::Profile {
                interface: iface.to_string(),
                mode: profile::Mode::Dhcp,
                address: None,
                gateway: None,
                dns: Vec::new(),
                wifi_ssid: None,
                wifi_psk: None,
                mtu: None,
            };
            let mut nl = Netlink::open()?;
            let applied = profile::apply(&mut nl, &prof)?;
            report_applied(&applied)?;
            return Ok(());
        }
        "dns" => {
            let name = args.get(1).map(|s| s.as_str()).unwrap_or_else(|| usage());
            let server = match args.get(2).map(|s| s.as_str()) {
                Some(s) => s.to_string(),
                None => match dns::first_nameserver() {
                    Some(ip) => ip.to_string(),
                    None => return Err("no DNS server: pass one, or set /etc/resolv.conf".into()),
                },
            };
            let answers = dns::resolve(&server, name)?;
            if answers.is_empty() {
                println!("{name}: no A records from {server}");
            }
            for a in &answers {
                println!("{} {} {} {}", a.name, a.qtype, a.ttl, a.addr);
            }
            return Ok(());
        }
        "profile" => {
            let dir = profile_dir();
            match args.get(1).map(|s| s.as_str()) {
                Some("list") => {
                    let mut bad = false;
                    for (name, result) in profile::load_dir(&dir)? {
                        match result {
                            Ok(prof) => {
                                let mode = match prof.mode {
                                    profile::Mode::Dhcp => "dhcp",
                                    profile::Mode::Static => "static",
                                    profile::Mode::Off => "off",
                                };
                                let addr = prof
                                    .address
                                    .map(|(a, p)| format!(" {a}/{p}"))
                                    .unwrap_or_default();
                                println!(
                                    "{:<12} {:<7}{} {}",
                                    name,
                                    mode,
                                    prof.interface,
                                    addr.trim()
                                );
                            }
                            Err(e) => {
                                eprintln!("{name}: {e}");
                                bad = true;
                            }
                        }
                    }
                    if bad {
                        return Err("one or more profiles failed to parse".into());
                    }
                }
                Some("show") => {
                    let name = args.get(2).map(|s| s.as_str()).unwrap_or_else(|| usage());
                    let prof = profile::load_profile(&profile::profile_path(&dir, name)?)?;
                    println!("interface: {}", prof.interface);
                    println!(
                        "mode: {}",
                        match prof.mode {
                            profile::Mode::Dhcp => "dhcp",
                            profile::Mode::Static => "static",
                            profile::Mode::Off => "off",
                        }
                    );
                    if let Some((a, p)) = prof.address {
                        println!("address: {a}/{p}");
                    }
                    if let Some(g) = prof.gateway {
                        println!("gateway: {g}");
                    }
                    if !prof.dns.is_empty() {
                        println!(
                            "dns: {}",
                            prof.dns
                                .iter()
                                .map(|d| d.to_string())
                                .collect::<Vec<_>>()
                                .join(", ")
                        );
                    }
                    if let Some(s) = &prof.wifi_ssid {
                        println!("wifi-ssid: {s}");
                    }
                    if prof.wifi_psk.is_some() {
                        println!("wifi-psk: (set)");
                    }
                    if let Some(m) = prof.mtu {
                        println!("mtu: {m}");
                    }
                }
                Some("apply") => {
                    let name = args.get(2).map(|s| s.as_str()).unwrap_or_else(|| usage());
                    let prof = profile::load_profile(&profile::profile_path(&dir, name)?)?;
                    let mut nl = Netlink::open()?;
                    let applied = profile::apply(&mut nl, &prof)?;
                    report_applied(&applied)?;
                }
                _ => usage(),
            }
            return Ok(());
        }
        "wall" => {
            match args.get(1).map(|s| s.as_str()) {
                Some("show") => {
                    let cfg = parse_wall_flags(&args[2..]);
                    print!("{}", wall::render(&cfg));
                }
                Some("apply") => {
                    let cfg = parse_wall_flags(&args[2..]);
                    let script = wall::render(&cfg);
                    wall::apply(&script)?;
                    println!("dracwall applied");
                }
                _ => usage(),
            }
            return Ok(());
        }
        "time" => {
            match args.get(1).map(|s| s.as_str()) {
                Some("query") => {
                    let server = args.get(2).map(|s| s.as_str()).unwrap_or_else(|| usage());
                    let s = time::query(server, Duration::from_secs(5))?;
                    println!("server: {server} (stratum {})", s.stratum);
                    println!("offset: {:+.6} s", s.offset_secs);
                    println!("delay:  {:.6} s", s.delay_secs);
                }
                Some("set") => {
                    let server = args.get(2).map(|s| s.as_str()).unwrap_or_else(|| usage());
                    let s = time::query(server, Duration::from_secs(5))?;
                    let target = time::now_unix() + s.offset_secs;
                    time::set_system_time(target)?;
                    println!("clock set: offset was {:+.6} s", s.offset_secs);
                }
                _ => usage(),
            }
            return Ok(());
        }
        "vpn" => {
            let dir = vpn::vpn_dir();
            match args.get(1).map(|s| s.as_str()) {
                Some("show") => {
                    let name = args.get(2).map(|s| s.as_str()).unwrap_or_else(|| usage());
                    let prof = vpn::load_vpn_profile(&profile::profile_path(&dir, name)?)?;
                    println!("{}", vpn::describe(&prof));
                }
                Some("genconf") => {
                    let name = args.get(2).map(|s| s.as_str()).unwrap_or_else(|| usage());
                    let prof = vpn::load_vpn_profile(&profile::profile_path(&dir, name)?)?;
                    eprintln!("warning: this config contains the private key — keep the file 0600");
                    print!("{}", vpn::render_wg_conf(&prof));
                }
                Some("up") => {
                    let name = args.get(2).map(|s| s.as_str()).unwrap_or_else(|| usage());
                    let prof = vpn::load_vpn_profile(&profile::profile_path(&dir, name)?)?;
                    let mut nl = Netlink::open()?;
                    for step in vpn::up(&mut nl, &prof)? {
                        println!("vpn: {step}");
                    }
                    println!("vpn: {} up", prof.interface);
                }
                Some("down") => {
                    let iface = args.get(2).map(|s| s.as_str()).unwrap_or_else(|| usage());
                    let mut nl = Netlink::open()?;
                    vpn::down(&mut nl, iface)?;
                    println!("vpn: interface {iface} deleted");
                }
                Some("status") => {
                    let iface = args.get(2).map(|s| s.as_str());
                    print!("{}", vpn::status(iface)?);
                }
                _ => usage(),
            }
            return Ok(());
        }
        "portal" => {
            let url = args.get(1).map(|s| s.as_str()).unwrap_or_else(|| usage());
            let mut expected: Option<&str> = None;
            let mut timeout = Duration::from_secs(5);
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--expect" => {
                        i += 1;
                        if i >= args.len() {
                            usage();
                        }
                        expected = Some(args[i].as_str());
                    }
                    "--timeout" => {
                        i += 1;
                        if i >= args.len() {
                            usage();
                        }
                        match args[i].parse::<u64>() {
                            Ok(s) if s > 0 => timeout = Duration::from_secs(s),
                            _ => {
                                eprintln!("dracnet: invalid timeout '{}'", args[i]);
                                usage();
                            }
                        }
                    }
                    other => {
                        eprintln!("dracnet: unexpected portal argument '{other}'");
                        usage();
                    }
                }
                i += 1;
            }
            let result = portal::probe(url, expected, timeout)?;
            match result.status {
                Some(code) => println!("status: {code}"),
                None => println!("status: (no response)"),
            }
            if let Some(loc) = &result.location {
                println!("location: {loc}");
            }
            match &result.verdict {
                Verdict::Online => println!("verdict: online"),
                Verdict::Portal(reason) => {
                    println!("verdict: portal — {reason}");
                    return Err("captive portal detected".into());
                }
                Verdict::Offline(reason) => {
                    println!("verdict: offline — {reason}");
                    return Err("no network: probe failed".into());
                }
            }
            return Ok(());
        }
        "offline" => {
            match args.get(1).map(|s| s.as_str()) {
                Some("on") => {
                    let mut nl = Netlink::open()?;
                    for step in offline::set_offline(&mut nl)? {
                        println!("offline: {step}");
                    }
                    println!("offline: all interfaces down");
                    print_firewall_line();
                }
                Some("off") => {
                    let mut nl = Netlink::open()?;
                    let (applied, failures) = offline::restore(&mut nl, &profile_dir());
                    for (name, app) in &applied {
                        println!("profile {name}:");
                        report_applied(app)?;
                    }
                    for (name, e) in &failures {
                        eprintln!("offline: profile {name} failed: {e}");
                    }
                    if !failures.is_empty() {
                        return Err("one or more profiles failed to restore".into());
                    }
                    println!(
                        "offline: off — network restored (VPN tunnels stay down until vpn up)"
                    );
                }
                Some("status") => {
                    let mut nl = Netlink::open()?;
                    for l in nl.list_links()? {
                        if l.is_loopback() {
                            continue;
                        }
                        println!("{:<10} {}", l.name, if l.is_up() { "up" } else { "down" });
                    }
                    println!(
                        "offline: {}",
                        if offline::is_offline(&mut nl)? {
                            "yes"
                        } else {
                            "no"
                        }
                    );
                    print_firewall_line();
                }
                _ => usage(),
            }
            return Ok(());
        }
        "wifi" => {
            match args.get(1).map(|s| s.as_str()) {
                Some("status") => {
                    let iface = args.get(2).map(|s| s.as_str()).unwrap_or_else(|| usage());
                    let ctrl = wifi::WpaCtrl::open(&wifi::WpaCtrl::ctrl_dir(), iface)?;
                    if !ctrl.ping()? {
                        return Err("wpa_supplicant did not answer PING".into());
                    }
                    let st = ctrl.status()?;
                    // The daemon's STATUS reply carries no interface
                    // field; name the interface this report is about.
                    println!("interface={iface}");
                    for (k, v) in &st.fields {
                        println!("{k}={v}");
                    }
                }
                Some("scan") => {
                    let iface = args.get(2).map(|s| s.as_str()).unwrap_or_else(|| usage());
                    let ctrl = wifi::WpaCtrl::open(&wifi::WpaCtrl::ctrl_dir(), iface)?;
                    ctrl.scan()?;
                    println!("scan requested on {iface}");
                }
                Some("scan-results") => {
                    let iface = args.get(2).map(|s| s.as_str()).unwrap_or_else(|| usage());
                    let ctrl = wifi::WpaCtrl::open(&wifi::WpaCtrl::ctrl_dir(), iface)?;
                    for ap in ctrl.scan_results()? {
                        println!(
                            "{:<20} {:>5} {:>5} {:<10} {}",
                            ap.bssid_string(),
                            ap.freq_mhz,
                            ap.signal_dbm,
                            ap.security().label(),
                            ap.ssid
                        );
                    }
                }
                Some("list") => {
                    let iface = args.get(2).map(|s| s.as_str()).unwrap_or_else(|| usage());
                    let ctrl = wifi::WpaCtrl::open(&wifi::WpaCtrl::ctrl_dir(), iface)?;
                    for net in ctrl.list_networks()? {
                        println!(
                            "{:>3} {:<32} {:<18} {}",
                            net.id, net.ssid, net.bssid, net.flags
                        );
                    }
                }
                Some("genconf") => {
                    let name = args.get(2).map(|s| s.as_str()).unwrap_or_else(|| usage());
                    let prof =
                        profile::load_profile(&profile::profile_path(&profile_dir(), name)?)?;
                    let net = match wifi::from_profile(&prof) {
                        Some(Ok(net)) => net,
                        Some(Err(e)) => return Err(e.into()),
                        None => {
                            return Err(format!(
                                "profile '{name}' names no Wi-Fi network (no wifi-ssid)"
                            )
                            .into())
                        }
                    };
                    print!(
                        "{}",
                        wifi::render_wpa_supplicant_conf(
                            std::slice::from_ref(&net),
                            wifi::WPA_CTRL_DIR
                        )?
                    );
                }
                Some("connect") => {
                    let iface = args.get(2).map(|s| s.as_str()).unwrap_or_else(|| usage());
                    let name = args.get(3).map(|s| s.as_str()).unwrap_or_else(|| usage());
                    let prof =
                        profile::load_profile(&profile::profile_path(&profile_dir(), name)?)?;
                    let net = match wifi::from_profile(&prof) {
                        Some(Ok(net)) => net,
                        Some(Err(e)) => return Err(e.into()),
                        None => {
                            return Err(format!(
                                "profile '{name}' names no Wi-Fi network (no wifi-ssid)"
                            )
                            .into())
                        }
                    };
                    let ctrl = wifi::WpaCtrl::open(&wifi::WpaCtrl::ctrl_dir(), iface)?;
                    let id = wifi::connect(&ctrl, &net)?;
                    println!("wifi: network {id} '{}' enabled on {iface}", net.ssid);
                }
                Some("disconnect") => {
                    let iface = args.get(2).map(|s| s.as_str()).unwrap_or_else(|| usage());
                    let ctrl = wifi::WpaCtrl::open(&wifi::WpaCtrl::ctrl_dir(), iface)?;
                    ctrl.disconnect()?;
                    println!("wifi: disconnected on {iface}");
                }
                _ => usage(),
            }
            return Ok(());
        }
        _ => {}
    }
    let mut nl = Netlink::open()?;
    match args[0].as_str() {
        "link" => {
            if args.len() == 1 {
                for l in nl.list_links()? {
                    print_link(&l);
                }
            } else if args.len() == 4 && args[1] == "set" {
                let up = match args[3].as_str() {
                    "up" => true,
                    "down" => false,
                    _ => usage(),
                };
                nl.link_set_up(&args[2], up)?;
            } else {
                usage();
            }
        }
        "addr" => {
            if args.len() == 1 {
                for a in nl.list_addrs(dracnet::sys::AF_UNSPEC)? {
                    print_addr(&a);
                }
            } else if (args.len() == 4) && (args[1] == "add" || args[1] == "del") {
                let (addr, prefix) = parse_cidr(&args[3])?;
                if args[1] == "add" {
                    nl.addr_add(&args[2], addr, prefix)?;
                } else {
                    nl.addr_del(&args[2], addr, prefix)?;
                }
            } else {
                usage();
            }
        }
        "route" => {
            if args.len() == 1 {
                for r in nl.list_routes(dracnet::sys::AF_UNSPEC)? {
                    print_route(&r);
                }
            } else if args.len() >= 3 && (args[1] == "add" || args[1] == "del") {
                let (dst, gateway, dev, metric) = parse_route_args(&args[2..]);
                if args[1] == "add" {
                    nl.route_add(dst, gateway, dev.as_deref(), metric)?;
                } else {
                    nl.route_del(dst, gateway, dev.as_deref())?;
                }
            } else {
                usage();
            }
        }
        _ => usage(),
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("dracnet: {e}");
            ExitCode::FAILURE
        }
    }
}
