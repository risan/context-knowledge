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
  `store_error`.
- `message` — the human-readable reason.
- `current_version` — the record's current version on a `version_conflict`.

## `ck status --json`

```json
{"server":"http://127.0.0.1:7878","reachable":true,"server_version":"0.1.0","client_version":"0.1.0","device":"laptop","records":{"total":4,"unverified":1,"confirmed":2,"outdated":1,"conflict":0,"archived":0},"collection":{"sessions":{"total":1,"claude":1,"codex":0,"omp":0,"opencode":0},"runs":[{"device":"laptop","received_at":"2026-12-08T10:02:00Z","started_at":"2026-12-08T10:00:00Z","finished_at":"2026-12-08T10:01:00Z","history":false,"result":"ok","harnesses":[{"harness":"claude","installed":true,"sessions":1,"turns":12,"malformed":0,"unknown_format":0,"error":null}],"skipped":{"own_job":0,"excluded":0,"outside_include":0,"before_setup":0,"unresolved_parent":0},"unknown_format_sessions":[],"errors":[],"next_run_at":"2026-12-08T10:15:00Z"}]}}
```

- `server` — the configured server URL.
- `reachable` — always `true`; an unreachable server exits `2` instead.
- `server_version`, `client_version` — the server's and this client's versions.
- `device` — the calling device's name.
- `records` — counts: `total`, `unverified`, `confirmed`, `outdated`, `conflict`,
  `archived`.
- `collection` — the collected sessions and the latest run per device:
  - `sessions` — counts: `total`, `claude`, `codex`, `omp`, `opencode`.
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

## `ck search --json`

```json
{"all_repos":false,"history":false,"query":"deploy policy","repo":"github.com/acme/widgets","repo_note":null,"results":[{"id":"abcdefghjk","version":1,"status":"unverified","scope":"github.com/acme/widgets","kind":"fact","title":"Deploy policy","snippet":"deploys weekly","match":"keyword","valid_from":null,"valid_until":null}]}
```

- `query` — the words joined with one space.
- `all_repos`, `history` — the flags that were sent.
- `repo` — the current repository's identity, or `null` outside a repository.
- `repo_note` — why there is no repository identity (`not a git repository`,
  `no git remote`, and so on), or `null`.
- `results` — up to `--limit` hits (5 by default), best first.

Each result:

- `id` — the record's stable ID.
- `version` — the head version.
- `status` — `unverified`, `confirmed`, `outdated`, `conflict` or `archived`.
- `scope` — `global` or a repository identity.
- `kind`, `title` — the record's kind and title.
- `snippet` — one line of the body, at most 160 characters.
- `match` — `id`, `title`, `alias` or `keyword`.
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
- `updated_by` — the last change: `device` (`null` for a server-side change),
  `action` (`add`, `edit`, `confirm`, `restore`, `link` or `extract`) and
  `restored_from` (the restored version on a restore, else `null`).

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
  `{"harness":"claude","session":"<native id>","parent":null,"cwd":"/work/repo","repo":"github.com/acme/widgets","started_at":"2026-12-08T10:00:00Z","first_turn":0,"turns":[{"author":"user","at":"2026-12-08T10:00:01Z","text":"hi"}]}`
  and answers `{"turn_count":2,"accepted":2}`.
- `GET /api/v1/sessions?pending=true&limit=100` lists `{"sessions":[...]}`
  with each session's `harness`, `session`, `parent`, `device`, `cwd`, `repo`,
  `started_at`, `turn_count`, `extracted_turns` and `updated_at`.
- `POST /api/v1/collect/runs` takes a run report (the `runs` entry shape above
  without `device` and `received_at`) and answers the stored view.

`turn_count` is the session's accepted turn count on the server. The upload
stores only the turns at or past `first_turn` that the server does not already
have, and never rewrites a turn it holds; a resend therefore stores nothing
twice, and the client advances its local position only from `turn_count`.
