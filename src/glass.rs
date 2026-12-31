//! The reusable glass panel: a live blurred backdrop, a tint, and a Direct2D
//! content layer, composed by the GPU through Windows.UI.Composition. The dock,
//! the island, the taskbar and the Start menu are all one of these.
//!
//! A panel is one or more pieces of glass with the desktop showing between them.
//! Over the pieces, and under the content, sit two lights the GPU moves without
//! any repainting: a lens that slides to whatever is pointed at, and a glow that
//! follows the pointer across the glass.

use std::cell::Cell;

use windows::core::{h, Interface, Result, BOOL, PCWSTR};
use windows::Foundation::{Size, TimeSpan};
use windows::Graphics::DirectX::{DirectXAlphaMode, DirectXPixelFormat};
use windows::Win32::Foundation::{HMODULE, HWND, POINT, SIZE};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D1_GRADIENT_STOP, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateDevice, ID2D1DeviceContext, ID2D1LinearGradientBrush, ID2D1RenderTarget,
    D2D1_EXTEND_MODE_CLAMP, D2D1_GAMMA_2_2, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES,
    D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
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
use windows::Win32::Graphics::Gdi::{
    CombineRgn, CreateRoundRectRgn, DeleteObject, SetWindowRgn, RGN_OR,
};
use windows::Win32::Graphics::Imaging::{CLSID_WICImagingFactory, IWICImagingFactory};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::WinRT::Composition::{
    ICompositionDrawingSurfaceInterop, ICompositorDesktopInterop, ICompositorInterop,
};
use windows::Win32::UI::WindowsAndMessaging::{
    SetWindowPos, SystemParametersInfoW, HWND_TOP, HWND_TOPMOST, SPI_GETCLIENTAREAANIMATION,
    SWP_NOACTIVATE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::{
    CompositionBrush, CompositionColorBrush, CompositionDrawingSurface, CompositionGraphicsDevice,
    CompositionRoundedRectangleGeometry, Compositor, ContainerVisual, SpriteVisual,
};
use windows::UI::Color;
use windows_numerics::{Matrix3x2, Vector2, Vector3};

use crate::theme::Theme;
use crate::{effect, win};

pub use crate::layout::Bounds;

impl Bounds {
    pub fn rect(&self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.x + self.w, bottom: self.y + self.h }
    }
}

/// How long the lens takes to get where it is going.
const GLIDE_MS: i64 = 130;
/// The width and height of the glow, in units.
const GLOW: f32 = 260.0;

/// Devices and factories shared by every panel.
pub struct Renderer {
    compositor: Compositor,
    graphics: CompositionGraphicsDevice,
    /// What every piece of glass shows of the desktop behind it.
    backdrop: CompositionBrush,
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
        // The plain backdrop does, where the richer one is refused.
        let backdrop = match effect::vivid_backdrop(&compositor) {
            Ok(vivid) => vivid,
            Err(_) => compositor.CreateHostBackdropBrush()?.cast()?,
        };

        Ok(Self {
            compositor,
            graphics,
            backdrop,
            dwrite: unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? },
            wic: unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)? },
        })
    }
}

/// A rounded clip that can be moved and resized.
struct Rounded {
    shape: CompositionRoundedRectangleGeometry,
}

impl Rounded {
    fn on(compositor: &Compositor, visual: &ContainerVisual) -> Result<Self> {
        let shape = compositor.CreateRoundedRectangleGeometry()?;
        visual.SetClip(&compositor.CreateGeometricClipWithGeometry(&shape)?)?;
        Ok(Self { shape })
    }

    fn set(&self, size: Vector2, radius: f32) -> Result<()> {
        self.shape.SetSize(size)?;
        self.shape.SetCornerRadius(Vector2 { X: radius, Y: radius })
    }
}

/// One piece of glass: the backdrop and its tint, clipped to a rounded shape.
struct Piece {
    node: ContainerVisual,
    clip: Rounded,
    backdrop: SpriteVisual,
    tint: SpriteVisual,
}

/// The sliding highlight behind what is pointed at.
struct Lens {
    node: SpriteVisual,
    clip: Rounded,
    brush: CompositionColorBrush,
    shown: Cell<bool>,
}

pub struct Glass {
    pub hwnd: HWND,
    _target: DesktopWindowTarget,
    /// Everything in the window, moved and faded as one when it opens.
    root: ContainerVisual,
    /// Holds the pieces, under the lights and the content.
    pieces: ContainerVisual,
    piece: Vec<Piece>,
    /// Where the pieces in use are.
    areas: Vec<Bounds>,
    radius: f32,
    backdrop: CompositionBrush,
    tint_brush: CompositionColorBrush,
    lens: Lens,
    /// Made the first time the pointer is over the glass.
    glow: Option<SpriteVisual>,
    /// Not clipped, so dock icons can rise above the panel.
    content: SpriteVisual,
    surface: CompositionDrawingSurface,
    size: (i32, i32),
    region: Vec<[i32; 5]>,
}

impl Glass {
    pub fn new(renderer: &Renderer, title: PCWSTR) -> Result<Self> {
        Self::on(renderer, win::create_overlay(title)?)
    }

    /// A panel that takes the keyboard when shown.
    pub fn popup(renderer: &Renderer, title: PCWSTR) -> Result<Self> {
        Self::on(renderer, win::create_popup(title)?)
    }

    /// An ordinary window, which others can cover.
    pub fn window(renderer: &Renderer, title: PCWSTR) -> Result<Self> {
        Self::on(renderer, win::create_window(title)?)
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
        let pieces = compositor.CreateContainerVisual()?;

        let node = compositor.CreateSpriteVisual()?;
        let brush = compositor.CreateColorBrushWithColor(Color::default())?;
        node.SetBrush(&brush)?;
        node.SetOpacity(0.0)?;
        let clip = Rounded::on(compositor, &node.cast()?)?;
        let lens = Lens { node, clip, brush, shown: Cell::new(false) };

        let surface = renderer.graphics.CreateDrawingSurface(
            Size { Width: 1.0, Height: 1.0 },
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            DirectXAlphaMode::Premultiplied,
        )?;
        let content = compositor.CreateSpriteVisual()?;
        content.SetBrush(&compositor.CreateSurfaceBrushWithSurface(&surface)?)?;

        root.Children()?.InsertAtTop(&pieces)?;
        root.Children()?.InsertAtTop(&lens.node)?;
        root.Children()?.InsertAtTop(&content)?;
        target.SetRoot(&root)?;

        Ok(Self {
            hwnd,
            _target: target,
            root,
            pieces,
            piece: Vec::new(),
            areas: Vec::new(),
            radius: 0.0,
            backdrop: renderer.backdrop.clone(),
            tint_brush: compositor.CreateColorBrushWithColor(Color::default())?,
            lens,
            glow: None,
            content,
            surface,
            size: (1, 1),
            region: Vec::new(),
        })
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
    pub fn set_panel(&mut self, bounds: Bounds, radius: f32) -> Result<()> {
        self.set_panels(&[bounds], radius)
    }

    /// The same for glass in several pieces.
    pub fn set_panels(&mut self, areas: &[Bounds], radius: f32) -> Result<()> {
        if areas == self.areas && radius == self.radius {
            return Ok(());
        }
        let compositor = self.pieces.Compositor()?;
        while self.piece.len() < areas.len() {
            let node = compositor.CreateContainerVisual()?;
            let clip = Rounded::on(&compositor, &node)?;
            let backdrop = compositor.CreateSpriteVisual()?;
            backdrop.SetBrush(&self.backdrop)?;
            let tint = compositor.CreateSpriteVisual()?;
            tint.SetBrush(&self.tint_brush)?;
            node.Children()?.InsertAtTop(&backdrop)?;
            node.Children()?.InsertAtTop(&tint)?;
            self.pieces.Children()?.InsertAtTop(&node)?;
            self.piece.push(Piece { node, clip, backdrop, tint });
        }
        for (at, piece) in self.piece.iter().enumerate() {
            let Some(area) = areas.get(at) else {
                piece.node.SetIsVisible(false)?;
                continue;
            };
            let size = Vector2 { X: area.w, Y: area.h };
            piece.node.SetIsVisible(true)?;
            piece.node.SetOffset(Vector3 { X: area.x, Y: area.y, Z: 0.0 })?;
            piece.node.SetSize(size)?;
            piece.backdrop.SetSize(size)?;
            piece.tint.SetSize(size)?;
            piece.clip.set(size, radius)?;
        }
        self.areas = areas.to_vec();
        self.radius = radius;
        Ok(())
    }

    pub fn set_tint(&self, color: Color) -> Result<()> {
        self.tint_brush.SetColor(color)
    }

    /// Limits where the window catches the mouse, so clicks around the panel
    /// reach whatever is underneath. One pixel larger than the shape so the
    /// compositor's anti-aliased edge is not cut.
    pub fn set_input_region(&mut self, bounds: Bounds, radius: f32) {
        self.set_input_regions(&[bounds], radius);
    }

    /// The same for glass in several pieces: clicks between them go through.
    pub fn set_input_regions(&mut self, areas: &[Bounds], radius: f32) {
        let next: Vec<[i32; 5]> = areas
            .iter()
            .map(|bounds| {
                [
                    bounds.x as i32 - 1,
                    bounds.y as i32 - 1,
                    (bounds.x + bounds.w) as i32 + 2,
                    (bounds.y + bounds.h) as i32 + 2,
                    (radius * 2.0) as i32,
                ]
            })
            .collect();
        if next == self.region {
            return;
        }
        unsafe {
            let round = |[left, top, right, bottom, diameter]: [i32; 5]| {
                CreateRoundRectRgn(left, top, right, bottom, diameter, diameter)
            };
            let Some((&first, rest)) = next.split_first() else { return };
            let region = round(first);
            for &piece in rest {
                let other = round(piece);
                CombineRgn(Some(region), Some(region), Some(other), RGN_OR);
                let _ = DeleteObject(other.into());
            }
            // The window owns the region from here on.
            SetWindowRgn(self.hwnd, Some(region), true);
        }
        self.region = next;
    }

    /// Slides the highlight to `area`, or fades it out. It appears where it is
    /// first wanted and glides from there.
    pub fn lens(&self, area: Option<Bounds>, radius: f32, color: D2D1_COLOR_F) {
        #[cfg(test)]
        if let Some(canvas) = crate::testing::capture() {
            if let Some(area) = area {
                let _ = crate::draw::fill(&canvas, area, radius, color);
            }
            return;
        }
        // Only a highlight: a panel without one still works.
        let _ = self.slide(area, radius, color);
    }

    /// The same without the glide, for what the pointer is carrying.
    pub fn hold(&self, area: Bounds, radius: f32, color: D2D1_COLOR_F) {
        self.lens.shown.set(false);
        self.lens(Some(area), radius, color);
    }

    fn slide(&self, area: Option<Bounds>, radius: f32, color: D2D1_COLOR_F) -> Result<()> {
        let Lens { node, clip, brush, shown } = &self.lens;
        let Some(area) = area else {
            shown.set(false);
            return node.SetOpacity(0.0);
        };
        // Gliding starts only once there is somewhere to glide from.
        if shown.get() && animations() {
            glide(node, clip)?;
        } else {
            node.SetImplicitAnimations(None)?;
            clip.shape.SetImplicitAnimations(None)?;
        }
        brush.SetColor(color8(color))?;
        let size = Vector2 { X: area.w, Y: area.h };
        node.SetOffset(Vector3 { X: area.x, Y: area.y, Z: 0.0 })?;
        node.SetSize(size)?;
        clip.set(size, radius)?;
        node.SetOpacity(1.0)?;
        shown.set(true);
        Ok(())
    }

    /// Lights the glass around the pointer, `unit` pixels to a unit.
    pub fn glow(&mut self, at: Option<(f32, f32)>, unit: f32, theme: &Theme) {
        // With transparency off the panel is a flat colour, and stays one.
        let at = at.filter(|_| theme.tint.A < 255);
        let _ = self.light(at, unit, theme);
    }

    fn light(&mut self, at: Option<(f32, f32)>, unit: f32, theme: &Theme) -> Result<()> {
        let Some((x, y)) = at else {
            if let Some(glow) = &self.glow {
                glow.SetIsVisible(false)?;
            }
            return Ok(());
        };
        let Some(at) = self.areas.iter().position(|area| area.contains(x, y)) else {
            return self.light(None, unit, theme);
        };
        if self.glow.is_none() {
            let compositor = self.pieces.Compositor()?;
            let light = color8(theme.rim);
            let brush = compositor.CreateRadialGradientBrush()?;
            let stops = brush.ColorStops()?;
            // Faint: on a bare stretch of glass any more reads as a smudge.
            for (offset, alpha) in [(0.0, 16), (0.45, 6), (1.0, 0)] {
                let color = Color { A: alpha, ..light };
                stops.Append(&compositor.CreateColorGradientStopWithOffsetAndColor(offset, color)?)?;
            }
            let glow = compositor.CreateSpriteVisual()?;
            glow.SetBrush(&brush)?;
            self.glow = Some(glow);
        }
        let Some(glow) = &self.glow else { return Ok(()) };
        // Inside the piece under the pointer, whose clip keeps it on the glass.
        let (piece, area) = (&self.piece[at], self.areas[at]);
        let side = GLOW * unit;
        if let Ok(parent) = glow.Parent() {
            if parent != piece.node {
                parent.Children()?.Remove(glow)?;
                piece.node.Children()?.InsertAtTop(glow)?;
            }
        } else {
            piece.node.Children()?.InsertAtTop(glow)?;
        }
        glow.SetSize(Vector2 { X: side, Y: side })?;
        let offset = Vector3 { X: x - area.x - side / 2.0, Y: y - area.y - side / 2.0, Z: 0.0 };
        glow.SetOffset(offset)?;
        glow.SetIsVisible(true)
    }

    /// Plays the panel coming in: up from `rise` pixels below (or down from
    /// above, when negative) while fading in.
    pub fn enter(&self, rise: f32, ms: i64) {
        if animations() {
            // Without the animation it is simply there.
            let _ = self.arrive(rise, ms);
        }
    }

    fn arrive(&self, rise: f32, ms: i64) -> Result<()> {
        let compositor = self.root.Compositor()?;
        let ease = compositor.CreateCubicBezierEasingFunction(
            Vector2 { X: 0.1, Y: 0.9 },
            Vector2 { X: 0.2, Y: 1.0 },
        )?;
        let duration = TimeSpan { Duration: ms * 10_000 };

        let slide = compositor.CreateVector3KeyFrameAnimation()?;
        slide.InsertKeyFrame(0.0, Vector3 { X: 0.0, Y: rise, Z: 0.0 })?;
        slide.InsertKeyFrameWithEasingFunction(1.0, Vector3::default(), &ease)?;
        slide.SetDuration(duration)?;
        self.root.StartAnimation(h!("Offset"), &slide)?;

        let fade = compositor.CreateScalarKeyFrameAnimation()?;
        fade.InsertKeyFrame(0.0, 0.0)?;
        fade.InsertKeyFrameWithEasingFunction(1.0, 1.0, &ease)?;
        fade.SetDuration(duration)?;
        self.root.StartAnimation(h!("Opacity"), &fade)
    }

    /// Repaints the content layer. `paint` works in window pixels.
    pub fn draw(&self, paint: impl FnOnce(&ID2D1RenderTarget) -> Result<()>) -> Result<()> {
        #[cfg(test)]
        if let Some(canvas) = crate::testing::capture() {
            return paint(&canvas);
        }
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

/// Whether Windows' animation effects are on.
pub fn animations() -> bool {
    let mut on = BOOL(1);
    let asked = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(&mut on as *mut BOOL as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    asked.is_err() || on.as_bool()
}

/// Has the lens travel to where it is put next.
fn glide(node: &SpriteVisual, clip: &Rounded) -> Result<()> {
    if node.ImplicitAnimations().is_ok() {
        return Ok(());
    }
    let compositor = node.Compositor()?;
    let ease = compositor.CreateCubicBezierEasingFunction(
        Vector2 { X: 0.2, Y: 0.8 },
        Vector2 { X: 0.2, Y: 1.0 },
    )?;
    let duration = TimeSpan { Duration: GLIDE_MS * 10_000 };
    let to = h!("this.FinalValue");

    let moves = compositor.CreateImplicitAnimationCollection()?;
    let offset = compositor.CreateVector3KeyFrameAnimation()?;
    offset.SetTarget(h!("Offset"))?;
    offset.InsertExpressionKeyFrameWithEasingFunction(1.0, to, &ease)?;
    offset.SetDuration(duration)?;
    moves.Insert(h!("Offset"), &offset)?;
    let size = compositor.CreateVector2KeyFrameAnimation()?;
    size.SetTarget(h!("Size"))?;
    size.InsertExpressionKeyFrameWithEasingFunction(1.0, to, &ease)?;
    size.SetDuration(duration)?;
    moves.Insert(h!("Size"), &size)?;
    node.SetImplicitAnimations(&moves)?;

    let grows = compositor.CreateImplicitAnimationCollection()?;
    grows.Insert(h!("Size"), &size)?;
    clip.shape.SetImplicitAnimations(&grows)
}

fn color8(color: D2D1_COLOR_F) -> Color {
    let byte = |part: f32| (part.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color { A: byte(color.a), R: byte(color.r), G: byte(color.g), B: byte(color.b) }
}

/// Makes a flat rounded shape read as a piece of glass: light falling on its
/// upper part and an edge lit from above.
pub fn draw_glass(
    target: &ID2D1RenderTarget,
    bounds: Bounds,
    radius: f32,
    theme: &Theme,
    width: f32,
) -> Result<()> {
    let light = |alpha: f32| D2D1_COLOR_F { a: alpha.min(0.92), ..theme.rim };
    let shape = D2D1_ROUNDED_RECT { rect: bounds.rect(), radiusX: radius, radiusY: radius };

    // Nothing shows through a solid panel, so it gets no sheen.
    if theme.tint.A < 255 {
        let depth = bounds.h.min(radius * 5.0);
        let sheen = gradient(
            target,
            bounds.y,
            bounds.y + depth,
            &[(0.0, light(theme.rim.a * 0.3)), (1.0, light(0.0))],
        )?;
        unsafe { target.FillRoundedRectangle(&shape, &sheen) };
    }

    let edge = gradient(
        target,
        bounds.y,
        bounds.y + bounds.h,
        &[
            (0.0, light(theme.rim.a * 2.4)),
            (0.45, light(theme.rim.a * 0.55)),
            (1.0, light(theme.rim.a * 1.2)),
        ],
    )?;
    let inset = width / 2.0;
    let inner = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: bounds.x + inset,
            top: bounds.y + inset,
            right: bounds.x + bounds.w - inset,
            bottom: bounds.y + bounds.h - inset,
        },
        radiusX: radius - inset,
        radiusY: radius - inset,
    };
    unsafe { target.DrawRoundedRectangle(&inner, &edge, width, None) };
    Ok(())
}

/// A brush running from `top` to `bottom`.
fn gradient(
    target: &ID2D1RenderTarget,
    top: f32,
    bottom: f32,
    colors: &[(f32, D2D1_COLOR_F)],
) -> Result<ID2D1LinearGradientBrush> {
    let stops: Vec<D2D1_GRADIENT_STOP> = colors
        .iter()
        .map(|&(position, color)| D2D1_GRADIENT_STOP { position, color })
        .collect();
    let ends = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
        startPoint: Vector2 { X: 0.0, Y: top },
        endPoint: Vector2 { X: 0.0, Y: bottom },
    };
    unsafe {
        let stops =
            target.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
        target.CreateLinearGradientBrush(&ends, None, &stops)
    }
}

/// Strokes a plain outline just inside `bounds`.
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
    use crate::config::Config;
    use crate::testing;

    #[test]
    fn bounds_become_the_edges_direct2d_wants() {
        let edges = Bounds { x: 1.0, y: 2.0, w: 30.0, h: 40.0 }.rect();
        assert_eq!((edges.left, edges.top, edges.right, edges.bottom), (1.0, 2.0, 31.0, 42.0));
    }

    #[test]
    fn outlines_and_glass_are_drawn_on_any_target() {
        let wic = testing::wic();
        let canvas = testing::canvas(&wic, 40, 40);
        let bounds = Bounds { x: 0.0, y: 0.0, w: 40.0, h: 40.0 };
        draw_rim(&canvas, bounds, 8.0, D2D1_COLOR_F::default(), 1.0).unwrap();
        let mut theme = crate::theme::current(&Config::default());
        for alpha in [120, 255] {
            theme.tint.A = alpha;
            draw_glass(&canvas, bounds, 8.0, &theme, 1.0).unwrap();
        }
        unsafe { canvas.EndDraw(None, None) }.unwrap();
    }

    #[test]
    fn a_panel_is_placed_shaped_lit_and_painted() {
        let renderer = testing::renderer();
        let mut glass = Glass::new(renderer, w!("Vitrine test")).unwrap();
        glass.place(0, 0, 200, 100).unwrap();
        assert_eq!(glass.size, (200, 100));

        let shape = Bounds { x: 10.0, y: 10.0, w: 100.0, h: 50.0 };
        glass.set_panel(shape, 12.0).unwrap();
        glass.set_input_region(shape, 12.0);
        assert_eq!(glass.region, [[9, 9, 112, 62, 24]]);

        // In two pieces, and back to one.
        let other = Bounds { x: 130.0, ..shape };
        glass.set_panels(&[shape, other], 12.0).unwrap();
        glass.set_input_regions(&[shape, other], 12.0);
        assert_eq!((glass.piece.len(), glass.region.len()), (2, 2));
        glass.set_panel(shape, 12.0).unwrap();
        assert_eq!((glass.piece.len(), glass.areas.len()), (2, 1));

        // The lights move between items and pieces, and go out.
        let theme = crate::theme::current(&Config::default());
        glass.set_panels(&[shape, other], 12.0).unwrap();
        for area in [Some(shape), Some(other), None] {
            glass.lens(area, 8.0, theme.hover);
        }
        for at in [(20.0, 20.0), (140.0, 20.0), (0.0, 0.0)] {
            glass.glow(Some(at), 1.0, &theme);
        }
        glass.glow(None, 1.0, &theme);
        glass.enter(12.0, 180);
        // What those swallow. The second slide is the one that glides.
        glass.slide(Some(shape), 8.0, theme.hover).unwrap();
        glass.slide(Some(other), 8.0, theme.hover).unwrap();
        glass.light(Some((20.0, 20.0)), 1.0, &theme).unwrap();
        glass.light(Some((140.0, 20.0)), 1.0, &theme).unwrap();
        glass.arrive(12.0, 180).unwrap();

        // A failed paint must not leave the surface locked for the next.
        assert!(glass.draw(|_| Err(windows::core::Error::empty())).is_err());
        glass.draw(|target| draw_glass(target, shape, 12.0, &theme, 1.0)).unwrap();
    }
}
