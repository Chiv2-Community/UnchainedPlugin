# Signed admission (draft, server only)

`--require-signed-admission` adds a check before native `PreLogin`. Leave it off
on public servers until the browser and issuing backend support signed joins.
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
by these checks. The client and native authority work listed above remains.
