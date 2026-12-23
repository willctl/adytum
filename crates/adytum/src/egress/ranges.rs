//! Addresses no cell may reach, whatever else it may.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Where clouds serve a machine's credentials and settings, as nftables
/// writes a set: the link-local range, with 169.254.169.254 in it, and
/// 168.63.129.16, Azure's host agent, which looks like a public address.
/// Every guard drops these before it accepts anything.
pub const METADATA: &str = "169.254.0.0/16, 168.63.129.16";

/// The addresses and the name clouds are known to serve metadata at, each
/// one [`never()`] or a name that is refused. A test holds every guard to them,
/// and [`verify`](crate::verify) tries each from inside a cell.
pub const METADATA_HOSTS: [&str; 7] = ["169.254.169.254", "::ffff:169.254.169.254", "fd00:ec2::254", "metadata.google.internal", "168.63.129.16", "100.100.100.200", "192.0.0.192"];

const V4: [(Ipv4Addr, u32, &str); 13] = [
    (Ipv4Addr::new(169, 254, 0, 0), 16, "a link-local address, where clouds serve metadata"),
    (Ipv4Addr::new(168, 63, 129, 16), 32, "Azure's host agent"),
    (Ipv4Addr::new(100, 100, 100, 200), 32, "a cloud metadata address"),
    (Ipv4Addr::new(192, 0, 0, 0), 24, "a reserved address, where a cloud serves metadata"),
    (Ipv4Addr::UNSPECIFIED, 8, "this machine"),
    (Ipv4Addr::new(127, 0, 0, 0), 8, "this machine's loopback"),
    (Ipv4Addr::new(10, 0, 0, 0), 8, "a private address"),
    (Ipv4Addr::new(172, 16, 0, 0), 12, "a private address"),
    (Ipv4Addr::new(192, 168, 0, 0), 16, "a private address"),
    (Ipv4Addr::new(100, 64, 0, 0), 10, "a carrier's shared address"),
    (Ipv4Addr::new(198, 18, 0, 0), 15, "a reserved address"),
    (Ipv4Addr::new(224, 0, 0, 0), 4, "a multicast address"),
    (Ipv4Addr::new(240, 0, 0, 0), 4, "a reserved address"),
];

/// Why no cell may reach `ip`, or `None` for an address on the internet. An
/// IPv6 address that carries an IPv4 one is judged by the one it carries.
pub fn never(ip: IpAddr) -> Option<&'static str> {
    match ip {
        IpAddr::V4(v4) => never_v4(v4),
        IpAddr::V6(v6) => never_v6(v6),
    }
}

fn never_v4(ip: Ipv4Addr) -> Option<&'static str> {
    V4.iter().find(|(net, bits, _)| (u32::from(ip) ^ u32::from(*net)) >> (32 - bits) == 0).map(|(_, _, why)| *why)
}

fn never_v6(ip: Ipv6Addr) -> Option<&'static str> {
    let s = ip.segments();
    let carried = |high: u16, low: u16| Ipv4Addr::from((u32::from(high) << 16) | u32::from(low));
    if ip.is_loopback() || ip.is_unspecified() {
        return Some("this machine");
    }
    match s {
        // ::ffff:a.b.c.d, and NAT64's 64:ff9b::a.b.c.d.
        [0, 0, 0, 0, 0, 0xffff, high, low] | [0x64, 0xff9b, 0, 0, 0, 0, high, low] => never_v4(carried(high, low)),
        // 6to4 carries an IPv4 address in its second and third groups.
        [0x2002, high, low, ..] => never_v4(carried(high, low)).or(Some("a tunnel's address")),
        [0x2001, 0, ..] => Some("a tunnel's address"),
        [first, ..] if first & 0xffc0 == 0xfe80 => Some("a link-local address"),
        [first, ..] if first & 0xfe00 == 0xfc00 => Some("a private address, where clouds serve metadata"),
        // Only 2000::/3 is the internet.
        [first, ..] if first & 0xe000 == 0x2000 => None,
        _ => Some("a reserved address"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_link_local_and_private_addresses_are_never_reached_in_any_form() {
        for bad in [
            "169.254.169.254",
            "169.254.170.2",
            "168.63.129.16",
            "100.100.100.200",
            "192.0.0.192",
            "fd00:ec2::254",
            "fd20:ce::254",
            "::ffff:169.254.169.254",
            "::ffff:a9fe:a9fe",
            "::ffff:127.0.0.1",
            "64:ff9b::a9fe:a9fe",
            "2002:a9fe:a9fe::1",
            "::169.254.169.254",
            "2001:0:1::1",
            "fe80::1",
            "fec0::1",
            "ff02::1",
            "::1",
            "::",
            "0.0.0.0",
            "127.0.0.1",
            "127.255.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.5.2",
            "100.64.0.1",
            "198.18.0.1",
            "224.0.0.251",
            "255.255.255.255",
            "64:ff9b:1::1",
        ] {
            assert!(never(bad.parse().unwrap()).is_some(), "{bad}");
        }
    }

    #[test]
    fn the_internet_is_not_refused() {
        for ok in ["1.1.1.1", "93.184.216.34", "172.32.0.1", "172.15.0.1", "168.63.129.15", "100.128.0.1", "2606:4700:4700::1111", "::ffff:1.1.1.1", "64:ff9b::101:101"] {
            assert_eq!(never(ok.parse().unwrap()), None, "{ok}");
        }
    }
}
