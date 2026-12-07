use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub(crate) fn log_dir_for(saved_dir_suffix: Option<&str>) -> PathBuf {
    super::saved_dir::for_profile(saved_dir_suffix)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Logs")
}

/// Install the logger before plugin or mock-server startup emits records.
pub fn init_logging(override_path: Option<&str>, saved_dir_suffix: Option<&str>) -> anyhow::Result<()> {
    let dir = log_dir_for(saved_dir_suffix);
    if let Err(error) = std::fs::create_dir_all(&dir) {
        eprintln!("Failed to create log directory {}: {error}", dir.display());
    }
    let mut paths: Vec<_> = override_path.map(Path::new).into_iter().collect();
    paths.push(Path::new("log4rs.yaml"));
    unchained_log4rs::init(&paths, include_str!("../../resources/log4rs.default.yaml"), &log_paths(&dir))
}

fn log_paths(dir: &Path) -> HashMap<&'static str, String> {
    [("__UNCHAINED_LOG_PATH__", "unchained.log"), ("__KISMET_LOG_PATH__", "kismet.log"),
     ("__CHAT_LOG_PATH__", "chat.log"), ("__BLUEPRINT_LOG_PATH__", "blueprint.log")]
        .map(|(key, file)| (key, dir.join(file).to_string_lossy().into_owned())).into()
}
