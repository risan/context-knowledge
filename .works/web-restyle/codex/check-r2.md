All five follow-ups are addressed. No remaining findings in this round’s scope.

- **Form ownership:** [tests/web.rs:1029](/home/risan/code/context-knowledge/.claude/worktrees/web-restyle/tests/web.rs:1029) restricts each assertion to its action’s form. Moving a checked hidden field before the opening tag or after `</form>` excludes it from the slice, causing `input_value` to panic. Coverage includes correction, confirm, retry, restore, edit, both revert forms and the diff picker.
- **Size evidence:** the plan now records STYLE **5,822 bytes**, final response **27,529 bytes**, ratio **1.538**.
- **Invariant 7 and D6:** the plan explicitly records both justified corrections: conflict placement before the aside, and tooltip attributes on the cells only.
- **Offline seeding:** [tests/web_demo.rs:169](/home/risan/code/context-knowledge/.claude/worktrees/web-restyle/tests/web_demo.rs:169) now states the constraint and explains the expired-lease race.

Read-only inspection only; tests were not run.

**Verdict: the five round-one follow-ups are resolved; sign-off stands within this re-verification scope.**