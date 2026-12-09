Reviewed main at `1fbeb2b`. **Two Major findings and one Minor; no Blocker.**

1. **Major — A self-copy match does not establish `new`.**  
   [brief.md:19](/home/risan/code/context-knowledge/.works/judge-self-match/brief.md:19) makes both `same` and `changed` self-references valid `new` decisions. But `new` means no eligible candidate states this fact or a version of it ([prompt.rs:41](/home/risan/code/context-knowledge/src/extract/prompt.rs:41)). Recognizing the finding’s own text elsewhere proves nothing about its actual candidates.

   The model could have copied the wrong handle, attached another finding’s decision to the wrong index, or stopped at the identical text without evaluating legitimate candidates. `changed` against an identical copy is especially inconclusive; the supplied answer contains only `same` examples.

   This affects stored knowledge: `New` creates a separate record, `Same` adds evidence, and `Changed` enters replacement/conflict handling ([merge.rs:256](/home/risan/code/context-knowledge/src/extract/merge.rs:256)). Exact matching does not protect paraphrases: `same_claim` requires identical title and body, among other fields ([model.rs:367](/home/risan/code/context-knowledge/src/model.rs:367)). AC2 therefore bypasses #16’s retry budget and fallback accounting without establishing a valid semantic decision.

   **Fix:** Keep AC1’s prompt clarification, but leave self-copy answers invalid under #16: retry, count them, and use the existing fresh-submit fallback after three invalid answers. Revise AC2/AC4 accordingly. Any immediate conversion to `new` needs an explicitly accepted quality tradeoff, rather than being described as interpretation of a valid answer.

2. **Major — The evidence does not contain the target mappings needed to verify the claimed cause.**  
   [brief.md:13](/home/risan/code/context-knowledge/.works/judge-self-match/brief.md:13) asserts that all six foreign handles resolve to their answering finding. However, [job11-handles.json:1](/home/risan/code/context-knowledge/.works/judge-self-match/job11-handles.json:1) stores only handle strings grouped by candidate-list owner. It contains neither `Target` values nor candidate text.

   Together with [job11-answer.json:1](/home/risan/code/context-knowledge/.works/judge-self-match/job11-answer.json:1), this verifies 19 decisions, seven handle-bearing answers, six foreign handles, and those handles’ placement under later findings. It cannot verify five of the six asserted self-targets. `S1` under finding 1 can be inferred to target finding 0 because construction excludes indices greater than or equal to the owner; later owners permit multiple possible targets ([jobs.rs:521](/home/risan/code/context-knowledge/src/store/jobs.rs:521)). Handle numbers are sequential allocations, not finding identities.

   **Fix:** Supply the captured claim’s `Listed.handles` pairs with serialized targets and enough prompt content to check the identical-text claim. Distinguish a rebuilt replay from the original failing submissions. Until supported, label the self-copy explanation—and rejection of the pre-#16 hypothesis at brief line 14—as hypotheses.

3. **Minor — AC4 does not exercise the boundaries introduced by AC2.**  
   [brief.md:21](/home/risan/code/context-knowledge/.works/judge-self-match/brief.md:21) covers two fresh-looking `same` cases only. If normalization remains, add cases for `changed`, duplicate entries containing a self-copy answer, and record/earlier-candidate staleness with retarget active. Explicitly require unchanged cumulative counts, no new fallback statistic/log, and retarget retention while stale.

   These outcomes follow from the current parser’s duplicate rejection ([output.rs:323](/home/risan/code/context-knowledge/src/extract/output.rs:323)) and submit ordering ([jobs.rs:1867](/home/risan/code/context-knowledge/src/store/jobs.rs:1867)). “Applied like any valid `new`” is compatible with those mechanics, but AC4 does not verify them.

**AC assessment:** AC1 is clear; AC3 preserves the intended rejection boundary; AC5 is supported by construction. AC2 is mechanically implementable but semantically unsafe as justified, and AC4 is incomplete for that exception. No files changed; no tests, builds, skills, or network access used.

VERDICT: revise