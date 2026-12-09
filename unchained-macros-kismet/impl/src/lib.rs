use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use quote::{format_ident, quote};
use std::collections::HashSet;
use syn::{Ident, ImplItem, ImplItemFn, ItemImpl, LitStr, Type};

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

    let mut bindings = Bindings {
        class,
        owner: &owner,
        filter: &filter,
        names: implementation
            .items
            .iter()
            .filter_map(|item| match item {
                ImplItem::Fn(method) => Some(method.sig.ident.to_string()),
                ImplItem::Const(item) => Some(item.ident.to_string()),
                _ => None,
            })
            .collect(),
        items: Vec::new(),
        declarations: Vec::new(),
    };
    for item in std::mem::take(&mut implementation.items) {
        match item {
            ImplItem::Fn(method) => bindings.expand_method(method)?,
            other => bindings.items.push(other),
        }
    }
    implementation.items = bindings.items;
    let declarations = bindings.declarations;

    Ok(quote! {
        #(#implementation_cfg)*
        const _: () = {
            #(#declarations)*
            #[::unchained_macros_core::runtime_bindings]
            #implementation
        };
    })
}

enum Dispatch {
    Direct,
    Discover,
    Slot(syn::LitInt),
}

impl Dispatch {
    fn take(method: &mut ImplItemFn, rpc: bool) -> syn::Result<Self> {
        let Some(index) = method.attrs.iter().position(|a| a.path().is_ident("kismet_virtual")) else {
            return Ok(if rpc { Self::Discover } else { Self::Direct });
        };
        let attr = method.attrs.remove(index);
        if matches!(attr.meta, syn::Meta::Path(_)) {
            Ok(Self::Discover)
        } else {
            attr.parse_args().map(Self::Slot)
        }
    }

    fn resolver(&self, owner: &LitStr, member: &str) -> Tokens {
        let resolver = quote!(::unchained_macros_kismet::KismetReflectionResolver);
        match self {
            Self::Direct => quote!(#resolver::new(#owner, #member)),
            Self::Discover => quote!(unsafe { #resolver::discover_virtual(#owner, #member) }),
            Self::Slot(slot) => quote!(unsafe { #resolver::virtual_slot(#owner, #member, #slot) }),
        }
    }
}

fn reflected_signature(sig: &syn::Signature, rpc: Option<&rpc::Rpc>) -> syn::Result<Tokens> {
    let receiver = sig.receiver();
    let is_static = receiver.is_none();
    let arity = sig.inputs.len() - usize::from(!is_static);
    let result = match &sig.output {
        syn::ReturnType::Default => None,
        syn::ReturnType::Type(_, ty) => Some(ty.as_ref()),
    };
    let returns_value = result.is_some_and(|ty| !matches!(ty, syn::Type::Tuple(t) if t.elems.is_empty()));
    if let Some(rpc) = rpc {
        // Core checks that native receivers point to Self. RPCs specifically require *mut Self.
        let mutable_pointer = receiver.is_some_and(|r| matches!(r.ty.as_ref(), Type::Ptr(p) if p.mutability.is_some()));
        if !mutable_pointer || returns_value {
            return Err(syn::Error::new_spanned(
                sig,
                "expected a void instance RPC with self: *mut Self",
            ));
        }
        let validated = rpc.with_validation;
        return Ok(quote!(.with_rpc(#arity, #validated)));
    }
    // Native declarations can expose hidden return storage as the first argument and return its address.
    let first = sig.inputs.iter().find_map(|arg| match arg {
        syn::FnArg::Typed(arg) => Some(arg.ty.as_ref()),
        _ => None,
    });
    let writable_storage = matches!(first, Some(syn::Type::Ptr(p)) if p.mutability.is_some())
        || matches!(first, Some(syn::Type::Reference(r)) if r.mutability.is_some());
    let storage_return = writable_storage && matches!(result, Some(syn::Type::Ptr(_) | syn::Type::Reference(_)));
    let minimum = arity - usize::from(storage_return);
    Ok(quote!(.with_signature(#is_static, #minimum..=#arity, #returns_value)))
}

struct Bindings<'a> {
    class: &'a Ident,
    owner: &'a LitStr,
    filter: &'a Tokens,
    names: HashSet<String>,
    declarations: Vec<Tokens>,
    items: Vec<ImplItem>,
}

impl Bindings<'_> {
    fn expand_method(&mut self, mut method: ImplItemFn) -> syn::Result<()> {
        if method.attrs.iter().any(|attr| {
            attr.path()
                .segments
                .last()
                .is_some_and(|s| s.ident == "bind_resolved_func")
        }) {
            return Err(syn::Error::new_spanned(
                method,
                "Kismet methods cannot also declare an address binding",
            ));
        }
        let rpc = rpc::Rpc::take(&mut method)?;
        let dispatch = Dispatch::take(&mut method, rpc.is_some())?;
        let name = method.sig.ident.to_string();
        let member = match dispatch {
            Dispatch::Direct => &name,
            _ => name.strip_suffix("_Implementation").unwrap_or(&name),
        };
        if rpc.is_some() {
            method.sig.ident = format_ident!("{}_Implementation", method.sig.ident);
            self.reserve(&method, &method.sig.ident, "RPC implementation name")?;
        }
        let dummy = method.attrs.iter().any(|attr| attr.path().is_ident("dummy"));
        let check = if dummy {
            // Dummy declarations describe VM parameters, not the native receiver or ABI.
            Tokens::new()
        } else {
            reflected_signature(&method.sig, rpc.as_ref())?
        };
        self.emit_exec(&method, member, &check)?;
        if dummy {
            self.reserve(
                &method,
                &format_ident!("__UNCHAINED_TARGET_{}", method.sig.ident),
                "binding metadata",
            )?;
            let (metadata, helpers) = exec_bindings::expand_method(self.owner, self.filter, self.class, &method)?;
            self.items.extend(metadata);
            self.declarations.push(helpers);
        } else if rpc.is_some_and(|rpc| rpc.with_validation) {
            if matches!(dispatch, Dispatch::Slot(_)) {
                return Err(syn::Error::new_spanned(
                    method,
                    "validated RPCs discover both slots; omit the explicit slot",
                ));
            }
            self.emit_validated_rpc(method, member, &check)?;
        } else {
            self.emit_native(method, dispatch.resolver(self.owner, member), &check);
        }
        Ok(())
    }

    fn reserve(&mut self, method: &ImplItemFn, name: &Ident, kind: &str) -> syn::Result<()> {
        if self.names.insert(name.to_string()) {
            Ok(())
        } else {
            Err(syn::Error::new_spanned(
                method,
                format!("generated {kind} conflicts with an associated item"),
            ))
        }
    }

    fn emit_validated_rpc(&mut self, method: ImplItemFn, member: &str, check: &Tokens) -> syn::Result<()> {
        let mut validator = method.clone();
        validator.sig.ident = format_ident!("{member}_Validate");
        validator.sig.output = syn::parse_quote!(-> bool);
        self.reserve(&method, &validator.sig.ident, "RPC validator")?;
        let owner = self.owner;
        for (method, is_validator) in [(method, false), (validator, true)] {
            let constructor = quote!(unsafe { ::unchained_macros_kismet::KismetReflectionResolver::validated_rpc(#owner, #member, #is_validator) });
            self.emit_native(method, constructor, check);
        }
        Ok(())
    }

    fn emit_exec(&mut self, method: &ImplItemFn, member: &str, check: &Tokens) -> syn::Result<()> {
        let exec = format_ident!("exec{}", member);
        self.reserve(method, &exec, "exec method")?;
        let resolver = format_ident!("__UNCHAINED_RAW_EXEC_{}", method.sig.ident);
        let owner = self.owner;
        self.emit_resolver(
            method,
            &exec,
            &resolver,
            quote!(::unchained_macros_kismet::KismetReflectionResolver::exec(#owner, #member)#check),
        );
        let vis = &method.vis;
        let guards = cfg_attributes(&method.attrs);
        self.items.push(syn::parse_quote! {
            #(#guards)*
            #[allow(non_snake_case)]
            #[doc = "# Safety"]
            #[doc = "Pass the live UObject context, FFrame and result storage for this reflected invocation. The wrapper consumes the frame."]
            #[bind_resolved_func(::unchained_macros_kismet::KismetReflectionResolver<crate::BindingSelector>, &#resolver)]
            #vis unsafe fn #exec(context: *mut ::core::ffi::c_void, frame: *mut ::core::ffi::c_void, result: *mut ::core::ffi::c_void) {}
        });
        Ok(())
    }

    fn emit_native(&mut self, mut method: ImplItemFn, constructor: Tokens, check: &Tokens) {
        let resolver = format_ident!("__UNCHAINED_KISMET_RESOLVER_{}", method.sig.ident);
        self.emit_resolver(&method, &method.sig.ident, &resolver, quote!((#constructor)#check));
        method.attrs.push(syn::parse_quote!(#[bind_resolved_func(
            ::unchained_macros_kismet::KismetReflectionResolver<crate::BindingSelector>, &#resolver
        )]));
        self.items.push(ImplItem::Fn(method));
    }

    fn emit_resolver(&mut self, method: &ImplItemFn, name: &Ident, resolver: &Ident, constructor: Tokens) {
        let key = format!("{}__{name}", self.class);
        let filter = self.filter;
        let guards = cfg_attributes(&method.attrs);
        self.declarations.push(quote! {
            #(#guards)*
            #[allow(non_upper_case_globals)]
            static #resolver: ::unchained_macros_core::Resolver<::unchained_macros_kismet::KismetReflectionResolver<crate::BindingSelector>> = {
                ::unchained_macros_core::__private::inventory::submit! {
                    &#resolver as &dyn ::unchained_macros_core::__private::ResolverInfo
                }
                ::unchained_macros_core::Resolver { name: #key, filter: #filter, implementation: #constructor }
            };
        });
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn explicit_return_storage_does_not_require_a_reflected_argument() {
        let sig = syn::parse_quote!(unsafe fn Name(self: *const Self, output: &mut FString) -> &mut FString);
        assert_eq!(
            reflected_signature(&sig, None).unwrap().to_string(),
            quote!(.with_signature(false, 0usize..=1usize, true)).to_string()
        );
    }

    #[test]
    fn rpc_rejects_signatures_that_are_valid_only_for_ordinary_methods() {
        for signature in [
            syn::parse_quote!(unsafe fn Message()),
            syn::parse_quote!(unsafe fn Message(self: *const Self)),
            syn::parse_quote!(unsafe fn Message(self: *mut Self) -> bool),
        ] {
            assert!(reflected_signature(&signature, None).is_ok());
            assert!(reflected_signature(&signature, Some(&rpc::Rpc { with_validation: false })).is_err());
        }
    }

    #[test]
    fn validation_is_optional_and_emits_one_native_bool_method() {
        for (attribute, enabled) in [
            (quote!(#[kismet_rpc]), false),
            (quote!(#[kismet_rpc()]), false),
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
    fn rpc_emits_only_vm_and_native_bindings() {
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
        assert!(!text.contains("fn Message ("));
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
