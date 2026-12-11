use windows::Win32::{
    Foundation::{LPARAM, RECT},
    Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW},
};
use windows_core::BOOL;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Display {
    pub id: String,
    pub primary: bool,
    pub screen: RECT,
    pub work: RECT,
}

pub(crate) fn connected() -> Vec<Display> {
    // SAFETY: `data` carries the `&mut Vec<Display>` that connected() cast into LPARAM, and EnumDisplayMonitors runs this callback synchronously while that vector is still alive and exclusively borrowed.
    unsafe extern "system" fn collect(
        monitor: HMONITOR,
        _: HDC,
        _: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        // SAFETY: `data` was produced from a live `&mut Vec<Display>` in connected() and the enumeration is synchronous, so the pointer stays valid, aligned and unaliased for the whole callback.
        let displays = unsafe { &mut *(data.0 as *mut Vec<Display>) };
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: `monitor` is a handle supplied by EnumDisplayMonitors and `info` is a local MONITORINFOEXW whose cbSize was set to its full size, which is exactly what the API fills in.
        if unsafe { GetMonitorInfoW(monitor, &mut info.monitorInfo) }.as_bool() {
            let id = String::from_utf16_lossy(&info.szDevice)
                .trim_end_matches('\0')
                .to_owned();
            if !id.is_empty() {
                displays.push(Display {
                    id,
                    primary: info.monitorInfo.dwFlags & 1 != 0,
                    screen: info.monitorInfo.rcMonitor,
                    work: info.monitorInfo.rcWork,
                });
            }
        }
        BOOL(1)
    }
    let mut displays = Vec::<Display>::new();
    // SAFETY: `displays` is a stack local that outlives this synchronous enumeration, its address is passed as the LPARAM, and collect is a valid extern callback for the duration of the call.
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(collect),
            LPARAM(&mut displays as *mut _ as isize),
        );
    };
    // Diagnostic windows can exercise topology reconciliation on a single physical screen.
    #[cfg(debug_assertions)]
    if std::env::args().any(|arg| arg == "--preview-floating")
        && std::env::var_os("TL_PREVIEW_FLOATING_PAIR")
            .is_some_and(|fixture| fixture == "1" || std::path::Path::new(&fixture).is_file())
        && displays.len() == 1
    {
        let primary = &mut displays[0];
        let midpoint = primary.screen.left + (primary.screen.right - primary.screen.left) / 2;
        let mut secondary = primary.clone();
        secondary.id = "diagnostic-secondary".to_owned();
        secondary.primary = false;
        secondary.screen.left = midpoint;
        secondary.work.left = midpoint;
        primary.screen.right = midpoint;
        primary.work.right = midpoint;
        displays.push(secondary);
    }
    displays.sort_by(|a, b| b.primary.cmp(&a.primary).then_with(|| a.id.cmp(&b.id)));
    displays
}

pub(crate) fn targets<'a>(
    displays: &'a [Display],
    selected: Option<&[String]>,
) -> Vec<&'a Display> {
    let mut result: Vec<_> = displays
        .iter()
        .filter(|display| {
            selected.is_none_or(|ids| ids.iter().any(|id| display.id.eq_ignore_ascii_case(id)))
        })
        .collect();
    if result.is_empty() {
        result.extend(
            displays
                .iter()
                .find(|display| display.primary)
                .or_else(|| displays.first()),
        );
    }
    result
}

pub(crate) fn display_at(displays: &[Display], x: i32, y: i32) -> Option<&Display> {
    displays.iter().min_by_key(|display| {
        let dx = i64::from(x)
            - i64::from(x.clamp(display.screen.left, display.screen.right.saturating_sub(1)));
        let dy = i64::from(y)
            - i64::from(y.clamp(display.screen.top, display.screen.bottom.saturating_sub(1)));
        i128::from(dx) * i128::from(dx) + i128::from(dy) * i128::from(dy)
    })
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Position {
    pub display_id: String,
    pub x: f64,
    pub y: f64,
}

impl Position {
    pub fn capture(display: &Display, x: i32, y: i32, width: i32, height: i32) -> Self {
        let area = display.screen;
        Self {
            display_id: display.id.clone(),
            x: (f64::from(x - area.left) / f64::from((area.right - area.left - width).max(1)))
                .clamp(0.0, 1.0),
            y: (f64::from(y - area.top) / f64::from((area.bottom - area.top - height).max(1)))
                .clamp(0.0, 1.0),
        }
    }

    pub fn restore(&self, display: &Display, width: i32, height: i32) -> (i32, i32) {
        let area = display.screen;
        (
            area.left
                + (self.x.clamp(0.0, 1.0) * f64::from((area.right - area.left - width).max(0)))
                    .round() as i32,
            area.top
                + (self.y.clamp(0.0, 1.0) * f64::from((area.bottom - area.top - height).max(0)))
                    .round() as i32,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_targets_fall_back_only_when_all_selected_are_missing() {
        let left = Display {
            id: "LEFT".into(),
            primary: false,
            screen: RECT {
                left: -1920,
                top: 0,
                right: 0,
                bottom: 1080,
            },
            work: RECT::default(),
        };
        let primary = Display {
            id: "main".into(),
            primary: true,
            screen: RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            },
            work: RECT::default(),
        };
        let displays = [left, primary];
        assert_eq!(targets(&displays, None).len(), 2);
        assert_eq!(targets(&displays, Some(&[]))[0].id, "main");
        assert_eq!(
            targets(&displays, Some(&["left".into(), "offline".into()]))[0].id,
            "LEFT"
        );
        assert_eq!(targets(&displays, Some(&["offline".into()]))[0].id, "main");
        assert_eq!(display_at(&displays, -500, 400).unwrap().id, "LEFT");
        let stored = Position::capture(&displays[0], -420, 1036, 420, 44);
        assert_eq!(stored.restore(&displays[0], 600, 60), (-600, 1020));
    }
}
