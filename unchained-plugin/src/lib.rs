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
use std::sync::{Mutex, OnceLock};
use tokio::sync::Notify;
#[cfg(feature="server_registration")]
use crate::unchained::features::server_browser::registration::Registration;
use crate::unchained::tools::hook_globals::{cli_args, globals, init_globals, CLI_ARGS};
use serenity::all::ChannelId;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::SystemServices::DLL_PROCESS_ATTACH;
use windows::Win32::System::Threading::{CreateThread, THREAD_CREATION_FLAGS};

use crate::unchained::features::tokio_runtime::TOKIO_RUNTIME;
use crate::unchained::features::discord::DiscordConfig;

static STARTUP: RuntimeStartup = RuntimeStartup::new();

#[no_mangle]
#[allow(non_snake_case)]
pub unsafe extern "system" fn DllMain(
    _h_module: HMODULE,
    ul_reason_for_call: u32,
    _lp_reserved: *mut std::ffi::c_void,
) -> i32 {
    if ul_reason_for_call != DLL_PROCESS_ATTACH {
        return 1;
    }
    // Install hooks before handing the remaining work off outside the loader lock.
    let info = Box::into_raw(Box::new(preinit_rustlib()));
    match CreateThread(
        None, 0, Some(main_thread_adapter), Some(info.cast()), THREAD_CREATION_FLAGS(0), None,
    ) {
        Ok(handle) => {
            let _ = windows::Win32::Foundation::CloseHandle(handle);
            1
        }
        Err(error) => {
            drop(Box::from_raw(info));
            serror!("Failed to start plugin worker: {error}");
            0
        }
    }
}

async fn initialize_services() {
    let args = cli_args();
    let server = args.is_server();
    if !STARTUP.wait_for_services(|| !server || globals().world().is_some()).await {
        return;
    }
    if !server {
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
    *STARTUP.callback.lock().expect("post-init callback") = Some(callback);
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
    native: OnceLock<bool>,
    map_seen: OnceLock<()>,
    changed: Notify,
    callback: Mutex<Option<unchained_sdk::PostEngineInitCallback>>,
}

impl RuntimeStartup {
    const fn new() -> Self {
        Self {
            native: OnceLock::new(),
            map_seen: OnceLock::new(),
            changed: Notify::const_new(),
            callback: Mutex::new(None),
        }
    }

    fn native_ready(&self) -> bool {
        self.native.get() == Some(&true)
    }

    fn record_native_result(&self, ready: bool) {
        if self.native.set(ready).is_ok() {
            self.changed.notify_one();
        }
    }

    fn record_map_seen(&self) -> bool {
        if self.native.get() == Some(&false) || self.map_seen.set(()).is_err() {
            return false;
        }
        self.changed.notify_one();
        true
    }

    // The first map signal is permanent, but a server can lose its world during travel.
    async fn wait_for_services(&self, world_ready: impl Fn() -> bool) -> bool {
        loop {
            match self.native.get() {
                Some(false) => return false,
                Some(true) if self.map_seen.get().is_some() && world_ready() => return true,
                _ => self.changed.notified().await,
            }
        }
    }
}

fn postinit_rustlib() {
    if cli_args().is_server() {
        if let Err(error) = features::administration::bans::start() {
            swarn!("Cannot start shared ban lists: {error}. Remote admission is closed.");
        }
        #[cfg(feature = "server_registration")]
        if !cli_args().no_validate_players {
            TOKIO_RUNTIME.spawn(features::auth::keys::maintain());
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
    use super::RuntimeStartup;
    use std::cell::Cell;
    use std::task::Poll;

    #[tokio::test]
    async fn becomes_ready_in_either_order() {
        for map_first in [true, false] {
            let startup = RuntimeStartup::new();
            let mut ready = std::pin::pin!(startup.wait_for_services(|| true));
            if map_first {
                assert!(startup.record_map_seen());
            } else {
                startup.record_native_result(true);
            }
            assert_eq!(startup.native_ready(), !map_first);
            assert_eq!(futures::poll!(&mut ready), Poll::Pending);
            if map_first {
                startup.record_native_result(true);
            } else {
                assert!(startup.record_map_seen());
            }
            assert!(!startup.record_map_seen());
            startup.record_native_result(false);
            assert_eq!(futures::poll!(&mut ready), Poll::Ready(true));
        }
    }

    #[tokio::test]
    async fn server_waits_for_post_load_even_when_both_signals_arrived_early() {
        let startup = RuntimeStartup::new();
        startup.record_native_result(true);
        startup.record_map_seen();
        let world = Cell::new(false);
        let mut ready = std::pin::pin!(startup.wait_for_services(|| world.get()));
        assert_eq!(futures::poll!(&mut ready), Poll::Pending);
        world.set(true);
        startup.changed.notify_one();
        assert_eq!(futures::poll!(&mut ready), Poll::Ready(true));
    }

    #[tokio::test]
    async fn failure_is_terminal_before_or_after_the_map_signal() {
        for map_seen in [false, true] {
            let startup = RuntimeStartup::new();
            if map_seen {
                startup.record_map_seen();
            }
            startup.record_native_result(false);
            assert!(!startup.record_map_seen());
            startup.record_native_result(true);
            assert!(!startup.wait_for_services(|| true).await);
            assert!(!startup.native_ready());
        }
    }
}
