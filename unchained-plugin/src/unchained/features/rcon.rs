use std::{
    io::{BufRead, BufReader}, net::TcpListener, thread
};


#[cfg(feature="rcon_commands")]
pub fn handle_rcon() {
    use crate::unchained::tools::hook_globals::cli_args;
    use super::console_input::{submit_console_line, ConsoleInput};

    let port = match cli_args().rcon_port {
        Some(p) => p,
        None => return,
    };

    let listener = TcpListener::bind(("127.0.0.1", port))
        .expect("[RCON] Failed to bind to port");

    sinfo!("RCON Listening on 127.0.0.1:{port}");

    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                thread::spawn(move || {
                    let reader = BufReader::new(stream);
                    for line in reader.lines().map_while(Result::ok) {
                        let line = line.trim();
                        if line.is_empty() { continue; }

                        swarn!("RCON Received: {}", line);
                        submit_console_line(line, ConsoleInput::Rcon);
                    }
                });
            }
            Err(e) => serror!("RCON Connection failed: {e}"),
        }
    }
}
