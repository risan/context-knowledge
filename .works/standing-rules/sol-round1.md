NEEDS CHANGES

Checked 25+ rules with `rg` against the TSVs and searched for omissions. No files changed. No secret values found in the draft.

- **Blocker — B, Portal tests** (`7a1tnh8g8e`): my source lookup exposed its plaintext shared password in the transcript. Rotate that password and redact the source record. The draft omits the value.

- **Major — A30–31** (`hx2c6qhvnw`, `nyw67tka19`): “we own app code” conflicts with “no code changes in FrogSlayer-owned repos.” The latter includes APIs/frontends in its evidence. Separate ownership from dated freezes; list precisely which repos remain prohibited.
- **Major — A30** (`b7p334e2j5`, `tbk97nyws3`): “every database” globalizes the canonical-stack ownership decision. Scope it to FrogSlayer/Sasi-managed databases; their DB review process does not govern unrelated projects.
- **Major — A32, A37, C2** (`je22r12nsa`, `8ykvp7c500`, `aaebw3wzbb`): a 2027 no-contact freeze becomes permanent, conflicting with “ask them” and the Canada briefing instruction. Preserve project-specific restrictions and identify the communication route.
- **Major — A57** (`r7z4nmynqz`, `2e3h6263sp`): cited quotes explicitly permit generated photos if convincing. Replace the blanket generation ban with the supported appearance requirement; distinguish any stricter project policy.
- **Major — A16** (`cx6dprenb5`, `ahb4zyvhjj`): “never read” root env files conflicts with “parse it as text.” State separately: prohibited files remain unread; permitted env files are parsed without execution or value output.
- **Major — A38–39, C3** (`vc00fpz0t5`, `qbq9xyar5e`, `h2e3d13g0a`): lab restrictions become universal despite explicit production test-account authorization. Separate lab rules from specifically authorized prod smoke runs. C3’s quote mentions **payments**, not merely agreements.
- **Major — A53** (`vgkkgcxynx`, `0ze1zgw1sv`): evidence prohibits running auto-charge; it does not prohibit working on its code. Remove “or work on.”
- **Major — A61** (`mrh5675dst`, `r7jhbpef84`): “unless you think it’s needed” becomes mandatory workflow skipping triggered by a phrase. Preserve the stated discretion.
- **Major — A64** (`bkay602h6a`, `x2964wvkh5`, `084w7pw02z`): task-specific review restrictions become universal; cited output orders also disagree. Make these defaults subordinate to the current review request, and scope execution bans to the relevant review/planning mode.
- **Major — A65, C4** (`6j9e2aspgm`, `m3a0mz02wf`): the release-age exception is already explicit, including precedence over “latest.” Record it as a repo exception; reconcile the differing repo names before assigning it.
- **Major — A19, A23, A28–29** (`s73nef643y`, `d2qn0f4enw`, `b5w6y4ng5s`, `g0rbkpatne`): “this WSL,” localhost ports, shared containers and disk fullness are machine-specific. Name the machine and make transient observations dated.
- **Major — A22** (`7f6k0a09we`): a particular Docker-network workaround becomes a subnet mandate everywhere. Scope it to the affected host/network and require avoiding its routed range.
- **Major — A10, A27** (`2xvpv2n3mf`, `bm6j6shv0g`): current unreachability becomes permanent inability to change code/grants. Retain the operational restriction while unreachable; remove timeless claims.
- **Major — A13, A17** (`eednserpgq`, `34x36yhky7`): tentative local CLI access and one workspace-account failure become permanent platform rules. Move to dated repo/environment notes; A13’s quotes do not establish GitHub Actions deployment.
- **Major — A33–34, A44** (`hmcb00j9pn`, `y4hskfq182`, `f3j5xyxcz2`): branch targets, reference-checkout procedures and jb-auth cookie configuration belong with the affected repos. Preserve shared ownership/security intent globally where useful.
- **Major — A58** (`tz3sss5xzs`, `h39fyzqrge`, `yhqvb4n22j`): ck UI preferences and specific JB library choices become requirements for every UI. Separate personal design preferences from repo/component constraints.

- **Minor — A1, A18, C8**: cited IDs `fp0vmeyxv4`, `vx1sjbdd7q`, `a6ezmxr7w4` are absent from all three supplied TSVs. Supply or replace them.
- **Minor — A43** (`pva712n30j`, `6q3tm3rqrn`): the quotes establish “not the whole domain”; the exact four-person policy appears only in record summaries. Verify and name the allowlist rather than “three named staff.”
- **Minor — A33 / B jb-admin-api; A30 / A36** (`pkcyzq16k0`, `hx2c6qhvnw`): branch targeting and minimal app-change requirements repeat. Keep one authoritative scoped statement.
- **Minor — A65** (`zxs9qg2x67`): omitted requirements include exact pins/digests where practical and flagging end-of-life dependencies. Restore those qualifications.
- **Minor — C5** (`fk4203e1s5`): the repo-specific quote explicitly chooses Terraform and latest releases. Resolve the tool choice; “1.17” is not supported by that quote.
- **Minor — C6, C9, C15** (`1dv817ps3t`, `0vyz8dqyej`, `a5p8ppr962`): evidence settles the scoped decisions: final 2027 prefixes, retain fallback unless Sasi changes it, and do not move jb-notify. Uncertainty about duration/reason does not erase those instructions.
- **Minor — C18** (`8m7fq0yjkh`): same-account service binding is an established technical constraint, not an owner choice. Put it in repo deployment documentation.
- **Minor — C11** (`r5hdbdsene`): the quote concerns memory/search handling of corrected assertions. It does not independently establish a global conversational preference.

- **Major — Gap near A24** (`rv6p3fnzsj`): add rog-lan’s AWS role-profile chaining through `jbw`; separate logins for `jbw-prod`/`jbw-test` are the wrong procedure.
- **Major — Gap near A21 / C16** (`f607tm2czr`): preserve the narrow per-user prod SQL grant restriction; do not reopen the developer-wide rule. An authorized tailnet admin applies it.
- **Major — Gap in B, SKU lab** (`7d9e0zx6rr`): preserve the explicit prohibition on recreating `canonical_parity_pristine`; regeneration invalidates its evidence context.
- **Minor — Gap near A46 / C13** (`z5d19y5d0x`, `sk043mxam5`): record that DeepSeek billing belongs to Sasi’s account, and the explicit “no Ubuntu on the NUC” constraint independently of the undecided remote-dev proposal.