//! Print ListPlayers in the invoking game console, system log, and clipboard.
use tabled::{
    builder::Builder,
    settings::{Alignment, Padding, Style},
};
use unchained_sdk::Chivalry2::{
    Engine::{
        AActor, APlayerController, ENetMode, FName, FString, FWindowsPlatformApplicationMisc, UIpConnection,
        UIpNetDriver, ULocalPlayer, UObjectType, UWorld,
    },
    TBL::{ATBLGameState, ATBLPlayerController, ATBLPlayerState},
};

#[unchained_macros_core::bind_func_detour(ATBLPlayerController::ListPlayers)]
unsafe fn list_players(controller: *mut ATBLPlayerController) {
    let controller = controller.cast::<APlayerController>();
    let Some(invoker) = APlayerController::from_ptr(controller) else {
        return;
    };
    let output = player_output(UWorld::from_ptr(invoker.base.GetWorld()));
    if ULocalPlayer::from_ptr(invoker.player).is_some() {
        for line in output.lines() {
            // Bypass chat capture; player IDs and IPs belong only in the local console.
            controller.ClientMessage(&mut FString::from(line), FName::default(), 0.0);
        }
    }
    for line in output.lines() {
        // Log locally; the broadcast bus also distributes to game chat and Discord.
        sinfo!(target: "chat_log::system::sender", chat = "ServerSay", faction = "System", label = "SYSTEM",
            chat_kind = "system", source = "Native", sender = "Console Output";
            "{}", line);
    }
    let text: Vec<u16> = output.encode_utf16().chain(Some(0)).collect();
    FWindowsPlatformApplicationMisc::ClipboardCopy(text.as_ptr());
}

unsafe fn player_output(world: Option<&UWorld>) -> String {
    let include_ips = world.is_some_and(|world| {
        matches!(
            (world as *const UWorld).InternalGetNetMode(),
            ENetMode::DEDICATED_SERVER | ENetMode::LISTEN_SERVER
        )
    });
    let state = world.and_then(|world| ATBLGameState::from_ptr(world.game_state));
    let name = match state {
        Some(state) => {
            // Native FText::ToString rebuilds text before consulting its data vtable.
            state.server_name.ToString().to_string()
        }
        None => "no server name".into(),
    };
    let address = world
        .and_then(|world| {
            let driver = UIpNetDriver::from_ptr(world.net_driver)?;
            let address = if driver.base.server_connection.is_null() {
                driver.local_addr
            } else {
                UIpConnection::from_ptr(driver.base.server_connection)?.remote_addr
            };
            Some(address.as_ref()?.to_native_string(true))
        })
        .unwrap_or_default();
    let rows: Vec<Row> = state
        .map(|state| state.player_array.as_slice())
        .unwrap_or_default()
        .iter()
        .filter_map(|player| ATBLPlayerState::from_ptr(*player))
        .filter(|player| !player.base.is_bot())
        .map(|player| {
            [
                player.base.get_player_name(),
                player.playfab_oss_unique_id.to_native_string().unwrap_or_default(),
                player.base.unique_id.to_native_string().unwrap_or_default(),
                player.player_score.to_string(),
                player.kills.to_string(),
                player.deaths.to_string(),
                format!("{} ms", u32::from(player.base.ping) * 4),
                if include_ips {
                    player_ip(player).unwrap_or_default()
                } else {
                    String::new()
                },
            ]
        })
        .collect();
    format!("{}\n{}", server_header(&name, &address), render(&rows, include_ips))
}

unsafe fn player_ip(player: &ATBLPlayerState) -> Option<String> {
    let actor: &AActor = &player.base.base.base;
    let controller = APlayerController::from_ptr(actor.owner)?;
    let connection = UIpConnection::from_ptr(controller.player)?;
    Some(connection.remote_addr.as_ref()?.to_native_string(false))
}

fn server_header(name: &str, address: &str) -> String {
    format!("ServerName - {} {address}", single_line(name))
}

const HEADERS: [&str; 8] = [
    "Name",
    "PlayFabPlayerId",
    "UniqueNetId",
    "Score",
    "Kills",
    "Deaths",
    "Ping",
    "IP",
];

type Row = [String; HEADERS.len()];

// A cell must stay on one line; names are data, never format strings.
fn cell(value: &str) -> String {
    if value.is_empty() {
        return "NULL".into();
    }
    single_line(value)
}

fn single_line(value: &str) -> String {
    value.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

fn render(rows: &[Row], include_ips: bool) -> String {
    let column_count = if include_ips { HEADERS.len() } else { HEADERS.len() - 1 };
    let mut builder = Builder::default();
    builder.push_record(HEADERS[..column_count].iter().copied());
    for row in rows {
        builder.push_record(row[..column_count].iter().map(|value| cell(value)));
    }
    let mut table = builder.build();
    table.with((Style::blank(), Alignment::left(), Padding::new(0, 1, 0, 0)));
    format!("{table}\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(values: [&str; HEADERS.len()]) -> Row {
        values.map(str::to_owned)
    }

    fn assert_cells(output: &str, expected: &[Row], include_ips: bool) {
        let columns = if include_ips { HEADERS.len() } else { HEADERS.len() - 1 };
        let expected: Vec<Row> = std::iter::once(HEADERS.map(str::to_owned))
            .chain(expected.iter().cloned())
            .collect();
        let lines: Vec<_> = output.lines().collect();
        assert_eq!(lines.len(), expected.len());
        for (line, row) in lines.iter().zip(&expected) {
            let mut cursor = 0;
            for value in &row[..columns] {
                assert!(!value.is_empty(), "every cell must contain a value");
                let start = cursor
                    + line[cursor..]
                        .find(value)
                        .expect("cell data must be present in column order");
                assert!(
                    line[cursor..start].chars().all(|c| c == ' '),
                    "unexpected data between cells"
                );
                cursor = start + value.len();
            }
            assert!(
                line[cursor..].chars().all(|c| c == ' '),
                "unexpected data after the last column"
            );
        }
    }

    #[test]
    fn server_name_cannot_split_the_header_or_truncate_clipboard_text() {
        assert_eq!(
            server_header("Test\nServer\0EU", "localhost:7777"),
            "ServerName - Test Server EU localhost:7777"
        );
    }

    #[test]
    fn empty_list_keeps_headers() {
        for include_ips in [false, true] {
            assert_cells(&render(&[], include_ips), &[], include_ips);
        }
    }

    #[test]
    fn unicode_percent_and_duplicate_names_are_preserved() {
        let rows = [
            row(["玩家 %s", "epic", "id", "501", "23", "4", "96 ms", "192.0.2.1"]),
            row(["玩家 %s", "NULL", "NULL", "0", "0", "0", "0 ms", "NULL"]),
            row(["e\u{301}", "steam", "other", "1", "2", "3", "4 ms", "2001:db8::1"]),
        ];
        assert_cells(&render(&rows, true), &rows, true);
    }

    #[test]
    fn controls_cannot_inject_rows_or_break_spacing() {
        let rows = [row([
            "A\nB\rC\tD\0",
            "NULL",
            "NULL",
            "-1",
            "2",
            "3",
            "8 ms",
            "192.0.2.1",
        ])];
        let expected = [row(["A B C D ", "NULL", "NULL", "-1", "2", "3", "8 ms", "192.0.2.1"])];
        assert_cells(&render(&rows, true), &expected, true);
    }

    #[test]
    fn empty_cells_have_explicit_values() {
        let rows = [row(["", "", "", "0", "0", "0", "0 ms", ""])];
        let expected = [row(["NULL", "NULL", "NULL", "0", "0", "0", "0 ms", "NULL"])];
        assert_cells(&render(&rows, true), &expected, true);
    }

    #[test]
    fn clients_do_not_get_an_ip_column() {
        let rows = [row(["Player", "epic", "id", "1", "2", "3", "4 ms", "2001:db8::1"])];
        assert_cells(&render(&rows, false), &rows, false);
    }
}
