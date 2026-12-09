use proc_macro2::TokenStream;
use quote::quote;
use syn::{ImplItemFn, Type};

pub(super) struct Rpc {
    pub with_validation: bool,
    arity: usize,
}

impl Rpc {
    pub fn take(method: &mut ImplItemFn) -> syn::Result<Option<Self>> {
        let Some(index) = method.attrs.iter().position(|a| a.path().is_ident("kismet_rpc")) else {
            return Ok(None);
        };
        let attr = method.attrs.remove(index);
        let with_validation = validation_option(&attr)?;
        if method
            .attrs
            .iter()
            .any(|a| a.path().is_ident("dummy") || a.path().is_ident("kismet_rpc"))
            || method.sig.ident.to_string().ends_with("_Implementation")
        {
            return Err(syn::Error::new_spanned(
                attr,
                "use #[kismet_rpc] once on the registered RPC name",
            ));
        }
        validate_signature(method)?;
        Ok(Some(Self {
            with_validation,
            arity: method.sig.inputs.len() - 1,
        }))
    }

    pub fn resolver_check(&self) -> TokenStream {
        let Self { arity, with_validation } = self;
        quote!(.with_rpc(#arity, #with_validation))
    }
}

fn validation_option(attr: &syn::Attribute) -> syn::Result<bool> {
    if matches!(attr.meta, syn::Meta::Path(_)) {
        return Ok(false);
    }
    let mut with_validation_opt = None;
    attr.parse_nested_meta(|meta| {
        if !meta.path.is_ident("with_validation") {
            return Err(meta.error("unknown kismet_rpc option; supported option: with_validation"));
        }
        if with_validation_opt.is_some() {
            return Err(meta.error("duplicate with_validation option"));
        }
        with_validation_opt = Some(meta.value()?.parse::<syn::LitBool>()?.value);
        Ok(())
    })?;
    Ok(with_validation_opt.unwrap_or(false))
}

fn validate_signature(method: &ImplItemFn) -> syn::Result<()> {
    let sig = &method.sig;
    let receiver = sig
        .receiver()
        .ok_or_else(|| syn::Error::new_spanned(sig, "RPC requires self: *mut Self"))?;
    let mutable_self = matches!(receiver.ty.as_ref(), Type::Ptr(ptr) if ptr.mutability.is_some()
        && matches!(ptr.elem.as_ref(), Type::Path(path) if path.path.is_ident("Self")));
    // Core validates the native declaration. Only the receiver and void return are RPC-specific.
    let returns_void = match &sig.output {
        syn::ReturnType::Default => true,
        syn::ReturnType::Type(_, ty) => matches!(ty.as_ref(), Type::Tuple(tuple) if tuple.elems.is_empty()),
    };
    if !mutable_self || !returns_void {
        return Err(syn::Error::new_spanned(
            sig,
            "expected a void instance RPC with self: *mut Self",
        ));
    }
    Ok(())
}
