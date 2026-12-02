use std::time::Duration;
use testcontainers::{
    Container, ContainerRequest, GenericImage, ImageExt,
    core::{IntoContainerPort, Mount, WaitFor},
    runners::SyncRunner,
};

fn image() -> GenericImage {
    GenericImage::new("ghcr.io/chiv2-community/c2serverbrowserbackend", "pr27-6073d0f")
}

fn backend_image() -> ContainerRequest<GenericImage> {
    image()
        .with_wait_for(WaitFor::message_on_stderr("Uvicorn running on"))
        .with_env_var("CONFIG_DIR", "/tmp/browser-test")
        .with_mount(Mount::tmpfs_mount("/tmp/browser-test"))
        .with_env_var("ADMIN_KEY", "container-test-admin")
        .with_env_var("TRUSTED_PROXY_CIDRS", "")
        .with_env_var("DEBUG_MODE", "false")
        .with_cmd(["--no-access-log", "--no-playfab-validation"])
        .with_startup_timeout(Duration::from_secs(30))
}

fn publish(request: ContainerRequest<GenericImage>) -> (Container<GenericImage>, String) {
    let container = request
        .with_mapped_port(0, 8080.tcp())
        .with_host_config_modifier(|config| {
            if let Some(ports) = &mut config.port_bindings {
                for binding in ports.values_mut().flatten().flatten() {
                    binding.host_ip = Some("127.0.0.1".into());
                }
            }
        })
        .start()
        .expect("start backend test container");
    let url = format!("http://127.0.0.1:{}", container.get_host_port_ipv4(8080).unwrap());
    (container, url)
}

pub fn backend() -> (Container<GenericImage>, String) {
    publish(backend_image())
}

pub fn restartable_backend() -> (Container<GenericImage>, Container<GenericImage>, String) {
    // Keep the Docker-assigned issuer port bound while the backend stops and starts.
    let (network, url) = publish(image().with_entrypoint("sleep").with_cmd(["infinity"]));
    let namespace = format!("container:{}", network.id());
    let backend = backend_image()
        .with_env_var("GAME_JOIN_AUDIENCE", &url)
        .with_cmd(["--no-access-log", "--no-playfab-verify"])
        .with_host_config_modifier(move |config| {
            config.network_mode = Some(namespace.clone());
            config.publish_all_ports = Some(false);
        })
        .start()
        .expect("start backend sharing the published port");
    (network, backend, url)
}
