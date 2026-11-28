#![cfg_attr(feature = "server_registration", feature(ip))]
#![feature(arbitrary_self_types_pointers)]
use unchained_macros_core::SelectorSnapshot;

#[macro_use]
extern crate unchained_log4rs;
pub mod unchained;
use unchained_sdk::{PlatformType, PLATFORM};
use unchained::{features, resolver_cache::{self, BuildInfo}, tools};
#[cfg(windows)]
use unchained::seh;

use std::time::Duration;
use std::{env, thread};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
#[cfg(feature="cli_commands")]
use crate::unchained::commands::spawn_cli_handler;
#[cfg(feature="rcon_commands")]
use crate::unchained::features::rcon::handle_rcon;
#[cfg(feature="server_registration")]
use crate::unchained::features::server_browser::registration::Registration;
use crate::unchained::tools::hook_globals::{cli_args, globals, init_globals, CLI_ARGS};
use serenity::all::ChannelId;



static CURRENT_SELECTORS: OnceLock<SelectorSnapshot> = OnceLock::new();

fn selectors() -> &'static SelectorSnapshot {
    CURRENT_SELECTORS.get().expect("Selectors must be captured before startup")
}

use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::SystemServices::{DLL_PROCESS_ATTACH, DLL_PROCESS_DETACH};
use windows::Win32::System::Threading::{CreateThread, THREAD_CREATION_FLAGS};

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
    match resolver_cache::rescan_if_needed(selectors(), Some(&input)) {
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

    init_rustlib();
    postinit_rustlib();
    sinfo!("Unchained Sleuth initialized.");
}

fn initialize_native_runtime(info: &BuildInfo) {
    static APPLIED: AtomicBool = AtomicBool::new(false);
    if APPLIED.load(Ordering::Relaxed) {
        swarn!("Patches already applied");
        return;
    }

    let snapshot = selectors();
    if info.needs_scan(snapshot) {
        sinfo!("Missing signatures; deferring initialization until scan and restart");
        return;
    }
    let offsets = info.offsets();
    let enabled = |name: &str| snapshot.supports_resolver_for::<unchained_macros_patternsleuth::PatternsleuthResolver>(name);
    let context = unchained_macros_patternsleuth::ScanContext::new(*unchained::startup::BASE_ADDR, offsets);
    unsafe { unchained_macros_core::initialize_value_bindings_where(*unchained::startup::BASE_ADDR, offsets, enabled); }
    if let Err(error) = unsafe { unchained_macros_core::initialize_bindings_for::<unchained_macros_patternsleuth::PatternsleuthResolver>(&context, snapshot) } {
        serror!("Failed to bind native functions: {}", error);
        std::process::exit(-67);
    }
    if let Err(error) = unsafe { apply_patches::<unchained_macros_patternsleuth::PatternsleuthResolver>(&context, snapshot, &mut unchained_macros_core::PatchState::default()) } {
        serror!("Failed to apply patches: {}", error);
        std::process::exit(-67);
    }
    if let Err(error) = unsafe { unchained_macros_core::attach_hooks_for::<unchained_macros_patternsleuth::PatternsleuthResolver>(snapshot) } {
        serror!("Failed to attach hooks: {}", error);
        std::process::exit(-67);
    }
    APPLIED.store(true, Ordering::Relaxed);
    sinfo!("Applied patches and hooks in preinit");
}

use crate::unchained::events::models::{ChatSource, ChatType, GameChatMessage};
use crate::unchained::events::models::GameEvent::GameChatMessageEvent;
use crate::unchained::features::tokio_runtime::TOKIO_RUNTIME;
use crate::unchained::features::discord::DiscordConfig;
use crate::unchained::features::events::EVENT_SYSTEM;

fn preinit_rustlib() -> BuildInfo {
    // Select output before any console allocation, color configuration, or banner.
    let args = tools::cli_args::load_cli().expect("Failed to load CLI ARGS");
    let already_initialized = CLI_ARGS.set(args).is_err();
    if cli_args().attach_stdio {
        unchained_log4rs::console::attach_stdio();
    }
    if !cli_args().no_spawn_console {
        unchained_log4rs::console::spawn_console();
    }

    unchained::logging::init_logging(cli_args().log4rs_yaml.as_deref(), cli_args().saved_dir_suffix.as_deref()).expect("Failed to initialize logging");
    sdebug!("CLI args: {:?}", cli_args());
    if already_initialized {
        serror!("CLI args already initialized!");
    }

    let platform = if env::args().any(|arg| arg == "-epicapp=Peppermint") {
        PlatformType::EGS
    } else {
        PlatformType::STEAM
    };
    PLATFORM.set(platform).expect("Platform already set");
    CURRENT_SELECTORS.set(SelectorSnapshot::capture_registered().expect("Failed to capture selector providers"))
        .expect("Selectors already captured");
    let info = resolver_cache::load_current(selectors());
    initialize_native_runtime(&info);
    info
}

// Initialize plugin globals on the worker thread.
fn init_rustlib() {
    unchained::banner::print_banner();
    init_globals();
}

static ENGINE_READY: AtomicBool = AtomicBool::new(false);
// Published by the game thread after late initialization. A failed final retry
// leaves dependent features stopped.
static NATIVE_READY: OnceLock<bool> = OnceLock::new();

fn postinit_rustlib() {
    let _ = *crate::unchained::features::tokio_runtime::TOKIO_RUNTIME;
    unsafe { seh::install() };

    #[cfg(feature="cli_commands")]
    {
        // The console accepts commands for every instance; only servers run world_init.
        thread::spawn(move || {
            sinfo!("waiting for engine to start..");

            loop {
                match NATIVE_READY.get() {
                    Some(false) => return,
                    Some(true) if ENGINE_READY.load(Ordering::Acquire) => break,
                    _ => {}
                }
                thread::sleep(Duration::from_millis(500));
            }

            if !cli_args().is_server() {
                sinfo!("Not a server, skipping server initialization");
                // Clients get a mod manager so `mod-list` can scan the mod
                // markers on demand; nothing is scanned at startup.
                #[cfg(feature="mod_management")]
                {
                    use crate::unchained::features::mod_management::ModManager;
                    let mut mod_manager = globals().mod_manager.lock().unwrap();
                    if mod_manager.is_none() {
                        *mod_manager = Some(Arc::new(ModManager::new()));
                    }
                }
                // Clients still expose the client-safe diagnostic commands
                // (listmodmaps / mod-list) through the plugin console.
                // Spawn this before spawn_cli_handler so the commands are
                // registered by the time the console accepts input.
                crate::unchained::features::tokio_runtime::TOKIO_RUNTIME.spawn(async move {
                    let _ = crate::unchained::features::events::initialize_client_commands().await;
                });
            }
            spawn_cli_handler();
            if cli_args().is_server() {
                world_init();
            }
        });
    }
}

#[cfg(feature="server_registration")]
fn start_server_registration(all_mods: Vec<features::Mod>, active_mods: Vec<features::Mod>) {
    let args = cli_args();
    if !args.is_server() || !args.register {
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

pub fn world_init() {
    #[cfg(feature="rcon_commands")]
    thread::spawn(|| {
        handle_rcon();
    });

    let args = &cli_args();
    sinfo!("Server: {}, Discord: {}", args.is_server(), args.discord_enabled());

    #[cfg(all(feature="server_registration", not(feature="mod_management")))]
    start_server_registration(Vec::new(), Vec::new());

    // Mod manager requires world
    while globals().world().is_none() {
        thread::sleep(Duration::from_millis(500));
    }

    {
        TOKIO_RUNTIME.spawn(async move {
            let _ = features::events::initialize_subscribers().await;

            EVENT_SYSTEM.game_event_publisher.publish(GameChatMessageEvent(GameChatMessage {
                chat_source: ChatSource::Console(ChatType::Global),
                sender: "Server".to_string(),
                message: "Initialized Event System".to_string(),
            }));

            if let Some(bot_token) = cli_args().discord_bot_token.clone() {
                let _discord_config = features::discord::initialize_discord_system(DiscordConfig {
                    bot_token,
                    dashboard_channel_id: cli_args().discord_dashboard_channel_id.map(ChannelId::new),
                    general_chat_channel_id: cli_args().discord_general_channel_id.map(ChannelId::new),
                    admin_notification_channel_id: cli_args().discord_admin_channel_id.map(ChannelId::new),
                    event_log_channel_id: cli_args().discord_event_log_channel_id.map(ChannelId::new),
                    admin_role_id: cli_args().discord_admin_role_id,
                    mention_on_admin: cli_args().discord_mention_admins,
                });

                EVENT_SYSTEM.game_event_publisher.publish(GameChatMessageEvent(GameChatMessage {
                    chat_source: ChatSource::Console(ChatType::Global),
                    sender: "Server".to_string(),
                    message: "Initialized Discord Event Handler System".to_string(),
                }));
            }

        });
    }
    
    #[cfg(feature="mod_management")]
    {
        thread::sleep(Duration::from_millis(200));
        use crate::unchained::features::mod_management::ModManager;

        let mm = Arc::new(ModManager::new());
        let mut global_mm = globals().mod_manager.lock().unwrap();
        *global_mm = Some(Arc::clone(&mm));
        drop(global_mm);

        // Server fallback: register every mod asset into the Asset Registry once.
        // The primary trigger is LoadFrontEndMap (fires after the paks are
        // mounted, on both client and server); this covers the case where a
        // dedicated server never loads the frontend. The sync registration must
        // run on the game thread, and the helper's one-shot guard makes it
        // idempotent regardless of which site fires first.
        // Jobs run in queue order, so this is queued before the mod scan below:
        // the scan must see the markers this registers.
        use crate::unchained::runtime_modifications::unchained_integration::game_thread::run_on_game_thread;
        run_on_game_thread(|| {
            crate::unchained::features::mod_maps::auto_register_all_assets();
        });

        run_on_game_thread(move || {
            sinfo!("Mod scans in progress");
            mm.scan_asset_registry();
            mm.update_save_game();
            sinfo!("Started mod manager");
            #[cfg(feature="server_registration")]
            start_server_registration(
                mm.get_available().into_values().collect(),
                mm.get_active_mod_metadata(),
            );
        });
    }
}

struct NativePatchWriter;

impl unchained_macros_core::PatchWriter for NativePatchWriter {
    unsafe fn bytes(&mut self, address: u64, bytes: &[u8]) -> Result<(), String> {
        unsafe { tools::memtools::patch(address as *mut u8, bytes); }
        Ok(())
    }
    unsafe fn nop(&mut self, address: u64, count: usize) -> Result<(), String> {
        unsafe { tools::memtools::nop(address as *mut u8, count); }
        Ok(())
    }
    unsafe fn write(&mut self, address: u64, value: &unchained_macros_core::WriteValue) -> Result<(), String> {
        unsafe { tools::memtools::write_raw(address as *mut u8, value.as_ptr(), value.size()); }
        Ok(())
    }
}

/// Apply named patches through the existing native memory-protection backend.
unsafe fn apply_patches<R: unchained_macros_core::AddressResolver>(context: &R::Context, snapshot: &SelectorSnapshot, state: &mut unchained_macros_core::PatchState) -> Result<(), String> {
    let results = unsafe { unchained_macros_core::apply_patches_for::<R, _>(
        context, snapshot, &mut NativePatchWriter, state,
    ) }?;
    for result in results {
        if result.applied {
            sinfo!("[+] Patch Applied: {} ({})", result.name, result.resolver);
        } else {
            sdebug!("[.] Patch Skipped (Condition not met): {} ({})", result.name, result.resolver);
        }
    }
    Ok(())
}
