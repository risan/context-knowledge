## Accounts and cloud

- Do not create resources in FrogSlayer's us-east-2 AWS account 174302434163; keep work there read-only. — ids: rzf1ha9wcn — scope: global — why kept: owner's own example, expensive
- Use the `jbw`/`default` AWS profiles for JBW's account 660537473428; `jbw-prod` is FrogSlayer's 174302434163. — ids: vzbps16pr8, y9c75qebkf — scope: global — why kept: prevents wrong-account actions
- Do not reuse or touch RDS `jbw-dwh1` without Sasi's approval. — ids: 5hw7929exn — scope: global — why kept: named resource, owner gate
- Run Cloudflare changes as `env -u CLOUDFLARE_API_TOKEN cf --profile jbw`; the JB_INFRA token cannot deploy Workers. — ids: 3zn5a98h3f, j4965tgekp, tkpw62j5ce, e7gnavqter, g16yzxdwdh, rkx8wg9ce8, x74ex22pgw, b1v1dcvxwy, d9x3b1nhwb, a76xxjw601, vf7pba133z — scope: global — why kept: home default is the personal account

## Network and machines

- PaySimple rejects non-US IPs with 403; route calls through a US Tailscale exit node such as jbw-www01. — ids: 77p08g5c3p, 8n75am0qy3, psaqywftv1 — scope: global — why kept: owner's own example, blocks payments
- JB prod hosts are reachable only over Tailscale; never ask to reopen port 22. — ids: x4enk7akwc, 4qsfth4afc, qgh5p0rvaw, re903q2a96, mn6e2pg3js, hbf40zb27r, ay29xatjj9 — scope: global — why kept: access workaround, don't undo security
- Run `tailscale set --accept-routes` on this machine to reach subnets behind Tailscale routers. — ids: 97gzkh3xdd, 7e1qvydzmm — scope: global — why kept: silent timeout until set
- Create Docker networks on 172.30.0.0/16, never 172.18.0.0/16, which Tailscale routes. — ids: 7f6k0a09we — scope: global — why kept: port hangs, hard to diagnose
- WSL sshd listens on port 2222, not 22. — ids: d2qn0f4enw — scope: global — why kept: remote access fails otherwise
- WSL runs its own tailscaled, so an exit node selected there routes only Linux, not Windows. — ids: s73nef643y — scope: global — why kept: wrong egress, wasted debugging
- On rog-lan, fetch over HTTPS with the `gh` credential helper; SSH to GitHub is not set up. — ids: c1mbvrjgxh — scope: global — why kept: fetch fails on that machine
- On rog-lan, start containers only to test, stop what you start, and set no restart policies. — ids: 103m1wkpq5 — scope: global — why kept: shared machine hygiene
- Never stop or restart the shared sqlserver container; only SELECT from it and keep 100 GB free on /. — ids: rxv2cbkr2z, pxbf51wyw5, 5kzw2n83ts, csncbfrsgv, 4favyvrhnn — scope: global — why kept: killed another session's long job

## Tools and CLIs

- Never `source` a .env file; parse it as text and print only key names. — ids: cx6dprenb5 — scope: global — why kept: command injection in values
- Do not use `codex exec review --base/--commit/--uncommitted` for plan verification; it cannot assert a read-only sandbox. — ids: 764mj69qbg, hy6mkf14fk — scope: global — why kept: unusable reviews for multi-repo plans
- In a shared worktree, build commits with the omp commit tool, never git add/commit -a/stash/reset. — ids: fpx3c9kawh — scope: global — why kept: other agents' changes get swept in

## Repos and ownership

- FrogSlayer and Sasi own all database changes; app repos change only app code, through an ADO item and DB review. — ids: tbk97nyws3, j8qwppv56c, b7p334e2j5 — scope: global — why kept: outside code, cross-repo ownership
- Wait for CI `verify` to pass before merging, not just before deploying. — ids: b4m778dhc4, d8a5jvnbkv, xhmcks9qez — scope: jb-auth — why kept: main carried unverified code
- Any PR changing charging code, including the shared Tx/Mssql layer, needs the owner's explicit approval. — ids: 6k0a7tykcm, 91j2xvtkje — scope: jb360-sync — why kept: money path, explicitly widened
- Build every screen from the @jbandassociates/jbw-ui components and justify any custom markup. — ids: h39fyzqrge, 0xxfeagved — scope: jbw-ui — why kept: standing design preference, two repos
- Keep the vendor name FrogSlayer out of jbw-e2e committed files; the vendor may read the org's repos. — ids: rfg3q2pj0w — scope: jbw-e2e — why kept: confidentiality rule with a reason

## People and process

- Get Sasi's approval before uploading a PII-bearing production database copy; otherwise request a scrub first. — ids: c8gm0q2pr1, 8ekz3zawdq, 7rew3cxaj7 — scope: global — why kept: PII gate, blocks the work
- Never start production access from an unattended or cron run; each run must serve a task the owner asked for. — ids: 3wbcs30933 — scope: global — why kept: standing prod-access safety rule

## Business rules

- Never fabricate dealer prices, ratings, awards, customer counts or testimonials; use only JB's own evidence. — ids: tqrxnbsax5 — scope: global — why kept: marketing liability, no source in code
- Use no AI-generated or AI-looking images; take photos from JB's own videos or Pexels. — ids: 6t7r228t9a — scope: global — why kept: owner brand rule
- Treat dealer and user email CSVs as internal-only; never publish them or paste them into shared artifacts. — ids: mkn8r2b8yx — scope: global — why kept: privacy of personal data
- Never add automatic retry to a charge POST; a retry can double-charge. — ids: 5b5cwm7q3x — scope: global — why kept: money, deliberate invariant
- Never run the JBW 2027 switch SQL on a real JB database; it targets the demo box only. — ids: hb9jn67e5z — scope: global — why kept: destructive if misapplied
- Never run `environment/` SQL against a server; it is a lab-only copy of the login. — ids: we6dhz7sr6, s2kba3bpk7 — scope: global — why kept: would expose or reset a credential

## Working style

- Pin the latest stable release of every tool and dependency, verified against the primary source. — ids: 13pzwtyjmb, zxs9qg2x67, k068ta4zrx — scope: global — why kept: standing owner rule, repeatable
- Decide follow-on questions yourself when they follow directly from an owner decision, and say what you decided. — ids: xvfhhnw1td, 6zqkwter7f — scope: global — why kept: stops repeated questions

## Other

## Unsure

- 6j9e2aspgm — jb-dealer-detail's 14-day minimum dependency release age: real policy, but partly readable from bunfig.toml and it works against the latest-stable rule.
- fpx… n/a; bzq? see browser relay: 81c6gjsc4a, 61xhc630xa, f139anyv3f — do not set `browser.relay true`: tool config detail rather than a repo or business rule.
- 8brewddj7r — Sentry new-project alert emails every active org member: recurring annoyance, but a one-time platform discovery.
- 1gghp4mz3g — no em-dashes in short site copy: copy preference for one site, may be narrower than it looks.
- 87sph0zf2a — explicit merge instruction per PR: lives in that repo's CLAUDE.md and overlaps the known merge rules.
- pkcyzq16k0 — jb-admin-api work happens on frogslayer-dev, main is stale: useful trap, but a state that could change.
- v2xnmp7xm2 — keep handoff prompts short and location-focused: generalizable, but arose from one rejection.
- h0adzf4b1z — never use objects created only by the dropped granite work: strong safety rule, yet tied to one abandoned project.

lines read: 534, candidates kept: 31
