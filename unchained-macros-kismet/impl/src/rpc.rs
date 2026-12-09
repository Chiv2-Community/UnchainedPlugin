use crate::cfg_attributes;
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{FnArg, ImplItemFn, Pat, Type};

/// Build the ProcessEvent frame separately from the native implementation's C++ ABI.
pub(super) fn expand(
    method: &ImplItemFn,
    binding: &syn::Ident,
    with_validation: bool,
) -> syn::Result<(TokenStream, syn::ImplItem)> {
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
    let mut fields = Vec::new();
    let mut names = Vec::new();
    let mut layout = Vec::new();
    let frame = format_ident!("__KismetFrame_{}", sig.ident);
    for input in sig.inputs.iter().skip(1) {
        let FnArg::Typed(arg) = input else { unreachable!() };
        let Pat::Ident(pat) = arg.pat.as_ref() else {
            return Err(syn::Error::new_spanned(input, "expected a named RPC input"));
        };
        let name = &pat.ident;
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
        fields.push(quote!(#name: #ty));
        names.push(name);
        layout.push(quote!((::unchained_macros_kismet::schema::Parameter { kind: #kind, size: ::core::mem::size_of::<#ty>() }, ::core::mem::offset_of!(#frame, #name))));
    }
    let guards: Vec<_> = cfg_attributes(&method.attrs).collect();
    let vis = &method.vis;
    let name = &sig.ident;
    let declarations = quote! {
        #(#guards)* #[allow(non_camel_case_types, non_snake_case)] #[repr(C)] struct #frame { #(#fields),* }
        #(#guards)* #[allow(non_upper_case_globals)] static #binding: ::unchained_macros_kismet::rpc::RpcBinding =
            ::unchained_macros_kismet::rpc::RpcBinding::new(&[#(#layout),*], ::core::mem::size_of::<#frame>()).with_validation(#with_validation);
    };
    let wrapper = syn::parse_quote! {
        #(#guards)* #[allow(non_snake_case)]
        #[doc = "# Safety\nInvoke on the game thread on a live instance of this class with valid native input values."]
        #vis unsafe fn #name(self: *mut Self, #(#fields),*) -> Result<(), String> {
            let mut params = #frame { #(#names),* };
            unsafe { #binding.send(self.cast(), (&raw mut params).cast()) }
        }
    };
    Ok((declarations, wrapper))
}
