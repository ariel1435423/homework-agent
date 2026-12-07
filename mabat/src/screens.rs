//! The monitors attached to this computer, in the order mpv numbers them.

#[derive(Clone, Debug, PartialEq)]
pub struct Screen {
    /// mpv's number for this screen (`--fs-screen`).
    pub index: u32,
    pub width: u32,
    pub height: u32,
    pub primary: bool,
}

impl Screen {
    pub fn label(&self) -> String {
        let main = if self.primary { " (main)" } else { "" };
        format!("Screen {} - {}x{}{main}", self.index + 1, self.width, self.height)
    }
}

/// The screen to use when the user has not chosen one: the first that is not the
/// main screen, so the video lands beside whatever they are working on.
pub fn second_screen() -> Option<u32> {
    second_of(&list())
}

pub fn second_of(screens: &[Screen]) -> Option<u32> {
    if screens.len() < 2 {
        return None;
    }
    screens.iter().find(|s| !s.primary).map(|s| s.index)
}

#[cfg(any(windows, target_os = "macos"))]
pub fn list() -> Vec<Screen> {
    match display_info::DisplayInfo::all() {
        Ok(displays) => displays
            .iter()
            .enumerate()
            .map(|(i, d)| Screen {
                index: i as u32,
                width: d.width,
                height: d.height,
                primary: d.is_primary,
            })
            .collect(),
        Err(e) => {
            log::warn!("could not list the screens: {e}");
            Vec::new()
        }
    }
}

/// On Linux, ask `xrandr`, which every X11 desktop has. Without it (or on a
/// desktop where it reports nothing) the list is empty and mpv picks the screen.
#[cfg(not(any(windows, target_os = "macos")))]
pub fn list() -> Vec<Screen> {
    let output = std::process::Command::new("xrandr")
        .arg("--listactivemonitors")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output();
    match output {
        Ok(out) if out.status.success() => parse_xrandr(&String::from_utf8_lossy(&out.stdout)),
        _ => Vec::new(),
    }
}

/// Lines look like ` 0: +*DP-1 2560/597x1440/336+0+0  DP-1`; `*` marks the main screen.
#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
fn parse_xrandr(text: &str) -> Vec<Screen> {
    let mut screens = Vec::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(number), Some(flags), Some(geometry)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let Some(index) = number.strip_suffix(':').and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        // "2560/597x1440/336+0+0" -> 2560 and 1440
        let Some((w, rest)) = geometry.split_once('x') else { continue };
        let width = w.split('/').next().and_then(|v| v.parse().ok());
        let height = rest.split(['/', '+', '-']).next().and_then(|v| v.parse().ok());
        if let (Some(width), Some(height)) = (width, height) {
            screens.push(Screen {
                index,
                width,
                height,
                primary: flags.contains('*'),
            });
        }
    }
    screens
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_xrandr_and_prefers_the_other_screen() {
        let text = "Monitors: 2\n 0: +*DP-1 2560/597x1440/336+0+0  DP-1\n 1: +HDMI-1 1920/527x1080/296+2560+0  HDMI-1\n";
        let screens = parse_xrandr(text);
        assert_eq!(screens.len(), 2);
        assert_eq!((screens[0].width, screens[0].height, screens[0].primary), (2560, 1440, true));
        assert_eq!(screens[1].label(), "Screen 2 - 1920x1080");
        assert_eq!(second_of(&screens), Some(1));
        assert_eq!(second_of(&screens[..1]), None);
    }
}
