//! Executable fingerprint and on-disk JSON cache.
use super::BuildInfo;
use anyhow::{Context, Result};
use std::{
    env,
    fs::{create_dir_all, File},
    io::{BufReader, BufWriter, Write},
    path::{Path, PathBuf},
};
pub(super) const FORMAT_VERSION: u32 = 3;
use unchained_sdk::PlatformType;

pub(super) fn executable_crc() -> std::io::Result<u32> {
    let file = File::open(env::current_exe()?)?;
    let mmap = unsafe { memmap2::Mmap::map(&file)? };
    Ok(crc32c::crc32c(&mmap))
}

fn expand_env_path(path: &str) -> Option<PathBuf> {
    if let Some(stripped) = path.strip_prefix("%LOCALAPPDATA%") {
        if let Ok(base) = env::var("LOCALAPPDATA") {
            return Some(PathBuf::from(base).join(stripped.trim_start_matches(['\\', '/'])));
        }
    }
    None
}

pub(super) fn get_build_path(crc: u32, platform_type: PlatformType) -> Option<PathBuf> {
    let platform_str = platform_type.to_string();
    expand_env_path(&format!(
        r"%LOCALAPPDATA%\Chivalry 2\Saved\Config\{}-{:08x}-v{}.build.json",
        platform_str, crc, FORMAT_VERSION,
    ))
}

pub(super) fn read(path: &Path) -> Result<BuildInfo> {
    let file = File::open(path).context("Failed to open build info file")?;
    serde_json::from_reader(BufReader::new(file)).context("Failed to deserialize build info")
}

pub(super) fn write(path: &Path, info: &BuildInfo) -> Result<()> {
    if let Some(parent) = path.parent() {
        create_dir_all(parent).context("Failed to create build info directory")?;
    }
    let mut writer = BufWriter::new(File::create(path)?);
    serde_json::to_writer_pretty(&mut writer, info)?;
    writer.flush()?;
    Ok(())
}
