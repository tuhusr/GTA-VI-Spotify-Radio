//! iTunes through its COM automation interface (iTunes.Application, late-bound IDispatch). iTunes does not use
//! Windows' media session API, so link.rs asks it directly for the song and sends play / pause / skip.
//!
//! A connection is made per link tick and dropped at its end: iTunes warns on quit while a COM client holds it.
//! Only a running iTunes is connected to; creating the object would otherwise start iTunes.
use std::path::Path;
use windows::core::{Interface, BSTR, GUID, HSTRING, PCWSTR};
use windows::Win32::System::Com::{
    CLSIDFromProgID, CoCreateInstance, IDispatch, CLSCTX_LOCAL_SERVER, DISPATCH_FLAGS, DISPATCH_METHOD,
    DISPATCH_PROPERTYGET, DISPPARAMS,
};
use windows::Win32::System::Variant::VARIANT;

const LOCALE_USER_DEFAULT: u32 = 0x0400;

pub struct Snap { pub playing: bool, pub title: String, pub artist: String, pub album: String, pub track_no: i32 }

pub struct Itunes { app: IDispatch }

fn invoke(d: &IDispatch, name: &str, flags: DISPATCH_FLAGS, args: &mut [VARIANT]) -> windows::core::Result<VARIANT> {
    let wide = HSTRING::from(name);
    let names = [PCWSTR(wide.as_ptr())];
    let mut id = 0i32;
    unsafe {
        d.GetIDsOfNames(&GUID::zeroed(), names.as_ptr(), 1, LOCALE_USER_DEFAULT, &mut id)?;
        // DISPPARAMS takes its arguments last first; every call here has at most one
        let params = DISPPARAMS { rgvarg: if args.is_empty() { std::ptr::null_mut() } else { args.as_mut_ptr() },
                                  cArgs: args.len() as u32, ..Default::default() };
        let mut out = VARIANT::default();
        d.Invoke(id, &GUID::zeroed(), LOCALE_USER_DEFAULT, flags, &params, Some(&mut out), None, None)?;
        Ok(out)
    }
}

fn get(d: &IDispatch, name: &str) -> windows::core::Result<VARIANT> { invoke(d, name, DISPATCH_PROPERTYGET, &mut []) }

/// An object property (None: iTunes gives nothing, e.g. no current track).
fn get_obj(d: &IDispatch, name: &str) -> windows::core::Result<Option<IDispatch>> { Ok(to_disp(&get(d, name)?)) }

/// An object in a VARIANT (VT_DISPATCH or VT_UNKNOWN) as IDispatch; None for anything else (VT_EMPTY: no object).
fn to_disp(v: &VARIANT) -> Option<IDispatch> {
    use windows::Win32::System::Variant::{VT_DISPATCH, VT_UNKNOWN};
    unsafe {
        let inner = &v.Anonymous.Anonymous;
        if inner.vt == VT_DISPATCH {
            (*inner.Anonymous.pdispVal).clone()
        } else if inner.vt == VT_UNKNOWN {
            (*inner.Anonymous.punkVal).as_ref().and_then(|u| u.cast::<IDispatch>().ok())
        } else {
            None
        }
    }
}

fn get_str(d: &IDispatch, name: &str) -> String {
    get(d, name).ok().and_then(|v| BSTR::try_from(&v).ok()).map(|b| b.to_string()).unwrap_or_default()
}

fn get_i32(d: &IDispatch, name: &str) -> windows::core::Result<i32> {
    let v = get(d, name)?;
    i32::try_from(&v)
}

impl Itunes {
    /// iTunes is running: its process exists (never starts it).
    pub fn running() -> bool { !crate::inject::pids_of("iTunes.exe").is_empty() }

    /// Connects to the running iTunes; None if it is not running.
    pub fn connect() -> windows::core::Result<Option<Self>> {
        if !Self::running() { return Ok(None); }
        // The Store iTunes registers its class as packaged COM; inside the game's process the ProgID lookup can fail
        // ("Invalid class string", seen under VODKA 2026-12-14), so iTunes.Application's fixed CLSID is the fallback.
        const ITUNES_CLSID: GUID = GUID::from_u128(0xdc0c2640_1415_4644_875c_6f4d769839ba);
        unsafe {
            let clsid = CLSIDFromProgID(&HSTRING::from("iTunes.Application")).unwrap_or(ITUNES_CLSID);
            let app: IDispatch = CoCreateInstance(&clsid, None, CLSCTX_LOCAL_SERVER)?;
            Ok(Some(Itunes { app }))
        }
    }

    pub fn snap(&self) -> windows::core::Result<Snap> {
        // ITPlayerState: 0 stopped, 1 playing, 2 fast forward, 3 rewind
        let state = get_i32(&self.app, "PlayerState")?;
        let mut s = Snap { playing: state != 0, title: String::new(), artist: String::new(), album: String::new(), track_no: -1 };
        if let Some(t) = get_obj(&self.app, "CurrentTrack")? {
            s.title = get_str(&t, "Name");
            s.artist = get_str(&t, "Artist");
            s.album = get_str(&t, "Album");
            s.track_no = get_i32(&t, "TrackNumber").unwrap_or(-1);
        }
        Ok(s)
    }

    pub fn play(&self) -> windows::core::Result<()> { invoke(&self.app, "Play", DISPATCH_METHOD, &mut []).map(|_| ()) }
    pub fn pause(&self) -> windows::core::Result<()> { invoke(&self.app, "Pause", DISPATCH_METHOD, &mut []).map(|_| ()) }
    pub fn next(&self) -> windows::core::Result<()> { invoke(&self.app, "NextTrack", DISPATCH_METHOD, &mut []).map(|_| ()) }
    pub fn previous(&self) -> windows::core::Result<()> { invoke(&self.app, "PreviousTrack", DISPATCH_METHOD, &mut []).map(|_| ()) }

    /// The current track's first artwork, saved to `path` (it keeps the picture's own format; the decoder reads any).
    /// False: no current track or no artwork.
    pub fn save_artwork(&self, path: &Path) -> windows::core::Result<bool> {
        let Some(t) = get_obj(&self.app, "CurrentTrack")? else { return Ok(false) };
        let Some(coll) = get_obj(&t, "Artwork")? else { return Ok(false) };
        if get_i32(&coll, "Count")? < 1 { return Ok(false); }
        let mut idx = [VARIANT::from(1i32)];
        let item = invoke(&coll, "Item", DISPATCH_PROPERTYGET, &mut idx)?;
        let Some(item) = to_disp(&item) else { return Ok(false) };
        let _ = std::fs::remove_file(path);
        let mut arg = [VARIANT::from(BSTR::from(path.to_string_lossy().as_ref()))];
        invoke(&item, "SaveArtworkToFile", DISPATCH_METHOD, &mut arg)?;
        Ok(path.exists())
    }
}

// ---- the helper: iTunes from a process of its own ----
//
// Inside the game's process the Store iTunes' packaged COM class is not found ("Class not registered", under VODKA
// 2026-12-14), so the link spawns `rundll32 <this dll>,vi_itunes <game pid>` (like inject.rs's exit guard), which talks
// to iTunes and trades plain files with the link next to the DLL: the state (what iTunes plays, every ~200 ms), the
// commands (play / pause / next / previous) and the current song's cover. One helper per game (named mutex); it ends
// with the game.

const STATE: &str = "vi_radio_itunes_state.txt";
const CMD: &str = "vi_radio_itunes_cmd.txt";
const COVER: &str = "vi_radio_itunes_cover.jpg";
/// The helper's state is older than this: it is gone (the link starts another).
const STALE_MS: u64 = 3000;

fn now_ms() -> u64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0) }
fn clean(s: &str) -> String { s.replace(['\t', '\r', '\n'], " ") }

/// What the helper last saw. `running`: iTunes is running; `cover`: the song key whose cover is in COVER ("" none).
#[derive(Default)]
pub struct Remote { pub running: bool, pub snap: Option<Snap>, pub cover: String }

impl Default for Snap { fn default() -> Self { Snap { playing: false, title: String::new(), artist: String::new(), album: String::new(), track_no: -1 } } }

fn render_state(r: &Remote) -> String {
    let s = r.snap.as_ref();
    format!("time\t{}\nrunning\t{}\nplaying\t{}\ntitle\t{}\nartist\t{}\nalbum\t{}\ntrack\t{}\ncover\t{}\n",
        now_ms(), r.running as u8, s.map_or(0, |s| s.playing as u8), clean(s.map_or("", |s| &s.title)),
        clean(s.map_or("", |s| &s.artist)), clean(s.map_or("", |s| &s.album)), s.map_or(-1, |s| s.track_no), clean(&r.cover))
}

/// The state file: None if missing, unreadable or stale.
fn parse_state(t: &str, now: u64) -> Option<Remote> {
    let mut m = std::collections::HashMap::new();
    for l in t.lines() { if let Some((k, v)) = l.split_once('\t') { m.insert(k, v); } }
    let time: u64 = m.get("time")?.parse().ok()?;
    if now.saturating_sub(time) > STALE_MS { return None; }
    let running = m.get("running") == Some(&"1");
    let s = |k: &str| m.get(k).map(|v| v.to_string()).unwrap_or_default();
    let snap = running.then(|| Snap { playing: m.get("playing") == Some(&"1"), title: s("title"), artist: s("artist"), album: s("album"),
                                      track_no: m.get("track").and_then(|v| v.parse().ok()).unwrap_or(-1) });
    Some(Remote { running, snap, cover: s("cover") })
}

/// The link's side (in the game).
pub struct Link { spawned_at: Option<std::time::Instant> }

impl Link {
    pub fn new() -> Self { Link { spawned_at: None } }

    /// The helper's latest state; starts the helper (again) when there is none.
    pub fn state(&mut self) -> Option<Remote> {
        let r = std::fs::read_to_string(crate::our_dir().join(STATE)).ok().and_then(|t| parse_state(&t, now_ms()));
        if r.is_none() && self.spawned_at.map_or(true, |t| t.elapsed() > std::time::Duration::from_secs(10)) {
            self.spawned_at = Some(std::time::Instant::now());
            spawn_helper();
        }
        r
    }

    /// A command for iTunes: play, pause, next, previous.
    pub fn send(&self, cmd: &str) {
        use std::io::Write;
        let r = std::fs::OpenOptions::new().create(true).append(true).open(crate::our_dir().join(CMD))
            .and_then(|mut f| writeln!(f, "{cmd}"));
        if let Err(e) = r { crate::log(&format!("itunes: command {cmd} not sent: {e}")); }
    }

    /// The cover file, if it holds `key`'s cover.
    pub fn cover_path(&self, r: &Remote, key: &str) -> Option<std::path::PathBuf> {
        (!r.cover.is_empty() && r.cover == clean(key)).then(|| crate::our_dir().join(COVER))
    }
}

/// Starts the helper through Explorer (the desktop's shell view, IShellDispatch2::ShellExecute): a process started by
/// the game inherits what keeps the game from iTunes' packaged COM class ("Class not registered" in a rundll32 the
/// game started, 2026-12-14), one Explorer starts does not.
fn shell_execute(file: &str, args: &str) -> windows::core::Result<()> {
    use windows::Win32::System::Variant::VARIANT as V;
    use windows::Win32::System::Com::{IServiceProvider, CLSCTX_ALL};
    use windows::Win32::UI::Shell::{
        IShellBrowser, IShellDispatch2, IShellFolderViewDual, IShellView, IShellWindows, ShellWindows, SID_STopLevelBrowser,
        CSIDL_DESKTOP, SVGIO_BACKGROUND, SWC_DESKTOP, SWFO_NEEDDISPATCH,
    };
    unsafe {
        let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL)?;
        let mut hwnd = 0i32;
        let disp = windows.FindWindowSW(&V::from(CSIDL_DESKTOP as i32), &V::default(), SWC_DESKTOP, &mut hwnd, SWFO_NEEDDISPATCH)?;
        let sp: IServiceProvider = disp.cast()?;
        let browser: IShellBrowser = sp.QueryService(&SID_STopLevelBrowser)?;
        let view: IShellView = browser.QueryActiveShellView()?;
        let bg: IDispatch = view.GetItemObject(SVGIO_BACKGROUND)?;
        let folder: IShellFolderViewDual = bg.cast()?;
        let shell: IShellDispatch2 = folder.Application()?.cast()?;
        shell.ShellExecute(&BSTR::from(file), &V::from(BSTR::from(args)), &V::from(BSTR::from("")), &V::from(BSTR::from("open")), &V::from(0i32))?;
    }
    Ok(())
}

fn spawn_helper() {
    let rundll = std::path::PathBuf::from(std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into())).join("System32").join("rundll32.exe");
    let args = format!("\"{}\",vi_itunes {}", crate::our_path().display(), std::process::id());
    match shell_execute(&rundll.to_string_lossy(), &args) {
        Ok(()) => { crate::log("itunes: helper started through Explorer"); return; }
        Err(e) => crate::log(&format!("itunes: helper not started through Explorer ({e}); starting it from the game")),
    }
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    let rundll = std::path::PathBuf::from(std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into())).join("System32").join("rundll32.exe");
    let args = format!("\"{}\",vi_itunes {}", crate::our_path().display(), std::process::id());
    let spawn = |flags: u32| std::process::Command::new(&rundll).raw_arg(&args).creation_flags(flags)
        .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn();
    match spawn(CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB).or_else(|_| spawn(CREATE_NO_WINDOW)) {
        Ok(c) => crate::log(&format!("itunes: helper started (pid {})", c.id())),
        Err(e) => crate::log(&format!("itunes: helper could not start: {e}")),
    }
}

/// rundll32 entry (the helper's process, not the game's): iTunes over COM until the game ends.
#[no_mangle]
pub unsafe extern "system" fn vi_itunes(_hwnd: usize, _hinst: usize, cmd: *const u8, _show: i32) {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{CreateMutexW, OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
    if cmd.is_null() { return; }
    let line = std::ffi::CStr::from_ptr(cmd as *const std::ffi::c_char).to_string_lossy().into_owned();
    let Ok(pid) = line.trim().parse::<u32>() else { return };
    let name: Vec<u16> = format!("Local\\vi_radio_itunes_{pid}").encode_utf16().chain(Some(0)).collect();
    let m = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
    if m.is_null() || GetLastError() == ERROR_ALREADY_EXISTS { return; }
    let game = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
    if game.is_null() { CloseHandle(m); return; }
    let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
    crate::log(&format!("itunes: helper running for game {pid}"));
    let dir = crate::our_dir();
    let (state, cmds, taking, cover, cover_tmp) = (dir.join(STATE), dir.join(CMD), dir.join("vi_radio_itunes_cmd.taking"),
                                                   dir.join(COVER), dir.join("vi_radio_itunes_cover.tmp.jpg"));
    let _ = std::fs::remove_file(&cmds); // commands from an earlier game
    let mut cover_key = String::new();
    let mut cover_tries = 0u32;
    let mut last_err = String::new();
    while WaitForSingleObject(game, 200) == WAIT_TIMEOUT {
        let r: windows::core::Result<Remote> = (|| {
            let Some(it) = Itunes::connect()? else {
                let _ = std::fs::remove_file(&cmds);
                return Ok(Remote::default());
            };
            // the commands sent since the last look: taken by renaming, so a line the link appends meanwhile is kept
            if std::fs::rename(&cmds, &taking).is_ok() {
                for c in std::fs::read_to_string(&taking).unwrap_or_default().lines() {
                    let res = match c.trim() { "play" => it.play(), "pause" => it.pause(), "next" => it.next(),
                                               "previous" => it.previous(), _ => Ok(()) };
                    if let Err(e) = res { crate::log(&format!("itunes: {c} failed: {e}")); }
                }
                let _ = std::fs::remove_file(&taking);
            }
            let snap = it.snap()?;
            // the cover, once per song (a few tries: iTunes can lag behind a new song's title)
            let key = crate::loud::key(&snap.title, &snap.artist, &snap.album);
            if !snap.title.is_empty() && clean(&key) != cover_key && cover_tries < 5 {
                cover_tries += 1;
                if it.save_artwork(&cover_tmp).unwrap_or(false) && std::fs::rename(&cover_tmp, &cover).is_ok() {
                    cover_key = clean(&key);
                    cover_tries = 0;
                }
            } else if clean(&key) == cover_key { cover_tries = 0; }
            let cover = if clean(&key) == cover_key { cover_key.clone() } else { String::new() };
            Ok(Remote { running: true, snap: Some(snap), cover })
        })();
        let r = match r {
            Ok(r) => r,
            Err(e) => {
                let s = format!("{e}");
                if s != last_err { crate::log(&format!("itunes: helper: {s}")); last_err = s; }
                Remote::default()
            }
        };
        let tmp = state.with_extension("txt.tmp");
        if std::fs::write(&tmp, render_state(&r)).is_ok() { let _ = std::fs::rename(&tmp, &state); }
    }
    let _ = std::fs::remove_file(&state);
    crate::log(&format!("itunes: helper done (game {pid} ended)"));
    CloseHandle(game);
    CloseHandle(m);
}

#[cfg(test)]
mod helper_tests {
    use super::*;
    /// VI_SHELL_ARGS="<rundll32 args>" cargo test --lib helper_tests::through_explorer -- --ignored
    #[test]
    #[ignore]
    fn through_explorer() {
        unsafe { let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED); }
        let args = std::env::var("VI_SHELL_ARGS").unwrap();
        shell_execute(r"C:\Windows\System32\rundll32.exe", &args).unwrap();
    }
    #[test]
    fn state_round_trip() {
        let r = Remote { running: true, snap: Some(Snap { playing: true, title: "A\tB".into(), artist: "C".into(), album: "D".into(), track_no: 3 }),
                         cover: "k".into() };
        let t = render_state(&r);
        let back = parse_state(&t, now_ms()).unwrap();
        let s = back.snap.unwrap();
        assert!(back.running && s.playing && s.title == "A B" && s.artist == "C" && s.album == "D" && s.track_no == 3 && back.cover == "k");
        assert!(parse_state(&t, now_ms() + STALE_MS + 1).is_none(), "a stale state is no state");
        let off = parse_state(&render_state(&Remote::default()), now_ms()).unwrap();
        assert!(!off.running && off.snap.is_none());
    }
}

/// Live check (not in the game; iTunes running): cargo test --lib itunes::live -- --ignored --nocapture
#[cfg(test)]
mod live {
    #[test]
    #[ignore]
    fn current_song() {
        unsafe { let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED); }
        let Some(it) = super::Itunes::connect().unwrap() else { println!("iTunes not running"); return };
        let s = it.snap().unwrap();
        println!("playing={} title={:?} artist={:?} album={:?} track={}", s.playing, s.title, s.artist, s.album, s.track_no);
        let p = std::env::temp_dir().join("vi_radio_itunes_art_test");
        println!("artwork saved: {:?} ({} bytes)", it.save_artwork(&p), std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0));
    }
}
