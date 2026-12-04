# CogniGraph documentation

Documentation for people who build on, run or change CogniGraph. Native is the
only runtime storage backend in both editions.

| Area | Read it for |
|---|---|
| [Reference](reference/README.md) | CGQL, the HTTP contract, AQL migration and the ArangoDB dump importer |
| [Architecture](architecture/README.md) | Components, storage, cache, Lua and governance boundaries |
| [Operations](operations/README.md) | Running, configuration, authentication, jobs, governance and recovery |
| [DataOps](dataops/README.md) | Preparing, ingesting, querying and reviewing data |
| [Examples](examples/README.md) | HTTP, Lua and request templates |
| [Benchmarks](research/README.md) | Published measurements with their unit, source and limitation |
| [Verification harnesses](verification/README.md) | Acceptance harnesses that run against real local binaries |
| [Changelog](../CHANGELOG.md) | What changed in each released version |

Commands in these guides run from the repository root unless stated otherwise.

## Maintenance

Put each contract or measurement in one owning guide and link to it. Keep
dated claims and sealed fixture bytes as they are. Validate navigation with:

```sh
python3 scripts/check-docs.py
```
