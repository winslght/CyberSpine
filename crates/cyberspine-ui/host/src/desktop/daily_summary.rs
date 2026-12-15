use std::time::{SystemTime, UNIX_EPOCH};

use cyberspine_ipc::today::{
    segment_line,
    summary::{DailySummary, Evidence, Row, SummaryState},
    summary_duration,
};

use super::*;

const PAGE_SIZE: usize = 12;
const COVERAGE: &str = "只统计已有记录。空白时段可能是空闲、暂停或未能记录，无法算作离开。";

#[derive(Default)]
pub(super) struct SummaryPage {
    result: Option<Result<DailySummary, ()>>,
    read: Option<Task<()>>,
    detail: Option<Detail>,
}

#[derive(Clone, Copy)]
struct Detail {
    row: Row,
    page: usize,
}

fn row_title(row: Row) -> &'static str {
    match row {
        Row::Active => "前台活跃合计",
        Row::Focus => "专注 Top 3",
        Row::Interruptions => "被打断次数",
        Row::Away => "锁屏/离开合计",
        Row::Longest => "最长的连续专注",
    }
}

impl StatusWindow {
    fn generate_summary(&mut self, cx: &mut Context<Self>) {
        if self.summary.read.is_some() {
            return;
        }
        self.summary.result = None;
        self.summary.detail = None;
        let read = cx.background_spawn(async {
            crate::resident::ui_client()
                .and_then(|client| client.daily_activity_summary())
                .ok_or(())
        });
        self.summary.read = Some(cx.spawn(async move |view, cx| {
            let result = read.await;
            let _ = view.update(cx, |view, cx| {
                view.summary.result = Some(result);
                view.summary.read = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn current_summary(&self) -> Option<&DailySummary> {
        let Ok(summary) = self.summary.result.as_ref()? else {
            return None;
        };
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
        summary
            .is_for_day_of(i64::try_from(now.as_millis()).ok()?)
            .then_some(summary)
    }

    pub(super) fn show_summary_details(&self) -> bool {
        self.summary.detail.is_some() && self.current_summary().is_some()
    }

    fn periods_button(&self, id: &'static str, row: Row, cx: &mut Context<Self>) -> Button {
        Button::new(id)
            .label("查看时段")
            .on_click(cx.listener(move |view, _, _, cx| {
                view.summary.detail = Some(Detail { row, page: 0 });
                cx.notify();
            }))
    }

    pub(super) fn render_summary(&self, tokens: FluentTokens, cx: &mut Context<Self>) -> Div {
        let busy = self.summary.read.is_some();
        let view = div()
            .flex()
            .flex_col()
            .gap(px(f32::from(tokens.spacing_px[2])))
            .child(
                Button::new("generate-daily-summary")
                    .label("生成本日小结")
                    .disabled(busy)
                    .on_click(cx.listener(|view, _, _, cx| view.generate_summary(cx))),
            );
        let Some(summary) = self.current_summary() else {
            let status = if busy {
                Some("正在读取今天的记录。")
            } else if matches!(self.summary.result, Some(Err(()))) {
                Some("暂时读不到今天的记录，请重试。")
            } else {
                None
            };
            return view.children(status.map(|line| {
                text(tokens.typography.body, line)
                    .id("summary-status")
                    .role(Role::Status)
            }));
        };
        match summary.state() {
            SummaryState::Empty => {
                return view.child(text(tokens.typography.body, "今天还没有时段记录。"));
            }
            SummaryState::Short => {
                return view.child(
                    summary_row(
                        tokens,
                        format!(
                            "今天记录不足 1 小时，共记录 {} 分钟",
                            summary.active_minutes()
                        ),
                    )
                    .child(caption(tokens, "按已记录的前台活跃时段计算。"))
                    .child(self.periods_button("summary-active", Row::Active, cx))
                    .child(caption(tokens, COVERAGE)),
                );
            }
            SummaryState::Ready => {}
        }

        let focus = summary
            .evidence(Row::Focus)
            .filter_map(|evidence| match evidence {
                Evidence::Segment(segment) => Some(segment_line(segment, true)),
                _ => None,
            })
            .collect::<Vec<_>>();
        let interruptions = summary.evidence(Row::Interruptions).count();
        let suggestion = summary.suggestion();
        let active = summary_row(
            tokens,
            format!("前台活跃合计 · {}", summary_duration(summary.active_ms())),
        )
        .child(caption(tokens, "合计已记录的前台应用时段。"))
        .child(self.periods_button("summary-active", Row::Active, cx));
        let focus = summary_row(tokens, row_title(Row::Focus))
            .child(caption(
                tokens,
                "同一个应用连续在前台至少 25 分钟，按时长取最长的三段。",
            ))
            .children(
                focus
                    .is_empty()
                    .then(|| text(tokens.typography.body, "今天没有达到 25 分钟的连续时段。")),
            )
            .children(
                focus
                    .into_iter()
                    .map(|line| text(tokens.typography.body, line).whitespace_normal()),
            )
            .child(self.periods_button("summary-focus", Row::Focus, cx));
        let interruptions = summary_row(tokens, format!("被打断次数 · {interruptions} 次"))
            .child(caption(
                tokens,
                "一次前台活跃结束后，紧接着有不到 15 分钟的锁屏记录，再接上前台活跃，算一次。",
            ))
            .child(self.periods_button("summary-interruptions", Row::Interruptions, cx));
        let away = summary_row(
            tokens,
            format!("锁屏/离开合计 · {}", summary_duration(summary.away_ms())),
        )
        .child(caption(tokens, "合计已记录的锁屏时段。"))
        .child(self.periods_button("summary-away", Row::Away, cx));
        let advice = match suggestion {
            Some((sentence, row)) => summary_row(tokens, "一句建议")
                .child(text(tokens.typography.body, sentence).whitespace_normal())
                .child(self.periods_button("summary-suggestion", row, cx)),
            None => summary_row(tokens, "一句建议").child(text(
                tokens.typography.body,
                "今天没有足够的对比数据生成建议",
            )),
        };
        view.child(
            card_surface(tokens)
                .child(text(tokens.typography.body, "本日小结"))
                .child(caption(
                    tokens,
                    format!("生成于 {}（北京时间）。{COVERAGE}", summary.captured_time()),
                ))
                .children([active, focus, interruptions, away, advice]),
        )
    }

    pub(super) fn render_summary_details(
        &self,
        tokens: FluentTokens,
        cx: &mut Context<Self>,
    ) -> Div {
        let view = card_surface(tokens).child(
            Button::new("back-to-daily-summary")
                .label("返回本日小结")
                .on_click(cx.listener(|view, _, _, cx| {
                    view.summary.detail = None;
                    cx.notify();
                })),
        );
        let (Some(summary), Some(detail)) = (self.current_summary(), self.summary.detail) else {
            return view;
        };
        let mut evidence = summary
            .evidence(detail.row)
            .skip(detail.page * PAGE_SIZE)
            .peekable();
        let entries = evidence
            .by_ref()
            .take(PAGE_SIZE)
            .map(|item| match item {
                Evidence::Segment(segment) => div().child(
                    text(tokens.typography.body, segment_line(segment, true)).whitespace_normal(),
                ),
                Evidence::Interruption(segments) => {
                    summary_row(tokens, "一次打断").children(segments.iter().map(|segment| {
                        text(tokens.typography.body, segment_line(segment, true))
                            .whitespace_normal()
                    }))
                }
            })
            .collect::<Vec<_>>();
        view.child(text(tokens.typography.body, row_title(detail.row)))
            .child(text(
                tokens.typography.caption,
                "时段使用北京时间，来自生成小结时的同一份记录。",
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(f32::from(tokens.spacing_px[1])))
                    .children((detail.page > 0).then(|| {
                        self.detail_page_button("上一页", detail, detail.page.saturating_sub(1), cx)
                    }))
                    .children(
                        evidence.peek().is_some().then(|| {
                            self.detail_page_button("下一页", detail, detail.page + 1, cx)
                        }),
                    ),
            )
            .children(
                entries
                    .is_empty()
                    .then(|| text(tokens.typography.body, "没有符合条件的时段。")),
            )
            .children(entries)
    }

    fn detail_page_button(
        &self,
        label: &'static str,
        detail: Detail,
        page: usize,
        cx: &mut Context<Self>,
    ) -> Button {
        Button::new(label)
            .label(label)
            .on_click(cx.listener(move |view, _, _, cx| {
                view.summary.detail = Some(Detail { page, ..detail });
                cx.notify();
            }))
    }
}

fn summary_row(tokens: FluentTokens, label: impl Into<SharedString>) -> Div {
    let spacing = tokens.spacing_px.map(|value| px(f32::from(value)));
    div()
        .flex()
        .flex_col()
        .gap(spacing[1])
        .pt(spacing[2])
        .border_t_1()
        .border_color(color(tokens.colors.stroke))
        .child(text(tokens.typography.body, label).whitespace_normal())
}

fn caption(tokens: FluentTokens, label: impl Into<SharedString>) -> Div {
    text(tokens.typography.caption, label).whitespace_normal()
}
