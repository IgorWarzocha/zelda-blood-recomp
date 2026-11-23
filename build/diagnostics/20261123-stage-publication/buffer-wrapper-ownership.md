# Buffer wrapper ownership split

The measured SDK owner investigation identified BufferInitialize and BufferFinalize
among the operations routed through the global GuestDevice owner. Their original
`pool/call.rs` bodies perform no native allocation, mapping, issue or GPU operation.
They need the current SDK pool object, immutable geometry, guest ABI write and the
original shared buffer directory. The native-backend companion change admits them
directly through those owners.

This migration moves the one existing `Pools.entries` map into `objects::Entries`.
All installation, retirement, virtual-map, event, descriptor and texture consumers
use that same map. Its reads return the exact original Pool Arc, releasing the
entries guard before returning. There is no copied catalogue or new generation.
The admitted address Index and buffer Directory retain their existing roles.

`Resources::buffer_objects` lends the original entries and directory owners to
native admission. `BufferObjects::owner` exposes that existing directory mutex to
the vCPU-aware acquisition path. `invoke` preserves the original builder read,
bounds check, object write, incarnation construction and directory mutation order.
Finalize still clears the guest magic before removing the wrapper. Current
selection watchers are revoked by the unchanged directory mutation methods.

The caller must hold the native metadata read lease for the entire short wrapper
transaction. Pool finalization and remapping retain the original write lease. That
exclusion prevents the current Pool from retiring between lookup and publication;
the Arc alone is not its permission proof. Directory-to-entries lookup matches
existing BufferGet calls. No entries guard crosses a directory edit, native work
or another owner acquisition. Original pool insertion/removal and physical guest
registration keep their previous lifecycle positions. Submitted consumers retain
their original physical resources independently.

The superseded GPU wrapper cases are removed from `pool_call`. This producer/API
migration must be integrated with the companion native_backend owner routing and
metadata-read admission before running the game. Rustfmt and diff checks passed;
no test, build, game or device query was run by this owner. Root owns combined
Rust 1.100 build and real forest validation. No FPS claim is made for this change.
