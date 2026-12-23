//! What kind of computer a saved machine is. Cosmetic only: it picks the
//! color, badge and glyph in the launcher and never affects a connection.
//!
//! Guessed from the machine's name, then its address. The user can override
//! the guess; overrides live in `<config>/machine-platforms`, a sidecar, so
//! the `machines` file keeps its format and older versions are unaffected.

use anyhow::{Context, Result};
use eframe::egui::{vec2, Color32, CornerRadius, Painter, Pos2, Rect, Stroke, StrokeKind};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    MacMini,
    Mac,
    Linux,
    Windows,
    Other,
}

impl Platform {
    pub const ALL: [Platform; 5] = [
        Platform::MacMini,
        Platform::Mac,
        Platform::Linux,
        Platform::Windows,
        Platform::Other,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Platform::MacMini => "Mac mini",
            Platform::Mac => "Mac",
            Platform::Linux => "Linux",
            Platform::Windows => "Windows",
            Platform::Other => "Computer",
        }
    }

    /// Name in the sidecar file.
    fn key(self) -> &'static str {
        match self {
            Platform::MacMini => "mac-mini",
            Platform::Mac => "mac",
            Platform::Linux => "linux",
            Platform::Windows => "windows",
            Platform::Other => "other",
        }
    }

    /// Accent color, readable as text on a card of the given theme.
    pub fn color(self, dark: bool) -> Color32 {
        let (light_rgb, dark_rgb) = match self {
            Platform::MacMini => (0xC93A16, 0xFF8A65),
            Platform::Mac => (0x6D3FE0, 0xB094FF),
            Platform::Linux => (0x0B7A75, 0x3DD6C4),
            Platform::Windows => (0x0369A1, 0x5CB8FF),
            Platform::Other => (0x526079, 0xA3B0C8),
        };
        crate::theme::rgb(if dark { dark_rgb } else { light_rgb })
    }

    /// Guess from the name; if that says nothing, from the address.
    pub fn detect(name: &str, address: &str) -> Platform {
        guess(name)
            .or_else(|| guess(host_part(address)))
            .unwrap_or(Platform::Other)
    }

    /// Draw a small line-art glyph of this kind of computer inside `rect`.
    pub fn paint_glyph(self, p: &Painter, rect: Rect, color: Color32) {
        let u = rect.width().min(rect.height()) / 24.0; // designed on a 24x24 grid
        let at = |x: f32, y: f32| -> Pos2 { rect.center() + vec2(x - 12.0, y - 12.0) * u };
        let boxed = |x0, y0, x1, y1| Rect::from_min_max(at(x0, y0), at(x1, y1));
        let line = Stroke::new(1.7 * u, color);
        let radius = |r: f32| CornerRadius::same((r * u).round() as u8);
        let outline = |r: Rect, cr: f32| p.rect_stroke(r, radius(cr), line, StrokeKind::Middle);
        match self {
            Platform::MacMini => {
                // The small aluminium box from the front: two ports, a status light, a foot.
                outline(boxed(2.0, 7.5, 22.0, 16.0), 3.0);
                p.line_segment([at(6.5, 18.4), at(17.5, 18.4)], line);
                for x in [6.6, 9.8] {
                    p.line_segment([at(x, 10.6), at(x, 12.9)], line);
                }
                p.circle_filled(at(17.8, 11.75), 1.3 * u, color);
            }
            Platform::Mac => {
                outline(boxed(4.5, 5.0, 19.5, 15.5), 1.8);
                p.line_segment([at(1.8, 18.6), at(22.2, 18.6)], Stroke::new(2.2 * u, color));
            }
            Platform::Linux => {
                // Terminal prompt.
                outline(boxed(2.5, 4.0, 21.5, 20.0), 2.6);
                p.line(vec![at(6.6, 8.8), at(10.0, 12.0), at(6.6, 15.2)], line);
                p.line_segment([at(12.4, 15.4), at(17.0, 15.4)], line);
            }
            Platform::Windows => {
                for (x, y) in [(3.5, 3.5), (12.8, 3.5), (3.5, 12.8), (12.8, 12.8)] {
                    p.rect_filled(boxed(x, y, x + 7.7, y + 7.7), radius(1.0), color);
                }
            }
            Platform::Other => {
                outline(boxed(2.5, 4.0, 21.5, 16.0), 2.0);
                p.line_segment([at(12.0, 16.0), at(12.0, 20.0)], line);
                p.line_segment([at(7.5, 20.0), at(16.5, 20.0)], line);
            }
        }
    }
}

/// The part of an address that names the machine. For a relay address that is
/// the session: the relay server's own host name says nothing about it.
fn host_part(address: &str) -> &str {
    match address.strip_prefix("relay://") {
        Some(rest) => rest.rsplit_once('@').map_or(rest, |(session, _)| session),
        None => address,
    }
}

fn guess(text: &str) -> Option<Platform> {
    let text = text.to_lowercase();
    let words: Vec<&str> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    // `word`, or `word` followed by a number ("mini2", "win11").
    let word = |k: &str| {
        words.iter().any(|w| {
            w.strip_prefix(k)
                .is_some_and(|r| r.chars().all(|c| c.is_ascii_digit()))
        })
    };
    let any = |keys: &[&str]| keys.iter().any(|k| text.contains(k));

    let mac = word("mac")
        || words.iter().any(|w| w.ends_with("mac"))
        || any(&["macbook", "imac", "macos", "macstudio", "macpro", "osx"]);
    // Whole words, so "administrator" and "gemini" are not Mac minis.
    let mini = word("mini") || words.iter().any(|w| w.ends_with("mini") && *w != "gemini");
    let linux = any(&["linux", "ubuntu", "debian", "fedora", "raspberry"])
        || word("the18th")
        || word("the20th")
        || word("the21th");
    let windows = any(&["windows"]) || word("win");

    if any(&["macmini"]) || (mac && mini) {
        Some(Platform::MacMini)
    } else if windows {
        Some(Platform::Windows)
    } else if linux {
        Some(Platform::Linux)
    } else if mini {
        Some(Platform::MacMini)
    } else if mac {
        Some(Platform::Mac)
    } else {
        None
    }
}

// ------------------------------------------------------------ user overrides

/// Platforms the user picked by hand, by machine address.
pub type Overrides = BTreeMap<String, Platform>;

const FILE: &str = "machine-platforms";

/// Never fails: this is decoration, so a bad file only loses colors.
pub fn load_overrides(dir: &Path) -> Overrides {
    let text = match std::fs::read_to_string(dir.join(FILE)) {
        Ok(t) => t,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                log::warn!("reading {FILE}: {e}");
            }
            return Overrides::new();
        }
    };
    text.lines()
        .filter_map(|l| l.split_once('\t'))
        .filter_map(|(address, key)| {
            let p = Platform::ALL.into_iter().find(|p| p.key() == key.trim())?;
            Some((address.to_string(), p))
        })
        .collect()
}

pub fn save_overrides(dir: &Path, overrides: &Overrides) -> Result<()> {
    let mut text = String::from("# FreedomDesk machine icons: address<TAB>platform\n");
    for (address, p) in overrides {
        text += &format!("{address}\t{}\n", p.key());
    }
    crate::launcher::write_private(&dir.join(FILE), &text).context("saving machine platforms")
}

#[cfg(test)]
mod tests {
    use super::*;
    use Platform::*;

    #[test]
    fn detects_from_name() {
        for (name, want) in [
            ("Mac mini", MacMini),
            ("MAC MINI", MacMini),
            ("Petar's Mac-mini.local", MacMini),
            ("petars-m1-mac-mini", MacMini),
            ("macmini2", MacMini),
            ("mini", MacMini),
            ("M4mini", MacMini),
            ("MacBook Air", Mac),
            ("iMac", Mac),
            ("Mac", Mac),
            ("Mac Studio", Mac),
            ("petarsmac", Mac),
            ("the20th", Linux),
            ("The21th", Linux),
            ("the18th", Linux),
            ("Ubuntu box", Linux),
            ("ubuntu-mini", Linux),
            ("Windows PC", Windows),
            ("windowsmini", Windows),
            ("win11", Windows),
            ("WIN-7Q2", Windows),
            ("Mum's laptop", Other),
            ("", Other),
        ] {
            assert_eq!(Platform::detect(name, "100.1.2.3"), want, "{name}");
        }
    }

    #[test]
    fn no_false_friends() {
        for name in [
            "administrator",
            "gemini",
            "machine",
            "winston",
            "darwin-award",
            "minion",
        ] {
            assert_eq!(Platform::detect(name, "10.0.0.1:47800"), Other, "{name}");
        }
    }

    #[test]
    fn name_wins_over_address() {
        assert_eq!(
            Platform::detect("Office", "mac-mini.tail1234.ts.net:47801"),
            MacMini
        );
        assert_eq!(Platform::detect("Windows VM", "the20th"), Windows);
    }

    #[test]
    fn relay_server_name_is_ignored() {
        assert_eq!(
            Platform::detect("Mum", "relay://home@wss://the18th.example/v1"),
            Other
        );
        assert_eq!(
            Platform::detect("Home", "relay://mac-mini@wss://the18th.example/v1"),
            MacMini
        );
    }

    #[test]
    fn overrides_roundtrip_and_tolerate_junk() {
        let dir = std::env::temp_dir().join(format!("fd-platforms-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(load_overrides(&dir).is_empty());
        let all: Overrides = Platform::ALL
            .into_iter()
            .map(|p| (format!("{}.example:47800", p.key()), p))
            .collect();
        save_overrides(&dir, &all).unwrap();
        assert_eq!(load_overrides(&dir), all);
        std::fs::write(dir.join(FILE), "# c\nno tab\na\tamiga\nb\tlinux\n").unwrap();
        assert_eq!(
            load_overrides(&dir),
            Overrides::from([("b".to_string(), Linux)])
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
