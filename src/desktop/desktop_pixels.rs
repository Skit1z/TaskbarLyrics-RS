use windows::Win32::{
    Foundation::{HWND, POINT},
    Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, ClientToScreen,
        CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC,
        ReleaseDC, SRCCOPY, SelectObject,
    },
    UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, GetForegroundWindow, WindowFromPoint},
};

/// The caller decides which part of the desktop to sample. Pixels stay in memory.
pub(crate) fn capture_bgra(x: i32, y: i32, width: i32, height: i32) -> Option<image::RgbaImage> {
    if width < 1 || height < 1 || i64::from(width) * i64::from(height) > 2_000_000 {
        return None;
    }
    // SAFETY: every GDI object created here is released before the block ends, and `bits` addresses the DIB section's width*height*4 bytes which BitBlt has already written before the slice is formed.
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return None;
        }
        let memory = CreateCompatibleDC(Some(screen));
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let result = if memory.is_invalid() {
            None
        } else if let Ok(bitmap) =
            CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut bits, None, 0)
        {
            let original = SelectObject(memory, bitmap.into());
            let copied = !original.is_invalid()
                && !bits.is_null()
                && BitBlt(
                    memory,
                    0,
                    0,
                    width,
                    height,
                    Some(screen),
                    x,
                    y,
                    SRCCOPY | CAPTUREBLT,
                )
                .is_ok();
            let captured = copied
                .then(|| {
                    let _ = windows::Win32::Graphics::Gdi::GdiFlush();
                    let bytes = std::slice::from_raw_parts(
                        bits.cast::<u8>(),
                        (width * height * 4) as usize,
                    );
                    let mut pixels = bytes.to_vec();
                    for pixel in pixels.as_chunks_mut::<4>().0 {
                        pixel[3] = 255;
                    }
                    image::RgbaImage::from_raw(width as u32, height as u32, pixels)
                })
                .flatten();
            if !original.is_invalid() {
                SelectObject(memory, original);
            }
            let _ = DeleteObject(bitmap.into());
            captured
        } else {
            None
        };
        if !memory.is_invalid() {
            let _ = DeleteDC(memory);
        }
        ReleaseDC(None, screen);
        result
    }
}

/// A visual-only snapshot of the active settings page. Skip it when another
/// HWND covers the sampled area so the transition doesn't show unrelated UI.
pub(crate) fn capture_foreground_client(
    hwnd: HWND,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> Option<image::RgbaImage> {
    if width < 2 || height < 2 {
        return None;
    }
    let mut origin = POINT { x, y };
    // SAFETY: GetForegroundWindow takes no arguments and returns the current foreground window handle or null, which is only compared against hwnd and never dereferenced.
    if unsafe { GetForegroundWindow() } != hwnd
        // SAFETY: `hwnd` is the caller-supplied window and `origin` is a live local POINT, and ClientToScreen converts it in place and reports failure through the BOOL checked here.
        || !unsafe { ClientToScreen(hwnd, &mut origin) }.as_bool()
    {
        return None;
    }
    for row in [1, 3, 5] {
        for col in [1, 3, 5] {
            let point = POINT {
                x: origin.x + col * width / 6,
                y: origin.y + row * height / 6,
            };
            // SAFETY: `point` is a stack POINT, WindowFromPoint may return null and GetAncestor accepts that, and the result is only compared against hwnd without being used.
            let root = unsafe { GetAncestor(WindowFromPoint(point), GA_ROOT) };
            if root != hwnd {
                return None;
            }
        }
    }
    capture_bgra(origin.x, origin.y, width, height)
}
