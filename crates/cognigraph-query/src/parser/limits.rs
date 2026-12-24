//! Query-text limits applied before the recursive-descent parser runs.
//!
//! The grammar recurses for brackets, prefix operators and the ternary
//! operator, and the AST builder, validator, planner, executor and `Drop` all
//! recurse over the expression tree. Unbounded nesting therefore overflowed
//! the stack and aborted the process. This scan is linear, allocates
//! one small counter per open bracket, and never recurses.
//!
//! The scan protects the grammar's own recursion and refuses long operator
//! chains early. It cannot see every way a tree gets deep, so the builder
//! counts the tree it is about to make as well: see [`deeper`].

use std::cell::Cell;

use super::ParseError;

/// Longest accepted query text, in bytes.
pub const MAX_QUERY_BYTES: usize = 256 * 1024;

/// Deepest accepted structural nesting: open brackets, plus ternary operators
/// and prefix operators that are still pending at each open bracket. This is
/// the recursion depth of the grammar.
///
/// Sized from measurement, not taste. The deepest accepted query needs up to
/// 0.25 MiB of stack in a release build and 1.5 MiB in a debug build, and a
/// server worker has 2 MiB.
pub const MAX_EXPRESSION_NESTING: usize = 32;

/// Largest accepted expression-tree depth: structural nesting plus the binary
/// operators and field accesses chained at each level, which the builder
/// folds into a left-nested tree. This bounds every recursive pass over the
/// tree.
///
/// A chained operator costs far less stack than a bracket (a release build
/// survives a chain of about 6,000 on 2 MiB), so this limit is wider. The
/// worst accepted query, full nesting with a full chain inside, needs about
/// 0.5 MiB in a release build. A debug build needs more than 2 MiB for it.
pub const MAX_EXPRESSION_DEPTH: usize = 256;

/// Clause keywords end one expression and start another, so the chains
/// counted at their bracket level do not carry across them. Every one of them is
/// also a valid identifier, so a word counts as a clause keyword only where
/// an operand cannot stand.
const CLAUSE_KEYWORDS: [&str; 16] = [
    "FOR",
    "LET",
    "FILTER",
    "COLLECT",
    "AGGREGATE",
    "SORT",
    "LIMIT",
    "RETURN",
    "INSERT",
    "UPDATE",
    "REPLACE",
    "REMOVE",
    "UPSERT",
    "INTO",
    "WITH",
    "COLLATE",
];

#[derive(Default)]
struct Level {
    ternaries: usize,
    binary_operators: usize,
}

/// Reject query text that is too long or nests too deeply to parse safely.
pub(super) fn check_query_text(input: &str) -> Result<(), ParseError> {
    if input.len() > MAX_QUERY_BYTES {
        return Err(ParseError::new(format!(
            "query text is {} bytes; the limit is {MAX_QUERY_BYTES}",
            input.len()
        )));
    }
    let bytes = input.as_bytes();
    let mut levels = vec![Level::default()];
    let mut structural = 0usize; // ternaries pending at every open level
    let mut chained = 0usize; // binary operators pending at every open level
    let mut unary_run = 0usize;
    // The next word is a name: it follows `.` or `@`.
    let mut after_sigil = false;
    // The grammar wants an operand next, so a word here is an identifier
    // whatever it spells. Anything this scan does not recognise leaves it
    // set, which can only keep a count that a clause would have ended.
    let mut expects_operand = false;
    let mut index = 0usize;
    while index < bytes.len() {
        let byte = bytes[index];
        let mut is_unary = false;
        let mut next_after_sigil = false;
        let mut next_expects_operand = true;
        match byte {
            b' ' | b'\t' | b'\r' | b'\n' => {
                index += 1;
                continue;
            }
            b'/' if bytes.get(index + 1) == Some(&b'/') => {
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
                continue;
            }
            b'"' => {
                index += 1;
                while index < bytes.len() && bytes[index] != b'"' {
                    index += if bytes[index] == b'\\' { 2 } else { 1 };
                }
                index += 1;
                next_expects_operand = false;
            }
            b'`' => {
                // A quoted name, up to a backtick that is not doubled.
                index += 1;
                while index < bytes.len() {
                    if bytes[index] != b'`' {
                        index += 1;
                    } else if bytes.get(index + 1) == Some(&b'`') {
                        index += 2;
                    } else {
                        break;
                    }
                }
                index += 1;
                next_expects_operand = false;
            }
            b'(' | b'[' | b'{' => {
                levels.push(Level::default());
                index += 1;
            }
            b')' | b']' | b'}' => {
                if levels.len() > 1 {
                    let closed = levels.pop().expect("an open level");
                    structural -= closed.ternaries;
                    chained -= closed.binary_operators;
                }
                index += 1;
                next_expects_operand = false;
            }
            b',' => {
                reset(&mut levels, &mut structural, &mut chained);
                index += 1;
            }
            b'?' => {
                levels.last_mut().expect("the top level").ternaries += 1;
                structural += 1;
                index += 1;
            }
            b'-' => {
                // Either a prefix or a binary minus; count it as both, which
                // can only overestimate.
                is_unary = true;
                binary_operator(&mut levels, &mut chained);
                index += 1;
            }
            b'+' | b'*' | b'/' => {
                binary_operator(&mut levels, &mut chained);
                index += 1;
            }
            b'=' | b'!' | b'<' | b'>' => {
                binary_operator(&mut levels, &mut chained);
                index += if bytes.get(index + 1) == Some(&b'=') {
                    2
                } else {
                    1
                };
            }
            b'.' | b'@' => {
                next_after_sigil = true;
                next_expects_operand = expects_operand;
                index += 1;
            }
            b'0'..=b'9' => {
                index += 1;
                next_expects_operand = false;
            }
            byte if byte.is_ascii_alphabetic() || byte == b'_' => {
                let start = index;
                while index < bytes.len()
                    && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
                {
                    index += 1;
                }
                let word = &input[start..index];
                next_expects_operand = false;
                if after_sigil {
                    // A name such as `d.not` or `@for` is never a keyword.
                } else if word.eq_ignore_ascii_case("NOT") {
                    next_expects_operand = true;
                    is_unary = true;
                } else if ["AND", "OR", "IN"]
                    .iter()
                    .any(|keyword| word.eq_ignore_ascii_case(keyword))
                {
                    binary_operator(&mut levels, &mut chained);
                    next_expects_operand = true;
                } else if !expects_operand
                    && CLAUSE_KEYWORDS
                        .iter()
                        .any(|keyword| word.eq_ignore_ascii_case(keyword))
                {
                    // At any level: a word where no operand can stand
                    // ends the expression before it, in a subquery as at
                    // the top of the query. Anywhere else it is a syntax
                    // error, and the grammar reads no further.
                    reset(&mut levels, &mut structural, &mut chained);
                    next_expects_operand = true;
                }
            }
            _ => index += 1,
        }
        after_sigil = next_after_sigil;
        expects_operand = next_expects_operand;
        unary_run = if is_unary { unary_run + 1 } else { 0 };
        let nesting = levels.len() - 1 + structural + unary_run;
        if nesting > MAX_EXPRESSION_NESTING {
            return Err(ParseError::new(format!(
                "expression nesting exceeds the limit of {MAX_EXPRESSION_NESTING}"
            )));
        }
        if nesting + chained > MAX_EXPRESSION_DEPTH {
            return Err(depth_error());
        }
    }
    Ok(())
}

fn depth_error() -> ParseError {
    ParseError::new(format!(
        "expression depth exceeds the limit of {MAX_EXPRESSION_DEPTH}; \
         pass long value lists as a bind variable and test them with IN"
    ))
}

thread_local! {
    /// Levels of expression tree the builder on this thread is inside.
    static TREE_DEPTH: Cell<usize> = const { Cell::new(0) };
}

/// Levels entered with [`deeper`]; leaving them is dropping this.
pub(super) struct Deeper(usize);

/// Enter `levels` more levels of expression tree, or refuse before any of
/// them is built. The builder calls this for every node that holds another:
/// a field access or chained operator costs one level each, however the text
/// spelled what stands around it.
pub(super) fn deeper(levels: usize) -> Result<Deeper, ParseError> {
    TREE_DEPTH.with(|depth| {
        let entered = depth.get().saturating_add(levels);
        if entered > MAX_EXPRESSION_DEPTH {
            return Err(depth_error());
        }
        depth.set(entered);
        Ok(Deeper(levels))
    })
}

impl Drop for Deeper {
    fn drop(&mut self) {
        TREE_DEPTH.with(|depth| depth.set(depth.get() - self.0));
    }
}

fn binary_operator(levels: &mut [Level], chained: &mut usize) {
    levels.last_mut().expect("the top level").binary_operators += 1;
    *chained += 1;
}

/// A comma or a clause keyword ends the chains counted at the current level.
fn reset(levels: &mut [Level], structural: &mut usize, chained: &mut usize) {
    let level = levels.last_mut().expect("the top level");
    *structural -= level.ternaries;
    *chained -= level.binary_operators;
    *level = Level::default();
}
