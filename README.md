# Context Knowledge

Context Knowledge is one central store of records that agents save, find, read
and follow, plus the owner's edits and confirmations. One binary, `ck`, is both
the server (`ck serve`) and the client for every other command.

This is the first slice: the server-owned SQLite store, keyword search, device
tokens, the owner password, and the agent-facing commands.

## Build

Rust stable 1.100 or newer:

```sh
cargo build --release
./target/release/ck --version
```

## Run the server

The server has no default address: it refuses to start without one and refuses
to listen on all interfaces. Write `~/.config/ck/server.toml` (or pass
`--config <path>`):

```toml
listen = ["100.64.0.10:7878"]   # a Tailscale or LAN address, never 0.0.0.0
db = "/home/you/.local/share/ck/ck.db"
```

`--listen <ip:port>` (repeatable) and `--db <path>` override the file. Then:

```sh
ck serve
```

It prints `listening on http://<address>` for each listener and stops on
Ctrl-C or SIGTERM.

Traffic and tokens cross the network as plain HTTP, so bind the server to a
Tailscale address (or a trusted LAN). There is no TLS yet.

## Devices

Every client request needs a token for the device it runs on. Tokens are shown
once, and only a hash is stored. These commands open the server's database
directly, so run them on the server host (or wherever the database file is):

```sh
ck device add laptop     # prints the token; gives it to that device
ck device revoke laptop  # the next request with that token is refused
```

## The owner password

`ck confirm` and `ck restore` are owner actions. They need one owner password,
typed at a terminal after the command has read the record; it is never read from
a flag, an environment variable or a file. Set or replace it on the server host:

```sh
ck owner set-password
```

It prompts twice and stores a salted Argon2id hash. The same password is the
web view's login. With no terminal, both owner actions exit `2` and change
nothing, so an agent holding a device token cannot supply the password. Answer
only prompts you started.

## Client configuration

Put the server and the device's token in `~/.config/ck/config.toml` (or the path
in `CK_CONFIG`):

```toml
server = "http://100.64.0.10:7878"
token = "ck_..."
```

`CK_SERVER` and `CK_TOKEN` override the file. The token is a per-device secret:
keep the file readable only by its owner.

## Commands

Search and read:

```sh
ck search deploy policy          # up to 5 hits; best first
ck search deploy --json          # documented shape, see docs/json.md
ck get <id>                      # the full record, sources, links, window
ck get <id> --version 2          # an earlier version
ck related <id>                  # links in both directions
ck status                        # server, version, counts, device
```

Write:

```sh
ck add --kind fact --title "Deploy policy" --body "Deploys on Fridays"
ck add --kind fact --title T --body - < body.md
ck edit <id>                     # opens the record in $EDITOR as Markdown
ck confirm <id> --note checked   # asks for the owner password
ck restore <id> 1                # asks for the owner password
ck link <id> consumes <target-id>
```

`ck add` scopes the record to the current repository (its normalized git
remote) when there is one, else to `global` and says why on stderr; `--global`
forces global. `ck search` prefers records of the current repository and shows
other repositories' records only with `--all-repos`; `--history` includes
archived records. `ck edit` saves a new version; a change prepared against an
older version is rejected as a version conflict and the edited file is kept.

`--valid-from` and `--valid-until` take RFC 3339 or `YYYY-MM-DD`.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | results printed or action done |
| `1` | no results, or an unknown or malformed record ID or version |
| `2` | any error, including an unreachable server |

Errors are one line on stderr: `ck: <message>`. Errors from or about the server
end with the server URL. The server must be reachable: there is no local
fallback copy.

## JSON

Every read command has `--json`, with a stable, documented shape:
[docs/json.md](docs/json.md).

## Tests

```sh
cargo test -j 2 -- --test-threads=2
cargo clippy --all-targets -j 2 -- -D warnings
cargo fmt --check
```
