//! 状态面板的绘制与交互：总览、趋势、构成、进程排行四个区段自上而下排成一页，比抽屉高时整页滚动。
//! 布局规则、命中判定、按显示内容判断要不要重绘，和 macOS 版是同一份。
//! 两处平台上的换算：macOS 版的字是按基线定位的，这里的画布按文字行顶边定位（[`text_baseline`]）；
//! 四个区段画在同一个窗口里，「重绘某个区段」在这边都是重画整块浮层，计数照旧留给自检。

use super::chart::{
    bar_fraction, composition_parts, geometry, nearest, Baseline, ChartGeometry, ChartPoint,
    TrendHistory, TrendRange, TrendSample, TrendSummary,
};
use super::model::{
    visible_processes, DashboardState, ProcessFilter, ProcessFlavor, ProcessSort, ProcessSortKey,
    StatsSnapshot,
};
use super::STATS;
use crate::drawer::{Msg, Panel, Rect};
use crate::gfx::{self, Canvas, Font, Painter};
use crate::scroll::Scroll;
use crate::win::Scale;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::RangeInclusive;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};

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
const PROCESS_FOOTER_TEXT: &str = "口径：各进程的专用提交（任务管理器「提交大小」）；页面进程按它渲染的标签命名";
/// 排版用的矩形（逻辑像素）：区段、图表、格子都用它，和 macOS 版的 NSRect 一一对应
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Frame {
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Frame { x, y, w, h }
    }

    pub fn right(&self) -> f64 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f64 {
        self.y + self.h
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && x <= self.right() && y >= self.y && y <= self.bottom()
    }
}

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

thread_local! {
    /// 量字时用的缩放：每个主窗口记自己的值，没设过按 1 倍算
    static SCALES: RefCell<HashMap<isize, f32>> = RefCell::new(HashMap::new());
}

fn current_scale() -> f32 {
    SCALES.with(|scales| scales.borrow().get(&crate::window::context_id()).copied().unwrap_or(1.0))
}

fn set_scale(scale: f32) {
    SCALES.with(|scales| {
        scales.borrow_mut().insert(crate::window::context_id(), scale);
    });
}

/// 这边画字用的字号（逻辑像素）：在 macOS 版的字号上各放大两档。
/// Windows 上常见的 100% 缩放的 1080p 屏点距大，那边的 9～11 号汉字在这种屏上糊成一团，看不清。
/// 取整数：GDI+ 的 ClearType 在整数字号上最锐。排版用的常量照旧按 macOS 版的字号写，到这里才换
fn sized(px: f64) -> f64 {
    match px as u32 {
        9 => 11.0,
        10 => 12.0,
        11 => 13.0,
        12 => 14.0,
        26 => 30.0,
        27 => 31.0,
        _ => px,
    }
}

fn font(px: f64, bold: bool, scale: f32) -> Font {
    let px = sized(px) as f32 * scale;
    if bold {
        Font::bold(px)
    } else {
        Font::ui(px)
    }
}

/// 文字宽度（逻辑像素）
fn measure(text: &str, px: f64, bold: bool) -> f64 {
    let scale = current_scale();
    gfx::text_width(text, font(px, bold, scale)) as f64 / scale as f64
}

/// 字的升部（逻辑像素）：基线离文字行顶边多远
fn ascent(px: f64, bold: bool) -> f64 {
    let scale = current_scale();
    gfx::ascent(font(px, bold, scale)) as f64 / scale as f64
}

fn descent(px: f64, bold: bool) -> f64 {
    let scale = current_scale();
    gfx::descent(font(px, bold, scale)) as f64 / scale as f64
}

/// 标题栏文字控件在两种字重下的较大宽度：选中加粗后标签不位移。
fn widest_text_width(text: &str) -> f64 {
    measure(text, HEADER_CONTROL_FONT_SIZE, false)
        .max(measure(text, HEADER_CONTROL_FONT_SIZE, true))
}

#[derive(Clone, Copy, Debug)]
struct TrendRangeSegment {
    range: TrendRange,
    /// 紧贴标签文字的格子；末项右缘即内容右缘。
    cell: Frame,
}

fn trend_range_label(range: TrendRange) -> &'static str {
    match range {
        TrendRange::OneMinute => "1 分钟",
        TrendRange::ThreeMinutes => "3 分钟",
        TrendRange::FiveMinutes => "5 分钟",
    }
}

fn trend_range_label_widths() -> [f64; 3] {
    let mut widths = [0.0; 3];
    for (slot, range) in widths.iter_mut().zip(TrendRange::ALL) {
        *slot = widest_text_width(trend_range_label(range));
    }
    widths
}

fn trend_range_segments(width: f64) -> [TrendRangeSegment; 3] {
    let [first, second, third] = trend_range_label_widths();
    // 从右向左排开，末项文字贴齐内容右缘。
    let third_x = content_grid(width).right - third;
    let second_x = third_x - TREND_RANGE_GAP - second;
    let first_x = second_x - TREND_RANGE_GAP - first;
    let cell = |range: TrendRange, x: f64, label_width: f64| TrendRangeSegment {
        range,
        cell: Frame::new(x, HEADER_CONTROL_TOP, label_width, HEADER_CONTROL_HEIGHT),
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
    let center = |segment: TrendRangeSegment| segment.cell.x + segment.cell.w / 2.0;
    let distance = |segment: TrendRangeSegment| (x - center(segment)).abs();
    let first_left = segments[0].cell.x - TREND_RANGE_GAP / 2.0;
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
        ProcessFilter::Kernel => "共享",
        ProcessFilter::Web => "网页",
    }
}

fn process_filter_geometry(width: f64) -> ProcessFilterGeometry {
    let label_width = [
        ProcessFilter::All,
        ProcessFilter::Kernel,
        ProcessFilter::Web,
    ]
    .map(|filter| widest_text_width(process_filter_label(filter)))
    .into_iter()
    .max_by(f64::total_cmp)
    .unwrap();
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

/// 排序控件用到的几项字体度量。
struct ProcessSortMetrics {
    /// 依次是内存、名称的格子宽：取该项所有可能文字（带不带箭头、两种字重）
    /// 的最大值，切换排序或方向时文字不位移。
    cells: [f64; 2],
    separator_width: f64,
    /// 较宽的那个标题，用来判断标题行放不放得下。
    title_width: f64,
}

fn process_sort_metrics() -> ProcessSortMetrics {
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
        separator_width: measure("/", 9.0, false),
        title_width: measure("高占用进程", 12.0, true),
    }
}

#[derive(Clone, Copy, Debug)]
struct ProcessSortCell {
    key: ProcessSortKey,
    /// 紧贴文字的格子。
    cell: Frame,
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
        cell: Frame::new(x, top, label_width, HEADER_CONTROL_HEIGHT),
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

/// 四个区段依次是总览、趋势、构成、进程，自上而下接着排。
/// 进程区的高度只取决于显示行数和能否展开；没有快照时按空状态排版（行数 0）
pub fn section_frames(width: f64, row_count: usize, can_expand: bool) -> [Frame; 4] {
    let mode = LayoutMode::for_width(width);
    let summary_h = summary_height(mode);
    let trend_h = trend_height(mode);
    let composition_h = composition_height(mode);
    let process_h = process_height(width, row_count, can_expand);
    [
        Frame::new(0.0, 0.0, width, summary_h),
        Frame::new(0.0, summary_h, width, trend_h),
        Frame::new(0.0, summary_h + trend_h, width, composition_h),
        Frame::new(0.0, summary_h + trend_h + composition_h, width, process_h),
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
    chart: Frame,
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
        chart: Frame::new(
            TREND_CHART_X,
            SECTION_CONTENT_TOP,
            chart_right - TREND_CHART_X,
            TREND_CHART_HEIGHT,
        ),
        axis_tick_right: TREND_CHART_X - 8.0,
        axis_baseline: TREND_AXIS_BASELINE,
    }
}

fn trend_chart_rect(width: f64) -> Frame {
    trend_layout(width).chart
}

/// 鼠标在趋势区的 (x, y)，落在图表里时返回它相对图表左端的横坐标
fn trend_hover_x(point: (f64, f64), width: f64) -> Option<f64> {
    let chart = trend_chart_rect(width);
    let (x, y) = point;
    chart.contains(x, y).then_some(x - chart.x)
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
    bar: Frame,
    legend: [LegendGeometry; 2],
}

/// 基线落在 `baseline` 的 11 号字，视觉中心在哪（字框从「基线 − 升部」到「基线 + 降部」）
fn visual_center_for_baseline(baseline: f64) -> f64 {
    baseline - (ascent(11.0, false) - descent(11.0, false)) / 2.0
}

fn composition_layout(width: f64) -> CompositionLayout {
    let content = content_grid(width);
    let mode = LayoutMode::for_width(width);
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
                center_y: visual_center_for_baseline(baseline),
            }
        });
        let legend_center = (legend[0].center_y + legend[1].center_y) / 2.0;
        CompositionLayout {
            bar: Frame::new(
                content.left,
                legend_center - 5.0,
                midpoint - COLUMN_GAP / 2.0 - content.left,
                10.0,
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
                center_y: visual_center_for_baseline(COMPOSITION_NARROW_LABEL_BASELINE),
            }
        });
        CompositionLayout {
            bar: Frame::new(content.left, SECTION_CONTENT_TOP + 2.0, content.right - content.left, 10.0),
            legend,
        }
    }
}

fn composition_labels(parts: [f64; 2]) -> [String; 2] {
    [
        format!("共享进程  {:.0}%", parts[0] * 100.0),
        format!("网页进程  {:.0}%", parts[1] * 100.0),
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
// ---- 配色（沿用 macOS 版的灰阶和系统色）----

const WHITE: gfx::Color = gfx::rgb(0xFF, 0xFF, 0xFF);
/// 壳自己的进程、趋势线、选中的控件
const BLUE: gfx::Color = crate::drawer::ACCENT;
/// 页面进程
const WEB: gfx::Color = gfx::rgb(0x3F, 0xC7, 0xE0);
/// 页面引擎的主进程
const PURPLE: gfx::Color = gfx::rgb(0xAF, 0x52, 0xDE);
const INDIGO: gfx::Color = gfx::rgb(0x58, 0x56, 0xD6);
const SYSTEM_GRAY: gfx::Color = gfx::rgb(0x8E, 0x8E, 0x93);
const GREEN: gfx::Color = gfx::rgb(0x34, 0xC7, 0x59);
const ORANGE: gfx::Color = gfx::rgb(0xFF, 0x95, 0x00);
const RED: gfx::Color = gfx::rgb(0xFF, 0x3B, 0x30);

fn gray(value: f64) -> gfx::Color {
    let v = (value * 255.0).round() as u8;
    gfx::rgb(v, v, v)
}

/// 内存读数的口径，总览里跟在合计旁边
const SOURCE_TEXT: &str = "专用提交";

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

fn pressure_color(style: PressureStyle) -> gfx::Color {
    match style {
        PressureStyle::Normal => GREEN,
        PressureStyle::Warning => ORANGE,
        PressureStyle::Critical => RED,
        PressureStyle::Unavailable => gray(0.46),
    }
}

fn delta_label(range: TrendRange, baseline: Baseline) -> String {
    match baseline {
        Baseline::RecordStart => "较记录开始".into(),
        Baseline::FullWindow => format!("近 {} 分钟净变化", range.duration().as_secs() / 60),
    }
}

fn delta_short_label(range: TrendRange, baseline: Baseline) -> String {
    match baseline {
        Baseline::RecordStart => "较记录开始".into(),
        Baseline::FullWindow => format!("{} 分钟净变化", range.duration().as_secs() / 60),
    }
}

fn clock_text(time: SystemTime) -> String {
    let secs = time.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    // FILETIME：1601 年起，100 纳秒一格
    let ticks = (secs as i64 + 11_644_473_600) * 10_000_000;
    let file = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        let _ = FileTimeToSystemTime(&file, &mut utc);
        let _ = SystemTimeToTzSpecificLocalTime(None, &utc, &mut local);
    }
    format!("{:02}:{:02}:{:02}", local.wHour, local.wMinute, local.wSecond)
}

fn trend_hover_readout(point: ChartPoint) -> String {
    format!(
        "{}  {}",
        clock_text(point.sample.wall_time),
        fmt_bytes(point.sample.total_bytes)
    )
}

fn process_color(flavor: ProcessFlavor) -> gfx::Color {
    match flavor {
        ProcessFlavor::Shell => BLUE,
        ProcessFlavor::Browser => PURPLE,
        ProcessFlavor::Gpu => INDIGO,
        ProcessFlavor::Utility | ProcessFlavor::SandboxHelper => SYSTEM_GRAY,
        ProcessFlavor::Web => WEB,
    }
}

// ---- 按基线写字 ----
//
// macOS 版的排版全部以文字基线为锚点；这里的画布按文字行顶边定位，差一个升部。

/// 写在 (x, baseline)
fn text_baseline(
    p: &Painter,
    text: &str,
    x: f64,
    baseline: f64,
    px: f64,
    bold: bool,
    color: gfx::Color,
) {
    p.text(text, x as f32, (baseline - ascent(px, bold)) as f32, sized(px) as f32, bold, color);
}

/// 写在 (x, baseline)，限宽：太宽就截断加省略号
fn text_rect_baseline(
    p: &Painter,
    text: &str,
    x: f64,
    baseline: f64,
    width: f64,
    px: f64,
    bold: bool,
    color: gfx::Color,
) {
    let text = p.ellipsis(text, width.max(0.0) as f32, sized(px) as f32);
    text_baseline(p, &text, x, baseline, px, bold, color);
}

/// 右缘贴着 `right`
fn text_right_baseline(
    p: &Painter,
    text: &str,
    right: f64,
    baseline: f64,
    px: f64,
    bold: bool,
    color: gfx::Color,
) {
    let width = measure(text, px, bold);
    text_baseline(p, text, right - width, baseline, px, bold, color);
}

/// 中心在 `center`
fn text_center_baseline(
    p: &Painter,
    text: &str,
    center: f64,
    baseline: f64,
    px: f64,
    bold: bool,
    color: gfx::Color,
) {
    let width = measure(text, px, bold);
    text_baseline(p, text, center - width / 2.0, baseline, px, bold, color);
}

/// 以 `center_y` 为视觉中心写一行字（字框上下居中）
fn text_centered(p: &Painter, text: &str, x: f64, center_y: f64, px: f64, bold: bool, color: gfx::Color) {
    let baseline = baseline_for_visual_center(px, bold, center_y);
    text_baseline(p, text, x, baseline, px, bold, color);
}
/// 以 `center_y` 为视觉中心的一行字，基线该落在哪：字框（升部 + 降部）对准中心
fn baseline_for_visual_center(px: f64, bold: bool, center: f64) -> f64 {
    center + (ascent(px, bold) - descent(px, bold)) / 2.0
}

fn emphasized_trend_endpoint(geometry: &ChartGeometry) -> Option<ChartPoint> {
    let last_segment = geometry.segments.last()?;
    if last_segment.points.len() < 2 {
        return None;
    }
    last_segment.points.last().copied()
}

/// 区段的底色和底边那条分隔线
fn render_background(p: &Painter, frame: Frame) {
    p.fill((frame.x as f32, frame.y as f32, frame.w as f32, frame.h as f32), WHITE);
    p.hline(frame.x as f32, (frame.bottom() - 1.0) as f32, frame.w as f32, gray(0.90));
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

fn render_summary(p: &Painter, frame: Frame, view: ViewState) {
    render_background(p, frame);
    STATS.with(|slot| {
        let state = slot.borrow();
        let width = frame.w;
        let mode = LayoutMode::for_width(width);
        let content = content_grid(width);
        let title = section_title_geometry(width);
        let dark = gray(0.12);
        let secondary = gray(0.42);
        text_baseline(p, "浏览器总占用", title.left, title.baseline, 12.0, true, dark);
        let notice = summary_notice(&state);
        let Some(snapshot) = state.snapshot.as_ref() else {
            text_baseline(
                p,
                notice.unwrap_or("正在读取进程数据"),
                content.left,
                SUMMARY_PRIMARY_BASELINE,
                14.0,
                false,
                secondary,
            );
            return;
        };
        let updated = summary_update_text(&state).expect("有快照时必须存在更新时间");
        let updated_width = measure(&updated, 9.0, false);
        text_right_baseline(p, &updated, content.right, SUMMARY_AUX_BASELINE, 9.0, false, secondary);
        if let Some(notice) = notice {
            text_rect_baseline(
                p,
                notice,
                content.left,
                SUMMARY_AUX_BASELINE,
                content.right - content.left - updated_width - 8.0,
                9.0,
                false,
                ORANGE,
            );
        }
        let total = fmt_bytes(snapshot.total_bytes());
        let summary = state.history.summary(view.trend_range);
        let delta = summary_delta_text(view.trend_range, summary);
        let pressure = format!("系统压力  {}", pressure_text(snapshot.pressure));
        let pressure_color = pressure_color(pressure_style(snapshot.pressure));
        if mode.is_wide() {
            text_baseline(p, &total, content.left, SUMMARY_PRIMARY_BASELINE, 27.0, true, dark);
            text_right_baseline(p, SOURCE_TEXT, content.right, SUMMARY_PRIMARY_BASELINE, 11.0, false, secondary);
            text_baseline(p, &delta, content.left, SUMMARY_SECONDARY_BASELINE, 11.0, false, secondary);
            text_right_baseline(p, &pressure, content.right, SUMMARY_SECONDARY_BASELINE, 11.0, false, pressure_color);
        } else {
            text_baseline(p, &total, content.left, SUMMARY_PRIMARY_BASELINE, 26.0, true, dark);
            text_baseline(p, &delta, content.left, SUMMARY_SECONDARY_BASELINE, 11.0, false, secondary);
            text_baseline(p, SOURCE_TEXT, content.left, SUMMARY_NARROW_META_BASELINE, 10.0, false, secondary);
            text_right_baseline(p, &pressure, content.right, SUMMARY_NARROW_META_BASELINE, 10.0, false, pressure_color);
        }
    });
}

fn render_trend(p: &Painter, frame: Frame, view: ViewState) {
    render_background(p, frame);
    STATS.with(|slot| {
        let state = slot.borrow();
        let width = frame.w;
        let mode = LayoutMode::for_width(width);
        let layout = trend_layout(width);
        let chart = trend_chart_rect(width);
        let title = section_title_geometry(width);
        let dark = gray(0.12);
        let secondary = gray(0.46);
        let chart_geometry = geometry(&state.history, view.trend_range, chart.w, chart.h);
        let full_window = state
            .history
            .summary(view.trend_range)
            .is_some_and(|s| s.baseline == Baseline::FullWindow);
        text_baseline(p, "内存趋势", title.left, title.baseline, 12.0, true, dark);
        for segment in trend_range_segments(width) {
            let selected = segment.range == view.trend_range;
            let color = if selected { BLUE } else { gray(0.46) };
            text_center_baseline(
                p,
                trend_range_label(segment.range),
                segment.cell.x + segment.cell.w / 2.0,
                title.baseline,
                HEADER_CONTROL_FONT_SIZE,
                selected,
                color,
            );
            if selected {
                // 下划线与标签文字等宽，不越过内容右缘。
                let y = title.baseline + 4.0;
                p.fill((segment.cell.x as f32, y as f32, segment.cell.w as f32, 1.0), color);
            }
        }
        if let Some(g) = chart_geometry.as_ref() {
            let use_gb = g.scale.max_bytes >= 1 << 30;
            let tick_labels = format_axis_ticks(g.scale.ticks, use_gb);
            let range = (g.scale.max_bytes - g.scale.min_bytes) as f64;
            for (tick, label) in g.scale.ticks.into_iter().zip(tick_labels) {
                let fraction = tick.saturating_sub(g.scale.min_bytes) as f64 / range;
                let y = chart.y + chart.h - fraction * chart.h;
                p.line(chart.x as f32, y as f32, (chart.x + chart.w) as f32, y as f32, 0.6, gray(0.90));
                text_right_baseline(
                    p,
                    &label,
                    layout.axis_tick_right,
                    baseline_for_visual_center(9.0, false, y),
                    9.0,
                    false,
                    secondary,
                );
            }
            // 满窗口时第一段折线从横轴左端的接点画起，曲线不留空隙。
            for (index, segment) in g.segments.iter().enumerate() {
                let lead = if index == 0 { g.lead_in } else { None };
                if segment.points.len() == 1 && lead.is_none() {
                    let only = segment.points[0];
                    p.fill_circle((chart.x + only.x) as f32, (chart.y + only.y) as f32, 3.0, BLUE);
                    continue;
                }
                let mut points: Vec<(f32, f32)> = Vec::new();
                if let Some(lead) = lead {
                    points.push(((chart.x + lead.x) as f32, (chart.y + lead.y) as f32));
                } else {
                    points.push(((chart.x + segment.points[0].x) as f32, (chart.y + segment.points[0].y) as f32));
                }
                let rest = if lead.is_some() { &segment.points[..] } else { &segment.points[1..] };
                points.extend(
                    rest.iter()
                        .map(|point| ((chart.x + point.x) as f32, (chart.y + point.y) as f32)),
                );
                p.polyline(&points, 2.0, BLUE);
            }
            if let Some(point) = emphasized_trend_endpoint(g) {
                p.fill_circle((chart.x + point.x) as f32, (chart.y + point.y) as f32, 4.0, BLUE);
            }

            let (left, middle, right) = if full_window {
                match view.trend_range {
                    TrendRange::OneMinute => {
                        ("1 分钟前".to_string(), "30 秒前".to_string(), "现在".to_string())
                    }
                    TrendRange::ThreeMinutes => (
                        "3 分钟前".to_string(),
                        "1 分 30 秒前".to_string(),
                        "现在".to_string(),
                    ),
                    TrendRange::FiveMinutes => {
                        ("5 分钟前".to_string(), "2 分 30 秒前".to_string(), "现在".to_string())
                    }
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
            text_baseline(p, &left, chart.x, layout.axis_baseline, 9.0, false, secondary);
            text_center_baseline(
                p,
                &middle,
                chart.x + chart.w / 2.0,
                layout.axis_baseline,
                9.0,
                false,
                secondary,
            );
            text_right_baseline(
                p,
                &right,
                chart.x + chart.w,
                layout.axis_baseline,
                9.0,
                false,
                secondary,
            );
            if let Some(point) = view.hover_x.and_then(|x| nearest(g, x)) {
                let x = chart.x + point.x;
                p.line(x as f32, chart.y as f32, x as f32, (chart.y + chart.h) as f32, 1.0, gray(0.35));

                let readout = trend_hover_readout(point);
                let readout_width = measure(&readout, 10.0, false);
                let right_limit =
                    (chart.x + chart.w - readout_width).max(chart.x);
                let readout_x = (x - readout_width / 2.0).clamp(chart.x, right_limit);
                let baseline = chart.y + 14.0;
                let top = baseline - ascent(10.0, false) - 2.0;
                p.fill(
                    (
                        (readout_x - 4.0) as f32,
                        top as f32,
                        (readout_width + 8.0) as f32,
                        (ascent(10.0, false) + descent(10.0, false) + 4.0) as f32,
                    ),
                    WHITE,
                );
                text_baseline(p, &readout, readout_x, baseline, 10.0, false, gray(0.16));
            }
        } else {
            text_rect_baseline(
                p,
                &format!(
                    "积累样本后显示 {} 分钟趋势",
                    view.trend_range.duration().as_secs() / 60
                ),
                chart.x,
                SECTION_CONTENT_TOP + 48.0,
                chart.w,
                11.0,
                false,
                secondary,
            );
        }

        if let Some(summary) = state.history.summary(view.trend_range) {
            render_trend_stats(p, width, mode, view.trend_range, summary);
        }
    });
}

fn render_trend_stats(p: &Painter, width: f64, mode: LayoutMode, range: TrendRange, summary: TrendSummary) {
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
            text_baseline(p, labels[index], stats.left, baseline, 10.0, false, gray(0.46));
            text_right_baseline(p, &values[index], stats.right, baseline, 11.0, false, gray(0.16));
        }
    } else {
        for (index, (left, right)) in narrow_trend_stat_columns(width).into_iter().enumerate() {
            let available = narrow_trend_stat_value_width(left, right);
            text_rect_baseline(
                p,
                labels[index],
                left,
                TREND_NARROW_LABEL_BASELINE,
                available,
                10.0,
                false,
                gray(0.46),
            );
            text_rect_baseline(
                p,
                &values[index],
                left,
                TREND_NARROW_VALUE_BASELINE,
                available,
                11.0,
                false,
                gray(0.16),
            );
        }
    }
}

fn draw_composition_bar(p: &Painter, rect: Frame, parts: [f64; 2], kernel: gfx::Color, pages: gfx::Color) {
    p.fill((rect.x as f32, rect.y as f32, rect.w as f32, rect.h as f32), gray(0.93));
    p.fill(
        (rect.x as f32, rect.y as f32, (rect.w * parts[0]) as f32, rect.h as f32),
        kernel,
    );
    p.fill(
        ((rect.x + rect.w * parts[0]) as f32, rect.y as f32, (rect.w * parts[1]) as f32, rect.h as f32),
        pages,
    );
}
// ============ 按显示内容判断是否重绘 ============
//
// 进程内存几乎每次采样都有字节级波动，按原始字节比较等于每次都重绘。
// 这里只比较真正画到屏幕上的内容：数值按显示精度，条形按条宽的 1/4096
// （远小于一个像素）。字节级抖动不触发重绘，任何看得见的变化都一定会重绘。
// Windows 这边重绘是整块浮层一起画，这套判断决定的是「算不算一次重绘」。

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
    pid: u32,
    flavor: ProcessFlavor,
    name: String,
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

/// 进程区画几行、要不要画展开行。渲染、布局、命中都从这里取：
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
    chart: (f64, f64),
    hover_x: Option<f64>,
) -> Option<TrendSample> {
    hover_x
        .and_then(|x| {
            geometry(history, range, chart.0, chart.1)
                .and_then(|chart_geometry| nearest(&chart_geometry, x))
        })
        .map(|point| point.sample)
}

/// 一个主窗口自己的状态面板交互状态。采样快照和趋势历史仍在共享 STATS 里。
#[derive(Clone, Copy, Debug)]
struct ViewState {
    trend_range: TrendRange,
    filter: ProcessFilter,
    sort: ProcessSort,
    expanded: bool,
    hover_x: Option<f64>,
}

impl Default for ViewState {
    fn default() -> Self {
        Self {
            trend_range: TrendRange::OneMinute,
            filter: ProcessFilter::default(),
            sort: ProcessSort::default(),
            expanded: false,
            hover_x: None,
        }
    }
}

impl From<&DashboardState> for ViewState {
    /// 离屏预览沿用测试夹具里的交互状态；运行时各窗口由 Default 独立开始
    fn from(state: &DashboardState) -> Self {
        Self {
            trend_range: state.trend_range,
            filter: state.filter,
            sort: state.sort,
            expanded: state.expanded,
            hover_x: state.hover_x,
        }
    }
}

impl ViewState {
    fn set_trend_range(&mut self, range: TrendRange) {
        self.trend_range = range;
    }

    fn set_filter(&mut self, filter: ProcessFilter) {
        self.filter = filter;
        self.expanded = false;
    }

    fn set_sort(&mut self, sort: ProcessSort) {
        self.sort = sort;
    }

    fn toggle_expanded(&mut self) {
        self.expanded = !self.expanded;
    }

    /// 记录新的悬停位置，返回读数目标是否变化；没变就不必重绘。
    fn set_hover_target(&mut self, history: &TrendHistory, chart: (f64, f64), hover_x: Option<f64>) -> bool {
        let target = |x| hover_target(history, self.trend_range, chart, x);
        let changed = target(self.hover_x) != target(hover_x);
        self.hover_x = hover_x;
        changed
    }
}

fn render_composition(p: &Painter, frame: Frame) {
    render_background(p, frame);
    STATS.with(|slot| {
        let state = slot.borrow();
        let width = frame.w;
        let mode = LayoutMode::for_width(width);
        let content = content_grid(width);
        let title = section_title_geometry(width);
        let dark = gray(0.12);
        let secondary = gray(0.42);
        text_baseline(p, "当前构成", title.left, title.baseline, 12.0, true, dark);
        let Some(snapshot) = state.snapshot.as_ref() else {
            text_right_baseline(p, "合计  —", title.right, title.baseline, 10.0, false, secondary);
            text_baseline(
                p,
                "正在读取进程数据",
                content.left,
                SUMMARY_PRIMARY_BASELINE,
                11.0,
                false,
                secondary,
            );
            return;
        };
        text_right_baseline(
            p,
            &format!("合计  {}", fmt_bytes(snapshot.total_bytes())),
            title.right,
            title.baseline,
            10.0,
            false,
            secondary,
        );
        let parts = composition_parts(snapshot.kernel_total, snapshot.pages_total);
        let labels = composition_labels(parts);
        let values = [
            fmt_bytes(snapshot.kernel_total),
            fmt_bytes(snapshot.pages_total),
        ];
        let colors = [BLUE, WEB];
        let layout = composition_layout(width);
        draw_composition_bar(p, layout.bar, parts, colors[0], colors[1]);
        for index in 0..2 {
            let legend = layout.legend[index];
            p.fill_circle((legend.left + 4.0) as f32, legend.center_y as f32, 4.0, colors[index]);
            let value_width = measure(&values[index], 11.0, false);
            let label_x = legend.left + 13.0;
            let reserved_value = if mode.is_wide() {
                value_width + 8.0
            } else {
                0.0
            };
            text_rect_baseline(
                p,
                &labels[index],
                label_x,
                legend.label_baseline,
                legend.right - label_x - reserved_value,
                11.0,
                false,
                gray(0.25),
            );
            text_right_baseline(
                p,
                &values[index],
                legend.right,
                legend.value_baseline,
                11.0,
                false,
                gray(0.25),
            );
        }
    });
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
    if !(first.y..=first.y + first.h).contains(&y)
        || x < first.x - PROCESS_CONTROL_GAP / 2.0
        || x > last.x + last.w
    {
        return None;
    }
    let center = |cell: ProcessSortCell| cell.cell.x + cell.cell.w / 2.0;
    geometry
        .cells
        .into_iter()
        .min_by(|a, b| (x - center(*a)).abs().total_cmp(&(x - center(*b)).abs()))
        .map(|cell| cell.key)
}

fn draw_process_filters(p: &Painter, width: f64, current: ProcessFilter) {
    let geometry = process_filter_geometry(width);
    let items = [
        ProcessFilter::All,
        ProcessFilter::Kernel,
        ProcessFilter::Web,
    ];
    for (index, filter) in items.into_iter().enumerate() {
        let selected = current == filter;
        let color = if selected { BLUE } else { gray(0.46) };
        text_center_baseline(
            p,
            process_filter_label(filter),
            geometry.centers[index],
            TITLE_BASELINE,
            HEADER_CONTROL_FONT_SIZE,
            selected,
            color,
        );
        if index < 2 {
            text_center_baseline(
                p,
                "/",
                geometry.centers[index] + PROCESS_FILTER_PITCH / 2.0,
                TITLE_BASELINE,
                9.0,
                false,
                gray(0.72),
            );
        }
    }
}

fn draw_process_sort_control(p: &Painter, geometry: ProcessSortGeometry, current: ProcessSort) {
    for cell in geometry.cells {
        let active = current.key == cell.key;
        let color = if active { BLUE } else { gray(0.46) };
        // 文字在固定格子内居中：不带箭头的项两侧留白对称，
        // 切换排序时三项文字和分隔符的位置都不动。
        text_center_baseline(
            p,
            &process_sort_label(cell.key, current.descending, active),
            cell.cell.x + cell.cell.w / 2.0,
            geometry.baseline,
            HEADER_CONTROL_FONT_SIZE,
            active,
            color,
        );
    }
    text_center_baseline(p, "/", geometry.separator_x, geometry.baseline, 9.0, false, gray(0.72));
}

/// 折叠且按内存降序时才是「高占用进程」。
fn process_title(view: ViewState) -> &'static str {
    if !view.expanded && view.sort == ProcessSort::BY_MEMORY {
        "高占用进程"
    } else {
        "进程明细"
    }
}

fn render_process_footer(p: &Painter, width: f64, row_count: usize, can_expand: bool) {
    let (left, baseline, text_width) = process_footer_layout(width, row_count, can_expand);
    text_rect_baseline(p, PROCESS_FOOTER_TEXT, left, baseline, text_width, 9.0, false, gray(0.52));
}

fn render_processes(p: &Painter, frame: Frame, view: ViewState) {
    render_background(p, frame);
    STATS.with(|slot| {
        let state = slot.borrow();
        let width = frame.w;
        let content = content_grid(width);
        let title = section_title_geometry(width);
        let dark = gray(0.12);
        let secondary = gray(0.44);
        text_baseline(p, process_title(view), title.left, title.baseline, 12.0, true, dark);
        draw_process_filters(p, width, view.filter);
        draw_process_sort_control(p, process_sort_geometry(width), view.sort);
        let rows_top = process_rows_top(width);
        let Some(snapshot) = state.snapshot.as_ref() else {
            let row = process_row_geometry(width, 0);
            text_centered(
                p,
                "正在读取进程数据",
                content.left,
                row.name_center_y,
                11.0,
                false,
                secondary,
            );
            render_process_footer(p, width, 0, false);
            return;
        };
        let rows = visible_processes(snapshot, view.filter, view.sort);
        let total = rows.len();
        // 排序方向一变第一行就不再是最大值，条形必须按全部行里的最大值换算。
        let max_bytes = rows.iter().map(|row| row.bytes).max().unwrap_or(0);
        let plan = process_rows_plan(total, view.expanded);
        let shown: Vec<_> = rows.iter().copied().take(plan.shown).collect();
        if shown.is_empty() {
            let row = process_row_geometry(width, 0);
            text_centered(p, "暂无可显示进程", content.left, row.name_center_y, 11.0, false, secondary);
            render_process_footer(p, width, 0, false);
            return;
        }
        let values: Vec<String> = shown.iter().map(|row| fmt_bytes(row.bytes)).collect();
        let measured = values
            .iter()
            .map(|value| measure(value, 11.0, false))
            .fold(52.0_f64, f64::max);
        let columns = columns(width, measured);
        for (index, process) in shown.iter().enumerate() {
            let row = process_row_geometry(width, index);
            let color = process_color(process.flavor);
            // 圆点、名称、条形、数值同一条中线
            let baseline = baseline_for_visual_center(11.0, false, row.name_center_y);
            p.fill_circle((columns.label_x + 3.0) as f32, row.dot_center_y as f32, 3.0, color);
            let name_x = columns.label_x + 10.0;
            let name_width = columns.label_width - 10.0;
            text_rect_baseline(
                p,
                &process.display_name,
                name_x,
                baseline,
                name_width,
                11.0,
                false,
                gray(0.22),
            );
            p.fill(
                (columns.bar_x as f32, row.bar_y as f32, columns.bar_width as f32, PROCESS_BAR_H as f32),
                gray(0.93),
            );
            p.fill(
                (
                    columns.bar_x as f32,
                    row.bar_y as f32,
                    (columns.bar_width * bar_fraction(process.bytes, max_bytes)) as f32,
                    PROCESS_BAR_H as f32,
                ),
                color,
            );
            text_right_baseline(
                p,
                &values[index],
                columns.value_x + columns.value_width,
                baseline,
                11.0,
                false,
                gray(0.14),
            );
        }
        if plan.can_expand {
            let label = if view.expanded {
                "收起".to_string()
            } else {
                format!("查看全部 {total} 个进程 →")
            };
            let center = rows_top + shown.len() as f64 * PROCESS_ROW_H + PROCESS_EXPAND_H / 2.0;
            text_centered(p, &label, content.left, center, 11.0, false, BLUE);
        }
        render_process_footer(p, width, shown.len(), plan.can_expand);
    });
}
// ---- 接进抽屉 ----

pub struct StatsPanel {
    /// 整页的滚动
    scroll: RefCell<Scroll>,
    /// 内容区的矩形（浮层坐标）和缩放
    geom: Cell<Option<(Rect, Scale)>>,
    /// 面板自己按住了鼠标（拖滚动条）
    captured: Cell<bool>,
    /// 最近一次排版：当时内容区的宽度和四个区段（文档坐标，原点在整页的左上角）
    laid: Cell<Option<(f64, [Frame; 4])>>,
    /// 当前窗口自己的趋势、进程列表和悬停状态
    view: Cell<ViewState>,
    /// 这个窗口最后一次呈现所依据的快照；关闭期间的共享采样不更新它
    presented: RefCell<Option<StatsSnapshot>>,
}

thread_local! {
    static PANELS: RefCell<HashMap<isize, &'static StatsPanel>> = RefCell::new(HashMap::new());
}

/// 状态面板（每个主窗口一个，实例随进程存在）
pub fn panel() -> &'static StatsPanel {
    panel_for(crate::window::context_id())
}

fn panel_for(id: isize) -> &'static StatsPanel {
    PANELS.with(|panels| {
        let mut panels = panels.borrow_mut();
        *panels.entry(id).or_insert_with(|| Box::leak(Box::new(StatsPanel::new())))
    })
}

/// 当前状态下四个区段怎么排
fn frames_for(width: f64, view: ViewState) -> [Frame; 4] {
    let (row_count, can_expand) = STATS.with(|slot| {
        let state = slot.borrow();
        process_layout_counts_for(state.snapshot.as_ref(), view.filter, view.expanded)
    });
    section_frames(width, row_count, can_expand)
}

/// 整页有多高：四个区段加起来，至少和可视区一样高
fn document_height(frames: [Frame; 4], view_h: f32) -> f32 {
    frames[3].bottom().max(view_h as f64) as f32
}

/// 重画整块浮层。Windows 这边四个区段在同一个窗口里，「重绘某个区段」都是整块重画；
/// 三个入口分开留着，和 macOS 版的调用处一一对应
fn redraw() {
    crate::overlay::invalidate();
}

pub(super) fn redraw_summary_and_trend() {
    redraw();
}

pub(super) fn redraw_composition() {
    redraw();
}

pub(super) fn redraw_processes() {
    redraw();
}

/// 面板的几何：顺带把它记的缩放设成量字用的那个。面板还没摆过的时候是 None
fn panel_geometry() -> Option<(Rect, Scale)> {
    let (body, scale) = panel().geom.get()?;
    set_scale(scale.0);
    Some((body, scale))
}

/// 按当前状态排版四个区段，滚动位置收进范围。`body` 是内容区的矩形
fn lay_out(panel: &StatsPanel, body: Rect) {
    let frames = frames_for(body.2 as f64, panel.view.get());
    panel.laid.set(Some((body.2 as f64, frames)));
    panel.scroll.borrow_mut().clamp(body.3, document_height(frames, body.3));
}

/// 按当前状态重新排版四个区段，滚动位置收进范围
pub(super) fn relayout_panel(panel: &StatsPanel) {
    let Some((body, scale)) = panel.geom.get() else { return };
    set_scale(scale.0);
    lay_out(panel, body);
}

pub(super) fn relayout() {
    relayout_panel(panel());
}

/// 不上屏自检用：四个区段此刻的排法是否与按当前状态算出的期望值一致
pub(super) fn sections_match_layout() -> bool {
    let Some((body, _)) = panel_geometry() else { return false };
    let Some((width, laid)) = panel().laid.get() else { return false };
    (width - body.2 as f64).abs() < 0.01 && laid == frames_for(width, panel().view.get())
}

impl StatsPanel {
    pub fn new() -> Self {
        StatsPanel {
            scroll: RefCell::new(Scroll::default()),
            geom: Cell::new(None),
            captured: Cell::new(false),
            laid: Cell::new(None),
            view: Cell::new(ViewState::default()),
            presented: RefCell::new(None),
        }
    }

    pub(super) fn trend_range(&self) -> TrendRange {
        self.view.get().trend_range
    }

    pub(super) fn set_trend_range(&self, range: TrendRange) {
        let mut view = self.view.get();
        view.set_trend_range(range);
        self.view.set(view);
    }

    pub(super) fn set_filter(&self, filter: ProcessFilter) {
        let mut view = self.view.get();
        view.set_filter(filter);
        self.view.set(view);
    }

    pub(super) fn sort(&self) -> ProcessSort {
        self.view.get().sort
    }

    pub(super) fn set_sort(&self, sort: ProcessSort) {
        let mut view = self.view.get();
        view.set_sort(sort);
        self.view.set(view);
    }

    pub(super) fn toggle_expanded(&self) {
        let mut view = self.view.get();
        view.toggle_expanded();
        self.view.set(view);
    }

    pub(super) fn redraw_plan(&self, full: bool) -> RedrawPlan {
        let view = self.view.get();
        STATS.with(|slot| {
            let state = slot.borrow();
            plan_section_redraw(
                self.presented.borrow().as_ref(),
                state.snapshot.as_ref(),
                view.filter,
                view.expanded,
                view.sort,
                full,
            )
        })
    }

    pub(super) fn present_current(&self) {
        *self.presented.borrow_mut() = STATS.with(|slot| slot.borrow().snapshot.clone());
    }

    fn content_height(&self, w: f32, h: f32) -> f32 {
        document_height(frames_for(w as f64, self.view.get()), h)
    }

    /// 按住鼠标（拖滚动条）。鼠标消息是浮层的窗口过程转来的，捕获的也是浮层
    fn capture(&self) {
        unsafe {
            SetCapture(crate::overlay::hwnd());
        }
        self.captured.set(true);
    }

    /// 松开鼠标。失去捕获那一下（Cancel）不算松开，只把标记清掉
    fn release(&self, msg: Msg) {
        if self.captured.replace(false) && msg == Msg::Up {
            unsafe {
                let _ = ReleaseCapture();
            }
        }
    }

    /// 画整页。`draw_at` 让离屏预览把面板画在画布的别处
    fn draw(&self, c: &Canvas, s: Scale, body: Rect) {
        set_scale(s.0);
        let offset = self.scroll.borrow().offset();
        let view_state = self.view.get();
        let frames = frames_for(body.2 as f64, view_state);
        let content_h = document_height(frames, body.3);
        // 背景和裁剪按内容区来。每个区段各有一支画笔：原点在区段自己的左上角，
        // 区段里的坐标和 macOS 版（每个区段一个视图）完全一样；原点再往上挪一个滚动量
        let view = Painter::new(c, s, (body.0, body.1));
        view.fill((0.0, 0.0, body.2, body.3), WHITE);
        view.clip((0.0, 0.0, body.2, body.3));
        for (index, frame) in frames.iter().enumerate() {
            // 只画看得见的
            let top = frame.y - offset as f64;
            if top + frame.h < 0.0 || top > body.3 as f64 {
                continue;
            }
            let section = Painter::new(c, s, (body.0, body.1 - offset + frame.y as f32));
            let local = Frame::new(0.0, 0.0, frame.w, frame.h);
            match index {
                0 => render_summary(&section, local, view_state),
                1 => render_trend(&section, local, view_state),
                2 => render_composition(&section, local),
                _ => render_processes(&section, local, view_state),
            }
        }
        c.reset_clip();
        if let Some(thumb) = Scroll::thumb((0.0, 0.0, body.2, body.3), content_h, offset) {
            view.fill_round(thumb, Scroll::THUMB_RADIUS, self.scroll.borrow().thumb_color());
        }
    }
    // ---- 鼠标。(x, y) 相对内容区左上角，`offset` 是此刻的滚动量 ----

    /// 鼠标在第 `section` 个区段里的坐标：加上滚动量换成文档坐标，再减掉区段的顶边
    fn in_section(&self, x: f32, y: f32, offset: f32, section: usize, width: f32) -> (f64, f64) {
        let top = frames_for(width as f64, self.view.get())[section].y;
        (x as f64, y as f64 + offset as f64 - top)
    }

    fn on_move(&self, x: f32, y: f32, w: f32, h: f32) -> bool {
        let mut changed = self.scroll.borrow_mut().mouse(Msg::Move, x, y, (0.0, 0.0, w, h), self.content_height(w, h));
        // 趋势图上的悬停读数：指着哪个样本
        let offset = self.scroll.borrow().offset();
        let (cx, cy) = self.in_section(x, y, offset, 1, w);
        let chart = trend_chart_rect(w as f64);
        let hover = trend_hover_x((cx, cy), w as f64);
        let mut view = self.view.get();
        changed |= STATS.with(|slot| {
            let state = slot.borrow();
            view.set_hover_target(&state.history, (chart.w, chart.h), hover)
        });
        self.view.set(view);
        // 进程行的完整信息交给系统 tooltip：PID、完整进程名、内存来源
        crate::tooltip::set_text(crate::overlay::hwnd(), self.process_tip(x, y, offset, w));
        changed
    }

    /// 指针落在哪个进程行上，就给哪一行挂 tooltip；不在进程行上是 None
    fn process_tip(&self, x: f32, y: f32, offset: f32, w: f32) -> Option<String> {
        let view = self.view.get();
        STATS.with(|slot| {
            let state = slot.borrow();
            let snapshot = state.snapshot.as_ref()?;
            let (row_count, can_expand) = process_layout_counts_for(Some(snapshot), view.filter, view.expanded);
            let point = self.in_section(x, y, offset, 3, w);
            let grid = content_grid(w as f64);
            if point.0 < grid.left || point.0 > grid.right {
                return None;
            }
            let ProcessHit::Row(index) = process_hit(point, w as f64, row_count, can_expand) else {
                return None;
            };
            let shown = if view.expanded { usize::MAX } else { PROCESS_COLLAPSED_ROWS };
            let display = process_display(snapshot, view.filter, shown, view.sort);
            let row = display.rows.get(index)?;
            Some(format!("PID {}\n{}\n{}\n内存来源：专用提交", row.pid, row.name, row.value))
        })
    }

    /// 点在内容区的 (x, y)
    fn on_down(&self, x: f32, y: f32, w: f32, h: f32) -> bool {
        if self.scroll.borrow_mut().mouse(Msg::Down, x, y, (0.0, 0.0, w, h), self.content_height(w, h)) {
            self.capture();
            return true;
        }
        let offset = self.scroll.borrow().offset();
        // 趋势区：时间分段卡
        let point = self.in_section(x, y, offset, 1, w);
        if let Some(range) = trend_range_hit(point, w as f64) {
            super::set_trend_range(self, range);
            return true;
        }
        // 进程区：筛选、排序、展开
        let view = self.view.get();
        let (row_count, can_expand) = STATS.with(|slot| {
            let state = slot.borrow();
            process_layout_counts_for(state.snapshot.as_ref(), view.filter, view.expanded)
        });
        let point = self.in_section(x, y, offset, 3, w);
        match process_hit(point, w as f64, row_count, can_expand) {
            ProcessHit::Filter(filter) => super::set_filter(self, filter),
            ProcessHit::Sort(key) => super::set_sort(self, self.sort().clicked(key)),
            ProcessHit::ToggleExpanded => super::toggle_process_expansion(self),
            ProcessHit::Row(_) | ProcessHit::None => return false,
        }
        true
    }

    fn on_up(&self, msg: Msg, x: f32, y: f32, w: f32, h: f32) -> bool {
        let scrolled = self.scroll.borrow_mut().mouse(msg, x, y, (0.0, 0.0, w, h), self.content_height(w, h));
        self.release(msg);
        scrolled
    }

    /// 鼠标离开了面板：悬停读数收掉
    fn on_leave(&self, w: f32) -> bool {
        crate::tooltip::set_text(crate::overlay::hwnd(), None);
        let chart = trend_chart_rect(w as f64);
        let mut view = self.view.get();
        let changed = STATS.with(|slot| {
            let state = slot.borrow();
            view.set_hover_target(&state.history, (chart.w, chart.h), None)
        });
        self.view.set(view);
        changed
    }

    fn on_wheel(&self, notches: f32, w: f32, h: f32) -> bool {
        let mut changed = self.on_leave(w);
        changed |= self.scroll.borrow_mut().wheel(notches, h, self.content_height(w, h));
        changed
    }
}

impl Panel for StatsPanel {
    /// 抽屉从关到开：立即采样，整幅重排重绘
    fn open(&self) {
        crate::stats::refresh_data();
    }

    fn close(&self) {
        crate::tooltip::set_text(crate::overlay::hwnd(), None);
        let mut view = self.view.get();
        view.hover_x = None;
        self.view.set(view);
    }

    fn resize(&self, body: Rect, s: Scale) {
        self.geom.set(Some((body, s)));
        relayout_panel(self);
    }

    fn render(&self, c: &Canvas, s: Scale, body: Rect) {
        self.draw(c, s, body);
    }

    /// 鼠标事件。(x, y) 是浮层坐标，面板里用的是相对内容区左上角的
    fn mouse(&self, msg: Msg, x: f32, y: f32, body: Rect) -> bool {
        // 面板还没摆过（量字要用的缩放还没有）时什么都不接
        let Some((_, scale)) = self.geom.get() else { return false };
        set_scale(scale.0);
        let (x, y, w, h) = (x - body.0, y - body.1, body.2, body.3);
        match msg {
            Msg::Move => self.on_move(x, y, w, h),
            Msg::Down => self.on_down(x, y, w, h),
            Msg::Up | Msg::Cancel => self.on_up(msg, x, y, w, h),
            // 状态面板没有右键菜单
            Msg::Right => false,
            Msg::Leave => self.on_leave(w),
            Msg::Wheel(notches) => self.on_wheel(notches, w, h),
        }
    }

    /// 手形光标：时间分段卡、筛选、排序、展开，和滚动条的滑块
    fn hand(&self, x: f32, y: f32, body: Rect) -> bool {
        let (x, y, w, h) = (x - body.0, y - body.1, body.2, body.3);
        let offset = self.scroll.borrow().offset();
        if Scroll::thumb((0.0, 0.0, w, h), self.content_height(w, h), offset)
            .is_some_and(|thumb| thumb.0 - 3.0 <= x && x < thumb.0 + thumb.2 + 3.0 && y >= thumb.1 && y < thumb.1 + thumb.3)
        {
            return true;
        }
        if trend_range_hit(self.in_section(x, y, offset, 1, w), w as f64).is_some() {
            return true;
        }
        let view = self.view.get();
        let (row_count, can_expand) = STATS.with(|slot| {
            let state = slot.borrow();
            process_layout_counts_for(state.snapshot.as_ref(), view.filter, view.expanded)
        });
        !matches!(
            process_hit(self.in_section(x, y, offset, 3, w), w as f64, row_count, can_expand),
            ProcessHit::Row(_) | ProcessHit::None
        )
    }
}
// ---- 给自检程序用的入口（examples/stats_selftest.rs）。正常运行的代码不碰这里 ----

#[doc(hidden)]
pub mod testing {
    use super::*;

    /// 多窗口测试用：直接取指定主窗口的面板，不改变当前上下文
    pub fn for_window(id: isize) -> &'static StatsPanel {
        panel_for(id)
    }

    fn counts() -> (usize, bool) {
        let view = panel().view.get();
        STATS.with(|slot| {
            let state = slot.borrow();
            process_layout_counts_for(state.snapshot.as_ref(), view.filter, view.expanded)
        })
    }

    /// 区段里的一个矩形 → 浮层坐标：加上区段顶边、减掉滚动量、再挪到内容区的位置
    fn placed(section: usize, local: Frame) -> Option<Rect> {
        let (body, _) = panel_geometry()?;
        let (_, frames) = panel().laid.get()?;
        let top = frames[section].y;
        let offset = panel().scroll.borrow().offset();
        Some((
            body.0 + (frames[section].x + local.x) as f32,
            body.1 + (top + local.y) as f32 - offset,
            local.w as f32,
            local.h as f32,
        ))
    }

    /// 第 `index` 个区段（0 总览、1 趋势、2 构成、3 进程）
    pub fn section(index: usize) -> Option<Rect> {
        let (body, _) = panel_geometry()?;
        let frame = frames_for(body.2 as f64, panel().view.get())[index];
        placed(index, Frame::new(0.0, 0.0, frame.w, frame.h))
    }

    /// 趋势区右上角的时间分段卡里的一项
    pub fn trend_range(range: TrendRange) -> Option<Rect> {
        let (body, _) = panel_geometry()?;
        let segment = trend_range_segments(body.2 as f64)
            .into_iter()
            .find(|segment| segment.range == range)?;
        placed(1, segment.cell)
    }

    /// 趋势图：画折线的那一块
    pub fn chart() -> Option<Rect> {
        let (body, _) = panel_geometry()?;
        placed(1, trend_chart_rect(body.2 as f64))
    }

    /// 进程区标题行上的筛选：整格宽 50、高 24，和命中范围一致
    pub fn filter(filter: ProcessFilter) -> Option<Rect> {
        let (body, _) = panel_geometry()?;
        let centers = process_filter_geometry(body.2 as f64).centers;
        let index = [ProcessFilter::All, ProcessFilter::Kernel, ProcessFilter::Web]
            .iter()
            .position(|item| *item == filter)?;
        let x = centers[index] - PROCESS_FILTER_PITCH / 2.0;
        placed(3, Frame::new(x, HEADER_CONTROL_TOP, PROCESS_FILTER_PITCH, HEADER_CONTROL_HEIGHT))
    }

    /// 进程区标题行上的排序：贴着文字的格子
    pub fn sort(key: ProcessSortKey) -> Option<Rect> {
        let (body, _) = panel_geometry()?;
        let cell = process_sort_geometry(body.2 as f64)
            .cells
            .into_iter()
            .find(|cell| cell.key == key)?;
        placed(3, cell.cell)
    }

    /// 进程区第 `index` 行（用于悬停 tooltip 的自检）
    pub fn process_row(index: usize) -> Option<Rect> {
        let (body, _) = panel_geometry()?;
        let top = process_rows_top(body.2 as f64) + index as f64 * PROCESS_ROW_H;
        placed(3, Frame::new(PAGE_INSET, top, body.2 as f64 - PAGE_INSET * 2.0, PROCESS_ROW_H))
    }

    /// 进程区的「查看全部 / 收起」那一行；没有可展开的行时是 None
    pub fn expand() -> Option<Rect> {
        let (body, _) = panel_geometry()?;
        let (row_count, can_expand) = counts();
        if !can_expand {
            return None;
        }
        let top = process_rows_top(body.2 as f64) + row_count as f64 * PROCESS_ROW_H;
        let width = body.2 as f64 - PAGE_INSET * 2.0;
        placed(3, Frame::new(PAGE_INSET, top, width, PROCESS_EXPAND_H))
    }

    /// 整页此刻卷上去的距离
    pub fn scroll_offset() -> f32 {
        panel().scroll.borrow().offset()
    }

    /// 鼠标指着趋势图时的横坐标（相对图表左端）；没指着是 None
    pub fn hover() -> Option<f64> {
        panel().view.get().hover_x
    }

    /// 此刻选着的时间档位
    pub fn current_trend_range() -> TrendRange {
        panel().view.get().trend_range
    }

    /// 此刻选着的进程筛选
    pub fn current_filter() -> ProcessFilter {
        panel().view.get().filter
    }

    /// 此刻的排序方式
    pub fn current_sort() -> ProcessSort {
        panel().view.get().sort
    }

    /// 进程区是不是展开着
    pub fn is_expanded() -> bool {
        panel().view.get().expanded
    }

    /// 新建一个空白面板（离屏预览用，不动接在抽屉上的那一个）
    pub fn fresh() -> StatsPanel {
        let panel = StatsPanel::new();
        // 预览的 DashboardState 夹具也描述交互状态；复制到这份独立面板
        STATS.with(|slot| panel.view.set(ViewState::from(&*slot.borrow())));
        panel
    }

    /// 把面板的内容区摆好：`body` 是浮层（或画布）坐标里的内容区
    pub fn place(panel: &StatsPanel, body: Rect, s: Scale) {
        panel.geom.set(Some((body, s)));
        set_scale(s.0);
        lay_out(panel, body);
    }
}

#[cfg(test)]
mod layout_tests {
    use super::*;
    use super::super::model::{aggregate_snapshot, KernelProcess, ProcessCategory, ProcessMetric};
    use std::collections::HashMap;

    /// 文字行的顶边（基线减升部）
    fn baseline_top(baseline: f64, px: f64, bold: bool) -> f64 {
        baseline - ascent(px, bold)
    }

    /// 文字行的底边（基线加降部）
    fn font_bottom(baseline: f64, px: f64, bold: bool) -> f64 {
        baseline + descent(px, bold)
    }

    const MIB: u64 = 1024 * 1024;
    const FIXTURE_EPOCH_FOR_TEST: u64 = 1_760_000_000;

    /// 测试快照：共用进程一个（本体，`kernel_bytes`）；web 是页面进程的 (PID, 字节数)
    fn snapshot_for_test(seconds: u64, kernel_bytes: u64, web: &[(u32, u64)]) -> StatsSnapshot {
        let kernel = vec![KernelProcess {
            pid: 10,
            flavor: ProcessFlavor::Shell,
        }];
        let mut readings = HashMap::from([(10, kernel_bytes)]);
        let pages: Vec<u32> = web
            .iter()
            .map(|(pid, bytes)| {
                readings.insert(*pid, *bytes);
                *pid
            })
            .collect();
        aggregate_snapshot(
            UNIX_EPOCH + Duration::from_secs(seconds),
            kernel,
            pages,
            &HashMap::new(),
            &readings,
            Some(1),
        )
        .unwrap()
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
        let width = 440.0;
        let chart = trend_chart_rect(width);
        assert_eq!(
            trend_hover_x((chart.x, chart.y), width),
            Some(0.0)
        );
        assert_eq!(
            trend_hover_x((chart.x + chart.w / 2.0, chart.y + chart.h), width),
            Some(chart.w / 2.0)
        );
        assert_eq!(trend_hover_x((chart.x - 0.1, chart.y), width), None);
        assert_eq!(
            trend_hover_x((chart.x, chart.y + chart.h + 0.1), width),
            None
        );
    }

    #[test]
    fn trend_hover_readout_uses_sample_wall_time_and_total() {
        let wall_time = UNIX_EPOCH + Duration::from_secs(FIXTURE_EPOCH_FOR_TEST);
        let point = ChartPoint {
            x: 12.0,
            y: 34.0,
            sample: TrendSample {
                wall_time,
                total_bytes: 512 * 1024 * 1024,
            },
        };
        assert_eq!(
            trend_hover_readout(point),
            format!("{}  512.0 MB", clock_text(wall_time))
        );
        assert_eq!(clock_text(wall_time).len(), 8, "时:分:秒");
    }

    #[test]
    fn trend_endpoint_emphasis_uses_latest_raw_sample_and_skips_single() {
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
    fn narrow_trend_stats_clip_large_values_to_their_cells() {
        for width in [263.0, 280.0, 440.0, 519.0] {
            for (left, right) in narrow_trend_stat_columns(width) {
                let available = narrow_trend_stat_value_width(left, right);
                assert!(available > 0.0);
                assert!(left + available <= right);
                for value in ["123456789.12 GB", "+123456789.12 GB"] {
                    let measured = measure(value, 11.0, false);
                    // 最窄处这些值确实放不下，必须截断
                    if width == 263.0 {
                        assert!(measured > available, "{value} 在 {width} 处放得下，测试覆盖不到截断");
                    }
                    let drawn_width = measured.min(available);
                    assert!(left + drawn_width <= right);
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
        for (row_count, can_expand) in [(0, false), (3, true), (8, true)] {
            let (left, baseline, text_width) = process_footer_layout(263.0, row_count, can_expand);
            assert_eq!(left, 18.0);
            assert_eq!(text_width, 227.0);
            assert!(left + text_width <= 263.0 - PAGE_INSET);
            let expander = if can_expand { PROCESS_EXPAND_H } else { 0.0 };
            let rows_bottom =
                process_rows_top(263.0) + row_count.max(1) as f64 * PROCESS_ROW_H + expander;
            assert!(baseline_top(baseline, 9.0, false) >= rows_bottom);
            let content_bottom = process_height(263.0, row_count, can_expand)
                - SECTION_BOTTOM_GAP
                - SEPARATOR_HEIGHT;
            assert!(font_bottom(baseline, 9.0, false) <= content_bottom);
        }
    }

    #[test]
    fn zero_row_states_reserve_state_text_without_fake_process_rows() {
        fn assert_state_text_fits(state: DashboardState) {
            let (row_count, can_expand) =
                process_layout_counts_for(state.snapshot.as_ref(), state.filter, state.expanded);
            STATS.with(|slot| *slot.borrow_mut() = state);
            assert_eq!(row_count, 0, "状态文案不能制造虚假进程行");
            assert!(!can_expand);
            let height = process_height(440.0, row_count, can_expand);
            assert_eq!(
                height,
                process_height(440.0, 1, false),
                "零行状态也应预留一条状态行"
            );
            let row = process_row_geometry(440.0, 0);
            let baseline = baseline_for_visual_center(11.0, false, row.name_center_y);
            let text_top = baseline_top(baseline, 11.0, false);
            let text_bottom = font_bottom(baseline, 11.0, false);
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
        filtered_empty.snapshot = Some(snapshot_for_test(600, 42, &[]));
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
        let mut state = DashboardState::default();
        state.accept(snapshot_for_test(FIXTURE_EPOCH_FOR_TEST, 0, &[]));
        assert_eq!(state.snapshot.as_ref().unwrap().wall_time, wall_time);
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
        // 标题「内存趋势」宽约 48；首项连同左侧半个间隔的命中区不得碰到它。
        assert!(segments[0].cell.x - TREND_RANGE_GAP / 2.0 > title.left + 48.0);
        // 末项文字贴齐内容右缘；相邻标签间隔恒定。
        let last = segments[2].cell;
        assert_eq!(last.x + last.w, title.right);
        for pair in segments.windows(2) {
            let gap = pair[1].cell.x - (pair[0].cell.x + pair[0].cell.w);
            assert!((gap - TREND_RANGE_GAP).abs() < 0.01);
        }
        for (index, segment) in segments.iter().enumerate() {
            let cell = segment.cell;
            for x in [cell.x, cell.x + cell.w] {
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
                    segments[0].cell.x - TREND_RANGE_GAP / 2.0 - 0.5,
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
        assert_eq!(pressure_text(Some(1)), "正常");
        assert_eq!(pressure_text(Some(2)), "警告");
        assert_eq!(pressure_text(Some(4)), "严重");
        assert_eq!(pressure_text(Some(3)), "不可用");
        assert_eq!(pressure_text(None), "不可用");
        assert_eq!(SOURCE_TEXT, "专用提交");
    }
    #[test]
    fn redraw_follows_displayed_content_not_raw_bytes() {
        let mib = MIB;
        let first = snapshot_for_test(100, 80 * mib, &[(20, 20 * mib)]);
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
            both(&snapshot_for_test(101, 80 * mib, &[(20, 20 * mib)])),
            (false, false)
        );
        // 字节级抖动：显示值、百分比和条形都没有可见变化。
        assert_eq!(
            both(&snapshot_for_test(
                102,
                80 * mib + 4 * 1024,
                &[(20, 20 * mib - 1024)]
            )),
            (false, false)
        );
        // 显示值跨过精度边界。
        assert_eq!(
            both(&snapshot_for_test(103, 80 * mib + 60 * 1024, &[(20, 20 * mib)])),
            (true, true)
        );
        // 条形跨过 1/4096 条宽：显示值没变也要重绘进程区。
        let bar_only = snapshot_for_test(104, 80 * mib, &[(20, 20 * mib + 12 * 1024)]);
        assert_eq!(fmt_bytes(20 * mib + 12 * 1024), fmt_bytes(20 * mib));
        assert!(process_content_changed(
            Some(&first),
            &bar_only,
            ProcessFilter::All,
            false,
            ProcessSort::BY_MEMORY
        ));
        // 筛选后看不到的类别变了，不重绘。
        let kernel_grew = snapshot_for_test(106, 90 * mib, &[(20, 20 * mib)]);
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
        let rows = |rest: Option<(u32, u64)>| {
            let mut web: Vec<(u32, u64)> = vec![
                (21, 60 * mib),
                (22, 50 * mib),
                (23, 40 * mib),
                (24, 30 * mib),
                (25, 20 * mib),
            ];
            if let Some((pid, bytes)) = rest {
                web.push((pid, bytes));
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
        let mib = MIB;
        let snapshot = snapshot_for_test(100, 80 * mib, &[(20, 400 * mib), (21, 100 * mib)]);
        let descending = process_display(&snapshot, ProcessFilter::Web, 5, ProcessSort::BY_MEMORY);
        let ascending = process_display(
            &snapshot,
            ProcessFilter::Web,
            5,
            ProcessSort::BY_MEMORY.clicked(ProcessSortKey::Memory),
        );
        assert_eq!(descending.rows[0].bar, 4096, "最大的一行满格");
        assert_eq!(descending.rows[1].bar, 1024);
        assert_eq!(ascending.rows[0].bar, 1024, "升序时第一行不是满格");
        assert_eq!(ascending.rows[1].bar, 4096);
        // 名称带着编号：两个页面进程分得清
        assert_eq!(descending.rows[0].name, "页面进程 20");
    }

    #[test]
    fn process_columns_give_names_most_of_the_room_without_crushing_bars() {
        // 数值列不带后缀时是 52。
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
        // 最窄处名称列不比改动前窄；条形 64，比改动前的 71 短但仍能清楚表达比例。
        assert!(columns(263.0, 52.0).label_width >= 88.0);
        assert!(columns(263.0, 52.0).bar_width >= 60.0);
        // 数值列变宽时，440 下名称文字仍有 170 以上。
        assert!(columns(440.0, 85.0).label_width - 10.0 >= 170.0);
    }

    #[test]
    fn process_layout_counts_follow_rows_filter_and_snapshot_presence() {
        let mib = MIB;
        let web: Vec<(u32, u64)> = vec![
            (21, 60 * mib),
            (22, 50 * mib),
            (23, 40 * mib),
            (24, 30 * mib),
            (25, 20 * mib),
            (26, 5 * mib),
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
        // 440 及以上与筛选控件同处标题行，且不与标题、筛选重叠。
        for width in [440.0, 519.0, 520.0, 526.0, 640.0, 1200.0] {
            let sort = process_sort_geometry(width);
            let filter = process_filter_geometry(width);
            assert!(!sort.second_line, "width={width}");
            let name = sort.cells[1].cell;
            assert!(
                name.x + name.w <= filter.hit_left - PROCESS_CONTROL_GROUP_GAP + 0.01,
                "width={width}"
            );
            let title_right = 18.0 + measure("高占用进程", 12.0, true);
            assert!(
                sort.cells[0].cell.x >= title_right + PROCESS_CONTROL_GROUP_GAP,
                "width={width}"
            );
            assert_eq!(process_rows_top(width), SECTION_CONTENT_TOP);
        }
        // 标题右侧放不下时退到第二行，进程行下移一行。
        for width in [263.0, 280.0, 320.0] {
            let sort = process_sort_geometry(width);
            assert!(sort.second_line, "width={width}");
            assert!((sort.cells[0].cell.x - 18.0).abs() < 0.01);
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
            let center = (cell.x + cell.w / 2.0, cell.y + cell.h / 2.0);
            assert_eq!(process_hit(center, width, 5, true), ProcessHit::Sort(key));
        }
        // 排序控件右缘再往右属于筛选控件。
        let filter_left = process_filter_geometry(width).hit_left;
        assert_eq!(
            process_hit((filter_left + 1.0, 18.0), width, 5, true),
            ProcessHit::Filter(ProcessFilter::All)
        );
        // 263 时排序控件在第二行：第一行左侧是标题，第二行左侧才是排序。
        assert_eq!(process_hit((18.0, 18.0), 263.0, 5, true), ProcessHit::None);
        let narrow = process_sort_geometry(263.0);
        let cell = narrow.cells[0].cell;
        assert_eq!(
            process_hit((cell.x + 2.0, cell.y + 12.0), 263.0, 5, true),
            ProcessHit::Sort(ProcessSortKey::Memory)
        );
    }

    #[test]
    fn process_title_only_claims_top_consumers_for_memory_descending() {
        let mut state = ViewState::default();
        state.expanded = false;
        state.sort = ProcessSort::BY_MEMORY;
        assert_eq!(process_title(state), "高占用进程");
        state.sort = ProcessSort::BY_MEMORY.clicked(ProcessSortKey::Memory);
        assert_eq!(process_title(state), "进程明细");
        state.sort = ProcessSort::BY_MEMORY;
        state.expanded = true;
        assert_eq!(process_title(state), "进程明细");
    }

    #[test]
    fn panels_keep_view_state_separate_for_each_window() {
        let first = testing::for_window(0x51A7);
        let second = testing::for_window(0x51A8);
        assert!(std::ptr::eq(first, testing::for_window(0x51A7)));
        assert!(!std::ptr::eq(first, second));

        first.set_trend_range(TrendRange::FiveMinutes);
        first.set_filter(ProcessFilter::Web);
        first.set_sort(ProcessSort::BY_NAME);
        first.toggle_expanded();
        let mut view = first.view.get();
        view.hover_x = Some(42.0);
        first.view.set(view);
        first.scroll.borrow_mut().jump(120.0, 100.0, 500.0);
        *first.presented.borrow_mut() = Some(snapshot_for_test(100, 80 * MIB, &[]));

        assert_eq!(second.view.get().trend_range, TrendRange::OneMinute);
        assert_eq!(second.view.get().filter, ProcessFilter::All);
        assert_eq!(second.view.get().sort, ProcessSort::BY_MEMORY);
        assert!(!second.view.get().expanded);
        assert_eq!(second.view.get().hover_x, None);
        assert_eq!(second.scroll.borrow().offset(), 0.0);
        assert!(second.presented.borrow().is_none());
    }

    #[test]
    fn process_display_is_sensitive_to_row_order() {
        let metric = |pid: u32, name: &str, mb: u64| ProcessMetric {
            pid,
            display_name: name.into(),
            category: ProcessCategory::Web,
            flavor: ProcessFlavor::Web,
            bytes: mb * MIB,
        };
        let mut snapshot = snapshot_for_test(100, 80 * MIB, &[]);
        snapshot.processes.extend([metric(20, "乙", 400), metric(21, "甲", 100)]);
        // 同一批进程换了排序就是换了画面。
        let by_memory = process_display(&snapshot, ProcessFilter::Web, 5, ProcessSort::BY_MEMORY);
        let by_name = process_display(&snapshot, ProcessFilter::Web, 5, ProcessSort::BY_NAME);
        assert_eq!(by_memory.rows[0].name, "乙");
        assert_eq!(by_name.rows[0].name, "甲");
        assert_ne!(by_memory, by_name);
    }

    #[test]
    fn opening_always_redraws_everything_while_sampling_only_redraws_changes() {
        let mib = MIB;
        let shown = snapshot_for_test(100, 80 * mib, &[(20, 20 * mib)]);
        let same = snapshot_for_test(101, 80 * mib, &[(20, 20 * mib)]);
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
        let mut history = TrendHistory::default();
        for (seconds, mb) in [(0, 100), (10, 110), (20, 125)] {
            history.push(TrendSample {
                wall_time: UNIX_EPOCH + Duration::from_secs(seconds),
                total_bytes: mb * MIB,
            });
        }
        let mut state = ViewState::default();
        // 样本落在横轴 0 / 50 / 100 处。
        let chart = (100.0, 50.0);
        assert!(
            state.set_hover_target(&history, chart, Some(5.0)),
            "进入图表：出现读数"
        );
        assert!(
            !state.set_hover_target(&history, chart, Some(20.0)),
            "同一个样本内移动"
        );
        assert_eq!(state.hover_x, Some(20.0), "仍记录最新位置供下次比较");
        assert!(state.set_hover_target(&history, chart, Some(35.0)), "跨到相邻样本");
        assert!(state.set_hover_target(&history, chart, None), "离开图表：清掉读数");
        assert!(!state.set_hover_target(&history, chart, None), "仍在图表外");
        assert_eq!(state.hover_x, None);
    }

    #[test]
    fn hover_target_only_offers_samples_inside_the_selected_range() {
        let mut state = DashboardState::default();
        // 5 分钟前有一个很高的样本，最近 20 秒内是正常值。
        for (seconds, mb) in [(0, 900), (240, 100), (250, 110), (260, 120)] {
            state.history.push(TrendSample {
                wall_time: UNIX_EPOCH + Duration::from_secs(seconds),
                total_bytes: mb * MIB,
            });
        }
        let chart = (100.0, 50.0);
        let at_left_edge = |state: &DashboardState| {
            hover_target(&state.history, state.trend_range, chart, Some(0.0))
                .map(|sample| sample.total_bytes)
        };
        // 1 分钟档：横轴最左端是窗口内最早的样本，不是 5 分钟前的 900 MB。
        state.set_trend_range(TrendRange::OneMinute);
        assert_eq!(at_left_edge(&state), Some(100 * MIB));
        // 切到 5 分钟档：同一位置命中旧样本。
        state.set_trend_range(TrendRange::FiveMinutes);
        assert_eq!(at_left_edge(&state), Some(900 * MIB));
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
        let baseline = 22.0;
        assert!((baseline_top(baseline, 12.0, false) + ascent(12.0, false) - baseline).abs() < 0.001);
        let center = 54.0;
        let centered = baseline_for_visual_center(12.0, false, center);
        let top = baseline_top(centered, 12.0, false);
        let bottom = font_bottom(centered, 12.0, false);
        assert!(((top + bottom) / 2.0 - center).abs() < 0.001);
        // 升部在上、降部在下，合起来是字的高度
        assert!(ascent(11.0, false) > descent(11.0, false) && descent(11.0, false) > 0.0);
    }
    #[test]
    fn wide_trend_stats_share_chart_top_align_right_and_space_evenly() {
        for width in [520.0, 526.0, 640.0, 1200.0] {
            let trend = trend_layout(width);
            let stats = trend_stats_geometry(width);
            assert_eq!(stats.right, content_grid(width).right);
            assert_eq!(stats.right - stats.left, TREND_WIDE_STAT_WIDTH);
            let first_baseline_offset = TREND_WIDE_STAT_FIRST_BASELINE - SECTION_CONTENT_TOP;
            assert_eq!(stats.baselines[0], trend.chart.y + first_baseline_offset);
            let first_gap = stats.baselines[1] - stats.baselines[0];
            let second_gap = stats.baselines[2] - stats.baselines[1];
            assert!(first_gap > 0.0);
            assert!((first_gap - second_gap).abs() < 0.001);
            assert_eq!(trend.axis_tick_right, trend.chart.x - 8.0);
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
        assert!((wide.bar.y + wide.bar.h / 2.0 - legend_center).abs() < 0.001);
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
            ["共享进程  32%", "网页进程  68%"]
        );
    }

    #[test]
    fn process_row_dot_name_bar_and_value_share_one_centerline() {
        for index in 0..4 {
            let row = process_row_geometry(440.0, index);
            let center_y =
                process_rows_top(440.0) + index as f64 * PROCESS_ROW_H + PROCESS_ROW_H / 2.0;
            assert_eq!(row.dot_center_y, center_y);
            assert_eq!(row.name_center_y, row.dot_center_y);
            let bar_center_y = row.bar_y + PROCESS_BAR_H / 2.0;
            assert_eq!(bar_center_y, row.dot_center_y);
            let baseline = baseline_for_visual_center(11.0, false, row.name_center_y);
            let top = baseline_top(baseline, 11.0, false);
            let bottom = font_bottom(baseline, 11.0, false);
            assert!(((top + bottom) / 2.0 - row.dot_center_y).abs() < 0.001);
        }
    }

    #[test]
    fn section_frames_stack_in_reading_order_at_both_breakpoints() {
        let narrow = section_frames(440.0, 3, true);
        assert_eq!(narrow[0].y, 0.0);
        assert_eq!(narrow[0].h, 121.0);
        assert_eq!(narrow[1].y, 121.0);
        assert_eq!(narrow[1].h, 205.0);
        assert_eq!(narrow[2].y, 326.0);
        assert_eq!(narrow[2].h, 105.0);
        assert_eq!(narrow[3].y, 431.0);
        assert_eq!(narrow[3].h, 183.0);
        assert!(narrow.iter().all(|frame| frame.w == 440.0));
        let wide = section_frames(520.0, 3, true);
        assert_eq!(wide[0].h, 103.0);
        assert_eq!(wide[1].h, 171.0);
        assert_eq!(wide[2].y, 274.0);
        assert_eq!(wide[2].h, 99.0);
        assert_eq!(wide[3].y, 373.0);
        assert_eq!(wide[3].h, 183.0);
        for frames in [narrow, wide] {
            for pair in frames.windows(2) {
                assert!((pair[0].y + pair[0].h - pair[1].y).abs() < 0.01);
            }
        }
    }

    #[test]
    fn trend_rect_uses_section_width_at_the_breakpoint() {
        let narrow = trend_chart_rect(440.0);
        assert_eq!(narrow.x, 66.0);
        assert_eq!(narrow.y, 40.0);
        assert_eq!(narrow.w, 356.0);
        assert_eq!(narrow.h, 96.0);
        let wide = trend_chart_rect(520.0);
        assert_eq!(wide.w, 232.0);
        assert_eq!(wide.h, 96.0);
    }
    /// 一个摆在 440 × 300 可视区里的面板，装着 8 个页面进程：整页比可视区高，才有滚动可测
    fn tall_panel(web: Vec<(u32, u64)>) -> (StatsPanel, [Frame; 4]) {
        let panel = testing::fresh();
        STATS.with(|slot| {
            let mut state = slot.borrow_mut();
            *state = DashboardState::default();
            state.accept(snapshot_for_test(100, 80 * MIB, &web));
        });
        testing::place(&panel, (100.0, 50.0, 440.0, 300.0), Scale(1.0));
        let frames = section_frames(440.0, 5, true);
        assert!(frames[3].bottom() > 300.0, "整页比可视区高");
        (panel, frames)
    }

    #[test]
    fn clicks_follow_the_scrolled_page() {
        let web: Vec<(u32, u64)> = (1..=8u32).map(|i| (i, (100 - u64::from(i) * 5) * MIB)).collect();
        let (panel, frames) = tall_panel(web);
        // 鼠标坐标是相对内容区的，不含内容区自己的位置（100, 50）
        // 没滚动时，趋势区右上角的时间分段卡
        let cell = trend_range_segments(440.0)[2].cell;
        assert!(panel.on_down((cell.x + cell.w / 2.0) as f32, (frames[1].y + 18.0) as f32, 440.0, 300.0));
        assert_eq!(panel.view.get().trend_range, TrendRange::FiveMinutes);
        // 往下卷三格（180）
        assert!(panel.on_wheel(-3.0, 440.0, 300.0));
        assert_eq!(panel.scroll.borrow().offset(), 180.0);
        let scrolled = |y: f64| (frames[3].y + y - 180.0) as f32;
        // 进程区标题行上的筛选
        let centers = process_filter_geometry(440.0).centers;
        assert!(panel.on_down(centers[2] as f32, scrolled(18.0), 440.0, 300.0));
        assert_eq!(panel.view.get().filter, ProcessFilter::Web);
        // 排序：点「名称」
        let sort = process_sort_geometry(440.0).cells[1].cell;
        assert!(panel.on_down((sort.x + sort.w / 2.0) as f32, scrolled(sort.y + sort.h / 2.0), 440.0, 300.0));
        assert_eq!(panel.view.get().sort, ProcessSort::BY_NAME);
        // 「查看全部」那一行
        let expand_y = process_rows_top(440.0) + 5.0 * PROCESS_ROW_H + PROCESS_EXPAND_H / 2.0;
        assert!(panel.on_down(30.0, scrolled(expand_y), 440.0, 300.0));
        assert!(panel.view.get().expanded);
        // 筛选换掉之后展开状态收回去：再点筛选「全部」
        assert!(panel.on_down(centers[0] as f32, scrolled(18.0), 440.0, 300.0));
        assert!(!panel.view.get().expanded);
        // 什么都没点着的地方
        assert!(!panel.on_down(30.0, scrolled(5.0), 440.0, 300.0));
    }

    #[test]
    fn hover_readout_follows_the_chart_on_the_scrolled_page() {
        let (panel, frames) = tall_panel(vec![(20, 20 * MIB)]);
        let chart = trend_chart_rect(440.0);
        let inside = (frames[1].y + chart.y + 40.0) as f32;
        // 指到图表中间：悬停的横坐标是相对图表左端的
        assert!(panel.on_move(200.0, inside, 440.0, 300.0));
        assert_eq!(panel.view.get().hover_x, Some(200.0 - 66.0));
        // 图表左边（纵轴刻度那一列）
        assert!(panel.on_move(30.0, inside, 440.0, 300.0));
        assert_eq!(panel.view.get().hover_x, None);
        // 离开面板：本来就没有读数，不算变化
        assert!(!panel.on_leave(440.0));
    }

    #[test]
    fn short_pages_do_not_scroll_and_long_ones_stop_at_the_end() {
        let panel = testing::fresh();
        STATS.with(|slot| {
            let mut state = slot.borrow_mut();
            *state = DashboardState::default();
            state.accept(snapshot_for_test(100, 80 * MIB, &[(20, 20 * MIB)]));
        });
        // 整页（约 500 高）比可视区矮：卷不动
        testing::place(&panel, (0.0, 0.0, 440.0, 700.0), Scale(1.0));
        assert!(!panel.on_wheel(-3.0, 440.0, 700.0));
        assert_eq!(panel.scroll.borrow().offset(), 0.0);
        // 可视区变矮：偏移收进范围，滚到底就停
        testing::place(&panel, (0.0, 0.0, 440.0, 300.0), Scale(1.0));
        let content_h = panel.content_height(440.0, 300.0);
        assert!(panel.on_wheel(-100.0, 440.0, 300.0));
        assert_eq!(panel.scroll.borrow().offset(), content_h - 300.0);
    }
}

/// 离屏预览（核对排版，不上屏）。一套假数据照着真实情况编：
/// 壳、页面引擎的主进程、GPU、两个辅助进程，外加四个页面进程。
///
///   cargo test -p shell-windows --lib -- --ignored render_stats_preview --nocapture
#[cfg(test)]
mod preview {
    use super::*;
    use super::super::model::{ProcessCategory, ProcessMetric};
    use crate::drawer::{self, Drawer};

    const MIB: u64 = 1024 * 1024;
    const FIXTURE_EPOCH: u64 = 1_760_000_000;
    /// 预览图四周的留白（逻辑像素）
    const PAD: f32 = 16.0;

    fn process(
        pid: u32,
        name: &str,
        flavor: ProcessFlavor,
        category: ProcessCategory,
        mb: u64,
    ) -> ProcessMetric {
        ProcessMetric {
            pid,
            display_name: name.into(),
            category,
            flavor,
            bytes: mb * MIB,
        }
    }

    fn fixture_snapshot(seconds: f64, growth_mb: u64, pressure: Option<i32>) -> StatsSnapshot {
        let processes = vec![
            process(100, "X1Browser（本体）", ProcessFlavor::Shell, ProcessCategory::Kernel, 509 + growth_mb),
            process(101, "WebView2（主进程）", ProcessFlavor::Browser, ProcessCategory::Kernel, 156),
            process(102, "WebView2 GPU", ProcessFlavor::Gpu, ProcessCategory::Kernel, 68),
            process(103, "WebView2 辅助进程 4312", ProcessFlavor::Utility, ProcessCategory::Kernel, 42),
            process(104, "WebView2 沙箱助手", ProcessFlavor::SandboxHelper, ProcessCategory::Kernel, 18),
            process(200, "页面进程 5678", ProcessFlavor::Web, ProcessCategory::Web, 768),
            process(201, "页面进程 5712", ProcessFlavor::Web, ProcessCategory::Web, 610),
            process(202, "页面进程 5801", ProcessFlavor::Web, ProcessCategory::Web, 243),
            process(203, "页面进程 5920", ProcessFlavor::Web, ProcessCategory::Web, 192),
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
        let chart = trend_chart_rect(440.0);
        let hover_x = chart.w * 0.58;
        let chart_geometry = geometry(&state.history, state.trend_range, chart.w, chart.h).unwrap();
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
    /// 把一份状态画成一张图：抽屉标题栏 + 整页（不滚动，整页多高图就多高）
    fn render_fixture(width: f32, state: DashboardState, name: &str) {
        render_fixture_scaled(Scale(1.0), width, state, name);
    }

    /// 同上，按给定的显示缩放画。125% 这种缩放下字号落在半个设备像素上，字还锐不锐得这样看
    fn render_fixture_scaled(s: Scale, width: f32, state: DashboardState, name: &str) {
        use windows::Win32::Graphics::Gdi::{GetDC, ReleaseDC};

        STATS.with(|slot| *slot.borrow_mut() = state);
        let panel = testing::fresh();
        // 先摆一下，问出整页多高
        testing::place(&panel, (PAD, PAD + drawer::HEADER_H, width, 100.0), s);
        let page = panel.content_height(width, 0.0);
        let (w, h) = (s.px(width + PAD * 2.0), s.px(page + drawer::HEADER_H + PAD * 2.0));
        let screen = unsafe { GetDC(None) };
        let c = Canvas::new(screen, w, h).expect("离屏画布");
        unsafe {
            ReleaseDC(None, screen);
        }
        c.clear(gfx::rgb(0xE8, 0xEA, 0xED));
        let body = (PAD, PAD + drawer::HEADER_H, width, page);
        testing::place(&panel, body, s);
        // 抽屉的标题栏照实画，底下才是面板
        drawer::render_header(&c, s, PAD, PAD, width, Drawer::Stats.title(), false, None, false);
        panel.draw(&c, s, body);
        let path = std::env::temp_dir().join(format!("lite-stats-{name}.png"));
        let saved = c.save_png(&path.to_string_lossy());
        eprintln!("预览图: {}", path.display());
        assert!(saved);
    }

    #[test]
    #[ignore]
    fn render_stats_preview() {
        crate::gfx::startup();
        // 320 是抽屉能拖到的最小宽度；520 起是宽版
        for width in [280.0, 320.0, 440.0, 519.0, 520.0, 640.0] {
            render_fixture(width, full_state(Some(1)), &format!("w{width:.0}-full"));
        }
        // 显示缩放 125%
        for width in [320.0, 440.0, 640.0] {
            render_fixture_scaled(Scale(1.25), width, full_state(Some(1)), &format!("w{width:.0}-full-x125"));
        }
        for (name, state) in [
            ("empty", DashboardState::default()),
            ("first-failure", first_failure_state()),
            ("filter-empty", filter_empty_state()),
            ("web-expanded", web_expanded_state()),
            ("trend-hover", trend_hover_state()),
            ("single", single_state()),
            ("gap", gap_state()),
            ("stale", stale_state()),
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
            render_fixture(440.0, state, name);
        }
    }
}
