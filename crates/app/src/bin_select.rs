//! Multi-selection in the Media pane: plain click, Ctrl/Cmd+click and Shift+click.

/// Which items in the Media pane are selected, by index into the bin.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BinSelection {
    /// Selected indices, kept sorted so drags keep the Media pane's order.
    pub selected: Vec<usize>,
    /// The item Shift+click ranges are measured from.
    pub anchor: Option<usize>,
}

impl BinSelection {
    pub fn contains(&self, i: usize) -> bool {
        self.selected.binary_search(&i).is_ok()
    }

    pub fn clear(&mut self) {
        self.selected.clear();
        self.anchor = None;
    }

    /// Select only this item.
    pub fn select_only(&mut self, i: usize) {
        self.selected = vec![i];
        self.anchor = Some(i);
    }

    /// Handle a click on item `i`. `toggle` is Ctrl (Cmd on Mac), `range` is Shift.
    pub fn click(&mut self, i: usize, toggle: bool, range: bool) {
        match (range, self.anchor) {
            (true, Some(a)) => {
                let (lo, hi) = if a <= i { (a, i) } else { (i, a) };
                if !toggle {
                    self.selected.clear();
                }
                self.selected.extend(lo..=hi);
                self.selected.sort_unstable();
                self.selected.dedup();
                // The anchor stays put so the range can be grown or shrunk.
            }
            _ if toggle => {
                match self.selected.binary_search(&i) {
                    Ok(pos) => {
                        self.selected.remove(pos);
                    }
                    Err(pos) => self.selected.insert(pos, i),
                }
                self.anchor = Some(i);
            }
            _ => self.select_only(i),
        }
    }

    /// Drop indices that no longer exist (the bin shrank or was rebuilt).
    pub fn retain_below(&mut self, len: usize) {
        self.selected.retain(|&i| i < len);
        if self.anchor.is_some_and(|a| a >= len) {
            self.anchor = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_click_selects_one() {
        let mut s = BinSelection::default();
        s.click(2, false, false);
        s.click(4, false, false);
        assert_eq!(s.selected, vec![4]);
    }

    #[test]
    fn ctrl_click_toggles() {
        let mut s = BinSelection::default();
        s.click(1, false, false);
        s.click(3, true, false);
        s.click(0, true, false);
        assert_eq!(s.selected, vec![0, 1, 3]);
        s.click(1, true, false);
        assert_eq!(s.selected, vec![0, 3]);
    }

    #[test]
    fn shift_click_selects_range_both_ways() {
        let mut s = BinSelection::default();
        s.click(2, false, false);
        s.click(5, false, true);
        assert_eq!(s.selected, vec![2, 3, 4, 5]);
        // Shrinking the range from the same anchor.
        s.click(0, false, true);
        assert_eq!(s.selected, vec![0, 1, 2]);
    }

    #[test]
    fn ctrl_shift_adds_range() {
        let mut s = BinSelection::default();
        s.click(0, false, false);
        s.click(4, true, false);
        s.click(6, true, true);
        assert_eq!(s.selected, vec![0, 4, 5, 6]);
    }

    #[test]
    fn shift_without_anchor_selects_one() {
        let mut s = BinSelection::default();
        s.click(3, false, true);
        assert_eq!(s.selected, vec![3]);
    }

    #[test]
    fn retain_drops_missing() {
        let mut s = BinSelection { selected: vec![0, 2, 5], anchor: Some(5) };
        s.retain_below(3);
        assert_eq!(s.selected, vec![0, 2]);
        assert_eq!(s.anchor, None);
    }
}
