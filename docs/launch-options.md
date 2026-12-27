# Plugin launch options

The DLL reads the **game process's command line** at startup. For example,
these arguments select server mode, use the `Saved_Practice` directory and
set a welcome message:

```text
-rcon 9001 -saveddirsuffix=Practice --motd "Welcome to practice"
```

Check [registration requirements](#networking-and-admission) before using
these arguments for an unlisted server.

## Which version is running?

This page describes [the parser in this checkout](../unchained-plugin/src/unchained/tools/cli_args.rs).
The [v1.0.1 DLL](https://github.com/Chiv2-Community/UnchainedPlugin/blob/v1.0.1/src/tools/cli_args.rs)
predates signed admission, host-local ban and permissions file options, Discord
role mappings and `--force-colored-stdout`. Check the revision in the
[startup log](logging.md#log-location). A development build can share a
version number with the release.

On `main` after v1.0.1, `--use-backend-banlist` only logs a warning. `--censor-mode` and
`--discord-admin-role-id` are no longer parsed. For Discord, configure mentions
and command access separately.

## Argument syntax

- Names are case-sensitive. The plugin accepts `--rcon 9001`, `-rcon 9001`
  and `-rcon=9001`. It also reads Unreal assignments such as `Port=7777`.
  Use Unreal's spelling when the engine also needs to see a value.
- Quote values with spaces. If the value contains `=`, use the assignment
  form, e.g. `--motd="Team A = blue"`. The parser treats a separate argument
  containing `=` as another assignment.
- Repeating a single-value option can stop plugin startup. The plugin ignores
  unknown options, so a typo can leave the default in effect. Check the
  `CLI args` debug entry in the [log](logging.md#log-location).
- `-ini:Game:[/Script/TBL.TBLGameMode]:ServerName=Practice` is a game
  configuration override. The plugin indexes `-ini:FILE:SECTION:KEY=VALUE`
  separately; the last value for the same file, section and key wins.
- Switches are off unless passed. Optional values are unset unless a default is
  shown. Keep passwords, bot tokens and full process command lines out of reports.

## Launch mode, profiles and mods

| Game argument | Effect |
| --- | --- |
| `-rcon PORT` | Selects server mode for the plugin and supplies the RCON port. Without it, the plugin takes its client path, even with `--register`. Keep RCON private. |
| `-nullrhi` | Marks the server as headless in its registration. |
| `--desync-patch` | Enables the server desync fix. |
| `--tick-actor-patch` | Additional movement/tick changes. Only present in builds with the `move-autonomous-desync` feature. |
| `--playable-listen` | Makes the game's dedicated-server check report true in a listen-server world. This does not start a server. |
| `-saveddirsuffix=NAME` | Selects `Saved_NAME` under `%LOCALAPPDATA%\Chivalry 2`. |
| `--unchained-profile-location DIR` | Root for the plugin's per-map and rotation-index INI overrides. Separate from the Saved suffix. |
| `--unchained`, `--platform NAME`, `--launched-profile NAME`, `--next-map-name MAP` | Accepted metadata. These fields alone do not select a storefront, change the Saved directory or trigger map travel. |
| `--server-mods PATH1,PATH2` | Enable server actor classes from installed paks, e.g. `/Game/Mods/Example.Example_C`. Missing or invalid classes are skipped. Omit to select none. |
| `--mod-map-batch COUNT` | Package files per startup Asset Registry call; default `128`, minimum effective size `1`. |
| `--mod-asset-registry-only` | Diagnostic: test cooked `ModAssetRegistry.bin` data alone. Skips legacy map and marker header discovery. |

## Networking and admission

Player validation is on by default and requires the `server_registration`
feature. **Check the backend version before hosting an unlisted server.**
With validation on, omitting `--register` sends `unlisted: true`. Backend
1.4.0 or later honors this request. Older backends ignore it and publish
the server.

| Game argument | Default and use |
| --- | --- |
| `Port=7777` | Game port. Players connect here. |
| `GameServerPingPort=3075` | Ping port. |
| `GameServerQueryPort=7071` | A2S query port used to read server status. |
| `--register` | Request a public server listing. |
| `--server-browser-backend URL` | Browser and admission issuer, default `https://servers.polehammer.net`. Use the same issuer on both ends. Validation requires HTTPS (HTTP on loopback is allowed), without credentials, query or fragment. |
| `--local-ip IP` | Local address advertised at registration. Defaults to `127.0.0.1` in IPv4 mode. |
| `--use-ipv6` | Request an IPv6 source for browser HTTP traffic. See below. |
| `--server-password TEXT` | Supplies the plugin's frontend password and marks the registration password-protected. Test access from another client before relying on a password. |
| `--motd TEXT` | Broadcast a nonblank welcome message on a server. |
| `--no-validate-players` | Disables signed admission and verified PlayFab identity. Remote role grants and account bans no longer apply; IP bans remain active. With registration also off, the host skips registration entirely. |

Players join an unlisted server with `open IP:port` in the in-game console.
With validation on, both sides still need the [admission issuer](signed-admission.md).

**IPv6:** The backend must be reachable over IPv6. With `--use-ipv6`, an
explicit `--local-ip` must be an IPv6 address to bind the HTTP client to it.
Omit `--local-ip` for automatic selection: the plugin tries `SERVER_ADVERTISE_IP`,
then a global IPv6 interface address. It uses the discovered address for HTTP
without advertising it as the local address. If selection fails, including
when an explicit address is IPv4, the plugin logs a warning and leaves
source selection to the OS.

## Host moderation

By default, each Saved directory has its own ban list. All profiles share
the same role grants.

| Option | Default |
| --- | --- |
| `--ban-list-file PATH` | `unchained\hosting\ban-list.jsonl` under the current Saved directory. |
| `--ban-list-check-interval-secs N` | `300` seconds between fallback checks for missed changes. |
| `--permissions-file PATH` | `%LOCALAPPDATA%\Chivalry 2\unchained\hosting\permissions.json`, shared across profiles. |
| `--permissions-max-bytes N` | `67108864` (64 MiB) for reads and writes. |
| `--permissions-check-interval-secs N` | `300` seconds between fallback checks. |

Use positive integers for limits and intervals. See [host permissions](permissions.md)
for initial grants, inheritance and sharing a file between hosts.

## Discord

Server builds with `discord_integration` start the bot when given
`--discord-bot-token TOKEN`. Use numeric IDs for the channels you need:

| Option | Purpose |
| --- | --- |
| `--discord-general-channel-id ID` | General chat |
| `--discord-admin-channel-id ID` | Admin alerts |
| `--discord-dashboard-channel-id ID` | Server dashboard |
| `--discord-event-log-channel-id ID` | Event log |
| `--discord-mention-admins false` | Suppress mentions. Defaults to `true`, including when passed without a value. |
| `--discord-moderator-mention-role-id ID` | Role to mention for alerts. Grants no commands. |
| `--discord-role-map ID:ROLE` | Grant a game role to members of a Discord role. Repeat once per grant, using a nonzero ID and exact game role name. |

See [Discord delivery and roles](discord-delivery.md) for an example and queue diagnostics.

## Logs and console

| Option | Effect |
| --- | --- |
| `--log4rs-yaml PATH` | Try this file before `log4rs.yaml` in the working directory and the embedded defaults. |
| `--attach-stdio` | Reuse inherited streams or attach to the parent console. |
| `--no-spawn-console` | Suppress the separate console window. Can be combined with `--attach-stdio`. |
| `--force-colored-stdout` | Allow ANSI styling even on redirected stdout. |

See [logging](logging.md) for filenames, configuration and output formats.
