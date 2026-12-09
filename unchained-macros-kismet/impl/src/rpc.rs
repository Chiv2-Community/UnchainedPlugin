use proc_macro2::TokenStream;
use quote::quote;
use syn::{FnArg, ImplItemFn, Type};

pub(super) struct Rpc {
    pub with_validation: bool,
    parameters: TokenStream,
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
        Ok(Some(Self {
            with_validation,
            parameters: parameters(method)?,
        }))
    }

    pub fn resolver_check(&self) -> TokenStream {
        let Self {
            parameters,
            with_validation,
        } = self;
        quote!(.with_rpc(#parameters, #with_validation))
    }
}

fn validation_option(attr: &syn::Attribute) -> syn::Result<bool> {
    if matches!(attr.meta, syn::Meta::Path(_)) {
        return Ok(false);
    }
    let mut option = None;
    attr.parse_nested_meta(|meta| {
        if !meta.path.is_ident("with_validation") || option.is_some() {
            return Err(meta.error("expected with_validation = true or false once"));
        }
        option = Some(meta.value()?.parse::<syn::LitBool>()?.value);
        Ok(())
    })?;
    option.ok_or_else(|| syn::Error::new_spanned(attr, "expected with_validation = true or false"))
}

/// Validate the native signature and describe its reflected inputs.
fn parameters(method: &ImplItemFn) -> syn::Result<TokenStream> {
    let sig = &method.sig;
    let receiver = sig
        .receiver()
        .ok_or_else(|| syn::Error::new_spanned(sig, "RPC requires self: *mut Self"))?;
    let mutable_self = matches!(receiver.ty.as_ref(), Type::Ptr(ptr) if ptr.mutability.is_some()
        && matches!(ptr.elem.as_ref(), Type::Path(path) if path.path.is_ident("Self")));
    if !mutable_self
        || sig.unsafety.is_none()
        || sig.asyncness.is_some()
        || sig.constness.is_some()
        || sig.abi.is_some()
        || sig.variadic.is_some()
        || !sig.generics.params.is_empty()
        || sig.generics.where_clause.is_some()
        || !matches!(sig.output, syn::ReturnType::Default)
        || !method.block.stmts.is_empty()
    {
        return Err(syn::Error::new_spanned(
            sig,
            "expected an empty unsafe void instance RPC declaration with self: *mut Self",
        ));
    }
    let mut parameters = Vec::new();
    for input in sig.inputs.iter().skip(1) {
        let FnArg::Typed(arg) = input else { unreachable!() };
        let ty = match arg.ty.as_ref() {
            Type::Ptr(pointer) if pointer.const_token.is_some() => pointer.elem.as_ref(),
            value => value,
        };
        let Type::Path(path) = ty else {
            return Err(syn::Error::new_spanned(ty, "unsupported RPC input type"));
        };
        let kind = match path.path.segments.last().unwrap().ident.to_string().as_str() {
            "u8" => "ByteProperty",
            "i32" => "IntProperty",
            "f32" => "FloatProperty",
            "FString" => "StrProperty",
            "FUniqueNetIdRepl" => "StructProperty:UniqueNetIdRepl",
            "FLinearColor" => "StructProperty:LinearColor",
            _ => return Err(syn::Error::new_spanned(ty, "unsupported RPC input layout")),
        };
        parameters.push(
            quote!(::unchained_macros_kismet::schema::Parameter { kind: #kind, size: ::core::mem::size_of::<#ty>() }),
        );
    }
    Ok(quote!(&[#(#parameters),*]))
}
