# Semantic Neurons public test inputs

This directory contains small deterministic regression fixtures, generic authoring
templates and explicitly attributed public-text examples required by tests.
The [generalization fixture](generalization/README.md) retains its source and
adaptation licence. Synthetic forensics and pharma examples remain public.

Large labelled research packages, provider traces and stored judge verdicts are
kept privately. Those runs cannot be replayed from this checkout alone.

Ordinary tests do not require private research. The explicit allowlist in
`scripts/policies/public-distribution.json` identifies public inputs by digest.
New research output belongs in an explicit private or ignored scratch location.
