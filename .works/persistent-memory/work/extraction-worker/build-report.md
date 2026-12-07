# LLM job queue and extraction — build

Status: complete
Contract: brief.md, plan.md
Branch: feat/extraction-worker in /home/risan/code/context-knowledge/.claude/worktrees/extraction-worker — base main @ 15e7553
Builder: DeepSeek V4.1 Flash (implementer)
Tests: `cargo test -j 2 -- --test-threads=2` → test result: ok. 366 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 7.69s

## Steps
- S1 — 52f7a1d — Preconditions, schema (`MIGRATION_3`), in-transaction record writes, `Action::Extract`
- S2 — 1f6c220 — Keyword candidates and in-job candidate ranking
- S3 — 7ca2105 — Model output parsing, per-finding rules, quote check, trust
- S4 — 081d095 — Prompts, parts and context trimming
- S5 — 889ff1d — Merge rules
- S6 — caa5906 — Job store: tick, claim, steps, apply, failures, retention
- S7 — 91421da — Configuration
- S8 — 2c17427 — Server routes, status, tick task and client methods
- S9 — 1c3a016 — Providers and test doubles
- S10 — ef42c12 — Workers: built-in, `ck worker`, `ck jobs retry`
- S11 — 54c87e3 — End-to-end extraction through collection
- S12 — this commit — README (Extraction, Providers, Workers), docs, release check

The full suite (16 binaries, 548 tests) is green. `cargo clippy -j 2 --all-targets -- -D warnings` and
`cargo fmt --check` are clean. `cargo build --release -j 2` succeeds and `target/release/ck --version`
prints `ck 0.1.0`.

## Manual provider smoke runs (S12)

Not run — reserved for the orchestrator's check, for all four providers (`deepseek`, `opencode-go`,
`claude`, `codex`): the builder must never call a real provider or run the real `claude`/`codex`
binaries, and no key or login is available to it. The S12 instruction probe and the `find -newer`
session-file check therefore also remain for the orchestrator.

## Deviations
- `PartSpan` gained a fourth field `overlap: usize` (chars of the previous piece repeated at the start of this one), and `extract_prompt` takes an extra `part: Option<&PartSpan>` parameter. The plan's C5 gives `extract_prompt` only the turns and stores only the new range in `PartSpan.chars`, so nothing in the contract could tell the renderer which chars the piece repeats. The field is additive and serde-defaulted; the store stores it in `Progress.part`.
- `FakeProvider::on_with` passes the request's user message **content parsed as JSON** (the plan's "the request's user message, parsed"), falling back to the raw string when it is not JSON. The judge and extract closures in S6/S11 read fields such as `findings` and `previous_summary` from it.
- `Store::job` and `Store::retry_job` have no `JobSettings` argument in C3, so their `JobView.route` is `None`; `jobs_status` (which does take the settings) fills `route`. `ck status` always shows routes.
- Two reads are bounded that the plan leaves implicit: the pending-job scan in a claim is `LIMIT 200`, and each exact-title/alias candidate group is `LIMIT 64`. Behaviour is unchanged for this child's single job type and 5-candidate limit.
- The claim step reads only the turns the next part needs (`load_claim_turns`), as C7 requires; the whole remaining range is never loaded.

## Stopped because
- (not stopped)
