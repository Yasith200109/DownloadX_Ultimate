use serde::Serialize;

#[cfg(windows)]
use std::{collections::HashMap, ffi::CStr};
#[cfg(windows)]
use windows_sys::Win32::{
    Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_SUCCESS},
    NetworkManagement::IpHelper::{GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH},
    Networking::WinSock::AF_UNSPEC,
};
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkAdapter {
    /// Stable Windows adapter GUID/name from IP Helper.
    pub id: String,
    pub name: String,
    pub description: String,
    pub adapter_type: String,
    pub operational_status: String,
    pub is_up: bool,
    pub has_gateway: bool,
    pub ip_addresses: Vec<String>,
    pub gateways: Vec<String>,
    pub ipv4_index: u32,
    pub ipv6_index: u32,
    pub ipv4_metric: u32,
    pub ipv6_metric: u32,
    pub receive_link_speed_bps: u64,
    pub transmit_link_speed_bps: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkSnapshot {
    pub platform: &'static str,
    pub adapters: Vec<NetworkAdapter>,
    pub active_adapter_count: usize,
    pub connected_adapter_count: usize,
}

fn adapter_counts(adapters: &[NetworkAdapter]) -> (usize, usize) {
    let connected = adapters.iter().filter(|item| item.is_up).count();
    let active = adapters.iter().filter(|item| item.is_up && item.has_gateway).count();
    (active, connected)
}

#[cfg(windows)]
fn adapter_type(value: ipconfig::IfType) -> &'static str {
    match value {
        ipconfig::IfType::EthernetCsmacd => "ethernet",
        ipconfig::IfType::Ieee80211 => "wifi",
        ipconfig::IfType::Ppp => "ppp",
        ipconfig::IfType::Tunnel => "tunnel",
        ipconfig::IfType::SoftwareLoopback => "loopback",
        ipconfig::IfType::Other => "other",
        ipconfig::IfType::Iso88025Tokenring => "token-ring",
        ipconfig::IfType::Atm => "atm",
        ipconfig::IfType::Ieee1394 => "firewire",
        ipconfig::IfType::Unsupported | ipconfig::IfType::__Nonexhaustive => "unknown",
    }
}

#[cfg(windows)]
fn operational_status(value: ipconfig::OperStatus) -> &'static str {
    match value {
        ipconfig::OperStatus::IfOperStatusUp => "up",
        ipconfig::OperStatus::IfOperStatusDown => "down",
        ipconfig::OperStatus::IfOperStatusTesting => "testing",
        ipconfig::OperStatus::IfOperStatusUnknown => "unknown",
        ipconfig::OperStatus::IfOperStatusDormant => "dormant",
        ipconfig::OperStatus::IfOperStatusNotPresent => "not-present",
        ipconfig::OperStatus::IfOperStatusLowerLayerDown => "lower-layer-down",
    }
}

#[cfg(windows)]
fn discover_ipv4_indices() -> Result<HashMap<String, u32>, String> {
    // ipconfig 0.3 exposes IPv6IfIndex but not IPv4 IfIndex. Read the latter
    // from GetAdaptersAddresses and join by the stable adapter GUID/name.
    unsafe {
        let mut buffer_len = 16 * 1024u32;
        let mut buffer = Vec::<u8>::new();
        let mut status = ERROR_BUFFER_OVERFLOW;

        while status == ERROR_BUFFER_OVERFLOW {
            buffer.resize(buffer_len as usize, 0);
            status = GetAdaptersAddresses(
                AF_UNSPEC as u32,
                0,
                std::ptr::null(),
                buffer.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH,
                &mut buffer_len,
            );
        }

        if status != ERROR_SUCCESS {
            return Err(format!("IPv4 interface-index discovery failed with Windows error {status}."));
        }

        let mut indices = HashMap::new();
        let mut current = buffer.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !current.is_null() {
            let adapter = current.read_unaligned();
            if !adapter.AdapterName.is_null() {
                let name = CStr::from_ptr(adapter.AdapterName.cast())
                    .to_string_lossy()
                    .into_owned();
                let ipv4_index = adapter.Anonymous1.Anonymous.IfIndex;
                if ipv4_index != 0 {
                    indices.insert(name, ipv4_index);
                }
            }
            current = adapter.Next;
        }
        Ok(indices)
    }
}

#[cfg(windows)]
pub fn discover_adapters() -> Result<NetworkSnapshot, String> {
    let ipv4_indices = discover_ipv4_indices()?;
    let system_adapters = ipconfig::get_adapters()
        .map_err(|error| format!("Windows network adapter discovery failed: {error}"))?;

    let mut adapters = system_adapters
        .into_iter()
        .map(|adapter| {
            let status = operational_status(adapter.oper_status());
            let gateways = adapter.gateways().iter().map(ToString::to_string).collect::<Vec<_>>();
            NetworkAdapter {
                id: adapter.adapter_name().to_string(),
                name: adapter.friendly_name().to_string(),
                description: adapter.description().to_string(),
                adapter_type: adapter_type(adapter.if_type()).to_string(),
                operational_status: status.to_string(),
                is_up: status == "up",
                has_gateway: !gateways.is_empty(),
                ip_addresses: adapter.ip_addresses().iter().map(ToString::to_string).collect(),
                gateways,
                ipv4_index: ipv4_indices.get(adapter.adapter_name()).copied().unwrap_or(0),
                ipv6_index: adapter.ipv6_if_index(),
                ipv4_metric: adapter.ipv4_metric(),
                ipv6_metric: adapter.ipv6_metric(),
                receive_link_speed_bps: adapter.receive_link_speed(),
                transmit_link_speed_bps: adapter.transmit_link_speed(),
            }
        })
        .collect::<Vec<_>>();

    adapters.sort_by(|left, right| {
        right.is_up.cmp(&left.is_up)
            .then_with(|| right.has_gateway.cmp(&left.has_gateway))
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
    });

    let (active_adapter_count, connected_adapter_count) = adapter_counts(&adapters);

    Ok(NetworkSnapshot {
        platform: "windows",
        adapters,
        active_adapter_count,
        connected_adapter_count,
    })
}


/// IPv6 link-local addresses need a scope/interface identifier that Reqwest's
/// local_address(IpAddr) API cannot express. Keep them unavailable until the
/// transfer connector can bind a socket to an explicit Windows interface index.
pub fn is_supported_source_ip(address: std::net::IpAddr) -> bool {
    match address {
        std::net::IpAddr::V4(ip) => !ip.is_unspecified() && !ip.is_multicast(),
        std::net::IpAddr::V6(ip) => {
            let octets = ip.octets();
            let link_local = octets[0] == 0xfe && (octets[1] & 0xc0) == 0x80;
            !ip.is_unspecified() && !ip.is_multicast() && !link_local
        }
    }
}

/// Confirm that a source address belongs to an adapter that is currently up.
pub fn address_is_on_up_adapter(address: &str, adapters: &[NetworkAdapter]) -> bool {
    let Ok(requested) = address.parse::<std::net::IpAddr>() else { return false; };
    adapters.iter().any(|adapter| {
        adapter.is_up && adapter.ip_addresses.iter().any(|candidate| {
            candidate.parse::<std::net::IpAddr>().ok() == Some(requested)
        })
    })
}

/// Validate a selected source IP against the live adapter snapshot.
pub fn validate_source_address(address: &str) -> Result<(), String> {
    let snapshot = discover_adapters()?;
    if address_is_on_up_adapter(address, &snapshot.adapters) {
        Ok(())
    } else {
        Err("The selected source IP is not assigned to a currently active network adapter. Refresh Network Studio and choose an active adapter address.".into())
    }
}

#[cfg(not(windows))]
pub fn discover_adapters() -> Result<NetworkSnapshot, String> {
    Err("Network adapter discovery is currently supported on Windows only.".into())
}

#[cfg(test)]
mod tests {
    use super::*;


    #[test]
    #[test]
    #[test]
    fn source_ip_support_excludes_scoped_ipv6_link_local_addresses() {
        use std::net::IpAddr;
        assert!(is_supported_source_ip("192.168.1.2".parse::<IpAddr>().unwrap()));
        assert!(is_supported_source_ip("2001:db8::2".parse::<IpAddr>().unwrap()));
        assert!(is_supported_source_ip("fd12:3456::2".parse::<IpAddr>().unwrap()));
        assert!(!is_supported_source_ip("fe80::2".parse::<IpAddr>().unwrap()));
        assert!(!is_supported_source_ip("ff02::1".parse::<IpAddr>().unwrap()));
        assert!(!is_supported_source_ip("::".parse::<IpAddr>().unwrap()));
    }

    fn source_address_must_belong_to_an_up_adapter() {
        let make = |id: &str, is_up: bool, ips: &[&str]| NetworkAdapter {
            id: id.into(), name: id.into(), description: String::new(),
            adapter_type: "ethernet".into(), operational_status: "up".into(),
            is_up, has_gateway: false, ip_addresses: ips.iter().map(|ip| (*ip).into()).collect(),
            gateways: vec![], ipv4_index: 0, ipv6_index: 0, ipv4_metric: 0, ipv6_metric: 0,
            receive_link_speed_bps: 0, transmit_link_speed_bps: 0,
        };
        let adapters = vec![
            make("wifi", true, &["192.168.1.25", "2001:db8::25"]),
            make("disabled", false, &["10.0.0.8"]),
        ];
        assert!(address_is_on_up_adapter("192.168.1.25", &adapters));
        assert!(address_is_on_up_adapter("2001:db8::25", &adapters));
        assert!(!address_is_on_up_adapter("10.0.0.8", &adapters));
        assert!(!address_is_on_up_adapter("192.168.1.99", &adapters));
        assert!(!address_is_on_up_adapter("not-an-ip", &adapters));
    }

    #[test]
    fn adapter_snapshot_counts_only_operational_and_gateway_adapters() {
        let adapters = vec![
            NetworkAdapter {
                id: "wifi-guid".into(),
                name: "Wi-Fi".into(),
                description: "Wireless adapter".into(),
                adapter_type: "wifi".into(),
                operational_status: "up".into(),
                is_up: true,
                has_gateway: true,
                ip_addresses: vec!["192.168.1.20".into()],
                gateways: vec!["192.168.1.1".into()],
                ipv4_index: 12,
                ipv6_index: 7,
                ipv4_metric: 25,
                ipv6_metric: 25,
                receive_link_speed_bps: 300_000_000,
                transmit_link_speed_bps: 300_000_000,
            },
            NetworkAdapter {
                id: "vpn-guid".into(),
                name: "VPN".into(),
                description: "Virtual adapter".into(),
                adapter_type: "tunnel".into(),
                operational_status: "up".into(),
                is_up: true,
                has_gateway: false,
                ip_addresses: vec![],
                gateways: vec![],
                ipv4_index: 0,
                ipv6_index: 0,
                ipv4_metric: 0,
                ipv6_metric: 0,
                receive_link_speed_bps: 0,
                transmit_link_speed_bps: 0,
            },
        ];

        assert_eq!(adapter_counts(&adapters), (1, 2));
    }
 
    #[cfg(windows)]
    #[test]
    fn windows_adapter_type_mapping_is_stable() {
        assert_eq!(adapter_type(ipconfig::IfType::Ieee80211), "wifi");
        assert_eq!(adapter_type(ipconfig::IfType::EthernetCsmacd), "ethernet");
        assert_eq!(adapter_type(ipconfig::IfType::Tunnel), "tunnel");
    }
}
