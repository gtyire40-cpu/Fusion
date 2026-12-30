//! Finding the Master on the local network with mDNS / DNS-SD.
//!
//! The Master announces `_fusion._tcp.local.`; Workers browse for it. Being
//! found grants nothing: a new Worker still needs a pairing code, and a
//! paired one only accepts a Master that proves, over TLS, that it holds the
//! CA the Worker saved when pairing. The `ca` TXT value only helps a Worker
//! pick its own Master when several are visible.

use std::{
    collections::{BTreeMap, HashMap},
    fmt,
    net::{IpAddr, SocketAddr, SocketAddrV6},
    path::Path,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use mdns_sd::{IfKind, ScopedIp, ServiceDaemon, ServiceEvent, ServiceInfo};

use crate::{ConnectionType, classify_interface};

/// DNS-SD service type of a Fusion Master.
pub const SERVICE_TYPE: &str = "_fusion._tcp.local.";
/// Version of the announcement format (TXT `v`).
pub const ANNOUNCEMENT_VERSION: &str = "1";
/// Hex characters of the CA fingerprint published in TXT `ca`.
pub const CA_PREFIX_LEN: usize = 16;
/// How long a Worker listens for announcements.
pub const BROWSE_TIME: Duration = Duration::from_secs(3);
/// After the wanted Master answers, how long to keep listening for the rest
/// of its addresses (they arrive in several answers, one per interface).
const GRACE_AFTER_MATCH: Duration = Duration::from_millis(700);

/// One address where a Master was seen, with what is needed to connect to
/// it: the interface (and its index, the scope of an IPv6 link-local
/// address) and the kind of link, used to prefer Ethernet.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MasterAddress {
    pub ip: IpAddr,
    pub interface: Option<String>,
    pub scope_id: u32,
    pub connection: ConnectionType,
}

impl MasterAddress {
    /// The socket address for `port`, with the scope a link-local IPv6
    /// address needs (`fe80::1%eth0`).
    pub fn socket_addr(&self, port: u16) -> SocketAddr {
        match self.ip {
            IpAddr::V6(ip) if is_link_local_v6(&self.ip) => {
                SocketAddr::V6(SocketAddrV6::new(ip, port, 0, self.scope_id))
            }
            ip => SocketAddr::new(ip, port),
        }
    }

    /// Link-local IPv6 addresses only work with their interface, which can
    /// change across reboots, so they are rediscovered instead of saved.
    pub fn is_link_local(&self) -> bool {
        is_link_local_v6(&self.ip)
    }

    /// Sort key: Ethernet before Wi-Fi before anything else, then IPv4,
    /// global IPv6 and link-local IPv6; loopback last.
    fn preference(&self) -> (u8, u8) {
        let link = match self.connection {
            ConnectionType::Ethernet => 0,
            ConnectionType::Wifi => 1,
            ConnectionType::Loopback => 3,
            _ => 2,
        };
        let family = if self.ip.is_loopback() {
            3
        } else if self.ip.is_ipv4() {
            0
        } else if self.is_link_local() {
            2
        } else {
            1
        };
        (link, family)
    }
}

impl MasterAddress {
    /// Parses an address typed by the user: an IP address, or an IPv6
    /// link-local address with its interface (`fe80::1%eth0` or
    /// `fe80::1%2`). A link-local address without its interface is refused:
    /// the same `fe80::` can exist on every link, and the kernel cannot
    /// connect to it without knowing which one.
    pub fn parse_typed(text: &str) -> Result<Self, String> {
        parse_typed_with(text, &local_interface_indexes())
    }
}

/// Name and index of every local network interface.
fn local_interface_indexes() -> Vec<(String, u32)> {
    let mut interfaces: Vec<(String, u32)> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|interface| Some((interface.name, interface.index?)))
        .collect();
    interfaces.sort();
    interfaces.dedup();
    interfaces
}

fn parse_typed_with(text: &str, interfaces: &[(String, u32)]) -> Result<MasterAddress, String> {
    let text = text.trim();
    let (ip_text, scope) = match text.split_once('%') {
        Some((ip, scope)) => (ip, Some(scope)),
        None => (text, None),
    };
    let ip: IpAddr = ip_text
        .parse()
        .map_err(|_| format!("{ip_text:?} is not an IP address"))?;
    let link_local = is_link_local_v6(&ip);
    let Some(scope) = scope else {
        if link_local {
            return Err(format!(
                "{ip} is an IPv6 link-local address and needs its interface, for example                  {ip}%eth0 (`ip -6 addr` shows the interface of each fe80:: address)"
            ));
        }
        return Ok(MasterAddress::from(ip));
    };
    if !link_local {
        return Err(format!(
            "only IPv6 link-local addresses (fe80::) take an interface; use {ip} without %{scope}"
        ));
    }
    let found = match scope.parse::<u32>() {
        Ok(index) => interfaces.iter().find(|(_, i)| *i == index),
        Err(_) => interfaces.iter().find(|(name, _)| name == scope),
    };
    let Some((interface, scope_id)) = found else {
        let names: Vec<&str> = interfaces.iter().map(|(name, _)| name.as_str()).collect();
        return Err(format!(
            "this machine has no network interface {scope:?} (it has: {})",
            names.join(", ")
        ));
    };
    Ok(MasterAddress {
        ip,
        interface: Some(interface.clone()),
        scope_id: *scope_id,
        connection: ConnectionType::Other,
    })
}

impl From<IpAddr> for MasterAddress {
    /// An address typed by the user or remembered from an earlier run.
    fn from(ip: IpAddr) -> Self {
        Self {
            ip,
            interface: None,
            scope_id: 0,
            connection: ConnectionType::Other,
        }
    }
}

impl fmt::Display for MasterAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (&self.interface, self.is_link_local()) {
            (Some(interface), true) => write!(f, "{}%{interface}", self.ip),
            _ => write!(f, "{}", self.ip),
        }
    }
}

fn is_link_local_v6(ip: &IpAddr) -> bool {
    matches!(ip, IpAddr::V6(v6) if (v6.segments()[0] & 0xffc0) == 0xfe80)
}

/// A Master found on the network.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredMaster {
    /// Instance name, for example `pop-os-177d`.
    pub instance: String,
    /// First [`CA_PREFIX_LEN`] hex characters of its CA fingerprint.
    pub ca_prefix: String,
    /// Port of the node (mTLS) service.
    pub node_port: u16,
    /// Port of the code pairing service, if announced.
    pub pairing_port: Option<u16>,
    /// Port of the TLS pairing service (status of manual approvals).
    pub approval_port: Option<u16>,
    /// Where it can be reached, most preferred first.
    pub addresses: Vec<MasterAddress>,
}

impl DiscoveredMaster {
    /// Whether this Master's CA can be the one with `fingerprint` (the full
    /// SHA-256 in hex). Only a hint: TLS decides.
    pub fn matches_ca(&self, fingerprint: &str) -> bool {
        self.ca_prefix.len() == CA_PREFIX_LEN
            && fingerprint
                .get(..CA_PREFIX_LEN)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(&self.ca_prefix))
    }
}

/// What the Master publishes.
pub struct AnnounceOptions<'a> {
    pub ca_fingerprint: &'a str,
    pub node_port: u16,
    /// Code pairing port; `None` when that service is not reachable at the
    /// announced addresses (bound to another address).
    pub pairing_port: Option<u16>,
    /// TLS pairing port (approval status); `None` as above.
    pub approval_port: Option<u16>,
    /// Interfaces to announce on; empty means all but loopback.
    pub interfaces: &'a [String],
    /// Where the node service listens: one address is announced alone; an
    /// unspecified IPv4 address (`0.0.0.0`, no IPv6) announces only IPv4;
    /// `[::]` (both families) announces every address.
    pub listen: IpAddr,
}

/// A running announcement. [`Announcement::withdraw`] removes it from the
/// network; dropping it stops the mDNS thread without waiting.
pub struct Announcement {
    daemon: Option<ServiceDaemon>,
    fullname: String,
    pub instance: String,
}

impl Announcement {
    /// Withdraws the announcement, waiting up to a second for the goodbye
    /// to be sent. Blocking: from async code, call it in `spawn_blocking`.
    pub fn withdraw(mut self) {
        if let Some(daemon) = self.daemon.take() {
            if let Ok(receiver) = daemon.unregister(&self.fullname) {
                let _ = receiver.recv_timeout(Duration::from_secs(1));
            }
            let _ = daemon.shutdown();
        }
    }
}

impl Drop for Announcement {
    fn drop(&mut self) {
        if let Some(daemon) = self.daemon.take() {
            let _ = daemon.unregister(&self.fullname);
            let _ = daemon.shutdown();
        }
    }
}

/// Starts announcing this Master on the local network.
pub fn announce(options: &AnnounceOptions<'_>) -> Result<Announcement> {
    let host = host_label();
    let ca_prefix: String = options
        .ca_fingerprint
        .chars()
        .take(CA_PREFIX_LEN)
        .collect::<String>()
        .to_ascii_lowercase();
    let instance = format!("{host}-{}", &ca_prefix[..4.min(ca_prefix.len())]);
    if !options.interfaces.is_empty() {
        // A mistyped name would silently announce nowhere.
        let existing: Vec<String> = if_addrs::get_if_addrs()
            .with_context(|| {
                fusion_i18n::t!(
                    "listing network interfaces",
                    "listando las interfaces de red"
                )
            })?
            .into_iter()
            .map(|interface| interface.name)
            .collect();
        for interface in options.interfaces {
            anyhow::ensure!(
                existing.contains(interface),
                "there is no network interface named {interface:?} with an address \
                 (available: {})",
                {
                    let mut names = existing.clone();
                    names.sort();
                    names.dedup();
                    names.join(", ")
                }
            );
        }
    }
    let daemon = ServiceDaemon::new().with_context(|| {
        fusion_i18n::t!("starting the mDNS service", "arrancando el servicio mDNS")
    })?;
    match register(&daemon, options, &instance, &ca_prefix) {
        Ok(fullname) => Ok(Announcement {
            daemon: Some(daemon),
            fullname,
            instance,
        }),
        Err(error) => {
            // Do not leave the mDNS thread and its sockets behind.
            let _ = daemon.shutdown();
            Err(error)
        }
    }
}

fn register(
    daemon: &ServiceDaemon,
    options: &AnnounceOptions<'_>,
    instance: &str,
    ca_prefix: &str,
) -> Result<String> {
    if options.interfaces.is_empty() {
        // Loopback addresses mean nothing to other machines.
        daemon
            .disable_interface(vec![IfKind::LoopbackV4, IfKind::LoopbackV6])
            .with_context(|| {
                fusion_i18n::t!(
                    "excluding loopback from mDNS",
                    "dejando fuera de mDNS la interfaz local"
                )
            })?;
    } else {
        daemon.disable_interface(IfKind::All).with_context(|| {
            fusion_i18n::t!(
                "limiting mDNS to the chosen interfaces",
                "limitando mDNS a las interfaces elegidas"
            )
        })?;
        for interface in options.interfaces {
            daemon
                .enable_interface(IfKind::Name(interface.clone()))
                .with_context(|| format!("enabling mDNS on {interface}"))?;
        }
    }
    let ipv4_only = options.listen == IpAddr::from([0, 0, 0, 0]);
    if ipv4_only {
        // Nothing listens on IPv6: announcing those addresses would only
        // send Workers to closed ports.
        daemon.disable_interface(IfKind::IPv6).with_context(|| {
            fusion_i18n::t!("excluding IPv6 from mDNS", "dejando IPv6 fuera de mDNS")
        })?;
    }
    let pairing_port = options.pairing_port.map(|port| port.to_string());
    let approval_port = options.approval_port.map(|port| port.to_string());
    let mut properties = vec![("v", ANNOUNCEMENT_VERSION), ("ca", ca_prefix)];
    if let Some(port) = &pairing_port {
        properties.push(("pair", port.as_str()));
    }
    if let Some(port) = &approval_port {
        properties.push(("approve", port.as_str()));
    }
    let fixed_address = (!options.listen.is_unspecified()).then(|| options.listen.to_string());
    // The SRV target is this instance's own name, not the machine's: two
    // machines with the same host name (e.g. "pop-os") must not mix their
    // addresses.
    let info = ServiceInfo::new(
        SERVICE_TYPE,
        instance,
        &format!("{instance}.local."),
        fixed_address.clone().unwrap_or_default().as_str(),
        options.node_port,
        &properties[..],
    )
    .with_context(|| {
        fusion_i18n::t!(
            "building the mDNS announcement",
            "preparando el anuncio mDNS"
        )
    })?;
    // Without a fixed address, follow the host's addresses as they change.
    let info = if fixed_address.is_none() {
        info.enable_addr_auto()
    } else {
        info
    };
    let fullname = info.get_fullname().to_owned();
    daemon.register(info).with_context(|| {
        fusion_i18n::t!(
            "publishing the mDNS announcement",
            "publicando el anuncio mDNS"
        )
    })?;
    Ok(fullname)
}

/// A DNS label from the host name: lowercase letters, digits and dashes.
fn host_label() -> String {
    let raw = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    let label: String = raw
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let label = label.trim_matches('-');
    if label.is_empty() {
        "fusion-master".to_owned()
    } else {
        label.chars().take(40).collect()
    }
}

/// Listens for Masters for up to `timeout`. With `wanted_ca`, returns as
/// soon as a Master with that CA fingerprint answers. Without it, while no
/// Master answers, for up to three times as long: Wi-Fi loses a question or
/// its answer now and then, and they are asked again after 1, 3 and 7 s.
pub fn browse(timeout: Duration, wanted_ca: Option<&str>) -> Result<Vec<DiscoveredMaster>> {
    let daemon = ServiceDaemon::new().with_context(|| {
        fusion_i18n::t!("starting the mDNS service", "arrancando el servicio mDNS")
    })?;
    let receiver = match daemon.browse(SERVICE_TYPE) {
        Ok(receiver) => receiver,
        Err(error) => {
            let _ = daemon.shutdown();
            return Err(error).with_context(|| {
                fusion_i18n::t!(
                    "searching for Fusion Masters with mDNS",
                    "buscando Masters de Fusion con mDNS"
                )
            });
        }
    };
    let interface_types = interface_types();
    let mut deadline = Instant::now() + timeout;
    let patience = if wanted_ca.is_none() {
        deadline + timeout * 2
    } else {
        deadline
    };
    let mut found: BTreeMap<String, DiscoveredMaster> = BTreeMap::new();
    loop {
        let until = if found.is_empty() { patience } else { deadline };
        let Some(left) = until.checked_duration_since(Instant::now()) else {
            break;
        };
        let Ok(event) = receiver.recv_timeout(left) else {
            break;
        };
        let ServiceEvent::ServiceResolved(service) = event else {
            continue;
        };
        let addresses = service.addresses.iter().map(scoped_address).collect();
        let master = master_from_parts(
            &service.fullname,
            service.port,
            |key| service.get_property_val_str(key).map(str::to_owned),
            addresses,
            &interface_types,
        );
        let Some(master) = master else { continue };
        let done = wanted_ca.is_some_and(|ca| master.matches_ca(ca));
        // Same name but another CA or port is another Master (or a fake
        // one): kept apart, never mixed.
        let key = format!(
            "{} {} {}",
            master.instance, master.ca_prefix, master.node_port
        );
        match found.get_mut(&key) {
            Some(known) => merge(known, master),
            None => {
                found.insert(key, master);
            }
        }
        // Its other addresses come in further answers: wait a moment.
        let grace = Instant::now() + GRACE_AFTER_MATCH;
        if done {
            deadline = deadline.min(grace);
        } else if deadline < Instant::now() {
            deadline = grace;
        }
    }
    let _ = daemon.stop_browse(SERVICE_TYPE);
    let _ = daemon.shutdown();
    Ok(found.into_values().collect())
}

fn merge(known: &mut DiscoveredMaster, update: DiscoveredMaster) {
    for address in update.addresses {
        if !known.addresses.contains(&address) {
            known.addresses.push(address);
        }
    }
    known.addresses.sort_by_key(MasterAddress::preference);
}

/// (address, interface name, interface index) as mDNS reported it.
type RawAddress = (IpAddr, Option<String>, u32);

fn scoped_address(address: &ScopedIp) -> RawAddress {
    match address {
        ScopedIp::V4(v4) => {
            let interface = v4.interface_ids().first();
            (
                IpAddr::V4(*v4.addr()),
                interface.map(|id| id.name.clone()),
                interface.map_or(0, |id| id.index),
            )
        }
        ScopedIp::V6(v6) => (
            IpAddr::V6(*v6.addr()),
            Some(v6.scope_id().name.clone()).filter(|name| !name.is_empty()),
            v6.scope_id().index,
        ),
        other => (other.to_ip_addr(), None, 0),
    }
}

/// Builds a [`DiscoveredMaster`] from an announcement, or `None` if it is
/// not one this version understands.
fn master_from_parts(
    fullname: &str,
    port: u16,
    txt: impl Fn(&str) -> Option<String>,
    addresses: Vec<RawAddress>,
    interface_types: &HashMap<String, ConnectionType>,
) -> Option<DiscoveredMaster> {
    if txt("v").as_deref() != Some(ANNOUNCEMENT_VERSION) || port == 0 {
        return None;
    }
    let ca_prefix = txt("ca")?.to_ascii_lowercase();
    if ca_prefix.len() != CA_PREFIX_LEN || !ca_prefix.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let instance = mdns_sd::instance_name_unescaped(fullname);
    let mut addresses: Vec<MasterAddress> = addresses
        .into_iter()
        .filter(|(ip, _, scope)| !(is_link_local_v6(ip) && *scope == 0))
        .map(|(ip, interface, scope_id)| MasterAddress {
            connection: interface
                .as_ref()
                .and_then(|name| interface_types.get(name).copied())
                .unwrap_or(ConnectionType::Other),
            ip,
            interface,
            scope_id,
        })
        .collect();
    addresses.sort_by_key(MasterAddress::preference);
    addresses.dedup();
    Some(DiscoveredMaster {
        instance,
        ca_prefix,
        node_port: port,
        pairing_port: txt("pair").and_then(|value| value.parse().ok()),
        approval_port: txt("approve").and_then(|value| value.parse().ok()),
        addresses,
    })
}

fn interface_types() -> HashMap<String, ConnectionType> {
    let class_net = Path::new("/sys/class/net");
    std::fs::read_dir(class_net)
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|entry| entry.file_name().into_string().ok())
                .map(|name| {
                    let kind = classify_interface(&name, class_net);
                    (name, kind)
                })
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const CA: &str = "177d172987ec9e6e35545d14d4f62829f71dddf99601d95e16cada01c9141ec5";

    fn types() -> HashMap<String, ConnectionType> {
        HashMap::from([
            ("eno1".to_owned(), ConnectionType::Ethernet),
            ("wlp2s0".to_owned(), ConnectionType::Wifi),
            ("lo".to_owned(), ConnectionType::Loopback),
        ])
    }

    fn txt(values: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |key| {
            values
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| (*value).to_owned())
        }
    }

    fn ip(text: &str) -> IpAddr {
        text.parse().expect("IP")
    }

    fn interfaces() -> Vec<(String, u32)> {
        vec![("lo".to_owned(), 1), ("eno1".to_owned(), 2)]
    }

    #[test]
    fn a_typed_link_local_address_keeps_its_interface_and_scope() {
        for typed in ["fe80::1%eno1", "fe80::1%2", " fe80::1%eno1 "] {
            let address = parse_typed_with(typed, &interfaces()).expect(typed);
            assert_eq!(address.interface.as_deref(), Some("eno1"), "{typed}");
            assert_eq!(address.scope_id, 2, "{typed}");
            assert_eq!(address.to_string(), "fe80::1%eno1");
            match address.socket_addr(50052) {
                SocketAddr::V6(v6) => assert_eq!(v6.scope_id(), 2),
                other => panic!("not IPv6: {other}"),
            }
            assert_eq!(address.socket_addr(50052).to_string(), "[fe80::1%2]:50052");
        }
    }

    #[test]
    fn typed_addresses_without_a_needed_interface_are_refused() {
        let error = parse_typed_with("fe80::1", &interfaces()).unwrap_err();
        assert!(error.contains("needs its interface"), "{error}");
        let error = parse_typed_with("fe80::1%wlan9", &interfaces()).unwrap_err();
        assert!(error.contains("no network interface \"wlan9\""), "{error}");
        assert!(
            error.contains("lo, eno1") || error.contains("eno1"),
            "{error}"
        );
        let error = parse_typed_with("fe80::1%7", &interfaces()).unwrap_err();
        assert!(error.contains("no network interface"), "{error}");
        let error = parse_typed_with("192.168.1.13%eno1", &interfaces()).unwrap_err();
        assert!(error.contains("only IPv6 link-local"), "{error}");
        let error = parse_typed_with("2001:db8::1%eno1", &interfaces()).unwrap_err();
        assert!(error.contains("only IPv6 link-local"), "{error}");
        let error = parse_typed_with("pop-os", &interfaces()).unwrap_err();
        assert!(error.contains("not an IP address"), "{error}");
    }

    #[test]
    fn typed_addresses_without_scope_stay_plain() {
        for typed in ["192.168.1.13", "2001:db8::1", "::1"] {
            let address = parse_typed_with(typed, &interfaces()).expect(typed);
            assert_eq!(address, MasterAddress::from(ip(typed)));
            assert_eq!(address.scope_id, 0);
        }
    }

    #[test]
    fn addresses_prefer_ethernet_then_ipv4_then_link_local() {
        let master = master_from_parts(
            "pop-os-177d._fusion._tcp.local.",
            50052,
            txt(&[
                ("v", "1"),
                ("ca", "177d172987ec9e6e"),
                ("pair", "50054"),
                ("approve", "50051"),
            ]),
            vec![
                (ip("192.168.1.13"), Some("wlp2s0".to_owned()), 3),
                (ip("fe80::1"), Some("eno1".to_owned()), 2),
                (ip("10.10.10.1"), Some("eno1".to_owned()), 2),
                (ip("2001:db8::1"), Some("eno1".to_owned()), 2),
                (ip("127.0.0.1"), Some("lo".to_owned()), 1),
                (ip("fe80::9"), None, 0),
            ],
            &types(),
        )
        .expect("valid announcement");
        assert_eq!(master.instance, "pop-os-177d");
        assert_eq!(master.node_port, 50052);
        assert_eq!(master.pairing_port, Some(50054));
        assert_eq!(master.approval_port, Some(50051));
        let order: Vec<String> = master.addresses.iter().map(ToString::to_string).collect();
        // fe80::9 without an interface cannot be used and is dropped.
        assert_eq!(
            order,
            [
                "10.10.10.1",
                "2001:db8::1",
                "fe80::1%eno1",
                "192.168.1.13",
                "127.0.0.1"
            ]
        );
        let link_local = &master.addresses[2];
        assert_eq!(
            link_local.socket_addr(50052).to_string(),
            "[fe80::1%2]:50052"
        );
        assert!(link_local.is_link_local());
        assert!(master.matches_ca(CA));
        assert!(master.matches_ca(&CA.to_ascii_uppercase()));
        assert!(!master.matches_ca("277d172987ec9e6e35"));
    }

    #[test]
    fn unknown_or_incomplete_announcements_are_ignored() {
        let addresses = || vec![(ip("10.0.0.1"), Some("eno1".to_owned()), 2)];
        let parse = |values: &'static [(&'static str, &'static str)]| {
            master_from_parts(
                "x._fusion._tcp.local.",
                50052,
                txt(values),
                addresses(),
                &types(),
            )
        };
        assert!(parse(&[("v", "2"), ("ca", "177d172987ec9e6e")]).is_none());
        assert!(parse(&[("ca", "177d172987ec9e6e")]).is_none());
        assert!(parse(&[("v", "1"), ("ca", "177d")]).is_none());
        assert!(parse(&[("v", "1"), ("ca", "zzzzzzzzzzzzzzzz")]).is_none());
        let master = parse(&[("v", "1"), ("ca", "177D172987EC9E6E")]).expect("valid");
        assert_eq!(master.ca_prefix, "177d172987ec9e6e");
        assert_eq!(master.pairing_port, None);
    }

    #[test]
    fn typed_addresses_connect_without_a_scope() {
        let address = MasterAddress::from(ip("192.168.1.13"));
        assert_eq!(address.socket_addr(50052).to_string(), "192.168.1.13:50052");
        assert_eq!(address.to_string(), "192.168.1.13");
        assert!(!address.is_link_local());
    }

    #[test]
    fn a_mistyped_interface_is_refused_instead_of_announcing_nowhere() {
        let error = announce(&AnnounceOptions {
            ca_fingerprint: CA,
            node_port: 50052,
            pairing_port: Some(50054),
            approval_port: Some(50051),
            interfaces: &["no-such-interface0".to_owned()],
            listen: IpAddr::from([0, 0, 0, 0]),
        })
        .err()
        .expect("unknown interface");
        let message = error.to_string();
        assert!(message.contains("no-such-interface0"), "{message}");
        assert!(message.contains("available:"), "{message}");
    }
}
