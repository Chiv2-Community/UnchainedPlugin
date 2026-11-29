//! Pass a typed selector into the upstream evaluator, which accepts only function pointers.

use patternsleuth::resolvers::futures::future::{join_all, BoxFuture};
use patternsleuth::{image::Image, resolvers::AsyncContext};

use unchained_macros_core::Selector;

pub trait SelectorContextExt: Selector {
    fn eval<'env, F, T: Send + Sync>(self, image: &'env Image<'_>, f: F) -> T
    where
        F: for<'ctx> FnOnce(&'ctx AsyncContext<'env>) -> BoxFuture<'ctx, T> + Send + Sync + 'env;

    fn resolve_many(
        self,
        image: &Image<'_>,
        resolvers: &[&crate::ScanRoot],
    ) -> Vec<patternsleuth::resolvers::Result<u64>>;
}

impl<S: Selector> SelectorContextExt for S {
    fn eval<'env, F, T: Send + Sync>(self, image: &'env Image<'_>, f: F) -> T
    where
        F: for<'ctx> FnOnce(&'ctx AsyncContext<'env>) -> BoxFuture<'ctx, T> + Send + Sync + 'env,
    {
        patternsleuth::resolvers::eval_with_input(image, self, f)
    }

    fn resolve_many(
        self,
        image: &Image<'_>,
        resolvers: &[&crate::ScanRoot],
    ) -> Vec<patternsleuth::resolvers::Result<u64>> {
        let factories: Vec<_> = resolvers.iter().map(|resolver| resolver.resolve).collect();

        self.eval(image, |ctx| {
            Box::pin(async move { join_all(factories.into_iter().map(|factory| factory(ctx))).await })
        })
    }
}

#[doc(hidden)]
pub fn context_selector<S: Selector>(ctx: &AsyncContext<'_>) -> patternsleuth::resolvers::Result<S> {
    ctx.input::<S>().copied().ok_or_else(|| {
        patternsleuth::resolvers::ResolveError::new_msg(format!("Missing scan selector {}", std::any::type_name::<S>()))
    })
}
