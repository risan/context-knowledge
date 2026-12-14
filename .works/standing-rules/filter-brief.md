# First-pass filter: standing rules the owner repeats

## Goal
The owner works with several AI coding agents (Claude Code, Codex, others) on two machines (a WSL PC and a laptop).
They are tired of repeating the same instructions every time they switch agents or machines.
We are drafting a short list of **standing rules**: things every agent should know at the start of every session, in any repo.

Examples of exactly what we want (owner's own examples):
- "Don't mess with the us-east-2 AWS account" (it belongs to a third party, FrogSlayer).
- "PaySimple blocks Indonesian IPs; route calls through one of our US machines on Tailscale."
- "Don't use the wrangler CLI; use the `cf` CLI with the `jbw` profile."

## Input
A TSV file. One line per knowledge record. Columns:
`id, kind, scope (repo or global), status, title, owner quotes (joined by " || ")`.
The quotes are the owner's own words from past sessions. They are the strongest evidence.

## Keep (candidate) only if ALL hold
1. An agent could NOT find it by reading the repo's code or docs. (Accounts, profiles, machines, network workarounds, people, business rules from outside the code, forbidden actions, the owner's working preferences.)
2. It stays true across many sessions and repos, not just one task or one week. A rule for one repo is fine if it is lasting and not in that repo's code.
3. Getting it wrong costs something: a mistake, a wasted hour, a security problem, or the owner having to repeat themselves.

## Drop
- Code details, bug notes, how a function or test behaves, PR- or plan-specific facts.
- One-off task decisions ("for this PR do X"), temporary states ("work is reconnaissance only until …").
- Rules already in the owner's global instruction file. Treat these as ALREADY KNOWN and drop them:
  worktree before editing; `sol` reviews every plan and diff; model tiers (Opus/Sonnet/Haiku, sol/luna); delegation modes (Codex/DeepSeek/quota-saver); `worker run` usage; secret handling (never print secrets, bash-guard); memory limits (2 test workers, check `free -h`, one container at a time); merge own PR rules; code style (braces, no one-liners, comment only the why); Google Chat drafts in a text fence; `ck` usage.
- Anything whose quotes show the owner was only asking a question, not stating a rule.

## Output
Your whole answer is the Markdown list (it is saved to a file for you). For each candidate, one line:

`- <proposed rule, one plain sentence, imperative, ≤ 25 words> — ids: <id>[, <id> …] — scope: global|<repo> — why kept: <≤ 10 words>`

- Merge duplicates: many records say the same thing. One line, list all their ids.
- Write the rule in plain English. Keep concrete names: profiles, account numbers, hosts, CLI names, ports.
- Never copy a secret value (passwords, tokens, keys). If a record holds one, skip the value and say "(secret value omitted)".
- Group lines under these headings: `## Accounts and cloud`, `## Network and machines`, `## Tools and CLIs`, `## Repos and ownership`, `## People and process`, `## Business rules`, `## Working style`, `## Other`.
- At the end, add `## Unsure` for lines you could not decide, with one-line reasons.
- Be strict. Expect to keep roughly 5–15% of the lines.

End with one line: `lines read: N, candidates kept: M`.
