//! The text of a syntax error: what stands where the query stops making
//! sense, what could stand there, and what was probably meant.

use pest::error::{Error, ErrorVariant, InputLocation};

use crate::spelling::nearest;
use crate::validation::is_reserved_word;

use super::Rule;

/// Longest piece of the query an error repeats.
const QUOTED_CHARS: usize = 40;

/// Keywords in the order they are listed, which is the order a query has them.
/// The parts of a COLLECT come before the LET and FILTER that may follow it.
const KEYWORDS: [(&str, Rule); 32] = [
    ("EXPLAIN", Rule::kw_explain),
    ("ANALYZE", Rule::kw_analyze),
    ("FOR", Rule::kw_for),
    ("IN", Rule::kw_in),
    ("OUTBOUND", Rule::kw_outbound),
    ("INBOUND", Rule::kw_inbound),
    ("ANY", Rule::kw_any),
    ("TO", Rule::kw_to),
    ("OPTIONS", Rule::kw_options),
    ("AGGREGATE", Rule::kw_aggregate),
    ("INTO", Rule::kw_into),
    ("WITH", Rule::kw_with),
    ("COUNT", Rule::kw_count),
    ("LET", Rule::kw_let),
    ("FILTER", Rule::kw_filter),
    ("COLLECT", Rule::kw_collect),
    ("SORT", Rule::kw_sort),
    ("ASC", Rule::kw_asc),
    ("DESC", Rule::kw_desc),
    ("COLLATE", Rule::kw_collate),
    ("LIMIT", Rule::kw_limit),
    ("RETURN", Rule::kw_return),
    ("DISTINCT", Rule::kw_distinct),
    ("INSERT", Rule::kw_insert),
    ("UPDATE", Rule::kw_update),
    ("REPLACE", Rule::kw_replace),
    ("REMOVE", Rule::kw_remove),
    ("UPSERT", Rule::kw_upsert),
    // Reported as operators; here for the suggestions.
    ("AND", Rule::kw_and),
    ("OR", Rule::kw_or),
    ("NOT", Rule::kw_not),
    ("NOT IN", Rule::not_in),
];

const MARKS: [(&str, Rule); 8] = [
    ("`=`", Rule::equals),
    ("`(`", Rule::open_paren),
    // Alone only after OPTIONS; elsewhere it is part of an expression.
    ("`{`", Rule::object),
    ("`,`", Rule::comma),
    ("`:`", Rule::colon),
    ("`)`", Rule::close_paren),
    ("`]`", Rule::close_bracket),
    ("`}`", Rule::close_brace),
];

const MUTATIONS: [Rule; 5] = [
    Rule::kw_insert,
    Rule::kw_update,
    Rule::kw_replace,
    Rule::kw_remove,
    Rule::kw_upsert,
];

/// What the grammar would have accepted at the point of failure.
#[derive(Default)]
struct Expected {
    expression: bool,
    name: bool,
    field: bool,
    string: bool,
    number: bool,
    bind_variable: bool,
    operator: bool,
    comparison: bool,
    end: bool,
    /// Keywords and marks.
    fixed: Vec<Rule>,
}

impl Expected {
    fn at(rules: &[Rule]) -> Self {
        let mut expected = Self::default();
        rules.iter().for_each(|rule| expected.add(*rule));
        // `FOR d IN` takes a depth range too; saying so helps nobody.
        expected.number &= !expected.expression;
        expected
    }

    fn add(&mut self, rule: Rule) {
        match rule {
            Rule::query => {
                self.fixed.push(Rule::kw_explain);
                self.add(Rule::statement);
            }
            Rule::statement => {
                self.add(Rule::read_query);
                self.add(Rule::mutation_clause);
            }
            Rule::read_query => self.fixed.extend([
                Rule::kw_for,
                Rule::kw_let,
                Rule::kw_filter,
                Rule::kw_collect,
                Rule::kw_sort,
                Rule::kw_limit,
                Rule::kw_return,
            ]),
            Rule::mutation_clause => self.fixed.extend(MUTATIONS),
            Rule::for_clause => self.fixed.push(Rule::kw_for),
            Rule::let_clause => self.fixed.push(Rule::kw_let),
            Rule::filter_clause => self.fixed.push(Rule::kw_filter),
            Rule::collect_clause => self.fixed.push(Rule::kw_collect),
            Rule::sort_clause => self.fixed.push(Rule::kw_sort),
            Rule::limit_clause => self.fixed.push(Rule::kw_limit),
            Rule::return_clause => self.fixed.push(Rule::kw_return),
            Rule::collect_aggregate => self.fixed.push(Rule::kw_aggregate),
            Rule::collect_into => self.fixed.push(Rule::kw_into),
            Rule::collect_count => self.fixed.push(Rule::kw_with),
            Rule::source_options => self.fixed.push(Rule::kw_options),
            Rule::path_target => self.fixed.push(Rule::kw_to),
            Rule::edge_source => {
                self.name = true;
                self.add(Rule::direction);
            }
            Rule::sort_direction => self.fixed.extend([Rule::kw_asc, Rule::kw_desc]),
            Rule::direction => {
                self.fixed
                    .extend([Rule::kw_outbound, Rule::kw_inbound, Rule::kw_any]);
            }
            Rule::expr
            | Rule::ternary_expr
            | Rule::or_expr
            | Rule::and_expr
            | Rule::comparison_expr
            | Rule::add_expr
            | Rule::mul_expr
            | Rule::unary_expr
            | Rule::unary_operation
            | Rule::unary_op
            | Rule::postfix_expr
            | Rule::primary
            | Rule::sort_key => self.expression = true,
            Rule::ident | Rule::quoted | Rule::collect_binding | Rule::aggregate_binding => {
                self.name = true;
            }
            Rule::object_field => self.field = true,
            Rule::string => self.string = true,
            Rule::uint | Rule::depth_range => self.number = true,
            Rule::limit_value => {
                self.number = true;
                self.bind_variable = true;
            }
            Rule::bind_var => self.bind_variable = true,
            Rule::comparison_op => {
                self.operator = true;
                self.comparison = true;
            }
            Rule::add_op
            | Rule::mul_op
            | Rule::and_op
            | Rule::or_op
            | Rule::kw_and
            | Rule::kw_or
            | Rule::field_access
            | Rule::index_access
            | Rule::expansion => self.operator = true,
            Rule::expansion_end => self.fixed.push(Rule::close_bracket),
            Rule::EOI => self.end = true,
            _ => self.fixed.push(rule),
        }
    }

    fn words(&self) -> Vec<&'static str> {
        let kinds = [
            (self.expression, "an expression"),
            (self.name, "a name"),
            (self.field, "a field name"),
            (self.string, "a string"),
            (self.number, "a whole number"),
            (self.bind_variable, "a bind variable"),
            (self.operator, "an operator"),
        ];
        // An expression that is a source takes OPTIONS only if it is a search,
        // which is not known here. A misspelt one is still recognised.
        let fixed = MARKS.iter().chain(&KEYWORDS);
        let fixed = fixed.filter(|(_, rule)| !(self.operator && *rule == Rule::kw_options));
        kinds
            .into_iter()
            .filter_map(|(expected, word)| expected.then_some(word))
            .chain(fixed.filter_map(|(word, rule)| self.fixed.contains(rule).then_some(*word)))
            .chain(self.end.then_some("the end of the query"))
            .collect()
    }

    /// Words that could stand here, for a misspelt one to be compared with.
    fn keywords(&self) -> impl Iterator<Item = &'static str> {
        KEYWORDS.iter().filter_map(|(word, rule)| {
            let stands = match rule {
                Rule::kw_and | Rule::kw_or => self.operator,
                Rule::kw_in | Rule::not_in => self.comparison || self.fixed.contains(rule),
                Rule::kw_not => self.expression,
                _ => self.fixed.contains(rule),
            };
            stands.then_some(*word)
        })
    }
}

/// The message for a failed parse of `input`.
pub(super) fn describe(error: &Error<Rule>, input: &str) -> String {
    let ErrorVariant::ParsingError { positives, .. } = &error.variant else {
        // The parser's own guard, for a caller with little stack left.
        return "the query nests too deeply to be parsed here".into();
    };
    let at = match error.location {
        InputLocation::Pos(at) | InputLocation::Span((at, _)) => at,
    };
    let found = token(&input[at..]);
    let expected = Expected::at(positives);
    let shown = if found.is_empty() {
        "end of the query".to_string()
    } else {
        quoted(found)
    };
    if (expected.expression || expected.string || expected.name)
        && let Some(reason) = broken_literal(found)
    {
        return format!("unexpected {shown}: {reason}");
    }
    let mut message = format!("unexpected {shown}");
    let words = expected.words();
    if let Some((last, others)) = words.split_last() {
        message.push_str(": expected ");
        message.push_str(&others.join(", "));
        message.push_str(if others.is_empty() { "" } else { " or " });
        message.push_str(last);
    }
    if let Some(hint) = hint(found, &expected, positives) {
        message.push_str("; ");
        message.push_str(&hint);
    }
    message
}

/// The token `rest` starts with, as somebody reading it would cut it.
fn token(rest: &str) -> &str {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let Some(first) = rest.chars().next() else {
        return "";
    };
    let length = match first {
        '"' | '\'' | '`' => return quoted_text(rest, first).0,
        c if c.is_ascii_digit() => {
            let whole = rest.find(|c: char| !word(c)).unwrap_or(rest.len());
            match rest[whole..].strip_prefix('.') {
                Some(more) if more.starts_with(|c: char| c.is_ascii_digit()) => {
                    whole + 1 + more.find(|c: char| !word(c)).unwrap_or(more.len())
                }
                _ => whole,
            }
        }
        c if word(c) => rest.find(|c: char| !word(c)).unwrap_or(rest.len()),
        c => {
            let pair = ["&&", "||", "==", "!=", "<=", ">=", ".."]
                .iter()
                .any(|pair| rest.starts_with(pair));
            if pair { 2 } else { c.len_utf8() }
        }
    };
    &rest[..length]
}

/// A quoted text with its quotes, and whether it is closed.
fn quoted_text(rest: &str, quote: char) -> (&str, bool) {
    let mut chars = rest.char_indices().skip(1).peekable();
    while let Some((at, c)) = chars.next() {
        if c == '\\' && quote != '`' {
            chars.next();
        } else if c == quote {
            if quote == '`' && chars.next_if(|(_, next)| *next == '`').is_some() {
                continue;
            }
            return (&rest[..at + 1], true);
        }
    }
    (rest, false)
}

/// Why a string or a quoted name is not one, where one could stand.
fn broken_literal(found: &str) -> Option<&'static str> {
    let quote = found.chars().next().filter(|c| matches!(c, '"' | '`'))?;
    match (quote, quoted_text(found, quote).1) {
        ('"', true) => Some("the string has an escape that JSON does not know"),
        ('"', false) => Some("the string has no closing quote"),
        (_, true) => Some("a name cannot be empty, and a variable cannot be quoted"),
        (_, false) => Some("the name has no closing backtick"),
    }
}

/// `found` between backticks, doubled when it holds one, and cut to a length
/// a message can hold.
fn quoted(found: &str) -> String {
    let line = found.lines().next().unwrap_or_default();
    let mut shown: String = line.chars().take(QUOTED_CHARS).collect();
    if shown.len() < found.len() {
        shown.push('…');
    }
    if shown.contains('`') {
        format!("`` {shown} ``")
    } else {
        format!("`{shown}`")
    }
}

/// What AQL also allows in `[*]`, and what to write for it.
const ONLY_A_STAR: &str = "nothing else can stand in `[*]`. Write a subquery, such as \
     `(FOR x IN list FILTER x.a > 1 RETURN x.a)`, or `FLATTEN` for `[**]`";

fn hint(found: &str, expected: &Expected, rules: &[Rule]) -> Option<String> {
    let in_star = ["*", "FILTER", "LIMIT", "RETURN"];
    if rules.contains(&Rule::expansion_end)
        && in_star.iter().any(|word| found.eq_ignore_ascii_case(word))
    {
        return Some(ONLY_A_STAR.into());
    }
    let meant = match found {
        "=" if expected.comparison => "==".into(),
        "&&" if expected.operator => "AND".into(),
        "||" if expected.operator => "OR".into(),
        "!" if expected.expression => "NOT".into(),
        _ if found.starts_with('\'') && expected.expression => {
            let text = found.trim_matches('\'');
            if text.chars().count() > QUOTED_CHARS {
                return Some("a string is written between double quotes".into());
            }
            serde_json::to_string(text).ok()?
        }
        // It would be a name here, if it were not a keyword.
        _ if is_reserved_word(found) && (expected.name || expected.expression) => {
            let collection = [Rule::quoted, Rule::uint, Rule::edge_source]
                .iter()
                .any(|rule| rules.contains(rule));
            let unless = if collection {
                " and names a collection only between backticks"
            } else {
                ""
            };
            return Some(format!("`{found}` is a reserved word{unless}"));
        }
        // Spelled right and only in the wrong place.
        _ if KEYWORDS
            .iter()
            .any(|(word, _)| found.eq_ignore_ascii_case(word)) =>
        {
            return None;
        }
        _ => nearest(found, expected.keywords())?.to_string(),
    };
    Some(format!("did you mean `{meant}`?"))
}
