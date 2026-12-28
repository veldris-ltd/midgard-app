//! Can this computer run a Midgard server? The first step of "Set up a server on this
//! computer" (docs/plans/2026-12-23-desktop-server-design.md, sections 3 and 4).
//! `[RC-33]` `[RF-CL-5]`
//!
//! It only looks. It starts no program (`wsl.exe` included), needs no administrator and
//! changes nothing: [`facts`] asks Windows, and [`judge`] turns the facts into the lines
//! the window shows. What could not be read is said to be unknown, never taken as fine.
//!
//! The limits are the design's, which leave the computer its own share on top of what
//! `mg-install` needs inside Linux. `mg-install` still makes its own checks there.

use std::path::Path;

use serde::Serialize;

/// Logical processors: `mg-install`'s own smallest server.
const MIN_CORES: u32 = 4;
/// Installed memory, half of it for Midgard.
const MIN_MEMORY_GB: u32 = 16;
/// Free space on the disk that holds the user's app data, where the server is kept.
const MIN_DISK_GB: u32 = 40;
/// The same three, to run the Granite AI model as well.
const AI_CORES: u32 = 8;
const AI_MEMORY_GB: u32 = 32;
const AI_DISK_GB: u32 = 60;
/// Windows 10 version 2004, the first with WSL 2.
const MIN_BUILD: u32 = 19041;
/// The first WSL that runs systemd, which Midgard's Linux needs.
const MIN_WSL: [u32; 3] = [0, 67, 6];

const MB_PER_GB: u32 = 1024;

/// Whether the server setup is offered in this build. Debug builds only: the feature is
/// announced when all of it is there (design, section 10), so a release shows nothing of
/// it before then.
pub fn offered() -> bool {
    cfg!(debug_assertions)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Virtualisation {
    On,
    /// Only an Intel or AMD processor can be asked this for certain.
    #[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
    Off,
    /// Windows does not say: inside another virtual machine, for one.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wsl {
    /// Not there, or only the stub Windows ships, or the old one built into Windows 10.
    Missing,
    /// Its version, as WSL's installer records it.
    Installed(String),
}

/// What Windows says of this computer. `None` where it did not say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    /// The processor's own architecture, also when this app runs emulated.
    pub sixty_four_bit: Option<bool>,
    pub cores: Option<u32>,
    pub memory_mb: Option<u32>,
    pub disk_free_mb: Option<u64>,
    pub virtualisation: Virtualisation,
    pub build: Option<u32>,
    pub wsl: Wsl,
}

/// One line's verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum State {
    Ok,
    /// Not there yet, and setup itself puts it right.
    Setup,
    /// The user can put it right, then check again.
    Fix,
    /// It works without, and is safer with: the user's choice.
    Advise,
    /// This computer does not have it.
    Short,
    /// Windows did not say.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Line {
    pub id: &'static str,
    pub title: &'static str,
    pub state: State,
    /// What this computer has.
    pub found: String,
    /// What is needed, or what to do about it.
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Verdict {
    /// Nothing stands in the way.
    Ready,
    /// It can, once the user has put something right.
    Fix,
    /// It cannot.
    Short,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerCheck {
    pub verdict: Verdict,
    pub lines: Vec<Line>,
    /// Whether the Granite AI model fits as well, and why not.
    pub ai_model: bool,
    pub ai_detail: String,
}

/// Memory in GB as it is sold. Windows may report a little less than is fitted, so
/// the nearest whole number is taken.
fn memory_gb(mb: u32) -> u32 {
    mb.saturating_add(MB_PER_GB / 2) / MB_PER_GB
}

fn wsl_is_current(version: &str) -> bool {
    let mut parts = version.split('.').map(|p| p.parse::<u32>());
    let mut have = [0u32; 3];
    for slot in &mut have {
        match parts.next() {
            Some(Ok(n)) => *slot = n,
            _ => return false,
        }
    }
    have >= MIN_WSL
}

/// The lines the window shows, and what they come to.
pub fn judge(f: &Facts) -> ServerCheck {
    let unread = || "Windows did not say".to_string();
    let disk_gb = f
        .disk_free_mb
        .map(|mb| u32::try_from(mb / u64::from(MB_PER_GB)).unwrap_or(u32::MAX));
    let memory = f.memory_mb.map(memory_gb);
    // A hardware minimum: `short` if it falls below, for what cannot be put right here.
    let at_least = |have: Option<u32>, need: u32, short: State| match have {
        Some(n) if n >= need => State::Ok,
        Some(_) => short,
        None => State::Unknown,
    };

    let disk_state = at_least(disk_gb, MIN_DISK_GB, State::Fix);
    let build_state = at_least(f.build, MIN_BUILD, State::Fix);
    let (wsl_state, wsl_found, wsl_detail) = match &f.wsl {
        Wsl::Installed(v) if wsl_is_current(v) => (
            State::Ok,
            format!("Version {v}"),
            "Midgard gets a Linux of its own. Any you already have are left alone.".to_string(),
        ),
        Wsl::Installed(v) => (
            State::Setup,
            format!("Version {v}"),
            "Too old for Midgard. Setup updates it, for all your Linux distributions.".to_string(),
        ),
        Wsl::Missing => (
            State::Setup,
            "Not installed".to_string(),
            "Setup installs it from Microsoft. Windows asks an administrator to approve, and may need a restart.".to_string(),
        ),
    };

    let lines = vec![
        Line {
            id: "processor",
            title: "Processor",
            state: match f.sixty_four_bit {
                Some(false) => State::Short,
                None => State::Unknown,
                Some(true) => at_least(f.cores, MIN_CORES, State::Short),
            },
            found: match (f.sixty_four_bit, f.cores) {
                (Some(false), _) => "Not a 64-bit Intel, AMD or ARM processor".to_string(),
                (_, Some(n)) => format!("{n} logical processors"),
                (_, None) => unread(),
            },
            detail: format!("Needs a 64-bit processor with at least {MIN_CORES}."),
        },
        Line {
            id: "memory",
            title: "Memory",
            state: at_least(memory, MIN_MEMORY_GB, State::Short),
            found: memory.map_or_else(unread, |n| format!("{n} GB")),
            detail: format!("Needs at least {MIN_MEMORY_GB} GB, half of it for the server."),
        },
        Line {
            id: "disk",
            title: "Free disk space",
            state: disk_state,
            found: disk_gb.map_or_else(unread, |n| format!("{n} GB free")),
            detail: match (disk_state, disk_gb) {
                (State::Fix, Some(n)) => format!(
                    "Needs at least {MIN_DISK_GB} GB. Free up {} GB more, then check again.",
                    MIN_DISK_GB - n
                ),
                _ => format!("Needs at least {MIN_DISK_GB} GB on the disk that holds your app data."),
            },
        },
        Line {
            id: "windows",
            title: "Windows version",
            state: build_state,
            found: f.build.map_or_else(unread, |b| format!("Build {b}")),
            detail: if build_state == State::Fix {
                "Needs Windows 10 version 2004 or later. Update Windows, then check again.".to_string()
            } else {
                "Needs Windows 10 version 2004 (build 19041) or later.".to_string()
            },
        },
        match f.virtualisation {
            Virtualisation::On => Line {
                id: "virtualisation",
                title: "Virtualisation",
                state: State::Ok,
                found: "On".to_string(),
                detail: "The server runs in a virtual machine.".to_string(),
            },
            Virtualisation::Off => Line {
                id: "virtualisation",
                title: "Virtualisation",
                state: State::Fix,
                found: "Off".to_string(),
                detail: "Turn it on in the computer's firmware settings (UEFI or BIOS), where it may be called Intel VT-x, AMD-V or SVM. Then check again.".to_string(),
            },
            Virtualisation::Unknown => Line {
                id: "virtualisation",
                title: "Virtualisation",
                state: State::Unknown,
                found: unread(),
                detail: "The server needs it. If it is off, setup stops and says so.".to_string(),
            },
        },
        Line {
            id: "wsl",
            title: "Windows Subsystem for Linux",
            state: wsl_state,
            found: wsl_found,
            detail: wsl_detail,
        },
    ];

    let any = |s: State| lines.iter().any(|l| l.state == s);
    let verdict = if any(State::Short) {
        Verdict::Short
    } else if any(State::Fix) {
        Verdict::Fix
    } else {
        Verdict::Ready
    };

    let mut lacks = Vec::new();
    if f.cores.unwrap_or(0) < AI_CORES {
        lacks.push(format!("{AI_CORES} logical processors"));
    }
    if memory.unwrap_or(0) < AI_MEMORY_GB {
        lacks.push(format!("{AI_MEMORY_GB} GB of memory"));
    }
    if disk_gb.unwrap_or(0) < AI_DISK_GB {
        lacks.push(format!("{AI_DISK_GB} GB of free disk space"));
    }
    let ai_detail = if lacks.is_empty() {
        "This computer can also run the Granite AI model.".to_string()
    } else {
        format!(
            "The Granite AI model also needs {}. Everything else works without it.",
            lacks.join(", ")
        )
    };
    ServerCheck {
        verdict,
        lines,
        ai_model: lacks.is_empty(),
        ai_detail,
    }
}

/// Look at this computer. `data` is the app's own folder, on the disk the server would use.
pub fn check(data: &Path) -> ServerCheck {
    judge(&facts(data))
}

#[cfg(not(windows))]
fn facts(_data: &Path) -> Facts {
    Facts {
        sixty_four_bit: None,
        cores: None,
        memory_mb: None,
        disk_free_mb: None,
        virtualisation: Virtualisation::Unknown,
        build: None,
        wsl: Wsl::Missing,
    }
}

#[cfg(windows)]
use platform::facts;

/// This computer's processor, as Midgard's Linux images are named for it, whichever
/// build of the app is running. `None` where there is no image for it.
pub fn linux_arch() -> Option<&'static str> {
    #[cfg(windows)]
    return platform::linux_arch();
    #[cfg(not(windows))]
    None
}

#[cfg(windows)]
mod platform {
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    use windows_sys::Wdk::System::SystemServices::RtlGetVersion;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
    use windows_sys::Win32::System::SystemInformation::{
        GetPhysicallyInstalledSystemMemory, IMAGE_FILE_MACHINE_AMD64, IMAGE_FILE_MACHINE_ARM64,
        OSVERSIONINFOW,
    };
    use windows_sys::Win32::System::Threading::{
        GetActiveProcessorCount, GetCurrentProcess, IsProcessorFeaturePresent, IsWow64Process2,
        PF_VIRT_FIRMWARE_ENABLED,
    };

    use super::{Facts, Virtualisation, Wsl};

    /// This computer's processor, as Midgard's Linux images are named for it.
    pub(super) fn linux_arch() -> Option<&'static str> {
        match native_machine()? {
            IMAGE_FILE_MACHINE_AMD64 => Some("x86_64"),
            IMAGE_FILE_MACHINE_ARM64 => Some("aarch64"),
            _ => None,
        }
    }

    /// Every processor group (winnt.h's ALL_PROCESSOR_GROUPS).
    const ALL_GROUPS: u16 = 0xffff;

    pub(super) fn facts(data: &Path) -> Facts {
        Facts {
            sixty_four_bit: sixty_four_bit(),
            cores: cores(),
            memory_mb: memory_mb(),
            disk_free_mb: disk_free_mb(data),
            virtualisation: virtualisation(),
            build: build(),
            wsl: wsl(),
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    /// The computer's own processor type, also when this app runs emulated on it.
    pub(super) fn native_machine() -> Option<u16> {
        let (mut process, mut native) = (0u16, 0u16);
        // SAFETY: this process's own pseudo-handle and two valid out-pointers.
        let ok = unsafe { IsWow64Process2(GetCurrentProcess(), &mut process, &mut native) };
        (ok != 0).then_some(native)
    }

    fn sixty_four_bit() -> Option<bool> {
        native_machine().map(|m| matches!(m, IMAGE_FILE_MACHINE_AMD64 | IMAGE_FILE_MACHINE_ARM64))
    }

    fn cores() -> Option<u32> {
        // SAFETY: takes a number and returns one.
        match unsafe { GetActiveProcessorCount(ALL_GROUPS) } {
            0 => None,
            n => Some(n),
        }
    }

    /// The memory fitted, from the firmware's tables. A virtual machine may have none;
    /// then what Windows can use.
    fn memory_mb() -> Option<u32> {
        let mut kb = 0u64;
        // SAFETY: a valid out-pointer.
        if unsafe { GetPhysicallyInstalledSystemMemory(&mut kb) } != 0 && kb != 0 {
            return Some(u32::try_from(kb / 1024).unwrap_or(u32::MAX));
        }
        match crate::memory_mb() {
            0 => None,
            mb => Some(mb),
        }
    }

    /// What this user may still write, so a disk quota counts.
    fn disk_free_mb(data: &Path) -> Option<u64> {
        let dir: Vec<u16> = data.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut free = 0u64;
        // SAFETY: a NUL-terminated path, one valid out-pointer and two the call lets be null.
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                dir.as_ptr(),
                &mut free,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        (ok != 0).then_some(free / (1024 * 1024))
    }

    fn build() -> Option<u32> {
        // SAFETY: a zeroed struct with its size set, as the call requires. It gives the
        // real version, whatever the app's manifest says.
        let mut v: OSVERSIONINFOW = unsafe { std::mem::zeroed() };
        v.dwOSVersionInfoSize = std::mem::size_of::<OSVERSIONINFOW>() as u32;
        // SAFETY: a valid out-pointer.
        (unsafe { RtlGetVersion(&mut v) } == 0).then_some(v.dwBuildNumber)
    }

    /// Windows reports the firmware's switch, but on Intel and AMD it can read "off"
    /// while its own hypervisor is using it, so the processor is asked who is running.
    fn virtualisation() -> Virtualisation {
        // SAFETY: takes a number and returns a flag.
        if unsafe { IsProcessorFeaturePresent(PF_VIRT_FIRMWARE_ENABLED) } != 0 {
            return Virtualisation::On;
        }
        hypervisor()
    }

    #[cfg(target_arch = "x86_64")]
    #[allow(unused_unsafe)] // __cpuid is safe from Rust 1.89 only.
    fn hypervisor() -> Virtualisation {
        use std::arch::x86_64::__cpuid;
        // On an ARM computer this build is emulated, and CPUID would describe the
        // emulator's processor.
        if native_machine() != Some(IMAGE_FILE_MACHINE_AMD64) {
            return Virtualisation::Unknown;
        }
        // SAFETY: every 64-bit x86 processor has CPUID; the hypervisor's own leaves are
        // read only once the processor says there is one.
        let leaf = |n: u32| unsafe { __cpuid(n) };
        if leaf(1).ecx & (1 << 31) == 0 {
            return Virtualisation::Off;
        }
        let who = leaf(0x4000_0000);
        // "Microsoft Hv", and the right to create virtual machines, which only the
        // Windows that owns the hypervisor has. A guest may or may not have nested
        // virtualisation: not known.
        let microsoft = who.ebx == 0x7263_694d && who.ecx == 0x666f_736f && who.edx == 0x7648_2074;
        if microsoft && who.eax >= 0x4000_0003 && leaf(0x4000_0003).ebx & 1 != 0 {
            Virtualisation::On
        } else {
            Virtualisation::Unknown
        }
    }

    #[cfg(not(target_arch = "x86_64"))]
    fn hypervisor() -> Virtualisation {
        Virtualisation::Unknown
    }

    /// WSL's installer records its version here; the stub Windows ships does not.
    fn wsl() -> Wsl {
        let key = wide(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Lxss\MSI");
        let name = wide("Version");
        let mut buf = [0u16; 64];
        let mut bytes = std::mem::size_of_val(&buf) as u32;
        // SAFETY: NUL-terminated names, and a buffer whose size in bytes is given; the
        // call NUL-terminates what it writes.
        let rc = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        if rc != 0 {
            return Wsl::Missing;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        match String::from_utf16_lossy(&buf[..len]).trim() {
            "" => Wsl::Missing,
            v => Wsl::Installed(v.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A computer that has just enough of everything.
    fn enough() -> Facts {
        Facts {
            sixty_four_bit: Some(true),
            cores: Some(4),
            memory_mb: Some(16 * 1024),
            disk_free_mb: Some(40 * 1024),
            virtualisation: Virtualisation::On,
            build: Some(19041),
            wsl: Wsl::Installed("0.67.6.0".to_string()),
        }
    }

    fn state(c: &ServerCheck, id: &str) -> State {
        c.lines.iter().find(|l| l.id == id).unwrap().state
    }

    #[test]
    fn just_enough_is_ready_without_the_ai_model() {
        let c = judge(&enough());
        assert_eq!(c.verdict, Verdict::Ready);
        assert!(c.lines.iter().all(|l| l.state == State::Ok), "{c:?}");
        assert!(!c.ai_model);
        for need in ["8 logical", "32 GB of memory", "60 GB of free"] {
            assert!(c.ai_detail.contains(need), "{}", c.ai_detail);
        }
    }

    #[test]
    fn the_ai_model_needs_all_three() {
        let big = Facts {
            cores: Some(8),
            memory_mb: Some(32 * 1024),
            disk_free_mb: Some(60 * 1024),
            ..enough()
        };
        assert!(judge(&big).ai_model);
        let c = judge(&Facts {
            memory_mb: Some(24 * 1024),
            ..big
        });
        assert!(!c.ai_model);
        assert!(c.ai_detail.contains("needs 32 GB of memory. "));
    }

    #[test]
    fn hardware_below_the_minimum_cannot_run_it() {
        for (id, f) in [
            (
                "processor",
                Facts {
                    cores: Some(3),
                    ..enough()
                },
            ),
            (
                "processor",
                Facts {
                    sixty_four_bit: Some(false),
                    ..enough()
                },
            ),
            (
                "memory",
                Facts {
                    memory_mb: Some(12 * 1024),
                    ..enough()
                },
            ),
        ] {
            let c = judge(&f);
            assert_eq!((c.verdict, state(&c, id)), (Verdict::Short, State::Short));
        }
    }

    #[test]
    fn what_the_user_can_put_right_is_not_a_refusal() {
        for (id, f) in [
            (
                "disk",
                Facts {
                    disk_free_mb: Some(40 * 1024 - 1),
                    ..enough()
                },
            ),
            (
                "windows",
                Facts {
                    build: Some(19040),
                    ..enough()
                },
            ),
            (
                "virtualisation",
                Facts {
                    virtualisation: Virtualisation::Off,
                    ..enough()
                },
            ),
        ] {
            let c = judge(&f);
            assert_eq!((c.verdict, state(&c, id)), (Verdict::Fix, State::Fix));
        }
        // 39.99 GB is shown as 39, and asks for the one that is missing.
        let c = judge(&Facts {
            disk_free_mb: Some(40 * 1024 - 1),
            ..enough()
        });
        assert!(c.lines[2].detail.contains("Free up 1 GB more"), "{c:?}");
        // Too little memory is not put right by freeing disk space.
        let c = judge(&Facts {
            memory_mb: Some(8 * 1024),
            disk_free_mb: Some(0),
            ..enough()
        });
        assert_eq!(c.verdict, Verdict::Short);
    }

    #[test]
    fn setup_adds_or_updates_wsl() {
        for wsl in [
            Wsl::Missing,
            Wsl::Installed("0.67.5.0".to_string()),
            Wsl::Installed("unheard of".to_string()),
        ] {
            let c = judge(&Facts { wsl, ..enough() });
            assert_eq!(
                (c.verdict, state(&c, "wsl")),
                (Verdict::Ready, State::Setup)
            );
        }
        assert!(wsl_is_current("2.0.0.0"));
        assert!(wsl_is_current("0.100.0"));
    }

    #[test]
    fn what_windows_does_not_say_is_never_called_fine() {
        let c = judge(&Facts {
            sixty_four_bit: None,
            cores: None,
            memory_mb: None,
            disk_free_mb: None,
            virtualisation: Virtualisation::Unknown,
            build: None,
            wsl: Wsl::Missing,
        });
        assert!(c.lines.iter().all(|l| l.state != State::Ok), "{c:?}");
        assert!(!c.ai_model);
    }

    #[test]
    fn memory_is_rounded_to_what_was_sold() {
        // A 16 GB computer whose firmware keeps some: Windows can use 15.7 GB.
        assert_eq!(memory_gb(16_077), 16);
        assert_eq!(memory_gb(15 * 1024), 15);
    }

    /// The real calls, on whatever computer runs the tests. They only read.
    #[cfg(windows)]
    #[test]
    fn this_computer_can_be_read() {
        let f = facts(&std::env::temp_dir());
        assert_eq!(f.sixty_four_bit, Some(true), "{f:?}");
        assert!(f.cores.is_some_and(|n| n > 0), "{f:?}");
        assert!(f.memory_mb.is_some_and(|n| n > 1024), "{f:?}");
        assert!(f.disk_free_mb.is_some(), "{f:?}");
        assert!(f.build.is_some_and(|b| b > 10_000), "{f:?}");
        println!("{:#?}", judge(&f));
        // An Intel build on an ARM computer: the emulator's processor is not this one's.
        if cfg!(target_arch = "x86_64") && platform::native_machine() == Some(0xAA64) {
            assert_ne!(f.virtualisation, Virtualisation::Off, "{f:?}");
        }
        // A folder that is not there is not a disk with room.
        assert_eq!(
            facts(Path::new(r"C:\no such folder\at all")).disk_free_mb,
            None
        );
    }
}
