use std::cell::Cell;
use std::future::poll_fn;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::task::{Poll, Waker};
use std::time::Instant;

mod daily_summary;
mod overview;
mod pages;
use daily_summary::SummaryPage;
use overview::{Astra, Detail, TITLE, change_details};
use pages::{LogPage, Page, SettingsPage};

use cyberspine_ui::confirmation::card::feed::{ReviewDismissal, ReviewFeedCard, ReviewItemId};
use cyberspine_ui::fluent_tokens::{FluentTheme, FluentTokens, Rgba, TypeStyle};
use cyberspine_ui::shell::DismissalStatus;
use cyberspine_ui::status_poller::StatusPoller;
use cyberspine_ui::status_window::{ReviewInteraction, StatusWindowSource};
use gpui_kit::component::{
    Disableable, Theme,
    button::{Button, ButtonVariants},
};
use gpui_kit::*;
use windows::UI::ViewManagement::UISettings;
use windows::Wdk::System::SystemServices::RtlGetVersion;
use windows::Win32::System::SystemInformation::OSVERSIONINFOW;

fn mica_supported() -> bool {
    let mut version = OSVERSIONINFOW {
        dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    // SAFETY: The initialized struct is writable and carries the required size.
    let status = unsafe { RtlGetVersion(&mut version) };
    // GPUI's DWM system backdrop requires Windows 11 build 22621 or newer.
    status.is_ok()
        && version.dwBuildNumber >= 22_621
        && UISettings::new()
            .and_then(|settings| settings.AdvancedEffectsEnabled())
            .unwrap_or(false)
}

fn color(token: Rgba) -> gpui_kit::Rgba {
    rgba(u32::from_be_bytes([
        token.red,
        token.green,
        token.blue,
        token.alpha,
    ]))
}

fn text(style: TypeStyle, value: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(f32::from(style.size_px)))
        .line_height(px(f32::from(style.line_height_px)))
        .font_weight(FontWeight(f32::from(style.weight)))
        .child(value.into())
}

fn card_surface(tokens: FluentTokens) -> Div {
    let spacing = tokens.spacing_px.map(|value| px(f32::from(value)));
    div()
        .flex()
        .flex_col()
        .bg(color(tokens.colors.card))
        .border_1()
        .border_color(color(tokens.colors.stroke))
        .rounded(px(f32::from(tokens.corners.overlay_px)))
        .p(spacing[4])
        .gap(spacing[2])
}

fn render_review(
    card: &ReviewFeedCard,
    tokens: FluentTokens,
    approve: Button,
    reject: Option<Button>,
    dismiss: Button,
    target: Option<&cyberspine_ui::overview::ReviewTarget>,
    disabled_reason: Option<&'static str>,
) -> Div {
    card_surface(tokens)
        .child(text(
            tokens.typography.body_strong,
            target.map_or_else(
                || card.description_zh_cn().to_owned(),
                |target| match target.trial_deadline {
                    Some(_) => "【试用】用资源管理器打开文件夹".to_owned(),
                    None => format!("用资源管理器打开「{}」", target.name),
                },
            ),
        ))
        .children(
            target
                .filter(|target| target.trial_deadline.is_some())
                .map(|target| text(tokens.typography.body, target.name.clone())),
        )
        .child(
            text(
                tokens.typography.caption,
                target
                    .and_then(|target| target.trial_deadline.as_ref())
                    .map_or_else(
                        || card.remaining().label_zh_cn().to_owned(),
                        |deadline| format!("{deadline}到期"),
                    ),
            )
            .text_color(color(tokens.colors.text_secondary)),
        )
        .children(target.map(|_| text(tokens.typography.body, "批准仅用于打开这一次。")))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(f32::from(tokens.spacing_px[2])))
                .child(approve)
                .children(reject)
                .child(dismiss),
        )
        .children(disabled_reason.map(|reason| text(tokens.typography.caption, reason)))
}

// Keep command results through any coalesced poll that replaces the snapshot.
#[derive(Default)]
struct StatusUpdates {
    latest: Option<StatusWindowSource>,
    dismissal: Option<DismissalStatus>,
    approval: Option<&'static str>,
    waker: Option<Waker>,
}

struct StatusPolling {
    // Drop the GPUI task before joining the worker during view teardown.
    _updates: Task<()>,
    poller: StatusPoller,
}

impl StatusPolling {
    fn start(cx: &mut Context<StatusWindow>) -> std::io::Result<Self> {
        let updates = Arc::new(Mutex::new(StatusUpdates::default()));
        let poller = StatusPoller::start(
            crate::resident::read_status,
            crate::resident::decline,
            crate::resident::approve,
            {
                let updates = Arc::clone(&updates);
                move |update| {
                    let waker = {
                        let mut updates = updates.lock().unwrap();
                        updates.latest = Some(update.source);
                        if let Some(dismissal) = update.dismissal {
                            updates.dismissal = Some(dismissal);
                        }
                        if let Some(approval) = update.approval {
                            updates.approval = Some(approval);
                        }
                        updates.waker.take()
                    };
                    if let Some(waker) = waker {
                        waker.wake();
                    }
                }
            },
        )?;
        let task = cx.spawn(async move |view, cx| {
            loop {
                let (source, dismissal, approval) = poll_fn(|cx| {
                    let mut updates = updates.lock().unwrap();
                    if let Some(source) = updates.latest.take() {
                        Poll::Ready((source, updates.dismissal.take(), updates.approval.take()))
                    } else {
                        updates.waker = Some(cx.waker().clone());
                        Poll::Pending
                    }
                })
                .await;
                let updated = view.update(cx, |view, cx| {
                    view.source = source;
                    view.review_interaction.refreshed(dismissal);
                    view.review_interaction.approval_refreshed(approval);
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            _updates: task,
            poller,
        })
    }
}

struct StatusWindow {
    opaque: bool,
    source: StatusWindowSource,
    review_interaction: ReviewInteraction,
    expiry: Option<(Instant, Task<()>)>,
    polling: Option<StatusPolling>,
    page: Page,
    summary: SummaryPage,
    detail: Option<Detail>,
    show_all_apps: bool,
    logs: LogPage,
    settings: SettingsPage,
    directory_notice: Option<&'static str>,
    trial_work: Option<Task<()>>,
    trial_notice: Option<&'static str>,
}

impl StatusWindow {
    fn review_target(
        &self,
        id: ReviewItemId,
        now: Instant,
    ) -> Option<&cyberspine_ui::overview::ReviewTarget> {
        let target = self.source.overview(now)?.review_target.as_ref()?;
        (target.id == id).then_some(target)
    }

    fn approval_focused(&self, window: &Window) -> bool {
        if !window.is_window_active() {
            return false;
        }
        self.page == Page::Pending
    }

    fn approve(&mut self, id: ReviewItemId, window: &Window, cx: &mut Context<Self>) {
        let now = Instant::now();
        if self.review_target(id, now).is_none()
            || !self.review_interaction.can_approve(
                id,
                &self.source,
                self.approval_focused(window),
                now,
            )
        {
            return;
        }
        let queued = self
            .polling
            .as_ref()
            .is_some_and(|polling| polling.poller.approve(id));
        self.review_interaction.approval_submitted(queued);
        cx.notify();
    }

    fn decline(&mut self, item: ReviewDismissal, rejection: bool, cx: &mut Context<Self>) {
        if !self
            .review_interaction
            .can_submit(item, &self.source, Instant::now())
        {
            return;
        }
        let queued = self
            .polling
            .as_ref()
            .is_some_and(|polling| polling.poller.decline(item, rejection));
        self.review_interaction
            .decline_submitted(item, queued, rejection);
        cx.notify();
    }
}

impl Render for StatusWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let focused = self.approval_focused(window);
        let focus_ready = self
            .review_interaction
            .track_approval_focus(&self.source, focused, now);
        let expires_at = self
            .source
            .fresh_until(now)
            .into_iter()
            .chain(focus_ready)
            .min();
        if self.expiry.as_ref().map(|(deadline, _)| *deadline) != expires_at {
            // Keep one redraw scheduled for the current deadline. Replacing the
            // task cancels the previous redraw when the source changes.
            self.expiry = expires_at.map(|deadline| {
                let timer = cx.background_executor().timer(deadline.duration_since(now));
                let task = cx.spawn(async move |view, cx| {
                    timer.await;
                    let _ = view.update(cx, |_, cx| cx.notify());
                });
                (deadline, task)
            });
        }

        let theme = match window.appearance() {
            WindowAppearance::Light | WindowAppearance::VibrantLight => FluentTheme::Light,
            WindowAppearance::Dark | WindowAppearance::VibrantDark => FluentTheme::Dark,
        };
        let tokens = FluentTokens::for_theme(theme);
        let spacing = tokens.spacing_px.map(|value| px(f32::from(value)));
        let colors = Astra::for_theme(theme);
        let compact = window.viewport_size().width < px(750.);
        let nav = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w(px(if compact { 136. } else { 192. }))
            .gap_2()
            .px(px(10.))
            .py(px(16.))
            .bg(rgb(colors.nav))
            .border_r_1()
            .border_color(rgb(colors.line))
            .child(
                text(tokens.typography.subtitle, "CyberSpine")
                    .text_size(px(if compact { 16. } else { 20. }))
                    .mb_3()
                    .text_color(rgb(colors.ink)),
            )
            .children(Page::GROUPS.into_iter().map(|(group, pages)| {
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        text(tokens.typography.caption, group)
                            .px_2()
                            .text_color(rgb(colors.sub)),
                    )
                    .children(pages.iter().copied().map(|page| {
                        let current = page == self.page;
                        Button::new(page.label())
                            .ghost()
                            .toggled(current)
                            .accessibility_label(page.label())
                            .w_full()
                            .h(px(34.))
                            .justify_start()
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .rounded(px(7.))
                                    .border_l_2()
                                    .border_color(if current {
                                        rgb(colors.green).into()
                                    } else {
                                        transparent_black()
                                    })
                                    .px_2()
                                    .py_1()
                                    .bg(if current {
                                        rgb(colors.paper).into()
                                    } else {
                                        transparent_black()
                                    })
                                    .child(
                                        text(tokens.typography.body_strong, page.label())
                                            .text_color(rgb(if current {
                                                colors.green
                                            } else {
                                                colors.sub
                                            })),
                                    ),
                            )
                            .on_click(cx.listener(move |view, _, _, cx| view.select_page(page, cx)))
                    }))
            }));
        let details = self.page == Page::Today && self.show_summary_details();
        let content = match self.page {
            Page::Today if details => self.render_summary_details(tokens, cx),
            Page::Overview => self.render_overview(now, colors, tokens, window, cx),
            Page::Today => self.render_today(now, colors, tokens, cx),
            Page::Judgement => self.render_judgement(now, colors, tokens),
            Page::Pending => self.render_pending(now, focused, colors, tokens, cx),
            Page::Log => self.render_logs(tokens, cx),
            Page::Settings => self.render_settings(tokens, cx),
            Page::About => self.render_about(tokens, cx),
        };
        let content = if self.page == Page::Overview {
            content
        } else {
            div()
                .size_full()
                .flex()
                .flex_col()
                .gap_4()
                .child(text(TITLE, self.page.label()).flex_shrink_0())
                .child(if self.page == Page::Log {
                    content.flex_1().min_h_0().h_auto()
                } else {
                    content
                })
        };
        let content_area = div()
            .id(if details {
                "today-summary-periods"
            } else {
                self.page.label()
            })
            .flex_1()
            .min_w_0()
            .p(spacing[4]);
        let content_area = if self.page == Page::Log {
            content_area.overflow_hidden()
        } else {
            content_area.overflow_y_scroll()
        };
        let mut root = div()
            .id("status-window")
            .flex()
            .size_full()
            .font_family(tokens.typography.font_family)
            .text_color(rgb(colors.ink))
            .text_size(px(14.))
            .child(nav)
            .child(content_area.child(content));
        if self.opaque {
            root = root.bg(rgb(colors.bg));
        }
        root
    }
}

impl StatusWindow {
    fn review_card(
        &self,
        card: &ReviewFeedCard,
        now: Instant,
        focused: bool,
        tokens: FluentTokens,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut disabled_reason =
            self.review_interaction
                .card_disabled_reason(card, &self.source, now);
        let id = card.id();
        let target = self.review_target(id, now);
        let button =
            Button::new(SharedString::from(format!("approve-review-{}", id.0))).label("批准打开");
        let approve = if target.is_some()
            && self
                .review_interaction
                .can_approve(id, &self.source, focused, now)
        {
            button.on_click(cx.listener(move |view, _, window, cx| view.approve(id, window, cx)))
        } else {
            button.disabled(true)
        };
        let decline_button = |label, action, rejection| {
            let button =
                Button::new(SharedString::from(format!("{action}-review-{}", id.0))).label(label);
            match (disabled_reason, card.dismissal()) {
                (None, Some(item)) => button
                    .on_click(cx.listener(move |view, _, _, cx| view.decline(item, rejection, cx))),
                _ => button.disabled(true),
            }
        };
        let reject = target
            .is_none_or(|target| target.trial_deadline.is_none())
            .then(|| decline_button("拒绝", "reject", true));
        let dismiss = decline_button("忽略", "dismiss", false);
        if target.is_none() && disabled_reason.is_none() {
            disabled_reason = Some("暂时读不到工作区名称，无法批准。");
        }
        if target.is_some_and(|target| target.trial_deadline.is_some()) && !card.approve_enabled() {
            disabled_reason = Some("文件夹已变化或不可用，不能批准。");
        }
        render_review(
            card,
            tokens,
            approve,
            reject,
            dismiss,
            target,
            disabled_reason,
        )
    }

    fn render_pending(
        &self,
        now: Instant,
        focused: bool,
        colors: Astra,
        tokens: FluentTokens,
        cx: &mut Context<Self>,
    ) -> Div {
        let spacing = tokens.spacing_px.map(|value| px(f32::from(value)));
        let reviews = self.review_interaction.feed(&self.source, now);
        let cards = reviews
            .cards()
            .iter()
            .map(|card| self.review_card(card, now, focused, tokens, cx));
        let confirmation = div()
            .flex()
            .flex_col()
            .gap(spacing[2])
            .children(self.review_interaction.feedback().map(|line| {
                text(tokens.typography.body, line)
                    .id("review-status")
                    .role(Role::Status)
            }))
            .children(reviews.cards().is_empty().then(|| {
                let reason =
                    self.review_interaction
                        .empty_feed_reason(reviews.status(), &self.source, now);
                card_surface(tokens)
                    .id("pending-confirmation")
                    .role(Role::Status)
                    .child(text(tokens.typography.body, reason))
            }))
            .children(cards);
        let receipts = match self.source.action_receipts(now) {
            Some([]) => vec![text(tokens.typography.body, "暂无操作结果。")],
            Some(receipts) => receipts
                .iter()
                .map(|receipt| {
                    text(
                        tokens.typography.body,
                        format!(
                            "{} · {} · {}",
                            receipt.time,
                            receipt.action.description_zh_cn(),
                            receipt.outcome,
                        ),
                    )
                    .text_color(rgb(if receipt.succeeded {
                        colors.green
                    } else {
                        colors.red
                    }))
                })
                .collect(),
            None => vec![text(tokens.typography.body, "暂时无法读取操作结果。")],
        };
        div()
            .flex()
            .flex_col()
            .gap(spacing[3])
            .child(confirmation)
            .child(text(tokens.typography.subtitle, "最近操作结果"))
            .child(card_surface(tokens).children(receipts))
    }

    fn render_judgement(&self, now: Instant, colors: Astra, tokens: FluentTokens) -> Div {
        let overview = self.source.overview(now);
        let mut judgements: Vec<_> = overview
            .map_or_else(Vec::new, |overview| overview.recent_changes())
            .into_iter()
            .filter(|entry| entry.assessment.is_some())
            .map(|entry| change_details(entry, colors, tokens))
            .collect();
        if judgements.is_empty() {
            let message = if overview
                .is_some_and(|data| data.activity.is_some() || data.judgements.is_some())
            {
                "暂无判断记录。"
            } else {
                "暂时无法读取判断记录。"
            };
            judgements.push(text(tokens.typography.body, message));
        }
        div().flex().flex_col().gap_2().children(judgements)
    }
}

pub fn run() -> ExitCode {
    let force_opaque = std::env::args_os().any(|arg| arg == "--opaque");
    let result = Rc::new(Cell::new(ExitCode::SUCCESS));
    let window_result = Rc::clone(&result);
    gpui_kit::application().run(move |cx| {
        gpui_kit::init(cx);
        let opaque = force_opaque || !mica_supported();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(1120.), px(760.)),
                cx,
            ))),
            window_min_size: Some(size(px(560.), px(400.))),
            window_background: if opaque {
                WindowBackgroundAppearance::Opaque
            } else {
                WindowBackgroundAppearance::MicaBackdrop
            },
            ..Default::default()
        };
        let polling_result = Rc::clone(&window_result);
        let window = cx.open_window(options, move |window, cx| {
            window.set_window_title("CyberSpine");
            cx.new(|cx| {
                Theme::sync_system_appearance(Some(window), cx);
                cx.observe_window_appearance(window, |_, window, cx| {
                    Theme::sync_system_appearance(Some(window), cx);
                    cx.notify();
                })
                .detach();
                cx.observe_window_activation(window, |view: &mut StatusWindow, window, cx| {
                    let now = Instant::now();
                    view.review_interaction.track_approval_focus(
                        &view.source,
                        view.approval_focused(window),
                        now,
                    );
                    cx.notify();
                })
                .detach();
                let polling = match StatusPolling::start(cx) {
                    Ok(polling) => Some(polling),
                    Err(_) => {
                        polling_result.set(ExitCode::from(21));
                        cx.quit();
                        None
                    }
                };
                StatusWindow {
                    opaque,
                    source: StatusWindowSource::default(),
                    review_interaction: ReviewInteraction::default(),
                    expiry: None,
                    polling,
                    page: Page::Overview,
                    detail: None,
                    show_all_apps: false,
                    summary: SummaryPage::default(),
                    logs: LogPage::default(),
                    settings: SettingsPage::default(),
                    directory_notice: None,
                    trial_work: None,
                    trial_notice: None,
                }
            })
        });
        cx.spawn(async move |cx| {
            if window.await.is_err() {
                window_result.set(ExitCode::from(20));
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
    });
    result.get()
}
