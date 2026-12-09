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
            return Err(meta.error("unknown kismet_rpc option; supported option: with_validation"));
        }
        if with_validation_opt.is_some() {
            return Err(meta.error("duplicate with_validation option"));
        }
        with_validation_opt = Some(meta.value()?.parse::<syn::LitBool>()?.value);
        Ok(())
    })?;
    Ok(with_validation_opt.unwrap_or(false))
}
