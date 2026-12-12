use super::chart::{
    bar_fraction, composition_parts, geometry, nearest, Baseline, ChartGeometry, ChartPoint,
    TrendHistory, TrendRange, TrendSample, TrendSummary,
};
use super::model::{
    visible_processes, DashboardState, MemorySource, MemorySourceSummary, ProcessCategory,
    ProcessFilter, ProcessFlavor, ProcessMetric, ProcessSort, ProcessSortKey, StatsSnapshot,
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
use std::ops::RangeInclusive;
use std::sync::OnceLock;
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
    let gap = 8.0;
    let label_x = 18.0;
    let value_x = width - 18.0 - value_width;
    // 名称与条形平分扣除数值列后的剩余宽度：最窄时条形不会被挤没，
    // 最宽时名称也不会停在固定值上。
    let available = value_x - gap - (label_x + gap);
    let (ratio, min, max) = if LayoutMode::for_width(width).is_wide() {
        (0.40, 190.0, 260.0)
    } else {
        (0.60, 88.0, 190.0)
    };
    let label_width = (available * ratio).clamp(min, max);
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

const PROCESS_ROW_H: f64 = 28.0;
const PROCESS_EXPAND_H: f64 = 24.0;
const PROCESS_BAR_H: f64 = 4.0;
// 标题行内文字控件（排序、筛选）的排布：同组内文字与分隔符的间隔、两组之间的间隔，
// 以及排序控件放不下时退到第二行所增加的高度。
const PROCESS_CONTROL_GAP: f64 = 8.0;
const PROCESS_CONTROL_GROUP_GAP: f64 = 20.0;
const PROCESS_SORT_LINE_H: f64 = 22.0;
const PROCESS_COLLAPSED_ROWS: usize = 5;
const PROCESS_FILTER_PITCH: f64 = 50.0;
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

// 标题栏右侧的文字控件（时间分段卡、进程筛选）共用字号与纵向命中范围。
const HEADER_CONTROL_FONT_SIZE: f64 = 10.0;
const HEADER_CONTROL_TOP: f64 = 6.0;
const HEADER_CONTROL_HEIGHT: f64 = 24.0;
const HEADER_CONTROL_HIT_Y: RangeInclusive<f64> =
    HEADER_CONTROL_TOP..=HEADER_CONTROL_TOP + HEADER_CONTROL_HEIGHT;
const TREND_RANGE_GAP: f64 = 24.0;

/// 标题栏文字控件在两种字重下的较大宽度：选中加粗后标签不位移。
unsafe fn widest_text_width(text: &str) -> f64 {
    let regular = NSFont::systemFontOfSize(HEADER_CONTROL_FONT_SIZE);
    let bold = NSFont::boldSystemFontOfSize(HEADER_CONTROL_FONT_SIZE);
    text_size(text, &regular)
        .width
        .max(text_size(text, &bold).width)
}

#[derive(Clone, Copy, Debug)]
struct TrendRangeSegment {
    range: TrendRange,
    /// 紧贴标签文字的格子；末项右缘即内容右缘。
    cell: NSRect,
}

fn trend_range_label(range: TrendRange) -> &'static str {
    match range {
        TrendRange::OneMinute => "1 分钟",
        TrendRange::ThreeMinutes => "3 分钟",
        TrendRange::FiveMinutes => "5 分钟",
    }
}

fn trend_range_label_widths() -> &'static [f64; 3] {
    // 字体度量进程内不变；缓存后鼠标命中检测不重复测量。
    static WIDTHS: OnceLock<[f64; 3]> = OnceLock::new();
    WIDTHS.get_or_init(|| {
        let mut widths = [0.0; 3];
        for (slot, range) in widths.iter_mut().zip(TrendRange::ALL) {
            *slot = unsafe { widest_text_width(trend_range_label(range)) };
        }
        widths
    })
}

fn trend_range_segments(width: f64) -> [TrendRangeSegment; 3] {
    let [first, second, third] = *trend_range_label_widths();
    // 从右向左排开，末项文字贴齐内容右缘。
    let third_x = content_grid(width).right - third;
    let second_x = third_x - TREND_RANGE_GAP - second;
    let first_x = second_x - TREND_RANGE_GAP - first;
    let cell = |range: TrendRange, x: f64, label_width: f64| TrendRangeSegment {
        range,
        cell: NSRect::new(
            NSPoint::new(x, HEADER_CONTROL_TOP),
            NSSize::new(label_width, HEADER_CONTROL_HEIGHT),
        ),
    };
    [
        cell(TrendRange::OneMinute, first_x, first),
        cell(TrendRange::ThreeMinutes, second_x, second),
        cell(TrendRange::FiveMinutes, third_x, third),
    ]
}

/// 间隔两侧各归相邻标签，外缘延伸到内容右缘，整条分段卡没有点击死角。
fn trend_range_hit(point: (f64, f64), width: f64) -> Option<TrendRange> {
    let (x, y) = point;
    let segments = trend_range_segments(width);
    let center = |segment: TrendRangeSegment| segment.cell.origin.x + segment.cell.size.width / 2.0;
    let distance = |segment: TrendRangeSegment| (x - center(segment)).abs();
    let first_left = segments[0].cell.origin.x - TREND_RANGE_GAP / 2.0;
    if !HEADER_CONTROL_HIT_Y.contains(&y) || x < first_left || x > content_grid(width).right {
        return None;
    }
    segments
        .into_iter()
        .min_by(|a, b| distance(*a).total_cmp(&distance(*b)))
        .map(|segment| segment.range)
}

/// 进程筛选三个标签共用几何：末项「网页」贴齐内容右缘，向左按固定中心距排开。
struct ProcessFilterGeometry {
    centers: [f64; 3],
    hit_left: f64,
}

fn process_filter_label(filter: ProcessFilter) -> &'static str {
    match filter {
        ProcessFilter::All => "全部",
        ProcessFilter::Kernel => "内核",
        ProcessFilter::Web => "网页",
    }
}

fn process_filter_geometry(width: f64) -> ProcessFilterGeometry {
    static LABEL_WIDTH: OnceLock<f64> = OnceLock::new();
    let label_width = *LABEL_WIDTH.get_or_init(|| unsafe {
        [
            ProcessFilter::All,
            ProcessFilter::Kernel,
            ProcessFilter::Web,
        ]
        .map(|filter| widest_text_width(process_filter_label(filter)))
        .into_iter()
        .max_by(f64::total_cmp)
        .unwrap()
    });
    let last_center = content_grid(width).right - label_width / 2.0;
    let centers = [
        last_center - 2.0 * PROCESS_FILTER_PITCH,
        last_center - PROCESS_FILTER_PITCH,
        last_center,
    ];
    ProcessFilterGeometry {
        centers,
        hit_left: centers[0] - PROCESS_FILTER_PITCH / 2.0,
    }
}

fn process_sort_label(key: ProcessSortKey, descending: bool, active: bool) -> String {
    let name = match key {
        ProcessSortKey::Memory => "内存",
        ProcessSortKey::Name => "名称",
    };
    if active {
        let arrow = if descending { "↓" } else { "↑" };
        format!("{name} {arrow}")
    } else {
        name.to_string()
    }
}

/// 排序控件用到的几项字体度量。进程内不变，缓存后鼠标命中检测不重复测量。
struct ProcessSortMetrics {
    /// 依次是内存、名称的格子宽：取该项所有可能文字（带不带箭头、两种字重）
    /// 的最大值，切换排序或方向时文字不位移。
    cells: [f64; 2],
    separator_width: f64,
    /// 较宽的那个标题，用来判断标题行放不放得下。
    title_width: f64,
}

fn process_sort_metrics() -> &'static ProcessSortMetrics {
    static METRICS: OnceLock<ProcessSortMetrics> = OnceLock::new();
    METRICS.get_or_init(|| unsafe {
        let cells = ProcessSortKey::ALL.map(|key| {
            [(true, true), (true, false), (false, false)]
                .map(|(active, descending)| {
                    widest_text_width(&process_sort_label(key, descending, active))
                })
                .into_iter()
                .fold(0.0, f64::max)
        });
        ProcessSortMetrics {
            cells,
            separator_width: text_size("/", &NSFont::systemFontOfSize(9.0)).width,
            title_width: text_size("高占用进程", &NSFont::boldSystemFontOfSize(12.0)).width,
        }
    })
}

#[derive(Clone, Copy, Debug)]
struct ProcessSortCell {
    key: ProcessSortKey,
    /// 紧贴文字的格子。
    cell: NSRect,
}

#[derive(Clone, Copy, Debug)]
struct ProcessSortGeometry {
    /// 依次是内存、名称。
    cells: [ProcessSortCell; 2],
    separator_x: f64,
    baseline: f64,
    /// 标题右侧放不下时退到标题下方的第二行。
    second_line: bool,
}

/// 排序控件在标题行、筛选控件左侧；标题行放不下时退到第二行左侧。
fn process_sort_geometry(width: f64) -> ProcessSortGeometry {
    let metrics = process_sort_metrics();
    let content = content_grid(width);
    let [memory_width, name_width] = metrics.cells;
    let total = memory_width + PROCESS_CONTROL_GAP * 2.0 + metrics.separator_width + name_width;
    // 标题按较宽的「高占用进程」判断，排布不随展开状态跳动。
    let same_line_right = process_filter_geometry(width).hit_left - PROCESS_CONTROL_GROUP_GAP;
    let second_line =
        same_line_right - total < content.left + metrics.title_width + PROCESS_CONTROL_GROUP_GAP;
    let right = if second_line {
        content.left + total
    } else {
        same_line_right
    };
    let name_x = right - name_width;
    let memory_x = name_x - memory_width - PROCESS_CONTROL_GAP * 2.0 - metrics.separator_width;
    let top = if second_line {
        HEADER_CONTROL_TOP + PROCESS_SORT_LINE_H
    } else {
        HEADER_CONTROL_TOP
    };
    let cell = |key: ProcessSortKey, x: f64, label_width: f64| ProcessSortCell {
        key,
        cell: NSRect::new(
            NSPoint::new(x, top),
            NSSize::new(label_width, HEADER_CONTROL_HEIGHT),
        ),
    };
    ProcessSortGeometry {
        cells: [
            cell(ProcessSortKey::Memory, memory_x, memory_width),
            cell(ProcessSortKey::Name, name_x, name_width),
        ],
        separator_x: (memory_x + memory_width + name_x) / 2.0,
        baseline: if second_line {
            TITLE_BASELINE + PROCESS_SORT_LINE_H
        } else {
            TITLE_BASELINE
        },
        second_line,
    }
}

/// 进程行的起始 y：排序控件退到第二行时整体下移一行。
fn process_rows_top(width: f64) -> f64 {
    if process_sort_geometry(width).second_line {
        SECTION_CONTENT_TOP + PROCESS_SORT_LINE_H
    } else {
        SECTION_CONTENT_TOP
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

fn process_footer_baseline(width: f64, row_count: usize, can_expand: bool) -> f64 {
    process_rows_top(width)
        + row_count.max(1) as f64 * PROCESS_ROW_H
        + if can_expand { PROCESS_EXPAND_H } else { 0.0 }
        + PROCESS_FOOTER_BASELINE_GAP
}

fn process_footer_layout(width: f64, row_count: usize, can_expand: bool) -> (f64, f64, f64) {
    let content = content_grid(width);
    (
        content.left,
        process_footer_baseline(width, row_count, can_expand),
        content.right - content.left,
    )
}

fn process_height(width: f64, row_count: usize, can_expand: bool) -> f64 {
    section_height_for_baseline(process_footer_baseline(width, row_count, can_expand))
}

fn section_frames(width: f64, row_count: usize, can_expand: bool) -> [NSRect; 4] {
    let mode = LayoutMode::for_width(width);
    let summary_h = summary_height(mode);
    let trend_h = trend_height(mode);
    let composition_h = composition_height(mode);
    let process_h = process_height(width, row_count, can_expand);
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

fn process_row_geometry(width: f64, index: usize) -> ProcessRowGeometry {
    let top = process_rows_top(width) + index as f64 * PROCESS_ROW_H;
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PressureStyle {
    Normal,
    Warning,
    Critical,
    Unavailable,
}

fn pressure_style(pressure: Option<i32>) -> PressureStyle {
    match pressure {
        Some(1) => PressureStyle::Normal,
        Some(2) => PressureStyle::Warning,
        Some(4) => PressureStyle::Critical,
        _ => PressureStyle::Unavailable,
    }
}

fn pressure_color(style: PressureStyle) -> Retained<NSColor> {
    unsafe {
        match style {
            PressureStyle::Normal => NSColor::systemGreenColor(),
            PressureStyle::Warning => NSColor::systemOrangeColor(),
            PressureStyle::Critical => NSColor::systemRedColor(),
            PressureStyle::Unavailable => gray(0.46),
        }
    }
}

fn delta_label(range: TrendRange, baseline: Baseline) -> String {
    match baseline {
        Baseline::RecordStart => "较记录开始".into(),
        Baseline::FullWindow => format!("近 {} 分钟净变化", range.duration().as_secs() / 60),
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

fn summary_delta_text(range: TrendRange, summary: Option<TrendSummary>) -> String {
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
                delta_label(range, summary.baseline),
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
        super::with_cur(|p| { let slot = &p.stats;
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
            let summary = state.history.summary(state.trend_range);
            let delta = summary_delta_text(state.trend_range, summary);
            let source = source_text(snapshot.memory_source);
            let pressure = format!("系统压力  {}", pressure_text(snapshot.pressure));
            let pressure_color = pressure_color(pressure_style(snapshot.pressure));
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
                    &pressure_color,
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
                    &pressure_color,
                );
            }
        });
    }
}

fn delta_short_label(range: TrendRange, baseline: Baseline) -> String {
    match baseline {
        Baseline::RecordStart => "较记录开始".into(),
        Baseline::FullWindow => format!("{} 分钟净变化", range.duration().as_secs() / 60),
    }
}

fn render_trend(bounds: NSRect) {
    unsafe {
        render_background(bounds);
        super::with_cur(|p| { let slot = &p.stats;
            let state = slot.borrow();
            let width = bounds.size.width;
            let mode = LayoutMode::for_width(width);
            let layout = trend_layout(width);
            let chart = trend_chart_rect(bounds);
            let title = section_title_geometry(width);
            let dark = gray(0.12);
            let secondary = gray(0.46);
            let chart_geometry = geometry(
                &state.history,
                state.trend_range,
                chart.size.width,
                chart.size.height,
            );
            let full_window = state
                .history
                .summary(state.trend_range)
                .is_some_and(|s| s.baseline == Baseline::FullWindow);
            draw_baseline("内存趋势", title.left, title.baseline, 12.0, true, &dark);
            for segment in trend_range_segments(width) {
                let selected = segment.range == state.trend_range;
                let color = if selected {
                    NSColor::systemBlueColor()
                } else {
                    gray(0.46)
                };
                let font = if selected {
                    NSFont::boldSystemFontOfSize(HEADER_CONTROL_FONT_SIZE)
                } else {
                    NSFont::systemFontOfSize(HEADER_CONTROL_FONT_SIZE)
                };
                draw_baseline_center_with_font(
                    trend_range_label(segment.range),
                    segment.cell.origin.x + segment.cell.size.width / 2.0,
                    title.baseline,
                    &font,
                    &color,
                );
                if selected {
                    // 下划线与标签文字等宽，不越过内容右缘。
                    color.setFill();
                    NSBezierPath::fillRect(NSRect::new(
                        NSPoint::new(segment.cell.origin.x, title.baseline + 4.0),
                        NSSize::new(segment.cell.size.width, 1.0),
                    ));
                }
            }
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
                // 满窗口时第一段折线从横轴左端的接点画起，曲线不留空隙。
                let to_point = |point: ChartPoint| {
                    NSPoint::new(chart.origin.x + point.x, chart.origin.y + point.y)
                };
                for (index, segment) in g.segments.iter().enumerate() {
                    let lead = if index == 0 { g.lead_in } else { None };
                    if segment.points.len() == 1 && lead.is_none() {
                        fill_circle(
                            ChartPoint {
                                x: chart.origin.x + segment.points[0].x,
                                y: chart.origin.y + segment.points[0].y,
                                sample: segment.points[0].sample,
                            },
                            3.0,
                            &NSColor::systemBlueColor(),
                        );
                        continue;
                    }
                    let path = NSBezierPath::bezierPath();
                    match lead {
                        Some(lead) => path.moveToPoint(to_point(lead)),
                        None => path.moveToPoint(to_point(segment.points[0])),
                    }
                    let rest = if lead.is_some() {
                        &segment.points[..]
                    } else {
                        &segment.points[1..]
                    };
                    for point in rest {
                        path.lineToPoint(to_point(*point));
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
                    match state.trend_range {
                        TrendRange::OneMinute => (
                            "1 分钟前".to_string(),
                            "30 秒前".to_string(),
                            "现在".to_string(),
                        ),
                        TrendRange::ThreeMinutes => (
                            "3 分钟前".to_string(),
                            "1 分 30 秒前".to_string(),
                            "现在".to_string(),
                        ),
                        TrendRange::FiveMinutes => (
                            "5 分钟前".to_string(),
                            "2 分 30 秒前".to_string(),
                            "现在".to_string(),
                        ),
                    }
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
                    &format!(
                        "积累样本后显示 {} 分钟趋势",
                        state.trend_range.duration().as_secs() / 60
                    ),
                    chart.origin.x,
                    SECTION_CONTENT_TOP + 48.0,
                    chart.size.width,
                    11.0,
                    false,
                    &secondary,
                );
            }

            if let Some(summary) = state.history.summary(state.trend_range) {
                render_trend_stats(bounds, mode, state.trend_range, summary);
            }
        });
    }
}

fn render_trend_stats(bounds: NSRect, mode: LayoutMode, range: TrendRange, summary: TrendSummary) {
    unsafe {
        let width = bounds.size.width;
        let delta_caption = if mode.is_wide() {
            delta_label(range, summary.baseline)
        } else {
            delta_short_label(range, summary.baseline)
        };
        let labels = ["当前", "峰值", delta_caption.as_str()];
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

// ============ 按显示内容判断是否重绘 ============
//
// 进程内存几乎每次采样都有字节级波动，按原始字节比较等于每次都重绘。
// 这里只比较真正画到屏幕上的内容：数值按显示精度，条形按条宽的 1/4096
// （远小于一个像素）。字节级抖动不触发重绘，任何看得见的变化都一定会重绘。

const BAR_UNITS: f64 = 4096.0;

fn bar_units(fraction: f64) -> u32 {
    (fraction.clamp(0.0, 1.0) * BAR_UNITS).round() as u32
}

/// 构成区画出来的内容：合计、两类内存的显示值、整数百分比和分配条分界。
#[derive(Debug, PartialEq, Eq)]
struct CompositionDisplay {
    total: String,
    values: [String; 2],
    labels: [String; 2],
    split: u32,
}

fn composition_display(snapshot: &StatsSnapshot) -> CompositionDisplay {
    let parts = composition_parts(snapshot.kernel_total, snapshot.pages_total);
    CompositionDisplay {
        total: fmt_bytes(snapshot.total_bytes()),
        values: [
            fmt_bytes(snapshot.kernel_total),
            fmt_bytes(snapshot.pages_total),
        ],
        labels: composition_labels(parts),
        split: bar_units(parts[0]),
    }
}

/// 进程区画出来的内容：排序后的行与总行数；每行只含会落笔的字段。
#[derive(Debug, PartialEq, Eq)]
struct ProcessDisplayRow {
    pid: i32,
    flavor: ProcessFlavor,
    name: String,
    shared_tabs: usize,
    source: MemorySource,
    value: String,
    bar: u32,
}

#[derive(Debug, PartialEq, Eq)]
struct ProcessDisplay {
    rows: Vec<ProcessDisplayRow>,
    total: usize,
}

fn process_display(
    snapshot: &StatsSnapshot,
    filter: ProcessFilter,
    shown: usize,
    sort: ProcessSort,
) -> ProcessDisplay {
    let rows = visible_processes(snapshot, filter, sort);
    // 排序方向一变第一行就不再是最大值，条形必须按全部行里的最大值换算。
    let max_bytes = rows.iter().map(|row| row.bytes).max().unwrap_or(0);
    ProcessDisplay {
        rows: rows
            .iter()
            .take(shown)
            .map(|row| ProcessDisplayRow {
                pid: row.pid,
                flavor: row.flavor,
                name: row.display_name.clone(),
                shared_tabs: row.related_tabs.len(),
                source: row.source,
                value: fmt_bytes(row.bytes),
                bar: bar_units(bar_fraction(row.bytes, max_bytes)),
            })
            .collect(),
        total: rows.len(),
    }
}

/// 没有旧快照（首次采样）视为变化。
pub fn composition_changed(old: Option<&StatsSnapshot>, new: &StatsSnapshot) -> bool {
    old.is_none_or(|old| composition_display(old) != composition_display(new))
}

pub fn process_content_changed(
    old: Option<&StatsSnapshot>,
    new: &StatsSnapshot,
    filter: ProcessFilter,
    expanded: bool,
    sort: ProcessSort,
) -> bool {
    let shown = if expanded {
        usize::MAX
    } else {
        PROCESS_COLLAPSED_ROWS
    };
    old.is_none_or(|old| {
        process_display(old, filter, shown, sort) != process_display(new, filter, shown, sort)
    })
}

/// 一次可见采样后，构成区和进程区是否需要重绘。总览和趋势每次都重绘，不在此列。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RedrawPlan {
    pub composition: bool,
    pub processes: bool,
}

/// `presented` 是屏幕上最后一次呈现所依据的快照；`full` 用于打开抽屉：
/// 关闭期间画面可能落后于多次采样，所以打开时无条件整幅重绘。
pub fn plan_section_redraw(
    presented: Option<&StatsSnapshot>,
    current: Option<&StatsSnapshot>,
    filter: ProcessFilter,
    expanded: bool,
    sort: ProcessSort,
    full: bool,
) -> RedrawPlan {
    if full {
        return RedrawPlan {
            composition: true,
            processes: true,
        };
    }
    let Some(current) = current else {
        // 采样失败时快照保持不变：只有总览需要显示旧快照提示。
        return RedrawPlan {
            composition: false,
            processes: false,
        };
    };
    RedrawPlan {
        composition: composition_changed(presented, current),
        processes: process_content_changed(presented, current, filter, expanded, sort),
    }
}

/// 进程区画几行、要不要画展开行。渲染、布局、命中、悬停提示都从这里取：
/// 各处口径一旦不一致，展开行或口径行就会溢出区段。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessRowsPlan {
    pub shown: usize,
    pub can_expand: bool,
}

/// `total` 是筛选后的进程总数。折叠时最多显示 `PROCESS_COLLAPSED_ROWS` 行，
/// 超过这个数才画展开行；口径行只在有展开行时才多留一段高度。
pub fn process_rows_plan(total: usize, expanded: bool) -> ProcessRowsPlan {
    ProcessRowsPlan {
        shown: if expanded {
            total
        } else {
            total.min(PROCESS_COLLAPSED_ROWS)
        },
        can_expand: total > PROCESS_COLLAPSED_ROWS,
    }
}

/// 进程区高度只取决于显示行数和能否展开；没有快照时按空状态排版。
pub fn process_layout_counts_for(
    snapshot: Option<&StatsSnapshot>,
    filter: ProcessFilter,
    expanded: bool,
) -> (usize, bool) {
    let Some(snapshot) = snapshot else {
        return (0, false);
    };
    // 行数与排序方式无关。
    let total = visible_processes(snapshot, filter, ProcessSort::BY_MEMORY).len();
    let plan = process_rows_plan(total, expanded);
    (plan.shown, plan.can_expand)
}

/// 悬停读数只取决于最近的样本。
fn hover_target(
    history: &TrendHistory,
    range: TrendRange,
    chart: NSSize,
    hover_x: Option<f64>,
) -> Option<TrendSample> {
    hover_x
        .and_then(|x| {
            geometry(history, range, chart.width, chart.height)
                .and_then(|chart_geometry| nearest(&chart_geometry, x))
        })
        .map(|point| point.sample)
}

impl DashboardState {
    /// 记录新的悬停位置，返回读数目标是否变化；没变就不必重绘。
    fn set_hover_target(&mut self, chart: NSSize, hover_x: Option<f64>) -> bool {
        let target = |x| hover_target(&self.history, self.trend_range, chart, x);
        let changed = target(self.hover_x) != target(hover_x);
        self.set_hover_x(hover_x);
        changed
    }
}

fn render_composition(bounds: NSRect) {
    unsafe {
        render_background(bounds);
        super::with_cur(|p| { let slot = &p.stats;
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
    Sort(ProcessSortKey),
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
    let filter = process_filter_geometry(width);
    if HEADER_CONTROL_HIT_Y.contains(&y) && x >= filter.hit_left && x <= content_grid(width).right {
        let index = ((x - filter.hit_left) / PROCESS_FILTER_PITCH)
            .floor()
            .clamp(0.0, 2.0) as usize;
        return ProcessHit::Filter(
            [
                ProcessFilter::All,
                ProcessFilter::Kernel,
                ProcessFilter::Web,
            ][index],
        );
    }
    if let Some(key) = process_sort_hit(point, process_sort_geometry(width)) {
        return ProcessHit::Sort(key);
    }
    let rows_top = process_rows_top(width);
    let rows_bottom = rows_top + row_count as f64 * PROCESS_ROW_H;
    if can_expand && y >= rows_bottom && y <= rows_bottom + PROCESS_EXPAND_H {
        return ProcessHit::ToggleExpanded;
    }
    if y >= rows_top && y < rows_bottom {
        return ProcessHit::Row(((y - rows_top) / PROCESS_ROW_H).floor() as usize);
    }
    ProcessHit::None
}

/// 两个格子各认领分隔符的一半，离哪个中心近就选哪个，不留点击死角。
fn process_sort_hit(point: (f64, f64), geometry: ProcessSortGeometry) -> Option<ProcessSortKey> {
    let (x, y) = point;
    let first = geometry.cells[0].cell;
    let last = geometry.cells[1].cell;
    if !(first.origin.y..=first.origin.y + first.size.height).contains(&y)
        || x < first.origin.x - PROCESS_CONTROL_GAP / 2.0
        || x > last.origin.x + last.size.width
    {
        return None;
    }
    let center = |cell: ProcessSortCell| cell.cell.origin.x + cell.cell.size.width / 2.0;
    geometry
        .cells
        .into_iter()
        .min_by(|a, b| (x - center(*a)).abs().total_cmp(&(x - center(*b)).abs()))
        .map(|cell| cell.key)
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
    // 先判断指针是否落在行上，再排序：鼠标移动时只有停在行上才需要排序。
    let total = snapshot
        .processes
        .iter()
        .filter(|process| match state.filter {
            ProcessFilter::All => true,
            ProcessFilter::Kernel => process.category == ProcessCategory::Kernel,
            ProcessFilter::Web => process.category == ProcessCategory::Web,
        })
        .count();
    let plan = process_rows_plan(total, state.expanded);
    let ProcessHit::Row(index) = process_hit(point, width, plan.shown, plan.can_expand) else {
        return None;
    };
    visible_processes(snapshot, state.filter, state.sort)
        .into_iter()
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
        let geometry = process_filter_geometry(width);
        let items = [
            ProcessFilter::All,
            ProcessFilter::Kernel,
            ProcessFilter::Web,
        ];
        for (index, filter) in items.into_iter().enumerate() {
            let selected = current == filter;
            let font = if selected {
                NSFont::boldSystemFontOfSize(HEADER_CONTROL_FONT_SIZE)
            } else {
                NSFont::systemFontOfSize(HEADER_CONTROL_FONT_SIZE)
            };
            let color = if selected {
                NSColor::systemBlueColor()
            } else {
                gray(0.46)
            };
            draw_baseline_center_with_font(
                process_filter_label(filter),
                geometry.centers[index],
                TITLE_BASELINE,
                &font,
                &color,
            );
            if index < 2 {
                draw_baseline_center(
                    "/",
                    geometry.centers[index] + PROCESS_FILTER_PITCH / 2.0,
                    TITLE_BASELINE,
                    9.0,
                    &gray(0.72),
                );
            }
        }
    }
}

fn draw_process_sort_control(geometry: ProcessSortGeometry, current: ProcessSort) {
    unsafe {
        for cell in geometry.cells {
            let active = current.key == cell.key;
            let font = if active {
                NSFont::boldSystemFontOfSize(HEADER_CONTROL_FONT_SIZE)
            } else {
                NSFont::systemFontOfSize(HEADER_CONTROL_FONT_SIZE)
            };
            let color = if active {
                NSColor::systemBlueColor()
            } else {
                gray(0.46)
            };
            // 文字在固定格子内居中：不带箭头的项两侧留白对称，
            // 切换排序时三项文字和分隔符的位置都不动。
            draw_baseline_center_with_font(
                &process_sort_label(cell.key, current.descending, active),
                cell.cell.origin.x + cell.cell.size.width / 2.0,
                geometry.baseline,
                &font,
                &color,
            );
        }
        draw_baseline_center(
            "/",
            geometry.separator_x,
            geometry.baseline,
            9.0,
            &gray(0.72),
        );
    }
}

/// 折叠且按内存降序时才是「高占用进程」。
fn process_title(state: &DashboardState) -> &'static str {
    if !state.expanded && state.sort == ProcessSort::BY_MEMORY {
        "高占用进程"
    } else {
        "进程明细"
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
        super::with_cur(|p| { let slot = &p.stats;
            let state = slot.borrow();
            let width = bounds.size.width;
            let mode = LayoutMode::for_width(width);
            let content = content_grid(width);
            let title = section_title_geometry(width);
            let dark = gray(0.12);
            let secondary = gray(0.44);
            draw_baseline(
                process_title(&state),
                title.left,
                title.baseline,
                12.0,
                true,
                &dark,
            );
            draw_process_filters(width, state.filter);
            draw_process_sort_control(process_sort_geometry(width), state.sort);
            let rows_top = process_rows_top(width);
            let name_font = NSFont::systemFontOfSize(11.0);
            let suffix_font = NSFont::systemFontOfSize(if mode.is_wide() { 9.0 } else { 8.0 });
            let Some(snapshot) = state.snapshot.as_ref() else {
                let row = process_row_geometry(width, 0);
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
            let rows = visible_processes(snapshot, state.filter, state.sort);
            let total = rows.len();
            // 排序方向一变第一行就不再是最大值，条形必须按全部行里的最大值换算。
            let max_bytes = rows.iter().map(|row| row.bytes).max().unwrap_or(0);
            let plan = process_rows_plan(total, state.expanded);
            let shown: Vec<_> = rows.iter().copied().take(plan.shown).collect();
            if shown.is_empty() {
                let row = process_row_geometry(width, 0);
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
                let row = process_row_geometry(width, index);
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
            if plan.can_expand {
                let label = if state.expanded {
                    "收起".to_string()
                } else {
                    format!("查看全部 {total} 个进程 →")
                };
                let center = rows_top + shown.len() as f64 * PROCESS_ROW_H + PROCESS_EXPAND_H / 2.0;
                draw_baseline_with_font(
                    &label,
                    content.left,
                    baseline_for_visual_center(&name_font, center),
                    &name_font,
                    &NSColor::systemBlueColor(),
                );
            }
            render_process_footer(width, shown.len(), plan.can_expand);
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
                    let tooltip = super::with_cur(|p| { let slot = &p.stats;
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
            let point = self.convertPoint_fromView(event.locationInWindow(), None);
            match self.ivars().kind {
                SectionKind::Trend => {
                    if let Some(range) = trend_range_hit(
                        (point.x, point.y),
                        self.bounds().size.width,
                    ) {
                        super::set_trend_range(range);
                    }
                }
                SectionKind::Processes => {
                    let (row_count, can_expand) = process_layout_counts();
                    self.setToolTip(None);
                    match process_hit(
                        (point.x, point.y),
                        self.bounds().size.width,
                        row_count,
                        can_expand,
                    ) {
                        ProcessHit::Filter(filter) => super::set_filter(filter),
                        ProcessHit::Sort(key) => {
                            super::set_sort(super::with_cur(|p| p.stats.borrow().sort.clicked(key)))
                        }
                        ProcessHit::ToggleExpanded => super::toggle_process_expansion(),
                        ProcessHit::Row(_) | ProcessHit::None => {}
                    }
                }
                SectionKind::Summary | SectionKind::Composition => {}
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

    /// 不上屏自检用：四个区段的实际 frame 是否与按当前状态算出的期望值完全一致。
    pub fn sections_match_layout(&self) -> bool {
        let width = self.scroll.contentView().bounds().size.width;
        let (row_count, can_expand) = process_layout_counts();
        section_frames(width, row_count, can_expand)
            .into_iter()
            .zip([
                &self.summary,
                &self.trend,
                &self.composition,
                &self.processes,
            ])
            .all(|(expected, view)| view.frame() == expected)
    }

    /// 仅离屏预览整幅出图时使用；生产路径按区段请求重绘。
    #[cfg(debug_assertions)]
    #[allow(dead_code)] // 仅由 stats_selftest 的 LITE_STATS_PREVIEW=1 模式调用。
    pub fn redraw(&self) {
        self.summary.setNeedsDisplay(true);
        self.trend.setNeedsDisplay(true);
        self.composition.setNeedsDisplay(true);
        self.processes.setNeedsDisplay(true);
    }

    pub fn redraw_summary_and_trend(&self) {
        self.summary.setNeedsDisplay(true);
        self.trend.setNeedsDisplay(true);
    }

    pub fn redraw_trend(&self) {
        self.trend.setNeedsDisplay(true);
    }

    pub fn redraw_composition(&self) {
        self.composition.setNeedsDisplay(true);
    }

    pub fn redraw_processes(&self) {
        self.processes.setNeedsDisplay(true);
    }

    /// 鼠标在同一个样本上移动时不重绘趋势区。
    pub fn set_hover(&self, hover_x: Option<f64>) {
        let chart = trend_chart_rect(self.trend.bounds()).size;
        let changed = super::with_cur(|p| p.stats.borrow_mut().set_hover_target(chart, hover_x));
        if changed {
            self.redraw_trend();
        }
    }
}

fn process_layout_counts() -> (usize, bool) {
    super::with_cur(|p| { let slot = &p.stats;
        let state = slot.borrow();
        process_layout_counts_for(state.snapshot.as_ref(), state.filter, state.expanded)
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
        let filter = process_filter_geometry(width);
        let content = content_grid(width);
        // 标签中心距恒定；末项贴齐内容右缘，右缘本身仍属于「网页」。
        assert_eq!(
            filter.centers[1] - filter.centers[0],
            filter.centers[2] - filter.centers[1]
        );
        for (index, center) in filter.centers.into_iter().enumerate() {
            assert_eq!(
                process_hit((center, 20.0), width, 3, true),
                ProcessHit::Filter(
                    [
                        ProcessFilter::All,
                        ProcessFilter::Kernel,
                        ProcessFilter::Web,
                    ][index]
                )
            );
        }
        assert_eq!(
            process_hit((content.right, 20.0), width, 3, true),
            ProcessHit::Filter(ProcessFilter::Web)
        );
        assert_eq!(
            process_hit((filter.hit_left, 20.0), width, 3, true),
            ProcessHit::Filter(ProcessFilter::All)
        );
        assert_eq!(
            process_hit((filter.hit_left - 0.5, 20.0), width, 3, true),
            ProcessHit::None
        );
        assert_eq!(
            process_hit((content.right, HEADER_CONTROL_TOP - 0.5), width, 3, true),
            ProcessHit::None
        );
        assert_eq!(
            process_hit((30.0, process_rows_top(440.0) + 14.0), width, 3, true),
            ProcessHit::Row(0)
        );
        assert_eq!(
            process_hit(
                (30.0, process_rows_top(440.0) + 2.0 * PROCESS_ROW_H + 14.0),
                width,
                3,
                true
            ),
            ProcessHit::Row(2)
        );
        let expand_y = process_rows_top(440.0) + 3.0 * PROCESS_ROW_H + 12.0;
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

        let multi = geometry(
            &history(&[(0, 100), (10, 110), (20, 125)]),
            TrendRange::OneMinute,
            100.0,
            50.0,
        )
        .unwrap();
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
            (30.0, process_rows_top(440.0) + PROCESS_ROW_H / 2.0),
            440.0,
        )
        .expect("网页筛选后的第一行应有提示");
        assert!(tooltip.starts_with("PID 200\n网页进程\n"));
        assert!(tooltip.ends_with("内存来源：phys_footprint"));
        assert_eq!(process_tooltip_at(&state, (5.0, 5.0), 440.0), None);
    }

    #[test]
    fn process_columns_never_overlap_at_supported_widths() {
        for visible_width in [
            263.0, 280.0, 320.0, 440.0, 519.0, 520.0, 526.0, 640.0, 1200.0,
        ] {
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
        assert_eq!(process_height(440.0, 0, false), 103.0);
        assert_eq!(process_height(440.0, 3, false), 159.0);
        assert_eq!(process_height(440.0, 3, true), 183.0);
        assert_eq!(process_height(440.0, 8, true), 323.0);
        let font = NSFont::systemFontOfSize(9.0);
        for (row_count, can_expand) in [(0, false), (3, true), (8, true)] {
            let (left, baseline, text_width) = process_footer_layout(263.0, row_count, can_expand);
            assert_eq!(left, 18.0);
            assert_eq!(text_width, 227.0);
            assert!(left + text_width <= 263.0 - PAGE_INSET);
            let expander = if can_expand { PROCESS_EXPAND_H } else { 0.0 };
            let rows_bottom =
                process_rows_top(263.0) + row_count.max(1) as f64 * PROCESS_ROW_H + expander;
            assert!(baseline_top(&font, baseline) >= rows_bottom);
            let content_bottom = process_height(263.0, row_count, can_expand)
                - SECTION_BOTTOM_GAP
                - SEPARATOR_HEIGHT;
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
            let (row_count, can_expand) = super::super::with_cur(|p| { let slot = &p.stats;
                *slot.borrow_mut() = state;
                process_layout_counts()
            });
            assert_eq!(row_count, 0, "状态文案不能制造虚假进程行");
            assert!(!can_expand);
            let height = process_height(440.0, row_count, can_expand);
            assert_eq!(
                height,
                process_height(440.0, 1, false),
                "零行状态也应预留一条状态行"
            );
            let font = NSFont::systemFontOfSize(11.0);
            let row = process_row_geometry(440.0, 0);
            let baseline = baseline_for_visual_center(&font, row.name_center_y);
            let text_top = baseline_top(&font, baseline);
            let text_bottom = baseline - font.descender();
            let content_bottom = height - SECTION_BOTTOM_GAP - SEPARATOR_HEIGHT;
            assert!(text_top >= process_rows_top(440.0));
            assert!(
                text_bottom <= content_bottom,
                "状态文本底部 {text_bottom} 超过内容底缘 {content_bottom}"
            );
        }

        assert_state_text_fits(DashboardState::default());
        let mut filtered_empty = DashboardState::default();
        filtered_empty.filter = ProcessFilter::Web;
        filtered_empty.snapshot = Some(StatsSnapshot {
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
            ProcessFilter::Web,
            ProcessSort::BY_MEMORY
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
                summary_delta_text(
                    TrendRange::OneMinute,
                    Some(TrendSummary {
                        current_bytes: 0,
                        peak_bytes: 0,
                        delta_bytes: delta,
                        baseline: Baseline::RecordStart,
                    })
                ),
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
    fn range_segments_fit_and_hit_at_263_points() {
        let width = 263.0;
        let title = section_title_geometry(width);
        let segments = trend_range_segments(width);
        // 标题「内存趋势」宽 48pt；首项连同左侧半个间隔的命中区不得碰到它。
        assert!(segments[0].cell.origin.x - TREND_RANGE_GAP / 2.0 > title.left + 48.0);
        // 末项文字贴齐内容右缘；相邻标签间隔恒定。
        let last = segments[2].cell;
        assert_eq!(last.origin.x + last.size.width, title.right);
        for pair in segments.windows(2) {
            let gap = pair[1].cell.origin.x - (pair[0].cell.origin.x + pair[0].cell.size.width);
            assert!((gap - TREND_RANGE_GAP).abs() < 0.01);
        }
        for (index, segment) in segments.iter().enumerate() {
            let cell = segment.cell;
            for x in [cell.origin.x, cell.origin.x + cell.size.width] {
                assert_eq!(
                    trend_range_hit((x, 18.0), width),
                    Some(TrendRange::ALL[index])
                );
            }
        }
        // 内容右缘仍属于末项；标题与命中区左侧、上下都不命中。
        assert_eq!(
            trend_range_hit((title.right, 18.0), width),
            Some(TrendRange::FiveMinutes)
        );
        assert_eq!(trend_range_hit((title.left, 18.0), width), None);
        assert_eq!(
            trend_range_hit(
                (
                    segments[0].cell.origin.x - TREND_RANGE_GAP / 2.0 - 0.5,
                    18.0
                ),
                width
            ),
            None
        );
        assert_eq!(
            trend_range_hit((title.right, HEADER_CONTROL_TOP - 0.5), width),
            None
        );
        assert_eq!(
            trend_range_hit(
                (
                    title.right,
                    HEADER_CONTROL_TOP + HEADER_CONTROL_HEIGHT + 0.5
                ),
                width
            ),
            None
        );
    }

    #[test]
    fn pressure_styles_cover_all_states() {
        assert_eq!(pressure_style(Some(1)), PressureStyle::Normal);
        assert_eq!(pressure_style(Some(2)), PressureStyle::Warning);
        assert_eq!(pressure_style(Some(4)), PressureStyle::Critical);
        assert_eq!(pressure_style(Some(3)), PressureStyle::Unavailable);
        assert_eq!(pressure_style(None), PressureStyle::Unavailable);
    }

    const MIB_FOR_TEST: u64 = 1024 * 1024;

    /// 测试快照：本体一个进程；web 是网页进程的 (PID, 字节数, 关联标签)。
    fn snapshot_for_test(
        seconds: u64,
        kernel_bytes: u64,
        web: &[(i32, u64, &[&str])],
    ) -> StatsSnapshot {
        use super::super::model::{aggregate_snapshot, KernelProcess, MemoryReading, RawTab};
        let source = MemorySource::PhysFootprint;
        let kernel = vec![KernelProcess {
            pid: 10,
            flavor: ProcessFlavor::Browser,
        }];
        let tabs = web
            .iter()
            .flat_map(|(pid, _, titles)| {
                titles.iter().map(move |title| RawTab {
                    title: (*title).to_string(),
                    pid: Some(*pid),
                })
            })
            .collect();
        let mut readings = std::collections::HashMap::from([(
            10,
            MemoryReading {
                bytes: kernel_bytes,
                source,
            },
        )]);
        for (pid, bytes, _) in web {
            readings.insert(
                *pid,
                MemoryReading {
                    bytes: *bytes,
                    source,
                },
            );
        }
        aggregate_snapshot(
            UNIX_EPOCH + Duration::from_secs(seconds),
            kernel,
            tabs,
            &readings,
            Some(1),
        )
        .unwrap()
    }

    #[test]
    fn redraw_follows_displayed_content_not_raw_bytes() {
        let mib = MIB_FOR_TEST;
        let first = snapshot_for_test(100, 80 * mib, &[(20, 20 * mib, &["标签"])]);
        let both = |new: &StatsSnapshot| {
            (
                composition_changed(Some(&first), new),
                process_content_changed(
                    Some(&first),
                    new,
                    ProcessFilter::All,
                    false,
                    ProcessSort::BY_MEMORY,
                ),
            )
        };

        // 采样时间不同不算变化。
        assert_eq!(
            both(&snapshot_for_test(
                101,
                80 * mib,
                &[(20, 20 * mib, &["标签"])]
            )),
            (false, false)
        );
        // 字节级抖动：显示值、百分比和条形都没有可见变化。
        assert_eq!(
            both(&snapshot_for_test(
                102,
                80 * mib + 4 * 1024,
                &[(20, 20 * mib - 1024, &["标签"])]
            )),
            (false, false)
        );
        // 显示值跨过精度边界。
        assert_eq!(
            both(&snapshot_for_test(
                103,
                80 * mib + 60 * 1024,
                &[(20, 20 * mib, &["标签"])]
            )),
            (true, true)
        );
        // 条形跨过 1/4096 条宽：显示值没变也要重绘进程区。
        let bar_only = snapshot_for_test(104, 80 * mib, &[(20, 20 * mib + 12 * 1024, &["标签"])]);
        assert_eq!(fmt_bytes(20 * mib + 12 * 1024), fmt_bytes(20 * mib));
        assert!(process_content_changed(
            Some(&first),
            &bar_only,
            ProcessFilter::All,
            false,
            ProcessSort::BY_MEMORY
        ));
        // 只增加关联标签：总量不变，共享数变了。
        assert_eq!(
            both(&snapshot_for_test(
                105,
                80 * mib,
                &[(20, 20 * mib, &["标签", "共享标签"])]
            )),
            (false, true)
        );
        // 筛选后看不到的类别变了，不重绘。
        let kernel_grew = snapshot_for_test(106, 90 * mib, &[(20, 20 * mib, &["标签"])]);
        assert!(!process_content_changed(
            Some(&first),
            &kernel_grew,
            ProcessFilter::Web,
            false,
            ProcessSort::BY_MEMORY
        ));
        assert!(process_content_changed(
            Some(&first),
            &kernel_grew,
            ProcessFilter::Kernel,
            false,
            ProcessSort::BY_MEMORY
        ));
        // 首次采样没有旧快照可比，必须重绘。
        assert!(composition_changed(None, &first));
        assert!(process_content_changed(
            None,
            &first,
            ProcessFilter::All,
            false,
            ProcessSort::BY_MEMORY
        ));

        // 折叠时第六行不显示：它变了不重绘，展开后才重绘；行数变化则都重绘。
        let rows = |rest: Option<(i32, u64)>| {
            let mut web: Vec<(i32, u64, &[&str])> = vec![
                (21, 60 * mib, &["甲"]),
                (22, 50 * mib, &["乙"]),
                (23, 40 * mib, &["丙"]),
                (24, 30 * mib, &["丁"]),
                (25, 20 * mib, &["戊"]),
            ];
            if let Some((pid, bytes)) = rest {
                web.push((pid, bytes, &["己"]));
            }
            snapshot_for_test(110, 80 * mib, &web)
        };
        let six = rows(Some((26, 5 * mib)));
        let sixth_grew = rows(Some((26, 6 * mib)));
        assert!(!process_content_changed(
            Some(&six),
            &sixth_grew,
            ProcessFilter::Web,
            false,
            ProcessSort::BY_MEMORY
        ));
        assert!(process_content_changed(
            Some(&six),
            &sixth_grew,
            ProcessFilter::Web,
            true,
            ProcessSort::BY_MEMORY
        ));
        assert!(process_content_changed(
            Some(&six),
            &rows(None),
            ProcessFilter::Web,
            false,
            ProcessSort::BY_MEMORY
        ));
    }

    #[test]
    fn bars_are_scaled_by_the_largest_row_whatever_the_order() {
        let mib = MIB_FOR_TEST;
        let snapshot = snapshot_for_test(
            100,
            80 * mib,
            &[(20, 400 * mib, &["大"]), (21, 100 * mib, &["小"])],
        );
        let descending = process_display(&snapshot, ProcessFilter::Web, 5, ProcessSort::BY_MEMORY);
        let ascending = process_display(
            &snapshot,
            ProcessFilter::Web,
            5,
            ProcessSort::BY_MEMORY.clicked(super::super::model::ProcessSortKey::Memory),
        );
        assert_eq!(descending.rows[0].bar, 4096, "最大的一行满格");
        assert_eq!(descending.rows[1].bar, 1024);
        assert_eq!(ascending.rows[0].bar, 1024, "升序时第一行不是满格");
        assert_eq!(ascending.rows[1].bar, 4096);
    }

    #[test]
    fn process_columns_give_names_most_of_the_room_without_crushing_bars() {
        // 数值列不带「· RSS」后缀时是 52pt。
        for (width, label, bar) in [
            (263.0, 95.0, 64.0),
            (280.0, 106.0, 70.0),
            (320.0, 130.0, 86.0),
            (440.0, 190.0, 146.0),
            (519.0, 190.0, 225.0),
            (520.0, 190.0, 226.0),
            (526.0, 190.0, 232.0),
            (1200.0, 260.0, 836.0),
        ] {
            let c = columns(width, 52.0);
            assert!(
                (c.label_width - label).abs() <= 1.5,
                "width={width} {:?}",
                c
            );
            assert!((c.bar_width - bar).abs() <= 1.5, "width={width} {:?}", c);
            // 名称、条形、数值三列不重叠，数值列贴齐内容右缘。
            assert!(c.bar_x >= c.label_x + c.label_width);
            assert!(c.value_x >= c.bar_x + c.bar_width);
            assert!((c.value_x + c.value_width - (width - PAGE_INSET)).abs() < 0.01);
        }
        // 最窄处名称列不比改动前窄；条形 64pt，比改动前的 71pt 短但仍能清楚表达比例。
        assert!(columns(263.0, 52.0).label_width >= 88.0);
        assert!(columns(263.0, 52.0).bar_width >= 60.0);
        // 数值列因「· RSS」变宽时，440pt 下名称文字仍有 170pt 以上。
        assert!(columns(440.0, 85.0).label_width - 10.0 >= 170.0);
    }

    #[test]
    fn process_layout_counts_follow_rows_filter_and_snapshot_presence() {
        let mib = MIB_FOR_TEST;
        let web: Vec<(i32, u64, &[&str])> = vec![
            (21, 60 * mib, &["甲"]),
            (22, 50 * mib, &["乙"]),
            (23, 40 * mib, &["丙"]),
            (24, 30 * mib, &["丁"]),
            (25, 20 * mib, &["戊"]),
            (26, 5 * mib, &["己"]),
        ];
        let snapshot = snapshot_for_test(100, 80 * mib, &web);
        let mut resized = web.clone();
        resized[0].1 += 300 * 1024;
        let same_rows = snapshot_for_test(101, 90 * mib, &resized);
        let five = snapshot_for_test(102, 80 * mib, &web[..5]);

        assert_eq!(
            process_layout_counts_for(Some(&snapshot), ProcessFilter::Web, false),
            (5, true)
        );
        assert_eq!(
            process_layout_counts_for(Some(&snapshot), ProcessFilter::Web, true),
            (6, true)
        );
        assert_eq!(
            process_layout_counts_for(Some(&snapshot), ProcessFilter::All, false),
            (5, true)
        );
        // 数值变了但行数没变：布局不用动。
        assert_eq!(
            process_layout_counts_for(Some(&same_rows), ProcessFilter::Web, false),
            process_layout_counts_for(Some(&snapshot), ProcessFilter::Web, false)
        );
        // 恰好 5 行时不出现展开行。
        assert_eq!(
            process_layout_counts_for(Some(&five), ProcessFilter::Web, false),
            (5, false)
        );
        assert_eq!(
            process_layout_counts_for(None, ProcessFilter::Web, false),
            (0, false)
        );
    }

    #[test]
    fn sort_control_shares_the_title_row_when_it_fits_and_drops_below_otherwise() {
        // 440pt 及以上与筛选控件同处标题行，且不与标题、筛选重叠。
        for width in [440.0, 519.0, 520.0, 526.0, 640.0, 1200.0] {
            let sort = process_sort_geometry(width);
            let filter = process_filter_geometry(width);
            assert!(!sort.second_line, "width={width}");
            let name = sort.cells[1].cell;
            assert!(
                name.origin.x + name.size.width
                    <= filter.hit_left - PROCESS_CONTROL_GROUP_GAP + 0.01,
                "width={width}"
            );
            let title_right = 18.0
                + unsafe {
                    text_size("高占用进程", &NSFont::boldSystemFontOfSize(12.0)).width
                };
            assert!(
                sort.cells[0].cell.origin.x >= title_right + PROCESS_CONTROL_GROUP_GAP,
                "width={width}"
            );
            assert_eq!(process_rows_top(width), SECTION_CONTENT_TOP);
        }
        // 标题右侧放不下时退到第二行，进程行下移一行。
        for width in [263.0, 280.0, 320.0] {
            let sort = process_sort_geometry(width);
            assert!(sort.second_line, "width={width}");
            assert!((sort.cells[0].cell.origin.x - 18.0).abs() < 0.01);
            assert_eq!(
                process_rows_top(width),
                SECTION_CONTENT_TOP + PROCESS_SORT_LINE_H
            );
        }
    }

    #[test]
    fn sort_hits_follow_the_drawn_cells_and_never_overlap_the_filter() {
        let width = 440.0;
        let sort = process_sort_geometry(width);
        for (index, key) in ProcessSortKey::ALL.into_iter().enumerate() {
            let cell = sort.cells[index].cell;
            let center = (
                cell.origin.x + cell.size.width / 2.0,
                cell.origin.y + cell.size.height / 2.0,
            );
            assert_eq!(process_hit(center, width, 5, true), ProcessHit::Sort(key));
        }
        // 排序控件右缘再往右属于筛选控件。
        let filter_left = process_filter_geometry(width).hit_left;
        assert_eq!(
            process_hit((filter_left + 1.0, 18.0), width, 5, true),
            ProcessHit::Filter(ProcessFilter::All)
        );
        // 263pt 时排序控件在第二行：第一行左侧是标题，第二行左侧才是排序。
        assert_eq!(process_hit((18.0, 18.0), 263.0, 5, true), ProcessHit::None);
        let narrow = process_sort_geometry(263.0);
        let cell = narrow.cells[0].cell;
        assert_eq!(
            process_hit((cell.origin.x + 2.0, cell.origin.y + 12.0), 263.0, 5, true),
            ProcessHit::Sort(ProcessSortKey::Memory)
        );
    }

    #[test]
    fn process_title_only_claims_top_consumers_for_memory_descending() {
        let mut state = DashboardState::default();
        state.expanded = false;
        state.sort = ProcessSort::BY_MEMORY;
        assert_eq!(process_title(&state), "高占用进程");
        state.sort = ProcessSort::BY_MEMORY.clicked(ProcessSortKey::Memory);
        assert_eq!(process_title(&state), "进程明细");
        state.sort = ProcessSort::BY_MEMORY;
        state.expanded = true;
        assert_eq!(process_title(&state), "进程明细");
    }

    #[test]
    fn process_display_is_sensitive_to_row_order() {
        let mib = MIB_FOR_TEST;
        let snapshot = snapshot_for_test(
            100,
            80 * mib,
            &[(20, 400 * mib, &["乙"]), (21, 100 * mib, &["甲"])],
        );
        // 同一批进程换了排序就是换了画面。
        let by_memory = process_display(&snapshot, ProcessFilter::Web, 5, ProcessSort::BY_MEMORY);
        let by_name = process_display(&snapshot, ProcessFilter::Web, 5, ProcessSort::BY_NAME);
        assert_eq!(by_memory.rows[0].name, "乙");
        assert_eq!(by_name.rows[0].name, "甲");
        assert_ne!(by_memory, by_name);
    }

    #[test]
    fn opening_always_redraws_everything_while_sampling_only_redraws_changes() {
        let mib = MIB_FOR_TEST;
        let shown = snapshot_for_test(100, 80 * mib, &[(20, 20 * mib, &["标签"])]);
        let same = snapshot_for_test(101, 80 * mib, &[(20, 20 * mib, &["标签"])]);
        let plan = |presented: Option<&StatsSnapshot>, current: Option<&StatsSnapshot>, full| {
            plan_section_redraw(
                presented,
                current,
                ProcessFilter::All,
                false,
                ProcessSort::BY_MEMORY,
                full,
            )
        };
        let everything = RedrawPlan {
            composition: true,
            processes: true,
        };
        let nothing = RedrawPlan {
            composition: false,
            processes: false,
        };
        // 画面上已经是相同内容：打开仍然整幅重绘，常规采样什么都不用重绘。
        assert_eq!(plan(Some(&shown), Some(&same), true), everything);
        assert_eq!(plan(Some(&shown), Some(&same), false), nothing);
        // 首次采样没有旧快照可比。
        assert_eq!(plan(None, Some(&shown), false), everything);
        // 采样失败且没有快照：只有总览需要显示提示。
        assert_eq!(plan(None, None, false), nothing);
        assert_eq!(plan(None, None, true), everything);
    }

    #[test]
    fn shown_rows_and_expander_come_from_one_place() {
        // 4、5 个进程折叠时刚好放得下：不画展开行，口径行也不能给它预留高度。
        for total in [0usize, 1, 4, 5] {
            assert_eq!(
                process_rows_plan(total, false),
                ProcessRowsPlan {
                    shown: total,
                    can_expand: false
                }
            );
        }
        for total in [6usize, 8] {
            assert_eq!(
                process_rows_plan(total, false),
                ProcessRowsPlan {
                    shown: 5,
                    can_expand: true
                }
            );
            assert_eq!(
                process_rows_plan(total, true),
                ProcessRowsPlan {
                    shown: total,
                    can_expand: true
                }
            );
        }
    }

    #[test]
    fn hover_redraws_only_when_the_nearest_sample_changes() {
        let mut state = DashboardState::default();
        for (seconds, mb) in [(0, 100), (10, 110), (20, 125)] {
            state.history.push(TrendSample {
                wall_time: UNIX_EPOCH + Duration::from_secs(seconds),
                total_bytes: mb * MIB_FOR_TEST,
            });
        }
        // 样本落在横轴 0 / 50 / 100 处。
        let chart = NSSize::new(100.0, 50.0);
        assert!(
            state.set_hover_target(chart, Some(5.0)),
            "进入图表：出现读数"
        );
        assert!(
            !state.set_hover_target(chart, Some(20.0)),
            "同一个样本内移动"
        );
        assert_eq!(state.hover_x, Some(20.0), "仍记录最新位置供下次比较");
        assert!(state.set_hover_target(chart, Some(35.0)), "跨到相邻样本");
        assert!(state.set_hover_target(chart, None), "离开图表：清掉读数");
        assert!(!state.set_hover_target(chart, None), "仍在图表外");
        assert_eq!(state.hover_x, None);
    }

    #[test]
    fn hover_target_only_offers_samples_inside_the_selected_range() {
        let mut state = DashboardState::default();
        // 5 分钟前有一个很高的样本，最近 20 秒内是正常值。
        for (seconds, mb) in [(0, 900), (240, 100), (250, 110), (260, 120)] {
            state.history.push(TrendSample {
                wall_time: UNIX_EPOCH + Duration::from_secs(seconds),
                total_bytes: mb * MIB_FOR_TEST,
            });
        }
        let chart = NSSize::new(100.0, 50.0);
        let at_left_edge = |state: &DashboardState| {
            hover_target(&state.history, state.trend_range, chart, Some(0.0))
                .map(|sample| sample.total_bytes)
        };
        // 1 分钟档：横轴最左端是窗口内最早的样本，不是 5 分钟前的 900 MB。
        state.set_trend_range(TrendRange::OneMinute);
        assert_eq!(at_left_edge(&state), Some(100 * MIB_FOR_TEST));
        // 切到 5 分钟档：同一位置命中旧样本。
        state.set_trend_range(TrendRange::FiveMinutes);
        assert_eq!(at_left_edge(&state), Some(900 * MIB_FOR_TEST));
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
        for width in [
            263.0, 280.0, 320.0, 440.0, 519.0, 520.0, 526.0, 640.0, 1200.0,
        ] {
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
            let row = process_row_geometry(440.0, index);
            let center_y =
                process_rows_top(440.0) + index as f64 * PROCESS_ROW_H + PROCESS_ROW_H / 2.0;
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

    fn fixture_snapshot(seconds: f64, growth_mb: u64, pressure: Option<i32>) -> StatsSnapshot {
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
            wall_time: UNIX_EPOCH + Duration::from_secs_f64(FIXTURE_EPOCH as f64 + seconds),
            kernel_total,
            pages_total,
            processes,
            pressure,
            memory_source: MemorySourceSummary::Mixed,
        }
    }

    fn points_in_range(state: &DashboardState, range: TrendRange) -> usize {
        let geometry = geometry(&state.history, range, 100.0, 50.0).unwrap();
        assert_eq!(geometry.segments.len(), 1);
        geometry.segments[0].points.len()
    }

    /// 可见采样满密度：按真实轮询节拍每 2.1 秒一点铺到 308.7 秒，
    /// 其中最早的 5 点已被 5 分钟上限淘汰，留下 143 点，三个档位都已积满。
    /// 叠加 40 秒周期的起伏，让三个档位的曲线明显不同。
    fn full_state(pressure: Option<i32>) -> DashboardState {
        let mut state = DashboardState::default();
        for index in 0..=147u64 {
            let seconds = index as f64 * 2.1;
            let wave = (seconds * std::f64::consts::TAU / 40.0).sin() * 12.0;
            state.accept(fixture_snapshot(
                seconds,
                (index as f64 + wave).round() as u64,
                pressure,
            ));
        }
        assert_eq!(state.history.len(), 143);
        assert_eq!(points_in_range(&state, TrendRange::OneMinute), 29);
        assert_eq!(
            state.history.summary(state.trend_range).unwrap().baseline,
            Baseline::FullWindow
        );
        // 窗口内最早样本落在起点之后，预览必须覆盖折线左端的接点。
        let chart = geometry(&state.history, state.trend_range, 100.0, 50.0).unwrap();
        assert!(chart.segments[0].points[0].x > 0.0);
        assert!(chart.lead_in.is_some());
        state
    }

    fn single_state() -> DashboardState {
        let mut state = DashboardState::default();
        state.accept(fixture_snapshot(600.0, 80, Some(1)));
        state
    }

    /// 40 秒断线两侧各留两个点，整段落在默认 1 分钟档内。
    fn gap_state() -> DashboardState {
        let mut state = DashboardState::default();
        for (seconds, growth) in [(0.0, 0), (10.0, 20), (50.0, 50), (60.0, 40)] {
            state.accept(fixture_snapshot(seconds, growth, Some(1)));
        }
        assert_eq!(state.history.len(), 4);
        let geometry = geometry(&state.history, state.trend_range, 100.0, 50.0).unwrap();
        assert_eq!(geometry.segments.len(), 2);
        state
    }

    fn filter_empty_state() -> DashboardState {
        let mut snapshot = fixture_snapshot(600.0, 80, Some(1));
        snapshot
            .processes
            .retain(|process| process.category == ProcessCategory::Kernel);
        snapshot.pages_total = 0;
        snapshot.memory_source = MemorySourceSummary::Actual;
        let mut state = DashboardState::default();
        state.filter = ProcessFilter::Web;
        state.accept(snapshot);
        assert!(visible_processes(
            state.snapshot.as_ref().unwrap(),
            ProcessFilter::Web,
            ProcessSort::BY_MEMORY
        )
        .is_empty());
        state
    }

    fn web_expanded_state() -> DashboardState {
        let mut state = full_state(Some(1));
        state.set_filter(ProcessFilter::Web);
        state.toggle_expanded();
        assert!(state.expanded);
        assert_eq!(
            visible_processes(
                state.snapshot.as_ref().unwrap(),
                ProcessFilter::Web,
                ProcessSort::BY_MEMORY
            )
            .len(),
            4
        );
        state
    }

    fn trend_hover_state() -> DashboardState {
        let mut state = full_state(Some(1));
        let bounds = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(440.0, 205.0));
        let chart = trend_chart_rect(bounds);
        let hover_x = chart.size.width * 0.58;
        let chart_geometry = geometry(
            &state.history,
            state.trend_range,
            chart.size.width,
            chart.size.height,
        )
        .unwrap();
        assert!(nearest(&chart_geometry, hover_x).is_some());
        state.set_hover_x(Some(hover_x));
        state
    }

    fn ranged_state(range: TrendRange) -> DashboardState {
        let mut state = full_state(Some(1));
        state.set_trend_range(range);
        let expected = match range {
            TrendRange::OneMinute => 29,
            TrendRange::ThreeMinutes => 86,
            TrendRange::FiveMinutes => 143,
        };
        assert_eq!(points_in_range(&state, range), expected);
        assert_eq!(
            state.history.summary(range).unwrap().baseline,
            Baseline::FullWindow
        );
        state
    }

    fn sorted_state(sort: ProcessSort) -> DashboardState {
        let mut state = full_state(Some(1));
        state.set_sort(sort);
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

    /// 进程区底部与分隔线之间必须是空白。渲染时如果给口径行多留或少留了高度
    /// （例如与布局对「是否显示展开行」的判断不一致），文字会先挤到这里。
    /// 进程区是最后一个区段，溢出的内容不会被后面区段的背景盖掉。
    unsafe fn assert_process_section_bottom_is_clear(
        representation: &NSBitmapImageRep,
        section: NSRect,
        document: NSRect,
        label: &str,
    ) {
        let scale = representation.pixelsWide() as f64 / document.size.width;
        let bottom = section.origin.y + section.size.height;
        // 分隔线占区段最后一像素：它上方 2～8pt，以及图内时它下方 1～6pt，
        // 都应是空白。
        let offsets = [
            -8.0, -6.0, -4.0, -3.0, -2.5, -2.0, -1.75, -1.5, 1.5, 3.0, 4.5, 6.0,
        ];
        for offset in offsets {
            let y = ((bottom + offset) * scale) as isize;
            if y < 0 || y >= representation.pixelsHigh() {
                continue;
            }
            let mut x = 0;
            while x < representation.pixelsWide() {
                let color = representation.colorAtX_y(x, y).expect("像素");
                assert!(
                    color.redComponent() >= 0.97,
                    "{label}: 进程区底部 {offset:+.1}pt 处（x={}）有内容，文字溢出了区段",
                    x as f64 / scale
                );
                x += 2;
            }
        }
    }

    unsafe fn render_fixture(
        mtm: MainThreadMarker,
        requested_width: f64,
        state: DashboardState,
        path: &str,
        persistent_scroller: bool,
    ) {
        super::super::with_cur(|p| *p.stats.borrow_mut() = state);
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
        assert_process_section_bottom_is_clear(
            &representation,
            content.processes.frame(),
            bounds,
            path,
        );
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
            // 320pt 是抽屉能拖到的最小宽度。
            for width in [280.0, 320.0, 440.0, 519.0, 520.0, 526.0, 640.0, 1200.0] {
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
                ("range-1", ranged_state(TrendRange::OneMinute)),
                ("range-3", ranged_state(TrendRange::ThreeMinutes)),
                ("range-5", ranged_state(TrendRange::FiveMinutes)),
                ("pressure-warning", full_state(Some(2))),
                ("pressure-critical", full_state(Some(4))),
                ("pressure-unavailable", full_state(None)),
                ("sort-name", sorted_state(ProcessSort::BY_NAME)),
                (
                    "sort-memory-ascending",
                    sorted_state(ProcessSort::BY_MEMORY.clicked(ProcessSortKey::Memory)),
                ),
            ] {
                let path = format!("/tmp/lite-stats-440-{suffix}.png");
                render_fixture(mtm, 440.0, state, &path, false);
            }
        });
    }
}
