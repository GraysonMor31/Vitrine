//! What the tests share. None of it is part of the program.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Once;

use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Factory, ID2D1RenderTarget, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_RENDER_TARGET_PROPERTIES,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, DWRITE_FACTORY_TYPE_SHARED,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
    WICBitmapCacheOnDemand,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::WinRT::{
    CreateDispatcherQueueController, DispatcherQueueOptions, DQTAT_COM_NONE, DQTYPE_THREAD_CURRENT,
};

use crate::glass::Renderer;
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
