//! What the tests share. None of it is part of the program.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Once;

use windows::core::HSTRING;
use windows::Win32::Foundation::GENERIC_WRITE;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Factory, ID2D1RenderTarget, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, DWRITE_FACTORY_TYPE_SHARED,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat32bppPBGRA, IWICBitmap,
    IWICImagingFactory, WICBitmapCacheOnDemand, WICBitmapEncoderNoCache,
};
use windows::UI::Color;
use windows_numerics::Matrix3x2;
use windows::Win32::System::Com::{
    CoCreateInstance, CoIncrementMTAUsage, CoInitializeEx, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::WinRT::{
    CreateDispatcherQueueController, DispatcherQueueOptions, DQTAT_COM_NONE, DQTYPE_THREAD_CURRENT,
};

use crate::draw::fill;
use crate::glass::{Bounds, Renderer};
use crate::win;

/// A folder of its own under the temporary folder, removed when dropped.
pub struct Folder(PathBuf);

impl Folder {
    pub fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("vitrine-test-{}-{number}", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).expect("a temporary folder");
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Writes a file in the folder and returns its path as the settings would
    /// hold it.
    pub fn file(&self, name: &str, contents: impl AsRef<[u8]>) -> String {
        let path = self.0.join(name);
        std::fs::write(&path, contents).expect("a temporary file");
        path.to_string_lossy().into_owned()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// COM, as the program's own thread has it.
pub fn com() {
    // The program's thread lasts as long as the program, and test threads do
    // not. Without this COM unloads what the last one leaves behind, and the
    // factories the bindings remember for the next point at nothing.
    static STAYS: Once = Once::new();
    STAYS.call_once(|| {
        unsafe { CoIncrementMTAUsage() }.expect("COM kept loaded");
    });
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
}

/// What panels are made with. Their windows are never shown.
pub fn renderer() -> &'static Renderer {
    thread_local! {
        static MADE: Cell<Option<&'static Renderer>> = const { Cell::new(None) };
    }
    static CLASS: Once = Once::new();
    if let Some(renderer) = MADE.get() {
        return renderer;
    }
    com();
    CLASS.call_once(|| win::register_class().expect("the window class"));
    // The compositor needs a dispatcher queue on its thread. Both last as long
    // as the thread does, so neither is dropped.
    let queue = unsafe {
        CreateDispatcherQueueController(DispatcherQueueOptions {
            dwSize: size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_NONE,
        })
    };
    std::mem::forget(queue.expect("a dispatcher queue"));
    let renderer = Box::leak(Box::new(Renderer::new().expect("a compositor, which needs a desktop")));
    MADE.set(Some(renderer));
    renderer
}

pub fn dwrite() -> IDWriteFactory {
    unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }.expect("DirectWrite")
}

pub fn wic() -> IWICImagingFactory {
    com();
    unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
        .expect("the imaging factory")
}

/// A picture in memory to draw on, ready for drawing.
pub fn canvas(wic: &IWICImagingFactory, width: u32, height: u32) -> ID2D1RenderTarget {
    unsafe {
        let factory: ID2D1Factory =
            D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).expect("Direct2D");
        let bitmap = wic
            .CreateBitmap(width, height, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnDemand)
            .expect("a bitmap");
        let target = factory
            .CreateWicBitmapRenderTarget(&bitmap, &D2D1_RENDER_TARGET_PROPERTIES::default())
            .expect("a render target");
        target.BeginDraw();
        target
    }
}

thread_local! {
    static CAPTURE: RefCell<Option<ID2D1RenderTarget>> = const { RefCell::new(None) };
}

/// Where panels paint instead of their own surface while a [`look`] is taken.
pub fn capture() -> Option<ID2D1RenderTarget> {
    CAPTURE.with(|slot| slot.borrow().clone())
}

/// Paints a panel over a stand-in wallpaper and saves it to `target/look`, to
/// be looked at. The compositor's blur and light are not part of it.
pub fn look(name: &str, size: (f32, f32), tint: Color, radius: f32, paint: impl FnOnce()) {
    let whole = Bounds { x: 0.0, y: 0.0, w: size.0, h: size.1 };
    look_pieces(name, size, tint, radius, &[whole], paint);
}

/// The same for glass in several pieces.
pub fn look_pieces(
    name: &str,
    size: (f32, f32),
    tint: Color,
    radius: f32,
    pieces: &[Bounds],
    paint: impl FnOnce(),
) {
    const AROUND: f32 = 24.0;
    let wic = wic();
    let (width, height) = ((size.0 + AROUND * 2.0) as u32, (size.1 + AROUND * 2.0) as u32);
    let (bitmap, target) = picture(&wic, width, height);
    wallpaper(&target, width as f32, height as f32);
    let shade = D2D1_COLOR_F {
        r: f32::from(tint.R) / 255.0,
        g: f32::from(tint.G) / 255.0,
        b: f32::from(tint.B) / 255.0,
        a: f32::from(tint.A) / 255.0,
    };
    unsafe { target.SetTransform(&Matrix3x2::translation(AROUND, AROUND)) };
    for &piece in pieces {
        fill(&target, piece, radius, shade).expect("the tint");
    }
    CAPTURE.with(|slot| *slot.borrow_mut() = Some(target.clone()));
    paint();
    CAPTURE.with(|slot| slot.borrow_mut().take());
    unsafe { target.EndDraw(None, None) }.expect("a drawing");
    save(&wic, &bitmap, name);
}

/// Bright bands, so that legibility is judged over something busy.
fn wallpaper(target: &ID2D1RenderTarget, width: f32, height: f32) {
    let band = |x: f32, y: f32, w: f32, h: f32, r: f32, g: f32, b: f32| {
        let color = D2D1_COLOR_F { r, g, b, a: 1.0 };
        fill(target, Bounds { x, y, w, h }, h.min(w) / 2.0, color).expect("a band");
    };
    band(0.0, 0.0, width, height, 0.07, 0.06, 0.20);
    band(-40.0, height * 0.12, width * 0.8, height * 0.22, 0.62, 0.11, 0.55);
    band(width * 0.35, height * 0.45, width, height * 0.18, 0.16, 0.24, 0.72);
    band(width * 0.05, height * 0.72, width * 0.6, height * 0.20, 0.05, 0.55, 0.62);
}

fn picture(wic: &IWICImagingFactory, width: u32, height: u32) -> (IWICBitmap, ID2D1RenderTarget) {
    unsafe {
        let factory: ID2D1Factory =
            D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).expect("Direct2D");
        let bitmap = wic
            .CreateBitmap(width, height, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnDemand)
            .expect("a bitmap");
        let target = factory
            .CreateWicBitmapRenderTarget(&bitmap, &D2D1_RENDER_TARGET_PROPERTIES::default())
            .expect("a render target");
        target.BeginDraw();
        target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        (bitmap, target)
    }
}

fn save(wic: &IWICImagingFactory, bitmap: &IWICBitmap, name: &str) {
    std::fs::create_dir_all("target/look").expect("the folder for pictures");
    let path = HSTRING::from(format!("target/look/{name}.png"));
    unsafe {
        let stream = wic.CreateStream().expect("a stream");
        stream.InitializeFromFilename(&path, GENERIC_WRITE.0).expect("a file");
        let encoder =
            wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null()).expect("a PNG encoder");
        encoder.Initialize(&stream, WICBitmapEncoderNoCache).expect("an encoder");
        let mut frame = None;
        encoder.CreateNewFrame(&mut frame, std::ptr::null_mut()).expect("a frame");
        let frame = frame.expect("a frame");
        frame.Initialize(None).expect("a frame");
        frame.WriteSource(bitmap, std::ptr::null()).expect("the pixels");
        frame.Commit().expect("the frame");
        encoder.Commit().expect("the file");
    }
}

/// A plain picture as the bytes of a BMP file.
pub fn bmp(width: u32, height: u32) -> Vec<u8> {
    // Rows of 24-bit pixels, each padded to a multiple of four bytes.
    let pixels = (width * 3).next_multiple_of(4) * height;
    let mut file = b"BM".to_vec();
    for value in [54 + pixels, 0, 54, 40, width, height] {
        file.extend(value.to_le_bytes());
    }
    file.extend(1u16.to_le_bytes());
    file.extend(24u16.to_le_bytes());
    for value in [0, pixels, 2835, 2835, 0, 0] {
        file.extend(u32::to_le_bytes(value));
    }
    file.resize(file.len() + pixels as usize, 0x80);
    file
}
