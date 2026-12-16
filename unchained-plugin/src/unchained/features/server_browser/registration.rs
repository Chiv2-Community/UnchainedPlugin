use crate::unchained::events::models::GameEvent;
use crate::unchained::features::{events::EVENT_SYSTEM, tokio_runtime::TOKIO_RUNTIME, Mod};
use crate::unchained::tools::hook_globals::{cli_args, globals};
use a2s::info::Info;
use server_browser_client_sdk::{admission::AdmissionError, admission_lease::AdmissionLease};
use server_browser_client_sdk::{Event, HttpTransport, Policy, Registration as SdkRegistration, RegistrationControl};
use std::net::{Ipv4Addr, SocketAddr};
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::{sync::watch, task::JoinHandle};
use tokio_util::sync::CancellationToken;

use super::server_metadata::ServerStatus;
use super::{a2s_query, server_metadata};

const METADATA_POLL_INTERVAL: Duration = Duration::from_secs(5);
const A2S_MAX_ATTEMPTS: NonZeroUsize = NonZeroUsize::new(3).unwrap();
// Allow the bounded in-flight HTTP request and one DELETE to finish.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(25);

/// Start after the initial mod scan so registration advertises a complete snapshot.
pub(crate) fn start() {
    let args = cli_args();
    if !args.is_server() || (!args.register && args.no_validate_players) {
        return;
    }
    #[cfg(feature = "mod_management")]
    let (all_mods, active_mods) = {
        let manager = &globals().mod_manager;
        (manager.available_mods(), manager.get_active_mod_metadata())
    };
    #[cfg(not(feature = "mod_management"))]
    let (all_mods, active_mods) = (Vec::new(), Vec::new());

    let (active_mods, mod_updates) = watch::channel(active_mods);
    let collector = MetadataCollector {
        query_address: (Ipv4Addr::LOCALHOST, args.game_server_query_port).into(),
        active_mods: mod_updates,
        headless: args.is_headless,
    };
    let shutdown = CancellationToken::new();
    let admissions = Arc::new(if args.no_validate_players {
        AdmissionLease::default()
    } else {
        AdmissionLease::with_issuer_keys(crate::unchained::features::auth::keys::store())
    });
    let transport = super::http::client().clone();
    let transport = if args.register { transport } else { transport.unlisted() };
    let task = TOKIO_RUNTIME.spawn(collector.run(all_mods, shutdown.clone(), transport, admissions.clone()));
    *globals().registration.lock().unwrap() = Some(Registration { shutdown, task, admissions, active_mods });
    sinfo!("Started server registration manager");
}

pub(crate) async fn shutdown() {
    let registration = globals()
        .registration
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    if let Some(mut registration) = registration {
        registration.shutdown.cancel();
        match tokio::time::timeout(SHUTDOWN_TIMEOUT, &mut registration.task).await {
            Ok(Ok(())) => sinfo!("Server-browser registration task stopped"),
            Ok(Err(error)) => swarn!("Server-browser registration task failed: {}", error),
            Err(_) => swarn!("Server-browser registration shutdown timed out"),
        }
    }
}

/// Manages the background lifecycle of a game server registration.
#[derive(Debug)]
pub(crate) struct Registration {
    shutdown: CancellationToken,
    task: JoinHandle<()>,
    // Dropping this sender stops collection, even on builds with no mod updates.
    #[cfg_attr(not(any(feature = "mod_management", test)), expect(dead_code))]
    active_mods: watch::Sender<Vec<Mod>>,
    admissions: Arc<AdmissionLease>,
}

#[derive(Debug)]
struct MetadataCollector {
    query_address: SocketAddr,
    active_mods: watch::Receiver<Vec<Mod>>,
    headless: bool,
}

impl Registration {
    pub(crate) fn admissions(&self) -> Result<&AdmissionLease, AdmissionError> {
        if self.shutdown.is_cancelled() || self.task.is_finished() {
            return Err(AdmissionError::KeysUnavailable);
        }
        Ok(&self.admissions)
    }

    /// Replace advertised active mods without waiting for an A2S refresh.
    #[cfg(any(feature = "mod_management", test))]
    pub(crate) fn set_active_mods(&self, mods: Vec<Mod>) {
        self.active_mods.send_replace(mods);
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        // Let in-flight HTTP finish before cleanup; aborting could lose a new identity.
        self.shutdown.cancel();
    }
}

impl MetadataCollector {
    async fn run(
        mut self,
        all_mods: Vec<Mod>,
        shutdown: CancellationToken,
        transport: HttpTransport,
        admissions: Arc<AdmissionLease>,
    ) {
        let info = loop {
            if let Some(info) = Self::query(self.query_address, &shutdown).await {
                break info;
            }
            let changed = async {
                let _ = self.active_mods.changed().await;
            };
            if !a2s_query::should_refresh(&shutdown, changed, METADATA_POLL_INTERVAL).await {
                return;
            }
        };
        if shutdown.is_cancelled() {
            return;
        }
        let args = cli_args();
        let local_ip = (!args.local_ip.is_empty() && (!args.use_ipv6 || args.local_ip_explicit))
            .then(|| args.local_ip.clone());
        if let Some(address) = &local_ip {
            sinfo!("Advertising server-browser registration with local address {address}");
        }
        let ports = server_metadata::ports(
            info.extended_server_info.port, args.game_port, args.game_server_ping_port, self.query_address.port(),
        );
        let status = self.metadata(info, all_mods);
        let request = status.registration_request(ports, local_ip);
        let registration = if args.no_validate_players {
            SdkRegistration::new(transport, request, Policy::default())
        } else {
            SdkRegistration::new_with_admissions(transport, request, Policy::default(), admissions)
        };
        let mut registration = match registration {
            Ok(registration) => registration,
            Err(error) => {
                swarn!("Server-browser lifecycle halted: {}", error);
                return;
            }
        };
        let control = RegistrationControl::default();
        let latest = Mutex::new(status);
        let result = {
            let driver = registration.run(&control, |event| Self::observe(event, &latest));
            tokio::pin!(driver);
            tokio::select! {
                biased;
                () = self.collect_updates(&control, &latest, &shutdown) => {
                    control.cancel();
                    driver.await
                }
                result = &mut driver => result,
            }
        };
        if let Err(error) = result {
            swarn!("Server-browser lifecycle halted: {}", error);
            if let Err(error) = registration.stop().await {
                swarn!("Server-browser cleanup failed: {}", error);
            }
        }
    }

    async fn query(address: SocketAddr, shutdown: &CancellationToken) -> Option<Info> {
        match a2s_query::query_with_retry(address, A2S_MAX_ATTEMPTS, shutdown).await {
            Ok(info) => info,
            Err(error) => {
                serror!("A2S failed after retries: {}", error);
                None
            }
        }
    }

    async fn collect_updates(
        &mut self,
        control: &RegistrationControl,
        latest: &Mutex<ServerStatus>,
        shutdown: &CancellationToken,
    ) {
        let next_info = Self::next_info(self.query_address, shutdown);
        tokio::pin!(next_info);
        loop {
            let info = tokio::select! {
                biased;
                _ = shutdown.cancelled() => return,
                changed = self.active_mods.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    None
                }
                info = &mut next_info => {
                    next_info.set(Self::next_info(self.query_address, shutdown));
                    Some(info)
                }
            };
            let update = {
                let mut status = latest.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(info) = info {
                    status.current_map = info.map;
                    (status.player_count, status.max_players) =
                        server_metadata::player_counts(info.players, info.max_players, self.headless);
                } else {
                    status.active_mods.clone_from(&self.active_mods.borrow_and_update());
                }
                status.update_request()
            };
            if !control.publish(update) {
                return;
            }
        }
    }

    async fn next_info(address: SocketAddr, shutdown: &CancellationToken) -> Info {
        loop {
            tokio::time::sleep(METADATA_POLL_INTERVAL).await;
            if let Some(info) = Self::query(address, shutdown).await {
                return info;
            }
        }
    }

    fn observe(event: &Event, latest: &Mutex<ServerStatus>) {
        match event {
            Event::Registered { server_id } => {
                sinfo!("Registered server-browser identity: {}", server_id);
                let status = latest.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
                EVENT_SYSTEM
                    .game_event_publisher
                    .publish(GameEvent::ServerStatusEvent(status));
            }
            Event::Heartbeat => sdebug!("Server-browser heartbeat succeeded"),
            Event::Updated => sdebug!("Server-browser metadata updated"),
            Event::RegistrationLost => {
                swarn!("Server-browser registration expired; SDK will re-register")
            }
            Event::RetryScheduled(delay) => {
                swarn!("Server-browser retry in {}s", delay.as_secs())
            }
            _ => {}
        }
    }

    fn metadata(&mut self, info: Info, all_mods: Vec<Mod>) -> ServerStatus {
        let args = cli_args();
        let description = format!("{} (build {})\n{} server", info.game, info.version, info.folder);
        let (player_count, max_players) = server_metadata::player_counts(info.players, info.max_players, self.headless);
        ServerStatus {
            name: args.find_ini_value(&[("Game", "[/Script/TBL.TBLGameMode]", "ServerName")])
                .map(str::to_owned).unwrap_or(info.name),
            description,
            password_protected: args.server_password.is_some(),
            current_map: info.map,
            player_count,
            max_players,
            all_mods,
            active_mods: self.active_mods.borrow_and_update().clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn admission_access_requires_a_running_registration() {
        let (active_mods, _) = watch::channel(Vec::new());
        let mut registration = Registration {
            shutdown: CancellationToken::new(),
            task: tokio::spawn(std::future::pending()),
            admissions: Arc::new(AdmissionLease::default()),
            active_mods,
        };
        assert!(registration.admissions().is_ok());
        registration.shutdown.cancel();
        assert!(matches!(
            registration.admissions(),
            Err(AdmissionError::KeysUnavailable)
        ));
        registration.task.abort();
        let _ = (&mut registration.task).await;

        registration.shutdown = CancellationToken::new();
        assert!(matches!(
            registration.admissions(),
            Err(AdmissionError::KeysUnavailable)
        ));
    }

    #[tokio::test]
    async fn active_mod_updates_preserve_available_mods_without_a2s() {
        let available = Mod {
            name: "Available mod".into(),
            organization: "Community".into(),
            version: "1.0".into(),
            object_path: "/Game/Mod".into(),
        };
        let (active_mods, mod_updates) = watch::channel(Vec::new());
        let shutdown = CancellationToken::new();
        let registration = Registration {
            shutdown: shutdown.clone(),
            task: tokio::spawn(std::future::pending()),
            admissions: Arc::new(AdmissionLease::default()),
            active_mods,
        };
        let mut collector = MetadataCollector {
            query_address: "127.0.0.1:0".parse().unwrap(),
            active_mods: mod_updates,
            headless: false,
        };
        let latest = Mutex::new(ServerStatus {
            name: "Server".into(),
            description: String::new(),
            password_protected: false,
            current_map: "Map".into(),
            player_count: 0,
            max_players: 64,
            all_mods: vec![available.clone()],
            active_mods: Vec::new(),
        });
        let control = RegistrationControl::default();
        let updates = collector.collect_updates(&control, &latest, &shutdown);
        tokio::pin!(updates);
        let assertions = async {
            for mods in [vec![available.clone()], Vec::new()] {
                registration.set_active_mods(mods.clone());
                tokio::time::timeout(Duration::from_secs(1), async {
                    loop {
                        {
                            let status = latest.lock().unwrap();
                            if status.active_mods == mods {
                                assert_eq!(status.all_mods, vec![available.clone()]);
                                break;
                            }
                        }
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .expect("Mod updates must not wait for A2S");
            }
        };
        tokio::select! {
            () = &mut updates => panic!("Collector stopped before receiving mod updates"),
            () = assertions => {}
        }
        shutdown.cancel();
        updates.await;
        registration.task.abort();
        assert_eq!(latest.lock().unwrap().all_mods, vec![available]);
    }
}
