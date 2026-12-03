# M4.1 — Windows network adapter discovery

## Scope

This milestone adds read-only Windows adapter discovery through the Windows IP Helper API, surfaced by the `ipconfig` Rust crate. It does not yet bind sockets to an adapter, alter Windows routing, combine ISP links, or promise bandwidth aggregation.

## Data exposed

- Stable adapter GUID/name and friendly display name
- Adapter description and type (Ethernet, Wi-Fi, PPP, tunnel, loopback, etc.)
- Operational status and whether the adapter is up
- Local IP addresses and configured gateways
- IPv6 interface index
- IPv4/IPv6 route metrics
- Receive/transmit link speeds reported by Windows
- Snapshot counts for operational adapters and operational adapters with a gateway

The command is read-only and performs a fresh OS enumeration on each invocation. It does not persist adapter identifiers because Windows can recreate interfaces and change their configuration.

## Next steps

1. Add periodic refresh and change notifications.
2. Add interface-index discovery for both IPv4 and IPv6.
3. Bind outbound sockets to a selected interface and verify the actual egress path.
4. Add per-interface health probes and failure detection.
5. Add a fair scheduler across independent upstream connections.

## Important networking constraint

Multiple adapters do not automatically mean multiple internet connections. Wi-Fi and Ethernet connected to the same upstream router usually share the same ISP bottleneck. The scheduler must distinguish independent uplinks and must never claim aggregate bandwidth without measured evidence.
