NEEDS CHANGES

Blocker: None identified in this review.

Major findings:

- **A31–32 / C1–2 — round-1 issue remains unresolved** (`hx2c6qhvnw`, `nyw67tka19`, `pkqdm2462v`, `xyxetr8fea`): ownership and PR style are clearer, but current code prohibitions remain questions in Part C. **Fix:** retain the dated repo freezes until explicitly lifted; state that app ownership does not authorize changes.
- **A34 / C4 — round-1 issue partially fixed** (`je22r12nsa`, `8ykvp7c500`, `aaebw3wzbb`): the SKU no-contact restriction is correctly scoped, but “ask them” remains active while the sender is undecided. **Fix:** direct unresolved disagreements to the owner until the communication route is chosen.
- **A35 / C3 — round-1 issue partially fixed** (`h2e3d13g0a`, `qbq9xyar5e`): A36 now correctly scopes lab restrictions, but A35 still universally prohibits production tests despite explicit test-account smoke authorization. **Fix:** preserve specifically authorized production smoke runs separately from lab rules; do not extend that exception to migrations.
- **A9 / B, jb-notify — conflicting instructions** (`f9ahhv5ajh`, `a5p8ppr962`): A9 permits only Neon/D1/MotherDuck readers on Fly, while B keeps an old-database reader there. **Fix:** state the named `jb-notify` exception and its read-only restriction.

Minor findings:

- **A57 — residual scope overstatement** (`tz3sss5xzs`, `yhqvb4n22j`): density is supported as a personal preference; light-only instructions concern ck and specific artifacts. **Fix:** scope light-only accordingly, or obtain confirmation that it is a global default.
- **A1 / A17 / C6 — unresolved source references** (`fp0vmeyxv4`, `vx1sjbdd7q`, `a6ezmxr7w4`): these round-1 missing IDs remain absent. **Fix:** replace them with supplied supporting records or remove the references.

All other round-1 Majors are addressed. Spot-checked A2, A11, A16, A18, A21–24, A28–29, A31–36, A51, A56–58, A61, A64, and affected Part B entries against the TSVs.

Read-only; no files changed or secret values printed.