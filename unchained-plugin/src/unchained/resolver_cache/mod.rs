//! Startup lifecycle for the current build's resolver cache.
pub mod build_info;
mod storage;
pub use build_info::BuildInfo;
use patternsleuth::resolvers::NamedResolver;
use unchained_macros_core::SelectorSnapshot;

fn resolvers(snapshot: &SelectorSnapshot) -> std::vec::IntoIter<&'static NamedResolver> {
    unchained_macros_patternsleuth::startup_resolvers(snapshot)
        .unwrap_or_else(|error| panic!("Invalid startup resolver registration: {error}"))
        .into_iter()
}

pub(crate) fn load_current(snapshot: &SelectorSnapshot) -> BuildInfo {
    let crc32 = storage::executable_crc().expect("Failed to compute CRC");
    BuildInfo::load_or_create(crc32, snapshot)
}

pub(crate) fn rescan_if_needed(snapshot: &SelectorSnapshot, input: Option<&BuildInfo>) -> anyhow::Result<BuildInfo> {
    let existing;
    let info = match input {
        Some(info) => info,
        None => {
            existing = load_current(snapshot);
            &existing
        }
    };
    if !info.needs_scan(snapshot) {
        return Ok(info.clone());
    }
    sinfo!("Missing signatures detected, scanning...");
    let scanned = info.with_scan(snapshot, resolvers(snapshot).collect())?;
    anyhow::ensure!(scanned != *info, "Scan did not resolve any missing signatures");
    scanned.save()
}
