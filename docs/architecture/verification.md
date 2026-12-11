# Verification

## Test Coverage

| Crate | Scope |
|---|---|
| cognigraph-core | Types, serde, error mapping, shared backend conformance suite |
| cognigraph-query | Parser/validation/planner/executor units plus the file-driven corpus (`tests/corpus/*.cgql`) |
| cognigraph-native | Backend contract, persistence, BM25, CGQL corpus equivalence, mutations, scan-count planner contracts |
| cognigraph-auth | Role/scope matrix, hashing, user/token lifecycle |
| cognigraph-cache | Weight curve, rank decay, similarity, invalidation |
| cognigraph-lua | Sandbox, instruction limits, RBAC-gated write mode |
| cognigraph-embeddings | Provider wiring, endpoints and keys, dimensions, input hints, response and error handling, retries, timeouts, Vertex AI authentication |
| cognigraph-construct | Grounding gates, neurons, directed construction, WebNLG scorer, preparation replay |
| cognigraph-governance / artifacts | Canonicalization, signature verification, CAS tamper cases |
| cognigraph-cli | Import, export, ArangoDB dump import, embedding batches, login, tokens, store commands and request timeouts, end to end against local stores and test servers |
| cognigraph-server | Error mapping, rate limiter, metrics, OpenAPI drift, jobs, promotion/governance lifecycles |

Run `task ci` for both editions, the dependency
boundary, documentation and browser regressions. No repository-wide count is
frozen here. Two construction live-loop cases return early unless explicitly
enabled; three embedding-provider cases (OpenAI, Gemini, Gemini on Vertex AI)
are ignored in ordinary Rust runs.
Neither is executed provider coverage.

Native conformance covers memory, resident/embedded, resident/sidecar and
paged/sidecar stores, plus persistent reopen. The modes share CGQL code and
are not independent language implementations. Feature verification also requires
release-binary HTTP/Lua and restart checks; image qualification uses
`task docker`, which includes both Helm live checks.
