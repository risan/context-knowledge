Round 1 findings **1–8 and 10**, and all **five round 2 findings**, are resolved by the revised text. The prompt-budget fix still has an uncovered boundary. No Blocker findings.

1. **Major — Metadata refresh and reference-count lifetime remain undefined after backfill.**

   [R3–R5, brief.md:32](/home/risan/code/context-knowledge/.works/record-repo-scope/brief.md:32) define upload ranking and one-time backfill completion, but do not specify whether subsequent uploads rank repositories across the whole session or only newly read calls. Nor does AC5’s “second run sends nothing” distinguish an unchanged source from one that later touches another repository.

   This matters because collection resumes at the saved offset ([collect/mod.rs:631](/home/risan/code/context-knowledge/src/collect/mod.rs:631)) and reads incrementally ([collect/mod.rs:689](/home/risan/code/context-knowledge/src/collect/mod.rs:689)); saved positions currently contain no repository counts ([state.rs:47](/home/risan/code/context-knowledge/src/collect/state.rs:47)). Existing append tests verify turns, without checking newly touched repositories ([tests/collect.rs:180](/home/risan/code/context-knowledge/tests/collect.rs:180)).

   **Brief fix:** Add to R3/R5: “Reference counts and first appearance cover the session’s complete readable history, independent of chunk and run boundaries. Source growth refreshes the bounded identity list even after backfill completion. An unchanged, successfully delivered source needs no further metadata delivery.” Extend AC3/AC5 with backfill → append a call touching B → collect → extract, asserting B is offered, old turns are not resent, and ranking matches collecting the same source in one run.

2. **Major — AC6 cannot guarantee that 20 accepted maximum-length identities fit the minimum budget.**

   [AC6, brief.md:47](/home/risan/code/context-knowledge/.works/record-repo-scope/brief.md:47) requires 20 maximum-length escaped identities, complete input within budget, and extraction progress. However, canonicalisation permits 300-byte identities containing non-whitespace control characters ([repo.rs:3](/home/risan/code/context-knowledge/src/repo.rs:3)). Such characters expand to six characters each in JSON: twenty distinct accepted identities containing roughly 280 `U+0001` characters each exceed **33,600 characters before instructions or turns**. The supported minimum is 32,000 ([config.rs:1382](/home/risan/code/context-knowledge/src/config.rs:1382)).

   Trimming summaries, titles, and turns cannot make that offered list fit. Current budgeting saturates the remaining room at zero ([prompt.rs:219](/home/risan/code/context-knowledge/src/extract/prompt.rs:219)); accounting alone does not resolve the conflict.

   **Brief fix:** Add to R3/R6: “Extraction offers the longest prefix of R3’s order, up to 20 identities, that permits the complete rendered prompt and a progressing turn piece to fit the provider budget. Summary/title trimming applies before shortening the list. R7 snapshots the resulting list.” Split AC6 into an ordinary escaped-identity case retaining 20 choices and a control-character case asserting deterministic list reduction, complete-input fit, and progress.

VERDICT: revise