# katami

A supervisor for coding agents (claude, codex, pi, opencode, agy) that learns from
your sessions and injects the memory back as context. Rust, Linux and macOS,
distributed through mise. Platform differences live behind
`#[cfg(target_os)]` in `pty.rs`; `make build-all` cross-links the macOS
binaries with `cargo zigbuild`, so check a change compiles there with
`cargo zigbuild --target aarch64-apple-darwin`.

## The one rule that will bite you

**Never run anything against the real memory store.** It lives at
`~/.local/share/katami/` and holds real memories. Every test, every manual
run, every experiment goes through a throwaway `XDG_DATA_HOME`:

```bash
export XDG_DATA_HOME=$(mktemp -d)
```

katami derives its whole data dir from that, so the store, models, logs, and
launches all land in the sandbox. If embeddings are needed, symlink the real
model dir in: `ln -s ~/.local/share/katami/models $XDG_DATA_HOME/katami/models`.
Relays and codex/agy hooks also write into real config — sandbox those too with
`CODEX_HOME`, `XDG_CONFIG_HOME`, `PI_CODING_AGENT_DIR`, and `AGY_CONFIG_DIR`.

## How the pieces fit

- **`supervisor.rs`** spawns the wrapped tool under a PTY, splices bytes
  verbatim (the terminal stream is never parsed), and serves a unix socket.
  Everything katami learns arrives as hook events, not from the terminal.
- **Relays** carry the integration into each tool. claude gets a per-launch
  `--settings` overlay (`overlay.rs`, `launch.rs`) so its real settings stay
  untouched; codex/pi/opencode get persistent relay files installed by
  `relays.rs` (the TS/JS sources are embedded and materialized). Every relay
  gates on `KATAMI_HOOK_SOCKET`, so it's inert outside a supervised session.
- **`hook_client.rs`** is the thin relay claude and codex run; it formats the
  supervisor's canonical `{"context": …}` reply into each tool's hook shape.
- **`id.rs`** is a memory's one id: 8 random base32 characters, first always a
  letter, the same on every machine. The CLI resolves any unique prefix
  (`Memory::resolve`). `memories.local_row` is only SQLite's rowid pinned down
  for the FTS index and insertion order — never expose it or send it anywhere.
- **`memory.rs`** is one SQLite store: observations, cards, status, links,
  deliveries, evidence, the review queue. Schema changes bump `user_version`
  and add a migration step — see `migrate()`.
- **`search.rs`** picks what a prompt gets: hybrid BM25 + Model2Vec search
  proposes candidates, then **`reranker.rs`** (a MiniLM cross-encoder on
  candle) judges each one and only those above `RELEVANCE_FLOOR` are injected.
  Every judgment lands in `relevance_judgments` as future training data.
  Models are checksum-pinned downloads (`models.rs`); without them search
  degrades to BM25 and the top hits go out unjudged. To try it in a sandbox,
  symlink each model dir into `$XDG_DATA_HOME/katami/models/`.
- **`project.rs`** names the project a session is in: the normalized `origin`
  remote (`project:github.com/acme/app`), so the name holds on any machine,
  or the path when there's no origin. Every path a checkout is reached
  through is an alias, and `Memory::settle_project` re-homes memories from
  aliases on the spot — which is also how path-named stores migrate. A changed
  remote only inherits the old name's memories when the root commit matches.
- **`reviewer.rs`** runs after a session stops: transcript delta → durable
  `review_chunks` queue → `distiller.rs` (haiku via `claude -p`) → validated
  JSON applied in one transaction. **The reviewer and curator always use
  `claude -p` for every tool's transcripts**, so claude must be installed.
- **`transcript.rs`** + `transcript_{codex,pi,opencode,agy}.rs` parse each tool's
  session format behind one `Source` abstraction. Each parser structurally
  filters katami's own injected context so the store never eats its output.
- **`curator.rs`** consolidates observations into cards and retires unused
  skills, at most once a day.
- **The mesh** shares memory between machines with no server, in layers:
  - **`version.rs`** — version vectors: newer, older, same, or concurrent.
  - **`replica.rs`** — what a store knows and what it does with arrivals.
    Every write gets a dot (node + clock tick) **from SQLite triggers**
    (`STAMP_TRIGGERS` in `memory.rs`), so no write path can forget; a write
    from a peer carries its own dot and the triggers skip any update that
    changes the dot. `delta_for(knowledge)` is everything a peer hasn't caught
    up with, relayed writes and unmerged siblings included. Concurrent
    versions become `memory_siblings`, never a last-writer-wins.
  - **`merger.rs`** — haiku merges siblings after a session (reviewer,
    curator, `memory sync`), never on a hook or inside a sync.
  - **`mesh.rs`** — the wire (newline-delimited JSON over TCP, one connection
    = hello → pull → push), admission, and the supervisor's listener + 5-minute
    sync loop. **`peers.rs`** is the gossiped peer list and pairing codes;
    **`tailscale.rs`** is trust: same Tailscale user ⇒ admitted, anyone else
    must be paired. **`shared.rs`** is the curator lease. **`link_cli.rs`** is
    `katami link up|break|accept|status`, `katami serve`, and `memory sync`.
  - Three things travel, each the cheapest way that's safe for it:
    **memories** (every kind — a generated skill is `Kind::Skill`, not a table
    of its own) as versioned records; the **logs** (`memory_deliveries`,
    `relevance_judgments`, `memory_evidence`, `usage`) as write-once rows with
    dots from the same clock, listed in `LOGS` in `replica.rs` — add a log
    there and give it dot columns plus a stamp trigger; and **gossip** (peers,
    the lease, remote-to-remote renames, root commits), small and
    last-writer-wins.
  - Deliberately per machine: cursors and the review queue (they point at
    local files), path aliases (the same folder can be a different repository
    elsewhere — sharing them would re-home memories into the wrong project),
    and embeddings (derived identically everywhere, rebuilt on arrival).
  - To try it in a sandbox, give each `XDG_DATA_HOME` its own
    `katami/config.json` with a distinct `mesh_port` and run
    `katami serve` in each; they bind this machine's Tailscale IP and
    trust each other on sight. `KATAMI_MESH_LISTEN=127.0.0.1:<port>` binds
    loopback instead, which Tailscale doesn't vouch for, so it exercises
    pairing.
- **`transfer.rs`** is `memory export`/`import`; **`bundle.rs`** is the format
  (a zip of markdown files with flat `key: value` frontmatter, no YAML crate).
  `memory::Portable` is what travels. Import decides everything first —
  including `--merge`'s haiku calls through `distiller.rs` — then applies it
  in one transaction. An identical twin anywhere means unchanged, and an
  archived arrival is added as history rather than contesting a live memory.

## Style

Match the surrounding code, which follows the ax conventions:

- Flat `src/*.rs`, no submodule directories.
- `anyhow` everywhere; error messages are advice with an em dash and a next
  step ("no memory with id 5 — see `katami memory list`").
- Every module opens with a `//!` doc explaining *why*, not mechanics. Almost
  no inline comments — a comment usually means the code should read better.
- Prose-like names, `|it|` closures, let-chains and let-else where they read
  well. Sync only — threads and mpsc, no async runtime.
- Named enums over stringly-typed fields (`Kind`, `Tool`, not `&str`).
- Tests live inline in `#[cfg(test)] mod tests`; fixtures under the scratch
  temp dir, never the real store.

## Commands

```bash
cargo build --release      # → target/release/katami
cargo test                 # inline unit tests
make install               # → /usr/bin/katami (host toolchain)
make release               # cross-build musl amd64/arm64, publish GitHub release
```

`make release` needs `cross` and Docker/Podman for Linux, and `zig` plus
`cargo-zigbuild` (both in `mise.toml`) for macOS; `Cross.toml` pins the `:main`
images because the default pinned ones ship a glibc too old for a current
rustc.

## CLI shape

`katami <tool> …` supervises whatever follows — the first word picks the
adapter (`katami claude`, `katami codex`, `katami ax --account x -- …`). Bare
`katami` prints help. Reserved subcommands (`memory`, `link`, `serve`, `log`, `relays`,
`setup`, `upgrade`, `hook`, `review`, `curate`, `shell-completion`) are listed
in `SUBCOMMANDS` in `main.rs`; anything else in the first position is a
launcher.
