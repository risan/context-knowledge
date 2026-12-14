# Standing rules — draft for review (v2)

Drafted 2026-12-14 from ck records, then reviewed by `sol` and corrected.
Each rule comes from something you told an agent, or from a memory file or skill you wrote.
Record ids are in hidden comments (`<!-- … -->`) at the end of each line, so each rule can be traced back.

**How to review:** for each rule, keep it, edit it, or delete the line. Part C lists the ones only you can decide.
Nothing is loaded into any agent until you approve.

Already in your CLAUDE.md, so left out: worktrees, `sol` reviews, model tiers, delegation modes, secret handling (no `set -x`, no printing secrets), the negative-pid `kill` ban, memory and container limits, merge rules, code style, Google Chat drafts.

"Home PC" means the WSL machine (`pc`). "Laptop" means `rog-lan`.

---

## Part A — Global rules (load in every session, every repo, every machine)

### A1. AWS and cloud accounts
1. AWS profiles: `jbw` / `default` = JB's own account 660537473428 (old Windows stack, us-east-1). `jbw-prod` = FrogSlayer's account 174302434163 (us-east-2, ECS cluster `jbw-prod`, canonical RDS). `jbw-test` = 351478076550. <!-- vzbps16pr8 y9c75qebkf pz7yxfd1dd 2y0vfsdvhe 1g62xq9syx fp0vmeyxv4 -->
2. On the laptop, `jbw-prod` and `jbw-test` assume a role from the `jbw` login. Do not log in to them separately. <!-- rv6p3fnzsj -->
3. Never create, change, delete or automate anything in FrogSlayer's us-east-2 account (174302434163). Read only. A human starts any prod database access. <!-- rzf1ha9wcn 4pscmjemtv s76p1n4kyp v7gkkpz7e0 qmtm6fp0v2 7rm9v8vg51 -->
4. New JB AWS resources (for example the warehouse EC2) go in JB's own account 660537473428, never in FrogSlayer's. <!-- n52wax3dv1 -->
5. Do not reuse or touch the RDS `jbw-dwh1` without Sasi's approval. <!-- 5hw7929exn -->
6. Never use borrowed logins against FrogSlayer's canonical prod. Sasi's own NUC is the exception. <!-- hnezqt89h4 -->
7. Never start prod access from an unattended or scheduled run. Every prod access must serve a task I asked for in that session. <!-- 3wbcs30933 -->
8. Never change the `jbwarranties.app` zone's URL normalization settings. They apply to every production host. <!-- 04249tkj00 tbzpczfk0e -->
9. An app may stay on Fly only if it reads Neon, D1 or MotherDuck, never canonical prod. The one exception is `jb-notify`, which stays on Fly and reads the old read-only database (Part B). <!-- f9ahhv5ajh -->
10. Fly region `ord` is deprecated. Put North American machines in `iad` or `sjc`. <!-- kbbx66q400 apxahavebb yqjgt9t4r0 qp3qxfq1hp yddragf9jq 9528pqd8r3 -->
11. New Neon reader logins join an existing reader role, such as `oem_reports`. As of Dec 2026 the grant scripts sit on an office PC nobody can reach. <!-- 4gfpzhv1zx 2xvpv2n3mf -->
12. Never change Sasi's Metabase. Staff reporting runs in its own Metabase on Railway. <!-- 3ah6ty3w57 -->

### A2. Cloudflare and other tools
13. Do all Cloudflare work with the `cf` CLI and the `jbw` profile, never `wrangler` (unless `cf` itself needs it). Run it as `env -u CLOUDFLARE_API_TOKEN cf --profile jbw`, because the `JB_INFRA` token cannot deploy Workers. <!-- w22ng4ynva az178f31qy 45epggjgm1 ad00ydjxbg 1r7gs7n3z0 wa7znj578k wsb3sgze5y 4386nyy9b7 6x9js3q43a 5c1pnm8b4h 6yvy0m12k2 31rq4tgraa x97xqfzp17 jb8ejd1j8z a2jhkk9fn3 3zn5a98h3f j4965tgekp tkpw62j5ce e7gnavqter g16yzxdwdh rkx8wg9ce8 x74ex22pgw b1v1dcvxwy d9x3b1nhwb a76xxjw601 vf7pba133z -->
14. For web pages, first look for an installed CLI, then use headless Playwright. Never drive my own browser. <!-- n8by35dj81 0y3s3een0c vkmpbx5x4y 9jc2snyxm8 -->
15. Never bypass bot checks. In unattended runs, mark Cloudflare or click-and-hold pages and skip them. <!-- 2tp0r0hh1v 8e0eqxyk4q hpjg6x1d6c -->
16. Never read `.env` or `.env.prod*` in a repo root; they hold real credentials. When a task needs another env file, never `source` it: parse it as text and show key names only. <!-- ahb4zyvhjj cx6dprenb5 -->

### A3. Network and machines
17. PaySimple returns 403 to non-US IPs (live and sandbox). Many dealer sites geo-block Indonesia the same way. Route those calls through a US Tailscale exit node, such as `jbw-www01`, or the WWW01 SOCKS tunnel. <!-- 77p08g5c3p 8n75am0qy3 psaqywftv1 vx1sjbdd7q mr9r5b5sk0 atq3nfj7tg -->
18. On the home PC, start the US exit node from Windows Tailscale, not WSL. WSL runs its own `tailscaled`, so an exit node set there routes only Linux traffic. <!-- s73nef643y atq3nfj7tg -->
19. JB prod hosts are reachable only over Tailscale. Never ask to reopen port 22. <!-- x4enk7akwc 4qsfth4afc qgh5p0rvaw re903q2a96 mn6e2pg3js hbf40zb27r ay29xatjj9 -->
20. Prod databases sit behind Tailscale subnet routers (`jbwprod` advertises the prod DB subnets). Run `tailscale set --accept-routes` first, or connections time out silently. <!-- n52wax3dv1 mtn4z384ez 6gjw00qt3r 97gzkh3xdd 7e1qvydzmm -->
21. To restore someone's prod DB access, ask a Tailscale admin (Sasi or FrogSlayer) for one narrow per-user grant. Never reopen the developer-wide rule. <!-- f607tm2czr -->
22. On the home PC, Tailscale routes 172.18.0.0/16. Create Docker networks outside that range, for example 172.30.0.0/16. <!-- 7f6k0a09we -->
23. On the home PC, WSL `sshd` listens on port 2222, not 22. <!-- d2qn0f4enw -->
24. The laptop (`rog-lan`, a ROG Flow X13) is on the personal tailnet and reaches the home PC as `pc` / `pc-kvm`. It uses HTTPS with the `gh` credential helper for GitHub, because SSH to GitHub is not set up. Batch SSH into one connection, because its firewall allows only 6 new connections per 30 seconds. <!-- 1nj2q61dzm hb6xwvc3e1 c1mbvrjgxh fp9nv07t4p -->
25. Keep the laptop quiet. Never start `sqlserver` or other containers on it on your own. Start containers only to test, stop what you started, and set no restart policy. <!-- 4wpqb7dkj6 pn1ver9qn6 103m1wkpq5 -->
26. Sasi's NUC is `100.113.170.2` on Tailscale (SSH, RDP and SQL open). Do not open RDP on it casually: Windows 11 Pro allows one session and signs the other user out. <!-- xb7r8m4p6k 3x3g2tpcg2 -->
27. Never install Ubuntu on the NUC. <!-- sk043mxam5 -->
28. Warehouse data flows canonical prod → `sasi-nuc13b` mirror → `sasi-nuc13c` (`jb-data-sync`) → Neon `jb_dwh`. As of Dec 2026, NUC13C runs the nightly export and cannot be reached, so its export code cannot change for now. <!-- 0a2m4cb8qq x2rsjnh7gs bm6j6shv0g -->
29. On the home PC, the `sqlserver` container (127.0.0.1:14331) is shared by about 40 local stacks. Never stop or restart it; read canonical only. Containers such as `sku27box-*` and `sku2027-mailpit` belong to other sessions. <!-- b5w6y4ng5s gm77p5y2fz 73c9rzvbfk ej6wsnc80y ts99k4q1a2 1ww8cqp5bp rxv2cbkr2z pxbf51wyw5 5kzw2n83ts csncbfrsgv 4favyvrhnn 69epd9acp5 c9cqzf7rd0 fm4a5vtbrn kyynzes56w qzrhn32g6g 1k38xgsjgh j0fs0d55d7 n2z0tyashq mdn233ezj9 426asjakke q4f6z6dcfb 425empkxps cmpkbc2w7p 54qjx63ks2 -->
30. On the home PC, delete build output, temp folders and database copies when done. The Windows C: drive (which holds WSL) was nearly full in Dec 2026. <!-- g0rbkpatne h7jskf3s2z 8gg6d6rm3y s0rdm0napz nfwdvx0wv5 z2nv03v5qr 9t07tgjhnh gkswqy3pw2 dbddbxhxea -->

### A4. FrogSlayer and the canonical stack
31. On the JB canonical stack, FrogSlayer and Sasi own every database schema, view, stored procedure and data change. Do not add database workarounds for missing objects or data. Ask me before any large prod SQL. <!-- b7p334e2j5 tbk97nyws3 j8qwppv56c hx2c6qhvnw c6q8bwwdkh wafcxz9ypr 4hyf91b4zn d8x4382xya qxqbtcx0ch vn61cw5f3g f79jjrss66 gk4dcyspr6 qn69mh37kf svcvvj8g39 vzxf1gpfvx -->
32. Owning app code does not by itself allow a change (see Part C item 1). Until I lift them, make no code changes in the frozen repos `jb-crm` (frozen since 2026-12-07), `jb-admin-api` and `jb-public-api`. When a change is allowed, keep the PR minimal: only what the agreed design needs, no refactors, no extra tooling. Put the ADO work-item number in the PR description. <!-- hx2c6qhvnw c6q8bwwdkh cgapghwm1t mc5a5k1zrv nyw67tka19 pkqdm2462v xyxetr8fea 1rzefna00h erwsk25xrz 8hc9rh6fq6 -->
33. Only FrogSlayer changes or deploys `granite`, through their ADO pipeline. <!-- 1y8bv98rad zgcy1v9gf2 gzm5qwehr2 jc04t20hp2 mzmrmpbhcj vk4yf4zwgh ped82g50t0 16rcqgv9s6 -->
34. Follow FrogSlayer's and Sasi's decisions unless one is clearly wrong. Then bring it to me; do not contact them yourself. <!-- 8ykvp7c500 c6q8bwwdkh -->

### A5. Production data, payments and privacy
35. Run tests and migrations only against a copied database. The only exception: prod smoke runs that I explicitly authorize, with the test accounts. That exception never covers migrations. <!-- vc00fpz0t5 c8jg2gg2nv f65rhht0a6 h2e3d13g0a -->
36. In labs and local tests, never take a real payment or send real mail. PaySimple sandbox is opt-in. Keep lab work off the production payment, email, Typesense and HubSpot providers. <!-- qbq9xyar5e svej1nkqt6 fpvazdchag y2mjkjj00a f9jyhn0tgy j22nj6t98t btg0x9smk4 2vbn9wj51b vhr9k5m4y1 nrazdwn9q8 bzz149eg4z kashzdjpax -->
37. Never retry a charge automatically. A PaySimple `/v4/payment` call is not idempotent, so a retry after a timeout can charge twice. <!-- w8sedctbty xk6y6nytc3 5b5cwm7q3x -->
38. Get Sasi's approval before uploading a production database copy with personal data. Otherwise ask for a scrub first. <!-- c8gm0q2pr1 8ekz3zawdq 7rew3cxaj7 -->
39. Strip dealer names and street addresses from any dealer extract that leaves the company. Dealer and user email lists are internal only. <!-- ym0fnme5x6 mkn8r2b8yx -->
40. OEM reports stay limited to the named staff allowlist. Never open them to all of `@jbwarranties.com`. <!-- pva712n30j 6q3tm3rqrn y44rbade9a fj19bxbwzn 02rt7a7j4g emybeksm4r -->
41. Do not edit the live jbwarranties.com HubSpot site. Work on draft copies or a separate stack: map everything first, then compare, then let me compare. <!-- dnn7jxjn7q gtsbkpbfcv w3t1eadw1d bfrc1yd94c -->

### A6. People
42. Sasi is VP Technology. He codes, owns the tailnet, and routes portal issues to FrogSlayer. `dev@jbwarranties.com` is his personal top-level admin account, not a shared one. <!-- szk2q3y5fr 7fpz938q6s 80y7ypkch5 f4g8k38dg9 -->
43. The DeepSeek API key is on Sasi's account. I cannot see its dashboard or balance. <!-- z5d19y5d0x -->
44. Write docs and reports for Sasi in plain, short, bulleted English. He follows them literally. <!-- p4ea71ekhz nyh735rqmt 789a6ecbkd xnrmskaq87 zgnvsj6nq5 jgpnh2m119 fq2ew33z1v a6xmw6kn9y -->
45. Write PR text in plain ASCII, with short active sentences, about this PR's changes only. <!-- ekkvt2am53 m1tfa20vqn -->
46. A third party runs the HubSpot sync, not us. Missing deals are their gap. <!-- tvrf3yp76x -->

### A7. Business rules
47. A NULL or blank price means "not sold". An explicit `$0` is a real, sellable price. <!-- p7gx4w19xj 9v9ep3wjhs pwgx9gb1q4 bh5v78zzwa 5fsy1ceffb es00m86vph e69awcqc1x 8zjvs52n2t cr287f0mt4 e2rxcefzv1 mfwcffq88s qbr9edmj0z wprbhr0axa jbfz55yqt9 3xa5x8m07r ch3mcdgk9p -->
48. A contract becomes active and claim-eligible 91 days after payment. <!-- 2gsjqkc3pa -->
49. Deactivate retired SKUs; never delete them. Leave unpaid saved agreements untouched. <!-- wn381dgjy2 ddvtvckbce nknft8n3gg -->
50. 2027 SKUs change only the prefix; everything else in a SKU stays the same. JBA → JBW (US) / JBF (Florida); DFS → DFSW / DFSF; LGVRF → LGVRFW / LGVRFF; MEW, MET → MEWW / MEWF; MEVRF → MEVRFW / MEVRFF. <!-- 1dv817ps3t j2q9609c2y 90qt5ty5qk sgxg7nawaf qqb9d46ttv vjc3c30a8b 29tftdg5np 3xn5bn2yxc kmbd0b5zjj -->
51. Never run JB360 auto-charge. Sasi charges dealers by hand from `jb-shared`. <!-- vgkkgcxynx m9z0cy0aw6 cjwe8txak8 0ze1zgw1sv hw8dw8vydp bk64yfa3zm -->
52. Keep the card → ACH payment fallback unless Sasi says otherwise. <!-- zvyjmnkm73 0vyz8dqyej -->

### A8. Marketing and design
53. JB-brand marketing never names Mitsubishi, Samsung or LG, and never cites insurer ratings. <!-- esfh6d17ye g2788bnx15 j424dns1cm -->
54. Never invent dealer prices, ratings, awards, customer counts or testimonials. Use only JB's own evidence. Qualify claim-speed and labour-rate claims ("past results, not a payment deadline"; state the hours assumed). <!-- tqrxnbsax5 wfhgz1734c 2warkdh2sj -->
55. Back every proposed site change with proven marketing research or scientific evidence. <!-- zsr245yach 8gep5f8kp8 gdnh7d58f3 p0x1kg92n7 -->
56. Photos must look like real full-frame camera shots, never like AI images. Generated photos are fine only if they pass as real. Otherwise use JB's own videos or Pexels. <!-- 2e3h6263sp 2xazbc4fza r7z4nmynqz 9q57zvbnc3 h2bqzpcym1 6t7r228t9a -->
57. My default UI taste: information-dense, little whitespace, no over-rounded corners, light theme by default. <!-- 99568fbckj tz3sss5xzs s42xs92497 971pjkvash 3cj3fvy1tz g0bv5v84k1 mhrc76z619 -->
58. Dashboards and reports for JB or Sasi use `jbandassociates/cloudflare-design-system` for styling. <!-- yhqvb4n22j -->
59. Answer each design critique round with a new, separate draft or route. Never overwrite earlier drafts. <!-- ffeywy0g7m 0w0fjbh3ra rh064ts200 kpfr0xps0g -->

### A9. How I like to work
60. For a read-only check, just run it. Never end by asking whether you should. <!-- zw22zbmzj5 -->
61. When I say "just get it done", you may skip the brief, spec and plan workflow skills, unless you think one is needed. <!-- tzhxhb21mx mrh5675dst 1r8b4q39mk asqx1ytt4h r7jhbpef84 -->
62. When a question follows directly from a decision I already made, decide it the same way and tell me what you decided. <!-- xvfhhnw1td 6zqkwter7f -->
63. Fix the root cause rather than ship a branch with an open finding. <!-- 4pkns3vsh4 ejwww6ne40 -->
64. Use the latest stable release of every tool and dependency, checked at the primary source. Pin exact versions or digests where practical. Never use pre-releases. Flag anything end-of-life. Major upgrades are fine with a written upgrade guide. (Repo exceptions are in Part B.) <!-- 13pzwtyjmb zxs9qg2x67 k068ta4zrx fyxtevwg9t hq57tdytyg 249f0raz46 5v9h8jzc7h -->
65. Test only the important flows. Keep the suite fast and reliable, with no trivial cases. <!-- 21t1pnvsp5 s25kt3xe64 qnw8xyapfs v7jazpvp5x -->
66. Explain in plain language. Keep write-ups short, numbered and free of jargon. <!-- wgp2w8sra7 1gzm9xqndp -->
67. For names, give me many alternatives and let me choose. Never pick a name yourself. <!-- kdtdhs8cf4 -->

---

## Part B — Repo rules (load only inside that repo)

- **FrogSlayer-shared repos (the APIs and old OEM sites):** PRs target `frogslayer-dev`; `main` is stale there. `jb-crm`, `jb-shared`, the Cloudflare frontends and the Vue frontends stay on `main`. Read reference code with `git show origin/frogslayer-dev:<path>`, and never switch branches in those checkouts. Never modify the pinned `lgdfs-api` checkout or the `jb-api-prodsync` rig. <!-- hmcb00j9pn 6cej6tda9p qt1gd3987s v32rgvqw6w jkqx4dxpbg s34d9kxs5s fctkq3x97z zcbcg47s5r pkcyzq16k0 y4hskfq182 vcq52gwz7k wf66j8sm1h fv72362bzm 5nwpf3yznx pqp8ew7ysc 764cnt4vf2 3zg2xzjv4s hhf1eapfsn 5ejr7cg02h 0ncpk7t9ba c387zyn9pe qfrf7t73wh -->
- **jb-admin-api:** runs on AWS EC2 us-east-2 behind Cloudflare and stays on AWS, never Railway. <!-- 9cq5383npa b5rdcmts79 -->
- **jb-public-api:** prefer data-only fixes. FrogSlayer charges extra for code or schema changes. <!-- 31y7m4dzrg -->
- **jb360-sync:** update the CHANGELOG for every change and release. Port the Laravel flows as they are, unless the PHP is clearly buggy. Never change ECS; it keeps running the same jobs. Any PR that touches charging code (including the shared Tx/Mssql layer) needs my explicit approval. <!-- 20a5tmeyk5 7w644xyshc 12yker258z 3hgv0z4qn0 4fk8640f0h 99d8e5q30f hbrggzczdn 6k0a7tykcm 91j2xvtkje -->
- **jb-canada:** do not replace the existing Laravel APIs until FrogSlayer is gone for good. <!-- 5df6nb7ne4 -->
- **jb-auth:** wait for CI `verify` to pass before merging, not just before deploying. Keep cookies host-only, so third-party apps on `*.jbwarranties.app` (deep-wiki, n8n, Coda) cannot read them. <!-- b4m778dhc4 d8a5jvnbkv xhmcks9qez f3j5xyxcz2 -->
- **jb-match-dealers-ui:** keep it in jb-auth's Cloudflare account, so the service binding deploys. <!-- 8m7fq0yjkh 0kd6znxqsa -->
- **jb-dealer-detail and jb-match-dealers-ui:** install only dependency releases at least 14 days old (except `jbw-ui`). This beats rule 64. <!-- 6j9e2aspgm m3a0mz02wf -->
- **JB app frontends:** build screens from `jbandassociates/jbw-ui` components (`JSelect` for multi-select), and justify any custom markup. <!-- 4g0pb0nh9q h39fyzqrge 0xxfeagved -->
- **jb-mcp:** my local `flyctl` may not reach the work Fly organization. Check before deploying from the machine. <!-- eednserpgq 1mgdmkb3e5 t2hxefeyxc -->
- **jb-notify:** stays on Fly; it still reads the old read-only DB. <!-- a5p8ppr962 -->
- **jb-notification:** keep it disabled. It has no switch-over code and would resend dealer-registered mail every 15 minutes. <!-- dk64vwxpfc -->
- **jbamember:** ASP.NET on Windows. Do not try to run it on Linux; it needs FrogSlayer's Windows acceptance steps. <!-- 6afmraf1w6 a5bmp45dgf y8jc850pnp yk6r6dmjbf zv2ty5g8kv 15zwsdbqjy ebzbyk8gak mp8mheqh7p -->
- **meus-api:** run `php -l` and pint through the `sku27box/meus-api:box` Docker image. The host has no PHP. <!-- vf02geg5ge -->
- **jbw-e2e:** keep the name FrogSlayer out of committed files, because the vendor may read the org's repos. <!-- rfg3q2pj0w -->
- **Portal e2e tests (lgdfs, meus):** use only the shared portal test logins. Never submit forgot-password for them.
- **2027 SKU work (sku-2027 lab, jb-api rig, lab box):** no contact with FrogSlayer and no changes to their PRs; build on their local refs. Treat the rig database as production data; never print real rows or `identities.json`. Never regenerate `rig/.env.rig` or `rig/identities.json`. Never re-create the `canonical_parity_pristine` snapshot. Run one rig user at a time, and never the lgdfs and meus rigs together. Run box drivers as root with `cf-shim` on PATH. The 2027 switch SQL and `environment/` SQL are for the demo box only. <!-- je22r12nsa 4etze0nf9f pm7e51zbky m60pnbtycv pqnt41gxxb xt97qrnv7x 8d4xjghx6r jxgatrgpwe 0zk7ra8rme 7d9e0zx6rr 1136kh09fb nzpan6enw6 8dth45t7tv 36k1qgm2qx p8dsw2h1mm gnks8cj1jk gqaz93b480 bzmn0d5ca6 5x68qhrtdw hb9jn67e5z we6dhz7sr6 s2kba3bpk7 -->

---

## Part C — Your call

1. **May we change Laravel API code?** One set of records says "we own app code: the Laravel APIs, old PHP sites and frontends". Another says "no code changes in any repo (granite, the APIs, the frontends); they bill us for anything we modify". Which holds today? <!-- hx2c6qhvnw nyw67tka19 -->
2. **Code freezes** (rule 32): when do they end for `jb-crm`, `jb-admin-api` and `jb-public-api`? I will remove them from rule 32 when you say so. <!-- pkqdm2462v xyxetr8fea 1rzefna00h erwsk25xrz 8hc9rh6fq6 -->
3. **Prod smoke runs** (rule 35): one record says prod smoke runs may create real agreements and payments with the test accounts. Is that still allowed, and only when you ask for each run? <!-- h2e3d13g0a -->
4. **Talking to FrogSlayer:** the "no contact" rule is from the 2027 SKU work (now in Part B). Another record says "send FrogSlayer a short list before changing their area (for example JB Canada)". Who talks to FrogSlayer normally: you, Sasi, or the agent? Until you say, rule 34 sends it to you. <!-- aaebw3wzbb je22r12nsa -->
5. **jb-infra:** Terraform or OpenTofu? The newest quote says "use Terraform, so it's in line with FrogSlayer … we need the latest one". An older record says OpenTofu. <!-- fk4203e1s5 21bp89n55b -->
6. **Saved agreements** are not converted to the new SKUs. This was "not finalized". <!-- a6ezmxr7w4 7vd5xf0qmr bwjdd90taj gjs9y2dqfm wzgrjtcy3e -->
7. **OEM list prices** are US ×1.06 and Florida ×1.09. You said "confirm", so this may not be settled. <!-- sh24e8kzse 9dw69mj2vn -->
8. **Images:** one record bans AI-generated images entirely. Rule 56 allows them if they pass as real. Is the stricter ban for one site only? <!-- 6t7r228t9a r7z4nmynqz -->
9. **NUC13C as your remote dev PC** and host for internal tools. You asked this as a "what if". Is it decided? <!-- cej2wvjzsn -->
10. **Sasi owns `jb-admin-api` issue #348;** do no work on it. Keep it, or is it too narrow? <!-- pqqhfpc86r -->
11. **Share long SQL or code as secret GitHub gists** instead of pasting it in chat. You asked for this once. <!-- djemavqvaw -->
12. **Tailscale tags** are named after the Fly app, not a generic function name. <!-- eyg9fnzkw7 mg16hpm0a5 -->
13. **Tailnet policy edits** need an admin, because you lost policy-editor access. Still true? <!-- x778z9scna -->
14. **Old per-brand databases** on the home PC's Windows SQL Server (port 1433): leave them alone? <!-- bnmt2tpsa1 -->
15. **Workspace Gemini account** could not register custom MCP servers. Is this a lasting policy, or a one-time failure? <!-- 34x36yhky7 -->

## Dropped on purpose
- **Review format ("GO/NO-GO, then Blocker/Major/Minor", "reviews are read-only"):** these were mostly prompts that an orchestrator agent wrote to a reviewer, not your words. Your workflow skills already set review formats.
- **"Never touch AWS resources":** this was "we can't touch AWS right now", said in `jb-api-bridge`. Rules 3 and 4 cover it.
- **"`timeout 600` on every build" and "never touch port 7878":** these came from my own prompts while building ck, not from you.
- **"Treat my statements as fallible":** that was about how ck ranks search results, not a chat rule.
- About 2,100 other records: code details, single-task decisions, and rules already in your CLAUDE.md.
