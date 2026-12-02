#!/usr/bin/env bash
# Run native Linux test binaries and their Testcontainers fixtures on loopback only.
set -euo pipefail
cd "$(dirname "$0")/.."
image=$(<tests/backend-integration/support/image.txt)
if ! docker image inspect "$image" >/dev/null 2>&1; then docker pull "$image"; fi
artifacts=$(mktemp)
trap 'rm -f "$artifacts"' EXIT
cargo test --locked -p plugin-backend-integration-tests --features container-tests \
    --no-run --message-format=json-render-diagnostics >"$artifacts"
mapfile -t bins < <(jq -r 'select(.reason=="compiler-artifact" and .profile.test and .executable!=null) | .executable' "$artifacts")
((${#bins[@]})) || exit 1
for bin in "${bins[@]}"; do
    name="backend-tests-$$-$RANDOM"
    args=(--rm --pull=never --network none --name "$name" --cap-drop ALL)
    # Use the host-built binary's loader and libraries on both merged-/usr and older hosts.
    for dir in /lib /lib64 /usr/lib; do
        if [[ -d $dir ]]; then args+=(-v "$dir:$dir:ro"); fi
    done
    if [[ $(basename "$bin") == backend_integration-* ]]; then
        args+=(-v /var/run/docker.sock:/var/run/docker.sock -e "BACKEND_TEST_NAMESPACE=$name")
    fi
    docker run "${args[@]}" -v "$bin:/test:ro" --entrypoint /test "$image" "$@"
done
