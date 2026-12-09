//! Syntax shared by the native binding procedural macros.
use std::collections::HashSet;
use syn::{GenericParam, ImplItem, ItemImpl};

pub fn cfg_attributes(attributes: &[syn::Attribute]) -> impl Iterator<Item = &syn::Attribute> {
    attributes
        .iter()
        .filter(|attribute| attribute.path().is_ident("cfg") || attribute.path().is_ident("cfg_attr"))
}

pub fn is_binding_attribute(attribute: &syn::Attribute) -> bool {
    attribute
        .path()
        .segments
        .last()
        .is_some_and(|segment| segment.ident == "bind_resolved_func")
}

pub fn validate_inherent_impl(implementation: &ItemImpl, attribute: &str) -> syn::Result<()> {
    if implementation.trait_.is_some()
        || !implementation.generics.params.is_empty()
        || implementation.generics.where_clause.is_some()
    {
        return Err(syn::Error::new_spanned(
            implementation,
            format!("{attribute} requires a non-generic inherent impl"),
        ));
    }
    Ok(())
}

/// Functions and constants share the associated value namespace.
pub fn associated_names(implementation: &ItemImpl) -> HashSet<String> {
    implementation
        .items
        .iter()
        .filter_map(|item| match item {
            ImplItem::Fn(method) => Some(method.sig.ident.to_string()),
            ImplItem::Const(item) => Some(item.ident.to_string()),
            _ => None,
        })
        .collect()
}

pub fn validate_native_declaration(signature: &syn::Signature) -> syn::Result<()> {
    if signature.unsafety.is_none() {
        return Err(syn::Error::new_spanned(
            signature,
            "native resolver bindings require unsafe fn",
        ));
    }

    if signature.asyncness.is_some()
        || signature.constness.is_some()
        || signature.abi.is_some()
        || signature
            .generics
            .params
            .iter()
            .any(|parameter| !matches!(parameter, GenericParam::Lifetime(_)))
        || signature.generics.where_clause.is_some()
        || signature.variadic.is_some()
    {
        return Err(syn::Error::new_spanned(
            signature,
            "native bindings must be non-generic (except lifetimes), non-async Rust functions",
        ));
    }

    Ok(())
}
