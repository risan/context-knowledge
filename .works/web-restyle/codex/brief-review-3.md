All eight round-1 findings and both requested round-2 fixes are resolved. No Blocker, Major, or CSP contradiction found. The synthetic fixture is feasible through existing Store APIs; AC6 now defines a measurable baseline and threshold.

1. **Minor — “Same” long-line wrapping is ambiguous.**

   **Evidence:** [brief.md:32](/home/risan/code/context-knowledge/.works/web-restyle/brief.md:32) requires long-line wrapping to render “the same before and after,” while R1 changes content width and font size. Current wrapping depends on the 64rem container and `.9rem` monospace text ([view.rs:18](/home/risan/code/context-knowledge/src/web/view.rs:18), [view.rs:28](/home/risan/code/context-knowledge/src/web/view.rs:28)). A builder could interpret AC5 as requiring identical wrap positions.

   **Fix:** Replace that checklist clause with: “Confirm preserved indentation, repeated spaces and blank numbered lines; complete long lines remain accessible without clipping or ellipsis. Automatic wrap positions may change with the redesigned width and font size.”

2. **Minor — The Conflict panel still lacks required visual verification.**

   **Evidence:** R4 explicitly redesigns Conflict, but [AC5](/home/risan/code/context-knowledge/.works/web-restyle/brief.md:32) neither seeds nor captures it populated. The panel renders conditionally and includes its own body table ([view.rs:558](/home/risan/code/context-knowledge/src/web/view.rs:558), [view.rs:567](/home/risan/code/context-knowledge/src/web/view.rs:567)). Existing tests check content and the fragment ID, not appearance ([web.rs:945](/home/risan/code/context-knowledge/tests/web.rs:945)).

   **Fix:** Add to AC5: “Include a conflicting record pair with a populated Conflict panel and whitespace-rich counterpart body; capture that panel before/after and include it in the whitespace checklist.” Existing seeding demonstrates this without providers ([web.rs:909](/home/risan/code/context-knowledge/tests/web.rs:909)).

VERDICT: revise