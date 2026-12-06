use super::chart::{bar_fraction, composition_parts, geometry, Baseline, ChartPoint, TrendSummary};
use super::model::{visible_processes, MemorySourceSummary, ProcessFlavor};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObjectProtocol};
use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBezierPath, NSBorderType, NSColor, NSFont, NSFontAttributeName,
    NSForegroundColorAttributeName, NSLineBreakMode, NSMutableParagraphStyle,
    NSParagraphStyleAttributeName, NSScrollView, NSStringDrawing, NSView,
};
use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize, NSString};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy)]
pub enum LayoutMode {
    Narrow,
    Wide,
}

impl LayoutMode {
    pub fn for_width(width: f64) -> Self {
        if width >= 520.0 {
            Self::Wide
        } else {
            Self::Narrow
        }
    }

    pub fn is_wide(self) -> bool {
        matches!(self, Self::Wide)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Columns {
    pub label_x: f64,
    pub label_width: f64,
    pub bar_x: f64,
    pub bar_width: f64,
    pub value_x: f64,
    pub value_width: f64,
}

pub fn columns(width: f64, measured_value_width: f64) -> Columns {
    columns_with_mode(LayoutMode::for_width(width), width, measured_value_width)
}

fn columns_with_mode(mode: LayoutMode, width: f64, measured_value_width: f64) -> Columns {
    let value_width = measured_value_width.max(52.0);
    let label_width = if mode.is_wide() {
        160.0
    } else {
        (width * 0.27).clamp(70.0, 108.0)
    };
    let gap = 8.0;
    let label_x = 18.0;
    let value_x = width - 18.0 - value_width;
    let bar_x = label_x + label_width + gap;
    let bar_width = (value_x - gap - bar_x).max(20.0);
    Columns {
        label_x,
        label_width,
        bar_x,
        bar_width,
        value_x,
        value_width,
    }
}

const PROCESS_ROWS_TOP: f64 = 36.0;
const PROCESS_ROW_H: f64 = 28.0;
const PROCESS_EXPAND_H: f64 = 24.0;

fn process_height(row_count: usize, can_expand: bool) -> f64 {
    PROCESS_ROWS_TOP
        + row_count as f64 * PROCESS_ROW_H
        + if can_expand { PROCESS_EXPAND_H } else { 0.0 }
        + 14.0
}

fn section_frames(width: f64, row_count: usize, can_expand: bool) -> [NSRect; 4] {
    let mode = LayoutMode::for_width(width);
    let summary_h = 94.0;
    let trend_h = if mode.is_wide() { 180.0 } else { 194.0 };
    let composition_h = if mode.is_wide() { 92.0 } else { 108.0 };
    let process_h = process_height(row_count, can_expand);
    [
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, summary_h)),
        NSRect::new(NSPoint::new(0.0, summary_h), NSSize::new(width, trend_h)),
        NSRect::new(
            NSPoint::new(0.0, summary_h + trend_h),
            NSSize::new(width, composition_h),
        ),
        NSRect::new(
            NSPoint::new(0.0, summary_h + trend_h + composition_h),
            NSSize::new(width, process_h),
        ),
    ]
}

fn trend_chart_rect(bounds: NSRect) -> NSRect {
    let width = bounds.size.width;
    if LayoutMode::for_width(width).is_wide() {
        let chart_group = (width - 36.0 - 24.0 - 150.0).max(120.0);
        NSRect::new(
            NSPoint::new(47.0, 44.0),
            NSSize::new(chart_group - 29.0, 110.0),
        )
    } else {
        NSRect::new(
            NSPoint::new(47.0, 42.0),
            NSSize::new((width - 65.0).max(1.0), 96.0),
        )
    }
}

fn fmt_bytes(bytes: u64) -> String {
    if bytes >= 1 << 30 {
        format!("{:.2} GB", bytes as f64 / (1u64 << 30) as f64)
    } else {
        format!("{:.1} MB", bytes as f64 / (1u64 << 20) as f64)
    }
}

fn fmt_delta(delta: i128) -> String {
    let sign = if delta > 0 {
        "+"
    } else if delta < 0 {
        "−"
    } else {
        ""
    };
    format!(
        "{}{}",
        sign,
        fmt_bytes(delta.unsigned_abs().min(u64::MAX as u128) as u64)
    )
}

fn fmt_axis(bytes: u64, use_gb: bool) -> String {
    if use_gb {
        format!("{:.1}", bytes as f64 / (1u64 << 30) as f64)
    } else {
        format!("{:.0}", bytes as f64 / (1u64 << 20) as f64)
    }
}

fn source_text(source: MemorySourceSummary) -> &'static str {
    match source {
        MemorySourceSummary::Actual => "实际内存",
        MemorySourceSummary::Rss => "常驻内存（RSS）",
        MemorySourceSummary::Mixed => "内存（含 RSS 估算）",
    }
}

fn pressure_text(pressure: Option<i32>) -> &'static str {
    match pressure {
        Some(1) => "正常",
        Some(2) => "警告",
        Some(4) => "严重",
        _ => "不可用",
    }
}

fn delta_label(baseline: Baseline) -> &'static str {
    match baseline {
        Baseline::RecordStart => "较记录开始",
        Baseline::TenMinutes => "近 10 分钟净变化",
    }
}

fn clock_text(time: SystemTime) -> String {
    let seconds = time
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs() as libc::time_t;
    let mut local: libc::tm = unsafe { std::mem::zeroed() };
    let result = unsafe { libc::localtime_r(&seconds, &mut local) };
    if result.is_null() {
        "时间不可用".into()
    } else {
        format!(
            "{:02}:{:02}:{:02}",
            local.tm_hour, local.tm_min, local.tm_sec
        )
    }
}

unsafe fn gray(value: f64) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(value, value, value, 1.0)
}

unsafe fn web_color() -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(0.25, 0.78, 0.88, 1.0)
}

unsafe fn number_font() -> Retained<NSFont> {
    // 该选择器与 NSFont::monospacedDigitSystemFontOfSize_weight 相同；
    // 直接发消息可在不扩大 Cargo feature 边界的情况下使用等宽数字。
    msg_send![
        objc2::class!(NSFont),
        monospacedDigitSystemFontOfSize: 11.0_f64,
        weight: 0.0_f64
    ]
}

unsafe fn text_size(text: &str, font: &NSFont) -> NSSize {
    let values: [&AnyObject; 1] = [font.as_ref()];
    let attrs = NSDictionary::from_slices(&[NSFontAttributeName], &values);
    NSString::from_str(text).sizeWithAttributes(Some(&attrs))
}

unsafe fn draw_text_with_font(text: &str, point: NSPoint, font: &NSFont, color: &NSColor) {
    let values: [&AnyObject; 2] = [font.as_ref(), color.as_ref()];
    let attrs = NSDictionary::from_slices(
        &[NSFontAttributeName, NSForegroundColorAttributeName],
        &values,
    );
    NSString::from_str(text).drawAtPoint_withAttributes(point, Some(&attrs));
}

unsafe fn draw_text(text: &str, x: f64, y: f64, size: f64, bold: bool, color: &NSColor) {
    let font = if bold {
        NSFont::boldSystemFontOfSize(size)
    } else {
        NSFont::systemFontOfSize(size)
    };
    draw_text_with_font(text, NSPoint::new(x, y), &font, color);
}

unsafe fn draw_text_rect(text: &str, rect: NSRect, size: f64, bold: bool, color: &NSColor) {
    let font = if bold {
        NSFont::boldSystemFontOfSize(size)
    } else {
        NSFont::systemFontOfSize(size)
    };
    let paragraph = NSMutableParagraphStyle::new();
    paragraph.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    let values: [&AnyObject; 3] = [font.as_ref(), color.as_ref(), paragraph.as_ref()];
    let attrs = NSDictionary::from_slices(
        &[
            NSFontAttributeName,
            NSForegroundColorAttributeName,
            NSParagraphStyleAttributeName,
        ],
        &values,
    );
    NSString::from_str(text).drawInRect_withAttributes(rect, Some(&attrs));
}

unsafe fn draw_right(text: &str, right: f64, y: f64, size: f64, bold: bool, color: &NSColor) {
    let font = if bold {
        NSFont::boldSystemFontOfSize(size)
    } else {
        NSFont::systemFontOfSize(size)
    };
    let width = text_size(text, &font).width;
    draw_text_with_font(text, NSPoint::new(right - width, y), &font, color);
}

unsafe fn draw_number_right(text: &str, right: f64, y: f64, color: &NSColor) {
    let font = number_font();
    let width = text_size(text, &font).width;
    draw_text_with_font(text, NSPoint::new(right - width, y), &font, color);
}

unsafe fn draw_centered(text: &str, center: f64, y: f64, size: f64, color: &NSColor) {
    let font = NSFont::systemFontOfSize(size);
    let width = text_size(text, &font).width;
    draw_text_with_font(text, NSPoint::new(center - width / 2.0, y), &font, color);
}

fn fill_dot(x: f64, y: f64, radius: f64, color: &NSColor) {
    color.setFill();
    NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
        NSPoint::new(x - radius, y - radius),
        NSSize::new(radius * 2.0, radius * 2.0),
    ))
    .fill();
}

fn fill_circle(point: ChartPoint, radius: f64, color: &NSColor) {
    fill_dot(point.x, point.y, radius, color);
}

unsafe fn render_background(bounds: NSRect) {
    NSColor::whiteColor().setFill();
    NSBezierPath::fillRect(bounds);
    gray(0.90).setFill();
    NSBezierPath::fillRect(NSRect::new(
        NSPoint::new(0.0, bounds.size.height - 1.0),
        NSSize::new(bounds.size.width, 1.0),
    ));
}

fn render_summary(bounds: NSRect) {
    unsafe {
        render_background(bounds);
        super::STATS.with(|slot| {
            let state = slot.borrow();
            let width = bounds.size.width;
            let mode = LayoutMode::for_width(width);
            let dark = gray(0.12);
            let secondary = gray(0.42);
            draw_text("内存总览", 18.0, 6.0, 13.0, true, &dark);
            let Some(snapshot) = state.snapshot.as_ref() else {
                draw_text("正在读取进程数据", 18.0, 42.0, 14.0, false, &secondary);
                return;
            };
            if state.stale {
                draw_text_rect(
                    "部分数据暂不可用 · 显示上一有效快照",
                    NSRect::new(
                        NSPoint::new(18.0, 21.0),
                        NSSize::new((width - 36.0).max(1.0), 11.0),
                    ),
                    9.0,
                    false,
                    &NSColor::systemOrangeColor(),
                );
            }
            let total = fmt_bytes(snapshot.total_bytes());
            let summary = state.history.summary();
            let delta = summary
                .map(|s| format!("{}  {}", delta_label(s.baseline), fmt_delta(s.delta_bytes)))
                .unwrap_or_else(|| "净变化  —".to_string());
            if mode.is_wide() {
                let right_x = width - 18.0 - (width * 0.40).min(250.0);
                draw_text_rect(
                    &total,
                    NSRect::new(
                        NSPoint::new(18.0, 27.0),
                        NSSize::new((right_x - 30.0).max(80.0), 34.0),
                    ),
                    27.0,
                    true,
                    &dark,
                );
                draw_text_rect(
                    &delta,
                    NSRect::new(
                        NSPoint::new(18.0, 63.0),
                        NSSize::new((right_x - 30.0).max(80.0), 15.0),
                    ),
                    11.0,
                    false,
                    &secondary,
                );
                draw_text_rect(
                    source_text(snapshot.memory_source),
                    NSRect::new(
                        NSPoint::new(right_x, 35.0),
                        NSSize::new(width - right_x - 18.0, 16.0),
                    ),
                    11.0,
                    false,
                    &secondary,
                );
                draw_text(
                    &format!("内存压力  {}", pressure_text(snapshot.pressure)),
                    right_x,
                    57.0,
                    11.0,
                    false,
                    &secondary,
                );
            } else {
                draw_text_rect(
                    &total,
                    NSRect::new(
                        NSPoint::new(18.0, 27.0),
                        NSSize::new((width - 36.0).max(1.0), 32.0),
                    ),
                    26.0,
                    true,
                    &dark,
                );
                draw_text_rect(
                    &delta,
                    NSRect::new(
                        NSPoint::new(18.0, 59.0),
                        NSSize::new((width - 36.0).max(1.0), 14.0),
                    ),
                    11.0,
                    false,
                    &secondary,
                );
                draw_text_rect(
                    source_text(snapshot.memory_source),
                    NSRect::new(
                        NSPoint::new(18.0, 77.0),
                        NSSize::new((width - 126.0).max(60.0), 12.0),
                    ),
                    10.0,
                    false,
                    &secondary,
                );
                draw_right(
                    &format!("压力  {}", pressure_text(snapshot.pressure)),
                    width - 18.0,
                    77.0,
                    10.0,
                    false,
                    &secondary,
                );
            }
        });
    }
}

fn render_trend_stat(x: f64, y: f64, label: &str, value: &str) {
    unsafe {
        draw_text(label, x, y, 10.0, false, &gray(0.46));
        draw_text(value, x, y + 15.0, 12.0, true, &gray(0.16));
    }
}

fn render_trend(bounds: NSRect) {
    unsafe {
        render_background(bounds);
        super::STATS.with(|slot| {
            let state = slot.borrow();
            let width = bounds.size.width;
            let mode = LayoutMode::for_width(width);
            let chart = trend_chart_rect(bounds);
            let dark = gray(0.12);
            let secondary = gray(0.46);
            draw_text("内存趋势", 18.0, 9.0, 13.0, true, &dark);
            if let Some(g) = geometry(&state.history, chart.size.width, chart.size.height) {
                let use_gb = g.scale.max_bytes >= 1 << 30;
                draw_text(
                    if use_gb { "GB" } else { "MB" },
                    18.0,
                    28.0,
                    9.0,
                    false,
                    &secondary,
                );
                let range = (g.scale.max_bytes - g.scale.min_bytes) as f64;
                for tick in g.scale.ticks {
                    let fraction = tick.saturating_sub(g.scale.min_bytes) as f64 / range;
                    let y = chart.origin.y + chart.size.height - fraction * chart.size.height;
                    gray(0.90).setStroke();
                    let path = NSBezierPath::bezierPath();
                    path.moveToPoint(NSPoint::new(chart.origin.x, y));
                    path.lineToPoint(NSPoint::new(chart.origin.x + chart.size.width, y));
                    path.setLineWidth(0.6);
                    path.stroke();
                    draw_right(
                        &fmt_axis(tick, use_gb),
                        chart.origin.x - 7.0,
                        y - 5.0,
                        9.0,
                        false,
                        &secondary,
                    );
                }
                for segment in &g.segments {
                    if segment.points.len() == 1 {
                        let point = segment.points[0];
                        fill_circle(
                            ChartPoint {
                                x: chart.origin.x + point.x,
                                y: chart.origin.y + point.y,
                                sample: point.sample,
                            },
                            3.0,
                            &NSColor::systemBlueColor(),
                        );
                        continue;
                    }
                    let path = NSBezierPath::bezierPath();
                    let first = segment.points[0];
                    path.moveToPoint(NSPoint::new(
                        chart.origin.x + first.x,
                        chart.origin.y + first.y,
                    ));
                    for point in &segment.points[1..] {
                        path.lineToPoint(NSPoint::new(
                            chart.origin.x + point.x,
                            chart.origin.y + point.y,
                        ));
                    }
                    NSColor::systemBlueColor().setStroke();
                    path.setLineWidth(2.0);
                    path.stroke();
                }

                let axis_y = chart.origin.y + chart.size.height + 6.0;
                let full_window = state
                    .history
                    .summary()
                    .is_some_and(|s| s.baseline == Baseline::TenMinutes);
                let (left, middle, right) = if full_window {
                    (
                        "10 分钟前".to_string(),
                        "5 分钟前".to_string(),
                        "现在".to_string(),
                    )
                } else {
                    let span = g.end.duration_since(g.start).unwrap_or(Duration::ZERO);
                    let middle_time = g.start + Duration::from_secs_f64(span.as_secs_f64() / 2.0);
                    (
                        "记录开始".to_string(),
                        clock_text(middle_time),
                        clock_text(g.end),
                    )
                };
                draw_text(&left, chart.origin.x, axis_y, 9.0, false, &secondary);
                draw_centered(
                    &middle,
                    chart.origin.x + chart.size.width / 2.0,
                    axis_y,
                    9.0,
                    &secondary,
                );
                draw_right(
                    &right,
                    chart.origin.x + chart.size.width,
                    axis_y,
                    9.0,
                    false,
                    &secondary,
                );
            } else {
                draw_text_rect(
                    "积累样本后显示 10 分钟趋势",
                    NSRect::new(
                        NSPoint::new(chart.origin.x, chart.origin.y + 38.0),
                        NSSize::new(chart.size.width, 18.0),
                    ),
                    11.0,
                    false,
                    &secondary,
                );
            }

            if let Some(summary) = state.history.summary() {
                render_trend_stats(bounds, mode, summary);
            }
        });
    }
}

fn render_trend_stats(bounds: NSRect, mode: LayoutMode, summary: TrendSummary) {
    let width = bounds.size.width;
    let delta = fmt_delta(summary.delta_bytes);
    if mode.is_wide() {
        let x = width - 18.0 - 150.0;
        render_trend_stat(x, 40.0, "当前", &fmt_bytes(summary.current_bytes));
        render_trend_stat(x, 84.0, "峰值", &fmt_bytes(summary.peak_bytes));
        render_trend_stat(x, 128.0, delta_label(summary.baseline), &delta);
    } else {
        let column_width = (width - 36.0) / 3.0;
        let y = 161.0;
        render_trend_stat(18.0, y, "当前", &fmt_bytes(summary.current_bytes));
        render_trend_stat(
            18.0 + column_width,
            y,
            "峰值",
            &fmt_bytes(summary.peak_bytes),
        );
        render_trend_stat(
            18.0 + column_width * 2.0,
            y,
            delta_label(summary.baseline),
            &delta,
        );
    }
}

fn render_composition(bounds: NSRect) {
    unsafe {
        render_background(bounds);
        super::STATS.with(|slot| {
            let state = slot.borrow();
            let width = bounds.size.width;
            let mode = LayoutMode::for_width(width);
            let dark = gray(0.12);
            let secondary = gray(0.42);
            draw_text("内存构成", 18.0, 9.0, 13.0, true, &dark);
            let Some(snapshot) = state.snapshot.as_ref() else {
                draw_text("正在读取进程数据", 18.0, 40.0, 11.0, false, &secondary);
                return;
            };
            let parts = composition_parts(snapshot.kernel_total, snapshot.pages_total);
            let kernel = NSColor::systemBlueColor();
            let pages = web_color();
            let kernel_label = format!("内核  {:.0}%", parts[0] * 100.0);
            let pages_label = format!("网页  {:.0}%", parts[1] * 100.0);
            if mode.is_wide() {
                let bar_width = ((width - 36.0) / 2.0 - 12.0).max(40.0);
                let bar = NSRect::new(NSPoint::new(18.0, 42.0), NSSize::new(bar_width, 12.0));
                gray(0.93).setFill();
                NSBezierPath::fillRect(bar);
                kernel.setFill();
                NSBezierPath::fillRect(NSRect::new(
                    bar.origin,
                    NSSize::new(bar.size.width * parts[0], bar.size.height),
                ));
                pages.setFill();
                NSBezierPath::fillRect(NSRect::new(
                    NSPoint::new(bar.origin.x + bar.size.width * parts[0], bar.origin.y),
                    NSSize::new(bar.size.width * parts[1], bar.size.height),
                ));
                draw_text(
                    &format!("{}", fmt_bytes(snapshot.total_bytes())),
                    18.0,
                    61.0,
                    10.0,
                    false,
                    &secondary,
                );
                let legend_x = width / 2.0 + 12.0;
                draw_legend_item(
                    legend_x,
                    31.0,
                    width - legend_x - 18.0,
                    &kernel,
                    &kernel_label,
                    &fmt_bytes(snapshot.kernel_total),
                );
                draw_legend_item(
                    legend_x,
                    61.0,
                    width - legend_x - 18.0,
                    &pages,
                    &pages_label,
                    &fmt_bytes(snapshot.pages_total),
                );
            } else {
                let bar = NSRect::new(
                    NSPoint::new(18.0, 34.0),
                    NSSize::new((width - 36.0).max(1.0), 10.0),
                );
                gray(0.93).setFill();
                NSBezierPath::fillRect(bar);
                kernel.setFill();
                NSBezierPath::fillRect(NSRect::new(
                    bar.origin,
                    NSSize::new(bar.size.width * parts[0], bar.size.height),
                ));
                pages.setFill();
                NSBezierPath::fillRect(NSRect::new(
                    NSPoint::new(bar.origin.x + bar.size.width * parts[0], bar.origin.y),
                    NSSize::new(bar.size.width * parts[1], bar.size.height),
                ));
                let column_width = (width - 36.0) / 2.0;
                draw_legend_item(
                    18.0,
                    55.0,
                    column_width - 8.0,
                    &kernel,
                    &kernel_label,
                    &fmt_bytes(snapshot.kernel_total),
                );
                draw_legend_item(
                    18.0 + column_width,
                    55.0,
                    column_width,
                    &pages,
                    &pages_label,
                    &fmt_bytes(snapshot.pages_total),
                );
            }
        });
    }
}

fn draw_legend_item(x: f64, y: f64, width: f64, color: &NSColor, label: &str, value: &str) {
    unsafe {
        fill_dot(x + 4.0, y + 7.0, 4.0, color);
        draw_text_rect(
            label,
            NSRect::new(
                NSPoint::new(x + 13.0, y),
                NSSize::new((width - 13.0).max(1.0), 15.0),
            ),
            11.0,
            false,
            &gray(0.25),
        );
        draw_text_rect(
            value,
            NSRect::new(
                NSPoint::new(x + 13.0, y + 18.0),
                NSSize::new((width - 13.0).max(1.0), 14.0),
            ),
            10.0,
            false,
            &gray(0.48),
        );
    }
}

fn process_color(flavor: ProcessFlavor) -> Retained<NSColor> {
    unsafe {
        match flavor {
            ProcessFlavor::Browser => NSColor::systemBlueColor(),
            ProcessFlavor::Gpu => NSColor::systemIndigoColor(),
            ProcessFlavor::Network | ProcessFlavor::Model => NSColor::systemGrayColor(),
            ProcessFlavor::Web => web_color(),
        }
    }
}

fn render_processes(bounds: NSRect) {
    unsafe {
        render_background(bounds);
        super::STATS.with(|slot| {
            let state = slot.borrow();
            let width = bounds.size.width;
            let mode = LayoutMode::for_width(width);
            let dark = gray(0.12);
            let secondary = gray(0.44);
            draw_text("进程排行", 18.0, 8.0, 13.0, true, &dark);
            draw_right(
                if state.expanded {
                    "全部进程"
                } else {
                    "Top 3"
                },
                width - 18.0,
                10.0,
                10.0,
                false,
                &secondary,
            );
            let Some(snapshot) = state.snapshot.as_ref() else {
                draw_text("正在读取进程数据", 18.0, 36.0, 11.0, false, &secondary);
                return;
            };
            let rows = visible_processes(snapshot, state.filter);
            let total = rows.len();
            let max_bytes = rows.first().map(|row| row.bytes).unwrap_or(0);
            let shown: Vec<_> = if state.expanded {
                rows.iter().copied().collect()
            } else {
                rows.iter().copied().take(3).collect()
            };
            if shown.is_empty() {
                draw_text("暂无可显示进程", 18.0, 36.0, 11.0, false, &secondary);
                return;
            }
            let value_font = number_font();
            let values: Vec<String> = shown
                .iter()
                .map(|row| {
                    let base = fmt_bytes(row.bytes);
                    if row.source == super::model::MemorySource::Rss {
                        format!("{base} · RSS")
                    } else {
                        base
                    }
                })
                .collect();
            let measured = values
                .iter()
                .map(|value| text_size(value, &value_font).width)
                .fold(52.0_f64, f64::max);
            let columns = columns_with_mode(mode, width, measured);
            for (index, row) in shown.iter().enumerate() {
                let y = PROCESS_ROWS_TOP + index as f64 * PROCESS_ROW_H;
                let color = process_color(row.flavor);
                fill_dot(columns.label_x + 3.0, y + 9.0, 3.0, &color);
                let name = if row.related_tabs.len() > 1 {
                    format!(
                        "{} · {} 个标签共享",
                        row.display_name,
                        row.related_tabs.len()
                    )
                } else {
                    row.display_name.clone()
                };
                draw_text_rect(
                    &name,
                    NSRect::new(
                        NSPoint::new(columns.label_x + 12.0, y + 1.0),
                        NSSize::new((columns.label_width - 12.0).max(1.0), 16.0),
                    ),
                    11.0,
                    false,
                    &gray(0.22),
                );
                gray(0.93).setFill();
                NSBezierPath::fillRect(NSRect::new(
                    NSPoint::new(columns.bar_x, y + 18.0),
                    NSSize::new(columns.bar_width, 4.0),
                ));
                color.setFill();
                NSBezierPath::fillRect(NSRect::new(
                    NSPoint::new(columns.bar_x, y + 18.0),
                    NSSize::new(columns.bar_width * bar_fraction(row.bytes, max_bytes), 4.0),
                ));
                draw_number_right(
                    &values[index],
                    columns.value_x + columns.value_width,
                    y + 2.0,
                    &gray(0.14),
                );
            }
            if total > 3 {
                let label = if state.expanded {
                    "收起".to_string()
                } else {
                    format!("查看全部 {total} 个进程 →")
                };
                draw_text(
                    &label,
                    18.0,
                    PROCESS_ROWS_TOP + shown.len() as f64 * PROCESS_ROW_H + 3.0,
                    11.0,
                    false,
                    &NSColor::systemBlueColor(),
                );
            }
        });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SectionKind {
    Summary,
    Trend,
    Composition,
    Processes,
}

pub struct SectionIvars {
    kind: SectionKind,
}

define_class! {
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SectionIvars]
    pub struct SectionView;

    impl SectionView {
        #[unsafe(method(isFlipped))]
        unsafe fn is_flipped(&self) -> Bool {
            Bool::YES
        }

        #[unsafe(method(drawRect:))]
        unsafe fn draw_rect(&self, _dirty: NSRect) {
            match self.ivars().kind {
                SectionKind::Summary => render_summary(self.bounds()),
                SectionKind::Trend => render_trend(self.bounds()),
                SectionKind::Composition => render_composition(self.bounds()),
                SectionKind::Processes => render_processes(self.bounds()),
            }
        }
    }

    unsafe impl NSObjectProtocol for SectionView {}
}

impl SectionView {
    fn new(mtm: MainThreadMarker, kind: SectionKind) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(SectionIvars { kind });
        unsafe { msg_send![super(this), init] }
    }
}

pub struct StatsContent {
    pub root: Retained<NSView>,
    scroll: Retained<NSScrollView>,
    document: Retained<NSView>,
    summary: Retained<SectionView>,
    trend: Retained<SectionView>,
    composition: Retained<SectionView>,
    processes: Retained<SectionView>,
}

impl StatsContent {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let root = crate::shell::FlippedView::new(mtm);
        root.setFrame(NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(440.0, 520.0),
        ));
        root.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );

        let scroll = NSScrollView::initWithFrame(
            NSScrollView::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(440.0, 520.0)),
        );
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setAutomaticallyAdjustsContentInsets(false);
        scroll.setBorderType(NSBorderType::NoBorder);
        scroll.setDrawsBackground(true);
        scroll.setBackgroundColor(&NSColor::whiteColor());
        scroll.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        root.addSubview(&scroll);

        let document = crate::shell::FlippedView::new(mtm);
        scroll.setDocumentView(Some(&document));
        let summary = SectionView::new(mtm, SectionKind::Summary);
        let trend = SectionView::new(mtm, SectionKind::Trend);
        let composition = SectionView::new(mtm, SectionKind::Composition);
        let processes = SectionView::new(mtm, SectionKind::Processes);
        document.addSubview(&summary);
        document.addSubview(&trend);
        document.addSubview(&composition);
        document.addSubview(&processes);

        let content = Self {
            root,
            scroll,
            document,
            summary,
            trend,
            composition,
            processes,
        };
        content.relayout();
        content
    }

    pub fn relayout(&self) {
        let width = self.scroll.contentView().bounds().size.width;
        let (row_count, can_expand) = process_layout_counts();
        let frames = section_frames(width, row_count, can_expand);
        for (view, frame) in [
            &self.summary,
            &self.trend,
            &self.composition,
            &self.processes,
        ]
        .into_iter()
        .zip(frames)
        {
            view.setFrame(frame);
        }
        let last = frames[3];
        let total_h = last.origin.y + last.size.height;
        self.document.setFrame(NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(width, total_h.max(self.scroll.bounds().size.height)),
        ));
    }

    pub fn redraw(&self) {
        self.summary.setNeedsDisplay(true);
        self.trend.setNeedsDisplay(true);
        self.composition.setNeedsDisplay(true);
        self.processes.setNeedsDisplay(true);
    }
}

fn process_layout_counts() -> (usize, bool) {
    super::STATS.with(|slot| {
        let state = slot.borrow();
        let Some(snapshot) = state.snapshot.as_ref() else {
            return (0, false);
        };
        let total = visible_processes(snapshot, state.filter).len();
        let visible = if state.expanded { total } else { total.min(3) };
        (visible, total > 3)
    })
}

#[cfg(test)]
mod layout_tests {
    use super::*;

    #[test]
    fn process_columns_never_overlap_at_supported_widths() {
        for visible_width in [263.0, 280.0, 440.0, 519.0, 520.0, 640.0, 1200.0] {
            let c = columns(visible_width, 66.0);
            assert!(c.label_x >= 0.0);
            assert!(c.label_width > 20.0);
            assert!(c.bar_x >= c.label_x + c.label_width);
            assert!(c.bar_width >= 20.0);
            assert!(c.value_x >= c.bar_x + c.bar_width);
            assert!(c.value_x + c.value_width <= visible_width + 0.01);
        }
    }

    #[test]
    fn wide_layout_starts_at_520_points() {
        assert!(!LayoutMode::for_width(519.0).is_wide());
        assert!(LayoutMode::for_width(520.0).is_wide());
    }

    #[test]
    fn process_height_only_reserves_an_expander_when_needed() {
        assert_eq!(process_height(0, false), 50.0);
        assert_eq!(process_height(3, false), 134.0);
        assert_eq!(process_height(3, true), 158.0);
        assert_eq!(process_height(8, true), 298.0);
    }

    #[test]
    fn byte_and_delta_formatting_keep_signs_and_units() {
        assert_eq!(fmt_bytes(512 * 1024 * 1024), "512.0 MB");
        assert_eq!(fmt_bytes(3 << 30), "3.00 GB");
        assert_eq!(fmt_delta(512 * 1024 * 1024), "+512.0 MB");
        assert_eq!(fmt_delta(-(3 << 30)), "−3.00 GB");
        assert_eq!(fmt_delta(0), "0.0 MB");
        assert_eq!(fmt_axis(2 << 30, true), "2.0");
        assert_eq!(fmt_axis(512 * 1024 * 1024, false), "512");
    }

    #[test]
    fn source_and_pressure_labels_cover_fallbacks() {
        assert_eq!(
            source_text(super::super::model::MemorySourceSummary::Actual),
            "实际内存"
        );
        assert_eq!(
            source_text(super::super::model::MemorySourceSummary::Rss),
            "常驻内存（RSS）"
        );
        assert_eq!(
            source_text(super::super::model::MemorySourceSummary::Mixed),
            "内存（含 RSS 估算）"
        );
        assert_eq!(pressure_text(Some(1)), "正常");
        assert_eq!(pressure_text(Some(2)), "警告");
        assert_eq!(pressure_text(Some(4)), "严重");
        assert_eq!(pressure_text(Some(3)), "不可用");
        assert_eq!(pressure_text(None), "不可用");
    }

    #[test]
    fn section_frames_stack_in_reading_order_at_both_breakpoints() {
        let narrow = section_frames(440.0, 3, true);
        assert_eq!(narrow[0].origin.y, 0.0);
        assert_eq!(narrow[0].size.height, 94.0);
        assert_eq!(narrow[1].origin.y, 94.0);
        assert_eq!(narrow[1].size.height, 194.0);
        assert_eq!(narrow[2].origin.y, 288.0);
        assert_eq!(narrow[2].size.height, 108.0);
        assert_eq!(narrow[3].origin.y, 396.0);
        assert_eq!(narrow[3].size.height, 158.0);
        assert!(narrow.iter().all(|frame| frame.size.width == 440.0));
        let wide = section_frames(520.0, 3, true);
        assert_eq!(wide[1].size.height, 180.0);
        assert_eq!(wide[2].origin.y, 274.0);
        assert_eq!(wide[2].size.height, 92.0);
        assert_eq!(wide[3].origin.y, 366.0);
        for frames in [narrow, wide] {
            for pair in frames.windows(2) {
                assert!((pair[0].origin.y + pair[0].size.height - pair[1].origin.y).abs() < 0.01);
            }
        }
    }

    #[test]
    fn trend_rect_uses_section_width_at_the_breakpoint() {
        let narrow = trend_chart_rect(objc2_foundation::NSRect::new(
            objc2_foundation::NSPoint::new(0.0, 0.0),
            objc2_foundation::NSSize::new(440.0, 194.0),
        ));
        assert_eq!(narrow.origin.x, 47.0);
        assert_eq!(narrow.origin.y, 42.0);
        assert_eq!(narrow.size.width, 375.0);
        assert_eq!(narrow.size.height, 96.0);
        let wide = trend_chart_rect(objc2_foundation::NSRect::new(
            objc2_foundation::NSPoint::new(0.0, 0.0),
            objc2_foundation::NSSize::new(520.0, 180.0),
        ));
        assert_eq!(wide.size.width, 281.0);
        assert_eq!(wide.size.height, 110.0);
    }
}

#[cfg(test)]
mod preview {
    use super::super::model::{
        DashboardState, MemorySource, ProcessCategory, ProcessMetric, StatsSnapshot,
    };
    use super::*;
    use objc2::AnyThread;
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSGraphicsContext, NSImage};
    use objc2_foundation::NSAffineTransform;
    use std::time::Instant;

    const MIB: u64 = 1024 * 1024;
    const FIXTURE_EPOCH: u64 = 1_760_000_000;

    fn process(
        pid: i32,
        name: &str,
        flavor: ProcessFlavor,
        category: ProcessCategory,
        mb: u64,
        source: MemorySource,
        related_tabs: &[&str],
    ) -> ProcessMetric {
        ProcessMetric {
            pid,
            display_name: name.into(),
            category,
            flavor,
            bytes: mb * MIB,
            related_tabs: related_tabs.iter().map(|title| title.to_string()).collect(),
            source,
        }
    }

    fn fixture_snapshot(seconds: u64, growth_mb: u64, pressure: Option<i32>) -> StatsSnapshot {
        let shared_title = "这是一个用于验证窄抽屉长中文标题截断与共享标签数量的完整页面标题";
        let processes = vec![
            process(
                100,
                "X1Browser（本体）",
                ProcessFlavor::Browser,
                ProcessCategory::Kernel,
                509 + growth_mb,
                MemorySource::PhysFootprint,
                &[],
            ),
            process(
                101,
                "com.apple.WebKit.GPU",
                ProcessFlavor::Gpu,
                ProcessCategory::Kernel,
                156,
                MemorySource::PhysFootprint,
                &[],
            ),
            process(
                102,
                "com.apple.WebKit.Networking",
                ProcessFlavor::Network,
                ProcessCategory::Kernel,
                68,
                MemorySource::PhysFootprint,
                &[],
            ),
            process(
                103,
                "com.apple.WebKit.Model",
                ProcessFlavor::Model,
                ProcessCategory::Kernel,
                42,
                MemorySource::PhysFootprint,
                &[],
            ),
            process(
                200,
                shared_title,
                ProcessFlavor::Web,
                ProcessCategory::Web,
                768,
                MemorySource::PhysFootprint,
                &[shared_title, "同一 WebContent 的第二个标签", "第三个关联标签"],
            ),
            process(
                201,
                "com.example.an-extremely-long-english-process-name-for-truncation-and-rss-measurement",
                ProcessFlavor::Web,
                ProcessCategory::Web,
                610,
                MemorySource::Rss,
                &["Long English RSS page"],
            ),
            process(
                202,
                "登录 - Example Online Judge",
                ProcessFlavor::Web,
                ProcessCategory::Web,
                243,
                MemorySource::PhysFootprint,
                &["登录 - Example Online Judge"],
            ),
            process(
                203,
                "首页 - 洛谷",
                ProcessFlavor::Web,
                ProcessCategory::Web,
                192,
                MemorySource::PhysFootprint,
                &["首页 - 洛谷"],
            ),
        ];
        let kernel_total = processes
            .iter()
            .filter(|process| process.category == ProcessCategory::Kernel)
            .map(|process| process.bytes)
            .sum();
        let pages_total = processes
            .iter()
            .filter(|process| process.category == ProcessCategory::Web)
            .map(|process| process.bytes)
            .sum();
        StatsSnapshot {
            sampled_at: Instant::now(),
            wall_time: UNIX_EPOCH + Duration::from_secs(FIXTURE_EPOCH + seconds),
            kernel_total,
            pages_total,
            processes,
            pressure,
            memory_source: MemorySourceSummary::Mixed,
        }
    }

    fn full_state(pressure: Option<i32>) -> DashboardState {
        let mut state = DashboardState::default();
        for index in 0..=20u64 {
            state.accept(fixture_snapshot(index * 30, index * 4, pressure));
        }
        let geometry = geometry(&state.history, 100.0, 50.0).unwrap();
        assert_eq!(geometry.segments.len(), 1);
        assert_eq!(geometry.segments[0].points.len(), 21);
        assert_eq!(
            state.history.summary().unwrap().baseline,
            Baseline::TenMinutes
        );
        state
    }

    fn single_state() -> DashboardState {
        let mut state = DashboardState::default();
        state.accept(fixture_snapshot(600, 80, Some(1)));
        state
    }

    fn gap_state() -> DashboardState {
        let mut state = DashboardState::default();
        for (seconds, growth) in [(0, 0), (10, 20), (100, 50)] {
            state.accept(fixture_snapshot(seconds, growth, Some(1)));
        }
        assert!(state.history.len() == 3);
        state
    }

    fn stale_state() -> DashboardState {
        let mut state = full_state(Some(1));
        let history_len = state.history.len();
        let total = state.snapshot.as_ref().unwrap().total_bytes();
        state.reject_sample();
        assert!(state.stale);
        assert_eq!(state.history.len(), history_len);
        assert_eq!(state.snapshot.as_ref().unwrap().total_bytes(), total);
        state
    }

    fn assert_layout_idempotent(content: &StatsContent) {
        content.relayout();
        let before = [
            content.summary.frame(),
            content.trend.frame(),
            content.composition.frame(),
            content.processes.frame(),
        ];
        content.relayout();
        content.relayout();
        let after = [
            content.summary.frame(),
            content.trend.frame(),
            content.composition.frame(),
            content.processes.frame(),
        ];
        assert_eq!(before, after);
        for pair in before.windows(2) {
            assert!((pair[0].origin.y + pair[0].size.height - pair[1].origin.y).abs() < 0.01);
        }
        let visible_width = content.scroll.contentView().bounds().size.width;
        for frame in before {
            assert_eq!(frame.size.width, visible_width);
            let c = columns(visible_width, 96.0);
            assert!(c.value_x + c.value_width <= visible_width + 0.01);
        }
    }

    unsafe fn render_fixture(
        mtm: MainThreadMarker,
        requested_width: f64,
        state: DashboardState,
        path: &str,
        persistent_scroller: bool,
    ) {
        super::super::STATS.with(|slot| *slot.borrow_mut() = state);
        let content = StatsContent::new(mtm);
        content.root.setFrame(NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(requested_width, 520.0),
        ));
        content.scroll.setFrame(NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(requested_width, 520.0),
        ));
        content.scroll.setAutohidesScrollers(!persistent_scroller);
        if persistent_scroller {
            // 与 drawer::debug_set_scroller_style 相同，强制非 overlay 滚动条，
            // 让这个 fixture 真正覆盖 contentView 被常驻滚动条占窄的情况。
            let _: () = msg_send![&*content.scroll, setScrollerStyle: 0_isize];
            content.scroll.tile();
        }
        content.relayout();
        if persistent_scroller {
            content.scroll.tile();
            assert!(content.scroll.contentView().bounds().size.width < requested_width);
        }
        assert_layout_idempotent(&content);
        content.redraw();

        let bounds = content.document.bounds();
        #[allow(deprecated)]
        let image = NSImage::initWithSize(NSImage::alloc(), bounds.size);
        #[allow(deprecated)]
        image.lockFocusFlipped(true);
        NSColor::whiteColor().setFill();
        NSBezierPath::fillRect(bounds);
        for section in [
            &content.summary,
            &content.trend,
            &content.composition,
            &content.processes,
        ] {
            NSGraphicsContext::saveGraphicsState_class();
            let transform = NSAffineTransform::transform();
            transform.translateXBy_yBy(0.0, section.frame().origin.y);
            let _: () = msg_send![&*transform, concat];
            section.draw_rect(objc2::sel!(drawRect:), section.bounds());
            NSGraphicsContext::restoreGraphicsState_class();
        }
        #[allow(deprecated)]
        image.unlockFocus();

        let tiff = image.TIFFRepresentation().expect("TIFF");
        let representation = NSBitmapImageRep::imageRepWithData(&tiff).expect("位图");
        let corner = representation.colorAtX_y(0, 0).expect("左上角像素");
        assert!(corner.alphaComponent() > 0.99, "离屏预览不能是透明空图");
        let properties: Retained<NSDictionary<_, _>> = NSDictionary::new();
        let png = representation
            .representationUsingType_properties(NSBitmapImageFileType::PNG, &properties)
            .expect("PNG");
        assert!(png.writeToFile_atomically(&NSString::from_str(path), true));
        assert!(representation.pixelsWide() > 0);
        assert!(representation.pixelsHigh() > 0);
        eprintln!(
            "预览图: {path}  {}×{} px（请求宽度 {requested_width:.0}，可视宽度 {:.1}）",
            representation.pixelsWide(),
            representation.pixelsHigh(),
            content.scroll.contentView().bounds().size.width
        );
    }

    #[test]
    #[ignore]
    fn render_preview_png() {
        objc2::rc::autoreleasepool(|_| unsafe {
            // 该 ignored 测试单独筛选运行，只创建离屏 NSView/NSImage，不创建窗口。
            // libtest 使用工作线程；这里的 marker 仅用于这组无窗口、串行的离屏绘制。
            let mtm = MainThreadMarker::new().unwrap_or_else(|| MainThreadMarker::new_unchecked());
            for width in [280.0, 440.0, 519.0, 520.0, 640.0, 1200.0] {
                let path = format!("/tmp/lite-stats-{width:.0}.png");
                render_fixture(mtm, width, full_state(Some(1)), &path, width == 280.0);
            }
            for (suffix, state) in [
                ("empty", DashboardState::default()),
                ("single", single_state()),
                ("gap", gap_state()),
                ("stale", stale_state()),
                ("pressure-warning", full_state(Some(2))),
                ("pressure-critical", full_state(Some(4))),
                ("pressure-unavailable", full_state(None)),
            ] {
                let path = format!("/tmp/lite-stats-440-{suffix}.png");
                render_fixture(mtm, 440.0, state, &path, false);
            }
        });
    }
}
