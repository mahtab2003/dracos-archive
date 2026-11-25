//! dracnet — dracOS network tool (Phase 5, M2).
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
//!
//! Read operations need no privileges; `set`/`add`/`del` need
//! `CAP_NET_ADMIN` (root in the guest).

use dracnet::{parse_cidr, Addr, Link, Netlink, Route};
use std::net::IpAddr;
use std::process::ExitCode;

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
    std::process::exit(2);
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

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        usage();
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
