# katami

A supervisor for coding agents that learns from your sessions, in Rust. It
wraps a launch in a transparent PTY, listens to the session through hooks,
and quietly builds a memory: what you told it about yourself, your projects,
and the people you work with comes back as context in future sessions. Works
with Claude Code, codex, pi, opencode, and Antigravity (`agy`) — one shared
memory across all of them. Inspired by the memory and curation systems in
[Hermes](https://github.com/NousResearch/hermes-agent). Runs on Linux and
macOS.

## Installing

With [mise](https://mise.jdx.dev):

```bash
mise use -g github:monorkin/katami                  # install it and put katami on your PATH
mise exec github:monorkin/katami -- katami --help   # or run it once without installing
```

mise hides releases younger than 24 hours by default (`minimum_release_age`).
If the latest release is fresher than that, pin the version instead:

```bash
mise use -g github:monorkin/katami@v0.5.0
```

On [Omarchy](https://omarchy.org):

```bash
omarchy-mise-install github:monorkin/katami katami
```

Then, once:

```bash
katami setup   # shell completion + the search and relevance models (~120MB)
```

## Usage

Everything after `katami` is the command to wrap — the first word picks the
tool, the rest is passed to it verbatim:

```bash
katami claude                             # wrap a claude session
katami claude --model opus                # forward args to claude
katami codex                              # wrap codex
katami pi                                 # or pi
katami opencode                           # or opencode
katami agy                                # or Antigravity (agy)
katami ax --account private -- --dangerously-skip-permissions   # any launcher that ends in claude
```

Run `katami` with no command to see the help. The rest are subcommands:

```bash
katami memory list                        # what it has learned
katami memory search "deploy process"     # hybrid BM25 + semantic search
katami memory judge "fix the deploy"      # what that prompt would get injected, and what wouldn't
katami memory show k7m                    # one memory with its [[links]]; any unique start of its id will do
katami memory add "Title" "The fact." --entity project:/path
katami memory pull-models                 # enable semantic search and relevance judging (~120MB, once)
katami memory curate                      # consolidate and retire now

katami memory export all                  # every memory → katami-memories-<date>.zip
katami memory export k7m,b3x --to ~/pair.zip   # or one id, or a few
katami memory import ~/pair.zip           # memories already here are kept and reported
katami memory import ~/pair.zip --replace # …or the zip's copy wins
katami memory import ~/pair.zip --merge   # …or haiku writes one memory out of the two

katami link up mini                       # share memory with another of your machines, over Tailscale
katami link status                        # who's linked, who's asking to pair, what's waiting to merge
katami link accept K7M2-P9XQ              # let in a machine that isn't yours by Tailscale's word
katami link break mini                    # take a machine out of the mesh, everywhere
katami serve                              # listen for linked machines without a session running
katami memory sync                        # sync with every reachable machine and merge conflicts, now

katami log -f                             # watch what the supervisor is doing
katami relays install                     # (re)install the codex/pi/opencode/agy relays
katami relays status                      # show each relay's state

katami shell-completion install zsh       # bash, elvish, zsh, fish, nu, or powershell
```

### Wrapping codex, pi, opencode, and agy

Every launch installs a small relay into codex, pi, opencode, and agy, so a
session that shells out to another tool mid-run — asking codex for a review
from inside a claude session, say — feeds the same memory. The relays are
inert unless launched under `katami` (they gate on a socket env var), so an
installed relay never affects your normal, unsupervised sessions.

Two tool-specific notes:

- **codex** skips hooks it hasn't been told to trust. The first time the
  relay is installed, run `/hooks` inside codex once and trust the katami
  entries — otherwise codex silently ignores them. Your own codex hooks are
  preserved; katami's entries are merged in beside them.
- **pi and opencode** get a materialized extension/plugin file
  (`~/.pi/agent/extensions/katami-memory.ts`,
  `~/.config/opencode/plugins/katami-memory.js`). They're overwritten on each
  launch to stay current; don't edit them by hand.
- **agy** gets a `"katami"` entry merged into `~/.gemini/config/hooks.json`
  beside any existing named hooks.

## How it works

- **The supervisor.** `katami` spawns the tool under a pseudo-terminal and
  splices bytes verbatim — the terminal stream is never parsed, so nothing
  about the session's look or feel changes. Everything it learns arrives
  through hooks relayed to a unix socket. For claude, a per-launch settings
  overlay (passed via `--settings`, your own settings are never touched)
  registers the hooks; codex, pi, and opencode get their own persistent
  relays. A hook that can't reach the supervisor is a no-op — it can never
  wound the session.
- **Memory.** One shared SQLite store under `~/.local/share/katami/memory/`:
  observations, entity cards (one per person or project, rendered as markdown
  in `memory/cards/`), and `[[links]]` between them. A project is named after
  its `origin` remote (`github.com/acme/app`), not its folder, so its
  memories follow it across worktrees, moves, renames, and machines; a folder
  without a remote keeps its path. On every prompt the
  supervisor runs a hybrid search — FTS5 BM25 fused with static
  [Model2Vec](https://github.com/MinishLab/model2vec) embeddings, all local,
  microseconds, zero model tokens. Search can only rank, so a small
  cross-encoder ([ms-marco-MiniLM-L6-v2](https://huggingface.co/cross-encoder/ms-marco-MiniLM-L6-v2),
  run in-process with [candle](https://github.com/huggingface/candle)) then
  judges each candidate against the prompt, and only the ones it finds
  relevant are injected, with one-line pointers to their linked neighbors — a
  prompt that matches nothing gets nothing. `katami memory judge "<prompt>"`
  shows the verdicts. Every judgment is kept in the store, rejected
  candidates included, as training data for a judge tuned to your own
  memories.
- **The reviewer.** When a session stops, a detached background process feeds
  the transcript delta (your messages and the tool's conclusions, no tool
  noise) to `claude -p --model haiku` and asks what's worth remembering and
  whether a repeatable workflow deserves a skill. Its JSON is validated and
  applied in one transaction; a durable review queue means nothing is ever
  reviewed twice or lost to a crash.
- **The curator.** At most once a day, after a session ends: folds an
  entity's accumulated observations into its card, re-embeds anything the
  model missed, and archives generated skills nobody used for 90 days
  (configurable via `archive_skills_after_days` in
  `~/.local/share/katami/config.json`). Nothing is ever deleted — archived
  rows are the backup.
- **Generated skills.** Skills the reviewer proposes are materialized as
  `katami-<name>` entries in the claude config dir's `skills/` before each
  launch, and their usage is tracked through the PostToolUse hook to inform
  curation. A skills dir that's a symlink to shared territory is left alone.
  A skill is a memory of kind `skill` — titled with its name, its body the
  one-line description, a blank line, then the instructions — so
  `katami memory list --kinds skill` shows them, `katami memory edit` changes
  them, and they're shared, merged, and exported like the rest. No prompt
  ever brings one up; the tool's own skill list does that.
- **The mesh.** `katami link up <hostname|ip>` puts this machine's memory in a
  mesh with your others. There is no server: every machine holds everything,
  any two can sync, and each passes on what it picked up elsewhere — so a
  memory learned on the laptop reaches the mini PC through the desktop, and a
  machine that's off holds nobody up. Peers introduce each other, so a third
  machine only needs linking to one of the first two. The supervisor listens
  on this machine's Tailscale address while a session runs and syncs every few
  minutes; the reviewer and curator sync when they finish. Memories move
  whenever two machines are in use around the same time, or through any
  machine that's always in a session.
  - *Trust.* A device owned by the same Tailscale user is one of your
    machines and is trusted on sight. Anyone else's — tailnets are often
    shared — has to be paired: it shows a code, and nothing is exchanged until
    someone runs `katami link accept <code>` on the other machine.
  - *Conflicts.* Every write is stamped with a version vector, so a store can
    tell a newer version from one written at the same time on another machine.
    Simultaneous edits are never settled by picking a winner: both are kept,
    and after the next session haiku writes the one memory that says what each
    said. `katami memory sync` does it on the spot.
  - *What's shared.* Everything katami learns: memories of every kind, skills
    included, with their links and pin and archive state; the logs of when
    each was delivered, how the reranker judged it, which turns of a
    conversation it came from, and when a skill got used; and project renames.
    What stays put is what only means something here — transcript cursors and
    the review queue, which point at local files, path aliases, since the same
    folder can hold a different repository on the next machine, and
    embeddings, which every machine derives identically from the text in
    microseconds.
  - *One curator.* A lease in shared state says which machine folds cards and
    retires memories; it lapses when its holder is away, so the job follows
    whoever is awake. Because delivery logs are shared, a memory is only
    retired for disuse if no machine has used it.
  - The port is 5282, or `mesh_port` in `~/.local/share/katami/config.json`.
- **Export and import.** A bundle is a zip with one markdown file per memory:
  kind, class, entity, links, pin and archive state, and dates in a
  frontmatter block, then `# Title` and the body. Unzip it, fix what needs
  fixing — a project path that differs on the other machine, say — zip it
  back up, and import. Only the memory itself travels, under the id it has
  everywhere: embeddings, evidence, and delivery history stay behind, and
  embeddings are rebuilt on arrival. A bundle lands in one transaction or not at all, and importing the
  same one twice changes nothing.

## Building

```bash
mise trust && mise install         # rust, mr-boxington, cross, zig, and gh, from mise.toml
cargo build --release              # → target/release/katami
sudo make install                  # → /usr/bin/katami (/usr/local/bin on macOS)
```

A local `make install` just needs the host toolchain. With mise, cargo runs
through [mr-boxington](https://mr-boxington.jdx.dev), so git worktrees and
sibling checkouts share compiled crates instead of each growing a full
`target/`.

Cutting a release (`make release`, or `make build-all` on its own)
cross-builds static musl binaries for amd64 and arm64, which needs
[`cross`](https://github.com/cross-rs/cross) and a running Docker or Podman,
and macOS binaries for both through
[`cargo-zigbuild`](https://github.com/rust-cross/cargo-zigbuild), which needs
no Mac:

```bash
make release        # builds all four targets, publishes the GitHub release
```

`Cross.toml` pins the `:main` cross images — the default pinned images ship a
glibc too old to run a current rustc's build scripts.

## License

MIT — see [LICENSE](LICENSE).
