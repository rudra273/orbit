# Answer format

Write `responses.json` in this folder:

```json
{
  "extractor": "<your model name>",
  "notes": "<one or two sentences on how you worked>",
  "tasks": [
    { "task_id": "tk_…", "claims": [ <claim>, … ] }
  ]
}
```

Include every task in `tasks.json`, in any order. Use `"claims": []` when nothing in a task is worth keeping.

A claim:

```json
{
  "speaker": "user",
  "act": "decide",
  "subject": { "name": "Example", "type": "project" },
  "predicate": "hosting",
  "object": { "entity": { "name": "SomeCloud", "type": "technology" } },
  "negated": false,
  "scope": {},
  "quotes": [ { "evidence_id": "ev_…", "text": "exact words copied from that turn" } ],
  "referenced": []
}
```

- `speaker`: `user`, `assistant` or `tool`. It must be the author of the turn the quotes come from.
- `act`: `assert`, `prefer`, `decide`, `plan`, `correct`, `reject`, `ratify`, `report` or `propose`.
- `subject.type` / entity `type`: lower case, such as `project`, `technology`, `person`, `service`. Use `{"name": "", "type": "self"}` for the user themselves.
- `object`: either `{"entity": {"name": …, "type": …}}` or `{"value": "…"}`. A value must appear character for character inside one of the quotes.
- `scope`: string pairs such as `{"environment": "production"}`; empty when the claim applies everywhere.
- `quotes`: the speaker's own words, copied exactly from the named turn (`evidence_id`), and short — the sentence that says it.
- `referenced`: for a `ratify` (the user agreeing to a suggestion), the suggestion's exact words from the other speaker's turn.

Each task's `instructions` and `predicates` list apply too.
