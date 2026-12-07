# LLM job queue and extraction — build

Status: building
Contract: brief.md, plan.md
Branch: feat/extraction-worker in /home/risan/code/context-knowledge/.claude/worktrees/extraction-worker — base main @ 15e7553
Builder: DeepSeek V4.1 Flash (implementer)
Tests: `cargo test -j 2 -- --test-threads=2` → not run yet (last green: lib 285 passed)

## Steps
- S1 — 52f7a1d — Preconditions, schema (`MIGRATION_3`), in-transaction record writes, `Action::Extract`
- S2 — 1f6c220 — Keyword candidates and in-job candidate ranking
- S3 — 7ca2105 — Model output parsing, per-finding rules, quote check, trust
- S4 — 081d095 — Prompts, parts and context trimming

## Deviations
- `PartSpan` gained a fourth field `overlap: usize` (chars of the previous piece repeated at the start of this one), and `extract_prompt` takes an extra `part: Option<&PartSpan>` parameter. The plan's C5 gives `extract_prompt` only the turns and stores only the new range in `PartSpan.chars`, so nothing in the contract could tell the renderer which chars the piece repeats. The field is additive and serde-defaulted; the store stores it in `Progress.part`.

## Stopped because
- (not stopped)
