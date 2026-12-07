# Signed admission and validated PlayFab identity

Signed native browser joins and authoritative PlayFab identity are enabled by
default. `--no-validate-players` disables the entire validation path and restores
native identity behavior. Validation requires `server_registration` (default).
Both sides use `--server-browser-backend` as the sole issuer URL.

### Private and listed hosts

- For a private host, omit `--register`. Give players the game IP and port;
  they connect with `open IP:port`. The issuer must be reachable by both sides.
  The host still obtains and renews a private registration; neither the public
  API nor the native browser lists it. Use `--register` for a public listing.
- Deploy [backend #34](https://github.com/Chiv2-Community/C2ServerBrowserBackend/pull/34)
  or a release containing it before using private registration. Older issuers
  cannot register an unlisted host. There is no fallback to public registration.
- The issuer resolves the destination against live registrations using the
  client-visible IP and game port. For clients behind the host's public address,
  configure the advertised LAN address. Missing or ambiguous matches are rejected.
  Both types of registration receive a fresh server UUID; tickets for another
  host or an expired lease are rejected.
- Hosts with validation enabled load issuer JWKS asynchronously at startup and
  refresh the same key store periodically. Admission requires fresh keys and a
  live lease for the ticket's audience.
- After key rotation, type `refresh-auth-keys` in the **host plugin console**.
  It accepts no arguments and fetches issuer keys even before registration.
  Startup, periodic, and manual refresh atomically replace the same issuer key
  set, preserving used tickets and the lease deadline.
  A failed fetch leaves existing trusted keys in place; missing keys, unknown
  signing keys and expired leases cannot authorize players. An empty key set
  removes all signing keys. Automatic registration and periodic refresh continue.

The protocol diagrams live in the backend's
[authentication documentation](https://github.com/Chiv2-Community/C2ServerBrowserBackend/blob/investigate/session-validation/docs/unchained-authentication.md).

Direct console joins (`open IP:port`, or `open IP` with default port 7777)
use the same proof/JWT flow. The client obtains its PlayFab ID from the local
PlayerState and verifies account control through PlayFab before issuance.
An existing ticket is reused only if it matches the current native session's
ticket and destination. Local map travel stays native.
The engine `SetClientTravel(UWorld*, ...)` hook covers console `open` and browser
branches without the replaced native acquisition.
Relative and partial travel use the world's native `LastURL` to resolve the
effective destination and recovery/restart flags. Fresh admission carries only
explicit map, portal and native options, replacing admission fields and dropping
travel-control flags already handled by the hook. Nothing is inherited from `LastURL`.
On a remote restart, only the endpoint comes from `LastURL`. The client uses its
local account and sends a fresh ticket; the discarded URL supplies no password,
map, portal, or options. For ordinary joins, option preservation describes the
outgoing travel URL. UE can still replace `Name` when constructing the login message.
Before native admission is ready, only unambiguous absolute local map travel is allowed.
Admission resumes through that binding's original trampoline. No bypass flag or
controller-level admission interception remains. World invalidation occurs only
when travel proceeds; seamless travel keeps its separate invalidation path.
The pending-net-game overload and redirects still need live validation.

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

The plugin pins the browser client and SDK to the unlisted-registration revision in `Cargo.toml`. During an
isolated test, a backend started with `--admission-mode self-signed --game-join-audience <issuer-url>` signs self-claimed
IDs. Only an explicit disabled policy on the challenge response skips the
local session read and PlayFab proof exchange. Keep these issuers isolated.

## Host enforcement

`PreLogin` verifies the JWT and registration lease locally using cached JWKS.
It requires the login's PlayFab option to equal the verified subject.
No token is consumed yet and no network request runs on the game thread.

`AGameModeBase::Login` revalidates and atomically consumes the admission before
calling native login. It assigns only the verified PlayFab ID to the returned
PlayerState. Failed login attempts require fresh admission. Local players and
bots keep their native path.

Native `GameSession::ApproveLogin` runs during both `PreLogin` and `Login`.
It only receives URL options, so it cannot distinguish local players from
remote connections. A replay-aware check there would also run again inside
native login after the admission had already been consumed.

`AGameMode::FindInactivePlayer` sees only cached PlayerStates belonging to that
verified PlayFab account. UE still performs its own network-ID/address lookup,
state override and reactivation. Other live cached states are restored to the
cache after the synchronous call. A reconnect requires fresh admission even if
UE restores a cached state; seamless travel retains the existing connection.

Each registration uses the configured issuer's current key set. If no usable
keys are available, admission stays closed. Background refresh retries without
clearing replay state. The backend generates
a new signing key in memory at every restart. JWT claims, signatures, bounded
JWKS fetching and replay validation live in the backend's Rust client SDK.

The SDK also owns registration-bound verifier lifetime and the complete client
PlayFab proof exchange: account confirmation, random secrets, commitment
publication, issuance, and bounded cleanup. The plugin supplies native local
credentials, parses travel options, and compares their account with verified
`sub`. Player sessions are sent only to the fixed PlayFab title endpoint.

The SDK registration driver manages the audience and lease. The separate key
refresh task runs even before a host has registered.
Registration exposes its live SDK lease; `features/auth/server.rs` verifies and
consumes admissions using that lease. A stopped or cancelled registration exposes no lease.
`travel/client/native_ticket.rs` replaces native unofficial-ticket acquisition.
`features/auth/client.rs` reads the local PlayFab credential and obtains the
admission ticket through the browser SDK. The native ticket field carries the
compact JWT unchanged; its segments are already base64url-encoded.
`travel/client/admission.rs` routes travel and suppresses the provider-token RPC.
`travel/client/continuation.rs` owns pending admission and game-thread completion.
`travel/server/validated_identity.rs` owns synchronous host login,
identity-RPC filtering, and native reconnect scoping.

## Native URL handling

`travel/url.rs` owns `TravelUrl { furl: FURL }`: parsing,
account/ticket lookup, and signed travel construction.
The complete input goes to the native `FURL` constructor. UE handles options,
duplicate-key replacement, removal options and portals; the plugin does not
reparse them. `FURL::GetOption` supplies admission fields for verification.

`AddOption` and `ToString` build outgoing travel. Fresh SDK-issued travel
replaces `PlayFabId` and `UnofficialTicket` and retains explicit native fields,
including `Password`, `Name`, and `SpectatorOnly`. Absolute travel does not
inherit prior URL options.
After matching the native session's ticket and destination, the travel hook
passes the original URL to the engine.

Bounded FString copies, weak-object liveness checks, and typed online identity
handles live in the native SDK. Connection association and trust decisions remain
in the plugin.

There is no host callback bridge, initialization TLS, verified-connection registry,
or blanket setter freeze. The platform-ID server RPC is blocked at its native
server implementation. Native networking IDs and server-to-client property
replication remain intact. Platform IDs are not authorization evidence.

The native `ServerSubmitIdToken` wrapper is suppressed before RPC dispatch,
so it does not disclose an EOS provider proof to the joining host. There is no
EOS token-capture hook or backend EOS verification.
Its server implementation is a shared no-op in the available Steam/Epic builds;
that shared stub is not hooked.

Replay state stays on the host: bounded random `jti` values and expiry times,
never raw JWTs. Key refresh and lease pause/renewal retain it. New host processes
must use fresh registration UUIDs.

## Ban list

- **Default file:** `%LOCALAPPDATA%\Chivalry 2\Saved\unchained\hosting\ban-list.jsonl`.
  If you use `--saveddirsuffix <suffix>`, the folder is `Saved_<suffix>` instead of `Saved`.
- **Use a different file:** Set `--ban-list-file <path>` to the full file path.
- **Share a ban list:** Set `--ban-list-file` on each server to point to the same
  file. Each server must be able to read it.
- **If servers using the same file keep falling out of sync:** Lower
  `--ban-list-check-interval-secs` from its default of 300 seconds. For example,
  `--ban-list-check-interval-secs 60` checks for missed changes once a minute.

### Moderation commands

With player validation enabled, the game's native admin RPC handles
`BanById <PlayFab ID> <positive whole hours|permanent> [reason]`,
`BanByName <name> <positive whole hours|permanent> [reason]`, and
`UnbanById <PlayFab ID> [reason]` for authorized admins. Command names are
case-insensitive.

Arguments use shell quoting. A name must be one argument; a reason can span
multiple words. Use double quotes for names with spaces and for names or
reasons containing `#` or apostrophes:
`BanByName "O'Brien #2" 24 "Ignored rule #3"`.
A bare trailing `\` is invalid; use `\\` for a literal trailing backslash
in a double-quoted argument.

Dedicated server stdin accepts `BanByIp <ip> <hours|permanent> [reason]`,
`UnbanByIp <ip> [reason]`, `banlist`, `banhistory <query>`, and `bandetails <query>`.
Those stdin commands are not available through RCON, game chat, Discord,
or the native admin RPC. Reports show up to 200 saved records from the current
ban list, including expired records but excluding queued or archived records.

A queued ban applies locally before it is saved. An unban takes effect after
it is saved. Check the host log for write failures.

An unban adds audit metadata and can fail if an encoded JSON record would
exceed 16 KiB (excluding its newline) or the file would exceed 16 MiB. The
ban stays in effect; unbans do not trigger archiving. First retry with a
shorter reason or no reason.

If the file is still too large, stop all hosts sharing the file, back it up,
and move only expired records to a separate archive file. Keep scheduled
bans in the active file. Restart the hosts and retry the unban.

If a record still exceeds the limit or there isn't enough expired history
to free space, stop all hosts sharing the file, back it up, and remove only
active records matching the unban's type and offender (PlayFab ID for account
bans, IP address for IP bans). Keep those records for audit, then restart the
hosts.

When pending bans would exceed the file's record or size limit, the server
tries to archive all expired bans. If the pending bans still won't fit, it
also tries to archive the first 1,000 remaining records, or the number of
pending bans if that's larger. If fewer records remain, it considers all of
them. If the batch still won't fit, the server archives nothing. Pending
bans that fit without archiving can still be saved.
**Archived bans are no longer enforced.** The default list (`ban-list.jsonl`)
uses `ban-list.archive.jsonl`. For a custom list, the server appends
`.custom.archive.jsonl` to the full filename (for example,
`ban-list.custom.archive.jsonl` for `ban-list`). Active ban-list filenames must
not end in `.archive.jsonl` or `.lock`, regardless of case. An oversized record is
rejected without archiving any bans.

## Credential handling

Travel is rebuilt from the resolved destination, canonical PlayFab ID, admission
JWT and explicit native fields. The password stays in the local travel
continuation until travel to the game server; it is never sent to the SDK or logged.
This applies to fresh SDK acquisition; native-owned travel keeps native options.
Native Unreal login may add its own fields. Do not log request bodies,
credentials or JWTs.

The admission is a short-lived bearer credential. Replay detection does not
prevent the first use of a stolen admission.

## Native ticket acquisition

The current Steam binary has a native unofficial-session ticket path:

- Session join `0x1414be0e0` calls `GetJoinTicket` (`0x14139f8a0`) when
  the selected result's `OFFICIAL` flag is false.
- It reads RedpointEOS identity data and PlayFab `TBToken`. The request writes
  a `Token` header and an `IdToken` JSON field (`0x1413aef70`, `0x1413c0c30`).
- The response envelope contains `Success`, `Error`, `ErrorMessage`, and
  `Data.Ticket` (`0x1413749c0`, `0x1413c0b80`). The continuation
  `0x1414b9120` stores the ticket as `UnofficialTicket`.
- Confirmation helper `0x1414f0c70` calls `ConfirmJoinTicket` (`0x141370340`).
  Its serializer writes `PlayFabId`, `Ticket`, and `EosIdentity`
  (`0x1413bf900`); request construction also writes the `Token` header.

The `GetJoinTicket` adapter never submits the native provider-bearing request.
It returns an unsent native HTTP request to preserve caller ownership, runs the
SDK account-control flow, and supplies our ticket through a retained native weak
delegate on the game thread. Native code stores the ticket and resumes its join
lifecycle. Cancellation completes that delegate with failure.
An overlapping remote join is rejected with a retry message rather than
cancelling the active join. Local or seamless travel can still cancel it; the
slot stays busy until the cancelled proof has finished cleanup.

Only the verified session-join delegate specialization is supported. Its bound
program counter is checked before cloning. The response field adapter is borrowed
only by that consumer; it is not a complete native response object.

The travel hook recognizes only a ticket matching the current native `GameSession`
and destination. It stores no issued-ticket cache. Other travel acquires a fresh
SDK admission. Direct console `open` and the native PlayFab `Matchmake`/verified
listing branch retain this fallback; they are not covered by the replaced API.

Host `ConfirmJoinTicket` starts from `HandleStartingNewPlayer` during `PostLogin`,
after synchronous login. It cannot replace early authorization safely. `PreLogin`
verification and `Login` consumption/verified-ID assignment therefore remain.

## Validation

The runtime results below predate simplifying `JoinRequest::parse` to pass the
complete URL to `FURL`. First-match/option-allowlisting assertions describe the
earlier implementation, not current parsing policy.

- The native adapter passed real Steam and Epic browser joins: one native
  acquisition, one SDK grant, one native completion, and no fallback acquisition.
  Hosts published the verified account without changing native network IDs.
  The stricter native-session ticket reader also passed a fresh Steam browser
  join with those same one-proof/no-duplicate assertions.
- Injected native failure and pending-delegate cancellation both removed the
  named session without connecting. A subsequent native browser retry passed
  with one proof/completion and no fallback acquisition. Live ownership checks
  accepted the current native ticket and rejected a different ticket/destination.
  These probes exercise the adapter's failure/cancellation path, not a frontend
  cancel-button event.
- Native browser reconnect remains unverified.
  Raw `disconnect` returned the test client to the title screen. A later
  reflected leave-session event ended the client before acknowledgement.
  Neither attempt is a passing cycle test.
- With the native-session reader, 358 plugin unit tests (4 ignored), 30 native
  SDK unit tests, and 79 host/container tests passed. SDK tests assert the
  recovered delegate, response-field, named-session and session-info offsets.
  Default and registration-disabled Windows builds passed.
- An adapter-era extended direct regression passed initial admission, replay
  rejection, fresh reconnect and identity-RPC rejection, then timed out at the
  foreign-cache case. A fresh run with the native-session reader subsequently
  passed the full direct-IP regression: admission, replay rejection within the
  token lifetime, reconnect, identity-RPC rejection, foreign-cache exclusion and
  retention, subject/unsigned/prefixed-option spoof rejection, and server travel.
  Network IDs stayed unchanged; server travel did not re-enter login.
- All 11 native request-model checks passed again in the isolated Steam client,
  Epic verifier, and host running the native-session reader.

- Plugin: 79 host/container tests passed under warnings-as-errors, including
  normal backend restart and SDK-driven re-registration/JWKS fetch.
- SDK: full Rust checks pass, including 45 SDK unit tests in debug and release.
  Protocol commitment tests now live beside the SDK implementation.
- Windows builds passed with registration enabled and disabled.
- After the lease/string-copy/client-host cleanup, 358 Windows unit tests passed
  (4 ignored), along with the 79 host/container tests. The full Steam-host retest
  again passed direct admission, reconnect/native cache restoration, replay and
  spoof rejection, identity-RPC blocking, foreign-cache protection, and server
  travel without another login. Native network IDs stayed unchanged. All 11
  native request-model checks also passed again in an isolated Epic client.
- Three native FString unit tests passed in an isolated Wine prefix, including
  bounded copies and invalid/unterminated UTF-16 rejection.
- Fresh Steam/Epic scans uniquely resolve native FURL construction (`0x1436f55b0`),
  AddOption (`0x1436fbb40`), ToString (`0x14371ebd0`), and GetOption (`0x14370c120`).
  Each is a PE unwind function entry.
- Fresh Steam/Epic scans also uniquely resolve `AGameModeBase::Login`
  (`0x1432ea760`), `AGameMode::FindInactivePlayer` (`0x1432dc640`) and
  `AActor::Destroy` (`0x1430600e0`) at PE unwind entries. Current disassembly
  verifies the inactive-player array at `AGameMode + 0x320`.
- Isolated Steam/Epic runtime validation passed signed direct `open`, fresh reconnect,
  rejection of replayed/unsigned/subject-mismatched admissions, and server travel.
  PlayFab replication and native network IDs remained correct. Server travel did
  not re-enter `Login`. Host tests alone do not execute engine parsing.
- Epic also passed actual platform-ID RPC rejection, native same-account cache
  reactivation, and exclusion/retention of a seeded foreign-account cached state.
  A prefixed identity option could not override the verified account.
- The `JoinRequest` refactor passed 11 native UE checks in an isolated Epic client,
  including first-match/exact-key lookup, absent/empty IDs, option allowlisting,
  lease delegation, and signed-URL round trips.
- After refreshing the Steam login, the `JoinRequest` full-host rerun passed:
  registration, signed direct join, fresh reconnect, same-account native cache
  restoration, replay/unsigned/subject-mismatch rejection, identity-RPC blocking,
  foreign-cache exclusion/retention, prefixed-option spoof prevention, and server
  travel without another login. Native network IDs stayed unchanged. The earlier
  `Invalid join data` startup failure did not recur. Full Epic join evidence
  predates this refactor; its native request-model checks do not.
- Binary SHA-256:
  - Steam: `d82b5eaa122aaee15366499bbce34e325741fecd06d6b7b5490fc650b5afb48b`
  - Epic: `43f864ae0c7af4f14b995ca4d59a17cdeed67ff66b7978a67831ff4066a6fd48`

These runtime checks use the identity-only branch and normal version-2 backend,
with a separately logged-in verifier account. Temporary probes drive isolated
game copies and retain only account/identity assertions, never session tickets
or admissions. Ban-test evidence is excluded.

Live alpha.7 validation passed with both Steam and Heroic/EGS hosts. Each
registered host admitted simultaneous Steam and EGS direct-IP joins with
PlayFab verification enabled. The host and both clients agreed on each
connected player's native network ID and PlayFab ID.

With Docker running, test plugin registration and signed admission against
`ghcr.io/chiv2-community/c2serverbrowserbackend:1.3.0`:

```sh
cargo test --locked -p plugin-backend-integration-tests --features container-tests
```

Testcontainers publishes the fixture on loopback. It uses self-signed test
identities, so no PlayFab credentials or game installation are required.
