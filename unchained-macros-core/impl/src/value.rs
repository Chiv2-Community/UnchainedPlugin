use crate::common::resolver_path;
use proc_macro2::{Span, TokenStream as Tokens};
use quote::quote;
use syn::{ForeignItemStatic, Path, Type};

pub(crate) fn expand(args: Tokens, item: Tokens) -> syn::Result<Tokens> {
    use syn::parse::Parser;

    let args = syn::punctuated::Punctuated::<Path, syn::Token![,]>::parse_terminated.parse2(args)?;

    let mut args = args.into_iter();

    let resolver = args
        .next()
        .ok_or_else(|| syn::Error::new(Span::call_site(), "expected resolver path"))?;

    let resolver = resolver_path(resolver)?;

    let constructor = match args.next() {
        Some(mode) if mode.is_ident("Value") => quote!(pointer_slot),
        Some(mode) if mode.is_ident("Address") => quote!(inline),
        Some(mode) => return Err(syn::Error::new_spanned(mode, "expected Value or Address binding mode")),
        None => {
            return Err(syn::Error::new(
                Span::call_site(),
                "explicit Value or Address binding mode is required",
            ))
        }
    };

    if args.next().is_some() {
        return Err(syn::Error::new(
            Span::call_site(),
            "unexpected native value binding arguments",
        ));
    }

    let declaration: ForeignItemStatic = syn::parse2(item).map_err(|e| {
        syn::Error::new(
            e.span(),
            "bind_resolved_value requires an immutable `static NAME: *mut T;` declaration",
        )
    })?;
    if !matches!(declaration.mutability, syn::StaticMutability::None) {
        return Err(syn::Error::new_spanned(
            declaration,
            "native global bindings must not be static mut",
        ));
    }

    let Type::Ptr(pointer) = declaration.ty.as_ref() else {
        return Err(syn::Error::new_spanned(
            &declaration.ty,
            "static global bindings require a raw native pointer type",
        ));
    };

    if !matches!(pointer.mutability, syn::PointerMutability::Mut(_)) {
        return Err(syn::Error::new_spanned(pointer, "static native globals require *mut T"));
    }

    let target = &pointer.elem;

    let name = &declaration.ident;

    let vis = &declaration.vis;

    let attributes = &declaration.attrs;

    let descriptor = quote!(<#resolver as ::unchained_macros_core::ResolverDeclaration>::DESCRIPTOR);

    Ok(quote! {
        #(#attributes)*
        #[allow(non_upper_case_globals)]
        #vis static #name: ::unchained_macros_core::NativeGlobal<#target> = {
            static BINDING: ::unchained_macros_core::ValueBinding = ::unchained_macros_core::ValueBinding::new(#descriptor.name);
            ::unchained_macros_core::__private::inventory::submit! {
                &::unchained_macros_core::ValueRegistration { binding: &BINDING, resolver: #descriptor } as &dyn ::unchained_macros_core::__private::ValueInfo
            }
            ::unchained_macros_core::NativeGlobal::#constructor(&BINDING)
        };
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test_case::test_case(quote!(Objects, unknown), quote!(static OBJECTS: *mut u32;), "expected Value or Address"; "unknown mode")]
    #[test_case::test_case(quote!(Objects, Address, Address), quote!(static OBJECTS: *mut u32;), "unexpected native value binding arguments"; "extra mode")]
    #[test_case::test_case(quote!(Objects), quote!(static OBJECTS: *mut u32;), "explicit Value or Address"; "missing mode")]
    #[test_case::test_case(quote!(Objects, address), quote!(static OBJECTS: *mut u32;), "expected Value or Address"; "lowercase mode")]
    fn rejects_invalid_value_binding_modes(args: Tokens, item: Tokens, message: &str) {
        let error = expand(args, item).unwrap_err();

        assert!(error.to_string().contains(message), "{error}");
    }

    #[test_case::test_case(quote!(unsafe fn objects() -> *mut u32 {}); "function accessor")]
    #[test_case::test_case(quote!(static mut OBJECTS: *mut u32;); "mutable static")]
    #[test_case::test_case(quote!(static OBJECTS: u32;); "scalar static")]
    #[test_case::test_case(quote!(static OBJECTS: *const u32;); "const pointer")]
    fn rejects_invalid_declarations(item: Tokens) {
        assert!(expand(quote!(Objects, Address), item).is_err());
    }
}
