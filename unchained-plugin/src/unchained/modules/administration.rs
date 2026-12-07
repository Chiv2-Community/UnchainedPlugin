//! Administration command entrypoints.
//! Dispatch must authorize the moderator before executing a ban command.
use crate::unchained::features::administration::{Ban, BanKey, BanStore, BanType, Identity};
use chrono::Utc;
use clap::Parser;
use std::{net::IpAddr, num::NonZeroU32};
use unchained_sdk::Chivalry2::Engine::APlayerController;

#[derive(Clone, Copy)]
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
        reason: Vec<String>,
    },
    BanByName {
        name: String,
        duration: BanDuration,
        reason: Vec<String>,
    },
    UnbanById {
        key: BanKey,
        reason: Vec<String>,
    },
}

#[derive(Parser)]
#[command(name = "BanByIp", about = "Ban an exact IP address")]
pub struct BanByIp {
    pub(crate) ip: IpAddr,
    pub(crate) duration: BanDuration,
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    pub(crate) reason: Vec<String>,
}

#[derive(Parser)]
#[command(name = "UnbanByIp", about = "Remove a ban on an exact IP address")]
pub struct UnbanByIp {
    pub(crate) ip: IpAddr,
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    pub(crate) reason: Vec<String>,
}

#[derive(Parser)]
#[command(name = "banhistory", about = "Show moderation history for a name, PlayFab ID, or IP")]
pub struct BanHistory {
    #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
    pub(crate) query: Vec<String>,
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
    pub fn name(token: &str) -> Option<&'static str> {
        ["BanById", "BanByName", "UnbanById"]
            .into_iter()
            .find(|name| name.eq_ignore_ascii_case(token))
    }

    #[cfg(any(feature = "server_registration", test))]
    pub(crate) fn parse_rpc_args(line: &str, name: &str) -> Result<Self, String> {
        let invalid = "Invalid moderation command arguments";
        let mut args = shlex::split(line).ok_or("Invalid quoting")?.into_iter();
        let target = args.next().ok_or(invalid)?;
        if name == "UnbanById" {
            return Ok(Self::UnbanById {
                key: BanKey::playfab(&target)?,
                reason: args.collect(),
            });
        }
        let duration = args.next().ok_or(invalid)?.parse().map_err(|_| invalid)?;
        let reason = args.collect();
        match name {
            "BanById" => Ok(Self::BanById {
                id: crate::unchained::tools::playfab_id::normalize(&target)?,
                duration,
                reason,
            }),
            "BanByName" => Ok(Self::BanByName {
                name: target,
                duration,
                reason,
            }),
            _ => Err(invalid.into()),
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
            Self::BanById {
                id,
                duration,
                reason: words,
            } => {
                let reason = reason(&words)?;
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
            Self::BanByName {
                name,
                duration,
                reason: words,
            } => {
                let reason = reason(&words)?;
                let (offender, player) = unique_player(connected_players, |identity| {
                    identity
                        .name
                        .as_deref()
                        .is_some_and(|candidate| candidate.eq_ignore_ascii_case(&name))
                })?
                .ok_or("No connected player matched that name")?;
                (offender, Some(player), duration, reason)
            }
            Self::UnbanById { key, reason: words } => {
                store.unban_key(key, moderator, reason(&words)?)?;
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
        store.ban(Ban {
            ban_type: BanType::Account,
            offender,
            banned_by: moderator,
            reason,
            expiration: None,
            time_of_ban: Utc::now(),
            ban_duration: duration.stored(),
            forced_expiration: None,
        })?;
        Ok(kick)
    }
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

impl BanByIp {
    pub fn execute(self, store: &BanStore, moderator: Identity) -> Result<(), String> {
        store.ban(Ban {
            ban_type: BanType::Ip,
            offender: Identity {
                ip_address: Some(self.ip),
                ..Identity::default()
            },
            banned_by: moderator,
            reason: reason(&self.reason)?,
            expiration: None,
            time_of_ban: Utc::now(),
            ban_duration: self.duration.stored(),
            forced_expiration: None,
        })
    }
}

impl UnbanByIp {
    pub fn execute(self, store: &BanStore, moderator: Identity) -> Result<(), String> {
        store.unban_key(BanKey::ip(self.ip), moderator, reason(&self.reason)?)
    }
}

#[cfg(any(feature = "cli_commands", test))]
impl BanHistory {
    fn query(self) -> Result<String, String> {
        let query = self.query.join(" ");
        if query.trim().is_empty() || query.len() > 512 {
            return Err("Expected a nonempty query of at most 512 UTF-8 bytes".into());
        }
        Ok(query)
    }
}

#[derive(Parser)]
pub(crate) enum HostModeration {
    #[command(name = "banbyip")]
    Ban(BanByIp),
    #[command(name = "unbanbyip")]
    Unban(UnbanByIp),
    #[command(name = "banhistory")]
    History(BanHistory),
    #[command(name = "bandetails")]
    Details(BanHistory),
    #[command(name = "banlist")]
    List,
}

impl HostModeration {
    pub(crate) fn recognizes(name: &str) -> bool {
        use clap::CommandFactory;
        Self::command().find_subcommand(name).is_some()
    }

    #[cfg(feature = "cli_commands")]
    pub(crate) fn run(args: Vec<String>) -> Result<String, String> {
        let command = Self::try_parse_from(std::iter::once("admin".into()).chain(args)).map_err(|e| e.to_string())?;
        use crate::unchained::features::administration::{bans::with_store, details, history, summary};
        match command {
            Self::History(cmd) => {
                let query = cmd.query()?;
                let report = with_store(|store| store.report(Some(&query)))?;
                return Ok(history(&report));
            }
            Self::Details(cmd) => {
                let query = cmd.query()?;
                let report = with_store(|store| store.report(Some(&query)))?;
                return Ok(details(&report, Utc::now()));
            }
            Self::List => {
                let report = with_store(|store| store.report(None))?;
                return Ok(summary(&report, Utc::now()));
            }
            Self::Ban(cmd) => with_store(|store| cmd.execute(store, Identity::console()))?,
            Self::Unban(cmd) => with_store(|store| cmd.execute(store, Identity::console()))?,
        }
        Ok("Ban-list change queued; check the host log for write errors.".into())
    }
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

    fn parse<T: Parser>(line: &str) -> T {
        T::try_parse_from(shlex::split(line).expect("valid quoting")).unwrap()
    }

    fn parse_account(name: &str, line: &str) -> AccountBanCommand {
        AccountBanCommand::parse_rpc_args(line, AccountBanCommand::name(name).unwrap()).unwrap()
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
    fn recognizes_account_command(token: &str, expected: Option<&str>) {
        assert_eq!(AccountBanCommand::name(token), expected);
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
    fn rejects_invalid_account_arguments(name: &str, line: &str, error: &str) {
        assert_eq!(AccountBanCommand::parse_rpc_args(line, name).err().as_deref(), Some(error));
    }

    #[test_case("BanById", r#"ABC 24 "--" "Rule  #3""#; "id")]
    #[test_case("BanByName", r#""Player One" 24 -- "Rule  #3""#; "name")]
    #[test_case("UnbanById", r#"ABC -- "Rule  #3""#; "unban")]
    fn preserves_literal_account_reason(name: &str, line: &str) {
        let words = match AccountBanCommand::parse_rpc_args(line, name).unwrap() {
            AccountBanCommand::BanById { reason, .. }
            | AccountBanCommand::BanByName { reason, .. }
            | AccountBanCommand::UnbanById { reason, .. } => reason,
        };
        assert_eq!(reason(&words).unwrap().as_deref(), Some("-- Rule  #3"));
    }

    #[test_case(r#""-Player One" 12 --rule one"#, "-Player One", &["--rule", "one"]; "hyphenated name")]
    #[test_case(r#""--" 12 permanent --rule one"#, "--", &["permanent", "--rule", "one"]; "literal terminator")]
    fn parses_quoted_player_name(line: &str, target: &str, words: &[&str]) {
        let command = AccountBanCommand::parse_rpc_args(line, "BanByName").unwrap();
        let AccountBanCommand::BanByName { name, duration, reason } = command else {
            panic!("expected BanByName");
        };
        assert_eq!(name, target);
        assert_eq!(duration.stored().as_deref(), Some("12 hours"));
        assert_eq!(reason, words);
    }

    #[test_case("192.0.2.1"; "IPv4")]
    #[test_case("2001:db8::1"; "IPv6")]
    #[test_case("::ffff:192.0.2.1"; "mapped IPv4")]
    fn accepts_exact_ip(ip: &str) {
        let ban = BanByIp::try_parse_from(["BanByIp", ip, "12", "--rule", "one"]).unwrap();
        let unban = UnbanByIp::try_parse_from(["UnbanByIp", ip]).unwrap();
        assert_eq!(ban.ip.to_string(), ip);
        assert_eq!(unban.ip, ban.ip);
        assert_eq!(ban.reason, ["--rule", "one"]);
    }

    #[test_case("example.test"; "hostname")]
    #[test_case("192.0.2.0/24"; "subnet")]
    #[test_case("192.0.2.1:7777"; "IPv4 with port")]
    #[test_case("[2001:db8::1]:7777"; "IPv6 with port")]
    fn rejects_non_address_ip_targets(ip: &str) {
        assert!(BanByIp::try_parse_from(["BanByIp", ip, "permanent"]).is_err());
        assert!(UnbanByIp::try_parse_from(["UnbanByIp", ip]).is_err());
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

    #[test_case("banhistory \"Player One\"", &["Player One"]; "quoted name")]
    #[test_case("banhistory Player One", &["Player", "One"]; "unquoted name")]
    #[test_case("banhistory ::ffff:192.0.2.1", &["::ffff:192.0.2.1"]; "IP")]
    fn parses_history_query(line: &str, expected: &[&str]) {
        assert_eq!(parse::<BanHistory>(line).query, expected);
    }

    #[test]
    fn history_requires_a_query() {
        assert!(BanHistory::try_parse_from(["banhistory"]).is_err());
    }

    #[test_case(""; "empty")]
    #[test_case(" \t "; "whitespace")]
    #[test_case(&"é".repeat(257); "over byte limit")]
    fn rejects_invalid_history_query(query: &str) {
        let command = BanHistory::try_parse_from(["banhistory", query]).unwrap();
        assert_eq!(
            command.query().unwrap_err(),
            "Expected a nonempty query of at most 512 UTF-8 bytes"
        );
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
            parse::<BanByIp>("BanByIp ::ffff:192.0.2.1 12 Rule violation")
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
            parse::<BanByIp>("BanByIp 192.0.2.1 permanent")
                .execute(&store, Identity::console())
                .unwrap();
            parse::<UnbanByIp>("UnbanByIp ::ffff:192.0.2.1 Appeal accepted")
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
