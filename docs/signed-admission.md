# Signed admission (draft, server only)

`--require-signed-admission` adds a check before native `PreLogin`. Leave it off
on public servers until the browser and issuing backend support signed joins.
With it on, an unregistered host or a host without fresh signing keys rejects
joins. Passing the check still requires passing native login and existing bans.

The host uses its configured registration backend as issuer and its confirmed
registration UUID as audience. It fetches public keys in the registration task,
using the existing bounded, no-redirect HTTP client. Login performs no network
requests for signature verification. The verifier checks the signature, claims,
expiration and replay state; the host requires the signed subject to match the
single account option. A ticket is spent even if a later check rejects the join.
Key refresh and lease renewal retain replay state for the current registration.

## Deployment blocker and remaining work

The released registration SDK (`v1.3.0-alpha.3`) does not expose the admission
API. The plugin keeps it for registration and imports only the verifier and its
models from backend revision `0077356`. This supplies verification code, not a
deployed issuer. On 2026-11-30 the default backend returned HTTP 404 for
`/api/v1/game-join-jwks.json`; that route is also absent from backend `main`'s
published API spec. An admission-capable backend with trusted signing keys and
account-proof issuance is required for a real browser join.

The gate authenticates a ticket presented at `PreLogin`. It does not establish
the identity of the eventual native PlayerState. Before treating player IDs as
authoritative, port browser ticket acquisition, bind accepted claims to the
live connection through completion and reconnect, assign verified native IDs,
and prevent subsequent client updates from replacing them. Validate fresh
joins, reconnect, account mismatch, and server travel on supported game builds.
Do not use this draft alone for platform-ID authorization.
