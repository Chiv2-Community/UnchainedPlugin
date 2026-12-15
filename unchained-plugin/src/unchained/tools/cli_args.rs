use std::collections::{HashMap, HashSet};
use std::num::NonZeroU64;
use clap::{parser::ValueSource, CommandFactory, FromArgMatches, Parser};

pub type IniMap = HashMap<String, HashMap<String, HashMap<String, String>>>;

fn parse_discord_role(value: &str) -> Result<(NonZeroU64, String), &'static str> {
    let (id, role) = value.split_once(':').ok_or("expected DISCORD_ROLE_ID:GAME_ROLE")?;
    let id = id.parse().map_err(|_| "expected a nonzero Discord role ID")?;
    if role.trim().is_empty() || role.contains('\0') {
        return Err("expected a nonempty game role without NUL characters");
    }
    Ok((id, role.to_owned()))
}

#[derive(Parser)]
#[command(name = "Chivalry 2 Unchained", author = "Unchained Team", version, about, long_about = None)]
pub struct CLIArgs {
    #[arg(long, value_delimiter = ',')]
    pub server_mods: Option<Vec<String>>,

    #[arg(skip)]
    pub ini_overrides: IniMap,

    #[arg(long = "unchained")]
    pub is_unchained: bool,

    #[arg(long = "rcon")]
    pub rcon_port: Option<u16>,

    #[arg(long = "desync-patch")]
    pub apply_desync_patch: bool,

    #[cfg(feature="move-autonomous-desync")]
    #[arg(long)]
    pub tick_actor_patch: bool,

    #[arg(long = "nullrhi")]
    pub is_headless: bool,

    #[arg(long = "next-map-name")]
    pub next_map: Option<String>,

    #[arg(long)]
    pub launched_profile: Option<String>,

    #[arg(long)]
    pub unchained_profile_location: Option<String>,

    #[arg(long)]
    pub playable_listen: bool,

    /// Register the server with the server browser backend (servers only).
    #[arg(long)]
    pub register: bool,
    /// Disable signed admission and authoritative PlayFab identity validation.
    #[arg(long)]
    pub no_validate_players: bool,

    #[arg(long = "use-backend-banlist", hide = true)]
    pub legacy_backend_banlist: bool,
    /// Override the shared host-local ban-list file path.
    #[arg(long)]
    pub ban_list_file: Option<std::path::PathBuf>,
    /// Seconds between fallback checks for missed ban-list changes.
    #[arg(long, default_value = "300")]
    pub ban_list_check_interval_secs: std::num::NonZeroU32,

    #[arg(long, default_value = "https://servers.polehammer.net")]
    pub server_browser_backend: String,

    // Keep localhost as the default so local test servers remain visible in
    // normal IPv4 launches; IPv6 auto mode does not publish this default
    // unless --local-ip was explicitly supplied.
    #[arg(long, default_value = "127.0.0.1")]
    pub local_ip: String,

    #[arg(skip)]
    pub local_ip_explicit: bool,

    /// Bind server-browser HTTP registration traffic to the IPv6 address in
    /// `--local-ip`. This is opt-in so existing IPv4 deployments keep their
    /// normal source-address selection.
    #[arg(long = "use-ipv6")]
    pub use_ipv6: bool,

    #[arg(long)]
    pub server_password: Option<String>,

    #[arg(long)]
    pub platform: Option<String>,

    #[arg(long = "saveddirsuffix")]
    pub saved_dir_suffix: Option<String>,

    /// Use this logging configuration instead of CWD log4rs.yaml or the embedded default.
    #[arg(long = "log4rs-yaml")]
    pub log4rs_yaml: Option<String>,

    /// Reuse inherited stdout/stderr or attach to the parent console; console spawning is independent.
    #[arg(long)]
    pub attach_stdio: bool,

    /// Emit ANSI colors for styled console logs when stdout is redirected.
    #[arg(long)]
    pub force_colored_stdout: bool,

    /// Never create a console window; do not attach to the parent console.
    #[arg(long)]
    pub no_spawn_console: bool,

    #[arg(long = "GameServerPingPort", default_value = "3075")]
    pub game_server_ping_port: u16,

    #[arg(long = "GameServerQueryPort", default_value = "7071")]
    pub game_server_query_port: u16,

    #[arg(long = "Port", default_value = "7777")]
    pub game_port: u16,

    /// Number of mod package files handed to the Asset Registry per engine
    /// call during the startup registration (default 128).
    #[arg(long, default_value_t = 128)]
    pub mod_map_batch: usize,

    /// Test only the cooked ModAssetRegistry.bin merge path at startup. This
    /// disables legacy map/marker header discovery and registration.
    #[arg(long)]
    pub mod_asset_registry_only: bool,

    #[arg(long)]
    pub discord_admin_channel_id: Option<u64>,

    #[arg(long)]
    pub discord_general_channel_id: Option<u64>,

    #[arg(long)]
    pub discord_dashboard_channel_id: Option<u64>,

    #[arg(long)]
    pub discord_event_log_channel_id: Option<u64>,

    /// Discord role to mention for admin alerts. Grants no command access.
    #[arg(long)]
    pub discord_moderator_mention_role_id: Option<u64>,

    /// Grant a game role to members of a Discord role. Repeat for each mapping.
    #[arg(long, value_name = "DISCORD_ROLE_ID:GAME_ROLE", value_parser = parse_discord_role)]
    pub discord_role_map: Vec<(NonZeroU64, String)>,

    #[arg(long)]
    pub discord_bot_token: Option<String>,

    #[arg(long, action = clap::ArgAction::Set,
          num_args = 0..=1, default_value = "true", default_missing_value = "true")]
    pub discord_mention_admins: bool,

    #[arg(long)]
    pub motd: Option<String>,

    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    pub extra_args: Vec<String>,
}

// Keep redaction on the type so every Debug caller gets the same protection.
impl std::fmt::Debug for CLIArgs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // No `..`: new fields must receive an explicit logging decision.
        let Self {
            server_mods, ini_overrides, is_unchained, rcon_port, apply_desync_patch,
            #[cfg(feature = "move-autonomous-desync")]
            tick_actor_patch,
            legacy_backend_banlist, ban_list_file, ban_list_check_interval_secs, is_headless, next_map, launched_profile,
            unchained_profile_location, playable_listen, register, no_validate_players, server_browser_backend: _,
            local_ip, server_password, platform, saved_dir_suffix, log4rs_yaml, attach_stdio, force_colored_stdout, no_spawn_console,
            game_server_ping_port, game_server_query_port, game_port, mod_map_batch, mod_asset_registry_only,
            discord_admin_channel_id, discord_general_channel_id, discord_dashboard_channel_id,
            discord_event_log_channel_id, discord_moderator_mention_role_id, discord_role_map, discord_bot_token,
            discord_mention_admins, motd, extra_args, local_ip_explicit, use_ipv6,
        } = self;
        let mut debug = f.debug_struct("CLIArgs");
        debug
            .field("legacy_backend_banlist", legacy_backend_banlist)
            .field("ban_list_file", ban_list_file)
            .field("ban_list_check_interval_secs", ban_list_check_interval_secs)
            .field("server_mods", server_mods)
            .field("ini_overrides", &format_args!("[REDACTED; {} files]", ini_overrides.len()))
            .field("is_unchained", is_unchained)
            .field("rcon_port", rcon_port)
            .field("apply_desync_patch", apply_desync_patch);
        #[cfg(feature = "move-autonomous-desync")]
        debug.field("tick_actor_patch", tick_actor_patch);
        debug
            .field("is_headless", is_headless)
            .field("next_map", next_map)
            .field("launched_profile", launched_profile)
            .field("unchained_profile_location", unchained_profile_location)
            .field("playable_listen", playable_listen)
            .field("register", register)
            .field("no_validate_players", no_validate_players)
            // URLs may contain credentials in userinfo, query strings or paths.
            .field("server_browser_backend", &"[REDACTED]")
            .field("local_ip", local_ip)
            .field("local_ip_explicit", local_ip_explicit)
            .field("use_ipv6", use_ipv6)
            .field("server_password", &server_password.as_ref().map(|_| "[REDACTED]"))
            .field("platform", platform)
            .field("saved_dir_suffix", saved_dir_suffix)
            .field("log4rs_yaml", log4rs_yaml)
            .field("attach_stdio", attach_stdio)
            .field("force_colored_stdout", force_colored_stdout)
            .field("no_spawn_console", no_spawn_console)
            .field("game_server_ping_port", game_server_ping_port)
            .field("game_server_query_port", game_server_query_port)
            .field("game_port", game_port)
            .field("mod_map_batch", mod_map_batch)
            .field("mod_asset_registry_only", mod_asset_registry_only)
            .field("discord_admin_channel_id", discord_admin_channel_id)
            .field("discord_general_channel_id", discord_general_channel_id)
            .field("discord_dashboard_channel_id", discord_dashboard_channel_id)
            .field("discord_event_log_channel_id", discord_event_log_channel_id)
            .field("discord_moderator_mention_role_id", discord_moderator_mention_role_id)
            .field("discord_role_map", discord_role_map)
            .field("discord_bot_token", &discord_bot_token.as_ref().map(|_| "[REDACTED]"))
            .field("discord_mention_admins", discord_mention_admins)
            .field("motd", motd)
            .field("extra_args", &format_args!("[REDACTED; {} arguments]", extra_args.len()))
            .finish()
    }
}

impl CLIArgs {
    fn process_ini_map(raw_args: &[String]) -> IniMap {
        let mut map: IniMap = HashMap::new();
        for arg in raw_args.iter().filter_map(|arg| arg.strip_prefix("-ini:")) {
            let Some((file, rest)) = arg.split_once(':') else { continue };
            let Some((section, pair)) = rest.split_once(':') else { continue };
            let Some((key, value)) = pair.split_once('=') else { continue };
            map.entry(file.into()).or_default().entry(section.into()).or_default()
                .insert(key.into(), value.into());
        }
        map
    }

    pub fn discord_enabled(&self) -> bool {
        self.is_server() && self.discord_bot_token.is_some()
    }

    pub fn is_server(&self) -> bool {
        self.rcon_port.is_some()
    }

    pub fn should_broadcast_motd(&self) -> bool {
        self.is_server() && self.motd.as_deref().is_some_and(|message| !message.trim().is_empty())
    }

    pub fn find_ini_value(&self, paths: &[(&str, &str, &str)]) -> Option<&str> {
        paths.iter().find_map(|(file, section, key)| {
            self.ini_overrides.get(*file)?.get(*section)?.get(*key).map(String::as_str)
        })
    }
}

pub fn load_cli() -> Result<CLIArgs, clap::error::Error> {
    parse_game_args(std::env::args())
}

// Accept UE's -rcon 9001, Port=7777 and -saveddirsuffix=test alongside --long flags.
fn parse_game_args(args: impl IntoIterator<Item = String>) -> Result<CLIArgs, clap::Error> {
    let command = CLIArgs::command();
    let known: HashSet<_> = command.get_arguments().filter_map(|arg| arg.get_long()).collect();
    let mut args = args.into_iter().peekable();
    let mut result = vec![args.next().unwrap_or_else(|| "app".into())];
    let mut ini_args = vec![];
    while let Some(arg) = args.next() {
        if arg.starts_with("-ini:") {
            ini_args.push(arg);
            continue;
        }
        let (name, value) = match arg.split_once('=') {
            Some((key, value)) => (key.trim_start_matches('-'), Some(value)),
            None if arg.starts_with('-') => (arg.strip_prefix("--").unwrap_or(&arg[1..]), None),
            None => continue,
        };
        if !known.contains(name) { continue; }
        result.push(format!("--{name}"));
        if let Some(value) = value {
            result.push(value.into());
        } else {
            while let Some(value) = args.next_if(|v| !v.starts_with('-') && !v.contains('=')) {
                result.push(value);
            }
        }
    }
    // Keep INI overrides last so they cannot consume subsequent plugin options.
    result.extend(ini_args);
    let mut matches = command.try_get_matches_from(result)?;
    let explicit = matches.value_source("local_ip") == Some(ValueSource::CommandLine);
    let mut cli = CLIArgs::from_arg_matches_mut(&mut matches)?;
    cli.local_ip_explicit = explicit;
    cli.ini_overrides = CLIArgs::process_ini_map(&cli.extra_args);
    Ok(cli)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discord_role_map_accepts_repeated_mappings_and_rejects_invalid_entries() {
        let raw = ["app", "-discord-role-map=7:referee", "--discord-role-map", "7:scorekeeper"];
        let cli = parse_game_args(raw.map(String::from)).unwrap();
        let id = NonZeroU64::new(7).unwrap();
        assert_eq!(cli.discord_role_map, [(id, "referee".into()), (id, "scorekeeper".into())]);
        for invalid in ["7", "0:admin", "name:admin", "7:", "7:  "] {
            assert!(CLIArgs::try_parse_from(["app", "--discord-role-map", invalid]).is_err());
        }
    }

    #[test]
    fn accepts_retired_launcher_banlist_flag() {
        let args = parse_game_args(
            ["app", "-rcon", "9001", "--use-backend-banlist", "--register"].map(String::from),
        ).unwrap();
        assert!(args.legacy_backend_banlist);
        assert!(args.register);
        assert!(!args.no_validate_players);
    }

    #[test]
    fn player_validation_defaults_on_with_a_single_opt_out() {
        assert!(!CLIArgs::try_parse_from(["app"]).unwrap().no_validate_players);
        let args = CLIArgs::try_parse_from([
            "app", "--no-validate-players",
            "--server-browser-backend", "http://127.0.0.1:12345",
        ]).unwrap();
        assert!(args.no_validate_players);
        assert_eq!(args.server_browser_backend, "http://127.0.0.1:12345");
    }

    #[test_case::test_case(false, None, false; "client_without_motd")]
    #[test_case::test_case(false, Some("Welcome"), false; "client_with_motd")]
    #[test_case::test_case(true, None, false; "server_without_motd")]
    #[test_case::test_case(true, Some(""), false; "server_with_empty_motd")]
    #[test_case::test_case(true, Some(" \t\n"), false; "server_with_blank_motd")]
    #[test_case::test_case(true, Some("Welcome"), true; "server_with_motd")]
    fn motd_requires_a_server_and_message(is_server: bool, motd: Option<&str>, expected: bool) {
        let mut args = CLIArgs::try_parse_from(["app"]).unwrap();
        args.rcon_port = is_server.then_some(9001);
        args.motd = motd.map(str::to_owned);
        assert_eq!(args.should_broadcast_motd(), expected);
    }

    #[test]
    fn attach_stdio_is_opt_in_and_survives_game_argument_normalization() {
        assert!(!CLIArgs::try_parse_from(["app"]).unwrap().attach_stdio);
        for flag in ["--attach-stdio", "-attach-stdio"] {
            let raw = ["app", "TBL", flag, "--rcon", "9001", "-nullrhi"];
            let cli = parse_game_args(raw.map(String::from)).unwrap();
            assert!(cli.attach_stdio);
            assert!(!cli.no_spawn_console);
            assert_eq!(cli.rcon_port, Some(9001));
            assert!(cli.is_headless);
            assert!(format!("{cli:?}").contains("attach_stdio: true"));
        }
        assert!(CLIArgs::command().render_long_help().to_string().contains("--attach-stdio"));
    }

    #[test]
    fn no_spawn_console_is_independent_of_attachment_and_normalizes_game_flags() {
        assert!(!CLIArgs::try_parse_from(["app"]).unwrap().no_spawn_console);
        for flag in ["--no-spawn-console", "-no-spawn-console"] {
            let raw = ["app", "TBL", flag, "--rcon", "9001", "-nullrhi"];
            let cli = parse_game_args(raw.map(String::from)).unwrap();
            assert!(cli.no_spawn_console);
            assert!(!cli.attach_stdio);
            assert_eq!(cli.rcon_port, Some(9001));
            assert!(cli.is_headless);
            assert!(format!("{cli:?}").contains("no_spawn_console: true"));
        }
        let combined = CLIArgs::try_parse_from(["app", "--no-spawn-console", "--attach-stdio"]).unwrap();
        assert!(combined.no_spawn_console && combined.attach_stdio);
        assert!(CLIArgs::command().render_long_help().to_string().contains("--no-spawn-console"));
    }

    #[test_case::test_case(vec!["app"], "https://servers.polehammer.net"; "backend_url_default")]
    #[test_case::test_case(vec!["app", "--server-browser-backend", "http://localhost:8080/browser/"], "http://localhost:8080/browser/"; "backend_url_override")]
    fn backend_url_configuration(args: Vec<&str>, expected: &str) {
        let cli = CLIArgs::try_parse_from(args).unwrap();
        assert_eq!(cli.server_browser_backend, expected);
    }

    #[test_case::test_case(vec!["app"], [7777, 3075, 7071]; "port_defaults")]
    #[test_case::test_case(vec!["app", "--Port", "9000", "--GameServerPingPort", "3000", "--GameServerQueryPort", "7000"], [9000, 3000, 7000]; "port_overrides")]
    #[test_case::test_case(vec!["app", "--Port", "0", "--GameServerPingPort", "0", "--GameServerQueryPort", "0"], [0, 0, 0]; "explicit_zero_ports")]
    fn port_configuration(args: Vec<&str>, expected: [u16; 3]) {
        let cli = CLIArgs::try_parse_from(args).unwrap();
        assert_eq!(
            [cli.game_port, cli.game_server_ping_port, cli.game_server_query_port],
            expected,
        );
    }

    #[test]
    fn debug_redacts_credentials_and_opaque_fields_without_changing_values() {
        let mut cli = CLIArgs::try_parse_from([
            "app", "--server-password", "PASSWORD_SENTINEL", "--discord-bot-token",
            "TOKEN_SENTINEL", "--Port", "8123", "--launched-profile", "test-profile",
            "--server-browser-backend", "https://user:BACKEND_SENTINEL@example.test/private",
            "--", "-ini:FILE_SENTINEL:SECTION_SENTINEL:KEY_SENTINEL=INI_SENTINEL",
            "-AUTH_PASSWORD=PASSTHROUGH_SENTINEL",
        ]).unwrap();
        cli.ini_overrides = CLIArgs::process_ini_map(&cli.extra_args);
        for rendered in [format!("{cli:?}"), format!("{cli:#?}")] {
            for secret in ["PASSWORD_SENTINEL", "TOKEN_SENTINEL", "BACKEND_SENTINEL",
                "FILE_SENTINEL", "SECTION_SENTINEL", "KEY_SENTINEL", "INI_SENTINEL",
                "PASSTHROUGH_SENTINEL", "AUTH_PASSWORD"] {
                assert!(!rendered.contains(secret), "Debug exposed {secret}");
            }
            assert!(rendered.contains("8123"));
            assert!(rendered.contains("test-profile"));
            assert!(rendered.contains("[REDACTED; 1 files]"));
            assert!(rendered.contains("[REDACTED; 2 arguments]"));
        }
        let rendered = format!("{cli:?}");
        for field in ["server_password", "discord_bot_token"] {
            assert!(rendered.contains(&format!("{field}: Some(\"[REDACTED]\")")));
        }
        assert!(rendered.contains("server_browser_backend: \"[REDACTED]\""));
        assert_eq!(cli.server_password.as_deref(), Some("PASSWORD_SENTINEL"));
        assert_eq!(cli.discord_bot_token.as_deref(), Some("TOKEN_SENTINEL"));
        assert_eq!(cli.server_browser_backend, "https://user:BACKEND_SENTINEL@example.test/private");
        assert_eq!(cli.find_ini_value(&[("FILE_SENTINEL", "SECTION_SENTINEL", "KEY_SENTINEL")]), Some("INI_SENTINEL"));
        assert_eq!(cli.extra_args, [
            "-ini:FILE_SENTINEL:SECTION_SENTINEL:KEY_SENTINEL=INI_SENTINEL",
            "-AUTH_PASSWORD=PASSTHROUGH_SENTINEL",
        ]);
        assert_eq!(cli.game_port, 8123);
        assert_eq!(cli.launched_profile.as_deref(), Some("test-profile"));
    }

    #[test]
    fn debug_distinguishes_missing_and_empty_credentials() {
        let mut cli = CLIArgs::try_parse_from(["app"]).unwrap();
        let rendered = format!("{cli:?}");
        assert!(rendered.contains("server_password: None"));
        assert!(rendered.contains("discord_bot_token: None"));
        cli.server_password = Some(String::new());
        cli.discord_bot_token = Some(String::new());
        let rendered = format!("{cli:?}");
        assert!(rendered.contains("server_password: Some(\"[REDACTED]\")"));
        assert!(rendered.contains("discord_bot_token: Some(\"[REDACTED]\")"));
        assert_eq!(cli.server_password.as_deref(), Some(""));
        assert_eq!(cli.discord_bot_token.as_deref(), Some(""));
    }

    #[test]
    fn test_parse_invalid_int() {
        let args = vec!["app".to_string(), "--rcon".to_string(), "not_an_int".to_string()];
        let result = CLIArgs::try_parse_from(args);
        assert!(result.is_err(), "Should fail to parse invalid integer");
    }

    #[test]
    fn test_parse_valid_args() {
        let args = vec!["app".to_string(), "--rcon".to_string(), "9001".to_string()];
        let result = CLIArgs::try_parse_from(args);
        assert!(result.is_ok(), "Should parse valid arguments");
        assert_eq!(result.unwrap().rcon_port, Some(9001));
    }

    #[test]
    fn discord_mention_value_does_not_swallow_later_flags() {
        for mention in ["false", "true"] {
            let args = ["app", "--discord-mention-admins", mention, "--desync-patch", "-nullrhi"];
            let parsed = parse_game_args(args.map(String::from)).unwrap();
            assert_eq!(parsed.discord_mention_admins, mention == "true");
            assert!(parsed.apply_desync_patch);
            assert!(parsed.is_headless);
        }
        let parsed = CLIArgs::try_parse_from(["app", "--discord-mention-admins", "--desync-patch"]).unwrap();
        assert!(parsed.discord_mention_admins);
        assert!(parsed.apply_desync_patch);
    }

    #[test]
    fn test_normalize_ue_style_args() {
        let ini = "-ini:Game:/Script/Engine.GameSession:MaxPlayers=64";
        let cli = parse_game_args([
            "app", "-rcon", "9001", "Port=8123", "-nullrhi", ini, "UnknownArg=Value", "-UnknownFlag",
        ].map(String::from)).unwrap();
        assert_eq!(cli.rcon_port, Some(9001));
        assert_eq!(cli.game_port, 8123);
        assert!(cli.is_headless);
        assert_eq!(cli.extra_args, [ini]);
        assert_eq!(cli.find_ini_value(&[("Game", "/Script/Engine.GameSession", "MaxPlayers")]), Some("64"));
    }

    #[test]
    fn explicit_local_ip_is_distinct_from_the_same_default() {
        for args in [vec!["app"], vec!["app", "--local-ip", "127.0.0.1"], vec!["app", "-local-ip=127.0.0.1"]] {
            let explicit = args.len() > 1;
            let cli = parse_game_args(args.into_iter().map(String::from)).unwrap();
            assert_eq!(cli.local_ip, "127.0.0.1");
            assert_eq!(cli.local_ip_explicit, explicit);
        }
    }

    #[test]
    fn test_process_ini_map() {
        let extra_args = vec![
            "-ini:Game:/Script/Engine.GameSession:MaxPlayers=64".to_string(),
            "-ini:Game:/Script/Engine.GameSession:ServerName=MyServer".to_string(),
            "-ini:Engine:[Core.Log]:LogHttp=VeryVerbose".to_string(),
            "not-an-ini".to_string(),
        ];
        let ini_map = CLIArgs::process_ini_map(&extra_args);

        assert_eq!(
            ini_map.get("Game").unwrap().get("/Script/Engine.GameSession").unwrap().get("MaxPlayers").unwrap(),
            "64"
        );
        assert_eq!(
            ini_map.get("Game").unwrap().get("/Script/Engine.GameSession").unwrap().get("ServerName").unwrap(),
            "MyServer"
        );
        assert_eq!(
            ini_map.get("Engine").unwrap().get("[Core.Log]").unwrap().get("LogHttp").unwrap(),
            "VeryVerbose"
        );
    }

    #[test]
    fn test_find_ini_value() {
        let cli = parse_game_args(["app", "-ini:Engine:[Core.Log]:LogHttp=VeryVerbose"].map(String::from)).unwrap();

        let paths = [
            ("Engine", "[Core.Log]", "LogHttp"),
            ("Game", "/Script/Engine.GameSession", "MaxPlayers"),
        ];

        assert_eq!(cli.find_ini_value(&paths), Some("VeryVerbose"));
        
        let paths_missing = [
            ("Missing", "Section", "Key"),
        ];
        assert_eq!(cli.find_ini_value(&paths_missing), None);
    }

    #[test]
    fn test_is_server() {
        let mut cli = CLIArgs::try_parse_from(["app"]).unwrap();

        assert!(!cli.is_server());
        cli.rcon_port = Some(9001);
        assert!(cli.is_server());
    }

    #[test]
    fn test_normalize_mixed_order() {
        let cli = parse_game_args([
            "app", "-ini:G:S:K=V", "--rcon", "9001", "-unchained", "-ini:G:S:K=V:2=3",
        ].map(String::from)).unwrap();
        assert_eq!(cli.rcon_port, Some(9001));
        assert!(cli.is_unchained);
        assert_eq!(cli.extra_args, ["-ini:G:S:K=V", "-ini:G:S:K=V:2=3"]);
        assert_eq!(cli.find_ini_value(&[("G", "S", "K")]), Some("V:2=3"));
    }

    #[test_case::test_case(vec!["app", "-saveddirsuffix=test"]; "equals")]
    #[test_case::test_case(vec!["app", "-saveddirsuffix", "test"]; "separate")]
    fn test_saved_dir_suffix(args: Vec<&str>) {
        let cli = parse_game_args(args.into_iter().map(String::from)).unwrap();
        assert_eq!(cli.saved_dir_suffix.as_deref(), Some("test"));
    }

    #[test]
    fn mod_asset_registry_only_is_opt_in() {
        assert!(!CLIArgs::try_parse_from(["app"]).unwrap().mod_asset_registry_only);
        assert!(CLIArgs::try_parse_from(["app", "--mod-asset-registry-only"])
            .unwrap()
            .mod_asset_registry_only);
    }

    #[test]
    fn test_extra_args_handling() {
        let cli = parse_game_args(["app", "--rcon", "9001", "SomethingElse", "-UnknownFlag"].map(String::from)).unwrap();
        assert_eq!(cli.rcon_port, Some(9001));
        assert_eq!(cli.extra_args, ["SomethingElse"]);
    }
}
