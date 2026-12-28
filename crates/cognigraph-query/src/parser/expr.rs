use pest::iterators::{Pair, Pairs};

use crate::ast::*;

use super::limits::deeper;
use super::names::{name_of, root_of};
use super::{ParseError, Rule};

/// A number token: digits alone are an integer (i64, else u64), anything
/// with a fraction or an exponent is a double. An integer too large for u64 is read as a
/// double; a token too large even for that is refused.
fn parse_number(text: &str) -> Result<serde_json::Number, ParseError> {
    if !text.contains(['.', 'e', 'E']) {
        if let Ok(value) = text.parse::<i64>() {
            return Ok(value.into());
        }
        if let Ok(value) = text.parse::<u64>() {
            return Ok(value.into());
        }
    }
    let value = text
        .parse::<f64>()
        .map_err(|e| ParseError::new(format!("invalid number: {e}")))?;
    serde_json::Number::from_f64(value)
        .ok_or_else(|| ParseError::new(format!("number out of range: {text}")))
}

/// Every level of an expression passes through here some ten times, so this
/// function keeps nothing on the stack: an arm with values of its own is a
/// function of its own, and none is inlined back. That halves the stack a
/// query at the nesting limit needs.
pub(super) fn build_expr(pair: Pair<'_, Rule>) -> Result<Expr, ParseError> {
    match pair.as_rule() {
        Rule::ternary_expr => build_ternary(pair),
        Rule::expr | Rule::or_expr | Rule::and_expr | Rule::add_expr | Rule::mul_expr => {
            build_fold_expr(pair)
        }
        Rule::comparison_expr => build_comparison(pair),
        Rule::unary_expr => build_expr(single_inner(pair, "expression")?),
        Rule::postfix_expr => build_postfix(pair),
        Rule::primary => build_expr(single_inner(pair, "primary expression")?),
        Rule::array => build_array(pair),
        Rule::object => build_object(pair),
        Rule::function_call => build_function_call(pair),
        Rule::subquery => crate::parser::build_subquery(pair),
        Rule::unary_operation => build_unary_expr(pair),
        _ => build_leaf(&pair),
    }
}

/// An expression that holds no other.
#[inline(never)]
fn build_leaf(pair: &Pair<'_, Rule>) -> Result<Expr, ParseError> {
    let text = pair.as_str();
    match pair.as_rule() {
        Rule::path => {
            let mut segments = pair.clone().into_inner();
            let root = segments
                .next()
                .ok_or_else(|| ParseError::new("missing identifier"))?;
            let mut parts = vec![root_of(&root)?];
            parts.extend(segments.map(|segment| name_of(&segment)));
            Ok(Expr::Identifier(parts))
        }
        Rule::bind_var => Ok(Expr::BindVar(text[1..].to_string())),
        Rule::string => parse_string(text).map(Expr::String),
        Rule::number => parse_number(text).map(Expr::Number),
        Rule::boolean => Ok(Expr::Bool(text.eq_ignore_ascii_case("true"))),
        Rule::null => Ok(Expr::Null),
        rule => Err(ParseError::new(format!(
            "unsupported expression rule: {rule:?}"
        ))),
    }
}

#[inline(never)]
fn build_array(pair: Pair<'_, Rule>) -> Result<Expr, ParseError> {
    let _level = deeper(1)?;
    let mut items = Vec::new();
    for item in parts(pair) {
        items.push(build_expr(item)?);
    }
    Ok(Expr::Array(items))
}

#[inline(never)]
fn build_object(pair: Pair<'_, Rule>) -> Result<Expr, ParseError> {
    let _level = deeper(1)?;
    let mut fields = Vec::new();
    for field in parts(pair) {
        fields.push(build_object_field(field)?);
    }
    Ok(Expr::Object(fields))
}

/// `primary` followed by zero or more `.field`, `[index]` and `[*]` accesses.
///
/// A field of an identifier, dotted or as a literal string between brackets,
/// extends its path, so filters, joins and pushdown see one form of it. What
/// follows a `[*]` starts again at the element.
#[inline(never)]
fn build_postfix(pair: Pair<'_, Rule>) -> Result<Expr, ParseError> {
    let mut inner = pair.into_inner();
    let base = inner
        .next()
        .ok_or_else(|| ParseError::new("missing postfix base"))?;
    // Each access wraps the one before it, so the base sits this deep.
    let _levels = deeper(inner.clone().count())?;
    let mut expr = build_expr(base)?;
    let mut expanded = Vec::new();
    for access in inner {
        let rule = access.as_rule();
        if rule == Rule::expansion {
            expanded.push(std::mem::replace(&mut expr, Expr::Current));
            continue;
        }
        let inner = access
            .into_inner()
            .next()
            .ok_or_else(|| ParseError::new("missing field name"))?;
        let name = if rule == Rule::field_access {
            name_of(&inner)
        } else {
            match build_expr(inner)? {
                Expr::String(name) => name,
                index => {
                    expr = Expr::Index {
                        base: Box::new(expr),
                        index: Box::new(index),
                    };
                    continue;
                }
            }
        };
        expr = match expr {
            Expr::Identifier(mut parts) => {
                parts.push(name);
                Expr::Identifier(parts)
            }
            base => Expr::Field {
                base: Box::new(base),
                name,
            },
        };
    }
    while let Some(base) = expanded.pop() {
        expr = Expr::Expand {
            base: Box::new(base),
            each: Box::new(expr),
        };
    }
    Ok(expr)
}

/// `cond ? then : else`, or just the condition when no `?` follows.
#[inline(never)]
fn build_ternary(pair: Pair<'_, Rule>) -> Result<Expr, ParseError> {
    let _level = deeper(usize::from(pair.clone().into_inner().nth(1).is_some()))?;
    let mut inner = parts(pair);
    let condition = build_expr(
        inner
            .next()
            .ok_or_else(|| ParseError::new("missing conditional operand"))?,
    )?;
    let Some(then_pair) = inner.next() else {
        return Ok(condition);
    };
    let then_branch = build_expr(then_pair)?;
    let else_branch = build_expr(
        inner
            .next()
            .ok_or_else(|| ParseError::new("conditional is missing its else branch"))?,
    )?;
    Ok(Expr::Conditional {
        condition: Box::new(condition),
        then_branch: Box::new(then_branch),
        else_branch: Box::new(else_branch),
    })
}

#[inline(never)]
fn build_fold_expr(pair: Pair<'_, Rule>) -> Result<Expr, ParseError> {
    let mut inner = pair.into_inner();
    let first = inner
        .next()
        .ok_or_else(|| ParseError::new("missing expression operand"))?;
    // The chain folds to the left, so the first operand sits under every
    // operator that follows it.
    let _levels = deeper(inner.clone().count() / 2)?;
    let mut expr = build_expr(first)?;
    while let Some(op_pair) = inner.next() {
        let op = build_binary_op(op_pair)?;
        let right = build_expr(
            inner
                .next()
                .ok_or_else(|| ParseError::new("missing binary right operand"))?,
        )?;
        expr = Expr::Binary {
            left: Box::new(expr),
            op,
            right: Box::new(right),
        };
    }
    Ok(expr)
}

/// `NOT* operand [op operand]`. Each leading `NOT` covers the comparison, and
/// `a NOT IN b` is `NOT (a IN b)`, so the planner and the executors have no
/// operator more to know.
#[inline(never)]
fn build_comparison(pair: Pair<'_, Rule>) -> Result<Expr, ParseError> {
    let mut parts = pair.into_inner().peekable();
    let mut negations = 0;
    while parts.next_if(|p| p.as_rule() == Rule::kw_not).is_some() {
        negations += 1;
    }
    let left = parts
        .next()
        .ok_or_else(|| ParseError::new("missing expression operand"))?;
    let op = parts.next();
    let not_in = op.as_ref().is_some_and(|op| {
        op.clone()
            .into_inner()
            .any(|part| part.as_rule() == Rule::not_in)
    });
    negations += usize::from(not_in);
    let _levels = deeper(negations + usize::from(op.is_some()))?;
    let mut expr = build_expr(left)?;
    if let Some(op) = op {
        let op = if not_in {
            BinaryOp::In
        } else {
            build_binary_op(op)?
        };
        let right = parts
            .next()
            .ok_or_else(|| ParseError::new("missing binary right operand"))?;
        expr = Expr::Binary {
            left: Box::new(expr),
            op,
            right: Box::new(build_expr(right)?),
        };
    }
    for _ in 0..negations {
        expr = Expr::Unary {
            op: UnaryOp::Not,
            expr: Box::new(expr),
        };
    }
    Ok(expr)
}

fn build_binary_op(pair: Pair<'_, Rule>) -> Result<BinaryOp, ParseError> {
    match pair.as_str().to_ascii_uppercase().as_str() {
        "OR" => Ok(BinaryOp::Or),
        "AND" => Ok(BinaryOp::And),
        "==" => Ok(BinaryOp::Eq),
        "!=" => Ok(BinaryOp::Ne),
        "<" => Ok(BinaryOp::Lt),
        "<=" => Ok(BinaryOp::Le),
        ">" => Ok(BinaryOp::Gt),
        ">=" => Ok(BinaryOp::Ge),
        "IN" => Ok(BinaryOp::In),
        "+" => Ok(BinaryOp::Add),
        "-" => Ok(BinaryOp::Sub),
        "*" => Ok(BinaryOp::Mul),
        "/" => Ok(BinaryOp::Div),
        "%" => Ok(BinaryOp::Rem),
        _ => Err(ParseError::new("unknown binary operator")),
    }
}

#[inline(never)]
fn build_unary_expr(pair: Pair<'_, Rule>) -> Result<Expr, ParseError> {
    let mut inner = pair.into_inner();
    let op_pair = inner
        .next()
        .ok_or_else(|| ParseError::new("missing unary operator"))?;
    let op = match op_pair.as_str().to_ascii_uppercase().as_str() {
        "NOT" => UnaryOp::Not,
        "-" => UnaryOp::Neg,
        _ => return Err(ParseError::new("unknown unary operator")),
    };
    let _level = deeper(1)?;
    let expr = build_expr(
        inner
            .next()
            .ok_or_else(|| ParseError::new("missing unary operand"))?,
    )?;
    Ok(Expr::Unary {
        op,
        expr: Box::new(expr),
    })
}

#[inline(never)]
fn build_function_call(pair: Pair<'_, Rule>) -> Result<Expr, ParseError> {
    let mut inner = pair.into_inner();
    let name = next_text(&mut inner, "function name")?;
    let _level = deeper(1)?;
    let mut args = Vec::new();
    for arg in inner.filter(|part| !is_fixed(part.as_rule())) {
        args.push(build_expr(arg)?);
    }
    Ok(Expr::FunctionCall { name, args })
}

#[inline(never)]
fn build_object_field(pair: Pair<'_, Rule>) -> Result<ObjectField, ParseError> {
    let mut inner = parts(pair);
    let key = inner
        .next()
        .ok_or_else(|| ParseError::new("missing object field name"))?;
    let name = match key.as_rule() {
        Rule::string => parse_string(key.as_str())?,
        _ => name_of(&key),
    };
    // Shorthand `{ x }` is `{ x: x }` (AQL parity, D5).
    let value = match inner.next() {
        Some(value) => build_expr(value)?,
        None => Expr::Identifier(vec![root_of(&key)?]),
    };
    Ok(ObjectField { name, value })
}

pub(super) fn parse_string(raw: &str) -> Result<String, ParseError> {
    // Decode JSON escapes only. Literal handles must match bind variables and
    // stored identifiers exactly; text normalization is an explicit function.
    serde_json::from_str(raw).map_err(|e| ParseError::new(format!("invalid string literal: {e}")))
}

/// What a pair consists of, without the text that is the same in every query.
pub(super) fn parts<'a>(pair: Pair<'a, Rule>) -> impl Iterator<Item = Pair<'a, Rule>> {
    pair.into_inner().filter(|part| !is_fixed(part.as_rule()))
}

pub(super) fn single_inner<'a>(
    pair: Pair<'a, Rule>,
    context: &str,
) -> Result<Pair<'a, Rule>, ParseError> {
    first_non_keyword(pair, context)
}

pub(super) fn first_non_keyword<'a>(
    pair: Pair<'a, Rule>,
    context: &str,
) -> Result<Pair<'a, Rule>, ParseError> {
    let mut inner = pair.into_inner();
    inner
        .find(|pair| !is_fixed(pair.as_rule()))
        .ok_or_else(|| ParseError::new(format!("missing {context}")))
}

pub(super) fn next_non_keyword<'a>(
    inner: &mut Pairs<'a, Rule>,
    context: &str,
) -> Result<Pair<'a, Rule>, ParseError> {
    inner
        .find(|pair| !is_fixed(pair.as_rule()))
        .ok_or_else(|| ParseError::new(format!("missing {context}")))
}

pub(super) fn next_text(inner: &mut Pairs<'_, Rule>, context: &str) -> Result<String, ParseError> {
    inner
        .find(|pair| !is_fixed(pair.as_rule()))
        .map(|pair| name_of(&pair))
        .ok_or_else(|| ParseError::new(format!("missing {context}")))
}

/// Whether a rule matches one fixed text, a keyword or a mark, that only holds
/// the query together. Keywords that carry a meaning of their own, such as
/// `NOT` and `OUTBOUND`, are not among them.
pub(super) fn is_fixed(rule: Rule) -> bool {
    matches!(
        rule,
        Rule::equals
            | Rule::comma
            | Rule::colon
            | Rule::open_paren
            | Rule::close_paren
            | Rule::close_bracket
            | Rule::close_brace
            | Rule::kw_aggregate
            | Rule::kw_analyze
            | Rule::kw_collect
            | Rule::kw_insert
            | Rule::kw_remove
            | Rule::kw_replace
            | Rule::kw_update
            | Rule::kw_upsert
            | Rule::kw_count
            | Rule::kw_distinct
            | Rule::kw_explain
            | Rule::kw_filter
            | Rule::kw_into
            | Rule::kw_with
            | Rule::kw_for
            | Rule::kw_let
            | Rule::kw_in
            | Rule::kw_limit
            | Rule::kw_return
            | Rule::kw_sort
            | Rule::kw_to
    )
}
