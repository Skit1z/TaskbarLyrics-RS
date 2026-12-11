//! Port of TaskbarLyrics' host-backdrop + Gaussian blur + tint Composition card.
//! A separate non-layered HWND sits behind GPUI's transparent content window.
use std::cell::{Cell, RefCell};
use std::sync::OnceLock;
use windows::core::{implement, Interface, Result, GUID, HSTRING, PCWSTR};
use windows::Foundation::{IPropertyValue, PropertyValue};
use windows::Graphics::Effects::{IGraphicsEffect, IGraphicsEffect_Impl, IGraphicsEffectSource, IGraphicsEffectSource_Impl};
use windows::System::{DispatcherQueue, DispatcherQueueController};
use windows::UI::{Color, Composition::*};
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
    DWMWINDOWATTRIBUTE,
};
use windows::Win32::Graphics::Gdi::{CreateRoundRectRgn, DeleteObject, SetWindowRgn};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::WinRT::{CreateDispatcherQueueController, DispatcherQueueOptions, DQTYPE_THREAD_CURRENT, DQTAT_COM_STA};
use windows::Win32::System::WinRT::Composition::ICompositorDesktopInterop;
use windows::Win32::System::WinRT::Graphics::Direct2D::{
    IGraphicsEffectD2D1Interop, IGraphicsEffectD2D1Interop_Impl,
    GRAPHICS_EFFECT_PROPERTY_MAPPING, GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::Vector2;

struct Runtime { compositor: Compositor, _queue: Option<DispatcherQueueController> }
thread_local! { static RUNTIME: RefCell<Option<Runtime>> = const { RefCell::new(None) }; }

fn compositor() -> Result<Compositor> {
    RUNTIME.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_none() {
            let queue = if DispatcherQueue::GetForCurrentThread().is_ok() { None } else {
                // SAFETY: CreateDispatcherQueueController takes the options struct by value and returns an owned COM controller, so no pointer or lifetime contract is involved and any failure is propagated by the ? operator.
                Some(unsafe { CreateDispatcherQueueController(DispatcherQueueOptions {
                    dwSize: std::mem::size_of::<DispatcherQueueOptions>() as u32,
                    threadType: DQTYPE_THREAD_CURRENT, apartmentType: DQTAT_COM_STA,
                }) }?)
            };
            *slot = Some(Runtime { compositor: Compositor::new()?, _queue: queue });
        }
        let runtime = slot.as_ref().ok_or(windows::Win32::Foundation::E_UNEXPECTED)?;
        Ok(runtime.compositor.clone())
    })
}

#[implement(IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffectD2D1Interop)]
struct GaussianBlur { amount: f32, source: IGraphicsEffectSource, name: RefCell<HSTRING> }
impl IGraphicsEffectSource_Impl for GaussianBlur_Impl {}
impl IGraphicsEffect_Impl for GaussianBlur_Impl {
    fn Name(&self) -> Result<HSTRING> { Ok(self.name.borrow().clone()) }
    fn SetName(&self, name: &HSTRING) -> Result<()> { *self.name.borrow_mut() = name.clone(); Ok(()) }
}
fn invalid_argument() -> windows::core::Error {
    windows::core::Error::from_hresult(windows::core::HRESULT(0x80070057u32 as i32))
}
impl IGraphicsEffectD2D1Interop_Impl for GaussianBlur_Impl {
    fn GetEffectId(&self) -> Result<GUID> { Ok(GUID::from_u128(0x1feb6d69_2fe6_4ac9_8c58_1d7f93e7a6a5)) }
    fn GetNamedPropertyMapping(&self, name: &PCWSTR, index: *mut u32, mapping: *mut GRAPHICS_EFFECT_PROPERTY_MAPPING) -> Result<()> {
        // SAFETY: name is a caller-supplied NUL-terminated UTF-16 string owned by the effect framework for the whole call, which is exactly what PCWSTR::to_string requires in order to read up to that terminator.
        let index_value = match unsafe { name.to_string()? }.as_str() {
            "BlurAmount" => 0, "Optimization" => 1, "BorderMode" => 2, _ => return Err(invalid_argument()),
        };
        if index.is_null() || mapping.is_null() { return Err(invalid_argument()); }
        // SAFETY: Both output pointers were checked for null on the line above, and the D2D effect runtime guarantees they reference writable, aligned u32 storage owned by the caller for this call.
        unsafe { *index = index_value; *mapping = GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT; }
        Ok(())
    }
    fn GetPropertyCount(&self) -> Result<u32> { Ok(3) }
    fn GetProperty(&self, index: u32) -> Result<IPropertyValue> {
        match index {
            0 => PropertyValue::CreateSingle(self.amount)?.cast(),
            1 | 2 => PropertyValue::CreateUInt32(1)?.cast(), // balanced; hard borders
            _ => Err(invalid_argument()),
        }
    }
    fn GetSource(&self, index: u32) -> Result<IGraphicsEffectSource> {
        if index == 0 { Ok(self.source.clone()) } else { Err(invalid_argument()) }
    }
    fn GetSourceCount(&self) -> Result<u32> { Ok(1) }
}

struct NativeWindow(HWND);
impl Drop for NativeWindow {
    fn drop(&mut self) {
        // SAFETY: self.0 is an HWND created by CreateWindowExW and owned by this NativeWindow, and Drop runs at most once, so DestroyWindow never touches a stale or foreign handle.
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

/// 材质配置输入：浅色/深色主题与浮动面板/任务栏面板两种宿主形态。
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct MaterialInputs {
    pub light: bool,
    pub floating: bool,
}

pub struct Material {
    target: DesktopWindowTarget,
    compositor: Compositor,
    factory: RefCell<CompositionEffectFactory>,
    root: ContainerVisual,
    blur: SpriteVisual,
    tint: SpriteVisual,
    geometry: CompositionRoundedRectangleGeometry,
    tint_brush: CompositionColorBrush,
    window: NativeWindow,
    last_bounds: Cell<Option<(i32, i32, i32, i32)>>,
    shown: Cell<bool>,
    last_opacity: Cell<f32>,
    last_tint: Cell<Option<Color>>,
    last_blur: Cell<f32>,
}

// SAFETY: This is a Win32 window procedure that the system invokes with a live HWND from the class we registered, and it forwards the raw parameter words unchanged to DefWindowProcW.
unsafe extern "system" fn material_proc(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if message == WM_NCHITTEST { return LRESULT(HTTRANSPARENT as isize); }
    if message == WM_MOUSEACTIVATE { return LRESULT(MA_NOACTIVATE as isize); }
    // SAFETY: DefWindowProcW receives the exact hwnd, message and w/l values the system supplied to this window procedure, so every handle and pointer is valid for the duration of the call.
    unsafe { DefWindowProcW(hwnd, message, w, l) }
}

impl Material {
    pub fn new(inputs: MaterialInputs, scale: f32) -> Result<Self> {
        let floating = inputs.floating;
        let compositor = compositor()?;
        static CLASS: OnceLock<u16> = OnceLock::new();
        // SAFETY: GetModuleHandleW(None) takes no pointer arguments and only returns a handle to the already-loaded process image, with the null failure case propagated by the ? operator.
        let instance = unsafe { GetModuleHandleW(None) }?;
        // SAFETY: The WNDCLASSW is a temporary whose address is valid for the call, its class-name literal is NUL-terminated, and material_proc matches the WNDPROC signature the class requires.
        CLASS.get_or_init(|| unsafe { RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(material_proc), hInstance: instance.into(),
            lpszClassName: windows::core::w!("taskbar-lyrics-material"), ..Default::default()
        }) });
        // SAFETY: All string arguments are NUL-terminated static literals, parent and menu are None, and the returned HWND is immediately wrapped in NativeWindow, which owns and destroys it.
        let window = NativeWindow(unsafe { CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP | WS_EX_TRANSPARENT,
            windows::core::w!("taskbar-lyrics-material"), windows::core::w!("TaskbarLyrics material"),
            WS_POPUP, -32000, -32000, 1, 1, None, None, Some(instance.into()), None,
        ) }?);
        let enabled = 1u32;
        // SAFETY: window.0 is the live HWND created just above, and the attribute blob is a stack u32 whose exact 4-byte length is passed, which is what Windows expects for this window attribute.
        unsafe { DwmSetWindowAttribute(window.0, DWMWINDOWATTRIBUTE(17), &enabled as *const _ as _, 4) }?;
        // 禁止 Windows 11 为材质宿主弹窗自动绘制灰色圆角边框（避免隐藏/透明瞬间出现空框残影）。
        let no_border: u32 = 0xFFFFFFFE;
        // SAFETY: no_border is a live stack u32 that Windows only reads during the call and 4 is its exact byte length; a failure just means the attribute is unsupported and is deliberately ignored.
        let _ = unsafe { DwmSetWindowAttribute(window.0, DWMWA_BORDER_COLOR, &no_border as *const _ as _, 4) };
        let no_round = DWMWCP_DONOTROUND.0;
        // SAFETY: no_round is a stack u32 whose address and 4-byte size are passed consistently, and DwmSetWindowAttribute only reads that blob for the duration of the call.
        let _ = unsafe { DwmSetWindowAttribute(window.0, DWMWA_WINDOW_CORNER_PREFERENCE, &no_round as *const _ as _, 4) };
        let interop: ICompositorDesktopInterop = compositor.cast()?;
        // SAFETY: interop is a successfully cast ICompositorDesktopInterop for the live compositor, and the HWND supplied is the material window that outlives the returned DesktopWindowTarget.
        let target = unsafe { interop.CreateDesktopWindowTarget(window.0, true) }?;
        let root = compositor.CreateContainerVisual()?;
        root.SetOpacity(0.0)?;
        target.SetRoot(&root)?;
        let backdrop = compositor.CreateHostBackdropBrush()?;
        let source = CompositionEffectSourceParameter::Create(&HSTRING::from("Backdrop"))?;
        let effect: IGraphicsEffect = GaussianBlur {
            amount: if floating { 32.0 } else { 24.0 } * scale,
            source: source.cast()?, name: RefCell::new(HSTRING::from("Blur")),
        }.into();
        let factory = compositor.CreateEffectFactory(&effect)?;
        let brush = factory.CreateBrush()?;
        brush.SetSourceParameter(&HSTRING::from("Backdrop"), &backdrop)?;
        let blur = compositor.CreateSpriteVisual()?;
        blur.SetBrush(&brush)?;
        let tint_brush = compositor.CreateColorBrush()?;
        let tint = compositor.CreateSpriteVisual()?;
        tint.SetBrush(&tint_brush)?;
        let geometry = compositor.CreateRoundedRectangleGeometry()?;
        let clip = compositor.CreateGeometricClipWithGeometry(&geometry)?;
        blur.SetClip(&clip)?;
        tint.SetClip(&clip)?;
        root.Children()?.InsertAtTop(&blur)?;
        root.Children()?.InsertAtTop(&tint)?;
        let material = Self { target, compositor, factory: RefCell::new(factory), root, blur, tint, geometry, tint_brush, window,
            last_bounds: Cell::new(None), shown: Cell::new(false), last_opacity: Cell::new(0.0), last_tint: Cell::new(None), last_blur: Cell::new(if floating {32.0*scale} else {24.0*scale}) };
        material.configure(inputs)?;
        Ok(material)
    }

    pub fn configure(&self, inputs: MaterialInputs) -> Result<()> {
        let MaterialInputs { light, floating } = inputs;
        let (brightness, opacity, amount) = crate::config::peek(|cfg| {
            if floating {
                (cfg.floating_panel_brightness.clamp(0.0, 1.0),
                 cfg.floating_panel_opacity.clamp(0.0, 1.0),
                 cfg.floating_panel_blur.clamp(0.0, 64.0))
            } else {
                (cfg.appearance.brightness.clamp(0, 100) as f32 / 100.0,
                 cfg.appearance.opacity.clamp(0, 100) as f32 / 100.0,
                 cfg.appearance.blur.clamp(0, 100) as f32)
            }
        });
        if self.last_blur.get() != amount {
            let source = CompositionEffectSourceParameter::Create(&HSTRING::from("Backdrop"))?;
            let effect: IGraphicsEffect = GaussianBlur { amount, source: source.cast()?, name: RefCell::new(HSTRING::from("Blur")) }.into();
            let factory = self.compositor.CreateEffectFactory(&effect)?;
            let brush = factory.CreateBrush()?;
            brush.SetSourceParameter(&HSTRING::from("Backdrop"), &self.compositor.CreateHostBackdropBrush()?)?;
            self.blur.SetBrush(&brush)?;
            *self.factory.borrow_mut() = factory;
            self.last_blur.set(amount);
        }
        let color = tint_color(if light { ThemeShade::Light } else { ThemeShade::Dark }, brightness, opacity);
        if self.last_tint.get() != Some(color) {
            self.tint_brush.SetColor(color)?;
            self.last_tint.set(Some(color));
        }
        Ok(())
    }

    pub fn update(&self, owner: HWND, opacity: f32, scale: f32) -> Result<()> {
        let mut rect = windows::Win32::Foundation::RECT::default();
        // SAFETY: owner is GPUI's live top-level HWND and rect is an initialized stack RECT, so Windows gets a valid aligned destination for its output, with the error case propagated by ?.
        unsafe { GetWindowRect(owner, &mut rect) }?;
        self.update_bounds(owner, rect, opacity, scale)
    }

    pub(crate) fn update_bounds(&self, owner: HWND, rect: windows::Win32::Foundation::RECT, opacity: f32, scale: f32) -> Result<()> {
        let first_show = !self.shown.get();
        self.position_rect(owner, rect, scale)?;
        let opacity = opacity.clamp(0.0, 1.0);
        if self.last_opacity.get() != opacity {
            self.root.SetOpacity(opacity)?;
            self.last_opacity.set(opacity);
        }
        self.show_below(owner)?;
        if first_show { let _ = self.compositor.RequestCommitAsync(); }
        Ok(())
    }

    /// Configure the real card bounds and flush Composition before showing it.
    /// This must also run for a prewarmed, hidden panel.
    pub fn prepare(&self, owner: HWND, scale: f32) -> Result<windows_future::IAsyncAction> {
        self.position(owner, scale)?;
        self.compositor.RequestCommitAsync()
    }

    pub fn is_loaded(&self) -> bool {
        self.factory.borrow().LoadStatus().is_ok_and(|status| status == CompositionEffectFactoryLoadStatus::Success)
    }

    fn position(&self, owner: HWND, scale: f32) -> Result<()> {
        let mut rect = windows::Win32::Foundation::RECT::default();
        // SAFETY: owner is the caller's live window handle and rect is a default-initialized stack RECT, so the output pointer is writable and correctly aligned for GetWindowRect to fill in.
        unsafe { GetWindowRect(owner, &mut rect) }?;
        self.position_rect(owner, rect, scale)
    }

    fn position_rect(&self, owner: HWND, rect: windows::Win32::Foundation::RECT, scale: f32) -> Result<()> {
        let size = Vector2 { X: (rect.right - rect.left) as f32, Y: (rect.bottom - rect.top) as f32 };
        let prev = self.last_bounds.get();
        let bounds = (rect.left, rect.top, size.X as i32, size.Y as i32);
        if prev != Some(bounds) {
            let size_changed = prev.is_none_or(|(_, _, w, h)| w != bounds.2 || h != bounds.3);
            if size_changed {
                self.root.SetSize(size)?;
                self.blur.SetSize(size)?;
                self.tint.SetSize(size)?;
                self.geometry.SetSize(size)?;
                self.geometry.SetCornerRadius(Vector2 { X: 12.0 * scale, Y: 12.0 * scale })?;
                // SAFETY: CreateRoundRectRgn returns an owned GDI region, SetWindowRgn takes ownership on success, and the failure branch deletes it exactly once, so nothing leaks or is double-freed.
                unsafe {
                    let region = CreateRoundRectRgn(0, 0, size.X as i32 + 1, size.Y as i32 + 1,
                        (24.0 * scale) as i32, (24.0 * scale) as i32);
                    if SetWindowRgn(self.window.0, Some(region), false) == 0 { let _ = DeleteObject(region.into()); }
                }
            }
            self.last_bounds.set(Some(bounds));
            // SAFETY: Both handles are live windows owned elsewhere in this module, no pointer arguments are passed, and a failure is propagated by ? without leaving partial state behind.
            unsafe { SetWindowPos(self.window.0, Some(owner), rect.left, rect.top,
                size.X as i32, size.Y as i32, SWP_NOACTIVATE) }?;
        }
        Ok(())
    }

    fn show_below(&self, owner: HWND) -> Result<()> {
        // SAFETY: GetWindowLongPtrW only reads the style bits of an existing HWND and takes no pointers; both call sites pass live window handles owned by this process.
        let topmost = |hwnd| unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } & WS_EX_TOPMOST.0 as isize != 0;
        let owner_topmost = topmost(owner);
        if owner_topmost != topmost(self.window.0) {
            // SAFETY: The handles are live windows and the insert-after pseudo-handle is a constant, with SWP_NOMOVE and SWP_NOSIZE preventing any geometry write, so the call only reorders z-order.
            unsafe { SetWindowPos(self.window.0, Some(if owner_topmost { HWND_TOPMOST } else { HWND_NOTOPMOST }),
                0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) }?;
        }
        // SAFETY: owner is a live HWND and GetWindow only walks the window list; a null or unusable result is turned into None by .ok() before the handle reaches any later use.
        let mut next = unsafe { GetWindow(owner, GW_HWNDNEXT) }.ok();
        while let Some(hwnd) = next {
            // SAFETY: hwnd comes from a successful GetWindow enumeration and is only compared and queried here, so IsWindowVisible receives a handle that still belongs to a window in this station.
            if hwnd == self.window.0 || unsafe { IsWindowVisible(hwnd) }.as_bool() { break; }
            // SAFETY: hwnd is a live window returned by the previous GetWindow call, and the result is immediately normalized with .ok() so a null handle never reaches later code.
            next = unsafe { GetWindow(hwnd, GW_HWNDNEXT) }.ok();
        }
        let adjacent = next == Some(self.window.0);
        if !self.shown.get() || !adjacent {
            let (x, y, width, height) = self.last_bounds.get().unwrap_or((0, 0, 1, 1));
            // SAFETY: Both handles are live windows, the bounds come from a rectangle recorded earlier, and SetWindowPos only consumes scalar values, with failure propagated by the ? operator.
            unsafe { SetWindowPos(self.window.0, Some(owner), x, y,
                width, height, SWP_NOACTIVATE | SWP_SHOWWINDOW) }?;
            self.shown.set(true);
        }
        Ok(())
    }

    pub(crate) fn visible_hwnd(&self) -> Option<HWND> {
        self.shown.get().then_some(self.window.0)
    }

    pub(crate) fn note_translation(&self, dx: i32, dy: i32) {
        if let Some((x, y, w, h)) = self.last_bounds.get() {
            self.last_bounds.set(Some((x + dx, y + dy, w, h)));
        }
    }

    pub fn hide(&self) {
        if !self.shown.replace(false) { return; }
        self.last_opacity.set(0.0);
        let _ = self.root.SetOpacity(0.0);
        // SAFETY: self.window.0 is the HWND owned by this Material's NativeWindow and still alive at this point, and ShowWindow only toggles visibility without any pointer arguments.
        let _ = unsafe { ShowWindow(self.window.0, SW_HIDE) };
    }
}

impl Drop for Material { fn drop(&mut self) { self.hide(); let _ = self.target.Close(); } }

/// 着色明暗：浅色主题下把底色提亮，深色主题下压暗。
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum ThemeShade {
    Light,
    Dark,
}

fn tint_color(shade: ThemeShade, brightness: f32, opacity: f32) -> Color {
    let level = match shade {
        // 浅端 180→200（斜率 75→55，上端仍 255）：默认亮度 0.20 时 level=211，
        // 对未唱色 0x595959 的实底 WCAG 对比度约 4.68（原 180 端点为 195 / 3.97）。
        ThemeShade::Light => 200.0 + 55.0 * brightness,
        ThemeShade::Dark => 24.0 + 140.0 * brightness,
    };
    let level = level.round() as u8;
    Color { A: (255.0 * opacity).round() as u8, R: level, G: level, B: level }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tint_color_default_levels() {
        let light = tint_color(ThemeShade::Light, 0.20, 0.65);
        assert_eq!((light.A, light.R, light.G, light.B), (166, 211, 211, 211));
        let dark = tint_color(ThemeShade::Dark, 0.25, 0.55);
        assert_eq!((dark.A, dark.R), (140, 59));
    }
}
