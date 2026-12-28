//! The reusable glass panel: a live blurred backdrop, a tint, and a Direct2D
//! content layer, composed by the GPU through Windows.UI.Composition. The dock,
//! the island, the taskbar and the Start menu are all one of these.

use windows::core::{Interface, Result, BOOL, PCWSTR};
use windows::Foundation::Size;
use windows::Graphics::DirectX::{DirectXAlphaMode, DirectXPixelFormat};
use windows::Win32::Foundation::{HMODULE, HWND, POINT, SIZE};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateDevice, ID2D1DeviceContext, ID2D1RenderTarget, D2D1_ROUNDED_RECT,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, DWRITE_FACTORY_TYPE_SHARED,
};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_HOSTBACKDROPBRUSH};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{CreateRoundRectRgn, SetWindowRgn};
use windows::Win32::Graphics::Imaging::{CLSID_WICImagingFactory, IWICImagingFactory};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::WinRT::Composition::{
    ICompositionDrawingSurfaceInterop, ICompositorDesktopInterop, ICompositorInterop,
};
use windows::Win32::UI::WindowsAndMessaging::{
    SetWindowPos, HWND_TOP, HWND_TOPMOST, SWP_NOACTIVATE,
};
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::{
    CompositionColorBrush, CompositionDrawingSurface, CompositionGraphicsDevice,
    CompositionRoundedRectangleGeometry, Compositor, ContainerVisual, SpriteVisual,
};
use windows::UI::Color;
use windows_numerics::{Matrix3x2, Vector2, Vector3};

use crate::win;

pub use crate::layout::Bounds;

impl Bounds {
    pub fn rect(&self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.x + self.w, bottom: self.y + self.h }
    }
}

/// Devices and factories shared by every panel.
pub struct Renderer {
    compositor: Compositor,
    graphics: CompositionGraphicsDevice,
    pub dwrite: IDWriteFactory,
    pub wic: IWICImagingFactory,
}

impl Renderer {
    pub fn new() -> Result<Self> {
        let compositor = Compositor::new()?;
        let mut device = None;
        // WARP (software) Direct2D on purpose: we repaint small surfaces
        // rarely, and a hardware device maps the GPU driver into the process,
        // which costs tens of MB. Blur and blending still run on the GPU.
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )?;
        }
        let device = device.ok_or_else(windows::core::Error::from_thread)?;
        let dxgi: IDXGIDevice = device.cast()?;
        let d2d = unsafe { D2D1CreateDevice(&dxgi, None)? };
        let interop: ICompositorInterop = compositor.cast()?;
        let graphics = unsafe { interop.CreateGraphicsDevice(&d2d)? };

        Ok(Self {
            compositor,
            graphics,
            dwrite: unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? },
            wic: unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)? },
        })
    }
}

pub struct Glass {
    pub hwnd: HWND,
    _target: DesktopWindowTarget,
    /// Clipped to the rounded shape; holds the backdrop and tint.
    panel: ContainerVisual,
    backdrop: SpriteVisual,
    tint: SpriteVisual,
    tint_brush: CompositionColorBrush,
    shape: CompositionRoundedRectangleGeometry,
    /// Not clipped, so dock icons can rise above the panel.
    content: SpriteVisual,
    surface: CompositionDrawingSurface,
    size: (i32, i32),
    region: [i32; 5],
}

impl Glass {
    pub fn new(renderer: &Renderer, title: PCWSTR) -> Result<Self> {
        Self::on(renderer, win::create_overlay(title)?)
    }

    /// A panel that takes the keyboard when shown.
    pub fn popup(renderer: &Renderer, title: PCWSTR) -> Result<Self> {
        Self::on(renderer, win::create_popup(title)?)
    }

    fn on(renderer: &Renderer, hwnd: HWND) -> Result<Self> {
        let enabled = BOOL::from(true);
        unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_HOSTBACKDROPBRUSH,
                &enabled as *const BOOL as *const _,
                size_of::<BOOL>() as u32,
            )?;
        }

        let compositor = &renderer.compositor;
        let desktop: ICompositorDesktopInterop = compositor.cast()?;
        let target = unsafe { desktop.CreateDesktopWindowTarget(hwnd, false)? };

        let root = compositor.CreateContainerVisual()?;
        let panel = compositor.CreateContainerVisual()?;
        let shape = compositor.CreateRoundedRectangleGeometry()?;
        panel.SetClip(&compositor.CreateGeometricClipWithGeometry(&shape)?)?;

        let backdrop = compositor.CreateSpriteVisual()?;
        backdrop.SetBrush(&compositor.CreateHostBackdropBrush()?)?;
        let tint = compositor.CreateSpriteVisual()?;
        let tint_brush = compositor.CreateColorBrushWithColor(Color::default())?;
        tint.SetBrush(&tint_brush)?;
        panel.Children()?.InsertAtTop(&backdrop)?;
        panel.Children()?.InsertAtTop(&tint)?;

        let surface = renderer.graphics.CreateDrawingSurface(
            Size { Width: 1.0, Height: 1.0 },
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            DirectXAlphaMode::Premultiplied,
        )?;
        let content = compositor.CreateSpriteVisual()?;
        content.SetBrush(&compositor.CreateSurfaceBrushWithSurface(&surface)?)?;

        root.Children()?.InsertAtTop(&panel)?;
        root.Children()?.InsertAtTop(&content)?;
        target.SetRoot(&root)?;

        Ok(Self {
            hwnd,
            _target: target,
            panel,
            backdrop,
            tint,
            tint_brush,
            shape,
            content,
            surface,
            size: (1, 1),
            region: [0; 5],
        })
    }

    /// An ordinary window, which others can cover.
    pub fn window(renderer: &Renderer, title: PCWSTR) -> Result<Self> {
        Self::on(renderer, win::create_window(title)?)
    }

    /// Moves and sizes the window, in screen pixels, above everything.
    pub fn place(&mut self, x: i32, y: i32, w: i32, h: i32) -> Result<()> {
        self.place_after(HWND_TOPMOST, x, y, w, h)
    }

    /// The same for an ordinary window, which comes to the front of its kind.
    pub fn place_normal(&mut self, x: i32, y: i32, w: i32, h: i32) -> Result<()> {
        self.place_after(HWND_TOP, x, y, w, h)
    }

    fn place_after(&mut self, after: HWND, x: i32, y: i32, w: i32, h: i32) -> Result<()> {
        unsafe { SetWindowPos(self.hwnd, Some(after), x, y, w, h, SWP_NOACTIVATE)? };
        if self.size != (w, h) {
            let interop: ICompositionDrawingSurfaceInterop = self.surface.cast()?;
            unsafe { interop.Resize(SIZE { cx: w, cy: h })? };
            self.content.SetSize(Vector2 { X: w as f32, Y: h as f32 })?;
            self.size = (w, h);
        }
        Ok(())
    }

    /// Sets the visible glass shape, in window pixels.
    pub fn set_panel(&self, bounds: Bounds, radius: f32) -> Result<()> {
        let size = Vector2 { X: bounds.w, Y: bounds.h };
        self.panel.SetOffset(Vector3 { X: bounds.x, Y: bounds.y, Z: 0.0 })?;
        self.panel.SetSize(size)?;
        self.backdrop.SetSize(size)?;
        self.tint.SetSize(size)?;
        self.shape.SetSize(size)?;
        self.shape.SetCornerRadius(Vector2 { X: radius, Y: radius })
    }

    pub fn set_tint(&self, color: Color) -> Result<()> {
        self.tint_brush.SetColor(color)
    }

    /// Limits where the window catches the mouse, so clicks around the panel
    /// reach whatever is underneath. One pixel larger than the shape so the
    /// compositor's anti-aliased edge is not cut.
    pub fn set_input_region(&mut self, bounds: Bounds, radius: f32) {
        let next = [
            bounds.x as i32 - 1,
            bounds.y as i32 - 1,
            (bounds.x + bounds.w) as i32 + 2,
            (bounds.y + bounds.h) as i32 + 2,
            (radius * 2.0) as i32,
        ];
        if next == self.region {
            return;
        }
        self.region = next;
        let [left, top, right, bottom, diameter] = next;
        unsafe {
            let region = CreateRoundRectRgn(left, top, right, bottom, diameter, diameter);
            // The window owns the region from here on.
            SetWindowRgn(self.hwnd, Some(region), true);
        }
    }

    /// Repaints the content layer. `paint` works in window pixels.
    pub fn draw(&self, paint: impl FnOnce(&ID2D1RenderTarget) -> Result<()>) -> Result<()> {
        let interop: ICompositionDrawingSurfaceInterop = self.surface.cast()?;
        let mut offset = POINT::default();
        unsafe {
            let context: ID2D1DeviceContext = interop.BeginDraw(None, &mut offset)?;
            // The plain render target interface avoids the device context's
            // differently shaped `DrawBitmap` overloads.
            let result = context.cast::<ID2D1RenderTarget>().and_then(|target| {
                target.SetDpi(96.0, 96.0);
                target.SetTransform(&Matrix3x2::translation(offset.x as f32, offset.y as f32));
                target.Clear(Some(&D2D1_COLOR_F::default()));
                target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                paint(&target)
            });
            // Always close the draw, or the surface stays locked.
            interop.EndDraw()?;
            result
        }
    }
}

/// Strokes the hairline just inside the panel edge.
pub fn draw_rim(
    target: &ID2D1RenderTarget,
    bounds: Bounds,
    radius: f32,
    color: D2D1_COLOR_F,
    width: f32,
) -> Result<()> {
    let inset = width / 2.0;
    let shape = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: bounds.x + inset,
            top: bounds.y + inset,
            right: bounds.x + bounds.w - inset,
            bottom: bounds.y + bounds.h - inset,
        },
        radiusX: radius - inset,
        radiusY: radius - inset,
    };
    unsafe {
        let brush = target.CreateSolidColorBrush(&color, None)?;
        target.DrawRoundedRectangle(&shape, &brush, width, None);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use windows::core::w;

    use super::*;
    use crate::testing;

    #[test]
    fn bounds_become_the_edges_direct2d_wants() {
        let edges = Bounds { x: 1.0, y: 2.0, w: 30.0, h: 40.0 }.rect();
        assert_eq!((edges.left, edges.top, edges.right, edges.bottom), (1.0, 2.0, 31.0, 42.0));
    }

    #[test]
    fn a_rim_is_drawn_on_any_target() {
        let wic = testing::wic();
        let canvas = testing::canvas(&wic, 40, 40);
        let bounds = Bounds { x: 0.0, y: 0.0, w: 40.0, h: 40.0 };
        draw_rim(&canvas, bounds, 8.0, D2D1_COLOR_F::default(), 1.0).unwrap();
        unsafe { canvas.EndDraw(None, None) }.unwrap();
    }

    #[test]
    fn a_panel_is_placed_shaped_and_painted() {
        let renderer = testing::renderer();
        let mut glass = Glass::new(renderer, w!("Vitrine test")).unwrap();
        glass.place(0, 0, 200, 100).unwrap();
        assert_eq!(glass.size, (200, 100));

        let shape = Bounds { x: 10.0, y: 10.0, w: 100.0, h: 50.0 };
        glass.set_panel(shape, 12.0).unwrap();
        glass.set_input_region(shape, 12.0);
        assert_eq!(glass.region, [9, 9, 112, 62, 24]);

        // A failed paint must not leave the surface locked for the next.
        assert!(glass.draw(|_| Err(windows::core::Error::empty())).is_err());
        glass.draw(|target| draw_rim(target, shape, 12.0, D2D1_COLOR_F::default(), 1.0)).unwrap();
    }
}
