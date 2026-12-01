# Shared ban lists

The store and CLI parsing are implemented. Native command dispatch, host startup,
and login enforcement are not yet connected to this store.

## Folder

- Default: `%LOCALAPPDATA%\Chivalry 2\unchained\hosting\ban-lists`.
- Override: `--ban-list-folder "D:\Shared bans"`.
- The override replaces the directory, not the `<saveddirsuffix>.ljson` filename.
- Load and watch every `.ljson` file in the selected directory. Servers share
  updates only when they select the same directory.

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
  IDs, durations, UTF-8, or excessive length. Continue loading valid lines before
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
- Live-test console and authorized/unauthorized remote commands, offline targets,
  multiple files/servers, restart, and a later re-ban.
