use pest::iterators::Pair;

use crate::ast::*;
use crate::search_options::{TEXT_SEARCH, VECTOR_SEARCH};
use crate::validation::is_reserved_function_name;

use super::expr::{
    build_expr, first_non_keyword, is_fixed, next_non_keyword, next_text, parse_string, parts,
};
use super::names::{bare_name, innermost, name_of, root_of};
use super::{ParseError, Rule};

pub(super) fn build_for_clause(pair: Pair<'_, Rule>) -> Result<ForClause, ParseError> {
    let source = first_non_keyword(pair, "FOR source")?;
    match source.as_rule() {
        Rule::expr_for => {
            let mut inner = source.into_inner();
            let var = next_text(&mut inner, "FOR variable")?;
            let source = next_non_keyword(&mut inner, "FOR source expression")?;
            let options = inner.next().map(build_options).transpose()?;
            let misplaced = || {
                Err(ParseError::new(
                    "OPTIONS stands after VECTOR_SEARCH, TEXT_SEARCH or a traversal, \
                     not after another source",
                ))
            };
            // A bare name is an in-scope variable or a collection, resolved at
            // plan time.
            if let Some(name) = bare_name(source.clone()) {
                if options.is_some() {
                    return misplaced();
                }
                let collection = root_of(&name)?;
                return Ok(ForClause::Collection { var, collection });
            }
            if let Some((collection, [vector])) = search_source(source.clone(), VECTOR_SEARCH) {
                return Ok(ForClause::VectorSearch {
                    var,
                    collection: name_of(&collection),
                    vector: build_expr(vector)?,
                    options: options.unwrap_or_default(),
                });
            }
            if let Some((collection, [query, fields])) = search_source(source.clone(), TEXT_SEARCH)
            {
                return Ok(ForClause::TextSearch {
                    var,
                    collection: name_of(&collection),
                    query: build_expr(query)?,
                    fields: build_expr(fields)?,
                    options: options.unwrap_or_default(),
                });
            }
            let expr = build_expr(source)?;
            // A search with other arguments is a call, which validation
            // refuses for its arguments whatever its options are.
            let search = matches!(&expr, Expr::FunctionCall { name, .. }
                if is_reserved_function_name(name));
            if options.is_some() && !search {
                return misplaced();
            }
            Ok(ForClause::Expression { var, expr })
        }
        Rule::traversal_for => {
            let mut inner = source.into_inner();
            let vertex_var = next_text(&mut inner, "vertex variable")?;
            // The edge and path variables are optional. When absent they still
            // need names to bind under, so they get ones a user cannot collide
            // with: `$` is not a legal identifier character.
            let mut optional_vars = Vec::new();
            let range = loop {
                let pair = next_non_keyword(&mut inner, "traversal range")?;
                if pair.as_rule() == Rule::ident {
                    optional_vars.push(pair.as_str().to_string());
                    continue;
                }
                break pair;
            };
            // Derived from the vertex variable, which is unique within its
            // scope — two traversals in one query would otherwise both invent
            // `$edge` and collide on the duplicate-variable check.
            let mut optional_vars = optional_vars.into_iter();
            let edge_var = optional_vars
                .next()
                .unwrap_or_else(|| format!("$edge_{vertex_var}"));
            let path_var = optional_vars
                .next()
                .unwrap_or_else(|| format!("$path_{vertex_var}"));
            let (min_depth, max_depth) = build_depth_range(range)?;
            let direction = build_direction(next_non_keyword(&mut inner, "traversal direction")?)?;
            let start = build_expr(next_non_keyword(&mut inner, "traversal start")?)?;
            let (mut target, mut edges, mut options) = (None, Vec::new(), Vec::new());
            for part in inner {
                match part.as_rule() {
                    Rule::path_target => {
                        target = Some(build_expr(first_non_keyword(part, "traversal target")?)?);
                    }
                    Rule::edge_source => edges.push(build_edge_source(part, direction)?),
                    Rule::source_options => options = build_options(part)?,
                    _ => {}
                }
            }
            Ok(ForClause::Traversal {
                vertex_var,
                edge_var,
                path_var,
                min_depth,
                max_depth,
                ends: Ends { start, target },
                edges,
                options,
            })
        }
        _ => Err(ParseError::new("unknown FOR clause form")),
    }
}

/// One edge collection of a traversal, with `direction` when it has none of
/// its own.
fn build_edge_source(pair: Pair<'_, Rule>, direction: Direction) -> Result<EdgeSource, ParseError> {
    let mut inner = pair.into_inner();
    let own = inner
        .peek()
        .filter(|first| first.as_rule() == Rule::direction);
    let direction = match own {
        Some(own) => {
            inner.next();
            build_direction(own)?
        }
        None => direction,
    };
    Ok(EdgeSource {
        collection: next_text(&mut inner, "edge collection")?,
        direction,
    })
}

/// The fields of the object after `OPTIONS`.
fn build_options(pair: Pair<'_, Rule>) -> Result<Vec<ObjectField>, ParseError> {
    let object = pair
        .into_inner()
        .find(|part| part.as_rule() == Rule::object);
    match object.map(build_expr).transpose()? {
        Some(Expr::Object(options)) => Ok(options),
        _ => Err(ParseError::new("OPTIONS takes an object")),
    }
}

/// The collection and the other `N` arguments of a search source, such as
/// `VECTOR_SEARCH(collection, vector)`. Any other use of the name stays a
/// call, which validation refuses as reserved.
fn search_source<'i, const N: usize>(
    source: Pair<'i, Rule>,
    name: &str,
) -> Option<(Pair<'i, Rule>, [Pair<'i, Rule>; N])> {
    let call = innermost(source);
    if call.as_rule() != Rule::function_call {
        return None;
    }
    let mut parts = parts(call);
    if !parts.next()?.as_str().eq_ignore_ascii_case(name) {
        return None;
    }
    let collection = bare_name(parts.next()?)?;
    let rest = parts.collect::<Vec<_>>().try_into().ok()?;
    Some((collection, rest))
}

fn build_depth_range(pair: Pair<'_, Rule>) -> Result<(u32, u32), ParseError> {
    let mut inner = pair.into_inner();
    let min = next_text(&mut inner, "minimum traversal depth")?
        .parse::<u32>()
        .map_err(|e| ParseError::new(format!("invalid minimum traversal depth: {e}")))?;
    let max = next_text(&mut inner, "maximum traversal depth")?
        .parse::<u32>()
        .map_err(|e| ParseError::new(format!("invalid maximum traversal depth: {e}")))?;
    if min > max {
        return Err(ParseError::new("minimum traversal depth exceeds maximum"));
    }
    Ok((min, max))
}

fn build_direction(pair: Pair<'_, Rule>) -> Result<Direction, ParseError> {
    match pair.as_str().to_ascii_uppercase().as_str() {
        "OUTBOUND" => Ok(Direction::Outbound),
        "INBOUND" => Ok(Direction::Inbound),
        "ANY" => Ok(Direction::Any),
        _ => Err(ParseError::new("invalid traversal direction")),
    }
}

pub(super) fn build_sort_clause(pair: Pair<'_, Rule>) -> Result<SortClause, ParseError> {
    let mut keys = Vec::new();
    let mut collation = None;
    for key_pair in pair.into_inner() {
        if key_pair.as_rule() == Rule::string {
            collation = Some(parse_string(key_pair.as_str())?);
            continue;
        }
        if key_pair.as_rule() != Rule::sort_key {
            continue;
        }
        let mut expr = None;
        let mut direction = SortDirection::Asc;
        for part in key_pair.into_inner() {
            match part.as_rule() {
                Rule::sort_direction => {
                    if part.as_str().eq_ignore_ascii_case("DESC") {
                        direction = SortDirection::Desc;
                    }
                }
                rule if is_fixed(rule) => {}
                _ => expr = Some(build_expr(part)?),
            }
        }
        keys.push(SortKey {
            expr: expr.ok_or_else(|| ParseError::new("missing SORT expression"))?,
            direction,
        });
    }
    if keys.is_empty() {
        return Err(ParseError::new("missing SORT expression"));
    }
    Ok(SortClause { keys, collation })
}

pub(super) fn build_mutation_clause(pair: Pair<'_, Rule>) -> Result<MutationClause, ParseError> {
    let inner = pair
        .into_inner()
        .next()
        .ok_or_else(|| ParseError::new("missing mutation clause"))?;
    let rule = inner.as_rule();
    let mut parts = inner.into_inner();
    Ok(match rule {
        Rule::insert_clause => MutationClause::Insert {
            doc: build_expr(next_non_keyword(&mut parts, "INSERT document")?)?,
            collection: next_text(&mut parts, "INSERT collection")?,
        },
        Rule::update_clause => MutationClause::Update {
            key: build_expr(next_non_keyword(&mut parts, "UPDATE key")?)?,
            with: build_expr(next_non_keyword(&mut parts, "UPDATE document")?)?,
            collection: next_text(&mut parts, "UPDATE collection")?,
        },
        Rule::replace_clause => MutationClause::Replace {
            key: build_expr(next_non_keyword(&mut parts, "REPLACE key")?)?,
            with: build_expr(next_non_keyword(&mut parts, "REPLACE document")?)?,
            collection: next_text(&mut parts, "REPLACE collection")?,
        },
        Rule::upsert_clause => MutationClause::Upsert {
            search: build_expr(next_non_keyword(&mut parts, "UPSERT search")?)?,
            insert: build_expr(next_non_keyword(&mut parts, "UPSERT insert document")?)?,
            update: build_expr(next_non_keyword(&mut parts, "UPSERT update document")?)?,
            collection: next_text(&mut parts, "UPSERT collection")?,
        },
        Rule::remove_clause => MutationClause::Remove {
            key: build_expr(next_non_keyword(&mut parts, "REMOVE key")?)?,
            collection: next_text(&mut parts, "REMOVE collection")?,
        },
        _ => return Err(ParseError::new("unknown mutation clause")),
    })
}

pub(super) fn build_collect_clause(pair: Pair<'_, Rule>) -> Result<CollectClause, ParseError> {
    let mut bindings = Vec::new();
    let mut aggregates = Vec::new();
    let mut into = None;
    let mut count_into = None;
    for part in pair.into_inner() {
        match part.as_rule() {
            Rule::collect_binding => {
                let mut inner = part.into_inner();
                let name = next_text(&mut inner, "COLLECT variable")?;
                let expr = build_expr(next_non_keyword(&mut inner, "COLLECT expression")?)?;
                bindings.push(CollectBinding { name, expr });
            }
            Rule::collect_aggregate => {
                for agg in part.into_inner() {
                    if agg.as_rule() != Rule::aggregate_binding {
                        continue;
                    }
                    let mut inner = agg.into_inner();
                    let name = next_text(&mut inner, "AGGREGATE variable")?;
                    let function = next_text(&mut inner, "AGGREGATE function")?;
                    let expr = build_expr(next_non_keyword(&mut inner, "AGGREGATE expression")?)?;
                    let rest = inner
                        .filter(|pair| !is_fixed(pair.as_rule()))
                        .map(build_expr)
                        .collect::<Result<_, _>>()?;
                    aggregates.push(AggregateBinding {
                        name,
                        function,
                        expr,
                        rest,
                    });
                }
            }
            Rule::collect_into => {
                let mut inner = part.into_inner();
                let name = next_text(&mut inner, "INTO variable")?;
                let projection = inner
                    .find(|p| !is_fixed(p.as_rule()))
                    .map(build_expr)
                    .transpose()?;
                into = Some(CollectInto { name, projection });
            }
            Rule::collect_count => {
                let mut inner = part.into_inner();
                count_into = Some(next_text(&mut inner, "COUNT variable")?);
            }
            _ => {}
        }
    }
    Ok(CollectClause {
        bindings,
        aggregates,
        into,
        count_into,
    })
}

pub(super) fn build_let_clause(pair: Pair<'_, Rule>) -> Result<LetClause, ParseError> {
    let mut inner = pair.into_inner();
    let name = next_text(&mut inner, "LET variable")?;
    let value = next_non_keyword(&mut inner, "LET expression")?;
    // A value that is nothing but a parenthesized read query comes back as a
    // subquery, the one form the planner reads.
    let expr = build_expr(value)?;
    Ok(LetClause { name, expr })
}

pub(super) fn build_limit_clause(pair: Pair<'_, Rule>) -> Result<LimitClause, ParseError> {
    let values = pair
        .into_inner()
        .filter(|pair| !is_fixed(pair.as_rule()))
        .map(build_limit_value)
        .collect::<Result<Vec<_>, _>>()?;
    match values.as_slice() {
        [count] => Ok(LimitClause {
            offset: None,
            count: count.clone(),
        }),
        [offset, count] => Ok(LimitClause {
            offset: Some(offset.clone()),
            count: count.clone(),
        }),
        _ => Err(ParseError::new("LIMIT expects one or two values")),
    }
}

/// A `limit_value`: an unsigned literal or a bind variable.
fn build_limit_value(pair: Pair<'_, Rule>) -> Result<LimitValue, ParseError> {
    let inner = pair
        .into_inner()
        .next()
        .ok_or_else(|| ParseError::new("LIMIT expects an integer or a bind variable"))?;
    match inner.as_rule() {
        Rule::uint => inner
            .as_str()
            .parse::<u64>()
            .map(LimitValue::Literal)
            .map_err(|e| ParseError::new(format!("invalid LIMIT value: {e}"))),
        Rule::bind_var => inner
            .into_inner()
            .find(|p| p.as_rule() == Rule::ident)
            .map(|ident| LimitValue::Bind {
                bind: ident.as_str().to_string(),
            })
            .ok_or_else(|| ParseError::new("invalid LIMIT bind variable")),
        other => Err(ParseError::new(format!(
            "unexpected LIMIT operand {other:?}"
        ))),
    }
}
