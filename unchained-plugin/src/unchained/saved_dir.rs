use std::path::{Path, PathBuf};

/// The game's per-profile Saved folder under LOCALAPPDATA.
pub(crate) fn for_profile(suffix: Option<&str>) -> Option<PathBuf> {
    in_base(&PathBuf::from(std::env::var_os("LOCALAPPDATA")?), suffix)
}

fn in_base(base: &Path, suffix: Option<&str>) -> Option<PathBuf> {
    let name = match suffix {
        None => "Saved".into(),
        Some(s)
            if !s.is_empty()
                && !s.ends_with(['.', ' '])
                && !s.chars().any(|c| c.is_control() || r#"<>:"/\|?*"#.contains(c)) =>
        {
            format!("Saved_{s}")
        }
        Some(_) => return None,
    };
    Some(base.join("Chivalry 2").join(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_game_profiles() {
        let base = Path::new("local");
        let game = base.join("Chivalry 2");
        assert_eq!(in_base(base, None), Some(game.join("Saved")));
        assert_eq!(in_base(base, Some("Server A")), Some(game.join("Saved_Server A")));
        assert_eq!(in_base(base, Some(r"..\other")), None);
    }
}
