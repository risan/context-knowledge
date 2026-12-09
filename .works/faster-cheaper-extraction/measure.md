# Extract input measurement

## Setup (AC18)
- Snapshot: `sqlite3 -readonly ~/.local/share/ck/ck.db ".backup '<private dir>/snapshot.db'"` into a `mktemp -d` dir (mode 0700) outside the repo; snapshot time 2026-12-09T10:38:02Z (UTC). Every run uses a fresh `cp` of the snapshot, deleted afterwards.
- Baseline revision: 7fa71ed (behavior; the measurement tool `examples/measure_extract_input.rs` is added on top of it in S1 and uses only the public store API).
- `max_input_chars`: 150,000 (the provider default; `server.toml` is never read).
- Summary/title policy: the first part sees the session's stored summary (`session_summaries`) and the titles of its stored records, as a real claim does; every part is answered with `{"summary": <fixed 1,200-char placeholder>, "findings": []}`, so later parts see that placeholder as `previous_summary` and no new titles.
- `now` is fixed at the snapshot time; `settle_minutes` 0.
- The tool prepares the copy: listed jobs `pending` (retry_at NULL, failures 0, no lease); every other non-done job `failed` with no retry; every non-listed session `extracted_turns = turn_count`.
- Frozen list selection: extraction jobs in `pending` or `failed` at step `extract` with `next_turn = from_turn`, no `next_char`, no findings, and at least one stored turn in range (1,111 eligible), taken at even spacing (positions `floor(k * 1111 / 30)`, k = 0..29) in `(order_at, id)` order:

```sql
WITH eligible AS (
  SELECT j.id, ROW_NUMBER() OVER (ORDER BY j.order_at, j.id) - 1 AS position
  FROM jobs j
  WHERE j.job_type = 'extraction' AND j.state IN ('pending', 'failed') AND j.step = 'extract'
    AND json_extract(j.progress, '$.next_turn') = j.from_turn
    AND COALESCE(json_extract(j.progress, '$.next_char'), 0) = 0
    AND COALESCE(json_array_length(j.progress, '$.findings'), 0) = 0
    AND EXISTS (SELECT 1 FROM session_turns t
                WHERE t.session_seq = j.session_seq AND t.seq >= j.from_turn AND t.seq < j.to_turn)
),
total AS (SELECT COUNT(*) AS n FROM eligible)
SELECT group_concat(id, ',') FROM (
  SELECT e.id FROM eligible e, total
  WHERE e.position IN (SELECT (k.value * total.n) / 30 FROM json_each('[0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29]') k)
  ORDER BY e.position
);
```

- Frozen ids: `53,707,91,739,753,150,173,206,810,244,269,285,314,336,892,384,414,450,481,937,525,978,1091,580,600,623,1046,651,1118,1168`

## Baseline: tool_result_keep = 0 at 7fa71ed behavior (S1)

Command:

```
cargo run -j 2 --example measure_extract_input -- --db <copy> --jobs 53,707,91,739,753,150,173,206,810,244,269,285,314,336,892,384,414,450,481,937,525,978,1091,580,600,623,1046,651,1118,1168 --keep 0 --max-input-chars 150000 --now 2026-12-09T10:38:02Z
```

Output (chars = system + prompt chars over all parts; sha256 over system, NUL, prompt, NUL of every part in order); a second run on a fresh copy gave identical lines:

```
keep 0 max_input_chars 150000
| job | parts | chars | sha256 |
|---|---|---|---|
| 53 | 1 | 125482 | fcf080173f727dd9d48e98db7eb722b0c5c1c8f3501faa5b30832f09d68e1b39 |
| 707 | 3 | 307680 | 11e6a946c6fb05418ffb69c645a64b19bfbb7eee0bf48a4d05d66e15ac97f659 |
| 91 | 3 | 377056 | 3e311b492e3d0e900ab58b93441ca396910c3dcf3a536d139f6cb0d64c781709 |
| 739 | 3 | 307771 | dbc1f5366851695c70faacbbbe703d33de820e7ebcac7de765976e42deb08bb1 |
| 753 | 3 | 345370 | 746b0274e6f04b2ce0ba67d4bd9e0eacab0f4cd68fff11f288acaea489874a14 |
| 150 | 7 | 937423 | 98641909619091648cf8564ba796294bc3561c438c07dd5700eda726a3007cda |
| 173 | 5 | 632964 | 7ff7e0fd07f0d3b56aa4d32ddbc702ef452cfe0aa19c2978feda95c581889c5c |
| 206 | 8 | 1057615 | b97d4052161deff735fbaada9c95f09fc72517234b12c5e4e62dc38767500520 |
| 810 | 3 | 310475 | df24fdb37c5cc9af2a6168c79c1e9412a2d67b180f0ae9df300485d98a981472 |
| 244 | 3 | 336805 | 49c32bc33cb909cd636a3d2663b7e3b53905ec33d4b2187e18800c8f41f967e8 |
| 269 | 5 | 604840 | 68d19b98e79f1ee2a8394b6b4c4afb0bc5ff84c1895fef74093ca78e75013490 |
| 285 | 3 | 394277 | b242716da6e080e17f5c1c3697e6ba2b909c624837c24776b745d0abb64ec696 |
| 314 | 9 | 1252741 | 7b0953f4727a98b2d5de09e8b902ebf6d25d75f91763a4c9412e008b8440cdad |
| 336 | 3 | 294334 | e8512d71ab6e608657ad89ea39f8512904034b7615c2e2e0697684741b35fb77 |
| 892 | 3 | 333128 | 82525aacb1bb5d02b1efcbab67082ac8d7ff9d695d0c34fe1dc69a4768e4ef9a |
| 384 | 1 | 123927 | c79a44f622e4ff90a3860f287a6778ae568f79878f527a49e2ac257e87c05877 |
| 414 | 7 | 876374 | 650c97a32b9b33bbccf2f394b10c045fc12c895a2eab69aae82975339ff16ea4 |
| 450 | 4 | 460549 | b6092f3e2e2033bb251808941b965317cc84fbd2747a0ff2bd266cd03f5fb99a |
| 481 | 1 | 146332 | 98e81c2ebf59064cced62661774ef36393afc498f774974dffaca0f25b7fac80 |
| 937 | 1 | 111706 | 118ade458e4de77b42c50321c0defd4b641303615e27773355c7eaed813bc2d6 |
| 525 | 5 | 738905 | 79272b054eea6abd25e50738fbeaa9b16d2d02b3f8f251f3daa655941f187057 |
| 978 | 1 | 31447 | 3c14e243549779dacf8c035d33bb090e7839ae34caa76510320e50640ec13409 |
| 1091 | 4 | 523079 | 4be15bb1974ed14ee0dad531b1c8a394198090a80a4bac7de8d79beb6b5f66cd |
| 580 | 5 | 604870 | e8df91f155cab55d8cf87d2368f49372f05fd8b62a7b91022ad127bc94510141 |
| 600 | 1 | 119180 | a79c7adad270aa93a8f06f7946268120bbcd5c8b4b2c2a370c4269c6f00778e3 |
| 623 | 7 | 887924 | 6c0eecc1a83f5de4082d2d2476747841de2c17f59366e83a6262cae012208451 |
| 1046 | 2 | 235976 | 075affc4ecf9eb0756f9e26b7d5ac1d99332f802c18d8f0fffdcf3613e122228 |
| 651 | 1 | 56759 | 26763e2ad8b91d59e5b84c851eff1ce99f6ab8240ec03e0082067361746be9aa |
| 1118 | 8 | 1015458 | 7432fb9d100c4caaec555b7afee94c3e12d0b4ac4b8709367d2d15b65768203f |
| 1168 | 8 | 986498 | a8a948c729da8ea0c7d8480a88dbca884f8bfddb5f4292c2b415b6b8959e16d9 |
total: 30 jobs, 118 parts, 14536945 chars, 0 prompts over budget
other steps failed unmeasured: 0
median claim time: 27.2 ms over 119 claims
```

## After the change (S12)

- Candidate revision: 0a6c29f (S11; trimming landed in S10 25a1c30), measured with the same tool, the same snapshot (2026-12-09T10:38:02Z), the same frozen ids, `max_input_chars` 150,000 (default) and the same summary/title policy as the baseline. Each run used a fresh `cp` of the snapshot.

Commands (`<copy>` a fresh copy each time):

```
cargo run -j 2 --example measure_extract_input -- --db <copy> --jobs 53,707,91,739,753,150,173,206,810,244,269,285,314,336,892,384,414,450,481,937,525,978,1091,580,600,623,1046,651,1118,1168 --keep 0 --max-input-chars 150000 --now 2026-12-09T10:38:02Z
cargo run -j 2 --example measure_extract_input -- --db <copy> --jobs 53,707,91,739,753,150,173,206,810,244,269,285,314,336,892,384,414,450,481,937,525,978,1091,580,600,623,1046,651,1118,1168 --keep 1000 --max-input-chars 150000 --now 2026-12-09T10:38:02Z
cargo run -j 2 --example measure_extract_input -- --db <copy> --jobs 53,707,91,739,753,150,173,206,810,244,269,285,314,336,892,384,414,450,481,937,525,978,1091,580,600,623,1046,651,1118,1168 --keep 2000 --max-input-chars 150000 --now 2026-12-09T10:38:02Z
```

### keep 0

Every per-job line (parts, chars, sha256) and the total equal the S1 baseline (`diff` of the outputs differs only in the median claim time line).

```
total: 30 jobs, 118 parts, 14536945 chars, 0 prompts over budget
other steps failed unmeasured: 0
median claim time: 28.7 ms over 119 claims
```

### keep 1000

```
keep 1000 max_input_chars 150000
| job | parts | chars | sha256 |
|---|---|---|---|
| 53 | 1 | 59630 | 6c8391780d1900dc29a4133c440eb1aae30a7818d4ccde5df6484346864bcf4c |
| 707 | 1 | 40847 | a0a78277a89ea5e3f30392a8b58b4cdb817ba3847a05651161eb46c2ee2d2451 |
| 91 | 2 | 174923 | 4a09ec217768cde5d3e0ff88e698ec88cbe2eeeb6a24afa5145f2270cd68c34a |
| 739 | 1 | 47908 | 706cef6a43d1a399ff4782f9ba4494741eb6313af8a2499a224550c2e5abd78a |
| 753 | 1 | 128497 | 4c00f238346de3389e31cb4d68d040ab3b8d3361cedc678be6df299a0e909bd7 |
| 150 | 6 | 759782 | 47a8dde81d5659982179a8305f327e29491146f048eda40d2dff462a3b4ea794 |
| 173 | 4 | 471664 | eec19c5af152e3ab46304dd758c33e74b464ddf33dd81bbb023758274a2b99cd |
| 206 | 7 | 904030 | d2b643e573df477417f926252e92f7a1a6cdb2b2198e511b8f01d57609ecfaf2 |
| 810 | 1 | 52512 | 881d800eae5e8e6c7e8b9d72d433b1dd71837d33dba7d65b19ceb4a901f84b91 |
| 244 | 2 | 163101 | 394d21b70ca6dadb8f6ae38b7d1514504114a7c2720112ee0b050ebf8a67965a |
| 269 | 2 | 292153 | 93aea5d86c9ea9a5e4d5ae9c29792523102fa629f786d6ce83bd717befc58560 |
| 285 | 1 | 144719 | 201fd199b2ae832b77da8f337b99b9190fd21a969e0f6c61bf2d33328611c3ae |
| 314 | 5 | 708773 | fb374295353be8a83eb9fbfe59d71891f8b5258c59444b66bb6eb90520f18cb2 |
| 336 | 1 | 124446 | 3b8da9110fe3734ecf3d263fdb320eaef0c8801eb595edc19b68785b118617ad |
| 892 | 1 | 47664 | a98adafe13ce09b3b4538cf9c2e6542a439b0d52a247cbb42cf387f36e92d849 |
| 384 | 1 | 59371 | 7cdb5743dcacd502addbe0a1122c18e23d2539854ce584509ef76ba42b9b0901 |
| 414 | 4 | 547586 | 1803c03dc5457e813a6be34f3dce389b793cc6d7b7fb3a27f65c0cbdc73c2a5a |
| 450 | 2 | 160147 | c4696089b5a16de058d2606111616ca8067b602c91ea454a27cb03c656677f84 |
| 481 | 1 | 86525 | afd24196976d15402da6b3f5e7056e41031d221dd6c57a10e42e27f298aa46d9 |
| 937 | 1 | 112047 | 2627e91d0a4450c69ac668f2e2be794cfe4e71a50340beb9f4b16e0602f420ae |
| 525 | 3 | 398678 | dd5248d1648cdb16be0fdcad8684e28587cd0680673428db041ad72795c73825 |
| 978 | 1 | 31788 | 87792da857c74276db56dfdf2b58cc3762dba693573cc52b055a551340e9b841 |
| 1091 | 3 | 353436 | 75da5a6e21ccc8687be55eb03082fbcaeba8350c8054b1005f4c70e0841be6ca |
| 580 | 3 | 332710 | 442b74b9026b3a65ad54a0561e6a00fd7fd38e000f63342f84655bd02846daec |
| 600 | 1 | 78325 | f6ba50f6889dae12f6d894d724e29f41a5cd3c6962cda3a956b58cab33e359da |
| 623 | 4 | 476979 | dc59481db750af5646ac04b528756db002c3d8a1a3e686643bd9f1647791a6ad |
| 1046 | 1 | 58269 | b2fa5e158faae853fa748530a0cdb5cb78bfa7960b4800231be7ec873dfbf32e |
| 651 | 1 | 15190 | 8bcef0ecbdd2d2eb2f500e43f9fcdb1e730b894c8420450052b941ac64fe39e2 |
| 1118 | 5 | 608249 | 2c35be751974484067c1af09016047d4bf4e2ba283cef78d56ff2a4c86ce854f |
| 1168 | 1 | 131282 | 28704b2075989b3ec630c808e83b336fb0bb11812151ac768ad3c19f68a977cd |
total: 30 jobs, 68 parts, 7571231 chars, 0 prompts over budget
other steps failed unmeasured: 0
median claim time: 31.3 ms over 69 claims
```

### keep 2000

```
keep 2000 max_input_chars 150000
| job | parts | chars | sha256 |
|---|---|---|---|
| 53 | 1 | 80206 | ad335d06cdef342cc885ce34c2dc24eef1a43211f4b1c352e1480e82a72a362c |
| 707 | 1 | 62053 | 8690bfe959a036e6d46b51b01143659e6f814a32ceee5e0ec372fb4b98e7d523 |
| 91 | 2 | 241547 | 39c7105f4fbb277ce4a05893d9269b5d55e3e879b4a16b39b8f97e0468166749 |
| 739 | 1 | 74646 | e2e54eb21eabd37b919697f80df8c4e40843bcf0bc0ca84d65b2c2a78a705164 |
| 753 | 1 | 147698 | a25170d6b42978ce49bb55949d496f1c59cfe7f87f348035a52e336ebedeafea |
| 150 | 6 | 841195 | 6919d99b74a6b9e26250e4ca1b1fbdaed72b833850bc54aec3d4bbdc20a23565 |
| 173 | 4 | 533093 | 031e456a9a5117945ddf637e2e6f345e422da667ea9d8e03a2dc27338563bef4 |
| 206 | 7 | 968132 | 5a9bda4793230a651748c7144af45e00cec175b7b129695389081cee002a173d |
| 810 | 1 | 75155 | 43e694416449b7ae5cdf3c6b07fbc517b6c50c0055f030130d43b8d27a14950a |
| 244 | 2 | 197975 | ae66c1fee05b2b25da83ac74a5c12ba20eeccd2b0cf851a867156a9e5e32372e |
| 269 | 3 | 426065 | 56d7748412ede34a83cb29595562fa015194607ce1eb35f4c8672006798f58d9 |
| 285 | 2 | 199041 | 8776603feb2e56b184cb687c15d2dcac43147a47a24d04a06ab27cd336893531 |
| 314 | 6 | 865612 | 92388b38cf26e0c50a4b8dccb1d76ec774ca7bb66d9d6e6b335819d1dc295382 |
| 336 | 2 | 160651 | 2437a30d4a0dd646e125e84477f7f85a2cd3f8ff60f75f475a8ffaa5fd6af194 |
| 892 | 1 | 68135 | bd4c8375d81bfaf83aef05335e05462103d54e7dc5704e892d6f6657d5a1b148 |
| 384 | 1 | 71771 | 008dcac40d76d1043c0aab4df918f5c97e19573f4ad4b561490701b813e2848c |
| 414 | 5 | 673970 | 5a3b437cee756b52b73241408b9af8ed7f027bd05b1dfecae14b8ee72ddc7652 |
| 450 | 2 | 230670 | 05806de950d571f97c28e34e5f51bd243ce0dc67dd695ecfcf390d25f027e076 |
| 481 | 1 | 104546 | 4021d309b26994e2efecabedc968b7d244e3dbd0071679b4bd1c161da507d9e7 |
| 937 | 1 | 112047 | 2627e91d0a4450c69ac668f2e2be794cfe4e71a50340beb9f4b16e0602f420ae |
| 525 | 4 | 513218 | 0f981beac7ce7cf03ab1bda812f6bcc7b21bcd4a727e1043694c27f9f41ab758 |
| 978 | 1 | 31788 | 87792da857c74276db56dfdf2b58cc3762dba693573cc52b055a551340e9b841 |
| 1091 | 3 | 386490 | b56ecdfe3cd7892df610608acba0f53a19d759fe92e515f12f3f3f89fd72f23f |
| 580 | 3 | 407961 | c4000aadfe50d98561e64dbe0cf0de43afc40e48b85f77b239ede381aee1fda4 |
| 600 | 1 | 114091 | 1d01587051c909887a1a247d1827a94a388665693d4e97af1dd35431f020271d |
| 623 | 5 | 590222 | 3d742ec9128b69374c1937bedd888b4be38c45e01e87e2db9044057f72153083 |
| 1046 | 1 | 77122 | 578306feac6cffd10add82a4187039167e8b6d5f0a9a16f66fcf02c9dd90596c |
| 651 | 1 | 19331 | 8a7c34b13222d029d628b4cb2a2fa0b0144549e291f36fb8f87ef6925ecfd659 |
| 1118 | 5 | 718072 | cad625b9cae90619a90d1f4648e5c1b5679af8d9942a4fa36d5c7a07a0a0dfd6 |
| 1168 | 2 | 215049 | 2545b6f4fcb87227f4dd8217547391f22a3a1d8e457009ca8e38dead61f8fd31 |
total: 30 jobs, 76 parts, 9207552 chars, 0 prompts over budget
other steps failed unmeasured: 0
median claim time: 26.7 ms over 77 claims
```

### Summary

| keep | parts | chars (system + prompt) | vs keep 0 | prompts over budget | median claim |
|---|---|---|---|---|---|
| 0 | 118 | 14,536,945 | — | 0 | 28.7 ms (baseline run 27.2 ms) |
| 1000 | 68 | 7,571,231 | -47.9% chars, -42.4% parts | 0 | 31.3 ms |
| 2000 | 76 | 9,207,552 | -36.7% chars, -35.6% parts | 0 | 26.7 ms |

Jobs 937 and 978 grow by 341 chars at keep > 0: they hold no tool result long enough to cut, and the system prompt gains the trim rules.

## Quote-visibility audit (S12, AC19)

```
cargo run -j 2 --example audit_quote_visibility -- --db <copy> --keep 1000,2000
```

Counting unit: a distinct session-evidence group `(harness, session, sorted quote texts)` over every session source of every record version in the snapshot. A quote resolves when a stored turn of its session contains it after whitespace collapsing; a quote is visible at K when the collapsed shown text (`trim::mark_shown`) of some turn contains it.

```
groups: 2222
resolved: 2222 (100.0% coverage)
unresolved (turns gone): 0
resolved groups quoting tool-result turns: 1421 (64.0%)
keep 1000: 722 groups lose any quote (32.49%), 439 lose every quote (19.76%)
  146tbgqamx turn 123: (quote text left out of the repo)
  2zf2x486kt turn 133: (quote text left out of the repo)
  35xd0h2pn5 turn 668: (quote text left out of the repo)
  3sedm0rycc turn 61: (quote text left out of the repo)
  3sedm0rycc turn 61: (quote text left out of the repo)
keep 2000: 537 groups lose any quote (24.17%), 312 lose every quote (14.04%)
  146tbgqamx turn 123: (quote text left out of the repo)
  2zf2x486kt turn 133: (quote text left out of the repo)
  35xd0h2pn5 turn 668: (quote text left out of the repo)
  5fzb6e10wh turn 119: (quote text left out of the repo)
  5k3q8xx80f turn 633: (quote text left out of the repo)
```
