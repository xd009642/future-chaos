//! Macro crate to instrument futures with chaos policies.
use proc_macro::TokenStream;
use quote::quote;
use syn::parse::{Parse, ParseStream};
use syn::visit_mut::{self, VisitMut};
use syn::{Expr, Ident, ItemFn, Token, parse_macro_input, parse_quote};

mod concurrency;

struct ChaosArgs {
    policy: Expr,
}

impl Parse for ChaosArgs {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let keyword: Ident = input.parse()?;
        if keyword != "policy" {
            return Err(syn::Error::new(keyword.span(), "expected policy = ..."));
        }
        input.parse::<Token![=]>()?;
        let policy = input.parse()?;
        if !input.is_empty() {
            input.parse::<Token![,]>()?;
        }
        if !input.is_empty() {
            return Err(input.error("policy cannot be combined with other chaos arguments"));
        }
        Ok(Self { policy })
    }
}

/// Wraps each explicit `.await` in an async function with a chaos policy.
///
/// Use `#[chaos(policy = make_policy())]`. The policy expression is evaluated
/// afresh whenever an instrumented future is constructed, so each wrapper owns
/// its policy state. Nested async blocks and closures are included.
///
/// Tokio's `select!` and `join!` are also instrumented, wrapping each branch
/// future and traversing branch expressions, select guards and handlers. Both
/// `tokio::select!` / `tokio::join!` and unqualified calls are recognized;
/// unqualified calls are assumed to use Tokio's syntax. Renamed imports and
/// other qualified paths are not resolved.
/// Select constructs policies even for disabled branches, just as Tokio
/// evaluates their future expressions; only selected handlers are executed.
///
/// Nested items (such as local functions) and other macro inputs are untouched.
/// Functions without awaits or recognized macros are unchanged.
#[proc_macro_attribute]
pub fn chaos(args: TokenStream, input: TokenStream) -> TokenStream {
    let args = parse_macro_input!(args as ChaosArgs);
    let mut function = parse_macro_input!(input as ItemFn);

    if function.sig.asyncness.is_none() {
        return syn::Error::new_spanned(&function.sig, "chaos requires an async function")
            .into_compile_error()
            .into();
    }

    let mut wrapper = WrapAwaits {
        policy: &args.policy,
        error: None,
    };
    wrapper.visit_block_mut(&mut function.block);
    if let Some(error) = wrapper.error {
        return error.into_compile_error().into();
    }
    quote!(#function).into()
}

struct WrapAwaits<'a> {
    policy: &'a Expr,
    error: Option<syn::Error>,
}

impl WrapAwaits<'_> {
    fn wrap_future(&self, base: &Expr) -> Expr {
        let policy = self.policy;
        parse_quote!(::future_chaos::Chaos::new(
            ::core::future::IntoFuture::into_future(#base),
            #policy
        ))
    }
}

impl VisitMut for WrapAwaits<'_> {
    fn visit_expr_await_mut(&mut self, expr: &mut syn::ExprAwait) {
        // Visit the original operand first so chained awaits are each wrapped
        // once, without recursing into the generated wrapper or policy.
        visit_mut::visit_expr_await_mut(self, expr);
        expr.base = Box::new(self.wrap_future(&expr.base));
    }

    fn visit_macro_mut(&mut self, mac: &mut syn::Macro) {
        if let Err(error) = concurrency::instrument(mac, self) {
            if let Some(previous) = &mut self.error {
                previous.combine(error);
            } else {
                self.error = Some(error);
            }
        }
    }

    fn visit_item_mut(&mut self, _item: &mut syn::Item) {
        // A local function is a separate instrumentation boundary and cannot
        // capture a policy expression referring to the enclosing function's locals.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The removed shorthand must be rejected even when its syntax was valid.
    #[test]
    fn rejects_unsupported_policy_shorthand() {
        for input in [
            "policies()",
            "policies(yielding, delay, panic)",
            "policies(yielding, delay, panic), strategy = Strategy::Combine",
            "strategy = Strategy::Combine",
        ] {
            assert!(syn::parse_str::<ChaosArgs>(input).is_err(), "{input}");
        }
    }

    /// Policy expressions, including fallible factories and trailing commas,
    /// remain valid after removing the shorthand.
    #[test]
    fn accepts_policy_expressions() {
        for input in [
            "policy = make_policy()",
            "policy = make_policy()?,",
            "policy = { make_policy() }",
        ] {
            assert!(syn::parse_str::<ChaosArgs>(input).is_ok(), "{input}");
        }
    }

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

    /// Policy expressions require complete syntax and reject extra arguments.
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
