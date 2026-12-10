use crate::{cfg_attributes, Bindings};
use proc_macro2::TokenStream as Tokens;
use quote::{format_ident, quote};
use syn::ext::IdentExt;
use syn::{FnArg, Type};

pub(super) fn emit_dummy(bindings: &mut Bindings<'_>, method: &syn::ImplItemFn) -> syn::Result<()> {
    let class = bindings.class;
    let owner = bindings.owner;
    let filter = bindings.filter;
    let signature = &method.sig;

    if !matches!(signature.safety, syn::Safety::Unsafe(_))
        || signature.abi.is_some()
        || signature.asyncness.is_some()
        || signature.constness.is_some()
        || signature.variadic.is_some()
        || !signature.generics.params.is_empty()
        || signature.generics.where_clause.is_some()
        || !method.block.stmts.is_empty()
    {
        return Err(syn::Error::new_spanned(
            method,
            "use an empty unsafe non-generic exec declaration without an ABI",
        ));
    }

    let method_name = &signature.ident;
    let member = method_name.unraw().to_string();
    let prefix = format_ident!("__UNCHAINED_EXEC_{}_{}", class, method_name);
    let resolver = format_ident!("{}_RESOLVER", prefix);
    let binding = format_ident!("{}_BINDING", prefix);
    let descriptor = format_ident!("{}_LISTENERS", prefix);
    let dispatch = format_ident!("{}_dispatch", prefix);
    let entry = format_ident!("{}_entry", prefix);
    let associated = format_ident!("__UNCHAINED_TARGET_{}", method_name);
    let visibility = &method.vis;

    let attributes = &method.attrs;
    let attributes_cfg: Vec<_> = cfg_attributes(attributes).collect();
    let mut types = Vec::new();
    let mut parameters = Vec::new();
    let mut arguments = Vec::new();

    for (index, input) in signature.inputs.iter().enumerate() {
        let FnArg::Typed(input) = input else {
            return Err(syn::Error::new_spanned(
                input,
                "exec declarations take explicit inputs; omit the `self` parameter",
            ));
        };

        let ty = value_type(&input.ty)?;
        parameters.push(parameter(ty)?);
        let slot = quote!(inputs.get(#index).expect("validated exec argument"));
        arguments.push(if matches!(ty, Type::Path(path) if path.path.segments.last().is_some_and(|segment| segment.ident == "bool")) {
            quote!(&#slot.boolean())
        } else {
            quote!(#slot.borrow::<#ty>())
        });
        types.push(ty);
    }

    let result_parameter = match crate::return_value(&signature.output) {
        None => quote!(None),
        Some(ty @ Type::Reference(_)) => {
            return Err(syn::Error::new_spanned(ty, "exec result references are unsupported"))
        }

        Some(ty) => {
            let parameter = parameter(ty)?;

            quote!(Some(#parameter))
        }
    };

    let listener_type =
        quote!(::unchained_macros_kismet::DummyExecTarget<unsafe fn(#(&#types),*), crate::BindingSelector>);

    bindings.items.push(syn::parse_quote! {
        #(#attributes)*
        #[allow(non_upper_case_globals)]
        #[doc = "Entry-only dummy observation marker. This is not a native-call binding."]
        #visibility const #method_name: () = ();
    });
    bindings.items.push(syn::parse_quote! {
        #(#attributes_cfg)*
        #[allow(non_upper_case_globals)]
        #[doc(hidden)]
        #visibility const #associated: &'static #listener_type = &#descriptor;
    });
    let backend = quote!(::unchained_macros_kismet::KismetExecResolver<crate::BindingSelector>);
    bindings.declarations.extend(quote! {
        #(#attributes_cfg)*
        #[allow(non_upper_case_globals)]
        static #resolver: ::unchained_macros_core::Resolver<#backend> = {
            ::unchained_macros_core::__private::inventory::submit! {
                &#resolver as &dyn ::unchained_macros_core::__private::ResolverInfo
            }
            ::unchained_macros_core::Resolver {
                name: concat!(stringify!(#class), "__", #member, "__exec"),
                implementation: unsafe { ::unchained_macros_kismet::KismetExecResolver::new(
                    #owner, #member, &[#(#parameters),*], #result_parameter,
                ) },
                filter: #filter,
            }
        };

        #(#attributes_cfg)*
        #[allow(non_upper_case_globals)]
        static #binding: ::unchained_macros_core::FunctionBinding<#backend> = {
            ::unchained_macros_core::__private::inventory::submit! {
                &#binding as &dyn ::unchained_macros_core::__private::FunctionInfo
            }
            ::unchained_macros_core::FunctionBinding::new(concat!(stringify!(#class), "::", #member, " [exec]"), &#resolver)
        };
        #(#attributes_cfg)*
        #[allow(non_upper_case_globals)]
        static #descriptor: #listener_type =
            unsafe { ::unchained_macros_kismet::DummyExecTarget::new(&#binding, #dispatch) };
        #(#attributes_cfg)*
        #[allow(non_snake_case)]
        unsafe fn #entry(inputs: ::unchained_macros_kismet::observation::Inputs<'_>) {
            use ::unchained_macros_core::SupportsEntry as _;
            #descriptor.observe_entry(|callback| unsafe { callback(#(#arguments),*) });
        }

        #(#attributes_cfg)*
        #[allow(non_snake_case)]
        unsafe extern "system" fn #dispatch(context: *mut ::core::ffi::c_void, frame: *mut ::core::ffi::c_void, result: *mut ::core::ffi::c_void) {
            unsafe { #descriptor.dispatch(context, frame, result, #entry); }
        }
    });
    Ok(())
}

fn value_type(ty: &Type) -> syn::Result<&Type> {
    if let Type::Reference(reference) = ty {
        if reference.mutability.is_some() || reference.lifetime.is_some() {
            return Err(syn::Error::new_spanned(
                ty,
                "exec observations require immutable call-scoped borrows",
            ));
        }

        Ok(&reference.elem)
    } else {
        Ok(ty)
    }
}

fn parameter(ty: &Type) -> syn::Result<Tokens> {
    let kind = match ty {
        Type::Ptr(pointer) if matches!(&*pointer.elem, Type::Path(path) if path.path.segments.last().unwrap().ident == "UObject") => {
            "ObjectProperty"
        }

        Type::Path(path) => match path.path.segments.last().unwrap().ident.to_string().as_str() {
            "bool" => "BoolProperty",
            "u8" => "ByteProperty",
            "i32" => "IntProperty",
            "f32" => "FloatProperty",
            "FString" => "StrProperty",
            "FText" => "TextProperty",
            "FLinearColor" => "StructProperty:LinearColor",
            _ => return Err(syn::Error::new_spanned(ty, "unsupported exec observation type")),
        },

        _ => return Err(syn::Error::new_spanned(ty, "unsupported exec observation type")),
    };

    Ok(quote!(::unchained_macros_kismet::schema::Parameter {
        kind: #kind, size: ::core::mem::size_of::<#ty>(),
    }))
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::expand;

    #[test]
    fn dummy_marker_keeps_exec_dispatch() {
        let output = expand(
            quote!("/Script/Fixture.Library"),
            quote! {
                impl Library {
                    #[dummy]
                    pub unsafe fn PrintWarning(message: &FString) {}
                }
            },
        )
        .unwrap()
        .to_string();

        assert!(output.contains("DummyExecTarget"));

        assert!(output.contains(". dispatch (context , frame , result"));

        assert!(!output.contains("RawDetour"));
    }

    #[test]
    fn dummy_rejects_parameters_and_duplicates() {
        for attributes in [
            quote!(#[dummy()]),
            quote!(#[dummy(verified)]),
            quote!(#[dummy(verified, dummied)]),
            quote!(#[dummy = "verified"]),
            quote!(#[dummy] #[dummy]),
        ] {
            assert!(expand(
                quote!("/Script/Fixture.Library"),
                quote! {
                    impl Library { #attributes unsafe fn Call() {} }
                }
            )
            .is_err());
        }
    }

    #[test]
    fn unsupported_results_and_mutable_borrows_are_rejected() {
        for declaration in [
            quote!(impl Library { #[dummy] unsafe fn Call(value: &mut FString) {} }),
            quote!(impl Library { #[dummy] unsafe fn Call() -> UnsupportedAggregate {} }),
            quote!(impl Library { #[dummy] unsafe fn Call(&self) {} }),
            quote!(impl Library { #[dummy] unsafe fn Call() { todo!() } }),
            quote!(impl Library { #[dummy] unsafe fn Call<T>(value: T) {} }),
        ] {
            assert!(expand(quote!("/Script/Fixture.Library"), declaration).is_err());
        }
    }

    #[test]
    fn cfgs_cover_resolver_descriptor_dispatch_and_inventory() {
        let output = expand(
            quote!("/Script/Fixture.Library"),
            quote! {
                #[cfg(feature = "outer")]
                impl Library {
                    #[cfg(feature = "inner")]
                    #[dummy]
                    pub unsafe fn Call() {}
                }
            },
        )
        .unwrap();

        let scope: syn::ItemConst = syn::parse2(output).unwrap();
        let assert_guard = |attrs: &[syn::Attribute], feature: &str| {
            let mut guards = cfg_attributes(attrs);
            let guard = guards.next().expect("missing cfg guard");
            assert_eq!(
                quote!(#guard).to_string(),
                quote!(#[cfg(feature = #feature)]).to_string()
            );
            assert!(guards.next().is_none());
        };
        assert_guard(&scope.attrs, "outer");

        let syn::Expr::Block(block) = &*scope.expr else {
            panic!("expected block")
        };

        for statement in &block.block.stmts {
            match statement {
                syn::Stmt::Item(syn::Item::Static(item)) => assert_guard(&item.attrs, "inner"),
                syn::Stmt::Item(syn::Item::Fn(item)) => assert_guard(&item.attrs, "inner"),
                syn::Stmt::Item(syn::Item::Impl(item)) => {
                    assert_guard(&item.attrs, "outer");
                    for associated in &item.items {
                        match associated {
                            syn::ImplItem::Fn(wrapper) => assert_guard(&wrapper.attrs, "inner"),
                            syn::ImplItem::Const(marker) => assert_guard(&marker.attrs, "inner"),
                            _ => panic!("unexpected associated item"),
                        }
                    }
                }
                _ => panic!("unexpected helper"),
            }
        }
    }

    #[test]
    fn qualified_bool_inputs_always_decode_vm_bool32() {
        let output = expand(
            quote!("/Script/Fixture.Library"),
            quote! {
                impl Library {
                    #[dummy]
                    unsafe fn Call(value: std::primitive::bool) {}
                }
            },
        )
        .unwrap()
        .to_string();

        assert!(output.contains(". boolean ()"));

        assert!(!output.contains("borrow :: < std :: primitive :: bool >"));
    }
}
