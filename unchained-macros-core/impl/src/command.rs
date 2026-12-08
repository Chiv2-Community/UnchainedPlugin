use proc_macro2::TokenStream;
use quote::quote;
use syn::{parse::Parser, punctuated::Punctuated, Error, Expr, ExprLit, ItemStruct, Lit, Meta, Token};

pub(crate) fn expand(args: TokenStream, item: TokenStream) -> syn::Result<TokenStream> {
    let mut item: ItemStruct = syn::parse2(item)?;
    let parse_args = Punctuated::<Meta, Token![,]>::parse_terminated;
    let options = parse_args.parse2(args)?;
    let mut console = false;
    let mut chat = false;
    let mut clap = Vec::new();
    let mut rpc = None;
    let mut role = None;
    for option in options {
        if option.path().is_ident("input") {
            if chat || console {
                return Err(Error::new_spanned(option, "duplicate input setting"));
            }
            let Expr::Array(inputs) = &option.require_name_value()?.value else {
                return Err(Error::new_spanned(
                    option,
                    "expected input = [chat, console] or a single-entry list",
                ));
            };
            if inputs.elems.is_empty() {
                return Err(Error::new_spanned(inputs, "input must include chat or console"));
            }
            for input in &inputs.elems {
                let enabled = match input {
                    Expr::Path(p) if p.path.is_ident("chat") => &mut chat,
                    Expr::Path(p) if p.path.is_ident("console") => &mut console,
                    _ => return Err(Error::new_spanned(input, "expected chat or console")),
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
                if name.value().trim().is_empty() || role.replace(name.clone()).is_some() {
                    return Err(Error::new_spanned(name, "expected one nonempty role"));
                }
            }
        } else {
            clap.push(option);
        }
    }
    if !chat && !console {
        return Err(Error::new_spanned(&item.ident, "missing input list"));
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
    let args = &item.ident;
    Ok(quote! {
        #item
        ::inventory::submit! {
            crate::unchained::commands::CommandDeclaration {
                args: ::std::any::TypeId::of::<#args>,
                console: #console,
                chat: #chat,
                rpc: #rpc,
            }
        }
    })
}
