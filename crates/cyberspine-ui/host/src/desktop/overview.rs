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
    size_px: 28,
    line_height_px: 36,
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
    pub warm: u32,
    pub red: u32,
    pub bg: u32,
}

impl Astra {
    pub(super) fn for_theme(theme: FluentTheme) -> Self {
        match theme {
            FluentTheme::Light => Self {
                paper: 0xffffff,
                nav: 0xedf1f4,
                ink: 0x192c36,
                sub: 0x576b78,
                line: 0xdde5e9,
                green: 0x007765,
                mint: 0xdbf3ec,
                wash: 0xe4f6f1,
                blue: 0x165f9b,
                violet: 0x703ba5,
                amber: 0x8d5000,
                warm: 0xffefd5,
                red: 0xb42329,
                bg: 0xf4f6f8,
            },
            FluentTheme::Dark => Self {
                paper: 0x1a242c,
                nav: 0x141e25,
                ink: 0xe7f1f4,
                sub: 0xa6bbc5,
                line: 0x2c3a45,
                green: 0x67dfc8,
                mint: 0x173e39,
                wash: 0x163730,
                blue: 0x8dc8ff,
                violet: 0xd3b2ff,
                amber: 0xffcc7e,
                warm: 0x453522,
                red: 0xffa6a1,
                bg: 0x10171d,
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
    Review(ReviewItemId),
}

fn surface(colors: Astra) -> Div {
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .gap_3()
        .p(px(22.))
        .rounded(px(15.))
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
        let card = surface(colors)
            .bg(rgb(colors.wash))
            .child(text(SECTION, "当前前台"));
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
                .child(text(
                    tokens.typography.caption,
                    "连续停留计算到最近一次观察。同一应用内的窗口切换和窗口数无法从这些记录得出。",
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
                .child(text(SECTION, "前台时间分布"))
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
        let total: u64 = data.rows.iter().map(|row| row.duration_ms).sum();
        let bar = div()
            .flex()
            .h(px(14.))
            .w_full()
            .overflow_hidden()
            .rounded(px(5.))
            .children(data.rows.iter().enumerate().map(|(index, row)| {
                div()
                    .h_full()
                    .flex_shrink_0()
                    .w(relative(row.duration_ms as f32 / total as f32))
                    .bg(rgb(row_color(colors, &row.kind, index)))
            }));
        let mut applications = 0;
        let rows = data
            .rows
            .iter()
            .enumerate()
            .filter_map(|(index, row)| {
                if matches!(row.kind, TimeKind::App(_)) {
                    applications += 1;
                    if applications > 5 && !self.show_all_apps {
                        return None;
                    }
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
                Some(div().child(button).children(open.then(|| {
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
                            format!("{basis} 占统计时段 {percentage:.1}%。"),
                        ))
                        .children(
                            (!row.periods.is_empty())
                                .then(|| text(tokens.typography.caption, "最近时段")),
                        )
                        .children(row.periods.iter().map(|period| {
                            text(
                                tokens.typography.caption,
                                period_line(period, matches!(row.kind, TimeKind::OtherApps)),
                            )
                        }))
                        .children(row.periods.is_empty().then(|| {
                            text(
                                tokens.typography.caption,
                                "最近记录中没有可展开的对应时段。",
                            )
                        }))
                })))
            })
            .collect::<Vec<_>>();
        card.child(bar)
            .child(div().flex().flex_col().children(rows))
            .children((applications > 5).then(|| {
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
            .child(
                text(
                    tokens.typography.caption,
                    "按有记录的范围统计，包含记录之间的空档。",
                )
                .text_color(rgb(colors.sub)),
            )
    }

    fn render_changes(
        &self,
        now: Instant,
        data: Option<&Activity>,
        colors: Astra,
        tokens: FluentTokens,
        cx: &mut Context<Self>,
    ) -> Div {
        let entries = self
            .source
            .overview(now)
            .map_or_else(Vec::new, |overview| overview.recent_changes());
        let card = surface(colors).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(text(SECTION, "最近变化"))
                .child(
                    Button::new("changes-open-log")
                        .ghost()
                        .label("打开日志")
                        .on_click(cx.listener(|view, _, _, cx| view.select_page(Page::Log, cx))),
                ),
        );
        if entries.is_empty() {
            return card.child(text(
                tokens.typography.body,
                if data.is_some() {
                    "暂时没有可显示的变化。"
                } else {
                    "暂时读不到变化记录。"
                },
            ));
        }
        let more = entries.len() > 5;
        card.child(text(tokens.typography.caption, "北京时间").text_color(rgb(colors.sub)))
            .children(
                entries
                    .into_iter()
                    .take(if self.show_all_changes { usize::MAX } else { 5 })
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
            .children(more.then(|| {
                Button::new("toggle-changes")
                    .ghost()
                    .label(if self.show_all_changes {
                        "收起较早变化"
                    } else {
                        "显示更多变化"
                    })
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.show_all_changes = !view.show_all_changes;
                        cx.notify();
                    }))
            }))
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
        let (state, ink, fill) = match data.map(|data| data.recording) {
            Some(Recording::Running) if data.is_some_and(|data| !data.foreground_enabled) => {
                ("后台运行", colors.green, colors.mint)
            }
            Some(Recording::Running) => ("记录中", colors.green, colors.mint),
            Some(Recording::Pausing) => ("正在暂停", colors.amber, colors.warm),
            Some(Recording::Paused) => ("记录已暂停", colors.amber, colors.warm),
            _ => ("后台状态不可用", colors.sub, colors.nav),
        };
        let main = div()
            .flex()
            .flex_col()
            .min_w_0()
            .flex_1()
            .gap_4()
            .child(self.render_foreground(data, colors, tokens, cx))
            .child(self.render_distribution(data, colors, tokens, cx))
            .child(self.render_changes(now, data, colors, tokens, cx));
        let reviews = self.review_interaction.feed(&self.source, now);
        let pending = (!reviews.cards().is_empty()).then(|| {
            surface(colors)
                .bg(rgb(colors.warm))
                .child(text(SECTION, "待确认事项").text_color(rgb(colors.amber)))
                .children(reviews.cards().iter().map(|card| {
                    let id = card.id();
                    let summary = self.review_target(id, now).map_or_else(
                        || card.description_zh_cn().to_owned(),
                        |name| format!("打开 {name}"),
                    );
                    let open = self.detail == Some(Detail::Review(id));
                    let row = div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .w_full()
                        .child(marker(colors.amber))
                        .child(
                            text(tokens.typography.body, summary.clone())
                                .flex_1()
                                .min_w_0()
                                .text_color(rgb(colors.ink)),
                        );
                    div()
                        .child(self.disclosure(
                            format!("review-details-{}", id.0),
                            Detail::Review(id),
                            format!("{summary}，查看待确认动作"),
                            row,
                            cx,
                        ))
                        .children(open.then(|| {
                            self.review_card(
                                card,
                                now,
                                self.approval_focused(window, now),
                                tokens,
                                cx,
                            )
                        }))
                }))
        });
        let wide = window.viewport_size().width >= px(1060.);
        let layout = div().flex().gap_4().items_start();
        let layout = if wide {
            layout
                .child(main)
                .children(pending.map(|card| card.w(px(310.)).flex_shrink_0()))
        } else {
            layout
                .flex_col()
                .children(pending.map(|card| card.w_full()))
                .child(main.w_full())
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(text(TITLE, "概览"))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .rounded(px(6.))
                            .px_2()
                            .py_1()
                            .bg(rgb(fill))
                            .child(marker(ink))
                            .child(text(tokens.typography.caption, state).text_color(rgb(ink))),
                    ),
            )
            .children(self.review_interaction.feedback().map(|feedback| {
                text(tokens.typography.body, feedback)
                    .id("overview-review-status")
                    .role(Role::Status)
            }))
            .child(layout)
    }
}
