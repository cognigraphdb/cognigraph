use serde::{Deserialize, Serialize};

use crate::search_options::{TEXT_SEARCH, VECTOR_SEARCH};

/// A variable the parser invented: an inline subquery's result, or the edge
/// or path of a traversal that did not name them. `$` is not a legal
/// identifier character, so nothing can read it, and a bare `INTO` does not
/// capture it.
pub(crate) fn is_synthetic_var(name: &str) -> bool {
    name.starts_with('$')
}

/// The names the engine invents. Any other name starting with `$` is free for
/// a collection or a field, which are named in the store.
pub(crate) fn is_generated_var(name: &str) -> bool {
    ["$sq", "$edge_", "$path_"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

/// A parsed CGQL query.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Query {
    /// EXPLAIN prefix: describe the plan instead of executing it.
    pub explain: bool,
    /// EXPLAIN ANALYZE: execute the query and report per-stage statistics
    /// instead of rows. Requires bind variables; rejects mutations.
    pub analyze: bool,
    /// FOR / LET / FILTER in written order — v2 positional semantics: each
    /// clause sees exactly the variables bound above it. Zero FORs means
    /// the body runs on one synthetic row (`RETURN 1`, `LET x = (…)`).
    /// One COLLECT may stand among them, and only LET and FILTER after it:
    /// they see the names it makes and none from above it.
    pub body: Vec<BodyClause>,
    pub sort: Option<SortClause>,
    pub limit: Option<LimitClause>,
    pub distinct: bool,
    pub mutation: Option<MutationClause>,
    /// Absent only for mutations without a RETURN.
    pub return_expr: Option<Expr>,
    pub bind_vars: Vec<String>,
}

impl Query {
    /// First FOR of the body (v1-shaped convenience view).
    pub fn for_clause(&self) -> Option<ForClause> {
        self.body.iter().find_map(|clause| match clause {
            BodyClause::For(for_clause) => Some(for_clause.clone()),
            _ => None,
        })
    }

    /// All FILTER expressions of the body, in order.
    pub fn filters(&self) -> Vec<Expr> {
        self.body
            .iter()
            .filter_map(|clause| match clause {
                BodyClause::Filter(filter) => Some(filter.clone()),
                _ => None,
            })
            .collect()
    }

    /// All LET clauses of the body, in order.
    pub fn lets(&self) -> Vec<LetClause> {
        self.body
            .iter()
            .filter_map(|clause| match clause {
                BodyClause::Let(let_clause) => Some(let_clause.clone()),
                _ => None,
            })
            .collect()
    }

    /// Every collection this query reads or writes, resolved with the
    /// planner's rule: a bare `FOR x IN name` source is an in-scope
    /// variable first, a collection otherwise. Covers vector-search
    /// sources, traversal edge collections, mutation targets, and
    /// subqueries (which see outer bindings).
    pub fn referenced_collections(&self) -> std::collections::BTreeSet<String> {
        let mut out = std::collections::BTreeSet::new();
        self.collect_collections(&mut std::collections::BTreeSet::new(), &mut out);
        out
    }

    fn collect_collections(
        &self,
        scope: &mut std::collections::BTreeSet<String>,
        out: &mut std::collections::BTreeSet<String>,
    ) {
        fn walk_expr(
            expr: &Expr,
            scope: &std::collections::BTreeSet<String>,
            out: &mut std::collections::BTreeSet<String>,
        ) {
            match expr {
                Expr::Array(items) => items.iter().for_each(|item| walk_expr(item, scope, out)),
                Expr::Object(fields) => fields
                    .iter()
                    .for_each(|field| walk_expr(&field.value, scope, out)),
                Expr::Unary { expr, .. } => walk_expr(expr, scope, out),
                Expr::Binary { left, right, .. } => {
                    walk_expr(left, scope, out);
                    walk_expr(right, scope, out);
                }
                Expr::FunctionCall { args, .. } => {
                    args.iter().for_each(|arg| walk_expr(arg, scope, out))
                }
                Expr::Field { base, .. } => walk_expr(base, scope, out),
                Expr::Index { base, index: part } | Expr::Expand { base, each: part } => {
                    walk_expr(base, scope, out);
                    walk_expr(part, scope, out);
                }
                Expr::Conditional {
                    condition,
                    then_branch,
                    else_branch,
                } => {
                    walk_expr(condition, scope, out);
                    walk_expr(then_branch, scope, out);
                    walk_expr(else_branch, scope, out);
                }
                Expr::Subquery(query) => query.collect_collections(&mut scope.clone(), out),
                Expr::Identifier(_)
                | Expr::BindVar(_)
                | Expr::String(_)
                | Expr::Number(_)
                | Expr::Bool(_)
                | Expr::Null
                | Expr::Current => {}
            }
        }

        for clause in &self.body {
            match clause {
                BodyClause::For(ForClause::Collection { var, collection }) => {
                    if !scope.contains(collection) {
                        out.insert(collection.clone());
                    }
                    scope.insert(var.clone());
                }
                BodyClause::For(ForClause::Expression { var, expr }) => {
                    walk_expr(expr, scope, out);
                    scope.insert(var.clone());
                }
                BodyClause::For(ForClause::VectorSearch {
                    var,
                    collection,
                    vector,
                    ..
                }) => {
                    out.insert(collection.clone());
                    walk_expr(vector, scope, out);
                    scope.insert(var.clone());
                }
                BodyClause::For(ForClause::TextSearch {
                    var,
                    collection,
                    query,
                    fields,
                    ..
                }) => {
                    out.insert(collection.clone());
                    walk_expr(query, scope, out);
                    walk_expr(fields, scope, out);
                    scope.insert(var.clone());
                }
                BodyClause::For(ForClause::Traversal {
                    vertex_var,
                    edge_var,
                    path_var,
                    ends,
                    edges,
                    ..
                }) => {
                    out.extend(edges.iter().map(|edges| edges.collection.clone()));
                    ends.exprs().for_each(|end| walk_expr(end, scope, out));
                    scope.insert(vertex_var.clone());
                    scope.insert(edge_var.clone());
                    scope.insert(path_var.clone());
                }
                BodyClause::Let(let_clause) => {
                    walk_expr(&let_clause.expr, scope, out);
                    scope.insert(let_clause.name.clone());
                }
                BodyClause::Filter(filter) => walk_expr(filter, scope, out),
                BodyClause::Collect(collect) => {
                    collect.exprs().for_each(|expr| walk_expr(expr, scope, out));
                    *scope = collect.names().cloned().collect();
                }
            }
        }
        if let Some(sort) = &self.sort {
            for key in &sort.keys {
                walk_expr(&key.expr, scope, out);
            }
        }
        if let Some(mutation) = &self.mutation {
            match mutation {
                MutationClause::Insert { doc, collection } => {
                    out.insert(collection.clone());
                    walk_expr(doc, scope, out);
                }
                MutationClause::Update {
                    key,
                    with,
                    collection,
                }
                | MutationClause::Replace {
                    key,
                    with,
                    collection,
                } => {
                    out.insert(collection.clone());
                    walk_expr(key, scope, out);
                    walk_expr(with, scope, out);
                }
                MutationClause::Remove { key, collection } => {
                    out.insert(collection.clone());
                    walk_expr(key, scope, out);
                }
                MutationClause::Upsert {
                    search,
                    insert,
                    update,
                    collection,
                } => {
                    out.insert(collection.clone());
                    walk_expr(search, scope, out);
                    walk_expr(insert, scope, out);
                    walk_expr(update, scope, out);
                }
            }
        }
        if let Some(return_expr) = &self.return_expr {
            walk_expr(return_expr, scope, out);
        }
    }
}

/// One positional body clause.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum BodyClause {
    For(ForClause),
    Let(LetClause),
    Filter(Expr),
    Collect(CollectClause),
}

/// A per-row variable binding, evaluated at its position in the body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LetClause {
    pub name: String,
    pub expr: Expr,
}

/// The query source and variables introduced by `FOR`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ForClause {
    /// `FOR x IN name` where name is a bare identifier: an in-scope
    /// variable if one is bound, otherwise a collection (resolved at plan
    /// time; shadowing is rejected by validation).
    Collection { var: String, collection: String },
    /// `FOR x IN <expr>` over any array-valued expression.
    Expression { var: String, expr: Expr },
    VectorSearch {
        var: String,
        collection: String,
        vector: Expr,
        /// `OPTIONS { … }`, empty without one.
        options: Vec<ObjectField>,
    },
    /// `FOR x IN TEXT_SEARCH(collection, query, fields)`: the best BM25
    /// matches of the query's words in those fields.
    TextSearch {
        var: String,
        collection: String,
        query: Expr,
        fields: Expr,
        /// `OPTIONS { … }`, empty without one.
        options: Vec<ObjectField>,
    },
    Traversal {
        vertex_var: String,
        edge_var: String,
        path_var: String,
        min_depth: u32,
        max_depth: u32,
        #[serde(flatten)]
        ends: Ends,
        /// The edge collections to follow, in this order.
        edges: Vec<EdgeSource>,
        /// `OPTIONS { … }`, empty without one.
        options: Vec<ObjectField>,
    },
}

impl ForClause {
    /// The name of a source that searches an index. It may only be the first
    /// FOR of the outermost query.
    pub(crate) fn search_name(&self) -> Option<&'static str> {
        match self {
            Self::VectorSearch { .. } => Some(VECTOR_SEARCH),
            Self::TextSearch { .. } => Some(TEXT_SEARCH),
            Self::Collection { .. } | Self::Expression { .. } | Self::Traversal { .. } => None,
        }
    }
}

/// The start of a traversal and, after `TO`, its target. They are one value, so
/// that whatever reads the one has to deal with the other.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ends {
    pub start: Expr,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<Expr>,
}

impl Ends {
    /// The start, and the target when there is one.
    pub fn exprs(&self) -> impl Iterator<Item = &Expr> {
        std::iter::once(&self.start).chain(&self.target)
    }

    pub(crate) fn exprs_mut(&mut self) -> impl Iterator<Item = &mut Expr> {
        std::iter::once(&mut self.start).chain(&mut self.target)
    }
}

/// An edge collection of a traversal, and the direction it is followed in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeSource {
    pub collection: String,
    pub direction: Direction,
}

/// Traversal direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Direction {
    Outbound,
    Inbound,
    Any,
}

/// A data-modification clause. UPDATE merges (partial update); REPLACE
/// swaps the whole document. Atomicity is per document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum MutationClause {
    Insert {
        doc: Expr,
        collection: String,
    },
    Update {
        key: Expr,
        with: Expr,
        collection: String,
    },
    Replace {
        key: Expr,
        with: Expr,
        collection: String,
    },
    Remove {
        key: Expr,
        collection: String,
    },
    /// Search object (`_key` fast path, else first all-fields match in key
    /// order); found → partial UPDATE merge, absent → INSERT as-is.
    Upsert {
        search: Expr,
        insert: Expr,
        update: Expr,
        collection: String,
    },
}

impl MutationClause {
    /// The collection it writes to.
    pub fn collection(&self) -> &str {
        match self {
            Self::Insert { collection, .. }
            | Self::Update { collection, .. }
            | Self::Replace { collection, .. }
            | Self::Remove { collection, .. }
            | Self::Upsert { collection, .. } => collection,
        }
    }
}

/// Grouping: rows collapse to one row per distinct key tuple. After
/// COLLECT only the binding names (and the count variable) are in scope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CollectClause {
    pub bindings: Vec<CollectBinding>,
    pub aggregates: Vec<AggregateBinding>,
    pub into: Option<CollectInto>,
    pub count_into: Option<String>,
}

impl CollectClause {
    /// The variables in scope after it.
    pub(crate) fn names(&self) -> impl Iterator<Item = &String> {
        self.bindings
            .iter()
            .map(|binding| &binding.name)
            .chain(self.aggregates.iter().map(|aggregate| &aggregate.name))
            .chain(self.into.iter().map(|into| &into.name))
            .chain(&self.count_into)
    }

    /// What it computes for each row.
    pub(crate) fn exprs(&self) -> impl Iterator<Item = &Expr> {
        self.bindings
            .iter()
            .map(|binding| &binding.expr)
            .chain(self.aggregates.iter().map(|aggregate| &aggregate.expr))
            .chain(self.aggregates.iter().flat_map(|aggregate| &aggregate.rest))
            .chain(self.into.iter().filter_map(|into| into.projection.as_ref()))
    }

    /// Whether it keeps every variable of each row: a bare `INTO`.
    pub(crate) fn captures_rows(&self) -> bool {
        self.into
            .as_ref()
            .is_some_and(|into| into.projection.is_none())
    }
}

/// `INTO name [= expr]`: binds each group's captured rows as an array.
/// With a projection expression, captures that value per row; without one,
/// captures an object of all in-scope variables per row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CollectInto {
    pub name: String,
    pub projection: Option<Expr>,
}

/// Per-group aggregate: `name = FUNC(expr, …)`, where FUNC is one of
/// [`AGGREGATES`](crate::functions::AGGREGATES).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AggregateBinding {
    pub name: String,
    pub function: String,
    pub expr: Expr,
    /// What the function takes besides the values, one for the whole group:
    /// constants and bind variables.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rest: Vec<Expr>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CollectBinding {
    pub name: String,
    pub expr: Expr,
}

/// A sort clause: one or more keys, compared lexicographically.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SortClause {
    pub keys: Vec<SortKey>,
    /// Optional BCP-47 locale for string comparisons (`COLLATE "de"`).
    pub collation: Option<String>,
}

/// A single sort key with its direction.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SortKey {
    pub expr: Expr,
    pub direction: SortDirection,
}

/// Sort direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortDirection {
    Asc,
    Desc,
}

/// A LIMIT operand: a literal, or a bind variable resolved before execution.
/// Literals keep their bare JSON number shape; binds serialize as
/// `{"bind": "name"}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum LimitValue {
    Literal(u64),
    Bind { bind: String },
}

impl std::fmt::Display for LimitValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Literal(n) => write!(f, "{n}"),
            Self::Bind { bind } => write!(f, "@{bind}"),
        }
    }
}

/// A limit clause.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LimitClause {
    pub offset: Option<LimitValue>,
    pub count: LimitValue,
}

/// CGQL expression.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Expr {
    Identifier(Vec<String>),
    BindVar(String),
    String(String),
    Number(serde_json::Number),
    Bool(bool),
    Null,
    Array(Vec<Expr>),
    Object(Vec<ObjectField>),
    Unary {
        op: UnaryOp,
        expr: Box<Expr>,
    },
    Binary {
        left: Box<Expr>,
        op: BinaryOp,
        right: Box<Expr>,
    },
    FunctionCall {
        name: String,
        args: Vec<Expr>,
    },
    /// Field access on a non-identifier base: `DOCUMENT(x).name`, `FIRST(xs).y`.
    /// A missing field is null, exactly as for a dotted identifier path.
    Field {
        base: Box<Expr>,
        name: String,
    },
    /// `base[index]`: an element of an array by position, a field of an object
    /// by name; null for anything else. A literal name on an identifier is part
    /// of its path instead, so `d["a"]` and `d.a` are one expression.
    Index {
        base: Box<Expr>,
        index: Box<Expr>,
    },
    /// `base[*]` and the accesses after it: a list of what `each` reads of
    /// every element, itself [`Expr::Current`]. Empty when the base is not an
    /// array.
    Expand {
        base: Box<Expr>,
        each: Box<Expr>,
    },
    /// The element that the innermost `Expand` around it is at.
    Current,
    /// `cond ? then : otherwise`. Only `true` takes the then-branch, matching
    /// how FILTER treats truth — a non-boolean condition is not "truthy".
    Conditional {
        condition: Box<Expr>,
        then_branch: Box<Expr>,
        else_branch: Box<Expr>,
    },
    /// A parenthesized read query; grammar restricts it to LET values.
    Subquery(Box<Query>),
}

/// Object projection field.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ObjectField {
    pub name: String,
    pub value: Expr,
}

/// Unary operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UnaryOp {
    Not,
    Neg,
}

/// Binary operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BinaryOp {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    In,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}
