# Host-managed permissions

Hosts with signed admission support use local role grants in place of PlayFab
role attributes. The default file is
`%LOCALAPPDATA%\Chivalry 2\unchained\hosting\permissions.json`. Use
`--permissions-file <path>` to override it.

## Share permissions between servers

Pass the same path to each server, for example `--permissions-file "D:\Shared\permissions.json"`.
Each server needs read and write access to the directory. For a network share,
use a filesystem that supports file locking and atomic replacement across hosts.

Role commands reread the file under a sibling `permissions.json.lock`, recheck
the caller's roles, and replace the file atomically. Other servers apply changes
to connected players when notified. They also reread the file every 300 seconds
in case a notification was missed. Use `--permissions-check-interval-secs 5`
to shorten that interval to five seconds.

The default limit for reads and writes is 64 MiB. Set the same limit on each
server, for example `--permissions-max-bytes 134217728` for 128 MiB.
A missing file is created with no remote grants.
An invalid file disables remote grants and blocks edits until repaired.
When editing by hand, avoid concurrent role changes and save the complete file.

## Role assignments

Seed the first privileged account by editing `permissions.json`:

```json
{
  "user_roles": {
    "ABC123": ["superadmin"],
    "DEF456": ["limitedadmin"]
  },
  "role_inheritence": {
    "superadmin": ["admin"],
    "admin": ["limitedadmin"],
    "dev": ["superadmin"]
  }
}
```

Keys in `user_roles` are verified PlayFab IDs. A missing entry grants no roles.
With `--no-validate-players`, the host grants no remote roles.

## Role inheritance

The plugin writes the default `role_inheritence` map above when it is missing.
An explicit map replaces the defaults; `{}` disables inheritance. Each entry
requires an array of role names. Inheritance is transitive, and cycles stop once
no new roles can be added. The plugin applies the map at login, on reload, and
when checking role commands.

The local host starts with `dev` without needing a PlayFab entry. The same
inheritance map applies to the host and verified players. Removing `superadmin`
from the host's effective roles also removes in-game role editing access.
Standalone games read the graph at startup without modifying the file. A client
connected to someone else's server keeps the roles supplied by that server.

## Role commands

Players with the effective `superadmin` role can use
`!add-role <role-name> <playfabid>` and `!remove-role <role-name> <playfabid>`
in all-chat, or the same commands without `!` in the client console. Both routes
use native server authorization. By default, `dev` inherits `superadmin`. Role
commands in chat are not broadcast.

Server console and RCON can run `add-role` and `remove-role` without the `!`
prefix or a player role. Use either to seed the first privileged account.
