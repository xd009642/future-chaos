//! Macro crate to instrument futures with chaos policies.
use proc_macro::TokenStream;
use quote::quote;
use syn::parse::{Parse, ParseStream};
use syn::{Expr, Ident, ItemFn, Path, Token, parenthesized, parse_macro_input, parse_quote};

enum ChaosArgs {
    Policies {
        names: syn::punctuated::Punctuated<Ident, Token![,]>,
        strategy: Option<Path>,
    },
    Policy(Expr),
}

impl Parse for ChaosArgs {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let keyword: Ident = input.parse()?;
        if keyword == "policy" {
            input.parse::<Token![=]>()?;
            let policy = input.parse()?;
            if !input.is_empty() {
                input.parse::<Token![,]>()?;
            }
            if !input.is_empty() {
                return Err(input.error("policy cannot be combined with other chaos arguments"));
            }
            return Ok(Self::Policy(policy));
        }
        if keyword != "policies" {
            return Err(syn::Error::new(
                keyword.span(),
                "expected policies(...) or policy = ...",
            ));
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

        Ok(Self::Policies { names, strategy })
    }
}

/// Configures chaos policies for an async function.
///
/// Use `#[chaos(policies(yielding, delay, panic), strategy = Strategy::Combine)]`
/// or supply a complete policy with `#[chaos(policy = make_policy())]`.
/// The strategy is optional and accepts a Rust path; it cannot be combined with
/// `policy = ...`. Arguments are currently parsed without runtime effect.
#[proc_macro_attribute]
pub fn chaos(args: TokenStream, input: TokenStream) -> TokenStream {
    let args = parse_macro_input!(args as ChaosArgs);
    let mut function = parse_macro_input!(input as ItemFn);

    if function.sig.asyncness.is_none() {
        return syn::Error::new_spanned(&function.sig, "chaos requires an async function")
            .into_compile_error()
            .into();
    }

    let body = function.block;

    match args {
        ChaosArgs::Policies { names, strategy } => {
            let (_names, _strategy) = (names, strategy);

            function.block = parse_quote!({
                let policy = todo!();
                future_chaos::Chaos::new(async move #body, policy).await;
            })
        }
        ChaosArgs::Policy(policy) => {
            function.block = parse_quote!({
                future_chaos::Chaos::new(async move #body, #policy).await
            })
        }
    }
    quote!(#function).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Misspelled, malformed, and repeated options must not be silently ignored.
    #[test]
    fn rejects_invalid_strategy_arguments() {
        for input in [
            "policies(delay), stratgy = Strategy::Combine",
            "policies(delay), strategy Strategy::Combine",
            "policies(delay), strategy =",
            "policies(delay), strategy = 42",
            "policies(delay), strategy = Strategy::Combine, strategy = Strategy::SelectRandom",
            "policies(delay) strategy = Strategy::Combine",
        ] {
            assert!(syn::parse_str::<ChaosArgs>(input).is_err(), "{input}");
        }
    }

    /// The two construction forms are exclusive and require complete syntax.
    #[test]
    fn rejects_mixed_or_invalid_policy_arguments() {
        for input in [
            "policy = make_policy(), policies(delay)",
            "policy = make_policy(), strategy = Strategy::Combine",
            "policies(delay), policy = make_policy()",
            "policies(delay), strategy = Strategy::Combine, policy = make_policy()",
            "policy = first(), policy = second()",
            "policy =",
            "policy make_policy()",
            "policy = make_policy() trailing",
            "allow(delay)",
        ] {
            assert!(syn::parse_str::<ChaosArgs>(input).is_err(), "{input}");
        }
    }
}
