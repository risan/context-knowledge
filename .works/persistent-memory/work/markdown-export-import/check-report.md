# Markdown export and import — check

Status: fixed
Diff: main...ff417d9
Contract: brief.md f1bfc42736fd608e0a69482668dfd19d0ce1c998, plan.md f2eaebb1c5c300ee34ef17d59f6577907795d1bf
Suite: `timeout 40m systemd-run --user --scope --unit=ck-check-md-v3 -p MemoryMax=6G -p MemorySwapMax=0 unshare -Urpf --mount-proc bash -c 'cargo fmt --check && cargo clippy -j 2 --all-targets -- -D warnings && cargo test -j 2 -- --test-threads=2'` → exit 0; every binary `test result: ok.`; 614 passed, 0 failed (fmt and clippy clean)
Run: release binary at c11874d, temp HOME/XDG/CK_CONFIG/GIT_CONFIG_GLOBAL, inside `unshare -Urpf --mount-proc`: `ck serve` + `ck add`/`link`/`edit` (2 records, 4 versions) → `ck export out` "exported 2 records (4 versions)", a second export left `diff -r` identical; hand edit of the Kafka record into a new v2 (old file moved to `history/<id>/0001.md`, body "7 days" → "14 days") → `ck import out --db b.db` "imported 2 records (5 versions)", and `ck get` on b showed v2 "We keep 14 days." with v1 "We keep 7 days." and search found it; `ck import out --db a.db` → exit 2 "already has 2 records"; `ck import rt1 --replace` on a.db with the server running → "replaced 2 records", `ck get --json` byte-equal before/after and the re-export `diff -r` identical; `ck export clone --push` into a clone of a temp bare repo → "committed 1d9ae02 ck export: 2 added, 0 updated, 0 removed", "pushed to origin", the bare repo's log shows that commit by `ck <ck@localhost>`; a second run → "no change to commit", count stays 1; a push to a missing origin → exit 2 "git push failed … committed locally", local 2 / remote 1, then with the URL restored → "pushed to origin", remote 2. Both servers stopped with SIGTERM to their own pids (exit 0).
Verify: 2 rounds, Claude Opus + Codex sol (high, read-only) — "Verdict: the four requested fixes faithfully address the prior findings; no further change is required for this scoped sign-off."

## Fixed
- 756dde1 — export followed a symlinked `records/`/`history/` root, deleting symlinks and writing files outside `<dir>` (own lens; D15). Test `export_never_follows_a_symlinked_tree_root`, which fails without the fix.
- b7143b0 — import pass 1 kept every parsed version in memory, against D8's bounded index (own lens).
- c11874d — the planned S4 `import_refuses_a_busy_directory` test was missing; the leftover `#[allow(dead_code)]` on `Seeded` is removed (own lens).
- 3935445 — `--push` preflight missed a staged rename into `records/`, so the commit carried an unrelated deletion (Codex r1 Major). Fixed with `--no-renames`; test `push_refuses_a_staged_rename_into_the_export`.
- 52f2dc3 — import problems with embedded newlines broke D16's one line per problem (Codex r1 Minor).
- 71e7828 — a record file that repeats an ID skipped link checks, so not every problem was listed (Codex r1 Minor, R5).
- ff417d9 — the S2 alias-rebuild assertion passed through the keyword fallback; it now requires `MatchKind::Alias` (Codex r1 Minor).
Each new test was checked to fail with its fix reverted. Every fix is recorded in plan.md `## Changes after build`.

## Pushed back
- Codex r1 Major: pass 2 follows symlinked parent directories. Rebuttal: `read_validated` (src/portable/import.rs) imports only bytes whose SHA-256 equals pass 1's digest, so a swapped parent or a leaf check/open race yields only the validated bytes. That is D8's guarantee, and C6 prescribes this exact check. Status: conceded in round 2. Codex notes that this does not confine reads to the export directory, but that changes no imported data.

## Verdict
- Delivered: R1–R6, AC1–AC5, the push-failure, broken-link and duplicate-ID edges, and D18 locking. Must-not-change holds: `src/model.rs`, `src/api.rs`, `src/store/schema.rs`, `src/server` and `docs/json.md` have no diff. `src/store/records.rs`, `src/cli/server_commands.rs` and `src/store/jobs.rs` (`decide` → `pub(crate)`) have visibility-only changes.
- C4/D11 against the merged extraction-worker: `reset_record_work` returns running jobs to pending and clears lease, expiry and worker. For unfinished judge-step jobs it clears `batch`, `decided`, `judged_against`, `rejudges` and `retarget`, then reruns `decide` with the scope from `sessions.repo`, the same rule as `JobSession::scope`. This matches merged src/store/jobs.rs, and Codex confirmed it. Table classification matches the schema: `session_summaries.record_ids` is JSON, not a foreign key, and is kept.
- Build deviations, all justified and recorded under `## Changes after build`: `decide` made pub(crate) and called via deref; `toml::Value::try_from` for the unknown-key check; records-first order in the byte check; the judge fixture budgets. The `seed_rich_store` `allow(dead_code)` was still present at the head and is now removed.
