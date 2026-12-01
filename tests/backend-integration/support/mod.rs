use std::time::Duration;
use testcontainers::{
    core::{IntoContainerPort, Mount, WaitFor},
    runners::SyncRunner,
    Container, GenericImage, ImageExt,
};

pub fn backend() -> (Container<GenericImage>, String) {
    // CI builds the backend's own Dockerfile at the pinned SDK revision.
    let image = GenericImage::new("c2serverbrowserbackend-test", "admission-sdk");
    // An explicit mapping stays fixed when Docker stops and starts this container.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let container = image
        .with_exposed_port(8080.tcp())
        .with_wait_for(WaitFor::message_on_stderr("Uvicorn running on"))
        .with_mapped_port(port, 8080.tcp())
        .with_env_var("CONFIG_DIR", "/tmp/browser-test")
        .with_mount(Mount::tmpfs_mount("/tmp/browser-test"))
        .with_env_var("ADMIN_KEY", "container-test-admin")
        .with_env_var("TRUSTED_PROXY_CIDRS", "")
        .with_env_var("DEBUG_MODE", "false")
        .with_cmd(["--no-access-log"])
        .with_host_config_modifier(|config| {
            if let Some(ports) = &mut config.port_bindings {
                for binding in ports.values_mut().flatten().flatten() {
                    binding.host_ip = Some("127.0.0.1".into());
                }
            }
        })
        .with_startup_timeout(Duration::from_secs(30))
        .start()
        .expect("start normal backend container (build its pinned Dockerfile first)");
    let url = format!(
        "http://127.0.0.1:{}",
        container.get_host_port_ipv4(8080).unwrap()
    );
    (container, url)
}
