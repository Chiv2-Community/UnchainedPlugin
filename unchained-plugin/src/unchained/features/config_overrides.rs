//! Plugin policy for UE 4.25-plus [UObject::LoadConfig](https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Source/Runtime/CoreUObject/Private/UObject/Obj.cpp).
use std::cell::Cell;
#[cfg(feature = "config_overrides_verbose_hooks")]
use itertools::Itertools;
use unchained_sdk::Chivalry2::Engine::UWorld;
use unchained_sdk::Chivalry2::TBL::ATBLGameMode;
use crate::unchained::tools::hook_globals::{globals, CLI_ARGS};

thread_local! {
    /// Nested LoadConfig calls must bypass the profile override chain.
    pub static LOAD_CONFIG_REENTRY: Cell<bool> = const { Cell::new(false) };
}

#[cfg(feature = "map_profiles")]
static SERVER_SETTINGS: std::sync::OnceLock<ServerSettings> = std::sync::OnceLock::new();

// Lowercased, normalized form of /Game/Mods/AgMods/ for case-insensitive matching.
const MOD_ROOT_LOWER: &str = "/game/mods/agmods/";
const INI_OVERRIDES_DIR: &str = "ini-overrides";
const CONFIG_NAMES: [&str; 3] = ["Engine.ini", "Game.ini", "DefaultEngine.ini"];
#[cfg(feature = "map_profiles")]
const SERVER_SETTINGS_FILE: &str = "unchained.yaml";

/// One override layer below `<profile>/ini-overrides/`. Layers are applied in the order they are
/// collected, so a later layer takes precedence over an earlier one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverrideLayer {
    /// `maps/<MapName>/` keyed by the current map's leaf name.
    Map,
    /// `map-indices/<index>/` keyed by the map rotation index.
    MapIndex,
    /// `map-profiles/<profile>/` keyed by the profile name mapped to the rotation index.
    #[cfg(feature = "map_profiles")]
    MapProfile,
}

impl OverrideLayer {
    pub fn dir(self) -> &'static str {
        match self {
            Self::Map => "maps",
            Self::MapIndex => "map-indices",
            #[cfg(feature = "map_profiles")]
            Self::MapProfile => "map-profiles",
        }
    }
}

fn is_mod_config_path(path: &str) -> bool {
    CONFIG_NAMES.iter().any(|name| {
        path.get(path.len().saturating_sub(name.len())..).is_some_and(|end| end.eq_ignore_ascii_case(name))
    }) && object_path_is_mod_root(path)
}

pub fn object_path_is_mod_root(object_path: &str) -> bool {
    let mut path = object_path.replace('\\', "/");
    path.make_ascii_lowercase();
    path.contains(MOD_ROOT_LOWER)
}

pub fn build_profile_override_path(
    profile_root: &str,
    layer: OverrideLayer,
    slot: &str,
    config_name: &str,
) -> String {
    let clean_root = profile_root.trim_end_matches(['/', '\\']);
    let layer_dir = layer.dir();
    let clean_slot = slot.trim_matches(['/', '\\']);
    let clean_name = config_name.trim_matches(['/', '\\']);
    format!("{clean_root}/{INI_OVERRIDES_DIR}/{layer_dir}/{clean_slot}/{clean_name}")
        .replace('\\', "/")
}

pub fn build_override_paths(
    profile_root: &str,
    candidates: &[String],
    layers: &[(OverrideLayer, String)],
) -> Vec<String> {
    // At most three candidates per layer. Preserve precedence and first occurrence.
    let mut paths = Vec::new();
    for (layer, slot) in layers {
        for config_name in candidates {
            let path = build_profile_override_path(profile_root, *layer, slot, config_name);
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
    }

    paths
}

pub fn current_map_rotation_folder_name() -> Option<String> {
    let map = UWorld::get_current_map_name(globals().world()?)?;
    let name = map.rsplit('/').next()?.trim_matches(['/', '\\']);
    (!name.is_empty()).then(|| name.to_owned())
}

fn current_map_list_index() -> Option<i32> {
    let world = globals().world()?;
    let game_mode = unsafe { (*world).authority_game_mode.cast::<ATBLGameMode>().as_ref() }?;
    let index = game_mode.map_list_index;
    (index >= 0).then_some(index)
}

pub fn current_map_rotation_index() -> Option<String> {
    current_map_list_index().map(|index| index.to_string())
}

#[cfg(feature = "map_profiles")]
#[derive(Debug, Default, serde::Deserialize)]
pub struct ServerSettings {
    /// Rotation index -> map-profiles subfolder name.
    #[serde(default)]
    pub map_profiles: std::collections::HashMap<i32, String>,
}

#[cfg(feature = "map_profiles")]
pub fn parse_server_settings(yaml: &str) -> Result<ServerSettings, serde_yaml::Error> {
    // An empty file deserializes to null, which should mean "no settings" rather than an error.
    if yaml.trim().is_empty() {
        return Ok(ServerSettings::default());
    }
    serde_yaml::from_str(yaml)
}

#[cfg(feature = "map_profiles")]
fn server_settings(profile_root: &str) -> &'static ServerSettings {
    // Loaded once on first use. A missing or invalid file disables map-profiles instead of failing.
    SERVER_SETTINGS.get_or_init(|| {
        let clean_root = profile_root.trim_end_matches(['/', '\\']);
        let path = format!("{clean_root}/{INI_OVERRIDES_DIR}/{SERVER_SETTINGS_FILE}");
        let settings = std::fs::read_to_string(&path)
            .map_err(|e| e.to_string())
            .and_then(|yaml| parse_server_settings(&yaml).map_err(|e| e.to_string()));
        match settings {
            Ok(settings) => {
                #[cfg(feature = "config_overrides_verbose_hooks")]
                sinfo!(
                    "Loaded {} map profile(s) from {}",
                    settings.map_profiles.len(),
                    path
                );
                settings
            }
            Err(_e) => {
                #[cfg(feature = "config_overrides_verbose_hooks")]
                swarn!("⚠️ Could not load {}: {}", path, _e);
                ServerSettings::default()
            }
        }
    })
}

#[cfg(feature = "map_profiles")]
pub fn current_map_profile_name(profile_root: &str) -> Option<String> {
    // Replaces the map-indices layer: the rotation index is looked up in unchained.yaml and the
    // resulting name selects the map-profiles/<name>/ folder. Unmapped indices get no profile layer.
    let index = current_map_list_index()?;
    let profile = server_settings(profile_root).map_profiles.get(&index)?;
    let cleaned = profile.trim().trim_matches(['/', '\\']);
    (!cleaned.is_empty()).then(|| cleaned.to_string())
}

pub fn resolve_profile_override_paths_for_config(
    original_name: Option<&str>,
    object_path: Option<&str>,
) -> Vec<String> {
    let original_path = original_name.filter(|value| !value.trim().is_empty());
    let object_path = object_path.filter(|value| !value.trim().is_empty());

    if !original_path.is_some_and(is_mod_config_path) && !object_path.is_some_and(object_path_is_mod_root) {
        return vec![];
    }

    let Some(profile_root) = CLI_ARGS.get().and_then(|cli| cli.unchained_profile_location.as_deref()) else {
        #[cfg(feature = "config_overrides_verbose_hooks")]
        swarn!("⚠️ Missing unchained_profile_location, cannot resolve overrides");
        return vec![];
    };

    // Precedence (last wins): base -> maps -> map-indices | map-profiles.
    let mut layers = Vec::new();
    if let Some(map_name) = current_map_rotation_folder_name() {
        layers.push((OverrideLayer::Map, map_name));
    }
    #[cfg(not(feature = "map_profiles"))]
    if let Some(map_index) = current_map_rotation_index() {
        layers.push((OverrideLayer::MapIndex, map_index));
    }
    #[cfg(feature = "map_profiles")]
    if let Some(profile) = current_map_profile_name(profile_root) {
        layers.push((OverrideLayer::MapProfile, profile));
    }

    let paths = config_paths(profile_root, original_path.unwrap_or_default(), &layers);
    #[cfg(feature = "config_overrides_verbose_hooks")]
    log_override_summary(profile_root, original_path, object_path, &layers, &paths[1..]);
    paths
}

fn config_paths(root: &str, original: &str, layers: &[(OverrideLayer, String)]) -> Vec<String> {
    // The initial native call may have a null filename. Reload the resolved base
    // explicitly before applying overrides; never use the object name as an INI.
    let base = original.replace('\\', "/");
    let candidates = match base.rsplit('/').next().unwrap_or_default().trim() {
        "" => Vec::from(CONFIG_NAMES.map(String::from)),
        name => vec![name.to_owned()],
    };
    let mut paths = vec![base];
    paths.extend(build_override_paths(root, &candidates, layers));
    paths
}

#[cfg(feature = "config_overrides_verbose_hooks")]
fn log_override_summary(
    profile_root: &str,
    original_path: Option<&str>,
    object_path: Option<&str>,
    layers: &[(OverrideLayer, String)],
    override_paths: &[String],
) {
    // One line per mod object, and only when something is worth seeing: an override file that
    // actually exists, or a problem that prevents overrides from being resolved. Mod objects
    // without any override files on disk stay silent.
    let object = object_path.unwrap_or("<unknown object>");

    if original_path.is_none() {
        swarn!("⚠️ {object}: no base config name (filename and GetConfigName empty)");
    }
    if layers.is_empty() {
        swarn!("⚠️ {object}: no map name or rotation slot available, no overrides resolved");
        return;
    }

    let overrides_root = format!(
        "{}/{INI_OVERRIDES_DIR}/",
        profile_root
            .trim_end_matches(['/', '\\'])
            .replace('\\', "/")
    );
    let existing = override_paths
        .iter()
        .filter(|path| std::path::Path::new(path.as_str()).is_file())
        .map(|path| path.strip_prefix(overrides_root.as_str()).unwrap_or(path))
        .join(", ");

    if !existing.is_empty() {
        let slots = layers
            .iter()
            .map(|(layer, slot)| format!("{}={slot}", layer.dir()))
            .join(", ");
        sdebug!("🔀 {object} [{slots}] -> {existing}");
    }
}

#[cfg(test)]
mod tests {
    use super::{build_override_paths, build_profile_override_path, OverrideLayer};

    #[test]
    fn resolved_base_precedes_overrides_and_missing_names_use_all_fallbacks() {
        let layers = [(OverrideLayer::Map, "Quarry".into())];
        assert_eq!(super::config_paths("P", r"Saved\Game.ini", &layers), [
            "Saved/Game.ini", "P/ini-overrides/maps/Quarry/Game.ini",
        ]);
        assert_eq!(super::config_paths("P", "", &layers), [
            "", "P/ini-overrides/maps/Quarry/Engine.ini", "P/ini-overrides/maps/Quarry/Game.ini",
            "P/ini-overrides/maps/Quarry/DefaultEngine.ini",
        ]);
    }

    #[test]
    fn builds_per_map_override_path_for_engine_ini() {
        let path = build_profile_override_path(
            r"C:\Profiles\Server",
            OverrideLayer::Map,
            "TDM_QuarryKP",
            "Engine.ini",
        );
        assert_eq!(
            path,
            "C:/Profiles/Server/ini-overrides/maps/TDM_QuarryKP/Engine.ini"
        );
    }

    #[test]
    fn builds_map_index_override_path_for_game_ini() {
        let path = build_profile_override_path(
            r"C:/Profiles/Server/",
            OverrideLayer::MapIndex,
            "2",
            "Game.ini",
        );
        assert_eq!(
            path,
            "C:/Profiles/Server/ini-overrides/map-indices/2/Game.ini"
        );
    }

    #[test]
    fn override_paths_are_layer_major_and_exclude_base() {
        let candidates = vec!["Engine.ini".to_string(), "Game.ini".to_string()];
        let layers = vec![
            (OverrideLayer::Map, "TDM_QuarryKP".to_string()),
            (OverrideLayer::MapIndex, "1".to_string()),
        ];
        let paths = build_override_paths("C:/P", &candidates, &layers);
        assert_eq!(
            paths,
            vec![
                "C:/P/ini-overrides/maps/TDM_QuarryKP/Engine.ini",
                "C:/P/ini-overrides/maps/TDM_QuarryKP/Game.ini",
                "C:/P/ini-overrides/map-indices/1/Engine.ini",
                "C:/P/ini-overrides/map-indices/1/Game.ini",
            ]
        );
    }

    #[test]
    fn duplicate_map_path_does_not_skip_index_layer() {
        let candidates = vec![
            "Engine.ini".to_string(),
            "engine.ini".to_string(),
            "Engine.ini".to_string(),
        ];
        let layers = vec![
            (OverrideLayer::Map, "TDM_QuarryKP".to_string()),
            (OverrideLayer::MapIndex, "1".to_string()),
        ];
        let paths = build_override_paths("C:/P", &candidates, &layers);
        assert_eq!(
            paths,
            vec![
                "C:/P/ini-overrides/maps/TDM_QuarryKP/Engine.ini",
                "C:/P/ini-overrides/maps/TDM_QuarryKP/engine.ini",
                "C:/P/ini-overrides/map-indices/1/Engine.ini",
                "C:/P/ini-overrides/map-indices/1/engine.ini",
            ]
        );
    }

    #[cfg(feature = "map_profiles")]
    #[test]
    fn builds_map_profile_override_path() {
        let path = build_profile_override_path(
            "C:/P",
            OverrideLayer::MapProfile,
            "night_tdm",
            "Engine.ini",
        );
        assert_eq!(path, "C:/P/ini-overrides/map-profiles/night_tdm/Engine.ini");
    }

    #[cfg(feature = "map_profiles")]
    #[test]
    fn parses_server_settings_map_profiles() {
        let settings =
            super::parse_server_settings("map_profiles:\n  0: night_tdm\n  3: duel_rules\n")
                .unwrap();
        assert_eq!(
            settings.map_profiles.get(&0).map(String::as_str),
            Some("night_tdm")
        );
        assert_eq!(
            settings.map_profiles.get(&3).map(String::as_str),
            Some("duel_rules")
        );
        assert!(!settings.map_profiles.contains_key(&1));
    }

    #[cfg(feature = "map_profiles")]
    #[test]
    fn fixture_map_profile_resolves_to_existing_override() {
        // Same steps as the runtime path (yaml -> profile name -> override path), using the repo fixture.
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/test-resources/test-configs");
        let yaml = std::fs::read_to_string(format!("{root}/ini-overrides/unchained.yaml")).unwrap();
        let settings = super::parse_server_settings(&yaml).unwrap();
        let profile = settings.map_profiles.get(&1).expect("fixture maps index 1");
        let paths = build_override_paths(
            root,
            &["Engine.ini".to_string()],
            &[(OverrideLayer::MapProfile, profile.clone())],
        );
        assert_eq!(paths.len(), 1);
        assert!(
            std::path::Path::new(&paths[0]).is_file(),
            "missing {}",
            paths[0]
        );
    }

    #[cfg(feature = "map_profiles")]
    #[test]
    fn parses_empty_or_unrelated_server_settings() {
        assert!(super::parse_server_settings("")
            .unwrap()
            .map_profiles
            .is_empty());
        assert!(super::parse_server_settings("other_setting: 5\n")
            .unwrap()
            .map_profiles
            .is_empty());
    }

    #[test]
    fn accepts_mod_tree_paths() {
        let path = "/Game/Mods/AgMods/SomeMod/Config/Engine.ini";
        assert!(super::is_mod_config_path(path));
    }

    #[test]
    fn detects_mod_root_from_object_path() {
        let object_path = "/Game/Mods/AgMods/SomeMod/SomeActor.SomeActor_C";
        assert!(super::object_path_is_mod_root(object_path));
    }

    #[test]
    fn detects_nested_mod_subfolders() {
        assert!(super::object_path_is_mod_root(
            "/Game/Mods/AgMods/A/B/C/Deep.Deep_C"
        ));
        assert!(super::object_path_is_mod_root(
            "/game/mods/agmods/SomeMod/Default__SomeMod_C"
        ));
    }

    #[test]
    fn ignores_sibling_and_other_mod_folders() {
        assert!(!super::object_path_is_mod_root(
            "/Game/Mods/AgModsOther/SomeActor.SomeActor_C"
        ));
        assert!(!super::object_path_is_mod_root(
            "/Game/Mods/OtherMod/SomeActor.SomeActor_C"
        ));
    }

    #[test]
    fn ignores_non_mod_object_paths() {
        let object_path = "/Game/Maps/ExampleMap/SomeActor.SomeActor_C";
        assert!(!super::object_path_is_mod_root(object_path));
    }
}
