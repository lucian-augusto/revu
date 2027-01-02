use std::ops::Range;

use jiff::Timestamp;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Cell, Paragraph, Row, Table, TableState, Tabs, Wrap};
use revu_kernel::PullRequestRef;
use revu_pull_requests::domain::{
    CiStatus, InboxFilter, PullRequestSummary, RequiredCi, ReviewDecision, SortColumn,
};
use unicode_width::UnicodeWidthStr;

use super::InboxTab;
use super::sort_menu::arrow;
use crate::tui::app::{App, LoadState};
use crate::tui::assistant::{self, Mark};
use crate::tui::search::{self, FOUND, Needle, Search, marked};
use crate::tui::view::format::{self, plain};
use crate::tui::view::{ACCENT, spinner};

pub fn draw(frame: &mut Frame, area: Rect, app: &App) {
    let search_rows = u16::from(app.inbox.search.is_some());
    let [header, list, search] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(search_rows),
    ])
    .areas(area);
    draw_header(frame, header, app);
    draw_list(frame, list, app);
    if let Some(box_) = &app.inbox.search {
        draw_search(frame, search, app, box_);
    }
}

/// The search line: what's searched for, and how many of the active tab's
/// pull requests it finds.
fn draw_search(frame: &mut Frame, area: Rect, app: &App, search: &Search) {
    let tab = app.inbox.active();
    // Once kept, the line also says how to step through what it found.
    let count = match search.needle() {
        Some(_) if tab.load != LoadState::NotLoaded => {
            let keys = if search.editing {
                ""
            } else {
                " · n/N next/previous"
            };
            format!(" {} of {}{keys} ", tab.shown_len(), tab.items().len())
        }
        _ => String::new(),
    };
    search::draw_line(
        frame,
        area,
        search,
        "search titles, repositories and authors",
        &count,
    );
}

fn draw_header(frame: &mut Frame, area: Rect, app: &App) {
    let [brand, tabs] = Layout::horizontal([Constraint::Length(7), Constraint::Min(1)]).areas(area);
    frame.render_widget(
        Paragraph::new(" revu ").style(Style::new().fg(Color::Black).bg(ACCENT).bold()),
        brand,
    );

    // `all_counts`: every tab shows its count, or only the active one.
    // While searching, a count says how many match of how many loaded.
    let searching = app.inbox.needle().is_some();
    let titles_with = |label: fn(InboxFilter) -> &'static str, all_counts: bool| -> Vec<String> {
        app.inbox
            .tabs
            .iter()
            .enumerate()
            .map(|(i, tab)| {
                let of = if searching {
                    format!("{}/", tab.shown_len())
                } else {
                    String::new()
                };
                let count = match tab.load {
                    _ if !all_counts && i != app.inbox.active => String::new(),
                    LoadState::Loaded if tab.page.is_complete() => {
                        format!(" ({of}{})", tab.items().len())
                    }
                    LoadState::Loaded => format!(" ({of}{}+)", tab.items().len()),
                    _ => String::new(),
                };
                format!("{} {}{count}", i + 1, label(tab.filter))
            })
            .collect()
    };
    // Each title is padded by a space on both sides, between dividers.
    let width = |titles: &[String]| -> usize {
        titles.iter().map(|t| t.width() + 2).sum::<usize>() + titles.len().saturating_sub(1)
    };
    // The fullest titles that fit: five tabs with "(50+)" need 100
    // columns even with short labels, so at 80 only the active tab says
    // how many it has.
    let fits = |titles: &Vec<String>| width(titles) <= usize::from(tabs.width);
    let titles = [
        titles_with(InboxFilter::label, true),
        titles_with(short_label, true),
    ]
    .into_iter()
    .find(fits)
    .unwrap_or_else(|| titles_with(short_label, false));
    let tabs_widget = Tabs::new(titles)
        .select(app.inbox.active)
        .style(Style::new().dark_gray())
        .highlight_style(Style::new().fg(ACCENT).bold().underlined())
        .divider("·");
    frame.render_widget(tabs_widget, tabs);
}

/// A filter's name for a narrow tab bar: four tabs with counts such as
/// `(50+)` fit in 80 columns.
fn short_label(filter: InboxFilter) -> &'static str {
    match filter {
        InboxFilter::ReviewRequested => "Requested",
        other => other.label(),
    }
}

fn draw_list(frame: &mut Frame, area: Rect, app: &App) {
    let tab = app.inbox.active();
    let refreshing = tab.load == LoadState::Loading && !tab.items().is_empty();
    let title = if refreshing {
        format!(" {} {} refreshing ", tab.filter.label(), spinner(app))
    } else {
        format!(" {} ", tab.filter.label())
    };
    // The corners, the tab's name and a gap go first.
    let room = usize::from(area.width).saturating_sub(title.width() + 3);
    let mut block = Block::bordered()
        .title(title)
        .border_style(Style::new().dark_gray());
    if let Some(note) = completeness_note(tab) {
        block = block.title_bottom(note);
    }

    if tab.shown_len() == 0 {
        let message = empty_message(tab, app);
        frame.render_widget(
            Paragraph::new(message)
                .wrap(Wrap { trim: true })
                .block(block),
            area,
        );
        draw_unlisted(frame, area, app, tab, 0..0, room);
        return;
    }

    let now = Timestamp::now();
    let needle = app.inbox.needle();
    // The assistant's column, once it has been asked anything.
    let assistant = !app.conversations.is_empty();
    let sort = app.inbox.sort;
    // Inside the frame, past the selected row's bar.
    let width = area.width.saturating_sub(3);
    let columns = columns(width, assistant, sort.column, tab, needle.as_ref());
    let name_width = columns
        .iter()
        .find_map(|&(column, width)| match (column, width) {
            (Column::Name, Constraint::Length(width)) => Some(width),
            _ => None,
        })
        .unwrap_or(0);
    // The selected row's style is its own, not the table's highlight: the
    // table paints that over the cells, which would hide what a search
    // marked there.
    let rows = tab.shown().enumerate().map(|(i, pr)| {
        let cells = columns
            .iter()
            .map(|&(column, _)| cell(app, pr, (column, name_width), now, needle.as_ref()));
        let row = Row::new(cells);
        if i == tab.selected {
            row.style(Style::new().bg(Color::DarkGray).bold())
        } else {
            row
        }
    });
    let widths: Vec<Constraint> = columns.iter().map(|&(_, width)| width).collect();
    let header = columns.iter().map(|&(column, _)| match column.sort() {
        Some(by) if by == sort.column => format!("{} {}", by.label(), arrow(sort.direction)),
        Some(by) => by.label().to_owned(),
        None => "AI".to_owned(),
    });
    let header = Row::new(header).style(Style::new().dark_gray().add_modifier(Modifier::BOLD));
    let table = Table::new(rows, widths)
        .header(header)
        .block(block)
        .column_spacing(COLUMN_SPACING)
        .highlight_symbol("▌");
    let mut state = TableState::default().with_selected(Some(tab.selected));
    frame.render_stateful_widget(table, area, &mut state);
    // Drawing scrolled the table to the selected row. Below the border
    // and the header, one line a row.
    let in_view = usize::from(area.height.saturating_sub(3));
    let rows = state.offset()..state.offset() + in_view;
    draw_unlisted(frame, area, app, tab, rows, room);
}

/// The assistant's marks with no row in view, on the right of the list's
/// top border, as a right-aligned title would sit.
fn draw_unlisted(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    tab: &InboxTab,
    rows: Range<usize>,
    room: usize,
) {
    let Some(note) = unlisted_note(app, tab, rows, room) else {
        return;
    };
    let width = u16::try_from(note.width()).unwrap_or(u16::MAX);
    let at = Rect {
        x: area.right().saturating_sub(width + 1),
        y: area.y,
        width,
        height: 1,
    };
    frame.render_widget(note, at.intersection(area));
}

/// Says when the list doesn't show every match, and why.
fn completeness_note(tab: &InboxTab) -> Option<Line<'static>> {
    if tab.load != LoadState::Loaded {
        return None;
    }
    if let Some(warning) = tab.page.warnings.first() {
        let more = match tab.page.warnings.len() {
            1 => String::new(),
            n => format!(" (+{} more)", n - 1),
        };
        let warning = plain(warning);
        return Some(Line::from(format!(" ⚠ {warning}{more} ")).yellow());
    }
    (!tab.page.is_complete()).then(|| {
        Line::from(format!(
            " Showing {} of {} matches; narrow the search on GitHub to see the rest ",
            tab.items().len(),
            tab.page.total_matches
        ))
        .dark_gray()
    })
}

fn empty_message(tab: &InboxTab, app: &App) -> Line<'static> {
    match &tab.load {
        LoadState::NotLoaded | LoadState::Loading => {
            Line::from(format!(" {} Loading pull requests…", spinner(app)))
        }
        LoadState::Failed(error) => Line::from(vec![
            Span::raw(format!(" Could not load pull requests: {}. ", plain(error))).red(),
            Span::raw("Press r to retry.").dark_gray(),
        ]),
        LoadState::Loaded if !tab.items().is_empty() => {
            // Only a search hides what was loaded.
            let searched = app
                .inbox
                .search
                .as_ref()
                .map(Search::shown)
                .unwrap_or_default();
            Line::from(format!(
                " Nothing in this filter matches “{searched}”. Esc clears the search."
            ))
            .dark_gray()
        }
        LoadState::Loaded => {
            Line::from(" Nothing here: no open pull requests match this filter.").dark_gray()
        }
    }
}

/// A column of the PR list, in the order drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Column {
    Name,
    Assistant,
    Title,
    Author,
    Changes,
    Ci,
    Review,
    Age,
}

impl Column {
    /// What the column sorts by; the assistant's column sorts nothing.
    fn sort(self) -> Option<SortColumn> {
        match self {
            Self::Name => Some(SortColumn::PullRequest),
            Self::Assistant => None,
            Self::Title => Some(SortColumn::Title),
            Self::Author => Some(SortColumn::Author),
            Self::Changes => Some(SortColumn::Changes),
            Self::Ci => Some(SortColumn::Ci),
            Self::Review => Some(SortColumn::Review),
            Self::Age => Some(SortColumn::Age),
        }
    }
}

/// The columns dropped, in turn, when the list is too narrow for them all:
/// the least needed first. The name, which is what the reviewer opens and
/// the search matches, the assistant's marks and the title stay.
const GIVE_WAY: [Column; 5] = [
    Column::Age,
    Column::Changes,
    Column::Author,
    Column::Review,
    Column::Ci,
];

/// The title's room before a column gives way to it; past that, the title
/// takes what's left and is cut.
const TITLE_ROOM: u16 = 24;
/// The least the title keeps, once every column that can has given way: the
/// sorted column, then the name's middle, go before it.
const TITLE_FLOOR: u16 = 8;
const COLUMN_SPACING: u16 = 2;
/// The most the author column takes; longer ones are cut.
const AUTHOR_MAX: usize = 16;
/// The most a name counts for while the columns are chosen, so one long
/// name doesn't cost every row its CI; it gets more once they are.
const NAME_ROOM: u16 = 28;

/// The columns that fit `width`, each with its width: the name and author
/// as wide as the longest shown (and their header), the title what's left.
/// The column sorted by, and the author while the search matches one, stay
/// until only the title's floor is left.
fn columns(
    width: u16,
    assistant: bool,
    sort: SortColumn,
    tab: &InboxTab,
    needle: Option<&Needle>,
) -> Vec<(Column, Constraint)> {
    let header = |column: Column| {
        let label = column.sort().map_or(2, |by| by.label().width());
        // The sort's arrow and its space.
        if column.sort() == Some(sort) {
            label + 2
        } else {
            label
        }
    };
    let widest = |of: &dyn Fn(&PullRequestSummary) -> usize| {
        let longest = tab.shown().map(of).max().unwrap_or(0);
        u16::try_from(longest).unwrap_or(u16::MAX)
    };
    let to_u16 = |n: usize| u16::try_from(n).unwrap_or(u16::MAX);
    let whole_name = widest(&|pr| pr.id.to_string().width()).max(to_u16(header(Column::Name)));
    // "…#number": the name is never cut shorter.
    let least_name = widest(&|pr| format!("#{}", pr.id.number()).width() + 1);
    let author = widest(&|pr| plain(&pr.author).width())
        .max(to_u16(header(Column::Author)))
        .min(to_u16(AUTHOR_MAX));
    let matches_author = needle.is_some_and(|needle| {
        tab.shown()
            .any(|pr| !needle.find_in(&plain(&pr.author)).is_empty())
    });
    let wanted = |column: Column| {
        column.sort() == Some(sort) || (column == Column::Author && matches_author)
    };
    let chosen_name = whole_name.min(NAME_ROOM).max(least_name);
    let width_of = |column: Column, title: u16| match column {
        Column::Name => chosen_name,
        Column::Assistant => 2,
        Column::Title => title,
        Column::Author => author,
        Column::Changes => 13,
        Column::Ci => 9,
        Column::Review => 12,
        Column::Age => 5,
    };
    let mut shown = vec![
        Column::Name,
        Column::Assistant,
        Column::Title,
        Column::Author,
        Column::Changes,
        Column::Ci,
        Column::Review,
        Column::Age,
    ];
    if !assistant {
        shown.retain(|&column| column != Column::Assistant);
    }
    let spacing = |shown: &[Column]| {
        COLUMN_SPACING * u16::try_from(shown.len().saturating_sub(1)).unwrap_or(0)
    };
    let needs = |shown: &[Column], title: u16| {
        shown
            .iter()
            .map(|&column| width_of(column, title))
            .sum::<u16>()
            + spacing(shown)
    };
    // Those that can give way, then those wanted, until the title has its
    // room, then its floor.
    for (column, title) in GIVE_WAY
        .iter()
        .filter(|&&column| !wanted(column))
        .map(|&column| (column, TITLE_ROOM))
        .chain(
            GIVE_WAY
                .iter()
                .filter(|&&column| wanted(column))
                .map(|&column| (column, TITLE_FLOOR)),
        )
    {
        if needs(&shown, title) <= width {
            continue;
        }
        shown.retain(|&c| c != column);
    }
    // The name gets what the title's room leaves, whole if it fits; or
    // loses its middle, for the title's floor.
    let others = |title: u16| needs(&shown, title) - chosen_name;
    let name = width
        .saturating_sub(others(TITLE_ROOM))
        .max(chosen_name.min(width.saturating_sub(others(TITLE_FLOOR))))
        .clamp(least_name.min(whole_name), whole_name);
    shown
        .into_iter()
        .map(|column| {
            let constraint = match column {
                Column::Title => Constraint::Fill(1),
                Column::Name => Constraint::Length(name),
                other => Constraint::Length(width_of(other, 0)),
            };
            (column, constraint)
        })
        .collect()
}

/// A pull request's name in `width` columns: whole if it fits, else its
/// start and its number, the middle left out; with where the middle was.
fn shortened(name: &str, width: usize) -> (String, Option<Range<usize>>) {
    if name.width() <= width {
        return (name.to_owned(), None);
    }
    let number = name.rfind('#').unwrap_or(name.len());
    // Names are ASCII, checked when parsed: a byte is a column.
    let start = width.saturating_sub(name.len() - number + 1).min(number);
    let shown = format!("{}…{}", &name[..start], &name[number..]);
    (shown, Some(start..number))
}

/// A pull request's name in `width` columns, with what `needle` finds in
/// the whole name marked: on the `…` where it falls in the middle left out.
fn marked_name(name: &str, width: usize, needle: Option<&Needle>, style: Style) -> Line<'static> {
    let (shown, cut) = shortened(name, width);
    let found = needle
        .map(|needle| needle.find_in(name))
        .unwrap_or_default();
    let hit = |of: &Range<usize>| found.iter().any(|f| f.start < of.end && of.start < f.end);
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut at = 0;
    for c in shown.chars() {
        // Only the cut is `…`: names are ASCII.
        let of = match &cut {
            Some(cut) if c == '…' => cut.clone(),
            _ => at..at + 1,
        };
        at = of.end;
        let style = if hit(&of) { FOUND } else { style };
        match spans.last_mut() {
            Some(last) if last.style == style => last.content.to_mut().push(c),
            _ => spans.push(Span::styled(c.to_string(), style)),
        }
    }
    Line::from(spans)
}

/// One column of a row; the name in `name_width` columns.
fn cell(
    app: &App,
    pr: &PullRequestSummary,
    (column, name_width): (Column, u16),
    now: Timestamp,
    needle: Option<&Needle>,
) -> Cell<'static> {
    match column {
        Column::Name => Cell::from(marked_name(
            &pr.id.to_string(),
            usize::from(name_width),
            needle,
            Style::new().fg(ACCENT),
        )),
        Column::Assistant => assistant_cell(app, &pr.id),
        Column::Title if pr.is_draft => {
            let mut line = marked(plain(&pr.title), needle, Style::new().dark_gray());
            line.spans.insert(0, Span::raw("[draft] ").dark_gray());
            Cell::from(line)
        }
        Column::Title => Cell::from(marked(plain(&pr.title), needle, Style::new())),
        Column::Author => Cell::from(marked(plain(&pr.author), needle, Style::new())),
        Column::Changes => Cell::from(Line::from(vec![
            Span::raw(format!("+{}", pr.additions)).green(),
            Span::raw(" "),
            Span::raw(format!("−{}", pr.deletions)).red(),
        ])),
        Column::Ci => ci_cell(pr.required_ci, pr.ci),
        Column::Review => review_cell(pr.review_decision),
        Column::Age => Cell::from(format::age(pr.updated_at, now)).style(Style::new().dark_gray()),
    }
}

/// The assistant's state on the pull request: working, waiting at the
/// cap, or a turn that ended out of sight, unread.
fn assistant_cell(app: &App, id: &PullRequestRef) -> Cell<'static> {
    match assistant::mark(app, id) {
        Some(mark) => Cell::from(mark_span(app, mark)),
        None => Cell::from(""),
    }
}

/// A mark as the AI column draws it.
fn mark_span(app: &App, mark: Mark) -> Span<'static> {
    match mark {
        Mark::Working => Span::from(spinner(app)).fg(ACCENT),
        Mark::AtTheCap => Span::from("■").yellow(),
        Mark::Done => Span::from("●").fg(ACCENT),
        Mark::Failed => Span::from("✗").red(),
    }
}

/// The assistant's marks whose pull requests have no row in view (`rows`,
/// of those the search shows), as the AI column would show them: the most
/// pressing mark, and its pull request by name with how many more. Only
/// how many when `room` is too narrow, and left out when even that doesn't
/// fit.
fn unlisted_note(
    app: &App,
    tab: &InboxTab,
    rows: Range<usize>,
    room: usize,
) -> Option<Line<'static>> {
    let in_view = |id: &PullRequestRef| {
        tab.shown()
            .skip(rows.start)
            .take(rows.len())
            .any(|pr| pr.id == *id)
    };
    let waiting = assistant::unlisted(app, in_view);
    let &(first, mark) = waiting.first()?;
    let long = match waiting.len() {
        1 => first.to_string(),
        n => format!("{first} +{}", n - 1),
    };
    [long, waiting.len().to_string()]
        .into_iter()
        .map(|what| {
            Line::from(vec![
                " AI ".into(),
                mark_span(app, mark),
                format!(" {what} ").into(),
            ])
        })
        .find(|line| line.width() <= room)
}

/// The required checks, which the CI sort uses. Where the repository
/// requires none, or they couldn't be read, every check is shown instead,
/// dimmed: for information, as it can include checks the author controls.
fn ci_cell(required: Option<RequiredCi>, all: Option<CiStatus>) -> Cell<'static> {
    match required {
        Some(RequiredCi::Passed) => Cell::from("✓ passed").green(),
        Some(RequiredCi::Failed) => Cell::from("✗ failed").red(),
        Some(RequiredCi::Running) => Cell::from("● running").yellow(),
        Some(RequiredCi::NoneRequired) | None => Cell::from(match all {
            Some(CiStatus::Passed) => "✓ passed",
            Some(CiStatus::Failed) => "✗ failed",
            Some(CiStatus::Running) => "● running",
            None => "–",
        })
        .dark_gray(),
    }
}

fn review_cell(decision: Option<ReviewDecision>) -> Cell<'static> {
    match decision {
        Some(ReviewDecision::Approved) => Cell::from("✓ approved").green(),
        Some(ReviewDecision::ChangesRequested) => Cell::from("✗ changes").red(),
        Some(ReviewDecision::ReviewRequired) => Cell::from("● pending").yellow(),
        None => Cell::from("–").dark_gray(),
    }
}

/// The keys in the status bar.
pub const HINTS: &[(&str, &str)] = &[
    ("Enter", "open"),
    ("Tab", "filter"),
    ("/", "search"),
    ("s", "sort"),
    ("o", "go to PR"),
    ("O", "browser"),
    ("r", "refresh"),
    ("?", "help"),
    ("q", "quit"),
];

/// Every key, for the help popup.
pub const HELP: &[(&str, &str)] = &[
    ("j / k, ↓ / ↑", "move the selection"),
    ("PgDn / PgUp", "move a page"),
    ("g / G", "first / last"),
    ("Enter", "open the pull request"),
    ("Tab / Shift+Tab", "next / previous filter"),
    ("1 2 3 …", "jump to a filter by its number"),
    ("/", "search every filter; Enter keeps it"),
    ("n / N", "next / previous match, once kept"),
    ("s", "sort by a column, or reverse it"),
    ("s, then Ctrl+S", "save the sort as your default"),
    ("o", "open a pull request by name or link"),
    ("AI ⠋ ■ ● ✗", "working, at the cap, new, failed"),
    ("O", "open the selected one on GitHub"),
    ("r", "refresh this filter"),
    ("?", "this help"),
    ("q, Esc, Ctrl+C", "quit (Esc clears a search first)"),
];

/// The keys in the status bar while typing a search.
pub const SEARCH_HINTS: &[(&str, &str)] = &[
    ("↑/↓", "move"),
    ("Tab", "filter"),
    ("Enter", "done"),
    ("Esc", "clear"),
];

#[cfg(test)]
mod tests {
    use jiff::{SignedDuration, Timestamp};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use revu_kernel::{PullRequestRef, WebUrl};
    use revu_pull_requests::domain::{
        CiReading, CiStatus, InboxFilter, InboxPage, PullRequestSummary, RequiredCi,
        RequiredCiReport, ReviewDecision, SortColumn,
    };

    use ratatui::style::Color;

    use crate::tui::app::{App, Status};
    use crate::tui::msg::Msg;
    use crate::tui::update::update;
    use crate::tui::view::{draw, hostile};

    fn render(app: &App) -> String {
        let mut terminal = Terminal::new(TestBackend::new(120, 12)).unwrap();
        terminal.draw(|frame| draw(frame, app)).unwrap();
        let buffer = terminal.backend().buffer();
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn pr(
        number: u64,
        title: &str,
        decision: Option<ReviewDecision>,
        is_draft: bool,
    ) -> PullRequestSummary {
        let id = PullRequestRef::new("acme/api".parse().unwrap(), number).unwrap();
        let url = WebUrl::pull_request("github.com", &id).unwrap();
        PullRequestSummary {
            id,
            url,
            title: title.into(),
            author: "octocat".into(),
            is_draft,
            updated_at: Timestamp::now() - SignedDuration::from_hours(3),
            additions: 120,
            deletions: 7,
            review_decision: decision,
            ci: (!is_draft).then_some(CiStatus::Failed),
            required_ci: None,
        }
    }

    #[test]
    fn inbox_shows_tabs_rows_and_hints() {
        let mut app = App::new();
        app.start();
        let items = vec![
            pr(
                42,
                "Add rate limiting",
                Some(ReviewDecision::ChangesRequested),
                false,
            ),
            pr(7, "Spike: new cache", None, true),
        ];
        update(
            &mut app,
            Msg::InboxLoaded {
                filter: InboxFilter::ReviewRequested,
                result: Ok(InboxPage {
                    total_matches: items.len(),
                    pull_requests: items,
                    warnings: vec![],
                }),
            },
        );

        let screen = render(&app);
        for expected in [
            " revu ",
            "1 Review requested (2)",
            "2 Involved",
            "4 My repos",
            "acme/api#42",
            "Add rate limiting",
            "octocat",
            "+120 −7",
            "✗ failed",
            "✗ changes",
            "3h",
            "[draft] Spike: new cache",
            "o go to PR",
            "revu v0.1.0",
        ] {
            assert!(
                screen.contains(expected),
                "missing {expected:?} in:\n{screen}"
            );
        }
    }

    fn load(app: &mut App, page: InboxPage) {
        update(
            app,
            Msg::InboxLoaded {
                filter: InboxFilter::ReviewRequested,
                result: Ok(page),
            },
        );
    }

    #[test]
    fn the_sort_menu_and_header_show_the_sort() {
        let mut app = App::new();
        app.start();
        load(
            &mut app,
            InboxPage {
                pull_requests: vec![pr(1, "One", None, false)],
                total_matches: 1,
                warnings: vec![],
            },
        );
        assert!(render(&app).contains("Age ▲"));

        app.inbox.open_sort_menu();
        let screen = render(&app);
        for expected in [
            "Sort by",
            " 1   Pull request",
            " 5   CI           failed first",
            " 7 ▲ Age",
            "Age          oldest first",
            "Review       changes requested first",
            "Enter or 1–7 · again reverses · Ctrl+S save · Esc",
        ] {
            assert!(
                screen.contains(expected),
                "missing {expected:?} in:\n{screen}"
            );
        }
        assert!(!screen.contains(" 8 "), "{screen}");

        app.inbox.sort_by(SortColumn::Changes);
        app.inbox.sort_by(SortColumn::Changes);
        let screen = render(&app);
        assert!(!screen.contains("Sort by"), "{screen}");
        assert!(screen.contains("Changes ▼"), "{screen}");
        assert!(!screen.contains("Age ▲"), "{screen}");

        app.inbox.open_sort_menu();
        let screen = render(&app);
        assert!(
            screen.contains(" 4 ▼ Changes      smallest first"),
            "{screen}"
        );
        assert!(
            screen.contains(" 7   Age          youngest first"),
            "{screen}"
        );
    }

    #[test]
    fn incomplete_lists_say_so() {
        let mut app = App::new();
        app.start();
        load(
            &mut app,
            InboxPage {
                pull_requests: vec![pr(1, "One", None, false)],
                total_matches: 120,
                warnings: vec![],
            },
        );
        let screen = render(&app);
        assert!(screen.contains("1 Review requested (1+)"), "{screen}");
        assert!(screen.contains("Showing 1 of 120 matches"), "{screen}");
    }

    #[test]
    fn hidden_results_are_explained() {
        let mut app = App::new();
        app.start();
        load(
            &mut app,
            InboxPage {
                pull_requests: vec![],
                total_matches: 2,
                warnings: vec!["Resource protected by SAML".into(), "other".into()],
            },
        );
        let screen = render(&app);
        assert!(
            screen.contains("⚠ Resource protected by SAML (+1 more)"),
            "{screen}"
        );
    }

    /// Every piece of other people's text on the inbox screen: title,
    /// author, GitHub warnings, load errors and the status line.
    #[test]
    fn untrusted_text_cannot_inject_terminal_sequences() {
        let mut app = App::new();
        app.start();
        let mut item = pr(1, &hostile::text("«ti»"), None, false);
        item.author = hostile::text("«au»");
        load(
            &mut app,
            InboxPage {
                pull_requests: vec![item],
                total_matches: 1,
                warnings: vec![hostile::text("«wa»")],
            },
        );
        app.status = Some(Status::error(hostile::text("«st»")));
        hostile::assert_safe(&render_buffer(&app), &["«ti»", "«au»", "«wa»", "«st»"]);

        // A failed load on a tab that has nothing to show yet.
        let mut app = App::new();
        app.start();
        update(
            &mut app,
            Msg::InboxLoaded {
                filter: InboxFilter::ReviewRequested,
                result: Err(hostile::text("«er»")),
            },
        );
        hostile::assert_safe(&render_buffer(&app), &["«er»"]);
    }

    fn render_buffer(app: &App) -> ratatui::buffer::Buffer {
        let mut terminal = Terminal::new(TestBackend::new(110, 12)).unwrap();
        terminal.draw(|frame| draw(frame, app)).unwrap();
        terminal.backend().buffer().clone()
    }

    #[test]
    fn the_ai_column_comes_with_the_first_question_and_shows_its_state() {
        use crossterm::event::KeyCode;
        use revu_ai_assistant::domain::{AgentEvent, Ask, SessionId, Spend};

        use crate::tui::assistant;
        use crate::tui::fixtures::{id, loaded, loaded_inbox_with, press};

        let mut app = loaded_inbox_with(1);
        assert!(!render(&app).contains(" AI "), "{}", render(&app));
        press(&mut app, KeyCode::Enter);
        loaded(&mut app, 1, Ok(1));
        assistant::ask(&mut app, Ask::FullReview).unwrap();
        press(&mut app, KeyCode::Char('q'));

        // The row's mark sits between its name and its title.
        let row = |app: &App| {
            render(app)
                .lines()
                .find(|l| l.contains("acme/api#1"))
                .unwrap()
                .split("acme/api#1")
                .nth(1)
                .unwrap()
                .split_whitespace()
                .next()
                .unwrap()
                .to_owned()
        };
        let event = |app: &mut App, turn: u64, event: AgentEvent| {
            update(
                app,
                Msg::Assistant {
                    id: id(1),
                    turn,
                    event,
                },
            );
        };
        assert!(render(&app).contains(" AI "), "{}", render(&app));
        assert_eq!(row(&app), crate::tui::view::spinner(&app));
        let session = SessionId::parse("s-1").unwrap();
        event(&mut app, 1, AgentEvent::Started(session));
        let ended = AgentEvent::Finished {
            turns: None,
            total: None,
        };
        event(&mut app, 1, ended);
        assert_eq!(row(&app), "●");

        // A turn stopped at its spending limit can be continued.
        press(&mut app, KeyCode::Enter);
        loaded(&mut app, 1, Ok(1));
        assistant::ask(&mut app, Ask::FullReview).unwrap();
        press(&mut app, KeyCode::Char('q'));
        let capped = AgentEvent::Capped {
            cap: Spend::dollars(1.0),
            total: None,
        };
        event(&mut app, 2, capped);
        assert_eq!(row(&app), "■");

        // The turn that continues it fails.
        press(&mut app, KeyCode::Enter);
        loaded(&mut app, 1, Ok(1));
        assistant::ask(&mut app, Ask::Continue).unwrap();
        press(&mut app, KeyCode::Char('q'));
        event(&mut app, 3, AgentEvent::Failed("the agent stopped".into()));
        assert_eq!(row(&app), "✗");
    }

    #[test]
    fn the_ci_column_shows_required_checks_and_dims_the_rest() {
        let mut app = App::new();
        app.start();
        let required_failed = pr(1, "Required failed", None, false);
        let none_required = pr(2, "Nothing required", None, false);
        let ids = [required_failed.id.clone(), none_required.id.clone()];
        load(
            &mut app,
            InboxPage {
                total_matches: 2,
                pull_requests: vec![required_failed, none_required],
                warnings: vec![],
            },
        );
        update(
            &mut app,
            Msg::RequiredCiLoaded {
                filter: InboxFilter::ReviewRequested,
                report: RequiredCiReport {
                    // Every check passed on both: only the required ones
                    // tell them apart.
                    results: vec![
                        (
                            ids[0].clone(),
                            CiReading {
                                required: Some(RequiredCi::Failed),
                                all: Some(CiStatus::Passed),
                            },
                        ),
                        (
                            ids[1].clone(),
                            CiReading {
                                required: Some(RequiredCi::NoneRequired),
                                all: Some(CiStatus::Passed),
                            },
                        ),
                    ],
                    warnings: vec![],
                },
            },
        );
        let buffer = render_buffer(&app);
        // The first cell of `text` on the row that names pull request `number`.
        let cell = |number: u64, text: &str| {
            let id = format!("acme/api#{number}");
            let width = buffer.area.width;
            (0..buffer.area.height)
                .find_map(|y| {
                    let line: String = (0..width).map(|x| buffer[(x, y)].symbol()).collect();
                    if !line.contains(&id) {
                        return None;
                    }
                    let column = line.find(text)?;
                    let x = line[..column].chars().count() as u16;
                    Some(buffer[(x, y)].clone())
                })
                .unwrap_or_else(|| panic!("no {text:?} on the row of {id}"))
        };
        // Every check passed, but a required one failed: red, failed.
        assert_eq!(cell(1, "✗ failed").fg, Color::Red);
        // Nothing required: every check, shown for information, dimmed.
        assert_eq!(cell(2, "✓ passed").fg, Color::DarkGray);
    }

    #[test]
    fn failed_tab_explains_and_offers_retry() {
        let mut app = App::new();
        app.start();
        update(
            &mut app,
            Msg::InboxLoaded {
                filter: InboxFilter::ReviewRequested,
                result: Err("rate limited".into()),
            },
        );
        let screen = render(&app);
        assert!(
            screen.contains("Could not load pull requests: rate limited"),
            "{screen}"
        );
        assert!(screen.contains("Press r to retry"), "{screen}");
    }

    /// The tab bar's row, `width` columns wide, with every tab showing
    /// "(50+)", the widest a count gets.
    fn full_tab_bar(filters: Vec<InboxFilter>, width: u16) -> String {
        let mut app = App::with_filters(filters.clone());
        app.start();
        for filter in filters {
            update(
                &mut app,
                Msg::InboxLoaded {
                    filter,
                    result: Ok(InboxPage {
                        total_matches: 1_000,
                        pull_requests: (1..=50).map(|n| pr(n, "A", None, false)).collect(),
                        warnings: vec![],
                    }),
                },
            );
        }
        let mut terminal = Terminal::new(TestBackend::new(width, 12)).unwrap();
        terminal.draw(|frame| draw(frame, &app)).unwrap();
        let buffer = terminal.backend().buffer();
        (0..width).map(|x| buffer[(x, 0)].symbol()).collect()
    }

    #[test]
    fn every_filter_tab_fits_in_80_columns() {
        let tabs = full_tab_bar(InboxFilter::ALL.to_vec(), 80);
        assert!(tabs.contains("1 Requested (50+)"), "{tabs:?}");
        assert!(tabs.contains("4 My repos (50+)"), "{tabs:?}");
        // With room, the full labels.
        let wide = full_tab_bar(InboxFilter::ALL.to_vec(), 120);
        assert!(wide.contains("1 Review requested (50+)"), "{wide:?}");
    }

    #[test]
    fn five_tabs_fit_in_80_columns_with_the_active_count() {
        let mut filters = vec![InboxFilter::Favourites];
        filters.extend(InboxFilter::ALL);
        let tabs = full_tab_bar(filters, 80);
        assert!(tabs.contains("1 Favourites (50+)"), "{tabs:?}");
        assert!(tabs.contains("5 My repos"), "{tabs:?}");
        assert!(!tabs.contains("My repos ("), "{tabs:?}");
    }

    fn searched(app: &mut App, text: &str) {
        app.inbox.start_search();
        app.inbox.search.as_mut().unwrap().editor.set_text(text);
        app.inbox.refilter();
    }

    fn three() -> App {
        let mut app = App::new();
        app.start();
        load(
            &mut app,
            InboxPage {
                pull_requests: vec![
                    pr(1, "Move to gRPC", None, false),
                    pr(2, "Fix the cache", None, false),
                    pr(3, "[wip] grpc retries", None, true),
                ],
                total_matches: 3,
                warnings: vec![],
            },
        );
        app
    }

    #[test]
    fn a_search_shows_its_line_counts_and_marks() {
        let mut app = three();
        searched(&mut app, "grpc");
        let screen = render(&app);
        for expected in [
            "1 Review requested (2/3)",
            "Move to gRPC",
            "[draft] [wip] grpc",
            " / grpc",
            "2 of 3",
            "↑/↓ move  Tab filter  Enter done  Esc clear",
        ] {
            assert!(
                screen.contains(expected),
                "missing {expected:?} in:\n{screen}"
            );
        }
        assert!(!screen.contains("Fix the cache"));

        // What was found is marked, as it's shown.
        let buffer = render_buffer(&app);
        let row = (0..buffer.area.height)
            .find(|&y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
                    .contains("Move to gRPC")
            })
            .unwrap();
        let marked: String = (0..buffer.area.width)
            .filter(|&x| buffer[(x, row)].bg == ratatui::style::Color::Yellow)
            .map(|x| buffer[(x, row)].symbol().to_owned())
            .collect();
        assert_eq!(marked, "gRPC");
        // On the selected row, the rest is still highlighted.
        let selected_bg = (0..buffer.area.width)
            .filter(|&x| buffer[(x, row)].bg == ratatui::style::Color::DarkGray)
            .count();
        assert!(selected_bg > 100, "the selected row lost its highlight");

        // Kept: the list's hints again, and the line stays.
        app.inbox.search.as_mut().unwrap().editing = false;
        let screen = render(&app);
        assert!(screen.contains("/ search"), "{screen}");
        assert!(screen.contains(" / grpc"), "{screen}");
        assert!(screen.contains("2 of 3 · n/N next/previous"), "{screen}");
    }

    #[test]
    fn a_search_that_finds_nothing_says_so() {
        let mut app = three();
        searched(&mut app, "  nope ");
        let screen = render(&app);
        assert!(
            screen.contains("Nothing in this filter matches “  nope ”. Esc clears the search."),
            "{screen}"
        );
        assert!(screen.contains("1 Review requested (0/3)"), "{screen}");

        // An empty box narrows nothing and counts nothing.
        searched(&mut app, "");
        let screen = render(&app);
        assert!(screen.contains("1 Review requested (3)"), "{screen}");
        assert!(screen.contains("search titles, repositories and authors"));
    }

    #[test]
    fn the_search_text_is_drawn_clean() {
        let mut app = three();
        let typed = hostile::text("«se»");
        app.inbox.start_search();
        app.inbox.search.as_mut().unwrap().paste(&typed);
        app.inbox.refilter();
        // Both where it's typed and where nothing matches it.
        hostile::assert_safe(&render_buffer(&app), &["«se»"]);
        let screen = render(&app);
        assert!(screen.contains("matches “«se»"), "{screen}");
    }

    /// The assistant's marks on pull requests the list has no row for.
    mod unlisted {
        use crossterm::event::KeyCode;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use revu_ai_assistant::domain::{AgentEvent, Ask, SessionId, Spend};
        use revu_kernel::WebUrl;
        use revu_pull_requests::domain::InboxFilter;

        use crate::tui::app::App;
        use crate::tui::assistant;
        use crate::tui::fixtures::{id, loaded, page, press, summary};
        use crate::tui::msg::Msg;
        use crate::tui::update::update;
        use crate::tui::view::draw;

        /// The PR list with rows for pull requests `numbers`, named as
        /// [`id`] names them.
        fn list(numbers: &[u64]) -> App {
            let mut app = App::new();
            app.start();
            let rows = numbers.iter().copied().map(summary).collect();
            update(
                &mut app,
                Msg::InboxLoaded {
                    filter: InboxFilter::ReviewRequested,
                    result: Ok(page(rows)),
                },
            );
            app
        }

        /// The screen's lines, `width` wide and 12 high.
        fn screen(app: &App, width: u16) -> Vec<String> {
            let mut terminal = Terminal::new(TestBackend::new(width, 12)).unwrap();
            terminal.draw(|frame| draw(frame, app)).unwrap();
            let buffer = terminal.backend().buffer();
            (0..buffer.area.height)
                .map(|y| {
                    (0..buffer.area.width)
                        .map(|x| buffer[(x, y)].symbol())
                        .collect::<String>()
                })
                .collect()
        }

        /// The top border of the list's frame, `width` wide.
        fn top(app: &App, width: u16) -> String {
            screen(app, width)
                .into_iter()
                .find(|line| line.contains("Review requested") && line.contains('┌'))
                .unwrap()
        }

        fn event(app: &mut App, number: u64, event: AgentEvent) {
            update(
                app,
                Msg::Assistant {
                    id: id(number),
                    turn: 1,
                    event,
                },
            );
        }

        fn finished(app: &mut App, number: u64) {
            let ended = AgentEvent::Finished {
                turns: None,
                total: None,
            };
            event(app, number, ended);
        }

        /// Ask about pull request `number`, opened by its name, then go
        /// back to the list while the turn runs.
        fn ask_about(app: &mut App, number: u64) {
            let url = WebUrl::pull_request("github.com", &id(number)).unwrap();
            app.open(id(number), url);
            loaded(app, number, Ok(number));
            assistant::ask(app, Ask::FullReview).unwrap();
            press(app, KeyCode::Char('q'));
        }

        #[test]
        fn a_turn_that_ends_behind_a_question_is_still_reported() {
            let mut app = list(&[1]);
            ask_about(&mut app, 7);
            // Quitting asks first, as the turn is still running.
            press(&mut app, KeyCode::Char('q'));
            assert!(app.status.as_ref().unwrap().text.contains("q again"));
            finished(&mut app, 7);
            // The question keeps its place, then goes with the next key.
            assert!(app.status.as_ref().unwrap().text.contains("q again"));
            press(&mut app, KeyCode::Char('j'));
            assert!(app.status.is_none());
            let top = top(&app, 120);
            assert!(top.contains(" AI ● acme/api#7 "), "{top}");
        }

        #[test]
        fn a_pull_request_with_a_row_has_its_mark_there() {
            let mut app = list(&[1]);
            ask_about(&mut app, 1);
            finished(&mut app, 1);
            let top = top(&app, 120);
            assert!(!top.contains(" AI "), "{top}");
        }

        #[test]
        fn a_running_turn_isnt_waiting() {
            let mut app = list(&[1]);
            ask_about(&mut app, 7);
            let top = top(&app, 120);
            assert!(!top.contains(" AI "), "{top}");
        }

        #[test]
        fn several_are_counted_the_most_pressing_mark_first() {
            let mut app = list(&[1]);
            ask_about(&mut app, 7);
            finished(&mut app, 7);
            ask_about(&mut app, 8);
            event(&mut app, 8, AgentEvent::Failed("it stopped".into()));
            let top8 = top(&app, 120);
            assert!(top8.contains(" AI ✗ acme/api#8 +1 "), "{top8}");

            ask_about(&mut app, 9);
            event(
                &mut app,
                9,
                AgentEvent::Started(SessionId::parse("s-9").unwrap()),
            );
            let capped = AgentEvent::Capped {
                cap: Spend::dollars(1.0),
                total: None,
            };
            event(&mut app, 9, capped);
            let top9 = top(&app, 120);
            assert!(top9.contains(" AI ■ acme/api#9 +2 "), "{top9}");
            // Narrower, only how many.
            let short = top(&app, 40);
            assert!(short.contains(" AI ■ 3 "), "{short}");
        }

        #[test]
        fn a_row_the_search_hides_counts() {
            let mut app = list(&[1, 2]);
            ask_about(&mut app, 1);
            finished(&mut app, 1);
            press(&mut app, KeyCode::Char('/'));
            for c in "#2".chars() {
                press(&mut app, KeyCode::Char(c));
            }
            let top = top(&app, 120);
            assert!(top.contains(" AI ● acme/api#1 "), "{top}");
        }

        #[test]
        fn a_row_out_of_view_counts() {
            let numbers: Vec<u64> = (1..=30).collect();
            let mut app = list(&numbers);
            ask_about(&mut app, 1);
            finished(&mut app, 1);
            // The newest are first, and the cursor at the top: #1 is the
            // last row, below the frame's end.
            let top1 = top(&app, 120);
            assert!(top1.contains(" AI ● acme/api#1 "), "{top1}");
            // At the end, the row is in view, with its mark.
            press(&mut app, KeyCode::Char('G'));
            let end = top(&app, 120);
            assert!(!end.contains(" AI "), "{end}");
        }

        #[test]
        fn the_last_row_in_view_has_its_mark_and_the_next_one_the_note() {
            // 12 lines: the tabs, the frame's borders, its header and the
            // status bar leave 7 rows, #30 down to #24, the newest first.
            let numbers: Vec<u64> = (1..=30).collect();
            let mut last = list(&numbers);
            ask_about(&mut last, 24);
            finished(&mut last, 24);
            let top24 = top(&last, 120);
            assert!(!top24.contains(" AI "), "{top24}");
            let lines = screen(&last, 120);
            let row = lines.iter().find(|line| line.contains("acme/api#24 "));
            assert!(row.is_some_and(|row| row.contains('●')), "{lines:#?}");

            let mut below = list(&numbers);
            ask_about(&mut below, 23);
            finished(&mut below, 23);
            let top23 = top(&below, 120);
            assert!(top23.contains(" AI ● acme/api#23 "), "{top23}");
        }

        #[test]
        fn a_name_typed_in_another_case_is_the_rows_pull_request() {
            use revu_kernel::PullRequestRef;
            use revu_review::domain::ReviewDraft;

            use crate::tui::fixtures::pull_request;

            let mut app = list(&[7]);
            // GitHub's spelling is on the row; the reviewer typed another.
            let typed: PullRequestRef = "Acme/API#7".parse().unwrap();
            let url = WebUrl::pull_request("github.com", &typed).unwrap();
            app.open(typed.clone(), url);
            update(
                &mut app,
                Msg::PullRequestLoaded {
                    id: typed.clone(),
                    result: Ok(Box::new(pull_request(7))),
                },
            );
            assistant::ask(&mut app, Ask::FullReview).unwrap();
            let head = pull_request(7).details.head_sha;
            app.drafts.insert(
                typed.clone(),
                ReviewDraft::new(typed.clone(), head).unwrap(),
            );
            press(&mut app, KeyCode::Char('q'));
            let ended = AgentEvent::Finished {
                turns: None,
                total: None,
            };
            update(
                &mut app,
                Msg::Assistant {
                    id: typed,
                    turn: 1,
                    event: ended,
                },
            );

            // The row's conversation and drafts.
            assert!(app.conversations.contains_key(&id(7)));
            assert!(app.drafts.contains_key(&id(7)));
            // Its mark on the row, not on the border as if it had none.
            let top = top(&app, 120);
            assert!(!top.contains(" AI "), "{top}");
            let lines = screen(&app, 120);
            // The AI column's cell: right after the name.
            let mark = lines
                .iter()
                .find_map(|line| line.split("acme/api#7 ").nth(1))
                .and_then(|rest| rest.split_whitespace().next());
            assert_eq!(mark, Some("●"), "{lines:#?}");
        }

        #[test]
        fn looking_at_its_tab_clears_it() {
            let mut app = list(&[1]);
            ask_about(&mut app, 7);
            finished(&mut app, 7);
            let url = WebUrl::pull_request("github.com", &id(7)).unwrap();
            app.open(id(7), url);
            loaded(&mut app, 7, Ok(7));
            press(&mut app, KeyCode::Char('3'));
            press(&mut app, KeyCode::Char('q'));
            let top = top(&app, 120);
            assert!(!top.contains(" AI "), "{top}");
        }

        #[test]
        fn a_narrow_list_shortens_the_note_before_the_tab_name() {
            let mut app = list(&[1]);
            ask_about(&mut app, 7);
            finished(&mut app, 7);
            // " Review requested " and " AI ● acme/api#7 " need 18 + 17,
            // the corners 2 and a gap 1.
            assert!(top(&app, 38).contains(" AI ● acme/api#7 "));
            let shorter = top(&app, 37);
            assert!(shorter.contains(" Review requested "), "{shorter}");
            assert!(shorter.contains(" AI ● 1 "), "{shorter}");
            // " AI ● 1 " needs 8.
            let none = top(&app, 28);
            assert!(none.contains(" Review requested "), "{none}");
            assert!(!none.contains(" AI "), "{none}");
        }
    }

    /// Which columns the list keeps as the terminal narrows.
    mod columns {
        use crossterm::event::KeyCode;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use ratatui::style::Color;
        use revu_kernel::PullRequestRef;
        use revu_pull_requests::domain::{
            InboxFilter, InboxSort, PullRequestSummary, SortColumn, SortDirection,
        };

        use crate::tui::app::App;
        use crate::tui::fixtures::{id, page, press, summary};
        use crate::tui::inbox::sort_menu::arrow;
        use crate::tui::msg::Msg;
        use crate::tui::update::update;
        use crate::tui::view::draw;

        /// The dropped columns, least needed first.
        const GIVE_WAY: [&str; 5] = ["Age", "Changes", "Author", "Review", "CI"];

        fn list(rows: Vec<PullRequestSummary>, assistant: bool) -> App {
            let mut app = App::new();
            app.start();
            update(
                &mut app,
                Msg::InboxLoaded {
                    filter: InboxFilter::ReviewRequested,
                    result: Ok(page(rows)),
                },
            );
            if assistant {
                app.conversations.insert(id(1), Default::default());
            }
            app
        }

        fn sorted_by(app: &mut App, column: SortColumn) {
            app.inbox.sort = InboxSort {
                column,
                direction: SortDirection::Ascending,
            };
        }

        fn buffer(app: &App, width: u16) -> ratatui::buffer::Buffer {
            let mut terminal = Terminal::new(TestBackend::new(width, 12)).unwrap();
            terminal.draw(|frame| draw(frame, app)).unwrap();
            terminal.backend().buffer().clone()
        }

        fn lines(app: &App, width: u16) -> Vec<String> {
            let buffer = buffer(app, width);
            (0..buffer.area.height)
                .map(|y| {
                    (0..buffer.area.width)
                        .map(|x| buffer[(x, y)].symbol())
                        .collect::<String>()
                })
                .collect()
        }

        fn header(app: &App, width: u16) -> String {
            lines(app, width)
                .into_iter()
                .find(|line| line.contains("Pull request"))
                .unwrap_or_default()
        }

        /// The first row's line.
        fn first_row(app: &App, width: u16) -> String {
            lines(app, width)
                .into_iter()
                .find(|line| line.contains('▌'))
                .unwrap()
        }

        #[test]
        fn at_80_columns_a_row_says_which_pull_request_it_is() {
            for assistant in [false, true] {
                let app = list(vec![summary(1)], assistant);
                let row = first_row(&app, 80);
                assert!(row.contains("acme/api#1"), "{assistant}: {row}");
                let header = header(&app, 80);
                assert_eq!(header.contains(" AI "), assistant, "{header}");
            }
        }

        #[test]
        fn columns_give_way_least_needed_first() {
            for assistant in [false, true] {
                let mut app = list(vec![summary(1)], assistant);
                sorted_by(&mut app, SortColumn::Title);
                let mut gone = [None; GIVE_WAY.len()];
                for width in (30..=160u16).rev() {
                    let screen = lines(&app, width);
                    let header = screen.iter().find(|l| l.contains("Pull request")).unwrap();
                    let row = screen.iter().find(|l| l.contains('▌')).unwrap();
                    assert!(row.contains("acme/api#1"), "{width}: {row}");
                    assert!(header.contains(" Title "), "{width}: {header}");
                    assert_eq!(header.contains(" AI "), assistant, "{width}: {header}");
                    // While a column that gives way is shown, the title
                    // has its room: from its label to the next one's.
                    let title = header.find(" Title ").unwrap() + 1;
                    let next = GIVE_WAY.iter().filter_map(|label| header.find(label)).min();
                    if let Some(next) = next {
                        let room = header[title..next].chars().count() - 2;
                        assert!(room >= 24, "{width}: {room}: {header}");
                    }
                    // The widest width each column is missing at.
                    for (label, gone) in GIVE_WAY.iter().zip(&mut gone) {
                        if gone.is_none() && !header.contains(label) {
                            *gone = Some(width);
                        }
                    }
                }
                let gone = gone.map(Option::unwrap);
                assert!(gone.is_sorted_by(|a, b| a > b), "{assistant}: {gone:?}");
                assert!(gone[0] < 160, "all fit at 160: {gone:?}");
            }
        }

        #[test]
        fn the_sorted_column_stays() {
            for (column, label) in [
                (SortColumn::Author, "Author"),
                (SortColumn::Changes, "Changes"),
                (SortColumn::Ci, "CI"),
                (SortColumn::Review, "Review"),
                (SortColumn::Age, "Age"),
            ] {
                let mut app = list(vec![summary(1)], false);
                sorted_by(&mut app, column);
                let sorted = format!("{label} {}", arrow(SortDirection::Ascending));
                for width in 40..=120 {
                    let header = header(&app, width);
                    assert!(header.contains(&sorted), "{width}: {header}");
                }
            }
        }

        #[test]
        fn a_name_column_is_as_wide_as_its_longest_name() {
            // 28 characters: whole at 80 columns.
            let mut long = summary(2);
            long.id =
                PullRequestRef::new("acme-corp/payments-api".parse().unwrap(), 12345).unwrap();
            let app = list(vec![long], false);
            let row = first_row(&app, 80);
            assert!(row.contains("acme-corp/payments-api#12345"), "{row}");

            // A short name leaves the rest to the title: the column is as
            // wide as its header, "Pull request" and the sort's arrow.
            let app = list(vec![summary(1)], false);
            let row = first_row(&app, 120);
            let title = row.find("PR 1").unwrap();
            let name = row.find("acme/api#1").unwrap();
            assert!(title - name <= "Pull request ▲".len() + 2, "{row}");
        }

        /// How wide the title column is: from its label to the next one's,
        /// or to the frame's end.
        fn title_room(header: &str) -> usize {
            let chars: Vec<char> = header.chars().collect();
            let text: String = chars.iter().collect();
            let start = text[..text.find(" Title").unwrap() + 1].chars().count();
            let next = GIVE_WAY
                .iter()
                .filter_map(|label| text.find(&format!("  {label}")))
                .map(|at| text[..at].chars().count())
                .filter(|&at| at > start)
                .min()
                // The frame's right border.
                .unwrap_or(chars.len() - 1);
            next - start
        }

        const SORTS: [SortColumn; 7] = [
            SortColumn::PullRequest,
            SortColumn::Title,
            SortColumn::Author,
            SortColumn::Changes,
            SortColumn::Ci,
            SortColumn::Review,
            SortColumn::Age,
        ];

        #[test]
        fn a_long_name_keeps_its_number_and_the_title_keeps_a_little_room() {
            let names = [
                ("acme-corp/payments-api", 12345),
                ("kubernetes-sigs/cluster-api-provider-aws", 5123),
            ];
            for (repo, number) in names {
                let mut pr = summary(1);
                pr.id = PullRequestRef::new(repo.parse().unwrap(), number).unwrap();
                let whole = pr.id.to_string();
                let tail = format!("#{number}");
                for assistant in [false, true] {
                    let mut app = list(vec![pr.clone()], assistant);
                    for sort in SORTS {
                        sorted_by(&mut app, sort);
                        // A sample, drawn: the test below checks every width.
                        for width in (24..=110u16).step_by(9).chain([25, 160]) {
                            let screen = lines(&app, width);
                            let row = screen.iter().find(|l| l.contains('▌')).unwrap();
                            let at = format!("{repo} {assistant} {sort:?} {width}");
                            // The name keeps its start and its number.
                            let name = row
                                .split_whitespace()
                                .next()
                                .unwrap()
                                .trim_start_matches('│');
                            let name = name.trim_start_matches('▌');
                            assert!(name.ends_with(&tail), "{at}: {row}");
                            assert!(name == whole || name.contains('…'), "{at}: {row}");
                            // What's left of its start, if any.
                            let start = name.split('…').next().unwrap();
                            assert!(whole.starts_with(start), "{at}: {row}");
                            let header = screen.iter().find(|l| l.contains(" Title")).unwrap();
                            let room = title_room(header);
                            assert!(room >= 8, "{at}: {room}: {header}");
                        }
                    }
                }
            }
        }

        #[test]
        fn every_width_fits_the_name_s_number_and_the_title_s_floor() {
            use super::super::{COLUMN_SPACING, Column, TITLE_FLOOR, columns as pick, shortened};
            use ratatui::layout::Constraint;

            let names = [
                ("acme/api", 1),
                ("acme-corp/payments-api", 12345),
                ("kubernetes-sigs/cluster-api-provider-aws", 5123),
            ];
            for (repo, number) in names {
                let mut pr = summary(1);
                pr.id = PullRequestRef::new(repo.parse().unwrap(), number).unwrap();
                let whole = pr.id.to_string();
                let tail = format!("#{number}");
                let app = list(vec![pr], false);
                let tab = app.inbox.active();
                for assistant in [false, true] {
                    for sort in SORTS {
                        // The room inside the frame, as the list has it:
                        // from the least a name takes, "…#12345".
                        for room in 7..=157u16 {
                            let at = format!("{repo} {assistant} {sort:?} {room}");
                            let columns = pick(room, assistant, sort, tab, None);
                            let mut name = None;
                            let mut fixed = 0;
                            for &(column, width) in &columns {
                                match (column, width) {
                                    (Column::Title, Constraint::Fill(_)) => {}
                                    (Column::Name, Constraint::Length(w)) => {
                                        name = Some(w);
                                        fixed += w;
                                    }
                                    (_, Constraint::Length(w)) => fixed += w,
                                    other => panic!("{at}: {other:?}"),
                                }
                            }
                            let gaps = COLUMN_SPACING * (columns.len() as u16 - 1);
                            // The title's floor from 24 columns on screen.
                            if room >= 21 {
                                assert!(fixed + gaps + TITLE_FLOOR <= room, "{at}: {columns:?}");
                            }
                            let width = usize::from(name.unwrap());
                            let (name, _) = shortened(&whole, width);
                            assert!(name.ends_with(&tail), "{at}: {name}");
                            assert!(name.chars().count() <= width, "{at}: {name} in {width}");
                        }
                    }
                }
            }
        }

        #[test]
        fn one_long_name_doesnt_cost_the_list_its_ci_column() {
            let mut long = summary(2);
            long.id = PullRequestRef::new(
                "kubernetes-sigs/cluster-api-provider-aws".parse().unwrap(),
                5123,
            )
            .unwrap();
            let app = list(vec![summary(1), long], false);
            let header = header(&app, 80);
            assert!(header.contains("CI"), "{header}");
            let screen = lines(&app, 80);
            let rows = screen.join("\n");
            assert!(rows.contains("acme/api#1 "), "{rows}");
            assert!(rows.contains("kubernetes-sigs/cluster-api"), "{rows}");
            assert!(rows.contains("…#5123"), "{rows}");
        }

        #[test]
        fn a_search_in_a_names_hidden_middle_marks_the_cut() {
            let mut long = summary(1);
            long.id = PullRequestRef::new(
                "kubernetes-sigs/cluster-api-provider-aws".parse().unwrap(),
                5123,
            )
            .unwrap();
            let mut app = list(vec![long], false);
            press(&mut app, KeyCode::Char('/'));
            for c in "provider".chars() {
                press(&mut app, KeyCode::Char(c));
            }
            let buffer = buffer(&app, 50);
            let y = (0..buffer.area.height)
                .find(|&y| (0..50).any(|x| buffer[(x, y)].symbol() == "▌"))
                .unwrap();
            let cut = (0..50).find(|&x| buffer[(x, y)].symbol() == "…").unwrap();
            assert_eq!(buffer[(cut, y)].bg, Color::Yellow);
            // What's shown of it isn't matched.
            assert_ne!(buffer[(cut - 1, y)].bg, Color::Yellow);
            assert_ne!(buffer[(cut + 1, y)].bg, Color::Yellow);
        }

        #[test]
        fn a_match_across_the_cut_marks_both_sides() {
            let mut long = summary(1);
            long.id = PullRequestRef::new(
                "kubernetes-sigs/cluster-api-provider-aws".parse().unwrap(),
                5123,
            )
            .unwrap();
            let mut app = list(vec![long], false);
            press(&mut app, KeyCode::Char('/'));
            for c in "aws#51".chars() {
                press(&mut app, KeyCode::Char(c));
            }
            let buffer = buffer(&app, 50);
            let y = (0..buffer.area.height)
                .find(|&y| (0..50).any(|x| buffer[(x, y)].symbol() == "▌"))
                .unwrap();
            let cut = (0..50).find(|&x| buffer[(x, y)].symbol() == "…").unwrap();
            // "aws" is cut out, "#51" shown.
            for x in cut..cut + 4 {
                assert_eq!(buffer[(x, y)].bg, Color::Yellow, "{x}");
            }
            assert_ne!(buffer[(cut + 4, y)].bg, Color::Yellow);
        }

        #[test]
        fn a_long_name_fits_whole_when_there_is_room() {
            let mut pr = summary(1);
            pr.id = PullRequestRef::new(
                "kubernetes-sigs/cluster-api-provider-aws".parse().unwrap(),
                5123,
            )
            .unwrap();
            let app = list(vec![pr], false);
            let row = first_row(&app, 160);
            assert!(
                row.contains("kubernetes-sigs/cluster-api-provider-aws#5123"),
                "{row}"
            );
        }

        #[test]
        fn a_search_that_matches_an_author_keeps_the_author() {
            let mut app = list(vec![summary(1), summary(2)], false);
            press(&mut app, KeyCode::Char('/'));
            for c in "octo".chars() {
                press(&mut app, KeyCode::Char(c));
            }
            let searched = header(&app, 80);
            assert!(searched.contains("Author"), "{searched}");
            let buffer = buffer(&app, 80);
            let row = first_row(&app, 80);
            let at = row.find("octo").unwrap();
            let x = u16::try_from(row[..at].chars().count()).unwrap();
            let y = (0..buffer.area.height)
                .find(|&y| (0..80).any(|x| buffer[(x, y)].symbol() == "▌"))
                .unwrap();
            assert_eq!(buffer[(x, y)].bg, Color::Yellow, "{row}");
            // Without the search, it gives way at 80 columns.
            press(&mut app, KeyCode::Esc);
            let plain = header(&app, 80);
            assert!(!plain.contains("Author"), "{plain}");
        }

        #[test]
        fn the_search_marks_the_name_at_80_columns() {
            let mut app = list(vec![summary(1), summary(2)], false);
            press(&mut app, KeyCode::Char('/'));
            for c in "api#2".chars() {
                press(&mut app, KeyCode::Char(c));
            }
            let buffer = buffer(&app, 80);
            let row = first_row(&app, 80);
            let at = row.find("api#2").unwrap();
            let x = u16::try_from(row[..at].chars().count()).unwrap();
            let y = (0..buffer.area.height)
                .find(|&y| (0..80).any(|x| buffer[(x, y)].symbol() == "▌"))
                .unwrap();
            assert_eq!(buffer[(x, y)].bg, Color::Yellow, "{row}");
        }
    }
}
