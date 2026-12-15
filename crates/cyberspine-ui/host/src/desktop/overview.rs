use cyberspine_ipc::today::time_of_day;
use cyberspine_ui::overview::{Activity, Change, ChangeTone, Period, Recording, TimeKind};

use super::*;

pub(super) const TITLE: TypeStyle = TypeStyle {
    size_px: 26,
    line_height_px: 34,
    weight: 600,
};
const SECTION: TypeStyle = TypeStyle {
    size_px: 17,
    line_height_px: 24,
    weight: 600,
};
const APP_NAME: TypeStyle = TypeStyle {
    size_px: 22,
    line_height_px: 30,
    weight: 600,
};

#[derive(Clone, Copy)]
pub(super) struct Astra {
    pub paper: u32,
    pub nav: u32,
    pub ink: u32,
    pub sub: u32,
    pub line: u32,
    pub green: u32,
    pub mint: u32,
    pub wash: u32,
    pub blue: u32,
    pub violet: u32,
    pub amber: u32,
    pub red: u32,
    pub bg: u32,
}

impl Astra {
    pub(super) fn for_theme(theme: FluentTheme) -> Self {
        match theme {
            FluentTheme::Light => Self {
                paper: 0xffffff,
                nav: 0xeaf0f7,
                ink: 0x192637,
                sub: 0x576b78,
                line: 0xdde5e9,
                green: 0x205fa8,
                mint: 0xe5effb,
                wash: 0xeaf2fc,
                blue: 0x165f9b,
                violet: 0x703ba5,
                amber: 0x8d5000,
                red: 0xb42329,
                bg: 0xf4f6f8,
            },
            FluentTheme::Dark => Self {
                paper: 0x1a242c,
                nav: 0x1a202a,
                ink: 0xe7f1f4,
                sub: 0xa6bbc5,
                line: 0x2c3a45,
                green: 0x83baff,
                mint: 0x203850,
                wash: 0x192b40,
                blue: 0x8dc8ff,
                violet: 0xd3b2ff,
                amber: 0xffcc7e,
                red: 0xffa6a1,
                bg: 0x151922,
            },
        }
    }

    fn tone(self, tone: ChangeTone) -> u32 {
        match tone {
            ChangeTone::Fact => self.blue,
            ChangeTone::Normal => self.green,
            ChangeTone::Inference => self.violet,
            ChangeTone::Failure => self.red,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Detail {
    Foreground,
    Time(String),
    Change(String),
    Segment(i64),
}

fn surface(colors: Astra) -> Div {
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .gap_3()
        .p(px(16.))
        .rounded(px(8.))
        .border_1()
        .border_color(rgb(colors.line))
        .bg(rgb(colors.paper))
}

fn note(colors: Astra) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .px_3()
        .py_2()
        .rounded(px(8.))
        .bg(rgb(colors.nav))
}

fn marker(color: u32) -> Div {
    div()
        .size(px(8.))
        .rounded_full()
        .flex_shrink_0()
        .bg(rgb(color))
}

fn elapsed(ms: u64) -> String {
    let seconds = ms / 1000;
    match seconds {
        0 => "不足 1 秒".into(),
        1..60 => format!("{seconds} 秒"),
        60..3600 => format!("{} 分 {} 秒", seconds / 60, seconds % 60),
        _ => format!(
            "{} 小时 {} 分 {} 秒",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        ),
    }
}

pub(super) fn period_line(period: &Period, show_app: bool) -> String {
    let end = period.started_ms.saturating_add(period.duration_ms as i64);
    let range = format!("{} – {}", time_of_day(period.started_ms), time_of_day(end));
    let duration = elapsed(period.duration_ms);
    if show_app {
        format!(
            "{range} · {} · {duration}",
            period.app.as_deref().unwrap_or("锁屏")
        )
    } else {
        format!("{range} · {duration}")
    }
}

fn row_color(colors: Astra, kind: &TimeKind, index: usize) -> u32 {
    match kind {
        TimeKind::App(_) => [colors.green, colors.blue, 0x669b96, 0x688aa8][index % 4],
        TimeKind::OtherApps => colors.blue,
        TimeKind::Unassigned => 0x8798a6,
        TimeKind::Locked => colors.sub,
    }
}

pub(super) fn change_details(entry: &Change, colors: Astra, tokens: FluentTokens) -> Div {
    note(colors)
        .child(
            text(
                tokens.typography.caption,
                crate::resident::beijing_time(entry.at_ms),
            )
            .text_color(rgb(colors.sub)),
        )
        .children(entry.observed.as_ref().map(|observed| {
            text(tokens.typography.body, format!("事实 · {observed}")).text_color(rgb(colors.blue))
        }))
        .children(entry.assessment.as_ref().map(|assessment| {
            let label = if entry.inferred {
                "AI 推断"
            } else {
                "判断过程"
            };
            let color = if entry.inferred {
                colors.violet
            } else {
                colors.tone(entry.tone)
            };
            text(tokens.typography.body, format!("{label} · {assessment}")).text_color(rgb(color))
        }))
        .children(entry.suggestion.map(|suggestion| {
            text(tokens.typography.body, format!("建议 · {suggestion}"))
                .text_color(rgb(colors.amber))
        }))
}

impl StatusWindow {
    fn disclosure(
        &self,
        id: String,
        detail: Detail,
        label: String,
        row: Div,
        cx: &mut Context<Self>,
    ) -> Button {
        let open = self.detail.as_ref() == Some(&detail);
        Button::new(SharedString::from(id))
            .ghost()
            .accessibility_label(label)
            .toggled(open)
            .w_full()
            .h_auto()
            .min_h(px(36.))
            .justify_start()
            .child(row.child(div().flex_shrink_0().child(if open { "⌄" } else { "›" })))
            .on_click(cx.listener(move |view, _, _, cx| {
                view.detail = if view.detail.as_ref() == Some(&detail) {
                    None
                } else {
                    Some(detail.clone())
                };
                cx.notify();
            }))
    }

    fn render_foreground(
        &self,
        data: Option<&Activity>,
        colors: Astra,
        tokens: FluentTokens,
        cx: &mut Context<Self>,
    ) -> Div {
        let card = div()
            .flex_1()
            .min_w_0()
            .child(text(tokens.typography.caption, "当前前台").text_color(rgb(colors.sub)));
        let Some(span) = data.and_then(|data| data.foreground.as_ref()) else {
            let description = match data.map(|data| data.recording) {
                Some(Recording::Pausing | Recording::Paused) => "记录已暂停。",
                Some(Recording::Running) if data.is_some_and(|data| !data.foreground_enabled) => {
                    "前台记录未开启。"
                }
                Some(Recording::Running) => "暂时没有可确认的前台应用。",
                _ => "暂时读不到前台状态。",
            };
            return card.child(text(tokens.typography.body, description));
        };
        let duration = format!("连续停留 {}", elapsed(span.duration_ms));
        let row = div()
            .flex()
            .items_center()
            .gap_3()
            .w_full()
            .min_w_0()
            .child(
                div()
                    .flex_shrink_0()
                    .size(px(42.))
                    .rounded(px(12.))
                    .bg(rgb(colors.mint))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(marker(colors.green)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(text(APP_NAME, span.app.clone()).text_color(rgb(colors.ink)))
                    .child(
                        text(tokens.typography.caption, duration.clone())
                            .text_color(rgb(colors.green)),
                    ),
            );
        card.child(self.disclosure(
            "foreground-detail".into(),
            Detail::Foreground,
            format!("{}，{duration}，前台详情", span.app),
            row,
            cx,
        ))
        .children((self.detail == Some(Detail::Foreground)).then(|| {
            note(colors)
                .child(text(
                    tokens.typography.body,
                    format!(
                        "首次观察 · {}",
                        crate::resident::beijing_time(span.started_ms)
                    ),
                ))
                .child(text(
                    tokens.typography.body,
                    format!(
                        "最近观察 · {}",
                        crate::resident::beijing_time(span.observed_ms)
                    ),
                ))
        }))
    }

    fn render_distribution(
        &self,
        data: Option<&Activity>,
        colors: Astra,
        tokens: FluentTokens,
        cx: &mut Context<Self>,
    ) -> Div {
        let card = surface(colors).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(text(SECTION, "应用分布"))
                .child(
                    text(tokens.typography.caption, "今天 · 北京时间").text_color(rgb(colors.sub)),
                ),
        );
        let Some(data) = data.and_then(|data| data.distribution.as_ref()) else {
            return card.child(text(tokens.typography.body, "暂时读不到今天的活动记录。"));
        };
        if data.rows.is_empty() {
            return card.child(text(tokens.typography.body, "今天还没有可统计的时段。"));
        }
        let app_rows = data
            .rows
            .iter()
            .filter(|row| matches!(row.kind, TimeKind::App(_) | TimeKind::OtherApps));
        let total: u64 = app_rows.clone().map(|row| row.duration_ms).sum();
        let Some(longest) = app_rows
            .map(|row| row.duration_ms)
            .max()
            .filter(|&ms| ms > 0)
        else {
            return card.child(text(tokens.typography.body, "今天还没有前台应用记录。"));
        };
        let mut applications = 0;
        let rows = data
            .rows
            .iter()
            .enumerate()
            .filter_map(|(index, row)| {
                if !matches!(row.kind, TimeKind::App(_) | TimeKind::OtherApps) {
                    return None;
                }
                applications += 1;
                if applications > 4 && !self.show_all_apps {
                    return None;
                }
                let label = row.kind.label();
                let key = match &row.kind {
                    TimeKind::App(name) => format!("time-app-{name}"),
                    TimeKind::OtherApps => "time-other".into(),
                    TimeKind::Unassigned => "time-unassigned".into(),
                    TimeKind::Locked => "time-locked".into(),
                };
                let open = self.detail.as_ref().is_some_and(
                    |detail| matches!(detail, Detail::Time(current) if *current == key),
                );
                let duration = elapsed(row.duration_ms);
                let content = div()
                    .flex()
                    .items_center()
                    .w_full()
                    .gap_3()
                    .child(marker(row_color(colors, &row.kind, index)))
                    .child(
                        text(tokens.typography.body, label.to_owned())
                            .flex_1()
                            .min_w_0()
                            .text_color(rgb(colors.ink)),
                    )
                    .child(
                        text(tokens.typography.body_strong, duration.clone())
                            .flex_shrink_0()
                            .text_color(rgb(colors.ink)),
                    );
                let button = self.disclosure(
                    key.clone(),
                    Detail::Time(key),
                    format!("{label}，{duration}，查看时段"),
                    content,
                    cx,
                );
                Some(
                    div()
                        .child(button)
                        .child(
                            div()
                                .h(px(5.))
                                .mx_3()
                                .mb_1()
                                .rounded_full()
                                .bg(rgb(colors.nav))
                                .child(
                                    div()
                                        .h_full()
                                        .rounded_full()
                                        .bg(rgb(row_color(colors, &row.kind, index)))
                                        .w(relative(row.duration_ms as f32 / longest as f32)),
                                ),
                        )
                        .children(open.then(|| {
                            let percentage = row.duration_ms as f64 * 100.0 / total as f64;
                            let basis = match row.kind {
                                TimeKind::Unassigned => "活动记录之间没有归属的空档。",
                                TimeKind::Locked => "后台明确观察到的锁屏时段。",
                                TimeKind::OtherApps => "已识别、超出单独列出范围的应用。",
                                TimeKind::App(_) => "同一应用的前台记录合计。",
                            };
                            note(colors)
                                .child(text(
                                    tokens.typography.body,
                                    format!("{basis} 占前台应用时长 {percentage:.1}%。"),
                                ))
                                .children(
                                    (!row.periods.is_empty())
                                        .then(|| text(tokens.typography.caption, "最近时段")),
                                )
                                .children(row.periods.iter().map(|period| {
                                    text(
                                        tokens.typography.caption,
                                        period_line(
                                            period,
                                            matches!(row.kind, TimeKind::OtherApps),
                                        ),
                                    )
                                }))
                                .children(row.periods.is_empty().then(|| {
                                    text(
                                        tokens.typography.caption,
                                        "最近记录中没有可展开的对应时段。",
                                    )
                                }))
                        })),
                )
            })
            .collect::<Vec<_>>();
        card.child(div().flex().flex_col().children(rows))
            .children((applications > 4).then(|| {
                Button::new("toggle-app-list")
                    .ghost()
                    .label(if self.show_all_apps {
                        "收起应用列表"
                    } else {
                        "显示其余应用"
                    })
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.show_all_apps = !view.show_all_apps;
                        cx.notify();
                    }))
            }))
    }

    fn render_changes(
        &self,
        now: Instant,
        colors: Astra,
        tokens: FluentTokens,
        cx: &mut Context<Self>,
    ) -> Div {
        let overview = self.source.overview(now);
        let entries = overview
            .map_or_else(Vec::new, |overview| overview.recent_changes())
            .into_iter()
            .filter(|entry| entry.assessment.is_some())
            .collect::<Vec<_>>();
        let card = surface(colors).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(text(SECTION, "最近判断"))
                .child(
                    Button::new("open-judgements")
                        .ghost()
                        .label("查看判断 ›")
                        .on_click(
                            cx.listener(|view, _, _, cx| view.select_page(Page::Judgement, cx)),
                        ),
                ),
        );
        if entries.is_empty() {
            return card.child(text(
                tokens.typography.body,
                if overview.is_some_and(|data| data.activity.is_some() || data.judgements.is_some())
                {
                    "暂无判断记录。"
                } else {
                    "暂时读不到判断记录。"
                },
            ));
        }
        card.child(text(tokens.typography.caption, "北京时间").text_color(rgb(colors.sub)))
            .children(
                entries
                    .into_iter()
                    .take(3)
                    .enumerate()
                    .map(|(index, entry)| {
                        let open = self.detail.as_ref().is_some_and(
                            |detail| matches!(detail, Detail::Change(id) if *id == entry.id),
                        );
                        let time = time_of_day(entry.at_ms);
                        let row = div()
                            .flex()
                            .items_center()
                            .w_full()
                            .gap_3()
                            .child(marker(colors.tone(entry.tone)))
                            .child(
                                text(tokens.typography.body, entry.label.clone())
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(rgb(colors.tone(entry.tone))),
                            )
                            .child(
                                text(tokens.typography.caption, time.clone())
                                    .flex_shrink_0()
                                    .text_color(rgb(colors.sub)),
                            );
                        div()
                            .border_b_1()
                            .border_color(rgb(colors.line))
                            .child(self.disclosure(
                                format!("change-{index}-{}", entry.id),
                                Detail::Change(entry.id.clone()),
                                format!("{time}，{}，查看详情", entry.label),
                                row,
                                cx,
                            ))
                            .children(open.then(|| change_details(entry, colors, tokens)))
                    }),
            )
    }

    pub(super) fn render_activity_chart(
        &self,
        data: Option<&Activity>,
        overview: bool,
        colors: Astra,
        tokens: FluentTokens,
        cx: &mut Context<Self>,
    ) -> Div {
        let card = surface(colors).child(
            div()
                .flex()
                .justify_between()
                .items_center()
                .gap_2()
                .child(text(SECTION, "今日活动"))
                .children(overview.then(|| {
                    Button::new("open-timeline")
                        .ghost()
                        .label("活动时间线 ›")
                        .on_click(cx.listener(|view, _, _, cx| view.select_page(Page::Today, cx)))
                })),
        );
        let Some(history) = data.and_then(|data| data.distribution.as_ref()) else {
            return card.child(text(tokens.typography.body, "暂时读不到今天的活动记录。"));
        };
        let recent = &history.recent;
        let (Some(first), Some(last)) = (recent.last(), recent.first()) else {
            return card.child(text(tokens.typography.body, "今天还没有活动时段。"));
        };
        let start = first.started_ms;
        let end = last.started_ms.saturating_add_unsigned(last.duration_ms);
        let span = end.abs_diff(start);
        let palette = [
            colors.blue,
            colors.amber,
            0x667891,
            if colors.paper == 0xffffff {
                0xbdc8d5
            } else {
                0x495466
            },
        ];
        let labels = ["活跃", "闲置", "锁屏", "未知"];
        let mut periods = Vec::new();
        let mut previous_end = start;
        for period in recent.iter().rev() {
            if period.started_ms > previous_end {
                periods.push((
                    3,
                    Period {
                        app: None,
                        started_ms: previous_end,
                        duration_ms: period.started_ms.abs_diff(previous_end),
                    },
                ));
            }
            periods.push((if period.app.is_some() { 0 } else { 2 }, period.clone()));
            previous_end = period
                .started_ms
                .saturating_add_unsigned(period.duration_ms);
        }
        let active_detail = periods
            .iter()
            .find(|(_, period)| self.detail == Some(Detail::Segment(period.started_ms)));
        let describe = |kind: usize, period: &Period| {
            format!(
                "{} · {}",
                period.app.as_deref().unwrap_or(labels[kind]),
                period_line(period, false)
            )
        };
        let bar = div()
            .flex()
            .gap(px(1.))
            .h(px(42.))
            .w_full()
            .rounded(px(4.))
            .overflow_hidden()
            .bg(rgb(colors.nav))
            .children(periods.iter().map(|(kind, period)| {
                let start = period.started_ms;
                let selected = self.detail == Some(Detail::Segment(start));
                Button::new(("activity-segment", start as usize))
                    .ghost()
                    .accessibility_label(describe(*kind, period))
                    .tooltip(describe(*kind, period))
                    .w(relative(period.duration_ms as f32 / span as f32))
                    .min_w(px(4.))
                    .flex_shrink_1()
                    .h_full()
                    .p_0()
                    .rounded(px(2.))
                    .bg(rgb(palette[*kind]))
                    .border_1()
                    .border_color(if selected {
                        rgb(colors.ink).into()
                    } else {
                        transparent_black()
                    })
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.detail = (!selected).then_some(Detail::Segment(start));
                        cx.notify();
                    }))
            }));
        let axis = div()
            .flex()
            .justify_between()
            .children([start, end].map(|ms| {
                text(tokens.typography.caption, time_of_day(ms)).text_color(rgb(colors.sub))
            }));
        let mut today_ms = [0; 4];
        for row in &history.rows {
            let kind = match row.kind {
                TimeKind::App(_) | TimeKind::OtherApps => 0,
                TimeKind::Locked => 2,
                TimeKind::Unassigned => 3,
            };
            today_ms[kind] += row.duration_ms;
        }
        let legend = div()
            .flex()
            .flex_wrap()
            .gap_3()
            .children(labels.into_iter().enumerate().map(|(index, label)| {
                let value = (today_ms[index] > 0)
                    .then(|| format!("{label} {}", elapsed(today_ms[index])))
                    .unwrap_or_else(|| label.into());
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(marker(palette[index]))
                    .child(text(tokens.typography.caption, value).text_color(rgb(colors.sub)))
            }));
        card.child(
            text(tokens.typography.caption, "最近有记录的时段 · 北京时间")
                .text_color(rgb(colors.sub)),
        )
        .child(div().flex().flex_col().gap_1().child(bar).child(axis))
        .child(text(tokens.typography.caption, "今日合计 · 北京时间").text_color(rgb(colors.sub)))
        .child(legend)
        .child(
            text(
                tokens.typography.caption,
                "活跃表示有前台记录。历史空档显示为未知，闲置暂无独立记录。",
            )
            .text_color(rgb(colors.sub)),
        )
        .children(active_detail.map(|(kind, period)| {
            note(colors).child(text(tokens.typography.body, describe(*kind, period)))
        }))
        .child(text(tokens.typography.body_strong, "最近记录"))
        .children(
            periods
                .iter()
                .rev()
                .take(if overview { 3 } else { periods.len() })
                .map(|(kind, period)| {
                    let description = describe(*kind, period);
                    let row = div()
                        .flex()
                        .w_full()
                        .items_center()
                        .gap_2()
                        .child(marker(palette[*kind]))
                        .child(
                            text(tokens.typography.body, description.clone())
                                .flex_1()
                                .min_w_0(),
                        );
                    let open = self.detail == Some(Detail::Segment(period.started_ms));
                    let details = format!(
                        "开始 {} · 结束 {}",
                        time_of_day(period.started_ms),
                        time_of_day(
                            period
                                .started_ms
                                .saturating_add_unsigned(period.duration_ms)
                        )
                    );
                    // The recent rows offer a full size target for very short chart segments.
                    div()
                        .child(self.disclosure(
                            format!("period-{}", period.started_ms),
                            Detail::Segment(period.started_ms),
                            description,
                            row,
                            cx,
                        ))
                        .children(
                            open.then(|| {
                                note(colors).child(text(tokens.typography.caption, details))
                            }),
                        )
                }),
        )
    }

    pub(super) fn render_overview(
        &self,
        now: Instant,
        colors: Astra,
        tokens: FluentTokens,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let data = self
            .source
            .overview(now)
            .and_then(|overview| overview.activity.as_ref());
        let (state, ink) = match data.map(|data| data.recording) {
            Some(Recording::Running) => ("正在记录", colors.green),
            Some(Recording::Pausing) => ("正在暂停", colors.amber),
            Some(Recording::Paused) => ("记录已暂停", colors.amber),
            _ => ("后台状态不可用", colors.sub),
        };
        let sensors = data.and_then(|data| data.sensors.as_ref());
        let wifi = match sensors {
            Some(sensors) if !sensors.wifi_enabled => "未开启感知",
            Some(sensors) => match sensors.wifi_connected {
                Some(true) => "已连接",
                Some(false) => "未连接",
                None => "暂时读不到",
            },
            None if data.is_some_and(|data| data.recording == Recording::Paused) => "记录已暂停",
            None => "暂时读不到",
        };
        let sensor_line = |label, enabled| format!("{label} {}", if enabled { "开" } else { "关" });
        let sources = data.map_or_else(
            || "暂时读不到".into(),
            |data| {
                let foreground = sensor_line("前台", data.foreground_enabled);
                sensors.map_or_else(
                    || foreground.clone(),
                    |sensors| {
                        format!(
                            "{foreground} · {} · {} · {}",
                            sensor_line("空闲", sensors.idle_enabled),
                            sensor_line("Wi-Fi", sensors.wifi_enabled),
                            sensor_line("电源", sensors.power_enabled)
                        )
                    },
                )
            },
        );
        let narrow = window.viewport_size().width < px(900.);
        let status_item = |label: &'static str, value: String| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(text(tokens.typography.caption, label).text_color(rgb(colors.sub)))
                .child(text(tokens.typography.body_strong, value))
        };
        let live = surface(colors)
            .bg(rgb(colors.wash))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(text(SECTION, "实时状态"))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(marker(ink))
                            .child(text(tokens.typography.caption, state).text_color(rgb(ink))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_4()
                    .items_start()
                    .child(self.render_foreground(data, colors, tokens, cx))
                    .child(status_item("Wi-Fi", wifi.into()))
                    .child(status_item("感知开关", sources))
                    .child(
                        Button::new("open-settings")
                            .ghost()
                            .label("设置 ›")
                            .on_click(
                                cx.listener(|view, _, _, cx| view.select_page(Page::Settings, cx)),
                            ),
                    ),
            );
        let left = self.render_activity_chart(data, true, colors, tokens, cx);
        let right = div()
            .flex()
            .flex_col()
            .gap_3()
            .min_w_0()
            .child(self.render_distribution(data, colors, tokens, cx))
            .child(self.render_changes(now, colors, tokens, cx));
        let history = if narrow {
            div().flex().flex_col().gap_3().child(left).child(right)
        } else {
            div()
                .flex()
                .items_start()
                .gap_3()
                .child(left.flex_1())
                .child(right.w(relative(0.39)))
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .min_w_0()
            .child(text(TITLE, "今日概览"))
            .child(live)
            .children(
                (!self
                    .review_interaction
                    .feed(&self.source, now)
                    .cards()
                    .is_empty())
                .then(|| {
                    Button::new("overview-pending")
                        .label("查看待确认动作")
                        .on_click(cx.listener(|view, _, _, cx| view.select_page(Page::Pending, cx)))
                }),
            )
            .child(text(SECTION, "历史记录"))
            .child(history)
    }
}
