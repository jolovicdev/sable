//! View-independent library logic: filtering, sorting, fuzzy search and grid virtualisation.

use nucleo::pattern::{CaseMatching, Normalization, Pattern};
use nucleo::{Config, Matcher, Utf32Str};
use sable_ipc::GameSummary;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Scope {
    #[default]
    All,
    Favorites,
    Installed,
    Running,
    RecentlyPlayed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Filter {
    Scope(Scope),
    Store(String),
    Category(String),
}

impl Default for Filter {
    fn default() -> Self {
        Self::Scope(Scope::All)
    }
}

impl Filter {
    pub fn matches(&self, g: &GameSummary) -> bool {
        if g.hidden && !matches!(self, Filter::Category(c) if c == "Hidden") {
            return false;
        }
        match self {
            Filter::Scope(Scope::All) => true,
            Filter::Scope(Scope::Favorites) => g.favorite,
            Filter::Scope(Scope::Installed) => {
                g.install_state == sable_core::InstallState::Installed
            }
            Filter::Scope(Scope::Running) => g.running.is_some(),
            Filter::Scope(Scope::RecentlyPlayed) => g.last_played_at.is_some(),
            Filter::Store(store) => {
                g.providers.iter().any(|p| p == store)
                    || (store == "local"
                        && g.providers
                            .iter()
                            .all(|p| p == "local" || p == "lutris-import"))
            }
            Filter::Category(c) => g.categories.iter().any(|x| x == c),
        }
    }
}

fn unique<'a>(items: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    let mut out: Vec<&'a str> = items.collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// Sidebar entries in display order: library views, stores, then categories.
pub fn sidebar_filters(games: &[GameSummary]) -> Vec<Filter> {
    let mut out = vec![
        Filter::Scope(Scope::All),
        Filter::Scope(Scope::Favorites),
        Filter::Scope(Scope::RecentlyPlayed),
    ];
    let stores = unique(
        games
            .iter()
            .flat_map(|g| g.providers.iter().map(String::as_str))
            .filter(|s| !matches!(*s, "lutris-import" | "lutris")),
    );
    out.extend(stores.into_iter().map(|s| Filter::Store(s.to_string())));
    let cats = unique(
        games
            .iter()
            .flat_map(|g| g.categories.iter().map(String::as_str)),
    );
    out.extend(cats.into_iter().map(|c| Filter::Category(c.to_string())));
    out
}

/// Indices into `games` that pass `filter`, ordered for display.
pub fn visible(games: &[GameSummary], filter: &Filter) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..games.len())
        .filter(|i| filter.matches(&games[*i]))
        .collect();
    if matches!(filter, Filter::Scope(Scope::RecentlyPlayed)) {
        idx.sort_by_key(|i| std::cmp::Reverse(games[*i].last_played_at));
    } else {
        idx.sort_by(|a, b| natural_cmp(&games[*a].sort_title, &games[*b].sort_title));
    }
    idx
}

/// Orders strings with embedded numbers by value, so `Game 2` precedes `Game 10`.
pub fn natural_cmp(mut a: &str, mut b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    fn digits(s: &str) -> (&str, &str) {
        let i = s.find(|ch: char| !ch.is_ascii_digit()).unwrap_or(s.len());
        (&s[..i], &s[i..])
    }
    while let (Some(c), Some(d)) = (a.chars().next(), b.chars().next()) {
        if c.is_ascii_digit() && d.is_ascii_digit() {
            let ((x, ra), (y, rb)) = (digits(a), digits(b));
            let (x, y) = (x.trim_start_matches('0'), y.trim_start_matches('0'));
            match x.len().cmp(&y.len()).then_with(|| x.cmp(y)) {
                Ordering::Equal => (a, b) = (ra, rb),
                ord => return ord,
            }
        } else if c != d {
            return c.cmp(&d);
        } else {
            a = &a[c.len_utf8()..];
            b = &b[d.len_utf8()..];
        }
    }
    a.len().cmp(&b.len())
}

/// Fuzzy matcher over titles; reuses its buffers between keystrokes.
pub struct Search {
    matcher: Matcher,
    buf: Vec<char>,
}

impl Default for Search {
    fn default() -> Self {
        Self {
            matcher: Matcher::new(Config::DEFAULT),
            buf: Vec::new(),
        }
    }
}

impl Search {
    /// Candidates ranked by score (best first). An empty query keeps the input order.
    pub fn rank<'a, T>(
        &mut self,
        query: &str,
        items: impl Iterator<Item = (T, &'a str)>,
    ) -> Vec<T> {
        if query.trim().is_empty() {
            return items.map(|(t, _)| t).collect();
        }
        let pattern = Pattern::parse(query, CaseMatching::Ignore, Normalization::Smart);
        let mut scored: Vec<(u32, T)> = items
            .filter_map(|(t, text)| {
                let hay = Utf32Str::new(text, &mut self.buf);
                pattern.score(hay, &mut self.matcher).map(|s| (s, t))
            })
            .collect();
        scored.sort_by_key(|s| std::cmp::Reverse(s.0));
        scored.into_iter().map(|(_, t)| t).collect()
    }
}

/// Grid geometry for a viewport: card size and which rows to build.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridWindow {
    pub columns: usize,
    /// Cards grow to fill the width; never narrower than [`CARD_WIDTH`].
    pub card_width: f32,
    pub card_height: f32,
    pub row_height: f32,
    pub first_row: usize,
    /// Exclusive.
    pub last_row: usize,
    pub total_rows: usize,
}

/// Minimum cover width; the grid stretches cards beyond it to fill each row.
pub const CARD_WIDTH: f32 = 176.0;
/// Covers wider than this add a column instead of growing further.
pub const CARD_MAX_WIDTH: f32 = 232.0;
pub const CARD_CAPTION: f32 = 56.0;
pub const GRID_GAP: f32 = 28.0;
pub const BUFFER_ROWS: usize = 2;

/// Rows intersecting the viewport plus [`BUFFER_ROWS`] on each side.
pub fn grid_window(items: usize, width: f32, offset: f32, height: f32) -> GridWindow {
    let width = width.max(CARD_WIDTH);
    let mut columns = (((width + GRID_GAP) / (CARD_WIDTH + GRID_GAP)).floor() as usize).max(1);
    let fit = |cols: usize| (width - GRID_GAP * (cols as f32 - 1.0)) / cols as f32;
    while fit(columns) > CARD_MAX_WIDTH {
        columns += 1;
    }
    let card_width = fit(columns).floor();
    let card_height = (card_width * 1.5).round();
    let row_height = card_height + CARD_CAPTION + GRID_GAP;
    let total_rows = items.div_ceil(columns);
    let first_visible = (offset.max(0.0) / row_height).floor() as usize;
    let last_visible = ((offset.max(0.0) + height.max(0.0)) / row_height).ceil() as usize;
    GridWindow {
        columns,
        card_width,
        card_height,
        row_height,
        first_row: first_visible.saturating_sub(BUFFER_ROWS).min(total_rows),
        last_row: (last_visible + BUFFER_ROWS).min(total_rows),
        total_rows,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_ordering_compares_numbers_by_value() {
        let mut v = vec!["game 10", "game 2", "game 1", "game", "gamer", "game 2a"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(
            v,
            ["game", "game 1", "game 2", "game 2a", "game 10", "gamer"]
        );
    }

    #[test]
    fn grid_window_renders_visible_rows_plus_buffer() {
        let w = grid_window(5000, 1600.0, 0.0, 1000.0);
        assert_eq!(w.columns, 7);
        assert!((w.card_width * 7.0 + GRID_GAP * 6.0 - 1600.0).abs() < 7.0);
        assert!(w.card_width >= CARD_WIDTH && w.card_width <= CARD_MAX_WIDTH);
        assert_eq!(w.card_height, (w.card_width * 1.5).round());
        assert_eq!(w.total_rows, 715);
        let visible = (1000.0 / w.row_height).ceil() as usize;
        assert_eq!((w.first_row, w.last_row), (0, visible + BUFFER_ROWS));
        let scrolled = grid_window(5000, 1600.0, w.row_height * 100.0 + 10.0, 1000.0);
        let last_visible = ((w.row_height * 100.0 + 1010.0) / w.row_height).ceil() as usize;
        assert_eq!(
            (scrolled.first_row, scrolled.last_row),
            (98, last_visible + BUFFER_ROWS)
        );
        let end = grid_window(5000, 1600.0, 1.0e9, 1000.0);
        assert_eq!(end.last_row, 715);
        assert!(end.first_row <= end.last_row);
        assert_eq!(grid_window(3, 100.0, 0.0, 800.0).columns, 1);
        assert_eq!(grid_window(0, 1600.0, 0.0, 800.0).total_rows, 0);
        assert!(grid_window(10, 4000.0, 0.0, 800.0).card_width <= CARD_MAX_WIDTH);
    }
}
