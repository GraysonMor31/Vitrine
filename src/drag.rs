//! Dragging something to a new place among its neighbours. No Windows calls.

use crate::layout::Bounds;

/// How far a pressed button may wander and still click, at 96 DPI.
pub const SLACK: f32 = 5.0;

/// A button held down on something, which becomes a drag once the pointer
/// strays. Until then, releasing it is an ordinary click.
pub struct Drag<T> {
    pub item: T,
    from: (f32, f32),
    pub moving: bool,
}

impl<T> Drag<T> {
    pub fn new(item: T, x: f32, y: f32) -> Self {
        Self { item, from: (x, y), moving: false }
    }

    /// Whether this is a drag by now: the pointer has been `slack` away from
    /// where it was pressed, now or earlier.
    pub fn follow(&mut self, x: f32, y: f32, slack: f32) -> bool {
        self.moving |= (x - self.from.0).abs() > slack || (y - self.from.1).abs() > slack;
        self.moving
    }
}

/// Which of `slots` has its middle closest to the point.
pub fn nearest(slots: &[Bounds], x: f32, y: f32) -> Option<usize> {
    let away = |b: &Bounds| (b.x + b.w / 2.0 - x).powi(2) + (b.y + b.h / 2.0 - y).powi(2);
    (0..slots.len()).min_by(|&a, &b| away(&slots[a]).total_cmp(&away(&slots[b])))
}

/// Moves the item at `from` to `to`, those between making room.
pub fn shift<T>(list: &mut [T], from: usize, to: usize) {
    if from >= list.len() || to >= list.len() {
        return;
    }
    if from < to {
        list[from..=to].rotate_left(1);
    } else {
        list[to..=from].rotate_right(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_press_becomes_a_drag_only_after_straying() {
        let mut drag = Drag::new((), 10.0, 10.0);
        assert!(!drag.follow(14.0, 8.0, 5.0));
        assert!(drag.follow(16.0, 10.0, 5.0));
        // Coming back does not turn it into a click again.
        assert!(drag.follow(10.0, 10.0, 5.0));
    }

    #[test]
    fn items_shift_either_way() {
        let mut list = [1, 2, 3, 4];
        shift(&mut list, 0, 2);
        assert_eq!(list, [2, 3, 1, 4]);
        shift(&mut list, 3, 0);
        assert_eq!(list, [4, 2, 3, 1]);
        shift(&mut list, 1, 9);
        assert_eq!(list, [4, 2, 3, 1]);
    }

    #[test]
    fn the_nearest_slot_is_by_its_middle() {
        let slot = |x, y| Bounds { x, y, w: 10.0, h: 10.0 };
        let slots = [slot(0.0, 0.0), slot(10.0, 0.0), slot(0.0, 10.0)];
        assert_eq!(nearest(&slots, 16.0, -40.0), Some(1));
        assert_eq!(nearest(&slots, 2.0, 18.0), Some(2));
        assert_eq!(nearest(&[], 0.0, 0.0), None);
    }
}
