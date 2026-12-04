# Decision: CGQL depth is enforced where trees and values are made

Status: accepted and implemented 2026-12-04 for [CG-231](../issues/CG-231.md).
Extends [CGQL text limits](decision_cgql_text_limits.md).

## Context

The text scan of CG-105 was the only bound on how deep an expression tree
could get, and nothing bounded the values a query builds. The scan reads
characters, not grammar, and three shapes got past it:

- A chain of field accesses after a literal, a call or a bracket
  (`"".a.a.a…`) was not counted, and the builder nests one node per access.
- Every clause keyword is also a valid identifier. Used as an operand
  (`1 + for + 1 + for…`, or a variable named `insert`) it ended the count
  the way a real clause boundary does.
- Each clause may nest 32 brackets around the previous clause's variable, so
  a value grew 32 levels per `LET`, and copying, measuring and dropping a
  value recurse over it.

Each overflowed the 2 MiB worker stack with a query of 10 to 84 KB and
ended the process.

## Decision

1. **The builder counts the tree it is about to make.** Every node that
   holds another enters its levels first: one per field access and per
   chained operator, counted before the first operand is built, and one for
   each prefix operator, conditional, array, object, call and subquery. Past
   256 the builder refuses with the same message as the scan. The limit now
   holds for the tree itself, whatever the text looked like and whatever the
   grammar later accepts.
2. **The scan stays, as the guard in front of the grammar.** Only it runs
   before the recursive-descent parser, and it refuses a long chain without
   parsing it. It does not count field accesses; a `path` such as `d.a.b` is
   one node, and the scan cannot tell the two apart.
3. **A word is a clause keyword only where an operand cannot stand.** The
   scan tracks whether the grammar expects an operand: after an operator, an
   open bracket, a comma, `?`, `:` or a clause keyword. There a word is an
   identifier whatever it spells. Names after `.` and `@` are never
   keywords. A character the scan does not recognise leaves the expectation
   set, which can only keep a count that a clause would have ended.
4. **A query reads no value nested deeper than 256.** The check runs where a
   value is about to be copied out of a variable, a bind variable or
   `DOCUMENT()`, before the copy, with a walk that stops at the limit. It
   applies with or without a memory budget. The error is a caller error
   (HTTP 400): "value nesting exceeds the limit of 256".
5. **Reading bounds building.** A value may be built one clause deeper than
   the limit and returned, but not read again, so no value is more than one
   expression's nesting past 256. No built-in function returns a value
   deeper than its arguments by more than one level; a function that does
   must check its result.
6. **A shallow part of a deep value stays readable.** `d.name` checks the
   field it copies, not the document around it.
7. **Rejected: counting field accesses in the scan.** It would refuse
   ordinary long paths or need the grammar's own distinction between a path
   and a postfix chain.
8. **Rejected: reserving the clause keywords.** It would end the ambiguity,
   but `insert`, `update`, `filter` and `limit` are plausible field and
   variable names, and the reserved-word question is
   [CG-166](../issues/CG-166.md).
9. **Rejected: making the passes iterative.** Parsing, hoisting, validation,
   planning, evaluation and `Drop` would each need an explicit stack; a
   bound on depth is one change and is what the engine already relies on.

## Consequences

- Breaking: a chain of more than 256 field accesses is refused, where
  a few thousand used to run. A query that reads a value nested deeper than
  256 fails; stored documents are at most 100 deep, and JSON bind variables
  arrive through a parser with its own lower limit, so only a query that
  builds such a value itself is affected.
- The scan still overestimates inside a subquery, where clause keywords do
  not end a chain ([CG-278](../issues/CG-278.md)).
- A release-only test runs the worst accepted shapes (a 255-access chain, a
  256-operator chain of keyword-named operands, a value at the limit wrapped
  32 more times) on a 1 MiB thread. Re-measure with the figures of the text
  limits record if evaluator frames or the worker stack size change.
- The check walks each array or object once more before it is copied. The
  copy that follows visits the same nodes and allocates; the walk does not.
