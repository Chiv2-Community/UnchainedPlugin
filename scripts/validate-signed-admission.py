#!/usr/bin/env python3
"""Protocol smoke: real backend HTTP/JWKS/signer, synthetic verified IDs.

Run on Linux using the backend virtualenv Python. No provider credentials or game joins.
Private test keys and fixtures remain in the explicit output directory.
"""

import argparse
import json
import os
import socket
import subprocess
import sys
import time
from pathlib import Path
from urllib.request import ProxyHandler, Request, build_opener
from uuid import uuid4


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--backend", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    backend = args.backend.resolve()
    output = args.output.resolve()
    os.umask(0o077)
    output.mkdir(mode=0o700, parents=True, exist_ok=False)
    plugin = Path(__file__).resolve().parents[1]
    # Compile before minting short-lived tokens, including on a cold build.
    subprocess.run(
        [
            "cargo",
            "test",
            "--locked",
            "-p",
            "plugin-backend-integration-tests",
            "--test",
            "game_admission",
            "--no-run",
        ],
        cwd=plugin,
        check=True,
        timeout=600,
    )
    sys.path.insert(0, str(backend / "src"))
    from server_browser_backend.auth.account_digests import provision_key
    from server_browser_backend.auth.eos_identity import VerifiedEosIdentity
    from server_browser_backend.auth.signing import SigningKeys, provision

    provision(output / "signing.json")
    provision(output / "other-signing.json")
    provision_key(output / "accounts.key")
    (output / "config").mkdir()
    (output / "config" / "ban_list.txt").touch()
    (output / "config" / "verified_list.txt").touch()
    listener = socket.socket()
    listener.bind(("127.0.0.1", 0))
    listener.listen()
    issuer = f"http://127.0.0.1:{listener.getsockname()[1]}"
    env = {
        **os.environ,
        "PYTHONPATH": str(backend / "src"),
        "CONFIG_DIR": str(output / "config"),
        "ADMIN_KEY": "synthetic-protocol-smoke",
        "GAME_JOIN_AUDIENCE": issuer,
        # Constructor-valid but unusable; this smoke never calls PlayFab.
        "GAME_JOIN_VERIFIER_SESSION_TICKET": "synthetic-unused-verifier",
        "GAME_JOIN_SIGNING_KEYRING": str(output / "signing.json"),
        "GAME_ACCOUNT_DATABASE": str(output / "accounts.sqlite"),
        "GAME_ACCOUNT_HMAC_KEY_FILE": str(output / "accounts.key"),
        "EOS_CONNECT_ISSUER": "https://api.epicgames.dev/auth/v1/oauth",
        "EOS_CONNECT_CLIENT_ID": "7f2b13acf2e84ab0ae8604d822f10498",
        "EOS_CONNECT_PRODUCT_ID": "7b1bb546bd6547a4a7c2c4db55ca6c74",
        "EOS_CONNECT_SANDBOX_ID": "bd46d4ce259349e5bd8b3ded20274737",
        "EOS_CONNECT_DEPLOYMENT_ID": "70a4191f74d14a49940750942521a51b",
    }
    for name in ("GAME_JOIN_TICKET_DATABASE", "GRAYLOG_HOST", "GRAYLOG_PORT"):
        env.pop(name, None)
    http = build_opener(ProxyHandler({}))

    def request(path, payload=None):
        data = json.dumps(payload).encode() if payload is not None else None
        with http.open(
            Request(
                issuer + path, data=data, headers={"Content-Type": "application/json"}
            ),
            timeout=2,
        ) as response:
            return json.load(response)

    with (output / "backend.log").open("w") as log:
        process = subprocess.Popen(
            [
                sys.executable,
                "-m",
                "uvicorn",
                "server_browser_backend.main:app",
                "--fd",
                str(listener.fileno()),
                "--no-proxy-headers",
                "--no-access-log",
            ],
            cwd=backend,
            env=env,
            pass_fds=(listener.fileno(),),
            stdout=log,
            stderr=log,
        )
        listener.close()
        try:
            deadline = time.monotonic() + 30
            while True:
                try:
                    request("/api/v1/game-join-jwks.json")
                    break
                except OSError:
                    if process.poll() is not None or time.monotonic() >= deadline:
                        raise RuntimeError(
                            "isolated backend failed to start; inspect backend.log"
                        )
                    time.sleep(0.1)
            registration = request(
                "/api/v1/servers",
                {
                    "ports": {"game": 27917, "a2s": 27919, "ping": 27918},
                    "name": "synthetic signed-admission protocol smoke",
                    "description": "",
                    "current_map": "FFA_Courtyard",
                    "player_count": 0,
                    "max_players": 32,
                },
            )
            server = registration["server"]["unique_id"]
            signing = SigningKeys(output / "signing.json")

            def issue(
                signer=signing,
                account="ABC123",
                audience=server,
                origin=issuer,
                lifetime=60,
            ):
                return signer.issue_game_admission(
                    issuer=origin,
                    server_id=audience,
                    playfab_id=account,
                    eos=VerifiedEosIdentity(
                        "a" * 32, "eos", "a" * 32, int(time.time()) + lifetime
                    ),
                )[0]

            fixture = {"issuer": issuer, "registration": registration}
            fixture["expired"] = issue(lifetime=1)
            time.sleep(2)
            for name in (
                "valid",
                "after_renewal",
                "after_expiry",
                "after_new_registration",
            ):
                fixture[name] = issue()
            fixture["wrong_audience"] = issue(audience=str(uuid4()))
            fixture["wrong_issuer"] = issue(origin="http://127.0.0.1:1")
            fixture["wrong_subject"] = issue(account="DEF456")
            fixture["unknown_key"] = issue(
                signer=SigningKeys(output / "other-signing.json")
            )
            parts = fixture["valid"].split(".")
            parts[1] = ("A" if parts[1][0] != "A" else "B") + parts[1][1:]
            fixture["tampered"] = ".".join(parts)
            provision(output / "signing.json", rotate=True)
            fixture["rotated"] = issue()
            fixture["keys"] = request("/api/v1/game-join-jwks.json")
            path = output / "fixture.json"
            path.write_text(json.dumps(fixture))
            result = subprocess.run(
                [
                    "cargo",
                    "test",
                    "--locked",
                    "-p",
                    "plugin-backend-integration-tests",
                    "--test",
                    "game_admission",
                    "admission_backend_protocol_smoke",
                    "--",
                    "--ignored",
                    "--exact",
                ],
                cwd=plugin,
                env={**os.environ, "UNCHAINED_ADMISSION_FIXTURE": str(path)},
                timeout=600,
            )
            result.check_returncode()
            print(
                "PASS: backend registration/JWKS and synthetic signer -> plugin offline verifier"
            )
        finally:
            process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()


if __name__ == "__main__":
    main()
