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

A low-level Winsock option helper now encodes and applies IP_UNICAST_IF (IPv4, network byte order) and IPV6_UNICAST_IF (IPv6, host byte order) to an existing socket. Unit tests cover both encodings and reject interface index zero.

This helper is not yet connected to the Reqwest transfer client. Reqwest currently owns socket creation, and the engine does not yet inject a pre-configured socket. No download is routed through a selected adapter at this stage.

## Next steps

1. Add periodic refresh and change notifications.
2. Build a Windows socket creation/connect layer that applies the interface option before connect.
3. Verify the actual egress path with local and controlled external tests for IPv4 and IPv6.
4. Integrate the verified connector into the HTTP transfer client without weakening TLS, proxy, redirect, or cancellation behavior.
5. Add per-interface health probes and failure detection.
6. Add a fair scheduler across independent upstream connections.

## Important networking constraint

Multiple adapters do not automatically mean multiple internet connections. Wi-Fi and Ethernet connected to the same upstream router usually share the same ISP bottleneck. The scheduler must distinguish independent uplinks and must never claim aggregate bandwidth without measured evidence.
