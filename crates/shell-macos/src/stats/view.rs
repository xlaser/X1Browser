use super::chart::{
    bar_fraction, composition_parts, geometry, nearest, Baseline, ChartGeometry, ChartPoint,
    TrendRange, TrendSummary,
};
use super::model::{
    visible_processes, DashboardState, MemorySource, MemorySourceSummary, ProcessFilter,
    ProcessFlavor, ProcessMetric,
};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObjectProtocol};
use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBezierPath, NSBorderType, NSColor, NSEvent, NSFont,
    NSFontAttributeName, NSForegroundColorAttributeName, NSLineBreakMode, NSMutableParagraphStyle,
    NSParagraphStyleAttributeName, NSScrollView, NSStringDrawing, NSTrackingArea,
    NSTrackingAreaOptions, NSView,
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
    let value_width = measured_value_width.max(52.0);
    let label_width = if LayoutMode::for_width(width).is_wide() {
        160.0
    } else {
        (width * 0.27).clamp(88.0, 108.0)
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

const PAGE_INSET: f64 = 18.0;
const TITLE_BASELINE: f64 = 22.0;
const SECTION_CONTENT_TOP: f64 = 40.0;
const SECTION_BOTTOM_GAP: f64 = 14.0;
const BASELINE_BOTTOM_PAD: f64 = 4.0;
const SEPARATOR_HEIGHT: f64 = 1.0;
const COLUMN_GAP: f64 = 24.0;

const SUMMARY_AUX_BASELINE: f64 = TITLE_BASELINE + 14.0;
const SUMMARY_PRIMARY_BASELINE: f64 = SECTION_CONTENT_TOP + 24.0;
const SUMMARY_SECONDARY_BASELINE: f64 = SUMMARY_PRIMARY_BASELINE + 20.0;
const SUMMARY_NARROW_META_BASELINE: f64 = SUMMARY_SECONDARY_BASELINE + 18.0;

const TREND_CHART_X: f64 = 66.0;
const TREND_CHART_HEIGHT: f64 = 96.0;
const TREND_AXIS_BASELINE: f64 = SECTION_CONTENT_TOP + TREND_CHART_HEIGHT + 16.0;
const TREND_WIDE_STAT_WIDTH: f64 = 180.0;
const TREND_WIDE_STAT_FIRST_BASELINE: f64 = SECTION_CONTENT_TOP + 12.0;
const TREND_WIDE_STAT_ROW_GAP: f64 = 34.0;
const TREND_NARROW_LABEL_BASELINE: f64 = TREND_AXIS_BASELINE + 16.0;
const TREND_NARROW_VALUE_BASELINE: f64 = TREND_NARROW_LABEL_BASELINE + 18.0;

const COMPOSITION_WIDE_FIRST_BASELINE: f64 = SECTION_CONTENT_TOP + 12.0;
const COMPOSITION_WIDE_ROW_GAP: f64 = 28.0;
const COMPOSITION_NARROW_LABEL_BASELINE: f64 = SECTION_CONTENT_TOP + 28.0;
const COMPOSITION_NARROW_VALUE_BASELINE: f64 = COMPOSITION_NARROW_LABEL_BASELINE + 18.0;

const PROCESS_ROWS_TOP: f64 = SECTION_CONTENT_TOP;
const PROCESS_ROW_H: f64 = 28.0;
const PROCESS_EXPAND_H: f64 = 24.0;
const PROCESS_BAR_H: f64 = 4.0;
const PROCESS_FILTER_WIDTH: f64 = 150.0;
const PROCESS_FOOTER_BASELINE_GAP: f64 = 16.0;
const PROCESS_FOOTER_TEXT: &str = "口径：实际内存优先，RSS 兜底估算；共享 PID 只计一次";

#[derive(Clone, Copy, Debug, PartialEq)]
struct ContentGrid {
    left: f64,
    right: f64,
}

fn content_grid(width: f64) -> ContentGrid {
    ContentGrid {
        left: PAGE_INSET,
        right: width - PAGE_INSET,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct TitleGeometry {
    left: f64,
    right: f64,
    baseline: f64,
}

fn section_title_geometry(width: f64) -> TitleGeometry {
    let content = content_grid(width);
    TitleGeometry {
        left: content.left,
        right: content.right,
        baseline: TITLE_BASELINE,
    }
}

fn section_height_for_baseline(last_baseline: f64) -> f64 {
    last_baseline + BASELINE_BOTTOM_PAD + SECTION_BOTTOM_GAP + SEPARATOR_HEIGHT
}

fn summary_height(mode: LayoutMode) -> f64 {
    section_height_for_baseline(if mode.is_wide() {
        SUMMARY_SECONDARY_BASELINE
    } else {
        SUMMARY_NARROW_META_BASELINE
    })
}

fn trend_height(mode: LayoutMode) -> f64 {
    section_height_for_baseline(if mode.is_wide() {
        TREND_AXIS_BASELINE
    } else {
        TREND_NARROW_VALUE_BASELINE
    })
}

fn composition_height(mode: LayoutMode) -> f64 {
    section_height_for_baseline(if mode.is_wide() {
        COMPOSITION_WIDE_FIRST_BASELINE + COMPOSITION_WIDE_ROW_GAP
    } else {
        COMPOSITION_NARROW_VALUE_BASELINE
    })
}

fn process_footer_baseline(row_count: usize, can_expand: bool) -> f64 {
    PROCESS_ROWS_TOP
        + row_count.max(1) as f64 * PROCESS_ROW_H
        + if can_expand { PROCESS_EXPAND_H } else { 0.0 }
        + PROCESS_FOOTER_BASELINE_GAP
}

fn process_footer_layout(width: f64, row_count: usize, can_expand: bool) -> (f64, f64, f64) {
    let content = content_grid(width);
    (
        content.left,
        process_footer_baseline(row_count, can_expand),
        content.right - content.left,
    )
}

fn process_height(row_count: usize, can_expand: bool) -> f64 {
    section_height_for_baseline(process_footer_baseline(row_count, can_expand))
}

fn section_frames(width: f64, row_count: usize, can_expand: bool) -> [NSRect; 4] {
    let mode = LayoutMode::for_width(width);
    let summary_h = summary_height(mode);
    let trend_h = trend_height(mode);
    let composition_h = composition_height(mode);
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

#[derive(Clone, Copy, Debug)]
struct TrendStatsGeometry {
    left: f64,
    right: f64,
    baselines: [f64; 3],
}

fn trend_stats_geometry(width: f64) -> TrendStatsGeometry {
    let right = content_grid(width).right;
    TrendStatsGeometry {
        left: right - TREND_WIDE_STAT_WIDTH,
        right,
        baselines: [
            TREND_WIDE_STAT_FIRST_BASELINE,
            TREND_WIDE_STAT_FIRST_BASELINE + TREND_WIDE_STAT_ROW_GAP,
            TREND_WIDE_STAT_FIRST_BASELINE + TREND_WIDE_STAT_ROW_GAP * 2.0,
        ],
    }
}

#[derive(Clone, Copy, Debug)]
struct TrendLayout {
    chart: NSRect,
    axis_tick_right: f64,
    axis_baseline: f64,
}

fn trend_layout(width: f64) -> TrendLayout {
    let chart_right = if LayoutMode::for_width(width).is_wide() {
        trend_stats_geometry(width).left - COLUMN_GAP
    } else {
        content_grid(width).right
    };
    TrendLayout {
        chart: NSRect::new(
            NSPoint::new(TREND_CHART_X, SECTION_CONTENT_TOP),
            NSSize::new(chart_right - TREND_CHART_X, TREND_CHART_HEIGHT),
        ),
        axis_tick_right: TREND_CHART_X - 8.0,
        axis_baseline: TREND_AXIS_BASELINE,
    }
}

fn trend_chart_rect(bounds: NSRect) -> NSRect {
    trend_layout(bounds.size.width).chart
}

fn trend_hover_x(point: (f64, f64), bounds: NSRect) -> Option<f64> {
    let chart = trend_chart_rect(bounds);
    let (x, y) = point;
    (x >= chart.origin.x
        && x <= chart.origin.x + chart.size.width
        && y >= chart.origin.y
        && y <= chart.origin.y + chart.size.height)
        .then_some(x - chart.origin.x)
}

fn narrow_trend_stat_columns(width: f64) -> [(f64, f64); 3] {
    let content = content_grid(width);
    let column_width = (content.right - content.left) / 3.0;
    std::array::from_fn(|index| {
        let left = content.left + index as f64 * column_width;
        (left, left + column_width)
    })
}

fn narrow_trend_stat_value_width(left: f64, right: f64) -> f64 {
    (right - left - 8.0).max(0.0)
}

#[derive(Clone, Copy, Debug)]
struct LegendGeometry {
    left: f64,
    right: f64,
    label_baseline: f64,
    value_baseline: f64,
    center_y: f64,
}

#[derive(Clone, Copy, Debug)]
struct CompositionLayout {
    bar: NSRect,
    legend: [LegendGeometry; 2],
}

fn visual_center_for_baseline(font: &NSFont, baseline: f64) -> f64 {
    baseline - (font.ascender() + font.descender()) / 2.0
}

fn composition_layout(width: f64) -> CompositionLayout {
    let content = content_grid(width);
    let mode = LayoutMode::for_width(width);
    let label_font = NSFont::systemFontOfSize(11.0);
    if mode.is_wide() {
        let midpoint = content.left + (content.right - content.left) / 2.0;
        let legend_left = midpoint + COLUMN_GAP / 2.0;
        let legend = std::array::from_fn(|index| {
            let baseline =
                COMPOSITION_WIDE_FIRST_BASELINE + index as f64 * COMPOSITION_WIDE_ROW_GAP;
            LegendGeometry {
                left: legend_left,
                right: content.right,
                label_baseline: baseline,
                value_baseline: baseline,
                center_y: visual_center_for_baseline(&label_font, baseline),
            }
        });
        let legend_center = (legend[0].center_y + legend[1].center_y) / 2.0;
        CompositionLayout {
            bar: NSRect::new(
                NSPoint::new(content.left, legend_center - 5.0),
                NSSize::new(midpoint - COLUMN_GAP / 2.0 - content.left, 10.0),
            ),
            legend,
        }
    } else {
        let column_width = (content.right - content.left - 16.0) / 2.0;
        let legend = std::array::from_fn(|index| {
            let left = content.left + index as f64 * (column_width + 16.0);
            LegendGeometry {
                left,
                right: left + column_width,
                label_baseline: COMPOSITION_NARROW_LABEL_BASELINE,
                value_baseline: COMPOSITION_NARROW_VALUE_BASELINE,
                center_y: visual_center_for_baseline(
                    &label_font,
                    COMPOSITION_NARROW_LABEL_BASELINE,
                ),
            }
        });
        CompositionLayout {
            bar: NSRect::new(
                NSPoint::new(content.left, SECTION_CONTENT_TOP + 2.0),
                NSSize::new(content.right - content.left, 10.0),
            ),
            legend,
        }
    }
}

fn composition_labels(parts: [f64; 2]) -> [String; 2] {
    [
        format!("内核共享  {:.0}%", parts[0] * 100.0),
        format!("网页  {:.0}%", parts[1] * 100.0),
    ]
}

#[derive(Clone, Copy, Debug)]
struct ProcessRowGeometry {
    dot_center_y: f64,
    name_center_y: f64,
    bar_y: f64,
}

fn process_row_geometry(index: usize) -> ProcessRowGeometry {
    let top = PROCESS_ROWS_TOP + index as f64 * PROCESS_ROW_H;
    let center = top + PROCESS_ROW_H / 2.0;
    ProcessRowGeometry {
        dot_center_y: center,
        name_center_y: center,
        bar_y: center - PROCESS_BAR_H / 2.0,
    }
}

#[derive(Clone, Debug)]
struct SharedLabelLayout {
    title_width: f64,
    #[allow(dead_code)] // 回归断言需核对真实字体测量值是否完整预留共享后缀。
    suffix_width: f64,
    suffix_x: f64,
    suffix: String,
}

unsafe fn shared_label_layout(
    related_tabs: usize,
    available: f64,
    suffix_font: &NSFont,
) -> SharedLabelLayout {
    let suffix = if related_tabs > 1 {
        format!(" · {related_tabs} 个标签共享")
    } else {
        String::new()
    };
    let suffix_width = if suffix.is_empty() {
        0.0
    } else {
        text_size(&suffix, suffix_font).width
    };
    SharedLabelLayout {
        title_width: (available - suffix_width).max(0.0),
        suffix_width,
        suffix_x: available - suffix_width,
        suffix,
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

fn format_axis_ticks(ticks: [u64; 3], use_gb: bool) -> [String; 3] {
    let unit = if use_gb { 1u64 << 30 } else { 1u64 << 20 };
    let step = ticks
        .windows(2)
        .map(|pair| pair[1].saturating_sub(pair[0]))
        .filter(|step| *step > 0)
        .min()
        .unwrap_or(unit);
    let mut precision = if use_gb { 1 } else { 0 };
    while precision < 10 && u128::from(step) * 10u128.pow(precision) < u128::from(unit) {
        precision += 1;
    }
    let precision = precision as usize;
    ticks.map(|bytes| {
        let value = bytes as f64 / unit as f64;
        if use_gb {
            format!("{value:.precision$} GB")
        } else {
            format!("{value:.precision$} MB")
        }
    })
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
        Baseline::FullWindow => "近 1 分钟净变化",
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

fn trend_hover_readout(point: ChartPoint) -> String {
    format!(
        "{}  {}",
        clock_text(point.sample.wall_time),
        fmt_bytes(point.sample.total_bytes)
    )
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

fn baseline_top(font: &NSFont, baseline: f64) -> f64 {
    baseline - font.ascender()
}

fn baseline_for_visual_center(font: &NSFont, center: f64) -> f64 {
    center + (font.ascender() + font.descender()) / 2.0
}

unsafe fn draw_baseline_with_font(
    text: &str,
    x: f64,
    baseline: f64,
    font: &NSFont,
    color: &NSColor,
) {
    draw_text_with_font(
        text,
        NSPoint::new(x, baseline_top(font, baseline)),
        font,
        color,
    );
}

unsafe fn draw_baseline(text: &str, x: f64, baseline: f64, size: f64, bold: bool, color: &NSColor) {
    let font = if bold {
        NSFont::boldSystemFontOfSize(size)
    } else {
        NSFont::systemFontOfSize(size)
    };
    draw_baseline_with_font(text, x, baseline, &font, color);
}

unsafe fn draw_baseline_right_with_font(
    text: &str,
    right: f64,
    baseline: f64,
    font: &NSFont,
    color: &NSColor,
) {
    let width = text_size(text, font).width;
    draw_baseline_with_font(text, right - width, baseline, font, color);
}

unsafe fn draw_baseline_right(
    text: &str,
    right: f64,
    baseline: f64,
    size: f64,
    bold: bool,
    color: &NSColor,
) {
    let font = if bold {
        NSFont::boldSystemFontOfSize(size)
    } else {
        NSFont::systemFontOfSize(size)
    };
    draw_baseline_right_with_font(text, right, baseline, &font, color);
}

unsafe fn draw_number_right_baseline(text: &str, right: f64, baseline: f64, color: &NSColor) {
    let font = number_font();
    draw_baseline_right_with_font(text, right, baseline, &font, color);
}

unsafe fn draw_baseline_center_with_font(
    text: &str,
    center: f64,
    baseline: f64,
    font: &NSFont,
    color: &NSColor,
) {
    let width = text_size(text, font).width;
    draw_baseline_with_font(text, center - width / 2.0, baseline, font, color);
}

unsafe fn draw_baseline_center(text: &str, center: f64, baseline: f64, size: f64, color: &NSColor) {
    let font = NSFont::systemFontOfSize(size);
    draw_baseline_center_with_font(text, center, baseline, &font, color);
}

unsafe fn draw_text_rect_baseline_with_font(
    text: &str,
    x: f64,
    baseline: f64,
    width: f64,
    font: &NSFont,
    color: &NSColor,
) {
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
    let height = (font.ascender() - font.descender()).ceil() + 2.0;
    NSString::from_str(text).drawInRect_withAttributes(
        NSRect::new(
            NSPoint::new(x, baseline_top(font, baseline)),
            NSSize::new(width.max(0.0), height),
        ),
        Some(&attrs),
    );
}

unsafe fn draw_text_rect_baseline(
    text: &str,
    x: f64,
    baseline: f64,
    width: f64,
    size: f64,
    bold: bool,
    color: &NSColor,
) {
    let font = if bold {
        NSFont::boldSystemFontOfSize(size)
    } else {
        NSFont::systemFontOfSize(size)
    };
    draw_text_rect_baseline_with_font(text, x, baseline, width, &font, color);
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

fn emphasized_trend_endpoint(geometry: &ChartGeometry) -> Option<ChartPoint> {
    let last_segment = geometry.segments.last()?;
    if last_segment.points.len() < 2 {
        return None;
    }
    last_segment.points.last().copied()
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

fn summary_delta_text(summary: Option<TrendSummary>) -> String {
    summary
        .map(|summary| {
            let arrow = if summary.delta_bytes > 0 {
                "↑"
            } else if summary.delta_bytes < 0 {
                "↓"
            } else {
                "→"
            };
            format!(
                "{}  {} {}",
                delta_label(summary.baseline),
                arrow,
                fmt_delta(summary.delta_bytes)
            )
        })
        .unwrap_or_else(|| "净变化  —".to_string())
}

fn summary_update_text(state: &DashboardState) -> Option<String> {
    state
        .snapshot
        .as_ref()
        .map(|snapshot| format!("更新 {}", clock_text(snapshot.wall_time)))
}

fn summary_notice(state: &DashboardState) -> Option<&'static str> {
    match (state.stale, state.snapshot.is_some()) {
        (true, true) => Some("部分数据暂不可用 · 显示上一有效快照"),
        (true, false) => Some("进程数据暂不可用"),
        (false, false) => Some("正在读取进程数据"),
        (false, true) => None,
    }
}

fn render_summary(bounds: NSRect) {
    unsafe {
        render_background(bounds);
        super::STATS.with(|slot| {
            let state = slot.borrow();
            let width = bounds.size.width;
            let mode = LayoutMode::for_width(width);
            let content = content_grid(width);
            let title = section_title_geometry(width);
            let dark = gray(0.12);
            let secondary = gray(0.42);
            draw_baseline(
                "浏览器总占用",
                title.left,
                title.baseline,
                12.0,
                true,
                &dark,
            );
            let notice = summary_notice(&state);
            let Some(snapshot) = state.snapshot.as_ref() else {
                draw_baseline(
                    notice.unwrap_or("正在读取进程数据"),
                    content.left,
                    SUMMARY_PRIMARY_BASELINE,
                    14.0,
                    false,
                    &secondary,
                );
                return;
            };
            let updated = summary_update_text(&state).expect("有快照时必须存在更新时间");
            let updated_font = NSFont::systemFontOfSize(9.0);
            let updated_width = text_size(&updated, &updated_font).width;
            draw_baseline_right_with_font(
                &updated,
                content.right,
                SUMMARY_AUX_BASELINE,
                &updated_font,
                &secondary,
            );
            if let Some(notice) = notice {
                draw_text_rect_baseline(
                    notice,
                    content.left,
                    SUMMARY_AUX_BASELINE,
                    content.right - content.left - updated_width - 8.0,
                    9.0,
                    false,
                    &NSColor::systemOrangeColor(),
                );
            }
            let total = fmt_bytes(snapshot.total_bytes());
            let summary = state.history.summary(TrendRange::OneMinute);
            let delta = summary_delta_text(summary);
            let source = source_text(snapshot.memory_source);
            let pressure = format!("系统压力  {}", pressure_text(snapshot.pressure));
            if mode.is_wide() {
                draw_baseline(
                    &total,
                    content.left,
                    SUMMARY_PRIMARY_BASELINE,
                    27.0,
                    true,
                    &dark,
                );
                draw_baseline_right(
                    source,
                    content.right,
                    SUMMARY_PRIMARY_BASELINE,
                    11.0,
                    false,
                    &secondary,
                );
                draw_baseline(
                    &delta,
                    content.left,
                    SUMMARY_SECONDARY_BASELINE,
                    11.0,
                    false,
                    &secondary,
                );
                draw_baseline_right(
                    &pressure,
                    content.right,
                    SUMMARY_SECONDARY_BASELINE,
                    11.0,
                    false,
                    &secondary,
                );
            } else {
                draw_baseline(
                    &total,
                    content.left,
                    SUMMARY_PRIMARY_BASELINE,
                    26.0,
                    true,
                    &dark,
                );
                draw_baseline(
                    &delta,
                    content.left,
                    SUMMARY_SECONDARY_BASELINE,
                    11.0,
                    false,
                    &secondary,
                );
                draw_baseline(
                    source,
                    content.left,
                    SUMMARY_NARROW_META_BASELINE,
                    10.0,
                    false,
                    &secondary,
                );
                draw_baseline_right(
                    &pressure,
                    content.right,
                    SUMMARY_NARROW_META_BASELINE,
                    10.0,
                    false,
                    &secondary,
                );
            }
        });
    }
}

fn delta_short_label(baseline: Baseline) -> &'static str {
    match baseline {
        Baseline::RecordStart => "较记录开始",
        Baseline::FullWindow => "1 分钟净变化",
    }
}

fn render_trend(bounds: NSRect) {
    unsafe {
        render_background(bounds);
        super::STATS.with(|slot| {
            let state = slot.borrow();
            let width = bounds.size.width;
            let mode = LayoutMode::for_width(width);
            let layout = trend_layout(width);
            let chart = trend_chart_rect(bounds);
            let title = section_title_geometry(width);
            let dark = gray(0.12);
            let secondary = gray(0.46);
            let chart_geometry = geometry(&state.history, TrendRange::OneMinute, chart.size.width, chart.size.height);
            let full_window = state
                .history
                .summary(TrendRange::OneMinute)
                .is_some_and(|s| s.baseline == Baseline::FullWindow);
            let range_text = if let Some(g) = chart_geometry.as_ref() {
                if full_window {
                    "最近 1 分钟".to_string()
                } else {
                    let span = g.end.duration_since(g.start).unwrap_or(Duration::ZERO);
                    format!("已记录 {} 秒", span.as_secs())
                }
            } else {
                "暂无记录".to_string()
            };
            draw_baseline("内存趋势", title.left, title.baseline, 12.0, true, &dark);
            draw_baseline_right(
                &range_text,
                title.right,
                title.baseline,
                10.0,
                false,
                &secondary,
            );
            if let Some(g) = chart_geometry.as_ref() {
                let use_gb = g.scale.max_bytes >= 1 << 30;
                let tick_font = NSFont::systemFontOfSize(9.0);
                let tick_labels = format_axis_ticks(g.scale.ticks, use_gb);
                let range = (g.scale.max_bytes - g.scale.min_bytes) as f64;
                for (tick, label) in g.scale.ticks.into_iter().zip(tick_labels) {
                    let fraction = tick.saturating_sub(g.scale.min_bytes) as f64 / range;
                    let y = chart.origin.y + chart.size.height - fraction * chart.size.height;
                    gray(0.90).setStroke();
                    let path = NSBezierPath::bezierPath();
                    path.moveToPoint(NSPoint::new(chart.origin.x, y));
                    path.lineToPoint(NSPoint::new(chart.origin.x + chart.size.width, y));
                    path.setLineWidth(0.6);
                    path.stroke();
                    draw_baseline_right_with_font(
                        &label,
                        layout.axis_tick_right,
                        baseline_for_visual_center(&tick_font, y),
                        &tick_font,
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
                if let Some(point) = emphasized_trend_endpoint(g) {
                    fill_circle(
                        ChartPoint {
                            x: chart.origin.x + point.x,
                            y: chart.origin.y + point.y,
                            sample: point.sample,
                        },
                        4.0,
                        &NSColor::systemBlueColor(),
                    );
                }

                let (left, middle, right) = if full_window {
                    (
                        "1 分钟前".to_string(),
                        "30 秒前".to_string(),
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
                draw_baseline(
                    &left,
                    chart.origin.x,
                    layout.axis_baseline,
                    9.0,
                    false,
                    &secondary,
                );
                draw_baseline_center(
                    &middle,
                    chart.origin.x + chart.size.width / 2.0,
                    layout.axis_baseline,
                    9.0,
                    &secondary,
                );
                draw_baseline_right(
                    &right,
                    chart.origin.x + chart.size.width,
                    layout.axis_baseline,
                    9.0,
                    false,
                    &secondary,
                );
                if let Some(point) = state.hover_x.and_then(|x| nearest(g, x)) {
                    let x = chart.origin.x + point.x;
                    gray(0.35).setStroke();
                    let hover_line = NSBezierPath::bezierPath();
                    hover_line.moveToPoint(NSPoint::new(x, chart.origin.y));
                    hover_line.lineToPoint(NSPoint::new(x, chart.origin.y + chart.size.height));
                    hover_line.setLineWidth(1.0);
                    hover_line.stroke();

                    let readout = trend_hover_readout(point);
                    let font = NSFont::systemFontOfSize(10.0);
                    let readout_width = text_size(&readout, &font).width;
                    let right_limit =
                        (chart.origin.x + chart.size.width - readout_width).max(chart.origin.x);
                    let readout_x = (x - readout_width / 2.0).clamp(chart.origin.x, right_limit);
                    let baseline = chart.origin.y + 14.0;
                    let readout_top = baseline_top(&font, baseline) - 2.0;
                    NSColor::whiteColor().setFill();
                    NSBezierPath::fillRect(NSRect::new(
                        NSPoint::new(readout_x - 4.0, readout_top),
                        NSSize::new(
                            readout_width + 8.0,
                            font.ascender() - font.descender() + 4.0,
                        ),
                    ));
                    draw_baseline_with_font(&readout, readout_x, baseline, &font, &gray(0.16));
                }
            } else {
                draw_text_rect_baseline(
                    "积累样本后显示 10 分钟趋势",
                    chart.origin.x,
                    SECTION_CONTENT_TOP + 48.0,
                    chart.size.width,
                    11.0,
                    false,
                    &secondary,
                );
            }

            if let Some(summary) = state.history.summary(TrendRange::OneMinute) {
                render_trend_stats(bounds, mode, summary);
            }
        });
    }
}

fn render_trend_stats(bounds: NSRect, mode: LayoutMode, summary: TrendSummary) {
    unsafe {
        let width = bounds.size.width;
        let labels = [
            "当前",
            "峰值",
            if mode.is_wide() {
                delta_label(summary.baseline)
            } else {
                delta_short_label(summary.baseline)
            },
        ];
        let values = [
            fmt_bytes(summary.current_bytes),
            fmt_bytes(summary.peak_bytes),
            fmt_delta(summary.delta_bytes),
        ];
        if mode.is_wide() {
            let stats = trend_stats_geometry(width);
            for index in 0..3 {
                let baseline = stats.baselines[index];
                draw_baseline(
                    labels[index],
                    stats.left,
                    baseline,
                    10.0,
                    false,
                    &gray(0.46),
                );
                draw_number_right_baseline(&values[index], stats.right, baseline, &gray(0.16));
            }
        } else {
            let value_font = number_font();
            for (index, (left, right)) in narrow_trend_stat_columns(width).into_iter().enumerate() {
                let available = narrow_trend_stat_value_width(left, right);
                draw_text_rect_baseline(
                    labels[index],
                    left,
                    TREND_NARROW_LABEL_BASELINE,
                    available,
                    10.0,
                    false,
                    &gray(0.46),
                );
                draw_text_rect_baseline_with_font(
                    &values[index],
                    left,
                    TREND_NARROW_VALUE_BASELINE,
                    available,
                    &value_font,
                    &gray(0.16),
                );
            }
        }
    }
}

unsafe fn draw_composition_bar(rect: NSRect, parts: [f64; 2], kernel: &NSColor, pages: &NSColor) {
    gray(0.93).setFill();
    NSBezierPath::fillRect(rect);
    kernel.setFill();
    NSBezierPath::fillRect(NSRect::new(
        rect.origin,
        NSSize::new(rect.size.width * parts[0], rect.size.height),
    ));
    pages.setFill();
    NSBezierPath::fillRect(NSRect::new(
        NSPoint::new(rect.origin.x + rect.size.width * parts[0], rect.origin.y),
        NSSize::new(rect.size.width * parts[1], rect.size.height),
    ));
}

fn render_composition(bounds: NSRect) {
    unsafe {
        render_background(bounds);
        super::STATS.with(|slot| {
            let state = slot.borrow();
            let width = bounds.size.width;
            let mode = LayoutMode::for_width(width);
            let content = content_grid(width);
            let title = section_title_geometry(width);
            let dark = gray(0.12);
            let secondary = gray(0.42);
            draw_baseline("当前构成", title.left, title.baseline, 12.0, true, &dark);
            let Some(snapshot) = state.snapshot.as_ref() else {
                draw_baseline_right(
                    "合计  —",
                    title.right,
                    title.baseline,
                    10.0,
                    false,
                    &secondary,
                );
                draw_baseline(
                    "正在读取进程数据",
                    content.left,
                    SUMMARY_PRIMARY_BASELINE,
                    11.0,
                    false,
                    &secondary,
                );
                return;
            };
            draw_baseline_right(
                &format!("合计  {}", fmt_bytes(snapshot.total_bytes())),
                title.right,
                title.baseline,
                10.0,
                false,
                &secondary,
            );
            let parts = composition_parts(snapshot.kernel_total, snapshot.pages_total);
            let labels = composition_labels(parts);
            let values = [
                fmt_bytes(snapshot.kernel_total),
                fmt_bytes(snapshot.pages_total),
            ];
            let colors = [NSColor::systemBlueColor(), web_color()];
            let layout = composition_layout(width);
            draw_composition_bar(layout.bar, parts, &colors[0], &colors[1]);
            let label_font = NSFont::systemFontOfSize(11.0);
            let value_font = number_font();
            for index in 0..2 {
                let legend = layout.legend[index];
                fill_dot(legend.left + 4.0, legend.center_y, 4.0, &colors[index]);
                let value_width = text_size(&values[index], &value_font).width;
                let label_x = legend.left + 13.0;
                let reserved_value = if mode.is_wide() {
                    value_width + 8.0
                } else {
                    0.0
                };
                draw_text_rect_baseline_with_font(
                    &labels[index],
                    label_x,
                    legend.label_baseline,
                    legend.right - label_x - reserved_value,
                    &label_font,
                    &gray(0.25),
                );
                draw_number_right_baseline(
                    &values[index],
                    legend.right,
                    legend.value_baseline,
                    &gray(0.25),
                );
            }
        });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessHit {
    Filter(ProcessFilter),
    ToggleExpanded,
    Row(usize),
    None,
}

pub fn process_hit(
    point: (f64, f64),
    width: f64,
    row_count: usize,
    can_expand: bool,
) -> ProcessHit {
    let (x, y) = point;
    let filter_x = content_grid(width).right - PROCESS_FILTER_WIDTH;
    if (8.0..30.0).contains(&y) && x >= filter_x && x <= filter_x + PROCESS_FILTER_WIDTH {
        let index = ((x - filter_x) / 50.0).floor().clamp(0.0, 2.0) as usize;
        return ProcessHit::Filter(
            [
                ProcessFilter::All,
                ProcessFilter::Kernel,
                ProcessFilter::Web,
            ][index],
        );
    }
    let rows_bottom = PROCESS_ROWS_TOP + row_count as f64 * PROCESS_ROW_H;
    if can_expand && y >= rows_bottom && y <= rows_bottom + PROCESS_EXPAND_H {
        return ProcessHit::ToggleExpanded;
    }
    if y >= PROCESS_ROWS_TOP && y < rows_bottom {
        return ProcessHit::Row(((y - PROCESS_ROWS_TOP) / PROCESS_ROW_H).floor() as usize);
    }
    ProcessHit::None
}

fn process_memory_source_text(source: MemorySource) -> &'static str {
    match source {
        MemorySource::PhysFootprint => "phys_footprint",
        MemorySource::Rss => "RSS",
    }
}

fn process_tooltip(process: &ProcessMetric) -> String {
    let tabs = if process.related_tabs.is_empty() {
        "无".to_string()
    } else {
        process.related_tabs.join("、")
    };
    format!(
        "PID {}\n{}\n关联标签：{}\n内存来源：{}",
        process.pid,
        process.display_name,
        tabs,
        process_memory_source_text(process.source)
    )
}

fn process_tooltip_at(state: &DashboardState, point: (f64, f64), width: f64) -> Option<String> {
    let snapshot = state.snapshot.as_ref()?;
    let rows = visible_processes(snapshot, state.filter);
    let row_count = if state.expanded {
        rows.len()
    } else {
        rows.len().min(3)
    };
    let can_expand = rows.len() > 3;
    let ProcessHit::Row(index) = process_hit(point, width, row_count, can_expand) else {
        return None;
    };
    rows.into_iter()
        .take(row_count)
        .nth(index)
        .map(process_tooltip)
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

fn draw_process_filters(width: f64, current: ProcessFilter) {
    unsafe {
        let content = content_grid(width);
        let left = content.right - PROCESS_FILTER_WIDTH;
        let items = [
            ("全部", ProcessFilter::All),
            ("内核", ProcessFilter::Kernel),
            ("网页", ProcessFilter::Web),
        ];
        for (index, (label, filter)) in items.into_iter().enumerate() {
            let selected = current == filter;
            let font = if selected {
                NSFont::boldSystemFontOfSize(10.0)
            } else {
                NSFont::systemFontOfSize(10.0)
            };
            let color = if selected {
                NSColor::systemBlueColor()
            } else {
                gray(0.46)
            };
            draw_baseline_center_with_font(
                label,
                left + index as f64 * 50.0 + 25.0,
                TITLE_BASELINE,
                &font,
                &color,
            );
            if index < 2 {
                draw_baseline_center(
                    "/",
                    left + (index + 1) as f64 * 50.0,
                    TITLE_BASELINE,
                    9.0,
                    &gray(0.72),
                );
            }
        }
    }
}

fn render_process_footer(width: f64, row_count: usize, can_expand: bool) {
    unsafe {
        let (left, baseline, text_width) = process_footer_layout(width, row_count, can_expand);
        draw_text_rect_baseline(
            PROCESS_FOOTER_TEXT,
            left,
            baseline,
            text_width,
            9.0,
            false,
            &gray(0.52),
        );
    }
}

fn render_processes(bounds: NSRect) {
    unsafe {
        render_background(bounds);
        super::STATS.with(|slot| {
            let state = slot.borrow();
            let width = bounds.size.width;
            let mode = LayoutMode::for_width(width);
            let content = content_grid(width);
            let title = section_title_geometry(width);
            let dark = gray(0.12);
            let secondary = gray(0.44);
            draw_baseline(
                if state.expanded {
                    "进程明细"
                } else {
                    "高占用进程"
                },
                title.left,
                title.baseline,
                12.0,
                true,
                &dark,
            );
            draw_process_filters(width, state.filter);
            let name_font = NSFont::systemFontOfSize(11.0);
            let suffix_font = NSFont::systemFontOfSize(if mode.is_wide() { 9.0 } else { 8.0 });
            let Some(snapshot) = state.snapshot.as_ref() else {
                let row = process_row_geometry(0);
                draw_baseline_with_font(
                    "正在读取进程数据",
                    content.left,
                    baseline_for_visual_center(&name_font, row.name_center_y),
                    &name_font,
                    &secondary,
                );
                render_process_footer(width, 0, false);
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
                let row = process_row_geometry(0);
                draw_baseline_with_font(
                    "暂无可显示进程",
                    content.left,
                    baseline_for_visual_center(&name_font, row.name_center_y),
                    &name_font,
                    &secondary,
                );
                render_process_footer(width, 0, false);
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
            let columns = columns(width, measured);
            for (index, process) in shown.iter().enumerate() {
                let row = process_row_geometry(index);
                let color = process_color(process.flavor);
                let baseline = baseline_for_visual_center(&name_font, row.name_center_y);
                fill_dot(columns.label_x + 3.0, row.dot_center_y, 3.0, &color);
                let name_x = columns.label_x + 10.0;
                let name_width = columns.label_width - 10.0;
                let label =
                    shared_label_layout(process.related_tabs.len(), name_width, &suffix_font);
                draw_text_rect_baseline_with_font(
                    &process.display_name,
                    name_x,
                    baseline,
                    label.title_width,
                    &name_font,
                    &gray(0.22),
                );
                if !label.suffix.is_empty() {
                    draw_baseline_with_font(
                        &label.suffix,
                        name_x + label.suffix_x,
                        baseline,
                        &suffix_font,
                        &gray(0.48),
                    );
                }
                gray(0.93).setFill();
                NSBezierPath::fillRect(NSRect::new(
                    NSPoint::new(columns.bar_x, row.bar_y),
                    NSSize::new(columns.bar_width, PROCESS_BAR_H),
                ));
                color.setFill();
                NSBezierPath::fillRect(NSRect::new(
                    NSPoint::new(columns.bar_x, row.bar_y),
                    NSSize::new(
                        columns.bar_width * bar_fraction(process.bytes, max_bytes),
                        PROCESS_BAR_H,
                    ),
                ));
                draw_baseline_right_with_font(
                    &values[index],
                    columns.value_x + columns.value_width,
                    baseline,
                    &value_font,
                    &gray(0.14),
                );
            }
            if total > 3 {
                let label = if state.expanded {
                    "收起".to_string()
                } else {
                    format!("查看全部 {total} 个进程 →")
                };
                let center =
                    PROCESS_ROWS_TOP + shown.len() as f64 * PROCESS_ROW_H + PROCESS_EXPAND_H / 2.0;
                draw_baseline_with_font(
                    &label,
                    content.left,
                    baseline_for_visual_center(&name_font, center),
                    &name_font,
                    &NSColor::systemBlueColor(),
                );
            }
            render_process_footer(width, shown.len(), total > 3);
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

fn tracking_area_mtm(kind: SectionKind) -> Option<MainThreadMarker> {
    let mtm = MainThreadMarker::new()?;
    matches!(kind, SectionKind::Trend | SectionKind::Processes).then_some(mtm)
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

        #[unsafe(method(updateTrackingAreas))]
        unsafe fn update_tracking_areas(&self) {
            let _: () = msg_send![super(self), updateTrackingAreas];
            for area in self.trackingAreas().iter() {
                self.removeTrackingArea(&area);
            }
            let Some(mtm) = tracking_area_mtm(self.ivars().kind) else {
                return;
            };
            let owner: &AnyObject = &*(self as *const Self as *const AnyObject);
            let options = NSTrackingAreaOptions::MouseEnteredAndExited
                | NSTrackingAreaOptions::MouseMoved
                | NSTrackingAreaOptions::ActiveAlways
                | NSTrackingAreaOptions::InVisibleRect;
            let area = NSTrackingArea::initWithRect_options_owner_userInfo(
                mtm.alloc(),
                self.bounds(),
                options,
                Some(owner),
                None,
            );
            self.addTrackingArea(&area);
        }

        #[unsafe(method(mouseMoved:))]
        unsafe fn mouse_moved(&self, event: &NSEvent) {
            let point = self.convertPoint_fromView(event.locationInWindow(), None);
            match self.ivars().kind {
                SectionKind::Trend => {
                    let hover = trend_hover_x((point.x, point.y), self.bounds());
                    super::set_trend_hover(hover);
                }
                SectionKind::Processes => {
                    let tooltip = super::STATS.with(|slot| {
                        process_tooltip_at(
                            &slot.borrow(),
                            (point.x, point.y),
                            self.bounds().size.width,
                        )
                    });
                    if let Some(tooltip) = tooltip {
                        let tooltip = NSString::from_str(&tooltip);
                        self.setToolTip(Some(&tooltip));
                    } else {
                        self.setToolTip(None);
                    }
                }
                SectionKind::Summary | SectionKind::Composition => {}
            }
        }

        #[unsafe(method(mouseExited:))]
        unsafe fn mouse_exited(&self, _event: &NSEvent) {
            match self.ivars().kind {
                SectionKind::Trend => super::set_trend_hover(None),
                SectionKind::Processes => self.setToolTip(None),
                SectionKind::Summary | SectionKind::Composition => {}
            }
        }

        #[unsafe(method(mouseDown:))]
        unsafe fn mouse_down(&self, event: &NSEvent) {
            if self.ivars().kind != SectionKind::Processes {
                return;
            }
            let point = self.convertPoint_fromView(event.locationInWindow(), None);
            let (row_count, can_expand) = process_layout_counts();
            self.setToolTip(None);
            match process_hit(
                (point.x, point.y),
                self.bounds().size.width,
                row_count,
                can_expand,
            ) {
                ProcessHit::Filter(filter) => super::set_filter(filter),
                ProcessHit::ToggleExpanded => super::toggle_process_expansion(),
                ProcessHit::Row(_) | ProcessHit::None => {}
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

    pub fn redraw_trend(&self) {
        self.trend.setNeedsDisplay(true);
    }

    pub fn redraw_processes(&self) {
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
    fn tracking_area_installation_skips_non_main_threads() {
        std::thread::spawn(|| {
            assert!(
                MainThreadMarker::new().is_none(),
                "回归测试必须运行在真实的非主线程"
            );
            assert!(tracking_area_mtm(SectionKind::Trend).is_none());
            assert!(tracking_area_mtm(SectionKind::Processes).is_none());
        })
        .join()
        .unwrap();
    }

    #[test]
    fn process_hit_matches_filter_rows_and_expander() {
        let width = 440.0;
        let filter_x = width - PAGE_INSET - PROCESS_FILTER_WIDTH;
        assert_eq!(
            process_hit((filter_x + 25.0, 20.0), width, 3, true),
            ProcessHit::Filter(ProcessFilter::All)
        );
        assert_eq!(
            process_hit((filter_x + 75.0, 20.0), width, 3, true),
            ProcessHit::Filter(ProcessFilter::Kernel)
        );
        assert_eq!(
            process_hit((filter_x + 125.0, 20.0), width, 3, true),
            ProcessHit::Filter(ProcessFilter::Web)
        );
        assert_eq!(
            process_hit((30.0, PROCESS_ROWS_TOP + 14.0), width, 3, true),
            ProcessHit::Row(0)
        );
        assert_eq!(
            process_hit(
                (30.0, PROCESS_ROWS_TOP + 2.0 * PROCESS_ROW_H + 14.0),
                width,
                3,
                true
            ),
            ProcessHit::Row(2)
        );
        let expand_y = PROCESS_ROWS_TOP + 3.0 * PROCESS_ROW_H + 12.0;
        assert_eq!(
            process_hit((30.0, expand_y), width, 3, true),
            ProcessHit::ToggleExpanded
        );
        assert_eq!(process_hit((5.0, 5.0), width, 3, true), ProcessHit::None);
        assert_eq!(
            process_hit((30.0, expand_y), width, 0, false),
            ProcessHit::None
        );
    }

    #[test]
    fn trend_hover_hit_uses_the_shared_chart_rect() {
        let bounds = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(440.0, 205.0));
        let chart = trend_chart_rect(bounds);
        assert_eq!(
            trend_hover_x((chart.origin.x, chart.origin.y), bounds),
            Some(0.0)
        );
        assert_eq!(
            trend_hover_x(
                (
                    chart.origin.x + chart.size.width / 2.0,
                    chart.origin.y + chart.size.height,
                ),
                bounds,
            ),
            Some(chart.size.width / 2.0)
        );
        assert_eq!(
            trend_hover_x((chart.origin.x - 0.1, chart.origin.y), bounds),
            None
        );
        assert_eq!(
            trend_hover_x(
                (chart.origin.x, chart.origin.y + chart.size.height + 0.1),
                bounds,
            ),
            None
        );
    }

    #[test]
    fn trend_hover_readout_uses_sample_wall_time_and_total() {
        let wall_time = UNIX_EPOCH + Duration::from_secs(FIXTURE_EPOCH_FOR_TEST);
        let point = ChartPoint {
            x: 12.0,
            y: 34.0,
            sample: super::super::chart::TrendSample {
                wall_time,
                total_bytes: 512 * 1024 * 1024,
            },
        };
        assert_eq!(
            trend_hover_readout(point),
            format!("{}  512.0 MB", clock_text(wall_time))
        );
    }

    #[test]
    fn trend_endpoint_emphasis_uses_latest_raw_sample_and_skips_single() {
        use super::super::chart::{TrendHistory, TrendSample};

        fn history(points: &[(u64, u64)]) -> TrendHistory {
            let mut history = TrendHistory::default();
            for (seconds, mb) in points {
                history.push(TrendSample {
                    wall_time: UNIX_EPOCH + Duration::from_secs(*seconds),
                    total_bytes: mb * 1024 * 1024,
                });
            }
            history
        }

        let single = geometry(&history(&[(10, 100)]), TrendRange::OneMinute, 100.0, 50.0).unwrap();
        assert!(emphasized_trend_endpoint(&single).is_none());

        let multi = geometry(&history(&[(0, 100), (10, 110), (20, 125)]), TrendRange::OneMinute, 100.0, 50.0).unwrap();
        let endpoint = emphasized_trend_endpoint(&multi).expect("多点曲线必须强调末点");
        assert_eq!(
            endpoint.sample.wall_time,
            UNIX_EPOCH + Duration::from_secs(20)
        );
        assert_eq!(endpoint.sample.total_bytes, 125 * 1024 * 1024);
        assert_eq!(endpoint.x, 100.0);
    }

    const FIXTURE_EPOCH_FOR_TEST: u64 = 1_760_000_000;

    #[test]
    fn process_tooltip_contains_identity_all_tabs_and_memory_source() {
        use super::super::model::{MemorySource, ProcessCategory, ProcessMetric};
        let process = ProcessMetric {
            pid: 200,
            display_name: "未被截断的完整页面标题".into(),
            category: ProcessCategory::Web,
            flavor: ProcessFlavor::Web,
            bytes: 512 * 1024 * 1024,
            related_tabs: vec!["标签 A".into(), "标签 B".into(), "标签 C".into()],
            source: MemorySource::Rss,
        };
        assert_eq!(
            process_tooltip(&process),
            "PID 200\n未被截断的完整页面标题\n关联标签：标签 A、标签 B、标签 C\n内存来源：RSS"
        );
    }

    #[test]
    fn process_hover_lookup_uses_the_filtered_visible_row() {
        use super::super::model::{
            DashboardState, MemorySource, MemorySourceSummary, ProcessCategory, ProcessMetric,
            StatsSnapshot,
        };
        let kernel = ProcessMetric {
            pid: 100,
            display_name: "X1Browser（本体）".into(),
            category: ProcessCategory::Kernel,
            flavor: ProcessFlavor::Browser,
            bytes: 900 * 1024 * 1024,
            related_tabs: Vec::new(),
            source: MemorySource::PhysFootprint,
        };
        let web = ProcessMetric {
            pid: 200,
            display_name: "网页进程".into(),
            category: ProcessCategory::Web,
            flavor: ProcessFlavor::Web,
            bytes: 100 * 1024 * 1024,
            related_tabs: vec!["网页进程".into()],
            source: MemorySource::PhysFootprint,
        };
        let mut state = DashboardState::default();
        state.snapshot = Some(StatsSnapshot {
            sampled_at: std::time::Instant::now(),
            wall_time: SystemTime::now(),
            kernel_total: kernel.bytes,
            pages_total: web.bytes,
            processes: vec![kernel, web],
            pressure: Some(1),
            memory_source: MemorySourceSummary::Actual,
        });
        state.set_filter(ProcessFilter::Web);
        let tooltip = process_tooltip_at(
            &state,
            (30.0, PROCESS_ROWS_TOP + PROCESS_ROW_H / 2.0),
            440.0,
        )
        .expect("网页筛选后的第一行应有提示");
        assert!(tooltip.starts_with("PID 200\n网页进程\n"));
        assert!(tooltip.ends_with("内存来源：phys_footprint"));
        assert_eq!(process_tooltip_at(&state, (5.0, 5.0), 440.0), None);
    }

    #[test]
    fn process_columns_never_overlap_at_supported_widths() {
        for visible_width in [263.0, 280.0, 440.0, 519.0, 520.0, 526.0, 640.0, 1200.0] {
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
    fn narrow_trend_stats_use_monospaced_digits_and_clip_large_values_to_cells() {
        unsafe {
            let font = number_font();
            assert_eq!(
                text_size("0000", &font).width,
                text_size("9999", &font).width
            );
            for width in [263.0, 280.0, 440.0, 519.0] {
                for (left, right) in narrow_trend_stat_columns(width) {
                    let available = narrow_trend_stat_value_width(left, right);
                    assert!(available > 0.0);
                    assert!(left + available <= right);
                    for value in ["123456.78 GB", "+123456.78 GB"] {
                        let measured = text_size(value, &font).width;
                        if width == 263.0 {
                            assert!(measured > available, "fixture 必须覆盖真实截断");
                        }
                        let drawn_width = measured.min(available);
                        assert!(left + drawn_width <= right);
                    }
                }
            }
        }
    }

    #[test]
    fn wide_layout_starts_at_520_points() {
        assert!(!LayoutMode::for_width(519.0).is_wide());
        assert!(LayoutMode::for_width(520.0).is_wide());
        assert!(LayoutMode::for_width(526.0).is_wide());
    }

    #[test]
    fn process_footer_reserves_one_truncated_line_below_rows_and_expander() {
        assert_eq!(process_height(0, false), 103.0);
        assert_eq!(process_height(3, false), 159.0);
        assert_eq!(process_height(3, true), 183.0);
        assert_eq!(process_height(8, true), 323.0);
        let font = NSFont::systemFontOfSize(9.0);
        for (row_count, can_expand) in [(0, false), (3, true), (8, true)] {
            let (left, baseline, text_width) = process_footer_layout(263.0, row_count, can_expand);
            assert_eq!(left, 18.0);
            assert_eq!(text_width, 227.0);
            assert!(left + text_width <= 263.0 - PAGE_INSET);
            let expander = if can_expand { PROCESS_EXPAND_H } else { 0.0 };
            let rows_bottom = PROCESS_ROWS_TOP + row_count.max(1) as f64 * PROCESS_ROW_H + expander;
            assert!(baseline_top(&font, baseline) >= rows_bottom);
            let content_bottom =
                process_height(row_count, can_expand) - SECTION_BOTTOM_GAP - SEPARATOR_HEIGHT;
            assert!(baseline - font.descender() <= content_bottom);
        }
    }

    #[test]
    fn zero_row_states_reserve_state_text_without_fake_process_rows() {
        use super::super::model::{
            DashboardState, MemorySource, MemorySourceSummary, ProcessCategory, ProcessMetric,
            StatsSnapshot,
        };

        fn assert_state_text_fits(state: DashboardState) {
            let (row_count, can_expand) = super::super::STATS.with(|slot| {
                *slot.borrow_mut() = state;
                process_layout_counts()
            });
            assert_eq!(row_count, 0, "状态文案不能制造虚假进程行");
            assert!(!can_expand);
            let height = process_height(row_count, can_expand);
            assert_eq!(
                height,
                process_height(1, false),
                "零行状态也应预留一条状态行"
            );
            let font = NSFont::systemFontOfSize(11.0);
            let row = process_row_geometry(0);
            let baseline = baseline_for_visual_center(&font, row.name_center_y);
            let text_top = baseline_top(&font, baseline);
            let text_bottom = baseline - font.descender();
            let content_bottom = height - SECTION_BOTTOM_GAP - SEPARATOR_HEIGHT;
            assert!(text_top >= PROCESS_ROWS_TOP);
            assert!(
                text_bottom <= content_bottom,
                "状态文本底部 {text_bottom} 超过内容底缘 {content_bottom}"
            );
        }

        assert_state_text_fits(DashboardState::default());
        let mut filtered_empty = DashboardState::default();
        filtered_empty.filter = ProcessFilter::Web;
        filtered_empty.snapshot = Some(StatsSnapshot {
            sampled_at: std::time::Instant::now(),
            wall_time: SystemTime::now(),
            kernel_total: 42,
            pages_total: 0,
            processes: vec![ProcessMetric {
                pid: 1,
                display_name: "X1Browser（本体）".into(),
                category: ProcessCategory::Kernel,
                flavor: ProcessFlavor::Browser,
                bytes: 42,
                related_tabs: Vec::new(),
                source: MemorySource::PhysFootprint,
            }],
            pressure: Some(1),
            memory_source: MemorySourceSummary::Actual,
        });
        assert!(visible_processes(
            filtered_empty.snapshot.as_ref().unwrap(),
            ProcessFilter::Web
        )
        .is_empty());
        assert_state_text_fits(filtered_empty);
    }

    #[test]
    fn first_failure_without_snapshot_does_not_claim_previous_valid_snapshot() {
        let mut state = DashboardState::default();
        state.reject_sample();
        assert!(state.snapshot.is_none());
        let notice = summary_notice(&state).expect("首次失败必须说明数据暂不可用");
        assert_eq!(notice, "进程数据暂不可用");
        assert!(!notice.contains("上一有效快照"));
    }

    #[test]
    fn summary_shows_delta_direction_and_previous_snapshot_update_time() {
        let wall_time = UNIX_EPOCH + Duration::from_secs(FIXTURE_EPOCH_FOR_TEST);
        let snapshot = super::super::model::StatsSnapshot {
            sampled_at: std::time::Instant::now(),
            wall_time,
            kernel_total: 0,
            pages_total: 0,
            processes: Vec::new(),
            pressure: Some(1),
            memory_source: MemorySourceSummary::Actual,
        };
        let mut state = DashboardState::default();
        state.accept(snapshot);
        let expected_time = format!("更新 {}", clock_text(wall_time));
        assert_eq!(summary_update_text(&state), Some(expected_time.clone()));
        state.reject_sample();
        assert!(state.stale);
        assert_eq!(
            summary_update_text(&state),
            Some(expected_time),
            "stale 时必须继续显示上一有效快照时间"
        );

        for (delta, expected) in [
            (1024 * 1024, "较记录开始  ↑ +1.0 MB"),
            (-(1024 * 1024), "较记录开始  ↓ −1.0 MB"),
            (0, "较记录开始  → 0.0 MB"),
        ] {
            assert_eq!(
                summary_delta_text(Some(TrendSummary {
                    current_bytes: 0,
                    peak_bytes: 0,
                    delta_bytes: delta,
                    baseline: Baseline::RecordStart,
                })),
                expected
            );
        }
    }

    #[test]
    fn small_gb_tick_steps_format_distinct_ordered_labels() {
        let gib = 1u64 << 30;
        let step = 50 * (1u64 << 20);
        let base = 5 * gib / 2;
        let labels = format_axis_ticks([base, base + step, base + step * 2], true);
        assert_eq!(labels, ["2.50 GB", "2.55 GB", "2.60 GB"]);
    }

    #[test]
    fn byte_and_delta_formatting_keep_signs_and_units() {
        assert_eq!(fmt_bytes(512 * 1024 * 1024), "512.0 MB");
        assert_eq!(fmt_bytes(3 << 30), "3.00 GB");
        assert_eq!(fmt_delta(512 * 1024 * 1024), "+512.0 MB");
        assert_eq!(fmt_delta(-(3 << 30)), "−3.00 GB");
        assert_eq!(fmt_delta(0), "0.0 MB");
        assert_eq!(
            format_axis_ticks([2 << 30, 3 << 30, 4 << 30], true)[0],
            "2.0 GB"
        );
        assert_eq!(
            format_axis_ticks(
                [512 * 1024 * 1024, 612 * 1024 * 1024, 712 * 1024 * 1024],
                false
            )[0],
            "512 MB"
        );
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
    fn shared_suffix_is_fully_reserved_even_at_263_points() {
        unsafe {
            let name_font = NSFont::systemFontOfSize(11.0);
            for (width, suffix_size) in [(263.0, 8.0), (526.0, 9.0), (1200.0, 9.0)] {
                let suffix_font = NSFont::systemFontOfSize(suffix_size);
                let available = columns(width, 96.0).label_width - 10.0;
                let layout = shared_label_layout(3, available, &suffix_font);
                assert_eq!(layout.suffix, " · 3 个标签共享");
                assert!(layout.suffix_width > 0.0);
                assert!(
                    layout.title_width >= text_size("中…", &name_font).width,
                    "width={width} available={available} minimum_title={} layout={layout:?}",
                    text_size("中…", &name_font).width
                );
                assert!(layout.title_width + layout.suffix_width <= available + 0.01);
                assert!((layout.suffix_x + layout.suffix_width - available).abs() < 0.01);
            }
        }
    }

    #[test]
    fn all_sections_share_content_edges_and_title_baseline() {
        for width in [263.0, 280.0, 440.0, 519.0, 520.0, 526.0, 640.0, 1200.0] {
            let content = content_grid(width);
            let title = section_title_geometry(width);
            assert_eq!(content.left, 18.0);
            assert_eq!(content.right, width - 18.0);
            assert_eq!(title.left, content.left);
            assert_eq!(title.right, content.right);
            assert_eq!(title.baseline, 22.0);
        }
    }

    #[test]
    fn baseline_helpers_use_ascender_and_visual_font_center() {
        let font = NSFont::systemFontOfSize(12.0);
        let baseline = 22.0;
        assert!((baseline_top(&font, baseline) + font.ascender() - baseline).abs() < 0.001);
        let center = 54.0;
        let centered = baseline_for_visual_center(&font, center);
        let top = centered - font.ascender();
        let bottom = centered - font.descender();
        assert!(((top + bottom) / 2.0 - center).abs() < 0.001);
    }

    #[test]
    fn wide_trend_stats_share_chart_top_align_right_and_space_evenly() {
        for width in [520.0, 526.0, 640.0, 1200.0] {
            let trend = trend_layout(width);
            let stats = trend_stats_geometry(width);
            assert_eq!(stats.right, content_grid(width).right);
            assert_eq!(stats.right - stats.left, TREND_WIDE_STAT_WIDTH);
            let first_baseline_offset = TREND_WIDE_STAT_FIRST_BASELINE - SECTION_CONTENT_TOP;
            assert_eq!(
                stats.baselines[0],
                trend.chart.origin.y + first_baseline_offset
            );
            let first_gap = stats.baselines[1] - stats.baselines[0];
            let second_gap = stats.baselines[2] - stats.baselines[1];
            assert!(first_gap > 0.0);
            assert!((first_gap - second_gap).abs() < 0.001);
            assert_eq!(trend.axis_tick_right, trend.chart.origin.x - 8.0);
        }
    }

    #[test]
    fn composition_uses_the_whole_right_column_and_centers_the_bar() {
        let wide = composition_layout(1200.0);
        assert_eq!(wide.legend[0].right, 1182.0);
        assert_eq!(wide.legend[1].right, 1182.0);
        assert_eq!(wide.legend[0].left, wide.legend[1].left);
        assert_eq!(wide.legend[0].label_baseline, wide.legend[0].value_baseline);
        assert_eq!(
            wide.legend[1].label_baseline - wide.legend[0].label_baseline,
            28.0
        );
        let legend_center = (wide.legend[0].center_y + wide.legend[1].center_y) / 2.0;
        assert!((wide.bar.origin.y + wide.bar.size.height / 2.0 - legend_center).abs() < 0.001);
        let narrow = composition_layout(280.0);
        assert_eq!(
            narrow.legend[0].label_baseline,
            narrow.legend[1].label_baseline
        );
        assert_eq!(
            narrow.legend[0].value_baseline,
            narrow.legend[1].value_baseline
        );
        assert_eq!(
            composition_labels([0.32, 0.68]),
            ["内核共享  32%", "网页  68%"]
        );
    }

    #[test]
    fn process_row_dot_name_bar_and_value_share_one_centerline() {
        let name_font = NSFont::systemFontOfSize(11.0);
        let value_font = unsafe { number_font() };
        for index in 0..4 {
            let row = process_row_geometry(index);
            let center_y = PROCESS_ROWS_TOP + index as f64 * PROCESS_ROW_H + PROCESS_ROW_H / 2.0;
            assert_eq!(row.dot_center_y, center_y);
            assert_eq!(row.name_center_y, row.dot_center_y);
            let bar_center_y = row.bar_y + PROCESS_BAR_H / 2.0;
            assert_eq!(bar_center_y, row.dot_center_y);
            let baseline = baseline_for_visual_center(&name_font, row.name_center_y);
            let value_center_y = visual_center_for_baseline(&value_font, baseline);
            assert!((value_center_y - row.dot_center_y).abs() < 0.001);
        }
    }

    #[test]
    fn section_frames_stack_in_reading_order_at_both_breakpoints() {
        let narrow = section_frames(440.0, 3, true);
        assert_eq!(narrow[0].origin.y, 0.0);
        assert_eq!(narrow[0].size.height, 121.0);
        assert_eq!(narrow[1].origin.y, 121.0);
        assert_eq!(narrow[1].size.height, 205.0);
        assert_eq!(narrow[2].origin.y, 326.0);
        assert_eq!(narrow[2].size.height, 105.0);
        assert_eq!(narrow[3].origin.y, 431.0);
        assert_eq!(narrow[3].size.height, 183.0);
        assert!(narrow.iter().all(|frame| frame.size.width == 440.0));
        let wide = section_frames(520.0, 3, true);
        assert_eq!(wide[0].size.height, 103.0);
        assert_eq!(wide[1].size.height, 171.0);
        assert_eq!(wide[2].origin.y, 274.0);
        assert_eq!(wide[2].size.height, 99.0);
        assert_eq!(wide[3].origin.y, 373.0);
        assert_eq!(wide[3].size.height, 183.0);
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
            objc2_foundation::NSSize::new(440.0, 205.0),
        ));
        assert_eq!(narrow.origin.x, 66.0);
        assert_eq!(narrow.origin.y, 40.0);
        assert_eq!(narrow.size.width, 356.0);
        assert_eq!(narrow.size.height, 96.0);
        let wide = trend_chart_rect(objc2_foundation::NSRect::new(
            objc2_foundation::NSPoint::new(0.0, 0.0),
            objc2_foundation::NSSize::new(520.0, 171.0),
        ));
        assert_eq!(wide.size.width, 232.0);
        assert_eq!(wide.size.height, 96.0);
    }
}

#[cfg(debug_assertions)]
pub(crate) mod preview {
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
        let geometry = geometry(&state.history, TrendRange::OneMinute, 100.0, 50.0).unwrap();
        assert_eq!(geometry.segments.len(), 1);
        assert_eq!(geometry.segments[0].points.len(), 21);
        assert_eq!(
            state.history.summary(TrendRange::OneMinute).unwrap().baseline,
            Baseline::FullWindow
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

    fn filter_empty_state() -> DashboardState {
        let mut snapshot = fixture_snapshot(600, 80, Some(1));
        snapshot
            .processes
            .retain(|process| process.category == ProcessCategory::Kernel);
        snapshot.pages_total = 0;
        snapshot.memory_source = MemorySourceSummary::Actual;
        let mut state = DashboardState::default();
        state.filter = ProcessFilter::Web;
        state.accept(snapshot);
        assert!(visible_processes(state.snapshot.as_ref().unwrap(), ProcessFilter::Web).is_empty());
        state
    }

    fn web_expanded_state() -> DashboardState {
        let mut state = full_state(Some(1));
        state.set_filter(ProcessFilter::Web);
        state.toggle_expanded();
        assert!(state.expanded);
        assert_eq!(
            visible_processes(state.snapshot.as_ref().unwrap(), ProcessFilter::Web).len(),
            4
        );
        state
    }

    fn trend_hover_state() -> DashboardState {
        let mut state = full_state(Some(1));
        let bounds = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(440.0, 205.0));
        let chart = trend_chart_rect(bounds);
        let hover_x = chart.size.width * 0.58;
        let chart_geometry = geometry(&state.history, TrendRange::OneMinute, chart.size.width, chart.size.height).unwrap();
        assert!(nearest(&chart_geometry, hover_x).is_some());
        state.set_hover_x(Some(hover_x));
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

    fn first_failure_state() -> DashboardState {
        let mut state = DashboardState::default();
        state.reject_sample();
        assert!(state.stale);
        assert!(state.snapshot.is_none());
        assert_eq!(summary_notice(&state), Some("进程数据暂不可用"));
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

    pub(crate) fn render() {
        let mtm = MainThreadMarker::new().expect("离屏预览必须在应用主线程运行");
        objc2::rc::autoreleasepool(|_| unsafe {
            // 只创建离屏 NSView/NSImage，不创建窗口；由 stats_selftest 主线程模式调用。
            for width in [280.0, 440.0, 519.0, 520.0, 526.0, 640.0, 1200.0] {
                let path = format!("/tmp/lite-stats-{width:.0}.png");
                render_fixture(mtm, width, full_state(Some(1)), &path, width == 280.0);
            }
            for (suffix, state) in [
                ("empty", DashboardState::default()),
                ("first-failure", first_failure_state()),
                ("filter-empty", filter_empty_state()),
                ("web-expanded", web_expanded_state()),
                ("trend-hover", trend_hover_state()),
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
