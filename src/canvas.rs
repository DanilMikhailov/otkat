//! Окно с прозрачностью в каждой точке и надписи на нём. Общее у панели и у монитора.

use crate::view::Picture;
use std::{cell::RefCell, sync::Arc};
use windows::{
    Win32::{
        Foundation::HWND,
        Graphics::{
            Direct2D::{Common::*, *},
            Direct3D11::ID3D11Device,
            DirectComposition::*,
            DirectWrite::*,
            Dxgi::{Common::*, *},
        },
        UI::WindowsAndMessaging::*,
    },
    core::{Interface, Result, w},
};
use windows_numerics::{Matrix3x2, Vector2};

pub const LEADING: DWRITE_TEXT_ALIGNMENT = DWRITE_TEXT_ALIGNMENT_LEADING;
pub const TRAILING: DWRITE_TEXT_ALIGNMENT = DWRITE_TEXT_ALIGNMENT_TRAILING;
pub const CENTER: DWRITE_TEXT_ALIGNMENT = DWRITE_TEXT_ALIGNMENT_CENTER;
pub const RED: [f32; 3] = [1.0, 0.29, 0.25];

#[derive(Clone, Copy, Debug, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn has(self, (x, y): (f32, f32)) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

/// Снова выводит окно наверх, если впереди игра, которая сама поверх всех. В других случаях мы и так наверху,
/// а лишний раз поднявшись, закрыли бы чужие меню.
pub unsafe fn stay_on_top(window: HWND) {
    if GetWindowLongW(GetForegroundWindow(), GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0 {
        let _ = SetWindowPos(window, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

/// Держит картинку в окне, пока жив.
pub type Hold = (IDCompositionDevice, IDCompositionTarget, IDCompositionVisual);

/// Картинка окна, которую с рабочим столом смешивает сама Windows.
pub unsafe fn composed(window: HWND, device: &ID3D11Device, size: [u32; 2]) -> Result<(IDXGISwapChain1, Hold)> {
    let card: IDXGIDevice1 = device.cast()?;
    let factory: IDXGIFactory2 = card.GetAdapter()?.GetParent()?;
    let swapchain = factory.CreateSwapChainForComposition(
        device,
        &DXGI_SWAP_CHAIN_DESC1 {
            Width: size[0],
            Height: size[1],
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            ..Default::default()
        },
        None,
    )?;
    let composition: IDCompositionDevice = DCompositionCreateDevice(&card)?;
    let target = composition.CreateTargetForHwnd(window, true)?;
    let visual = composition.CreateVisual()?;
    visual.SetContent(&swapchain)?;
    target.SetRoot(&visual)?;
    composition.Commit()?;
    Ok((swapchain, (composition, target, visual)))
}

pub struct Canvas {
    pub target: ID2D1RenderTarget,
    brush: ID2D1SolidColorBrush,
    write: IDWriteFactory,
    /// Отступ начала координат от края картинки.
    margin: f32,
    /// Множитель непрозрачности всего, что рисуем.
    pub fade: f32,
    /// Картинки, которые уже в видеопамяти.
    pictures: RefCell<Vec<(Arc<Picture>, ID2D1BitmapBrush)>>,
}

impl Canvas {
    /// `unit` — сколько пикселей в одной точке макета: дальше все координаты в точках.
    pub unsafe fn new(surface: &IDXGISurface, unit: f32, margin: f32) -> Result<Self> {
        let direct2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let target = direct2d.CreateDxgiSurfaceRenderTarget(
            surface,
            &D2D1_RENDER_TARGET_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0 * unit,
                dpiY: 96.0 * unit,
                ..Default::default()
            },
        )?;
        target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE); // ClearType на прозрачном не работает
        let brush = target.CreateSolidColorBrush(&color(RED, 1.0), None)?;
        let write = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        Ok(Self { target, brush, write, margin, fade: 1.0, pictures: RefCell::default() })
    }

    pub unsafe fn font(&self, weight: DWRITE_FONT_WEIGHT, size: f32) -> Result<IDWriteTextFormat> {
        let (style, stretch) = (DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL);
        let f = self.write.CreateTextFormat(
            w!("Segoe UI"),
            None,
            weight,
            style,
            stretch,
            size,
            &windows::core::HSTRING::from(crate::words::locale()),
        )?;
        f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        // Длинные имена устройств заканчиваются многоточием.
        let trimming = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() };
        f.SetTrimming(&trimming, &self.write.CreateEllipsisTrimmingSign(&f)?)?;
        Ok(f)
    }

    pub unsafe fn text(
        &self,
        ink: [f32; 3],
        text: &str,
        font: &IDWriteTextFormat,
        side: DWRITE_TEXT_ALIGNMENT,
        r: Rect,
        alpha: f32,
    ) {
        self.paint(ink, alpha);
        let _ = self.line_of(text, font, side, r);
    }

    /// Строка, которая не помещается, сначала становится мельче, до 80 %, и только потом теряет конец:
    /// на других языках слова длиннее.
    unsafe fn line_of(&self, text: &str, font: &IDWriteTextFormat, side: DWRITE_TEXT_ALIGNMENT, r: Rect) -> Result<()> {
        let text: Vec<u16> = text.encode_utf16().collect();
        let layout = self.write.CreateTextLayout(&text, font, f32::from(i16::MAX), r.h)?;
        let mut size = DWRITE_TEXT_METRICS::default();
        layout.GetMetrics(&mut size)?;
        if size.width > r.w {
            let all = DWRITE_TEXT_RANGE { startPosition: 0, length: text.len() as u32 };
            layout.SetFontSize(font.GetFontSize() * (r.w / size.width * 0.99).max(0.8), all)?;
        }
        layout.SetMaxWidth(r.w)?;
        layout.SetTextAlignment(side)?;
        let area = self.area(r);
        let at = Vector2 { x: area.left, y: area.top };
        self.target.DrawTextLayout(at, &layout, &self.brush, D2D1_DRAW_TEXT_OPTIONS_CLIP);
        Ok(())
    }

    /// Несколько строк с переносом по словам. Шрифту для этого нужен свой SetWordWrapping.
    pub unsafe fn paragraph(&self, ink: [f32; 3], text: &str, font: &IDWriteTextFormat, r: Rect, alpha: f32) {
        self.paint(ink, alpha);
        let text: Vec<u16> = text.encode_utf16().collect();
        let (options, measuring) = (D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
        self.target.DrawText(&text, font, &self.area(r), &self.brush, options, measuring);
    }

    /// Ширина строки.
    pub unsafe fn wide(&self, text: &str, font: &IDWriteTextFormat) -> f32 {
        let text: Vec<u16> = text.encode_utf16().collect();
        let mut size = DWRITE_TEXT_METRICS::default();
        let layout = self.write.CreateTextLayout(&text, font, f32::from(i16::MAX), 100.0);
        let _ = layout.and_then(|layout| layout.GetMetrics(&mut size));
        size.width
    }

    /// Сколько места по высоте займёт такой текст.
    pub unsafe fn tall(&self, text: &str, font: &IDWriteTextFormat, w: f32) -> Result<f32> {
        let text: Vec<u16> = text.encode_utf16().collect();
        let mut size = DWRITE_TEXT_METRICS::default();
        self.write.CreateTextLayout(&text, font, w, f32::from(i16::MAX))?.GetMetrics(&mut size)?;
        Ok(size.height)
    }

    /// Дальше рисуем только внутри прямоугольника, пока не позовут `unclip`.
    pub unsafe fn clip(&self, r: Rect) {
        self.target.PushAxisAlignedClip(&self.area(r), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
    }

    pub unsafe fn unclip(&self) {
        self.target.PopAxisAlignedClip();
    }

    /// Прямоугольник с полностью скруглёнными торцами.
    pub unsafe fn fill(&self, x: f32, y: f32, w: f32, h: f32, rgb: [f32; 3], alpha: f32) {
        self.block(Rect { x, y, w, h }, f32::MAX, rgb, alpha);
    }

    pub unsafe fn block(&self, r: Rect, radius: f32, rgb: [f32; 3], alpha: f32) {
        self.paint(rgb, alpha);
        self.target.FillRoundedRectangle(&self.rounded(r, radius), &self.brush);
    }

    pub unsafe fn frame(&self, r: Rect, radius: f32, rgb: [f32; 3], alpha: f32, width: f32) {
        self.paint(rgb, alpha);
        self.target.DrawRoundedRectangle(&self.rounded(r, radius), &self.brush, width, None);
    }

    /// Картинка со скруглёнными углами, растянутая на прямоугольник.
    pub unsafe fn picture(&self, picture: &Arc<Picture>, r: Rect, radius: f32) -> Result<()> {
        self.picture_in(picture, r, 1.0, radius, 1.0)
    }

    /// То же, но кадр приближен в `zoom` раз от середины.
    pub unsafe fn picture_in(&self, picture: &Arc<Picture>, r: Rect, zoom: f32, radius: f32, alpha: f32) -> Result<()> {
        let mut known = self.pictures.borrow_mut();
        let found = known.iter().find(|(kept, _)| Arc::ptr_eq(kept, picture)).map(|(_, brush)| brush.clone());
        let brush = match found {
            Some(brush) => brush,
            None => {
                let (width, height) = picture.size;
                let size = D2D_SIZE_U { width, height };
                let format =
                    D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE };
                let about = D2D1_BITMAP_PROPERTIES { pixelFormat: format, dpiX: 96.0, dpiY: 96.0 };
                let data = Some(picture.data.as_ptr() as *const _);
                let bitmap = self.target.CreateBitmap(size, data, width * 4, &about)?;
                let brush = self.target.CreateBitmapBrush(&bitmap, None, None)?;
                brush.SetInterpolationMode(D2D1_BITMAP_INTERPOLATION_MODE_LINEAR);
                if known.len() > 24 {
                    known.remove(0);
                }
                known.push((picture.clone(), brush.clone()));
                brush
            }
        };
        let (w, h) = (picture.size.0 as f32, picture.size.1 as f32);
        brush.SetTransform(&Matrix3x2 {
            m11: r.w / w * zoom,
            m12: 0.0,
            m21: 0.0,
            m22: r.h / h * zoom,
            m31: r.x + self.margin - r.w * (zoom - 1.0) / 2.0,
            m32: r.y + self.margin - r.h * (zoom - 1.0) / 2.0,
        });
        brush.SetOpacity(self.fade * alpha);
        self.target.FillRoundedRectangle(&self.rounded(r, radius), &brush);
        Ok(())
    }

    /// Ломаная.
    pub unsafe fn line(&self, points: &[(f32, f32)], rgb: [f32; 3], alpha: f32, width: f32) {
        self.paint(rgb, alpha);
        let at = |(x, y): (f32, f32)| Vector2 { x: x + self.margin, y: y + self.margin };
        for pair in points.windows(2) {
            self.target.DrawLine(at(pair[0]), at(pair[1]), &self.brush, width, None);
        }
    }

    unsafe fn paint(&self, rgb: [f32; 3], alpha: f32) {
        self.brush.SetColor(&color(rgb, alpha * self.fade));
    }

    fn area(&self, r: Rect) -> D2D_RECT_F {
        let (left, top) = (r.x + self.margin, r.y + self.margin);
        D2D_RECT_F { left, top, right: left + r.w, bottom: top + r.h }
    }

    fn rounded(&self, r: Rect, radius: f32) -> D2D1_ROUNDED_RECT {
        let radius = radius.min(r.h / 2.0).min(r.w / 2.0);
        D2D1_ROUNDED_RECT { rect: self.area(r), radiusX: radius, radiusY: radius }
    }
}

fn color([r, g, b]: [f32; 3], a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}
