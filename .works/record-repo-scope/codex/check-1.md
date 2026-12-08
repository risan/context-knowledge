Found **2 Major and 2 Minor issues** at `c79a269`.

1. **Major — Excluded-path identities can escape through ancestor fallback.**  
   **S5/S8, D2, R2:** [src/collect/scope.rs:314](/home/risan/code/context-knowledge/.claude/worktrees/record-repo-scope/src/collect/scope.rs:314). Exclusions are checked before finding the existing ancestor. With a symlink into an excluded repository and an unresolved suffix containing `..`, `PathForms` can fall back to the written path because `file_name()` returns `None` for a trailing parent component. Lexical normalization can hide the symlink, while ancestor discovery subsequently reaches the excluded repository and returns its identity.  
   **Fix:** Recheck exclusions against the resolved existing ancestor before git discovery, and against the discovered toplevel before returning an identity. Add a regression covering this combination; the current tests cover simpler symlink/`..` paths.

2. **Major — Offered-prefix selection measures a reserialized prompt.**  
   **S10, D9, R3/AC6:** [src/extract/prompt.rs:397](/home/risan/code/context-knowledge/.claude/worktrees/record-repo-scope/src/extract/prompt.rs:397). `extract_prompt` already returns rendered JSON. Passing that string to `json_chars` escapes it again, causing valid repository choices to be dropped. Using the control-character fixture, 15 choices plus a progressing one-character piece render to **29,266 characters**, but this comparison counts **33,548** and rejects them against 32,000. The maximality test repeats the same accounting error at line 1036.  
   **Fix:** Compare the rendered prompt’s character count, preserve the disabled golden behavior, and test maximality using the actual system and user strings.

3. **Minor — Completed-job title coverage is missing.**  
   **S10, AC6:** [src/store/jobs.rs:5795](/home/risan/code/context-knowledge/.claude/worktrees/record-repo-scope/src/store/jobs.rs:5795). Despite its name, `scoped_titles_come_from_earlier_parts_and_completed_jobs` creates only one in-memory finding and directly calls `claim_titles`. It creates no completed job, stored summary or stored record. Removing completed-job title loading would leave this test green.  
   **Fix:** Implement the promised completed-job → appended session → multipart claim scenario and assert both identical titles with their distinct scopes.

4. **Minor — Promised cross-part and final-revalidation tests were omitted.**  
   **S12, R8/AC8:** [src/store/jobs.rs:6206](/home/risan/code/context-knowledge/.claude/worktrees/record-repo-scope/src/store/jobs.rs:6206). `same_title_in_three_scopes_makes_three_records` submits all three findings in one part. It never repeats the same-scope finding in a later part or checks merged evidence. The promised `final_check_ignores_new_records_of_other_scopes` test is also absent; candidate-helper tests cannot detect a regression confined to final revalidation.  
   **Fix:** Add both planned scenarios, including the same-scope record retaining quotes from both parts.

No suites were run or files changed. R10 remains explicitly unexecuted in the build report and must still follow the planned post-merge rollout sequence.

**Verdict: Does not faithfully deliver the plan yet; fix the privacy leak, prefix accounting and missing regression coverage before sign-off.**

