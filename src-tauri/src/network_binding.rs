//! Windows per-socket interface selection primitives.
//!
//! This helper is intentionally separate from the HTTP client. Reqwest still
//! owns socket creation, so this primitive is not yet used for downloads.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpFamily { V4, V6 }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindingError { ZeroInterfaceIndex }

impl std::fmt::Display for BindingError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ZeroInterfaceIndex => formatter.write_str("Interface index must be non-zero."),
        }
    }
}
impl std::error::Error for BindingError {}

/// IPv4 IP_UNICAST_IF uses network byte order; IPv6 IPV6_UNICAST_IF uses host byte order.
pub fn encode_interface_index(family: IpFamily, interface_index: u32) -> Result<[u8; 4], BindingError> {
    if interface_index == 0 { return Err(BindingError::ZeroInterfaceIndex); }
    Ok(match family {
        IpFamily::V4 => interface_index.to_be_bytes(),
        IpFamily::V6 => interface_index.to_ne_bytes(),
    })
}

#[cfg(windows)]
pub fn apply_interface_to_socket(
    socket: windows_sys::Win32::Networking::WinSock::SOCKET,
    family: IpFamily,
    interface_index: u32,
) -> std::io::Result<()> {
    use std::{io, mem::size_of};
    use windows_sys::Win32::Networking::WinSock::{
        setsockopt, WSAGetLastError, IPPROTO_IP, IPPROTO_IPV6, IP_UNICAST_IF,
        IPV6_UNICAST_IF, SOCKET_ERROR,
    };

    let encoded = encode_interface_index(family, interface_index)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    let (level, option) = match family {
        IpFamily::V4 => (IPPROTO_IP, IP_UNICAST_IF),
        IpFamily::V6 => (IPPROTO_IPV6, IPV6_UNICAST_IF),
    };

    // SAFETY: caller provides a live Winsock socket; encoded is a valid DWORD buffer.
    let result = unsafe {
        setsockopt(socket, level, option, encoded.as_ptr(), size_of::<u32>() as i32)
    };
    if result == SOCKET_ERROR {
        let code = unsafe { WSAGetLastError() };
        return Err(io::Error::from_raw_os_error(code));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipv4_index_uses_network_byte_order() {
        assert_eq!(encode_interface_index(IpFamily::V4, 0x0102_0304), Ok([1, 2, 3, 4]));
    }

    #[test]
    fn ipv6_index_uses_host_byte_order() {
        assert_eq!(encode_interface_index(IpFamily::V6, 0x0102_0304), Ok(0x0102_0304u32.to_ne_bytes()));
    }

    #[test]
    fn zero_index_is_rejected_for_both_families() {
        assert_eq!(encode_interface_index(IpFamily::V4, 0), Err(BindingError::ZeroInterfaceIndex));
        assert_eq!(encode_interface_index(IpFamily::V6, 0), Err(BindingError::ZeroInterfaceIndex));
    }
}

/// These Windows-only tests exercise the real Winsock options on live sockets
/// and read the values back. They verify socket configuration, not outbound
/// routing or HTTP-client integration.
#[cfg(all(test, windows))]
mod windows_socket_tests {
    use super::{apply_interface_to_socket, IpFamily};
    use std::{mem::size_of, os::windows::io::AsRawSocket};
    use windows_sys::Win32::Networking::WinSock::{
        getsockopt, IPPROTO_IP, IPPROTO_IPV6, IP_UNICAST_IF, IPV6_UNICAST_IF,
        SOCKET,
    };

    const LOOPBACK_INTERFACE_INDEX: u32 = 1;

    #[test]
    fn ipv4_interface_option_is_applied_to_a_live_winsock_socket() {
        let socket = tokio::net::TcpSocket::new_v4()
            .expect("Windows IPv4 socket should be available");
        let raw_socket = socket.as_raw_socket() as SOCKET;

        apply_interface_to_socket(raw_socket, IpFamily::V4, LOOPBACK_INTERFACE_INDEX)
            .expect("IP_UNICAST_IF should accept the Windows loopback interface index");

        let mut actual = 0u32;
        let mut length = size_of::<u32>() as i32;
        let result = unsafe {
            getsockopt(
                raw_socket,
                IPPROTO_IP,
                IP_UNICAST_IF,
                (&mut actual as *mut u32).cast(),
                &mut length,
            )
        };
        assert_eq!(result, 0, "getsockopt(IP_UNICAST_IF) should succeed");
        assert_eq!(length as usize, size_of::<u32>());
        assert_eq!(actual, LOOPBACK_INTERFACE_INDEX, "Winsock read-back should report the configured interface index");
    }

    #[test]
    fn ipv6_interface_option_is_applied_to_a_live_winsock_socket() {
        let socket = tokio::net::TcpSocket::new_v6()
            .expect("Windows IPv6 socket should be available");
        let raw_socket = socket.as_raw_socket() as SOCKET;

        apply_interface_to_socket(raw_socket, IpFamily::V6, LOOPBACK_INTERFACE_INDEX)
            .expect("IPV6_UNICAST_IF should accept the Windows loopback interface index");

        let mut actual = 0u32;
        let mut length = size_of::<u32>() as i32;
        let result = unsafe {
            getsockopt(
                raw_socket,
                IPPROTO_IPV6,
                IPV6_UNICAST_IF,
                (&mut actual as *mut u32).cast(),
                &mut length,
            )
        };
        assert_eq!(result, 0, "getsockopt(IPV6_UNICAST_IF) should succeed");
        assert_eq!(length as usize, size_of::<u32>());
        assert_eq!(actual, LOOPBACK_INTERFACE_INDEX);
    }
}
