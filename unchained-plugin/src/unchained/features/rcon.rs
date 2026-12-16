use std::{io::BufReader, net::TcpListener, thread};
use super::console_input::ConsoleInput;

pub(super) fn listen(port: u16) {
    let listener = match TcpListener::bind(("127.0.0.1", port)) {
        Ok(listener) => listener,
        Err(error) => {
            serror!("Cannot bind RCON on 127.0.0.1:{port}: {error}");
            return;
        }
    };
    sinfo!("RCON listening on 127.0.0.1:{port}");
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                thread::spawn(move || ConsoleInput::Rcon.read_lines(BufReader::new(stream)));
            }
            Err(error) => serror!("RCON connection failed: {error}"),
        }
    }
}
