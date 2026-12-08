All eight round-1 findings are resolved in the revised text. No Blockers or CSP contradictions found. Two gaps remain:

1. **Major — Rendered body and diff whitespace is not explicitly protected.**

   Evidence: [brief.md:40](/home/risan/code/context-knowledge/.works/web-restyle/brief.md:40) preserves significant whitespace in edit redisplays, but omits its rendered appearance. Body, correction, and diff cells currently depend on [`white-space: pre-wrap`](/home/risan/code/context-knowledge/src/web/view.rs:28). Diff rows use that styling at [view.rs:629](/home/risan/code/context-knowledge/src/web/view.rs:629), while existing [diff assertions](/home/risan/code/context-knowledge/tests/web.rs:866) check HTML content rather than browser rendering. A stylesheet replacement could collapse indentation and repeated spaces while those assertions pass.

   **Fix:** Add to Must not change: “Preserve indentation, repeated spaces, blank numbered lines, and access to complete line text in record bodies, correction tables, conflict bodies, and diffs. R3’s single-line ellipsis applies only to records-list titles/snippets.” Extend AC5’s fixture/checklist with indented lines, repeated spaces, blank lines, and a long line, confirming their rendering before/after.

2. **Minor — Screenshot fixtures can leave important redesigned sections empty.**

   Evidence: [AC5](/home/risan/code/context-knowledge/.works/web-restyle/brief.md:32) requires sources, versions, and a consolidation run, but no links, correction jobs, or run changes. The resulting captures can show only “No corrections” ([view.rs:578](/home/risan/code/context-knowledge/src/web/view.rs:578)) and “No changes” ([view.rs:841](/home/risan/code/context-knowledge/src/web/view.rs:841)), leaving populated panels and actions visually unchecked. Existing fixture examples already demonstrate [links in both directions](/home/risan/code/context-knowledge/tests/web.rs:761), a [failed correction](/home/risan/code/context-knowledge/tests/web.rs:61), and a [run containing a change](/home/risan/code/context-knowledge/tests/web.rs:1489).

   **Fix:** Extend AC5: “The synthetic fixture includes incoming and outgoing links, a failed correction displaying Retry, and a consolidation run containing a change with operations, evidence, a diff link, and a revert action. Capture these sections populated.”

VERDICT: revise