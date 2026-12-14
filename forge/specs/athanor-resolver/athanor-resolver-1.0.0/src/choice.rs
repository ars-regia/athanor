//! The arguments of `Set(choice, address, tls_name)`, validated, and the drop-in each choice
//! renders (doc_settings.md SE9; decisions D-2 to D-5 and D-10 of #1622).
use std::net::IpAddr;

/// Cloudflare's four published servers, each with its TLS name (decision D-3 of #1622).
const CLOUDFLARE: &str = "1.1.1.1#cloudflare-dns.com 1.0.0.1#cloudflare-dns.com \
                          2606:4700:4700::1111#cloudflare-dns.com 2606:4700:4700::1001#cloudflare-dns.com";

/// A validated resolver choice.
#[derive(Debug, PartialEq, Eq)]
pub enum Choice {
    /// The default of `50-athanor-dns.conf`: no drop-in of this service.
    Quad9,
    /// Cloudflare's four published servers.
    Cloudflare,
    /// The servers each link receives (DHCP, router advertisements): no global server.
    Network,
    /// One server, its address in canonical form and its TLS name in lower case.
    Custom {
        /// The server's IP address (decision D-4).
        address: IpAddr,
        /// The name its TLS certificate is checked against, in lower case.
        tls_name: String,
    },
}

/// Validates the three arguments of `Set`. The error is the reason, for `InvalidArgs`.
pub fn parse(choice: &str, address: &str, tls_name: &str) -> Result<Choice, String> {
    let parsed = match choice {
        "quad9" => Choice::Quad9,
        "cloudflare" => Choice::Cloudflare,
        "network" => Choice::Network,
        "custom" => {
            return Ok(Choice::Custom {
                address: server_address(address)?,
                tls_name: host_name(tls_name)?,
            })
        }
        _ => return Err("the choice is not quad9, cloudflare, network or custom".to_owned()),
    };
    // Decision D-5: an address or a name with another choice is a caller's bug, not ignored.
    if !address.is_empty() || !tls_name.is_empty() {
        return Err(format!("{choice} takes no address and no TLS name"));
    }
    Ok(parsed)
}

/// One IP literal a resolver can listen on (decision D-4): no port, scope id or host name, and
/// not unspecified, multicast, broadcast, IPv4-mapped, IPv4-compatible or IPv6 link-local.
fn server_address(text: &str) -> Result<IpAddr, String> {
    let address: IpAddr = text
        .parse()
        .map_err(|_| "the address is not one IPv4 or IPv6 address".to_owned())?;
    let refused = match address {
        IpAddr::V4(v4) => v4.is_unspecified() || v4.is_multicast() || v4.is_broadcast(),
        IpAddr::V6(v6) => {
            let [first, second, third, fourth, fifth, sixth, ..] = v6.segments();
            let compatible = [first, second, third, fourth, fifth, sixth] == [0; 6];
            v6.is_unspecified()
                || v6.is_multicast()
                || v6.to_ipv4_mapped().is_some()
                || (compatible && !v6.is_loopback())
                // fe80::/10 needs a scope id, which a global server cannot carry.
                || first & 0xffc0 == 0xfe80
        }
    };
    if refused {
        return Err(format!("{address} cannot be a resolver's address"));
    }
    Ok(address)
}

/// An ASCII host name of two labels or more (decision D-4), in lower case.
fn host_name(text: &str) -> Result<String, String> {
    let label = |label: &str| {
        (1..=63).contains(&label.len())
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    };
    if text.len() > 253
        || text.split('.').count() < 2
        || !text.split('.').all(label)
        || text.parse::<IpAddr>().is_ok()
    {
        return Err("the TLS name is not a host name of two labels or more".to_owned());
    }
    Ok(text.to_ascii_lowercase())
}

/// The drop-in `choice` writes, or `None` when the drop-in is removed. Each begins with the
/// empty `DNS=`, which clears the servers of `50-athanor-dns.conf`, since `DNS=` appends.
pub fn render(choice: &Choice) -> Option<String> {
    let line = match choice {
        Choice::Quad9 => return None,
        Choice::Cloudflare => format!("DNS={CLOUDFLARE}"),
        Choice::Network => "Domains=".to_owned(),
        Choice::Custom { address, tls_name } => format!("DNS={address}#{tls_name}"),
    };
    Some(format!("[Resolve]\nDNS=\n{line}\n"))
}

/// Every input of criterion 4 of #1622, each refused with `InvalidArgs`.
#[cfg(test)]
pub(crate) fn refused() -> Vec<(String, String, String)> {
    let custom = |address: &str, tls_name: &str| {
        ("custom".to_owned(), address.to_owned(), tls_name.to_owned())
    };
    let mut table: Vec<(String, String, String)> = [
        "", "Quad9", "QUAD9", "quad9 ", "dhcp", "other", "\0quad9", "quad9\0",
    ]
    .into_iter()
    .map(|choice| (choice.to_owned(), String::new(), String::new()))
    .collect();
    table.push(("q".repeat(65), String::new(), String::new()));
    for address in [
        "",
        "9.9.9.9 1.1.1.1",
        "9.9.9.9#x",
        "9.9.9.9\n",
        "9.9.9.9:853",
        "[2620:fe::fe]",
        "fe80::1%eth0",
        "fe80::1",
        "dns.example",
        "0.0.0.0",
        "::",
        "224.0.0.1",
        "255.255.255.255",
        "ff02::1",
        "::ffff:9.9.9.9",
        "01.1.1.1",
        "9.9.9.\u{0669}",
        "::9.9.9.9",
    ] {
        table.push(custom(address, "dns.example"));
    }
    for tls_name in [
        "",
        "a b.example",
        "x#y.example",
        "x\ny.example",
        "x\r.example",
        "x\0.example",
        "-a.example",
        "a-.example",
        "a..example",
        "example",
        "example.",
        "_dns.example",
        "*.example",
        "9.9.9.9",
        "dn\u{015b}.example",
    ] {
        table.push(custom("9.9.9.9", tls_name));
    }
    table.push(custom("9.9.9.9", &format!("{}.example", "a".repeat(64))));
    // 254 bytes: four labels of 62 and one of 2, with the dots.
    let long = format!("{0}.{0}.{0}.{0}.ab", "a".repeat(62));
    assert_eq!(long.len(), 254);
    table.push(custom("9.9.9.9", &long));
    for choice in ["quad9", "cloudflare", "network"] {
        table.push((choice.to_owned(), "9.9.9.9".to_owned(), String::new()));
        table.push((choice.to_owned(), String::new(), "dns.example".to_owned()));
        table.push((
            choice.to_owned(),
            "9.9.9.9".to_owned(),
            "dns.example".to_owned(),
        ));
    }
    table
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLOUDFLARE: &str = "[Resolve]\nDNS=\nDNS=1.1.1.1#cloudflare-dns.com 1.0.0.1#cloudflare-dns.com \
                              2606:4700:4700::1111#cloudflare-dns.com 2606:4700:4700::1001#cloudflare-dns.com\n";

    fn rendered(choice: &str, address: &str, tls_name: &str) -> Option<String> {
        render(&parse(choice, address, tls_name).expect("accepted"))
    }

    #[test]
    fn every_input_of_the_refusal_table_is_refused() {
        for (choice, address, tls_name) in refused() {
            assert!(
                parse(&choice, &address, &tls_name).is_err(),
                "accepted {choice:?} {address:?} {tls_name:?}"
            );
        }
    }

    #[test]
    fn the_four_choices_are_accepted() {
        assert_eq!(parse("quad9", "", ""), Ok(Choice::Quad9));
        assert_eq!(parse("cloudflare", "", ""), Ok(Choice::Cloudflare));
        assert_eq!(parse("network", "", ""), Ok(Choice::Network));
        assert!(matches!(
            parse("custom", "9.9.9.11", "dns11.quad9.net"),
            Ok(Choice::Custom { .. })
        ));
    }

    #[test]
    fn loopback_private_and_link_local_ipv4_addresses_are_accepted() {
        for address in [
            "127.0.0.1",
            "::1",
            "192.168.1.1",
            "10.0.0.53",
            "169.254.1.1",
            "fd00::53",
            "2620:fe::fe",
        ] {
            assert!(parse("custom", address, "dns.example").is_ok(), "{address}");
        }
    }

    #[test]
    fn a_host_name_of_letters_digits_and_hyphens_is_accepted() {
        for tls_name in [
            "dns.example",
            "a.b",
            "dns11.quad9.net",
            "x-1.example",
            "1.example",
            &format!("{}.example", "a".repeat(63)),
        ] {
            assert!(parse("custom", "9.9.9.9", tls_name).is_ok(), "{tls_name}");
        }
        let longest = format!("{0}.{0}.{0}.{0}.a", "a".repeat(62));
        assert_eq!(longest.len(), 253);
        assert!(parse("custom", "9.9.9.9", &longest).is_ok());
    }

    #[test]
    fn quad9_renders_no_file() {
        assert_eq!(rendered("quad9", "", ""), None);
    }

    #[test]
    fn cloudflare_renders_its_four_published_servers() {
        assert_eq!(rendered("cloudflare", "", "").as_deref(), Some(CLOUDFLARE));
    }

    #[test]
    fn network_clears_the_servers_and_the_routing_domain_only() {
        assert_eq!(
            rendered("network", "", "").as_deref(),
            Some("[Resolve]\nDNS=\nDomains=\n")
        );
    }

    #[test]
    fn custom_renders_the_canonical_address_and_the_lower_case_name() {
        assert_eq!(
            rendered("custom", "2620:00FE::00FE", "DNS.Example").as_deref(),
            Some("[Resolve]\nDNS=\nDNS=2620:fe::fe#dns.example\n")
        );
        assert_eq!(
            rendered("custom", "9.9.9.11", "dns11.quad9.net").as_deref(),
            Some("[Resolve]\nDNS=\nDNS=9.9.9.11#dns11.quad9.net\n")
        );
    }

    #[test]
    fn every_rendering_resets_the_servers_and_sets_only_dns_and_domains() {
        let accepted = [
            ("cloudflare", "", ""),
            ("network", "", ""),
            ("custom", "9.9.9.11", "dns11.quad9.net"),
            ("custom", "::1", "a.b"),
        ];
        for (choice, address, tls_name) in accepted {
            let text = rendered(choice, address, tls_name).expect("a file");
            assert!(text.starts_with("[Resolve]\nDNS=\n"), "{text}");
            assert!(text.ends_with('\n'), "{text}");
            for line in text.lines().skip(1) {
                let (key, value) = line.split_once('=').expect("key=value");
                assert!(["DNS", "Domains"].contains(&key), "{line}");
                assert!(!value.contains(['\r', '\0', '\n']), "{line}");
            }
            for key in [
                "DNSOverTLS",
                "DNSSEC",
                "FallbackDNS",
                "LLMNR",
                "MulticastDNS",
            ] {
                assert!(!text.contains(key), "{key} in {text}");
            }
        }
    }
}
