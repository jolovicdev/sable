//! Controller input through gilrs, mapped to navigation actions.

use iced::futures::{SinkExt, Stream};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Xbox,
    PlayStation,
    Steam,
}

impl Family {
    pub fn from_name(name: &str) -> Self {
        const PS: &[&str] = &["dualsense", "dualshock", "playstation", "ps5", "ps4"];
        let n = name.to_ascii_lowercase();
        if PS.iter().any(|k| n.contains(k))
            || (n.contains("sony") && n.contains("wireless controller"))
        {
            Self::PlayStation
        } else if n.contains("steam") {
            Self::Steam
        } else {
            Self::Xbox
        }
    }

    /// Glyph for a face button on this controller.
    pub fn glyph(self, button: Pad) -> &'static str {
        match (self, button) {
            (Self::PlayStation, Pad::Confirm) => "✕",
            (Self::PlayStation, Pad::Back) => "○",
            (Self::PlayStation, Pad::Inspect) => "□",
            (Self::PlayStation, Pad::Search) => "△",
            (_, Pad::Confirm) => "A",
            (_, Pad::Back) => "B",
            (_, Pad::Inspect) => "X",
            (_, Pad::Search) => "Y",
            (_, Pad::PrevTab) => "LB",
            (_, Pad::NextTab) => "RB",
            (_, Pad::Guide) => "Menu",
            _ => "",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pad {
    Up,
    Down,
    Left,
    Right,
    Confirm,
    Back,
    Inspect,
    Search,
    PrevTab,
    NextTab,
    Guide,
    /// A controller connected; carries its family for glyphs.
    Connected(Family),
}

fn map(button: gilrs::Button) -> Option<Pad> {
    use gilrs::Button::*;
    Some(match button {
        DPadUp => Pad::Up,
        DPadDown => Pad::Down,
        DPadLeft => Pad::Left,
        DPadRight => Pad::Right,
        South => Pad::Confirm,
        East => Pad::Back,
        West => Pad::Inspect,
        North => Pad::Search,
        LeftTrigger => Pad::PrevTab,
        RightTrigger => Pad::NextTab,
        Mode | Start => Pad::Guide,
        _ => return None,
    })
}

/// Controller events. Polls gilrs on a dedicated thread; ends quietly when no input backend exists.
pub fn events() -> impl Stream<Item = Pad> {
    iced::stream::channel(64, async move |mut output| {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let spawned = std::thread::Builder::new()
            .name("gamepad".into())
            .spawn(move || {
                let Ok(mut gilrs) = gilrs::Gilrs::new() else {
                    return;
                };
                for (_, pad) in gilrs.gamepads() {
                    let _ = tx.send(Pad::Connected(Family::from_name(pad.name())));
                }
                // Left stick acts as a d-pad with a dead zone and edge triggering.
                let mut stick = (0i8, 0i8);
                while !tx.is_closed() {
                    while let Some(ev) =
                        gilrs.next_event_blocking(Some(std::time::Duration::from_millis(250)))
                    {
                        let pad = match ev.event {
                            gilrs::EventType::ButtonPressed(b, _) => map(b),
                            gilrs::EventType::Connected => Some(Pad::Connected(Family::from_name(
                                gilrs.gamepad(ev.id).name(),
                            ))),
                            gilrs::EventType::AxisChanged(axis, v, _) => {
                                let q = if v > 0.6 {
                                    1
                                } else if v < -0.6 {
                                    -1
                                } else {
                                    0
                                };
                                let (slot, pos, neg) = match axis {
                                    gilrs::Axis::LeftStickX => {
                                        (&mut stick.0, Pad::Right, Pad::Left)
                                    }
                                    gilrs::Axis::LeftStickY => (&mut stick.1, Pad::Up, Pad::Down),
                                    _ => continue,
                                };
                                if q == *slot {
                                    continue;
                                }
                                *slot = q;
                                match q {
                                    1 => Some(pos),
                                    -1 => Some(neg),
                                    _ => None,
                                }
                            }
                            _ => None,
                        };
                        if let Some(p) = pad
                            && tx.send(p).is_err()
                        {
                            return;
                        }
                    }
                }
            });
        if spawned.is_err() {
            return;
        }
        while let Some(pad) = rx.recv().await {
            if output.send(pad).await.is_err() {
                return;
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyphs_follow_the_controller_family() {
        assert_eq!(
            Family::from_name("Sony Interactive Entertainment DualSense Wireless Controller"),
            Family::PlayStation
        );
        assert_eq!(Family::from_name("Steam Deck"), Family::Steam);
        assert_eq!(Family::from_name("Xbox Wireless Controller"), Family::Xbox);
        assert_eq!(
            Family::from_name("Sony Interactive Entertainment Wireless Controller"),
            Family::PlayStation
        );
        assert_eq!(Family::PlayStation.glyph(Pad::Confirm), "✕");
        assert_eq!(Family::Steam.glyph(Pad::Inspect), "X");
    }
}
