# Connected-AI extraction pilot · 2026-11-13

Seed 42; eight whole conversations sampled without replacement from the 100k-token corpus.
Six contained a gold claim; two were filler. The extractor was the Codex assistant in this
working session. Its exact model ID was not independently captured.

This is **non-blind**: the assistant had already read the generator templates and oracle
implementation. It read `tasks.json` and wrote `responses.json` before inspecting this
trial's gold manifest. It did not call the oracle to generate responses. A first JSON
submission used `kind` instead of the wire field `type`; it failed deserialization before
admission. That formatting error was corrected before the recorded run.

| Metric | Result |
|---|---:|
| Gold claims | 6 |
| Proposed | 6 |
| Accepted / rejected | 6 / 0 |
| Strict oracle matches | 5 |
| Proposal precision / recall | 0.8333 / 0.8333 |
| Accepted precision / recall | 0.8333 / 0.8333 |

The one mismatch is the speech act for “We run Quokka on AWS ECS.” The pilot used `assert`;
the oracle uses `decide`. Subject, predicate, object, scope, speaker and evidence attribution
agree on all six claims. Both filler tasks received empty submissions. This exposes a
limitation of strict oracle agreement: a reasonable extraction can differ from the oracle's
speech-act convention. The scorer was not relaxed to improve the reported result.

The trial exercises the production queue and `complete_task` verification used by MCP,
through the benchmark CLI. It does **not** test the MCP transport or an independently
connected client. No model provider calls or embedding charges were incurred. This sample
is too small and too templated to establish general extraction quality or close Phase 1.

Files are synthetic evaluation evidence, not personal history:

- `tasks.json`: exactly what was exported for extraction.
- `responses.json`: AI-written proposals, including empty tasks.
- `manifest.json`: private gold, revealed only after responses were fixed.
- `report.json`: original evaluator output (before the `complete` checkpoint flag was added).

Task and evidence IDs belong to the original disposable database; they cannot be replayed
against a newly generated database. Use `extract-prepare` for a fresh trial, then extract
from its new tasks. Evaluation consumes tasks once. Keep the database isolated from other
extraction clients until submission.
