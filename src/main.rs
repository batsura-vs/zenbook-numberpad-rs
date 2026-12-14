// SPDX-License-Identifier: GPL-2.0-only
mod gesture;
mod linux;

use std::io::{self, ErrorKind};
use std::process::ExitCode;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Instant;

use evdev::raw_stream::RawDevice;
use evdev::uinput::VirtualDevice;
use evdev::{AbsoluteAxisCode as Axis, EventSummary, KeyCode as Key, SynchronizationCode as Sync};
use gesture::{Decision, Frame, Gestures, Zone, keys_for};
use linux::{Backlight, Nodes, Pointer, key_event, keyboard, pad_state, poll_source};

const LEVELS: [u8; 2] = [3, 8];

struct Driver {
    source: RawDevice,
    led: Backlight,
    keyboard: VirtualDevice,
    pointer: Pointer,
    gestures: Gestures,
    frame: Frame,
    slot: usize,
    enabled: bool,
    brightness: usize,
}

impl Driver {
    fn open(nodes: &Nodes) -> io::Result<Self> {
        let source = nodes.source()?;
        let (axes, layout, frame, slot) = pad_state(&source)?;
        let mut led = Backlight::open(&nodes.hid)?;
        led.lock()?;
        led.set(0)?;
        let keyboard = keyboard(nodes.model)?;
        let pointer = Pointer::new(&source, &nodes.event, axes, &frame, nodes.model)?;
        let mut gestures = Gestures::new(layout);
        if !frame.idle() {
            gestures.discard_current();
        }
        Ok(Self {
            source,
            led,
            keyboard,
            pointer,
            gestures,
            frame,
            slot,
            enabled: false,
            brightness: 1,
        })
    }

    fn run(&mut self, stop: &AtomicBool) -> io::Result<()> {
        while !stop.load(Ordering::Relaxed) {
            let now = Instant::now();
            let timeout = [
                self.gestures.hold_remaining(now),
                self.led.fade_remaining(now),
            ]
            .into_iter()
            .flatten()
            .min();
            match poll_source(&self.source, timeout) {
                Ok(true) => self.read_events()?,
                Ok(false) => (),
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
            let decision = self.gestures.tick(Instant::now());
            self.act(decision)?;
            self.sync_grab()?;
            self.led.advance_fade(Instant::now())?;
        }
        Ok(())
    }

    fn read_events(&mut self) -> io::Result<()> {
        let events: Vec<_> = match self.source.fetch_events() {
            Ok(events) => events.collect(),
            Err(error)
                if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) =>
            {
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        for event in events {
            match event.destructure() {
                EventSummary::Synchronization(_, Sync::SYN_DROPPED, _) => {
                    return Err(io::Error::other(
                        "touchpad events lost; restart to resynchronize",
                    ));
                }
                EventSummary::Synchronization(_, Sync::SYN_REPORT, _) => {
                    let decision =
                        self.gestures
                            .update(&self.frame, self.source.is_grabbed(), Instant::now());
                    self.act(decision)?;
                }
                EventSummary::AbsoluteAxis(_, Axis::ABS_MT_SLOT, value) => {
                    if !(0..self.frame.slots.len() as i32).contains(&value) {
                        return Err(io::Error::other("invalid multitouch slot"));
                    }
                    self.slot = value as usize;
                }
                EventSummary::AbsoluteAxis(_, axis, value) => {
                    let slot = &mut self.frame.slots[self.slot];
                    match axis {
                        Axis::ABS_MT_TRACKING_ID => slot.id = value,
                        Axis::ABS_MT_POSITION_X => slot.point.x = value,
                        Axis::ABS_MT_POSITION_Y => slot.point.y = value,
                        Axis::ABS_MT_TOOL_TYPE => slot.tool = value,
                        _ => (),
                    }
                }
                EventSummary::Key(_, Key::BTN_LEFT, value) => self.frame.clicked = value != 0,
                _ => (),
            }
        }
        Ok(())
    }

    fn act(&mut self, decision: Decision) -> io::Result<()> {
        match decision {
            Decision::Use(Zone::Toggle) => {
                self.enabled = !self.enabled;
                if self.enabled {
                    self.led.fade_in(LEVELS[self.brightness])?;
                } else {
                    self.led.set(0)?;
                }
                println!("NumberPad {}", if self.enabled { "on" } else { "off" });
            }
            Decision::Use(Zone::Brightness) => {
                self.brightness = (self.brightness + 1) % LEVELS.len();
                self.led.set(LEVELS[self.brightness])?;
            }
            Decision::Use(zone) => {
                let chord = keys_for(&zone);
                let down: Vec<_> = chord.iter().map(|key| key_event(*key, true)).collect();
                let up: Vec<_> = chord
                    .iter()
                    .rev()
                    .map(|key| key_event(*key, false))
                    .collect();
                self.keyboard.emit(&down)?;
                self.keyboard.emit(&up)?;
            }
            Decision::Pointer { start } if self.source.is_grabbed() => {
                if let Some(start) = start {
                    self.pointer.send(&start)?;
                }
                self.pointer.send(&self.frame)?;
            }
            _ => (),
        }
        Ok(())
    }

    fn sync_grab(&mut self) -> io::Result<()> {
        if self.enabled == self.source.is_grabbed() || !self.frame.idle() {
            return Ok(());
        }
        // Never interrupt the physical contact currently delivered to the desktop.
        let keys = self.source.get_key_state()?;
        if keys.contains(Key::BTN_TOUCH) || keys.contains(Key::BTN_LEFT) {
            return Ok(());
        }
        if self.enabled {
            self.source.grab()
        } else {
            self.source.ungrab()
        }
    }
}

fn run() -> io::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let check = match (
        args.next().as_deref().and_then(|arg| arg.to_str()),
        args.next(),
    ) {
        (None, None) => false,
        (Some("--check"), None) => true,
        (Some("--help" | "-h"), None) => {
            println!(
                "zenbook-numberpad [--check]\nWithout options, run the ASUS NumberPad driver for Zenbook 14 UX3405CA and UX325JA.\n--check discovers devices and checks access without changing input or lighting."
            );
            return Ok(());
        }
        _ => {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "usage: zenbook-numberpad [--check]",
            ));
        }
    };
    let nodes = Nodes::find()?;
    println!(
        "Touchpad: {}. Backlight: {}.",
        nodes.event.display(),
        nodes.hid.display()
    );
    if check {
        return nodes.check();
    }
    let stop = Arc::new(AtomicBool::new(false));
    for signal in [libc::SIGINT, libc::SIGTERM] {
        signal_hook::flag::register(signal, Arc::clone(&stop))?;
    }
    Driver::open(&nodes)?.run(&stop)
}

fn main() -> ExitCode {
    if let Err(error) = run() {
        eprintln!("zenbook-numberpad: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
