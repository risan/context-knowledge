GUARD: Do not load or use any skills. Do not write, create or modify any file. Use read-only commands only (cat, sed, grep, rg, ls, git log/show). Do not run tests, builds or network commands.

Review the brief .works/judge-invalid-decisions/brief.md (repo root = cwd, main branch) as the tech lead who will sign it off. Round 3. It was rerouted to bounded-change (a plan follows). Earlier rounds: .works/judge-invalid-decisions/codex/brief-review-1.md and brief-review-2.md — check each is resolved, then review the whole brief again. Implementation choices belong to the plan; flag only behavior gaps.

Verify every evidence claim against the code (src/extract/output.rs parse_judge, src/extract/prompt.rs judge prompt, src/store/jobs.rs build_judge_items / submit_judge / final_check / MAX_REJUDGES / progress shape and its serde, job retry and set_failed). Check:
- Is the root-cause reading right? Any other reason the model would answer F<n> for finding n?
- Are R1–R7 sufficient and unambiguous; any requirement that conflicts with existing invariants (retarget, judged_against/judged_earlier, final_check rejudge, scoped candidates)?
- R7: will a stored batch with F<n> handles actually resume, given how batch/handles are persisted and rebuilt? What exactly happens on retry today?
- Is quick-change the right route, or does this need a plan?
- Missing acceptance criteria or Must-not-change items.
Rank Blocker/Major/Minor with file:line evidence and a concrete fix. End with "VERDICT: ready" or "VERDICT: revise".
