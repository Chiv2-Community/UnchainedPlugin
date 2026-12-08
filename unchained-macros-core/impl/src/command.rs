use proc_macro2::TokenStream;
use quote::quote;
use syn::{parse::Parser, punctuated::Punctuated, Error, Expr, ExprLit, ItemStruct, Lit, Meta, Token};

pub(crate) fn expand(surface: &str, args: TokenStream, item: TokenStream) -> syn::Result<TokenStream> {
    let mut item: ItemStruct = syn::parse2(item)?;
    let parse_args = Punctuated::<Meta, Token![,]>::parse_terminated;
    let mut options = parse_args.parse2(args)?;
    let mut console = surface == "console_command";
    let mut chat = !console;
    let mut retained = Vec::new();
    for attr in item.attrs {
        let other = attr.path().segments.last().map(|segment| &segment.ident);
        let enabled = match other {
            Some(name) if name == "console_command" => &mut console,
            Some(name) if name == "chat_command" => &mut chat,
            _ => {
                retained.push(attr);
                continue;
            }
        };
        if *enabled {
            return Err(Error::new_spanned(attr, "duplicate command surface"));
        }
        *enabled = true;
        if !matches!(attr.meta, Meta::Path(_)) {
            options.extend(attr.parse_args_with(parse_args)?);
        }
    }
    item.attrs = retained;
    let mut clap = Vec::new();
    let mut rpc = None;
    let mut role = None;
    for option in options {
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
    if rpc == Some(false) && role.is_some() {
        return Err(Error::new_spanned(&item.ident, "a role requires server RPC execution"));
    }
    let rpc = rpc.unwrap_or(role.is_some());
    let role = role.map_or(quote!(None), |name| quote!(Some(#name)));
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
                role: #role,
            }
        }
    })
}
