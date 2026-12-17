//! Planned events to Linux input operations, and the background-mode rule.
//!
//! Background mode never touches the pointer or the keyboard: on Linux it
//! acts only through AT-SPI on the bound target's elements (`press #N`,
//! `type #N`, `focus #N`), so coordinate input is refused there. Drive mode
//! posts system input through XTest (X11) or the RemoteDesktop portal
//! (Wayland); both use the operations below.

use freeflow_client_core::backend::Input;
use freeflow_client_core::lines::Button;
use freeflow_client_core::plan::{Held, PlannedEvent};
use freeflow_client_core::privacy::TargetBinding;
use freeflow_client_core::protocol::Mode;

use crate::keysyms;

#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    /// Absolute pointer position in global points (X11 root pixels).
    Motion {
        x: f64,
        y: f64,
    },
    Button {
        button: Button,
        press: bool,
    },
    /// X button 4 to 7, `count` clicks.
    Scroll {
        x_button: u8,
        count: u32,
    },
    Key {
        keysym: u32,
        press: bool,
    },
    Sleep {
        ms: u64,
    },
}

pub fn ops(events: &[PlannedEvent]) -> Result<Vec<Op>, String> {
    let mut out = Vec::new();
    for e in events {
        match e {
            PlannedEvent::MouseMove { x, y } => out.push(Op::Motion { x: *x, y: *y }),
            PlannedEvent::MouseDown { button } => out.push(Op::Button {
                button: *button,
                press: true,
            }),
            PlannedEvent::MouseUp { button } => out.push(Op::Button {
                button: *button,
                press: false,
            }),
            PlannedEvent::Scroll { dx, dy } => {
                for (b, n) in keysyms::scroll_buttons(*dx, *dy) {
                    out.push(Op::Scroll { x_button: b, count: n });
                }
            }
            PlannedEvent::KeyDown { key } => out.push(Op::Key {
                keysym: keysyms::keysym(key)?,
                press: true,
            }),
            PlannedEvent::KeyUp { key } => out.push(Op::Key {
                keysym: keysyms::keysym(key)?,
                press: false,
            }),
            PlannedEvent::Unicode { text } => {
                for c in text.chars() {
                    let keysym = keysyms::char_keysym(c).ok_or("bad_command: control character in text")?;
                    out.push(Op::Key { keysym, press: true });
                    out.push(Op::Key { keysym, press: false });
                }
            }
            PlannedEvent::Sleep { ms } => out.push(Op::Sleep { ms: *ms }),
        }
    }
    Ok(out)
}

/// Post `events` with `send`, and keep `held` up to what went out. They are all
/// understood before the first goes out. On a failure the session lets go.
pub fn post(
    events: &[PlannedEvent],
    held: &mut Held,
    send: &mut dyn FnMut(Op) -> Result<(), String>,
) -> Result<(), String> {
    let each = events.iter().map(|e| ops(std::slice::from_ref(e)));
    for (event, ops) in events.iter().zip(each.collect::<Result<Vec<_>, _>>()?) {
        for op in ops {
            send(op)?;
        }
        held.apply(event);
    }
    Ok(())
}

/// Let go of what is held with `events` (`Held::release_events`, or
/// `let_go_events` for a stop). Every one is tried.
pub fn release(
    events: Vec<PlannedEvent>,
    held: &mut Held,
    send: &mut dyn FnMut(Op) -> Result<(), String>,
) -> Result<Vec<String>, String> {
    let names = held.names();
    held.clear();
    let mut failed = None;
    for op in ops(&events)? {
        if let Err(e) = send(op) {
            failed = Some(e);
        }
    }
    failed.map_or(Ok(names), Err)
}

/// The keysyms of the keys the agent holds.
pub fn held_keysyms(held: &Held) -> Vec<u32> {
    held.keys().iter().filter_map(|k| keysyms::keysym(k).ok()).collect()
}

pub const BACKGROUND_REFUSAL: &str = "bad_command: background mode on Linux acts on elements only (press #N, type #N, focus #N); pointer and keys need drive mode";

/// Background and dry-run input: posts nothing. Drive mode gets a real backend.
pub struct ElementsOnly;

impl Input for ElementsOnly {
    fn name(&self) -> &'static str {
        "at-spi"
    }
    fn post(
        &mut self,
        _events: &[PlannedEvent],
        mode: Mode,
        _target: Option<TargetBinding>,
    ) -> Result<&'static str, String> {
        match mode {
            Mode::Background => Err(BACKGROUND_REFUSAL.into()),
            Mode::Drive => Err("bad_command: drive mode was not set up for this session".into()),
            Mode::DryRun | Mode::Guide => Err("bad_command: this mode posts nothing".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_to_ops() {
        let ev = vec![
            PlannedEvent::MouseMove { x: 10.5, y: 20.5 },
            PlannedEvent::MouseDown { button: Button::Left },
            PlannedEvent::MouseUp { button: Button::Left },
            PlannedEvent::Scroll { dx: 0, dy: 2 },
            PlannedEvent::KeyDown { key: "ctrl".into() },
            PlannedEvent::KeyUp { key: "ctrl".into() },
            PlannedEvent::Unicode { text: "é\n".into() },
            PlannedEvent::Sleep { ms: 5 },
        ];
        let o = ops(&ev).unwrap();
        assert_eq!(o[0], Op::Motion { x: 10.5, y: 20.5 });
        assert_eq!(o[3], Op::Scroll { x_button: 5, count: 2 });
        assert_eq!(
            o[4],
            Op::Key {
                keysym: 0xffe3,
                press: true
            }
        );
        assert_eq!(
            &o[6..10],
            &[
                Op::Key {
                    keysym: 0xe9,
                    press: true
                },
                Op::Key {
                    keysym: 0xe9,
                    press: false
                },
                Op::Key {
                    keysym: 0xff0d,
                    press: true
                },
                Op::Key {
                    keysym: 0xff0d,
                    press: false
                },
            ]
        );
        assert!(ops(&[PlannedEvent::KeyDown { key: "hyper".into() }]).is_err());
        assert!(ops(&[PlannedEvent::Unicode { text: "\u{7}".into() }]).is_err());
    }

    #[test]
    fn what_is_held_is_let_go_of() {
        let mut held = Held::default();
        let mut out = Vec::new();
        let down = [
            PlannedEvent::KeyDown { key: "shift".into() },
            PlannedEvent::MouseMove { x: 3.0, y: 4.0 },
            PlannedEvent::MouseDown { button: Button::Left },
            PlannedEvent::MouseMove { x: 9.0, y: 9.0 },
        ];
        post(&down, &mut held, &mut |op| {
            out.push(op);
            Ok(())
        })
        .unwrap();
        assert_eq!(held_keysyms(&held), [0xffe1], "not the user's Shift");
        out.clear();
        let names = release(held.let_go_events(), &mut held, &mut |op| {
            out.push(op);
            Ok(())
        });
        assert_eq!(names.unwrap(), ["shift", "mouse_left"]);
        assert_eq!(
            out,
            [
                Op::Motion { x: 3.0, y: 4.0 },
                Op::Button {
                    button: Button::Left,
                    press: false
                },
                Op::Key {
                    keysym: 0xffe1,
                    press: false
                },
            ]
        );
        assert!(held.is_empty());
    }

    #[test]
    fn background_never_posts_coordinates() {
        let mut i = ElementsOnly;
        let r = i.post(&[PlannedEvent::MouseMove { x: 1.0, y: 1.0 }], Mode::Background, None);
        assert_eq!(r, Err(BACKGROUND_REFUSAL.into()));
        assert!(i.post(&[], Mode::Guide, None).is_err());
    }
}
