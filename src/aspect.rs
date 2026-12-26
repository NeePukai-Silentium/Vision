//! The edge of the window with Shift held: the window keeps the proportions of the video, or comes back to them.

use std::cell::{Cell, RefCell};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_SHIFT};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowRect, WM_ENTERSIZEMOVE, WM_SIZING, WMSZ_BOTTOM, WMSZ_BOTTOMLEFT, WMSZ_LEFT, WMSZ_RIGHT, WMSZ_TOP, WMSZ_TOPLEFT, WMSZ_TOPRIGHT,
};

use crate::silentium::window::hwnd;

const SUBCLASS: usize = 0x5E1F;
/// A window of another shape takes the one of the video over this many pixels of the drag.
const TURN: f64 = 160.0;

/// What the window must keep, in pixels of the screen.
#[derive(Clone, Copy)]
pub struct Shape {
    /// Width to height of the video.
    pub ratio: f64,
    /// The transparent edge around the window (Windows 10): the video is inside it.
    pub margin: f64,
    pub least: (f64, f64),
}

/// The part of a drag with Shift held, from the moment it went down. Sizes are of the video's place, without the edge.
#[derive(Clone, Copy)]
struct Hold {
    /// The window then, and where the mouse was pulling it.
    from: (f64, f64),
    pulled: (f64, f64),
    /// How far the mouse has gone, at most: the way back does not undo the turn.
    gone: f64,
}

type Ask = Box<dyn Fn() -> Option<Shape>>;

thread_local! {
    static SHAPE: RefCell<Option<Ask>> = const { RefCell::new(None) };
    static HOLD: Cell<Option<Hold>> = const { Cell::new(None) };
}

/// `shape` is asked at every step of the drag; none — nothing to keep (the start page).
pub fn install(window: &slint::Window, shape: impl Fn() -> Option<Shape> + 'static) {
    let Some(hwnd) = hwnd(window) else { return };
    SHAPE.set(Some(Box::new(shape)));
    // SAFETY: the window belongs to this thread, the procedure lives as long as the program.
    let _ = unsafe { SetWindowSubclass(hwnd, Some(sizing), SUBCLASS, 0) };
}

/// The area of the window's monitor that the taskbar leaves free.
pub fn work_area(hwnd: HWND) -> Option<RECT> {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: `info` is writable and says its size.
    unsafe { GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info) }.as_bool().then_some(info.rcWork)
}

/// How large a window opens for a video, in pixels: a pixel of the video on a pixel of the screen, but not larger than
/// 90 % of `room` (what the screen has free) and not smaller than 30 % of it. A window can't be smaller than `least`:
/// a tiny video is enlarged until it fills that, and only one that is very long or very tall gets fields.
pub fn first_size(video: (f64, f64), room: (f64, f64), least: (f64, f64)) -> (f64, f64) {
    let fitting = |share: f64| (room.0 * share / video.0).min(room.1 * share / video.1);
    let enlarged = 1f64.max(fitting(0.3)).max(least.0 / video.0).max(least.1 / video.1).min(fitting(0.9));
    ((video.0 * enlarged).max(least.0), (video.1 * enlarged).max(least.1))
}

fn size(rect: &RECT) -> (f64, f64) {
    (f64::from(rect.right - rect.left), f64::from(rect.bottom - rect.top))
}

impl Hold {
    /// The size for the mouse pulling to `to`. `across` and `down`: which sides follow it.
    fn next(&mut self, to: (f64, f64), across: bool, down: bool, ratio: f64) -> (f64, f64) {
        let by = (to.0 - self.pulled.0, to.1 - self.pulled.1);
        if (self.from.0 - self.from.1 * ratio).abs() <= 2.0 * ratio.max(1.0) {
            let (dx, dy) = (by.0 / self.from.0, by.1 / self.from.1);
            let grown = match (across, down) {
                (true, false) => dx,
                (false, _) => dy,
                // A corner goes by the side that is pulled further. Pulled both ways it goes by the difference, so
                // there is no jump where one side takes over from the other.
                (true, true) if dx * dy < 0.0 => dx + dy,
                (true, true) => {
                    if dx.abs() > dy.abs() {
                        dx
                    } else {
                        dy
                    }
                }
            };
            let width = self.from.0 * (1.0 + grown);
            return (width, width / ratio);
        }
        // Of another shape: it follows the mouse and meanwhile turns into the largest one of the right shape that does
        // not go past it.
        self.gone = self.gone.max(if across { by.0.abs() } else { 0.0 }).max(if down { by.1.abs() } else { 0.0 });
        let part = (self.gone / TURN).min(1.0);
        let free = (if across { to.0 } else { self.from.0 }, if down { to.1 } else { self.from.1 });
        let width = match (across, down) {
            (true, false) => free.0,
            (false, _) => free.1 * ratio,
            (true, true) => free.0.min(free.1 * ratio),
        };
        let next = (free.0 + (width - free.0) * part, free.1 + (width / ratio - free.1) * part);
        if part >= 1.0 {
            // From here on it is as any other.
            *self = Self { from: next, pulled: to, gone: 0.0 };
        }
        next
    }
}

/// Changes the rectangle of the drag. `now`: the window as it is.
fn keep(rect: &mut RECT, now: &RECT, edge: u32, shape: &Shape, tallest: f64, hold: &mut Option<Hold>) {
    let edges = shape.margin * 2.0;
    let inside = |rect: &RECT| {
        let (width, height) = size(rect);
        ((width - edges).max(1.0), (height - edges).max(1.0))
    };
    let across = !matches!(edge, WMSZ_TOP | WMSZ_BOTTOM);
    let down = !matches!(edge, WMSZ_LEFT | WMSZ_RIGHT);
    let to = inside(rect);
    let hold = hold.get_or_insert_with(|| Hold { from: inside(now), pulled: to, gone: 0.0 });
    let (mut width, mut height) = hold.next(to, across, down, shape.ratio);
    let most = tallest - edges;
    if height > most {
        (width, height) = (width * most / height, most);
    }
    let width = (width + edges).max(shape.least.0).round() as i32;
    let height = (height + edges).max(shape.least.1).round() as i32;
    // The side opposite to the dragged one stays where it is.
    if matches!(edge, WMSZ_LEFT | WMSZ_TOPLEFT | WMSZ_BOTTOMLEFT) {
        rect.left = rect.right - width;
    } else {
        rect.right = rect.left + width;
    }
    if matches!(edge, WMSZ_TOP | WMSZ_TOPLEFT | WMSZ_TOPRIGHT) {
        rect.top = rect.bottom - height;
    } else {
        rect.bottom = rect.top + height;
    }
}

unsafe extern "system" fn sizing(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM, _id: usize, _data: usize) -> LRESULT {
    let result = unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };
    if message == WM_ENTERSIZEMOVE {
        HOLD.set(None);
    }
    if message != WM_SIZING || lparam.0 == 0 {
        return result;
    }
    if unsafe { GetAsyncKeyState(i32::from(VK_SHIFT.0)) } >= 0 {
        HOLD.set(None);
        return result;
    }
    let shape = SHAPE.with(|ask| ask.try_borrow().ok().and_then(|ask| ask.as_ref().and_then(|ask| ask())));
    let Some(shape) = shape else { return result };
    let mut now = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut now) }.is_err() {
        return result;
    }
    let tallest = work_area(hwnd).map_or(f64::MAX, |area| f64::from(area.bottom - area.top));
    let mut hold = HOLD.get();
    // SAFETY: WM_SIZING carries the rectangle of the drag, which is there to be changed.
    keep(unsafe { &mut *(lparam.0 as *mut RECT) }, &now, wparam.0 as u32, &shape, tallest, &mut hold);
    HOLD.set(hold);
    LRESULT(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::WMSZ_BOTTOMRIGHT;

    /// A drag of a window from (0, 0): the sizes it goes through while the mouse pulls it to `points`.
    fn drag(edge: u32, from: (i32, i32), points: &[(i32, i32)], ratio: f64) -> Vec<(i32, i32)> {
        let mut now = RECT { left: 0, top: 0, right: from.0, bottom: from.1 };
        let shape = Shape { ratio, margin: 0.0, least: (480.0, 320.0) };
        let mut hold = None;
        std::iter::once(&from)
            .chain(points)
            .map(|&(width, height)| {
                let mut rect = RECT { left: 0, top: 0, right: width, bottom: height };
                keep(&mut rect, &now, edge, &shape, 2000.0, &mut hold);
                now = rect;
                (rect.right - rect.left, rect.bottom - rect.top)
            })
            .collect()
    }

    #[test]
    fn a_corner_goes_by_the_side_that_is_pulled_further() {
        // Larger by the width, smaller by the width, smaller by the height: always the longer way.
        assert_eq!(drag(WMSZ_BOTTOMRIGHT, (1000, 500), &[(1200, 510)], 2.0)[1], (1200, 600));
        assert_eq!(drag(WMSZ_BOTTOMRIGHT, (1000, 500), &[(800, 490)], 2.0)[1], (800, 400));
        assert_eq!(drag(WMSZ_BOTTOMRIGHT, (1000, 500), &[(990, 400)], 2.0)[1], (800, 400));
        // An edge goes by itself.
        assert_eq!(drag(WMSZ_RIGHT, (1000, 500), &[(1200, 500)], 2.0)[1], (1200, 600));
        assert_eq!(drag(WMSZ_BOTTOM, (1000, 500), &[(1000, 600)], 2.0)[1], (1200, 600));
    }

    #[test]
    fn a_corner_never_jumps() {
        // Round the start in small steps: the size changes by as little.
        let points: Vec<(i32, i32)> =
            (0..720).map(|step| f64::from(step).to_radians()).map(|a| (1000 + (200.0 * a.cos()) as i32, 500 + (100.0 * a.sin()) as i32)).collect();
        let sizes = drag(WMSZ_BOTTOMRIGHT, (1000, 500), &points, 2.0);
        assert!(sizes[2..].windows(2).all(|pair| (pair[0].0 - pair[1].0).abs() <= 12), "{sizes:?}");
    }

    #[test]
    fn another_shape_comes_back_to_the_video_and_does_not_pass_the_mouse() {
        let points: Vec<(i32, i32)> = (1..=100).map(|step| (1000 + step * 2, 900 + step)).collect();
        let sizes = drag(WMSZ_BOTTOMRIGHT, (1000, 900), &points, 2.0);
        assert_eq!(sizes[0], (1000, 900));
        for (size, point) in sizes[1..=80].iter().zip(&points) {
            assert!(size.0 <= point.0 && size.1 <= point.1, "{size:?} past {point:?}");
        }
        assert!(sizes.windows(2).all(|pair| (pair[0].1 - pair[1].1).abs() <= 8), "{sizes:?}");
        let last = sizes[100];
        assert!((f64::from(last.0) / f64::from(last.1) - 2.0).abs() < 0.02, "{last:?}");
    }

    #[test]
    fn the_opposite_edge_stays() {
        let now = RECT { left: 100, top: 100, right: 1100, bottom: 600 };
        let shape = Shape { ratio: 2.0, margin: 0.0, least: (480.0, 320.0) };
        let mut hold = None;
        keep(&mut now.clone(), &now, WMSZ_TOPLEFT, &shape, 2000.0, &mut hold);
        let mut rect = RECT { left: 0, top: 100, ..now };
        keep(&mut rect, &now, WMSZ_TOPLEFT, &shape, 2000.0, &mut hold);
        assert_eq!((rect.left, rect.top, rect.right, rect.bottom), (0, 50, 1100, 600));
    }

    #[test]
    fn a_window_opens_within_the_screen_and_not_too_small() {
        let size = |video, room| {
            let (width, height) = first_size(video, room, (480.0, 320.0));
            (width.round() as i32, height.round() as i32)
        };
        let (full_hd, uhd) = ((1920.0, 1032.0), (3840.0, 2112.0));
        // As large as it is, when there is room for it.
        assert_eq!(size((1280.0, 720.0), full_hd), (1280, 720));
        assert_eq!(size((1920.0, 1080.0), uhd), (1920, 1080));
        // Larger than the screen, or almost: 90 % of it one way, the proportions kept.
        assert_eq!(size((3840.0, 2160.0), full_hd), (1651, 929));
        assert_eq!(size((1920.0, 1080.0), full_hd), (1651, 929));
        assert_eq!(size((1080.0, 1920.0), full_hd), (522, 929));
        assert_eq!(size((8000.0, 1000.0), full_hd), (1728, 320));
        // Smaller than is good to look at: enlarged, the proportions kept.
        assert_eq!(size((200.0, 200.0), full_hd), (480, 480));
        assert_eq!(size((64.0, 36.0), uhd), (1126, 634));
        assert_eq!(size((100.0, 400.0), full_hd), (480, 929));
    }

    #[test]
    fn it_stops_at_the_least_size_and_at_the_height_of_the_screen() {
        assert_eq!(drag(WMSZ_RIGHT, (1000, 500), &[(400, 500)], 2.0)[1], (480, 320));
        assert_eq!(drag(WMSZ_RIGHT, (800, 1600), &[(1200, 1600)], 0.5)[1], (1000, 2000));
    }
}
