use darling::{ast::NestedMeta, Error, FromMeta};
use proc_macro2::TokenStream;
use quote::quote;
use syn::{parse_quote, Expr, ItemStruct, LitBool, LitStr, Meta};

#[derive(FromMeta)]
struct GameCommand {
    #[darling(with = "parse_inputs")]
    input: Inputs,
    rpc: Option<LitBool>,
    role: Option<LitStr>,
    #[darling(flatten)]
    clap: ClapOptions,
}

#[derive(Default, FromMeta)]
#[darling(default)]
struct Inputs {
    console: bool,
    server_console: bool,
    chat: bool,
    discord: bool,
}

struct ClapOptions(TokenStream);

impl FromMeta for ClapOptions {
    fn from_list(items: &[NestedMeta]) -> darling::Result<Self> {
        Ok(Self(quote!(#(#items),*)))
    }
}

/// Expose a Clap argument struct to `input = any` or a list of `chat`, `console`, `server_console`, and `discord`.
/// Place before `derive(Parser)`.
#[proc_macro_attribute]
pub fn game_command(args: proc_macro::TokenStream, item: proc_macro::TokenStream) -> proc_macro::TokenStream {
    expand(args.into(), item.into())
        .unwrap_or_else(Error::write_errors)
        .into()
}

fn expand(args: TokenStream, item: TokenStream) -> darling::Result<TokenStream> {
    let mut item: ItemStruct = syn::parse2(item)?;
    let command = GameCommand::from_list(&NestedMeta::parse_meta_list(args)?)?;
    let rpc_role = match (command.rpc.map(|flag| flag.value), command.role) {
        (Some(false), Some(role)) => {
            return Err(Error::custom("Role-based command restrictions are only valid for RPCs").with_span(&role));
        }
        (_, Some(role)) => {
            let name = role.value();
            if name.trim().is_empty() || name.contains('\0') {
                return Err(Error::custom("expected a nonempty role without NUL characters").with_span(&role));
            }
            quote!(Some(crate::unchained::commands::RpcRole::Required(#role)))
        }
        (Some(true), None) => quote!(Some(crate::unchained::commands::RpcRole::Inherit)),
        (_, None) => quote!(None),
    };
    let ClapOptions(clap) = command.clap;
    if !clap.is_empty() {
        item.attrs.push(parse_quote!(#[command(#clap)]));
    }
    let Inputs {
        console,
        server_console,
        chat,
        discord,
    } = command.input;
    let server_console = console || server_console;
    let args = &item.ident;
    Ok(quote! {
        #item
        ::inventory::submit! {
            crate::unchained::commands::CommandDeclaration {
                name: || <#args as ::clap::CommandFactory>::command().get_name().to_owned(),
                args: ::std::any::TypeId::of::<#args>,
                sources: crate::unchained::commands::CommandSources {
                    console: #console,
                    server_console: #server_console,
                    chat: #chat,
                    discord: #discord,
                },
                rpc: #rpc_role,
            }
        }
    })
}

fn parse_inputs(meta: &Meta) -> darling::Result<Inputs> {
    let value = &meta.require_name_value()?.value;
    let array = match value {
        Expr::Path(path) if path.path.is_ident("any") => &parse_quote!([console, chat, discord]),
        Expr::Array(array) if array.elems.is_empty() => {
            return Err(Error::custom("input list cannot be empty").with_span(array))
        }
        Expr::Array(array) => array,
        _ => return Err(Error::custom("expected input = any or an input list").with_span(value)),
    };
    let mut inputs = Vec::new();
    for expr in &array.elems {
        let Expr::Path(path) = expr else {
            return Err(Error::custom("expected a command input name").with_span(expr));
        };
        inputs.push(NestedMeta::Meta(Meta::Path(path.path.clone())));
    }
    Inputs::from_list(&inputs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use test_case::test_case;

    #[test_case(quote!(name = "test"); "missing input")]
    #[test_case(quote!(input = [chat, chat]); "duplicate source")]
    #[test_case(quote!(input = [unknown]); "unknown source")]
    #[test_case(quote!(input = []); "empty input")]
    #[test_case(quote!(input = any, rpc = true, rpc = false); "conflicting rpc flags")]
    #[test_case(quote!(input = any, rpc = false, role = "admin"); "local role")]
    #[test_case(quote!(input = any, role = "admin\0"); "nul in role")]
    fn rejects_invalid_declaration(args: TokenStream) {
        let item = quote!(
            struct Args;
        );
        assert!(expand(args, item).is_err());
    }
}
