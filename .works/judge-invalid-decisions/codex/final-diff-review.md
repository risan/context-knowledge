No Blocker, Major, or Minor findings. Reviewed the full code diff against the contract, including “Changes after build.”

- **Failure and termination:** malformed, duplicate, omitted, and unlisted entries stay isolated. Invalid rounds advance per-finding counts toward fallback; stale rounds consume `MAX_REJUDGES`. No non-progressing loop found. R2 failures, the existing 1 MiB output limit, and stale-budget exhaustion remain intentional failure paths. [Parser](/home/risan/code/context-knowledge/.claude/worktrees/judge-invalid-decisions/src/extract/output.rs:297)
- **Freshness and accounting:** counts increment before freshness checks; fallback happens only when fresh. Stale valid answers add no invalid count. Submit-time and final-check stale increments remain separate. Invalid answers preserve retargets; accepted decisions and fallbacks clear them. [Submit logic](/home/risan/code/context-knowledge/.claude/worktrees/judge-invalid-decisions/src/store/jobs.rs:1860)
- **Persistence and compatibility:** retry paths preserve cumulative counts and fallback markers. Legacy progress receives defaults, retains extraction results, and regenerates handles. No unintended change found to valid-answer semantics, extraction, writes, dedupe, or #15 scope rules.
- **Observability:** the persisted fallback set prevents repeated counting and logging. Log emission follows successful transaction commit; completed-job stats use the set’s size. [Commit and logging](/home/risan/code/context-knowledge/.claude/worktrees/judge-invalid-decisions/src/store/jobs.rs:1546)

Read-only review; no tests, builds, network commands, skills, or file changes. The reported 1,271 passing tests and clean clippy/fmt were not rerun.

VERDICT: merge