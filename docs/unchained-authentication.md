# Unchained authentication

These diagrams show the requested policy: Steam uses PlayFab's provider mapping;
only EGS uses account pinning. The current backend still pins both storefronts.
This document does not change that implementation.

Normal game login exchanges are simplified. PlayFab sessions stay between each
client and PlayFab. Our trusted backend receives the EOS Connect identity proof;
hosts need only the registration-specific admission JWT. Whether vanilla
`ServerSubmitIdToken` independently forwards the EOS proof to unofficial hosts
remains a runtime check. Verification failures reject admission without falling
back to opaque tickets.

## Steam

```mermaid
sequenceDiagram
    autonumber
    participant C as Steam client
    participant S as Steam
    participant E as EGS / EOS servers
    participant P as PlayFab
    participant B as Our backend
    participant H as Server host

    C->>S: Normal Steam authentication
    C->>E: Normal game EOS Connect authentication
    E-->>C: EOS identity token, cached by SDK
    C->>P: Normal game PlayFab authentication
    P-->>C: PlayFab session, retained locally
    Note over C,P: Game-managed login exchanges simplified

    H->>B: Register server
    B-->>H: Fresh registration UUID and lease
    loop Background key refresh
        H->>B: Fetch admission JWKS
        B-->>H: Public signing keys
        B->>E: Refresh Epic verification JWKS as needed
        E-->>B: Public verification keys
    end

    C->>C: Generate secret S and hash(S)
    C->>B: Begin challenge: PlayFab ID, target, hash(S)
    B->>B: Bind challenge to active host registration
    B-->>C: Challenge ID and registration UUID
    C->>P: Publish bound public proof using local session

    C->>C: Copy cached EOS Connect identity token
    C->>B: Complete challenge: ID, S, EOS identity token
    B->>B: Verify challenge, secret and EOS signature/claims
    B->>P: Read public proof using independent verifier account
    P-->>B: Published account-control proof
    B->>B: Verify proof matches challenge

    B->>P: Look up PlayFab mapping for Steam ID from EOS claims
    P-->>B: Linked PlayFab ID
    B->>B: Require exact match with proven PlayFab account
    Note over B: No account pinning for Steam

    B->>B: Recheck registration and consume challenge
    B-->>C: Signed admission JWT, maximum 60 seconds
    C->>P: Remove public proof and confirm cleanup

    C->>H: Native browser join with admission JWT
    H->>H: Verify cached JWKS signature, issuer and registration audience
    H->>H: Check identities, expiry, lease and consume replay ID
    H->>H: Assign verified native IDs and complete admission
    H-->>C: Join accepted, verified IDs replicate
    Note over H: Client identity-update RPC blocked
```

## EGS

```mermaid
sequenceDiagram
    autonumber
    participant C as EGS client
    participant E as EGS / EOS servers
    participant P as PlayFab
    participant B as Our backend
    participant H as Server host

    C->>E: Normal EGS / EOS Connect authentication
    E-->>C: EOS identity token, cached by SDK
    C->>P: Normal game PlayFab authentication
    P-->>C: PlayFab session, retained locally
    Note over C,P: Game-managed login exchanges simplified

    H->>B: Register server
    B-->>H: Fresh registration UUID and lease
    loop Background key refresh
        H->>B: Fetch admission JWKS
        B-->>H: Public signing keys
        B->>E: Refresh Epic verification JWKS as needed
        E-->>B: Public verification keys
    end

    C->>C: Generate secret S and hash(S)
    C->>B: Begin challenge: PlayFab ID, target, hash(S)
    B->>B: Bind challenge to active host registration
    B-->>C: Challenge ID and registration UUID
    C->>P: Publish bound public proof using local session

    C->>C: Copy cached EOS Connect identity token
    C->>B: Complete challenge: ID, S, EOS identity token
    B->>B: Verify challenge, secret and EOS signature/claims
    B->>P: Read public proof using independent verifier account
    P-->>B: Published account-control proof
    B->>B: Verify proof matches challenge
    Note over B: Proves control of both accounts, not provider linkage

    B->>B: Recheck registration and consume challenge
    B->>B: Compare identity HMACs against durable pins

    break Combination conflicts with an existing pin
        B->>B: Audit mismatch, preserve existing pin
        B-->>C: HTTP 409 — Account Mismatch
        C->>P: Remove public proof and confirm cleanup
        Note over C,H: Cancel travel, no admission JWT issued
    end

    alt First nonconflicting combination
        B->>B: Atomically create pin and sign admission
    else Matches existing pin
        B->>B: Preserve pin, update timestamp and sign admission
    end
    Note over B: Signing failure rolls back pin changes

    B-->>C: Signed admission JWT, maximum 60 seconds
    C->>P: Remove public proof and confirm cleanup

    C->>H: Native browser join with admission JWT
    H->>H: Verify cached JWKS signature, issuer and registration audience
    H->>H: Check identities, expiry, lease and consume replay ID
    H->>H: Assign verified native IDs and complete admission
    H-->>C: Join accepted, verified IDs replicate
    Note over H: Client identity-update RPC blocked
```
