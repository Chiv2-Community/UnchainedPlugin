use quote::ToTokens;
use syn::ImplItemFn;

pub(super) struct Rpc {
    pub with_validation: bool,
}

impl Rpc {
    pub fn take(method: &mut ImplItemFn) -> syn::Result<Option<Self>> {
        let Some(index) = method.attrs.iter().position(|a| a.path().is_ident("kismet_rpc")) else {
            return Ok(None);
        };
        let attr = method.attrs.remove(index);
        let with_validation = validation_option(&attr)?;
        let name = method.sig.ident.to_string();
        for other in &method.attrs {
            if other.path().is_ident("dummy") {
                return Err(syn::Error::new_spanned(
                    other,
                    "#[dummy] cannot be combined with #[kismet_rpc]",
                ));
            }
            if other.path().is_ident("kismet_rpc") {
                return Err(syn::Error::new_spanned(other, "duplicate #[kismet_rpc]"));
            }
        }
        if name.ends_with("_Implementation") || name.ends_with("_Validate") {
            return Err(syn::Error::new_spanned(
                attr,
                "Place #[kismet_rpc] on the root RPC method; its receiver methods are generated",
            ));
        }
        Ok(Some(Self { with_validation }))
    }
}

fn validation_option(attr: &syn::Attribute) -> syn::Result<bool> {
    if matches!(attr.meta, syn::Meta::Path(_)) {
        return Ok(false);
    }
    let mut with_validation_opt = None;
    attr.parse_nested_meta(|meta| {
        if !meta.path.is_ident("with_validation") {
            let option = meta.path.to_token_stream();
            return Err(meta.error(format!(
                "unknown kismet_rpc option `{option}`; expected `with_validation`"
            )));
        }
        if with_validation_opt.is_some() {
            return Err(meta.error("duplicate with_validation option"));
        }
        with_validation_opt = Some(meta.value()?.parse::<syn::LitBool>()?.value);
        Ok(())
    })?;
    Ok(with_validation_opt.unwrap_or(false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rpc_attribute_rejects_generated_method_names() {
        for name in ["Message_Implementation", "Message_Validate"] {
            let name = quote::format_ident!("{name}");
            let mut method = syn::parse_quote!(#[kismet_rpc] unsafe fn #name(self: *mut Self) {});
            let error = Rpc::take(&mut method).err().expect("expected a placement error");
            assert!(error.to_string().contains("on the root RPC method"));
        }
    }
}
