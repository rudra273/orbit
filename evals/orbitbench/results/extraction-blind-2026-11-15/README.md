# Blind connected-AI extraction trial · 2026-11-15

Seed 20261115; 40 whole conversations sampled without replacement from the 100k-token
corpus (`extract-prepare --sessions 40`), 218 turns. The extractor was a fresh **Claude Sonnet 5.5**
agent that was given only `tasks.json` and `FORMAT.md` (the wire format, with a neutral
example) and told to read nothing else: not the repository, the generator, the oracle or
the gold. It wrote claims by hand and used a script only to check that every quote is
verbatim, every speaker matches its turn and every value sits inside its quote. The gold
manifest stayed outside the folder the extractor read until `responses.json` was copied here
(SHA-256 `61563a04…7b07`) and scored.

**Blindness, as far as it can be checked:** the agent's instructions forbade other files, and
it reported reading only the two given. Its transcript was not audited line by line.

## Results (strict, as `extract-evaluate` scores)

| Metric | Result |
|---|---:|
| Gold claims | 33 |
| Proposed | 35 |
| Accepted / rejected by Orbit | 35 / 0 |
| Strict matches (every field equal to the oracle) | 16 |
| Precision / recall | 0.46 / 0.48 |

Every one of the 35 proposals passed Orbit's verification: quotes found verbatim, speakers
correct, values copied from inside quotes.

## Where the 19 non-matches come from

| Difference from the oracle | Claims | What it means |
|---|---:|---|
| Speech act only | 12 | `assert` vs `decide` for hosting (4) and pinned versions (4), `report` vs `assert` for a deploy command the user ran (2), and `decide` vs `assert` for a stated reason (2). Subject, predicate, object, scope and speaker agree. |
| Value span only | 5 | Rate limits copied with their unit, "750 requests per minute", where the oracle copies "750". Same fact, but the stored literal differs, and the rendered statement repeats the unit ("…is 750 requests per minute requests per minute"). |
| Not in the gold | 2 | "We picked ClickHouse for Heron because it keeps operations simple" also states the database. The oracle annotates only the reason on that turn. Both claims are true. |

No subject, predicate, speaker or polarity was wrong, and no fact was missed. Ignoring the
speech act, 28 of 35 match (precision 0.80, recall 0.85). Ignoring act and the unit as well,
33 of 35 match, recall 1.00; the remaining 2 are the true extras. These relaxed numbers are
computed here for explanation only; the scorer was not changed.

## Recall after extraction (paired with oracle extraction, same sample)

30 questions were eligible, 150 excluded. Both arms answered every Semantic, Update, Temporal,
Exact and Rationale question and abstained on all 12 lures. The difference is **Correction:
0/2** after the AI's extraction against 2/2 after the oracle's. That is the value-span issue:
the corrected rate limit is stored as "1050 requests per minute", which does not equal the
gold value. The belief still names the corrected number, not the stale one (stale answers 0).

## What changed because of this

- The `rate_limit` predicate description now says "the number only, such as 750, without
  its unit" (`crates/orbit-memory/src/catalog.rs`). The trial ran on the old wording, "as the
  number stated", so this fix is **not** measured by it.
- The speech-act disagreement is a convention question for the owner, not fixed: the oracle
  treats "We run X on Y" and pins as `decide`, and the AI reads them as `assert`. In revision
  the act only changes force when two claims conflict (`decide` 3, `assert` 2).

## Limits

Synthetic, templated conversations; one extractor model; one run, with no repeated sampling.
The trial goes through the production queue and `complete_task` verification but not the MCP
transport. It measures extraction against one oracle's conventions, not what a person would
call correct.

Files: `tasks.json` (what the extractor saw), `FORMAT.md`, `responses.json` (its answer),
`manifest.json` (gold, revealed after), `report.json` (evaluator output with both recall arms).
