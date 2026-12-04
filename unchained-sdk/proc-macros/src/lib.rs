use proc_macro::TokenStream;

/// Return early from a function called off the game thread.
/// Pass a fallback expression for non-unit returns, e.g. `#[require_game_thread(None)]`.
#[proc_macro_attribute]
pub fn require_game_thread(args: TokenStream, item: TokenStream) -> TokenStream {
    let fallback = if args.is_empty() {
        syn::parse_quote!(())
    } else {
        syn::parse_macro_input!(args as syn::Expr)
    };
    let mut function = syn::parse_macro_input!(item as syn::ItemFn);
    function.block.stmts.insert(
        0,
        syn::parse_quote! {
            ::unchained_sdk::macros::require_game_thread_or_return!(@check #fallback, "this function must run on the game thread. Aborting function call.");
        },
    );
    quote::quote!(#function).into()
}
