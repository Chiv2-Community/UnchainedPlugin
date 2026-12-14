use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use quote::{format_ident, quote};
use std::collections::BTreeMap;
use syn::ext::IdentExt;
use syn::parse::{ParseStream, Parser};
use syn::{Ident, ImplItem, ImplItemFn, ItemImpl, LitStr, Type};

mod exec_bindings;
mod method_attributes;
use method_attributes::MethodKind;

/// Bind native C++ methods by reflected class path through the host's Kismet backend.
/// Native methods resolve C++ bodies; `#[dummy]` methods observe exec entry only.
#[proc_macro_attribute]
pub fn kismet_runtime_bindings(args: TokenStream, item: TokenStream) -> TokenStream {
    expand(args.into(), item.into())
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

fn cfg_attributes(attributes: &[syn::Attribute]) -> impl Iterator<Item = &syn::Attribute> {
    attributes
        .iter()
        .filter(|attribute| attribute.path().is_ident("cfg") || attribute.path().is_ident("cfg_attr"))
}

fn is_binding(attr: &syn::Attribute) -> bool {
    attr.path()
        .segments
        .last()
        .is_some_and(|s| s.ident == "bind_resolved_func")
}

fn class_path(input: ParseStream) -> syn::Result<(LitStr, Tokens)> {
    let owner: LitStr = input.parse()?;
    let path = owner.value();
    if !path.starts_with("/Script/") || !path.contains('.') || path.contains('\0') {
        return Err(syn::Error::new_spanned(
            owner,
            "expected a /Script/Package.Class path without NUL",
        ));
    }

    let filter = if input.is_empty() {
        quote!(None)
    } else {
        input.parse::<syn::Token![,]>()?;
        let key: syn::Path = input.parse()?;
        quote!(Some(|selector| selector == #key))
    };
    Ok((owner, filter))
}

fn expand(args: Tokens, item: Tokens) -> syn::Result<Tokens> {
    let (owner, filter) = class_path.parse2(args)?;

    let mut implementation: ItemImpl = syn::parse2(item)?;

    let Type::Path(ty) = implementation.self_ty.as_ref() else {
        return Err(syn::Error::new_spanned(
            &implementation.self_ty,
            "expected a named native type",
        ));
    };

    let class = &ty.path.segments.last().unwrap().ident;

    let implementation_cfg = cfg_attributes(&implementation.attrs);

    let mut bindings = Bindings {
        class,
        owner: &owner,
        filter: &filter,
        items: Vec::new(),
        declarations: Tokens::new(),
        explicit: BTreeMap::new(),
    };
    bindings.expand_items(implementation.items)?;
    implementation.items = bindings.items;
    let declarations = bindings.declarations;

    Ok(quote! {
        #(#implementation_cfg)*
        const _: () = {
            #declarations
            #[::unchained_macros_core::runtime_bindings]
            #implementation
        };
    })
}

fn return_value(output: &syn::ReturnType) -> Option<&Type> {
    match output {
        syn::ReturnType::Default => None,
        syn::ReturnType::Type(_, ty) if matches!(ty.as_ref(), Type::Tuple(t) if t.elems.is_empty()) => None,
        syn::ReturnType::Type(_, ty) => Some(ty),
    }
}

fn mutable_pointer(ty: &Type) -> Option<&Type> {
    match ty {
        Type::Ptr(p) if matches!(p.mutability, syn::PointerMutability::Mut(_)) => Some(&p.elem),
        _ => None,
    }
}

// A hidden return buffer is writable and returned by address.
fn may_have_return_storage(first: &Type, result: &Type) -> bool {
    let storage = match first {
        Type::Reference(r) if r.mutability.is_some() => Some(r.elem.as_ref()),
        ty => mutable_pointer(ty),
    };
    match result {
        Type::Ptr(p) => storage == Some(p.elem.as_ref()),
        Type::Reference(r) => storage == Some(r.elem.as_ref()),
        _ => false,
    }
}

struct Bindings<'a> {
    class: &'a Ident,
    owner: &'a LitStr,
    filter: &'a Tokens,
    declarations: Tokens,
    items: Vec<ImplItem>,
    explicit: BTreeMap<Ident, ImplItemFn>,
}

impl Bindings<'_> {
    fn expand_items(&mut self, items: Vec<ImplItem>) -> syn::Result<()> {
        let mut roots = Vec::new();
        for item in items {
            let ImplItem::Fn(mut method) = item else {
                self.items.push(item);
                continue;
            };
            let kind = MethodKind::take(&mut method)?;
            if !method.attrs.iter().any(is_binding) {
                roots.push((method, kind));
                continue;
            }
            let name = method.sig.ident.unraw();
            if matches!(kind, MethodKind::ExecObserver) {
                return Err(syn::Error::new_spanned(
                    name,
                    "#[dummy] cannot also declare an address binding",
                ));
            }
            if !matches!(kind, MethodKind::Native) {
                // The sender's resolver must not propagate to its siblings.
                let mut root = method.clone();
                root.attrs.retain(|attr| !is_binding(attr));
                roots.push((root, kind));
            }
            if self.explicit.insert(name.clone(), method).is_some() {
                return Err(syn::Error::new_spanned(name, "duplicate explicit binding"));
            }
        }
        for (method, kind) in roots {
            self.expand_method(method, kind)?;
        }
        if let Some(name) = self.explicit.keys().next() {
            return Err(syn::Error::new_spanned(
                name,
                "explicit binding does not override a generated method",
            ));
        }
        Ok(())
    }

    fn expand_method(&mut self, mut method: ImplItemFn, kind: MethodKind) -> syn::Result<()> {
        let name = method.sig.ident.unraw().to_string();
        let owner = self.owner;
        let receiver = method.sig.receiver().map(|receiver| &receiver.kind);
        let has_receiver = receiver.is_some();
        let mut args = method.sig.inputs.iter().skip(usize::from(has_receiver));
        let arity = args.len();
        let result = return_value(&method.sig.output);
        let returns_value = result.is_some();
        let member = if has_receiver {
            name.strip_suffix("_Implementation").unwrap_or(&name)
        } else {
            &name
        };
        let resolver = quote!(::unchained_macros_kismet::KismetReflectionResolver);
        let check;
        let constructor = match kind {
            MethodKind::ExecObserver => {
                self.emit_exec(&method, &name, &Tokens::new())?;
                return exec_bindings::emit_observer(self, &method, &name);
            }
            MethodKind::ValidatedRpc | MethodKind::UnvalidatedRpc => {
                let has_validator = matches!(kind, MethodKind::ValidatedRpc);
                if returns_value
                    || !matches!(receiver, Some(syn::ReceiverKind::Typed(_, ty)) if mutable_pointer(ty).is_some())
                {
                    return Err(syn::Error::new_spanned(
                        &method.sig,
                        "expected a void instance RPC with self: *mut Self",
                    ));
                }
                check = quote!(.with_rpc(#arity, #has_validator));
                self.emit_binding(
                    method.clone(),
                    quote!(unsafe { #resolver::rpc_sender(#owner, #member, #arity, #has_validator) }),
                )?;
                let root = &method.sig.ident;
                let span = proc_macro2::Span::mixed_site().located_at(root.span());
                method.sig.ident = format_ident!("{}_Implementation", root, span = span);
                if has_validator {
                    let mut validator = method.clone();
                    validator.sig.ident = format_ident!("{member}_Validate", span = span);
                    validator.sig.output = syn::parse_quote!(-> bool);
                    let constructor = quote!(unsafe {
                        #resolver::rpc_validator(#owner, #member, #arity)
                    });
                    self.emit_binding(validator, constructor)?;
                }
                quote!(unsafe { #resolver::discover_virtual(#owner, #member) })
            }
            MethodKind::Native => {
                let may_have_hidden_return = match (args.next(), result) {
                    (Some(syn::FnArg::Typed(arg)), Some(ty)) => may_have_return_storage(&arg.ty, ty),
                    _ => false,
                };
                let minimum = arity - usize::from(may_have_hidden_return);
                check = quote!(.with_signature(!#has_receiver, #minimum..=#arity, #returns_value));
                let constructor = if has_receiver { quote!(instance) } else { quote!(new) };
                quote!(#resolver::#constructor(#owner, #member))
            }
        };
        self.emit_exec(&method, member, &check)?;
        self.emit_binding(method, quote!((#constructor)#check))
    }

    fn emit_exec(&mut self, method: &ImplItemFn, member: &str, check: &Tokens) -> syn::Result<()> {
        let exec = format_ident!("exec{}", member, span = method.sig.ident.span());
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
            quote!(::unchained_macros_kismet::KismetReflectionResolver::exec(#owner, #member)#check),
        )
    }

    fn emit_binding(&mut self, mut method: ImplItemFn, constructor: Tokens) -> syn::Result<()> {
        if let Some(explicit) = self.explicit.remove(&method.sig.ident.unraw()) {
            if !cfg_attributes(&explicit.attrs).eq(cfg_attributes(&method.attrs)) {
                return Err(syn::Error::new_spanned(
                    explicit.sig.ident,
                    "use the same cfg guards as the generating method",
                ));
            }
            self.items.push(ImplItem::Fn(explicit));
            return Ok(());
        }
        let resolver = format_ident!(
            "__UNCHAINED_KISMET_RESOLVER_{}",
            method.sig.ident,
            span = proc_macro2::Span::mixed_site()
        );
        let name = &method.sig.ident;
        let key = format!("{}__{name}", self.class);
        let backend = quote!(::unchained_macros_kismet::KismetReflectionResolver<crate::BindingSelector>);
        self.emit_resolver(&method, &resolver, &key, &backend, constructor);
        method
            .attrs
            .push(syn::parse_quote!(#[bind_resolved_func(#backend, &#resolver)]));
        self.items.push(ImplItem::Fn(method));
        Ok(())
    }

    fn emit_resolver(
        &mut self,
        method: &ImplItemFn,
        resolver: &Ident,
        key: &str,
        backend: &Tokens,
        constructor: Tokens,
    ) {
        let filter = self.filter;
        let guards = cfg_attributes(&method.attrs);
        self.declarations.extend(quote! {
            #(#guards)*
            #[allow(non_upper_case_globals)]
            static #resolver: ::unchained_macros_core::Resolver<#backend> = {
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
    use test_case::test_case;

    pub(super) fn expand_controller(methods: Tokens) -> syn::Result<String> {
        expand(
            quote!("/Script/Fixture.Controller"),
            quote!(impl Controller { #methods }),
        )
        .map(|tokens| tokens.to_string())
    }

    #[test_case(syn::parse_quote!(&mut Item), syn::parse_quote!(&mut Item), true; "mutable reference")]
    #[test_case(syn::parse_quote!(*mut Item), syn::parse_quote!(*mut Item), true; "mutable pointer")]
    #[test_case(syn::parse_quote!(*mut World), syn::parse_quote!(*mut Item), false; "different pointee")]
    #[test_case(syn::parse_quote!(&Item), syn::parse_quote!(&Item), false; "shared reference")]
    fn detects_hidden_return_storage(arg: Type, result: Type, should_accept: bool) {
        assert_eq!(may_have_return_storage(&arg, &result), should_accept);
    }

    #[test_case(quote!(#[rpc(with_validation)]); "missing value")]
    #[test_case(quote!(#[rpc(with_validation = "true")]); "string instead of boolean")]
    #[test_case(quote!(#[rpc(with_validation = false, with_validation = true)]); "duplicate option")]
    #[test_case(quote!(#[rpc(unexpected = true)]); "unknown option")]
    #[test_case(quote!(#[rpc] #[rpc]); "duplicate marker")]
    #[test_case(quote!(#[rpc] #[rpc(with_validation = true)]); "conflicting validation")]
    fn invalid_rpc_attributes_are_rejected(attrs: Tokens) {
        assert!(expand_controller(quote!(#attrs unsafe fn Message(self: *mut Self) {})).is_err());
    }

    #[test_case(quote!(#[dummy()]); "empty list")]
    #[test_case(quote!(#[dummy(verified)]); "single option")]
    #[test_case(quote!(#[dummy(verified, dummied)]); "multiple options")]
    #[test_case(quote!(#[dummy = "verified"]); "assigned value")]
    #[test_case(quote!(#[dummy] #[dummy]); "duplicate marker")]
    fn dummy_rejects_parameters_and_duplicates(attrs: Tokens) {
        assert!(expand_controller(quote!(#attrs unsafe fn Call() {})).is_err());
    }

    #[test_case(quote!(#[rpc] #[dummy]); "rpc first")]
    #[test_case(quote!(#[dummy] #[rpc]); "observer first")]
    fn observer_rejects_rpc_in_either_order(attrs: Tokens) {
        let error = expand_controller(quote!(#attrs unsafe fn Call() {})).unwrap_err();
        assert!(error.to_string().contains("cannot be combined"));
    }

    #[test_case(quote!(Message_Implementation); "implementation")]
    #[test_case(quote!(Message_Validate); "validator")]
    fn rpc_attribute_rejects_generated_method_names(name: Tokens) {
        let error = expand_controller(quote!(#[rpc] unsafe fn #name(self: *mut Self) {})).unwrap_err();
        assert!(error.to_string().contains("on the root RPC method"));
    }

    #[test_case(quote!(unsafe fn Message()); "static")]
    #[test_case(quote!(unsafe fn Message(self: *const Self)); "const receiver")]
    #[test_case(quote!(unsafe fn Message(self: *mut Self) -> bool); "nonvoid")]
    fn rpc_rejects_signatures_that_are_valid_only_for_ordinary_methods(signature: Tokens) {
        let error = expand_controller(quote!(#[rpc] #signature {})).unwrap_err();
        assert!(error.to_string().contains("expected a void instance RPC"));
    }

    #[test]
    fn reflected_names_omit_raw_identifier_prefixes_and_implementation_suffixes() {
        let output = expand_controller(quote! {
            #[rpc]
            unsafe fn r#type(self: *mut Self) {}
            #[dummy]
            unsafe fn r#match() {}
            unsafe fn Message_Implementation(self: *mut Self, id: u64) {}
        })
        .unwrap();
        assert!(output.contains("rpc_sender (\"/Script/Fixture.Controller\" , \"type\""));
        assert!(output.contains("KismetExecResolver :: new (\"/Script/Fixture.Controller\" , \"match\""));
        assert!(output.contains("instance (\"/Script/Fixture.Controller\" , \"Message\")"));
        assert!(output.contains("fn execMessage "));
    }

    #[test_case(quote!(#[rpc]), false; "bare marker")]
    #[test_case(quote!(#[rpc()]), false; "empty options")]
    #[test_case(quote!(#[rpc(with_validation = false)]), false; "unvalidated")]
    #[test_case(quote!(#[rpc(with_validation = true)]), true; "validated")]
    fn rpc_emits_exec_implementation_and_optional_validator(attribute: Tokens, expects_validator: bool) {
        let expanded = expand_controller(quote! {
            #attribute unsafe fn Message(self: *mut Self, text: *const FString) {}
        })
        .unwrap();
        assert_eq!(expanded.matches("discover_virtual").count(), 1);
        assert_eq!(expanded.matches("with_rpc").count(), 2);
        assert_eq!(
            expanded.contains("rpc_validator (\"/Script/Fixture.Controller\" , \"Message\" , 1usize)"),
            expects_validator
        );
        assert_eq!(expanded.contains("fn Message_Validate "), expects_validator);
        assert_eq!(expanded.matches("fn execMessage ").count(), 1);
        assert!(!expanded.contains("execMessage_Validate"));
    }

    #[test_case(quote!(), "does not override"; "native")]
    #[test_case(quote!(#[dummy]), "cannot also declare"; "observer")]
    fn runtime_bindings_reject_a_second_address_source(marker: Tokens, diagnostic: &str) {
        let error = expand_controller(quote! {
            #marker
            #[bind_resolved_func(Backend, &DESCRIPTOR)]
            unsafe fn call() {}
        })
        .unwrap_err();
        assert!(error.to_string().contains(diagnostic));
    }

    #[test_case(quote!(Message_Implementation(self: *mut Self)), "discover_virtual"; "implementation")]
    #[test_case(quote!(Message_Validate(self: *mut Self) -> bool), "rpc_validator"; "validator")]
    #[test_case(quote!(execMessage(context: *mut c_void, frame: *mut c_void, result: *mut c_void)), "KismetReflectionResolver :: exec"; "exec")]
    fn explicit_rpc_method_replaces_only_its_own_resolver(signature: Tokens, replaced: &str) {
        let output = expand_controller(quote! {
            #[unchained_macros_core::bind_resolved_func(Early)]
            unsafe fn #signature {}
            #[rpc(with_validation = true)]
            unsafe fn Message(self: *mut Self) {}
        })
        .unwrap();
        assert_eq!(output.matches("Early").count(), 1);
        assert!(!output.contains(replaced));
        assert_eq!(output.matches("inventory :: submit").count(), 3);
        assert!(output.contains("rpc_sender"));
    }

    #[test]
    fn fully_explicit_rpc_registers_no_reflection() {
        let output = expand_controller(quote! {
            #[rpc(with_validation = true)]
            #[bind_resolved_func(Sender)]
            unsafe fn Message(self: *mut Self) {}
            #[bind_resolved_func(Receiver)]
            unsafe fn Message_Implementation(self: *mut Self) {}
            #[bind_resolved_func(Validator)]
            unsafe fn Message_Validate(self: *mut Self) -> bool {}
            #[bind_resolved_func(Exec)]
            unsafe fn execMessage(context: *mut c_void, frame: *mut c_void, result: *mut c_void) {}
        })
        .unwrap();
        assert_eq!(output.matches("bind_resolved_func").count(), 4);
        assert!(!output.contains("KismetReflectionResolver"));
    }

    #[test]
    fn rejects_override_that_would_leave_the_rpc_partially_unbound() {
        let error = expand_controller(quote! {
            #[rpc]
            unsafe fn Message(self: *mut Self) {}
            #[cfg(feature = "early")]
            #[bind_resolved_func(Receiver)]
            unsafe fn Message_Implementation(self: *mut Self) {}
        })
        .unwrap_err();
        assert!(error.to_string().contains("same cfg"));
    }

    #[test]
    fn generated_methods_and_dummy_markers_preserve_visibility() {
        let output = expand_controller(quote! {
            pub unsafe fn Call() {}
            #[dummy]
            pub(crate) unsafe fn Observe(value: bool) {}
        })
        .unwrap();
        assert!(output.contains("pub unsafe fn Call "));
        assert!(output.contains("pub unsafe fn execCall "));
        assert!(output.contains("pub (crate) const Observe "));
        assert!(output.contains("pub (crate) unsafe fn execObserve "));
    }
}
