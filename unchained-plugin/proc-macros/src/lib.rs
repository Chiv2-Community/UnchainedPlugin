use proc_macro::TokenStream;

mod command;

/// Expose a Clap argument struct to `input = any` or a list drawn from `chat`, `console`, `server_console`, and `discord`.
/// Place before `derive(Parser)`.
#[proc_macro_attribute]
pub fn game_command(args: TokenStream, item: TokenStream) -> TokenStream {
    command::expand(args.into(), item.into())
        .unwrap_or_else(darling::Error::write_errors)
        .into()
}
