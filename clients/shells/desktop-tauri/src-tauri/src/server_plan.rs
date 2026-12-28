//! What a Midgard server needs of this computer's settings: the "Prepare" step's own look,
//! after the hardware has passed (docs/plans/2026-12-23-desktop-server-design.md, sections
//! 3, 4 and 9). `[RC-33]` `[RF-CL-5]`
//!
//! Like server_check.rs it only looks: how much memory WSL may use, which is one setting
//! for all the user's Linux distributions, and whether the disk is encrypted. It starts
//! no program, needs no administrator and writes nothing. What it cannot read is said to
//! be not known.

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::server_check::{Line, State};

/// What Midgard's Linux is given, and what to set where WSL gives less.
const MEMORY_GB: u64 = 8;
/// The least WSL may be limited to. `mg-install` refuses under 7.5 GB inside Linux
/// (deploy/installer/hostcheck.py), and Linux keeps some of its limit for itself. Half of
/// a 16 GB computer, WSL's own default, is a little under 8 and is enough.
const LEAST_MEMORY_MB: u64 = 7_750;

const MB: u64 = 1024 * 1024;

/// `.wslconfig`, WSL's settings for all of a user's distributions.
#[derive(Debug, Clone, PartialEq, Eq)]
enum WslConfig {
    Absent,
    Text(String),
    /// It is there, and could not be read as text.
    Unreadable,
}

/// Windows' word on a disk's encryption.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Encryption {
    On,
    /// Being encrypted now.
    Encrypting,
    Off,
    /// Encrypted, with its key left in the open until protection is resumed.
    Suspended,
    /// Encrypted, and never yet protected: Windows waits for the user to finish.
    Waiting,
    /// Windows cannot encrypt this disk.
    Impossible,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Facts {
    /// The memory Windows can use, of which WSL takes half unless told otherwise.
    memory_mb: Option<u64>,
    config: WslConfig,
    config_path: PathBuf,
    encryption: Encryption,
    /// The disk that holds the app's data, as `C:`.
    drive: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerPlan {
    /// Where the server will be kept.
    pub drive: Option<String>,
    pub lines: Vec<Line>,
}

/// The limit `.wslconfig` sets.
#[derive(Debug, PartialEq, Eq)]
enum Limit {
    /// None: WSL's default holds.
    Unset,
    Mb(u64),
    /// Something WSL may not take either.
    Unclear,
}

/// `memory` under `[wsl2]`: `8GB`, `8192MB`, or a number of bytes.
fn memory_limit(text: &str) -> Limit {
    let mut in_wsl2 = false;
    let mut limit = Limit::Unset;
    for line in text.trim_start_matches('\u{feff}').lines() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            in_wsl2 = name.trim().eq_ignore_ascii_case("wsl2");
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if in_wsl2 && key.trim().eq_ignore_ascii_case("memory") {
            // Two that differ: which one WSL takes is not ours to guess.
            let this = size_mb(value.trim()).map_or(Limit::Unclear, Limit::Mb);
            limit = match limit {
                Limit::Unset => this,
                same if same == this => same,
                _ => Limit::Unclear,
            };
        }
    }
    limit
}

fn size_mb(value: &str) -> Option<u64> {
    let digits = value.len() - value.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let (number, unit) = value.split_at(digits);
    let number: u64 = number.parse().ok()?;
    let bytes = match unit.trim().to_ascii_uppercase().as_str() {
        "" | "B" => number,
        "KB" | "K" => number.checked_mul(1024)?,
        "MB" | "M" => number.checked_mul(MB)?,
        "GB" | "G" => number.checked_mul(1024 * MB)?,
        _ => return None,
    };
    (bytes > 0).then_some(bytes / MB)
}

/// One decimal, rounded down: a limit that is too small never reads as enough.
fn gb(mb: u64) -> String {
    let tenths = mb * 10 / 1024;
    match tenths % 10 {
        0 => format!("{} GB", tenths / 10),
        t => format!("{}.{t} GB", tenths / 10),
    }
}

fn memory_line(f: &Facts) -> Line {
    let limit = match &f.config {
        WslConfig::Absent => Limit::Unset,
        WslConfig::Text(t) => memory_limit(t),
        WslConfig::Unreadable => Limit::Unclear,
    };
    let (have, whose) = match limit {
        Limit::Mb(mb) => (Some(mb), "set by you"),
        Limit::Unset => (f.memory_mb.map(|mb| mb / 2), "WSL's default"),
        Limit::Unclear => (None, ""),
    };
    let path = f.config_path.display();
    let change = format!(
        "In {path}, under [wsl2], set memory={MEMORY_GB}GB. It applies to all your Linux \
         distributions, once WSL restarts; restarting WSL stops any that are running."
    );
    let (state, found, detail) = match have {
        Some(mb) if mb >= LEAST_MEMORY_MB => (
            State::Ok,
            format!("Up to {}, {whose}", gb(mb)),
            "Shared by all your Linux distributions. Midgard needs about 8 GB of it.".to_string(),
        ),
        Some(mb) => (
            State::Fix,
            format!("Up to {}, {whose}", gb(mb)),
            format!("Midgard needs {MEMORY_GB} GB. {change}"),
        ),
        None if limit == Limit::Unclear => (
            State::Unknown,
            "The setting could not be read".to_string(),
            format!("Midgard needs {MEMORY_GB} GB. {change}"),
        ),
        None => (
            State::Unknown,
            "Windows did not say".to_string(),
            format!("Midgard needs {MEMORY_GB} GB."),
        ),
    };
    Line {
        id: "wsl-memory",
        title: "Memory for Linux",
        state,
        found,
        detail,
    }
}

fn encryption_line(f: &Facts) -> Line {
    const WHY: &str = "Without it, whoever takes the disk can read what the server keeps there.";
    const HOW: &str = "In Windows Settings, look for Device encryption or BitLocker.";
    let (state, found, detail) = match f.encryption {
        Encryption::On => (
            State::Ok,
            "On",
            "The server's data is unreadable if the disk is taken.".to_string(),
        ),
        Encryption::Encrypting => (
            State::Ok,
            "Being turned on",
            "Windows is encrypting the disk now.".to_string(),
        ),
        Encryption::Off => (State::Advise, "Off", format!("{WHY} {HOW}")),
        Encryption::Suspended => (
            State::Advise,
            "Paused",
            format!("Resume it once Windows has finished updating. {WHY} {HOW}"),
        ),
        Encryption::Waiting => (
            State::Advise,
            "Not finished",
            format!("Windows is waiting for you to turn protection on. {WHY} {HOW}"),
        ),
        Encryption::Impossible => (
            State::Advise,
            "Not possible",
            format!("Windows cannot encrypt this disk. {WHY}"),
        ),
        Encryption::Unknown => (
            State::Unknown,
            "Windows did not say",
            format!("Check that it is on. {WHY} {HOW}"),
        ),
    };
    Line {
        id: "encryption",
        title: "Disk encryption",
        state,
        found: match &f.drive {
            Some(d) if f.encryption != Encryption::Unknown => format!("{found} for drive {d}"),
            _ => found.to_string(),
        },
        detail,
    }
}

fn judge(f: &Facts) -> ServerPlan {
    ServerPlan {
        drive: f.drive.clone(),
        lines: vec![memory_line(f), encryption_line(f)],
    }
}

/// Look at this computer's settings. `data` is the app's own folder.
pub fn look(data: &Path) -> ServerPlan {
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from);
    judge(&facts(data, home.as_deref()))
}

fn facts(data: &Path, home: Option<&Path>) -> Facts {
    let config_path = home.unwrap_or(Path::new("")).join(".wslconfig");
    let config = match (home, std::fs::read(&config_path)) {
        (None, _) => WslConfig::Unreadable,
        (_, Ok(bytes)) => String::from_utf8(bytes).map_or(WslConfig::Unreadable, WslConfig::Text),
        (_, Err(e)) if e.kind() == std::io::ErrorKind::NotFound => WslConfig::Absent,
        _ => WslConfig::Unreadable,
    };
    let drive = drive(data);
    Facts {
        memory_mb: match crate::memory_mb() {
            0 => None,
            mb => Some(u64::from(mb)),
        },
        config,
        config_path,
        encryption: drive.as_deref().map_or(Encryption::Unknown, encryption),
        drive,
    }
}

/// The `C:` of a path; none for a network folder.
fn drive(path: &Path) -> Option<String> {
    use std::path::{Component, Prefix};
    match path.components().next()? {
        Component::Prefix(p) => match p.kind() {
            Prefix::Disk(d) | Prefix::VerbatimDisk(d) => Some(format!("{}:", char::from(d))),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(not(windows))]
fn encryption(_drive: &str) -> Encryption {
    Encryption::Unknown
}

/// The state Explorer shows on the disk's icon. Asking BitLocker itself needs an
/// administrator; this does not.
#[cfg(windows)]
fn encryption(drive: &str) -> Encryption {
    use windows::core::{w, HSTRING};
    use windows::Win32::Foundation::PROPERTYKEY;
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
    use windows::Win32::UI::Shell::PropertiesSystem::PSGetPropertyKeyFromName;
    use windows::Win32::UI::Shell::{IShellItem2, SHCreateItemFromParsingName};

    let root = HSTRING::from(format!("{drive}\\"));
    // On a thread of its own: COM is set up per thread, and the caller's is not ours.
    let asked = std::thread::spawn(move || {
        // SAFETY: COM is initialised on this thread before it is used, and only then
        // uninitialised, after the one object made here is dropped.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            let mut property = PROPERTYKEY::default();
            let said =
                PSGetPropertyKeyFromName(w!("System.Volume.BitLockerProtection"), &mut property)
                    .and_then(|()| SHCreateItemFromParsingName::<_, _, IShellItem2>(&root, None))
                    .and_then(|item| item.GetInt32(&property));
            CoUninitialize();
            said
        }
    })
    .join();
    // The numbers as Windows itself labels them (PSFormatForDisplay). 6, a locked disk,
    // cannot be the one this app runs from.
    match asked {
        Ok(Ok(1)) => Encryption::On,
        Ok(Ok(2 | 4)) => Encryption::Off,
        Ok(Ok(3)) => Encryption::Encrypting,
        Ok(Ok(5)) => Encryption::Suspended,
        Ok(Ok(7)) => Encryption::Impossible,
        Ok(Ok(8)) => Encryption::Waiting,
        _ => Encryption::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pc(memory_mb: u64, config: WslConfig) -> Facts {
        Facts {
            memory_mb: Some(memory_mb),
            config,
            config_path: PathBuf::from(r"C:\Users\ada\.wslconfig"),
            encryption: Encryption::On,
            drive: Some("C:".to_string()),
        }
    }

    fn text(s: &str) -> WslConfig {
        WslConfig::Text(s.to_string())
    }

    #[test]
    fn half_of_a_16_gb_computer_is_enough() {
        // What Windows can use of 16 GB, after the firmware's share.
        let l = memory_line(&pc(16_077, WslConfig::Absent));
        assert_eq!(l.state, State::Ok, "{l:?}");
        assert_eq!(l.found, "Up to 7.8 GB, WSL's default");
        let l = memory_line(&pc(15_000, WslConfig::Absent));
        assert_eq!(l.state, State::Fix, "{l:?}");
    }

    #[test]
    fn a_limit_the_user_set_is_what_counts() {
        let l = memory_line(&pc(65_536, text("[wsl2]\nmemory=4GB\n")));
        assert_eq!(l.state, State::Fix);
        assert_eq!(l.found, "Up to 4 GB, set by you");
        for says in [
            r"C:\Users\ada\.wslconfig",
            "memory=8GB",
            "stops any that are running",
        ] {
            assert!(l.detail.contains(says), "{}", l.detail);
        }
        // What it tells the user to write is enough.
        let l = memory_line(&pc(16_077, text("[wsl2]\nmemory=8GB\n")));
        assert_eq!(l.state, State::Ok);
    }

    #[test]
    fn the_setting_is_read_as_wsl_writes_it() {
        for (config, limit) in [
            ("", Limit::Unset),
            ("[wsl2]\r\nmemory=8GB\r\n", Limit::Mb(8192)),
            ("\u{feff}[WSL2]\n Memory = 8192MB # half\n", Limit::Mb(8192)),
            ("[wsl2]\nmemory=8589934592\n", Limit::Mb(8192)),
            ("[wsl2]\n#memory=2GB\nprocessors=4\n", Limit::Unset),
            ("[experimental]\nmemory=2GB\n", Limit::Unset),
            ("[wsl2]\nmemory=lots\n", Limit::Unclear),
            ("[wsl2]\nmemory=0\n", Limit::Unclear),
            ("[wsl2]\nmemory=99999999999999999999GB\n", Limit::Unclear),
            ("[wsl2]\nmemory=4GB\nmemory=8GB\n", Limit::Unclear),
            ("[wsl2]\nmemory=8GB\n[wsl2]\nmemory=8GB\n", Limit::Mb(8192)),
        ] {
            assert_eq!(memory_limit(config), limit, "{config:?}");
        }
    }

    #[test]
    fn what_cannot_be_read_is_not_called_fine() {
        for f in [
            pc(65_536, WslConfig::Unreadable),
            pc(65_536, text("[wsl2]\nmemory=lots\n")),
            Facts {
                memory_mb: None,
                ..pc(0, WslConfig::Absent)
            },
        ] {
            assert_eq!(memory_line(&f).state, State::Unknown, "{f:?}");
        }
        let f = Facts {
            encryption: Encryption::Unknown,
            ..pc(65_536, WslConfig::Absent)
        };
        assert_eq!(encryption_line(&f).state, State::Unknown);
    }

    #[test]
    fn an_unencrypted_disk_is_advice_not_a_refusal() {
        for (encryption, state) in [
            (Encryption::On, State::Ok),
            (Encryption::Encrypting, State::Ok),
            (Encryption::Off, State::Advise),
            (Encryption::Suspended, State::Advise),
            (Encryption::Waiting, State::Advise),
            (Encryption::Impossible, State::Advise),
        ] {
            let f = Facts {
                encryption,
                ..pc(65_536, WslConfig::Absent)
            };
            assert_eq!(encryption_line(&f).state, state);
        }
    }

    #[test]
    fn a_config_file_is_read_and_left_alone() {
        let home = std::env::temp_dir().join(format!("mg-server-plan-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let read = || facts(&home, Some(&home)).config;
        assert_eq!(read(), WslConfig::Absent);
        assert!(!home.join(".wslconfig").exists());
        std::fs::write(home.join(".wslconfig"), "[wsl2]\nmemory=4GB\n").unwrap();
        assert_eq!(read(), text("[wsl2]\nmemory=4GB\n"));
        // Saved as UTF-16, as Notepad can.
        std::fs::write(home.join(".wslconfig"), b"\xff\xfe[\0w\0").unwrap();
        assert_eq!(read(), WslConfig::Unreadable);
        std::fs::remove_dir_all(&home).unwrap();
        assert_eq!(facts(&home, None).config, WslConfig::Unreadable);
    }

    #[test]
    fn a_disk_has_a_letter_and_a_network_folder_none() {
        assert_eq!(drive(Path::new(r"C:\Users\ada")).as_deref(), Some("C:"));
        assert_eq!(drive(Path::new(r"\\?\D:\data")).as_deref(), Some("D:"));
        assert_eq!(drive(Path::new(r"\\server\share\ada")), None);
    }

    /// The real calls, on whatever computer runs the tests. They only read.
    #[cfg(windows)]
    #[test]
    fn this_computers_settings_can_be_read() {
        let plan = look(&std::env::temp_dir());
        assert!(plan.drive.is_some(), "{plan:?}");
        assert_eq!(plan.lines.len(), 2);
        println!("{plan:#?}");
        // A disk that is not there is not said to be encrypted, nor not to be.
        assert_eq!(encryption("no such disk:"), Encryption::Unknown);
    }
}
