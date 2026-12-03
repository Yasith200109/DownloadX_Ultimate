# M4.1 — Windows network adapter discovery

## Scope

This milestone adds read-only Windows adapter discovery through the Windows IP Helper API, surfaced by the `ipconfig` Rust crate. It does not yet bind sockets to an adapter, alter Windows routing, combine ISP links, or promise bandwidth aggregation.

## Data exposed

- Stable adapter GUID/name and friendly display name
- Adapter description and type (Ethernet, Wi-Fi, PPP, tunnel, loopback, etc.)
- Operational status and whether the adapter is up
- Local IP addresses and configured gateways
- IPv4 and IPv6 interface indices (GUID-matched from Windows IP Helper)
- IPv4/IPv6 route metrics
- Receive/transmit link speeds reported by Windows
- Snapshot counts for operational adapters and operational adapters with a gateway

The command is read-only and performs a fresh OS enumeration on each invocation. It does not persist adapter identifiers because Windows can recreate interfaces and change their configuration.

## Socket-binding progress

A low-level Winsock option helper encodes and applies IP_UNICAST_IF (IPv4, network byte order) and IPV6_UNICAST_IF (IPv6, host byte order) to an existing socket. It remains a primitive for a future custom connector; it is not used by Reqwest.

The HTTP engine now supports optional per-transfer source-IP binding through Reqwest `ClientBuilder::local_address`. The selected local IP is persisted with download history and reused on resume. The same client is used by segmented workers and the single-stream fallback, so all connections in one transfer share the source address. Windows Reqwest does not expose its `interface()` binding option; source-IP binding is therefore not equivalent to pinning a Windows interface index. Windows routing still chooses the egress path, and actual egress/interface behavior must be verified on multi-adapter machines before claiming deterministic interface routing.

## Next steps

1. Add periodic refresh and change notifications.
2. Add Windows integration tests that verify source-IP binding on real sockets for IPv4 and IPv6. A local loopback integration test now checks that the actual transfer request originates from the selected IPv4 source address.
3. Verify actual egress interface selection on multi-adapter machines; do not equate source-IP binding with interface-index pinning.
4. If deterministic interface selection is required, integrate a custom socket connector that applies the Winsock interface option before connect without weakening TLS, proxy, redirect, or cancellation behavior.
5. Add per-interface health probes and failure detection.
6. Add a fair scheduler across independent upstream connections.

## Important networking constraint

Multiple adapters do not automatically mean multiple internet connections. Wi-Fi and Ethernet connected to the same upstream router usually share the same ISP bottleneck. The scheduler must distinguish independent uplinks and must never claim aggregate bandwidth without measured evidence.


## Source address selection

- The Add Download source selector offers addresses from operational adapters, including active adapters without a default gateway.
- IPv4 and non-link-local IPv6 addresses can be selected when they are assigned to an operational adapter.
- IPv6 link-local addresses (including scoped addresses), unspecified, loopback and multicast IPv6 addresses are not offered in the UI.
- Backend validation independently confirms the selected IP belongs to a currently operational adapter before starting the transfer.
- IPv6 source-address selection uses Reqwest local-address binding. It does not yet pin the socket to a Windows interface index; Windows routing still determines the egress interface.
