use std::collections::HashMap;
use std::path::{Path, PathBuf};

fn log_dir_for_base(local_app_data: Option<&Path>, saved_dir_suffix: Option<&str>) -> PathBuf {
    let suffix = saved_dir_suffix
        .map(|value| format!("_{}", value))
        .unwrap_or_default();

    local_app_data
        .map(|base| base.join(format!(r"Chivalry 2\Saved{suffix}")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Logs")
}

pub(crate) fn log_dir_for(saved_dir_suffix: Option<&str>) -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").ok();
    log_dir_for_base(base.as_deref().map(Path::new), saved_dir_suffix)
}

fn log_paths(dir: &Path) -> HashMap<&'static str, String> {
    [("__UNCHAINED_LOG_PATH__", "unchained.log"), ("__KISMET_LOG_PATH__", "kismet.log"),
     ("__CHAT_LOG_PATH__", "chat.log"), ("__BLUEPRINT_LOG_PATH__", "blueprint.log")]
        .map(|(key, file)| (key, dir.join(file).to_string_lossy().into_owned())).into()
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn plugin_log_paths_preserve_saved_suffix_and_fallback() {
        let base = Path::new(r#"C:\Users\name "quoted""#);
        assert_eq!(log_dir_for_base(Some(base), None),
            base.join(r"Chivalry 2\Saved").join("Logs"));
        assert_eq!(log_dir_for_base(Some(base), Some("server-2")),
            base.join(r"Chivalry 2\Saved_server-2").join("Logs"));
        assert_eq!(log_dir_for_base(None, Some("server-2")), PathBuf::from("./Logs"));
    }
}
