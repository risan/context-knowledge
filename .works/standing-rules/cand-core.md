## Accounts and cloud

- Never create, change or delete AWS resources; the AWS account is not ours to modify. — ids: c38da7m5fs, j4y3eyvr6j — scope: global — why kept: third-party account, real damage
- Never use borrowed logins against FrogSlayer's canonical prod; Sasi's own NUC is exempt. — ids: hnezqt89h4 — scope: global — why kept: credential boundary, security

## Network and machines

- Never stop or change containers you did not start (sku27box-*, sqlserver, sku2027-mailpit belong to others). — ids: 69epd9acp5, c9cqzf7rd0, fm4a5vtbrn, kyynzes56w, qzrhn32g6g, 1k38xgsjgh, j0fs0d55d7, n2z0tyashq, mdn233ezj9, 426asjakke — scope: global — why kept: breaks other sessions' rigs
- Never start containers or SQL Server on the laptop (rog-lan); it stays idle on purpose. — ids: 4wpqb7dkj6, pn1ver9qn6 — scope: global — why kept: owner explicitly keeps laptop quiet
- The NUC13C is my remote dev PC and hosts internal tools; never install Ubuntu on it. — ids: cej2wvjzsn, sk043mxam5 — scope: global — why kept: machine role, wrong OS costs reinstall
- Delete build output, temp dirs and DB copies when done; the WSL C: drive is nearly full. — ids: g0rbkpatne, h7jskf3s2z, 8gg6d6rm3y, s0rdm0napz, nfwdvx0wv5, z2nv03v5qr, 9t07tgjhnh, gkswqy3pw2, dbddbxhxea — scope: global — why kept: disk fills, owner repeats it
- Never bind or touch port 7878; a real server may be running there. — ids: r6xtn10k7h — scope: global — why kept: reserving a port is invisible in code
- Wrap every build, test or server run in `timeout 600`; benchmarks may use 5400. — ids: 26gykr64f2 — scope: global — why kept: hung commands block sessions

## Tools and CLIs

- Do all Cloudflare work with the `cf` CLI and the `jbw` profile; never use `wrangler`. — ids: wa7znj578k, wsb3sgze5y, az178f31qy, 45epggjgm1, w22ng4ynva, 1r7gs7n3z0, 4386nyy9b7, ad00ydjxbg, 6x9js3q43a, 5c1pnm8b4h, 6yvy0m12k2 — scope: global — why kept: owner's stated tool, repeated often
- Check for an installed CLI first and use headless Playwright; never drive my own browser. — ids: n8by35dj81, 0y3s3een0c, vkmpbx5x4y, 9jc2snyxm8 — scope: global — why kept: browser hijack angered owner
- Never bypass bot checks; for unattended runs, mark Cloudflare or click-and-hold pages and skip. — ids: 2tp0r0hh1v, 8e0eqxyk4q, hpjg6x1d6c — scope: global — why kept: compliance, other agent rejects shortcuts
- Share long SQL or code as secret GitHub gists instead of pasting it in chat. — ids: djemavqvaw — scope: global — why kept: owner asked; chat flooding
- Build JB app screens from the jbandassociates/jbw-ui library; use JSelect for multi-select. — ids: 4g0pb0nh9q — scope: global — why kept: house UI library, not in app code

## Repos and ownership

- Make no code changes in FrogSlayer-owned repos or schema changes in canonical; ask me before large prod SQL. — ids: d8x4382xya, qxqbtcx0ch, nyw67tka19, vn61cw5f3g, f79jjrss66, gk4dcyspr6, qn69mh37kf, svcvvj8g39, vzxf1gpfvx — scope: global — why kept: they bill and resist changes
- Do not edit the live jbwarranties.com HubSpot site; build separate stacks instead. — ids: dnn7jxjn7q, gtsbkpbfcv, w3t1eadw1d — scope: global — why kept: Sasi forbade it, real site
- Run tests and migrations only against a copied database, never against production. — ids: vc00fpz0t5, c8jg2gg2nv, f65rhht0a6 — scope: global — why kept: prod damage; can't be inferred
- Keep all dependencies at their latest release; major bumps are fine with a written upgrade guide. — ids: fyxtevwg9t, hq57tdytyg, 249f0raz46, 5v9h8jzc7h — scope: global — why kept: owner's standing dependency policy
- Update jb360-sync's CHANGELOG for every change and every release. — ids: 20a5tmeyk5, 7w644xyshc — scope: jb360-sync — why kept: release habit, not in code
- Port the Laravel flows as they are unless PHP is clearly buggy or worse. — ids: 12yker258z, 3hgv0z4qn0, 4fk8640f0h, 99d8e5q30f — scope: jb360-sync — why kept: parity is an owner decision

## People and process

- Write docs and reports for Sasi in plain English, short and bulleted; he follows them literally. — ids: p4ea71ekhz, nyh735rqmt, 789a6ecbkd, xnrmskaq87, zgnvsj6nq5, jgpnh2m119, fq2ew33z1v, a6xmw6kn9y — scope: global — why kept: ESL manager, repeated rework
- Write PR text in plain ASCII, short active sentences, only this PR's changes. — ids: ekkvt2am53, m1tfa20vqn — scope: global — why kept: audience is ESL, repeats every PR
- Review rounds are read-only; lead with GO/NO-GO, then Blocker/Major/Minor findings with file:line and a fix. — ids: bkay602h6a, njbe45p9cj, 6zgevthc3r, 6g8hpzc5ct, x2964wvkh5, xyqkab5pmm, ptst8yhhm9, 87h5yvkwe2, d1tg1q5zhm, 084w7pw02z, f50hwt8x6j, tgj49drbeq, 2m2z7w1159, bzwd5m5ahb, pbw35b69x1, 8a1z1t1hs7, sqhcq045z7, 88msqsm1q9, 6gg492cd5c, kny2aktsdt, c428n565n8 — scope: global — why kept: format the owner keeps restating
- When I say just get it done, skip the brief/spec/plan workflow skills. — ids: tzhxhb21mx, mrh5675dst, 1r8b4q39mk, asqx1ytt4h, r7jhbpef84 — scope: global — why kept: speed request, repeated
- Fix the root cause instead of shipping a branch with an open finding. — ids: 4pkns3vsh4, ejwww6ne40 — scope: global — why kept: owner rejects half-baked ships

## Business rules

- Never name Mitsubishi, Samsung or LG, or cite insurer ratings, in JB-brand marketing. — ids: esfh6d17ye, g2788bnx15, j424dns1cm — scope: global — why kept: separate OEM programs, legal risk
- Never take a real payment or send real mail from test rigs; PaySimple sandbox only. — ids: qbq9xyar5e, svej1nkqt6 — scope: global — why kept: real money and mail at stake
- Strip dealer names and street addresses from any dealer extract shared outside. — ids: ym0fnme5x6 — scope: global — why kept: PII leaving the company
- Qualify claim-speed and labour-rate claims: "past results, not a payment deadline"; state hours assumed. — ids: wfhgz1734c, 2warkdh2sj — scope: global — why kept: marketing compliance wording

## Working style

- For a read-only check, just run it; never end by asking whether you should. — ids: zw22zbmzj5 — scope: global — why kept: owner calls the question stupid
- Explain in plain language and keep artifacts short, numbered and free of jargon. — ids: wgp2w8sra7, 1gzm9xqndp — scope: global — why kept: "dumb it down", repeated
- Offer several naming alternatives and let me choose; never pick a name yourself. — ids: kdtdhs8cf4 — scope: global — why kept: owner rejected a guessed name
- Keep every design round as its own route or new draft; never overwrite earlier ones. — ids: ffeywy0g7m, 0w0fjbh3ra, rh064ts200, kpfr0xps0g — scope: global — why kept: owner keeps all rounds
- Back every proposed site change with proven marketing research or scientific evidence. — ids: zsr245yach, 8gep5f8kp8, gdnh7d58f3, p0x1kg92n7 — scope: global — why kept: copy pushback, repeated rounds
- Site photos must look like real full-frame camera shots, with no AI tells. — ids: 2e3h6263sp, 2xazbc4fza, r7z4nmynqz, 9q57zvbnc3, h2bqzpcym1 — scope: global — why kept: AI-looking images rejected repeatedly
- Make UIs information-dense: little whitespace, no over-rounded corners, light theme only. — ids: 99568fbckj, tz3sss5xzs, s42xs92497, 971pjkvash, 3cj3fvy1tz, g0bv5v84k1, mhrc76z619 — scope: global — why kept: owner's most repeated design note
- Test only important flows; keep the suite fast and reliable, with no trivial cases. — ids: 21t1pnvsp5, s25kt3xe64, qnw8xyapfs, v7jazpvp5x — scope: global — why kept: test philosophy, repeated
- Style dashboards and artifacts with jbandassociates/cloudflare-design-system, light theme only; report pages excepted. — ids: yhqvb4n22j — scope: global — why kept: "as usual" house styling

## Unsure

- Code freezes (jb-crm since 2026-12-07; jb-public-api and jb-admin-api) — ids: pkqdm2462v, xyxetr8fea, 1rzefna00h — real cost if ignored, but a temporary state that will expire.
- Sasi owns jb-admin-api issue #348; do no work on it — ids: pqqhfpc86r — lasting ownership, but tied to a single issue.
- Never edit the owner's existing CLAUDE.md or AGENTS.md — ids: dpgk6a8d0e, p6kf3s4ebg, w1ggpb87w9, xczqattc1c, zsp4x6a5rn — conflicts with maintaining four copies of the shared rules.
- Tailscale tags are named after the Fly app — ids: eyg9fnzkw7, mg16hpm0a5 — single naming remark, lasting value unclear.
- Dealer UI accepts dependency releases only after 14 days, except jbw-ui — ids: m3a0mz02wf — policy likely encoded in repo config.
- No recurring automated checks on my Claude account — ids: h10exe46jg, qsk7zaxs1c — may be a one-off refusal.
- Prod smoke runs may create real agreements with test accounts — ids: h2e3d13g0a — contradicts the no-real-payment rule; needs owner ruling.
- Lab must be one Lightsail instance behind Cloudflare Access, no other AWS resource — ids: e27b5twdcn, 0p8p75mk9n, 1k51zmgnsy — infrastructure decision for one project.
- Say "saved agreements that have not been paid yet", not "drafts", to Sasi — ids: bmxt9wn40r, x7tm1csv9y — wording fix, may be a one-time correction.
- PaySimple Indonesian-IP / US-Tailscale routing rule and the us-east-2 FrogSlayer account: not found in any record here.

lines read: 498, candidates kept: 37
