//! The small picture Explorer shows for a video: usually ready in its cache, long before a player has read the file.

use std::path::Path;

use slint::{Rgba8Pixel, SharedPixelBuffer};
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::UI::Shell::{IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_THUMBNAILONLY};
use windows::core::HSTRING;

/// The picture of `path`, about `side` pixels on its longer side. Call it in a thread: a picture that isn't in the
/// cache is made by Windows, and that takes time.
pub fn of(path: &Path, side: i32) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    // The shell takes only whole paths with its own slashes.
    let path = &std::path::absolute(path).ok()?;
    // SAFETY: COM is paired on this thread, the bitmap and the screen's context are given back, and the pixels are
    // read into a buffer of the size asked for.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().ok()?;
        let picture = read(path, side);
        CoUninitialize();
        picture
    }
}

unsafe fn read(path: &Path, side: i32) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    unsafe {
        let factory: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(path), None).ok()?;
        let bitmap = factory.GetImage(SIZE { cx: side, cy: side }, SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK).ok()?;
        let mut about = BITMAP::default();
        GetObjectW(bitmap.into(), size_of::<BITMAP>() as i32, Some((&raw mut about).cast()));
        let (width, height) = (about.bmWidth, about.bmHeight);
        let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(width.max(0) as u32, height.max(0) as u32);
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let screen = GetDC(None);
        let rows = GetDIBits(screen, bitmap, 0, height.max(0) as u32, Some(pixels.make_mut_bytes().as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS);
        ReleaseDC(None, screen);
        let _ = DeleteObject(bitmap.into());
        if rows <= 0 || width <= 0 {
            return None;
        }
        for pixel in pixels.make_mut_slice() {
            *pixel = Rgba8Pixel::new(pixel.b, pixel.g, pixel.r, 255);
        }
        Some(pixels)
    }
}
