mod connections;
#[cfg(feature = "server_registration")]
mod validated_identity;

fn report_rejection(phase: &str, reason: &str, error: Option<&mut unchained_sdk::Chivalry2::Engine::FString>) {
    swarn!("{phase} admission rejected: {reason}");
    if let Some(error) = error {
        *error = reason.into();
    }
}

#[cfg(feature = "server_registration")]
fn merge_inactive_players<T: Eq>(original: impl Iterator<Item = (T, bool)>, mut native: Vec<T>) -> Vec<T> {
    let mut merged = Vec::new();
    for (state, visible) in original {
        if let Some(index) = native.iter().position(|entry| entry == &state) {
            native.remove(index);
        } else if visible {
            continue; // Native removed this state during lookup.
        }
        merged.push(state);
    }
    merged.append(&mut native); // New states are newer than every survivor.
    merged
}

#[cfg(all(test, feature = "server_registration"))]
mod tests {
    use super::merge_inactive_players;

    #[test]
    fn lookup_miss_keeps_oldest_foreign_state_first() {
        let original = [('B', false), ('A', true)];
        assert_eq!(merge_inactive_players(original.into_iter(), vec!['A']), ['B', 'A']);
    }

    #[test]
    fn lookup_hit_preserves_survivors_then_native_additions() {
        let original = [('A', true), ('B', false), ('C', true), ('D', false), ('E', true)];
        let native = vec!['E', 'A', 'F', 'G'];
        assert_eq!(
            merge_inactive_players(original.into_iter(), native),
            ['A', 'B', 'D', 'E', 'F', 'G']
        );
    }
}
