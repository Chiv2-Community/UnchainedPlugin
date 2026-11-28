//! Serialized cache record and resolver selection checks.
use super::{resolvers, storage};
use crate::unchained::scan;
use anyhow::{Context, Result};
use patternsleuth::resolvers::NamedResolver;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use unchained_sdk::PlatformType;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "PascalCase")]
pub struct BuildInfo {
    plugin_version: String,
    build: u32,
    file_hash: u32,
    name: String,
    platform: PlatformType,
    #[serde(default)]
    format_version: u32,
    path: String,
    offsets: HashMap<String, u64>,
}

impl BuildInfo {
    pub fn load_or_create(crc: u32, platform: PlatformType) -> Self {
        let load_result = storage::get_build_path(crc, platform)
            .context("Failed to expand path")
            .and_then(|path| storage::read(&path))
            .and_then(|result: BuildInfo| {
                if result.matches_build(crc, platform) {
                    Ok(result)
                } else {
                    Err(anyhow::anyhow!("Build info identity mismatch"))
                }
            })
            .map_err(|e| anyhow::anyhow!("Failed to load build info: {}", e));

        match load_result {
            Ok(bi) => bi,
            Err(e) => {
                swarn!("Failed to load build info: {}", e);
                swarn!("Initializing new build info.");
                BuildInfo::empty(crc, platform)
            }
        }
    }

    pub fn save(&self) -> Result<Self> {
        let path = storage::get_build_path(self.get_file_hash(), self.platform)
            .ok_or_else(|| anyhow::anyhow!("Failed to expand path"))?;
        sinfo!("Saving build info to {}", path.to_string_lossy());

        let self_with_path = self.with_path(path.to_string_lossy().into_owned());
        storage::write(&path, &self_with_path)?;
        Ok(self_with_path)
    }

    fn empty(crc: u32, platform: PlatformType) -> Self {
        Self {
            plugin_version: env!("CARGO_PKG_VERSION").into(),
            build: 0,
            file_hash: crc,
            name: String::new(),
            platform,
            format_version: storage::FORMAT_VERSION,
            path: String::new(),
            offsets: HashMap::new(),
        }
    }

    fn matches_build(&self, crc: u32, platform: PlatformType) -> bool {
        self.plugin_version == env!("CARGO_PKG_VERSION")
            && self.file_hash == crc
            && self.platform == platform
            && self.format_version == storage::FORMAT_VERSION
    }
    pub(crate) fn needs_scan(&self, platform: PlatformType) -> bool {
        !self.get_unresolved(platform, resolvers(platform).collect()).is_empty()
    }

    pub(crate) fn offsets(&self) -> &HashMap<String, u64> {
        &self.offsets
    }

    pub fn get_file_hash(&self) -> u32 {
        self.file_hash
    }

    pub fn get_offset(&self, name: &str) -> Option<&u64> {
        self.offsets.get(name)
    }

    pub fn get_unresolved(
        &self,
        platform: PlatformType,
        resolvers_in: Vec<&'static NamedResolver>,
    ) -> Vec<&'static NamedResolver> {
        resolvers_in
            .into_iter()
            .filter(|resolver| {
                unchained_macros_core::supports_resolver_for::<
                    unchained_macros_patternsleuth::PatternsleuthResolver<PlatformType>,
                >(platform, resolver.name)
            })
            .filter(|resolver| {
                self.platform != platform
                    || self.format_version != storage::FORMAT_VERSION
                    || !self.offsets.contains_key(resolver.name)
            })
            .collect()
    }

    pub fn with_scan(&self, platform: PlatformType, all_resolvers: Vec<&'static NamedResolver>) -> Result<Self> {
        anyhow::ensure!(
            self.platform == platform && self.format_version == storage::FORMAT_VERSION,
            "Resolver cache platform or format mismatch"
        );
        scan::scan(platform, self.get_unresolved(platform, all_resolvers))
            .map(|new_offsets| self.with_additional_offsets(new_offsets))
    }

    pub fn with_offsets(&self, offsets: HashMap<String, u64>) -> Self {
        let mut cloned = self.clone();
        cloned.offsets = offsets;
        cloned
    }

    pub fn with_additional_offsets(&self, offsets: HashMap<String, u64>) -> Self {
        let mut cloned = self.clone();
        cloned.offsets.extend(offsets);
        cloned
    }

    pub fn with_path(&self, path: String) -> Self {
        let mut cloned = self.clone();
        cloned.path = path;
        cloned
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unused_getter() -> &'static patternsleuth::resolvers::DynResolverFactory {
        panic!("cache identity checks must not scan");
    }
    static SYNTHETIC: NamedResolver = NamedResolver {
        name: "Synthetic",
        getter: unused_getter,
    };

    #[test_case::test_case(false; "different platforms")]
    #[test_case::test_case(true; "legacy cache without format version")]
    fn incompatible_platform_caches_require_a_fresh_scan(legacy: bool) {
        let platform = if legacy { PlatformType::STEAM } else { PlatformType::EGS };
        let mut info = BuildInfo {
            plugin_version: env!("CARGO_PKG_VERSION").into(),
            build: 0,
            file_hash: 1,
            name: String::new(),
            platform: PlatformType::STEAM,
            path: String::new(),
            offsets: HashMap::from([("Synthetic".into(), 123)]),
            format_version: storage::FORMAT_VERSION,
        };
        if legacy {
            let mut serialized = serde_json::to_value(&info).unwrap();
            serialized.as_object_mut().unwrap().remove("FormatVersion");
            info = serde_json::from_value(serialized).unwrap();
            assert_eq!(info.format_version, 0);
        }
        assert_eq!(info.get_unresolved(platform, vec![&SYNTHETIC]).len(), 1);
        assert!(info.with_scan(platform, vec![&SYNTHETIC]).is_err());
    }

    #[test]
    fn unrelated_cache_entries_do_not_require_scanning() {
        let platform = PlatformType::STEAM;
        let info = BuildInfo {
            plugin_version: String::new(),
            build: 0,
            file_hash: 0,
            name: String::new(),
            platform: PlatformType::STEAM,
            path: String::new(),
            offsets: HashMap::from([("Unrelated".into(), 123)]),
            format_version: storage::FORMAT_VERSION,
        };
        assert!(info.get_unresolved(platform, Vec::new()).is_empty());
    }

    #[test]
    fn incomplete_cache_requires_normal_rescan() {
        let platform = PlatformType::STEAM;
        let required: Vec<_> = resolvers(platform).collect();
        let mut info = BuildInfo {
            plugin_version: String::new(),
            build: 0,
            file_hash: 0,
            name: String::new(),
            platform: PlatformType::STEAM,
            path: String::new(),
            offsets: required.iter().map(|resolver| (resolver.name.to_string(), 1)).collect(),
            format_version: storage::FORMAT_VERSION,
        };
        assert!(info.get_unresolved(platform, required.clone()).is_empty());
        for resolver in &required {
            info.offsets.remove(resolver.name);
            let missing = info.get_unresolved(platform, required.clone());
            assert!(!missing.is_empty());
            assert!(missing.iter().all(|missing| missing.name == resolver.name));
            info.offsets.insert(resolver.name.to_string(), 1);
        }
    }
}
