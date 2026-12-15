use std::cell::Cell;
use std::future::poll_fn;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::task::{Poll, Waker};
use std::time::Instant;

use cyberspine_ui::confirmation::card::feed::{ReviewDismissal, ReviewFeedCard, ReviewItemId};
use cyberspine_ui::fluent_tokens::{FluentTheme, FluentTokens, Rgba, TypeStyle};
use cyberspine_ui::resident_status::ResidentStatusCard;
use cyberspine_ui::shell::DismissalStatus;
use cyberspine_ui::status_poller::StatusPoller;
use cyberspine_ui::status_window::{ReviewInteraction, StatusWindowSource};
use gpui_kit::component::{Disableable, button::Button};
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

fn render_resident(
    card: ResidentStatusCard,
    situation: &'static str,
    draft_summary: Option<&'static str>,
    tokens: FluentTokens,
) -> Div {
    let spacing = tokens.spacing_px.map(|value| px(f32::from(value)));
    let typography = tokens.typography;
    let [status, pending, latest, perception, draft] = card.lines;
    div()
        .flex()
        .flex_col()
        .gap(spacing[2])
        .child(text(typography.title, card.title))
        .child(
            card_surface(tokens)
                .id("resident-status")
                .role(Role::Status)
                .aria_label(card.title)
                .child(text(typography.body_strong, status))
                .child(text(typography.caption, pending).text_color(color(card.colors.muted)))
                .child(text(typography.caption, latest).text_color(color(card.colors.muted)))
                .child(text(typography.body, perception))
                .child(text(typography.body, format!("情况判断 · {situation}")))
                .child(text(typography.body, draft))
                .children(draft_summary.map(|line| text(typography.caption, line)))
                .child(text(typography.body, card.daily_counts_line.text))
                .child(text(typography.body, card.weekly_counts_line.text)),
        )
}

fn render_review(
    card: &ReviewFeedCard,
    tokens: FluentTokens,
    approve: Button,
    reject: Button,
    dismiss: Button,
    disabled_reason: Option<&'static str>,
) -> Div {
    card_surface(tokens)
        .child(text(
            tokens.typography.body_strong,
            card.description_zh_cn(),
        ))
        .child(
            text(
                tokens.typography.caption,
                format!(
                    "{} · 编号 {}",
                    card.remaining().label_zh_cn(),
                    crate::resident::reference(card.id().0)
                ),
            )
            .text_color(color(tokens.colors.text_secondary)),
        )
        .child(
            div()
                .flex()
                .gap(px(f32::from(tokens.spacing_px[2])))
                .child(approve)
                .child(reject)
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
}

impl StatusWindow {
    fn approve(&mut self, id: ReviewItemId, window: &Window, cx: &mut Context<Self>) {
        if !self.review_interaction.can_approve(
            id,
            &self.source,
            window.is_window_active(),
            Instant::now(),
        ) {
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
        let focused = window.is_window_active();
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
        let resident = self.source.resident(now, theme);
        let reviews = self.review_interaction.feed(&self.source, now);
        let cards = reviews.cards().iter().map(|card| {
            let disabled_reason =
                self.review_interaction
                    .card_disabled_reason(card, &self.source, now);
            let id = card.id();
            let button =
                Button::new(SharedString::from(format!("approve-review-{}", id.0))).label("批准");
            let approve = if self
                .review_interaction
                .can_approve(id, &self.source, focused, now)
            {
                button
                    .on_click(cx.listener(move |view, _, window, cx| view.approve(id, window, cx)))
            } else {
                button.disabled(true)
            };
            let decline_button = |label, action, rejection| {
                let button = Button::new(SharedString::from(format!("{action}-review-{}", id.0)))
                    .label(label);
                match (disabled_reason, card.dismissal()) {
                    (None, Some(item)) => button.on_click(
                        cx.listener(move |view, _, _, cx| view.decline(item, rejection, cx)),
                    ),
                    _ => button.disabled(true),
                }
            };
            render_review(
                card,
                tokens,
                approve,
                decline_button("拒绝", "reject", true),
                decline_button("忽略", "dismiss", false),
                disabled_reason,
            )
        });
        let confirmation = div()
            .flex()
            .flex_col()
            .gap(spacing[2])
            .child(text(tokens.typography.subtitle, "待确认动作"))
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
                            "{} · {} · {} · 编号 {}",
                            receipt.time,
                            receipt.action.description_zh_cn(),
                            receipt.outcome,
                            crate::resident::reference(receipt.proposal_id),
                        ),
                    )
                })
                .collect(),
            None => vec![text(tokens.typography.body, "暂时无法读取操作结果。")],
        };
        let judgements = match self.source.judgements(now) {
            Some([]) => vec![text(tokens.typography.body, "暂无判断记录。")],
            Some(rounds) => rounds
                .iter()
                .map(|line| text(tokens.typography.body, line.clone()))
                .collect(),
            None => vec![text(tokens.typography.body, "暂时无法读取判断记录。")],
        };
        let today = self.source.today_lines(now);
        let mut root = div()
            .id("status-window")
            .flex()
            .flex_col()
            .size_full()
            .overflow_y_scroll()
            .p(spacing[6])
            .gap(spacing[4])
            .font_family(tokens.typography.font_family)
            .text_color(color(tokens.colors.text_primary))
            .child(
                card_surface(tokens)
                    .id("today")
                    .child(text(tokens.typography.subtitle, "今天"))
                    .children(
                        today
                            .iter()
                            .map(|line| text(tokens.typography.body, line.clone())),
                    )
                    .children(
                        today
                            .is_empty()
                            .then(|| text(tokens.typography.body, "暂时无法读取今天的记录。")),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(spacing[2])
                    .child(text(tokens.typography.subtitle, "最近判断"))
                    .children(
                        self.source
                            .judgements(now)
                            .is_some_and(|rounds| !rounds.is_empty())
                            .then(|| {
                                text(
                                    tokens.typography.body,
                                    "当前的本地判断由 DeepSeek 提供首轮结果。",
                                )
                            }),
                    )
                    .children(
                        judgements
                            .into_iter()
                            .map(|entry| card_surface(tokens).child(entry)),
                    ),
            )
            .child(render_resident(
                resident,
                self.source.situation(now).sentence(),
                self.source.escalation_draft_line(now),
                tokens,
            ))
            .children(today.is_empty().then(|| {
                card_surface(tokens)
                    .id("daily-focus")
                    .role(Role::Status)
                    .child(text(
                        tokens.typography.body,
                        self.source.daily_focus(now).sentence(),
                    ))
            }))
            .child(
                card_surface(tokens)
                    .id("screen-summary")
                    .child(text(tokens.typography.subtitle, "屏幕摘要"))
                    .children(
                        self.source
                            .screen_lines(now)
                            .into_iter()
                            .map(|line| text(tokens.typography.body, line)),
                    ),
            )
            .child(confirmation)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(spacing[2])
                    .child(text(tokens.typography.subtitle, "最近操作结果"))
                    .child(card_surface(tokens).children(receipts)),
            );
        if self.opaque {
            root = root.bg(color(tokens.mica_solid_fallback()));
        }
        root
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
                size(px(520.), px(360.)),
                cx,
            ))),
            window_min_size: Some(size(px(360.), px(340.))),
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
                cx.observe_window_appearance(window, |_, _, cx| cx.notify())
                    .detach();
                cx.observe_window_activation(window, |view: &mut StatusWindow, window, cx| {
                    view.review_interaction.track_approval_focus(
                        &view.source,
                        window.is_window_active(),
                        Instant::now(),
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
