//! Startup lifecycle for the current build's resolver cache.
pub mod build_info;
mod storage;
pub use build_info::BuildInfo;
pub(crate) use storage::executable_crc;
use unchained_macros_patternsleuth::ScanRoot;
use unchained_sdk::PlatformType;

fn resolvers(platform: PlatformType) -> std::vec::IntoIter<&'static ScanRoot> {
    unchained_macros_patternsleuth::startup_resolvers(platform)
        .unwrap_or_else(|error| panic!("Invalid startup resolver registration: {error}"))
        .into_iter()
}

pub(crate) fn load_current(platform: PlatformType) -> BuildInfo {
    let crc32 = storage::executable_crc().expect("Failed to compute CRC");
    BuildInfo::load_or_create(crc32, platform)
}

pub(crate) fn rescan_if_needed(platform: PlatformType, input: Option<&BuildInfo>) -> anyhow::Result<BuildInfo> {
    let existing;
    let info = match input {
        Some(info) => info,
        None => {
            existing = load_current(platform);
            &existing
        }
    };
    if !info.needs_scan(platform) {
        return Ok(info.clone());
    }
    sinfo!("Missing signatures detected, scanning...");
    let scanned = info.with_scan(platform, resolvers(platform).collect())?;
    anyhow::ensure!(scanned != *info, "Scan did not resolve any missing signatures");
    scanned.save()
}
