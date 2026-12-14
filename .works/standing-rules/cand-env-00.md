## Accounts and cloud
- Put new warehouse EC2 in legacy AWS account 6605, not in FrogSlayer's 174302434163. — ids: n52wax3dv1 — scope: global — why kept: third-party account boundary
- Use AWS profiles jbw, jbw-prod (174302434163, us-east-2) and jbw-test (351478076550); prod and test are full admin. — ids: 2y0vfsdvhe, 1g62xq9syx — scope: global — why kept: wrong profile risks prod changes

## Network and machines
- Reach prod databases through Tailscale subnet routers (jbwprod advertises prod DB subnets); approve new machines in the tailnet. — ids: n52wax3dv1, mtn4z384ez, 6gjw00qt3r — scope: global — why kept: DB access route and tailnet approvals
- jb-admin-api runs on AWS EC2 us-east-2 behind Cloudflare and stays on AWS, never Railway. — ids: 9cq5383npa, b5rdcmts79 — scope: jb-admin-api — why kept: wrong host wastes debugging time
- Warehouse data flows canonical prod → sasi-nuc13b mirror → sasi-nuc13c (jb-data-sync) → Neon jb_dwh. — ids: 0a2m4cb8qq, x2rsjnh7gs — scope: global — why kept: data route known only by word of mouth
- NUC13C runs the nightly export and is unreachable, so that code cannot change. — ids: bm6j6shv0g — scope: global — why kept: unreachable machine blocks code changes
- Treat container sqlserver (127.0.0.1:14331, about 40 local stacks) as shared: read canonical read-only, never prod. — ids: b5w6y4ng5s, gm77p5y2fz, 73c9rzvbfk, ej6wsnc80y, ts99k4q1a2, 1ww8cqp5bp — scope: global — why kept: prevents prod writes and shared-DB damage
- Never bind or touch port 7878 (a real server may run there); never leave a long-lived server running. — ids: 2ye1dhffae, bvpbc1shv4 — scope: global — why kept: a real server may hold that port
- Fly region ord is deprecated; provision North American machines in iad or sjc instead. — ids: kbbx66q400, apxahavebb, yqjgt9t4r0, qp3qxfq1hp, yddragf9jq, 9528pqd8r3 — scope: global — why kept: failed deploys waste an hour

## Tools and CLIs
- Use the `cf` CLI with the jbw profile, not wrangler. — ids: 31rq4tgraa — scope: global — why kept: old CLI; profile support needed
- Run `php -l` and pint through the `sku27box/meus-api:box` Docker image; the host has no PHP. — ids: vf02geg5ge — scope: meus-api — why kept: no PHP on the host
- jb-mcp deploys through GitHub Actions; the local flyctl cannot access the work organization. — ids: eednserpgq, 1mgdmkb3e5, t2hxefeyxc — scope: global — why kept: local deploy path is blocked
- Do not try to register custom MCP servers on a workspace Gemini account; it is not allowed. — ids: 34x36yhky7 — scope: global — why kept: workspace policy blocks custom MCP

## Repos and ownership
- Target APIs and old OEM sites at frogslayer-dev; main is Risan's branch and Vue frontends stay on it. — ids: hmcb00j9pn, 6cej6tda9p, qt1gd3987s — scope: global — why kept: wrong branch strands the work
- Do not change granite; only FrogSlayer deploys it, through their ADO pipeline. — ids: 1y8bv98rad, zgcy1v9gf2, gzm5qwehr2, jc04t20hp2, mzmrmpbhcj, vk4yf4zwgh, ped82g50t0, 16rcqgv9s6 — scope: global — why kept: FrogSlayer-only ownership of granite
- Do not contact FrogSlayer or change or comment on their PRs; build on their local refs. — ids: 4etze0nf9f, pm7e51zbky, m60pnbtycv, je22r12nsa, pqnt41gxxb, xt97qrnv7x — scope: global — why kept: vendor boundary; avoid conflict
- Never change ECS; jb360-sync runs locally and ECS keeps the same jobs. — ids: hbrggzczdn — scope: jb360-sync — why kept: protects live scheduled jobs
- Read reference PHP with `git show origin/frogslayer-dev`; never switch branches or modify those checkouts. — ids: y4hskfq182, vcq52gwz7k, wf66j8sm1h, fv72362bzm, 5nwpf3yznx, pqp8ew7ysc, 764cnt4vf2, 3zg2xzjv4s — scope: global — why kept: prevents destructive branch switching
- Do not replace the existing Laravel APIs until FrogSlayer is gone for good. — ids: 5df6nb7ne4 — scope: jb-canada — why kept: avoid rebuilding what FS replaces

## People and process
- dev@jbwarranties.com is Sasi's personal top-level admin account; never treat it as shared. — ids: f4g8k38dg9 — scope: global — why kept: shared top-level admin account

## Business rules
- Prefer data-only fixes in jb-public-api; FrogSlayer charges extra for code or schema changes. — ids: 31y7m4dzrg — scope: jb-public-api — why kept: FS bills extra for code or schema changes
- Deactivate retired SKUs rather than deleting them; leave unpaid saved drafts untouched. — ids: wn381dgjy2, ddvtvckbce, nknft8n3gg — scope: global — why kept: deleting SKUs breaks saved drafts
- Do not work on app:jb360-autocharge; it is never scheduled and will never be used. — ids: 0ze1zgw1sv, hw8dw8vydp, bk64yfa3zm — scope: jb-admin-api — why kept: dead job; avoids wasted work

## Working style
- Never use `bash -x`, `set -x` or any trace mode; a traced script leaked rig secrets. — ids: yxyrcrb3z0, mhngjsrstt, rq0f1yqt9b, kd98krgmsp — scope: global — why kept: trace leaked real secrets
- Never run `kill` with a negative pid or 0/-1; procps-ng reads it as kill(-1). — ids: 1x1111egzd, 7gmy2njvf0, aa1xx7g36n — scope: global — why kept: past run killed every user process
- Treat the rig database as production data: never print real rows, identities.json or difference blocks. — ids: 8d4xjghx6r, jxgatrgpwe — scope: jb-api — why kept: real customer data exposure
- Never stop or touch containers you did not start; sqlserver is shared by about 40 local stacks. — ids: q4f6z6dcfb, 425empkxps — scope: global — why kept: shared containers feed 40 stacks
- Never regenerate rig/.env.rig or rig/identities.json, and run one rig user at a time. — ids: 0zk7ra8rme — scope: jb-api — why kept: regeneration loses rig identities

## Other
- Keep jb-auth cookies host-only; third-party apps on *.jbwarranties.app (deep-wiki, n8n, coda) must not read them. — ids: f3j5xyxcz2 — scope: global — why kept: cookie leak to third-party apps

## Unsure
- jb-infra tooling: OpenTofu (21bp89n55b) versus Terraform 1.17 (fk4203e1s5) conflict; could not decide.
- Code freeze on jb-admin-api and jb-public-api (erwsk25xrz, 8hc9rh6fq6): real but temporary state.
- Plan reviews are read-only, no rig/DB/cargo (qwaq7n7v2s, v94ya7s9hb): looks like a task-mode rule.
- mesca staging writes hang; run prod with WORKERS=2 alone (qq1qvnvq60): may be a temporary workaround.
- mesca test never clicks Purchase (w62ky24c1h): likely encoded in the test itself.
- gh repo delete blocked by missing delete_repo scope; delete in the UI (r6vqd63mje): account limit may be fixed.
- Docker network collided with a Tailscale route in policy table 52 (4c6kq54xj4): one incident, no lasting fix stated.
- Sending session text to DeepSeek/OpenCode Go is acceptable (2m746nct6y): data-sharing decision with unclear scope.
- jb-stack prod1/prod2 decommissioned (9hf8z2za8b): machine state, conflicts with the WWW01 note.
- Cloudflare R2 Account API tokens visible only to Super Administrators (pne4efxch3, 9b2a6gh63h): documented behavior, low cost.
- Keep the card→ACH fallback unless Sasi says otherwise (zvyjmnkm73, 0vyz8dqyej): product default, may be temporary.
- ACH return email goes to the payer, not the invoice owner (1z9dye4dyj, vxksdt5phh): decision from one brief.
- jbamember website code is never compiled before production (fxg7e53c0a, 8a7tgbm7tk, 4y1f5mbnw9): build fact, may be documented.
- A $0 price does not hide a SKU; only NULL/missing does (ch3mcdgk9p and duplicates): pricing semantics read from code.
- Treat my statements as fallible and correct my assumptions (r5hdbdsene, sqrx3nzsx1): rationale for search ranking, not a clear rule.
- Keep replies concise and easy to copy-paste (jssrja0z8e): tied to one task, not clearly lasting.
- Leave jb-notify on Fly; it still reads the old read-only DB (a5p8ppr962): owner says "I think", reason uncertain.
- jbw-apps is an empty console cluster; jb-infra owns a new jb-apps cluster (zm60xx8dfs): infra state needing owner approval to remove.
- New warehouse reader logins must join an existing role because loader.env is on an unreachable office PC (2xvpv2n3mf): access workaround, may change.

lines read: 915, candidates kept: 29
