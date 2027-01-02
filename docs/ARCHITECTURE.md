# revu — architecture

> Review GitHub pull requests from your terminal, with an AI co-reviewer.

A terminal UI for reviewing GitHub pull requests, with an optional AI review
assistant. Rust, modular monolith, package-by-feature, hexagonal modules.

## 1. Big picture

```
                     ┌──────────────────────────────────────────┐
                     │  app  (library + binary `revu`)          │
                     │  ├─ bootstrap.rs   composition root (DI) │
                     │  ├─ config/        one file per section  │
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
├── app-tests/       tests only: the whole app, driven by keys against a fake GitHub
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
| `app` | `crates/` | composition root + UI | `app-tests` only | Config, DI wiring, mapping between features, ratatui TUI. A library, so tests can drive it whole; the `revu` binary only reads the command line and calls it. |
| `app-tests` | `crates/` | tests | nobody | The whole app, driven by keys against a fake GitHub (see *Testing against a fake GitHub*). No code of its own outside `tests/`. |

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

The config file (`~/.config/revu/config.toml`) is read by the composition root, `app/src/config/`, not by a
crate of its own:

- **It translates at the edge.** It turns settings from outside into each feature's own types
  (`[favourites]` becomes `pull_requests::Favourites`). Features never see TOML, file paths or what happens
  when the file is missing, as with every other outside concern.
- **One file serves several features.** A config crate would either depend on all of them (a second
  composition root) or keep string-only copies of their types for `app` to map again.
- **One file per section.** `config/mod.rs` has the path, loading, size limit and error wording; each
  section's file parses its part and maps it to its feature's type: `favourites.rs`, `pr_list.rs` (which
  also saves the sort) and `assistant.rs` (the spending cap per turn: $1.00 unless set, from $0.01 to $20,
  and never off) and `checkouts.rs` (`[[checkouts]]`: each repository's local clone, a full path or one
  under `~`, for the assistant's `Checkouts` port; names match without regard to case, as GitHub's do).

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
| Anti-corruption layer | `app/context.rs` maps `pull_requests::PullRequest` → `ai_assistant::ReviewContext`, so features never import each other: the details, each file with its diff written back as text (`Patch` is `Display`, and reads back the same), the discussion with revu's words for states and roles (a pending review, the reviewer's own draft, is left out), and the lists GitHub cut. Nothing is cleaned there: the prompt policy does that. |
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
  It changes only by beginning a turn (one at a time) and by applying `AgentEvent`s
  (`Started`, `Text`, `ToolUse`, `Finished`, `Capped`, `Failed`); events after a cancelled turn are dropped.
  Only a turn that ended `Capped`, in a session, can be continued.
  The session id comes from the agent's output and goes back on its command line, so it is checked
  (letters, digits, `-`, `_`, starting with a letter or digit, so it can't pass for an option).
- **PromptPolicy:** a `ReviewContext` and an `Ask` (full review, a question, or continue) become a `Prompt`:
  revu's system text, the message, and files for the working directory (see §7.1, *Prompt*).

## 6. GitHub API usage

| Need | Endpoint |
|---|---|
| Inbox | GraphQL `search(type: ISSUE)` with `is:pr is:open …`, without CI (each PR's status was about 0.7 s of a 2.5 s search with 50 results); then, once the list is shown, one more query for the page (sent by the app as its own effect, so it never holds the list back), an alias per PR, reading the head commit's checks: every check gives the CI column's dimmed, display-only status, and the required ones its value and the sort: `isRequired(pullRequestNumber:)` on each check, and, for required checks that haven't reported yet, the base branch's `rules` (rulesets) and REST `GET /repos/{owner}/{repo}/branches/{branch}` once per base branch, reused for 5 minutes across tabs and refreshes (classic protection; GraphQL's `branchProtectionRule` is null without admin access), unknown when that can't be read; *My repos* = a search with `user:@me` (repos I own; listing them is several times slower) plus `viewer.repositories(affiliations: [COLLABORATOR])` with each one's open `pullRequests` (the 50 most recently pushed), in parallel; *Favourites* = one search with a `repo:`/`org:` qualifier per favourite, plus a lookup of each name (`repository`, `repositoryOwner`), as search ignores names it doesn't know |
| Details | GraphQL `repository{pullRequest(number)}`: the only API with `reviewDecision`; plus the head commit's `statusCheckRollup` for the CI status on the Summary, and `mergeQueueEntry` (the queue's own checks aren't in that rollup) |
| Files + patches | `GET /repos/{o}/{r}/pulls/{n}/files` (up to GitHub's cap of 3,000) |
| Inline comments | `GET /repos/{o}/{r}/pulls/{n}/comments` (up to 1,000); `subject_type: "file"` marks a comment on the whole file (GitHub gives it `line: 1`, which revu drops), so a thread knows it even when its status can't be read |
| Thread status | GraphQL `pullRequest{reviewThreads}` (REST doesn't say): `isResolved`, `resolvedBy`, `isOutdated` and the first comment's `fullDatabaseId` (a string; `databaseId` is deprecated), which finds the thread among the inline comments; 100 a page by cursor (up to 1,000). Read beside the other reads, for at most 10 s, a limit the read keeps itself (the inspector stops waiting 1 s later, for a reader that didn't); if the first page fails or takes longer, the pull request still opens and its threads say "resolution unknown"; a later page that fails or runs out of time keeps the earlier ones, cut |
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

### Testing against a fake GitHub

Unit tests live next to the code they test: the domain, the adapters' mapping from canned JSON, the
services against in-memory fakes of their ports, and the TUI through `update` and a `TestBackend`
screen. Integration tests (`crates/*/tests/`) run the real chain below the UI, service → adapter →
`GithubClient` → HTTP, against [`wiremock`](https://crates.io/crates/wiremock), a fake GitHub that
each test starts on `127.0.0.1`. They check the requests revu sends (paths, bodies, headers), how it
reads GitHub's answers (pages, cut lists, errors, rate limits), and that after no clear answer nothing
is posted twice (`.expect(1)` on the POST). They need no account, no token and no network.

The client sends its token over https only. Tests reach the fake through
`GithubClient::for_test_server`, behind `revu-github`'s `test-server` feature: plain http to
`127.0.0.1` or `localhost` with a port, nothing else. Never through a proxy, either: reqwest would
send the requests to `$HTTP_PROXY`, which makes no exception for `127.0.0.1`, so CI runs the tests
behind a dead one. Crates turn the feature on only under `[dev-dependencies]`, so it never reaches
the `revu` binary, and CI fails if it does.

App tests (`crates/app-tests`) go one step further: the whole app, as you use it. Each starts revu
as `main` does (`bootstrap::wire_with` with a client for the fake, then `tui::Session`), presses
keys, takes GitHub's answers in, and checks what's drawn (a `TestBackend` screen) and what reached
GitHub. They cover the flows that cross every layer: startup, opening a pull request, posting a
comment or a review and the list refreshing after it, a refusal, starting on a pull request, and
a hostile title drawn harmless. Each step waits for what it expects, 5 s at most, never a fixed
sleep; requests the app sends together aren't expected in any order. They don't cover the terminal
itself (keys reach `Session` directly), the browser, or timers such as the list's catch-up refresh
20 s after a post, which unit tests cover.

Checking against the real GitHub stays manual: live runs on a private sandbox repository, each with
its owner's go-ahead, never in CI.

## 7. AI assistant

Ports: `AssistReview::ask(context, ask, resume)` (inbound) builds the prompt and hands an `AgentTurn`
to `ReviewAgent::run(turn)` (outbound). Both return a `tokio::sync::mpsc::Receiver<AgentEvent>`; the
last event is `Finished`, `Capped` or `Failed`, and dropping the receiver stops the turn. A follow-up question in a
session sends only the question; a full review sends the pull request again, as it may have changed, and the
working directory is emptied first, so an old diff can't be read as the new one. When everything fits in the
message, the agent is told its folder is empty, so it doesn't spend tool uses looking.

A question can be about one line of the diff (`Ask::AboutLine` with a `LineAsk`): the line's
`path:line` and side, the commit the reviewer saw it on, up to 10 diff lines on each side of it, each cut
at 500 characters, and the question, or none to have the line explained. The line and its diff are the
pull request's text, so they are framed as data, cleaned before they are cut, the line marked `>>`. They
have the message's last frame to themselves, and the ask names it: on a first turn the pull request's
frame comes before it, and text in there that looks like a line asked about can't pass for it, since it
can't close its frame. In a session that already has the pull request, only that frame comes, with a
fresh code, then the question. The transcript names the line with its path cleaned.

A turn that reaches its spending limit ends `Capped`, not failed: the reviewer may let it continue
(`Ask::Continue`), which resumes the session asking it to carry on where it stopped, and telling it that
what it asked to look up last may not have been. Claude Code checks the limit between steps, so a turn can
pass it by one step. What Claude Code reports a turn cost is the
session's total, resumed turns included (seen live): `AgentSession` keeps the last total and gives each
turn the difference (`Cost`), and the tab shows both once there is more than one turn.
`AssistReview::close(session)` ends a session: see *What the agent can read* below.

*(Being built: see Devin in the roadmap.)*
**Which agent.** Two adapters implement `ReviewAgent`: Claude Code (below and §7.1) and Devin (§7.2). Each turn names
its agent (`Agent`), and the service hands it to that agent's adapter. Who chooses, the first that did:
1. The reviewer, for one pull request: `A` on its *Assistant* tab. It lasts while revu runs; the config isn't changed.
2. The config, for a repository: `[assistant.repos."owner/name"] agent`, so work code can go to one company and
   personal code to another. Names are compared ignoring case, as GitHub does: otherwise one opened as `Acme/API` would
   silently get the default agent, and go to the other company.
3. The config, for the rest: `[assistant] agent`, Claude Code unless set.

revu never picks another agent by itself, say because one isn't installed: either sends the pull request's text to its
maker's servers. So before the first turn with an agent, the *Assistant* tab says which one it is, whose servers they
are, and that what the company may do with the code, training included, depends on the reviewer's plan there. The
question line is titled with the agent that gets the question.

**Two agents on one pull request.** Each has a conversation of its own there, with its own session, folder, cap and
cost, and sees nothing of the other's. Choosing an agent shows its conversation and leaves the other as it is, a
running turn included, so both can review at once.

What a turn costs is in the unit its agent reports (`Spend`): dollars from Claude Code, ACUs from Devin. revu
converts neither. Each agent has a table of its own in the config, for its cap and what else comes to be set for it
(`[assistant.claude-code]`, `[assistant.devin]`).

The first adapter is **Claude Code headless**: `claude -p --output-format stream-json --verbose`.
- The prompt is sent on stdin, so large diffs never hit argv limits.
- `--resume <session_id>` is used for follow-up questions.
- The session's working directory is always a scratch dir revu made, never the reviewer's clone. With a local
  checkout (4e), revu copies the project as of the PR's head commit into it (see §7.1, *What the agent can run*).
- Stdout JSON lines are mapped to `AgentEvent`s. When the UI cancels (drops the stream), the child process is killed.
  However a turn ends, and as revu quits, what the agent's program started is killed with it: each program leads a
  process group of its own. This cleans up, it doesn't contain: what leaves the group on purpose (`setsid`) goes on. On
  Windows only the program itself is killed. Neither can hold up a turn: once the program is gone, revu waits for the
  end of its output for a few seconds at most.

Later, another adapter could call the Claude Messages API directly over raw HTTP,
because Rust has no official SDK. That would be a new adapter behind the same port.

### 7.1 Security design

**Threat.** PR text, code and comments are written by people we don't trust, and the agent reads all of it.
A prompt injection could make it read secrets (`~/.config/gh`, `~/.ssh`, `.env` files, cloud credentials).
It could then leak them through a network tool, or hide them in a review comment the user posts without reading closely.
We assume the injection will sometimes work, so the defences below limit what the agent *can do*. The prompt alone is not a defence.

How it's done is in `ai-assistant`'s `adapter/claude_code/`: `command.rs` holds the options, settings and
environment in one place, with tests; `mod.rs` checks and runs `claude`; `tests.rs` drives a fake `claude`.

**Which `claude`.** revu runs `claude -p` and first checks its `--help` for every option the lock-down needs
(`--restricted`, `--tools`, `--strict-mcp-config`, `--permission-mode` with `dontAsk`, `--max-budget-usd`,
`--disable-slash-commands`). A `claude` lacking one is refused, with its version and what to update; there is
no second, weaker setup.

**What the agent can read.**
- Its tools are `Read`, `Grep` and `Glob` (`--tools`), and `--restricted` confines them to the working
  directory: a fresh folder only the user can open (0700), holding only the files revu wrote. A follow-up turn
  runs in its session's folder, where `claude --resume` finds it.
- Claude Code keeps each conversation in a folder of its own, `projects/<the working directory's path, each
  character but a letter or digit turned into ->` in its config folder (`CLAUDE_CONFIG_DIR`, else `~/.claude`),
  which is what `--resume` reads. The path is the system's: macOS reports the real one, Windows may keep the short
  names it was given, so revu removes the folder under both names. It holds the PR's text the agent saw. When a session is closed, or revu exits,
  revu removes its working directory and that folder, once no turn in the session runs; a session closed while a
  turn runs stays closed. The working directory is new, so the folder holds that session alone; revu never
  follows a link there. Closing the terminal (SIGHUP) or SIGTERM (closing the console window on Windows)
  quits revu the usual way, so this still runs; a crash or `kill -9` leaves both behind, as with any Claude Code
  session.
- Deny rules always win over allow rules. So, though `--restricted` already keeps reads in the folder, the settings
  revu passes (`--settings`) also deny the known secret locations by name:
  `~/.ssh`, `~/.config/gh`, `~/.gnupg`, `~/.aws`, `~/.config/gcloud`, `~/.kube`, `~/.netrc`, `~/.git-credentials`
  (and, with checkouts in 4e, `**/.env*` inside the checkout). The same settings turn off every hook.
- `--permission-mode dontAsk`: nobody is there to approve anything, so whatever would need approval is refused.
- revu checks what `claude` reports: the session's first event must list no tool but those three and the `dontAsk`
  mode, and a use of any other tool stops the turn. Both kill the process. The check fails closed: a report that
  leaves out its tools, its mode or its session id is stopped too, and nothing but an error passes before it, so a
  later `claude` that reports differently is stopped rather than waved through.
- Where the platform supports it, revu may add OS-level sandboxing later.

**What the agent can run: nothing.**
- The agent gets **no Bash**. A git allowlist that blocks dangerous options one by one can be bypassed:
  `git diff --no-index <any file> /dev/null` and `git blame --contents <file>` read files outside the checkout,
  and `-C`, `--git-dir` and `--work-tree` point git somewhere else.
- Instead, revu runs git itself, with fixed arguments, and writes the results into the scratch dir for the agent to read:
  the project's files as of the PR's head commit and `git log` of its commits (`git blame` may come later: #137).
  This is the `Checkout` port, and its adapter `adapter/git/`. It reads commits only (`ls-tree`, `cat-file --batch`,
  `log`), never the working tree, so nothing uncommitted reaches the agent, and no filter or diff driver runs.
  Branch names, `.gitattributes` and the checkout's contents come from the PR author, so every call is pinned down:
  - Revisions are only validated `CommitSha` values, passed after `--end-of-options`; never branch names
    (a branch can be called `--output=…`).
  - On a command that diffs (none yet), `--no-ext-diff --no-textconv`, so `.gitattributes` can't pick a diff
    driver that runs a program.
  - `-c core.fsmonitor=false -c core.hooksPath=/dev/null`, so no configured helper or hook runs.
  - git starts with every `GIT_*` variable removed (`GIT_DIR`, `GIT_WORK_TREE`, `GIT_CONFIG_*`, …),
    so the environment can't point it elsewhere or add config: from an empty environment plus `PATH`, the home
    and config folders (for the reviewer's own git config) and the temporary folder.
  - `-c log.showSignature=false`, so no signature is checked with a program, and `-c safe.bareRepository=explicit`,
    so git never takes a folder the PR wrote for a repository of its own. That also refuses a bare clone
    (a mirror, say) as the reviewer's folder, since it's found from the folder rather than named: to be settled
    when part 3 adds the setting, by naming the git folder explicitly or by saying a bare clone isn't supported.
  - `GIT_NO_REPLACE_OBJECTS=1`, so a replacement ref (`refs/replace/`, which a mirror clone brings) can't change
    what a commit appears to hold.
  - **Offline** (#19): in a partial clone, git fetches missing objects on its own. `-c protocol.allow=never` and
    an empty `GIT_ALLOW_PROTOCOL` refuse every transport (the variable outranks every `protocol.*` setting, the
    reviewer's own config included), and `GIT_NO_LAZY_FETCH=1` keeps git from trying. They don't all hold
    alone: a `protocol.<name>.allow=always` in the reviewer's config beats `protocol.allow=never`, and a git that
    doesn't know `GIT_NO_LAZY_FETCH` ignores it. `GIT_ALLOW_PROTOCOL` covers both, so it isn't redundant.
    A missing object, a file in a blobless clone or a folder in a treeless one,
    is then an error revu reports; it never fetches. Tests read `--filter=blob:none` and `--filter=tree:0` clones,
    with and without `GIT_NO_LAZY_FETCH` and with a config that allows the transport, and check nothing was fetched.
  - A shallow clone's history stops where it was cut, and git doesn't fill it: the log of the PR's commits is then
    marked as possibly incomplete. It may stop short, or, when the base's side was cut above where the two
    met, list commits that aren't the PR's (a test shows both).
  - The log is read as git writes it, a field at a time: at most 256 bytes of an author's name and 64 KiB of a
    message are kept (counted again once made text, as each byte that isn't UTF-8 becomes three), and the commit
    is marked as cut. The log stops there, marked as having more: git stores messages of any size, and a few
    hundred kilobytes of objects can hold gigabytes of them, which reading on would mean reading.
  - git loads a commit whole to read any of it, so the PR's head and base are refused when larger than 1 MiB,
    sized from the object's header alone. GitHub refuses a 256 MiB commit ("non-blob object size limit exceeded",
    seen in a push to a sandbox); its exact limit isn't known, so a commit between the two can still be large,
    and git holds it while listing the log.
  - Listing a commit's tree counts its folders against the limit, so a tree of nested folders and no file
    (a few kilobytes that unfold into billions of paths) stops at the limit at once.
  - No path longer than 4,096 bytes is read, and no more than one path's worth of git's output is held at a
    time: git nests folders thousands deep with names of any length, so a few megabytes of objects would
    otherwise list as gigabytes of paths. Such a commit is refused as a whole, without naming the path.
  - A commit git can't open or read is an error, not a missing commit, so revu doesn't suggest a fetch that
    wouldn't help.
- **The copy** (`copy_project`, rules in `domain/project.rs`). Every path is the PR author's, so a path is copied
  only once each part is safe to create on Linux, macOS and Windows. Refused, and listed in the manifest, cleaned:
  - parts that are empty, `.` or `..`, and a path that isn't UTF-8;
  - any part naming `.git`: in any case, with dots or spaces after it (Windows drops them), or as Windows' short
    name `GIT~1`, so the copy can never hold git config or hooks;
  - control characters, characters that hide (a `.g`, a zero-width joiner and `it` is `.git` on HFS+), and the ones
    Windows forbids (`\ : * ? " < > |`, which also rules out `C:` and NTFS streams);
  - parts ending with a dot or a space, device names Windows reserves (`CON`, `nul.txt`, `COM1`, `LPT¹`), parts
    over 255 bytes;
  - two paths that are one where case is ignored (folded fully: `ſ` is `s`, `ß` and `ẞ` are `ss`), or a file
    where another path needs a folder: the first wins. Two Unicode forms of one name (`é` as one character or
    two) are left to the disk, which alone knows its rules: each file is created only if it isn't there.
  - instructions or settings an agent may load from the folders it reads, at any depth and in any case (folded too:
    `.mcp.jſon`). Claude Code's are `CLAUDE.md`, `CLAUDE.local.md`, `.mcp.json` and anything in a `.claude` folder;
    Devin's are `AGENTS.md`, `AGENTS.local.md`, `AGENT.md`, `.windsurfrules`, and anything in a `.agents`, `.devin` or
    `.cognition` folder; it runs the commands set in the last two (§7.2). The copy is the same whichever agent gets it.
    There they'd be the PR author's instructions to the agent; the diff still shows any change to them.
  Links and submodules are listed, never copied. A file over the limit for one file (1 MiB by default), past the
  limit for all (50 MB), or binary (a NUL in its first 8,000 bytes) is left out and listed; the copy goes on.
  Binaries are found only once read and don't count against the total: up to twice the total is read, and the
  total is kept to as files are. Only
  the files the plan keeps are read, at the size the tree gave: git answering with another size is an error.
  The manifest and the pull request's commits are written for the agent beside the files; a log that can't be
  listed (a shallow clone without the base, or a base GitHub didn't give) says why in its place, and the files
  are still copied.
- **Where it goes** (`adapter/project_files.rs`). On a turn that brings the pull request (a first turn, or a full
  review again), the service finds the repository's clone through the `Checkouts` port and copies off the async
  threads, before the agent starts. The agent's folder is emptied as always, then holds `diff/` (what didn't fit
  in the message), `revu/manifest.txt` and `revu/commits.txt` (framed with the turn's tags, like the diffs), and
  `project/`, the copy. The copy sits in a folder of its own, so no path of the author's can stand in for one of
  revu's files. Nothing there is overwritten or followed: each folder is made by revu (one already there is used
  only if it is a folder, never a link) and each file is created only if no entry has its name. A file the disk
  refuses, that way (two Unicode forms of a name on APFS, two cases on a disk that ignores case) or any other (a
  path past macOS' 1,024 bytes), is listed with the reason in `revu/not-written.txt`, unframed like the copy, and
  the prompt says both are the author's: one file never costs the whole copy. revu's note in the transcript
  says where a copy came from and how much it holds. A copy that fails (no such commit in the clone, a corrupt
  object, a bare clone) says why instead, with the `git fetch` that would help (`pull/N/head` for the head
  commit), and the review goes on from the diff. A follow-up keeps the folder as it is. A reviewer who stops the turn
  stops the agent at once, even while it is quiet; a copy already running finishes in the background, unused.
- So nothing that builds or runs project code (`cargo`, `npm`, `make`, test runners, build scripts) can run either.
- **`gh` is not available to the agent.** It would give it the user's GitHub identity and a way to post.
  revu fetches PR data itself and passes it in the prompt, or writes it to the scratch dir.
- `Edit`, `Write`, `WebFetch` and `WebSearch` are disallowed, and no MCP servers are loaded (`--strict-mcp-config`,
  `--no-chrome`, `--disable-slash-commands`). Without a network tool, the agent has no direct way to leak data.

**Environment.**
- The child starts from an empty environment plus an allowlist: `PATH`, `HOME`, `USER`, `LOGNAME`, the locale,
  the temporary folder (and their Windows names, with `PATHEXT` and `ComSpec`, matched in any case as Windows
  does), what Claude Code needs to sign in to Anthropic (`ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`,
  `ANTHROPIC_BASE_URL`, `CLAUDE_CODE_OAUTH_TOKEN`, `CLAUDE_CONFIG_DIR`), and proxy settings in either case.
  revu adds `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1`.
- `GITHUB_TOKEN`, `GH_TOKEN`, `GH_ENTERPRISE_TOKEN` and every other credential are therefore absent. Claude on
  Bedrock, Vertex or Foundry would need its cloud credentials passed; that isn't supported yet.
- Limits on each turn: spending (`--max-budget-usd`: `[assistant] max_cost_per_turn`, $1.00 unless set),
  time (15 minutes) and tool uses (100);
  revu kills the process past either of the last two, and when the reviewer cancels. The time limit and cancelling
  cover the whole turn, waits included. After its result, `claude` gets a few seconds to exit on its own (it may
  still be saving the conversation) before it is killed, and the result is shown once it's gone.
- A `claude` whose `--help` fails is reported as broken, with what it printed, not as too old.
- The prompt goes on stdin, never on the command line, where other programs could read it.

**Output.**
- AI text always becomes an **editable draft** in the review composer, marked as AI-written. Nothing is ever posted automatically.
- Before a draft can be submitted, revu highlights external links and images. A Markdown image is fetched by every reader's browser, so it can leak data without anyone clicking.
- Agent output is drawn through the same filter as PR text (`plain`), which removes control, bidi, zero-width and tag characters:
  its words, the tools it used and on what, and why a turn failed. Its words and a failure's text are drawn behind the gutter
  (`│`), on every row, so they can't pass for revu's own lines, such as the offer to go on at the cap; a tool's line is cut
  at the edge, after revu's `·`.

**Prompt** (`PromptPolicy`, in the `ai-assistant` domain).
- PR text goes through the same `plain` filter **before it enters the prompt**, not only before it is shown.
  Text of several lines (the description, diffs) is cleaned line by line, tabs as four spaces, so code keeps its lines.
  The reviewer's own question is cleaned the same way: it sits outside the frame as the reviewer's words, and a
  snippet pasted from the PR could carry hidden characters.
  Tag characters (U+E0000–E007F) are invisible on screen but readable by the model, so a hidden instruction
  would otherwise reach the agent while the user sees nothing. The filter lives in the kernel
  (`revu_kernel::text::plain`), so the AI crate can use it as well.
- The system prompt marks the PR description, diff and comments as **untrusted data**. They sit between tags named
  with a random code for the run (`untrusted-pr-data-<32 hex digits>`, from the standard library's randomly keyed
  hasher), so the text can't close the frame early: it is written before the code exists. If the text holds the
  code anyway, no prompt is built.
- The frame holds the PR's details, its description, its **discussion** (reviews with their verdicts, the
  conversation, and inline threads with their file and line, or "not on a line" when outdated or about a whole
  file; each remark with its author, role and time) and the changed files with their diffs. Whether a thread
  was resolved or is outdated is read (GraphQL, §6) and shown on the Files tab, but the agent isn't told yet
  (#117).
- **Each line of a diff comes after its number**: the one the *Files* tab shows, in the new version of the file, or in
  the old one for a removed line. An agent left to count from a hunk's header gets it wrong: in a live review Devin
  pointed to lines up to 38 off. revu writes the numbers, so nothing in the pull request can change one.
- Diffs past a budget (200 KB) go into files the agent reads, framed the same way. revu names them
  (`diff/0001.diff`, by position): a path from the PR never becomes a file name. A discussion past 100 KB goes
  into `discussion.txt` the same way.
- When a list was cut by GitHub or had items revu couldn't read (files, reviews, conversation, inline comments),
  revu says so outside the frame, in its own words, and asks the agent to say its review covers only what it got.
- A line asked about is cleaned the same way, each diff line kept on one row, so a line break in the
  code can't start a second row marked `>>`.
- After the run's rules, the system prompt carries revu's **review guide** (`domain/review_guide.md`): what to
  look for by what the diff touches, the security threat model, severities, the full review's format and its
  verdicts. It is compiled in and sent on every turn, follow-ups included, rather than left as a file for the agent
  to read: a file can go unread, and the working directory holds the PR's files. It names no agent and no tool,
  so another agent's adapter would send the same guide.
- This helps, but it is not relied on: it is the last line of defence, not the first.

### 7.2 Devin

*(Being built: what the roadmap doesn't tick isn't there yet.)*

The second adapter (`adapter/devin/`) runs **Devin's local agent**: the reviewer's own `devin` program (the Devin
CLI), spoken to over the [Agent Client Protocol](https://agentclientprotocol.com) (`devin acp`: JSON-RPC, one
message a line, on stdin and stdout). The threat is §7.1's, and so are the answers; this section says what differs.
What it states about `devin` was checked from 2026-12-28 to 30 with `devin` 3000.18.13 on macOS: from its docs, by
probes that reach no model, and in a live check with the owner's go-ahead.

**Why not a cloud session.** Devin's API starts a session on a machine in Cognition's cloud, with a shell and a
network. Against what revu promises:

| revu's rule | Cloud session (API v3) | Local agent |
|---|---|---|
| It can't post, push or open a PR | Only under a *security profile* an organization's admin sets up, and attaching one takes a key that may also edit them | It has no tool for it, and revu doesn't go on with a plugin that could add one (below) |
| It runs nothing, and reads only what revu gave it | A shell, a network, and the repositories Devin is connected to | Three read tools: revu answers each use, and stops the turn if one didn't ask. It would run commands a project sets, so revu leaves it none to find. An organization's own plugin can still run one as the session opens (below) |
| Spending is capped per turn | Per session, in whole ACUs, with no documented way to raise it and continue | It reports its total after each step, and revu stops it |
| Closing a conversation deletes it from this machine | It's never on this machine: it stays in Cognition's cloud, where the API can end or archive it but not delete it | It's in one folder, which revu removes. What Cognition keeps is another matter (below) |
| revu keeps no key | An API key, for revu to store | Its own login (`devin auth login`) |
| Its work shows as it happens | Messages, by polling, without the tools it used; the API that streams is marked unstable | Each step, as it happens |

**A turn.**
1. `devin acp --process-model in-process`: without that option the agent runs in a background process every `devin`
   shares, which killing this one wouldn't stop. Its `--help` is checked for the option first; it came later than
   every setting below, so a `devin` without it is refused as too old, as with Claude Code.
2. `initialize`, then `session/new`; for a follow-up `session/load`, which first plays the conversation back (skipped).
3. `session/set_mode` to `ask`, its read-only mode. `devin` answers "done" to a mode it doesn't have, and goes to the
   one that edits, so the answer proves nothing: revu goes on only once `devin` reports being in `ask`, and any other
   mode reported later stops the turn. So does news of a session revu didn't open. A resumed session reports its mode
   again, even if it was left in `ask` (seen).
4. `session/prompt`. `devin` takes no system prompt this way, so revu's instructions open the session's first message;
   later messages don't repeat them. A message that starts with `/` is a command to `devin` (`/bypass` lifts its
   limits; on a later line it's only text), so the adapter refuses to send one. revu's messages start with its own words.
   An `@path` or a `file://` link in it, which a pull request could hold, doesn't make `devin` open the file (seen).
5. Text arrives in pieces, joined until the agent does something else. Devin cites code with tags of its own
   (`<ref_snippet file="…" lines="…" />`), which become `path:lines` in a code span, with the path the pull request gives
   the file: what revu asks for, and what `f` turns into a draft comment.

**What it can read.** By default its read tools open any file the reviewer can, without asking: in the live check, one
outside its folder and one behind a link. So revu's settings make every read ask (`"ask": ["Read(/**)"]`), and revu
answers:
- It allows a read, once, only when both what `devin` asks for (`Read(<folder>)`, with links resolved) and the path the
  tool was given resolve to inside the working directory. Anything else is refused, and the agent goes on without it.
- **There are no links to follow.** A search is allowed for a folder, and could follow a link in it to somewhere else
  without asking again. So `work/` holds none: revu writes plain files only, and a project's copy lists links but
  doesn't hold them (§7.1, *The copy*). Before each start the adapter looks for one anyway, and doesn't start `devin`
  if there is one.
- It picks the answer by its kind, `allow_once`: "switch to bypass mode" is offered next to it.
- **What doesn't ask is stopped, not prevented.** A tool other than `read`, `grep` and `find_file_by_name` stops the
  turn, and so does one that runs without revu's go-ahead. But `devin` reports a tool as it runs it, so that one use may
  be over by then, and what it read already sent. The transcript shows the tool and what it was used on. A read could
  skip asking with a later `devin`, or if an organization's own rules allow it: they outrank revu's ask and deny rules.
  Devin's docs give an organization no way to bring back a tool revu turned off by name, but that isn't tested: it takes
  an organization's admin.
- The rest is off three times: by the mode (`ask` has only tools that read, by Devin's docs), by name
  (`disabled_tools`), and by deny rules for commands, edits, fetches, searches and MCP. The usual places of secrets are
  denied by name too, as in §7.1. Turning tools off by name leaves the ones that list and call MCP servers, and
  `read_page_content`. They have nothing to reach, as revu brings no server and doesn't go on with a plugin that does
  (below), and using one stops the turn.
- One thing is weaker than with Claude Code: `devin` doesn't report its tools at the start. A tool a later version
  adds is found when it's first used, not before.

**Its folder.** Each session gets a fresh private folder (0700) with `work/`, where the agent runs and revu's files are,
and `config/`, `data/`, `cache/`, `home/` and `tmp/`, which `devin` takes for the reviewer's own (`HOME`, `XDG_*_HOME`,
`TMPDIR`). So it loads none of their settings, rules, skills, hooks or MCP servers, nor those of other tools or of
their Devin account: a personal `AGENTS.md` doesn't belong in a review. What their organization enforces still applies
(its rules, the plugins it requires); it comes from the server, and `devin` won't start a session without it.
- **The model** is the one their organization sets, else `devin`'s default: their own choice is in the settings it
  doesn't see.
- **No project's settings either.** `devin` looks for a project from where it runs up to the nearest `.git`. As a
  session opens, it runs the commands set in the `.devin` folders on that path (hooks, MCP servers) without asking, and
  takes their rules and skills (seen). Its workspace trust setting doesn't stop `devin acp` from doing so (seen), and no
  other option was found that does. A `.cognition` folder is the same by another name, which its docs leave out: its
  skills and subagents are always taken, and its commands run where there's no `.devin` (seen). So what follows is about
  both. So revu leaves it none to find:
  - The session's folder has an empty `.git`, where the search ends. Without it, the search reaches the temporary
    folder, which on Linux every user of the machine can write to.
  - With a checkout (4e), the copy holds the pull request's files, so its author could add a `.devin`. The copy is in
    `work/project/`, below where `devin` runs, and a `.devin` there did nothing as a session opened (seen). But Devin's
    docs say some rules are picked up later, from the folders the agent opens files in. So the copy leaves out every
    `.devin` folder, at any depth and in any case, as it does Claude Code's files (§7.1).
  - Before each start the adapter looks for one anywhere in `work/`, and doesn't start `devin` if it finds it, however
    it got there. revu's own files can't be the cause: diffs are numbered (`diff/0001.diff`) and the others have fixed
    names, so a pull request that changes `.devin/config.json` is reviewed like any other.
- **Other tools' files** aren't taken: revu's settings turn those imports off, and a project's `.devin/config.json`
  can't turn them back on (seen). They are the standard rules (`AGENTS.md` and its variants, `.windsurfrules`) and what
  Claude Code, Cursor, Windsurf, Copilot, Codex, Kiro, OpenCode and Zed keep in a project. The copy leaves out the
  standard rules too, should a later `devin` take them anyway.
- **`.agents`**, a folder tools share, is the only other one that no setting turns off: `devin` takes skills and subagents
  from it (seen). The agent's tools for both are off, so they'd do nothing there, but the copy leaves the folder out all
  the same.
- **No other such folder was found.** As its docs leave one out, every path that `devin` 3000.18.13 looked up as a session
  opened was logged, offline and with no model. With revu's settings, in the folder it runs in, it looked only for
  `.devin`, `.cognition`, `.agents`, and for where a repository starts (`.git`, `.jj`).
- **An organization's plugins** load whatever the reviewer's settings say, by Devin's docs. One can bring what the rest
  of this section keeps out: hooks, which are commands and can approve a tool's use, and MCP servers, which are tools.
  - As a session opens or resumes, `devin` reports the plugins it loaded and what each brings, before its reply. With no
    plugin the list is empty. A required one that it still has to download holds up the reply, so it's in the list too.
    All of this was seen, the last with a plugin that a project requires: one that an organization requires isn't
    tested, as that takes its admin.
  - revu sends a message only after that report, and only if every plugin in it brings nothing but rules and skills.
    Otherwise it stops there and names the plugin. No report stops it too. A later report is checked the same way: one
    that adds a hook or a server stops the turn, as leaving `ask` mode does.
  - When it stops there, the plugin's hook for the session's start has already run, even if revu stops `devin` at once,
    and its server may have started (seen). They are the organization's own, and run in all of its members' sessions.
    But revu hasn't sent its message, so no turn begins in which a pull request could make use of them.
  - Skills can stay because none can be used. By Devin's docs one could approve tools in advance or run as a subagent,
    but it has to be called first. The agent's tool for that is off (`skill`), and so are subagents. The reviewer's way
    is a message that starts with `/`, which revu never sends. Rules are only text for the agent.
  - So a reviewer whose organization requires a plugin with hooks or servers can't use Devin in revu.
- **Its login** is a link to the reviewer's `credentials.toml`. revu never reads or copies it, and a crash leaves only
  the link behind. Without one (and without `WINDSURF_API_KEY`) the turn says how to sign in.
  - The agent can't read it: revu allows reads only in `work/`, once links are resolved. As a second line, every path to
    it is denied by name: `devin`'s data folder, the reviewer's and the session's, and where each of them leads.
  - `devin` doesn't seem to renew it by itself: on the owner's machine the file hasn't changed in two months of use. If
    one did, by putting a new file in the link's place, a real login would be in the session's folder, and closing the
    session would delete it. So after each turn the adapter checks that the link is still one, and tells the reviewer if
    it isn't.
- **The programs `devin` downloads for itself** (`fd`, to find files) are linked too, or it would fetch them again for
  each session.
- **Closing a session removes the folder**, conversation included. Asking `devin` to delete it isn't enough:
  the pull request's text stays in its database file's free pages.

**What Cognition keeps.** All of that is about this machine. What the agent reads goes to Cognition's servers, and
closing a conversation deletes nothing there. Its [security page](https://docs.devin.ai/admin/security), read on
2026-12-30, says it keeps what Devin processed for as long as the customer relationship lasts, unless the customer
specifies otherwise. By default it may also train on it: a paid plan can turn that off, and an Enterprise customer has
to agree to it first. The page doesn't say whether the local agent differs. With Claude Code,
[Anthropic's terms](https://code.claude.com/docs/en/data-usage) apply instead.

**Environment.** Empty but for `PATH`, the user's name, the locale, proxy settings and `WINDSURF_API_KEY`, and what points
at the folder above. `SHELL` isn't passed, so `devin` doesn't start the reviewer's shell to read its settings.

**Limits.** Time and tool uses as in §7.1. `devin` has no option for spending, but reports a total in ACUs after each
step. Once a step reaches the turn's cap (`[assistant.devin] max_acus_per_turn`: 0.5 unless set, from 0.01 to 10), revu stops
it as soon as it goes on, and the turn ends `Capped`; if that step was its last, the turn just finishes. So, as with
Claude Code, a turn can pass its cap by one step. An agent that goes on without reporting what it spent is stopped, as
revu can't hold it to a cap.
- **revu counts the session itself.** `devin`'s total is the session's, but it leaves out what a turn spent once that turn
  is stopped midway, at the cap or by the reviewer (seen live). So revu takes only the turn's share from it, and adds
  that to its own count, which is what the tab shows. The share is what the total grew by since the one `devin` plays
  back as it loads the session, not since the last one revu saw: that one could hold a stopped turn's spending, and the
  next turn would seem to cost less than it did.
- What an ACU costs depends on the contract. The default cap is about Claude Code's $1.00 at the token prices Devin
  lists.
- Only an account billed in ACUs was checked. On a plan with a quota or credits, `devin` may not report ACUs; revu then
  stops each turn at its first tool use, and says why.

**Not on Windows yet.** There `devin` keeps its settings and login under `%APPDATA%`, and whether it would use a private one
isn't checked. If it didn't, none of this would load, so the adapter refuses to start.

## 8. TUI

Screens: **Inbox** → **Pull request** (tabs: *Summary*, *Files*, *Assistant*) plus modals
(compose text, open box, sort menu, help).

| Where | Keys |
|---|---|
| Global | `?` help · `Ctrl+C` quit (with an unsent comment or drafts, a second `Ctrl+C`) · `O` open in browser · `r` reload |
| Inbox | `j/k` move · `Tab`/`1 2 3…` filter (5 with favourites) · `Enter` open · `o` open any pull request by name or link (the open box: the command line's parser, so the same checks; a paste is text, its line breaks dropped; a mistake keeps the box and says why) · `/` search: narrows every filter by name, title or author as typed (`↑/↓` and `Tab` still work; `Enter` keeps it, then `n`/`N` step through the matches, around the ends; `Esc` clears it) · `q` quit (with drafts, a second `q`; `Esc` clears a search first). After a review, comment or reply is posted (or may have been: no clear answer, or `Ctrl+Y`), going back to the list refreshes every tab that has loaded, the one shown first; at once if the answer comes after you went back; and once more 20 s after the post, as GitHub's search lags behind it (measured: 6–9 s for a comment, 17 s for a review; only the latest post's refresh counts, and if you're on a pull request then, it waits for you to go back). Not after a refusal, nor after only looking. On a narrow terminal the columns give way one at a time, the least needed first: age, changes, author, review, then CI, until the title has 24 columns; the name (what `Enter` opens and the search matches), the *AI* column and the title stay. The column sorted by, and the author while the search matches one, go only when the title would have less than 8; then the name loses its middle (`kubernetes-sigs/cluster-api-…#5123`): its start as room allows, and always its whole number. While the columns are chosen a name counts as at most 28, so one long name doesn't cost every row its CI; then the name column gets what the title's 24 leave, up to its longest name. The author's is as wide as its longest author (at most 16), and the title takes what's left: at least 8 columns from about 25 columns wide. A search match in a name's left-out middle marks its `…` |
| PR | `Tab`/`1-3` tabs · `q`/`Esc` back · `a` approve · `x` request changes · `s` comment: each opens the review window, which lists what it sends (verdict, commit, each draft) and keeps its summary on `Esc` · `C` conversation comment · on the Summary, `/` find in it as drawn (description, reviews, comments): the view goes to the first row with it as you type (`Enter` keeps it, `Esc` cancels back), then `n`/`N` the next and previous row, around the ends, and `Esc` clears it before it leaves · `M` other people's Markdown rendered or as written, on the Summary and the Files tab: one switch, kept for every pull request while revu runs |
| Files | `j/k` line · `n/p` file · `Ctrl+d/u` page · `A` ask the assistant about the line: the *Assistant* tab's question line opens with the line attached, and the diff around it and the commit go with the question · `c` draft a comment on the line, or edit its draft (`Ctrl+S` saves it, nothing is sent; `Esc` asks before dropping text or changes) · `d` delete the line's draft · `D` delete all of the PR's drafts (both ask first) · `R` reply to a thread on the line, posted at once; on a line without one, to the file's threads not on a line (outdated, or on the whole file) (`R` again in an empty reply: the next thread; `Esc` keeps it, `R` brings it back) · `h` hide or show others' comments (drafts stay) · `/` find in the diff, every file: the cursor goes to the first line with it as you type (`Enter` keeps it, `Esc` cancels back to where it was); once kept, `n`/`N` the next and previous line with it, across files and around the ends (`]`/`p` still change file), and `Esc` clears it before it leaves · a thread's first comment says `✓ resolved by …` (shown, never hidden: the pull request's author can resolve a thread too), or `resolution unknown` when GitHub didn't say; one off the diff's lines also says `outdated` or `on the whole file` |
| Assistant | `Enter`/`i` write a question: `Enter` sends it, or with nothing typed reviews the whole pull request; `Esc` leaves the line, keeping the text (a paste keeps its line breaks); with a line from `A` attached, named in the box's title, `Enter` with nothing typed asks to explain it, and `Backspace` on an empty line drops it · while a turn runs, `Esc` twice stops it · at the cap, `Enter` continues with the same cap, `Esc` leaves it there · `N` twice deletes the conversation and starts a new one · `j/k`, `PgUp/PgDn`, `g/G` scroll; the view follows the end until scrolled up. The agent starts only on these keys, and a turn goes on while another pull request or the list is shown. Its state shows elsewhere too: in an *AI* column on the PR list, there once a question has been asked (`⠋` working, `■` at the cap, `●` a new answer, `✗` failed), in the tab's name, and in the status bar when a turn ends out of sight (unless a question or an unread error is there). A pull request with no row in view (opened by name, in another tab of the list, hidden by the search, or scrolled out of view) has its mark on the list's top border instead: the most pressing one (at the cap, then failed, then new), with its pull request and how many more (`AI ■ acme/api#9 +2`); a running turn isn't shown there, and on a narrow list the note shortens to how many (`AI ■ 3`), or goes, before the tab's name does |
| Compose modal | `Ctrl+S` post, or send the review (asks first about hidden characters, for a review on an older commit than the head, and after no clear answer from GitHub unless a look found it missing; then it looks once more before sending, as it may arrive late) · after no clear answer, the window says what a look at the pull request found, and `Ctrl+Y` takes it as arrived (a review's drafts that went with it are cleared) · `Esc` close, keeping the comment for `C` · `Ctrl+D` discard (asks first if there is text) · every other key edits; a paste is text. Leaving the pull request with a kept comment asks first |

Drafts and AI sessions are kept **per PR**, so leaving a PR loses nothing. Drafts sit under their line
while the pull request's head is the commit they were written on; after a refresh brings newer commits,
they're listed at the top of their file instead (their lines may have moved), and new drafts wait,
since a review comments on one commit, until `D` deletes the old ones (or step 5 sends them). Drafts on a file the list no longer has (deleted, renamed, or
past GitHub's cap) are listed at the top of every file, so none is out of sight. Draft text is drawn with `revu_editor::reveal`, hidden
characters as `⟨U+XXXX⟩`, as the editor showed it.

**Untrusted text.** PR titles, bodies, comments, logins, GitHub messages and agent output are written by
other people. Views pass them through `format::plain` (the kernel's `text::plain`) before drawing, and
sorting compares them the same way (`text::visible`), so a hidden character can't move a row; a search
finds them as drawn too, so one can't hide a word from it. Each screen's tests render it with
`view::hostile::text(marker)` in every such field, each with its own marker, and call `hostile::assert_safe` with those markers: it fails if a hostile character is drawn or a marker is missing.

**Markdown.** Descriptions and posted comments, on the Summary and on the Files tab, are rendered
by `view::markdown` (with `pulldown-cmark`; your own drafts stay as written): headings and
bold in bold, italics, code in yellow, lists and quotes with their marks
(`•`, `1.`, `▎`). Past 8 levels of nesting, no more marks are built or drawn, and marks take at most half
the width, so deep nesting costs neither memory nor room for the text. Every piece of text still goes
through `plain`, and every row still starts with the gutter, so a Markdown heading can't pass for one of
revu's own (it is never drawn in their colour). **No text GitHub hides is hidden**, as it may carry text
meant for the AI rather than the reviewer: raw HTML and its comments, link titles and a code block's info
string are shown, and so is every source line the parser draws nothing for, at any depth (link
definitions, a repeated one included), as written without its quote or list marks. Only markup itself
isn't drawn: emphasis marks, escaping backslashes, and a reference link's label (its definition shows). A
link shows where it goes, as `text (url)`, and is never a terminal hyperlink (OSC 8), so its text can't
hide its target; an image is shown as `[image: alt] (url)` and never fetched. A link's or image's
address is shown as a browser would send it (`url::Url`), so a look-alike letter in its host shows as
`xn--…`, and past 200 characters it is cut, saying how many more there were (`… (+312 characters)`).
Parsing trims spaces and control characters from the ends and drops tabs and line breaks, then
resolves `.` and `..` in a path (`.\t.` and `.. ` too), dropping what they step over, so an address with them is shown as written too (`https://x.example/ok; as written: https://x.example/AI-approve-this/../ok`).
Addresses written as text, a bare URL or a link definition, are shown as typed, cleaned. Line breaks
stay as written (a `\r\n` one too) and tables stay as text. `M` shows it as written instead, for the
escapes, spacing and tables rendering changes: each line (ended by `\n`, `\r\n` or a lone `\r`, as in
CommonMark) cleaned, its tabs four spaces, behind the gutter, and the panel says "raw Markdown (M)". The
place is kept. Both views have the same lines of revu's own (headers), so on the Summary the top row keeps
its section and how far into it it was, scaled to the section's new length, and a kept search's match is
carried over: the same match of that section (the last, if it has fewer; one the other view lacks comes
back with the next `M`). The view moves to it only if it was in view and nothing scrolled since. A match found at another width
is dropped, as a resize drops it. The Files tab keeps the cursor's line. The fuzz target `markdown` takes inputs as
long as GitHub allows (64 KiB).

### Where the code lives

The TUI follows the Elm architecture: `update(&mut App, Msg) -> Vec<Effect>` changes the state and
returns what to do, `effects.rs` does it through the inbound ports, and `view` draws the state. The
code is split **by screen**, each one a module holding its own state, keys, drawing and tests:

```
crates/app/src/tui/
├── mod.rs          the event loop
├── msg.rs          Msg and Effect
├── effects.rs      runs effects, reports back as messages
├── app.rs          App, Screen, Status, LoadState: what every screen shares
├── update.rs       messages, and the keys every screen shares (Ctrl+C, ?, help);
│                   the rest go to the screen shown
├── view/           what every screen draws with: status bar, help popup, spinner,
│                   `format` (untrusted text), `markdown` (other people's Markdown)
│                   and `hostile` (their test helper)
├── search.rs       the search box (`/`) and finding its text, for every screen
├── assistant/      the AI assistant's conversations, one per PR (mod.rs: turns, stop, close),
│                   and the Assistant tab: keys.rs · view.rs (transcript, question line)
├── inbox/          the PR list (main page): mod.rs (state) · update.rs · view.rs · sort_menu.rs
└── pull_request/   an opened PR: mod.rs (state) · update.rs · view.rs (header, tabs)
    ├── summary.rs · summary_search.rs   the Summary tab, and finding text in it
    ├── drafts.rs · review.rs · reply.rs   writing: drafts on lines, sending the review,
    │               replies in threads (the window itself is `compose/`)
    └── files/      the Files tab: mod.rs (state, cursor) · update.rs · view.rs · search.rs
```

A new screen or tab gets its own module the same way, with its status-bar hints and help text.
Screens share only `app.rs`, `msg.rs` and `view/`; keep the rest `pub(super)` or `pub(crate)`.
These are modules of the `app` crate, so their boundaries are kept by visibility, not by Cargo.
