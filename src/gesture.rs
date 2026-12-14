// SPDX-License-Identifier: GPL-2.0-only
use std::time::{Duration, Instant};

use evdev::KeyCode as Key;

const HOLD: Duration = Duration::from_millis(650);
const MAX_TAP: Duration = Duration::from_millis(450);
const MAX_MOVE: i32 = 120; // about 4 mm on this touchpad

#[derive(Clone, Copy, Default)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

impl Point {
    fn moved_from(self, start: Self) -> bool {
        let dx = i64::from(self.x) - i64::from(start.x);
        let dy = i64::from(self.y) - i64::from(start.y);
        let limit = i64::from(MAX_MOVE);
        dx.abs() >= limit || dy.abs() >= limit || dx * dx + dy * dy >= limit * limit
    }
}

#[derive(Clone)]
pub struct Slot {
    pub id: i32,
    pub point: Point,
    pub tool: i32,
}

#[derive(Clone)]
pub struct Frame {
    pub slots: Vec<Slot>,
    pub clicked: bool,
}

impl Frame {
    pub fn idle(&self) -> bool {
        !self.clicked && self.slots.iter().all(|slot| slot.id < 0)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Zone {
    Toggle,
    Brightness,
    Key(Key),
    Percent,
}

// Physical layout and margins documented by lordyoyi/zenbook-numberpad for UX3405CA.
// KEY_KPCOMMA maps to KP_Decimal in Fedora's standard XKB keypad, with or without NumLock.
const GRID: [[Zone; 5]; 4] = [
    [
        Zone::Key(Key::KEY_7),
        Zone::Key(Key::KEY_8),
        Zone::Key(Key::KEY_9),
        Zone::Key(Key::KEY_KPSLASH),
        Zone::Key(Key::KEY_BACKSPACE),
    ],
    [
        Zone::Key(Key::KEY_4),
        Zone::Key(Key::KEY_5),
        Zone::Key(Key::KEY_6),
        Zone::Key(Key::KEY_KPASTERISK),
        Zone::Key(Key::KEY_BACKSPACE),
    ],
    [
        Zone::Key(Key::KEY_1),
        Zone::Key(Key::KEY_2),
        Zone::Key(Key::KEY_3),
        Zone::Key(Key::KEY_KPMINUS),
        Zone::Percent,
    ],
    [
        Zone::Key(Key::KEY_0),
        Zone::Key(Key::KEY_KPCOMMA),
        Zone::Key(Key::KEY_KPENTER),
        Zone::Key(Key::KEY_KPPLUS),
        Zone::Key(Key::KEY_KPEQUAL),
    ],
];

pub fn keys_for(zone: &Zone) -> &[Key] {
    match zone {
        Zone::Key(key) => std::slice::from_ref(key),
        Zone::Percent => &[Key::KEY_LEFTSHIFT, Key::KEY_5],
        Zone::Toggle | Zone::Brightness => &[],
    }
}

pub fn key_zones() -> impl Iterator<Item = Zone> {
    GRID.into_iter().flatten()
}

pub struct Layout {
    pub min_x: i32,
    pub min_y: i32,
    pub width: i32,
    pub height: i32,
}

impl Layout {
    fn zone_at(&self, point: Point, enabled: bool) -> Option<Zone> {
        let x = point.x - self.min_x;
        let y = point.y - self.min_y;
        if !(0..=self.width).contains(&x) || !(0..=self.height).contains(&y) {
            return None;
        }
        if y < 250 && x >= self.width - 300 {
            return Some(Zone::Toggle);
        }
        if !enabled {
            return None;
        }
        if y < 250 && x < 300 {
            return Some(Zone::Brightness);
        }

        let (x, y) = (x - 200, y - 200);
        let (width, height) = (self.width - 400, self.height - 280);
        if (0..width).contains(&x) && (0..height).contains(&y) {
            let row = y as usize * GRID.len() / height as usize;
            let col = x as usize * GRID[row].len() / width as usize;
            return Some(GRID[row][col]);
        }
        None
    }
}

pub enum Decision {
    Ignore,
    Use(Zone),
    Pointer { start: Option<Frame> },
}

struct Candidate {
    zone: Zone,
    started: Instant,
    index: usize,
    origin: Frame,
}

enum Sequence {
    Idle,
    Pending(Candidate),
    Consumed,
    Pointer,
}

pub struct Gestures {
    layout: Layout,
    sequence: Sequence,
}

impl Gestures {
    pub fn new(layout: Layout) -> Self {
        Self {
            layout,
            sequence: Sequence::Idle,
        }
    }

    pub fn discard_current(&mut self) {
        self.sequence = Sequence::Consumed;
    }

    pub fn hold_remaining(&self, now: Instant) -> Option<Duration> {
        match &self.sequence {
            Sequence::Pending(candidate) if candidate.zone == Zone::Toggle => {
                Some(HOLD.saturating_sub(now - candidate.started))
            }
            _ => None,
        }
    }

    pub fn tick(&mut self, now: Instant) -> Decision {
        if self.hold_remaining(now) == Some(Duration::ZERO) {
            self.sequence = Sequence::Consumed;
            return Decision::Use(Zone::Toggle);
        }
        Decision::Ignore
    }

    pub fn update(&mut self, frame: &Frame, enabled: bool, now: Instant) -> Decision {
        let idle = frame.idle();
        let decision = match &self.sequence {
            Sequence::Idle if idle => Decision::Ignore,
            Sequence::Idle => return self.begin(frame, enabled, now),
            Sequence::Consumed => Decision::Ignore,
            Sequence::Pointer => Decision::Pointer { start: None },
            Sequence::Pending(candidate) => {
                let slot = &frame.slots[candidate.index];
                let start = &candidate.origin.slots[candidate.index];
                let moved = slot.point.moved_from(start.point);
                let elapsed = now - candidate.started;
                if idle {
                    match candidate.zone {
                        Zone::Toggle if !moved && elapsed >= HOLD => Decision::Use(Zone::Toggle),
                        Zone::Toggle => Decision::Ignore,
                        zone if !moved && elapsed <= MAX_TAP => Decision::Use(zone),
                        _ => Decision::Ignore,
                    }
                } else if frame.clicked
                    || slot.id != start.id
                    || slot.tool != 0
                    || moved
                    || frame.slots.iter().filter(|slot| slot.id >= 0).count() > 1
                {
                    let start = Some(candidate.origin.clone());
                    self.sequence = Sequence::Pointer;
                    Decision::Pointer { start }
                } else {
                    return self.tick(now);
                }
            }
        };
        if idle {
            self.sequence = Sequence::Idle;
        }
        decision
    }

    fn begin(&mut self, frame: &Frame, enabled: bool, now: Instant) -> Decision {
        let mut contacts = frame
            .slots
            .iter()
            .enumerate()
            .filter(|(_, slot)| slot.id >= 0);
        if !frame.clicked
            && let Some((index, slot)) = contacts.next()
            && slot.tool == 0
            && contacts.next().is_none()
            && let Some(zone) = self.layout.zone_at(slot.point, enabled)
        {
            self.sequence = Sequence::Pending(Candidate {
                zone,
                started: now,
                index,
                origin: frame.clone(),
            });
            return Decision::Ignore;
        }
        self.sequence = Sequence::Pointer;
        Decision::Pointer { start: None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pad() -> Gestures {
        Gestures::new(Layout {
            min_x: 0,
            min_y: 0,
            width: 3996,
            height: 2242,
        })
    }

    fn shorter_pad() -> Gestures {
        Gestures::new(Layout {
            min_x: 0,
            min_y: 0,
            width: 3987,
            height: 1972,
        })
    }

    fn finger(x: i32, y: i32) -> Frame {
        Frame {
            slots: vec![Slot {
                id: 1,
                point: Point { x, y },
                tool: 0,
            }],
            clicked: false,
        }
    }

    #[test]
    fn shorter_touchpad_maps_the_same_printed_grid() {
        let short = shorter_pad();
        let zone = |point| short.layout.zone_at(point, true);
        assert_eq!(zone(Point { x: 3915, y: 91 }), Some(Zone::Toggle));
        assert_eq!(zone(Point { x: 100, y: 100 }), Some(Zone::Brightness));
        assert_eq!(
            zone(Point { x: 3600, y: 700 }),
            Some(Zone::Key(Key::KEY_BACKSPACE))
        );
        assert_eq!(zone(Point { x: 3600, y: 1200 }), Some(Zone::Percent));
        assert_eq!(
            zone(Point { x: 3600, y: 1700 }),
            Some(Zone::Key(Key::KEY_KPEQUAL))
        );
        assert_eq!(zone(Point { x: 500, y: 1891 }), Some(Zone::Key(Key::KEY_0)));
        assert_eq!(zone(Point { x: 500, y: 1892 }), None);
    }

    #[test]
    fn long_press_toggles_once_and_short_press_does_not() {
        let now = Instant::now();
        let mut gestures = pad();
        let mut corner = finger(3900, 100);
        assert!(matches!(
            gestures.update(&corner, false, now),
            Decision::Ignore
        ));
        corner.slots[0].id = -1;
        assert!(matches!(
            gestures.update(&corner, false, now + MAX_TAP),
            Decision::Ignore
        ));
        let now = now + HOLD;
        corner.slots[0].id = 2;
        gestures.update(&corner, false, now);
        assert!(matches!(
            gestures.tick(now + HOLD),
            Decision::Use(Zone::Toggle)
        ));
        assert!(matches!(gestures.tick(now + HOLD * 2), Decision::Ignore));
        corner.slots[0].id = -1;
        assert!(matches!(
            gestures.update(&corner, true, now + HOLD * 2),
            Decision::Ignore
        ));
    }

    #[test]
    fn short_tap_maps_to_the_printed_key_and_only_when_on() {
        let now = Instant::now();
        let mut gestures = pad();
        let mut frame = finger(1200, 400);
        assert!(matches!(
            gestures.update(&frame, false, now),
            Decision::Pointer { .. }
        ));
        frame.slots[0].id = -1;
        gestures.update(&frame, false, now + MAX_TAP);
        let now = now + HOLD;
        frame.slots[0].id = 2;
        assert!(matches!(
            gestures.update(&frame, true, now),
            Decision::Ignore
        ));
        frame.slots[0].id = -1;
        assert!(matches!(
            gestures.update(&frame, true, now + MAX_TAP),
            Decision::Use(Zone::Key(Key::KEY_8))
        ));
    }

    #[test]
    fn slide_or_second_finger_becomes_a_pointer_gesture() {
        let now = Instant::now();
        for multi in [false, true] {
            let mut gestures = pad();
            let mut frame = finger(1200, 400);
            gestures.update(&frame, true, now);
            if multi {
                frame.slots.push(Slot {
                    id: 2,
                    point: Point { x: 1500, y: 400 },
                    tool: 0,
                });
            } else {
                frame.slots[0].point.x += MAX_MOVE;
            }
            assert!(matches!(
                gestures.update(&frame, true, now + MAX_TAP),
                Decision::Pointer { start: Some(_) }
            ));
            for slot in &mut frame.slots {
                slot.id = -1;
            }
            assert!(matches!(
                gestures.update(&frame, true, now + HOLD),
                Decision::Pointer { start: None }
            ));
        }
    }
}
