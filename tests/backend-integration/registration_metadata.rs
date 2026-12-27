use crate as unchained;

#[path = "../../unchained-plugin/src/unchained/features/mod_metadata.rs"]
pub mod features;

#[path = "../../unchained-plugin/src/unchained/features/server_browser/server_metadata.rs"]
pub mod server_metadata;

use test_case::test_case;

fn status(has_active_mod: bool) -> server_metadata::ServerStatus {
    let active_mod = features::Mod {
        name: "Active mod".into(),
        organization: "Community".into(),
        version: "1.2.3".into(),
        object_path: "/Game/Private/ActiveMod".into(),
    };
    server_metadata::ServerStatus {
        name: "Server".into(),
        description: "Description".into(),
        password_protected: true,
        current_map: "FFA_Courtyard".into(),
        player_count: 12,
        max_players: 64,
        all_mods: vec![features::Mod {
            name: "Inactive mod".into(),
            ..active_mod.clone()
        }],
        active_mods: if has_active_mod {
            vec![active_mod]
        } else {
            Vec::new()
        },
    }
}

#[test_case(false; "explicit_empty_mod_list_clears_published_mods")]
#[test_case(true; "only_active_mods_are_published")]
fn update_maps_public_metadata(has_active_mod: bool) {
    let status = status(has_active_mod);
    let expected_mods = if has_active_mod {
        vec![server_browser_client::models::Mod::new(
            "Active mod".into(),
            "Community".into(),
            "1.2.3".into(),
        )]
    } else {
        Vec::new()
    };
    assert_eq!(
        status.update_request(),
        server_browser_client::models::UpdateRegisteredServer {
            player_count: 12,
            max_players: 64,
            current_map: "FFA_Courtyard".into(),
            mods: Some(expected_mods),
        }
    );
}

#[test_case(None, false; "no_local_address_or_password")]
#[test_case(Some("127.0.0.1"), true; "ipv4_address_and_password")]
#[test_case(Some("2001:db8::1"), false; "ipv6_address_without_password")]
fn request_maps_registration_metadata(local_ip: Option<&str>, password_protected: bool) {
    use server_browser_client::models::{Chivalry2Ports, Mod, ServerRegistrationRequest};

    let mut status = status(true);
    status.password_protected = password_protected;
    let request = status.registration_request(
        Chivalry2Ports::new(9000, 3000, 7000),
        local_ip.map(str::to_owned),
        true,
    );
    assert_eq!(
        request,
        ServerRegistrationRequest {
            unlisted: None,
            ports: Chivalry2Ports::new(9000, 3000, 7000),
            name: "Server".into(),
            description: "Description".into(),
            password_protected: Some(password_protected),
            current_map: "FFA_Courtyard".into(),
            player_count: 12,
            max_players: 64,
            local_ip_address: local_ip.map(str::to_owned),
            mods: Some(vec![Mod::new(
                "Active mod".into(),
                "Community".into(),
                "1.2.3".into()
            )]),
        }
    );
}

#[test]
fn private_registration_sets_unlisted() {
    let ports = server_browser_client::models::Chivalry2Ports::new(9000, 3000, 7000);
    assert_eq!(status(true).registration_request(ports, None, false).unlisted, Some(true));
}

#[test_case(Some(8000), 9000, 3000, 7000, [8000, 3000, 7000]; "a2s_port_wins")]
#[test_case(None, 9000, 3000, 7000, [9000, 3000, 7000]; "configured_port_fallback")]
#[test_case(None, 7777, 3075, 7071, [7777, 3075, 7071]; "cli_defaults_preserved")]
#[test_case(Some(0), 9000, 0, 0, [0, 0, 0]; "explicit_zero_preserved")]
fn advertised_ports_prefer_a2s_game_port_over_configuration(
    a2s_game_port: Option<u16>,
    configured_game_port: u16,
    ping_port: u16,
    query_port: u16,
    expected: [i32; 3],
) {
    let ports =
        server_metadata::ports(a2s_game_port, configured_game_port, ping_port, query_port);
    assert_eq!([ports.game, ports.ping, ports.a2s], expected);
}

#[test_case(12, 64, false, (12, 64); "normal_host_preserves_counts")]
#[test_case(12, 64, true, (11, 63); "headless_host_excluded")]
#[test_case(1, 64, true, (0, 63); "headless_host_only")]
#[test_case(0, 0, true, (0, 0); "empty_headless_response_does_not_underflow")]
#[test_case(0, 0, false, (0, 0); "empty_normal_response")]
#[test_case(255, 255, false, (255, 255); "full_a2s_range_preserved")]
fn advertised_player_counts(players: u8, max_players: u8, headless: bool, expected: (i32, i32)) {
    assert_eq!(
        server_metadata::player_counts(players, max_players, headless),
        expected,
    );
}
