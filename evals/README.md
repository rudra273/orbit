# evals

| Crate | What it is |
|---|---|
| `evalkit/` | Shared pieces: a seeded random source that never changes between versions, bootstrap intervals, percentiles |
| `invariants/` | INV-1 to INV-9 on generated corpora (chain, rebuild, provenance, exactness, history, basis, floors, erasure, order independence), spreading and consolidation, and the security suites (secret canaries, poisoning) |
| `orbitbench/` | The generated benchmark: world, conversations, questions with computed answers, and the Phase 0 baselines ([README](orbitbench/README.md)) |
| `embed-bench/` | The embedding-model benchmark on the owner's own history ([README](embed-bench/README.md)) |

The invariant tests run with the database tests (`make test-db`). Still to come: the public benchmarks under protocol (LongMemEval is deferred), and the security suites.

See `docs/validation/15-evaluation.md`.
