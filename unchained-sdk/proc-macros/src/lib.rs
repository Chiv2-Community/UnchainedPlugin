use proc_macro::TokenStream;

/// Return early from a unit-returning function called off the game thread.
#[proc_macro_attribute]
pub fn require_game_thread(args: TokenStream, item: TokenStream) -> TokenStream {
    if !args.is_empty() {
        return syn::Error::new(
            proc_macro2::Span::call_site(),
            "use require_game_thread_or_return! for a custom return value",
        )
        .to_compile_error()
        .into();
    }
    let mut function = syn::parse_macro_input!(item as syn::ItemFn);
    function.block.stmts.insert(
        0,
        syn::parse_quote! {
            ::unchained_sdk::macros::require_game_thread_or_return!(@check (), "this function must run on the game thread. Aborting function call.");
        },
    );
    quote::quote!(#function).into()
}
