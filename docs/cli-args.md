# Plugin CLI arguments

These are game launch arguments read by the plugin. Defaults apply when the
argument is omitted; a launcher profile can supply a different value.

| Argument | Description | Default |
| --- | --- | --- |
| `--rcon <port>` | Set the remote console port. The plugin treats launches with this argument as servers. | Unset (client) |
| `--register` | List the host in the server browser. A validating host can still accept signed direct joins when unlisted. | Off |
| `--server-browser-backend <url>` | Set the server browser and admission issuer URL. | `https://servers.polehammer.net` |
| `--no-validate-players` | Skip signed admission and PlayFab account-ban checks. Shared IP bans still apply. | Off (validation enabled) |
| `--ban-list-folder <path>` | Read and watch all `.ljson` ban lists in this directory. Hosts using the same directory share bans. | `%LOCALAPPDATA%\Chivalry 2\unchained\hosting\ban-lists` |
| `--permissions-file <path>` | Read and watch server-managed roles for verified PlayFab IDs. `--ban-list-folder` does not affect this path. | `%LOCALAPPDATA%\Chivalry 2\unchained\hosting\permissions.json` |
| `--saveddirsuffix <suffix>` | Select the game save profile. The host's own ban-list filename is `<suffix>.ljson`. | Unset; ban-list filename `Unchained.ljson` |
| `--use-backend-banlist` | Obsolete compatibility flag; has no effect. | Off |
| `--local-ip <address>` | Advertise this address for the host. IPv6 auto mode only advertises it when explicitly supplied. | `127.0.0.1` in IPv4 mode |
| `--use-ipv6` | Use IPv6 for registration; discover a global IPv6 source address unless one is supplied explicitly. | Off |
| `--Port <port>` | Game port. | `7777` |
| `--GameServerPingPort <port>` | Server ping port. | `3075` |
| `--GameServerQueryPort <port>` | Server query port. | `7071` |
| `--server-password <password>` | Set the password required to join. | Unset |
| `--motd <text>` | Set the server's message of the day. | No message |
| `--playable-listen` | Allow the host to play on the listen server. | Off |
| `--nullrhi` | Run headless, without rendering. | Off |
| `--desync-patch` | Enable the desync patch. | Off |
| `--tick-actor-patch` | Enable the actor tick patch (requires the `move-autonomous-desync` build feature). | Off |
| `--server-mods <list>` | Supply a comma-separated list of server mods. | None |
| `--mod-map-batch <count>` | Set the number of mod package files registered per engine call at startup. | `128` |
| `--mod-asset-registry-only` | Use only the cooked `ModAssetRegistry.bin` at startup; skip legacy map and marker discovery. | Off |
| `--unchained` | Mark the launch as an Unchained launch. | Off |
| `--platform <name>` | Supply the game platform. | Unset |
| `--next-map-name <name>` | Supply a next-map name. | Unset |
| `--launched-profile <name>` | Supply the launcher profile name. | Unset |
| `--unchained-profile-location <path>` | Locate the launcher profile used for config overrides. | Unset |
| `--log4rs-yaml <path>` | Select a logging configuration file. | `log4rs.yaml` in the working directory, then the embedded configuration |
| `--attach-stdio` | Reuse inherited standard streams or attach to the parent console. | Off |
| `--no-spawn-console` | Suppress console window creation and parent-console attachment. | Off |
| `--force-colored-stdout` | Emit ANSI colors even when output is redirected. | Off |
| `--censor-mode <mode>` | Select the censor mode: `none`, `standard`, `sex`, or `zealous`. | `none` |
| `--discord-bot-token <token>` | Supply the bot credential for the server's Discord integration. | Unset |
| `--discord-admin-channel-id <id>` | Select the Discord administration channel. | Unset |
| `--discord-general-channel-id <id>` | Select the general chat channel. | Unset |
| `--discord-dashboard-channel-id <id>` | Select the server dashboard channel. | Unset |
| `--discord-event-log-channel-id <id>` | Select the server event log channel. | Unset |
| `--discord-admin-role-id <id>` | Select the Discord administrator role. | Unset |
| `--discord-mention-admins [true/false]` | Control whether admin notifications mention administrators. | `true` |

## Host-managed permissions

Hosts with signed admission support use local role grants in place of PlayFab
role attributes. Seed the first privileged account by editing `permissions.json`:

```json
{
  "user_roles": {
    "ABC123": ["superadmin"],
    "DEF456": ["limitedadmin"]
  },
  "role_inheritence": {
    "superadmin": ["admin"],
    "admin": ["limitedadmin"],
    "dev": "superadmin"
  }
}
```

Keys are verified PlayFab IDs. A missing entry grants no roles. With
`--no-validate-players`, the host grants no remote roles.

The plugin writes the default `role_inheritence` map above when it is missing.
An explicit map replaces the defaults; `{}` disables inheritance. Each entry
accepts a role name or an array of names. Inheritance is transitive, and cycles
stop once no new roles can be added. The plugin applies the map at login, on
reload, and when checking role commands.

Locally granted `superadmin` and `dev` players can use
`!add-role <role-name> <playfabid>` and `!remove-role <role-name> <playfabid>`
in game chat. These commands are not broadcast. Changes use a sibling
`.lock` file and an atomic replacement. File edits are picked up by running
hosts, including for connected players.

Server console and RCON can run `add-role` and `remove-role` without the `!`
prefix or a player role. Use either to seed the first privileged account.
