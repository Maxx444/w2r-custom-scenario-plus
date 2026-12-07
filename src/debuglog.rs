//! The plugin's own debug log, in its own log folder `w2r\logs\w2r-custom-scenario-plus\` (made when
//! missing), kept out of the shared `w2r.log`. Off unless ticked on the plugin's card in the plugin
//! manager; off, no file is written. On, every `W2R_LOG_DEBUG` line goes to this launch's log, or
//! to the match's log during a match. File names, size cap and clean-up are in `logfiles`.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::logfiles::{self, CAP, MATCH_PREFIX};

/// Where the files are, as shown to the player.
pub const SHOWN: &str = r"w2r\logs\w2r-custom-scenario-plus\";

static ON: AtomicBool = AtomicBool::new(false);

struct Files {
    dir: Option<PathBuf>,
    /// This launch's log, named when the plugin loads: base name and current part.
    launch: (String, u32),
    /// The match's log while a match runs, named when it starts.
    in_match: Option<(String, u32)>,
}

static FILES: Mutex<Files> = Mutex::new(Files { dir: None, launch: (String::new(), 1), in_match: None });

fn files() -> std::sync::MutexGuard<'static, Files> {
    FILES.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn on() -> bool {
    ON.load(Ordering::Acquire)
}

pub fn set(on: bool) {
    ON.store(on, Ordering::Release);
}

/// `w2r\logs\w2r-custom-scenario-plus`: the logs folder two up from this DLL
/// (`w2r\plugins\w2r-custom-scenario-plus\`),
/// else under Saved Games. Not made here.
fn folder() -> Option<PathBuf> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleExW(flags: u32, addr: *const u16, out: *mut *mut core::ffi::c_void) -> i32;
        fn GetModuleFileNameW(m: *mut core::ffi::c_void, buf: *mut u16, n: u32) -> u32;
    }
    let mut logs = None;
    let mut m = core::ptr::null_mut();
    // FROM_ADDRESS | UNCHANGED_REFCOUNT
    if unsafe { GetModuleHandleExW(0x4 | 0x2, folder as *const u16, &mut m) } != 0 {
        let mut buf = [0u16; 1024];
        let n = unsafe { GetModuleFileNameW(m, buf.as_mut_ptr(), 1024) } as usize;
        let dll = PathBuf::from(String::from_utf16_lossy(&buf[..n]));
        logs = dll.ancestors().nth(3).map(|w2r| w2r.join("logs")).filter(|d| d.is_dir());
    }
    let logs = match logs {
        Some(d) => d,
        None => Path::new(&std::env::var_os("USERPROFILE")?).join(r"Saved Games\Warcraft2Remastered\w2r\logs"),
    };
    Some(logs.join("w2r-custom-scenario-plus"))
}

#[repr(C)]
#[derive(Default)]
struct LocalTime {
    year: u16,
    month: u16,
    weekday: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    ms: u16,
}

fn local_time() -> LocalTime {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetLocalTime(t: *mut LocalTime);
    }
    let mut t = LocalTime::default();
    unsafe { GetLocalTime(&mut t) };
    t
}

/// A new log's base name from the time now, with the seconds added when the minute's name is
/// already taken in `dir`.
fn new_base(dir: Option<&Path>, prefix: &str) -> String {
    let t = local_time();
    let base = format!("{prefix}{}", logfiles::stamp(t.year, t.month, t.day, t.hour, t.minute, None));
    match dir {
        Some(d) if d.join(logfiles::part_name(&base, 1)).exists() => {
            format!("{prefix}{}", logfiles::stamp(t.year, t.month, t.day, t.hour, t.minute, Some(t.second)))
        }
        _ => base,
    }
}

/// The folder's files as (name, seconds since last written).
fn listing(dir: &Path) -> Vec<(String, u64)> {
    let now = std::time::SystemTime::now();
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    rd.flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| {
            let age = e.metadata().ok()?.modified().ok().and_then(|m| now.duration_since(m).ok()).map_or(0, |d| d.as_secs());
            Some((e.file_name().into_string().ok()?, age))
        })
        .collect()
}

/// At load: finds the folder, names this launch's log and deletes launch logs past the keep rule
/// (match logs and other files are never touched); the number deleted. Nothing is written until a
/// debug line comes.
pub fn start_launch() -> usize {
    let dir = folder();
    let mut deleted = 0;
    if let Some(d) = dir.as_deref() {
        for name in logfiles::launch_logs_to_delete(&listing(d)) {
            if std::fs::remove_file(d.join(&name)).is_ok() {
                deleted += 1;
            }
        }
    }
    let mut f = files();
    f.launch = (new_base(dir.as_deref(), ""), 1);
    f.dir = dir;
    deleted
}

/// The current launch log's file name.
pub fn launch_file() -> String {
    let f = files();
    logfiles::part_name(&f.launch.0, f.launch.1)
}

pub fn match_start() {
    let mut f = files();
    let base = new_base(f.dir.as_deref(), MATCH_PREFIX);
    f.in_match = Some((base, 1));
}

pub fn match_end() {
    files().in_match = None;
}

/// Appends one line to the match's log in a match, else to this launch's log, going on in the
/// next part once a file reaches the cap. Callers check `on`.
pub fn write(msg: &str) {
    let t = local_time();
    let line = format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03} {msg}\n",
        t.year, t.month, t.day, t.hour, t.minute, t.second, t.ms
    );
    let mut guard = files();
    let f = &mut *guard;
    let Some(dir) = f.dir.clone() else { return };
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let (base, part) = match f.in_match.as_mut() {
        Some(m) => (&m.0, &mut m.1),
        None => (&f.launch.0, &mut f.launch.1),
    };
    let mut path = dir.join(logfiles::part_name(base, *part));
    while std::fs::metadata(&path).is_ok_and(|m| m.len() + line.len() as u64 > CAP) {
        *part += 1;
        path = dir.join(logfiles::part_name(base, *part));
    }
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = file.write_all(line.as_bytes());
    }
}

/// The match logs in the folder: how many and their total size in bytes.
pub fn match_logs() -> (usize, u64) {
    let Some(dir) = files().dir.clone() else { return (0, 0) };
    let Ok(rd) = std::fs::read_dir(&dir) else { return (0, 0) };
    rd.flatten()
        .filter(|e| e.file_name().to_str().is_some_and(logfiles::is_match_log))
        .filter_map(|e| e.metadata().ok().filter(|m| m.is_file()))
        .fold((0, 0), |(n, size), m| (n + 1, size + m.len()))
}

/// Deletes every match log except the one being written; the number deleted.
pub fn clean_up_match_logs() -> usize {
    let f = files();
    let Some(dir) = f.dir.clone() else { return 0 };
    let current = f.in_match.as_ref().map(|m| m.0.clone());
    drop(f);
    let Ok(rd) = std::fs::read_dir(&dir) else { return 0 };
    rd.flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| logfiles::is_match_log(n))
        .filter(|n| current.as_ref().is_none_or(|c| n.strip_suffix(".log").is_none_or(|s| s != c && !s.starts_with(&format!("{c}_")))))
        .filter(|n| std::fs::remove_file(dir.join(n)).is_ok())
        .count()
}
