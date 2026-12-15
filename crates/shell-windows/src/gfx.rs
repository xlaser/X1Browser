//! 绘制层：GDI+（系统自带）的薄封装。界面全部自绘：先画进一块内存位图，再一次贴到窗口，
//! 不闪烁。这里的坐标一律是设备像素，逻辑像素由调用方乘上 Scale。
//! 字体按（字体族、字号、粗细）缓存；图标用系统的图标字体（Win11 是 Segoe Fluent Icons，
//! Win10 退回 Segoe MDL2 Assets，用到的码位在两套里是一样的；勾选框的勾不取自字体，见 [`Painter::tick`]）。

use crate::win::Scale;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;

use windows::core::{GUID, PCWSTR};
use windows::Win32::Foundation::{HGLOBAL, RECT};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::GdiPlus::*;
use windows::Win32::System::Com::StructuredStorage::{CreateStreamOnHGlobal, GetHGlobalFromStream};
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::UI::Shell::SHCreateMemStream;

/// 0xAARRGGBB
pub type Color = u32;

/// 逻辑像素的矩形：x, y, 宽, 高
pub type Rect = (f32, f32, f32, f32);

pub const fn rgb(r: u8, g: u8, b: u8) -> Color {
    0xFF00_0000 | ((r as u32) << 16) | ((g as u32) << 8) | b as u32
}

/// 带透明度的颜色（画在已经画好的底色上）
pub const fn argb(a: u8, r: u8, g: u8, b: u8) -> Color {
    ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | b as u32
}

/// PixelFormat32bppARGB（绑定里没有这个常量）
const PIXEL_FORMAT_ARGB: i32 = 0x0026_200A;

/// 字体族
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Family {
    /// 界面文字
    Ui,
    /// 图标字形
    Icon,
}

impl Family {
    fn name(self) -> &'static str {
        match self {
            Family::Ui => "Segoe UI",
            Family::Icon => {
                if icon_family_fluent() {
                    "Segoe Fluent Icons"
                } else {
                    "Segoe MDL2 Assets"
                }
            }
        }
    }
}

/// 一套字体：族 + 字号（设备像素）+ 粗细
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Font {
    pub family: Family,
    pub size: f32,
    pub bold: bool,
}

impl Font {
    pub const fn ui(size: f32) -> Self {
        Font { family: Family::Ui, size, bold: false }
    }

    pub const fn bold(size: f32) -> Self {
        Font { family: Family::Ui, size, bold: true }
    }

    pub const fn icon(size: f32) -> Self {
        Font { family: Family::Icon, size, bold: false }
    }

    /// 缓存键：字号按半像素取整，免得缩放系数的小数让缓存无限增长
    fn key(self) -> (Family, u32, bool) {
        (self.family, (self.size * 2.0).round() as u32, self.bold)
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// GDI+ 进程内只启动一次
pub fn startup() {
    thread_local! {
        static TOKEN: RefCell<Option<usize>> = const { RefCell::new(None) };
    }
    TOKEN.with_borrow_mut(|token| {
        if token.is_some() {
            return;
        }
        let input = GdiplusStartupInput { GdiplusVersion: 1, ..Default::default() };
        let mut started = 0usize;
        unsafe {
            if GdiplusStartup(&mut started, &input, std::ptr::null_mut()) == Ok {
                *token = Some(started);
            }
        }
    });
}

/// 本机有没有 Segoe Fluent Icons（Win11 起才有）
fn icon_family_fluent() -> bool {
    thread_local! {
        static FLUENT: RefCell<Option<bool>> = const { RefCell::new(None) };
    }
    FLUENT.with_borrow_mut(|slot| {
        *slot.get_or_insert_with(|| {
            let name = wide("Segoe Fluent Icons");
            let mut family: *mut GpFontFamily = std::ptr::null_mut();
            let ok = unsafe {
                GdipCreateFontFamilyFromName(PCWSTR(name.as_ptr()), std::ptr::null_mut(), &mut family) == Ok
            };
            if !family.is_null() {
                unsafe { GdipDeleteFontFamily(family) };
            }
            ok
        })
    })
}

/// 单行、不裁切、不留额外空白的文字格式（GenericTypographic）
fn format() -> *mut GpStringFormat {
    thread_local! {
        static FORMAT: RefCell<Option<*mut GpStringFormat>> = const { RefCell::new(None) };
    }
    FORMAT.with_borrow_mut(|slot| {
        *slot.get_or_insert_with(|| {
            let mut f: *mut GpStringFormat = std::ptr::null_mut();
            unsafe {
                if GdipStringFormatGetGenericTypographic(&mut f) != Ok {
                    return std::ptr::null_mut();
                }
                GdipSetStringFormatFlags(f, (StringFormatFlagsNoClip.0 | StringFormatFlagsNoFitBlackBox.0) as i32);
            }
            f
        })
    })
}

/// 字体对象：进程内复用，不删除。建不出来（没有这个字体族）返回空指针，调用方据此跳过
fn cached_font(font: Font) -> *mut GpFont {
    thread_local! {
        static FONTS: RefCell<HashMap<(Family, u32, bool), *mut GpFont>> = RefCell::new(HashMap::new());
    }
    FONTS.with_borrow_mut(|fonts| {
        *fonts.entry(font.key()).or_insert_with(|| {
            let name = wide(font.family.name());
            let mut family: *mut GpFontFamily = std::ptr::null_mut();
            let mut created: *mut GpFont = std::ptr::null_mut();
            unsafe {
                if GdipCreateFontFamilyFromName(PCWSTR(name.as_ptr()), std::ptr::null_mut(), &mut family) == Ok {
                    let style = if font.bold { FontStyleBold.0 } else { FontStyleRegular.0 };
                    GdipCreateFont(family, font.size, style, UnitPixel, &mut created);
                    GdipDeleteFontFamily(family);
                }
            }
            created
        })
    })
}

/// 字体的（升部，降部），单位是设备像素。升部 = 基线离文字行顶边多远。
/// 按字体族的设计单位折算；问不到（没有这个字体族）时按 Segoe UI 的比例估
fn font_metrics(font: Font) -> (f32, f32) {
    thread_local! {
        static METRICS: RefCell<HashMap<(Family, u32, bool), (f32, f32)>> = RefCell::new(HashMap::new());
    }
    METRICS.with_borrow_mut(|cache| {
        *cache.entry(font.key()).or_insert_with(|| {
            let style = if font.bold { FontStyleBold.0 } else { FontStyleRegular.0 };
            let mut family: *mut GpFontFamily = std::ptr::null_mut();
            let (mut em, mut ascent, mut descent) = (0u16, 0u16, 0u16);
            unsafe {
                let f = cached_font(font);
                if !f.is_null() && GdipGetFamily(f, &mut family) == Ok && !family.is_null() {
                    GdipGetEmHeight(family, style, &mut em);
                    GdipGetCellAscent(family, style, &mut ascent);
                    GdipGetCellDescent(family, style, &mut descent);
                    GdipDeleteFontFamily(family);
                }
            }
            if em == 0 {
                (font.size * 1.08, font.size * 0.25)
            } else {
                (font.size * ascent as f32 / em as f32, font.size * descent as f32 / em as f32)
            }
        })
    })
}

/// 字体的升部（设备像素）：基线离文字行顶边多远。不占画布，排版时用
pub fn ascent(font: Font) -> f32 {
    startup();
    font_metrics(font).0
}

/// 字体的降部（设备像素）：基线到文字底边
pub fn descent(font: Font) -> f32 {
    startup();
    font_metrics(font).1
}

/// 实心画笔（用完即删）
struct Brush(*mut GpSolidFill);

impl Brush {
    fn new(color: Color) -> Brush {
        let mut brush: *mut GpSolidFill = std::ptr::null_mut();
        unsafe { GdipCreateSolidFill(color, &mut brush) };
        Brush(brush)
    }

    fn raw(&self) -> *mut GpBrush {
        self.0 as *mut GpBrush
    }
}

impl Drop for Brush {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { GdipDeleteBrush(self.0 as *mut GpBrush) };
        }
    }
}

/// 1 像素细线画笔（用完即删）
struct Pen(*mut GpPen);

impl Pen {
    fn new(color: Color) -> Pen {
        let mut pen: *mut GpPen = std::ptr::null_mut();
        unsafe { GdipCreatePen1(color, 1.0, UnitPixel, &mut pen) };
        Pen(pen)
    }
}

impl Drop for Pen {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { GdipDeletePen(self.0) };
        }
    }
}

/// 路径（用完即删）
struct Path(*mut GpPath);

impl Drop for Path {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { GdipDeletePath(self.0) };
        }
    }
}

/// 圆角路径：`top_only` 时只有上面两角是圆的（页签的形状），否则四角都圆。
fn round_path(x: i32, y: i32, w: i32, h: i32, radius: i32, top_only: bool) -> Path {
    let mut path: *mut GpPath = std::ptr::null_mut();
    unsafe { GdipCreatePath(FillModeWinding, &mut path) };
    // 直径不能超过矩形的任一边
    let d = (radius * 2).min(w.min(h)).max(0);
    unsafe {
        if d > 0 {
            // GDI+ 会自动从当前点连一条直线到弧的起点
            GdipAddPathArcI(path, x, y, d, d, 180.0, 90.0);
            GdipAddPathArcI(path, x + w - d, y, d, d, 270.0, 90.0);
            if !top_only {
                GdipAddPathArcI(path, x + w - d, y + h - d, d, d, 0.0, 90.0);
                GdipAddPathArcI(path, x, y + h - d, d, d, 90.0, 90.0);
            }
        }
        if top_only {
            // 沿右边直下到底边，再回到左边；闭合时补上左边那段
            GdipAddPathLineI(path, x + w, y + h, x, y + h);
        }
        GdipClosePathFigure(path);
    }
    Path(path)
}

/// 内存位图缓冲：按需新建，用完放回池里复用（每次重绘不必重新申请几 MB）。
/// 池是给嵌套绘制准备的——画到一半触发另一次重绘时，两边各用各的缓冲。
struct BackBuffer {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut c_void,
    width: i32,
    height: i32,
}

impl Drop for BackBuffer {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
            let _ = DeleteDC(self.dc);
        }
    }
}

thread_local! {
    static POOL: RefCell<Vec<BackBuffer>> = const { RefCell::new(Vec::new()) };
}

fn take_buffer(screen: HDC, width: i32, height: i32) -> Option<BackBuffer> {
    let reusable = POOL.with_borrow_mut(|pool| {
        pool.iter().position(|b| b.width >= width && b.height >= height).map(|i| pool.swap_remove(i))
    });
    if let Some(buffer) = reusable {
        return Some(buffer);
    }
    let dc = unsafe { CreateCompatibleDC(Some(screen)) };
    if dc.is_invalid() {
        return None;
    }
    // 负高度 = 从上往下排列的行序，和窗口坐标一致
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0 as u32,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    let (bitmap, old) = unsafe {
        let bitmap = CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        let old = SelectObject(dc, HGDIOBJ(bitmap.0));
        (bitmap, old)
    };
    Some(BackBuffer { dc, bitmap, old, bits, width, height })
}

fn return_buffer(buffer: BackBuffer) {
    POOL.with_borrow_mut(|pool| {
        // 留两块给后面用；多出来的（比如窗口缩回去后的大图）直接销毁
        if pool.len() < 2 {
            pool.push(buffer);
        }
    });
}

/// 给测试用：读画布上一个像素（0xAARRGGBB）。贴图之后缓冲已经还回池里，就读不到了
#[cfg(test)]
impl Canvas {
    pub(crate) fn pixel(&self, x: i32, y: i32) -> Option<Color> {
        let buffer = self.buffer.as_ref()?;
        if x < 0 || y < 0 || x >= buffer.width || y >= buffer.height {
            return None;
        }
        unsafe {
            GdipFlush(self.graphics, FlushIntentionSync);
            Some(((buffer.bits as *const Color).add((y * buffer.width + x) as usize)).read())
        }
    }
}

/// 一帧的画布：往上面画完，`bit()` 整张贴到窗口。
/// 贴图之后（或者没贴就丢掉）缓冲自动回池。
pub struct Canvas {
    paint: HDC,
    buffer: Option<BackBuffer>,
    graphics: *mut GpGraphics,
    pub width: i32,
    pub height: i32,
}

impl Drop for Canvas {
    fn drop(&mut self) {
        // 先删画布对象，再放回它的 DC
        if !self.graphics.is_null() {
            unsafe { GdipDeleteGraphics(self.graphics) };
        }
        if let Some(buffer) = self.buffer.take() {
            return_buffer(buffer);
        }
    }
}

impl Canvas {
    /// `paint` 是 BeginPaint 拿到的 DC；宽高是要画的区域（设备像素）。
    /// 拿不到内存位图时返回 None，这一帧跳过
    pub fn new(paint: HDC, width: i32, height: i32) -> Option<Canvas> {
        if width <= 0 || height <= 0 || paint.is_invalid() {
            return None;
        }
        let buffer = take_buffer(paint, width, height)?;
        let mut graphics: *mut GpGraphics = std::ptr::null_mut();
        unsafe {
            if GdipCreateFromHDC(buffer.dc, &mut graphics) != Ok || graphics.is_null() {
                return None;
            }
            GdipSetSmoothingMode(graphics, SmoothingModeAntiAlias);
            GdipSetInterpolationMode(graphics, InterpolationModeHighQualityBicubic);
            GdipSetPixelOffsetMode(graphics, PixelOffsetModeHalf);
            GdipSetTextRenderingHint(graphics, TextRenderingHintClearTypeGridFit);
        }
        Some(Canvas { paint, buffer: Some(buffer), graphics, width, height })
    }

    fn g(&self) -> *mut GpGraphics {
        self.graphics
    }

    /// 整张清成一种颜色
    pub fn clear(&self, color: Color) {
        unsafe { GdipGraphicsClear(self.g(), color) };
    }

    pub fn fill(&self, r: RECT, color: Color) {
        self.fill_at(r.left, r.top, r.right - r.left, r.bottom - r.top, color);
    }

    pub fn fill_at(&self, x: i32, y: i32, w: i32, h: i32, color: Color) {
        if w <= 0 || h <= 0 {
            return;
        }
        let brush = Brush::new(color);
        unsafe { GdipFillRectangleI(self.g(), brush.raw(), x, y, w, h) };
    }

    /// 四角圆的实心矩形
    pub fn fill_round(&self, x: i32, y: i32, w: i32, h: i32, radius: i32, color: Color) {
        if w <= 0 || h <= 0 {
            return;
        }
        let path = round_path(x, y, w, h, radius, false);
        let brush = Brush::new(color);
        unsafe { GdipFillPath(self.g(), brush.raw(), path.0) };
    }

    /// 上面两角圆、底部直角的实心矩形（页签）
    pub fn fill_round_top(&self, x: i32, y: i32, w: i32, h: i32, radius: i32, color: Color) {
        if w <= 0 || h <= 0 {
            return;
        }
        let path = round_path(x, y, w, h, radius, true);
        let brush = Brush::new(color);
        unsafe { GdipFillPath(self.g(), brush.raw(), path.0) };
    }

    /// 四角圆的 1 像素边线
    pub fn stroke_round(&self, x: i32, y: i32, w: i32, h: i32, radius: i32, color: Color) {
        if w <= 2 || h <= 2 {
            return;
        }
        let path = round_path(x, y, w - 1, h - 1, radius, false);
        let pen = Pen::new(color);
        unsafe {
            // 路径的边落在整像素坐标上，也就是像素的边界线：1 像素的笔骑在上面，画出来是两行各占一半的虚线。
            // 整体挪半像素，笔心对准像素中心，才是一行实的
            GdipTranslateWorldTransform(self.g(), 0.5, 0.5, MatrixOrderAppend);
            GdipDrawPath(self.g(), pen.0, path.0);
            GdipTranslateWorldTransform(self.g(), -0.5, -0.5, MatrixOrderAppend);
        }
    }

    /// 1 像素水平线
    pub fn hline(&self, x: i32, y: i32, w: i32, color: Color) {
        if w <= 0 {
            return;
        }
        let pen = Pen::new(color);
        unsafe { GdipDrawLineI(self.g(), pen.0, x, y, x + w, y) };
    }

    /// 之后只画在这个矩形里（设备像素），直到 `reset_clip`
    pub fn clip(&self, r: RECT) {
        unsafe {
            GdipSetClipRectI(
                self.g(),
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                CombineModeReplace,
            );
        }
    }

    pub fn reset_clip(&self) {
        unsafe { GdipResetClip(self.g()) };
    }

    /// 实心圆
    pub fn fill_circle(&self, cx: f32, cy: f32, radius: f32, color: Color) {
        let brush = Brush::new(color);
        let d = radius * 2.0;
        unsafe { GdipFillEllipse(self.g(), brush.raw(), cx - radius, cy - radius, d, d) };
    }

    /// 圆形边线
    pub fn stroke_circle(&self, cx: f32, cy: f32, radius: f32, width: f32, color: Color) {
        let mut pen: *mut GpPen = std::ptr::null_mut();
        unsafe {
            GdipCreatePen1(color, width, UnitPixel, &mut pen);
            if !pen.is_null() {
                GdipDrawEllipse(self.g(), pen, cx - radius, cy - radius, radius * 2.0, radius * 2.0);
                GdipDeletePen(pen);
            }
        }
    }

    /// 圆弧（顺时针）。角度按度算：0 在右边、90 在正下方（窗口坐标 y 向下），所以 270 在顶上。
    /// `sweep_deg` 是从 `start_deg` 起扫过多少度
    pub fn stroke_arc(&self, cx: f32, cy: f32, radius: f32, start_deg: f32, sweep_deg: f32, width: f32, color: Color) {
        if sweep_deg <= 0.0 {
            return;
        }
        let mut pen: *mut GpPen = std::ptr::null_mut();
        unsafe {
            GdipCreatePen1(color, width, UnitPixel, &mut pen);
            if !pen.is_null() {
                GdipDrawArc(self.g(), pen, cx - radius, cy - radius, radius * 2.0, radius * 2.0, start_deg, sweep_deg);
                GdipDeletePen(pen);
            }
        }
    }

    /// 折线：圆头、圆拐角。少于两个点不画
    pub fn polyline(&self, points: &[(f32, f32)], width: f32, color: Color) {
        if points.len() < 2 {
            return;
        }
        let pts: Vec<PointF> = points.iter().map(|(x, y)| PointF { X: *x, Y: *y }).collect();
        let mut pen: *mut GpPen = std::ptr::null_mut();
        unsafe {
            GdipCreatePen1(color, width, UnitPixel, &mut pen);
            if !pen.is_null() {
                GdipSetPenLineJoin(pen, LineJoinRound);
                GdipSetPenStartCap(pen, LineCapRound);
                GdipSetPenEndCap(pen, LineCapRound);
                GdipDrawLines(self.g(), pen, pts.as_ptr(), pts.len() as i32);
                GdipDeletePen(pen);
            }
        }
    }

    /// 任意方向的线
    pub fn line(&self, x1: f32, y1: f32, x2: f32, y2: f32, width: f32, color: Color) {
        self.polyline(&[(x1, y1), (x2, y2)], width, color);
    }

    /// 字体的升部（设备像素）：基线离文字行顶边多远。按基线排版时用
    pub fn ascent(&self, font: Font) -> f32 {
        ascent(font)
    }

    /// 字体的降部（设备像素）：基线到文字底边
    pub fn descent(&self, font: Font) -> f32 {
        descent(font)
    }

    /// 文字宽度（设备像素）
    pub fn measure(&self, s: &str, font: Font) -> f32 {
        self.measure_height(s, font).0
    }

    /// 文字（宽度，行高）
    fn measure_height(&self, s: &str, font: Font) -> (f32, f32) {
        measure_on(self.g(), s, font)
    }

    /// 字体的行高（设备像素）：垂直居中时用它
    pub fn line_height(&self, font: Font) -> f32 {
        thread_local! {
            static HEIGHTS: RefCell<HashMap<(Family, u32, bool), f32>> = RefCell::new(HashMap::new());
        }
        HEIGHTS.with_borrow_mut(|heights| {
            *heights.entry(font.key()).or_insert_with(|| {
                let f = cached_font(font);
                let mut h = 0.0f32;
                if !f.is_null() {
                    unsafe { GdipGetFontHeight(f, self.g(), &mut h) };
                }
                if h <= 0.0 {
                    font.size * 1.33
                } else {
                    h
                }
            })
        })
    }

    /// 在 (x, y) 画一行文字，y 是文字行的顶端。返回文字宽度
    pub fn text(&self, s: &str, x: f32, y: f32, font: Font, color: Color) -> f32 {
        let f = cached_font(font);
        if f.is_null() || s.is_empty() {
            return 0.0;
        }
        let w = wide(s);
        let brush = Brush::new(color);
        let layout = RectF { X: x, Y: y, Width: 1.0e9, Height: 1.0e9 };
        unsafe {
            GdipDrawString(self.g(), PCWSTR(w.as_ptr()), -1, f, &layout, format(), brush.raw());
        }
        self.measure(s, font)
    }

    /// 水平对齐方式
    pub const LEFT: u8 = 0;
    pub const CENTER: u8 = 1;
    pub const RIGHT: u8 = 2;

    /// 文字在矩形里垂直居中，水平方向按 align。返回文字宽度
    pub fn text_in(&self, s: &str, r: RECT, font: Font, color: Color, align: u8) -> f32 {
        let w = self.measure(s, font);
        let x = match align {
            Self::CENTER => (r.left + r.right) as f32 / 2.0 - w / 2.0,
            Self::RIGHT => r.right as f32 - w,
            _ => r.left as f32,
        };
        let y = (r.top + r.bottom) as f32 / 2.0 - self.line_height(font) / 2.0;
        self.text(s, x, y, font, color);
        w
    }

    /// 图标字体的字形，以 (cx, cy) 为中心、边长 size 的方框里。
    /// 和文字一样走画布的 ClearType：系统的图标就是这么画的，换成灰度抗锯齿线条会发虚
    pub fn icon(&self, glyph: u32, cx: f32, cy: f32, size: f32, color: Color) {
        let font = Font::icon(size);
        let f = cached_font(font);
        if f.is_null() {
            return;
        }
        // 图标字形在字库里是按字框居中设计的，把字框摆到中心即可
        let h = self.line_height(font);
        let w = [glyph as u16, 0];
        let brush = Brush::new(color);
        let layout = RectF { X: cx - size / 2.0, Y: cy - h / 2.0, Width: size, Height: h };
        unsafe {
            GdipDrawString(self.g(), PCWSTR(w.as_ptr()), -1, f, &layout, format(), brush.raw());
        }
    }

    /// 一段文字画进矩形：在矩形宽度内自动换行，整体水平、垂直都居中
    pub fn text_block(&self, s: &str, r: RECT, font: Font, color: Color) {
        let f = cached_font(font);
        if f.is_null() || s.is_empty() {
            return;
        }
        let w = wide(s);
        let brush = Brush::new(color);
        let mut fmt: *mut GpStringFormat = std::ptr::null_mut();
        unsafe {
            if GdipStringFormatGetGenericDefault(&mut fmt) != Ok || fmt.is_null() {
                return;
            }
            GdipSetStringFormatAlign(fmt, StringAlignmentCenter);
            GdipSetStringFormatLineAlign(fmt, StringAlignmentCenter);
            let layout = RectF {
                X: r.left as f32,
                Y: r.top as f32,
                Width: (r.right - r.left).max(0) as f32,
                Height: (r.bottom - r.top).max(0) as f32,
            };
            GdipDrawString(self.g(), PCWSTR(w.as_ptr()), -1, f, &layout, fmt, brush.raw());
            GdipDeleteStringFormat(fmt);
        }
    }

    /// 图片等比缩放后画进矩形（居中）
    pub fn image(&self, img: &Image, r: RECT) {
        let (iw, ih) = img.size();
        if iw == 0 || ih == 0 {
            return;
        }
        let (rw, rh) = (r.right - r.left, r.bottom - r.top);
        let k = (rw as f32 / iw as f32).min(rh as f32 / ih as f32);
        let (w, h) = ((iw as f32 * k).round() as i32, (ih as f32 * k).round() as i32);
        let x = r.left + (rw - w) / 2;
        let y = r.top + (rh - h) / 2;
        unsafe {
            GdipDrawImageRectRectI(
                self.g(),
                img.0 as *mut GpImage,
                x,
                y,
                w,
                h,
                0,
                0,
                iw as i32,
                ih as i32,
                UnitPixel,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
            );
        }
    }

    /// 文字太宽时截断并加省略号
    pub fn ellipsis(&self, s: &str, max_w: f32, font: Font) -> String {
        if self.measure(s, font) <= max_w {
            return s.to_string();
        }
        const TAIL: &str = "…";
        let tail = self.measure(TAIL, font);
        let chars: Vec<char> = s.chars().collect();
        // 二分找「前缀 + …」放得下的最长前缀：lo 可行，hi 不可行
        let (mut lo, mut hi) = (0usize, chars.len());
        while hi - lo > 1 {
            let mid = (lo + hi) / 2;
            let prefix: String = chars[..mid].iter().collect();
            if self.measure(&prefix, font) + tail <= max_w {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        let mut out: String = chars[..lo].iter().collect();
        out.push_str(TAIL);
        out
    }

    /// 把画布内容复制成 Win32 位图（菜单图标用）。调用方负责 DeleteObject
    pub fn hbitmap(&self) -> Option<HBITMAP> {
        let buffer = self.buffer.as_ref()?;
        unsafe {
            let mut bitmap: *mut GpBitmap = std::ptr::null_mut();
            if GdipCreateBitmapFromScan0(
                self.width,
                self.height,
                buffer.width * 4,
                PIXEL_FORMAT_ARGB,
                Some(buffer.bits as *const u8),
                &mut bitmap,
            ) != Ok
            {
                return None;
            }
            let mut handle = HBITMAP::default();
            let ok = GdipCreateHBITMAPFromBitmap(bitmap, &mut handle, 0xFFFF_FFFF) == Ok;
            GdipDisposeImage(bitmap as *mut GpImage);
            ok.then_some(handle)
        }
    }

    /// 把画好的这一帧贴到窗口
    pub fn bit(&self) {
        if let Some(buffer) = &self.buffer {
            unsafe {
                let _ = BitBlt(self.paint, 0, 0, self.width, self.height, Some(buffer.dc), 0, 0, SRCCOPY);
            }
        }
    }

    /// 把画布左上角这块区域存成 PNG（离屏自检/预览用；正常界面不走这条）
    pub fn save_png(&self, path: &str) -> bool {
        let Some(buffer) = &self.buffer else { return false };
        unsafe {
            let mut bitmap: *mut GpBitmap = std::ptr::null_mut();
            // 缓冲可能是池里复用的、比这次请求更大的一块：行跨度按它实际的宽度算
            if GdipCreateBitmapFromScan0(
                self.width,
                self.height,
                buffer.width * 4,
                PIXEL_FORMAT_ARGB,
                Some(buffer.bits as *const u8),
                &mut bitmap,
            ) != Ok
            {
                return false;
            }
                let saved = save_to_file(bitmap as *mut GpImage, path);
                GdipDisposeImage(bitmap as *mut GpImage);
                saved
            }
    }
}

fn measure_on(g: *mut GpGraphics, s: &str, font: Font) -> (f32, f32) {
    let f = cached_font(font);
    if f.is_null() || s.is_empty() || g.is_null() {
        return (0.0, 0.0);
    }
    let w = wide(s);
    let layout = RectF { X: 0.0, Y: 0.0, Width: 1.0e9, Height: 1.0e9 };
    let mut bounds = RectF::default();
    unsafe {
        GdipMeasureString(
            g,
            PCWSTR(w.as_ptr()),
            -1,
            f,
            &layout,
            format(),
            &mut bounds,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
    }
    (bounds.Width, bounds.Height)
}

thread_local! {
    /// 专门用来量文字的小画布（1×1 的内存位图）：第一次用时建，之后一直留着
    static RULER: RefCell<Option<(BackBuffer, *mut GpGraphics)>> = const { RefCell::new(None) };
}

/// 不占画布量文字宽度（设备像素）：排版要先知道文字多宽时用。
/// 量不出来（建不了画布、没有这个字体）是 0
pub fn text_width(s: &str, font: Font) -> f32 {
    startup();
    let g = RULER.with_borrow_mut(|slot| {
        if let Some((_, g)) = slot.as_ref() {
            return *g;
        }
        let made = (|| {
            let screen = unsafe { GetDC(None) };
            if screen.is_invalid() {
                return None;
            }
            let mut made = std::ptr::null_mut();
            // 位图建好之后就不需要屏幕的 DC 了
            if let Some(buffer) = take_buffer(screen, 1, 1) {
                unsafe {
                    let _ = GdipCreateFromHDC(buffer.dc, &mut made);
                }
                if !made.is_null() {
                    *slot = Some((buffer, made));
                }
            }
            unsafe {
                let _ = ReleaseDC(None, screen);
            }
            Some(made)
        })();
        made.unwrap_or(std::ptr::null_mut())
    });
    measure_on(g, s, font).0
}

/// 按逻辑坐标画画的画布：原点放在某块区域（比如抽屉的内容区）的左上角，单位是逻辑像素。
/// 抽屉里的面板用它，面板里的几何就不用各自加上偏移
pub struct Painter<'a> {
    canvas: &'a Canvas,
    scale: Scale,
    ox: i32,
    oy: i32,
}

impl<'a> Painter<'a> {
    /// `origin`：逻辑坐标系的原点在窗口里的位置（逻辑像素）
    pub fn new(canvas: &'a Canvas, scale: Scale, origin: (f32, f32)) -> Self {
        Painter { canvas, scale, ox: scale.px(origin.0), oy: scale.px(origin.1) }
    }

    pub fn scale(&self) -> Scale {
        self.scale
    }

    /// 它底下的画布（设备像素坐标）
    pub fn canvas(&self) -> &'a Canvas {
        self.canvas
    }

    /// 逻辑坐标 → 画布上的设备像素坐标
    pub fn at(&self, x: f32, y: f32) -> (f32, f32) {
        ((self.ox + self.scale.px(x)) as f32, (self.oy + self.scale.px(y)) as f32)
    }

    /// 矩形（逻辑坐标）→ 设备像素（相对窗口）。相邻的矩形共用换算，接缝处不留缝
    pub fn rect(&self, r: Rect) -> RECT {
        let (x, w) = crate::win::span(self.scale, r.0, r.0 + r.2);
        let (y, h) = crate::win::span(self.scale, r.1, r.1 + r.3);
        RECT { left: self.ox + x, top: self.oy + y, right: self.ox + x + w, bottom: self.oy + y + h }
    }

    pub fn fill(&self, r: Rect, color: Color) {
        self.canvas.fill(self.rect(r), color);
    }

    /// 四角圆的实心矩形
    pub fn fill_round(&self, r: Rect, radius: f32, color: Color) {
        let d = self.rect(r);
        self.canvas.fill_round(d.left, d.top, d.right - d.left, d.bottom - d.top, self.scale.px(radius), color);
    }

    /// 四角圆的 1 像素边线
    pub fn stroke_round(&self, r: Rect, radius: f32, color: Color) {
        let d = self.rect(r);
        self.canvas.stroke_round(d.left, d.top, d.right - d.left, d.bottom - d.top, self.scale.px(radius), color);
    }

    /// 1 像素水平线
    pub fn hline(&self, x: f32, y: f32, w: f32, color: Color) {
        self.canvas.hline(self.ox + self.scale.px(x), self.oy + self.scale.px(y), self.scale.px(w), color);
    }

    pub fn fill_circle(&self, cx: f32, cy: f32, radius: f32, color: Color) {
        self.canvas.fill_circle(
            (self.ox + self.scale.px(cx)) as f32,
            (self.oy + self.scale.px(cy)) as f32,
            radius * self.scale.0,
            color,
        );
    }

    /// 圆形边线
    pub fn stroke_circle(&self, cx: f32, cy: f32, radius: f32, width: f32, color: Color) {
        self.canvas.stroke_circle(
            (self.ox + self.scale.px(cx)) as f32,
            (self.oy + self.scale.px(cy)) as f32,
            radius * self.scale.0,
            width * self.scale.0,
            color,
        );
    }

    /// 一行文字，y 是文字行的顶端。`px` 是字号（逻辑像素）。返回文字宽度（逻辑像素）
    pub fn text(&self, s: &str, x: f32, y: f32, px: f32, bold: bool, color: Color) -> f32 {
        self.canvas
            .text(
                s,
                (self.ox + self.scale.px(x)) as f32,
                (self.oy + self.scale.px(y)) as f32,
                font(px * self.scale.0, bold),
                color,
            )
            / self.scale.0
    }

    /// 文字在矩形里垂直居中，水平方向按 align。返回文字宽度（逻辑像素）
    pub fn text_in(&self, s: &str, r: Rect, px: f32, bold: bool, color: Color, align: u8) -> f32 {
        self.canvas.text_in(s, self.rect(r), font(px * self.scale.0, bold), color, align) / self.scale.0
    }

    /// 文字宽度（逻辑像素）
    pub fn measure(&self, s: &str, px: f32, bold: bool) -> f32 {
        self.canvas.measure(s, font(px * self.scale.0, bold)) / self.scale.0
    }

    /// 文字太宽时截断并加省略号（`max_w` 是逻辑像素）
    pub fn ellipsis(&self, s: &str, max_w: f32, px: f32) -> String {
        self.canvas.ellipsis(s, max_w * self.scale.0, font(px * self.scale.0, false))
    }

    /// 图标字形的字形，以 (cx, cy) 为中心、边长 size 的方框里
    pub fn icon(&self, glyph: u32, cx: f32, cy: f32, size: f32, color: Color) {
        self.canvas.icon(
            glyph,
            (self.ox + self.scale.px(cx)) as f32,
            (self.oy + self.scale.px(cy)) as f32,
            size * self.scale.0,
            color,
        );
    }

    /// 任意方向的线（逻辑坐标；粗细也按逻辑像素）。端点和别的图元一样对齐到设备像素
    pub fn line(&self, x1: f32, y1: f32, x2: f32, y2: f32, width: f32, color: Color) {
        let ((ax, ay), (bx, by)) = (self.at(x1, y1), self.at(x2, y2));
        self.canvas.line(ax, ay, bx, by, width * self.scale.0, color);
    }

    /// 折线（逻辑坐标）：圆头、圆拐角
    pub fn polyline(&self, points: &[(f32, f32)], width: f32, color: Color) {
        let pts: Vec<(f32, f32)> = points.iter().map(|(x, y)| self.at(*x, *y)).collect();
        self.canvas.polyline(&pts, width * self.scale.0, color);
    }

    /// 勾选框里的那个勾：中心在 (cx, cy)，按勾选框的边长 `size` 等比缩放，直接用线段画。
    /// 不用图标字体里的字形：Win11（Segoe Fluent Icons）和 Win10（Segoe MDL2 Assets）里「勾」的码位不一样，
    /// E73A 在前一套里是「方框里一个勾」，勾选框就成了勾外面再套一个框
    pub fn tick(&self, cx: f32, cy: f32, size: f32, color: Color) {
        let k = size / 16.0;
        let (x, y) = (cx - size / 2.0, cy - size / 2.0);
        let points = [(4.0, 8.3), (6.8, 11.0), (12.2, 5.2)].map(|(px, py)| (x + px * k, y + py * k));
        self.polyline(&points, 1.6 * k, color);
    }

    /// 字的行高（逻辑像素）
    pub fn line_height(&self, px: f32, bold: bool) -> f32 {
        self.canvas.line_height(font(px * self.scale.0, bold)) / self.scale.0
    }

    /// 字的升部（逻辑像素）：基线离文字行顶边多远
    pub fn ascent(&self, px: f32, bold: bool) -> f32 {
        self.canvas.ascent(font(px * self.scale.0, bold)) / self.scale.0
    }

    /// 字的降部（逻辑像素）：基线到文字底边
    pub fn descent(&self, px: f32, bold: bool) -> f32 {
        self.canvas.descent(font(px * self.scale.0, bold)) / self.scale.0
    }

    /// 一行文字的顶边：让它落在以 `center_y` 为视觉中心的位置（升部、降部合起来的那一截居中）
    pub fn text_top(&self, center_y: f32, px: f32, bold: bool) -> f32 {
        center_y - (self.ascent(px, bold) + self.descent(px, bold)) / 2.0
    }

    /// 之后只画在这个矩形里（逻辑坐标），直到 `reset_clip`
    pub fn clip(&self, r: Rect) {
        self.canvas.clip(self.rect(r));
    }

    pub fn reset_clip(&self) {
        self.canvas.reset_clip();
    }
}

fn font(size: f32, bold: bool) -> Font {
    if bold {
        Font::bold(size)
    } else {
        Font::ui(size)
    }
}

/// 解码后的位图（PNG 图标）
pub struct Image(*mut GpBitmap);

impl Image {
    pub fn from_png(bytes: &[u8]) -> Option<Image> {
        // 流由位图持有（GDI+ 解码期间及之后都会用），位图销毁时一并释放
        let stream = unsafe { SHCreateMemStream(Some(bytes)) }?;
        let mut bitmap: *mut GpBitmap = std::ptr::null_mut();
        unsafe {
            if GdipCreateBitmapFromStream(&stream, &mut bitmap) != Ok || bitmap.is_null() {
                return None;
            }
        }
        Some(Image(bitmap))
    }

    /// (宽, 高)
    pub fn size(&self) -> (u32, u32) {
        let (mut w, mut h) = (0u32, 0u32);
        unsafe {
            GdipGetImageWidth(self.0 as *mut GpImage, &mut w);
            GdipGetImageHeight(self.0 as *mut GpImage, &mut h);
        }
        (w, h)
    }

    /// 转成 Win32 位图句柄（系统菜单的网站图标用）。调用方负责 DeleteObject
    pub fn hbitmap(&self) -> Option<HBITMAP> {
        unsafe {
            let mut handle = HBITMAP::default();
            (GdipCreateHBITMAPFromBitmap(self.0, &mut handle, 0xFFFF_FFFF) == Ok).then_some(handle)
        }
    }

    /// (x, y) 处的像素 (红, 绿, 蓝, 透明度)。读不出来是 None
    #[cfg(test)]
    fn pixel(&self, x: u32, y: u32) -> Option<(u8, u8, u8, u8)> {
        let mut argb = 0u32;
        if unsafe { GdipBitmapGetPixel(self.0, x as i32, y as i32, &mut argb) } != Ok {
            return None;
        }
        Some(((argb >> 16) as u8, (argb >> 8) as u8, argb as u8, (argb >> 24) as u8))
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        unsafe { GdipDisposeImage(self.0 as *mut GpImage) };
    }
}

fn save_to_file(image: *mut GpImage, path: &str) -> bool {
    let Some(encoder) = png_encoder() else { return false };
    let w = wide(path);
    unsafe { GdipSaveImageToFile(image, PCWSTR(w.as_ptr()), &encoder, std::ptr::null()) == Ok }
}

/// PNG 编码器的 CLSID（按 MIME 类型在系统登记的编码器里找）
fn png_encoder() -> Option<GUID> {
    unsafe {
        let (mut count, mut size) = (0u32, 0u32);
        if GdipGetImageEncodersSize(&mut count, &mut size) != Ok || size == 0 {
            return None;
        }
        let mut buffer = vec![0u8; size as usize];
        let codecs = buffer.as_mut_ptr() as *mut ImageCodecInfo;
        if GdipGetImageEncoders(count, size, codecs) != Ok {
            return None;
        }
        let want = wide("image/png");
        (0..count as usize).map(|i| &*codecs.add(i)).find(|codec| {
            // 逐个字符比较 "image/png"（以 0 结尾）
            want[..want.len() - 1].iter().enumerate().all(|(k, c)| *codec.MimeType.0.add(k) == *c) && *codec.MimeType.0.add(want.len() - 1) == 0
        }).map(|codec| codec.Clsid)
    }
}

/// 把一张常见格式（PNG / GIF / JPEG / BMP / ICO）的图片统一成 `canvas` × `canvas` 的 PNG：
/// 等比缩放、居中，小图放大、大图缩小。多帧的（ICO 里是各种尺寸、GIF 是动画）只取最合适的一帧。
/// 站点图标走这里：落盘的每条都很小，界面拿到的尺寸都一样。None = 认不出、尺寸离谱
pub fn normalize_png(bytes: &[u8], canvas: u32) -> Option<Vec<u8>> {
    let stream = unsafe { SHCreateMemStream(Some(bytes)) }?;
    let mut image: *mut GpImage = std::ptr::null_mut();
    unsafe {
        if GdipLoadImageFromStream(&stream, &mut image) != Ok || image.is_null() {
            return None;
        }
        let png = draw_into_canvas(image, canvas);
        GdipDisposeImage(image);
        png
    }
}

/// 超大尺寸的图不碰（解码会占很多内存）
const MAX_SOURCE_SIDE: u32 = 4096;

unsafe fn draw_into_canvas(image: *mut GpImage, canvas: u32) -> Option<Vec<u8>> {
    let Some((w, h)) = pick_frame(image, canvas) else { return None };
    if w > MAX_SOURCE_SIDE || h > MAX_SOURCE_SIDE {
        return None;
    }
    // 缩放后正好填满画布的短边
    let scale = canvas as f32 / w.max(h) as f32;
    let (dw, dh) = ((w as f32 * scale).round().max(1.0) as i32, (h as f32 * scale).round().max(1.0) as i32);
    let mut bitmap: *mut GpBitmap = std::ptr::null_mut();
    if GdipCreateBitmapFromScan0(canvas as i32, canvas as i32, 0, PIXEL_FORMAT_ARGB, None, &mut bitmap) != Ok || bitmap.is_null() {
        return None;
    }
    let mut g: *mut GpGraphics = std::ptr::null_mut();
    let mut drawn = false;
    if GdipGetImageGraphicsContext(bitmap as *mut GpImage, &mut g) == Ok {
        GdipSetInterpolationMode(g, InterpolationModeHighQualityBicubic);
        GdipSetPixelOffsetMode(g, PixelOffsetModeHighQuality);
        drawn = GdipDrawImageRectRectI(
            g,
            image,
            (canvas as i32 - dw) / 2,
            (canvas as i32 - dh) / 2,
            dw,
            dh,
            0,
            0,
            w as i32,
            h as i32,
            UnitPixel,
            std::ptr::null(),
            0,
            std::ptr::null_mut(),
        ) == Ok;
        GdipDeleteGraphics(g);
    }
    let png = if drawn { encode_png(bitmap as *mut GpImage) } else { None };
    GdipDisposeImage(bitmap as *mut GpImage);
    png
}

/// 多帧图片里挑一帧并切过去：不小于画布的里挑最小的（细节够、又最小），都比画布小就挑最大的。
/// 返回这一帧的尺寸
unsafe fn pick_frame(image: *mut GpImage, canvas: u32) -> Option<(u32, u32)> {
    let mut dimension = GUID::zeroed();
    if GdipImageGetFrameDimensionsList(image, &mut dimension, 1) != Ok {
        return None;
    }
    let mut count = 0u32;
    if GdipImageGetFrameCount(image, &dimension, &mut count) != Ok {
        return None;
    }
    let (mut best, mut best_size) = (None, (0u32, 0u32));
    for i in 0..count {
        if GdipImageSelectActiveFrame(image, &dimension, i) != Ok {
            continue;
        }
        let (mut w, mut h) = (0u32, 0u32);
        GdipGetImageWidth(image, &mut w);
        GdipGetImageHeight(image, &mut h);
        if w == 0 || h == 0 {
            continue;
        }
        if best.is_none() || better_frame(w, h, best_size, canvas) {
            best = Some(i);
            best_size = (w, h);
        }
    }
    if let Some(i) = best {
        let _ = GdipImageSelectActiveFrame(image, &dimension, i);
    }
    best.map(|_| best_size)
}

/// 这一帧（w × h）是不是比现在选中的那帧（b × bh）更合适
fn better_frame(w: u32, h: u32, (bw, bh): (u32, u32), canvas: u32) -> bool {
    let (side, best) = (w.max(h), bw.max(bh));
    match (side >= canvas, best >= canvas) {
        (true, false) => true,
        (false, true) => false,
        (true, true) => side < best,
        (false, false) => side > best,
    }
}

/// 位图编码成 PNG 字节
unsafe fn encode_png(image: *mut GpImage) -> Option<Vec<u8>> {
    let encoder = png_encoder()?;
    // 流背后是一块全局内存，流释放时自己删
    let stream = CreateStreamOnHGlobal(HGLOBAL(std::ptr::null_mut()), true).ok()?;
    if GdipSaveImageToStream(image, &stream, &encoder, std::ptr::null()) != Ok {
        return None;
    }
    let handle = GetHGlobalFromStream(&stream).ok()?;
    let size = GlobalSize(handle);
    let ptr = GlobalLock(handle) as *const u8;
    let bytes = if ptr.is_null() || size == 0 { None } else { Some(std::slice::from_raw_parts(ptr, size).to_vec()) };
    let _ = GlobalUnlock(handle);
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::favicon::testing::solid_png;

    /// 手工拼一个 ICO（网站图标最常见的格式）：每帧一张 32 位色的纯色图，自下而上存
    fn solid_ico(frames: &[(u8, u8, [u8; 3])]) -> Vec<u8> {
        let mut out = vec![0, 0, 1, 0, frames.len() as u8, 0];
        let mut offset = 6 + 16 * frames.len();
        let mut body = Vec::new();
        for (w, h, rgb) in frames {
            let (w, h) = (*w as usize, *h as usize);
            let (row, mask_row) = (w * 4, ((w + 31) / 32) * 4);
            let size = 40 + (row + mask_row) * h;
            // 目录项：宽、高、颜色数、保留，位面数、位深，这一帧的字节数和偏移
            out.extend_from_slice(&[w as u8, h as u8, 0, 0]);
            out.extend_from_slice(&1u16.to_le_bytes());
            out.extend_from_slice(&32u16.to_le_bytes());
            out.extend_from_slice(&(size as u32).to_le_bytes());
            out.extend_from_slice(&(offset as u32).to_le_bytes());
            offset += size;
            // BITMAPINFOHEADER：高度是两倍（像素 + 掩码）
            body.extend_from_slice(&40u32.to_le_bytes());
            body.extend_from_slice(&(w as i32).to_le_bytes());
            body.extend_from_slice(&((h * 2) as i32).to_le_bytes());
            body.extend_from_slice(&1u16.to_le_bytes());
            body.extend_from_slice(&32u16.to_le_bytes());
            body.extend_from_slice(&0u32.to_le_bytes());
            body.extend_from_slice(&(size as u32).to_le_bytes());
            body.extend_from_slice(&[0; 16]);
            for _ in 0..h * w {
                body.extend_from_slice(&[rgb[2], rgb[1], rgb[0], 255]);
            }
            // 掩码全 0 = 都不透明
            body.extend(std::iter::repeat(0u8).take(mask_row * h));
        }
        out.extend(body);
        out
    }

    #[test]
    fn the_frame_closest_to_the_canvas_wins() {
        // 比画布大的里挑最小的；都比画布小的挑最大的
        assert!(better_frame(32, 32, (48, 48), 32));
        assert!(better_frame(32, 20, (16, 16), 32));
        assert!(!better_frame(48, 48, (32, 32), 32));
        assert!(!better_frame(16, 16, (20, 20), 32));
        assert!(!better_frame(16, 16, (16, 16), 32));
    }

    #[test]
    fn outlines_are_one_solid_pixel() {
        // 边线是 1 像素：直边只占一行（列）、颜色是实的。骑在两行像素之间的话是两行各一半的浅色
        startup();
        let (white, blue) = (rgb(0xFF, 0xFF, 0xFF), rgb(0x0B, 0x57, 0xD0));
        let screen = unsafe { windows::Win32::Graphics::Gdi::GetDC(None) };
        let c = Canvas::new(screen, 40, 30).expect("离屏画布");
        unsafe { windows::Win32::Graphics::Gdi::ReleaseDC(None, screen) };
        c.clear(white);
        c.stroke_round(4, 4, 32, 20, 6, blue);
        for (x, y) in [(20, 4), (20, 23), (4, 13), (35, 13)] {
            assert_eq!(c.pixel(x, y), Some(blue), "边线 ({x},{y})");
        }
        for (x, y) in [(20, 3), (20, 5), (20, 22), (20, 24), (3, 13), (5, 13), (34, 13), (36, 13)] {
            assert_eq!(c.pixel(x, y), Some(white), "边线两侧 ({x},{y})");
        }
    }

    #[test]
    fn small_icons_are_enlarged_to_the_canvas() {
        startup();
        let png = normalize_png(&solid_png([255, 0, 0]), 32).expect("PNG 解码并重新编码");
        assert!(png.len() <= lite_core::icons::MAX_PNG_BYTES, "{} 字节", png.len());
        let image = Image::from_png(&png).expect("结果仍是 PNG");
        assert_eq!(image.size(), (32, 32));
        for (x, y) in [(2, 2), (16, 16), (29, 29)] {
            let (r, g, b, a) = image.pixel(x, y).unwrap();
            assert!(r > 200 && g < 50 && b < 50 && a == 255, "({x},{y}) = {r},{g},{b},{a}");
        }
    }

    #[test]
    fn wide_images_are_scaled_down_and_centered() {
        startup();
        let png = normalize_png(&solid_ico(&[(48, 24, [0, 0, 255])]), 32).expect("ICO 解码");
        let image = Image::from_png(&png).unwrap();
        assert_eq!(image.size(), (32, 32));
        // 48×24 → 32×16：上下各留 8 像素透明，左右顶到边
        let (r, g, b, a) = image.pixel(16, 16).unwrap();
        assert!(b > 200 && r < 50 && g < 50 && a == 255, "{r},{g},{b},{a}");
        assert_eq!(image.pixel(16, 4).unwrap().3, 0);
        assert_eq!(image.pixel(16, 28).unwrap().3, 0);
        assert_eq!(image.pixel(30, 16).unwrap().3, 255);
    }

    #[test]
    fn multi_frame_icons_use_the_best_frame() {
        startup();
        // 16（红）和 32（绿）：不小于画布的里挑最小的 → 32×32 那一帧，原样搬过来
        let png = normalize_png(&solid_ico(&[(16, 16, [255, 0, 0]), (32, 32, [0, 255, 0])]), 32).unwrap();
        let image = Image::from_png(&png).unwrap();
        assert_eq!(image.size(), (32, 32));
        let (r, g, _, _) = image.pixel(16, 16).unwrap();
        assert!(g > 200 && r < 50, "{r},{g}");
        // 只有 16 的就放大
        let png = normalize_png(&solid_ico(&[(16, 16, [255, 0, 0])]), 32).unwrap();
        let image = Image::from_png(&png).unwrap();
        let (r, g, _, _) = image.pixel(16, 16).unwrap();
        assert!(r > 200 && g < 50, "{r},{g}");
    }

    /// 把勾选框画成 PNG（人工核对）：图标字体里 E737–E73F 这几个「方框 / 勾」的字形各画在一个蓝底方块里，
    /// 右边是几条用线段画的勾（不同粗细、上下微调）。100%、125%、150% 缩放各占一行。
    ///   cargo test -p shell-windows --lib -- --ignored render_checkbox_preview --nocapture
    #[test]
    #[ignore]
    fn render_checkbox_preview() {
        use windows::Win32::Graphics::Gdi::{GetDC, ReleaseDC};

        startup();
        let (blue, white) = (rgb(0x1A, 0x73, 0xE8), rgb(0xFF, 0xFF, 0xFF));
        let (w, h) = (760, 320);
        let screen = unsafe { GetDC(None) };
        let c = Canvas::new(screen, w, h).expect("离屏画布");
        unsafe { ReleaseDC(None, screen) };
        c.clear(rgb(0xF7, 0xF8, 0xFA));
        let mut top = 0.0f32;
        for k in [1.0f32, 1.25, 1.5] {
            let s = Scale(k);
            let p = Painter::new(&c, s, (4.0, top / k));
            for (i, g) in (0xE737..=0xE73F).enumerate() {
                let (x, y) = (i as f32 * 22.0, 4.0);
                p.fill_round((x, y, 16.0, 16.0), 3.0, blue);
                p.icon(g, x + 8.0, y + 8.0, 10.0, white);
            }
            // 线段画的勾：(粗细, 上下挪动)
            for (i, (width, dy)) in [(1.4f32, 0.0f32), (1.6, 0.0), (1.8, 0.0), (1.6, -0.5), (1.6, 0.5), (2.0, 0.0)].iter().enumerate() {
                let (x, y) = (214.0 + i as f32 * 22.0, 4.0);
                p.fill_round((x, y, 16.0, 16.0), 3.0, blue);
                p.polyline(
                    &[(x + 4.0, y + 8.3 + dy), (x + 6.8, y + 11.0 + dy), (x + 12.2, y + 5.2 + dy)],
                    *width,
                    white,
                );
            }
            top += 30.0 * k;
        }
        let path = std::env::temp_dir().join("lite-checkbox-preview.png");
        eprintln!("预览图: {}", path.display());
        assert!(c.save_png(&path.to_string_lossy()));
    }

    #[test]
    fn unreadable_bytes_are_not_icons() {
        startup();
        assert!(normalize_png(b"", 32).is_none());
        assert!(normalize_png(b"<html>not an image</html>", 32).is_none());
        let mut broken = solid_png([1, 2, 3]);
        broken.truncate(40);
        assert!(normalize_png(&broken, 32).is_none());
    }

    /// 把工具栏的图标和几段文字离屏画成 PNG（人工核对清晰度）：100%、125%、150% 缩放各占一条，
    /// 图标左边是 ClearType 的画法，右边是灰度抗锯齿的画法（对照）。
    ///   cargo test -p shell-windows --lib -- --ignored render_text_preview --nocapture
    #[test]
    #[ignore]
    fn render_text_preview() {
        use windows::Win32::Graphics::Gdi::{GetDC, ReleaseDC};

        startup();
        let glyphs = [0xE72B, 0xE72A, 0xE72C, 0xE734, 0xE735, 0xE81C, 0xE896, 0xE713, 0xEC4A, 0xE921, 0xE922, 0xE8BB, 0xE774];
        let (dark, blue, note) = (rgb(0x3C, 0x40, 0x43), rgb(0x1A, 0x73, 0xE8), rgb(0x7A, 0x7A, 0x7A));
        let (w, h) = (720, 330);
        let screen = unsafe { GetDC(None) };
        let c = Canvas::new(screen, w, h).expect("离屏画布");
        unsafe { ReleaseDC(None, screen) };
        c.clear(rgb(0xFF, 0xFF, 0xFF));
        let mut top = 0.0f32;
        for k in [1.0f32, 1.25, 1.5] {
            let s = Scale(k);
            let p = Painter::new(&c, s, (8.0, top / k));
            // 图标：ClearType
            for (i, g) in glyphs.iter().enumerate() {
                p.icon(*g, i as f32 * 24.0 + 10.0, 20.0, 16.0, dark);
            }
            // 文字：标签标题、地址栏、状态抽屉的几档字号、设置里的说明
            p.text("新标签页", 0.0, 40.0, 13.0, false, blue);
            p.text("about:start", 62.0, 40.0, 13.0, false, dark);
            p.text("内存趋势 当前构成 高占用进程", 150.0, 40.0, 14.0, true, dark);
            p.text("已加载 72856 条 · 2025-12-11 14:05", 0.0, 62.0, 12.5, false, note);
            p.text("各进程的专用提交 近 1 分钟净变化 +4.0 MB", 0.0, 84.0, 11.0, false, note);
            // 对照：灰度抗锯齿的图标（以前的画法）
            unsafe {
                GdipSetTextRenderingHint(c.g(), TextRenderingHintAntiAliasGridFit);
                for (i, g) in glyphs.iter().enumerate() {
                    c.icon(*g, (8.0 + 340.0 + i as f32 * 24.0 + 10.0) * k, top + 20.0 * k, 16.0 * k, dark);
                }
                GdipSetTextRenderingHint(c.g(), TextRenderingHintClearTypeGridFit);
            }
            top += 110.0 * k;
        }
        let path = std::env::temp_dir().join("lite-text-preview.png");
        eprintln!("预览图: {}", path.display());
        assert!(c.save_png(&path.to_string_lossy()));
    }
}
