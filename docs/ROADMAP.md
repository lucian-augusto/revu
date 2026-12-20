# revu — implementation roadmap

Every phase ends with: `cargo build`, `cargo test`, `cargo clippy --all-targets`
clean, plus something runnable or demonstrable.

## Phase 0 — Foundation ✅
- [x] Cargo workspace, shared lints (`unsafe_code = forbid`, clippy `all`)
- [x] `kernel`: `RepoName`, `PullRequestRef`, `CommitSha`, `DiffSide`, `LineAnchor` (+ tests)
- [x] `github`: `GithubClient` (REST GET/POST, Link pagination, GraphQL, error mapping),
      token chain `$GITHUB_TOKEN` → `$GH_TOKEN` → `gh auth token` (+ tests)
- [x] `docs/ARCHITECTURE.md`, this roadmap
- [x] CI: fmt, clippy, tests on Linux/macOS/Windows, MSRV check, cargo-deny (advisories, licenses, sources); `main` protected by rulesets

## Phase 1 — Pull-request inbox ✅
- [x] `pull-requests` domain: `PullRequestSummary`, `InboxFilter`, `ReviewDecision`, inbox ordering policy
- [x] ports: `BrowsePullRequests` (in), `PullRequestFinder` (out)
- [x] GitHub adapter: GraphQL search for *Review requested / Involved / Mine*
- [x] `app` crate: composition root, file logging, `--help` / `--version`
- [x] TUI skeleton: event loop (Elm style), inbox screen with filter tabs, status bar, help modal, open in browser
- [x] inbox CI column: the head commit's check rollup (passed / failed / running)
- [x] sort menu (`s`): sort the inbox by any column but CI, either way; drafts stay last
- **Demo:** `cargo run` lists your open PRs and lets you switch filters

## Phase 2 — Inspect a pull request
- [x] domain: `PullRequest` aggregate, `ChangedFile`, `Patch`/`DiffLine` parser (heavily unit-tested),
      existing review comments, conversation, reviews + "latest verdict per reviewer" rule
- [x] ports: `InspectPullRequest` (in), `PullRequestReader` (out); service loads in parallel
- [x] adapter: REST details / files / comments / reviews
- [x] TUI: PR screen with *Summary* + *Files* tabs, file list, colored diff with line cursor,
      existing inline comments shown under their lines, open in browser
- [x] CI status on the *Summary*, next to the review status (same rollup as the inbox column)
- [x] merge queue position and state on the *Summary*, for a PR that is in one
- [x] *My repos* inbox filter: open PRs in repos I own or collaborate on
- [x] config file (`~/.config/revu/config.toml`) and the *Favourites* inbox filter: repos and organizations
- **Demo:** browse any PR's description and full diff in the terminal

## Phase 3 — Reviewing
The first phase that writes to GitHub. One PR per step:
1. [x] `review` domain: `ReviewDraft` aggregate (pending inline comments + the commit they were written
       against), `Verdict`, `ReviewSubmission` (parse-don't-validate rules)
2. [x] ports: `ReviewCommands` (in), `ReviewGateway` (out); GitHub adapter: one `POST …/reviews` per review
       (all or nothing), `POST …/issues/{n}/comments`; GitHub's refusals in plain words
3. [ ] a. the text editor: `crates/shared/editor` (`revu-editor`), a crate of its own, built to be
          published later; it shows hidden characters as `⟨U+XXXX⟩` tokens
   [ ] b. TUI: the compose window, proven end to end with a conversation comment (`C`, `Ctrl+S` posts,
          reload after)
4. [ ] TUI: draft inline comments on the cursor line (`c`; the comment toggle moves to `h`), shown under
       the line as unsent, `d` deletes; kept per PR; quitting with drafts asks first (`q`, and `Ctrl+C`:
       with drafts, a second `Ctrl+C` quits; without, it quits at once as before)
5. [ ] TUI: submit the review (`a` / `x` / `s`): body, summary of what is sent, `Ctrl+S`, reload after
6. [ ] (optional) reply to an existing thread

Decisions:
- Drafts live in memory, per PR (saving them to disk can come later); not GitHub's pending reviews.
- A review is submitted against the commit it was written on; new commits since then get a warning.
  If GitHub refuses (e.g. after a force-push), its reason is shown and the drafts are kept.
- After a reload brings a new head, drafts aren't placed on the new diff, where a line number can mean
  another line: they're listed at the top of their file as "written on commit abc1234", until they're
  submitted or deleted. (Placing them where the line's text still matches can come later.)
- Single-line comments; line ranges later.
- Safety: nothing is posted without `Ctrl+S`, which names the PR; no second submit while one is in flight,
  and after a timeout revu reloads and checks before a retry; pasted text arrives as text, never as keys.
- What you see is what gets posted: the editor and the submit summary show hidden characters (bidi
  controls, zero-width characters) visibly, e.g. `⟨U+202E⟩`, rather than cleaning them only on screen.
  So pasted (or, in Phase 4, AI-written) text can't carry them out under your name unseen. Emoji stay
  whole: a joiner or variation selector is drawn as part of a well-formed emoji (❤️, 👩🏽‍💻), and as a
  token anywhere else (a run of selectors after an emoji is a known way to hide data).
- The editor is written in-house, as its own crate: no ratatui 0.30 editor could draw hidden characters
  visibly. It depends on no revu crate, takes the list of hidden characters as a function (revu passes
  the kernel's), and is published once its API has been used through Phases 3 and 4.
- Live tests post to a private sandbox repo, each run with the owner's go-ahead. GitHub refuses to let an
  author approve or request changes on their own PR, so those two verdicts need a second account.
- **Demo:** leave inline comments and submit a real review

## Phase 4 — AI review assistant
- [ ] `ai-assistant` domain: `ReviewContext`, `PromptPolicy` (untrusted-data framing, large-diff fallback),
      `AgentSession` + `AgentEvent` state machine
- [ ] ports: `AssistReview` (in), `ReviewAgent` (out)
- [ ] Claude Code adapter: spawn headless `claude`, stdin prompt, stream-json parsing, resume, cancel
- [ ] `app/context.rs` mapping (anti-corruption layer), local checkouts in config
      (the config's second section: split `config.rs` into a `config/` folder, one file per section)
- [ ] TUI: *Assistant* tab with streaming transcript, spinner, cancel, "ask AI about this line"
- **Demo:** press `3`, `Enter` and get a review that streams in while you read the diff

## Phase 5 — Polish (pick and choose)
- [ ] reply to / resolve existing review threads
- [ ] turn an AI finding into a draft inline comment
- [ ] syntax highlighting in diffs (`syntect`)
- [ ] `$EDITOR` for long comments
- [ ] persist drafts to disk (a new `DraftStore` port + file adapter)
- [ ] direct Claude Messages API adapter (raw HTTP)
- [ ] caching / ETags, background refresh of the inbox
- [ ] CLI arg `revu owner/repo#123` to jump straight to a PR
- [ ] release builds (prebuilt binaries, install instructions)
