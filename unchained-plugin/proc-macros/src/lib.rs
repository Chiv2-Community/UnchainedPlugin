use darling::{ast::NestedMeta, util::Flag, Error, FromMeta};
use proc_macro2::TokenStream;
use quote::quote;
use syn::{parse_quote, ItemStruct, LitBool, LitStr};

#[derive(FromMeta)]
#[darling(and_then = Self::validate)]
struct GameCommand {
    input: Inputs,
    rpc: Option<LitBool>,
    role: Option<LitStr>,
    #[darling(flatten)]
    clap: ClapOptions,
}

#[derive(FromMeta)]
#[darling(and_then = Self::validate)]
struct Inputs {
    any: Flag,
    console: Flag,
    server_console: Flag,
    chat: Flag,
    discord: Flag,
}

struct ClapOptions(TokenStream);

impl FromMeta for ClapOptions {
    fn from_list(items: &[NestedMeta]) -> darling::Result<Self> {
        Ok(Self(quote!(#(#items),*)))
    }
}

/// Use `input(any)` or list sources, e.g. `input(chat, console)`.
/// `console` includes `server_console`. `discord` is also available.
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
    let rpc_role = match command.role {
        Some(role) => quote!(Some(crate::unchained::commands::RpcRole::Required(#role))),
        None if command.rpc.is_some_and(|flag| flag.value) => {
            quote!(Some(crate::unchained::commands::RpcRole::Inherit))
        }
        None => quote!(None),
    };
    let ClapOptions(clap) = command.clap;
    if !clap.is_empty() {
        item.attrs.push(parse_quote!(#[command(#clap)]));
    }
    let input = command.input;
    let sources = if input.any.is_present() {
        quote!(crate::unchained::commands::CommandSource::ALL)
    } else {
        let console = input.console.is_present();
        let variants = [
            (console || input.server_console.is_present(), quote!(ServerConsole)),
            (console, quote!(ClientConsole)),
            (input.chat.is_present(), quote!(GameChat)),
            (input.discord.is_present(), quote!(Discord)),
        ];
        let selected = variants
            .into_iter()
            .filter_map(|(enabled, source)| enabled.then_some(source));
        quote!(&[#(crate::unchained::commands::CommandSource::#selected),*])
    };
    let args = &item.ident;
    Ok(quote! {
        #item
        impl crate::unchained::commands::CommandArgs for #args {
            const DECLARATION: crate::unchained::commands::CommandDeclaration =
            crate::unchained::commands::CommandDeclaration {
                name: || <#args as ::clap::CommandFactory>::command().get_name().to_owned(),
                command_type: ::std::any::TypeId::of::<#args>(),
                sources: #sources,
                rpc: #rpc_role,
            };
        }
        ::inventory::submit! {
            <#args as crate::unchained::commands::CommandArgs>::DECLARATION
        }
    })
}

impl GameCommand {
    fn validate(self) -> darling::Result<Self> {
        if let Some(role) = &self.role {
            if self.rpc.as_ref().is_some_and(|flag| !flag.value) {
                return Err(Error::custom("Role-based command restrictions are only valid for RPCs").with_span(role));
            }
            let name = role.value();
            if name.trim().is_empty() || name.contains('\0') {
                return Err(Error::custom("expected a nonempty role without NUL characters").with_span(role));
            }
        }
        Ok(self)
    }
}

impl Inputs {
    fn validate(self) -> darling::Result<Self> {
        let named = [self.console, self.server_console, self.chat, self.discord];
        match (self.any.is_present(), named.iter().any(Flag::is_present)) {
            (false, false) => Err(Error::custom("input list cannot be empty")),
            (true, true) => Err(Error::custom("any cannot be combined with named inputs")),
            _ => Ok(self),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use test_case::test_case;

    #[test_case(quote!(name = "test"); "missing input")]
    #[test_case(quote!(input(chat, chat)); "duplicate source")]
    #[test_case(quote!(input(unknown)); "unknown source")]
    #[test_case(quote!(input()); "empty input")]
    #[test_case(quote!(input(any, chat)); "mixed wildcard")]
    #[test_case(quote!(input(chat = false)); "input must be a flag")]
    #[test_case(quote!(input(any), rpc = true, rpc = false); "conflicting rpc flags")]
    #[test_case(quote!(input(any), rpc = false, role = "admin"); "local role")]
    #[test_case(quote!(input(any), role = "  "); "blank role")]
    #[test_case(quote!(input(any), role = "admin\0"); "nul in role")]
    fn rejects_invalid_declaration(args: TokenStream) {
        let items = NestedMeta::parse_meta_list(args).unwrap();
        assert!(GameCommand::from_list(&items).is_err());
    }
}
