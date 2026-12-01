# Signed admission and validated PlayFab identity

Signed native browser joins and authoritative PlayFab identity are enabled by
default. `--no-validate-players` disables the entire validation path and restores
native identity behavior. Validation requires `server_registration` (default).
Hosts also need `--register`. Both sides use `--server-browser-backend` as the
sole issuer URL.

The protocol diagrams live in the backend's
[authentication documentation](https://github.com/Chiv2-Community/C2ServerBrowserBackend/blob/investigate/session-validation/docs/unchained-authentication.md).

Direct console joins (`open IP:port`, or `open IP` with default port 7777)
use the same proof/JWT flow. The client obtains its PlayFab ID from the local
PlayerState and verifies account control through PlayFab before issuance.
Existing ticket/name options are discarded. Local map travel stays native.
The shared engine `SetClientTravel` hook covers console `open`, which bypasses
the controller's browser-travel wrapper. A scoped bypass prevents a resumed
signed join from issuing twice.

## Trust boundary

- The client uses its PlayFab session only with fixed PlayFab HTTPS APIs.
  It publishes a short-lived account-control commitment; the independent
  backend verifier reads that public field directly from PlayFab.
- The backend issues a version-2 RS256 JWT with the verified PlayFab ID in `sub`,
  exact issuer, registration-specific audience, purpose, timestamps and random
  `jti`. Lifetime is at most 60 seconds.
- No EOS proof, Steam mapping, account pin or account database is involved.
  The backend does not retain issued admissions. Old EOS-login and opaque
  ticket endpoints have been deleted.
- PlayFab control does not establish storefront linkage or game ownership.
  EOS/network IDs remain networking data, not authenticated authorization keys.

The plugin pins browser client and SDK revision `2b89618` together.

## Host enforcement

`PreLogin` verifies the JWT and registration lease locally using cached JWKS.
It requires the login's single PlayFab option to equal the verified subject and
checks native session bans using that verified subject. No token is consumed
yet and no network request runs on the game thread.

Every successful registration/re-registration fetches the backend's current JWKS
before publishing the admission lease. A failed fetch installs no usable keys;
background refresh retries without clearing replay state. The backend generates
a new signing key in memory at every restart. JWT claims, signatures, bounded
JWKS fetching and replay validation live in the backend's Rust client SDK.

The SDK also owns registration-bound verifier lifetime and the complete client
PlayFab proof exchange: account confirmation, random secrets, commitment
publication, issuance, and bounded cleanup. The plugin supplies native local
credentials, parses travel options, and compares their account with verified
`sub`. Player sessions are sent only to the fixed PlayFab title endpoint.

Registration/admission coordination and periodic JWKS refresh run inside the SDK
driver. No plugin-owned response observer or duplicate lease calculation remains.

## Native URL handling

`UGameplayStatics::ParseOption` and `HasOption` perform named option lookups.
The plugin uses UE's first-match behavior, then validates the token and compares
the returned account with its verified subject. There is no custom option
collector, pair limit, or separate duplicate-key policy.

`FURL` parses the destination and builds outgoing travel through `AddOption`
and `ToString`. Incoming options are never passed to its constructor: native
`?-Key` handling can modify config.
Outgoing URLs start fresh and contain only the account and admission token.

Bounded FString copies, weak-object liveness checks, and typed online identity
handles live in the native SDK. Connection association and trust decisions remain
in the plugin.

Native identity completion revalidates and atomically consumes the admission
and rechecks session bans and the live connection/PlayerState witness.
It constructs and assigns only the verified PlayFab ID. The existing network
ID is not replaced. Platform IDs are not authorization evidence.

After verified completion, host-side native setters freeze all three identity
fields. The platform-ID server RPC is blocked throughout full mode.
Server-to-client property replication remains enabled. Required hooks fail
startup if unavailable.

The native `ServerSubmitIdToken` wrapper is suppressed before RPC dispatch,
so it does not disclose an EOS provider proof to the joining host. There is no
EOS token-capture hook or backend EOS verification.

Replay state stays on the host: bounded random `jti` values and expiry times,
never raw JWTs. Key refresh and lease pause/renewal retain it. New host processes
must use fresh registration UUIDs.

## Session bans

Three native instruction edits make session-ban construction copy
`PlayFabOSSUniqueId`, including its shared reference and replication bytes,
instead of the base network ID. Native expiry, timers, removal and clear
operations continue to operate on that same typed record.

The verified-subject check runs both at `PreLogin` and completion. No temporary
changes to a player's networking identity are used. `--no-validate-players`
keeps the original native identity and session-ban behavior.

There is no separate gate-only mode. `PreLogin` verifies without consuming;
native completion revalidates and consumes atomically.

## Credential handling

Travel is rebuilt from destination, canonical PlayFab ID and admission JWT.
Arbitrary original options are not forwarded. Native Unreal login may add
its own fields. Do not log request bodies, credentials or JWTs.

The admission is a short-lived bearer credential. Replay detection does not
prevent the first use of a stolen admission.

## Validation

- Fresh Steam/Epic scans uniquely found session-ban patch sites
  `0x141922258`, `0x141922277`, `0x1419222d8` in helper `0x1419221d0`.
- Identity PR: 81 host/container tests passed under warnings-as-errors, including
  normal backend restart and SDK-driven re-registration/JWKS fetch.
- SDK: full Rust checks pass, including 45 SDK unit tests in debug and release.
  Protocol commitment tests now live beside the SDK implementation.
- Windows builds passed with registration enabled and disabled.
- Three native FString unit tests passed in an isolated Wine prefix, including
  bounded copies and invalid/unterminated UTF-16 rejection.
- Fresh Steam/Epic scans uniquely resolve native FURL construction (`0x1436f55b0`),
  AddOption (`0x1436fbb40`), ToString (`0x14371ebd0`), ParseOption (`0x1432ebe60`),
  and HasOption (`0x1432e6010`). Each is a PE unwind function entry.
- Native URL binding behavior still needs live game validation; host tests cover
  policy over engine-returned fields, not execution of engine parsing.
- Binary SHA-256:
  - Steam: `d82b5eaa122aaee15366499bbce34e325741fecd06d6b7b5490fc650b5afb48b`
  - Epic: `43f864ae0c7af4f14b995ca4d59a17cdeed67ff66b7978a67831ff4066a6fd48`

The PlayFab-only Steam browser join passed, with verified PlayFab replication,
unchanged network IDs and provider-token RPC suppression. Native `BanById`
recorded the PlayFab ID; a fresh client obtained an admission but was refused.
The user also confirmed the ban worked. The original client's browser retry
after being kicked did not reach issuance; that retry flow remains unresolved.

Restarting the same host prefix lost the session ban, with no persistent native
PlayFab ban entry saved. Persistent host bans are not implemented by these
session-ban edits.

The earlier version-1 Steam/Epic browser joins and Epic same-process reconnect
passed, including EOS-token RPC suppression, but do not validate this
PlayFab-only change. Direct `open` joins, Epic joins, persistent bans,
expiry/clear checks and spoof attempts remain to validate.
Same-process UI leave/rejoin is user-operated.

The existing container integration suite runs C2ServerBrowserBackend's normal
image and entrypoint, including its automatic process-local signing keys.
It tests HTTP registration and verifies that restart changes the JWKS and
registration UUID. SDK/unit tests cover signed tokens, claims and replay without
provider credentials. CI builds the backend's own Dockerfile at the pinned SDK
revision `2b89618`; there is no
separate admission service, Dockerfile, or startup wrapper.

With that backend revision checked out locally:

```sh
docker build --tag c2serverbrowserbackend-test:admission-sdk /path/to/C2ServerBrowserBackend
cargo test --locked -p plugin-backend-integration-tests --features container-tests
```
