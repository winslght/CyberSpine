use std::cell::Cell;
use std::future::poll_fn;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::task::{Poll, Waker};
use std::time::Instant;

use cyberspine_ui::confirmation::card::feed::{ReviewDismissal, ReviewFeedCard};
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

fn review_buttons(dismiss: Button, deny_id: impl Into<ElementId>, tokens: FluentTokens) -> Div {
    div()
        .flex()
        .gap(px(f32::from(tokens.spacing_px[2])))
        .child(dismiss)
        .child(Button::new(deny_id).label("拒绝").disabled(true))
}

fn render_review(
    card: &ReviewFeedCard,
    tokens: FluentTokens,
    dismiss: Button,
    disabled_reason: Option<&'static str>,
) -> Div {
    let deny_id = SharedString::from(format!("deny-review-{}", card.id().0));
    card_surface(tokens)
        .child(text(
            tokens.typography.body_strong,
            card.description_zh_cn(),
        ))
        .child(
            text(tokens.typography.caption, card.remaining().label_zh_cn())
                .text_color(color(tokens.colors.text_secondary)),
        )
        .child(review_buttons(dismiss, deny_id, tokens))
        .children(disabled_reason.map(|reason| text(tokens.typography.caption, reason)))
        .child(text(tokens.typography.caption, "此处无法提交拒绝。"))
}

// Keep the newest snapshot and carry a dismissal result through any coalesced poll.
#[derive(Default)]
struct StatusUpdates {
    latest: Option<StatusWindowSource>,
    dismissal: Option<DismissalStatus>,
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
        let poller =
            StatusPoller::start(crate::resident::read_status, crate::resident::dismiss, {
                let updates = Arc::clone(&updates);
                move |update| {
                    let waker = {
                        let mut updates = updates.lock().unwrap();
                        updates.latest = Some(update.source);
                        if let Some(dismissal) = update.dismissal {
                            updates.dismissal = Some(dismissal);
                        }
                        updates.waker.take()
                    };
                    if let Some(waker) = waker {
                        waker.wake();
                    }
                }
            })?;
        let task = cx.spawn(async move |view, cx| {
            loop {
                let (source, dismissal) = poll_fn(|cx| {
                    let mut updates = updates.lock().unwrap();
                    if let Some(source) = updates.latest.take() {
                        Poll::Ready((source, updates.dismissal.take()))
                    } else {
                        updates.waker = Some(cx.waker().clone());
                        Poll::Pending
                    }
                })
                .await;
                let updated = view.update(cx, |view, cx| {
                    view.source = source;
                    view.review_interaction.refreshed(dismissal);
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
    fn dismiss(&mut self, item: ReviewDismissal, cx: &mut Context<Self>) {
        if !self
            .review_interaction
            .can_submit(item, &self.source, Instant::now())
        {
            return;
        }
        let queued = self
            .polling
            .as_ref()
            .is_some_and(|polling| polling.poller.dismiss(item));
        self.review_interaction.submitted(item, queued);
        cx.notify();
    }
}

impl Render for StatusWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let expires_at = self.source.fresh_until(now);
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
            let button_id = SharedString::from(format!("dismiss-review-{}", card.id().0));
            let button = Button::new(button_id).label("忽略");
            let dismiss = match (disabled_reason, card.dismissal()) {
                (None, Some(item)) => {
                    button.on_click(cx.listener(move |view, _, _, cx| view.dismiss(item, cx)))
                }
                _ => button.disabled(true),
            };
            render_review(card, tokens, dismiss, disabled_reason)
        });
        let confirmation = div()
            .flex()
            .flex_col()
            .gap(spacing[2])
            .child(text(tokens.typography.subtitle, "待确认动作"))
            .children(self.review_interaction.feedback().map(|line| {
                text(tokens.typography.body, line)
                    .id("dismissal-status")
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
                    .child(review_buttons(
                        Button::new("dismiss-review-disabled")
                            .label("忽略")
                            .disabled(true),
                        "deny-review-disabled",
                        tokens,
                    ))
            }))
            .children(cards);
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
            .child(render_resident(
                resident,
                self.source.situation(now).sentence(),
                self.source.escalation_draft_line(now),
                tokens,
            ))
            .child(
                card_surface(tokens)
                    .id("daily-focus")
                    .role(Role::Status)
                    .child(text(
                        tokens.typography.body,
                        self.source.daily_focus(now).sentence(),
                    )),
            )
            .child(
                card_surface(tokens)
                    .id("screen-summary")
                    .child(text(tokens.typography.subtitle, "屏幕感知"))
                    .children(
                        self.source
                            .screen_lines(now)
                            .into_iter()
                            .map(|line| text(tokens.typography.body, line)),
                    ),
            )
            .child(confirmation);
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
