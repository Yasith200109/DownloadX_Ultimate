# M4.1 — Windows network adapter discovery

## Scope

This milestone adds read-only Windows adapter discovery through the Windows IP Helper API, surfaced by the `ipconfig` Rust crate. It does not yet bind HTTP sockets to an adapter, alter Windows routing, combine ISP links, or promise bandwidth aggregation.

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

## Source address selection

- The Add Download source selector offers addresses from operational adapters, including active adapters without a default gateway.
- IPv4 and non-link-local IPv6 addresses can be selected when they are assigned to an operational adapter.
- IPv6 link-local addresses (including scoped addresses), unspecified and multicast addresses are not offered in the UI.
- Backend validation independently confirms the selected IP belongs to a currently operational adapter before starting or resuming a transfer.
- Reqwest `ClientBuilder::local_address` binds the local source IP for both segmented and single-stream requests. This does not pin the Windows interface index; Windows routing still determines the egress interface.

## Winsock interface-index primitive

The Windows-only helper applies `IP_UNICAST_IF` (IPv4, network byte order) or `IPV6_UNICAST_IF` (IPv6, host byte order) to an existing Winsock socket. Unit tests cover byte-order encoding and reject a zero index.

Windows CI also runs socket-level tests that create real IPv4 and IPv6 Tokio sockets, set the respective Winsock option to the Windows loopback interface index, and read the option back with `getsockopt`. These tests verify that the OS accepts and retains the socket option. They do not prove outbound packet routing, multi-adapter egress, or integration with Reqwest.

## HTTP connector integration constraint

Reqwest 0.12 owns DNS resolution, TCP socket creation, TLS, proxy handling, redirects, pooling, and cancellation. Its public `connector_layer` hook exposes a Tower wrapping point, but the connector request/response types used in its bounds are private implementation types. A downstream crate therefore cannot safely replace the connection establishment path with a custom Winsock socket factory through that hook alone.

Do not route production downloads through the primitive until a supported integration design preserves TLS verification, proxy semantics, DNS behavior, redirect policy, connection pooling, timeout handling, and cancellation. Viable investigation paths include a narrowly maintained Reqwest fork exposing a socket-configuration hook, or a separate Hyper/TLS transport implementation with parity tests. Neither is implemented yet.

## Next steps

1. Choose and prototype a maintainable HTTP connector integration path.
2. Add real outbound IPv4/IPv6 tests that verify the selected interface on a multi-adapter Windows runner.
3. Verify selected-interface behavior across direct connections, proxies, redirects, DNS changes, and reconnects.
4. Add adapter health monitoring and safe failure behavior when a selected interface disappears.
5. Only then expose interface-index selection as a production transfer option.

## Important networking constraint

Multiple adapters do not automatically mean multiple internet connections. Wi-Fi and Ethernet connected to the same upstream router usually share the same ISP bottleneck. The scheduler must distinguish independent uplinks and must never claim aggregate bandwidth without measured evidence.
