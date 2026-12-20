# revu — architecture

> Review GitHub pull requests from your terminal, with an AI co-reviewer.

A terminal UI for reviewing GitHub pull requests, with an optional AI review
assistant. Rust, modular monolith, package-by-feature, hexagonal modules.

## 1. Big picture

```
                     ┌──────────────────────────────────────────┐
                     │  app  (binary `revu`)                    │
                     │  ├─ bootstrap.rs   composition root (DI) │
                     │  ├─ config.rs                            │
                     │  ├─ context.rs     feature-to-feature    │
                     │  │                 mapping (ACL)         │
                     │  └─ tui/           driving adapter       │
                     └───────┬──────────────┬─────────────┬─────┘
                             │ inbound ports│             │
          ┌──────────────────▼──┐ ┌─────────▼───────┐ ┌───▼─────────────────┐
          │ pull-requests       │ │ review          │ │ ai-assistant        │
          │  domain/            │ │  domain/        │ │  domain/            │
          │  application/       │ │  application/   │ │  application/       │
          │  port/              │ │  port/          │ │  port/              │
          │  adapter/github     │ │  adapter/github │ │  adapter/claude_code│
          └─────────┬───────────┘ └───────┬─────────┘ └──────┬──────────────┘
                    │ adapters only       │                  │
       shared/      │                     │                  │
          ┌─────────▼─────────────────────▼──┐        ┌──────▼──────┐
          │ github  (client: auth, HTTP,     │        │ `claude` CLI│
          │          GraphQL, pagination)    │        └─────────────┘
          └──────────────────────────────────┘
          ┌──────────────────────────────────┐
          │ kernel  (shared value objects)   │  ← used by every crate, domain included
          └──────────────────────────────────┘
```

Features are hexagons and never depend on each other. `github` and `kernel` are libraries: they
have no domain and no ports, and belong to no feature.

### Why a Cargo workspace?

Each module is its own crate, so **the compiler enforces module boundaries**.
A feature crate does not list the other feature crates as dependencies, so it
cannot reach into them. Only the `app` crate sees every feature, and it does
the wiring.

## 2. Crates

Crates come in two kinds. Features sit directly under `crates/`; shared libraries are grouped in `crates/shared/`:

```
crates/
├── app/             composition root + UI: the only crate that sees every feature
├── pull-requests/   a feature module (hexagon): owns its domain, ports and adapters
├── …                one folder per feature (review/, ai-assistant/)
└── shared/          shared libraries: no domain, no ports; used by features, owned by none
    ├── editor/
    ├── github/
    └── kernel/
```

| Crate | Folder | Kind | Who may use it | Responsibility |
|---|---|---|---|---|
| `kernel` | `crates/shared/` | shared library | every crate, `domain/` included | Identity value objects: `RepoName`, `OrgName` (an organization's login, safe in a search query), `PullRequestRef`, `CommitSha`, `DiffSide`, `LineAnchor`, and `WebUrl` (an https link on the GitHub web host, the only kind revu hands to the browser). Each is validated when built. Plus `text::plain`, the filter for untrusted text that every crate must share. No I/O. |
| `github` | `crates/shared/` | shared library | `adapter/` modules and `app` only, never `domain/` or `port/` | Authenticated REST + GraphQL client, pagination, error mapping, token discovery (chain of responsibility: `$GITHUB_TOKEN` → `$GH_TOKEN` → `gh auth token`). No business rules. |
| `editor` | `crates/shared/` | shared library | `app` only (UI) | `revu-editor`: a multi-line text editor widget for ratatui that draws characters that show nothing (bidi controls, zero-width characters, escapes) as `⟨U+XXXX⟩` tokens. Depends on no revu crate, so it can be published on its own later. No I/O. |
| `pull-requests` | `crates/` | feature | `app` | Inbox (PRs that involve me), PR details, changed files, diff parsing, existing comments and reviews. |
| `review` | `crates/` | feature | `app` | Draft reviews (inline comments), verdict rules (approve / request changes / comment), publishing, conversation comments. |
| `ai-assistant` | `crates/` | feature | `app` | AI review sessions: prompt policy, transcript, streaming agent events. |
| `app` | `crates/` | composition root + UI | nobody | Config, DI wiring, mapping between features, ratatui TUI. |

### Feature or shared library?

- **A feature** has business rules, so it is a hexagon (section 3). Each feature has its own
  adapters, holding only the queries and mappings it needs: `pull-requests` searches and reads,
  `review` will post. A feature never depends on another feature.
- **A shared library** has no business rules. It is the plumbing several features need, so that
  none of them has to own it (if `github` lived inside `pull-requests`, `review` would have to
  depend on that feature or copy the client). Calling it is an ordinary function call, not a port.
- `kernel` is shared vocabulary with no I/O, so the domain may use it. `github` does I/O, so only
  adapters may: putting it in `kernel` would let the domain reach HTTP.
- `github` would become a hexagon of its own only if GitHub gained rules of its own that features
  shouldn't each solve, such as a cache, a rate-limit budget shared across features, or background sync.

### Configuration lives in `app`

The config file (`~/.config/revu/config.toml`) is read by the composition root, `app/src/config.rs`, not by a
crate of its own:

- **It translates at the edge.** It turns settings from outside into each feature's own types
  (`[favourites]` becomes `pull_requests::Favourites`). Features never see TOML, file paths or what happens
  when the file is missing, as with every other outside concern.
- **One file serves several features.** A config crate would either depend on all of them (a second
  composition root) or keep string-only copies of their types for `app` to map again.
- **It splits by section as it grows.** Today it has one section and is one file. When the second one
  arrives (Phase 4: local checkouts), it becomes a folder: `config/mod.rs` for the path, loading, size
  limit and error wording, plus one file per section that parses its part and maps it to its feature's
  type (`config/favourites.rs`, `config/checkouts.rs`).

## 3. Inside a feature module (hexagonal)

```
crates/<feature>/src/
├── lib.rs
├── domain/          business rules: entities, value objects, domain services, errors
│   └── model.rs     pure data + invariants (no I/O, no async)
├── application/     use cases
│   └── service.rs   implements inbound ports by orchestrating the domain
│                    and the outbound ports; holds no business rules itself
├── port/
│   ├── inbound/     use cases the feature offers (driving side)
│   │   ├── mod.rs                    re-exports each port
│   │   └── browse_pull_requests.rs   one contract per file, e.g. `BrowsePullRequests`
│   └── outbound/    what it needs from the world (driven side)
│       ├── mod.rs
│       └── pull_request_finder.rs    e.g. `PullRequestFinder`
└── adapter/
    └── github/      one folder per external system
        ├── mod.rs                the adapter type + helpers its ports share (error mapping)
        └── finder.rs             one file per outbound port it implements; private DTOs
```

Rules:

1. `domain` depends on nothing but `kernel` and the std/time/error crates: not on
   `port`, `application` or `adapter`, and nothing in it is async.
   It contains no `reqwest`, `serde` DTOs or terminal code. `kernel` itself
   adds only `url`, a parser with no I/O, for `WebUrl`.
2. `application` depends on `domain` + `port`. Its services implement the inbound
   ports and call the outbound ones; a decision about the business (is this review
   valid? which filter comes first?) belongs in `domain`, which they call. Services
   may use `futures` combinators (`try_join!`) to run port calls at the same time.
3. `port` holds traits (`#[async_trait]`, `Send + Sync`) that use domain types only.
   One contract per file, named after it, under `inbound/` or `outbound/`; each folder's
   `mod.rs` re-exports them, so callers write `port::inbound::BrowsePullRequests`.
4. `adapter` depends on `port` + `domain` + shared libraries (`github`). DTOs never leak out of an adapter.
   Like ports, one file per outbound port, in a folder per external system (`adapter/github/`).
5. Services receive their dependencies through the constructor as
   `Arc<dyn OutboundPort>`. The UI receives `Arc<dyn InboundPort>`.
   **No service locator, no global state.**
6. Each feature has its own error enum (`thiserror`). Adapters translate infra
   errors into it. Only the binary uses `anyhow`.

## 4. Principles, and where they apply

| Principle / pattern | Where |
|---|---|
| **SRP** | One reason to change per type: the diff parser, the draft-review rules and the prompt policy are separate. |
| **OCP** | New AI backend (raw Messages API, another CLI) = a new `ReviewAgent` adapter; nothing else changes. Same for GitLab later. |
| **LSP** | Any `PullRequestReader` (GitHub, fake, cached) is interchangeable; tests use in-memory fakes. |
| **ISP** | Small ports: `PullRequestFinder` (search) and `PullRequestReader` (details), not one fat "GitHubService". |
| **DIP** | Application services depend on port traits, and the domain on neither; the binary wires concrete adapters. |
| Chain of responsibility | Token discovery (`ChainTokenSource`). |
| Builder | Adapter configuration (`ClaudeCodeAgent::new(..).with_model(..)`). |
| Elm architecture / Command | TUI: `update(&mut App, Msg) -> Vec<Effect>` is pure; an `EffectRunner` performs I/O and feeds results back as `Msg`. |
| Anti-corruption layer | `app/context.rs` maps `pull_requests::PullRequest` → `ai_assistant::ReviewContext`, so features never import each other. |
| Parse, don't validate | `ReviewSubmission` can only be built through `ReviewDraft::prepare`, so an invalid review can't reach the gateway. |

## 5. Key domain concepts

- **Inbox filters:** *Favourites* (only with favourites in the config file, and then first),
  *Review requested*, *Involved*, *Mine*, *My repos* (open PRs in repos I own or collaborate on).
- **Favourites:** repositories and organizations from the config file, at most 100, each once.
- **Patch / DiffLine:** a parsed unified diff, with old and new line numbers for
  each line. `DiffLine::anchor()` gives the GitHub `(path, line, side)`
  triple that inline comments attach to.
- **ReviewDraft (aggregate):** pending inline comments kept per PR, plus the commit they were
  written against. `prepare(verdict, body)` enforces:
  - request-changes requires an explanation;
  - comment-only requires a body or at least one inline comment;
  - comments can't be empty.
- **AgentSession:** transcript + status (idle/working) + session id for resuming.
  It is updated only by applying `AgentEvent`s (`SessionStarted`, `Message`,
  `ToolUse`, `Finished`, `Failed`).

## 6. GitHub API usage

| Need | Endpoint |
|---|---|
| Inbox | GraphQL `search(type: ISSUE)` with `is:pr is:open …`, plus the head commit's `statusCheckRollup` for the CI column; *My repos* = a search with `user:@me` (repos I own; listing them is several times slower) plus `viewer.repositories(affiliations: [COLLABORATOR])` with each one's open `pullRequests` (the 50 most recently pushed), in parallel; *Favourites* = one search with a `repo:`/`org:` qualifier per favourite, plus a lookup of each name (`repository`, `repositoryOwner`), as search ignores names it doesn't know |
| Details | GraphQL `repository{pullRequest(number)}`: the only API with `reviewDecision`; plus the head commit's `statusCheckRollup` for the CI status on the Summary, and `mergeQueueEntry` (the queue's own checks aren't in that rollup) |
| Files + patches | `GET /repos/{o}/{r}/pulls/{n}/files` (up to GitHub's cap of 3,000) |
| Inline comments | `GET /repos/{o}/{r}/pulls/{n}/comments` (up to 1,000) |
| Conversation | `GET /repos/{o}/{r}/issues/{n}/comments` (up to 1,000) |
| Reviews | `GET /repos/{o}/{r}/pulls/{n}/reviews` (up to 1,000) |
| Submit review | `POST /repos/{o}/{r}/pulls/{n}/reviews` `{commit_id, event, body, comments[{path,line,side,body}]}` |
| Comment | `POST /repos/{o}/{r}/issues/{n}/comments` |

The four lists of a PR load at the same time as its details. Each list stops at its limit, and items
revu can't read (or reviews with an unknown state) are skipped; both are recorded per list
(`Incomplete`), so the screen can show "more on GitHub". Reviews come oldest first, so a cut list may
miss the newest verdicts, and a skipped review may have been one; `reviewDecision` is still right.

Memory stays bounded: each page is mapped as it arrives, each diff has at most 20,000 lines, and a PR's
diffs share a budget of 200,000 lines and 64 MiB (the bytes catch minified files, whose few lines are
very long). A file past either is `FileDiff::NotLoaded`, for the browser.

Writes (the two POSTs) are sent once and never retried by revu. A review goes in one request, so GitHub
takes all of it or none, and it always names its `event`: without one GitHub would leave it pending.
A failure says whether anything may have been posted (`PostError::may_have_posted`, from
`GithubError::outcome_unknown`): only a timeout, a dropped connection, a server error (5xx) or an
unreadable success leave it open, and then the screen reloads and looks before offering a retry.
A refusal (401, 403, 404, 422, rate limit) or a request that never left posted nothing.

## 7. AI assistant

Port: `ReviewAgent::run(AgentTurn) -> Stream<AgentEvent>`.

First adapter is **Claude Code headless**: `claude -p --output-format stream-json --verbose`.
- The prompt is sent on stdin, so large diffs never hit argv limits.
- `--resume <session_id>` is used for follow-up questions.
- The session's working directory is the local checkout when one is configured, otherwise a scratch dir.
- Stdout JSON lines are mapped to `AgentEvent`s. When the UI cancels (drops the stream), the child process is killed.

Later, a second adapter could call the Claude Messages API directly over raw HTTP,
because Rust has no official SDK. That would be a new adapter behind the same port.

### 7.1 Security design (not implemented yet)

**Threat.** PR text, code and comments are written by people we don't trust, and the agent reads all of it.
A prompt injection could make it read secrets (`~/.config/gh`, `~/.ssh`, `.env` files, cloud credentials).
It could then leak them through a network tool, or hide them in a review comment the user posts without reading closely.
We assume the injection will sometimes work, so the defences below limit what the agent *can do*. The prompt alone is not a defence.

**What the agent can read.**
- `Read`, `Grep` and `Glob` work only inside the working directory (the checkout or the scratch dir).
  Everything else is blocked with deny rules in a settings file that revu generates for each session.
- Deny rules always win over allow rules. So if "only this directory" can't be expressed directly, revu also denies the known secret locations by name:
  `~/.ssh`, `~/.config/gh`, `~/.gnupg`, `~/.aws`, `~/.config/gcloud`, `~/.kube`, `~/.netrc`, `~/.git-credentials`, and `**/.env*` inside the checkout.
  Where the platform supports it, revu adds OS-level sandboxing as well.
- A test starts a session and checks that these paths are refused.

**What the agent can run: nothing.**
- The agent gets **no Bash**. A git allowlist that blocks dangerous options one by one can be bypassed:
  `git diff --no-index <any file> /dev/null` and `git blame --contents <file>` read files outside the checkout,
  and `-C`, `--git-dir` and `--work-tree` point git somewhere else.
- Instead, revu runs git itself, with fixed arguments, and writes the results into the scratch dir for the agent to read:
  the PR's diff, `git log` of its commits, and `git blame` of the changed files.
  Branch names, `.gitattributes` and the checkout's contents come from the PR author, so every call is pinned down:
  - Revisions are only validated `CommitSha` values, passed after `--end-of-options`; never branch names
    (a branch can be called `--output=…`).
  - `--no-ext-diff --no-textconv`, so `.gitattributes` can't pick a diff driver that runs a program.
  - `-c core.fsmonitor=false -c core.hooksPath=/dev/null`, so no configured helper or hook runs.
  - git starts with every `GIT_*` variable removed (`GIT_DIR`, `GIT_WORK_TREE`, `GIT_CONFIG_*`, …),
    so the environment can't point it elsewhere or add config.
- So nothing that builds or runs project code (`cargo`, `npm`, `make`, test runners, build scripts) can run either.
- **`gh` is not available to the agent.** It would give it the user's GitHub identity and a way to post.
  revu fetches PR data itself and passes it in the prompt, or writes it to the scratch dir.
- `Edit`, `Write`, `WebFetch` and `WebSearch` are disallowed, and no MCP servers are loaded. Without a network tool, the agent has no direct way to leak data.

**Environment.**
- The child starts from an empty environment plus an allowlist: `PATH`, `HOME`, `LANG`, `TERM`, and the variables Claude Code needs for its own sign-in.
- `GITHUB_TOKEN`, `GH_TOKEN`, `GH_ENTERPRISE_TOKEN` and every other credential are therefore absent.
- The child gets a time limit and a turn limit.

**Output.**
- AI text always becomes an **editable draft** in the review composer, marked as AI-written. Nothing is ever posted automatically.
- Before a draft can be submitted, revu highlights external links and images. A Markdown image is fetched by every reader's browser, so it can leak data without anyone clicking.
- Agent output is drawn through the same filter as PR text (`plain`), which removes control, bidi, zero-width and tag characters.

**Prompt.**
- PR text goes through the same `plain` filter **before it enters the prompt**, not only before it is shown.
  Tag characters (U+E0000–E007F) are invisible on screen but readable by the model, so a hidden instruction
  would otherwise reach the agent while the user sees nothing. The filter lives in the kernel
  (`revu_kernel::text::plain`), so the AI crate can use it as well.
- The system prompt marks the PR description, diff and comments as **untrusted data**.
- This helps, but it is not relied on: it is the last line of defence, not the first.

## 8. TUI

Screens: **Inbox** → **Pull request** (tabs: *Summary*, *Files*, *Assistant*) plus modals
(compose text, help).

| Where | Keys |
|---|---|
| Global | `?` help · `Ctrl+C` quit · `o` open in browser · `r` reload |
| Inbox | `j/k` move · `Tab`/`1 2 3…` filter (5 with favourites) · `Enter` open · `q` quit |
| PR | `Tab`/`1-3` tabs · `q`/`Esc` back · `a` approve · `x` request changes · `s` submit as comment · `C` conversation comment |
| Files | `j/k` line · `n/p` file · `Ctrl+d/u` page · `c` inline comment · `d` delete draft comment · `h` hide or show comments · `A` ask AI about this line |
| Assistant | type + `Enter` send (empty Enter on a new session = full review) · `Esc` cancel/leave · `PgUp/PgDn` scroll |
| Compose modal | `Ctrl+S` submit · `Esc` cancel |

Drafts and AI sessions are kept **per PR**, so leaving a PR loses nothing.

**Untrusted text.** PR titles, bodies, comments, logins, GitHub messages and agent output are written by
other people. Views pass them through `format::plain` (the kernel's `text::plain`) before drawing, and
sorting compares them the same way (`text::visible`), so a hidden character can't move a row. Each screen's tests render it with
`view::hostile::text(marker)` in every such field, each with its own marker, and call `hostile::assert_safe` with those markers: it fails if a hostile character is drawn or a marker is missing.
