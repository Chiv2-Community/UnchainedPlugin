use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use quote::{format_ident, quote};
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

enum NativeTargetResolution {
    DirectCall,
    VirtualCall { explicit_offset: Option<syn::LitInt> },
}

impl NativeTargetResolution {
    fn take(method: &mut ImplItemFn, rpc: bool) -> syn::Result<Self> {
        let explicit_offset = match method.attrs.iter().position(|a| a.path().is_ident("kismet_virtual")) {
            Some(index) => {
                let attr = method.attrs.remove(index);
                match attr.meta {
                    syn::Meta::Path(_) => None,
                    _ => Some(attr.parse_args()?),
                }
            }
            None if rpc => None,
            None => return Ok(Self::DirectCall),
        };
        Ok(Self::VirtualCall { explicit_offset })
    }

    fn resolver(&self, owner: &LitStr, member: &str) -> Tokens {
        let resolver = quote!(::unchained_macros_kismet::KismetReflectionResolver);
        match self {
            Self::DirectCall => quote!(#resolver::new(#owner, #member)),
            Self::VirtualCall { explicit_offset: None } => {
                quote!(unsafe { #resolver::discover_virtual(#owner, #member) })
            }
            Self::VirtualCall {
                explicit_offset: Some(offset),
            } => quote!(unsafe { #resolver::virtual_slot(#owner, #member, #offset) }),
        }
    }
}

fn return_value(output: &syn::ReturnType) -> Option<&Type> {
    match output {
        syn::ReturnType::Default => None,
        syn::ReturnType::Type(_, ty) if matches!(ty.as_ref(), Type::Tuple(t) if t.elems.is_empty()) => None,
        syn::ReturnType::Type(_, ty) => Some(ty),
    }
}

fn rpc_arity(sig: &syn::Signature) -> syn::Result<usize> {
    // Core checks that `self` points to the implementing type; RPCs specifically require a mutable pointer.
    let mutable_pointer = sig
        .receiver()
        .is_some_and(|r| matches!(r.ty.as_ref(), Type::Ptr(p) if p.mutability.is_some()));
    if !mutable_pointer || return_value(&sig.output).is_some() {
        return Err(syn::Error::new_spanned(
            sig,
            "expected a void instance RPC with self: *mut Self",
        ));
    }
    Ok(sig.inputs.len() - 1)
}

struct Bindings<'a> {
    class: &'a Ident,
    owner: &'a LitStr,
    filter: &'a Tokens,
    declarations: Vec<Tokens>,
    items: Vec<ImplItem>,
}

impl Bindings<'_> {
    fn expand_method(&mut self, mut method: ImplItemFn) -> syn::Result<()> {
        let rpc = rpc::Rpc::take(&mut method)?;
        let resolution = NativeTargetResolution::take(&mut method, rpc.is_some())?;
        let sender_binding = method.attrs.iter().position(|attr| {
            attr.path()
                .segments
                .last()
                .is_some_and(|s| s.ident == "bind_resolved_func")
        });
        if let Some(index) = sender_binding {
            if rpc.is_none() {
                return Err(syn::Error::new_spanned(
                    method,
                    "Kismet methods cannot also declare an address binding",
                ));
            }
            self.items.push(ImplItem::Fn(method.clone()));
            method.attrs.remove(index);
        }
        let name = method.sig.ident.to_string();
        let member = match resolution {
            NativeTargetResolution::DirectCall => &name,
            NativeTargetResolution::VirtualCall { .. } => name.strip_suffix("_Implementation").unwrap_or(&name),
        };
        if rpc.is_some() {
            let span = if sender_binding.is_some() {
                proc_macro2::Span::mixed_site()
            } else {
                method.sig.ident.span()
            };
            method.sig.ident = format_ident!("{}_Implementation", method.sig.ident, span = span);
        }
        let dummy = method.attrs.iter().any(|attr| attr.path().is_ident("dummy"));
        let mut check = Tokens::new();
        if let Some(rpc) = rpc {
            let arity = rpc_arity(&method.sig)?;
            let validated = rpc.with_validation;
            check = quote!(.with_rpc(#arity, #validated));
            if validated {
                if matches!(
                    resolution,
                    NativeTargetResolution::VirtualCall {
                        explicit_offset: Some(_)
                    }
                ) {
                    return Err(syn::Error::new_spanned(
                        method,
                        "validated RPCs discover both slots; omit the explicit slot",
                    ));
                }
                let mut validator = method.clone();
                validator.sig.ident = format_ident!("{member}_Validate");
                validator.sig.output = syn::parse_quote!(-> bool);
                let owner = self.owner;
                let constructor = quote!(unsafe {
                    ::unchained_macros_kismet::KismetReflectionResolver::rpc_validator(#owner, #member, #arity)
                });
                self.emit_binding(validator, constructor, &Tokens::new());
            }
        }
        self.emit_exec(&method, member, &check);
        if dummy {
            let (metadata, helpers) = exec_bindings::expand_method(self.owner, self.filter, self.class, &method)?;
            self.items.extend(metadata);
            self.declarations.push(helpers);
            return Ok(());
        }
        self.emit_binding(method, resolution.resolver(self.owner, member), &check);
        Ok(())
    }

    fn emit_exec(&mut self, method: &ImplItemFn, member: &str, check: &Tokens) {
        let exec = format_ident!("exec{}", member);
        let owner = self.owner;
        let vis = &method.vis;
        let guards = cfg_attributes(&method.attrs);
        let wrapper = syn::parse_quote! {
            #(#guards)*
            #[allow(non_snake_case)]
            #[doc = "# Safety"]
            #[doc = "Pass the live UObject context, FFrame and result storage for this reflected invocation. The wrapper consumes the frame."]
            #vis unsafe fn #exec(context: *mut ::core::ffi::c_void, frame: *mut ::core::ffi::c_void, result: *mut ::core::ffi::c_void) {}
        };
        self.emit_binding(
            wrapper,
            quote!(::unchained_macros_kismet::KismetReflectionResolver::exec(#owner, #member)),
            check,
        );
    }

    fn emit_binding(&mut self, mut method: ImplItemFn, constructor: Tokens, check: &Tokens) {
        let resolver = format_ident!(
            "__UNCHAINED_KISMET_RESOLVER_{}",
            method.sig.ident,
            span = proc_macro2::Span::mixed_site()
        );
        let name = &method.sig.ident;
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
                ::unchained_macros_core::Resolver { name: #key, filter: #filter, implementation: (#constructor)#check }
            };
        });
        method.attrs.push(syn::parse_quote!(#[bind_resolved_func(
            ::unchained_macros_kismet::KismetReflectionResolver<crate::BindingSelector>, &#resolver
        )]));
        self.items.push(ImplItem::Fn(method));
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn rpc_rejects_signatures_that_are_valid_only_for_ordinary_methods() {
        for signature in [
            syn::parse_quote!(unsafe fn Message()),
            syn::parse_quote!(unsafe fn Message(self: *const Self)),
            syn::parse_quote!(unsafe fn Message(self: *mut Self) -> bool),
        ] {
            assert!(rpc_arity(&signature).is_err());
        }
    }

    #[test]
    fn rpc_emits_exec_implementation_and_optional_validator() {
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
            .unwrap();
            syn::parse2::<syn::File>(expanded.clone()).unwrap();
            let expanded = expanded.to_string();
            assert!(!expanded.contains("fn Message ("));
            assert!(expanded.contains("fn Message_Implementation (self : * mut Self , text : * const FString"));
            assert_eq!(expanded.matches("discover_virtual").count(), 1);
            assert_eq!(expanded.matches("with_rpc").count(), 2);
            assert_eq!(
                expanded.contains("rpc_validator (\"/Script/Game.Controller\" , \"Message\" , 1usize)"),
                enabled
            );
            assert_eq!(
                expanded.contains("fn Message_Validate (self : * mut Self , text : * const FString) -> bool"),
                enabled
            );
            assert_eq!(expanded.matches("fn execMessage ").count(), 1);
            assert!(!expanded.contains("execMessage_Validate"));
        }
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

            assert!(text.contains(&format!("\"UKismetSystemLibrary__exec{method}\"")));
        }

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
