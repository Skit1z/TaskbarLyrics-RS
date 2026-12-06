//! Discovers occupied taskbar regions and fits lyrics into the free space.
use super::*;

// ---------------------------------------------------------------------------
// 任务栏占用空间避让
// 对齐原版 TaskbarOccupiedSpaceProvider / TaskbarFreeSpaceLayout /
// NativeTaskbarAutomation.ReadOccupiedBounds。原版走 UIA；Win32 只能看到有 HWND
// 的控件，故这里近似为：任务按钮容器（MSTaskListWClass/TaskList）下若暴露了子
// 按钮就用子按钮矩形，否则（Win10 自绘按钮）退回容器矩形。所有区间是主轴上的
// 物理像素绝对坐标，已裁剪到任务栏矩形内并按起点排序、合并重叠段。
// ---------------------------------------------------------------------------

/// 原版 `TaskbarFreeSpaceLayout` 的 8 单位安全间隙与 100 像素最小展示长度。
const OCCUPANCY_SAFETY_GAP: i32 = 8;
pub(super) const MIN_TASKBAR_DISPLAY_LEN: i32 = 100;

/// 把绝对屏幕坐标上的占用区间归一化到任务栏主轴相对坐标 `[0, axis_end - axis_start]`。
pub(crate) fn normalize_occupied_to_relative(
    occupied: &[(i32, i32)],
    axis_start: i32,
    axis_end: i32,
) -> Vec<(i32, i32)> {
    let total = axis_end - axis_start;
    if total <= 0 {
        return Vec::new();
    }
    let rel: Vec<(i32, i32)> = occupied
        .iter()
        .filter_map(|&(s, e)| {
            let rs = (s - axis_start).clamp(0, total);
            let re = (e - axis_start).clamp(0, total);
            (re > rs).then_some((rs, re))
        })
        .collect();
    merge_intervals(&rel)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct UiaOccupiedSnapshot {
    bar_hwnd: isize,
    edge: Edge,
    axis_start: i32,
    axis_len: i32,
    /// 已归一化为相对任务栏起点的物理像素区间 `[0, axis_len]`。
    intervals: Vec<(i32, i32)>,
}

static UIA_OCCUPIED_CACHE: Mutex<Option<UiaOccupiedSnapshot>> = Mutex::new(None);
static UIA_WORKER_STARTED: Once = Once::new();

/// 获取当前任务栏有效的相对占用区间（`[0, axis_len]`）。
/// - 优先读取后台 MTA UIA 线程的精确快照（兼容 Windows 11 XAML 任务栏）。
/// - Windows 10 无 UIA 快照时回退到归一化后的 Win32 控件枚举。
/// - Windows 11 绝不回退到旧 Win32 `MSTaskSwWClass`/`MSTaskListWClass`（其矩形覆盖整条任务栏，会导致错位）。
pub(super) fn effective_occupied_intervals(bar: HWND, rect: RECT, edge: Edge) -> Option<Vec<(i32, i32)>> {
    let (axis_start, axis_end) = if edge.is_vertical() {
        (rect.top, rect.bottom)
    } else {
        (rect.left, rect.right)
    };
    let axis_len = axis_end - axis_start;
    if axis_len <= 0 {
        return None;
    }
    if let Ok(cache) = UIA_OCCUPIED_CACHE.lock() {
        if let Some(snap) = cache.as_ref() {
            if snap.bar_hwnd == bar.0 as isize
                && snap.edge == edge
                && (snap.axis_start - axis_start).abs() <= 4
                && (snap.axis_len - axis_len).abs() <= 4
                && !snap.intervals.is_empty()
            {
                return Some(snap.intervals.clone());
            }
        }
    }
    if is_windows_11() {
        return None;
    }
    let raw = taskbar_occupied_intervals(bar, edge);
    if raw.is_empty() {
        return None;
    }
    let rel = normalize_occupied_to_relative(&raw, axis_start, axis_end);
    (!rel.is_empty()).then_some(rel)
}

fn taskbar_alignment_is_centered(status: windows::Win32::Foundation::WIN32_ERROR, value: u32) -> bool {
    use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;

    // Explorer omits TaskbarAl when using Windows 11's default alignment.
    status == ERROR_FILE_NOT_FOUND || (status.is_ok() && value == 1)
}

fn read_taskbar_centered() -> bool {
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    use windows::core::w;

    let mut value = 0u32;
    let mut bytes = size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced"),
            w!("TaskbarAl"),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut value as *mut u32).cast()),
            Some(&mut bytes),
        )
    };
    taskbar_alignment_is_centered(status, value)
}

fn taskbar_centered() -> &'static AtomicBool {
    static CENTERED: std::sync::OnceLock<AtomicBool> = std::sync::OnceLock::new();
    CENTERED.get_or_init(|| AtomicBool::new(is_windows_11() && read_taskbar_centered()))
}

pub(super) fn taskbar_avoidance_active() -> bool {
    !taskbar_centered().load(Ordering::Relaxed)
        && crate::config::peek(|c| c.taskbar_avoidance_enabled)
}

pub(super) fn start_uia_worker() {
    UIA_WORKER_STARTED.call_once(|| {
        let _ = std::thread::Builder::new()
            .name("taskbar-uia-occupancy".to_string())
            .spawn(uia_occupancy_loop);
    });
}

fn uia_occupancy_loop() {
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED,
    };
    use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation};

    let _com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let mut automation: Option<IUIAutomation> = None;

    let mut last_gen = 0u64;
    loop {
        let win11 = is_windows_11();
        // Reuse this worker's polling interval to detect alignment changes.
        // Invalidate placement so an already shifted overlay returns to its anchor.
        if win11 {
            let centered = read_taskbar_centered();
            if taskbar_centered().swap(centered, Ordering::Relaxed) != centered {
                if let Ok(mut cache) = UIA_OCCUPIED_CACHE.lock() {
                    *cache = None;
                }
                TASKBAR_TARGET_GENERATION.fetch_add(1, Ordering::SeqCst);
            }
        }
        let active = win11
            && crate::playback_state::LYRICS_VISIBLE.load(Ordering::Relaxed)
            && !crate::playback_state::TASKBAR_HIDDEN.load(Ordering::Relaxed)
            && !crate::playback_state::FLOATING_MODE.load(Ordering::Relaxed)
            && taskbar_avoidance_active();
        if active {
            if automation.is_none() {
                automation = unsafe {
                    CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()
                };
            }
            if let Some(ref uia) = automation {
                if let Some(info) = taskbar_target_info().or_else(taskbar_rect_ex) {
                    let bar = HWND(info.hwnd as *mut core::ffi::c_void);
                    if !bar.0.is_null() && unsafe { IsWindow(Some(bar)) }.as_bool() {
                        if let Some(rel) = read_uia_occupied_relative(uia, bar, info.rect, info.edge) {
                            let (axis_start, axis_end) = if info.edge.is_vertical() {
                                (info.rect.top, info.rect.bottom)
                            } else {
                                (info.rect.left, info.rect.right)
                            };
                            let next = UiaOccupiedSnapshot {
                                bar_hwnd: info.hwnd,
                                edge: info.edge,
                                axis_start,
                                axis_len: axis_end - axis_start,
                                intervals: rel,
                            };
                            let mut changed = false;
                            if let Ok(mut cache) = UIA_OCCUPIED_CACHE.lock() {
                                if cache.as_ref() != Some(&next) {
                                    *cache = Some(next);
                                    changed = true;
                                }
                            }
                            if changed {
                                TASKBAR_TARGET_GENERATION.fetch_add(1, Ordering::SeqCst);
                            }
                        }
                    }
                }
            }
        } else {
            automation = None;
        }
        // 显示变化时快速复查；稳态按 500ms 轮询，浮窗/关闭避让时退避至 2000ms 减少唤醒。
        let sleep_total_ms = if active { 500 } else { 2000 };
        let step_ms = if active { 250 } else { 500 };
        let mut slept = 0;
        while slept < sleep_total_ms {
            std::thread::sleep(std::time::Duration::from_millis(step_ms));
            slept += step_ms;
            let curr_gen = TASKBAR_GENERATION.load(Ordering::Relaxed);
            if curr_gen != last_gen {
                last_gen = curr_gen;
                break;
            }
        }
    }
}

/// 通过 Windows UI Automation 读取任务栏内 Explorer 拥有的可见交互控件占用区间（归一化至 `[0, axis_len]`）。
/// 对齐原版 `NativeTaskbarAutomation.ReadOccupiedBounds`：只进入 Explorer 拥有的直接子宿主，
/// 绝不遍历嵌入任务栏的第三方窗口（含本程序自己的 GPUI 歌词窗口）。
fn read_uia_occupied_relative(
    automation: &windows::Win32::UI::Accessibility::IUIAutomation,
    bar: HWND,
    bar_rect: RECT,
    edge: Edge,
) -> Option<Vec<(i32, i32)>> {
    use windows::Win32::System::Ole::{
        SafeArrayAccessData, SafeArrayGetLBound, SafeArrayGetUBound, SafeArrayUnaccessData,
    };
    use windows::Win32::System::Variant::{VARIANT, VT_ARRAY, VT_R8};
    use windows::Win32::UI::Accessibility::{
        AutomationElementMode_None, TreeScope_Children, TreeScope_Descendants, TreeScope_Element,
        UIA_BoundingRectanglePropertyId, UIA_ButtonControlTypeId, UIA_CheckBoxControlTypeId,
        UIA_ComboBoxControlTypeId, UIA_ControlTypePropertyId, UIA_EditControlTypeId,
        UIA_IsOffscreenPropertyId, UIA_ListItemControlTypeId, UIA_ProcessIdPropertyId,
        UIA_SplitButtonControlTypeId,
    };

    let (axis_start, axis_end) = if edge.is_vertical() {
        (bar_rect.top, bar_rect.bottom)
    } else {
        (bar_rect.left, bar_rect.right)
    };
    if axis_end <= axis_start {
        return None;
    }

    let mut owner_pid = 0u32;
    unsafe { GetWindowThreadProcessId(bar, Some(&mut owner_pid)) };
    if owner_pid == 0 {
        return None;
    }

    let root = unsafe { automation.ElementFromHandle(bar) }.ok()?;
    let explorer_only = unsafe {
        automation.CreatePropertyCondition(UIA_ProcessIdPropertyId, &VARIANT::from(owner_pid as i32))
    }
    .ok()?;
    let visible = unsafe {
        automation.CreatePropertyCondition(UIA_IsOffscreenPropertyId, &VARIANT::from(false))
    }
    .ok()?;

    let interactive_types = [
        UIA_ButtonControlTypeId.0,
        UIA_CheckBoxControlTypeId.0,
        UIA_SplitButtonControlTypeId.0,
        UIA_EditControlTypeId.0,
        UIA_ListItemControlTypeId.0,
        UIA_ComboBoxControlTypeId.0,
    ];
    let mut interactive = unsafe {
        automation.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(interactive_types[0]))
    }
    .ok()?;
    for &ct in &interactive_types[1..] {
        let next = unsafe {
            automation.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(ct))
        }
        .ok()?;
        interactive = unsafe { automation.CreateOrCondition(&interactive, &next) }.ok()?;
    }
    let vis_interactive = unsafe { automation.CreateAndCondition(&visible, &interactive) }.ok()?;
    let controls_cond = unsafe { automation.CreateAndCondition(&explorer_only, &vis_interactive) }.ok()?;

    let cache = unsafe { automation.CreateCacheRequest() }.ok()?;
    unsafe {
        cache.AddProperty(UIA_BoundingRectanglePropertyId).ok()?;
        cache.SetTreeScope(TreeScope_Element).ok()?;
        cache.SetAutomationElementMode(AutomationElementMode_None).ok()?;
    }

    let mut raw: Vec<(i32, i32)> = Vec::new();
    let extract_rect = |val: &VARIANT| -> Option<RECT> {
        let vt = unsafe { val.Anonymous.Anonymous.vt };
        if (vt.0 & VT_ARRAY.0) == 0 || (vt.0 & VT_R8.0) == 0 {
            return None;
        }
        let psa = unsafe { val.Anonymous.Anonymous.Anonymous.parray };
        if psa.is_null() {
            return None;
        }
        let lbound = unsafe { SafeArrayGetLBound(psa, 1) }.ok()?;
        let ubound = unsafe { SafeArrayGetUBound(psa, 1) }.ok()?;
        if ubound - lbound + 1 < 4 {
            return None;
        }
        let mut data: *mut core::ffi::c_void = core::ptr::null_mut();
        unsafe { SafeArrayAccessData(psa, &mut data) }.ok()?;
        let coords = unsafe { core::slice::from_raw_parts(data as *const f64, 4) };
        let res = if coords.iter().all(|v| v.is_finite()) && coords[2] > 0.0 && coords[3] > 0.0 {
            Some(RECT {
                left: coords[0].floor() as i32,
                top: coords[1].floor() as i32,
                right: (coords[0] + coords[2]).ceil() as i32,
                bottom: (coords[1] + coords[3]).ceil() as i32,
            })
        } else {
            None
        };
        let _ = unsafe { SafeArrayUnaccessData(psa) };
        res
    };

    let mut push_rect = |r: RECT| {
        let intersects = r.right > bar_rect.left
            && r.left < bar_rect.right
            && r.bottom > bar_rect.top
            && r.top < bar_rect.bottom;
        if intersects {
            if let Some(span) = projected_interval(r, edge, axis_start, axis_end) {
                // 过滤几乎覆盖整条任务栏的容器节点，避免误把背景容器当成图标占用。
                let span_len = span.1 - span.0;
                let total_len = axis_end - axis_start;
                if total_len > 0 && span_len < (total_len * 9 / 10) {
                    raw.push(span);
                }
            }
        }
    };

    let hosts = unsafe { root.FindAll(TreeScope_Children, &explorer_only) }.ok()?;
    let host_count = unsafe { hosts.Length() }.ok()?;
    for hi in 0..host_count {
        let Ok(host) = (unsafe { hosts.GetElement(hi) }) else { continue };
        if let (Ok(ct_v), Ok(off_v)) = (
            unsafe { host.GetCurrentPropertyValue(UIA_ControlTypePropertyId) },
            unsafe { host.GetCurrentPropertyValue(UIA_IsOffscreenPropertyId) },
        ) {
            let ct = i32::try_from(&ct_v).unwrap_or(-1);
            let off = bool::try_from(&off_v).unwrap_or(true);
            if !off && interactive_types.contains(&ct) {
                if let Ok(rect_v) = unsafe { host.GetCurrentPropertyValue(UIA_BoundingRectanglePropertyId) } {
                    if let Some(r) = extract_rect(&rect_v) {
                        push_rect(r);
                    }
                }
            }
        }
        if let Ok(controls) = unsafe { host.FindAllBuildCache(TreeScope_Descendants, &controls_cond, &cache) } {
            let count = unsafe { controls.Length() }.unwrap_or(0);
            for idx in 0..count {
                if let Ok(ctrl) = unsafe { controls.GetElement(idx) } {
                    if let Ok(rect_v) = unsafe { ctrl.GetCachedPropertyValue(UIA_BoundingRectanglePropertyId) } {
                        if let Some(r) = extract_rect(&rect_v) {
                            push_rect(r);
                        }
                    }
                }
            }
        }
    }

    if raw.is_empty() {
        return None;
    }
    let rel = normalize_occupied_to_relative(&raw, axis_start, axis_end);
    (!rel.is_empty()).then_some(rel)
}

/// 合并同轴占用区间：排序后把重叠或相接的段并为一个。
pub(crate) fn merge_intervals(intervals: &[(i32, i32)]) -> Vec<(i32, i32)> {
    let mut sorted: Vec<(i32, i32)> = intervals
        .iter()
        .copied()
        .filter(|&(start, end)| end > start)
        .collect();
    sorted.sort_unstable();
    let mut merged: Vec<(i32, i32)> = Vec::with_capacity(sorted.len());
    for (start, end) in sorted {
        if let Some(last) = merged.last_mut() {
            if start <= last.1 {
                last.1 = last.1.max(end);
                continue;
            }
        }
        merged.push((start, end));
    }
    merged
}

/// 把矩形投影到任务栏主轴（横条取 X，竖条取 Y），裁剪到 `[axis_start, axis_end]`。
fn projected_interval(rect: RECT, edge: Edge, axis_start: i32, axis_end: i32) -> Option<(i32, i32)> {
    let (start, end) = if edge.is_vertical() {
        (rect.top, rect.bottom)
    } else {
        (rect.left, rect.right)
    };
    let start = start.max(axis_start).min(axis_end);
    let end = end.max(axis_start).min(axis_end);
    (end > start).then_some((start, end))
}

/// Win32 近似查询：`bar` 下被任务栏按钮/托盘占用的主轴区间。
/// 返回空切片表示"未知"（没有可见控件），调用方应保持原位置而不是认为整条空闲。
pub fn taskbar_occupied_intervals(bar: HWND, edge: Edge) -> Vec<(i32, i32)> {
    let mut bar_rect = RECT::default();
    if unsafe { GetWindowRect(bar, &mut bar_rect) }.is_err() {
        return Vec::new();
    }
    let (axis_start, axis_end) = if edge.is_vertical() {
        (bar_rect.top, bar_rect.bottom)
    } else {
        (bar_rect.left, bar_rect.right)
    };
    if axis_end <= axis_start {
        return Vec::new();
    }

    // EnumChildWindows 遍历所有后代（含托盘图标按钮），上限防止 Explorer 异常时爆表。
    let mut children: Vec<HWND> = Vec::with_capacity(128);
    unsafe {
        let _ = EnumChildWindows(
            Some(bar),
            Some(collect_child_proc),
            LPARAM(&mut children as *mut _ as isize),
        );
    }

    let mut raw: Vec<(i32, i32)> = Vec::new();
    for &child in &children {
        let class = window_class(child);
        // 按钮容器单独处理（用其子按钮，或自绘时退回容器矩形）。
        if is_buttons_container(&class)
            || !unsafe { IsWindowVisible(child) }.as_bool()
            || !is_occupied_taskbar_class(&class)
        {
            continue;
        }
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(child, &mut rect) }.is_err() {
            continue;
        }
        // 交叉轴也必须与任务栏相交，避免把弹层里的控件算进来。
        let intersects = if edge.is_vertical() {
            rect.right > bar_rect.left && rect.left < bar_rect.right
        } else {
            rect.bottom > bar_rect.top && rect.top < bar_rect.bottom
        };
        if intersects {
            if let Some(span) = projected_interval(rect, edge, axis_start, axis_end) {
                raw.push(span);
            }
        }
    }

    // 任务列表容器横跨整片按钮区；有可见子按钮 HWND 时以子按钮为准（保留段间空隙），
    // 没有时（按钮自绘，无 HWND）用容器矩形代表这片区域已占用。
    for &child in &children {
        if !is_buttons_container(&window_class(child)) {
            continue;
        }
        let has_child_button = children.iter().any(|&candidate| {
            candidate != child
                && unsafe { IsWindowVisible(candidate) }.as_bool()
                && unsafe { GetAncestor(candidate, GA_PARENT) } == child
                && is_occupied_taskbar_class(&window_class(candidate))
        });
        if has_child_button {
            continue;
        }
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(child, &mut rect) }.is_ok() {
            if let Some(span) = projected_interval(rect, edge, axis_start, axis_end) {
                raw.push(span);
            }
        }
    }

    merge_intervals(&raw)
}

unsafe extern "system" fn collect_child_proc(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
    let children = unsafe { &mut *(lparam.0 as *mut Vec<HWND>) };
    if children.len() < 512 {
        children.push(hwnd);
    }
    windows::core::BOOL(1)
}

/// 任务栏上视为"已占用"的控件类（UIA 的 Button/CheckBox/ListItem/ComboBox/Edit
/// 在 Win32 侧的近似）。不含按钮容器本身。
fn is_occupied_taskbar_class(class: &str) -> bool {
    matches!(
        class,
        "ToolbarWindow32"
            | "MSTaskSwWClass"
            | "Button"
            | "Start"
            | "TrayClockWClass"
            | "SysPager"
            | "TrayNotifyWnd"
    )
}

fn is_buttons_container(class: &str) -> bool {
    matches!(class, "MSTaskListWClass" | "TaskList")
}

/// 纯函数：在 `[0,total]` 轴上找一段长度 `needed`、离 `anchor` 最近的空闲区间。
/// 占用区间按原版规则裁剪、加安全间隙并合并；返回相对轴起点的 `(start, start+needed)`。
/// 找不到（needed 非法/超过 total/没有足够宽的空隙）时返回 None。
#[cfg(test)]
pub fn first_free_interval(
    occupied: &[(i32, i32)],
    needed: i32,
    total: i32,
    anchor: i32,
) -> Option<(i32, i32)> {
    first_free_interval_fitting(occupied, needed, total, anchor, needed)
}

/// 与原版 `TaskbarFreeSpaceLayout.TryPlace` 对齐：若空闲缝隙宽度介于 `[min_length, needed)`，
/// 允许收缩窗口长度以贴合空白区（避免直接重叠任务栏图标）；找不到至少 `min_length` 的空隙时返回 None。
pub(super) fn first_free_interval_fitting(
    occupied: &[(i32, i32)],
    needed: i32,
    total: i32,
    anchor: i32,
    min_length: i32,
) -> Option<(i32, i32)> {
    let min_len = min_length.max(1);
    if needed <= 0 || total <= 0 || needed < min_len || min_len > total {
        return None;
    }
    let mut blocked: Vec<(i32, i32)> = Vec::with_capacity(occupied.len());
    for &(start, end) in occupied {
        if end <= start || end <= 0 || start >= total {
            continue;
        }
        let clipped_start = start.max(0).min(total);
        let clipped_end = end.max(0).min(total);
        let expanded_start = (clipped_start - OCCUPANCY_SAFETY_GAP).max(0);
        let expanded_end = (clipped_end + OCCUPANCY_SAFETY_GAP).min(total);
        if expanded_end > expanded_start {
            blocked.push((expanded_start, expanded_end));
        }
    }
    let blocked = merge_intervals(&blocked);

    let mut best: Option<(i32, i32, i32)> = None; // (start, length, distance)
    let mut gap_start = 0;
    for &(start, end) in &blocked {
        consider_gap(gap_start, start, needed, min_len, total, anchor, &mut best);
        gap_start = end;
    }
    consider_gap(gap_start, total, needed, min_len, total, anchor, &mut best);

    best.map(|(start, len, _)| (start, start + len))
}

fn consider_gap(
    gap_start: i32,
    gap_end: i32,
    needed: i32,
    min_length: i32,
    total: i32,
    anchor: i32,
    best: &mut Option<(i32, i32, i32)>,
) {
    let gap_len = gap_end.saturating_sub(gap_start);
    if gap_len < min_length {
        return;
    }
    let length = needed.min(gap_len);
    let candidate = anchor.clamp(gap_start, gap_end - length);
    // 与原版 CompareDistance 一致：anchor<0 取最靠前，anchor>total 取最靠后，
    // 其余取离 anchor 最近的段；同距离时优先更宽的空隙，再取起点更小的（稳定）。
    let distance = if anchor < 0 {
        candidate
    } else if anchor > total {
        -candidate
    } else {
        (candidate - anchor).abs()
    };
    let better = match *best {
        None => true,
        Some((best_start, best_len, best_distance)) => {
            distance < best_distance
                || (distance == best_distance
                    && (length > best_len || (length == best_len && candidate < best_start)))
        }
    };
    if better {
        *best = Some((candidate, length, distance));
    }
}

#[cfg(test)]
mod taskbar_avoidance_tests {
    use super::*;

    #[test]
    fn windows_11_alignment_defaults_to_center_only_for_missing_value() {
        use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};

        assert!(taskbar_alignment_is_centered(ERROR_SUCCESS, 1));
        assert!(taskbar_alignment_is_centered(ERROR_FILE_NOT_FOUND, 0));
        assert!(!taskbar_alignment_is_centered(ERROR_SUCCESS, 0));
        assert!(!taskbar_alignment_is_centered(ERROR_SUCCESS, 2));
        assert!(!taskbar_alignment_is_centered(ERROR_ACCESS_DENIED, 1));
    }

    #[test]
    fn merge_intervals_coalesces_overlaps_and_drops_empty_ranges() {
        assert_eq!(
            merge_intervals(&[(300, 400), (0, 100), (90, 180), (500, 600)]),
            vec![(0, 180), (300, 400), (500, 600)]
        );
        // 零长区间被丢弃；负数区间保留（调用方 first_free_interval 会裁剪）。
        assert_eq!(merge_intervals(&[(10, 10), (-5, -1)]), vec![(-5, -1)]);
    }

    #[test]
    fn first_free_interval_picks_gap_closest_to_anchor() {
        let occupied = [(0, 100), (300, 400)];
        // 8px 间隙后剩余 (108,292) 与 (408,500)；anchor=120 落在第一段内。
        assert_eq!(first_free_interval(&occupied, 80, 500, 120), Some((120, 200)));
        // 偏好靠右时选择第二段，并夹到该段右边界。
        assert_eq!(first_free_interval(&occupied, 80, 500, 450), Some((420, 500)));
    }

    #[test]
    fn first_free_interval_merges_nearby_blocks_and_honours_safety_margin() {
        // 两段被 8px 间隙合并为 (92,268)，只剩 (0,92) 和 (268,400)。
        let occupied = [(100, 200), (180, 260)];
        assert_eq!(first_free_interval(&occupied, 50, 400, 270), Some((270, 320)));
        // 中间 40px 缝隙被间隙吃掉后放不下 60px 歌词。
        assert_eq!(first_free_interval(&[(0, 200), (240, 500)], 60, 500, 220), None);
    }

    #[test]
    fn first_free_interval_rejects_impossible_requests() {
        assert_eq!(first_free_interval(&[], 0, 500, 0), None);
        assert_eq!(first_free_interval(&[], -10, 500, 0), None);
        assert_eq!(first_free_interval(&[], 501, 500, 0), None);
        assert_eq!(first_free_interval(&[(0, 500)], 10, 500, 250), None);
    }

    #[test]
    fn first_free_interval_handles_out_of_range_anchors() {
        let occupied = [(200, 300)];
        // anchor<0：最靠前的间隙优先。
        assert_eq!(first_free_interval(&occupied, 50, 500, -100), Some((0, 50)));
        // anchor>total：最靠后的间隙优先。
        assert_eq!(first_free_interval(&occupied, 50, 500, 999), Some((450, 500)));
    }

    #[test]
    fn normalize_occupied_handles_secondary_monitor_origins() {
        // 右侧副屏任务栏 [1920, 3840]，图标占用 [1920, 2100] 与 [3600, 3840]
        let rel = normalize_occupied_to_relative(&[(1920, 2100), (3600, 3840)], 1920, 3840);
        assert_eq!(rel, vec![(0, 180), (1680, 1920)]);
        assert_eq!(first_free_interval(&rel, 420, 1920, 0), Some((188, 608)));

        // 左侧负坐标副屏 [-1920, 0]，图标占用 [-1920, -1700]
        let neg = normalize_occupied_to_relative(&[(-1920, -1700)], -1920, 0);
        assert_eq!(neg, vec![(0, 220)]);
        assert_eq!(first_free_interval(&neg, 420, 1920, 0), Some((228, 648)));
    }

    #[test]
    fn first_free_interval_fitting_shrinks_into_narrower_gap() {
        // 居中任务栏图标 [600, 1320]，左侧空白 [0, 592] 可以放下 420；若申请 700 则收缩到 592。
        let occupied = [(600, 1320), (1650, 1920)];
        assert_eq!(first_free_interval_fitting(&occupied, 700, 1920, 0, 100), Some((0, 592)));
        assert_eq!(first_free_interval_fitting(&occupied, 420, 1920, 0, 100), Some((0, 420)));
    }

    #[test]
    fn cover_hit_test_supports_both_left_and_right_cover_positions() {
        assert!(is_cover_hit_x(110, 100, 520, true, false, 60));
        assert!(!is_cover_hit_x(200, 100, 520, true, false, 60));
        assert!(is_cover_hit_x(500, 100, 520, true, true, 60));
        assert!(!is_cover_hit_x(110, 100, 520, true, true, 60));
        assert!(!is_cover_hit_x(110, 100, 520, false, false, 60));
    }

    #[test]
    fn clamp_rect_origin_keeps_windows_inside_work_area() {
        let work = RECT { left: 0, top: 0, right: 1920, bottom: 1032 };
        assert_eq!(clamp_rect_origin(-50, -20, 420, 48, work), (0, 0));
        assert_eq!(clamp_rect_origin(1800, 1010, 420, 48, work), (1500, 984));
        assert_eq!(clamp_rect_origin(200, 300, 420, 48, work), (200, 300));
    }
}

