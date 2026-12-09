use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use quote::{format_ident, quote};
use syn::{ItemImpl, Type};

mod exec_bindings;
mod rpc;

/// Bind native C++ methods by reflected class path through the host's Kismet backend.
/// Native methods resolve C++ bodies; `#[dummy]` methods observe exec entry only.
#[proc_macro_attribute]
pub fn kismet_runtime_bindings(args: TokenStream, item: TokenStream) -> TokenStream {
    expand(args.into(), item.into())
        .unwrap_or_else(|error| error.to_compile_error())
        .into()
}

fn cfg_attributes(attributes: &[syn::Attribute]) -> impl Iterator<Item = &syn::Attribute> {
    attributes
        .iter()
        .filter(|attribute| attribute.path().is_ident("cfg") || attribute.path().is_ident("cfg_attr"))
}

fn class_path(args: Tokens) -> syn::Result<(syn::LitStr, Tokens)> {
    use syn::parse::Parser;
    let (owner, key) = (|input: syn::parse::ParseStream| {
        let owner: syn::LitStr = input.parse()?;
        let key = if input.is_empty() {
            None
        } else {
            input.parse::<syn::Token![,]>()?;
            Some(input.parse::<syn::Path>()?)
        };
        Ok((owner, key))
    })
    .parse2(args)?;

    if !owner.value().starts_with("/Script/") || !owner.value().contains('.') || owner.value().contains('\0') {
        return Err(syn::Error::new_spanned(
            owner,
            "expected a /Script/Package.Class path without NUL",
        ));
    }

    let filter = key.map_or_else(|| quote!(None), |key| quote!(Some(|selector| selector == #key)));
    Ok((owner, filter))
}

fn expand(args: Tokens, item: Tokens) -> syn::Result<Tokens> {
    let (owner, filter) = class_path(args)?;

    let mut implementation: ItemImpl = syn::parse2(item)?;

    if implementation.trait_.is_some()
        || !implementation.generics.params.is_empty()
        || implementation.generics.where_clause.is_some()
    {
        return Err(syn::Error::new_spanned(
            &implementation,
            "kismet_runtime_bindings requires a non-generic inherent impl",
        ));
    }

    let Type::Path(ty) = implementation.self_ty.as_ref() else {
        return Err(syn::Error::new_spanned(
            &implementation.self_ty,
            "expected a named native type",
        ));
    };

    let class = &ty.path.segments.last().unwrap().ident;

    let implementation_cfg: Vec<_> = cfg_attributes(&implementation.attrs).cloned().collect();

    let mut declarations = Vec::new();

    let mut names: std::collections::HashSet<_> = implementation
        .items
        .iter()
        .filter_map(|item| match item {
            syn::ImplItem::Fn(method) => Some(method.sig.ident.to_string()),
            syn::ImplItem::Const(item) => Some(item.ident.to_string()),
            _ => None,
        })
        .collect();

    let mut items = Vec::new();

    for mut item in std::mem::take(&mut implementation.items) {
        let syn::ImplItem::Fn(method) = &mut item else {
            items.push(item);

            continue;
        };

        if method.attrs.iter().any(|attribute| {
            attribute
                .path()
                .segments
                .last()
                .is_some_and(|segment| segment.ident == "bind_resolved_func")
        }) {
            return Err(syn::Error::new_spanned(
                method,
                "Kismet methods cannot also declare an address binding",
            ));
        }

        let mut with_validation = false;
        let rpc = if let Some(index) = method.attrs.iter().position(|a| a.path().is_ident("kismet_rpc")) {
            let attr = method.attrs.remove(index);
            if !matches!(attr.meta, syn::Meta::Path(_)) {
                let mut option = None;
                attr.parse_nested_meta(|meta| {
                    if !meta.path.is_ident("with_validation") || option.is_some() {
                        return Err(meta.error("expected with_validation = true or false once"));
                    }
                    option = Some(meta.value()?.parse::<syn::LitBool>()?.value);
                    Ok(())
                })?;
                with_validation =
                    option.ok_or_else(|| syn::Error::new_spanned(&attr, "expected with_validation = true or false"))?;
            }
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
            let binding = format_ident!("__UNCHAINED_RPC_{}", method.sig.ident);
            let (frame, send) = rpc::expand(method, &binding, with_validation)?;
            declarations.push(frame);
            items.push(send);
            method.sig.ident = format_ident!("{}_Implementation", method.sig.ident);
            if !names.insert(method.sig.ident.to_string()) {
                return Err(syn::Error::new_spanned(
                    method,
                    "generated RPC implementation name conflicts with an associated item",
                ));
            }
            Some(binding)
        } else {
            None
        };
        let rpc_check = rpc.as_ref().map(|binding| quote!(.with_rpc(&#binding)));
        let slot = if let Some(index) = method.attrs.iter().position(|a| a.path().is_ident("kismet_virtual")) {
            let attribute = method.attrs.remove(index);
            Some(if matches!(attribute.meta, syn::Meta::Path(_)) {
                None
            } else {
                Some(attribute.parse_args::<syn::LitInt>()?)
            })
        } else {
            rpc.as_ref().map(|_| None)
        };
        let native_name = method.sig.ident.to_string();
        // Unreal registers RPC implementations without their C++ implementation suffix.
        let member = if slot.is_some() {
            native_name.strip_suffix("_Implementation").unwrap_or(&native_name)
        } else {
            &native_name
        };
        let exec = format_ident!("exec{}", member);
        if !names.insert(exec.to_string()) {
            return Err(syn::Error::new_spanned(
                method,
                "generated exec method conflicts with an associated item",
            ));
        }
        let exec_resolver = format_ident!("__UNCHAINED_RAW_EXEC_{}", method.sig.ident);
        let key = format!("{class}__{exec}");

        let vis = &method.vis;
        let guards: Vec<_> = cfg_attributes(&method.attrs).collect();
        declarations.push(quote! {
            #(#guards)*
            #[allow(non_upper_case_globals)]
            static #exec_resolver: ::unchained_macros_core::Resolver<::unchained_macros_kismet::KismetReflectionResolver<crate::BindingSelector>> = {
                ::unchained_macros_core::__private::inventory::submit! {
                    &#exec_resolver as &dyn ::unchained_macros_core::__private::ResolverInfo
                }
                ::unchained_macros_core::Resolver {
                    name: #key, filter: #filter,
                    implementation: ::unchained_macros_kismet::KismetReflectionResolver::exec(#owner, #member)#rpc_check,
                }
            };
        });
        items.push(syn::parse_quote! {
            #(#guards)*
            #[allow(non_snake_case)]
            #[doc = "# Safety"]
            #[doc = "Pass the live UObject context, FFrame and result storage for this reflected invocation. The wrapper consumes the frame."]
            #[bind_resolved_func(::unchained_macros_kismet::KismetReflectionResolver<crate::BindingSelector>, &#exec_resolver)]
            #vis unsafe fn #exec(context: *mut ::core::ffi::c_void, frame: *mut ::core::ffi::c_void, result: *mut ::core::ffi::c_void) {}
        });

        if method.attrs.iter().any(|attribute| attribute.path().is_ident("dummy")) {
            if !names.insert(format!("__UNCHAINED_TARGET_{}", method.sig.ident)) {
                return Err(syn::Error::new_spanned(
                    method,
                    "generated binding metadata conflicts with an associated item",
                ));
            }

            let (metadata, helpers) = exec_bindings::expand_method(&owner, &filter, class, method)?;

            items.extend(metadata);

            declarations.push(helpers);

            continue;
        }

        if with_validation && matches!(slot, Some(Some(_))) {
            return Err(syn::Error::new_spanned(
                method,
                "validated RPCs discover both slots; omit the explicit slot",
            ));
        }
        let constructor = match slot {
            _ if with_validation => {
                quote!(unsafe { ::unchained_macros_kismet::KismetReflectionResolver::validated_rpc(#owner, #member, false) })
            }
            Some(None) => {
                quote!(unsafe { ::unchained_macros_kismet::KismetReflectionResolver::discover_virtual(#owner, #member) })
            }
            Some(Some(slot)) => {
                quote!(unsafe { ::unchained_macros_kismet::KismetReflectionResolver::virtual_slot(#owner, #member, #slot) })
            }
            None => quote!(::unchained_macros_kismet::KismetReflectionResolver::new(#owner, #member)),
        };

        let mut bindings = vec![(method.clone(), constructor)];
        if with_validation {
            let mut validator = method.clone();
            validator.sig.ident = format_ident!("{member}_Validate");
            validator.sig.output = syn::parse_quote!(-> bool);
            if !names.insert(validator.sig.ident.to_string()) {
                return Err(syn::Error::new_spanned(
                    method,
                    "generated RPC validator conflicts with an associated item",
                ));
            }
            bindings.push((validator, quote!(unsafe { ::unchained_macros_kismet::KismetReflectionResolver::validated_rpc(#owner, #member, true) })));
        }
        for (mut native, constructor) in bindings {
            let resolver_name = format!("{}__{}", class, native.sig.ident);

            let resolver = format_ident!("__UNCHAINED_KISMET_RESOLVER_{}", native.sig.ident);

            let cfg: Vec<_> = cfg_attributes(&native.attrs).cloned().collect();

            declarations.push(quote! {
                #(#cfg)*
                #[allow(non_upper_case_globals)]
                static #resolver: ::unchained_macros_core::Resolver<::unchained_macros_kismet::KismetReflectionResolver<crate::BindingSelector>> = {
                    ::unchained_macros_core::__private::inventory::submit! {
                        &#resolver as &dyn ::unchained_macros_core::__private::ResolverInfo
                    }
                    ::unchained_macros_core::Resolver {
                        name: #resolver_name,
                        implementation: (#constructor)#rpc_check,
                        filter: #filter,
                    }
                };
            });

            native.attrs.push(syn::parse_quote!(#[bind_resolved_func(
                ::unchained_macros_kismet::KismetReflectionResolver<crate::BindingSelector>, &#resolver
            )]));

            items.push(syn::ImplItem::Fn(native));
        }
    }

    implementation.items = items;

    Ok(quote! {
        #(#implementation_cfg)*
        const _: () = {
            #(#declarations)*
            #[::unchained_macros_core::runtime_bindings]
            #implementation
        };
    })
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn validation_is_optional_and_emits_one_native_bool_method() {
        for (attribute, enabled) in [
            (quote!(#[kismet_rpc]), false),
            (quote!(#[kismet_rpc(with_validation = false)]), false),
            (quote!(#[kismet_rpc(with_validation = true)]), true),
        ] {
            let expanded = expand(
                quote!("/Script/Game.Controller"),
                quote! {
                    impl Controller { #attribute unsafe fn Message(self: *mut Self, text: *const FString) {} }
                },
            )
            .unwrap()
            .to_string();
            assert_eq!(
                expanded.contains("fn Message_Validate (self : * mut Self , text : * const FString) -> bool"),
                enabled
            );
            assert_eq!(expanded.matches("fn execMessage ").count(), 1);
            assert!(!expanded.contains("execMessage_Validate"));
        }
    }

    #[test]
    fn rpc_emits_transport_vm_and_native_bindings_from_one_declaration() {
        let result = expand(
            quote!("/Script/Game.Controller"),
            quote! {
                impl Controller {
                    #[kismet_rpc]
                    unsafe fn Message(self: *mut Self, text: *const FString, count: i32) {}
                }
            },
        )
        .unwrap();
        syn::parse2::<syn::File>(result.clone()).unwrap();
        let text = result.to_string();
        assert!(text.contains("fn Message (self : * mut Self , text : FString , count : i32) -> Result"));
        assert!(text.contains("fn Message_Implementation (self : * mut Self , text : * const FString"));
        assert!(text.contains("fn execMessage "));
        assert_eq!(text.matches("with_rpc").count(), 2);
    }

    #[test]
    fn bare_virtual_uses_the_registered_rpc_name_without_a_slot_literal() {
        let result = expand(
            quote!("/Script/Game.Controller"),
            quote! {
                impl Controller {
                    #[kismet_virtual]
                    unsafe fn Message_Implementation(self: *mut Self, id: u64) {}
                }
            },
        )
        .unwrap()
        .to_string();
        assert!(result.contains("discover_virtual (\"/Script/Game.Controller\" , \"Message\")"));
        assert!(result.contains("fn execMessage "));
    }

    #[test]
    fn runtime_bindings_emit_typed_descriptors_not_resolver_declarations() {
        let expanded = expand(
            quote!("/Script/Engine.KismetSystemLibrary"),
            quote! {
                #[cfg(feature = "fixture")]
                impl UKismetSystemLibrary {
                    #[cfg(any())]
                    pub(crate) unsafe fn IsDedicatedServer(value: *const ()) -> bool {}
                    pub unsafe fn IsServer(value: *const ()) -> bool {}
                    unsafe fn IsStandalone(value: *const ()) -> bool {}
                }
            },
        )
        .unwrap();

        syn::parse2::<syn::File>(expanded.clone()).unwrap();

        let text = expanded.to_string();

        for method in ["IsDedicatedServer", "IsServer", "IsStandalone"] {
            assert!(text.contains(&format!("\"UKismetSystemLibrary__{method}\"")));

            assert!(text.contains(&format!("static __UNCHAINED_KISMET_RESOLVER_{method}")));
        }

        assert_eq!(text.matches("static __UNCHAINED_KISMET_RESOLVER_").count(), 3);

        assert_eq!(text.matches("bind_resolved_func").count(), 6);

        assert_eq!(
            text.matches("as & dyn :: unchained_macros_core :: __private :: ResolverInfo")
                .count(),
            6
        );

        assert!(!text.contains("struct "));

        assert!(!text.contains("ResolverDeclaration"));

        assert!(!text.contains("doc (hidden)"));

        // The method and its resolver carry the guard; the inventory entry lives inside the resolver.
        assert_eq!(text.matches("cfg (any ())").count(), 4);

        assert!(text.contains("pub (crate) unsafe fn IsDedicatedServer"));

        assert!(text.contains("cfg (feature = \"fixture\")"));
    }

    #[test]
    fn runtime_bindings_reject_a_second_address_source() {
        assert!(expand(
            quote!("/Script/Fixture.Native"),
            quote! {
                impl Native {
                    #[bind_resolved_func(Backend, &DESCRIPTOR)]
                    unsafe fn call() {}
                }
            }
        )
        .is_err());

        assert!(expand(
            quote!("/Script/Fixture.Native"),
            quote! {
                impl Native {
                    #[dummy]
                    #[bind_resolved_func(Backend, &DESCRIPTOR)]
                    unsafe fn call() {}
                }
            }
        )
        .is_err());
    }

    #[test]
    fn dummy_metadata_cannot_collide_with_authored_items() {
        assert!(expand(
            quote!("/Script/Fixture.Native"),
            quote! {
                impl Native {
                    const __UNCHAINED_TARGET_Call: () = ();
                    #[dummy]
                    unsafe fn Call() {}
                }
            }
        )
        .unwrap_err()
        .to_string()
        .contains("conflicts"));
    }

    #[test]
    fn mixed_impl_preserves_constants_visibility_and_native_lifetimes() {
        let output = expand(
            quote!("/Script/Fixture.Native"),
            quote! {
                impl Native {
                    pub(crate) const AUTHORED: u32 = 42;
                    pub unsafe fn Call<'a>(&'a self) -> &'a Self {}
                    #[dummy]
                    pub(crate) unsafe fn Observe(value: bool) {}
                }
            },
        )
        .unwrap();

        syn::parse2::<syn::File>(output.clone()).unwrap();

        let text = output.to_string();

        assert_eq!(text.matches("runtime_bindings").count(), 1);

        assert_eq!(text.matches("KismetReflectionResolver :: new").count(), 1);

        assert_eq!(text.matches("KismetExecResolver :: new").count(), 1);

        assert!(text.contains("pub (crate) const AUTHORED"));

        assert!(text.contains("pub (crate) const Observe"));

        assert!(text.contains("pub unsafe fn Call < 'a > (& 'a self) -> & 'a Self"));
    }
}
