use darling::FromMeta;
use syn::{Error, ImplItemFn, LitBool};

#[derive(Default, FromMeta)]
#[darling(from_word = || Ok(Self::default()))]
struct RpcArgs {
    with_validation: Option<LitBool>,
}

pub(super) enum MethodKind {
    Native,
    ExecObserver,
    ValidatedRpc,
    UnvalidatedRpc,
}

impl MethodKind {
    pub fn take(method: &mut ImplItemFn, name: &str) -> syn::Result<Self> {
        let mut kind = Self::Native;
        for attr in std::mem::take(&mut method.attrs) {
            let path = attr.path();
            let next = if path.is_ident("rpc") {
                if name.ends_with("_Implementation") || name.ends_with("_Validate") {
                    return Err(Error::new_spanned(
                        attr,
                        "Place #[rpc] on the root RPC method; its receiver methods are generated",
                    ));
                }
                let args = RpcArgs::from_meta(&attr.meta)?;
                if args.with_validation.is_some_and(|value| value.value) {
                    Self::ValidatedRpc
                } else {
                    Self::UnvalidatedRpc
                }
            } else if path.is_ident("dummy") {
                attr.meta.require_path_only()?;
                Self::ExecObserver
            } else if path.segments.last().is_some_and(|s| s.ident == "bind_resolved_func") {
                return Err(Error::new_spanned(
                    attr,
                    "Kismet methods cannot also declare an address binding",
                ));
            } else {
                method.attrs.push(attr);
                continue;
            };
            kind = match (kind, next) {
                (Self::Native, next) => next,
                (Self::ExecObserver, Self::ExecObserver) => return Err(Error::new_spanned(attr, "duplicate #[dummy]")),
                (Self::ExecObserver, _) | (_, Self::ExecObserver) => {
                    return Err(Error::new_spanned(attr, "#[dummy] cannot be combined with #[rpc]"))
                }
                _ => return Err(Error::new_spanned(attr, "duplicate #[rpc]")),
            };
        }
        Ok(kind)
    }
}
