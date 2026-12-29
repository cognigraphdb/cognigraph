use std::collections::BTreeSet;

use thiserror::Error;

use crate::ast::*;
use crate::functions;
use crate::search_options::{self, TEXT_SEARCH, VECTOR_SEARCH};
use crate::spelling::nearest;

mod mutation;

const DEFAULT_MAX_LIMIT: u64 = 10_000;
const DEFAULT_MAX_TRAVERSAL_DEPTH: u32 = 10;

/// Semantic validation options for parsed CGQL queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValidationOptions {
    pub max_limit: u64,
    pub max_traversal_depth: u32,
}

impl Default for ValidationOptions {
    fn default() -> Self {
        Self {
            max_limit: DEFAULT_MAX_LIMIT,
            max_traversal_depth: DEFAULT_MAX_TRAVERSAL_DEPTH,
        }
    }
}

/// Semantic validation error.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ValidationError {
    #[error("variable `{0}` is declared more than once")]
    DuplicateVariable(String),

    #[error("variable name `{0}` is reserved")]
    ReservedVariableName(String),

    #[error("identifier `{0}` is not in scope")]
    UnknownIdentifier(String),

    #[error(
        "variable `{0}` ends at the COLLECT; after it only the names the COLLECT makes are in scope, so take the value along as a key, an aggregate or with INTO"
    )]
    EndedAtCollect(String),

    #[error("function name `{0}` is reserved{form}", form = source_form(.0))]
    ReservedFunctionName(String),

    #[error(
        "edge collection `{0}` is listed more than once in a traversal; list it once, with `ANY` to follow it in both directions"
    )]
    DuplicateEdgeCollection(String),

    #[error("object field `{0}` is declared more than once")]
    DuplicateObjectField(String),

    #[error("LIMIT count must be greater than zero")]
    ZeroLimit,

    #[error("LIMIT count {count} exceeds configured maximum {max}")]
    LimitTooLarge { count: u64, max: u64 },

    /// A bound LIMIT operand resolved to something other than a non-negative
    /// integer JSON number (raised before execution).
    #[error("LIMIT {role} bind variable `@{name}` must be a non-negative integer")]
    LimitBindNotInteger { role: String, name: String },

    #[error("traversal maximum depth {depth} exceeds configured maximum {max}")]
    TraversalDepthTooLarge { depth: u32, max: u32 },

    #[error(
        "unknown traversal option `{0}`; the options are `minConfidence`, `uniqueVertices` and, with `TO`, `prefer` and `k`"
    )]
    UnknownTraversalOption(String),

    /// Raised for literals when the query is checked, and for bound values
    /// before the traversal starts.
    #[error("traversal option `{name}` takes {takes} or a bind variable")]
    InvalidTraversalOption { name: String, takes: &'static str },

    #[error(
        "traversal option `prefer` needs a target: it says which of the paths to it is returned. Write `TO target` after the start"
    )]
    PreferWithoutTarget,

    #[error(
        "traversal option `k` needs a target: it says how many paths to it are returned. Write `TO target` after the start"
    )]
    PathsWithoutTarget,

    #[error(
        "traversal option `uniqueVertices` does not go with `TO`: `k` says how many paths to the target are returned"
    )]
    UniqueVerticesWithTarget,

    #[error(
        "a traversal with a target starts its range at 0 or 1, got `{min}..{max}`: the shortest path has no least length"
    )]
    ShortestPathRange { min: u32, max: u32 },

    #[error(
        "{name} takes {expected} arguments, got {got}; it is written `{form}`, with `OPTIONS {{ … }}` after it"
    )]
    SearchArity {
        name: &'static str,
        form: &'static str,
        expected: usize,
        got: usize,
    },

    #[error("unknown {search} option `{name}`; {}", if *.search == VECTOR_SEARCH {
        "the options are `k`, `model` and `filter`"
    } else {
        "the only option is `k`"
    })]
    UnknownSearchOption { search: &'static str, name: String },

    /// Raised for literals when the query is checked, and for bound values
    /// before the search starts.
    #[error("{search} option `{name}` takes {takes} or a bind variable")]
    InvalidSearchOption {
        search: &'static str,
        name: &'static str,
        takes: String,
    },

    /// Holds the variable the search binds.
    #[error(
        "VECTOR_SEARCH option `filter` compares fields of `{0}` with constants, joined by AND: `{0}.lang == \"en\" AND {0}.year >= @year`"
    )]
    InvalidSearchFilter(String),

    #[error(
        "VECTOR_SEARCH option `filter`: `_score` is not known before the search; write `FILTER {0}._score >= …` after it"
    )]
    SearchFilterOnScore(String),

    #[error("VECTOR_SEARCH vector expression must be a bind variable or array literal")]
    InvalidVectorSearchInput,

    /// Raised for literals when the query is checked, and for bound values
    /// before the search starts.
    #[error(
        "TEXT_SEARCH takes its query as a string or a bind variable and its fields as a nonempty array of field names or a bind variable"
    )]
    InvalidTextSearchInput,

    #[error("mutations cannot be combined with COLLECT")]
    MutationWithCollect,

    #[error("UPSERT search object must name at least one field")]
    EmptyUpsertSearch,

    #[error("DOCUMENT() is not supported in mutation queries")]
    DocumentInMutation,

    #[error("correlated traversal starts are not supported in mutation queries")]
    CorrelatedTraversalInMutation,

    #[error("a traversal target that reads a variable is not supported in mutation queries")]
    CorrelatedTargetInMutation,

    /// A start that reads no variable is evaluated once, before any document
    /// is read, so a `DOCUMENT()` call in it could never resolve.
    #[error(
        "DOCUMENT() is not supported in a traversal start that reads no variable: pass the start id, or bind the document with LET and start from that variable"
    )]
    DocumentInUncorrelatedTraversalStart,

    /// As for a start without a target. One end that reads a variable is
    /// enough for both to be evaluated for each row.
    #[error(
        "DOCUMENT() is not supported in the start or the target of a traversal when neither reads a variable: pass the ids, or bind the document with LET and use that variable"
    )]
    DocumentInUncorrelatedTraversalEnds,

    /// A literal traversal start that is not a string; the payload names what
    /// it is.
    #[error("traversal start must be a document id string, got {0}")]
    TraversalStartNotId(String),

    #[error("traversal target must be a document id string, got {0}")]
    TraversalTargetNotId(String),

    #[error("invalid COLLATE locale `{0}`")]
    InvalidCollation(String),

    #[error("unknown function `{name}`{}", did_you_mean(*.nearest))]
    UnknownFunction {
        name: String,
        nearest: Option<&'static str>,
    },

    #[error("`{name}` is not an aggregate: AGGREGATE takes {}{}", aggregate_list(), did_you_mean(*.nearest))]
    UnknownAggregate {
        name: String,
        nearest: Option<&'static str>,
    },

    #[error(
        "`{0}` in AGGREGATE takes one value per row, its first argument; the others are for the whole group: write a constant or a bind variable"
    )]
    AggregateArgument(&'static str),

    #[error("function `{name}` expects {expected} argument(s), got {got}")]
    FunctionArity {
        name: String,
        expected: String,
        got: usize,
    },

    #[error("subqueries nest deeper than the maximum of {0}")]
    SubqueryTooDeep(usize),

    #[error("{0} is only allowed as the first FOR of the outermost query")]
    SpecialSourceNotFirst(&'static str),

    #[error("subqueries are only allowed as LET values")]
    SubqueryPosition,

    #[error("EXPLAIN ANALYZE does not support mutations")]
    AnalyzeMutation,
}

/// Decision 3: a fixed nesting cap keeps budget
/// analysis and planning bounded.
const MAX_SUBQUERY_DEPTH: usize = 4;

/// The variables a clause can read, and those it can no longer.
#[derive(Debug, Clone, Default)]
struct Scope {
    bound: BTreeSet<String>,
    /// Bound above a COLLECT, which their rows did not outlive.
    ended: BTreeSet<String>,
}

impl Scope {
    fn bind(&mut self, name: &str) -> Result<(), ValidationError> {
        if is_reserved_word(name) {
            return Err(ValidationError::ReservedVariableName(name.to_string()));
        }
        if !self.bound.insert(name.to_string()) {
            return Err(ValidationError::DuplicateVariable(name.to_string()));
        }
        Ok(())
    }

    fn has_ended(&self, name: &str) -> bool {
        !self.bound.contains(name) && self.ended.contains(name)
    }

    fn read(&self, name: &str) -> Result<(), ValidationError> {
        if self.has_ended(name) {
            return Err(ValidationError::EndedAtCollect(name.to_string()));
        }
        if !self.bound.contains(name) {
            return Err(ValidationError::UnknownIdentifier(name.to_string()));
        }
        Ok(())
    }

    /// End every variable at a COLLECT that makes the names of `groups`.
    fn collect(&mut self, groups: Scope) {
        self.ended.append(&mut self.bound);
        self.bound = groups.bound;
    }
}

/// Validate a parsed CGQL query using default semantic limits.
pub fn validate_query(query: &Query) -> Result<(), ValidationError> {
    validate_query_with_options(query, ValidationOptions::default())
}

/// Validate a parsed CGQL query using explicit semantic limits.
pub fn validate_query_with_options(
    query: &Query,
    options: ValidationOptions,
) -> Result<(), ValidationError> {
    // EXPLAIN ANALYZE executes; running a mutation under an analysis
    // prefix is a footgun we refuse (unlike Postgres).
    if query.analyze && query.mutation.is_some() {
        return Err(ValidationError::AnalyzeMutation);
    }
    let body = validate_level(query, options, 0, Scope::default());
    if query.mutation.is_some() {
        // A mutation refuses DOCUMENT() wherever it appears, so that is the
        // rule to name, not the narrower one about traversal starts.
        if let Err(
            ValidationError::DocumentInUncorrelatedTraversalStart
            | ValidationError::DocumentInUncorrelatedTraversalEnds,
        ) = body
        {
            return Err(ValidationError::DocumentInMutation);
        }
        body?;
        return mutation::validate_backend_reads(query);
    }
    body
}

/// v2 positional semantics: the body is walked in written order and every
/// clause validates against exactly the variables bound above it — a
/// FILTER referencing a later LET is a use-before-definition error.
///
/// `depth` counts the queries around this one, and `scope` holds what they
/// bind: a subquery sees it (correlation), and its own bindings stay inner.
fn validate_level(
    query: &Query,
    options: ValidationOptions,
    depth: usize,
    mut scope: Scope,
) -> Result<(), ValidationError> {
    if depth > MAX_SUBQUERY_DEPTH {
        return Err(ValidationError::SubqueryTooDeep(MAX_SUBQUERY_DEPTH));
    }
    for (position, clause) in query.body.iter().enumerate() {
        match clause {
            BodyClause::For(for_clause) => {
                // A traversal may now start from the enclosing row (D2), so it
                // is allowed anywhere. A search is not: its cost is a whole
                // index probe, and running one per outer row is a different
                // decision from making traversal correlated.
                if let Some(name) = for_clause.search_name()
                    && (depth > 0 || position != 0)
                {
                    return Err(ValidationError::SpecialSourceNotFirst(name));
                }
                validate_for_clause(for_clause, options, &mut scope)?;
            }
            BodyClause::Let(let_clause) => {
                match &let_clause.expr {
                    Expr::Subquery(subquery) => {
                        validate_level(subquery, options, depth + 1, scope.clone())?;
                    }
                    expr => validate_expr(expr, &scope)?,
                }
                scope.bind(&let_clause.name)?;
            }
            BodyClause::Filter(filter) => validate_expr(filter, &scope)?,
            BodyClause::Collect(collect) => {
                let groups = validate_collect(collect, &scope)?;
                scope.collect(groups);
            }
        }
    }
    validate_query_tail(query, options, scope)
}

/// An aggregate is a function like any other, but for all of its arguments
/// except the first, which say how to reduce the group and not what is in it.
fn validate_aggregate(aggregate: &AggregateBinding) -> Result<(), ValidationError> {
    let function = &aggregate.function;
    let Some(name) = functions::aggregate_name(function) else {
        return Err(ValidationError::UnknownAggregate {
            name: function.clone(),
            nearest: nearest(function, functions::AGGREGATES),
        });
    };
    let got = 1 + aggregate.rest.len();
    // `COUNT` and `COUNT_DISTINCT` are aggregates only and take the value.
    let def = functions::lookup(name);
    if !def.map_or(got == 1, |def| def.takes(got)) {
        return Err(ValidationError::FunctionArity {
            name: name.to_string(),
            expected: def.map_or_else(|| "1".to_string(), |def| def.arity_description()),
            got,
        });
    }
    let constant = |expr: &Expr| {
        matches!(
            expr,
            Expr::String(_) | Expr::Number(_) | Expr::Bool(_) | Expr::Null | Expr::BindVar(_)
        )
    };
    if !aggregate.rest.iter().all(constant) {
        return Err(ValidationError::AggregateArgument(name));
    }
    Ok(())
}

/// Returns the names the COLLECT makes.
fn validate_collect(collect: &CollectClause, scope: &Scope) -> Result<Scope, ValidationError> {
    let mut groups = Scope::default();
    for binding in &collect.bindings {
        validate_expr(&binding.expr, scope)?;
        groups.bind(&binding.name)?;
    }
    for aggregate in &collect.aggregates {
        validate_aggregate(aggregate)?;
        validate_expr(&aggregate.expr, scope)?;
        groups.bind(&aggregate.name)?;
    }
    if let Some(into) = &collect.into {
        if let Some(projection) = &into.projection {
            validate_expr(projection, scope)?;
        }
        groups.bind(&into.name)?;
    }
    if let Some(count) = &collect.count_into {
        groups.bind(count)?;
    }
    Ok(groups)
}

/// Everything after the body: mutation, SORT, LIMIT, RETURN.
fn validate_query_tail(
    query: &Query,
    options: ValidationOptions,
    mut scope: Scope,
) -> Result<(), ValidationError> {
    if let Some(mutation) = &query.mutation {
        let collects = |clause: &BodyClause| matches!(clause, BodyClause::Collect(_));
        if query.body.iter().any(collects) {
            return Err(ValidationError::MutationWithCollect);
        }
        let (key, with) = match mutation {
            MutationClause::Insert { doc, .. } => (None, Some(doc)),
            MutationClause::Update { key, with, .. }
            | MutationClause::Replace { key, with, .. } => (Some(key), Some(with)),
            MutationClause::Remove { key, .. } => (Some(key), None),
            MutationClause::Upsert {
                search,
                insert,
                update,
                ..
            } => {
                if matches!(search, Expr::Object(fields) if fields.is_empty()) {
                    return Err(ValidationError::EmptyUpsertSearch);
                }
                validate_expr(search, &scope)?;
                validate_expr(insert, &scope)?;
                validate_expr(update, &scope)?;
                (None, None)
            }
        };
        if let Some(key) = key {
            validate_expr(key, &scope)?;
        }
        if let Some(with) = with {
            validate_expr(with, &scope)?;
        }
        // NEW/OLD become available to RETURN after a mutation.
        scope.bound.insert("NEW".to_string());
        scope.bound.insert("OLD".to_string());
    }
    if let Some(sort) = &query.sort {
        for key in &sort.keys {
            validate_expr(&key.expr, &scope)?;
        }
        if let Some(locale) = &sort.collation
            && locale.parse::<icu::locale::Locale>().is_err()
        {
            return Err(ValidationError::InvalidCollation(locale.clone()));
        }
    }
    if let Some(limit) = &query.limit {
        validate_limit(limit, options)?;
    }
    if let Some(return_expr) = &query.return_expr {
        validate_expr(return_expr, &scope)?;
    }

    Ok(())
}

fn validate_for_clause(
    for_clause: &ForClause,
    options: ValidationOptions,
    scope: &mut Scope,
) -> Result<(), ValidationError> {
    match for_clause {
        // The name is an in-scope variable or a collection, resolved at plan
        // time. A reserved word is refused by the parser, which knows whether
        // it was quoted. A variable that ended does not become a collection.
        ForClause::Collection { var, collection } => {
            if scope.has_ended(collection) {
                return Err(ValidationError::EndedAtCollect(collection.clone()));
            }
            scope.bind(var)?;
        }
        ForClause::Expression { var, expr } => {
            validate_search_arity(expr)?;
            validate_expr(expr, scope)?;
            scope.bind(var)?;
        }
        ForClause::VectorSearch {
            var,
            vector,
            options,
            ..
        } => {
            validate_vector_input(vector)?;
            search_options::read(VECTOR_SEARCH, var, options)?;
            scope.bind(var)?;
        }
        ForClause::TextSearch {
            var,
            query,
            fields,
            options,
            ..
        } => {
            validate_text_input(query, fields)?;
            search_options::read(TEXT_SEARCH, var, options)?;
            scope.bind(var)?;
        }
        ForClause::Traversal {
            vertex_var,
            edge_var,
            path_var,
            min_depth,
            max_depth,
            ends,
            edges,
            options: traversal_options,
        } => {
            // A search for the best paths follows edges and not paths, so it may
            // look further.
            let max = match ends.target {
                Some(_) => cognigraph_core::MAX_SHORTEST_PATH_DEPTH,
                None => options.max_traversal_depth,
            };
            if *max_depth > max {
                return Err(ValidationError::TraversalDepthTooLarge {
                    depth: *max_depth,
                    max,
                });
            }
            if ends.target.is_some() && *min_depth > 1 {
                return Err(ValidationError::ShortestPathRange {
                    min: *min_depth,
                    max: *max_depth,
                });
            }
            // Both ends are ordinary expressions, validated against the
            // variables bound above them, so they may read the enclosing row.
            // Its own variables are inserted after, so neither can name them.
            for end in ends.exprs() {
                validate_expr(end, scope)?;
            }
            validate_ends(ends)?;
            let mut listed = BTreeSet::new();
            if let Some(twice) = edges.iter().find(|one| !listed.insert(&one.collection)) {
                let twice = twice.collection.clone();
                return Err(ValidationError::DuplicateEdgeCollection(twice));
            }
            crate::traversal_options::validate(traversal_options, ends.target.is_some())?;
            scope.bind(vertex_var)?;
            scope.bind(edge_var)?;
            scope.bind(path_var)?;
        }
    }

    Ok(())
}

fn validate_vector_input(expr: &Expr) -> Result<(), ValidationError> {
    match expr {
        Expr::BindVar(_) => Ok(()),
        Expr::Array(items) if items.iter().all(is_numeric_literal_expr) => Ok(()),
        _ => Err(ValidationError::InvalidVectorSearchInput),
    }
}

fn validate_text_input(query: &Expr, fields: &Expr) -> Result<(), ValidationError> {
    let query_known = matches!(query, Expr::BindVar(_) | Expr::String(_));
    let fields_known = match fields {
        Expr::BindVar(_) => true,
        Expr::Array(names) => {
            !names.is_empty() && names.iter().all(|name| matches!(name, Expr::String(_)))
        }
        _ => false,
    };
    if query_known && fields_known {
        Ok(())
    } else {
        Err(ValidationError::InvalidTextSearchInput)
    }
}

fn is_numeric_literal_expr(expr: &Expr) -> bool {
    matches!(expr, Expr::Number(_))
        || matches!(
            expr,
            Expr::Unary {
                op: UnaryOp::Neg,
                expr
            } if matches!(expr.as_ref(), Expr::Number(_))
        )
}

/// Reject a start or a target that cannot be an identifier no matter what the
/// data says. Anything that could evaluate to a string — a variable, a field, a
/// bind variable, a call — is left to the run; a numeric or boolean literal is a
/// mistake the query author can be told about now rather than at runtime. So is
/// `DOCUMENT()` when neither reads a variable: they are evaluated once before
/// the run, when no document has been read.
fn validate_ends(ends: &Ends) -> Result<(), ValidationError> {
    if let Some(got) = never_an_id(&ends.start) {
        return Err(ValidationError::TraversalStartNotId(got.to_string()));
    }
    if let Some(got) = ends.target.as_ref().and_then(never_an_id) {
        return Err(ValidationError::TraversalTargetNotId(got.to_string()));
    }
    if ends.exprs().any(calls_document) && !ends.exprs().any(reads_variable) {
        return Err(match ends.target {
            Some(_) => ValidationError::DocumentInUncorrelatedTraversalEnds,
            None => ValidationError::DocumentInUncorrelatedTraversalStart,
        });
    }
    Ok(())
}

/// What a literal is that is no string.
fn never_an_id(expr: &Expr) -> Option<&'static str> {
    Some(match expr {
        Expr::Number(_) => "a number",
        Expr::Unary { expr, .. } if matches!(expr.as_ref(), Expr::Number(_)) => "a number",
        Expr::Bool(_) => "a boolean",
        Expr::Null => "null",
        Expr::Array(_) => "an array",
        Expr::Object(_) => "an object",
        _ => return None,
    })
}

/// Does this expression call `DOCUMENT()`?
pub(crate) fn calls_document(expr: &Expr) -> bool {
    any_expr(
        expr,
        &|node| matches!(node, Expr::FunctionCall { name, .. } if name.eq_ignore_ascii_case("DOCUMENT")),
    )
}

/// Does this expression read a variable bound above it?
///
/// An expression that names no variable — a literal or a bind variable — has
/// the same value for every row, so a traversal start like that is evaluated
/// once before the run. Anything that reaches for an identifier is correlated
/// and can only be resolved per row. Erring toward "correlated" is the safe
/// direction: it costs a per-row resolution, while erring the other way would
/// evaluate the start against an environment that does not have the variable.
pub(crate) fn reads_variable(expr: &Expr) -> bool {
    any_expr(expr, &|node| matches!(node, Expr::Identifier(_)))
}

/// Does `expr` or any expression inside it satisfy `hit`? Subqueries are not
/// entered: the grammar only allows them as LET values, never inside a
/// traversal start. Recursion is bounded by the parser's expression depth cap.
fn any_expr(expr: &Expr, hit: &impl Fn(&Expr) -> bool) -> bool {
    hit(expr)
        || match expr {
            Expr::Unary { expr, .. } => any_expr(expr, hit),
            Expr::Binary { left, right, .. } => any_expr(left, hit) || any_expr(right, hit),
            Expr::FunctionCall { args, .. } => args.iter().any(|arg| any_expr(arg, hit)),
            Expr::Field { base, .. } => any_expr(base, hit),
            Expr::Index { base, index: part } | Expr::Expand { base, each: part } => {
                any_expr(base, hit) || any_expr(part, hit)
            }
            Expr::Array(items) => items.iter().any(|item| any_expr(item, hit)),
            Expr::Object(fields) => fields.iter().any(|field| any_expr(&field.value, hit)),
            Expr::Conditional {
                condition,
                then_branch,
                else_branch,
            } => {
                any_expr(condition, hit) || any_expr(then_branch, hit) || any_expr(else_branch, hit)
            }
            Expr::Identifier(_)
            | Expr::BindVar(_)
            | Expr::String(_)
            | Expr::Number(_)
            | Expr::Bool(_)
            | Expr::Null
            | Expr::Current
            | Expr::Subquery(_) => false,
        }
}

/// Literal operands are checked here; bound operands are checked with the
/// same errors once their values are known, before any storage access.
fn validate_limit(limit: &LimitClause, options: ValidationOptions) -> Result<(), ValidationError> {
    if let crate::ast::LimitValue::Literal(count) = limit.count {
        if count == 0 {
            return Err(ValidationError::ZeroLimit);
        }
        if count > options.max_limit {
            return Err(ValidationError::LimitTooLarge {
                count,
                max: options.max_limit,
            });
        }
    }
    Ok(())
}

fn validate_expr(expr: &Expr, scope: &Scope) -> Result<(), ValidationError> {
    match expr {
        Expr::Identifier(parts) => {
            if let Some(root) = parts.first() {
                scope.read(root)?;
            }
        }
        Expr::Field { base, .. } => validate_expr(base, scope)?,
        Expr::Index { base, index: part } | Expr::Expand { base, each: part } => {
            validate_expr(base, scope)?;
            validate_expr(part, scope)?;
        }
        Expr::Conditional {
            condition,
            then_branch,
            else_branch,
        } => {
            validate_expr(condition, scope)?;
            validate_expr(then_branch, scope)?;
            validate_expr(else_branch, scope)?;
        }
        Expr::Array(items) => {
            for item in items {
                validate_expr(item, scope)?;
            }
        }
        Expr::Object(fields) => {
            let mut names = BTreeSet::new();
            for field in fields {
                if !names.insert(field.name.clone()) {
                    return Err(ValidationError::DuplicateObjectField(field.name.clone()));
                }
                validate_expr(&field.value, scope)?;
            }
        }
        Expr::Unary { expr, .. } => validate_expr(expr, scope)?,
        Expr::Binary { left, right, .. } => {
            validate_expr(left, scope)?;
            validate_expr(right, scope)?;
        }
        Expr::FunctionCall { name, args } => {
            if is_reserved_function_name(name) {
                return Err(ValidationError::ReservedFunctionName(name.clone()));
            }
            let Some(def) = functions::lookup(name) else {
                return Err(ValidationError::UnknownFunction {
                    name: name.clone(),
                    nearest: nearest(name, functions::FUNCTIONS.iter().map(|f| f.name)),
                });
            };
            if !def.takes(args.len()) {
                return Err(ValidationError::FunctionArity {
                    name: def.name.to_string(),
                    expected: def.arity_description(),
                    got: args.len(),
                });
            }
            for arg in args {
                validate_expr(arg, scope)?;
            }
        }
        // Grammar restricts subqueries to LET values, where the body walk
        // intercepts them before this function runs; reaching one here
        // means an unsupported position.
        Expr::Subquery(_) => return Err(ValidationError::SubqueryPosition),
        Expr::BindVar(_)
        | Expr::String(_)
        | Expr::Number(_)
        | Expr::Bool(_)
        | Expr::Null
        | Expr::Current => {}
    }

    Ok(())
}

/// The names that are sources and never functions, how each is written and
/// how many arguments it takes.
const SOURCE_FORMS: [(&str, &str, usize); 2] = [
    (
        VECTOR_SEARCH,
        "FOR d IN VECTOR_SEARCH(collection, vector)",
        2,
    ),
    (
        TEXT_SEARCH,
        "FOR d IN TEXT_SEARCH(collection, query, [\"field\"])",
        3,
    ),
];

fn source(name: &str) -> Option<(&'static str, &'static str, usize)> {
    SOURCE_FORMS
        .into_iter()
        .find(|(source, ..)| name.eq_ignore_ascii_case(source))
}

pub(crate) fn is_reserved_function_name(name: &str) -> bool {
    source(name).is_some()
}

fn source_form(name: &str) -> String {
    source(name).map_or_else(String::new, |(_, form, _)| {
        format!(" for a source, which is written `{form}`")
    })
}

/// A search source with too few or too many arguments, which is read as a
/// call.
fn validate_search_arity(expr: &Expr) -> Result<(), ValidationError> {
    if let Expr::FunctionCall { name, args } = expr
        && let Some((name, form, expected)) = source(name)
        && args.len() != expected
    {
        return Err(ValidationError::SearchArity {
            name,
            form,
            expected,
            got: args.len(),
        });
    }
    Ok(())
}

fn aggregate_list() -> String {
    let (last, others) = functions::AGGREGATES
        .split_last()
        .expect("there are aggregates");
    format!("{} or {last}", others.join(", "))
}

fn did_you_mean(nearest: Option<&str>) -> String {
    nearest.map_or_else(String::new, |name| format!("; did you mean `{name}`?"))
}

pub(crate) fn is_reserved_word(word: &str) -> bool {
    matches!(
        word.to_ascii_uppercase().as_str(),
        "AGGREGATE"
            | "ANALYZE"
            | "AND"
            | "ANY"
            | "ASC"
            | "DESC"
            | "COLLATE"
            | "COLLECT"
            | "COUNT"
            | "DISTINCT"
            | "EXPLAIN"
            | "INTO"
            | "LET"
            | "WITH"
            | "FILTER"
            | "FOR"
            | "IN"
            | "INBOUND"
            | "LIMIT"
            | "NOT"
            | "NULL"
            | "OR"
            | "OUTBOUND"
            | "RETURN"
            | "SORT"
            | "TRUE"
            | "FALSE"
            | "VECTOR_SEARCH"
    )
}
