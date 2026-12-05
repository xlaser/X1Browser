//! 下载按钮 + 右侧下载抽屉（照 Chrome 下载页的样式：日期分组、卡片行、图标按钮）。
//!
//! 抽屉覆盖在内容区右侧，全自绘（与标签栏同一套画法），没有系统气泡那些圆角。
//! 点工具栏的下载按钮开/关；顶部有「全部清除」和关闭 ×；
//! 每行：文件类型图标 / 文件名（已完成时点名字打开）/ 状态或进度 / 右侧按钮——
//! 已完成：复制链接、在 Finder 中显示、移除；下载中：取消；中断可续传：继续、移除。

use crate::downloads::Row;
use crate::shell::with_shell;
use lite_core::download::State;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObjectProtocol};
use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBezierPath, NSBorderType, NSColor, NSCursor, NSEvent, NSFont, NSFontAttributeName,
    NSForegroundColorAttributeName, NSLineCapStyle, NSPasteboard, NSScrollView, NSTrackingArea,
    NSTrackingAreaOptions, NSView, NSStringDrawing,
};
use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize, NSString};
use std::cell::Cell;
use std::time::SystemTime;

pub const DRAWER_W: f64 = crate::drawer::DRAWER_W;
const PAD: f64 = 20.0;
const HEADER_H: f64 = 64.0;
const GROUP_H: f64 = 44.0;
const CARD_H: f64 = 76.0;
const CARD_GAP: f64 = 8.0;
const CARD_INSET: f64 = 16.0;
const ICON: f64 = 36.0;
const ICON_GAP: f64 = 16.0;
const BTN: f64 = 24.0;
const BTN_GAP: f64 = 14.0;
const TEXT_BTN_W: f64 = 64.0;
const TEXT_BTN_H: f64 = 26.0;

/// Chrome 风格的配色
const CARD_BG: (f64, f64, f64) = (0.945, 0.953, 0.961); // #F1F3F4
const CARD_HOVER: (f64, f64, f64) = (0.909, 0.941, 0.996); // #E8F0FE
const TEXT_MAIN: (f64, f64, f64) = (0.125, 0.129, 0.141); // #202124
const TEXT_SUB: (f64, f64, f64) = (0.373, 0.392, 0.416); // #5F6368
const BLUE: (f64, f64, f64) = (0.102, 0.451, 0.910); // #1A73E8
const BLUE_BG: (f64, f64, f64) = (0.909, 0.941, 0.996);
const BLUE_BG_HOVER: (f64, f64, f64) = (0.824, 0.890, 0.988);

/// 点击目标
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Hit {
    Open(u64),
    Link(u64),
    Folder(u64),
    Remove(u64),
    Resume(u64),
    Cancel(u64),
    ClearAll,
    Close,
    Pin,
}

#[derive(Clone, Copy, PartialEq)]
enum Glyph {
    Link,
    Folder,
    X,
    Pin(bool),
    Text(&'static str),
}

#[derive(Clone)]
enum EntryKind {
    Group(String),
    Card(Row),
}

#[derive(Clone)]
struct Entry {
    y: f64,
    h: f64,
    kind: EntryKind,
}

// ============ 布局（纯函数，可测） ============

fn local_date(t: SystemTime) -> (i32, i32, i32) {
    let secs = t
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as libc::time_t)
        .unwrap_or(0);
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&secs, &mut tm);
        (tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday)
    }
}

fn date_label(d: (i32, i32, i32)) -> String {
    format!("{}年{}月{}日", d.0, d.1, d.2)
}

fn build_cells(rows: &[Row]) -> Vec<Entry> {
    let mut cells = Vec::new();
    let mut y = HEADER_H + 8.0;
    let mut last: Option<(i32, i32, i32)> = None;
    for row in rows {
        let d = local_date(row.started);
        if last != Some(d) {
            cells.push(Entry {
                y,
                h: GROUP_H,
                kind: EntryKind::Group(date_label(d)),
            });
            y += GROUP_H;
            last = Some(d);
        }
        cells.push(Entry {
            y,
            h: CARD_H,
            kind: EntryKind::Card(row.clone()),
        });
        y += CARD_H + CARD_GAP;
    }
    cells
}

fn content_height(cells: &[Entry]) -> f64 {
    cells
        .last()
        .map(|c| c.y + c.h + PAD)
        .unwrap_or(HEADER_H + 80.0)
}

fn card_rect(cell: &Entry, width: f64) -> NSRect {
    NSRect::new(
        NSPoint::new(CARD_INSET, cell.y),
        NSSize::new(width - CARD_INSET * 2.0, CARD_H),
    )
}

fn inside(p: NSPoint, r: NSRect) -> bool {
    p.x >= r.origin.x
        && p.x < r.origin.x + r.size.width
        && p.y >= r.origin.y
        && p.y < r.origin.y + r.size.height
}

/// 卡片右侧的按钮
fn card_hits(row: &Row, card: NSRect) -> Vec<(Hit, NSRect, Glyph)> {
    let mut out = Vec::new();
    let cy = card.origin.y + (CARD_H - TEXT_BTN_H) / 2.0;
    let iy = card.origin.y + (CARD_H - BTN) / 2.0 + 1.0;
    match row.state {
        State::Done => {
            let mut x = card.origin.x + card.size.width - CARD_INSET - BTN;
            out.push((
                Hit::Remove(row.id),
                NSRect::new(NSPoint::new(x, iy), NSSize::new(BTN, BTN)),
                Glyph::X,
            ));
            x -= BTN + BTN_GAP;
            out.push((
                Hit::Folder(row.id),
                NSRect::new(NSPoint::new(x, iy), NSSize::new(BTN, BTN)),
                Glyph::Folder,
            ));
            x -= BTN + BTN_GAP;
            out.push((
                Hit::Link(row.id),
                NSRect::new(NSPoint::new(x, iy), NSSize::new(BTN, BTN)),
                Glyph::Link,
            ));
        }
        State::Active => {
            let x = card.origin.x + card.size.width - CARD_INSET - TEXT_BTN_W;
            out.push((
                Hit::Cancel(row.id),
                NSRect::new(NSPoint::new(x, cy), NSSize::new(TEXT_BTN_W, TEXT_BTN_H)),
                Glyph::Text("取消"),
            ));
        }
        State::Halted { resumable: true, .. } => {
            let mut x = card.origin.x + card.size.width - CARD_INSET - BTN;
            out.push((
                Hit::Remove(row.id),
                NSRect::new(NSPoint::new(x, iy), NSSize::new(BTN, BTN)),
                Glyph::X,
            ));
            x -= TEXT_BTN_W + BTN_GAP;
            out.push((
                Hit::Resume(row.id),
                NSRect::new(NSPoint::new(x, cy), NSSize::new(TEXT_BTN_W, TEXT_BTN_H)),
                Glyph::Text("继续"),
            ));
        }
        _ => {
            let x = card.origin.x + card.size.width - CARD_INSET - BTN;
            out.push((
                Hit::Remove(row.id),
                NSRect::new(NSPoint::new(x, iy), NSSize::new(BTN, BTN)),
                Glyph::X,
            ));
        }
    }
    out
}

/// 卡片里文件名的可点击区域（已完成的文件，点名字打开）
fn name_rect(row: &Row, card: NSRect) -> NSRect {
    let buttons = card_hits(row, card);
    let right = buttons
        .iter()
        .map(|(_, r, _)| r.origin.x)
        .fold(card.origin.x + card.size.width, f64::min);
    let x = card.origin.x + CARD_INSET + ICON + ICON_GAP;
    let w = (right - BTN_GAP - x).max(20.0);
    NSRect::new(NSPoint::new(x, card.origin.y + 18.0), NSSize::new(w, 22.0))
}

fn clear_rect(width: f64) -> NSRect {
    NSRect::new(
        NSPoint::new(width - PAD - BTN - 12.0 - 88.0, 18.0),
        NSSize::new(88.0, 28.0),
    )
}

fn close_rect(width: f64) -> NSRect {
    NSRect::new(NSPoint::new(width - PAD - BTN, 20.0), NSSize::new(BTN, BTN))
}

fn pin_rect(width: f64) -> NSRect {
    let clear = clear_rect(width);
    NSRect::new(
        NSPoint::new(clear.origin.x - BTN - 12.0, 20.0),
        NSSize::new(BTN, BTN),
    )
}

fn hit_at(p: NSPoint, cells: &[Entry], width: f64) -> Option<Hit> {
    if inside(p, close_rect(width)) {
        return Some(Hit::Close);
    }
    if inside(p, pin_rect(width)) {
        return Some(Hit::Pin);
    }
    if inside(p, clear_rect(width)) {
        return Some(Hit::ClearAll);
    }
    for cell in cells {
        let EntryKind::Card(row) = &cell.kind else {
            continue;
        };
        let card = card_rect(cell, width);
        if !inside(p, card) {
            continue;
        }
        for (hit, rect, _) in card_hits(row, card) {
            if inside(p, rect) {
                return Some(hit);
            }
        }
        if row.state == State::Done && inside(p, name_rect(row, card)) {
            return Some(Hit::Open(row.id));
        }
        return None;
    }
    None
}

fn card_id_at(p: NSPoint, cells: &[Entry], width: f64) -> Option<u64> {
    for cell in cells {
        let EntryKind::Card(row) = &cell.kind else {
            continue;
        };
        if inside(p, card_rect(cell, width)) {
            return Some(row.id);
        }
    }
    None
}

// ============ 绘制 ============

unsafe fn rgb(c: (f64, f64, f64)) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(c.0, c.1, c.2, 1.0)
}

/// 画一个系统符号，用层级着色配置直接染成指定颜色
unsafe fn draw_symbol(name: &str, rect: NSRect, color: &NSColor) {
    let config =
        objc2_app_kit::NSImageSymbolConfiguration::configurationWithHierarchicalColor(color);
    let Some(base) = objc2_app_kit::NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(name),
        None,
    ) else {
        return;
    };
    let Some(icon) = base.imageWithSymbolConfiguration(&config) else {
        return;
    };
    icon.drawInRect(rect);
}

unsafe fn draw_text(s: &str, x: f64, y: f64, size: f64, bold: bool, color: &NSColor) {
    let font = if bold {
        NSFont::boldSystemFontOfSize(size)
    } else {
        NSFont::systemFontOfSize(size)
    };
    let text = NSString::from_str(s);
    let values: [&AnyObject; 2] = [font.as_ref(), color.as_ref()];
    let attrs: Retained<NSDictionary<_, _>> = NSDictionary::from_slices(
        &[NSFontAttributeName, NSForegroundColorAttributeName],
        &values,
    );
    text.drawAtPoint_withAttributes(NSPoint::new(x, y), Some(&attrs));
}

fn text_width(s: &str, size: f64) -> f64 {
    s.chars()
        .map(|c| if c.is_ascii() { size * 0.55 } else { size })
        .sum()
}

fn truncate(s: &str, max_w: f64, size: f64) -> String {
    if text_width(s, size) <= max_w {
        return s.to_string();
    }
    let mut out = String::new();
    let mut w = 0.0;
    for c in s.chars() {
        let cw = if c.is_ascii() { size * 0.55 } else { size };
        if w + cw + size > max_w {
            break;
        }
        out.push(c);
        w += cw;
    }
    out.push('…');
    out
}

/// 扩展名（大写、最多 4 个字符）与图标底色
fn ext_of(filename: &str) -> (String, (f64, f64, f64)) {
    let ext = filename
        .rsplit_once('.')
        .map(|(_, e)| e)
        .unwrap_or("")
        .to_uppercase();
    let color = match ext.as_str() {
        "PDF" => (0.918, 0.263, 0.208),
        "ZIP" | "RAR" | "7Z" | "GZ" => (0.502, 0.525, 0.545),
        "DMG" | "PKG" => (0.631, 0.259, 0.957),
        "PNG" | "JPG" | "JPEG" | "GIF" | "WEBP" => (0.204, 0.659, 0.325),
        "DOC" | "DOCX" | "TXT" => (0.102, 0.451, 0.910),
        "MP4" | "MOV" | "MKV" => (0.984, 0.737, 0.020),
        "EXE" | "MSI" => (0.204, 0.659, 0.325),
        _ => (0.373, 0.392, 0.416),
    };
    (ext.chars().take(4).collect(), color)
}

/// 画一个 24×24 的线性图标
unsafe fn draw_glyph(glyph: Glyph, rect: NSRect, color: &NSColor) {
    let (x, y) = (rect.origin.x, rect.origin.y);
    if let Glyph::Text(label) = glyph {
        let tw = text_width(label, 12.0);
        draw_text(
            label,
            x + (rect.size.width - tw) / 2.0,
            y + 6.0,
            12.0,
            false,
            color,
        );
        return;
    }
    let path = NSBezierPath::bezierPath();
    path.setLineWidth(1.6);
    path.setLineCapStyle(NSLineCapStyle::Round);
    match glyph {
        Glyph::Pin(filled) => {
            // 用系统的图钉符号（pin / pin.fill），符合常见认知；
            // 模板图需要 SourceIn 合成才能着色
            let name = if filled { "pin.fill" } else { "pin" };
            draw_symbol(
                name,
                NSRect::new(NSPoint::new(x + 4.0, y + 4.0), NSSize::new(16.0, 16.0)),
                color,
            );
            return;
        }
        Glyph::X => {
            path.moveToPoint(NSPoint::new(x + 6.0, y + 6.0));
            path.lineToPoint(NSPoint::new(x + 18.0, y + 18.0));
            path.moveToPoint(NSPoint::new(x + 18.0, y + 6.0));
            path.lineToPoint(NSPoint::new(x + 6.0, y + 18.0));
        }
        Glyph::Folder => {
            path.moveToPoint(NSPoint::new(x + 4.0, y + 8.0));
            path.lineToPoint(NSPoint::new(x + 10.0, y + 8.0));
            path.lineToPoint(NSPoint::new(x + 12.0, y + 10.0));
            path.lineToPoint(NSPoint::new(x + 20.0, y + 10.0));
            path.lineToPoint(NSPoint::new(x + 20.0, y + 18.0));
            path.lineToPoint(NSPoint::new(x + 4.0, y + 18.0));
            path.closePath();
        }
        Glyph::Link => {
            // 两个叠放的方框（复制链接）
            path.appendBezierPathWithRoundedRect_xRadius_yRadius(
                NSRect::new(NSPoint::new(x + 4.0, y + 5.0), NSSize::new(10.0, 10.0)),
                2.0,
                2.0,
            );
            path.appendBezierPathWithRoundedRect_xRadius_yRadius(
                NSRect::new(NSPoint::new(x + 10.0, y + 9.0), NSSize::new(10.0, 10.0)),
                2.0,
                2.0,
            );
        }
        Glyph::Text(_) => unreachable!(),
    }
    color.setStroke();
    path.stroke();
}

unsafe fn draw_card(row: &Row, card: NSRect, hover: bool, hit: Option<Hit>, width: f64) {
    let rect = NSRect::new(card.origin, NSSize::new(card.size.width, CARD_H));
    let bg = if hover { CARD_HOVER } else { CARD_BG };
    rgb(bg).setFill();
    let card_path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 8.0, 8.0);
    card_path.fill();
    card_path.setLineWidth(1.0);
    rgb((0.894, 0.906, 0.929)).setStroke();
    card_path.stroke();

    // 文件类型图标
    let (ext, color) = ext_of(&row.filename);
    let icon = NSRect::new(
        NSPoint::new(
            card.origin.x + CARD_INSET,
            card.origin.y + (CARD_H - ICON) / 2.0,
        ),
        NSSize::new(ICON, ICON),
    );
    rgb(color).setFill();
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(icon, 6.0, 6.0).fill();
    if !ext.is_empty() {
        let tw = text_width(&ext, 9.0);
        draw_text(
            &ext,
            icon.origin.x + (ICON - tw) / 2.0,
            icon.origin.y + 13.0,
            9.0,
            true,
            &rgb((1.0, 1.0, 1.0)),
        );
    }

    // 文件名 + 状态
    let text_x = icon.origin.x + ICON + ICON_GAP;
    let name_area = name_rect(row, card);
    let name_color = if row.state == State::Done {
        if hit == Some(Hit::Open(row.id)) {
            rgb((0.063, 0.318, 0.722))
        } else {
            rgb(BLUE)
        }
    } else {
        rgb(TEXT_MAIN)
    };
    let name = truncate(&row.filename, name_area.size.width, 13.0);
    draw_text(
        &name,
        text_x,
        card.origin.y + 18.0,
        13.0,
        false,
        &name_color,
    );
    draw_text(
        &truncate(&row.line2, name_area.size.width, 12.0),
        text_x,
        card.origin.y + 40.0,
        12.0,
        false,
        &rgb(TEXT_SUB),
    );

    // 进度条（下载中 / 可续传）
    if let Some(f) = row.fraction {
        let bar_w = (card.size.width - (text_x - card.origin.x) - CARD_INSET).max(40.0);
        let bar = NSRect::new(
            NSPoint::new(text_x, card.origin.y + CARD_H - 16.0),
            NSSize::new(bar_w, 3.0),
        );
        rgb((0.816, 0.843, 0.871)).setFill();
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(bar, 1.5, 1.5).fill();
        if f > 0.0 {
            let fill = NSRect::new(
                bar.origin,
                NSSize::new(bar.size.width * f.clamp(0.0, 1.0), 3.0),
            );
            rgb(BLUE).setFill();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(fill, 1.5, 1.5).fill();
        }
    }

    // 右侧按钮
    for (h, rect, glyph) in card_hits(row, card) {
        let active = hit == Some(h);
        match glyph {
            Glyph::Text(label) => {
                rgb(if active { BLUE_BG_HOVER } else { BLUE_BG }).setFill();
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 4.0, 4.0)
                    .fill();
                let tw = text_width(label, 12.0);
                draw_text(
                    label,
                    rect.origin.x + (rect.size.width - tw) / 2.0,
                    rect.origin.y + 6.0,
                    12.0,
                    false,
                    &rgb(BLUE),
                );
            }
            _ => {
                if active {
                    rgb(BLUE).setFill();
                    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                        NSRect::new(
                            NSPoint::new(rect.origin.x - 3.0, rect.origin.y - 3.0),
                            NSSize::new(BTN + 6.0, BTN + 6.0),
                        ),
                        4.0,
                        4.0,
                    )
                    .fill();
                }
                let color = if active {
                    rgb((1.0, 1.0, 1.0))
                } else {
                    rgb(TEXT_SUB)
                };
                draw_glyph(glyph, rect, &color);
            }
        }
    }
    let _ = width;
}

/// 抽屉的全部绘制（不用窗口，离屏预览也用它）
unsafe fn render(
    rows: &[Row],
    hover_card: Option<u64>,
    hit: Option<Hit>,
    pinned: bool,
    bounds: NSRect,
) {
    let (ox, oy) = (bounds.origin.x, bounds.origin.y);
    let width = bounds.size.width;
    // 略灰的底 + 左侧一条细线，避免整块纯白没有轮廓
    rgb((0.973, 0.976, 0.980)).setFill();
    NSBezierPath::fillRect(bounds);
    rgb((0.855, 0.867, 0.886)).setFill();
    NSBezierPath::fillRect(NSRect::new(
        NSPoint::new(ox, oy),
        NSSize::new(1.0, bounds.size.height),
    ));

    // 顶部：标题 / 全部清除 / 关闭
    draw_text("下载记录", ox + PAD, oy + 20.0, 18.0, true, &rgb(TEXT_MAIN));
    // 调试行（LITE_DL_DEBUG=1 时才显示最近一次下载回调是否匹配上记录）
    if let Some(line) = crate::downloads::debug_line() {
        let line = truncate(&line, width - PAD * 2.0, 10.0);
        draw_text(&line, ox + PAD, oy + 44.0, 10.0, false, &rgb((0.6, 0.25, 0.25)));
    }
    let clear = clear_rect(width);
    let clear = NSRect::new(
        NSPoint::new(ox + clear.origin.x, oy + clear.origin.y),
        clear.size,
    );
    rgb(if hit == Some(Hit::ClearAll) {
        BLUE_BG
    } else {
        (1.0, 1.0, 1.0)
    })
    .setFill();
    let border = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(clear, 14.0, 14.0);
    border.setLineWidth(1.0);
    border.fill();
    rgb((0.851, 0.863, 0.878)).setStroke();
    border.stroke();
    let tw = text_width("全部清除", 12.0);
    draw_text(
        "全部清除",
        clear.origin.x + (clear.size.width - tw) / 2.0,
        clear.origin.y + 7.0,
        12.0,
        false,
        &rgb(BLUE),
    );
    let pin = pin_rect(width);
    let pin = NSRect::new(NSPoint::new(ox + pin.origin.x, oy + pin.origin.y), pin.size);
    let pin_active = hit == Some(Hit::Pin);
    if pin_active {
        rgb(BLUE).setFill();
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
            NSRect::new(
                NSPoint::new(pin.origin.x - 3.0, pin.origin.y - 3.0),
                NSSize::new(BTN + 6.0, BTN + 6.0),
            ),
            4.0,
            4.0,
        )
        .fill();
    }
    let pin_color = if pin_active {
        rgb((1.0, 1.0, 1.0))
    } else if pinned {
        rgb(BLUE)
    } else {
        rgb(TEXT_SUB)
    };
    draw_glyph(Glyph::Pin(pinned), pin, &pin_color);

    let close = close_rect(width);
    let close = NSRect::new(
        NSPoint::new(ox + close.origin.x, oy + close.origin.y),
        close.size,
    );
    let close_color = if hit == Some(Hit::Close) {
        rgb(BLUE)
    } else {
        rgb(TEXT_SUB)
    };
    draw_glyph(Glyph::X, close, &close_color);

    rgb((0.898, 0.910, 0.922)).setFill();
    NSBezierPath::fillRect(NSRect::new(
        NSPoint::new(ox, oy + HEADER_H - 1.0),
        NSSize::new(width, 1.0),
    ));

    if rows.is_empty() {
        let text = "暂无下载记录";
        let tw = text_width(text, 13.0);
        draw_text(
            text,
            ox + (width - tw) / 2.0,
            oy + HEADER_H + 40.0,
            13.0,
            false,
            &rgb(TEXT_SUB),
        );
        return;
    }

    let cells = build_cells(rows);
    for cell in &cells {
        let y = oy + cell.y;
        match &cell.kind {
            EntryKind::Group(label) => {
                draw_text(label, ox + PAD, y + 14.0, 13.0, false, &rgb(TEXT_SUB));
            }
            EntryKind::Card(row) => {
                let card = card_rect(cell, width);
                let card = NSRect::new(
                    NSPoint::new(ox + card.origin.x, y),
                    NSSize::new(card.size.width, CARD_H),
                );
                draw_card(row, card, hover_card == Some(row.id), hit, width);
            }
        }
    }
}

// ============ 抽屉视图 ============

pub struct DrawerIvars {
    hover_card: Cell<Option<u64>>,
    hover_hit: Cell<Option<Hit>>,
}

define_class! {
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = DrawerIvars]
    pub struct Drawer;

    impl Drawer {
        #[unsafe(method(isFlipped))]
        unsafe fn is_flipped(&self) -> Bool {
            Bool::YES
        }

        #[unsafe(method(updateTrackingAreas))]
        unsafe fn update_tracking_areas(&self) {
            let _: () = msg_send![super(self), updateTrackingAreas];
            for ta in self.trackingAreas().iter() {
                self.removeTrackingArea(&ta);
            }
            let mtm = MainThreadMarker::new().unwrap();
            let owner: &AnyObject = &*(self as *const Self as *const AnyObject);
            let ta = NSTrackingArea::initWithRect_options_owner_userInfo(
                mtm.alloc(),
                self.bounds(),
                NSTrackingAreaOptions::MouseEnteredAndExited
                    | NSTrackingAreaOptions::MouseMoved
                    | NSTrackingAreaOptions::ActiveAlways
                    | NSTrackingAreaOptions::InVisibleRect,
                Some(owner),
                None,
            );
            self.addTrackingArea(&ta);
        }

        #[unsafe(method(drawRect:))]
        unsafe fn draw_rect(&self, _dirty: NSRect) {
            let rows = crate::downloads::snapshot();
            let pinned = with_shell(|sh| sh.drawer_pinned.get()).unwrap_or(false);
            render(
                &rows,
                self.ivars().hover_card.get(),
                self.ivars().hover_hit.get(),
                pinned,
                self.bounds(),
            );
        }

        #[unsafe(method(mouseMoved:))]
        unsafe fn mouse_moved(&self, event: &NSEvent) {
            let p = self.convertPoint_fromView(event.locationInWindow(), None);
            let rows = crate::downloads::snapshot();
            let cells = build_cells(&rows);
            let width = self.bounds().size.width;
            let card = card_id_at(p, &cells, width);
            let hit = hit_at(p, &cells, width);
            if card != self.ivars().hover_card.get() || hit != self.ivars().hover_hit.get() {
                self.ivars().hover_card.set(card);
                self.ivars().hover_hit.set(hit);
                self.setNeedsDisplay(true);
            }
        }

        #[unsafe(method(mouseExited:))]
        unsafe fn mouse_exited(&self, _event: &NSEvent) {
            if self.ivars().hover_card.get().is_some() || self.ivars().hover_hit.get().is_some()
            {
                self.ivars().hover_card.set(None);
                self.ivars().hover_hit.set(None);
                self.setNeedsDisplay(true);
            }
        }

        #[unsafe(method(mouseDown:))]
        unsafe fn mouse_down(&self, event: &NSEvent) {
            let p = self.convertPoint_fromView(event.locationInWindow(), None);
            let rows = crate::downloads::snapshot();
            let cells = build_cells(&rows);
            let width = self.bounds().size.width;
            let Some(hit) = hit_at(p, &cells, width) else {
                return;
            };
            match hit {
                Hit::Open(id) => crate::downloads::open_item(id),
                Hit::Link(id) => {
                    let url = rows
                        .iter()
                        .find(|r| r.id == id)
                        .map(|r| r.url.clone())
                        .unwrap_or_default();
                    if !url.is_empty() {
                        copy_text(&url);
                        with_shell(|sh| sh.set_status(Some("✓ 已复制下载链接")));
                    }
                }
                Hit::Folder(id) => crate::downloads::show_in_folder(id),
                Hit::Remove(id) => {
                    let need_cancel = rows
                        .iter()
                        .find(|r| r.id == id)
                        .map(|r| {
                            matches!(
                                r.state,
                                State::Pending | State::Halted { resumable: true, .. }
                            )
                        })
                        .unwrap_or(false);
                    if need_cancel {
                        crate::downloads::cancel_item(id);
                    } else {
                        crate::downloads::remove_item(id);
                    }
                }
                Hit::Resume(id) => crate::downloads::resume_item(id),
                Hit::Cancel(id) => crate::downloads::cancel_item(id),
                Hit::ClearAll => crate::downloads::clear_finished(),
                Hit::Close => {
                    let _ = with_shell(|sh| sh.hide_drawer(crate::drawer::Drawer::Downloads));
                }
                Hit::Pin => toggle_pinned(),
            }
            self.ivars().hover_card.set(None);
            self.ivars().hover_hit.set(None);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(resetCursorRects))]
        unsafe fn reset_cursor_rects(&self) {
            let _: () = msg_send![super(self), resetCursorRects];
            self.addCursorRect_cursor(self.bounds(), &NSCursor::pointingHandCursor());
        }
    }

    unsafe impl NSObjectProtocol for Drawer {}
}

impl Drawer {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Drawer::alloc(mtm).set_ivars(DrawerIvars {
            hover_card: Cell::new(None),
            hover_hit: Cell::new(None),
        });
        unsafe { msg_send![super(this), init] }
    }
}

fn copy_text(text: &str) {
    unsafe {
        let pasteboard = NSPasteboard::generalPasteboard();
        pasteboard.clearContents();
        pasteboard.setString_forType(&NSString::from_str(text), objc2_app_kit::NSPasteboardTypeString);
    }
}

// ============ 抽屉的创建 / 开关 / 刷新 ============

/// 由 Shell 调用：创建抽屉（放在滚动视图里），返回滚动视图容器
pub fn build(mtm: MainThreadMarker) -> Retained<NSScrollView> {
    let drawer = Drawer::new(mtm);
    drawer.setFrame(NSRect::new(
        NSPoint::new(0.0, 0.0),
        NSSize::new(DRAWER_W, 600.0),
    ));
    drawer.setAutoresizingMask(objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable);

    let scroll = NSScrollView::initWithFrame(
        NSScrollView::alloc(mtm),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(DRAWER_W, 600.0)),
    );
    scroll.setHasVerticalScroller(true);
    scroll.setAutohidesScrollers(true);
    scroll.setAutomaticallyAdjustsContentInsets(false);
    scroll.setBorderType(NSBorderType::NoBorder);
    scroll.setDrawsBackground(true);
    scroll.setBackgroundColor(&NSColor::colorWithSRGBRed_green_blue_alpha(
        0.973, 0.976, 0.980, 1.0,
    ));
    scroll.setDocumentView(Some(&drawer));
    scroll.setAutoresizingMask(
        objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable
            | objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    scroll
}

/// 固定/取消固定：固定时页面让出右侧空间并重新排版
pub fn toggle_pinned() {
    with_shell(|sh| {
        sh.drawer_pinned.set(!sh.drawer_pinned.get());
        sh.apply_layout();
    });
    refresh();
}

/// 记录变化后调用：重绘按钮；抽屉可见时更新文档高度与内容
pub fn refresh() {
    with_shell(|sh| sh.download.setNeedsDisplay(true));
    let Some(scroll) = with_shell(|sh| sh.download_drawer.clone()) else {
        return;
    };
    if scroll.isHidden() {
        return;
    }
    let rows = crate::downloads::snapshot();
    let cells = build_cells(&rows);
    let height = content_height(&cells).max(scroll.bounds().size.height);
    if let Some(doc) = scroll.documentView() {
        doc.setFrame(NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(scroll.bounds().size.width, height),
        ));
        doc.setNeedsDisplay(true);
    }
}

// ============ 下载按钮 ============

/// 下载按钮：向下箭头 + 底线；有进行中的下载时外圈画进度环。
pub fn render_button(fraction: Option<f64>, hover: bool, bounds: NSRect) {
    let (cx, cy) = (
        bounds.origin.x + bounds.size.width / 2.0,
        bounds.origin.y + bounds.size.height / 2.0,
    );
    let color = if hover {
        NSColor::systemBlueColor()
    } else {
        NSColor::labelColor()
    };
    if let Some(f) = fraction {
        let arc = NSBezierPath::bezierPath();
        arc.setLineWidth(2.0);
        arc.setLineCapStyle(NSLineCapStyle::Round);
        let start = 90.0_f64.to_radians();
        let end = (90.0 - 360.0 * f.clamp(0.0, 1.0)).to_radians();
        arc.appendBezierPathWithArcWithCenter_radius_startAngle_endAngle_clockwise(
            NSPoint::new(cx, cy),
            12.5,
            start,
            end,
            true,
        );
        NSColor::systemBlueColor().setStroke();
        arc.stroke();
    }
    let arrow = NSBezierPath::bezierPath();
    arrow.setLineWidth(1.6);
    arrow.setLineCapStyle(NSLineCapStyle::Round);
    // 视图是 flipped（y 向下）：竖线向下、箭头尖在下方、底线在最下面
    arrow.moveToPoint(NSPoint::new(cx, cy - 5.0));
    arrow.lineToPoint(NSPoint::new(cx, cy + 2.5));
    arrow.moveToPoint(NSPoint::new(cx - 3.5, cy - 1.0));
    arrow.lineToPoint(NSPoint::new(cx, cy + 2.5));
    arrow.lineToPoint(NSPoint::new(cx + 3.5, cy - 1.0));
    arrow.moveToPoint(NSPoint::new(cx - 5.5, cy + 6.0));
    arrow.lineToPoint(NSPoint::new(cx + 5.5, cy + 6.0));
    color.setStroke();
    arrow.stroke();
}

pub struct BtnIvars {
    hover: Cell<bool>,
}

define_class! {
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = BtnIvars]
    pub struct DownloadButton;

    impl DownloadButton {
        #[unsafe(method(isFlipped))]
        unsafe fn is_flipped(&self) -> Bool {
            Bool::YES
        }

        #[unsafe(method(updateTrackingAreas))]
        unsafe fn update_tracking_areas(&self) {
            let _: () = msg_send![super(self), updateTrackingAreas];
            for ta in self.trackingAreas().iter() {
                self.removeTrackingArea(&ta);
            }
            let mtm = MainThreadMarker::new().unwrap();
            let owner: &AnyObject = &*(self as *const Self as *const AnyObject);
            let ta = NSTrackingArea::initWithRect_options_owner_userInfo(
                mtm.alloc(),
                self.bounds(),
                NSTrackingAreaOptions::MouseEnteredAndExited
                    | NSTrackingAreaOptions::ActiveAlways
                    | NSTrackingAreaOptions::InVisibleRect,
                Some(owner),
                None,
            );
            self.addTrackingArea(&ta);
        }

        #[unsafe(method(mouseEntered:))]
        unsafe fn mouse_entered(&self, _event: &NSEvent) {
            self.ivars().hover.set(true);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseExited:))]
        unsafe fn mouse_exited(&self, _event: &NSEvent) {
            self.ivars().hover.set(false);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseDown:))]
        unsafe fn mouse_down(&self, _event: &NSEvent) {
            with_shell(|sh| sh.toggle_drawer(crate::drawer::Drawer::Downloads));
        }

        #[unsafe(method(drawRect:))]
        unsafe fn draw_rect(&self, _dirty: NSRect) {
            render_button(
                crate::downloads::total_fraction(),
                self.ivars().hover.get(),
                self.bounds(),
            );
        }

        #[unsafe(method(resetCursorRects))]
        unsafe fn reset_cursor_rects(&self) {
            let _: () = msg_send![super(self), resetCursorRects];
            self.addCursorRect_cursor(self.bounds(), &NSCursor::pointingHandCursor());
        }
    }

    unsafe impl NSObjectProtocol for DownloadButton {}
}

impl DownloadButton {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = DownloadButton::alloc(mtm).set_ivars(BtnIvars {
            hover: Cell::new(false),
        });
        unsafe { msg_send![super(this), init] }
    }
}

// ============ 测试 ============

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: u64, state: State) -> Row {
        Row {
            id,
            filename: format!("file{id}.zip"),
            line2: "4.0 MB · 已完成".into(),
            fraction: None,
            actions: &[],
            state,
            started: SystemTime::now(),
            url: "https://example.test/file.zip".into(),
        }
    }

    #[test]
    fn header_and_card_buttons_hit() {
        let rows = vec![row(1, State::Done), row(2, State::Active)];
        let cells = build_cells(&rows);
        let w = DRAWER_W;

        let clear = clear_rect(w);
        assert_eq!(
            hit_at(
                NSPoint::new(clear.origin.x + 2.0, clear.origin.y + 2.0),
                &cells,
                w
            ),
            Some(Hit::ClearAll)
        );
        let close = close_rect(w);
        assert_eq!(
            hit_at(
                NSPoint::new(close.origin.x + 2.0, close.origin.y + 2.0),
                &cells,
                w
            ),
            Some(Hit::Close)
        );

        let card_cells: Vec<&Entry> = cells
            .iter()
            .filter(|c| matches!(c.kind, EntryKind::Card(_)))
            .collect();
        let card1 = card_rect(card_cells[0], w);
        let name = name_rect(&rows[0], card1);
        assert_eq!(
            hit_at(NSPoint::new(name.origin.x + 4.0, name.origin.y + 4.0), &cells, w),
            Some(Hit::Open(1))
        );

        // 已完成卡片右侧三个图标：复制链接 / 文件夹 / 移除
        let hits = card_hits(&rows[0], card1);
        let ids: Vec<Hit> = hits.iter().map(|(h, _, _)| *h).collect();
        assert_eq!(ids, vec![Hit::Remove(1), Hit::Folder(1), Hit::Link(1)]);
        let (_, link, _) = hits[2];
        assert_eq!(
            hit_at(NSPoint::new(link.origin.x + 2.0, link.origin.y + 2.0), &cells, w),
            Some(Hit::Link(1))
        );

        // 下载中的卡片：只有「取消」
        let card2 = card_rect(card_cells[1], w);
        let hits = card_hits(&rows[1], card2);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, Hit::Cancel(2));
    }

    #[test]
    fn cards_are_grouped_by_day_and_ext_maps() {
        let now = SystemTime::now();
        let rows = vec![
            Row { started: now, ..row(1, State::Done) },
            Row { started: now, ..row(2, State::Done) },
        ];
        let cells = build_cells(&rows);
        assert_eq!(
            cells
                .iter()
                .filter(|c| matches!(c.kind, EntryKind::Group(_)))
                .count(),
            1
        );
        assert_eq!(ext_of("报告.pdf").0, "PDF");
        assert!(ext_of("archive.tar.gz").0.len() <= 4);
    }

    #[test]
    fn truncation_keeps_prefix_and_ellipsis() {
        let s = truncate("一个非常非常非常长的文件名.zip", 60.0, 13.0);
        assert!(s.ends_with('…'));
        assert_eq!(truncate("短.zip", 100.0, 13.0), "短.zip");
    }
}

/// 离屏把抽屉画成 PNG——不创建窗口、不上屏，用来核对观感。
///   cargo test -p shell-macos -- --ignored render_preview_png --nocapture
#[cfg(test)]
mod preview {
    use super::*;

    #[test]
    #[ignore]
    fn render_preview_png() {
        use objc2::AnyThread;
        use objc2_app_kit::{NSBitmapImageRep, NSBitmapImageFileType, NSImage};
        objc2::rc::autoreleasepool(|_| unsafe {
            let now = SystemTime::now();
            let rows: Vec<Row> = vec![
                Row {
                    id: 1,
                    filename: "ubuntu-24.04.1-desktop-amd64.iso".into(),
                    line2: "45% · 2.1 GB / 4.8 GB · 8.3 MB/s".into(),
                    fraction: Some(0.45),
                    actions: &[],
                    state: State::Active,
                    started: now,
                    url: "https://example.test/ubuntu.iso".into(),
                },
                Row {
                    id: 2,
                    filename: "2026 NOIP GD-1159韩适羽.pdf".into(),
                    line2: "2.4 MB · 已完成".into(),
                    fraction: None,
                    actions: &[],
                    state: State::Done,
                    started: now,
                    url: "https://example.test/noip.pdf".into(),
                },
                Row {
                    id: 3,
                    filename: "极长的文件名-用于看截断效果-产品手册最终版.zip".into(),
                    line2: "已中断".into(),
                    fraction: Some(0.62),
                    actions: &[],
                    state: State::Halted {
                        cancelled: false,
                        resumable: true,
                    },
                    started: now,
                    url: "https://example.test/manual.zip".into(),
                },
                Row {
                    id: 4,
                    filename: "video.mp4".into(),
                    line2: "已中断 · 网络连接中断".into(),
                    fraction: None,
                    actions: &[],
                    state: State::Halted {
                        cancelled: false,
                        resumable: false,
                    },
                    started: now,
                    url: "https://example.test/video.mp4".into(),
                },
                Row {
                    id: 5,
                    filename: "等待选择保存位置.dat".into(),
                    line2: "等待选择保存位置".into(),
                    fraction: None,
                    actions: &[],
                    state: State::Pending,
                    started: now,
                    url: "https://example.test/wait.dat".into(),
                },
            ];
            let w = DRAWER_W;
            let cells = build_cells(&rows);
            let h = content_height(&cells);
            let total_h = h * 2.0;
            #[allow(deprecated)]
            let image = NSImage::initWithSize(NSImage::alloc(), NSSize::new(w, total_h));
            #[allow(deprecated)]
            image.lockFocusFlipped(true);
            render(
                &rows,
                None,
                None,
                false,
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, h)),
            );
            render(
                &rows,
                Some(2),
                Some(Hit::Folder(2)),
                true,
                NSRect::new(NSPoint::new(0.0, h), NSSize::new(w, h)),
            );
            #[allow(deprecated)]
            image.unlockFocus();

            let tiff = image.TIFFRepresentation().expect("TIFF");
            let rep = NSBitmapImageRep::imageRepWithData(&tiff).expect("位图");
            let props: Retained<NSDictionary<_, _>> = NSDictionary::new();
            let png = rep
                .representationUsingType_properties(NSBitmapImageFileType::PNG, &props)
                .expect("PNG");
            let path = "/tmp/lite-downloads-preview.png";
            assert!(png.writeToFile_atomically(&NSString::from_str(path), true));
            eprintln!("预览图: {path}  {}×{} px", rep.pixelsWide(), rep.pixelsHigh());
        });
    }
}
