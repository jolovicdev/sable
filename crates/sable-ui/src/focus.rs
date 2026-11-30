//! Spatial focus for controller and keyboard navigation in deck mode.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    /// Library sidebar entry.
    Sidebar(usize),
    /// Cover in the grid (index into the visible list).
    Grid(usize),
    /// Game detail: the primary action, the inspect action, or a tab.
    Play,
    Inspect,
    Tab(usize),
    /// Field in the inspector panel.
    Inspector(usize),
}

/// What is on screen, so movement never lands on something that is not there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub sidebar_items: usize,
    pub grid_items: usize,
    pub columns: usize,
    pub tabs: usize,
    pub inspector_fields: usize,
}

/// The zone reached by moving `dir` from `from`. Every zone has a way out.
pub fn step(from: Zone, dir: Dir, l: &Layout) -> Zone {
    let cols = l.columns.max(1);
    match (from, dir) {
        (Zone::Sidebar(i), Dir::Up) => Zone::Sidebar(i.saturating_sub(1)),
        (Zone::Sidebar(i), Dir::Down) => {
            Zone::Sidebar((i + 1).min(l.sidebar_items.saturating_sub(1)))
        }
        (Zone::Sidebar(_), Dir::Right) if l.grid_items > 0 => Zone::Grid(0),
        (Zone::Sidebar(i), _) => Zone::Sidebar(i),

        (Zone::Grid(i), Dir::Left) if i % cols == 0 => Zone::Sidebar(0),
        (Zone::Grid(i), Dir::Left) => Zone::Grid(i - 1),
        (Zone::Grid(i), Dir::Right) => Zone::Grid((i + 1).min(l.grid_items.saturating_sub(1))),
        (Zone::Grid(i), Dir::Up) if i >= cols => Zone::Grid(i - cols),
        (Zone::Grid(i), Dir::Down) if i + cols < l.grid_items => Zone::Grid(i + cols),
        (Zone::Grid(i), Dir::Down) if (i / cols + 1) * cols < l.grid_items => {
            Zone::Grid(l.grid_items - 1)
        }
        (Zone::Grid(i), _) => Zone::Grid(i),

        (Zone::Play, Dir::Right) => Zone::Inspect,
        (Zone::Play | Zone::Inspect, Dir::Down) if l.tabs > 0 => Zone::Tab(0),
        (Zone::Inspect, Dir::Left) => Zone::Play,
        (Zone::Inspect, Dir::Right) if l.inspector_fields > 0 => Zone::Inspector(0),
        (z @ (Zone::Play | Zone::Inspect), _) => z,

        (Zone::Tab(i), Dir::Left) => Zone::Tab(i.saturating_sub(1)),
        (Zone::Tab(i), Dir::Right) => Zone::Tab((i + 1).min(l.tabs.saturating_sub(1))),
        (Zone::Tab(_), Dir::Up) => Zone::Play,
        (Zone::Tab(i), Dir::Down) => Zone::Tab(i),

        (Zone::Inspector(i), Dir::Up) => Zone::Inspector(i.saturating_sub(1)),
        (Zone::Inspector(i), Dir::Down) => {
            Zone::Inspector((i + 1).min(l.inspector_fields.saturating_sub(1)))
        }
        (Zone::Inspector(_), Dir::Left) => Zone::Inspect,
        (Zone::Inspector(i), Dir::Right) => Zone::Inspector(i),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout() -> Layout {
        Layout {
            sidebar_items: 5,
            grid_items: 10,
            columns: 4,
            tabs: 4,
            inspector_fields: 6,
        }
    }

    #[test]
    fn grid_moves_by_rows_and_exits_left_to_the_sidebar() {
        let l = layout();
        assert_eq!(step(Zone::Grid(1), Dir::Down, &l), Zone::Grid(5));
        assert_eq!(step(Zone::Grid(7), Dir::Down, &l), Zone::Grid(9));
        assert_eq!(step(Zone::Grid(9), Dir::Down, &l), Zone::Grid(9));
        assert_eq!(step(Zone::Grid(4), Dir::Left, &l), Zone::Sidebar(0));
        assert_eq!(step(Zone::Grid(9), Dir::Right, &l), Zone::Grid(9));
        assert_eq!(step(Zone::Sidebar(3), Dir::Right, &l), Zone::Grid(0));
    }

    /// From every zone some sequence of moves reaches every other kind of zone.
    #[test]
    fn no_focus_traps() {
        let l = layout();
        let dirs = [Dir::Up, Dir::Down, Dir::Left, Dir::Right];
        let reach = |start: Zone| {
            let mut seen = vec![start];
            let mut i = 0;
            while i < seen.len() {
                for d in dirs {
                    let n = step(seen[i], d, &l);
                    if !seen.contains(&n) {
                        seen.push(n);
                    }
                }
                i += 1;
            }
            seen
        };
        let library: Vec<Zone> = (0..l.sidebar_items)
            .map(Zone::Sidebar)
            .chain((0..l.grid_items).map(Zone::Grid))
            .collect();
        let detail: Vec<Zone> = [Zone::Play, Zone::Inspect]
            .into_iter()
            .chain((0..l.tabs).map(Zone::Tab))
            .chain((0..l.inspector_fields).map(Zone::Inspector))
            .collect();
        for group in [&library, &detail] {
            for z in group {
                let r = reach(*z);
                assert!(group.iter().all(|x| r.contains(x)), "trapped from {z:?}");
            }
        }
    }
}
