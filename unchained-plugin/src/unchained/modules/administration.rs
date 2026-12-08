//! Administration command entrypoints.
//! Dispatch must authorize the moderator before executing a ban command.
use crate::unchained::features::administration::{Ban, BanKey, BanStore, BanType, Identity};
use chrono::Utc;
use std::{net::IpAddr, num::NonZeroU32};
use unchained_sdk::Chivalry2::Engine::APlayerController;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BanDuration {
    Permanent,
    Hours(NonZeroU32),
}

impl std::str::FromStr for BanDuration {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value.eq_ignore_ascii_case("permanent") {
            Ok(Self::Permanent)
        } else {
            value
                .parse()
                .map(Self::Hours)
                .map_err(|_| "Expected positive hours or permanent")
        }
    }
}

/// Moderation commands handled by the game's native ServerAdminCmd RPC after admin validation.
pub enum AccountBanCommand {
    BanById {
        id: String,
        duration: BanDuration,
        reason: Option<String>,
    },
    BanByName {
        name: String,
        duration: BanDuration,
        reason: Option<String>,
    },
    UnbanById {
        key: BanKey,
        reason: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostModerationCommand {
    Change(IpBanCommand),
    History(String),
    Details(String),
    List,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IpBanCommand {
    Ban {
        ip: IpAddr,
        duration: BanDuration,
        reason: Option<String>,
    },
    Unban {
        ip: IpAddr,
        reason: Option<String>,
    },
}

impl BanDuration {
    fn stored(self) -> Option<String> {
        match self {
            Self::Permanent => None,
            Self::Hours(hours) => Some(format!("{hours} hours")),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct PlayerKick {
    pub controller: *mut APlayerController,
    pub player_name: Option<String>,
    pub playfab_id: Option<String>,
    pub reason: String,
}

impl AccountBanCommand {
    #[cfg(any(feature = "server_registration", test))]
    pub(crate) fn split_rpc(line: &str) -> Option<(&'static str, &str)> {
        let line = line.trim_start();
        ["BanById", "BanByName", "UnbanById"].into_iter().find_map(|name| {
            let (token, args) = line.split_at_checked(name.len())?;
            (token.eq_ignore_ascii_case(name) && (args.is_empty() || args.starts_with(char::is_whitespace)))
                .then(|| (name, args.trim_start()))
        })
    }

    #[cfg(any(feature = "server_registration", test))]
    pub(crate) fn parse_rpc_args(line: &str, name: &str) -> Result<Self, String> {
        let mut args = shlex::split(line).ok_or("Invalid quoting")?.into_iter();
        let target = required_arg(&mut args)?;
        if name == "UnbanById" {
            return Ok(Self::UnbanById {
                key: BanKey::playfab(&target)?,
                reason: reason(args.as_slice())?,
            });
        }
        let duration = ban_duration(&mut args).map_err(|_| INVALID_ARGS)?;
        match name {
            "BanById" => Ok(Self::BanById {
                id: crate::unchained::tools::playfab_id::normalize(&target)?,
                duration,
                reason: reason(args.as_slice())?,
            }),
            "BanByName" => Ok(Self::BanByName {
                name: target,
                duration,
                reason: reason(args.as_slice())?,
            }),
            _ => Err(INVALID_ARGS.into()),
        }
    }

    #[cfg(any(feature = "server_registration", test))]
    pub(crate) fn execute(
        self,
        store: &BanStore,
        moderator: Identity,
        connected_players: impl IntoIterator<Item = (Identity, *mut APlayerController)>,
    ) -> Result<Option<PlayerKick>, String> {
        let (offender, connected_player, duration, reason) = match self {
            Self::BanById { id, duration, reason } => {
                let (offender, player) = match unique_player(connected_players, |identity| {
                    identity
                        .playfab_id
                        .as_deref()
                        .is_some_and(|candidate| candidate.eq_ignore_ascii_case(&id))
                })? {
                    Some((offender, player)) => (offender, Some(player)),
                    None => (
                        Identity {
                            playfab_id: Some(id),
                            ..Identity::default()
                        },
                        None,
                    ),
                };
                (offender, player, duration, reason)
            }
            Self::BanByName { name, duration, reason } => {
                let (offender, player) = unique_player(connected_players, |identity| {
                    identity
                        .name
                        .as_deref()
                        .is_some_and(|candidate| candidate.eq_ignore_ascii_case(&name))
                })?
                .ok_or("No connected player matched that name")?;
                (offender, Some(player), duration, reason)
            }
            Self::UnbanById { key, reason } => {
                store.unban_key(key, moderator, reason)?;
                return Ok(None);
            }
        };
        let kick = connected_player.map(|controller| PlayerKick {
            controller,
            player_name: offender.name.clone(),
            playfab_id: offender.playfab_id.clone(),
            reason: reason
                .clone()
                .unwrap_or_else(|| "You are banned from this server.".into()),
        });
        issue_ban(store, BanType::Account, offender, moderator, duration, reason)?;
        Ok(kick)
    }
}

fn issue_ban(
    store: &BanStore,
    ban_type: BanType,
    offender: Identity,
    banned_by: Identity,
    duration: BanDuration,
    reason: Option<String>,
) -> Result<(), String> {
    store.ban(Ban {
        ban_type,
        offender,
        banned_by,
        reason,
        expiration: None,
        time_of_ban: Utc::now(),
        ban_duration: duration.stored(),
        forced_expiration: None,
    })
}

impl HostModerationCommand {
    pub(crate) fn parse(name: &str, args: &[String]) -> Option<Result<Self, String>> {
        // The console has already tokenized the line. Every operand is literal.
        let mut operands = args.iter();
        Some(match name {
            "banbyip" => (|| {
                let ip = ip_target(&mut operands)?;
                let duration = ban_duration(&mut operands)?;
                Ok(Self::Change(IpBanCommand::Ban {
                    ip,
                    duration,
                    reason: reason(operands.as_slice())?,
                }))
            })(),
            "unbanbyip" => (|| {
                let ip = ip_target(&mut operands)?;
                Ok(Self::Change(IpBanCommand::Unban {
                    ip,
                    reason: reason(operands.as_slice())?,
                }))
            })(),
            "banhistory" => report_query(args).map(Self::History),
            "bandetails" => report_query(args).map(Self::Details),
            "banlist" if args.is_empty() => Ok(Self::List),
            "banlist" => Err(INVALID_ARGS.into()),
            _ => return None,
        })
    }

    #[cfg(feature = "cli_commands")]
    pub(crate) fn run(self) -> Result<String, String> {
        use crate::unchained::features::administration::{bans::with_store, details, history, summary};
        match self {
            Self::History(query) => return Ok(history(&with_store(|store| store.report(Some(&query)))?)),
            Self::Details(query) => return Ok(details(&with_store(|store| store.report(Some(&query)))?, Utc::now())),
            Self::List => return Ok(summary(&with_store(|store| store.report(None))?, Utc::now())),
            Self::Change(command) => with_store(|store| command.execute(store, Identity::console()))?,
        }
        Ok("Ban-list change queued; check the host log for write errors.".into())
    }
}

impl IpBanCommand {
    #[cfg(any(feature = "cli_commands", test))]
    fn execute(self, store: &BanStore, moderator: Identity) -> Result<(), String> {
        match self {
            Self::Ban { ip, duration, reason } => issue_ban(
                store,
                BanType::Ip,
                Identity { ip_address: Some(ip), ..Identity::default() },
                moderator,
                duration,
                reason,
            ),
            Self::Unban { ip, reason } => store.unban_key(BanKey::ip(ip), moderator, reason),
        }
    }
}

const INVALID_ARGS: &str = "Invalid moderation command arguments";

fn required_arg<T>(args: &mut impl Iterator<Item = T>) -> Result<T, &'static str> {
    args.next().ok_or(INVALID_ARGS)
}

fn ban_duration(args: &mut impl Iterator<Item = impl AsRef<str>>) -> Result<BanDuration, &'static str> {
    required_arg(args)?.as_ref().parse()
}

fn ip_target(args: &mut std::slice::Iter<'_, String>) -> Result<IpAddr, String> {
    required_arg(args)?.parse::<IpAddr>().map_err(|err| err.to_string())
}

fn report_query(words: &[String]) -> Result<String, String> {
    let query = words.join(" ");
    if query.trim().is_empty() || query.len() > 512 {
        return Err("Expected a nonempty query of at most 512 UTF-8 bytes".into());
    }
    Ok(query)
}

#[cfg(any(feature = "server_registration", test))]
fn unique_player(
    players: impl IntoIterator<Item = (Identity, *mut APlayerController)>,
    matches: impl Fn(&Identity) -> bool,
) -> Result<Option<(Identity, *mut APlayerController)>, String> {
    use itertools::Itertools;
    players
        .into_iter()
        .filter(|(identity, _)| matches(identity))
        .at_most_one()
        .map_err(|_| "Multiple players matched; use a unique PlayFab ID".into())
}

fn reason(words: &[String]) -> Result<Option<String>, String> {
    let text = words.join(" ");
    if text.len() > 4096 {
        return Err("Reason exceeds 4096 UTF-8 bytes".into());
    }
    Ok((!text.is_empty()).then_some(text))
}

#[cfg(feature = "server_registration")]
use crate::unchained::modules::commands::declare_commands;

#[cfg(feature = "server_registration")]
declare_commands! {
    pub enum RoleCommand {
        #[command(name = "add-role", role = "superadmin")]
        Add { role: String, playfabid: String },
        #[command(name = "remove-role", role = "superadmin")]
        Remove { role: String, playfabid: String },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use test_case::test_case;

    const WAIT: Duration = Duration::from_secs(3);

    fn parse_host(line: &str) -> IpBanCommand {
        use crate::unchained::commands::{route_console_line, ConsoleRoute};
        let ConsoleRoute::HostModeration(Ok(HostModerationCommand::Change(command))) = route_console_line(line, true, |_| false) else {
            panic!("expected host moderation");
        };
        command
    }

    fn parse_account(name: &str, line: &str) -> AccountBanCommand {
        let input = format!("{name} {line}");
        let (name, args) = AccountBanCommand::split_rpc(&input).unwrap();
        AccountBanCommand::parse_rpc_args(args, name).unwrap()
    }

    fn store(dir: &tempfile::TempDir) -> BanStore {
        crate::unchained::features::administration::open_test_store(dir.path().join("bans.json"), Duration::from_secs(300)).unwrap()
    }

    #[test_case("PERMANENT", Ok(None); "permanent is case insensitive")]
    #[test_case("24", Ok(Some("24 hours")); "positive whole hours")]
    #[test_case("0", Err("Expected positive hours or permanent"); "zero")]
    #[test_case("-1", Err("Expected positive hours or permanent"); "negative")]
    #[test_case("1.5", Err("Expected positive hours or permanent"); "fractional")]
    #[test_case("4294967296", Err("Expected positive hours or permanent"); "overflow")]
    #[test_case("forever", Err("Expected positive hours or permanent"); "unknown")]
    fn parses_duration(input: &str, expected: Result<Option<&str>, &str>) {
        let parsed = input.parse::<BanDuration>().map(BanDuration::stored);
        assert_eq!(parsed.as_ref().map(|s| s.as_deref()).map_err(|e| *e), expected);
    }

    #[test_case("banbyid", Some("BanById"); "id")]
    #[test_case("BANBYNAME", Some("BanByName"); "name")]
    #[test_case("unbanbyid", Some("UnbanById"); "unban")]
    #[test_case("BanByIp", None; "IP command is not an account command")]
    #[test_case("BanBy", None; "prefix is not a command")]
    #[test_case(&format!("BanByIdExtra {}", "x".repeat(8192)), None; "long native command with a moderation prefix")]
    #[test_case("\tBanByName\u{2003}player", Some("BanByName"); "whitespace delimits the command")]
    fn recognizes_account_command(token: &str, expected: Option<&str>) {
        assert_eq!(AccountBanCommand::split_rpc(token).map(|(name, _)| name), expected);
    }

    #[test_case("BanById", "", "Invalid moderation command arguments"; "missing id")]
    #[test_case("BanById", "ABC", "Invalid moderation command arguments"; "missing duration")]
    #[test_case("BanByName", r#""Player One" 0"#, "Invalid moderation command arguments"; "invalid duration")]
    #[test_case("UnbanById", "", "Invalid moderation command arguments"; "missing unban id")]
    #[test_case("BanById", "-- 24 permanent", "invalid PlayFab ID"; "ban id must not shift")]
    #[test_case("UnbanById", r#""--" ABC appeal"#, "invalid PlayFab ID"; "unban id must not shift")]
    #[test_case("BanById", "ABC -- permanent", "Invalid moderation command arguments"; "id ban duration must not shift")]
    #[test_case("BanByName", r#""Player One" "--" permanent"#, "Invalid moderation command arguments"; "name ban duration must not shift")]
    #[test_case("BanById", r#"ABC 12 "unterminated"#, "Invalid quoting"; "malformed quoting")]
    #[test_case("BanById", &format!("ABC 12 {}", "é".repeat(2049)), "Reason exceeds 4096 UTF-8 bytes"; "overlong id ban reason")]
    #[test_case("BanByName", &format!("Player 12 {}", "é".repeat(2049)), "Reason exceeds 4096 UTF-8 bytes"; "overlong name ban reason")]
    #[test_case("UnbanById", &format!("ABC {}", "é".repeat(2049)), "Reason exceeds 4096 UTF-8 bytes"; "overlong unban reason")]
    fn rejects_invalid_account_arguments(name: &str, line: &str, error: &str) {
        assert_eq!(AccountBanCommand::parse_rpc_args(line, name).err().as_deref(), Some(error));
    }

    #[test_case("BanById", r#"ABC 24 "--" "Rule  #3""#; "id")]
    #[test_case("BanByName", r#""Player One" 24 -- "Rule  #3""#; "name")]
    #[test_case("UnbanById", r#"ABC -- "Rule  #3""#; "unban")]
    fn preserves_literal_account_reason(name: &str, line: &str) {
        let reason = match AccountBanCommand::parse_rpc_args(line, name).unwrap() {
            AccountBanCommand::BanById { reason, .. }
            | AccountBanCommand::BanByName { reason, .. }
            | AccountBanCommand::UnbanById { reason, .. } => reason,
        };
        assert_eq!(reason.as_deref(), Some("-- Rule  #3"));
    }

    #[test_case(r#""-Player One" 12 --rule one"#, "-Player One", "--rule one"; "hyphenated name")]
    #[test_case(r#""--" 12 permanent --rule one"#, "--", "permanent --rule one"; "literal terminator")]
    fn parses_quoted_player_name(line: &str, target: &str, expected_reason: &str) {
        let command = AccountBanCommand::parse_rpc_args(line, "BanByName").unwrap();
        let AccountBanCommand::BanByName { name, duration, reason } = command else {
            panic!("expected BanByName");
        };
        assert_eq!(name, target);
        assert_eq!(duration.stored().as_deref(), Some("12 hours"));
        assert_eq!(reason.as_deref(), Some(expected_reason));
    }

    #[test_case(&[], Ok(None); "no reason")]
    #[test_case(&["--rule", "one"], Ok(Some("--rule one")); "joins words")]
    #[test_case(&[&"é".repeat(2048)], Ok(Some(&"é".repeat(2048))); "at byte limit")]
    #[test_case(&[&"é".repeat(2049)], Err("Reason exceeds 4096 UTF-8 bytes"); "over byte limit")]
    fn validates_reason(words: &[&str], expected: Result<Option<&str>, &str>) {
        let words: Vec<_> = words.iter().map(|word| (*word).into()).collect();
        let result = reason(&words);
        assert_eq!(result.as_ref().map(|s| s.as_deref()).map_err(String::as_str), expected);
    }

    #[test_case("banbyid", "abc permanent", "You are banned from this server."; "id with default kick")]
    #[test_case("BANBYNAME", r#""player one" 12 --rule one"#, "--rule one"; "name with explicit kick reason")]
    fn kicks_matching_player(name: &str, line: &str, message: &str) {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        let player = Identity {
            playfab_id: Some("ABC".into()),
            name: Some("Player One".into()),
            ..Identity::default()
        };
        let controller = std::ptr::dangling_mut::<APlayerController>();
        let result = parse_account(name, line)
            .execute(&store, Identity::console(), [(player, controller)])
            .unwrap();
        assert_eq!(
            result,
            Some(PlayerKick {
                controller,
                player_name: Some("Player One".into()),
                playfab_id: Some("ABC".into()),
                reason: message.into(),
            })
        );
    }

    #[test_case("ABC permanent", "No connected player matched that name"; "name does not match id")]
    #[test_case("Shared permanent", "Multiple players matched; use a unique PlayFab ID"; "ambiguous name")]
    fn rejects_nonunique_name(line: &str, error: &str) {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        let players = ["ABC", "DEF"].map(|id| {
            (
                Identity {
                    playfab_id: Some(id.into()),
                    name: Some("Shared".into()),
                    ..Identity::default()
                },
                std::ptr::dangling_mut::<APlayerController>(),
            )
        });
        let result = parse_account("BanByName", line).execute(&store, Identity::console(), players);
        assert_eq!(result, Err(error.into()));
        store.flush(WAIT).unwrap();
        assert!(store.snapshot().unwrap().is_empty());
    }

    #[test_case(false; "account")]
    #[test_case(true; "IP")]
    fn ban_records_moderator_and_target(ip: bool) {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        let moderator = Identity {
            playfab_id: Some("DEF".into()),
            ..Identity::default()
        };
        let (kind, offender) = if ip {
            parse_host("banbyip ::ffff:192.0.2.1 12 Rule violation")
                .execute(&store, moderator.clone())
                .unwrap();
            (
                BanType::Ip,
                Identity {
                    ip_address: Some("192.0.2.1".parse().unwrap()),
                    ..Identity::default()
                },
            )
        } else {
            let offender = Identity {
                playfab_id: Some("ABC".into()),
                ..Identity::default()
            };
            let kick = parse_account("BanById", "abc 12 Rule violation")
                .execute(&store, moderator.clone(), [])
                .unwrap();
            assert_eq!(kick, None);
            (BanType::Account, offender)
        };
        store.flush(WAIT).unwrap();
        let snapshot = store.snapshot().unwrap();
        let ban = &snapshot[0];
        assert_eq!(ban.ban_type, kind);
        assert_eq!(ban.banned_by, moderator);
        assert_eq!(ban.offender, offender);
        assert_eq!(ban.reason.as_deref(), Some("Rule violation"));
        assert_eq!(ban.ban_duration.as_deref(), Some("12 hours"));
    }

    #[test_case(false; "account")]
    #[test_case(true; "IP")]
    fn unban_records_moderator_and_reason(ip: bool) {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        let moderator = Identity {
            playfab_id: Some("DEF".into()),
            ..Identity::default()
        };
        if ip {
            parse_host("banbyip 192.0.2.1 permanent")
                .execute(&store, Identity::console())
                .unwrap();
            parse_host("unbanbyip ::ffff:192.0.2.1 Appeal accepted")
                .execute(&store, moderator.clone())
                .unwrap();
        } else {
            parse_account("BanById", "ABC permanent")
                .execute(&store, Identity::console(), [])
                .unwrap();
            parse_account("unbanbyid", "abc Appeal accepted")
                .execute(
                    &store,
                    moderator.clone(),
                    std::iter::from_fn(|| panic!("unban does not inspect connected players")),
                )
                .unwrap();
        }
        store.flush(WAIT).unwrap();
        let snapshot = store.snapshot().unwrap();
        let unban = snapshot[0].forced_expiration.as_ref().unwrap();
        assert_eq!(unban.expired_by, moderator);
        assert_eq!(unban.reason.as_deref(), Some("Appeal accepted"));
    }
}
