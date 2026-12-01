# Shared ban lists

The store, CLI parsing, and moderation command handlers are implemented. Native command
dispatch, host startup, peer-address capture, and login enforcement are not yet
connected to this store.

## Folder

- Default: `%LOCALAPPDATA%\Chivalry 2\unchained\hosting\ban-lists`.
- Override: `--ban-list-folder "D:\Shared bans"`.
- The override replaces the directory, not the `<saveddirsuffix>.ljson` filename.
- Load and watch every `.ljson` file in the selected directory. Servers share
  updates only when they select the same directory.

## Ban history

`banhistory <player name, PlayFab ID, or IP>` returns one four-column table:
**Banned by**, **Reason**, **Date**, **Duration**.

- Match names and PlayFab IDs exactly, ignoring case; names can contain spaces
  and may be quoted. IP matching uses the same normalization as `bandetails`.
- Include active, expired, and manually unbanned records from all loaded files,
  newest first. Show at most 200 records and report truncation when needed.
- Show the original ban reason/duration, not the unban reason or shortened
  enforcement period. Derive duration from original expiration if no duration
  text exists; no original expiration means permanent.
- The parser, handler, and renderer are implemented; native dispatch remains
  pending. Route this private output only to authorized moderation consoles.

All moderation tables format dates as `30 Jan, 2026` in UTC, including dates
within the last 30 days and older records. Durations use named calendar units,
for example `2 Years, 2 Months, 3 Days, 4 Hours`. Omit zero units and use singular
names for one unit. Include minutes/seconds when needed; permanent bans display
`Permanent`. Stored JSON timestamps and duration text remain unchanged.

## IP snapshots and bans

- Identities include optional `ip_address` snapshots for the offender, banning
  actor, and unbanning actor. Missing/offline/console addresses remain absent;
  do not invent an address or accept one claimed by a client.
- `ban_type: "account"` (the default) enforces only the offender's PlayFab ID.
  Recording an IP on that entry does **not** ban that IP.
- `ban_type: "ip"` enforces only `offender.ip_address`. PlayFab/network IDs and
  names, when available, are audit snapshots on that entry.
- Match exact IPv4/IPv6 addresses. Normalize IPv4-mapped IPv6 to IPv4. No ports,
  hostnames, address ranges, CIDR, or IPv6 zone identifiers.
- IP bans affect everyone sharing that address, including unrelated players
  behind the same NAT/VPN. They do not authenticate account ownership.
- IP snapshots stay host-local and appear only in private moderation output.
  Summary tables show ban type and offender IP; details include actor IPs too.
  `bandetails` can also look up a recorded IP.

Plugin command handlers (not yet attached to native dispatch):

```text
BanByIp <IP> <positive hours|permanent> [reason]
UnbanByIp <IP> [reason]
```

- Reasons may be unquoted trailing text or surrounded by double quotes.
- IP-only bans need no known player ID/name. Their `offender.ip_address` is
  required. Both commands use the same background writer and directory watcher.
- Unban by IP expires matching **IP bans**, preserving actor/date/reason audit.
  It does not clear account bans carrying that IP snapshot. Conversely,
  `UnbanById` does not clear IP bans carrying that player's ID snapshot.
- Existing natural expiration, forced expiration, and later re-ban rules apply
  to both target types.

## Unban records

Unban adds this field to each matching active ban, across all loaded files:

```json
{
  "forced_expiration": {
    "expired_by": {
      "name": "Moderator",
      "playfab_id": "ABC123",
      "network_id": "network-id-at-unban"
    },
    "date": "2026-11-30T12:00:00Z",
    "reason": "Appeal accepted"
  }
}
```

- Preserve the original expiration, duration, reason, and banning actor.
- The optional unban reason belongs in `forced_expiration.reason`, not the
  original ban's `reason`. Its limit is 4096 UTF-8 bytes, matching ban reasons.
- Enforcement ends at the earlier of `expiration` and `forced_expiration.date`.
- Console unbans use `Server Console` with null player IDs.
- Do not overwrite an existing completed unban or clear a newer ban.
- Background atomic replacements notify other servers. External edits are
  watched too; restart reloads the same audit records.
- Detail tables include the unbanning actor's name, PlayFab/network IDs, date,
  and unban reason.

## Malformed files

- Log and skip individual lines with invalid JSON, schema fields, timestamps,
  IDs, IP addresses, durations, UTF-8, or excessive length. Continue loading valid lines before
  and after them, and valid records in other files.
- Diagnostics include filenames and line numbers, are capped at 1024 plus an
  overflow count, and are reported when the diagnostics change rather than on
  every reconciliation.
- Malformed lines do not block admission or ban/unban writes. Preserve their
  bytes during writes so manual repairs remain possible.
- Keep watching after errors and repairs. Filesystem/read failures and directory
  capacity violations still preserve the last snapshot and fail admission closed.

## Native integration plan

Reuse the built-in command name, extending plugin dispatch to accept
`UnbanById <PlayFab ID> [reason]`. Native `UnbanById` accepts only the ID;
the plugin must capture the optional reason before native parsing discards it.
The analyzed Steam binary's reflected exec at `0x141c3c7f0` calls
the implementation at `0x14196a6a0`. Native behavior only edits the community
server list when community mode is enabled.

- Resolve and hook that implementation for the shared store, including ordinary
  hosts. Preserve the native remote-admin permission boundary.
- Capture the verified invoking moderator, or the console identity for local
  console/RCON. Pass that snapshot and the optional reason to `BanStore::unban`.
- Wire startup to `files::directory(args.ban_list_folder.as_deref())`; watch and
  write only that selected directory.
- Replace native-only ban lookup with the store's effective-expiration checks.
- Capture IP snapshots from live native connection endpoints, without ports.
  At login and completion, check the verified PlayFab ID **and** server-observed
  peer IP with `is_connection_banned`.
- Attach `IpCommand::parse`/`execute` after permission validation for local
  console/RCON and remote administrators. Capture the actor before queuing;
  never expose unauthenticated command execution or public moderation output.
- Attach `HistoryCommand::parse`/`execute` at the same authorized dispatch boundary.
- Verify native kick behavior for `BanByIp` and disconnect all matching live
  connections when the command succeeds.
- Live-test console and authorized/unauthorized remote commands, offline targets,
  multiple files/servers, restart, and a later re-ban.
