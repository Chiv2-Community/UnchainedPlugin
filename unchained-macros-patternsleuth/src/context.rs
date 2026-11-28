//! Pass a typed selector into the upstream evaluator, which accepts only function pointers.

use patternsleuth::resolvers::futures::future::{join_all, BoxFuture};
use patternsleuth::{
    image::Image,
    resolvers::{AsyncContext, DynResolverFactory, Resolution, ResolverFactory},
};

use std::any::Any;
use std::{cell::RefCell, sync::Arc};
use unchained_macros_core::Selector;

pub trait SelectorContextExt: Selector {
    fn eval<'env, F, T: Send + Sync>(self, image: &'env Image<'_>, f: F) -> T
    where
        F: for<'ctx> FnOnce(&'ctx AsyncContext<'env>) -> BoxFuture<'ctx, T> + Send + Sync + 'env;

    fn resolve_many(
        self,
        image: &Image<'_>,
        resolvers: &[fn() -> &'static DynResolverFactory],
    ) -> Vec<patternsleuth::resolvers::Result<Arc<dyn Resolution>>>;
}

impl<S: Selector> SelectorContextExt for S {
    fn eval<'env, F, T: Send + Sync>(self, image: &'env Image<'_>, f: F) -> T
    where
        F: for<'ctx> FnOnce(&'ctx AsyncContext<'env>) -> BoxFuture<'ctx, T> + Send + Sync + 'env,
    {
        let _scope = SelectorScope(ACTIVE_SELECTOR.with(|active| active.replace(Some(Box::new(self)))));

        patternsleuth::resolvers::eval(image, |ctx| {
            Box::pin(async move {
                context_selector::<S>(ctx)
                    .await
                    .expect("explicit selector must be available");

                f(ctx).await
            })
        })
    }

    fn resolve_many(
        self,
        image: &Image<'_>,
        resolvers: &[fn() -> &'static DynResolverFactory],
    ) -> Vec<patternsleuth::resolvers::Result<Arc<dyn Resolution>>> {
        let factories: Vec<_> = resolvers.iter().map(|resolver| resolver().factory).collect();

        self.eval(image, |ctx| {
            Box::pin(async move { join_all(factories.into_iter().map(|factory| factory(ctx))).await })
        })
    }
}

// Patternsleuth's synchronous eval drives its futures on a local executor. Seed the
// context once; transitive resolvers read the same typed value from its cache.
thread_local! {
    static ACTIVE_SELECTOR: RefCell<Option<Box<dyn Any>>> = const { RefCell::new(None) };
}
struct SelectorScope(Option<Box<dyn Any>>);
impl Drop for SelectorScope {
    fn drop(&mut self) {
        ACTIVE_SELECTOR.with(|active| active.replace(self.0.take()));
    }
}
#[doc(hidden)]
pub async fn context_selector<S: Selector>(ctx: &AsyncContext<'_>) -> patternsleuth::resolvers::Result<S> {
    struct Selected<S>(S);
    let value = ctx
        .resolve(&ResolverFactory {
            name: "scan selector",
            factory: |_| {
                Box::pin(async {
                    ACTIVE_SELECTOR
                        .with(|active| active.borrow().as_deref().and_then(|s| s.downcast_ref::<S>()).copied())
                        .map(Selected)
                        .ok_or_else(|| {
                            patternsleuth::resolvers::ResolveError::new_msg(format!(
                                "Missing scan selector {}",
                                std::any::type_name::<S>()
                            ))
                        })
                })
            },
        })
        .await?;
    Ok(value.0)
}
