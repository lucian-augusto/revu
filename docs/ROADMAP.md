# revu — implementation roadmap

Every phase ends with: `cargo build`, `cargo test`, `cargo clippy --all-targets`
clean, plus something runnable or demonstrable.

## Phase 0 — Foundation ✅
- [x] Cargo workspace, shared lints (`unsafe_code = forbid`, clippy `all`)
- [x] `kernel`: `RepoName`, `PullRequestRef`, `CommitSha`, `DiffSide`, `LineAnchor` (+ tests)
- [x] `github`: `GithubClient` (REST GET/POST, Link pagination, GraphQL, error mapping),
      token chain `$GITHUB_TOKEN` → `$GH_TOKEN` → `gh auth token` (+ tests)
- [x] `docs/ARCHITECTURE.md`, this roadmap
- [x] CI: fmt, clippy, tests on Linux/Windows per pull request (plus macOS on `main`, after each merge), MSRV check, cargo-deny (advisories, licenses, sources); `main` protected by rulesets

## Phase 1 — Pull-request inbox ✅
- [x] `pull-requests` domain: `PullRequestSummary`, `InboxFilter`, `ReviewDecision`, inbox ordering policy
- [x] ports: `BrowsePullRequests` (in), `PullRequestFinder` (out)
- [x] GitHub adapter: GraphQL search for *Review requested / Involved / Mine*
- [x] `app` crate: composition root, file logging, `--help` / `--version`
- [x] TUI skeleton: event loop (Elm style), inbox screen with filter tabs, status bar, help modal, open in browser
- [x] inbox CI column: the required checks (passed / failed / running); where none are required, every
      check, dimmed (the head commit's rollup, which can include checks a fork's author controls)
- [x] sort menu (`s`): sort the inbox by any column, either way (CI by required checks only); drafts stay last;
      `Ctrl+S` saves the sort as the default (`[pr_list]` in the config file)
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

## Phase 3 — Reviewing ✅
The first phase that writes to GitHub. One PR per step:
1. [x] `review` domain: `ReviewDraft` aggregate (pending inline comments + the commit they were written
       against), `Verdict`, `ReviewSubmission` (parse-don't-validate rules)
2. [x] ports: `ReviewCommands` (in), `ReviewGateway` (out); GitHub adapter: one `POST …/reviews` per review
       (all or nothing), `POST …/issues/{n}/comments`; GitHub's refusals in plain words
3. [x] a. the text editor: `crates/shared/editor` (`revu-editor`), a crate of its own, built to be
          published later; it shows hidden characters as `⟨U+XXXX⟩` tokens
   [x] b. TUI: the compose window, proven end to end with a conversation comment (`C`, `Ctrl+S` posts,
          reload after)
4. [x] TUI: draft inline comments, kept per PR; quitting with drafts asks first (`q`, and `Ctrl+C`:
       with drafts, a second `Ctrl+C` quits; without, it quits at once as before)
   [x] a. add and show: `c` on the cursor line (the comment toggle moves to `h`), shown under the line
          as unsent; after newer commits, listed instead, for the commit they were written on
   [x] b. edit (`c` on a line with a draft) and delete (`d`, or `D` for all of a PR's drafts, which
          also clears drafts left on an older commit)
5. [x] TUI: submit the review (`a` / `x` / `s`): body, summary of what is sent, `Ctrl+S`, reload after
   [x] a. the review window: its summary, what it sends, GitHub's rules checked first; sent once, the
          drafts cleared once GitHub has it; a second `Ctrl+S` for drafts on an older commit, and
          after no clear answer
   [x] b. after no clear answer, look whether it arrived (#50): a new review or comment of yours, the
          same as what was sent; the window says what it found and you decide (`Ctrl+Y` it arrived,
          `Ctrl+S` send again, which looks once more first when it wasn't found)
6. [x] reply to an existing thread: `R` on a line with a thread, posted at once (a review can't carry
       replies to existing threads); `R` again in an empty reply picks the line's next thread; on a
       line without one, `R` reaches the file's outdated and whole-file threads (#68)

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

## Search (before Phase 4) ✅
`/` everywhere, literal text, any case, matched as drawn; nothing leaves the machine. Searching GitHub
for pull requests is out: `o` on the PR list opens any pull request by name or link instead.
- [x] PR list: narrows every filter by name, title or author, and marks what it found; `n`/`N` step
      through the matches once the search is kept
- [x] Files tab: find in the diff's lines, every file; `n`/`N` to the next or previous line while a
      search is on (`]` still goes to the next file)
- [x] Summary tab: find in the description, reviews and comments as drawn, `n`/`N` the same way

## Phase 4 — AI review assistant
Decided before it started: a `claude` too old for `--restricted` is refused, with how to update (no
second, weaker setup); the AI's answers are read-only in this phase (turning them into drafts is
Phase 5); the agent reads only what revu fetched until local checkouts (4e); each live run that calls
Claude asks the owner first.
- [x] 4a `ai-assistant` domain: `ReviewContext`, `Ask`, `PromptPolicy` (untrusted-data framing with a
      per-run random tag, text cleaned line by line, large diffs into files revu names), `AgentSession` +
      `AgentEvent`; ports `AssistReview` (in), `ReviewAgent` (out); `AssistantService`
- [x] 4b Claude Code adapter: `claude -p` locked down (`--restricted`, `--tools Read,Grep,Glob`,
      `--strict-mcp-config`, `--permission-mode dontAsk`, deny rules, an environment of only what it needs,
      spending, time and tool-use limits), its options checked first, prompt on stdin, stream-json events,
      cancel; tested with a fake `claude`
- [x] 4c TUI: *Assistant* tab with streaming transcript, spinner, cancel; `app/context.rs` mapping
      (anti-corruption layer): conversations per pull request, the cap in the config, quitting cleanly on
      a closed terminal, the tab (question line, `Esc` twice stops, `N` starts over, continue at the cap),
      its state on the PR list, the tab's name and the status bar, each turn's own cost; checked live
- [x] 4d "ask AI about this line" (`A` on the Files tab): the line and the diff around it, framed as
      data with tags of their own, and `A`, which opens the question line with the line attached; checked
      live
- [x] 4e local checkouts in config (`[[checkouts]]`, `config/checkouts.rs`): on each full review revu
      copies the project as of the PR's head commit from the reviewer's clone into the agent's folder,
      with git run offline (#19), the paths checked, limits, a manifest and the PR's commits; revu's note
      says what was copied or why it wasn't; checked live
- [x] review guide: how the agent reviews (a checklist by what the diff touches, a threat model, severities,
      the full review's format and verdicts), compiled into the system prompt on every turn; it names no
      agent, so it serves any adapter
- **Demo:** press `3`, `Enter` and get a review that streams in while you read the diff

## Phase 5 — Polish (pick and choose)
- [ ] reply to / resolve existing review threads
- [x] turn an AI finding into a draft inline comment: `f` on the *Assistant* tab lists the findings of the
      latest review, as the review guide lays them out; one of the lines a finding names (`path:line`), if
      the diff shows it on the commit the assistant reviewed, gets a draft holding the whole finding, which
      the reviewer edits and saves. A line written `path:line (old)` is the old version's: a removed line's
      draft goes on the diff's old side, an unchanged line's on its new number, and a renamed file may be
      named by its former path. Nothing is added to the text, and nothing is saved or sent on its own
- [ ] syntax highlighting in diffs (`syntect`)
- [ ] `$EDITOR` for long comments
- [ ] persist drafts to disk (a new `DraftStore` port + file adapter)
- [ ] direct Claude Messages API adapter (raw HTTP)
- [ ] Devin as a review agent: a second `ReviewAgent` adapter beside Claude Code (the review guide names
      no agent, so it carries over), chosen in the config by default and per repository, and on a PR's
      *Assistant* tab for that PR alone, where both can be used side by side. It's Devin's local agent,
      through the reviewer's own `devin` program, not a cloud session as first planned: Devin's API can't
      promise what revu does (read-only, a cap per turn). The PR's code still goes to Cognition, and revu
      says so where the agent is chosen and before the first turn. Each live run asks the owner first, as in
      Phase 4. In small steps:
  - [x] the design, after checking what Devin allows (ARCHITECTURE §7.2)
  - [x] what any agent's program takes, out of Claude Code's adapter: the session folders, then starting a
        program and following it
  - [x] spending in the unit each agent reports: dollars, or ACUs
  - [ ] how `devin` is started: its settings, environment and folders
  - [ ] the conversation with it: opening it read-only, and only if no plugin adds hooks or servers; what it
        may read, its cap
  - [ ] running it, and telling the reviewer if its login stops being a link
  - [ ] before anyone can choose it: nothing a PR's author writes sets `devin` up. It runs the commands in a
        project's `.devin` folder without asking, so its search for one ends at the session's folder, the
        project's copy leaves `.devin` and `AGENTS.md` out, and it isn't started with a `.devin` folder or a
        link in its working folder (ARCHITECTURE §7.2)
  - [ ] each turn says which agent it's for; in the config, a table for each agent, and an agent for a
        repository, with the *Assistant* tab saying which one it is and where the code goes
  - [ ] a conversation with each agent on a PR, and `A` on the *Assistant* tab to choose between them
- [ ] Devin on Windows, and on accounts that aren't billed in ACUs: neither is checked, so revu refuses the
      first and stops the second (ARCHITECTURE §7.2)
- [ ] custom review guides and skills, by default and per repository (in the config): a guide of the
      reviewer's own, in place of the built-in one or added to it, and skills the agent may use. They come
      from the reviewer's config folder, never from the repository under review (the PR could change
      those); the untrusted-data framing isn't part of the guide and can't be changed; a skill gets no tool
      beyond the agent's locked-down set; revu shows which guide and skills a review used
- [ ] caching / ETags, background refresh of the inbox (partly done: the other PR list tabs load in the background at startup, and base branch protection is reused for 5 minutes; every loaded tab refreshes when you go back to it after posting, and once more 20 s later, when GitHub's search has caught up; still to do: ETags, and refreshing on its own)
- [x] CLI arg `revu owner/repo#123` (or the PR's link) to jump straight to a PR
- [x] `o` on the PR list: open any PR by name or link while revu runs (open in browser moves to `O`)
- [x] line numbers in the compose window (a line that wraps keeps one number)
- [ ] release builds (prebuilt binaries, install instructions)
