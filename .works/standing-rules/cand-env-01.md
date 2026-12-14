## Accounts and cloud
- Use the AWS CLI profile `jbw-prod` for the us-east-2 estate — ids: pz7yxfd1dd, 4pscmjemtv, s76p1n4kyp, v7gkkpz7e0, qmtm6fp0v2 — scope: global — why kept: profile lives outside repos
- Never modify or automate FrogSlayer's AWS account; prod database access stays human-started — ids: 4pscmjemtv, s76p1n4kyp, v7gkkpz7e0, qmtm6fp0v2, 7rm9v8vg51 — scope: global — why kept: third-party account, no automation
- Reach Cloudflare through the `cf` CLI with the `jbw` profile — ids: x97xqfzp17, jb8ejd1j8z, a2jhkk9fn3 — scope: global — why kept: CLI profile set up on machines
- Never change the `jbwarranties.app` zone's URL normalization settings; they apply to every production host — ids: 04249tkj00, tbzpczfk0e — scope: global — why kept: production-wide zone setting
- Make new Neon reader logins join an existing reader role such as `oem_reports` — ids: 4gfpzhv1zx — scope: global — why kept: grants live on unreachable office PC
- Keep apps on Fly only if they read Neon, D1 or MotherDuck, never canonical prod — ids: f9ahhv5ajh — scope: global — why kept: protects canonical production data

## Network and machines
- Route geo-blocked sites through the US Tailscale exit node started on Windows, not WSL2 — ids: mr9r5b5sk0, atq3nfj7tg — scope: global — why kept: geo-block workaround with US egress
- Reach Sasi's NUC at `100.113.170.2` over Tailscale; SSH, RDP and SQL ports are open — ids: xb7r8m4p6k — scope: global — why kept: machine address not in repo
- Treat `rog-lan` as the ROG Flow X13 laptop on the personal tailnet; it reaches the home PC as `pc`/`pc-kvm` — ids: 1nj2q61dzm, hb6xwvc3e1 — scope: global — why kept: machine identity across sessions
- Batch SSH to `rog-lan` into one connection; its firewall allows only 6 new connections per 30 seconds — ids: fp9nv07t4p — scope: global — why kept: firewall rate limit blocks retries
- Run lab-box drivers as root (Docker needs sudo) and keep `cf-shim` on PATH for SSH — ids: 8dth45t7tv, 36k1qgm2qx, p8dsw2h1mm, gnks8cj1jk, gqaz93b480, bzmn0d5ca6, 5x68qhrtdw — scope: global — why kept: box access setup not in repo
- Don't open RDP on the NUC casually; Windows 11 Pro allows one session and signs the other user out — ids: 3x3g2tpcg2 — scope: global — why kept: one RDP session kicks the other user
- Never stop or change containers you did not start: `sku27box-*`, `sqlserver` and `sku2027-mailpit` belong to other sessions — ids: cmpkbc2w7p, 54qjx63ks2 — scope: global — why kept: shared host, other sessions' work
- Never run the lgdfs and meus rigs at the same time; they reset the same database — ids: 1136kh09fb, nzpan6enw6 — scope: global — why kept: data loss and memory

## Tools and CLIs
- Never run `kill` with a negative pid or 0/-1; kill a process group with `kill -9 -- -<pgid>` — ids: 1v7p3wchx9, tkp2f506m2 — scope: global — why kept: a past run killed every process
- Never run the JB360 auto-charge; Sasi charges manually per dealer from jb-shared — ids: vgkkgcxynx, m9z0cy0aw6, cjwe8txak8 — scope: global — why kept: business never uses auto-charge
- Never retry a PaySimple `/v4/payment` charge after a timeout; it is not idempotent — ids: w8sedctbty, xk6y6nytc3 — scope: global — why kept: double-charge risk
- Use the shared portal test logins the shared portal test logins (one password, secret value omitted); never submit forgot-password for them — ids: 7a1tnh8g8e, zqyhznxahe — scope: global — why kept: test logins not in repo

## Repos and ownership
- Only change app code; FrogSlayer and Sasi own every database, schema, view, procedure and data change — ids: hx2c6qhvnw, c6q8bwwdkh, wafcxz9ypr, 4hyf91b4zn — scope: global — why kept: hard ownership boundary
- Target API and old OEM site PRs at `frogslayer-dev`; keep jb-crm, jb-shared and the Cloudflare frontend on `main` — ids: v32rgvqw6w, 4hyf91b4zn, jkqx4dxpbg, s34d9kxs5s, fctkq3x97z, zcbcg47s5r — scope: global — why kept: branch ownership not in repo
- Put the ADO work-item number in PR descriptions so FrogSlayer can track them — ids: cgapghwm1t, mc5a5k1zrv — scope: global — why kept: tracking requirement for FrogSlayer
- Keep our PRs minimal: only what the agreed design needs, with no refactors or extra tooling — ids: hx2c6qhvnw, c6q8bwwdkh — scope: global — why kept: owner's explicit standing preference
- Read `jb-admin-api` and `jb-public-api` only with `git show origin/frogslayer-dev:<path>`; never switch branches there — ids: hhf1eapfsn, 5ejr7cg02h — scope: jb-admin-api — why kept: repos under code freeze
- Never modify the pinned `lgdfs-api` checkout or the `jb-api-prodsync` rig; read them only — ids: 0ncpk7t9ba, c387zyn9pe, qfrf7t73wh — scope: global — why kept: pinned read-only rigs
- Don't try to run `jbamember` on Linux; it is ASP.NET/Windows and needs FrogSlayer's Windows acceptance steps — ids: 6afmraf1w6, a5bmp45dgf, y8jc850pnp, yk6r6dmjbf, zv2ty5g8kv, 15zwsdbqjy, ebzbyk8gak, mp8mheqh7p — scope: jbamember — why kept: cannot run on the Linux box
- Keep `jb-notification` disabled; it has no flip code and would resend dealer-registered mail every 15 minutes — ids: dk64vwxpfc — scope: jb-notification — why kept: prevents a mail storm
- Send FrogSlayer a short list before starting changes in their area, such as JB Canada — ids: aaebw3wzbb — scope: global — why kept: they own the data

## People and process
- Treat Sasi as VP Technology who codes, owns the tailnet, and routes portal issues to FrogSlayer — ids: szk2q3y5fr, 7fpz938q6s, 80y7ypkch5 — scope: global — why kept: routing and tailnet access
- Follow FrogSlayer's and Sasi's decisions unless one is fundamentally wrong; then ask them — ids: 8ykvp7c500, c6q8bwwdkh — scope: global — why kept: owner's explicit stance
- Assume HubSpot sync is run by a third party, not us, so missing deals are their gap — ids: tvrf3yp76x — scope: global — why kept: avoids misdiagnosis
- Never change Sasi's Metabase; build staff reporting in its own Railway Metabase — ids: 3ah6ty3w57 — scope: global — why kept: his setup, separate instance
- Keep OEM reports to three named staff plus `risan@`; never open them to all `@jbwarranties.com` — ids: y44rbade9a, 6q3tm3rqrn, fj19bxbwzn, 02rt7a7j4g, emybeksm4r, pva712n30j — scope: global — why kept: security, explicit instruction

## Business rules
- Treat a NULL or blank price as not sold and an explicit `$0` as a real, sellable price — ids: p7gx4w19xj, 9v9ep3wjhs, pwgx9gb1q4, bh5v78zzwa, 5fsy1ceffb, es00m86vph, e69awcqc1x, 8zjvs52n2t, cr287f0mt4, e2rxcefzv1, mfwcffq88s, qbr9edmj0z, wprbhr0axa, jbfz55yqt9, 3xa5x8m07r — scope: global — why kept: pricing semantics, wrong prices
- Treat a contract as active and claim-eligible 91 days after payment — ids: 2gsjqkc3pa — scope: global — why kept: business rule outside code
- Never send real mail or take real payments; PaySimple sandbox is opt-in only — ids: fpvazdchag, y2mjkjj00a, f9jyhn0tgy, j22nj6t98t, btg0x9smk4 — scope: global — why kept: real customers and mail
- Keep lab and test work off the production payment, email, Typesense and HubSpot providers — ids: 2vbn9wj51b, vhr9k5m4y1, nrazdwn9q8, bzz149eg4z, kashzdjpax — scope: global — why kept: production providers must stay untouched

## Working style
- Keep planning and review passes read-only, with no rig, container, database or test runs, and end with a verdict — ids: xqgnr93caa, av9twv4rm6, 1v8kvbywqp, mh10dz8zhj — scope: global — why kept: no side effects while planning
- For site-wide HubSpot changes, map everything first, edit draft copies only, self-compare, then have me compare — ids: bfrc1yd94c — scope: global — why kept: protects the live site
- Apply line-numbered review edits by replacing and adding first, then deleting, so line numbers don't shift — ids: s2ebnsykef — scope: global — why kept: avoids misapplied edits
- Never read `.env` or `.env.prod*` in a repo root; they hold real credentials — ids: ahb4zyvhjj — scope: global — why kept: credentials, forbidden action

## Unsure
- An empty or all-zero JBW region list grants access to every region — ids 4wwgc6ktbf, 8kjpqqndmm, 1ma5h9c9mh — quote describes only `user_region_map` rows, so the rule may be code-derived.
- Leave the old per-brand databases on this PC's Windows SQL Server (port 1433) alone — id bnmt2tpsa1 — quote says they exist, not that they are off-limits.
- Tailnet changes need an admin because the owner lost Tailscale policy-editor access — id x778z9scna — could be a temporary state.
- Keep `jb-match-dealers-ui` in jb-auth's Cloudflare account so the service binding deploys — ids 8m7fq0yjkh, 0kd6znxqsa — real account constraint but niche and platform-specific.
- Don't convert saved agreements to the new SKUs — ids 7vd5xf0qmr, bwjdd90taj, gjs9y2dqfm, wzgrjtcy3e — reads as an opinion and is "not finalized", so possibly temporary.
- Rename 2027 SKUs by prefix only (JBA→JBW/JBF, DFS→DFSW/DFSF), with JBF for Florida, never JBU — ids j2q9609c2y, 90qt5ty5qk, sgxg7nawaf, qqb9d46ttv, vjc3c30a8b, 29tftdg5np, 3xn5bn2yxc, kmbd0b5zjj, 1dv817ps3t — lasting naming rule but tied to the 2027 plan.
- OEM list prices are US ×1.06 and Florida ×1.09 — ids sh24e8kzse, 9dw69mj2vn — quote says "confirm", so not settled.
- Never use JB navy in homepage drafts — id 50f5h401n7 — sounds like a brand rule but is scoped to round-10 drafts.

lines read: 855, candidates kept: 40
