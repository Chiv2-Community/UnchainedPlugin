use proc_macro2::TokenStream;
use quote::quote;
use syn::{parse::Parser, punctuated::Punctuated, Error, Expr, ExprLit, ItemStruct, Lit, Meta, Token};

pub(crate) fn expand(args: TokenStream, item: TokenStream) -> syn::Result<TokenStream> {
    let mut item: ItemStruct = syn::parse2(item)?;
    let parse_args = Punctuated::<Meta, Token![,]>::parse_terminated;
    let options = parse_args.parse2(args)?;
    let mut console = false;
    let mut chat = false;
    let mut discord = false;
    let mut server_console = false;
    let mut clap = Vec::new();
    let mut rpc = None;
    let mut role = None;
    for option in options {
        if option.path().is_ident("input") {
            if chat || console || discord || server_console {
                return Err(Error::new_spanned(option, "duplicate input setting"));
            }
            let value = &option.require_name_value()?.value;
            if matches!(value, Expr::Path(path) if path.path.is_ident("any")) {
                console = true;
                chat = true;
                discord = true;
                server_console = true;
                continue;
            }
            let Expr::Array(inputs) = value else {
                return Err(Error::new_spanned(
                    option,
                    "expected input = any or a list of chat, console, server_console, or discord",
                ));
            };
            if inputs.elems.is_empty() {
                return Err(Error::new_spanned(inputs, "input list cannot be empty"));
            }
            for input in &inputs.elems {
                let enabled = match input {
                    Expr::Path(p) if p.path.is_ident("chat") => &mut chat,
                    Expr::Path(p) if p.path.is_ident("console") => &mut console,
                    Expr::Path(p) if p.path.is_ident("server_console") => &mut server_console,
                    Expr::Path(p) if p.path.is_ident("discord") => &mut discord,
                    _ => {
                        return Err(Error::new_spanned(
                            input,
                            "expected chat, console, server_console, or discord",
                        ))
                    }
                };
                if *enabled {
                    return Err(Error::new_spanned(input, "duplicate command input"));
                }
                *enabled = true;
            }
            continue;
        }
        if option.path().is_ident("rpc") || option.path().is_ident("role") {
            let Meta::NameValue(value) = &option else {
                return Err(Error::new_spanned(option, "expected a literal value"));
            };
            let Expr::Lit(ExprLit { lit, .. }) = &value.value else {
                return Err(Error::new_spanned(value, "expected a literal value"));
            };
            if value.path.is_ident("rpc") {
                let Lit::Bool(flag) = lit else {
                    return Err(Error::new_spanned(lit, "rpc must be true or false"));
                };
                if rpc.replace(flag.value).is_some() {
                    return Err(Error::new_spanned(value, "duplicate rpc setting"));
                }
            } else {
                let Lit::Str(name) = lit else {
                    return Err(Error::new_spanned(lit, "role must be a string"));
                };
                if name.value().contains('\0') {
                    return Err(Error::new_spanned(name, "role cannot contain a NUL character"));
                }
                if name.value().trim().is_empty() || role.replace(name.clone()).is_some() {
                    return Err(Error::new_spanned(name, "expected one nonempty role"));
                }
            }
        } else {
            clap.push(option);
        }
    }
    if !chat && !console && !discord && !server_console {
        return Err(Error::new_spanned(&item.ident, "missing input setting"));
    }
    if rpc == Some(false) && role.is_some() {
        return Err(Error::new_spanned(&item.ident, "a role requires server RPC execution"));
    }
    let rpc = match role {
        Some(name) => quote!(Some(crate::unchained::commands::RpcRole::Required(#name))),
        None if rpc == Some(true) => quote!(Some(crate::unchained::commands::RpcRole::Inherit)),
        None => quote!(None),
    };
    if !clap.is_empty() {
        item.attrs.push(syn::parse_quote!(#[command(#(#clap),*)]));
    }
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
