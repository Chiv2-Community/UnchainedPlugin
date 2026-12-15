//! Inject map-marker loading screens and optional texture fallback.

use crate::unchained::features::map_markers::{map_marker_cache, MapMarkerInfo};
#[cfg(feature = "loading_screen_texture_fallback")]
use unchained_sdk::Chivalry2::Engine::{EFindName, FName};
use unchained_sdk::Chivalry2::Engine::{FSoftObjectPath, FString};
use unchained_sdk::Chivalry2::TBLLoadingScreen::MapSpecificLoadingScreenConfig::*;
use unchained_sdk::Chivalry2::TBLLoadingScreen::MapSpecificLoadingScreenConfigData::*;
use std::panic::{catch_unwind, AssertUnwindSafe};

#[unchained_macros_core::bind_func_detour(UMapSpecificLoadingScreenConfig::GetDataForMap)]
pub(crate) unsafe fn get_data_for_map_detour(
    this: *mut UMapSpecificLoadingScreenConfig,
    map_name: *mut FString,
    data: *mut FMapSpecificLoadingScreenConfigData,
) {
    // The key must be read before the call: the callee mutates and frees `map_name`.
    let marker = map_marker_cache().get(&(*map_name).to_string());
    let extra = marker.as_ref().and_then(LoadingScreen::from_marker);
    if let Some(screen) = &extra {
        if catch_unwind(AssertUnwindSafe(|| add_entry(&mut *this, screen))).is_err() {
            serror!("Panic while adding extra loading screen for {}", screen.map);
        }
    }
    unsafe {
        this.GetDataForMap(map_name, data);
    }
    #[cfg(feature = "loading_screen_texture_fallback")]
    if let Some(screen) = extra {
        if (*data).texture.asset_path_name == (*this).default_screen.texture.asset_path_name {
            (*data).texture.asset_path_name = FName::with_type(screen.texture, EFindName::Add);
            sinfo!("Using fallback loading screen texture {}", screen.texture);
        }
    }
}

fn has_entry(config: &UMapSpecificLoadingScreenConfig, key: &str) -> bool {
    config
        .configs
        .as_slice()
        .iter()
        .any(|entry| normalize_map_key(&entry.map_name.to_string()).eq_ignore_ascii_case(key))
}

/// Appends an entry for `extra` unless one with the same key already exists.
///
/// # Safety
/// `config` must be the live engine object; must run on the game thread.
unsafe fn add_entry(config: &mut UMapSpecificLoadingScreenConfig, extra: &LoadingScreen) {
    if has_entry(config, extra.map) {
        return;
    }
    let entry = FMapSpecificLoadingScreenConfigData::from_native_values(
        FString::from(extra.map),
        FSoftObjectPath::new(extra.texture),
        FTextRaw::from_str(extra.title),
        FTextRaw::from_str(extra.subtitle),
    );
    config.configs.push(entry);
    sinfo![
        "Added extra loading screen config for {} ({} entries)",
        extra.map,
        config.configs.len()
    ];
}

/// Rust adapter for GetDataForMap's non-DemoMode key normalization.
/// Strip through the last '/', then from the first '?'.
pub(crate) fn normalize_map_key(raw: &str) -> &str {
    let name = raw.rsplit('/').next().unwrap_or(raw);
    name.split('?').next().unwrap_or(name)
}

/// A per-map loading screen to inject into
/// `UMapSpecificLoadingScreenConfig::Configs`, taken from a map marker.
#[derive(Debug, PartialEq, Eq)]
struct LoadingScreen<'a> {
    map: &'a str,
    texture: &'a str,
    title: &'a str,
    subtitle: &'a str,
}

impl<'a> LoadingScreen<'a> {
    fn from_marker(info: &'a MapMarkerInfo) -> Option<Self> {
        Some(Self {
            map: &info.map_name,
            texture: info.loading_screen.as_deref()?,
            title: if info.title.is_empty() { &info.map_name } else { &info.title },
            subtitle: &info.subtitle,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_loading_screen_needs_a_texture() {
        let mut info = MapMarkerInfo {
            marker_path: "/Game/Mods/Quarry/Quarry_MapMarker.Quarry_MapMarker".into(),
            map_name: "TDM_Quarry".into(),
            map_path: "/Game/Mods/Quarry/TDM_Quarry.TDM_Quarry".into(),
            loading_screen: Some("/Game/Mods/Quarry/T_Load.T_Load".into()),
            title: String::new(),
            subtitle: String::new(),
            gamemode: 0,
            faction: 0,
        };
        let screen = LoadingScreen::from_marker(&info).expect("texture is set");
        assert_eq!(screen.map, "TDM_Quarry");
        assert_eq!(screen.texture, "/Game/Mods/Quarry/T_Load.T_Load");
        // No authored summary: the map's short name stands in for the title.
        assert_eq!(screen.title, "TDM_Quarry");
        assert_eq!(screen.subtitle, "");
        info.loading_screen = None;
        assert_eq!(LoadingScreen::from_marker(&info), None);
    }

    #[test]
    fn marker_loading_screen_uses_the_authored_summary_when_present() {
        let info = MapMarkerInfo {
            marker_path: "/Game/Mods/Quarry/Quarry_MapMarker.Quarry_MapMarker".into(),
            map_name: "TDM_Quarry".into(),
            map_path: "/Game/Mods/Quarry/TDM_Quarry.TDM_Quarry".into(),
            loading_screen: Some("/Game/Mods/Quarry/T_Load.T_Load".into()),
            title: "The Forgotten Quarry".into(),
            subtitle: "Dust and echoes.".into(),
            gamemode: 1,
            faction: 0,
        };
        let screen = LoadingScreen::from_marker(&info).expect("texture is set");
        assert_eq!(screen.title, "The Forgotten Quarry");
        assert_eq!(screen.subtitle, "Dust and echoes.");
    }

    #[test]
    fn lookup_finds_nothing_for_a_map_without_marker_data() {
        assert!(map_marker_cache().get("/Game/Maps/Frontend/Frontend?startup").is_none());
        assert!(map_marker_cache().get("").is_none());
    }

    #[test]
    fn map_key_strips_path_then_options() {
        for (raw, expected) in [
            ("TDM_QuarryKP", "TDM_QuarryKP"),
            ("/Game/Maps/Frontend/Frontend", "Frontend"),
            ("/Game/Mods/Foo/TDM_QuarryKP?listen?Game=TDM", "TDM_QuarryKP"),
            ("TDM_QuarryKP?listen", "TDM_QuarryKP"),
            ("", ""),
            ("/Game/Maps/", ""),
            ("?listen", ""),
            ("/Game?option/Map?listen", "Map"),
            ("/Game/Maps/地图?listen", "地图"),
        ] {
            let key = normalize_map_key(raw);
            assert_eq!(key, expected);
            // Normalization borrows the input rather than allocating.
            let start = raw.as_ptr() as usize;
            let key_start = key.as_ptr() as usize;
            assert!(key_start >= start && key_start + key.len() <= start + raw.len());
        }
    }
}
