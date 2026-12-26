//! Our own window on Windows: rounded corners and remembering where it was.
//! - Windows 11 rounds the corners of the window itself (`DWMWA_WINDOW_CORNER_PREFERENCE`).
//! - Windows 10 can't: there the window is transparent and core/ui/window-frame.slint draws the rounded
//!   corners and the shadow (`Theme.own-corners`).
//! - The window has no system frame, and winit gives such windows no resize edges: edges answers
//!   WM_NCHITTEST near the border, so Windows resizes it as usual (cursors included).
//! - The window tells Windows where the text caret is (`place_caret`), so the clipboard history (Win+V) and the emoji
//!   panel (Win+.) open next to it: Slint draws the caret itself and Windows knows nothing of it.
//! - While an edge is dragged, every new size is drawn before the drag goes on (`steady`): otherwise the window is a
//!   frame ahead of what is in it, and everything held by the right or the bottom edge trembles.
//! - Ctrl with a letter is told as the Latin letter of the same key (`latin`): the fields of Slint know Ctrl+A, not
//!   Ctrl+«ф».
//! - Position, size and "maximized" are kept in `%APPDATA%\Silentium\<App>\window.ini`, so the window opens
//!   on the monitor where it was closed. If that monitor is gone, Windows picks the place.

use std::cell::Cell;
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::atomic::{AtomicI32, Ordering};

use slint::platform::WindowEvent as KeyTold;
use slint::winit_030::winit::dpi;
use slint::winit_030::winit::event::{ElementState, KeyEvent, WindowEvent};
use slint::winit_030::winit::keyboard::{Key, ModifiersState, PhysicalKey};
use slint::winit_030::winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::winit_030::{EventResult, WinitWindowAccessor};
use slint::{PhysicalPosition, PhysicalSize};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_TRANSITIONS_FORCEDISABLED, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DWMWCP_ROUND, DWMWINDOWATTRIBUTE,
    DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromRect, MonitorFromWindow, RDW_INTERNALPAINT,
    RDW_UPDATENOW, RedrawWindow,
};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::UI::Input::Ime::{CANDIDATEFORM, ImmGetCandidateWindow, ImmGetContext, ImmReleaseContext};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateCaret, DestroyCaret, GWL_STYLE, GWLP_HINSTANCE, GetSystemMetrics, GetWindowLongPtrW, GetWindowLongW, GetWindowRect, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCLIENT, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT,
    HTTOPRIGHT, ICON_BIG, ICON_SMALL, IMAGE_ICON, IsZoomed, LR_SHARED, LoadImageW, NCCALCSIZE_PARAMS, SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON,
    SendMessageW, SetCaretPos, WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_KEYDOWN, WM_KILLFOCUS, WM_NCACTIVATE, WM_NCCALCSIZE,
    WM_NCHITTEST, WM_SETICON, WM_SIZE, WM_SIZING, WS_THICKFRAME, WVR_VALIDRECTS,
};
use windows::core::{PCWSTR, w};

use super::config;

#[derive(Clone, Copy, Default, PartialEq)]
struct Placement {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    maximized: bool,
}

/// Windows 11 (build 22000 and later) rounds window corners itself.
pub fn system_rounds_corners() -> bool {
    let mut buffer = [0u16; 32];
    let mut size = (buffer.len() * 2) as u32;
    let result = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion"),
            w!("CurrentBuildNumber"),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr() as *mut c_void),
            Some(&mut size),
        )
    };
    if result.is_err() {
        return false;
    }
    let text = String::from_utf16_lossy(&buffer[..(size as usize / 2).saturating_sub(1)]);
    text.trim().parse::<u32>().is_ok_and(|build| build >= 22000)
}

/// The icon of the exe for the window itself: the pictures of the taskbar and Alt+Tab take it from there.
fn set_icons(hwnd: HWND) {
    // SAFETY: the window is alive; the shared icons of the exe's resources (`icon_resource`) live as long as the process.
    unsafe {
        let exe = HINSTANCE(GetWindowLongPtrW(hwnd, GWLP_HINSTANCE) as *mut c_void);
        for (kind, width, height) in [(ICON_BIG, SM_CXICON, SM_CYICON), (ICON_SMALL, SM_CXSMICON, SM_CYSMICON)] {
            let (width, height) = (GetSystemMetrics(width), GetSystemMetrics(height));
            if let Ok(icon) = LoadImageW(Some(exe), PCWSTR(1 as *const u16), IMAGE_ICON, width, height, LR_SHARED) {
                SendMessageW(hwnd, WM_SETICON, Some(WPARAM(kind as usize)), Some(LPARAM(icon.0 as isize)));
            }
        }
    }
}

fn set_attribute(hwnd: HWND, attribute: DWMWINDOWATTRIBUTE, value: i32) {
    // SAFETY: the attribute is a 4-byte value that lives throughout the call; a window that is gone only gives an error.
    let _ = unsafe { DwmSetWindowAttribute(hwnd, attribute, (&raw const value).cast(), size_of_val(&value) as u32) };
}

pub(crate) fn hwnd(window: &slint::Window) -> Option<HWND> {
    window
        .with_winit_window(|winit_window| match winit_window.window_handle().ok()?.as_raw() {
            RawWindowHandle::Win32(handle) => Some(HWND(handle.hwnd.get() as *mut c_void)),
            _ => None,
        })
        .flatten()
}

/// Remembers the window's place while it is open and writes it to `window.ini` at the end.
pub struct Keeper {
    app: &'static str,
    normal: Rc<Cell<Option<Placement>>>,
}

impl Keeper {
    /// Before the window is shown: puts it where it was last time.
    /// `on_event` also gets every window event (the app's own needs, e.g. timing the first frame).
    pub fn install(window: &slint::Window, app: &'static str, on_event: impl FnMut(&WindowEvent) + 'static) -> Self {
        Self::install_at(window, app, None, on_event)
    }

    /// The same for a window that has to be at a `place` of its own: left, top, width, height, pixels.
    pub fn install_at(window: &slint::Window, app: &'static str, place: Option<(i32, i32, u32, u32)>, mut on_event: impl FnMut(&WindowEvent) + 'static) -> Self {
        let saved = place.map(|(x, y, width, height)| Placement { x, y, width, height, maximized: false }).or_else(|| load(app));
        if let Some(place) = saved
            && on_some_monitor(&place)
        {
            window.set_position(PhysicalPosition::new(place.x, place.y));
            window.set_size(PhysicalSize::new(place.width, place.height));
        }
        let maximize = saved.is_some_and(|place| place.maximized);
        let normal = Rc::new(Cell::new(saved));
        let rounds = system_rounds_corners();
        let mut first = true;
        let mut rounded = true;
        let tracked = normal.clone();
        let mut held = ModifiersState::default();
        // Edge width, physical pixels; read by edges on every hit test.
        let band: &'static AtomicI32 = Box::leak(Box::new(AtomicI32::new(0)));
        window.on_winit_window_event(move |window, event| {
            if first || matches!(event, WindowEvent::ScaleFactorChanged { .. }) {
                band.store(edge_band(rounds, window.scale_factor()), Ordering::Relaxed);
            }
            if first {
                first = false;
                if let Some(hwnd) = hwnd(window) {
                    set_icons(hwnd);
                    unsafe {
                        let _ = SetWindowSubclass(hwnd, Some(edges), EDGES_SUBCLASS, band as *const AtomicI32 as usize);
                    }
                }
                if rounds && let Some(hwnd) = hwnd(window) {
                    set_attribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND.0);
                }
                if let Some(hwnd) = hwnd(window) {
                    // The window is there at once, without the fade Windows opens windows with (a quarter of a second);
                    // minimizing and the rest keep their animations.
                    set_attribute(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, 1);
                    let handle = hwnd.0 as isize;
                    slint::Timer::single_shot(std::time::Duration::from_millis(500), move || {
                        set_attribute(HWND(handle as *mut c_void), DWMWA_TRANSITIONS_FORCEDISABLED, 0);
                    });
                }
                if maximize {
                    window.set_maximized(true);
                }
            }
            if rounds
                && matches!(event, WindowEvent::Moved(_) | WindowEvent::Resized(_))
                && let Some(hwnd) = hwnd(window)
            {
                // Full screen has square corners; Windows itself takes them off only a maximized window.
                let mut rect = RECT::default();
                let round = unsafe { GetWindowRect(hwnd, &mut rect).is_err() || !fills_monitor(hwnd, &rect) };
                if round != rounded {
                    rounded = round;
                    set_attribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, if round { DWMWCP_ROUND.0 } else { DWMWCP_DONOTROUND.0 });
                }
            }
            if matches!(event, WindowEvent::Moved(_) | WindowEvent::Resized(_)) {
                let _ = window.with_winit_window(|winit_window| {
                    if winit_window.is_maximized() || winit_window.is_minimized() == Some(true) {
                        return;
                    }
                    let (Ok(position), size) = (winit_window.outer_position(), winit_window.inner_size()) else {
                        return;
                    };
                    if size.width > 0 && size.height > 0 {
                        tracked.set(Some(Placement {
                            x: position.x,
                            y: position.y,
                            width: size.width,
                            height: size.height,
                            maximized: false,
                        }));
                    }
                });
            }
            on_event(event);
            if let WindowEvent::ModifiersChanged(modifiers) = event {
                held = modifiers.state();
            }
            if let WindowEvent::KeyboardInput { event, is_synthetic: false, .. } = event
                && let Some(letter) = latin(event, held)
            {
                let _ = window.dispatch_event_with_result(match event.state {
                    ElementState::Released => KeyTold::KeyReleased { text: letter },
                    ElementState::Pressed if event.repeat => KeyTold::KeyPressRepeated { text: letter },
                    ElementState::Pressed => KeyTold::KeyPressed { text: letter },
                });
                return EventResult::PreventDefault;
            }
            EventResult::Propagate
        });
        Self { app, normal }
    }

    /// After the event loop: the last normal (not maximized) place and whether it was maximized.
    pub fn save(&self, window: &slint::Window) {
        let Some(mut place) = self.normal.get() else {
            return;
        };
        place.maximized = window.is_maximized();
        let Some(dir) = config::settings_dir(self.app) else {
            return;
        };
        let _ = std::fs::create_dir_all(&dir);
        let text = format!(
            "; Где было окно при закрытии. Пишет само приложение.\nx = {}\ny = {}\nwidth = {}\nheight = {}\nmaximized = {}\n",
            place.x, place.y, place.width, place.height, place.maximized
        );
        let _ = std::fs::write(dir.join("window.ini"), text);
    }
}

/// The Latin letter of the key when Ctrl is held and the layout gives another one.
fn latin(event: &KeyEvent, held: ModifiersState) -> Option<slint::SharedString> {
    let PhysicalKey::Code(code) = event.physical_key else { return None };
    let Key::Character(typed) = event.key_without_modifiers() else { return None };
    if !held.control_key() || held.alt_key() || held.super_key() || typed.is_ascii() {
        return None;
    }
    let name = format!("{code:?}");
    let letter = name.strip_prefix("Key")?;
    Some(if held.shift_key() { letter.into() } else { letter.to_lowercase().into() })
}

const EDGES_SUBCLASS: usize = 0x5E1E;

/// How far in from the border the resize edge reaches. On Windows 10 the window starts after the shadow margin
/// (Theme.shadow-margin, 3 units of 4 px), so the edge covers the shadow too.
fn edge_band(rounds: bool, scale: f32) -> i32 {
    let logical = if rounds { 6.0 } else { 6.0 + 12.0 };
    (logical * scale).round() as i32
}

/// Which resize edge a point (screen pixels) is on, if any.
fn edge_at(rect: &RECT, x: i32, y: i32, band: i32) -> u32 {
    let left = x < rect.left + band;
    let right = x >= rect.right - band;
    let top = y < rect.top + band;
    let bottom = y >= rect.bottom - band;
    match (left, right, top, bottom) {
        (true, _, true, _) => HTTOPLEFT,
        (_, true, true, _) => HTTOPRIGHT,
        (true, _, _, true) => HTBOTTOMLEFT,
        (_, true, _, true) => HTBOTTOMRIGHT,
        (true, ..) => HTLEFT,
        (_, true, ..) => HTRIGHT,
        (_, _, true, _) => HTTOP,
        (_, _, _, true) => HTBOTTOM,
        _ => HTCLIENT,
    }
}

/// Covers its whole monitor: maximized or full screen, no edges then.
unsafe fn fills_monitor(hwnd: HWND, rect: &RECT) -> bool {
    if unsafe { IsZoomed(hwnd) }.as_bool() {
        return true;
    }
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() && info.rcMonitor == *rect
}

/// The keys that open what comes up at the caret (Win+V, Win+.).
const VK_LWIN: usize = 0x5B;
const VK_RWIN: usize = 0x5C;

thread_local! {
    /// The caret of an app that draws its text itself: left, top, bottom in physical pixels of the window.
    static OWN_CARET: Cell<Option<[i32; 3]>> = const { Cell::new(None) };
}

/// Where the caret is in a text the app draws itself (window coordinates, logical pixels); `None` while the keyboard
/// is elsewhere. The fields of Slint tell it themselves.
#[allow(dead_code)]
pub fn set_own_caret(window: &slint::Window, place: Option<(f32, f32, f32)>) {
    let scale = window.scale_factor();
    let pixels = |value: f32| (value * scale).round() as i32;
    let place = place.map(|(x, y, height)| [pixels(x), pixels(y), pixels(y + height)]);
    let before = OWN_CARET.replace(place);
    // A window without an input method is no place for a text to Windows: its panels would come up far from the caret.
    // Slint turns it on for its fields only.
    if let Some([x, top, bottom]) = place {
        window.with_winit_window(|window| {
            if before.is_none() {
                window.set_ime_allowed(true);
            }
            window.set_ime_cursor_area(dpi::PhysicalPosition::new(x, top), dpi::PhysicalSize::new(1, bottom - top));
        });
    }
}

/// Puts the invisible system caret where the text caret is drawn. Done when the Windows key goes down: whatever the
/// combination opens looks for the caret after that.
fn place_caret(hwnd: HWND) {
    let place = OWN_CARET.get().or_else(|| {
        let mut form = CANDIDATEFORM::default();
        // SAFETY: the context belongs to this window and is given back; the form lives throughout the call.
        let known = unsafe {
            let context = ImmGetContext(hwnd);
            if context.is_invalid() {
                return None;
            }
            let known = ImmGetCandidateWindow(context, 0, &mut form).as_bool();
            let _ = ImmReleaseContext(hwnd, context);
            known
        };
        let area = form.rcArea;
        (known && area.bottom > area.top).then_some([area.left, area.top, area.bottom])
    });
    // SAFETY: called on the window's own thread; there is one caret per thread and nobody else makes one.
    unsafe {
        let _ = DestroyCaret();
        if let Some([x, top, bottom]) = place
            && CreateCaret(hwnd, None, 1, (bottom - top).max(1)).is_ok()
        {
            let _ = SetCaretPos(x, top);
        }
    }
}

thread_local! {
    /// An edge of the window is being dragged.
    static SIZING: Cell<bool> = const { Cell::new(false) };
}

/// Keeps the picture together with the window while an edge is dragged.
unsafe fn steady(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM, result: LRESULT) -> LRESULT {
    match message {
        WM_ENTERSIZEMOVE | WM_EXITSIZEMOVE => SIZING.set(false),
        WM_SIZING => SIZING.set(true),
        // Windows would carry the old picture along with the top left corner: pulled by the left edge, everything held by
        // the right one would jump there and back. It is told to leave on the screen what is in both sizes, where it is.
        WM_NCCALCSIZE if SIZING.get() && wparam.0 != 0 && lparam.0 != 0 => {
            // SAFETY: with wparam set the message carries this structure, which is there to be changed.
            let sizes = unsafe { &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS) };
            let (new, old) = (sizes.rgrc[0], sizes.rgrc[2]);
            let kept = RECT {
                left: new.left.max(old.left),
                top: new.top.max(old.top),
                right: new.right.min(old.right),
                bottom: new.bottom.min(old.bottom),
            };
            (sizes.rgrc[1], sizes.rgrc[2]) = (kept, kept);
            return LRESULT(result.0 | WVR_VALIDRECTS as isize);
        }
        // The size is known by now: the new picture at once, not when the queue comes to it.
        WM_SIZE if SIZING.get() => {
            let _ = unsafe { RedrawWindow(Some(hwnd), None, None, RDW_INTERNALPAINT | RDW_UPDATENOW) };
        }
        _ => {}
    }
    result
}

unsafe extern "system" fn edges(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM, _id: usize, band: usize) -> LRESULT {
    // Losing and getting the focus, Windows would draw its own title bar over ours for a moment: -1 tells it not to.
    let lparam = if message == WM_NCACTIVATE { LPARAM(-1) } else { lparam };
    match message {
        WM_KEYDOWN if matches!(wparam.0, VK_LWIN | VK_RWIN) => place_caret(hwnd),
        WM_KILLFOCUS => {
            let _ = unsafe { DestroyCaret() };
        }
        _ => {}
    }
    let result = unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };
    let result = unsafe { steady(hwnd, message, wparam, lparam, result) };
    if message != WM_NCHITTEST || result.0 != HTCLIENT as isize {
        return result;
    }
    let band = unsafe { &*(band as *const AtomicI32) }.load(Ordering::Relaxed);
    let resizable = unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32 & WS_THICKFRAME.0 != 0;
    let mut rect = RECT::default();
    if band <= 0 || !resizable || unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() || unsafe { fills_monitor(hwnd, &rect) } {
        return result;
    }
    let x = (lparam.0 & 0xFFFF) as u16 as i16 as i32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
    LRESULT(edge_at(&rect, x, y, band) as isize)
}

fn load(app: &str) -> Option<Placement> {
    let text = std::fs::read_to_string(config::settings_dir(app)?.join("window.ini")).ok()?;
    let values = config::values(&text);
    let get = |key: &str| values.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
    let place = Placement {
        x: get("x")?.parse().ok()?,
        y: get("y")?.parse().ok()?,
        width: get("width")?.parse().ok()?,
        height: get("height")?.parse().ok()?,
        maximized: get("maximized") == Some("true"),
    };
    (place.width >= 100 && place.height >= 100).then_some(place)
}

/// The middle of the title bar must be on a monitor that still exists, or the window couldn't be grabbed.
fn on_some_monitor(place: &Placement) -> bool {
    let middle = place.x + place.width as i32 / 2;
    let rect = RECT { left: middle - 50, top: place.y, right: middle + 50, bottom: place.y + 40 };
    !unsafe { MonitorFromRect(&rect, MONITOR_DEFAULTTONULL) }.is_invalid()
}
