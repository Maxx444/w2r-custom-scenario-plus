//! The game-facing half (32-bit only). One hook, which always calls the original:
//!
//! - `TransitionGameState`: while the Custom Scenario screen (state 20) is open, its race list has
//!   Map Default at the end and its tileset list has Random at the end. At Start (state 20 to 5),
//!   Map Default makes the race the map's own (2) and Random picks one of the four tilesets, in
//!   the pending game setup. When the screen is left, at shutdown and at unload the game's lists
//!   are put back.
//!
//! See `model` for what the game does. Detours are outside the host's crash guard (w2r-sdk docs/abi.md):
//! a panic is caught before it can unwind into the game.

use core::ffi::{c_char, c_void};
use std::ffi::CStr;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use w2r_abi::*;

use crate::debuglog;
use crate::model::{self, RACE_AT, SETUP_SPAN};

type TransitionFn = unsafe extern "C" fn(i32);

/// The game's preferred image base; addresses in the debug log are shown both as they are and
/// relative to it, to compare with a disassembly.
const PREFERRED_BASE: usize = 0x40_0000;
const KEY_DEBUG_LOG: &str = "debug_log";

struct Game {
    state_current: *const u16,
    networked: *const u8,
    pending_setup: *mut u8,
}

// SAFETY: addresses of the game's globals, fixed for the session; used from the game's main thread.
unsafe impl Send for Game {}
unsafe impl Sync for Game {}

static GAME: OnceLock<Game> = OnceLock::new();
static HOST: AtomicPtr<W2rHost> = AtomicPtr::new(core::ptr::null_mut());
static ORIGINAL_TRANSITION: AtomicUsize = AtomicUsize::new(0);
static HOOKS: Mutex<Vec<W2rHandle>> = Mutex::new(Vec::new());
/// The card's "Clean up match logs" was pressed and waits for Yes or No.
static CONFIRM_CLEAN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn host() -> Option<&'static W2rHost> {
    unsafe { HOST.load(Ordering::Acquire).as_ref() }
}

fn s(text: &str) -> W2rStr {
    W2rStr {
        ptr: text.as_ptr().cast(),
        len: text.len() as u32,
    }
}

/// Debug lines go to the plugin's own log file while it is on, and nowhere otherwise; the rest go
/// to the loader's log.
fn log(level: u32, msg: &str) {
    if level == W2R_LOG_DEBUG {
        if debuglog::on() {
            debuglog::write(msg);
        }
        return;
    }
    if let Some(h) = host() {
        unsafe { (h.log)(h.token, level, s(msg)) };
    }
}

fn handle_of(name: &str) -> Option<W2rHandle> {
    let h = host()?;
    let mut handle = 0;
    (unsafe { (h.symbol_lookup)(h.token, s(name), &mut handle) } == W2R_OK).then_some(handle)
}

fn lookup(name: &str) -> Option<usize> {
    let h = host()?;
    let handle = handle_of(name)?;
    let mut addr = 0usize;
    (unsafe { (h.symbol_address)(h.token, handle, &mut addr) } == W2R_OK).then_some(addr)
}

fn resolve() -> Result<Game, &'static str> {
    let at = |name: &'static str| lookup(name).ok_or(name);
    Ok(Game {
        state_current: at("GameStateCurrent")? as *const u16,
        networked: at("NetworkedMatch")? as *const u8,
        pending_setup: at("PendingGameSetup")? as *mut u8,
    })
}

fn exe_base() -> usize {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> *mut c_void;
    }
    unsafe { GetModuleHandleW(core::ptr::null()) as usize }
}

/// One debug line per symbol the plugin uses, with its address relative to the preferred base.
fn log_symbols() {
    if !debuglog::on() {
        return;
    }
    let base = exe_base();
    log(W2R_LOG_DEBUG, &format!("game module at {base:#x}"));
    for name in [
        "TransitionGameState",
        "GameStateCurrent",
        "NetworkedMatch",
        "PendingGameSetup",
        "SpRaceCurrent",
        "SpRaceOptions",
        "SpOpponentsOptions",
        "SpResourcesCurrent",
        "SpTilesetCurrent",
        "SpTilesetOptions",
    ] {
        match lookup(name) {
            Some(a) => log(
                W2R_LOG_DEBUG,
                &format!("symbol {name} at {a:#x} (preferred {:#x})", a.wrapping_sub(base) + PREFERRED_BASE),
            ),
            None => log(W2R_LOG_DEBUG, &format!("symbol {name} not available")),
        }
    }
}

impl Game {
    fn current_state(&self) -> u16 {
        unsafe { self.state_current.read_unaligned() }
    }

    fn networked(&self) -> bool {
        unsafe { *self.networked != 0 }
    }

    /// The pending game setup's bytes that the plugin reads and writes.
    #[allow(clippy::mut_from_ref)]
    unsafe fn setup(&self) -> &mut [u8] {
        unsafe { core::slice::from_raw_parts_mut(self.pending_setup, SETUP_SPAN) }
    }
}

/// One of the Custom Scenario screen's lists that the plugin adds a choice to while the screen is
/// open: the list (a vector of text keys: begin, end, capacity) and the choice shown (a string
/// holding one of those keys).
struct ExtendedList {
    what: &'static str,
    options: usize,
    current: usize,
    /// While the plugin's choice is in the list: the list's own begin, end and capacity, and the
    /// plugin's buffer that replaced them.
    swapped: Mutex<Option<([usize; 3], usize)>>,
}

/// The race list (Map Default added) and the tileset list (Random added).
static RACES: OnceLock<ExtendedList> = OnceLock::new();
static TILESETS: OnceLock<ExtendedList> = OnceLock::new();
/// The resources choice shown (`SpResourcesCurrent`), for the debug log only.
static RESOURCES_CURRENT: AtomicUsize = AtomicUsize::new(0);
/// The Opponents list, which holds the game's own Map Default key.
static OPPONENTS: AtomicUsize = AtomicUsize::new(0);
/// Keys of the plugin's own, if the game's lists do not have the game's.
static OWN_MAP_DEFAULT: &[u8] = b"customscenario_mapdefault\0";
static OWN_RANDOM: &[u8] = b"customscenario_random\0";
/// No real list is longer.
const MAX_LIST: usize = 64;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetProcessHeap() -> *mut c_void;
    fn HeapAlloc(heap: *mut c_void, flags: u32, size: usize) -> *mut c_void;
    fn HeapFree(heap: *mut c_void, flags: u32, mem: *mut c_void) -> i32;
}

/// The entries of the game's vector of text keys at `at`.
unsafe fn list_entries(at: usize) -> Vec<usize> {
    let v = at as *const usize;
    let (begin, end) = unsafe { (v.read_unaligned(), v.add(1).read_unaligned()) };
    if begin == 0 || end < begin || (end - begin) % 4 != 0 || (end - begin) / 4 > MAX_LIST {
        return Vec::new();
    }
    (0..(end - begin) / 4).map(|i| unsafe { (begin as *const usize).add(i).read_unaligned() }).collect()
}

fn key_is(key: usize, text: &[u8]) -> bool {
    // SAFETY: a key from one of the game's lists: a nul-terminated string it keeps for the session.
    key != 0 && unsafe { CStr::from_ptr(key as *const c_char) }.to_bytes() == text
}

/// The game's own key for `text` from the list at `at`, or the plugin's own copy.
fn game_key(at: usize, text: &[u8], own: &'static [u8]) -> usize {
    if at == 0 {
        return own.as_ptr() as usize;
    }
    unsafe { list_entries(at) }.into_iter().find(|&k| key_is(k, text)).unwrap_or(own.as_ptr() as usize)
}

impl ExtendedList {
    /// Adds `key` (whose text is `text`) at the end of the list, as the Custom Scenario screen
    /// opens; the other choices keep their places, which Start reads. The buffer comes from the
    /// process heap, the one the game's own allocator uses, so even if the game frees it itself
    /// (at exit) that is safe.
    fn add(&self, key: usize, text: &[u8]) {
        let mut swapped = self.swapped.lock().unwrap_or_else(|e| e.into_inner());
        if swapped.is_some() {
            return;
        }
        let list = unsafe { list_entries(self.options) };
        if list.is_empty() {
            return;
        }
        let Some(new) = model::with_added(&list, key, |k| key_is(k, text)) else { return };
        let heap = unsafe { GetProcessHeap() };
        let buf = unsafe { HeapAlloc(heap, 0, new.len() * 4) } as *mut usize;
        if buf.is_null() {
            return;
        }
        let v = self.options as *mut usize;
        unsafe {
            core::ptr::copy_nonoverlapping(new.as_ptr(), buf, new.len());
            let saved = [v.read_unaligned(), v.add(1).read_unaligned(), v.add(2).read_unaligned()];
            let end = buf as usize + new.len() * 4;
            v.write_unaligned(buf as usize);
            v.add(1).write_unaligned(end);
            v.add(2).write_unaligned(end);
            *swapped = Some((saved, buf as usize));
        }
        log(
            W2R_LOG_DEBUG,
            &format!(
                "Custom Scenario screen: {} added to the {} list ({} choices)",
                String::from_utf8_lossy(text),
                self.what,
                new.len()
            ),
        );
    }

    /// Puts the list back as the game made it, as the screen is left, at shutdown and unload.
    fn remove(&self) {
        let Some((saved, buf)) = self.swapped.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
        let v = self.options as *mut usize;
        unsafe {
            if v.read_unaligned() != buf {
                log(W2R_LOG_WARN, &format!("the {} list was changed by someone else; it is left as it is", self.what));
                return;
            }
            v.write_unaligned(saved[0]);
            v.add(1).write_unaligned(saved[1]);
            v.add(2).write_unaligned(saved[2]);
            HeapFree(GetProcessHeap(), 0, buf as *mut c_void);
        }
        log(W2R_LOG_DEBUG, &format!("{} list put back as the game made it", self.what));
    }

    /// The choice shown (a text key).
    fn choice(&self) -> Option<Vec<u8>> {
        choice_at(self.current)
    }
}

/// Adds the plugin's choices to the Custom Scenario screen's lists.
fn add_choices() {
    if let Some(r) = RACES.get() {
        r.add(game_key(OPPONENTS.load(Ordering::Relaxed), model::KEY_MAP_DEFAULT, OWN_MAP_DEFAULT), model::KEY_MAP_DEFAULT);
    }
    if let Some(t) = TILESETS.get() {
        let races = RACES.get().map_or(0, |r| r.options);
        t.add(game_key(races, model::KEY_RANDOM, OWN_RANDOM), model::KEY_RANDOM);
    }
}

/// Puts the Custom Scenario screen's lists back as the game made them.
fn remove_choices() {
    for list in [RACES.get(), TILESETS.get()].into_iter().flatten() {
        list.remove();
    }
}

/// The text of one of the screen's choices: the game's std::string at `at` (inline text up to 15
/// bytes, else a pointer; size at +0x10, capacity at +0x14).
fn choice_at(at: usize) -> Option<Vec<u8>> {
    if at == 0 {
        return None;
    }
    let s = at as *const u8;
    unsafe {
        let size = (s.add(0x10) as *const usize).read_unaligned();
        let cap = (s.add(0x14) as *const usize).read_unaligned();
        if cap < size || size > 256 {
            return None;
        }
        let data = if cap > 15 { (s as *const usize).read_unaligned() as *const u8 } else { s };
        (!data.is_null()).then(|| core::slice::from_raw_parts(data, size).to_vec())
    }
}

fn shown(choice: &Option<Vec<u8>>) -> String {
    choice.as_ref().map_or_else(|| "unknown".into(), |c| String::from_utf8_lossy(c).into_owned())
}

/// A random number, for the tileset pick.
fn random_bits() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64));
    h.finish()
}

/// Start was pressed on the Custom Scenario screen (state 20 to 5): the game has written the
/// choices into the pending setup.
fn at_start(game: &Game) {
    let race = RACES.get().and_then(ExtendedList::choice);
    let resources = choice_at(RESOURCES_CURRENT.load(Ordering::Relaxed));
    let tileset = TILESETS.get().and_then(ExtendedList::choice);
    let setup = unsafe { game.setup() };
    let game_race = setup[RACE_AT];
    if race.as_deref() == Some(model::KEY_MAP_DEFAULT) {
        setup[RACE_AT] = model::RACE_MAP_DEFAULT;
        log(W2R_LOG_INFO, "Race: Map Default: you play the race the map gives your start location");
    }
    if tileset.as_deref() == Some(model::KEY_RANDOM) {
        // The game has no Random tileset and wrote none (Map Default's bits); pick one.
        let options = model::with_rolled(model::options_of(setup), model::TILESET_MASK, &model::TILESETS, random_bits());
        model::set_options(setup, options);
        log(W2R_LOG_INFO, &format!("Random tileset: {}", model::tileset_name(options)));
    }
    // After the plugin's own changes, so the line shows what the map load gets.
    log(
        W2R_LOG_DEBUG,
        &format!(
            "Start: entries picked: race \"{}\", resources \"{}\", tileset \"{}\"; the game set race {game_race} \
             (0 Human, 1 Orc; Random is already decided here); the map load gets race {}, options {:#010x} (tileset {})",
            shown(&race),
            shown(&resources),
            shown(&tileset),
            setup[RACE_AT],
            model::options_of(setup),
            model::tileset_name(model::options_of(setup))
        ),
    );
}

fn on_transition(new_state: i32) {
    let Some(game) = GAME.get() else { return };
    let current = i32::from(game.current_state());
    let screen = model::STATE_CUSTOM_SCREEN;
    if new_state == screen && current != screen {
        add_choices();
    } else if current == screen && new_state != screen {
        if new_state == model::STATE_MAP_LOAD && !game.networked() {
            at_start(game);
        }
        remove_choices();
    }
    if current == screen || new_state == screen {
        log(
            W2R_LOG_DEBUG,
            &format!(
                "state {current} ({}) -> {new_state} ({})",
                model::state_name(current),
                model::state_name(new_state)
            ),
        );
    }
}

unsafe extern "C" fn transition_detour(new_state: i32) {
    let _ = catch_unwind(AssertUnwindSafe(|| on_transition(new_state)));
    let original = ORIGINAL_TRANSITION.load(Ordering::Acquire);
    if original != 0 {
        let original: TransitionFn = unsafe { core::mem::transmute(original) };
        unsafe { original(new_state) };
    }
}

fn install_hook(symbol: &str, detour: *mut c_void, original: &AtomicUsize) -> Result<W2rHandle, String> {
    let h = host().ok_or("no host")?;
    let target = handle_of(symbol).ok_or_else(|| format!("{symbol}: unknown symbol"))?;
    let mut trampoline: *mut c_void = core::ptr::null_mut();
    let mut hook = 0;
    let status = unsafe { (h.hook_install)(h.token, target, detour, &mut trampoline, &mut hook) };
    if status != W2R_OK {
        return Err(format!("{symbol}: hook_install returned {status}"));
    }
    original.store(trampoline as usize, Ordering::Release);
    // The loader logs each hook in w2r.log itself.
    let at = lookup(symbol).unwrap_or(0);
    log(W2R_LOG_DEBUG, &format!("hooked {symbol} @ {at:#010x} (preferred {:#x})", at.wrapping_sub(exe_base()) + PREFERRED_BASE));
    Ok(hook)
}

fn remove_hooks() {
    let handles = std::mem::take(&mut *HOOKS.lock().unwrap_or_else(|e| e.into_inner()));
    if let Some(h) = host() {
        for hook in handles.into_iter().rev() {
            unsafe { (h.hook_remove)(h.token, hook) };
        }
    }
}

fn get_i64(h: &W2rHost, key: &str) -> Option<i64> {
    let mut v = 0i64;
    (unsafe { (h.settings_get_i64)(h.token, s(key), &mut v) } == W2R_OK).then_some(v)
}

/// Turns the debug log on or off, with a line in its own file and, when it changes or starts on,
/// a pointer in `w2r.log`.
fn set_debug_log(h: &W2rHost, on: bool, changed: bool) {
    debuglog::set(on);
    let folder = debuglog::SHOWN;
    if on {
        debuglog::write(&format!("--- Custom Scenario+ {} debug log on", env!("CARGO_PKG_VERSION")));
        let msg = format!("debug log on: {folder}{}", debuglog::launch_file());
        unsafe { (h.log)(h.token, W2R_LOG_INFO, s(&msg)) };
    } else if changed {
        debuglog::write("--- debug log off");
        let msg = format!("debug log off ({folder})");
        unsafe { (h.log)(h.token, W2R_LOG_INFO, s(&msg)) };
    }
}

unsafe extern "C" fn on_load(host: *const W2rHost) -> W2rStatus {
    HOST.store(host.cast_mut(), Ordering::Release);
    let Some(h) = self::host() else { return W2R_E_STATE };
    let deleted = debuglog::start_launch();
    // On unless switched off on the card.
    set_debug_log(h, get_i64(h, KEY_DEBUG_LOG).unwrap_or(1) != 0, false);
    if deleted > 0 {
        log(W2R_LOG_DEBUG, &format!("{deleted} old launch log files deleted"));
    }
    log_symbols();
    let game = match resolve() {
        Ok(g) => g,
        Err(name) => {
            log(W2R_LOG_ERROR, &format!("symbol {name} not available; the Custom Scenario screen is left as it is"));
            return W2R_E_STATE;
        }
    };
    let _ = GAME.set(game);
    OPPONENTS.store(lookup("SpOpponentsOptions").unwrap_or(0), Ordering::Relaxed);
    RESOURCES_CURRENT.store(lookup("SpResourcesCurrent").unwrap_or(0), Ordering::Relaxed);
    let list = |what, options: &str, current: &str| {
        Some(ExtendedList { what, options: lookup(options)?, current: lookup(current)?, swapped: Mutex::new(None) })
    };
    match list("race", "SpRaceOptions", "SpRaceCurrent") {
        Some(l) => drop(RACES.set(l)),
        None => log(W2R_LOG_WARN, "the Custom Scenario screen's race list is not known; it has no Map Default"),
    }
    match list("tileset", "SpTilesetOptions", "SpTilesetCurrent") {
        Some(l) => drop(TILESETS.set(l)),
        None => log(W2R_LOG_WARN, "the Custom Scenario screen's tileset list is not known; it has no Random"),
    }
    if RACES.get().is_none() && TILESETS.get().is_none() {
        return W2R_E_STATE;
    }
    match install_hook("TransitionGameState", transition_detour as *mut c_void, &ORIGINAL_TRANSITION) {
        Ok(handle) => HOOKS.lock().unwrap_or_else(|e| e.into_inner()).push(handle),
        Err(e) => {
            log(W2R_LOG_ERROR, &format!("{e}; the Custom Scenario screen is left as it is"));
            return W2R_E_STATE;
        }
    }
    for e in [W2R_EVT_MATCH_START, W2R_EVT_MATCH_END, W2R_EVT_SHUTDOWN] {
        unsafe { (h.subscribe)(h.token, e) };
    }
    log(W2R_LOG_INFO, "Custom Scenario screen: Map Default race and Random tileset");
    W2R_OK
}

unsafe extern "C" fn on_event(event: *const W2rEvent) {
    let Some(event) = (unsafe { event.as_ref() }) else { return };
    let _ = catch_unwind(AssertUnwindSafe(|| match event.id {
        W2R_EVT_MATCH_START => {
            debuglog::match_start();
            if debuglog::on()
                && let Some(game) = GAME.get()
            {
                let setup = unsafe { game.setup() };
                log(
                    W2R_LOG_DEBUG,
                    &format!(
                        "match start: race {}, options {:#010x} (tileset {}); networked {}",
                        setup[RACE_AT],
                        model::options_of(setup),
                        model::tileset_name(model::options_of(setup)),
                        u8::from(game.networked())
                    ),
                );
            }
        }
        W2R_EVT_MATCH_END => {
            log(W2R_LOG_DEBUG, "match end");
            debuglog::match_end();
        }
        W2R_EVT_SHUTDOWN => remove_choices(),
        _ => {}
    }));
}

unsafe extern "C" fn on_ui(ui: *const W2rUi) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let Some(ui) = (unsafe { ui.as_ref() }) else { return };
        let line = |t: &str| unsafe { (ui.label)(ui.ctx, s(t)) };
        line("The Custom Scenario screen's Race list has Map Default: you play the race");
        line("the map gives your start location.");
        line("Its Tileset list has Random: at Start the plugin picks Forest, Winter,");
        line("Wasteland or Swamp.");
        let mut on = i32::from(debuglog::on());
        if unsafe { (ui.checkbox)(ui.ctx, s("Debug Log"), &mut on) } != 0
            && let Some(h) = host()
        {
            unsafe { (h.settings_set_i64)(h.token, s(KEY_DEBUG_LOG), i64::from(on != 0)) };
            set_debug_log(h, on != 0, true);
            if on != 0 {
                log_symbols();
            }
        }
        line(&format!("On: the plugin's debug lines go to {}, not w2r.log:", debuglog::SHOWN));
        line("a log per launch (the last 50 launches or 14 days are kept) and one per match");
        line("(kept until you clean them up). Off: nothing is written.");
        let (n, size) = debuglog::match_logs();
        let what = format!("{n} match log{} ({:.1} MB)", if n == 1 { "" } else { "s" }, size as f64 / 1_048_576.0);
        if !CONFIRM_CLEAN.load(Ordering::Acquire) {
            if unsafe { (ui.button)(ui.ctx, s("Clean up match logs")) } != 0 && n > 0 {
                CONFIRM_CLEAN.store(true, Ordering::Release);
            }
            line(&format!("{what}."));
        } else {
            line(&format!("Delete {what}? This cannot be undone."));
            if unsafe { (ui.button)(ui.ctx, s("Yes, delete them")) } != 0 {
                CONFIRM_CLEAN.store(false, Ordering::Release);
                let gone = debuglog::clean_up_match_logs();
                log(W2R_LOG_INFO, &format!("{gone} match logs deleted from {}", debuglog::SHOWN));
            }
            if unsafe { (ui.button)(ui.ctx, s("No, keep them")) } != 0 {
                CONFIRM_CLEAN.store(false, Ordering::Release);
            }
        }
    }));
}

unsafe extern "C" fn on_unload() {
    remove_hooks();
    let _ = catch_unwind(remove_choices);
}

static TABLE: W2rPlugin = W2rPlugin {
    struct_size: W2R_PLUGIN_V1_SIZE,
    on_load: Some(on_load),
    on_event: Some(on_event),
    on_ui: Some(on_ui),
    on_unload: Some(on_unload),
};

#[unsafe(no_mangle)]
pub unsafe extern "C" fn w2r_plugin_main(_host: *const W2rHost) -> *const W2rPlugin {
    &TABLE
}
