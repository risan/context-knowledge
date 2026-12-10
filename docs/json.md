# The `ck --json` shapes

Every command with `--json` prints one compact JSON object on one line to
stdout and nothing else. Timestamps are RFC 3339 UTC strings. `null` is printed
for a field that is unset, never omitted. Later versions of `ck` only add
fields; no field is removed or renamed.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | results printed or action done |
| `1` | no results, or an unknown or malformed record ID or version |
| `2` | any error, including an unreachable server or a refused request |

On an error the message is one line on stderr: `ck: <message>`. Errors from or
about the server end with ` (server <url>)`.

## Error body

A refused HTTP request answers with:

```json
{"error":"version_conflict","message":"version conflict: abcdefghjk is now at version 2","current_version":2}
```

- `error` — a stable code: `invalid`, `unauthorized`, `owner_password_required`,
  `owner_password_invalid`, `owner_password_not_set`, `not_found`,
  `version_conflict`, `owner_throttled`, `store_busy`, `lease_lost`,
  `store_error`, `preparing`. A `preparing` answer (`503`) changed nothing;
  send the same request again.
- `message` — the human-readable reason.
- `current_version` — the record's current version on a `version_conflict`.

## `ck status --json`

```json
{"server":"http://127.0.0.1:7878","reachable":true,"server_version":"0.1.0","client_version":"0.1.0","device":"laptop","records":{"total":4,"unverified":1,"confirmed":2,"outdated":1,"conflict":0,"archived":0},"collection":{"sessions":{"total":1,"claude":1,"codex":0,"omp":0,"opencode":0,"agy":0},"runs":[{"device":"laptop","received_at":"2026-12-08T10:02:00Z","started_at":"2026-12-08T10:00:00Z","finished_at":"2026-12-08T10:01:00Z","history":false,"result":"ok","harnesses":[{"harness":"claude","installed":true,"sessions":1,"turns":12,"malformed":0,"unknown_format":0,"error":null}],"skipped":{"own_job":0,"excluded":0,"outside_include":0,"before_setup":0,"unresolved_parent":0},"unknown_format_sessions":[],"errors":[],"next_run_at":"2026-12-08T10:15:00Z"}]},"jobs":{"counts":{"pending":2,"running":1,"failed":0,"done":3},"waiting_sessions":0,"findings":{"accepted":7,"rejected":1,"invalid":0},"failure_events":0,"tokens":{"input_tokens":52000,"cached_input_tokens":31000,"output_tokens":6400},"paused_providers":[],"waiting_for_earlier":0,"skipped_subagent_jobs":0,"pending":[],"running":[],"failed":[]}}
```

- `server` — the configured server URL.
- `reachable` — always `true`; an unreachable server exits `2` instead.
- `server_version`, `client_version` — the server's and this client's versions.
- `device` — the calling device's name.
- `records` — counts: `total`, `unverified`, `confirmed`, `outdated`, `conflict`,
  `archived`.
- `collection` — the collected sessions and the latest run per device:
  - `sessions` — counts: `total`, `claude`, `codex`, `omp`, `opencode`, `agy`.
  - `runs` — one entry per device that ran `ck collect`, ordered by device.
    - `device` — the device that ran it; `received_at` — when the server stored it.
    - `started_at`, `finished_at` — the run's window; `history` — whether the run
      used `--history`.
    - `result` — `ok`, `partial` or `failed`.
    - `harnesses` — one entry per harness: `harness`, `installed`, `sessions`,
      `turns`, `malformed`, `unknown_format` and `error` (or `null`).
    - `skipped` — the skipped session counts: `own_job`, `excluded`,
      `outside_include`, `before_setup`, `unresolved_parent`.
    - `unknown_format_sessions` — up to 20 samples, each `harness`, `session`
      and `version`.
    - `errors` — up to 10 messages.
    - `next_run_at` — the next scheduled run, or `null` when setup never ran.
  - `local_run` — the last run on this machine that the server has not
    confirmed, or `null`. It has the run report's keys plus `delivery_error`
    (why the report could not be posted, or `null`). A run's `result` is
    `failed` when it stopped early, for example with the server unreachable.
- `jobs` — the job queue: `counts` (`pending`, `running`, `failed`, `done`),
  `waiting_sessions` (sessions with unextracted turns and no open job; while
  `[jobs] subagents` is off, sub-agent sessions are left out),
  `findings` (`accepted`, `rejected`, `invalid`) summed over done jobs, and
  `failure_events` (every job failure since the store was created; unlike a
  job's `failures`, it never resets), and `tokens` (`input_tokens`,
  `cached_input_tokens`, `output_tokens`: the token counts providers reported
  for extraction answers, summed over done and unfinished extraction jobs;
  steps lost with a worker and CLI providers add nothing), and
  `paused_providers`: one entry per provider that answered out of credit
  (HTTP 402), with `provider`, `reason` (`out_of_credit`), `since` and
  `next_try_at` (no step is routed to it before then; the entry goes once a
  step claimed after that time gets an answer), and `waiting_for_earlier`
  (extraction jobs whose turns are extracted, waiting at step `finalize` or
  `judge` for an earlier session's job to finish before they decide and apply),
  and `skipped_subagent_jobs` (pending jobs of sub-agent sessions that no
  worker takes while `[jobs] subagents` is off; `0` while it is on). Skipped
  jobs are not in `counts.pending` or the `pending` array; a sub-agent job that
  had already started counts as usual. The `pending`, `running` and `failed`
  arrays hold `JobView` objects, described under `Job API`.
- `embedding` — the embedding engine: `model` (the installed model's id, or the
  configured name before it loads), `state` (`disabled`, `missing`, `loading`,
  `indexing`, `ready` or `failed`), `error` (the failure, or `null`), `dims`
  (or `null` before an embedder is installed), `indexed` (records in the vector
  index) and `pending` (records waiting to be embedded).
- `usage` — the retrieval signals: `most_used`, `unused` and
  `zero_result_queries`.
  - `most_used` — records returned by searches, gets and related lookups, most
    used first. Each has `id`, `title`, `status`, `scope`, `search_hits`,
    `gets`, `related_hits`, `last_used_at` and `created_at`.
  - `unused` — current records, never used before used ones; `last_used_at` is
    `null` for a record that was never returned.
  - `zero_result_queries` — the newest searches that returned nothing: `query`,
    `repo`, `all_repos`, `history`, `device` and `at`.
- `process` — the server process's memory: `rss_bytes` resident and
  `peak_rss_bytes` since it started, or `null` when `/proc` is unavailable.
- `schedules` — the server's schedules, one entry per name (`consolidation`
  and `export`): `name`, `every` (or `null`), `state` (`on`, `off` or
  `not_configured`), `last_run` (the run job id or `null`), `last_started_at`,
  `last_finished_at`, `last_result` (`ok`, `failed`, `running` or `null`),
  `last_message` and `next_at`.
- `consolidation` — the last consolidation run: `last_run` (a `RunSummary` or
  `null`), `changes` (up to 50 `ChangeView` entries), `more_changes` (whether
  more exist), `gaps` (up to 20 `GapView` entries) and `waiting_checks` (up to
  20 `CheckView` entries waiting for a worker with their repository).

## `ck search --json`

```json
{"all_repos":false,"history":false,"query":"deploy policy","repo":"github.com/acme/widgets","repo_note":null,"results":[{"id":"abcdefghjk","version":1,"status":"unverified","scope":"github.com/acme/widgets","kind":"fact","title":"Deploy policy","snippet":"deploys weekly","match":"keyword","valid_from":null,"valid_until":null}]}
```

- `query` — the words joined with one space.
- `all_repos`, `history` — the flags that were sent.
- `repo` — the current repository's identity, or `null` outside a repository.
- `repo_note` — why there is no repository identity (`not a git repository`,
  `no git remote`, and so on), or `null`.
- `fallback` — `true` when the answer came from keywords only, because the
  embedding engine is off, missing, loading, indexing or failed.
- `fallback_reason` — why the answer fell back, or `null` for a hybrid answer.
  A server that predates hybrid search answers `true` and
  `"the server predates hybrid search"`.
- `results` — up to `--limit` hits (5 by default), best first.

Each result:

- `id` — the record's stable ID.
- `version` — the head version.
- `status` — `unverified`, `confirmed`, `outdated`, `conflict` or `archived`.
- `scope` — `global` or a repository identity.
- `kind`, `title` — the record's kind and title.
- `snippet` — one line of the body, at most 160 characters.
- `match` — `id`, `title`, `alias`, `keyword` or `semantic`. `semantic` marks a
  hit only the vector side found, and is sent only to clients that ask with
  `semantic=true`; other clients get `keyword`.
- `valid_from`, `valid_until` — the validity window, or `null`.

## `ck get --json`

```json
{"id":"abcdefghjk","version":2,"current_version":2,"kind":"fact","title":"Deploy policy","body":"deploys weekly","aliases":["deploy"],"scope":"global","status":"confirmed","valid_from":"2026-12-01T00:00:00Z","valid_until":"2026-12-20T00:00:00Z","sources":[{"type":"owner","note":"checked","added_at":"2026-12-02T10:00:00Z"}],"links":[{"type":"consumes","target":"0123456789","title":"Other","status":"confirmed"}],"conflict_with":[],"created_at":"2026-12-01T08:00:00Z","updated_at":"2026-12-02T10:00:00Z","updated_by":{"device":"laptop","action":"edit","restored_from":null}}
```

- `id`, `version` — the record and the version shown (`--version <n>` shows an
  older one).
- `current_version` — the head version; it is larger than `version` when an
  older one is shown.
- `kind`, `title`, `body`, `aliases`, `scope` — the record's content.
- `status` — the record's status.
- `valid_from`, `valid_until` — the validity window, or `null`.
- `sources` — the evidence, oldest first (see below).
- `links` — the version's outgoing links: `type`, `target` (the linked ID),
  `title` and `status` of the target as it is now.
- `conflict_with` — for a `conflict` record, every side linked by
  `conflicts_with` at its current version; `[]` otherwise. Each side has `id`,
  `version`, `title`, `body`, `status`, `scope`, `valid_from`, `valid_until`
  and `sources`.
- `created_at`, `updated_at` — the record's first and last change.
- `updated_by` — the last change: `device` (`null` for a server-side change,
  `@web` for a change the owner made in the web view), `action` (`add`, `edit`,
  `confirm`, `restore`, `link`, `extract` or `correct`) and `restored_from` (the
  restored version on a restore, else `null`). A `correct` change is a
  correction job's new version, always with device `null`.

### Source objects

```json
{"type":"session","harness":"claude","session":"ses_1","quotes":[{"author":"user","at":"2026-12-01T09:00:00Z","text":"we deploy weekly"}],"added_at":"2026-12-03T10:00:00Z"}
{"type":"owner","note":"checked","added_at":"2026-12-02T10:00:00Z"}
{"type":"client","device":"laptop","added_at":"2026-12-01T10:00:00Z"}
{"type":"repo_check","repo":"github.com/acme/widgets","commit":"abc1234","paths":["src/a.rs"],"result":"pass","added_at":"2026-12-04T10:00:00Z"}
```

- `type` — `session`, `owner`, `client` or `repo_check`.
- `session`: `harness`, `session`, `quotes`; each quote has `author` (`user`,
  `assistant` or `tool`), `at` (or `null` for an unknown time) and `text`.
- `owner`: an optional `note`.
- `client`: the `device` name that wrote the record.
- `repo_check`: the `repo` identity, the `commit` checked, the `paths` and the
  `result`.
- `added_at` — when the source was added.

## `ck related --json`

```json
{"id":"abcdefghjk","related":[{"direction":"out","type":"consumes","id":"0123456789","title":"Other","status":"unverified","scope":"global","valid_from":null,"valid_until":null}]}
```

- `id` — the record asked about.
- `related` — its links in both directions: `direction` is `out` or `in`,
  `type` is the link type, and `id`, `title`, `status`, `scope`, `valid_from`
  and `valid_until` describe the linked record. Outgoing links come first, then
  incoming, each ordered by `type` then `id`.

## Writes

The HTTP API's write routes answer with `{"changed":true,"record":{...}}` where
`record` is the `ck get --json` shape and `changed` is `false` for a request
that changed nothing. `ck add`, `ck link`, `ck confirm` and `ck restore` print
the text form instead; use `ck get --json` to read the record back.

## Session upload API (HTTP only)

The collector uploads sessions over three routes; they have no CLI form and
sit behind the same device-token check as every other route.

- `POST /api/v1/sessions` takes a `SessionUpload`:
  `{"harness":"claude","session":"<native id>","parent":null,"cwd":"/work/repo","repo":"github.com/acme/widgets","started_at":"2026-12-08T10:00:00Z","first_turn":0,"turns":[{"author":"user","at":"2026-12-08T10:00:01Z","text":"hi"}],"touched_repos":["github.com/acme/widgets","github.com/acme/billing"]}`
  and answers `{"turn_count":2,"accepted":2}`. `touched_repos` is optional: a
  list of at most 20 repository identities the session's tool calls touched. Each
  entry is canonicalised like `repo` and the server keeps the union of every
  accepted list in first-accepted order.
- `GET /api/v1/sessions?pending=true&limit=100` lists `{"sessions":[...]}`
  with each session's `harness`, `session`, `parent`, `device`, `cwd`, `repo`,
  `started_at`, `turn_count`, `extracted_turns` and `updated_at`.
- `POST /api/v1/collect/runs` takes a run report (the `runs` entry shape above
  without `device` and `received_at`) and answers the stored view.

`turn_count` is the session's accepted turn count on the server. The upload
stores only the turns at or past `first_turn` that the server does not already
have, and never rewrites a turn it holds; a resend therefore stores nothing
twice, and the client advances its local position only from `turn_count`.

## Job API (HTTP, workers only)

A worker claims one step, calls its provider and posts the text back. The
routes have no CLI form and sit behind the same device-token check as every
other route.

- `POST /api/v1/jobs/claim` takes `{"providers":[{"name":"deepseek","max_input_chars":150000}]}`
  (1 to 16 offers) and answers `{"step":{...}}`, or `{"step":null}` when no
  job is claimable. The step has `job`, `lease`, `job_type`, `step`
  (`extract`, `judge` or `correct`), `provider`, `timeout_secs`, `system` and
  `prompt`. A job's `step` in a `JobView` can also be `finalize`: its turns are
  extracted and it decides and applies its findings, without a model call, once
  no earlier session's job is in progress.
- `POST /api/v1/jobs/{id}/result` takes `{"lease":"<lease>","output":"<model text>"}`
  and answers a `StepOutcome`. An output above 1 MiB fails the job, not the
  request.
- `POST /api/v1/jobs/{id}/fail` takes `{"lease":"<lease>","error":"<message>"}`
  and answers a `StepOutcome`.
- `POST /api/v1/jobs/release` frees every step this device left `running` and
  answers `{"released":<count>}`. `ck worker` calls it at start, so a worker
  stopped mid-step (a restart, a crash, a closed terminal) resumes that step at
  once instead of waiting out its lease of twice the step timeout.
- Both bodies may also carry, each optional and left out when unknown:
  `usage` (`{"input_tokens":1200,"cached_input_tokens":800,"output_tokens":300}`,
  what the provider reported for this step; counted once per report on
  extraction jobs), `answered` (`true` when the provider returned a 2xx response
  whose body was read in full, even when its model output is then rejected;
  `false` for any other status, a timeout, or a connection or read error) and,
  on a failure only, `kind`:
  `out_of_credit` (HTTP 402) or `truncated` (the answer hit the output limit).
  An unknown `kind` is treated as an ordinary failure.
- A failure with `kind` `out_of_credit` returns the job to `pending` without
  counting a failure and pauses that provider for every worker (5, 10, 20, 40,
  then 60 minutes); the `StepOutcome` message names the next try. A failure with
  `kind` `truncated` on a multi-turn extract part returns the job to `pending`
  at `extract` with the cursor unchanged, to redo those turns as smaller parts;
  otherwise it is an ordinary failure.
- `POST /api/v1/jobs/{id}/retry` re-queues a `failed` job and answers a
  `JobView`.
- A result or failure with a lease the job no longer holds answers `409` with
  error `lease_lost`.
- A store error while applying a result answers `500` with error `store_error`
  and fails the job: `failures` rises and `retry_at` follows the
  1/4/16/64/256-minute backoff, or stays `null` for a consolidation run. A lost
  lease still records nothing.

A `StepOutcome` is `{"job":12,"state":"done","step":"extract","message":"done: 2 findings (...)"}`;
`state` is `pending`, `running`, `done` or `failed`; `step` can also be
`finalize`.

A `JobView` is:

```json
{"id":12,"job_type":"extraction","state":"pending","step":"extract","harness":"claude","session":"ses_1","record":null,"from_turn":0,"to_turn":8,"attempts":1,"failures":0,"last_error":null,"retry_at":null,"worker":"@server","provider":"deepseek","route":"deepseek","created_at":"2026-12-08T10:02:00Z","updated_at":"2026-12-08T10:02:00Z","finished_at":null}
```

- `id`, `job_type`, `state`, `step` — the job and its next step.
- `harness`, `session`, `from_turn`, `to_turn` — the session range it
  extracts, or `null` for a job without a session.
- `record` — the record a `correction` job corrects, or `null`; `ck status`
  prints `record <id>` in place of the harness and session for such a job.
- `attempts`, `failures` — claims so far and consecutive failed steps.
- `last_error` — the last failure's message, or `null`.
- `retry_at` — when an automatic retry runs, or `null`.
- `worker`, `provider` — who ran the last step and through which provider.
- `route` — the provider name configured for this job type, or `null`; the
  `judge` step of an extraction job shows `[jobs] judge` when it is set.
- `created_at`, `updated_at`, `finished_at` — the job's first, last and
  finishing times.

## Flag API (HTTP only)

`ck flag` has one HTTP route for an agent that wants a correction without the
web view. It sits behind the same device-token check as every other route.

- `POST /api/v1/records/{id}/flag` takes a `FlagRequest`:
  `{"base_version":2,"note":"the port is 8080, not 8000"}` and answers
  `201 {"job":{...}}` with the queued correction `JobView`.
- `base_version` is the version the agent read; a stale one answers `409` with
  `version_conflict`. An unknown record answers `404`; a missing or empty note
  answers `400`.
- The job marks the whole record, title and every body line. Its corrected
  version is always `unverified` and gains a `client` source for the calling
  device.

## Consolidation

`ck status --json` and `ck consolidate report --json` share these shapes.

A run summary (`RunSummary`) has `run` (the job id), `trigger` (`schedule` or
`manual`), `state` (`pending`, `running`, `done` or `failed`), `created_at`,
`applied_at`, `finished_at`, `changes`, `reverted`, `gaps`, `checks`,
`conflicts` and `last_error`.

A report (`RunReportView`) has `summary`, `inputs` (`jobs`, `sessions`,
`records`, `jobs_left`, `queries`, `queries_left`), `sweeps_unfinished` (the
deterministic sweeps a run's budget left for the next run: `expire`, `settle`,
`unused`, `superseded`), `changes`, `gaps`, `checks`, `conflicts`, `notes` and
`invalid` (the number of dropped model entries).

A change (`ChangeView`) has `seq`, `record`, `title`, `from_version` (`null`
for a created record), `to_version`, `operations`, `created_at` and `reverted`
(`null`, or `at`, `by` and `version`). An operation has `op` (`expire`,
`settle`, `superseded_by`, `merge`, `merged_into`, `contradiction`, `durable`,
`trivial`, `alias`, `unused`, `superseded` or `repo_check`), `reason` and
`evidence`.

A gap (`GapView`) has `query`, `repo`, `all_repos`, `count` (how often it was
asked) and `last_at`.

A check (`CheckView`) has `job`, `record`, `repo`, `state`, `step` (`gather` or
`verify`), `outcome` (`supported`, `contradicted`, `unknown`, `stale`,
`cancelled` or `null`), `commit`, `reason` and `last_error`.

### API

- `POST /api/v1/consolidation/runs` queues or retries a run. It answers `201`
  with `outcome: "queued"`, or `200` with `outcome: "retried"` or `"open"`, and
  a `run` summary.
- `GET /api/v1/consolidation/runs` lists the newest 50 runs as `runs`.
- `GET /api/v1/consolidation/runs/{id}` returns the report, or `404`.
- `POST /api/v1/consolidation/runs/{id}/revert` takes `owner_password` and an
  optional `change` (a change `seq`) and returns `reverted` (`seq`, `record`,
  `version`) and `refused` (`seq`, `record`, `reason`).

### Jobs

The job API's claim request takes `providers` and `repos` (repo identities a
client can read); at least one of them must be non-empty. A repo check job has
the steps `gather` (claimed with provider `@repo`, an empty `system` and a
`prompt` that is the check spec) and `verify`. A consolidation job has the
steps `review`, `expand` and `answer`. Record actions include `consolidate`,
`check` and `revert`; a repo check source's `result` is `supported` or
`contradicted`.
