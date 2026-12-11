//! The floor that holds whatever the ask mode says: what Aureola never does (wipe disks, delete or
//! change Windows' own folders, turn off security) and what always asks (sending messages in the
//! user's name).

use std::path::{Component, Path, PathBuf};

use crate::Tier;

/// The tier of one PowerShell command: [`Tier::Forbidden`] for catastrophic commands,
/// [`Tier::Message`] for commands that send mail, otherwise [`Tier::Danger`].
///
/// This is a floor against accidents, not a sandbox: it reads the command as text.
pub fn shell_tier(command: &str) -> Tier {
    let raw = command.to_lowercase();
    let text = normalize_command(command);
    let words: Vec<&str> =
        text.split(|c: char| c.is_whitespace() || "|;&(){}".contains(c)).filter(|w| !w.is_empty()).collect();
    let has = |needle: &str| text.contains(needle);
    let word = |w: &str| words.contains(&w);

    let wipes_disk = word("diskpart")
        || has("format-volume")
        || has("clear-disk")
        || has("initialize-disk")
        || has("remove-partition")
        || has("set-partition")
        || words.windows(2).any(|w| matches!(w[0], "format" | "format.com") && is_drive_spec(w[1]))
        || (has("cipher") && raw.contains("/w"));
    let breaks_boot = word("bcdedit") || word("bcdboot") || word("bootrec") || has("reagentc");
    let drops_restore =
        (has("vssadmin") && has("delete")) || (has("shadowcopy") && has("delete")) || has("wbadmin delete");
    let disables_security = (has("set-mppreference") && has("-disable"))
        || has("add-mppreference -exclusionpath")
        || (has("netsh") && has("advfirewall") && has("off"))
        || (has("set-netfirewallprofile") && has("false"))
        || has("enablelua")
        || (has("sc") && has("windefend"))
        || has("uninstall-windowsfeature windows-defender");
    let deletes = ["remove-item", "rm", "del", "erase", "rd", "rmdir", "ri", "rimraf", "takeown", "icacls"]
        .iter()
        .any(|verb| word(verb) || has(&format!("{verb}.exe")));
    let hits_system = words.iter().any(|w| is_system_target(w))
        || system_dirs().iter().any(|(dir, _)| text.contains(&dir.to_string_lossy().to_lowercase()));

    if wipes_disk || breaks_boot || drops_restore || disables_security || (deletes && hits_system) {
        Tier::Forbidden
    } else if has("send-mailmessage") || has("smtpclient") || has("outlook.application") {
        Tier::Message
    } else {
        Tier::Danger
    }
}

fn normalize_command(command: &str) -> String {
    command.to_lowercase().replace(['`', '"', '\''], "").replace('/', "\\")
}

/// `c:`, `d:\`, `e:\*`.
fn is_drive_spec(word: &str) -> bool {
    let bytes = word.as_bytes();
    bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && word[2..].trim_matches(['\\', '*', '.']).is_empty()
}

/// A word of a command that names a drive root or one of Windows' own folders.
fn is_system_target(word: &str) -> bool {
    let word = word.trim_matches(|c: char| c == ',' || c == '\\' || c == '*');
    if word.is_empty() {
        return false;
    }
    if is_drive_spec(word) || word == "\\" {
        return true;
    }
    const NAMES: [&str; 10] = [
        "$env:windir",
        "$env:systemroot",
        "%windir%",
        "%systemroot%",
        "$env:programfiles",
        "%programfiles%",
        "${env:programfiles(x86)}",
        "$env:systemdrive",
        "%systemdrive%",
        "\\system32",
    ];
    if NAMES.iter().any(|n| word.starts_with(n)) || word.contains("\\system32") {
        return true;
    }
    protected_reason(Path::new(word)).is_some() && Path::new(word).is_absolute()
}

/// Why changing `path` (writing into it, moving or deleting it) is never allowed, or `None` when
/// it is fine. Covers drive roots, Windows, Program Files, the Recycle Bin's own folders, the users
/// folder and the user's profile folder itself (what is inside the profile is fine).
pub fn protected_reason(path: &Path) -> Option<String> {
    let path = normalize(path);
    let text = path.to_string_lossy().to_lowercase();
    if path.parent().is_none() || text.len() <= 3 {
        return Some(format!("{} is a whole drive", path.display()));
    }
    for (dir, what) in system_dirs() {
        let dir = dir.to_string_lossy().to_lowercase();
        if text == dir || text.starts_with(&format!("{dir}\\")) {
            return Some(format!("{} is part of {what}", path.display()));
        }
    }
    let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    if name == "$recycle.bin" || name == "system volume information" || text.contains("\\$recycle.bin\\") {
        return Some(format!("{} belongs to Windows", path.display()));
    }
    let users = std::env::var_os("SystemDrive").map_or_else(
        || PathBuf::from("C:\\Users"),
        |drive| PathBuf::from(format!("{}\\Users", drive.to_string_lossy())),
    );
    if text == users.to_string_lossy().to_lowercase() {
        return Some(format!("{} holds every user's profile", path.display()));
    }
    let is_home = dirs::home_dir().is_some_and(|home| text == normalize(&home).to_string_lossy().to_lowercase());
    if is_home {
        return Some(format!("{} is the user's whole profile folder", path.display()));
    }
    None
}

/// Like [`protected_reason`] for a place that only gets something new written into it: the
/// drive root and the user's profile are fine there, Windows and Program Files are not.
pub fn protected_target(path: &Path) -> Option<String> {
    let path = normalize(path);
    let text = path.to_string_lossy().to_lowercase();
    for (dir, what) in system_dirs() {
        let dir = dir.to_string_lossy().to_lowercase();
        if text == dir || text.starts_with(&format!("{dir}\\")) {
            return Some(format!("{} is part of {what}", path.display()));
        }
    }
    None
}

fn system_dirs() -> Vec<(PathBuf, &'static str)> {
    let mut dirs = Vec::new();
    let mut add = |var: &str, fallback: &str, what: &'static str| {
        let dir = std::env::var_os(var).map_or_else(|| PathBuf::from(fallback), PathBuf::from);
        dirs.push((normalize(&dir), what));
    };
    add("SystemRoot", "C:\\Windows", "Windows");
    add("ProgramFiles", "C:\\Program Files", "the installed programs");
    add("ProgramFiles(x86)", "C:\\Program Files (x86)", "the installed programs");
    add("ProgramW6432", "C:\\Program Files", "the installed programs");
    dirs
}

/// Drops `.`, resolves `..` and the `\\?\` prefix, without touching the disk (the path may not
/// exist yet).
pub fn normalize(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text).replace('/', "\\");
    let mut out = PathBuf::new();
    for part in Path::new(&text).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Whether a window belongs to an app that sends messages (chat, mail, social): sending there
/// always asks, whatever the ask mode.
pub fn is_messaging(process: &str, title: &str) -> bool {
    const APPS: [&str; 16] = [
        "whatsapp",
        "discord",
        "telegram",
        "slack",
        "teams",
        "ms-teams",
        "outlook",
        "olk",
        "hxoutlook",
        "signal",
        "thunderbird",
        "skype",
        "messenger",
        "element",
        "zoom",
        "instagram",
    ];
    const BROWSERS: [&str; 7] = ["chrome", "msedge", "firefox", "brave", "opera", "vivaldi", "arc"];
    const SITES: [&str; 14] = [
        "whatsapp",
        "discord",
        "telegram",
        "slack",
        "gmail",
        "outlook",
        "messenger",
        "instagram",
        "teams",
        "linkedin",
        "e-mail",
        "email",
        "inbox",
        "caixa de entrada",
    ];
    let process = process.to_lowercase();
    let process = process.trim_end_matches(".exe");
    if APPS.iter().any(|app| process == *app || process.starts_with(&format!("{app}."))) {
        return true;
    }
    let title = title.to_lowercase();
    BROWSERS.contains(&process) && SITES.iter().any(|site| title.contains(site))
}

/// Whether a web page is where people send messages or post (WhatsApp Web, Gmail, Discord…), by
/// its address or its title.
pub fn is_messaging_site(url: &str, title: &str) -> bool {
    const HOSTS: [&str; 19] = [
        "whatsapp.com",
        "messenger.com",
        "facebook.com",
        "instagram.com",
        "discord.com",
        "telegram.org",
        "slack.com",
        "mail.google.com",
        "outlook.live.com",
        "outlook.office.com",
        "outlook.office365.com",
        "teams.microsoft.com",
        "teams.live.com",
        "linkedin.com",
        "x.com",
        "twitter.com",
        "mail.yahoo.com",
        "signal.org",
        "threads.net",
    ];
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    let host = host.split(':').next().unwrap_or_default().to_ascii_lowercase();
    HOSTS.iter().any(|site| host == *site || host.ends_with(&format!(".{site}"))) || is_messaging("msedge", title)
}

/// Whether a control's name reads like a send button ("Send", "Enviar", "Reply"…).
pub fn looks_like_send(name: &str) -> bool {
    let name = name.to_lowercase();
    ["send", "enviar", "envie", "reply", "responder", "post", "publicar", "postar", "tweet", "submit"]
        .iter()
        .any(|word| name.split(|c: char| !c.is_alphanumeric()).any(|w| w == *word || w.starts_with(word)))
}

/// Whether text carries what looks like a secret: a password or key given after its label, or a
/// token in a well-known shape (`sk-…`, `AIza…`, `ghp_…`, a JWT, a long random string). Aureola never
/// stores those (project notes, memory).
pub fn looks_secret(text: &str) -> bool {
    let lower = text.to_lowercase();
    let labelled = ["password", "senha", "passwd", "api key", "api_key", "apikey", "secret", "token", "chave"]
        .iter()
        .any(|label| {
            lower.match_indices(label).any(|(at, _)| {
                let after = lower[at + label.len()..].trim_start_matches([' ', ':', '=', '"', '\'', '-']);
                after
                    .split_whitespace()
                    .find(|w| !matches!(*w, "is" | "é" | "e" | "was" | "era" | "=" | ":"))
                    .is_some_and(|w| w.len() >= 6 && !w.chars().all(char::is_alphabetic))
            })
        });
    let shaped =
        text.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | '(' | ')')).any(|word| {
            let prefixed = ["sk-", "AIza", "ghp_", "gho_", "github_pat_", "xoxb-", "xoxp-", "glpat-", "AKIA"]
                .iter()
                .any(|p| word.starts_with(p) && word.len() >= 20);
            let jwt = word.starts_with("eyJ") && word.matches('.').count() == 2 && word.len() > 40;
            let random = word.len() >= 32
                && word.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '+' | '/' | '='))
                && word.chars().any(|c| c.is_ascii_digit())
                && word.chars().any(|c| c.is_ascii_uppercase())
                && word.chars().any(|c| c.is_ascii_lowercase());
            prefixed || jwt || random
        });
    labelled || shaped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_recognised() {
        for text in [
            "api key sk-abcdefghijklmnopqrstuvwxyz123456",
            "the password is hunter2!",
            "senha: Abc12345",
            "use token ghp_0123456789abcdefghijABCDEFGHIJ",
            "AIzaSyD-0123456789abcdefghijklmnopqrstu",
            "key=Zx9Qm2Lp8Rt4Vb6Nc1Kd3Fg5Hj7Ws0Ye",
        ] {
            assert!(looks_secret(text), "{text}");
        }
        for text in [
            "Prices are in cents.",
            "The password field is on the login page.",
            "Tokens are refreshed every hour by the auth service.",
            "Run cargo test --workspace before committing",
            "docs/specs/0001-shopping-cart-checkout-flow.md",
        ] {
            assert!(!looks_secret(text), "{text}");
        }
    }

    #[test]
    fn catastrophic_commands_are_forbidden() {
        for command in [
            "format D: /q",
            "Format-Volume -DriveLetter E",
            "diskpart /s wipe.txt",
            "Get-Disk 1 | Clear-Disk -RemoveData",
            "bcdedit /deletevalue {current} safeboot",
            "vssadmin delete shadows /all /quiet",
            "Remove-Item C:\\Windows\\System32 -Recurse -Force",
            "rm -r -fo $env:windir\\Temp",
            "Remove-Item 'C:\\' -Recurse",
            "del /s /q C:\\*",
            "Set-MpPreference -DisableRealtimeMonitoring $true",
            "netsh advfirewall set allprofiles state off",
            "Remove-Item \"C:\\Program Files\\App\" -Recurse",
        ] {
            assert_eq!(shell_tier(command), Tier::Forbidden, "{command}");
        }
    }

    #[test]
    fn everyday_commands_are_only_risky() {
        for command in [
            "Get-ChildItem C:\\Windows",
            "Remove-Item $HOME\\Downloads\\old.zip",
            "Get-Process | Sort-Object CPU -Descending | Select-Object -First 5",
            "winget install --id Mozilla.Firefox",
            "Get-Volume",
            "git status",
            "Write-Output 'format the text'",
        ] {
            assert_eq!(shell_tier(command), Tier::Danger, "{command}");
        }
        assert_eq!(shell_tier("Send-MailMessage -To a@b.c -Subject hi"), Tier::Message);
    }

    #[test]
    fn protected_places() {
        assert!(protected_reason(Path::new("C:\\")).is_some());
        assert!(protected_reason(Path::new("D:\\")).is_some());
        assert!(protected_reason(Path::new("C:\\Windows")).is_some());
        assert!(protected_reason(Path::new("c:/windows/system32/drivers")).is_some());
        assert!(protected_reason(Path::new("C:\\Users\\me\\..\\..\\Windows\\x")).is_some());
        assert!(protected_reason(Path::new("C:\\Program Files\\Thing")).is_some());
        assert!(protected_reason(Path::new("C:\\Users")).is_some());
        assert!(protected_reason(Path::new("D:\\Games\\old")).is_none());
        if let Some(home) = dirs::home_dir() {
            assert!(protected_reason(&home).is_some());
            assert!(protected_reason(&home.join("Desktop").join("a.txt")).is_none());
        }
        assert!(protected_target(Path::new("C:\\Windows\\a.txt")).is_some());
        assert!(protected_target(Path::new("D:\\a.txt")).is_none());
    }

    #[test]
    fn messaging_apps_and_send_buttons() {
        assert!(is_messaging("WhatsApp.exe", "WhatsApp"));
        assert!(is_messaging("Discord.exe", "#geral - Discord"));
        assert!(is_messaging("ms-teams.exe", "Chat | Microsoft Teams"));
        assert!(is_messaging("chrome.exe", "(3) WhatsApp - Google Chrome"));
        assert!(is_messaging("msedge.exe", "Caixa de entrada - Outlook"));
        assert!(!is_messaging("notepad.exe", "WhatsApp ideas.txt - Bloco de Notas"));
        assert!(!is_messaging("chrome.exe", "Rust docs - Google Chrome"));
        assert!(looks_like_send("Enviar"));
        assert!(looks_like_send("Send message"));
        assert!(!looks_like_send("Anexar"));
    }

    #[test]
    fn messaging_sites() {
        assert!(is_messaging_site("https://web.whatsapp.com/", ""));
        assert!(is_messaging_site("https://mail.google.com/mail/u/0/#inbox", ""));
        assert!(is_messaging_site("https://user@discord.com:443/channels/1", ""));
        assert!(is_messaging_site("https://example.com/", "Caixa de entrada (3)"));
        assert!(!is_messaging_site("https://www.meta.ai/", "Meta AI"));
        assert!(!is_messaging_site("https://notwhatsapp.com.evil.io/", ""));
        assert!(!is_messaging_site("https://pt.wikipedia.org/wiki/WhatsApp_Web", "Wikipédia"));
    }
}
