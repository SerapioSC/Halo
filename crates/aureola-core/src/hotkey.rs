//! Global hotkeys written as text in the config, e.g. `"Alt+Shift+Space"` or `"Ctrl+Shift+H"`.

/// A parsed hotkey: modifiers plus a Windows virtual-key code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hotkey {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    /// Windows virtual-key code (`VK_SPACE` = 0x20, `'A'` = 0x41, `VK_F1` = 0x70…).
    pub vk: u32,
}

/// The hotkey that opens the HUD unless the config says otherwise.
pub const DEFAULT_HUD_HOTKEY: &str = "Alt+Shift+Space";

/// Parses `text`. `Ok(None)` means "no hotkey" (empty or `"off"`). Names are case-insensitive;
/// a key without Ctrl, Alt or Win is only allowed for F1–F24 (otherwise typing would trigger it).
pub fn parse(text: &str) -> Result<Option<Hotkey>, String> {
    let text = text.trim();
    if text.is_empty() || text.eq_ignore_ascii_case("off") {
        return Ok(None);
    }
    let mut hotkey = Hotkey { ctrl: false, alt: false, shift: false, win: false, vk: 0 };
    let parts: Vec<&str> = text.split('+').map(str::trim).collect();
    let (key, modifiers) = parts.split_last().ok_or_else(|| format!("{text:?} has no key"))?;
    for modifier in modifiers {
        let flag = match modifier.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => &mut hotkey.ctrl,
            "alt" => &mut hotkey.alt,
            "shift" => &mut hotkey.shift,
            "win" | "windows" | "super" => &mut hotkey.win,
            other => return Err(format!("unknown modifier {other:?} in {text:?} (use Ctrl, Alt, Shift or Win)")),
        };
        if *flag {
            return Err(format!("{modifier} appears twice in {text:?}"));
        }
        *flag = true;
    }
    hotkey.vk = key_code(key).ok_or_else(|| format!("unknown key {key:?} in {text:?}"))?;
    let function_key = (0x70..=0x87).contains(&hotkey.vk);
    if !(hotkey.ctrl || hotkey.alt || hotkey.win || function_key) {
        return Err(format!("{text:?} needs Ctrl, Alt or Win (only F1–F24 work alone)"));
    }
    Ok(Some(hotkey))
}

/// The canonical spelling of a hotkey, e.g. `"Ctrl+Shift+H"`.
pub fn format(hotkey: &Hotkey) -> String {
    let mut parts = Vec::new();
    for (on, name) in [(hotkey.ctrl, "Ctrl"), (hotkey.alt, "Alt"), (hotkey.shift, "Shift"), (hotkey.win, "Win")] {
        if on {
            parts.push(name.to_string());
        }
    }
    parts.push(key_name(hotkey.vk));
    parts.join("+")
}

fn key_code(name: &str) -> Option<u32> {
    let lower = name.to_ascii_lowercase();
    let code = match lower.as_str() {
        "space" => 0x20,
        "enter" | "return" => 0x0D,
        "tab" => 0x09,
        "insert" => 0x2D,
        "pause" => 0x13,
        "backspace" => 0x08,
        "esc" | "escape" => 0x1B,
        "delete" | "del" => 0x2E,
        "home" => 0x24,
        "end" => 0x23,
        "`" | "backquote" => 0xC0,
        _ => {
            let mut chars = lower.chars();
            match (chars.next(), chars.as_str()) {
                (Some(c @ 'a'..='z'), "") => c.to_ascii_uppercase() as u32,
                (Some(c @ '0'..='9'), "") => c as u32,
                (Some('f'), number) => match number.parse::<u32>() {
                    Ok(n @ 1..=24) => 0x6F + n,
                    _ => return None,
                },
                _ => return None,
            }
        }
    };
    Some(code)
}

fn key_name(vk: u32) -> String {
    match vk {
        0x20 => "Space".into(),
        0x0D => "Enter".into(),
        0x09 => "Tab".into(),
        0x2D => "Insert".into(),
        0x13 => "Pause".into(),
        0x08 => "Backspace".into(),
        0x1B => "Esc".into(),
        0x2E => "Delete".into(),
        0x24 => "Home".into(),
        0x23 => "End".into(),
        0xC0 => "`".into(),
        0x41..=0x5A | 0x30..=0x39 => char::from_u32(vk).map(String::from).unwrap_or_default(),
        0x70..=0x87 => format!("F{}", vk - 0x6F),
        other => format!("0x{other:02X}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_formats() {
        let h = parse(" alt + space ").unwrap().unwrap();
        assert_eq!((h.alt, h.ctrl, h.vk), (true, false, 0x20));
        assert_eq!(format(&h), "Alt+Space");
        assert_eq!(format(&parse("shift+ctrl+h").unwrap().unwrap()), "Ctrl+Shift+H");
        assert_eq!(parse("F9").unwrap().unwrap().vk, 0x78);
        assert_eq!(format(&parse("win+`").unwrap().unwrap()), "Win+`");
        assert_eq!(parse("Ctrl+7").unwrap().unwrap().vk, 0x37);
        assert_eq!(parse("").unwrap(), None);
        assert_eq!(parse("Off").unwrap(), None);
    }

    #[test]
    fn rejects_bad_hotkeys() {
        assert!(parse("Space").is_err(), "a plain key would fire while typing");
        assert!(parse("Shift+A").is_err());
        assert!(parse("Alt+Alt+X").is_err());
        assert!(parse("Hyper+X").is_err());
        assert!(parse("Ctrl+F25").is_err());
        assert!(parse("Ctrl+Banana").is_err());
        assert!(parse("Ctrl+").is_err());
    }
}
