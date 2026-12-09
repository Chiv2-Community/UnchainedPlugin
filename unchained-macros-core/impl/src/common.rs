use proc_macro2::Span;
use syn::parse::{Parse, ParseStream};
use syn::Path;

pub(crate) struct CallbackArguments {
    pub target: Path,
    pub condition: syn::Expr,
}

pub(crate) fn fresh_local(signature: &syn::Signature, role: &str) -> syn::Ident {
    let mut name = format!("__unchained_{role}");

    while signature.ident == name
        || signature.inputs.iter().any(|input| {
            matches!(input,
        syn::FnArg::Typed(arg) if matches!(&*arg.pat, syn::Pat::Ident(pat) if pat.ident == name))
        })
    {
        name.push('_');
    }

    syn::Ident::new(&name, Span::mixed_site())
}

impl Parse for CallbackArguments {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let target: Path = input.parse()?;
        if target.segments.len() < 2 || target.segments.iter().any(|s| !s.arguments.is_empty()) {
            return Err(syn::Error::new_spanned(
                target,
                "callback target must be a non-generic Type::method path",
            ));
        }

        if !input.is_empty() {
            input.parse::<syn::Token![,]>()?;
        }

        let condition = if input.is_empty() {
            syn::parse_quote!(|| true)
        } else {
            let expr: syn::Expr = input.parse()?;

            input.parse::<Option<syn::Token![,]>>()?;

            match expr {
                syn::Expr::Closure(_) => expr,
                _ => syn::parse_quote!(|| (#expr)()),
            }
        };

        Ok(Self { target, condition })
    }
}

pub(crate) use unchained_macros_support::{cfg_attributes, is_binding_attribute};

pub(crate) fn resolver_path(resolver: Path) -> syn::Result<Path> {
    if resolver.segments.iter().any(|segment| !segment.arguments.is_empty()) {
        return Err(syn::Error::new_spanned(
            &resolver,
            "resolver paths cannot have generic arguments",
        ));
    }

    Ok(resolver)
}
