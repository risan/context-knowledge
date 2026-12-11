# Context Knowledge

Context Knowledge is one central store of records that agents save, find, read
and follow, plus the owner's edits and confirmations. One binary, `ck`, is both
the server (`ck serve`) and the client for every other command.

It also collects the sessions of Claude Code, Codex CLI, OMP, OpenCode and
Antigravity CLI (`agy`), so the conversations behind the records are on the
server too.

Coding agents new to this repo: start with [docs/handoff.md](docs/handoff.md)
(design decisions, invariants, live setup, open items).

## Build

Rust stable 1.100 or newer:

```sh
cargo build --release
./target/release/ck --version
```

The first build downloads ONNX Runtime 1.31 once from cdn.pyke.io (a
112 MB static archive) through `ort-sys`, then links it into `ck`. An offline
build sets `ORT_LIB_LOCATION` to a directory holding `libonnxruntime.a` and
`CARGO_NET_OFFLINE=true`. `ck` needs `libstdc++.so.6` (any host that runs the
current glibc build has it). On x86_64 the embedding model needs AVX2
(`grep -c avx2 /proc/cpuinfo`); without it the server refuses the model and
search stays keyword-only with the reason in `ck status`.

## Run the server

The server has no default address: it refuses to start without one and refuses
to listen on all interfaces. Write `~/.config/ck/server.toml` (or pass
`--config <path>`):

```toml
listen = ["100.64.0.10:7878"]   # a Tailscale or LAN address, never 0.0.0.0
db = "/home/you/.local/share/ck/ck.db"
```

`--listen <ip:port>` (repeatable) and `--db <path>` override the file. Then:

```sh
ck serve
```

It prints `listening on http://<address>` for each listener and stops on
Ctrl-C or SIGTERM.

Traffic and tokens cross the network as plain HTTP, so bind the server to a
Tailscale address (or a trusted LAN). There is no TLS yet.

## Web view

`ck serve` also answers a small server-rendered web view on the same address.
Open `http://<listen address>/` in a browser and log in with the owner's
password (`ck owner set-password` on the server host, if it is not set yet).
The view lets the owner browse and search records (the same ranking as
`ck search`), read a record's sources and links in both directions, compare any
two versions, edit, confirm and restore, and mark lines as inaccurate.

The Docs section reads the knowledge as documentation instead of one record
per page. `/docs` lists `Global` first, then each repository under its owner,
each with its record count. A scope page shows its records on one page, grouped
into topics that the server derives from the records' search vectors (no
provider call; a scope under 30 records has no headings, and with embeddings
turned off the groups are the record kinds). Every record is one line that opens
in place to its body, rendered as basic Markdown; raw HTML in a body is shown as
text. By default confirmed, unverified and conflict records show; `?with=outdated`
adds outdated ones and `?with=archived` adds archived too. Editing, confirming
and marking lines stay on the record page, which each docs entry links to.

A search that ran on keywords only shows one notice with the server's reason.
While the embedding index is being built it also shows the indexed and pending
counts that `ck status` prints; when the model answered the search there is no
notice.

A session lasts 12 hours; "Log out" ends it. `ck owner set-password` ends every
open session. The server speaks plain HTTP, so use a Tailscale address as the
README above already asks. Every page carries `Cache-Control: no-store` and the
session cookie is `HttpOnly` and `SameSite=Strict`. The pages use no JavaScript
and no separate frontend build; a small inline stylesheet is all the CSS.

To use it over Tailscale, open the Tailscale address `ck serve` printed.

### Line corrections

On a record page, tick one or more body lines (and optionally the title), add a
note saying what is wrong, and submit "Mark inaccurate". A correction job is
queued and a worker (`ck serve`'s built-in worker or `ck worker`) rewrites only
the marked parts from the note and the record's sources. The corrected version
is `unverified`, unless the note itself states the new content (for example
"the port is 8080, not 8000"), in which case it is `confirmed` with an owner
source. The previous version stays one restore away, and the record page shows
the job and a link to the difference.

An agent queues the same correction for a whole record; the result is always
`unverified` and records the agent's device as a client source:

```sh
ck flag <id> --note "the port is 8080, not 8000"
```

Corrections can be routed to one provider like extraction:

```toml
[jobs]
correction = "deepseek"
```

## Embeddings and hybrid search

`ck search` combines keyword results with a small local multilingual embedding
model. The model is `multilingual-e5-small` (MIT), an int8 ONNX export run by
ONNX Runtime linked into `ck`; its vectors live in the same SQLite database.

Install it once on the server host with one HTTPS download of about 135 MB
(`tokenizer.json` and `onnx/model_quantized.onnx`, pinned by size and sha256):

```sh
ck model install
```

`--from <dir>` copies an offline copy instead; `<dir>` has the repository's own
layout (`tokenizer.json` and `onnx/model_quantized.onnx`), so a `git clone` or a
`huggingface-cli download` of `Xenova/multilingual-e5-small` works. Nothing is
downloaded in tests or in `ck serve`. The server must be restarted after the install to load
the model; until then, and whenever the model is missing, loading, indexing or
has failed, search answers from keywords only and `--json` says so:

```json
{"fallback": true, "fallback_reason": "embedding model ... is not installed; run ck model install on the server host"}
```

The shape is documented in [docs/json.md](docs/json.md). The server's
`~/.config/ck/server.toml` holds the setting:

```toml
[embedding]
model = "multilingual-e5-small"   # default; "none" turns embeddings off; "test-hash" is for tests
# dir = "/srv/ck/models/multilingual-e5-small"   # default: <data dir>/ck/models/<model>
# concepts = [["ship", "deploy"]]   # test-hash only: words that share one vector key
```

New and edited records are embedded in the background in small batches; writes
never wait for the model. After a model change, the server re-embeds every
record in the background while keyword search keeps answering. The search also
returns the extraction merge step's candidate matches: a finding worded
differently from an existing record is offered to the judge as a candidate. A
step that decides and applies findings waits while an earlier session's job runs
and while the vector index is behind: the engine is loading or indexing (for at
most 30 minutes, so a build that never finishes cannot stall the queue), a batch
is being applied, or records changed in the last two minutes are still queued
and the embedder runs. It never waits when the model is off, missing or failed,
and keyword search keeps answering throughout. The first indexing of a large store takes about
75 ms per record with two threads (50 000 records about an hour); keyword
search keeps answering meanwhile.

`ck status` shows the embedding state and its counts:

```
embedding: multilingual-e5-small@761b726/384 ready; 1200 indexed, 0 pending
```

`ck status` also shows the record usage signals: the most used records, records
never returned, and recent searches that returned nothing. Each record returned
by `ck search`, `ck get` and `ck related` is counted; internal reads (for
example by `ck edit` or `ck link`) are not. Counts are flushed in the
background and at shutdown, and are reset by `ck import --replace`.

## Evaluation and benchmarks

`ck eval` runs the versioned fixture and questions v2 (compiled in from
`eval/questions-v2.toml`), in keyword-only and hybrid mode, and prints hit@1 and
hit@5 per question type. `--questions v1` reruns the frozen v1 set so earlier
results stay reproducible. It exits `1` when the quality gate fails:

```sh
ck eval
ck eval --questions v1
```

Every v2 question is marked `split = "tune"` (it may have informed tuning) or
`split = "hold"` (newly written and never used in a real-model run or tuning),
records its `origin` (`v1` for verbatim v1 text, `new` for a v2 question) and,
for a paraphrase, its `lang`. A paraphrase may not reuse a meaningful word of
its record's title or aliases: the word rule lowercases Unicode, splits on every
non-letter/digit, keeps accents, and ignores frozen stop-word lists for English,
Indonesian, Spanish and German (the rule applies to v2 only). A v2 report adds
`paraphrased tune`, `paraphrased hold` and `cross-language` rows after `all`.

The v2 set was frozen before its first real-model run; after that a question
changes only to correct a factual error, recorded with its remeasurement. The v1
files stay unchanged.

`ck bench` reproduces the speed and memory measurement. On the server host,
`prepare` builds a separate 50 000-record database (plus a 400-turn session)
and a server config with no providers:

```sh
ck bench prepare --dir /srv/ck-bench --listen 100.64.0.10:7979
ck serve --config /srv/ck-bench/server.toml
```

On a client with the printed device token:

```sh
CK_SERVER=http://100.64.0.10:7979 CK_TOKEN=ck_... ck bench run
```

`bench run` waits up to three hours until embedding is ready, runs a canned
extraction worker through the job API (`--findings`, default 10 new findings of
about 1 000 characters per extract step; `--findings 0` is a baseline), times
200 sequential `ck search` processes in each question's repository scope, and
reads the server's peak resident memory from `ck status`. It reports p50, p95,
max and memory, and exits `0` only when the target (p95 under 100 ms, peak
resident under 300 MB) is met and every R8 condition holds, including findings
embedded while the searches ran. A small or `test-hash` store only measures; it
never certifies.

## Devices

Every client request needs a token for the device it runs on. Tokens are shown
once, and only a hash is stored. These commands open the server's database
directly, so run them on the server host (or wherever the database file is):

```sh
ck device add laptop     # prints the token; gives it to that device
ck device revoke laptop  # the next request with that token is refused
```

## The owner password

`ck confirm` and `ck restore` are owner actions. They need one owner password,
typed at a terminal after the command has read the record; it is never read from
a flag, an environment variable or a file. Set or replace it on the server host:

```sh
ck owner set-password
```

It prompts twice and stores a salted Argon2id hash. The same password is the
web view's login. With no terminal, both owner actions exit `2` and change
nothing, so an agent holding a device token cannot supply the password. Answer
only prompts you started.

## Client configuration

Put the server and the device's token in `~/.config/ck/config.toml` (or the path
in `CK_CONFIG`):

```toml
server = "http://100.64.0.10:7878"
token = "ck_..."
```

`CK_SERVER` and `CK_TOKEN` override the file. The token is a per-device secret:
keep the file readable only by its owner.

## Commands

Search and read:

```sh
ck search deploy policy          # up to 5 hits; best first
ck search deploy --json          # documented shape, see docs/json.md
ck get <id>                      # the full record, sources, links, window
ck get <id> --version 2          # an earlier version
ck related <id>                  # links in both directions
ck status                        # server, version, counts, device, embedding, usage, memory,
                                 # schedules, and the last consolidation run
ck consolidate                   # queue a consolidation run now (or retry the failed one)
ck consolidate report            # the latest run, with reasons and evidence
ck consolidate report 12 --json  # one run, documented shape
ck consolidate revert 12         # revert a whole run; asks for the owner password
ck consolidate revert 12 --change 3   # revert one change
```

Write:

```sh
ck add --kind fact --title "Deploy policy" --body "Deploys on Fridays"
ck add --kind fact --title T --body - < body.md
ck edit <id>                     # opens the record in $EDITOR as Markdown
ck confirm <id> --note checked   # asks for the owner password
ck restore <id> 1                # asks for the owner password
ck link <id> consumes <target-id>
```

`ck add` scopes the record to the current repository (its normalized git
remote) when there is one, else to `global` and says why on stderr; `--global`
forces global. `ck search` prefers records of the current repository and shows
other repositories' records only with `--all-repos`; `--history` includes
archived records. `ck edit` saves a new version; a change prepared against an
older version is rejected as a version conflict and the edited file is kept.

`--valid-from` and `--valid-until` take RFC 3339 or `YYYY-MM-DD`.

### Re-filing records under their repository

A finding is filed `global` when it is not about one repository, but also when
the repository it is about was not known at extraction (a session started in
`~/code`, or one whose repositories arrived later). On the server host:

```sh
ck rescope           # lists the global records that name their repository
ck rescope --apply   # files them there, one new version each
```

A record moves only when its title or an alias names exactly one repository its
sessions touched (the full identity, or the repository's own lowercase name as a
whole word, not part of a path, a longer name or a SQL schema such as
`widgets.sp_x`), and its body names none of the other ones. A record that names
several repositories stays `global`, where every repository's search finds it.
Status, sources and links are kept; each move is a version by `@rescope`, so
`ck restore` undoes one. A record that changed since the listing is skipped.

## Export and import

Like the device commands, these open the server's database directly, so run them
on the server host (or wherever the database file is); neither reads the client
config, `CK_SERVER` or `CK_TOKEN`, and neither asks for the owner password:

```sh
ck export ~/ck-export             # one Markdown file per record, grouped by scope
ck export ~/ck-export --push      # commit and push the export repository
ck import ~/ck-export             # into an empty store
ck import ~/ck-export --replace   # replace every record in a non-empty store
```

The export is a directory of readable front matter plus a Markdown body: current
versions under `records/`, earlier versions under `history/`, archived records
included and marked. Its format and layout are in [docs/export.md](docs/export.md).
Exporting an unchanged store writes nothing, so a Git diff shows only real
changes.

With `--push`, `<dir>` must already be a clone of the export repository; ck
stages only its own files, commits them with a summary of what changed, and
pushes to that repository's `origin`. If there is no change it makes no commit;
if the push fails it keeps the local commit, exits `2` with Git's error, and the
next `ck export --push` pushes it. ck is the repository's only writer.

Import validates the whole directory before it writes anything: a broken file,
a broken link target or two files with one record ID lists every problem and
leaves the target store untouched. A non-empty store is refused unless
`--replace`, which still validates first and swaps every record inside one
transaction; devices, the owner password, sessions and jobs are kept. Search
indexes are rebuilt from the imported records, not exported. An import into a
running server holds the write lock while it commits, so writes from that server
can wait and then fail with `store_busy`; reads keep the old snapshot until the
import commits.

## Collect sessions

`ck setup` registers the server and this device, records the setup time, adds a
marked instruction block to the five harness instruction files, and installs a
per-user systemd timer that runs `ck collect` every 15 minutes:

```sh
ck device add laptop | ck setup --server http://100.64.0.10:7878
```

A token is read from stdin (or prompted for, hidden, at a terminal). Setup
checks it against the server before writing anything. It changes:

- `~/.config/ck/config.toml` — `server` and `token`, mode `0600`; other keys and
  comments are kept.
- `~/.claude/CLAUDE.md`, `~/.codex/AGENTS.md`, `~/.omp/agent/AGENTS.md`,
  `~/.config/opencode/AGENTS.md` and `~/.gemini/config/AGENTS.md` (agy) — one
  block between `<!-- ck:begin -->` and `<!-- ck:end -->`, appended after the
  existing bytes. Everything outside the block is untouched, and a rerun
  changes nothing. A harness that is not installed is skipped.
- `~/.config/systemd/user/ck-collect.service` and `ck-collect.timer` — the
  timer's environment pins the config, data and state paths setup used, so the
  timer reads the same credentials and state as your shell does.

`ck collect` reads every session store, cleans each turn, and uploads the new
turns exactly once. A rerun uploads nothing already accepted; turns appended
later arrive on a later run. Without `--history`, only sessions that started
after `ck setup` are collected; `--history` collects older ones, and
`--history --dry-run` lists what it would upload and contacts no server. A run
never blocks a harness: the OpenCode and agy databases are read read-only.
Whenever stderr is a terminal, `ck collect` shows one progress line on stderr —
scanning, looking for repositories, then `uploading N/M sessions` — and clears
it before the summary or an error, even when stdout is redirected. With stderr
redirected to a pipe or file (as under the timer) there is no progress output.

### What counts as your work

By default every session is collected except those under `~/.cache`, `/tmp` or
ck's own job directory. `~/.config/ck/config.toml` can tighten this:

```toml
[collect]
include = ["~/code", "github.com/acme/widgets"]          # paths, identities or owner patterns
exclude = ["~/scratch", "github.com/acme/secret", "gitlab.com/acme/*"]
```

To collect only one organisation's repositories:

```toml
[collect]
include = ["github.com/acme/*"]
```

`include` and `exclude` take paths, repo identities, and owner patterns
`host/owner/*` (`*` only as the whole last segment; it matches every repository
under that owner or group at any depth, case-folded like identities for
github.com, gitlab.com and bitbucket.org). With `include`, a session chain
counts when its top-most session's directory is under a root, or its repository
is found under a root, listed, or matches a pattern; exclusions always win.
`exclude` entries are added to the built-in exclusions, never replace them.

### Which harnesses

`ck collect` reads every harness by default. `harnesses` picks some:

```toml
[collect]
harnesses = ["claude", "agy"]    # any of claude, codex, omp, opencode, agy
```

An empty list collects nothing; an unknown name stops the run with an error
naming the entry and the file. Sessions already uploaded from a harness you
leave out stay on the server.

From agy, `ck collect` reads `~/.gemini/antigravity-cli`: the conversation list
(its working directory and, for a sub-agent, its parent) and each
conversation's full transcript. It keeps what you typed (without the metadata
agy appends), the agent's answers, its tool calls and the tool output; it
leaves out the agent's thinking, system notices (including a sub-agent's task
message), compaction summaries and API errors.

### Privacy

Text inside `<private>…</private>` never leaves the machine, and private-key
blocks are dropped whole. Secret-shaped values — API keys, tokens, private keys,
passwords in URLs and connection strings — are replaced by markers such as
`[redacted aws-access-key]`, `[redacted api-key]`, `[redacted token]` and
`[redacted password]` before anything is uploaded. A password setting is
redacted whatever its name is prefixed with and whether `=` or `:` separates it
from the value (`DB_PASSWORD=…`, `POSTGRES_PASSWORD: …`), however short the
value. The filter runs on every turn, including tool inputs, before the upload
request is built.

Collection also sends the identities of the repositories its tool calls touched
(for example `github.com/acme/widgets`), never the file system paths those calls
used. An identity that matches `exclude`, or whose filesystem path is excluded,
is never sent, and content removed by `<private>` or by secret redaction never
contributes an identity.

### When a harness changes

Collection knows the newest session format of each harness (Claude Code major 2,
Codex CLI major 0, OMP format 3, OpenCode major 2; agy by the columns of its
conversation list). After a harness major upgrade, that harness's sessions are
skipped and counted instead of being misparsed;
`ck status` shows `unknown format` until `ck` is updated. `ck collect` exits `2`
when the server is unreachable, a session was refused or a harness failed, or
the run report cannot be posted; nothing is lost and the next run delivers.
`ck setup` exits `2` on any failure, and earlier steps stay done.

## Extraction

The server turns collected sessions into knowledge. Once a session has settled,
it enqueues one extraction job for its unextracted turns; a worker runs the job
through a provider and the server applies the result in one transaction: a
session summary plus findings whose quotes must appear in the session's turns.

A job moves through `pending`, `running`, `done` and `failed`; a crashed or
timed-out worker's lease expires and the job returns to `pending`. `ck status`
shows the queue and the findings counters:

```
jobs: 2 pending, 1 running, 0 failed, 3 done; 0 sessions settling
findings: 7 accepted, 1 rejected (quote not found), 0 invalid
tokens: 182340 input (40960 cached), 9120 output
waiting for an earlier session: 1 jobs
skipped sub-agent sessions: 12 jobs
provider deepseek paused: out of credit or usage limit; next try at 2026-12-08T10:10:00Z
  running 4 extraction claude ses_1 extract on @server (deepseek)
  pending 5 extraction codex ses_2 finalize since 2026-12-08T10:00:00Z (provider deepseek)
```

The `tokens` line sums what the providers reported for extraction jobs (zero
for CLI providers and older workers, which report none). The waiting, skipped
and pause lines appear only when they apply.

- A failed job shows its error and either `retry at <time>` or
  `ck jobs retry <id>` once automatic retries are exhausted. Automatic retries
  run 1, 4, 16, 64 and 256 minutes after consecutive failures 1–5; after the
  sixth only `ck jobs retry <id>` runs it again.
- Invalid model output, provider errors and timeouts mark the job `failed`;
  nothing is half-written, and a retry resumes at the failed step.
- A store error while the server saves a result fails the job like a provider
  error, with the same 1/4/16/64/256-minute retries and nothing half-written; a
  lost lease records nothing.
- `settle_minutes` (default 30) delays a session until its last upload is that
  old, so a live session is extracted once rather than piece by piece. Appended
  turns wait for the earlier range, then update the same summary.
- The built-in worker runs up to `[jobs] workers` steps at once (default 4),
  and at most `2 × workers` extraction jobs are in progress (running, or
  started and waiting for their next step). Jobs extract in parallel, but a
  job decides and applies its findings only when no earlier session's job is
  in progress, so results land in session order; until then it waits at step
  `finalize` (or `judge`) holding no lease, counted on the waiting line. A
  failed job stops holding back later ones.
- A provider that answers HTTP 402 (out of credit), an `anthropic` provider
  whose HTTP 400 says its usage limit or credit balance ran out, or a CLI
  provider whose run says its subscription's usage limit, quota or credit ran
  out, is paused for the whole server: no step is offered to it for 5 minutes,
  then 10, 20, 40 and 60 after each further one. The job goes back to `pending`
  without counting a failure, and the first answer after a wait ends the
  pause. Pauses are kept in memory only; a restart clears them.
- An extract answer with more than 50 findings, or one cut off at the output
  limit (`finish_reason` `length`), is redone as smaller parts over the same
  turns, so no findings are dropped; a one-turn part that still overflows keeps
  its first 50, and one that is still cut off fails as before.
- `tool_result_keep` (default 2000) shortens long tool results in extract
  prompts: a result longer than twice the setting plus 200 chars shows its
  first and last `tool_result_keep` chars around a marker naming how many
  chars were left out, so fewer, cheaper parts cover a session. `0` sends tool
  results whole. `"none"` leaves tool output out: each result becomes a marker
  such as `[ck: 4800 chars of tool output left out]`, and the model is told
  so. Tool calls, user and assistant turns stay whole in every mode. Quotes are
  still verified against the full stored turns, which never change.
- `subagents` (off by default) decides whether sub-agent sessions are
  extracted. A sub-agent session is one collected with a parent session; while
  the setting is off, its pending jobs wait unclaimed, `ck status` counts them
  on the skipped line, and nothing is deleted. A sub-agent job that had already
  started finishes. Turning it on and restarting the server queues the skipped
  jobs in session order. Both settings need a server restart and apply to the
  built-in worker and to remote `ck worker`s alike.
- The server deletes each uploaded turn 30 days after the extraction that
  processed it. Later turns do not extend older turns' retention; summaries and
  findings keep their quoted lines.
- A `ck worker` releases its own device's running steps when it starts, so
  restarting it resumes a step stopped mid-flight instead of waiting out the
  lease (twice the step timeout).


## Providers

A provider is one way to run a step: an OpenAI-compatible HTTP endpoint or a
locally installed `claude`, `codex` or `agy` CLI in headless mode. The server's
`~/.config/ck/server.toml` holds the built-in worker's HTTP providers and the
job settings:

```toml
[providers.deepseek]
kind = "deepseek"                 # deepseek | opencode-go | anthropic (server); plus claude | codex | agy (client)
api_key = "sk-..."
# model = "deepseek-flash"        # defaults per kind, below
# base_url = "https://api.deepseek.com"
# json_mode = true
# max_output_tokens = 16384       # never sent when unset
# max_input_chars = 150000        # 32000 to 1000000
# extra_body = { ... }            # extra request fields, see below

[jobs]
# extraction = "deepseek"         # route job types; unset: any worker
# judge = "deepseek-judge"        # route only the judge step of extraction jobs
# consolidation = "deepseek"
# repo_check = "deepseek"         # the verify step; gather runs on a client
# settle_minutes = 30
# poll_secs = 10
# step_timeout_secs = 900
# workers = 4                     # 1 to 16; steps the built-in worker runs at once
# subagents = false               # true also extracts sub-agent sessions
# tool_result_keep = 2000         # 0 (whole), 500 to 20000 chars kept at each end of a long tool result, or "none"

[consolidation]
every = "24h"                     # "<n>s|m|h|d" or "off"; default 24h
unused_days = 90                  # 1..=3650; an unused record is archived

[export]
every = "24h"                     # default 24h; runs only with dir set
dir = "/srv/ck-export"            # a clone of the export repository; absolute or ~/...
push = true                       # default true
```

`ck serve` runs consolidation and export on their schedules; `ck status` shows
each schedule's last run, result and next run. A stop waits at most 60 seconds
for an export that is still running, under systemd's own 90-second stop timeout.
After that the export is stopped where it is: a commit already made stays local
and the next run pushes it, but a stop in the middle of `git` can leave
`.git/index.lock`, which must be removed before the next export. A consolidation
run reviews the summaries and findings since the last run, and applies its
changes in one transaction. `ck consolidate report` lists every
change with its reason and evidence, and `ck consolidate revert` restores the
prior versions (the web view at `/consolidation` offers the same with the
owner's session). Archived records stay in history and in
`ck search --history`. A run that fails is reported. A transport failure (a
dropped connection, a timeout, a 5xx) is retried after 30 seconds, up to 60
times, since long review calls on a flaky connection are routine; any other
failure waits for the next slot. Either way the run resumes its progress. A new run's first claim
prepares its first review batch in that request. A query whose candidates do
not all fit an answer batch waits for the next batch; a query too large for an
empty batch is asked with fewer candidates and the run report says how many were
left out. A run failed by a store error resumes at the next slot too.

A client's `~/.config/ck/config.toml` holds the `ck worker` providers:

```toml
[providers.claude]
kind = "claude"                   # model "sonnet"; optional command, effort
[providers.codex]
kind = "codex"                    # model "gpt-6-luna"; optional command, effort
home = "/home/me/.local/share/ck/codex-home"   # required; see Workers
[providers.agy]
kind = "agy"                      # model "gemini-4-neon-medium"; optional command, effort

[checks]
repos = ["/home/me/src/api"]      # checkouts a repo check may read
```

`[checks] repos` lists the checkouts whose claims a repo check can verify. Each
must have an `origin` remote; its normalized URL is the repository identity.
ck never fetches: a gather reads `origin/HEAD` as your last `git fetch` left
it, so run `git remote set-head origin --auto` once if it is missing. A
`ck worker` with only `[checks] repos` and no providers is valid: it runs the
read-only gather steps and leaves the verify steps to a provider worker. Up to
64 checkouts are listed; a check for a repository not listed waits.

Defaults per kind:

| Kind | Base URL | Model | JSON mode |
|---|---|---|---|
| `deepseek` | `https://api.deepseek.com` | `deepseek-flash` | on |
| `opencode-go` | `https://opencode.ai/inference/go/openai/v1` | `deepseek-v4.1-flash` | off |
| `anthropic` | `https://api.anthropic.com/v1` | `claude-sonnet-5-5` | off (refused) |
| `claude` | — | `sonnet` | — |
| `codex` | — | `gpt-6-luna` | — |
| `agy` | — | `gemini-4-neon-medium` | — |

- `[jobs] extraction = "<name>"` routes every extraction job to that provider;
  an unrouted type goes to any worker, which uses its first provider in name
  order. A setup with only HTTP providers on the server, or only `claude` on a
  client, therefore runs every job type with no `[jobs]` routes.
- `[jobs] judge = "<name>"` routes the judge step of extraction jobs to that
  provider; the extract step and every other job type keep their own route.
  The judge answer is short but a thinking model reasons at length first, so a
  separate provider entry with a cheaper model, or one with the model's
  thinking turned off (see `extra_body`), cuts its cost. Unset, the judge step follows
  `extraction`. A step is offered only to a worker that has the provider its
  route names, so a routed judge step waits until that provider's worker runs
  (`ck status` shows the job's route). `[jobs]` rejects unknown keys, so a
  `ck` older than this option refuses a `server.toml` that sets `judge`.
- `extra_body` is a TOML table of extra top-level fields for an HTTP
  provider's chat-completions request, for switches a provider offers beyond
  the OpenAI fields. It cannot set `model`, `messages` or `stream` (a
  config error), is limited to 8 KiB as JSON and 8 nested levels, and takes
  strings, numbers, booleans, arrays and tables. A field it sets
  replaces ck's own of the same name, such as `max_tokens` or
  `response_format`. It is not allowed for a CLI provider. Example only:
  switching off a model's thinking mode depends on the provider's API, and ck
  has not tested this against a live provider; check the provider's
  documentation for the field name:

  ```toml
  [providers.deepseek-judge]
  kind = "deepseek"
  api_key = "sk-..."
  extra_body = { thinking = { type = "disabled" } }
  ```
- API keys live only in these config files and in memory. The server never
  stores a key in the knowledge database, and a provider error has the key
  replaced by `[redacted]` before it leaves the worker. Keep both files at mode
  `0600`.
- `https://` is required except for a loopback `http://` base URL
  (`127.0.0.1`, `localhost` or `[::1]`), so a key never crosses the network in
  clear text.
- `max_input_chars` is a hard bound on every prompt. A long turn is split into
  overlapping pieces; if one judge item (a finding with all its candidates)
  cannot fit, the job fails visibly so you can raise the limit or route
  extraction (or the judge step) to a provider with a larger context.
- A consolidation call reviews 20 records at the default 150 000 and more for
  a provider that allows more (one per 7 500 chars, at most 60), so a
  large-context model needs fewer calls. A run reviews at most about 400
  records; when it leaves sessions unreviewed, the next run starts as soon as it
  finishes, so a large backlog is reviewed in one go rather than one run a day.
- A model answer is read from its first `{` to the end of that JSON object;
  text after it is ignored. An answer whose object is broken fails the step
  (and is retried) rather than being read from an object nested inside it.

## Workers

The server runs a built-in worker for its HTTP providers whenever
`server.toml` has a `[providers.<name>]` table; it needs no other process. CLI
providers run on a client, because they use that machine's login:

```sh
ck worker            # drain the queue and exit
ck worker --follow   # keep polling every 15 seconds
```

`ck worker` exits `2` when the server is unreachable, or when neither a
provider nor a `[checks]` repository is configured. A repo-check gather runs
fixed read-only `git` commands at the default branch's commit, with no
textconv filters, hooks, credential helpers or network access, and sends only
cleaned evidence (no `<private>` blocks or recognized secrets). Each CLI step runs in a fresh directory under
`~/.local/share/ck/jobs` (mode `0700`), which is removed afterwards and is
excluded from collection. To run it as a service, install a user unit:

```ini
# ~/.config/systemd/user/ck-worker.service
[Unit]
Description=ck extraction worker

[Service]
ExecStart=%h/.local/bin/ck worker --follow
Restart=on-failure

[Install]
WantedBy=default.target
```

```sh
systemctl --user enable --now ck-worker.service
```

- `claude` runs with `--tools ""`, `--safe-mode`, `--strict-mcp-config`,
  `--no-session-persistence` and `--disable-slash-commands`: no tools, no
  CLAUDE.md, skills, hooks or MCP servers, and no saved session.
- `codex` runs with a read-only sandbox, approvals `never`, `--ephemeral`,
  `--ignore-user-config`, `--ignore-rules` and its shell/exec agent features
  disabled. Codex still loads `$CODEX_HOME/AGENTS.md`, so ck requires `home`: a
  separate, logged-in `CODEX_HOME` with no `AGENTS.md`, `AGENTS.override.md` or
  `skills`. Create one and log in:

  ```sh
  mkdir -p ~/.local/share/ck/codex-home
  CODEX_HOME=~/.local/share/ck/codex-home codex login
  ```

  ck checks the home before every run and at `ck worker` start, and refuses to
  run otherwise.
- `agy` runs as an agent ck writes into the step directory
  (`.agents/agents/ck-step.md`): no tools, and with `inheritCustomizations:
  false` none of the rules (`~/.gemini/config/AGENTS.md`), skills, MCP servers,
  plugins or subagents of your agy setup. `--settings` also denies every
  command, file, URL and MCP permission under `toolPermission` `strict`, with
  no access outside the step directory, and ck adds `--sandbox` and
  `--disable-slash-commands`. agy still loads `~/.gemini/config/hooks.json`.
  agy has no system prompt option, so the system text goes before the prompt
  in one `--input-format stream-json` message on stdin; a prompt argument would
  stop at Linux's 128 KiB limit for one argument. agy saves every run as a
  conversation; ck deletes the step's conversation afterwards
  (`agy conversations clean` and its transcripts under
  `~/.gemini/antigravity-cli/brain`). One left by a killed run has the step
  directory as its workspace, so collection skips it. `home` is not allowed:
  agy reads no config-directory variable. `effort` becomes `--effort`; most agy
  model ids already name their effort (`gemini-4-neon-medium`), and agy refuses
  an effort the model does not offer.
- A CLI run that says a usage limit, quota or credit ran out pauses the
  provider like an HTTP 402: claude's error result (`You've hit your weekly
  limit · resets ...`), the last `ERROR:` line codex prints (`You've hit your
  usage limit ...`; the prompt codex echoes to stderr before it is not read),
  or agy's result error (`You've reached your weekly quota limit ...`,
  `5-hour usage limit reached`). Any other error fails the step as before.
- A `ck worker` older than the server still works, but reports no token
  counts and no out-of-credit or truncation kind: its HTTP 402 is an ordinary
  failure with the usual retries. Upgrade it to get the pause and the counts.
- These flags were probed on `claude` 2.1.337, `codex` 0.174.0 and `agy`
  1.5.28, and the usage-limit texts on `claude` 2.1.341, `codex` 0.175.0 and
  `agy` 1.5.28. A CLI version that drops or renames one fails the step with the
  CLI's error; the job is then `failed` and visible in `ck status`.

## Upgrading

This version migrates the database. The previous `ck` refuses a migrated
database afterwards (`database schema <n> is newer than this ck`), so before
upgrading:

1. Stop `ck serve`.
2. Copy the database file together with the `-wal` and `-shm` files beside it.
3. Start the new `ck`. The model install is separate (`ck model install`).

The embedding model changed to `multilingual-e5-small`: a `server.toml` that
still names `static-similarity-mrl-multilingual-v1` fails at start with an
unknown-model error naming the valid models. The next start queues every record
for the new model in the background (keyword search answers meanwhile); each
record's single vector row is overwritten, so no old vector is loaded. The old
model directory (`<data dir>/ck/models/static-similarity-mrl-multilingual-v1`,
about 436 MB) is no longer read and can be deleted.

To roll back: stop the new server, run `ck export <dir>` with the new binary
(records only), put the copy back, start the previous binary, and run
`ck import <dir> --replace` to carry over the records written since the
upgrade. Sessions, jobs, devices added and usage counts since the upgrade are
lost.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | results printed or action done |
| `1` | no results, or an unknown or malformed record ID or version |
| `2` | any error, including an unreachable server |

Errors are one line on stderr: `ck: <message>`. Errors from or about the server
end with the server URL. The server must be reachable: there is no local
fallback copy.

## JSON

Every read command has `--json`, with a stable, documented shape:
[docs/json.md](docs/json.md).

## Tests

```sh
cargo test -j 2 -- --test-threads=2
cargo clippy --all-targets -j 2 -- -D warnings
cargo fmt --check
```
