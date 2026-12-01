# Signed admission and validated player identity

`--validated-player-identity` enables the full signed browser path on clients
and identity-authoritative admission on hosts. It requires the compiled
`server_registration` feature (enabled by default). Hosts also need `--register`.
Use `--server-browser-backend` as the sole backend URL on both sides.

- The client intercepts normal native browser travel, reads its PlayFab session
  locally and copies an EOS Connect identity-only token through the public SDK.
- The reusable PlayFab credential goes only to fixed PlayFab HTTPS APIs. A
  reserved public commitment proves account control to the independently
  provisioned backend verifier. Cleanup is attempted and its result checked.
- Generated admission bindings request the backend's short-lived JWT. Rejection,
  including `Account Mismatch`, cancels travel without an opaque-grant fallback.
  Async issuance never blocks the game thread. Travel resumes only if its
  controller/world are still live and no newer travel superseded it.
- Full-mode `PreLogin` rejects malformed options without spending the token.
  Native identity completion synchronously consumes the JWT against cached keys,
  the confirmed registration lease and replay state, with no network I/O.
  A weak connection/PlayerState witness must still identify the same live pair.
- The host constructs all native typed IDs from verified claims before assigning
  base EOS, PlayFab and platform IDs through native setters. Native completion
  runs only after those assignments. The platform-ID RPC server implementation
  is blocked in full mode; property replication remains intact.
- Full-mode clients suppress the native `ServerSubmitIdToken` wrapper before
  virtual RPC dispatch. Filtering only the host's `UObject::ProcessEvent` would
  already have exposed the reusable EOS proof to that host.
- Reconnecting connections cannot reuse an inactive PlayerState's cached proof.
  Missing completion paths fail closed through native rejection. The
  process-local verified-connection cache is bounded at 1,024 live entries.
- Missing required hooks/EOS capture support fails startup rather than silently
  downgrading. Unsupported native ID factories reject admission.

The port's older `--require-signed-admission` option remains **gate-only**:
it consumes at `PreLogin` and does not establish authoritative native IDs.
When both flags are supplied, full mode consumes only at native completion.
Do not use gate-only mode for platform-ID authorization.

### Credential boundary

The configured issuer sees the challenge secret and EOS Connect identity JWT.
These are sensitive proofs: never log request bodies. The EOS JWT can be
presented again during its provider lifetime; it does not itself authorize
PlayFab account access. The PlayFab session goes only to the fixed PlayFab
HTTPS endpoint. The validated client rebuilds signed travel from the endpoint,
canonical PlayFab ID and newly issued admission; arbitrary travel options
(including name, password and party options) are not copied by this adapter.
This may affect joins that require those options. Native Unreal login can add
its own fields after travel; verify the final login message on both storefronts.

The host sees a sensitive single-registration bearer JWT, not the provider
proofs. JWKS verification attests what the trusted issuer verified; it does
not prevent first use of a stolen admission. Steam has an independent provider
mapping check; Epic uses independent account-control proofs plus first-use
pinning. Neither establishes current game ownership.

`--require-signed-admission` adds a check before native `PreLogin`. Leave it off
on public servers until the issuing backend supports signed joins.
With it on, an unregistered host or a host without fresh signing keys rejects
joins. Passing the check still requires passing native login and existing bans.
Enable host registration separately with `--register` and point
`--server-browser-backend` at the admission-capable backend. The admission flag
does not implicitly enable registration.

The host uses its configured registration backend as issuer and its confirmed
registration UUID as audience. It fetches public keys in the registration task,
using the existing bounded, no-redirect HTTP client. Login performs no network
requests for signature verification. The verifier checks the signature, claims,
expiration and replay state; the host requires the signed subject to match the
single account option. A ticket is spent even if a later check rejects the join.
Key refresh and lease renewal retain replay state for the current registration.

## Deployment and remaining validation

The released registration SDK (`v1.3.0-alpha.3`) does not expose the admission
API. The plugin keeps it for registration and imports only the verifier and its
models from backend revision `0077356`. This supplies verification code, not a
deployed issuer. On 2026-11-30 the default backend returned HTTP 404 for
`/api/v1/game-join-jwks.json`; that route is also absent from backend `main`'s
published API spec. An admission-capable backend with trusted signing keys and
account-proof issuance is required for a real browser join.

The client proof/travel adapter, native completion witness, typed-ID assignment,
reconnect confirmation and platform RPC protection are now ported. The controlled
Steam and Epic browser joins and Epic UI reconnect below passed; mismatch, spoofing and
server-travel checks still need port-specific runtime coverage before merging.
Same-process UI leave/rejoin remains user-operated. Provisioning
and renewing an independent PlayFab verifier login remains an operator task.
The original branch's passes do not automatically validate this refactor.

### Native evidence for the port

The provider-token RPC wrapper resolves from its registered UTF-16 name to the
FName cache, then an explicit RIP-relative `MOV` read and chained unwind root.
Steam and Epic resolve uniquely to `0x141c65310` (RVA `0x1c65310`).
Generic data-reference search only found the initializer's `LEA`, not this read.
The wrapper borrows `const FString&`, copies it, then invokes virtual
`ProcessEvent`; the suppression hook neither inspects nor logs the token.

Fresh read-only scans of the installed Steam and Epic executables found exactly
one match at an unwind-function entry for each of the nine reused native targets.
Steam SHA-256 is
`d82b5eaa122aaee15366499bbce34e325741fecd06d6b7b5490fc650b5afb48b`;
Epic SHA-256 is
`43f864ae0c7af4f14b995ca4d59a17cdeed67ff66b7978a67831ff4066a6fd48`.
The current Steam executable was opened separately in Binary Ninja; the older
Downloads analysis copy has a different hash and was not used as current evidence.

Reused entries: initialization `0x14193b120`, shared-ID setter `0x140a5b420`,
native confirmation setup `0x141a22590`, PlayFab helper `0x1414f0c70`,
subsystem lookup `0x140a440e0`, base setter `0x143575f30`, PlayFab setter
`0x141a51ac0`, platform setter `0x141a51970`, RPC implementation `0x141a00290`.
The five-argument helper's return indicates operation-started, not acceptance.
Its private native class/header spelling remains unknown: `PlayFabJoinInterop`
is an explicit integration namespace, not a fabricated C++ class declaration.

Sparse native views preserve the original verified slots: identity interface
`+0x80`, FString ID constructor `+0x100`, auth-token getter `+0x130`, actor
connection `+0x4b0`, bool delegate bound/destructor/copy/execute
`+0x28/+0x38/+0x40/+0x50`. The owning delegate and shared-pointer references
remain on the game thread. EOS structures use the public version-1 C ABI.
Evidence: `~/.cache/opencode/validated-identity-validation-20261130/port-resolver-evidence.json`.

## Local backend protocol smoke

The admission-capable backend remains on `investigate/session-validation`
(`2cd0304`), not backend `main`. It requires an explicitly provisioned signing
keyring, persistent account database and separate `GAME_ACCOUNT_HMAC_KEY_FILE`.
The HMAC storage change does not change the admission wire contract.

Run the cross-language smoke with that backend's virtualenv Python:

```sh
CARGO_TARGET_DIR=/path/to/isolated/host-target \
  /path/to/backend/.venv/bin/python scripts/validate-signed-admission.py \
  --backend /path/to/backend --output /path/to/new/private/run-directory
```

The runner compiles first, starts the real backend on an ephemeral loopback port,
registers a synthetic server through HTTP, fetches published JWKS, and passes
short-lived tokens from the real backend signer to the plugin's offline verifier.
It covers signature tampering, expiry, issuer/audience/subject mismatches, unknown
keys, replay, signing-key rotation, lease pause/renewal/expiry and a changed
registration. The registration response is also decoded using the port's released
registration models. The runner stops its backend in cleanup.

This is a protocol test, **not a provider-proof or game-join test**. Identities are
synthetic and supplied directly to the signer; no PlayFab/EOS proof is submitted,
no account pin is established, and no native PlayerState is authenticated.
Private synthetic keys and fixture tokens remain in the selected output directory.

### Checks on 2026-11-30

- Plugin merge `6ccb6d1`, backend `2cd0304`.
- Windows debug DLL built; 78 plugin host tests passed (protocol smoke ignored in
  the default run, passed separately). Macro-core tests and doctests also passed.
- Backend: 765 tests passed, 5 skipped.
- Cross-language protocol smoke passed against the real local backend and signer,
  including old/new signing keys from its rotated JWKS.
- Native Steam host: fresh isolated prefix/cache, exact merged DLL, explicit
  `--register --require-signed-admission`. Required hook attached and
  `FFA_Courtyard` loaded. Backend returned registration HTTP 201, heartbeat HTTP
  200, and two host JWKS requests HTTP 200. This proves host fetching, not token
  consumption by a network connection. The first harness run omitted `--register`;
  it only demonstrated startup and was not counted as registration validation.
- DLL SHA-256:
  `f77e7928cc8323bcf1a04d6752f501c2a7582e0875da8c40e0a5ea82ffa68d30`.
- Native evidence:
  `~/.cache/opencode/validated-identity-validation-20261130/native-run-registered/`.
  The private game and backend were stopped; no installed DLL was replaced.
- Evidence: `~/.cache/opencode/validated-identity-validation-20261130/evidence/`.

No provider-proof issuance, network-player admission or browser join is claimed
by these checks. The full-mode runtime matrix listed above remains.

### Full-mode port checks

The full-mode implementation passes 83 host tests, including the original
backend proof-hash vector, bounded URL parsing/replacement and the explicit CLI
opt-in. The backend protocol smoke also passed again after the port.
Final Windows DLL builds passed with default features and with
`server_registration` disabled, using separate output directories.

An isolated Steam host ran with `--register --validated-player-identity`, without
the gate-only flag. All three identity detours attached, the EOS adapter installed,
`FFA_Courtyard` loaded, registration returned HTTP 201, heartbeat returned HTTP 200,
and the host fetched JWKS twice. No player join was attempted. The precommit DLL
for this run was
`8e66b85735ef5b6106a0ffa5083f7eacc2e9a790e344810958beee945690995a`.
Evidence: `~/.cache/opencode/validated-identity-validation-20261130/port-native-full/`.
The game/backend were stopped, and the installed DLL was not replaced.

This establishes startup/registration under the full flag, not successful client
proof retrieval, admission completion, native identity authority, or spoof
resistance in the port. Those require new real browser-join runs with an
independently provisioned verifier; no raw joining-player credential may be used
as a backend verifier provisioning shortcut.

### Controlled Steam browser join

The privacy-fixed port completed a native Steam browser join against backend
`2cd0304`, using an independent Epic verifier provisioned through private IPC and
an anonymous pipe. No joining-player PlayFab session provisioned the backend.

- Challenge and signed admission returned HTTP 200; native completion accepted.
- Expected PlayFab, EOS and Steam IDs appeared on the network PlayerState on
  both host and client. Client RCON was disabled.
- The client suppressed the native EOS-token RPC before dispatch. The host's
  attached arrival probe recorded zero `ServerSubmitIdToken` arrivals.
- Login option names: `PlayFabId`, `UnofficialTicket`, `Name`, `SplitscreenCount`.
- One admission, zero legacy redemptions, zero mismatches; the original durable
  account-pin UUID remained unchanged.
- Scratch DLL SHA-256:
  `fc89e20a0ead574e9f19ffd861518a974aada4636938b960cbea1f335f534ed9`.
  It includes boolean-only identity snapshots, login-field names and an RPC
  arrival probe; this is not an uninstrumented production-DLL pass.
- Evidence:
  `~/.cache/opencode/validated-e2e-steam-mov-mun6b2yy/result.json`.
  Owned games and backend were stopped.
- Production Windows builds passed with default features and with only
  `server_registration` removed; 84 backend-integration tests passed, one
  protocol smoke ignored. A completely featureless build and direct Linux
  plugin-library tests remain unsupported by unrelated Discord/Windows imports.

The earlier `validated-e2e-8akwp4di` join established admission and replication,
not provider-token privacy: its host probe saw the token RPC and its joining
client had RCON enabled. Do not count it as the privacy-fixed pass.

### Controlled Epic browser join

The same instrumented DLL also completed an Epic native browser join to the
Steam host, with an independent Steam verifier provisioned in memory.

- Challenge and admission returned HTTP 200; native completion accepted.
- Expected PlayFab, EOS and platform IDs replicated on host and client network
  PlayerStates. Client RCON was disabled.
- Client EOS-token RPC suppression ran; the attached host arrival probe recorded
  zero arrivals. Login option names matched the Steam run.
- One admission, zero legacy redemptions and zero mismatches. The Steam pin
  remained unchanged; Epic established one additional pin.
- Evidence:
  `~/.cache/opencode/validated-e2e-epic-mov-rspw_z34/result.json`.

The user then left to the menu and rejoined through the browser without
restarting Epic (client PID `1237540`). A second challenge/admission returned
HTTP 200, and native completion accepted again. The client snapshot transitioned
from network to local and back to network with all expected IDs. RPC suppression
ran on rejoin; the host arrival probe still recorded zero arrivals. Pin count
remained two, with zero mismatches.
The harness stopped its owned games and backend after the reconnect check.

The host snapshot logs only changes to its identity bitmask, so it emitted no
second identical snapshot. Reconnect evidence combines the second native
acceptance with the client's restored replicated IDs, not a fresh host snapshot.
Steam same-process reconnect, Epic hosting, spoofing, server travel and
uninstrumented production-DLL joins remain pending.
