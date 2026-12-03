use testcontainers::{
    core::{CmdWaitFor, ExecCommand, IntoContainerPort},
    runners::SyncRunner,
    Container, GenericImage, ImageExt,
};

pub fn backend() -> (Container<GenericImage>, String) {
    // Docker chooses the port; start admission once its public issuer URL is known.
    let backend = GenericImage::new("ghcr.io/chiv2-community/c2serverbrowserbackend", "1.3.0-alpha.7")
        .with_entrypoint("sleep")
        .with_cmd(["infinity"])
        .with_mapped_port(0, 8080.tcp())
        .with_host_config_modifier(|config| {
            for binding in config
                .port_bindings
                .iter_mut()
                .flat_map(|ports| ports.values_mut())
                .flatten()
                .flatten()
            {
                binding.host_ip = Some("127.0.0.1".into());
            }
        })
        .start()
        .expect("start backend fixture");
    let issuer = format!("http://127.0.0.1:{}", backend.get_host_port_ipv4(8080).unwrap());
    backend
        .exec(
            ExecCommand::new([
                "server-browser-entrypoint",
                "--no-access-log",
                "--admission-mode",
                "self-signed",
                "--game-join-audience",
                &issuer,
            ])
            .with_cmd_ready_condition(CmdWaitFor::message_on_stderr("Uvicorn running on")),
        )
        .expect("start self-signed backend");
    (backend, issuer)
}
