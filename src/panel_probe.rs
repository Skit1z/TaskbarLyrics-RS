//! Opt-in, cropped desktop-pixel regression probe for this app's own panel.
//! Samples on a worker thread so capture/PNG encoding cannot stall the UI.
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::Win32::Graphics::Gdi::*;

pub fn start(rect: (i32, i32, i32, i32)) -> (mpsc::Sender<Instant>, std::thread::JoinHandle<()>) {
    let (start, received) = mpsc::channel::<Instant>();
    let worker = std::thread::spawn(move || {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target").join("panel-probe")
            .join(SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis().to_string());
        if std::fs::create_dir_all(&dir).is_err() { return; }
        let Ok(started) = received.recv() else { return };
        let mut frames = Vec::new();
        for delay in [0, 16, 33, 66, 100, 150, 200, 300, 450, 650, 900, 1200] {
            std::thread::sleep((started + Duration::from_millis(delay)).saturating_duration_since(Instant::now()));
            let captured = capture(rect);
            let elapsed = started.elapsed().as_millis();
            if let Some(frame) = captured {
                let _ = frame.save(dir.join(format!("frame-{delay:04}.png")));
                frames.push((elapsed, frame));
            }
        }
        if let Some((_, final_frame)) = frames.last() {
            let mut csv = String::from("elapsed_ms,mean_rgb_difference_from_final\n");
            for (elapsed, frame) in &frames {
                let sum: u64 = frame.pixels().zip(final_frame.pixels()).map(|(a, b)| {
                    (0..3).map(|c| a[c].abs_diff(b[c]) as u64).sum::<u64>()
                }).sum();
                let difference = sum as f64 / (frame.width() as f64 * frame.height() as f64 * 3.0);
                csv.push_str(&format!("{elapsed},{difference:.3}\n"));
            }
            let _ = std::fs::write(dir.join("timing.csv"), csv);
        }
        eprintln!("[probe] saved={}", dir.display());
    });
    (start, worker)
}

fn capture((x, y, width, height): (i32, i32, i32, i32)) -> Option<image::RgbaImage> {
    if width <= 0 || height <= 0 || width > 1200 || height > 800 { return None; }
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() { return None; }
        let memory = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, width, height);
        let previous = SelectObject(memory, bitmap.into());
        let copied = BitBlt(memory, 0, 0, width, height, Some(screen), x, y, SRCCOPY | CAPTUREBLT).is_ok();
        SelectObject(memory, previous);
        let mut data = vec![0u8; (width * height * 4) as usize];
        let mut info = BITMAPINFO { bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width, biHeight: -height, biPlanes: 1, biBitCount: 32,
            biCompression: BI_RGB.0, ..Default::default()
        }, ..Default::default() };
        let lines = if copied { GetDIBits(memory, bitmap, 0, height as u32,
            Some(data.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS) } else { 0 };
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);
        if lines != height { return None; }
        for pixel in data.as_chunks_mut::<4>().0 { pixel.swap(0, 2); pixel[3] = 255; }
        image::RgbaImage::from_raw(width as u32, height as u32, data)
    }
}
