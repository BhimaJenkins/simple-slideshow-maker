//! What is selected on the timeline: one or more items from a single track.
//!
//! Plain click selects one item, Ctrl/Cmd+click adds or removes an item, and
//! Shift+click selects everything between the last clicked item and this one,
//! the same rules as the Media pane (see `bin_select`).

use crate::bin_select::BinSelection;

/// The timeline tracks an item can live on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Track {
    Clip,
    Text,
    Music,
}

/// Selected timeline items, by id. All items come from one track, so the
/// properties panel always shows one kind of settings. Ids are kept in track
/// order (left to right).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Selection {
    #[default]
    None,
    Clip(Vec<u64>),
    Text(Vec<u64>),
    Music(Vec<u64>),
}

impl Selection {
    pub fn clip(id: u64) -> Self {
        Selection::Clip(vec![id])
    }
    pub fn text(id: u64) -> Self {
        Selection::Text(vec![id])
    }
    pub fn music(id: u64) -> Self {
        Selection::Music(vec![id])
    }

    pub fn of(track: Track, ids: Vec<u64>) -> Self {
        if ids.is_empty() {
            return Selection::None;
        }
        match track {
            Track::Clip => Selection::Clip(ids),
            Track::Text => Selection::Text(ids),
            Track::Music => Selection::Music(ids),
        }
    }

    pub fn track(&self) -> Option<Track> {
        match self {
            Selection::None => None,
            Selection::Clip(_) => Some(Track::Clip),
            Selection::Text(_) => Some(Track::Text),
            Selection::Music(_) => Some(Track::Music),
        }
    }

    pub fn ids(&self) -> &[u64] {
        match self {
            Selection::None => &[],
            Selection::Clip(v) | Selection::Text(v) | Selection::Music(v) => v,
        }
    }

    pub fn len(&self) -> usize {
        self.ids().len()
    }

    pub fn has(&self, track: Track, id: u64) -> bool {
        self.track() == Some(track) && self.ids().contains(&id)
    }
    pub fn has_clip(&self, id: u64) -> bool {
        self.has(Track::Clip, id)
    }
    pub fn has_text(&self, id: u64) -> bool {
        self.has(Track::Text, id)
    }
    pub fn has_music(&self, id: u64) -> bool {
        self.has(Track::Music, id)
    }

    /// Handle a click on item `id` of `track`. `order` is every id on that track,
    /// left to right. `anchor` is the last clicked item (Shift ranges start there).
    /// `toggle` is Ctrl (Cmd on Mac), `range` is Shift.
    pub fn click(&mut self, anchor: &mut Option<u64>, track: Track, id: u64, order: &[u64], toggle: bool, range: bool) {
        let Some(i) = order.iter().position(|&x| x == id) else {
            return;
        };
        // Clicking a different track starts over: the panel can only edit one kind.
        let same = self.track() == Some(track);
        let mut s = BinSelection {
            selected: if same { order.iter().enumerate().filter(|(_, x)| self.ids().contains(x)).map(|(k, _)| k).collect() } else { vec![] },
            anchor: if same { anchor.and_then(|a| order.iter().position(|&x| x == a)) } else { None },
        };
        s.click(i, toggle, range);
        *anchor = s.anchor.map(|k| order[k]);
        *self = Selection::of(track, s.selected.iter().map(|&k| order[k]).collect());
    }

    /// Drop ids that no longer exist on their track and put the rest in track order.
    pub fn retain_existing(&mut self, order_of: impl Fn(Track) -> Vec<u64>) {
        let Some(track) = self.track() else { return };
        let ids: Vec<u64> = order_of(track).into_iter().filter(|x| self.ids().contains(x)).collect();
        if ids.len() != self.len() || ids != self.ids() {
            *self = Selection::of(track, ids);
        }
    }
}

/// Move the clips at `selected` (sorted indices) so they sit together, in order,
/// where a drop at insertion point `to` (0..=len, counted before the move) says.
pub fn move_block<T>(items: &mut Vec<T>, selected: &[usize], to: usize) {
    if selected.is_empty() {
        return;
    }
    let before = selected.iter().filter(|&&s| s < to).count();
    let mut taken = Vec::with_capacity(selected.len());
    for &s in selected.iter().rev() {
        if s < items.len() {
            taken.push(items.remove(s));
        }
    }
    taken.reverse();
    let at = (to - before).min(items.len());
    items.splice(at..at, taken);
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORDER: [u64; 5] = [10, 11, 12, 13, 14];

    fn click(s: &mut Selection, a: &mut Option<u64>, id: u64, toggle: bool, range: bool) {
        s.click(a, Track::Clip, id, &ORDER, toggle, range);
    }

    #[test]
    fn plain_ctrl_and_shift_clicks() {
        let (mut s, mut a) = (Selection::None, None);
        click(&mut s, &mut a, 11, false, false);
        assert_eq!(s, Selection::Clip(vec![11]));
        click(&mut s, &mut a, 13, false, true);
        assert_eq!(s, Selection::Clip(vec![11, 12, 13]));
        click(&mut s, &mut a, 12, true, false);
        assert_eq!(s, Selection::Clip(vec![11, 13]));
        click(&mut s, &mut a, 10, true, false);
        assert_eq!(s, Selection::Clip(vec![10, 11, 13]));
        click(&mut s, &mut a, 14, false, false);
        assert_eq!(s, Selection::Clip(vec![14]));
    }

    #[test]
    fn ctrl_click_last_item_off_clears() {
        let (mut s, mut a) = (Selection::None, None);
        click(&mut s, &mut a, 12, false, false);
        click(&mut s, &mut a, 12, true, false);
        assert_eq!(s, Selection::None);
    }

    #[test]
    fn other_track_starts_over() {
        let (mut s, mut a) = (Selection::Clip(vec![10, 11]), Some(11));
        s.click(&mut a, Track::Text, 7, &[5, 7, 9], false, true);
        assert_eq!(s, Selection::Text(vec![7]));
        s.click(&mut a, Track::Text, 9, &[5, 7, 9], true, false);
        assert_eq!(s, Selection::Text(vec![7, 9]));
        assert!(s.has_text(9) && !s.has_clip(9));
    }

    #[test]
    fn retain_drops_deleted_and_reorders() {
        let mut s = Selection::Clip(vec![13, 10, 99]);
        s.retain_existing(|_| ORDER.to_vec());
        assert_eq!(s, Selection::Clip(vec![10, 13]));
        let mut s = Selection::Music(vec![1]);
        s.retain_existing(|_| vec![]);
        assert_eq!(s, Selection::None);
    }

    #[test]
    fn move_block_keeps_order() {
        let mut v = vec!['a', 'b', 'c', 'd', 'e', 'f'];
        move_block(&mut v, &[1, 3], 6);
        assert_eq!(v, vec!['a', 'c', 'e', 'f', 'b', 'd']);
        let mut v = vec!['a', 'b', 'c', 'd', 'e', 'f'];
        move_block(&mut v, &[3, 4], 0);
        assert_eq!(v, vec!['d', 'e', 'a', 'b', 'c', 'f']);
        let mut v = vec!['a', 'b', 'c', 'd'];
        move_block(&mut v, &[2], 1);
        assert_eq!(v, vec!['a', 'c', 'b', 'd']);
        // Dropping inside the block leaves things as they were.
        let mut v = vec!['a', 'b', 'c', 'd'];
        move_block(&mut v, &[1, 2], 2);
        assert_eq!(v, vec!['a', 'b', 'c', 'd']);
    }
}
