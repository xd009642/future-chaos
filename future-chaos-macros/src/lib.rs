//! Macro crate to instrument futures with chaos policies.

use proc_macro::TokenStream;
use quote::quote;
use syn::parse::{Parse, ParseStream};
use syn::{Ident, ItemFn, Path, Token, parenthesized, parse_macro_input};

struct ChaosArgs {
    names: syn::punctuated::Punctuated<Ident, Token![,]>,
    strategy: Option<Path>,
}

impl Parse for ChaosArgs {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let keyword: Ident = input.parse()?;
        if keyword != "allow" {
            return Err(syn::Error::new(keyword.span(), "expected allow(...)"));
        }

        let content;
        parenthesized!(content in input);
        let names = content.parse_terminated(Ident::parse, Token![,])?;

        let mut strategy = None;
        if !input.is_empty() {
            input.parse::<Token![,]>()?;
            if !input.is_empty() {
                let keyword: Ident = input.parse()?;
                if keyword != "strategy" {
                    return Err(syn::Error::new(keyword.span(), "expected strategy = ..."));
                }
                input.parse::<Token![=]>()?;
                strategy = Some(input.parse()?);
                if !input.is_empty() {
                    input.parse::<Token![,]>()?;
                }
            }
        }

        if !input.is_empty() {
            return Err(input.error("unexpected chaos argument"));
        }

        Ok(Self { names, strategy })
    }
}

/// Declares which chaos policies an async function permits.
///
/// Syntax: `#[chaos(allow(yielding, delay, panic), strategy = Strategy::Combine)]`.
/// The strategy is optional and accepts a Rust path. Policy names and strategy
/// paths are currently parsed without validation or runtime effect.
#[proc_macro_attribute]
pub fn chaos(args: TokenStream, input: TokenStream) -> TokenStream {
    let args = parse_macro_input!(args as ChaosArgs);
    let function = parse_macro_input!(input as ItemFn);

    if function.sig.asyncness.is_none() {
        return syn::Error::new_spanned(&function.sig, "chaos requires an async function")
            .into_compile_error()
            .into();
    }

    // TODO: Use the allowed names and strategy to construct the active test
    // policy and wrap the original body in Chaos, preserving its output type.
    let (_allowed_names, _strategy) = (args.names, args.strategy);
    quote!(#function).into()
}

#[cfg(test)]
mod tests {
    use super::ChaosArgs;

    /// Existing annotations remain valid without choosing a strategy.
    #[test]
    fn strategy_is_optional() {
        for input in ["allow(delay, panic)", "allow(delay, panic),"] {
            let args = syn::parse_str::<ChaosArgs>(input).expect("valid chaos arguments");
            assert_eq!(args.names.len(), 2);
            assert!(args.strategy.is_none());
        }
    }

    /// Strategy paths support qualification and an optional trailing comma.
    #[test]
    fn accepts_strategy_paths() {
        for input in [
            "allow(yielding, delay, panic), strategy = Strategy::Combine",
            "allow(yielding, delay, panic), strategy = ::future_chaos::Strategy::Select,",
        ] {
            let args = syn::parse_str::<ChaosArgs>(input).expect("valid strategy argument");
            assert_eq!(args.names.len(), 3);
            let path = args.strategy.expect("strategy should be retained");
            assert!(
                path.segments
                    .iter()
                    .any(|segment| segment.ident == "Strategy")
            );
            assert!(matches!(
                path.segments
                    .last()
                    .map(|segment| segment.ident.to_string())
                    .as_deref(),
                Some("Combine" | "Select")
            ));
        }
    }

    /// Misspelled, malformed, and repeated options must not be silently ignored.
    #[test]
    fn rejects_invalid_strategy_arguments() {
        for input in [
            "allow(delay), stratgy = Strategy::Combine",
            "allow(delay), strategy Strategy::Combine",
            "allow(delay), strategy =",
            "allow(delay), strategy = 42",
            "allow(delay), strategy = Strategy::Combine, strategy = Strategy::Select",
            "allow(delay) strategy = Strategy::Combine",
        ] {
            assert!(syn::parse_str::<ChaosArgs>(input).is_err(), "{input}");
        }
    }
}
