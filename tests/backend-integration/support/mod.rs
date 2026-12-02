use std::{
    sync::atomic::{AtomicU16, Ordering},
    time::Duration,
};
use testcontainers::{
    core::{Mount, WaitFor},
    runners::SyncRunner,
    Container, GenericImage, ImageExt,
};

pub fn backend() -> (Container<GenericImage>, String) {
    // Each test executable has a fresh loopback-only namespace. Concurrent fixtures
    // in that executable need distinct ports; restarting a fixture retains its port.
    static NEXT_PORT: AtomicU16 = AtomicU16::new(18080);
    let port = NEXT_PORT.fetch_add(1, Ordering::Relaxed);
    let url = format!("http://127.0.0.1:{port}");
    let namespace = std::env::var("BACKEND_TEST_NAMESPACE").expect("run scripts/test-backend.sh");
    let (repository, tag) = include_str!("image.txt").trim().rsplit_once(':').unwrap();
    let backend = GenericImage::new(repository, tag)
        .with_wait_for(WaitFor::message_on_stderr("Uvicorn running on"))
        .with_env_var("CONFIG_DIR", "/tmp/browser-test")
        .with_mount(Mount::tmpfs_mount("/tmp/browser-test"))
        .with_env_var("ADMIN_KEY", "container-test-admin")
        .with_env_var("TRUSTED_PROXY_CIDRS", "")
        .with_env_var("UVICORN_HOST", "127.0.0.1")
        .with_env_var("UVICORN_PORT", port.to_string())
        .with_env_var("GAME_JOIN_AUDIENCE", &url)
        .with_cmd(["--no-access-log", "--no-playfab-verify"])
        .with_startup_timeout(Duration::from_secs(30))
        .with_host_config_modifier(move |config| {
            config.network_mode = Some(format!("container:{namespace}"));
            config.publish_all_ports = Some(false);
        })
        .start()
        .expect("start isolated backend test container");
    (backend, url)
}
