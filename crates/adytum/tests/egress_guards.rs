//! Each firewall Adytum writes, held to the same list of addresses: a
//! metadata service is dropped before anything is accepted.

#![expect(clippy::expect_used, reason = "test helpers fail where they stand, as a test does")]

use std::net::Ipv4Addr;

use adytum::egress::never;

const METADATA: [&str; 4] = ["169.254.169.254", "168.63.129.16", "100.100.100.200", "192.0.0.192"];

/// The rules that match a destination, in order: the set, and what it does.
fn rules(text: &str) -> Vec<(Vec<(Ipv4Addr, u32)>, String)> {
    text.lines()
        .filter_map(|line| {
            let (_, rest) = line.split_once("ip daddr { ")?;
            let (set, then) = rest.split_once(" }")?;
            if set.contains('$') {
                return None;
            }
            let nets = set.split(", ").map(|net| net.split_once('/').map_or((net, 32), |(ip, bits)| (ip, bits.parse().expect("a prefix"))));
            Some((nets.map(|(ip, bits)| (ip.parse().expect("an address"), bits)).collect(), then.trim().trim_end_matches('"').to_owned()))
        })
        .collect()
}

fn holds(nets: &[(Ipv4Addr, u32)], ip: Ipv4Addr) -> bool {
    nets.iter().any(|(net, bits)| (u32::from(ip) ^ u32::from(*net)) >> (32 - bits) == 0)
}

fn guards() -> [(&'static str, String); 3] {
    let id = adytum::CellId::from_bytes([7; 16]);
    let lima = adytum::lima::firewall_script();
    [("lima", lima), ("wsl", adytum::wsl::run_script(adytum::wsl::cell_uid(&id), false)), ("firecracker", adytum::firecracker::NAMESPACE_RULES.to_owned())]
}

#[test]
fn every_guard_drops_every_metadata_address() {
    for (kind, text) in guards() {
        for ip in METADATA {
            let ip: Ipv4Addr = ip.parse().expect("an address");
            assert!(never(ip.into()).is_some(), "{ip}");
            assert!(rules(&text).iter().any(|(nets, then)| holds(nets, ip) && then.ends_with("drop")), "{kind} lets {ip} through");
        }
    }
}

#[test]
fn a_resolver_or_a_route_of_the_cells_own_cannot_open_link_local() {
    // resolv.conf and the route table say what these two accept, so the
    // metadata ranges go first.
    for (kind, text) in guards().into_iter().filter(|(kind, _)| *kind != "firecracker") {
        let dropped = text.find("ip daddr { 169.254.0.0/16, 168.63.129.16 } drop").unwrap_or_else(|| panic!("{kind} has no metadata rule"));
        for accept in text.match_indices("accept\"").filter(|(at, _)| text[..*at].rsplit('\n').next().is_some_and(|l| l.contains("daddr"))) {
            assert!(dropped < accept.0, "{kind} accepts an address before it drops metadata");
        }
    }
}

#[test]
fn every_guard_drops_ipv6() {
    for (kind, text) in guards() {
        assert!(text.contains("meta nfproto ipv6 drop"), "{kind}");
    }
}
