//! The keys the shell answers instead of Windows. The hook has a thread to itself: whatever the
//! rest of the program does, typing stays immediate.
use crate::Post;
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use windows::core::BOOL;
use windows::Win32::Foundation::*;
use windows::Win32::Globalization::{GetLocaleInfoW, LOCALE_SISO639LANGNAME, LOCALE_SLOCALIZEDDISPLAYNAME};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Threading::*;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{IVirtualDesktopManager, VirtualDesktopManager};
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Key {
    /// The Windows key on its own.
    Win,
    /// Win+1…9, counted from 0; with Shift: a new window.
    App(usize, bool),
    Quick,
    Tray,
    Search,
    /// Win+V: what was copied.
    Clips,
    /// Alt+Tab pressed; true goes backwards.
    Switch(bool),
    /// Alt released: go to the chosen window.
    SwitchDone,
    /// A key pressed while the switcher is open.
    SwitchKey(u16),
    VolumeUp,
    VolumeDown,
    Mute,
    /// A keyboard layout shortcut was pressed; re-check active input language shortly.
    InputLang,
}

/// Active keyboard input language of the foreground window.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InputLang {
    /// Short uppercase ISO-639 code, e.g. `"TH"` or `"EN"`.
    pub code: String,
    /// Localized display name, e.g. `"Thai (Thailand)"`.
    pub name: String,
    /// True when more than one keyboard layout is installed in this session.
    pub multiple: bool,
}

/// Virtual desktop shortcuts handed back to Windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Desktop {
    TaskView,
    Prev,
    Next,
    New,
    Close,
}

/// One Windows virtual desktop read from the user's Explorer registry key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VirtualDesktop {
    pub id: String,
    /// Custom name set by the user, or empty for the default numbered label.
    pub name: String,
    pub active: bool,
}

pub static WIN: AtomicBool = AtomicBool::new(false);
pub static ALT_TAB: AtomicBool = AtomicBool::new(false);
pub static VOLUME: AtomicBool = AtomicBool::new(false);
pub static CLIPS: AtomicBool = AtomicBool::new(false);
/// Set by the shell while the window switcher is open.
pub static SWITCHING: AtomicBool = AtomicBool::new(false);
static THREAD: AtomicU32 = AtomicU32::new(0);
/// When keys for a screenshot were pressed last, in milliseconds since the start of Windows; 0 for never.
static SNIP: AtomicU64 = AtomicU64::new(0);

/// Seconds since keys for a screenshot were pressed: Print Screen or Win+Shift+S.
pub fn since_snip() -> Option<u64> {
    let t = SNIP.load(Relaxed);
    (t != 0).then(|| unsafe { GetTickCount64() }.saturating_sub(t) / 1000)
}

/// What to do with one key event. No system calls, so it can be tested.
#[derive(Debug)]
struct Machine {
    win: bool,
    /// Something else was pressed while Win was down, and Windows saw it.
    used: bool,
    /// Something was pressed and we kept it, so Windows thinks Win was pressed alone.
    kept: bool,
    alt: bool,
    shift: bool,
    alt_kept: bool,
    down: [bool; 256],
    /// Keys whose press never got to Windows.
    eaten: [bool; 256],
}
impl Default for Machine {
    fn default() -> Self {
        Self { win: false, used: false, kept: false, alt: false, shift: false, alt_kept: false, down: [false; 256], eaten: [false; 256] }
    }
}
#[derive(Debug, PartialEq, Default)]
struct Verdict {
    swallow: bool,
    /// Slip a meaningless key in, so that releasing Win or Alt does not count as pressing it alone.
    mask: bool,
    key: Option<Key>,
}
struct On {
    win: bool,
    alt_tab: bool,
    volume: bool,
    clips: bool,
    switching: bool,
}

/// The modifiers as Windows sees them.
struct Held {
    win: bool,
    alt: bool,
    shift: bool,
    ctrl: bool,
}

impl Machine {
    /// Some releases never arrive: after Win+L they go to the lock screen, and a program
    /// running as administrator keeps its keys to itself. Without this the letters typed next
    /// would be taken for shortcuts.
    fn agree(&mut self, vk: u16, h: Held) {
        if matches!(VIRTUAL_KEY(vk), VK_LWIN | VK_RWIN | VK_LMENU | VK_RMENU | VK_MENU | VK_LSHIFT | VK_RSHIFT | VK_SHIFT | VK_LCONTROL | VK_RCONTROL) {
            // These change with this very event.
            return;
        }
        self.win &= h.win;
        self.alt &= h.alt;
        self.shift &= h.shift;
        if !h.ctrl {
            self.down[VK_LCONTROL.0 as usize] = false;
            self.down[VK_RCONTROL.0 as usize] = false;
        }
        if !h.win {
            self.down[VK_LWIN.0 as usize] = false;
            self.down[VK_RWIN.0 as usize] = false;
        }
    }
    /// A release has to go where the press went. If Windows saw one and not the other, the key
    /// would stay down for every program.
    fn step(&mut self, vk: u16, down: bool, on: &On) -> Verdict {
        let i = vk as usize & 255;
        let was = std::mem::replace(&mut self.down[i], down);
        let mut out = self.decide(vk, down, was, on);
        if !down {
            out.swallow = std::mem::take(&mut self.eaten[i]);
        } else if !out.swallow {
            self.eaten[i] = false;
        } else if !was {
            self.eaten[i] = true;
        }
        out
    }
    fn decide(&mut self, vk: u16, down: bool, was: bool, on: &On) -> Verdict {
        let v = VIRTUAL_KEY(vk);
        let mut out = Verdict::default();
        match v {
            VK_LWIN | VK_RWIN => {
                if down {
                    if !was {
                        (self.win, self.used, self.kept) = (true, false, false);
                    }
                } else {
                    self.win = false;
                    if !self.used && (on.win || self.kept) {
                        out.mask = true;
                        if !self.kept {
                            out.key = Some(Key::Win);
                        }
                    }
                }
                return out;
            }
            VK_LMENU | VK_RMENU | VK_MENU => {
                if !down {
                    if on.switching {
                        out.key = Some(Key::SwitchDone);
                    }
                    out.mask = std::mem::take(&mut self.alt_kept);
                }
                self.alt = down;
                if self.win {
                    self.used = true;
                }
                return out;
            }
            VK_LSHIFT | VK_RSHIFT | VK_SHIFT => {
                self.shift = down;
                return out;
            }
            VK_LCONTROL | VK_RCONTROL | VK_CONTROL => {
                self.used |= self.win && down;
                return out;
            }
            _ => {}
        }
        if on.volume && !self.win {
            let k = match v {
                VK_VOLUME_UP => Some(Key::VolumeUp),
                VK_VOLUME_DOWN => Some(Key::VolumeDown),
                VK_VOLUME_MUTE => Some(Key::Mute),
                _ => None,
            };
            if let Some(k) = k {
                return Verdict { swallow: true, mask: false, key: (down && !(was && k == Key::Mute)).then_some(k) };
            }
        }
        if v == VK_TAB && self.alt && !self.win && on.alt_tab {
            self.alt_kept = true;
            return Verdict { swallow: true, mask: false, key: down.then_some(Key::Switch(self.shift)) };
        }
        if on.switching && self.alt {
            self.alt_kept = true;
            return Verdict { swallow: true, mask: false, key: down.then_some(Key::SwitchKey(vk)) };
        }
        if self.win {
            if !self.alt && !self.down[VK_LCONTROL.0 as usize] && !self.down[VK_RCONTROL.0 as usize] {
                let k = match vk {
                    0x56 if on.clips && !self.shift => Some(Key::Clips),
                    _ if !on.win => None,
                    0x31..=0x39 => Some(Key::App(vk as usize - 0x31, self.shift)),
                    0x41 if !self.shift => Some(Key::Quick),
                    0x42 if !self.shift => Some(Key::Tray),
                    // Win+Shift+S is a screenshot and stays with Windows.
                    0x53 | 0x51 if !self.shift => Some(Key::Search),
                    _ => None,
                };
                if let Some(k) = k {
                    self.kept = true;
                    return Verdict { swallow: true, mask: false, key: (down && !was).then_some(k) };
                }
            }
            if down {
                self.used = true;
            }
        }
        out
    }
}

thread_local! {
    static STATE: RefCell<(Machine, Option<Post<Key>>)> = RefCell::new((Machine::default(), None));
}

const OURS: usize = 0x534d_4f4f;

fn mask_key() {
    const NOTHING: VIRTUAL_KEY = VIRTUAL_KEY(0xE8);
    unsafe {
        SendInput(&[press(NOTHING, false), press(NOTHING, true)], size_of::<INPUT>() as i32);
    }
}

fn press_ext(v: VIRTUAL_KEY, up: bool, ext: bool) -> INPUT {
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    if ext {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: v, dwFlags: flags, dwExtraInfo: OURS, ..Default::default() } } }
}

fn press(v: VIRTUAL_KEY, up: bool) -> INPUT {
    press_ext(v, up, false)
}
fn is_task_view_open() -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return false;
        }
        let mut buf = [0u16; 64];
        let n = GetClassNameW(fg, &mut buf) as usize;
        let cls = String::from_utf16_lossy(&buf[..n]);
        cls == "XamlExplorerHostIslandWindow" || cls == "MultitaskingViewFrame"
    }
}

/// Ask Explorer's own Task View button to toggle via UI Automation, matching a mouse click on the
/// Windows taskbar (no keyboard-focus rectangle around Desktop 1). Returns `true` only once Task
/// View is confirmed open, so the caller can safely fall back to `Win+Tab` otherwise.
fn toggle_explorer_task_view() -> bool {
    unsafe {
        let Some(bar) = crate::taskbar::explorer_bars().into_iter().next() else { return false };
        let uninit = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let opened = (|| -> windows::core::Result<bool> {
            let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_ALL)?;
            let root = uia.ElementFromHandle(bar)?;
            let cond = uia.CreatePropertyCondition(UIA_AutomationIdPropertyId, &VARIANT::from("TaskViewButton"))?;
            let btn = root.FindFirst(TreeScope_Descendants, &cond)?;
            if let Ok(toggle) = btn.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) {
                let before = toggle.CurrentToggleState().ok();
                toggle.Toggle()?;
                for _ in 0..9 {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                    if is_task_view_open() || toggle.CurrentToggleState().ok() != before {
                        return Ok(true);
                    }
                }
                return Ok(false);
            }
            if let Ok(invoke) = btn.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) {
                invoke.Invoke()?;
                for _ in 0..9 {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                    if is_task_view_open() {
                        return Ok(true);
                    }
                }
            }
            Ok(false)
        })()
        .unwrap_or(false);
        if uninit {
            CoUninitialize();
        }
        opened
    }
}

/// Trigger Windows' own Task View or virtual desktop shortcuts without re-entering our hook.
pub fn desktop(d: Desktop) {
    if d == Desktop::TaskView {
        crate::util::thread("task-view", || {
            if !toggle_explorer_task_view() {
                let seq = [press_ext(VK_LWIN, false, true), press(VK_TAB, false), press(VK_TAB, true), press_ext(VK_LWIN, true, true)];
                unsafe {
                    SendInput(&seq, size_of::<INPUT>() as i32);
                }
            }
        });
        return;
    }
    let seq: &[INPUT] = match d {
        Desktop::TaskView => unreachable!(),
        Desktop::Prev => {
            &[press(VK_LCONTROL, false), press_ext(VK_LWIN, false, true), press_ext(VK_LEFT, false, true), press_ext(VK_LEFT, true, true), press_ext(VK_LWIN, true, true), press(VK_LCONTROL, true)]
        }
        Desktop::Next => {
            &[press(VK_LCONTROL, false), press_ext(VK_LWIN, false, true), press_ext(VK_RIGHT, false, true), press_ext(VK_RIGHT, true, true), press_ext(VK_LWIN, true, true), press(VK_LCONTROL, true)]
        }
        Desktop::New => &[press(VK_LCONTROL, false), press_ext(VK_LWIN, false, true), press(VK_D, false), press(VK_D, true), press_ext(VK_LWIN, true, true), press(VK_LCONTROL, true)],
        Desktop::Close => &[press(VK_LCONTROL, false), press_ext(VK_LWIN, false, true), press(VK_F4, false), press(VK_F4, true), press_ext(VK_LWIN, true, true), press(VK_LCONTROL, true)],
    };
    unsafe {
        SendInput(seq, size_of::<INPUT>() as i32);
    }
}

fn parse_guids(bytes: &[u8]) -> Vec<[u8; 16]> {
    bytes.as_chunks::<16>().0.to_vec()
}

fn guid_bytes(g: windows::core::GUID) -> [u8; 16] {
    let mut b = [0u8; 16];
    b[0..4].copy_from_slice(&g.data1.to_le_bytes());
    b[4..6].copy_from_slice(&g.data2.to_le_bytes());
    b[6..8].copy_from_slice(&g.data3.to_le_bytes());
    b[8..16].copy_from_slice(&g.data4);
    b
}

fn format_guid(b: &[u8; 16]) -> String {
    let d1 = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let d2 = u16::from_le_bytes([b[4], b[5]]);
    let d3 = u16::from_le_bytes([b[6], b[7]]);
    format!("{{{d1:08X}-{d2:04X}-{d3:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}", b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15])
}

/// Choose the active desktop index from live COM observations and the registry fallback.
fn resolve_active(ids: &[[u8; 16]], live_active: Option<[u8; 16]>, inactive: &[[u8; 16]], reg_cur: Option<&[u8]>) -> usize {
    if let Some(id) = live_active {
        if let Some(i) = ids.iter().position(|x| *x == id) {
            return i;
        }
    }
    if let Some(cur) = reg_cur {
        if let Some(i) = ids.iter().position(|x| x.as_slice() == cur) {
            if !inactive.contains(&ids[i]) {
                return i;
            }
        }
    }
    ids.iter().position(|x| !inactive.contains(x)).unwrap_or(0)
}

/// Ask Windows' public `IVirtualDesktopManager` which desktops own visible windows on or off the active desktop.
fn probe_desktops(ids: &[[u8; 16]]) -> (Option<[u8; 16]>, Vec<[u8; 16]>) {
    unsafe extern "system" fn collect(h: HWND, p: LPARAM) -> BOOL {
        unsafe {
            if IsWindowVisible(h).as_bool() && (GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0) == 0 {
                let mut pid = 0;
                GetWindowThreadProcessId(h, Some(&mut pid));
                if pid != GetCurrentProcessId() {
                    (*(p.0 as *mut Vec<HWND>)).push(h);
                }
            }
        }
        BOOL(1)
    }
    let mut active = None;
    let mut inactive = Vec::new();
    unsafe {
        let uninit = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        if let Ok(vdm) = CoCreateInstance::<_, IVirtualDesktopManager>(&VirtualDesktopManager, None, CLSCTX_ALL) {
            let mut hwnds = Vec::new();
            let fg = GetForegroundWindow();
            if !fg.0.is_null() {
                hwnds.push(fg);
            }
            let _ = EnumWindows(Some(collect), LPARAM(&mut hwnds as *mut _ as isize));
            for h in hwnds {
                let Ok(g) = vdm.GetWindowDesktopId(h) else { continue };
                if g == windows::core::GUID::zeroed() {
                    continue;
                }
                let b = guid_bytes(g);
                if !ids.contains(&b) {
                    continue;
                }
                if let Ok(on_cur) = vdm.IsWindowOnCurrentVirtualDesktop(h) {
                    if on_cur.as_bool() {
                        active = Some(b);
                        break;
                    } else if !inactive.contains(&b) {
                        inactive.push(b);
                    }
                }
            }
        }
        if uninit {
            CoUninitialize();
        }
    }
    (active, inactive)
}

/// All virtual desktops in order, with whichever one is currently active.
pub fn list_desktops() -> Vec<VirtualDesktop> {
    use windows::Win32::System::Registry::HKEY_CURRENT_USER;
    const BASE: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\VirtualDesktops";
    let ids = crate::util::reg_bytes(HKEY_CURRENT_USER, BASE, "VirtualDesktopIDs").map(|b| parse_guids(&b)).unwrap_or_default();
    if ids.is_empty() {
        return vec![VirtualDesktop { id: String::new(), name: String::new(), active: true }];
    }
    let cur = crate::util::reg_bytes(HKEY_CURRENT_USER, BASE, "CurrentVirtualDesktop").filter(|b| b.len() == 16);
    let (live_active, inactive) = probe_desktops(&ids);
    let active_idx = resolve_active(&ids, live_active, &inactive, cur.as_deref());
    ids.iter()
        .enumerate()
        .map(|(i, g)| {
            let id = format_guid(g);
            let name = crate::util::reg_text(HKEY_CURRENT_USER, &format!(r"{BASE}\Desktops\{id}"), "Name").unwrap_or_default().trim().to_string();
            VirtualDesktop { id, name, active: i == active_idx }
        })
        .collect()
}

/// Move `steps` virtual desktops to the right (positive) or left (negative) without blocking the UI thread.
pub fn switch_desktop(steps: isize) {
    if steps == 0 {
        return;
    }
    let dir = if steps > 0 { Desktop::Next } else { Desktop::Prev };
    let count = steps.unsigned_abs();
    if count == 1 {
        desktop(dir);
        return;
    }
    crate::util::thread("desktop", move || {
        for i in 0..count {
            if i > 0 {
                std::thread::sleep(std::time::Duration::from_millis(40));
            }
            desktop(dir);
        }
    });
}

/// Switch to `target` (if needed) and close that virtual desktop.
pub fn close_desktop(target: usize) {
    crate::util::thread("desktop-close", move || {
        let list = list_desktops();
        if list.len() <= 1 || target >= list.len() {
            return;
        }
        let cur = list.iter().position(|d| d.active).unwrap_or(0);
        let diff = target as isize - cur as isize;
        let dir = if diff > 0 { Desktop::Next } else { Desktop::Prev };
        for i in 0..diff.unsigned_abs() {
            if i > 0 {
                std::thread::sleep(std::time::Duration::from_millis(40));
            }
            desktop(dir);
        }
        if diff != 0 {
            std::thread::sleep(std::time::Duration::from_millis(90));
        }
        desktop(Desktop::Close);
    });
}
/// Press Ctrl+V for the user.
pub fn paste() {
    unsafe {
        SendInput(&[press(VK_CONTROL, false), press(VK_V, false), press(VK_V, true), press(VK_CONTROL, true)], size_of::<INPUT>() as i32);
    }
}

fn fallback_lang_code(lang_id: u16) -> &'static str {
    match lang_id & 0x3ff {
        0x1e => "TH",
        0x09 => "EN",
        0x15 => "PL",
        0x11 => "JA",
        0x12 => "KO",
        0x04 => "ZH",
        0x07 => "DE",
        0x0c => "FR",
        0x0a => "ES",
        _ => "",
    }
}

fn locale_info(lang_id: u32, kind: u32) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetLocaleInfoW(lang_id, kind, Some(&mut buf)) };
    if n <= 1 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..(n as usize - 1)])
}

/// Read the active keyboard input language for the currently focused window.
pub fn input_language() -> InputLang {
    unsafe {
        let count = GetKeyboardLayoutList(None);
        let mut gti = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        let target = if GetGUIThreadInfo(0, &mut gti).is_ok() && !gti.hwndFocus.is_invalid() { gti.hwndFocus } else { GetForegroundWindow() };
        let tid = if !target.is_invalid() { GetWindowThreadProcessId(target, None) } else { 0 };
        let hkl = GetKeyboardLayout(tid);
        let lang_id = (hkl.0 as usize & 0xffff) as u32;
        if lang_id == 0 {
            return InputLang { code: String::new(), name: String::new(), multiple: count > 1 };
        }
        let mut code = locale_info(lang_id, LOCALE_SISO639LANGNAME).to_ascii_uppercase();
        if code.is_empty() {
            code = fallback_lang_code(lang_id as u16).to_string();
        }
        let name = locale_info(lang_id, LOCALE_SLOCALIZEDDISPLAYNAME);
        InputLang { code, name, multiple: count > 1 }
    }
}

/// Ask Windows to cycle to the next keyboard input language via Win+Space.
pub fn switch_input_language() {
    let seq = [press_ext(VK_LWIN, false, true), press(VK_SPACE, false), press(VK_SPACE, true), press_ext(VK_LWIN, true, true)];
    unsafe {
        SendInput(&seq, size_of::<INPUT>() as i32);
    }
}

/// Toggle "Show desktop" (minimise all windows or restore them together) via Win+D.
pub fn show_desktop() {
    let seq = [press_ext(VK_LWIN, false, true), press(VK_D, false), press(VK_D, true), press_ext(VK_LWIN, true, true)];
    unsafe {
        SendInput(&seq, size_of::<INPUT>() as i32);
    }
}

fn is_lang_switch_key(vk: VIRTUAL_KEY, down: bool, win: bool, alt: bool, ctrl: bool, shift: bool) -> bool {
    if vk == VK_OEM_3 {
        return !down;
    }
    if vk == VK_SPACE && win {
        return down;
    }
    let is_shift = matches!(vk, VK_SHIFT | VK_LSHIFT | VK_RSHIFT);
    let is_alt_or_ctrl = matches!(vk, VK_MENU | VK_LMENU | VK_RMENU | VK_CONTROL | VK_LCONTROL | VK_RCONTROL);
    !down && ((is_shift && (alt || ctrl)) || (is_alt_or_ctrl && shift))
}
/// Is something held down that would turn Ctrl+V into something else, or Enter, which would repeat?
pub fn busy() -> bool {
    [VK_LWIN, VK_RWIN, VK_SHIFT, VK_CONTROL, VK_MENU, VK_RETURN, VK_V].iter().any(|k| unsafe { GetAsyncKeyState(k.0 as i32) } < 0)
}

unsafe extern "system" fn hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        if code == HC_ACTION as i32 {
            let k = &*(l.0 as *const KBDLLHOOKSTRUCT);
            if k.dwExtraInfo != OURS {
                let down = matches!(w.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
                let on = On { win: WIN.load(Relaxed), alt_tab: ALT_TAB.load(Relaxed), volume: VOLUME.load(Relaxed), clips: CLIPS.load(Relaxed), switching: SWITCHING.load(Relaxed) };
                let v = STATE.with_borrow_mut(|(m, post)| {
                    let held = |v: VIRTUAL_KEY| GetAsyncKeyState(v.0 as i32) < 0;
                    let v = VIRTUAL_KEY(k.vkCode as u16);
                    let (w_held, a_held, s_held, c_held) = (held(VK_LWIN) || held(VK_RWIN), held(VK_MENU), held(VK_SHIFT), held(VK_CONTROL));
                    if v == VK_SNAPSHOT || down && v == VK_S && s_held && w_held {
                        SNIP.store(GetTickCount64(), Relaxed);
                    }
                    if is_lang_switch_key(v, down, w_held, a_held, c_held, s_held) {
                        if let Some(p) = post.as_ref() {
                            p(Key::InputLang);
                        }
                    }
                    m.agree(k.vkCode as u16, Held { win: w_held, alt: a_held, shift: s_held, ctrl: c_held });
                    if on.switching && !m.alt && !held(VK_MENU) {
                        // Alt was released where we could not see it.
                        SWITCHING.store(false, Relaxed);
                        if let Some(p) = post.as_ref() {
                            p(Key::SwitchDone);
                        }
                    }
                    let v = m.step(k.vkCode as u16, down, &on);
                    if let (Some(key), Some(p)) = (v.key, post.as_ref()) {
                        // Before the shell gets to it, so the next key already goes to the switcher.
                        if matches!(key, Key::Switch(_)) {
                            SWITCHING.store(true, Relaxed);
                        }
                        p(key);
                    }
                    v
                });
                if v.mask {
                    mask_key();
                }
                if v.swallow {
                    return LRESULT(1);
                }
            }
        }
        CallNextHookEx(None, code, w, l)
    }
}

/// Install the hook. Does nothing if it is already there.
pub fn start(post: Post<Key>) {
    if THREAD.load(Relaxed) != 0 {
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    crate::util::thread("keys", move || unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
        STATE.set((Machine::default(), Some(post)));
        let h = SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), None, 0);
        THREAD.store(GetCurrentThreadId(), Relaxed);
        let _ = tx.send(());
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {}
        if let Ok(h) = h {
            let _ = UnhookWindowsHookEx(h);
        }
        THREAD.store(0, Relaxed);
    });
    let _ = rx.recv_timeout(std::time::Duration::from_secs(2));
}
/// Remove the hook entirely, for example while a game runs.
pub fn stop() {
    let t = THREAD.load(Relaxed);
    if t != 0 {
        unsafe {
            let _ = PostThreadMessageW(t, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        for _ in 0..50 {
            if THREAD.load(Relaxed) == 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        SWITCHING.store(false, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const ALL: On = On { win: true, alt_tab: true, volume: true, clips: true, switching: false };
    fn run(m: &mut Machine, on: &On, keys: &[(u16, bool)]) -> Vec<Verdict> {
        keys.iter().map(|k| m.step(k.0, k.1, on)).collect()
    }
    const LWIN: u16 = VK_LWIN.0;
    const ALT: u16 = VK_LMENU.0;
    const TAB: u16 = VK_TAB.0;

    #[test]
    fn win_alone_opens_start_and_hides_it_from_windows() {
        let v = run(&mut Machine::default(), &ALL, &[(LWIN, true), (LWIN, true), (LWIN, false)]);
        assert_eq!(v[2], Verdict { swallow: false, mask: true, key: Some(Key::Win) });
        assert!(v.iter().all(|v| !v.swallow));
    }
    #[test]
    fn windows_shortcuts_stay_with_windows() {
        // Win+E, Win+Shift+S
        for keys in [&[(LWIN, true), (0x45, true), (0x45, false), (LWIN, false)][..], &[(LWIN, true), (VK_LSHIFT.0, true), (0x53, true), (0x53, false), (VK_LSHIFT.0, false), (LWIN, false)]] {
            assert!(run(&mut Machine::default(), &ALL, keys).iter().all(|v| *v == Verdict::default()));
        }
    }
    #[test]
    fn numbered_apps() {
        let v = run(&mut Machine::default(), &ALL, &[(LWIN, true), (0x33, true), (0x33, true), (0x33, false), (LWIN, false)]);
        assert_eq!(v[1], Verdict { swallow: true, mask: false, key: Some(Key::App(2, false)) });
        assert_eq!(v[2], Verdict { swallow: true, ..Default::default() }, "holding the key does not repeat");
        assert_eq!(v[4], Verdict { swallow: false, mask: true, key: None }, "start must not open afterwards");
    }
    #[test]
    fn what_was_copied() {
        const V: u16 = 0x56;
        let press = [(LWIN, true), (V, true), (V, true), (V, false), (LWIN, false)];
        // With and without the Windows key itself; neither opens the Start menu of Windows afterwards.
        for on in [ALL, On { win: false, ..ALL }] {
            let v = run(&mut Machine::default(), &on, &press);
            assert_eq!(v[1], Verdict { swallow: true, mask: false, key: Some(Key::Clips) });
            assert_eq!((v[2].key, v[2].swallow, v[3].swallow), (None, true, true));
            assert_eq!(v[4], Verdict { swallow: false, mask: true, key: None });
        }
        // Otherwise the list of Windows opens, and Win+Shift+V is somebody else's.
        for (on, keys) in [(On { clips: false, ..ALL }, &press[..]), (ALL, &[(LWIN, true), (VK_LSHIFT.0, true), (V, true), (V, false)])] {
            assert!(run(&mut Machine::default(), &on, keys).iter().all(|v| *v == Verdict::default()));
        }
        // Nothing else is touched when only this is on.
        let v = run(&mut Machine::default(), &On { win: false, ..ALL }, &[(LWIN, true), (0x33, true), (0x33, false), (LWIN, false)]);
        assert!(v.iter().all(|v| *v == Verdict::default()));
    }
    #[test]
    fn alt_tab() {
        let mut m = Machine::default();
        let v = run(&mut m, &ALL, &[(ALT, true), (TAB, true)]);
        assert_eq!(v[1].key, Some(Key::Switch(false)));
        let on = On { switching: true, ..ALL };
        let v = run(&mut m, &on, &[(TAB, false), (0x31, true), (ALT, false)]);
        assert_eq!(v[1], Verdict { swallow: true, mask: false, key: Some(Key::SwitchKey(0x31)) });
        assert_eq!(v[2], Verdict { swallow: false, mask: true, key: Some(Key::SwitchDone) });
    }
    #[test]
    fn releases_follow_their_presses() {
        const CTRL: u16 = VK_LCONTROL.0;
        const W: u16 = 0x57;
        let mut m = Machine::default();
        // AltGr is Ctrl and Alt together; W was held before.
        run(&mut m, &ALL, &[(W, true), (CTRL, true), (VK_RMENU.0, true), (TAB, true)]);
        let on = On { switching: true, ..ALL };
        let v = run(&mut m, &on, &[(W, true), (W, false), (CTRL, false), (TAB, false), (0x31, true), (VK_RMENU.0, false)]);
        assert!(v[0].swallow, "repeats belong to the switcher");
        assert!(!v[1].swallow && !v[2].swallow, "Windows saw these go down");
        assert!(v[3].swallow, "and this one it did not");
        assert!(run(&mut m, &ALL, &[(0x31, false)])[0].swallow, "even when the switcher is gone");
        // Win+3, and Win is let go first: what repeats now is typed.
        let v = run(&mut m, &ALL, &[(LWIN, true), (0x33, true), (LWIN, false), (0x33, true), (0x33, false)]);
        assert!(v[1].swallow && !v[3].swallow && !v[4].swallow);
    }
    #[test]
    fn a_release_that_never_came() {
        let mut m = Machine::default();
        // Win+L; Win is let go on the lock screen.
        run(&mut m, &ALL, &[(LWIN, true), (0x4C, true)]);
        m.agree(0x41, Held { win: false, alt: false, shift: false, ctrl: false });
        assert_eq!(m.step(0x41, true, &ALL), Verdict::default(), "just the letter a");
    }
    #[test]
    fn everything_off_changes_nothing() {
        let off = On { win: false, alt_tab: false, volume: false, clips: false, switching: false };
        let v = run(&mut Machine::default(), &off, &[(LWIN, true), (0x31, true), (0x56, true), (LWIN, false), (ALT, true), (TAB, true), (ALT, false), (VK_VOLUME_UP.0, true)]);
        assert!(v.iter().all(|v| *v == Verdict::default()));
    }
    #[test]
    fn virtual_desktop_guids_decode_in_windows_order() {
        let a: [u8; 16] = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f, 0x10];
        let b: [u8; 16] = [0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b, 0x1c, 0x1d, 0x1e, 0x1f, 0x20];
        assert_eq!(format_guid(&a), "{04030201-0605-0807-090A-0B0C0D0E0F10}");
        let mut two = Vec::from(a);
        two.extend_from_slice(&b);
        two.push(0xff); // trailing stray byte ignored
        assert_eq!(parse_guids(&two).len(), 2);
        let ids = [a, b];
        // Live COM wins over a stale registry value.
        assert_eq!(resolve_active(&ids, Some(b), &[], Some(&a)), 1);
        // Empty Desktop 2 with stale registry still pointing at inactive Desktop 1 picks Desktop 2.
        assert_eq!(resolve_active(&ids, None, &[a], Some(&a)), 1);
        // Fresh registry works when no windows rule it out.
        assert_eq!(resolve_active(&ids, None, &[], Some(&b)), 1);
    }
}
