use crate::Host;
use dns_lookup::lookup_host;
use itertools::Itertools;
use rayon::prelude::*;
use regex::Regex;
use std::{io, net::IpAddr, path::PathBuf};

/// Resolve the default SSH known_hosts path for the current user.
fn default_known_hosts_path() -> PathBuf {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| PathBuf::from(format!("/home/{}", whoami::username())));

    home.join(".ssh").join("known_hosts")
}

fn normalize_known_host_entry(entry: &str) -> Option<Host> {
    if entry.is_empty() || entry.starts_with('|') {
        return None;
    }
    let (name, port) = match entry.strip_prefix('[') {
        Some(entry) => {
            let (name, port) = entry.split_once("]:")?;
            let port = port.parse::<std::num::NonZeroU16>().ok()?;
            (name, Some(port.get()))
        }
        None => (entry, None),
    };
    (!name.is_empty()).then(|| Host {
        name: name.into(),
        port,
        ip: None,
    })
}

#[derive(Default)]
pub(crate) struct KnownHosts {
    pub hosts: Vec<Host>,
    pub hashed: usize,
}

fn parse_known_hosts(content: &str) -> KnownHosts {
    let mut list = KnownHosts::default();
    let mut seen = std::collections::HashSet::new();
    for line in content.lines() {
        let mut fields = line.split_whitespace();
        let names = match fields.next() {
            Some("@cert-authority") => fields.next().unwrap_or(""),
            Some(s) if !s.starts_with(['#', '@']) => s,
            _ => continue,
        };
        if fields.next().is_none() || fields.next().is_none() {
            continue;
        }
        for entry in names.split(',') {
            if entry.starts_with('|') {
                list.hashed += 1;
            } else if !entry.contains(['*', '?', '!', '|']) && !entry.chars().any(char::is_control)
            {
                if let Some(host) = normalize_known_host_entry(entry) {
                    if seen.insert(host.clone()) {
                        list.hosts.push(host);
                    }
                }
            }
        }
    }
    list
}

pub(crate) fn read_known_hosts() -> io::Result<KnownHosts> {
    std::fs::read_to_string(default_known_hosts_path()).map(|text| parse_known_hosts(&text))
}

pub(crate) fn match_known(inventory: &[Host], expressions: &[String]) -> io::Result<Vec<Host>> {
    let mut hosts = Vec::new();
    for expr in expressions {
        let re = Regex::new(expr).map_err(io::Error::other)?;
        hosts.extend(inventory.iter().filter(|h| re.is_match(&h.name)).cloned());
    }
    Ok(hosts.into_iter().unique().collect())
}

pub(crate) fn expand(
    pattern: &str,
    mut emit: impl FnMut(Host),
    alive: impl Fn() -> bool,
) -> Result<(), &'static str> {
    enum Part {
        Name(String),
        Range(String, std::ops::RangeInclusive<i32>, String),
    }
    let mut pending = vec![Part::Name(pattern.to_owned())];
    while let Some(part) = pending.pop() {
        if !alive() {
            break;
        }
        let name = match part {
            Part::Name(s) => s,
            Part::Range(prefix, mut range, suffix) => {
                if let Some(i) = range.next() {
                    let next = format!("{prefix}{i}{suffix}");
                    pending.push(Part::Range(prefix, range, suffix));
                    pending.push(Part::Name(next));
                }
                continue;
            }
        };
        if name
            .strip_prefix('[')
            .and_then(|s| s.split_once("]:"))
            .is_some_and(|(host, _)| {
                host.parse::<std::net::Ipv6Addr>().is_ok() || !host.contains([':', '[', '{'])
            })
        {
            emit(normalize_known_host_entry(&name).ok_or("Invalid host or port")?);
        } else if let Some((prefix, rest)) = name.split_once('[') {
            let (range, suffix) = rest.split_once(']').ok_or("Missing ]")?;
            let (start, end) = range.split_once(':').ok_or("Expected [start:end]")?;
            let start: i32 = start.parse().map_err(|_| "Invalid range start")?;
            let end: i32 = end.parse().map_err(|_| "Invalid range end")?;
            if start > end {
                return Err("Range start exceeds end");
            }
            pending.push(Part::Range(prefix.into(), start..=end, suffix.into()));
        } else if let Some((prefix, rest)) = name.split_once('{') {
            let (list, suffix) = rest.split_once('}').ok_or("Missing }")?;
            pending.extend(
                list.rsplit(',')
                    .map(|item| Part::Name(format!("{prefix}{item}{suffix}"))),
            );
        } else {
            if name.contains([']', '}']) {
                return Err("Unmatched closing bracket");
            }
            let (name, port) = match name.split_once(':') {
                Some((host, port)) if !port.contains(':') => {
                    let port = port
                        .parse::<std::num::NonZeroU16>()
                        .map_err(|_| "Invalid port")?;
                    (host.to_owned(), Some(port.get()))
                }
                _ => (name, None),
            };
            if name.is_empty() {
                return Err("Empty hostname");
            }
            emit(Host {
                name,
                port,
                ip: None,
            });
        }
    }
    Ok(())
}

fn expand_string(pattern: &str) -> Result<Vec<Host>, &'static str> {
    let mut hosts = Vec::new();
    expand(pattern, |h| hosts.push(h), || true)?;
    Ok(hosts)
}

pub(crate) fn resolve(name: &str) -> Option<IpAddr> {
    if let Ok(ip) = name.parse::<IpAddr>() {
        return (!ip.is_unspecified()).then_some(ip);
    }
    lookup_host(name)
        .ok()?
        .into_iter()
        .find(|ip| !ip.is_unspecified())
}

pub(crate) fn discover(
    expressions: &[String],
    known: bool,
) -> io::Result<(Vec<Host>, Vec<String>)> {
    let mut hosts =
        if known {
            match_known(&read_known_hosts()?.hosts, expressions)?
        } else {
            let mut hosts = Vec::new();
            for expr in expressions {
                hosts.extend(expand_string(expr).map_err(|e| {
                    io::Error::other(format!("Invalid host expression {expr:?}: {e}"))
                })?);
            }
            hosts.into_iter().unique().collect()
        };
    hosts
        .par_iter_mut()
        .for_each(|host| host.ip = resolve(&host.name));
    let (valid, missing): (Vec<_>, Vec<_>) = hosts.into_iter().partition(|h| h.ip.is_some());
    Ok((valid, missing.into_iter().map(|h| h.name).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expressions_keep_range_order_and_report_invalid_numbers() {
        let hosts = expand_string("web-{a,b}-[1:2]").unwrap();
        let names: Vec<_> = hosts.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(names, ["web-a-1", "web-b-1", "web-a-2", "web-b-2"]);
        assert!(expand_string("web-[x:2]").is_err());
        assert!(expand_string("web-[1:2").is_err());
    }

    #[test]
    fn parse_known_hosts_extracts_usable_hosts() {
        let content = r#"
# comment
admin.example.com ssh-ed25519 AAAA
web.example.com,192.0.2.10 ecdsa-sha2-nistp256 AAAA
@cert-authority *.example.com ssh-rsa AAAA
|1|salt|hash ssh-ed25519 AAAA
[custom.example.com]:2222 ssh-rsa AAAA
"#;

        let hosts: Vec<_> = parse_known_hosts(content)
            .hosts
            .into_iter()
            .map(|host| host.name)
            .collect();

        assert_eq!(
            hosts,
            vec![
                "admin.example.com",
                "web.example.com",
                "192.0.2.10",
                "custom.example.com"
            ]
        );
    }

    #[test]
    fn inventory_preserves_the_port_for_verification_and_execution() {
        let host = normalize_known_host_entry("[::1]:2222").unwrap();
        assert_eq!(host.port, Some(2222));
        assert_eq!(host.label(&None), "[::1]:2222");
        assert!(normalize_known_host_entry("[db]:0").is_none());
        for expr in [
            "db:2222",
            "[db]:2222",
            "[::1]:2222",
            "web-[1:2]:2222",
            "[1:2]:2222",
        ] {
            let hosts = expand_string(expr).unwrap();
            assert!(hosts.iter().all(|h| h.port == Some(2222)));
            for h in hosts {
                assert_eq!(expand_string(&h.label(&None)).unwrap(), vec![h]);
            }
        }
    }

    #[test]
    fn normalize_known_host_entry_skips_hashed_entries() {
        assert_eq!(normalize_known_host_entry("|1|salt|hash"), None);
    }

    #[test]
    fn picker_skips_patterns_hashes_and_revoked_entries_but_keeps_ports() {
        let list = parse_known_hosts("db,db ssh-ed25519 key\n[db]:2222 ssh-rsa key\n|1|salt|hash ssh-rsa key\n@revoked old ssh-rsa key\n@cert-authority *.net ssh-rsa key\ninvalid");
        assert_eq!(list.hashed, 1);
        assert_eq!(
            list.hosts
                .iter()
                .map(|h| h.label(&None))
                .collect::<Vec<_>>(),
            ["db", "db:2222"]
        );
    }
}
