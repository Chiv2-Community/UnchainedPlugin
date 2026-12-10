use super::NativeTargetResolution;
use darling::FromMeta;
use syn::{Error, ImplItemFn, LitBool, Meta};

#[derive(Default, FromMeta)]
#[darling(from_word = || Ok(Self::default()))]
pub(super) struct RpcArgs {
    pub with_validation: Option<LitBool>,
}

pub(super) struct MethodAttributes {
    pub rpc: Option<RpcArgs>,
    pub dummy: bool,
    pub resolution: NativeTargetResolution,
}

impl MethodAttributes {
    pub fn take(method: &mut ImplItemFn) -> syn::Result<Self> {
        let mut rpc = None;
        let mut dummy = false;
        let mut resolution = NativeTargetResolution::DirectCall;
        for attr in std::mem::take(&mut method.attrs) {
            let path = attr.path();
            if path.is_ident("kismet_rpc") {
                if rpc.is_some() {
                    return Err(Error::new_spanned(attr, "duplicate #[kismet_rpc]"));
                }
                let name = method.sig.ident.to_string();
                if name.ends_with("_Implementation") || name.ends_with("_Validate") {
                    return Err(Error::new_spanned(
                        attr,
                        "Place #[kismet_rpc] on the root RPC method; its receiver methods are generated",
                    ));
                }
                rpc = Some(RpcArgs::from_meta(&attr.meta)?);
            } else if path.is_ident("dummy") {
                if dummy {
                    return Err(Error::new_spanned(attr, "duplicate #[dummy]"));
                }
                if !matches!(attr.meta, Meta::Path(_)) {
                    return Err(Error::new_spanned(attr, "#[dummy] takes no parameters"));
                }
                dummy = true;
            } else if path.is_ident("kismet_virtual") {
                if !matches!(resolution, NativeTargetResolution::DirectCall) {
                    return Err(Error::new_spanned(attr, "duplicate #[kismet_virtual]"));
                }
                resolution = match attr.meta {
                    Meta::Path(_) => NativeTargetResolution::DiscoverVirtual,
                    _ => NativeTargetResolution::VirtualSlot(attr.parse_args()?),
                };
            } else if path.segments.last().is_some_and(|s| s.ident == "bind_resolved_func") {
                return Err(Error::new_spanned(
                    attr,
                    "Kismet methods cannot also declare an address binding",
                ));
            } else {
                method.attrs.push(attr);
            }
        }
        if rpc.is_some() {
            if dummy {
                return Err(Error::new_spanned(
                    &method.sig.ident,
                    "#[dummy] cannot be combined with #[kismet_rpc]",
                ));
            }
            if matches!(resolution, NativeTargetResolution::DirectCall) {
                resolution = NativeTargetResolution::DiscoverVirtual;
            }
        }
        Ok(Self { rpc, dummy, resolution })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use syn::parse_quote;

    #[test]
    fn rpc_attribute_rejects_generated_method_names() {
        for name in ["Message_Implementation", "Message_Validate"] {
            let name = quote::format_ident!("{name}");
            let mut method = parse_quote!(#[kismet_rpc] unsafe fn #name(self: *mut Self) {});
            let error = MethodAttributes::take(&mut method)
                .err()
                .expect("expected a placement error");
            assert!(error.to_string().contains("on the root RPC method"));
        }
    }

    #[test]
    fn rpc_options_require_a_single_literal_boolean() {
        for args in [
            quote::quote!(with_validation),
            quote::quote!(with_validation = "true"),
            quote::quote!(with_validation = false, with_validation = true),
            quote::quote!(unexpected = true),
        ] {
            let attr: syn::Attribute = parse_quote!(#[kismet_rpc(#args)]);
            assert!(RpcArgs::from_meta(&attr.meta).is_err(), "accepted {args}");
        }
    }
}
