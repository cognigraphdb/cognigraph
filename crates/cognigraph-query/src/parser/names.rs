//! Names of collections and fields: a plain identifier, or any text between
//! backticks. The quotes end here; nothing later knows how a name was written.

use pest::iterators::Pair;

use crate::ast::is_generated_var;

use super::expr::parts;
use super::{ParseError, Rule};

/// The name itself: a quoted one without its quotes, a doubled backtick in it
/// read as one.
pub(super) fn name_of(pair: &Pair<'_, Rule>) -> String {
    match pair.as_rule() {
        Rule::quoted => {
            let text = pair.as_str();
            text[1..text.len() - 1].replace("``", "`")
        }
        _ => pair.as_str().to_string(),
    }
}

/// The first segment of a path, which names a variable. The engine binds
/// variables of its own under names no plain identifier can spell, so a
/// quoted one may not spell them either.
pub(super) fn root_of(pair: &Pair<'_, Rule>) -> Result<String, ParseError> {
    let name = name_of(pair);
    if is_generated_var(&name) {
        return Err(ParseError::at(
            pair,
            format!("`{name}` is a name the engine gives its own variables; it cannot be read"),
        ));
    }
    Ok(name)
}

/// The one name `pair` consists of, if it is nothing but a name, in
/// parentheses or not.
pub(super) fn bare_name(pair: Pair<'_, Rule>) -> Option<Pair<'_, Rule>> {
    let core = innermost(pair);
    if core.as_rule() != Rule::path {
        return None;
    }
    let mut segments = core.into_inner();
    let name = segments.next()?;
    segments.next().is_none().then_some(name)
}

/// What is left of an expression once the levels that add nothing to it, the
/// operators it does not use and parentheses, are taken off.
pub(super) fn innermost(mut pair: Pair<'_, Rule>) -> Pair<'_, Rule> {
    while matches!(
        pair.as_rule(),
        Rule::expr
            | Rule::ternary_expr
            | Rule::or_expr
            | Rule::and_expr
            | Rule::comparison_expr
            | Rule::add_expr
            | Rule::mul_expr
            | Rule::unary_expr
            | Rule::postfix_expr
            | Rule::primary
    ) {
        let mut inner = parts(pair.clone());
        match (inner.next(), inner.next()) {
            (Some(only), None) => pair = only,
            _ => break,
        }
    }
    pair
}
