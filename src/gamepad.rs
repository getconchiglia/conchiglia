//! Reads game controllers on a background thread and turns them into simple
//! presses. The thread sleeps until something happens, so it costs nothing.

use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use gilrs::{Axis, Button, EventType, Gamepad, GilrsBuilder};

/// A press, named after the position on the controller, not the label.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pad {
    Up,
    Down,
    Left,
    Right,
    South,
    East,
    West,
    North,
    L1,
    R1,
    L2,
    R2,
    Select,
    Start,
}

/// Decides which symbols are shown in the hints.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Style {
    #[default]
    Xbox,
    PlayStation,
    Nintendo,
}

impl Style {
    fn detect(vendor: Option<u16>, name: &str) -> Self {
        let name = name.to_lowercase();
        let named = |words: &[&str]| words.iter().any(|w| name.contains(w));
        match vendor {
            Some(0x054C) => Self::PlayStation,
            Some(0x057E) => Self::Nintendo,
            Some(0x045E) => Self::Xbox,
            _ if named(&["dualsense", "dualshock", "playstation", "ps4", "ps5"]) => {
                Self::PlayStation
            }
            _ if named(&["nintendo", "switch", "joy-con"]) => Self::Nintendo,
            _ => Self::Xbox,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    Press(Pad, Style),
    Connected(String),
    Disconnected,
}

/// `wake` is called after every message.
pub fn listen(wake: impl Fn() + Send + 'static) -> Receiver<Message> {
    let (send, receiver) = channel();
    std::thread::spawn(move || {
        let mut gilrs = match GilrsBuilder::new().build() {
            Ok(gilrs) => gilrs,
            Err(error) => {
                log::warn!("controllers are unavailable: {error}");
                return;
            }
        };
        let style = |pad: &Gamepad| Style::detect(pad.vendor_id(), pad.name());
        for (_, pad) in gilrs.gamepads() {
            log::info!("controller: {} ({:?})", pad.name(), style(&pad));
        }
        let mut directions = Directions::default();
        let mut current = Style::default();
        loop {
            let timeout = directions.until_repeat(Instant::now());
            let event = gilrs.next_event_blocking(timeout);
            let now = Instant::now();
            let mut messages = Vec::new();
            if let Some(event) = event {
                let pad = gilrs.gamepad(event.id);
                current = style(&pad);
                let press = match event.event {
                    EventType::Connected => {
                        log::info!("controller connected: {} ({current:?})", pad.name());
                        messages.push(Message::Connected(pad.name().to_owned()));
                        None
                    }
                    EventType::Disconnected => {
                        directions = Directions::default();
                        messages.push(Message::Disconnected);
                        None
                    }
                    EventType::ButtonPressed(button, _) => match direction(button) {
                        Some(direction) => directions.button(direction, true, now),
                        None => other(button),
                    },
                    EventType::ButtonReleased(button, _) => {
                        direction(button).and_then(|d| directions.button(d, false, now))
                    }
                    EventType::AxisChanged(axis, value, _) => directions.stick(axis, value, now),
                    _ => None,
                };
                messages.extend(press.map(|p| Message::Press(p, current)));
            }
            let repeat = directions.repeat(now);
            messages.extend(repeat.map(|p| Message::Press(p, current)));
            for message in messages {
                if send.send(message).is_err() {
                    return;
                }
                wake();
            }
        }
    });
    receiver
}

fn direction(button: Button) -> Option<Pad> {
    Some(match button {
        Button::DPadUp => Pad::Up,
        Button::DPadDown => Pad::Down,
        Button::DPadLeft => Pad::Left,
        Button::DPadRight => Pad::Right,
        _ => return None,
    })
}

fn other(button: Button) -> Option<Pad> {
    Some(match button {
        Button::South => Pad::South,
        Button::East => Pad::East,
        Button::West => Pad::West,
        Button::North => Pad::North,
        Button::LeftTrigger => Pad::L1,
        Button::RightTrigger => Pad::R1,
        Button::LeftTrigger2 => Pad::L2,
        Button::RightTrigger2 => Pad::R2,
        Button::Select => Pad::Select,
        Button::Start => Pad::Start,
        _ => return None,
    })
}

/// Turns the d-pad and the left stick into presses that repeat while held,
/// faster after a moment.
#[derive(Default)]
struct Directions {
    stick: (f32, f32),
    from_stick: Option<Pad>,
    /// Direction, when it was first pressed, and when it repeats next.
    held: Option<(Pad, Instant, Instant)>,
}

impl Directions {
    const FIRST_REPEAT: Duration = Duration::from_millis(360);
    const REPEAT: Duration = Duration::from_millis(105);
    const FAST_REPEAT: Duration = Duration::from_millis(55);
    const FAST_AFTER: Duration = Duration::from_millis(1300);
    /// The gap between the two keeps a trembling stick from pressing twice.
    const ENTER: f32 = 0.6;
    const LEAVE: f32 = 0.4;

    fn button(&mut self, pad: Pad, down: bool, now: Instant) -> Option<Pad> {
        if down {
            self.held = Some((pad, now, now + Self::FIRST_REPEAT));
            return Some(pad);
        }
        if self.held.is_some_and(|(held, ..)| held == pad) {
            self.held = None;
        }
        None
    }

    fn stick(&mut self, axis: Axis, value: f32, now: Instant) -> Option<Pad> {
        match axis {
            Axis::LeftStickX => self.stick.0 = value,
            Axis::LeftStickY => self.stick.1 = value,
            _ => return None,
        }
        let (x, y) = self.stick;
        let along = match self.from_stick {
            Some(Pad::Left) => -x,
            Some(Pad::Right) => x,
            Some(Pad::Up) => y,
            Some(Pad::Down) => -y,
            _ => 0.0,
        };
        if along > Self::LEAVE {
            return None;
        }
        let next = if x.abs().max(y.abs()) < Self::ENTER {
            None
        } else if x.abs() > y.abs() {
            Some(if x > 0.0 { Pad::Right } else { Pad::Left })
        } else {
            Some(if y > 0.0 { Pad::Up } else { Pad::Down })
        };
        if let Some(previous) = self.from_stick.take() {
            self.button(previous, false, now);
        }
        self.from_stick = next;
        next.and_then(|pad| self.button(pad, true, now))
    }

    fn until_repeat(&self, now: Instant) -> Option<Duration> {
        // A zero timeout might be taken for "do not wait at all".
        let least = Duration::from_millis(1);
        self.held
            .map(|(.., next)| next.saturating_duration_since(now).max(least))
    }

    fn repeat(&mut self, now: Instant) -> Option<Pad> {
        let (pad, since, next) = self.held.as_mut()?;
        if now < *next {
            return None;
        }
        let fast = now.duration_since(*since) > Self::FAST_AFTER;
        *next = now
            + if fast {
                Self::FAST_REPEAT
            } else {
                Self::REPEAT
            };
        Some(*pad)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_direction_repeats_until_released() {
        let mut directions = Directions::default();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        assert_eq!(directions.button(Pad::Down, true, start), Some(Pad::Down));
        assert_eq!(directions.repeat(at(300)), None);
        assert_eq!(directions.repeat(at(361)), Some(Pad::Down));
        assert_eq!(directions.repeat(at(400)), None);
        assert_eq!(directions.repeat(at(470)), Some(Pad::Down));
        directions.button(Pad::Down, false, at(480));
        assert_eq!(directions.repeat(at(2000)), None);
        assert_eq!(directions.until_repeat(at(2000)), None);
    }

    #[test]
    fn stick_presses_once_and_ignores_jitter() {
        let mut directions = Directions::default();
        let now = Instant::now();
        let mut x = |value| directions.stick(Axis::LeftStickX, value, now);
        assert_eq!(x(0.3), None);
        assert_eq!(x(0.7), Some(Pad::Right));
        assert_eq!(x(0.5), None);
        assert_eq!(x(0.7), None);
        assert_eq!(x(0.0), None);
        assert_eq!(x(-0.9), Some(Pad::Left));
        assert_eq!(x(0.9), Some(Pad::Right));
        x(0.0);
        assert_eq!(directions.stick(Axis::LeftStickY, 1.0, now), Some(Pad::Up));
    }

    #[test]
    fn recognizes_controllers() {
        assert_eq!(Style::detect(Some(0x054C), ""), Style::PlayStation);
        assert_eq!(Style::detect(None, "Nintendo Switch Pro"), Style::Nintendo);
        assert_eq!(Style::detect(None, "Generic USB"), Style::Xbox);
    }
}
