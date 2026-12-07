# LLM job queue and extraction — check

Status: fixed
Diff: main...fed6058
Contract: brief.md eef043f989ea0097c0b29fe11687720e08fc6c38, plan.md 2905248ad10b3e33c88ab526ae785678e1a3b7d3
Suite: `timeout 40m systemd-run --user --scope --unit=ck-check-extract-27 -p MemoryMax=6G -p MemorySwapMax=0 unshare -Urpf --mount-proc bash -c 'cargo fmt --check && cargo clippy -j 2 --all-targets -- -D warnings && cargo test -j 2 -- --test-threads=2'` → exit 0; fmt and clippy clean; 17 `test result: ok` lines, 556 passed, 0 failed (head fed6058; run 1 on 9b76baa: 548 passed, 0 failed)
Run: `cargo build --release -j 2`, then inside `unshare -Urpf --mount-proc` with temp HOME/XDG/CK_CONFIG: `ck device add drive --db <tmp>`, `ck serve --listen 127.0.0.1:0` with `[providers.fake] kind = "deepseek"` pointed at a local Python OpenAI-compatible stub, `POST /api/v1/sessions` (2 turns) → built-in worker ran the job: `ck serve: job 1 extract: done: 1 findings (1 new, 0 evidence, 0 superseded, 0 conflict), 0 rejected, 0 invalid`; `ck status` → `jobs: 0 pending, 0 running, 0 failed, 1 done; 0 sessions settling` / `findings: 1 accepted, 0 rejected (quote not found), 0 invalid`; `ck search port 7878 --all-repos` → the record `[confirmed] github.com/acme/widgets ck server listens on port 7878`; `ck get` shows the user quote with its turn time, `updated ... by server (extract)`; `ck worker` with no client providers → exit 2; the key was in none of ck.db, ck.db-wal, serve logs, status JSON. Repeated on fed6058 with the same results; server and stub stopped (`kill -TERM`, positive pids; namespace exited).
Verify: 3 rounds (r1 full, r2 re-verify, r3 granted re-verify), Claude Opus 5.5 + Codex sol (high) — "Verdict: A and B are addressed; both fixes satisfy their plan requirements and pass this scoped sign-off."

## Fixed
- edd99f6 — Apply pushed a link an existing record already had; the `links` primary key failed the whole apply (restated link across two jobs, R8). Own lens + Codex r1 #5.
- 83b1bdd — CLI supervisor waited on the child with no deadline once both readers finished (a CLI that closes stdout/stderr and hangs escaped `timeout_secs`). Own lens + Codex r1 #4.
- 99161d3 — `merge::plan` panicked on a `Record` target missing from the loaded set; C6 rule 7 makes it `New`. Own lens.
- a65b9ce — README names the probed CLI versions (claude 2.1.337, codex 0.174.0), per the plan's Risks. Own lens + Codex r1 #12.
- f07a5f3 — `http://127.0.0.1:80@remote.example` passed the loopback check and sent the key in clear text to the host after `@`. Codex r1 #1.
- 2331797 — TOML parse errors quoted the failing line (an `api_key` or token) to stderr/journal; now line number + message. Codex r1 #2.
- 9c7a59c, 2713ee5 — a successful answer containing the provider's key (raw or `\u`-escaped JSON) is refused before submit, so it never lands in a summary, record or `last_error`. Codex r1 #3, r2 #1.
- 8359163 — exact title/alias candidates were grouped per key in lexical order before the limit of 5; now one group newest first (C6). Codex r1 #6.
- 010d1ee — codex `answer.txt` is read with the 8 MiB limit (D26). Codex r1 #7.
- cd72fbd — deterministic tie-break (`seq`) for the exact group; `new_similar_record_after_the_judge_claim_is_judged_again` picks its handle by record id (it depended on two records being written in the same second).
- 197af8d — `done` resets `failures` (D11); a Final-check or capacity failure keeps the step's progress (C7). Codex r1 #8.
- 832bb24 — HTTP retry response fills `route` (C4). Codex r1 #9.
- 20ce3ec — CLI child drops every `CK_`-prefixed variable (owner lens 1). Codex r1 #10.
- 059af5b — S11 retention test asserts the kept session quote (author, `at`, text), not body text. Codex r1 #11.
- 021e6c8 — stdin writer now reports completion; if a descendant still holds the prompt pipe after the CLI exits, the group is killed and the writer gets 2 s. Codex r1 #4 (stdin part), r2 #2.
- 749eb0b, fed6058 — plan.md `## Changes after build`: the build deviations (accepted) and every fix above.

Build deviations judged: `PartSpan.overlap` + `extract_prompt(part)` justified; `FakeProvider::on_with` parsed content matches C11; `JobView.route = None` from `Store::job`/`retry_job` acceptable (status and the HTTP retry route fill it); claim `LIMIT 200` and exact-group `LIMIT 64` harmless for one job type and 5 candidates; `load_claim_turns` implements C7's bounded read. Also recorded: `fail_step` takes an unused `&JobSettings`; a judge item over budget fails the step even when it is not the batch's first item.

## Pushed back
- r1 #4, stdin-writer part ("the writer is omitted from completion tracking") — argued the step's result never depends on the writer — Codex contested in r2 with a concrete case (CLI answers without reading; a descendant keeps stdin) — conceded by us and fixed (021e6c8).

## Open
- Minor — An unexpected store error while applying a submit (anything but `lease_lost`/`not found`) returns 500 and leaves the job `running`; after the lease expires it is claimed again and the model is called again, every lease period, without ever reaching `failed`/backoff. No known trigger remains after edd99f6. Open as a design choice (plan C7 is silent): should such errors take the failure path instead?
- Nit — The CLI step directory name embeds the server-sent `step` string unchecked (`job-<id>-<step>-<6>`); a hostile server could place the step dir outside `job_dir`. Low risk (the server is the owner's); not fixed.
- Orchestrator — S12 manual smoke runs for `deepseek`, `opencode-go`, `claude`, `codex`, the R3 instruction probe and the `find -newer` session-file check are reserved for the orchestrator (no keys or real CLIs used in this check).
- Product (carried from the plan's Open items, unchanged) — scope of general preferences stated inside a repo session; whether `ck setup` should install a worker unit; the dedicated codex `CODEX_HOME` cost; OpenCode Go acceptable use.

## Provider smoke runs (S12, orchestrator, 2026-12-08)
- `claude` through `ck worker` — release `ck` at fed6058 in `unshare -Urpf --mount-proc`, temp server db/config, client config with only `[providers.claude] kind = "claude"`, the seeded two-turn session → `worker exit 0`; `ck status` → `jobs: 0 pending, 0 running, 0 failed, 1 done` / `findings: 1 accepted, 0 rejected (quote not found), 0 invalid`; `ck search port 7878 --all-repos` → `[confirmed] github.com/acme/widgets ck server listens on port 7878`. No `~/.claude/projects` folder for the job directory (no saved session); the job directory was removed.
- Instruction probe (claude, the C9 argv outside ck): asked whether its context formats Google Chat drafts or names the Codex models `sol`/`luna` (both only in the owner's `~/.claude/CLAUDE.md`) → `NONE` (cost $0.004). `--safe-mode` keeps CLAUDE.md out.
- `deepseek`, `opencode-go` — not run: reading the owner's provider keys for a temp `server.toml` was refused by the session's permission policy. The built-in worker path is covered by the check's real drive against a local OpenAI-compatible stub. Owner: run one extraction with each real key.
- `codex` — not run: no ck `CODEX_HOME` prepared (`CODEX_HOME=~/.local/share/ck/codex-home codex login`, see README Workers).
