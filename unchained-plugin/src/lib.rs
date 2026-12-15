#![cfg_attr(feature = "server_registration", feature(ip))]
#![feature(arbitrary_self_types_pointers)]

#[macro_use]
extern crate unchained_log4rs;
pub mod unchained;
use unchained_sdk::{PlatformType, PLATFORM};
use unchained::{features, resolver_cache::{self, BuildInfo}, tools};
#[cfg(windows)]
use unchained::seh;

use std::env;
use std::sync::atomic::{AtomicU8, Ordering};
use tokio::sync::Notify;
#[cfg(feature="server_registration")]
use crate::unchained::features::server_browser::registration::Registration;
use crate::unchained::tools::hook_globals::{cli_args, globals, init_globals, CLI_ARGS};
use serenity::all::ChannelId;



use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::SystemServices::{DLL_PROCESS_ATTACH, DLL_PROCESS_DETACH};
use windows::Win32::System::Threading::{CreateThread, THREAD_CREATION_FLAGS};

use crate::unchained::features::tokio_runtime::TOKIO_RUNTIME;
use crate::unchained::features::discord::DiscordConfig;

#[no_mangle]
#[allow(non_snake_case)]
pub unsafe extern "system" fn DllMain(
    _h_module: HMODULE,
    ul_reason_for_call: u32,
    _lp_reserved: *mut std::ffi::c_void,
) -> i32 {
    match ul_reason_for_call {
        DLL_PROCESS_ATTACH => {
            // preinit needs to happen very early, before the new thread starts
            let info = Box::into_raw(Box::new(preinit_rustlib()));

            // We can't do much in DllMain due to loader lock, so we spawn a thread
            match CreateThread(
                None,
                0,
                Some(main_thread_adapter),
                Some(info.cast()),
                THREAD_CREATION_FLAGS(0),
                None,
            ) {
                Ok(handle) => { let _ = windows::Win32::Foundation::CloseHandle(handle); }
                Err(error) => {
                    drop(Box::from_raw(info));
                    serror!("Failed to start plugin worker: {error}");
                    return 0;
                }
            }
        }
        DLL_PROCESS_DETACH => {
            // Cleanup if needed
        }
        _ => (),
    }
    1
}

async fn initialize_services() {
    let args = cli_args();
    let startup = RuntimeStartup::global();
    loop {
        match startup.status() {
            StartupStatus::Failed => return,
            StartupStatus::Ready if !args.is_server() || globals().world().is_some() => break,
            _ => startup.changed.notified().await,
        }
    }
    if !args.is_server() {
        features::events::initialize_console_commands().await;
        return;
    }

    #[cfg(all(feature="server_registration", not(feature="mod_management")))]
    start_server_registration(Vec::new(), Vec::new());

    features::events::initialize_subscribers().await;
    if let Some(bot_token) = args.discord_bot_token.clone() {
        features::discord::initialize_discord_system(DiscordConfig {
            bot_token,
            dashboard_channel_id: args.discord_dashboard_channel_id.map(ChannelId::new),
            general_chat_channel_id: args.discord_general_channel_id.map(ChannelId::new),
            admin_notification_channel_id: args.discord_admin_channel_id.map(ChannelId::new),
            event_log_channel_id: args.discord_event_log_channel_id.map(ChannelId::new),
            moderator_mention_role_id: args.discord_moderator_mention_role_id,
            role_map: args.discord_role_map.clone(),
            mention_on_admin: args.discord_mention_admins,
        });
        sinfo!("Started Discord initialization");
    }

    #[cfg(feature="mod_management")]
    {
        use crate::unchained::runtime_modifications::unchained_integration::game_thread::run_on_game_thread;
        // Dedicated servers may skip the frontend hook. Register assets before scanning markers.
        run_on_game_thread(features::mod_maps::auto_register_all_assets);
        run_on_game_thread(|| {
            let manager = &globals().mod_manager;
            manager.scan_asset_registry();
            manager.update_save_game();
            #[cfg(feature="server_registration")]
            start_server_registration(manager.available_mods(), manager.get_active_mod_metadata());
        });
    }
}

unsafe extern "system" fn main_thread_adapter(info: *mut std::ffi::c_void) -> u32 {
    let result = std::panic::catch_unwind(|| {
        // CreateThread transfers ownership of the preinit cache to this worker.
        rust_main(*unsafe { Box::from_raw(info.cast::<BuildInfo>()) });
    });
    if let Err(e) = result {
        serror!("Rust main thread panicked: {:?}", e);
    }
    0
}

fn rust_main(input: BuildInfo) {
    match resolver_cache::rescan_if_needed(unchained_sdk::current_platform(), Some(&input)) {
        Ok(info) if info != input => {
            sinfo!("Build info saved. Please restart the application.");
            std::process::exit(-67);
        }
        Err(error) => {
            serror!("Failed to refresh resolver cache: {error}");
            std::process::exit(-67);
        }
        Ok(_) => (),
    }

    init_globals();
    postinit_rustlib();
    sinfo!("Unchained Sleuth initialized.");
}

fn initialize_native_runtime(info: &BuildInfo, platform: PlatformType) {
    if info.needs_scan(platform) {
        sinfo!("Missing signatures; deferring initialization until scan and restart");
        return;
    }
    let callback = unsafe { unchained_sdk::initialize(*unchained::startup::BASE_ADDR, info.offsets(), platform) }
        .unwrap_or_else(|error| {
            serror!("Failed to initialize native runtime: {error}");
            std::process::exit(-67);
        });
    RuntimeStartup::install_callback(callback);
    sinfo!("Applied patches and hooks in preinit");
}

fn preinit_rustlib() -> BuildInfo {
    // Select output before any console allocation, color configuration, or banner.
    let mut args = tools::cli_args::load_cli().expect("Failed to load CLI ARGS");
    if args.force_colored_stdout {
        unchained_log4rs::console::force_colored_stdout();
    }
    if args.attach_stdio {
        unchained_log4rs::console::attach_stdio();
    }
    if !args.no_spawn_console {
        unchained_log4rs::console::spawn_console();
    }

    unchained::logging::init_logging(args.log4rs_yaml.as_deref(), args.saved_dir_suffix.as_deref())
        .expect("Failed to initialize logging");
    sdebug!("CLI args: {:?}", args);
    unchained::banner::print_banner();
    if let Err(error) = args.validate_cli_args() {
        serror!("{error}");
        std::process::exit(-42);
    }
    if CLI_ARGS.set(args).is_err() {
        serror!("CLI args already initialized!");
    }

    let platform = if env::args().any(|arg| arg == "-epicapp=Peppermint") {
        PlatformType::EGS
    } else {
        PlatformType::STEAM
    };
    PLATFORM.set(platform).expect("Platform already set");
    let info = resolver_cache::load_current(platform);
    initialize_native_runtime(&info, platform);
    info
}

impl tools::cli_args::CLIArgs {
    fn validate_cli_args(&mut self) -> Result<(), &'static str> {
        if self.legacy_backend_banlist {
            swarn!("--use-backend-banlist is obsolete and has no effect. Update your Unchained Launcher.");
        }
        if self.is_server() && self.no_validate_players {
            const BORDER: &str = "************************************************************";
            swarn!(
                palette("warn_body"), "\r\n{BORDER}\r\n",
                palette("error"),
                "  WARNING: PLAYER VALIDATION IS DISABLED\r\n",
                "  Shared IP bans remain active. PlayFab account bans are not enforced.\r\n",
                "  Remove --no-validate-players to enable validation.\r\n",
                palette("warn_body"), "{BORDER}"
            );
        }
        if !self.no_validate_players {
            #[cfg(not(feature = "server_registration"))]
            return Err("Player validation requires the server_registration feature; use --no-validate-players to disable it");

            #[cfg(feature = "server_registration")]
            {
                self.server_browser_backend = server_browser_client_sdk::playfab::trusted_backend(&self.server_browser_backend)
                    .filter(|url| url.len() <= 2048)
                    .ok_or("--server-browser-backend must be an HTTPS URL (or loopback HTTP) without credentials, a query, or a fragment when player validation is enabled")?;
            }
        }
        Ok(())
    }
}

struct RuntimeStartup {
    status: AtomicU8,
    changed: Notify,
    callback: std::sync::Mutex<Option<unchained_sdk::PostEngineInitCallback>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum StartupStatus {
    Starting = 0,
    WaitingForNative = 1,
    WaitingForMap = 2,
    Ready = 3,
    Failed = 4,
}

impl StartupStatus {
    fn decode(value: u8) -> Self {
        match value {
            0 => Self::Starting,
            1 => Self::WaitingForNative,
            2 => Self::WaitingForMap,
            3 => Self::Ready,
            4 => Self::Failed,
            _ => unreachable!("invalid startup status"),
        }
    }

    fn native_ready(self) -> bool {
        matches!(self, Self::WaitingForMap | Self::Ready)
    }
}

impl RuntimeStartup {
    const fn new() -> Self {
        Self {
            status: AtomicU8::new(StartupStatus::Starting as u8),
            changed: Notify::const_new(),
            callback: std::sync::Mutex::new(None),
        }
    }

    fn global() -> &'static Self {
        static STARTUP: RuntimeStartup = RuntimeStartup::new();
        &STARTUP
    }

    fn status(&self) -> StartupStatus {
        StartupStatus::decode(self.status.load(Ordering::Acquire))
    }

    fn advance(&self, next: impl Fn(StartupStatus) -> Option<StartupStatus>) -> bool {
        let changed = self.status
            .try_update(Ordering::AcqRel, Ordering::Acquire, |status| {
                next(StartupStatus::decode(status)).map(|status| status as u8)
            })
            .is_ok();
        if changed { self.changed.notify_one(); }
        changed
    }

    fn install_callback(callback: unchained_sdk::PostEngineInitCallback) {
        *Self::global().callback.lock().expect("post-init callback") = Some(callback);
    }

    fn take_callback() -> Option<unchained_sdk::PostEngineInitCallback> {
        Self::global().callback.lock().expect("post-init callback").take()
    }

    fn finish_native_init(ready: bool) {
        Self::global().record_native_result(ready);
    }

    fn native_ready() -> bool {
        Self::global().status().native_ready()
    }

    fn mark_map_seen() -> bool {
        Self::global().record_map_seen()
    }

    fn record_native_result(&self, ready: bool) {
        self.advance(|status| match (status, ready) {
            (StartupStatus::Starting, true) => Some(StartupStatus::WaitingForMap),
            (StartupStatus::WaitingForNative, true) => Some(StartupStatus::Ready),
            (StartupStatus::Starting | StartupStatus::WaitingForNative, false) => Some(StartupStatus::Failed),
            _ => None,
        });
    }

    fn record_map_seen(&self) -> bool {
        self.advance(|status| match status {
            StartupStatus::Starting => Some(StartupStatus::WaitingForNative),
            StartupStatus::WaitingForMap => Some(StartupStatus::Ready),
            _ => None,
        })
    }
}

fn postinit_rustlib() {
    let _ = *crate::unchained::features::tokio_runtime::TOKIO_RUNTIME;
    if cli_args().is_server() {
        if let Err(error) = features::administration::bans::start() {
            swarn!("Cannot start shared ban lists: {error}. Remote admission is closed.");
        }
        #[cfg(feature = "server_registration")]
        if !cli_args().no_validate_players {
            features::tokio_runtime::TOKIO_RUNTIME.spawn(features::auth::keys::maintain());
        }
    }
    unsafe { seh::install() };

    TOKIO_RUNTIME.spawn(initialize_services());
}

#[cfg(feature="server_registration")]
fn start_server_registration(all_mods: Vec<features::Mod>, active_mods: Vec<features::Mod>) {
    let args = cli_args();
    if !args.is_server() || (!args.register && args.no_validate_players) {
        return;
    }
    let advertised_local_ip = if args.use_ipv6 && !args.local_ip_explicit {
        None
    } else {
        Some(args.local_ip.as_str())
    };
    let reg = Registration::new(
        (std::net::Ipv4Addr::LOCALHOST, args.game_server_query_port).into(),
        advertised_local_ip,
        all_mods,
        active_mods,
    );
    *globals().registration.lock().unwrap() = Some(reg);
    sinfo!("Started server registration manager");
}

#[cfg(test)]
mod runtime_startup_tests {
    use super::{RuntimeStartup, StartupStatus};

    #[test]
    fn becomes_ready_in_either_order() {
        let startup = RuntimeStartup::new();
        assert!(startup.record_map_seen());
        assert_eq!(startup.status(), StartupStatus::WaitingForNative);
        assert!(!startup.status().native_ready());
        startup.record_native_result(true);
        assert_eq!(startup.status(), StartupStatus::Ready);
        assert!(!startup.record_map_seen());

        let startup = RuntimeStartup::new();
        startup.record_native_result(true);
        assert_eq!(startup.status(), StartupStatus::WaitingForMap);
        assert!(startup.status().native_ready());
        assert!(startup.record_map_seen());
        assert_eq!(startup.status(), StartupStatus::Ready);
        startup.record_native_result(false);
        assert_eq!(startup.status(), StartupStatus::Ready);
    }

    #[test]
    fn failure_is_terminal_before_or_after_the_map_signal() {
        for map_seen in [false, true] {
            let startup = RuntimeStartup::new();
            if map_seen {
                startup.record_map_seen();
            }
            startup.record_native_result(false);
            assert_eq!(startup.status(), StartupStatus::Failed);
            assert!(!startup.record_map_seen());
            startup.record_native_result(true);
            assert_eq!(startup.status(), StartupStatus::Failed);
            assert!(!startup.status().native_ready());
        }
    }
}
