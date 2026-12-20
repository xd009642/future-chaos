use super::WrapAwaits;
use proc_macro2::TokenStream;
use quote::quote;
use syn::{
    Expr, Macro, Pat, Token,
    parse::{Parse, ParseStream},
    punctuated::Punctuated,
    token::Brace,
    visit_mut::VisitMut,
};

mod keyword {
    syn::custom_keyword!(biased);
}

pub(super) fn instrument(mac: &mut Macro, wrapper: &mut WrapAwaits<'_>) -> syn::Result<()> {
    let segments = &mac.path.segments;
    // Macro paths cannot be resolved by an attribute. Restrict recognition to
    // Tokio and imported names rather than guessing from arbitrary final segments.
    if segments.len() != 1 && !(segments.len() == 2 && segments[0].ident == "tokio") {
        return Ok(());
    }
    let name = &segments.last().expect("macro paths have a segment").ident;
    if name == "select" {
        let mut select = syn::parse2::<Select>(mac.tokens.clone())?;
        mac.tokens = select.instrument(wrapper);
    } else if name == "join" {
        let mut join = syn::parse2::<Join>(mac.tokens.clone())?;
        mac.tokens = join.instrument(wrapper);
    }
    Ok(())
}

fn parse_bias(input: ParseStream<'_>) -> syn::Result<bool> {
    if input.peek(keyword::biased) && input.peek2(Token![;]) {
        input.parse::<keyword::biased>()?;
        input.parse::<Token![;]>()?;
        Ok(true)
    } else {
        Ok(false)
    }
}

struct Join {
    biased: bool,
    futures: Punctuated<Expr, Token![,]>,
}

impl Parse for Join {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        Ok(Self {
            biased: parse_bias(input)?,
            futures: Punctuated::parse_terminated(input)?,
        })
    }
}

impl Join {
    fn instrument(&mut self, wrapper: &mut WrapAwaits<'_>) -> TokenStream {
        for future in &mut self.futures {
            wrapper.visit_expr_mut(future);
            *future = wrapper.wrap_future(future);
        }
        let biased = self.biased.then(|| quote!(biased;));
        let futures = &self.futures;
        quote!(#biased #futures)
    }
}

struct Select {
    biased: bool,
    branches: Vec<SelectBranch>,
    otherwise: Option<Expr>,
}

struct SelectBranch {
    pattern: Pat,
    future: Expr,
    condition: Option<Expr>,
    handler: Expr,
}

impl Parse for Select {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let biased = parse_bias(input)?;
        let mut branches = Vec::new();
        let mut otherwise = None;
        while !input.is_empty() {
            if input.peek(Token![else]) {
                input.parse::<Token![else]>()?;
                input.parse::<Token![=>]>()?;
                otherwise = Some(input.parse()?);
                if !input.is_empty() {
                    input.parse::<Token![,]>()?;
                }
                // parse2 rejects any remaining tokens: else must be last.
                break;
            }
            let pattern = Pat::parse_multi_with_leading_vert(input)?;
            input.parse::<Token![=]>()?;
            let future = input.parse()?;
            let condition = if input.peek(Token![,]) {
                input.parse::<Token![,]>()?;
                input.parse::<Token![if]>()?;
                Some(input.parse()?)
            } else {
                None
            };
            input.parse::<Token![=>]>()?;
            // Tokio matches blocks first and allows the comma to be omitted.
            // Parsing a full expression would consume a following tuple or
            // slice pattern as a call or index on the block.
            let handler = if input.peek(Brace) {
                Expr::Block(input.parse()?)
            } else {
                input.parse()?
            };
            if input.peek(Token![,]) {
                input.parse::<Token![,]>()?;
            } else if !input.is_empty() && !matches!(handler, Expr::Block(_)) {
                return Err(input.error("expected `,` after select branch handler"));
            }
            branches.push(SelectBranch {
                pattern,
                future,
                condition,
                handler,
            });
        }
        Ok(Self {
            biased,
            branches,
            otherwise,
        })
    }
}

impl Select {
    fn instrument(&mut self, wrapper: &mut WrapAwaits<'_>) -> TokenStream {
        let biased = self.biased.then(|| quote!(biased;));
        let mut branches = TokenStream::new();
        for branch in &mut self.branches {
            wrapper.visit_expr_mut(&mut branch.future);
            branch.future = wrapper.wrap_future(&branch.future);
            if let Some(condition) = &mut branch.condition {
                wrapper.visit_expr_mut(condition);
            }
            wrapper.visit_expr_mut(&mut branch.handler);
            let SelectBranch {
                pattern,
                future,
                condition,
                handler,
            } = branch;
            let condition = condition.as_ref().map(|condition| quote!(, if #condition));
            branches.extend(quote!(#pattern = #future #condition => #handler,));
        }
        let otherwise = self.otherwise.as_mut().map(|otherwise| {
            wrapper.visit_expr_mut(otherwise);
            quote!(else => #otherwise,)
        });
        quote!(#biased #branches #otherwise)
    }
}
