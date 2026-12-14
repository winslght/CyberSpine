use std::future::poll_fn;
use std::sync::{Arc, Mutex};
use std::task::{Poll, Waker};
use std::time::Instant;

use cyberspine_ui::confirmation::card::feed::{ReviewDismissal, ReviewFeedCard};
use cyberspine_ui::fluent_tokens::{FluentTheme, FluentTokens, Rgba, TypeStyle};
use cyberspine_ui::resident_status::ResidentStatusCard;
use cyberspine_ui::shell::DismissalStatus;
use cyberspine_ui::status_poller::StatusPoller;
use cyberspine_ui::status_window::StatusWindowSource;
use gpui_kit::component::button::Button;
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

fn render_resident(card: ResidentStatusCard, situation: &'static str, tokens: FluentTokens) -> Div {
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
                .child(text(typography.body, situation))
                .child(text(typography.body, draft))
                .child(text(typography.body, card.daily_counts_line.text))
                .child(text(typography.body, card.weekly_counts_line.text)),
        )
}

fn render_review(card: &ReviewFeedCard, tokens: FluentTokens, dismiss: Option<Button>) -> Div {
    card_surface(tokens)
        .child(text(
            tokens.typography.body_strong,
            card.description_zh_cn(),
        ))
        .child(
            text(tokens.typography.caption, card.remaining().label_zh_cn())
                .text_color(color(tokens.colors.text_secondary)),
        )
        .children(dismiss)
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
                    if let Some(dismissal) = dismissal {
                        view.dismissal_in_flight = false;
                        view.dismissal_status = Some(dismissal);
                    }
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
    dismissal_in_flight: bool,
    dismissal_status: Option<DismissalStatus>,
    expiry: Option<(Instant, Task<()>)>,
    polling: Option<StatusPolling>,
}

impl StatusWindow {
    fn dismiss(&mut self, item: ReviewDismissal, cx: &mut Context<Self>) {
        if self.dismissal_in_flight || !self.source.can_dismiss(item, Instant::now()) {
            return;
        }
        self.dismissal_in_flight = self
            .polling
            .as_ref()
            .is_some_and(|polling| polling.poller.dismiss(item));
        self.dismissal_status = if self.dismissal_in_flight {
            None
        } else {
            Some(DismissalStatus::NotDelivered)
        };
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
        let reviews = self.source.reviews(now);
        let cards = reviews.cards().iter().map(|card| {
            let dismiss = card
                .dismissal()
                .filter(|_| !self.dismissal_in_flight)
                .map(|item| {
                    Button::new(SharedString::from(format!("dismiss-review-{}", item.id.0)))
                        .label("忽略")
                        .on_click(cx.listener(move |view, _, _, cx| view.dismiss(item, cx)))
                });
            render_review(card, tokens, dismiss)
        });
        let confirmation = div()
            .flex()
            .flex_col()
            .gap(spacing[2])
            .child(text(tokens.typography.subtitle, "待确认动作"))
            .children(reviews.cards().is_empty().then(|| {
                card_surface(tokens)
                    .id("pending-confirmation")
                    .role(Role::Status)
                    .child(text(tokens.typography.body, reviews.status().label_zh_cn()))
            }))
            .children(cards);
        let dismissal_line = if self.dismissal_in_flight {
            Some("正在提交忽略请求")
        } else {
            self.dismissal_status.map(DismissalStatus::label_zh_cn)
        };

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
            .child(confirmation)
            .children(dismissal_line.map(|line| {
                text(tokens.typography.body, line)
                    .id("dismissal-status")
                    .role(Role::Status)
            }));
        if self.opaque {
            root = root.bg(color(tokens.mica_solid_fallback()));
        }
        root
    }
}

pub fn run() {
    let force_opaque = std::env::args_os().any(|arg| arg == "--opaque");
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
        cx.open_window(options, move |window, cx| {
            window.set_window_title("CyberSpine");
            cx.new(|cx| {
                cx.observe_window_appearance(window, |_, _, cx| cx.notify())
                    .detach();
                let polling = match StatusPolling::start(cx) {
                    Ok(polling) => Some(polling),
                    Err(error) => {
                        eprintln!("Could not start resident status worker: {error}");
                        None
                    }
                };
                StatusWindow {
                    opaque,
                    source: StatusWindowSource::default(),
                    dismissal_in_flight: false,
                    dismissal_status: None,
                    expiry: None,
                    polling,
                }
            })
        })
        .detach_and_log_err(cx);
    });
}
