//! 历史列表的平台无关视图算法：站点合并、分页与「全部」档热力条。
//! 输入历史记录应按时间从新到旧排列；展开状态等交互状态仍由各平台 UI 管理。

use crate::history::Entry;
use crate::whitelist::site_key;
use std::collections::{HashMap, HashSet};

/// 历史分页支持的每页条数。
pub const PAGE_SIZES: [usize; 3] = [100, 200, 500];

/// 同一站点的历史记录。`children` 包含代表记录，且保持输入顺序。
#[derive(Debug)]
pub struct SiteGroup<'a> {
    pub key: String,
    pub representative: &'a Entry,
    pub children: Vec<&'a Entry>,
    pub count: usize,
}

/// 把新到旧的历史记录按站点归组，组顺序即各组最新记录的顺序。
pub fn group_by_site(entries: &[Entry]) -> Vec<SiteGroup<'_>> {
    let mut groups: Vec<SiteGroup<'_>> = Vec::new();
    let mut indices = HashMap::<String, usize>::new();
    for entry in entries {
        let key = site_key(&entry.url);
        if let Some(&index) = indices.get(&key) {
            let group = &mut groups[index];
            group.children.push(entry);
            group.count += 1;
        } else {
            indices.insert(key.clone(), groups.len());
            groups.push(SiteGroup {
                key,
                representative: entry,
                children: vec![entry],
                count: 1,
            });
        }
    }
    groups
}

/// 合并模式下的一行：站点组头，或展开后的子记录。
#[derive(Debug)]
pub enum MergedItem<'a> {
    Site {
        group: &'a SiteGroup<'a>,
        expanded: bool,
    },
    Child(&'a Entry),
}

/// 展开当前站点组切片。调用方应先分页，因此展开不会把别的页带入当前页。
pub fn expand_groups<'a>(
    groups: &'a [SiteGroup<'a>],
    expanded: &HashSet<String>,
) -> Vec<MergedItem<'a>> {
    let mut items = Vec::new();
    for group in groups {
        let is_expanded = expanded.contains(&group.key);
        items.push(MergedItem::Site {
            group,
            expanded: is_expanded,
        });
        if is_expanded {
            items.extend(group.children.iter().map(|entry| MergedItem::Child(*entry)));
        }
    }
    items
}

/// 一页的元数据；`start..end` 是原输入切片中的半开区间。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Page {
    pub total: usize,
    pub pages: usize,
    pub page: usize,
    pub page_size: usize,
    pub start: usize,
    pub end: usize,
}

impl Page {
    /// 计算分页并夹取页码。空输入也有一页；每页条数 0 按 1 处理。
    pub fn new(total: usize, page: usize, page_size: usize) -> Self {
        let page_size = page_size.max(1);
        let pages = (total / page_size + usize::from(total % page_size != 0)).max(1);
        let page = page.min(pages - 1);
        let start = (page * page_size).min(total);
        let end = start.saturating_add(page_size).min(total);
        Self {
            total,
            pages,
            page,
            page_size,
            start,
            end,
        }
    }
}

/// 对普通记录或站点组做同样的分页，返回元数据和当前页切片。
pub fn page_slice<T>(items: &[T], page: usize, page_size: usize) -> (Page, &[T]) {
    let page = Page::new(items.len(), page, page_size);
    (page, &items[page.start..page.end])
}

/// 一个热力时间桶，范围为 `[start, end)`；最后一条记录会落入末桶。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HeatBucket {
    pub start: i64,
    pub end: i64,
    pub count: usize,
}

/// 热力条缓存：档位 0 红 / 1 橙 / 2 浅黄 / 3 灰（无记录）。
#[derive(Debug, Default, Eq, PartialEq)]
pub struct Heat {
    pub tiers: Vec<u8>,
    pub buckets: Vec<HeatBucket>,
}

/// 与 macOS 一致：按最早/最晚时间等分，小时数夹到 8..48 个桶。
pub fn compute_heat(entries: &[Entry]) -> Heat {
    if entries.is_empty() {
        return Heat::default();
    }
    let min = entries.iter().map(|entry| entry.ts).min().unwrap();
    let max = entries.iter().map(|entry| entry.ts).max().unwrap();
    let span = (max - min).max(1);
    let n = ((span / 3600) as usize).clamp(8, 48);
    let mut counts = vec![0usize; n];
    for entry in entries {
        let index = (((entry.ts - min) as f64 / span as f64) * n as f64) as usize;
        counts[index.min(n - 1)] += 1;
    }
    let max_count = *counts.iter().max().unwrap_or(&0);
    let tiers = counts
        .iter()
        .map(|&count| {
            if count == 0 {
                3
            } else if count * 3 >= max_count * 2 {
                0
            } else if count * 3 >= max_count {
                1
            } else {
                2
            }
        })
        .collect();
    let buckets = (0..n)
        .map(|index| HeatBucket {
            start: min + span * index as i64 / n as i64,
            end: min + span * (index as i64 + 1) / n as i64,
            count: counts[index],
        })
        .collect();
    Heat { tiers, buckets }
}

/// 热力桶提示。纯核心不读取本地时区和当前时间，因此使用 UTC 绝对日期。
pub fn heat_tooltip(bucket: &HeatBucket) -> String {
    let (sy, sm, sd, sh, smin) = utc_parts(bucket.start);
    let (ey, em, ed, eh, emin) = utc_parts(bucket.end);
    format!(
        "{sy:04}-{sm:02}-{sd:02} {sh:02}:{smin:02} ~ \
         {ey:04}-{em:02}-{ed:02} {eh:02}:{emin:02} · {} 条",
        bucket.count
    )
}

/// Unix 秒转 UTC 的年、月、日、时、分（仅做整数历法换算）。
fn utc_parts(ts: i64) -> (i64, i64, i64, i64, i64) {
    let days = ts.div_euclid(86_400);
    let seconds = ts.rem_euclid(86_400);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    if month <= 2 {
        year += 1;
    }
    (year, month, day, seconds / 3_600, seconds % 3_600 / 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: i64, url: &str, ts: i64) -> Entry {
        Entry {
            id,
            ts,
            url: url.to_string(),
            title: format!("标题{id}"),
        }
    }

    fn timed_entries(times: &[i64]) -> Vec<Entry> {
        times
            .iter()
            .enumerate()
            .map(|(index, &ts)| entry(index as i64, "https://example.com/", ts))
            .collect()
    }

    #[test]
    fn site_groups_preserve_order_and_count() {
        assert!(group_by_site(&[]).is_empty());
        let entries = vec![
            entry(1, "https://www.163.com/a", 500),
            entry(2, "https://example.com/x", 400),
            entry(3, "https://dy.163.com/b", 300),
            entry(4, "https://news.example.com/y", 200),
        ];
        let groups = group_by_site(&entries);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].key, "163.com");
        assert_eq!(groups[0].representative.id, 1);
        assert_eq!(groups[0].count, 2);
        assert_eq!(
            groups[0].children.iter().map(|e| e.id).collect::<Vec<_>>(),
            [1, 3]
        );
        assert_eq!(groups[1].key, "example.com");
        assert_eq!(
            groups[1].children.iter().map(|e| e.id).collect::<Vec<_>>(),
            [2, 4]
        );
    }

    #[test]
    fn expanded_items_are_built_after_group_paging() {
        let entries = vec![
            entry(1, "https://a.example.com/1", 400),
            entry(2, "https://other.com/1", 300),
            entry(3, "https://b.example.com/2", 200),
        ];
        let groups = group_by_site(&entries);
        let expanded = HashSet::from(["example.com".to_string()]);
        let (meta, slice) = page_slice(&groups, 0, 1);
        assert_eq!((meta.total, meta.start, meta.end), (2, 0, 1));
        let items = expand_groups(slice, &expanded);
        assert_eq!(items.len(), 3); // 一个组头加两条子记录，不含第二页的组
        assert!(matches!(items[0], MergedItem::Site { expanded: true, .. }));
        assert!(matches!(items[1], MergedItem::Child(e) if e.id == 1));
        assert!(matches!(items[2], MergedItem::Child(e) if e.id == 3));

        let (_, second) = page_slice(&groups, 1, 1);
        let items = expand_groups(second, &expanded);
        assert_eq!(items.len(), 1);
        assert!(matches!(
            items[0],
            MergedItem::Site {
                expanded: false,
                ..
            }
        ));
    }

    #[test]
    fn pages_250_entries_and_clamps_page_number() {
        let entries: Vec<Entry> = (0..250)
            .map(|id| entry(id, "https://example.com/", 1_000 - id))
            .collect();
        let (first, slice) = page_slice(&entries, 0, 100);
        assert_eq!(
            (first.total, first.pages, first.start, first.end),
            (250, 3, 0, 100)
        );
        assert_eq!(slice.len(), 100);
        let (last, slice) = page_slice(&entries, 99, 100);
        assert_eq!((last.page, last.start, last.end), (2, 200, 250));
        assert_eq!(slice.len(), 50);
        assert_eq!(slice.first().unwrap().id, 200);
    }

    #[test]
    fn supports_all_page_sizes_and_empty_input() {
        let entries = timed_entries(&[0; 250]);
        let (page, slice) = page_slice(&entries, 1, 200);
        assert_eq!(
            (page.pages, page.start, page.end, slice.len()),
            (2, 200, 250, 50)
        );
        let (page, slice) = page_slice(&entries, 0, 500);
        assert_eq!(
            (page.pages, page.start, page.end, slice.len()),
            (1, 0, 250, 250)
        );
        let (page, slice) = page_slice::<Entry>(&[], 8, 100);
        assert_eq!((page.page, page.pages, page.start, page.end), (0, 1, 0, 0));
        assert!(slice.is_empty());
    }

    #[test]
    fn heat_counts_tiers_and_tooltip_match_macos_rules() {
        let mut times = vec![0; 6];
        times.extend([3_600, 3_601, 3_602, 7_200, 7_201, 28_800]);
        let entries = timed_entries(&times);
        let heat = compute_heat(&entries);
        assert_eq!(heat.buckets.len(), 8);
        assert_eq!(
            heat.buckets.iter().map(|b| b.count).collect::<Vec<_>>(),
            [6, 3, 2, 0, 0, 0, 0, 1]
        );
        assert_eq!(heat.tiers, [0, 1, 1, 3, 3, 3, 3, 2]);
        assert!(heat.buckets.windows(2).all(|w| w[0].end == w[1].start));
        assert_eq!(
            heat_tooltip(&heat.buckets[1]),
            "1970-01-01 01:00 ~ 1970-01-01 02:00 · 3 条"
        );
    }

    #[test]
    fn heat_handles_empty_single_identical_and_long_spans() {
        assert_eq!(compute_heat(&[]), Heat::default());
        let single = timed_entries(&[1_704_067_200]);
        let heat = compute_heat(&single);
        assert_eq!(heat.buckets.len(), 8);
        assert_eq!(heat.buckets[0].count, 1);
        assert_eq!(heat.tiers, [0, 3, 3, 3, 3, 3, 3, 3]);
        let same = timed_entries(&[42, 42, 42]);
        let heat = compute_heat(&same);
        assert_eq!(heat.buckets.iter().map(|b| b.count).sum::<usize>(), 3);
        assert_eq!(heat.buckets[0].count, 3);
        assert_eq!(heat.tiers, [0, 3, 3, 3, 3, 3, 3, 3]);
        let long = timed_entries(&[0, 100 * 3_600]);
        assert_eq!(compute_heat(&long).buckets.len(), 48);
    }

    #[test]
    fn tooltip_keeps_full_dates_across_months() {
        let bucket = HeatBucket {
            start: 1_706_743_800, // 2024-01-31 23:30 UTC
            end: 1_706_747_400,   // 2024-02-01 00:30 UTC
            count: 7,
        };
        assert_eq!(
            heat_tooltip(&bucket),
            "2024-01-31 23:30 ~ 2024-02-01 00:30 · 7 条"
        );
    }
}
