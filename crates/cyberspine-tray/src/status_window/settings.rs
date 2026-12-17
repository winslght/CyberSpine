use std::io;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::update_window_settings;

const OPEN: &str = "OpenStatusWindow";

#[derive(Clone, Copy)]
pub struct WindowSettings {
    pub open: bool,
}

impl WindowSettings {
    fn read_from(read_value: impl FnOnce(&str) -> io::Result<Option<u32>>) -> io::Result<Self> {
        match read_value(OPEN)? {
            None | Some(1) => Ok(Self { open: true }),
            Some(0) => Ok(Self { open: false }),
            Some(_) => Err(io::ErrorKind::InvalidData.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::status_window::{StatusWindowReading, WindowOpening};

    #[test]
    fn reads_opening_with_a_retired_saved_window_choice() {
        // 2 selected the former frontend. A retired value of any type is ignored.
        for old_choice in [Ok(2), Err(io::ErrorKind::InvalidData)] {
            for (open, expected) in [
                (None, StatusWindowReading::WinUiReady),
                (Some(1), StatusWindowReading::WinUiReady),
                (Some(0), StatusWindowReading::OpeningDisabled),
            ] {
                let mut saved = HashMap::from([
                    ("StatusWindowChoice", old_choice),
                    ("UnrelatedSetting", Ok(42)),
                ]);
                saved.extend(open.map(|value| ("OpenStatusWindow", Ok(value))));
                let original = saved.clone();
                let settings = WindowSettings::read_from(|name| {
                    assert_eq!(name, "OpenStatusWindow");
                    saved
                        .get(name)
                        .copied()
                        .transpose()
                        .map_err(io::Error::from)
                });
                let opening = WindowOpening::from_settings(settings);
                assert_eq!(opening.reading(None), expected);
                assert_eq!(saved, original);
            }
        }
    }

    #[test]
    fn malformed_opening_setting_still_fails_closed() {
        assert!(WindowSettings::read_from(|_| Ok(Some(2))).is_err());
        assert!(WindowSettings::read_from(|_| Err(io::ErrorKind::InvalidData.into())).is_err());
    }
}
