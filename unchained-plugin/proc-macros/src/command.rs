use darling::{ast::NestedMeta, Error, FromMeta};
use proc_macro2::TokenStream;
use quote::quote;
use syn::{Expr, ItemStruct, LitBool, LitStr, Meta};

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

pub(crate) fn expand(args: TokenStream, item: TokenStream) -> darling::Result<TokenStream> {
    let mut item: ItemStruct = syn::parse2(item)?;
    let command = GameCommand::from_list(&NestedMeta::parse_meta_list(args)?)?;
    let rpc = match (command.rpc.map(|flag| flag.value), command.role) {
        (Some(false), Some(role)) => {
            return Err(Error::custom("a role requires server RPC execution").with_span(&role));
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
        item.attrs.push(syn::parse_quote!(#[command(#clap)]));
    }
    let Inputs {
        console,
        server_console,
        chat,
        discord,
    } = command.input;
    let server_console = server_console || console;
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
                rpc: #rpc,
            }
        }
    })
}

fn parse_inputs(meta: &Meta) -> darling::Result<Inputs> {
    let value = &meta.require_name_value()?.value;
    if matches!(value, Expr::Path(path) if path.path.is_ident("any")) {
        return Ok(Inputs {
            console: true,
            server_console: true,
            chat: true,
            discord: true,
        });
    }
    let Expr::Array(array) = value else {
        return Err(Error::custom("expected input = any or an input list").with_span(value));
    };
    if array.elems.is_empty() {
        return Err(Error::custom("input list cannot be empty").with_span(array));
    }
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
