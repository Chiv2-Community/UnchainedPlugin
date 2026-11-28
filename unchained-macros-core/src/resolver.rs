//! Backend-independent resolver contracts and typed discovery.

use crate::Selector;
use std::{
    any::{Any, TypeId},
    num::NonZeroUsize,
};

pub trait AddressResolver: Send + Sync + 'static {
    type Context;
    type Selector: Selector;

    /// # Safety
    /// The host must satisfy the backend's readiness, threading, and ABI contracts.
    unsafe fn resolve(&self, context: &Self::Context) -> Result<NonZeroUsize, String>;
}

pub struct Resolver<R: AddressResolver> {
    pub name: &'static str,
    pub implementation: R,
    pub filter: Option<fn(R::Selector) -> bool>,
}

impl<R: AddressResolver> Resolver<R> {
    pub fn supports(&self, selector: R::Selector) -> bool {
        self.filter.is_none_or(|allows| allows(selector))
    }
}

#[doc(hidden)]
pub trait ResolverInfo: Any + Send + Sync {
    fn name(&self) -> &'static str;

    fn backend(&self) -> TypeId;

    fn identity(&self) -> *const ();
}

impl<R: AddressResolver> ResolverInfo for Resolver<R> {
    fn name(&self) -> &'static str {
        self.name
    }

    fn backend(&self) -> TypeId {
        TypeId::of::<R>()
    }

    fn identity(&self) -> *const () {
        (self as *const Self).cast()
    }
}

inventory::collect!(&'static dyn ResolverInfo);

pub fn resolver_inventory_for<R: AddressResolver>() -> impl Iterator<Item = &'static Resolver<R>> {
    inventory::iter::<&'static dyn ResolverInfo>
        .into_iter()
        .filter_map(|entry| (*entry as &dyn Any).downcast_ref())
}

pub fn supports_resolver_for<R: AddressResolver>(selector: R::Selector, name: &str) -> bool {
    resolver_inventory_for::<R>()
        .filter(|r| r.name == name)
        .all(|r| r.supports(selector))
}

pub(crate) fn supports_callback<R: AddressResolver>(resolver: &dyn ResolverInfo, selector: R::Selector) -> bool {
    (resolver as &dyn Any)
        .downcast_ref::<Resolver<R>>()
        .is_some_and(|r| r.supports(selector))
}
