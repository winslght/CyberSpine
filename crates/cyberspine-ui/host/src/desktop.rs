use std::future::poll_fn;
use std::sync::{Arc, Mutex};
use std::task::{Poll, Waker};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use cyberspine_ui::confirmation::ActionKind;
use cyberspine_ui::confirmation::card::{CardInput, ConfirmationCard};
use cyberspine_ui::confirmation::review::ReviewState;
use cyberspine_ui::fluent_tokens::{FluentTheme, FluentTokens, Rgba, TypeStyle};
use cyberspine_ui::resident_status::ResidentState;
use cyberspine_ui::shell::{Decision, DecisionIntent, Health, Resident, Shell, Snapshot};
use cyberspine_ui::status_poller::StatusPoller;
use cyberspine_ui::status_window::{StatusWindowCard, StatusWindowInput, StatusWindowSource};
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

fn text(style: TypeStyle, value: &'static str) -> Div {
    div()
        .text_size(px(f32::from(style.size_px)))
        .line_height(px(f32::from(style.line_height_px)))
        .font_weight(FontWeight(f32::from(style.weight)))
        .child(value)
}

fn render_card(card: StatusWindowCard, tokens: FluentTokens, dismiss: Option<Button>) -> Div {
    let spacing = tokens.spacing_px.map(|value| px(f32::from(value)));
    let typography = tokens.typography;
    let title = card.title();
    let surface = div()
        .flex()
        .flex_col()
        .bg(color(tokens.colors.card))
        .border_1()
        .border_color(color(tokens.colors.stroke))
        .rounded(px(f32::from(tokens.corners.overlay_px)))
        .p(spacing[4])
        .gap(spacing[2]);

    let (heading, surface) = match card {
        StatusWindowCard::Resident(card) => {
            let [status, pending, latest] = card.lines;
            (
                typography.title,
                surface
                    .id("resident-status")
                    .role(Role::Status)
                    .aria_label(title)
                    .child(text(typography.body_strong, status))
                    .child(text(typography.caption, pending).text_color(color(card.colors.muted)))
                    .child(text(typography.caption, latest).text_color(color(card.colors.muted))),
            )
        }
        StatusWindowCard::Confirmation(card) => (
            typography.subtitle,
            surface
                .id("pending-confirmation")
                .role(Role::Status)
                .aria_label(title)
                .children(card.kind.map(|kind| {
                    text(
                        typography.body_strong,
                        match kind {
                            ActionKind::OpenWorkspace => "打开已登记的工作区",
                        },
                    )
                }))
                .child(
                    text(typography.body, card.status.label_zh_cn())
                        .text_color(color(tokens.colors.text_secondary)),
                ),
        ),
    };

    div()
        .flex()
        .flex_col()
        .gap(spacing[2])
        .child(text(heading, title))
        .child(surface)
        .children(dismiss)
}

type StatusReader = Box<dyn FnMut() -> Option<StatusWindowInput> + Send>;

// Keep only the newest completion if the UI has yet to process a redraw.
#[derive(Default)]
struct StatusUpdates {
    latest: Option<StatusWindowSource>,
    waker: Option<Waker>,
}

struct StatusPolling {
    // Drop the GPUI task before joining the worker during view teardown.
    _updates: Task<()>,
    _poller: StatusPoller,
}

impl StatusPolling {
    fn start(read: StatusReader, cx: &mut Context<StatusWindow>) -> std::io::Result<Self> {
        let updates = Arc::new(Mutex::new(StatusUpdates::default()));
        let poller = StatusPoller::start(read, {
            let updates = Arc::clone(&updates);
            move |source| {
                let waker = {
                    let mut updates = updates.lock().unwrap();
                    updates.latest = Some(source);
                    updates.waker.take()
                };
                if let Some(waker) = waker {
                    waker.wake();
                }
            }
        })?;
        let task = cx.spawn(async move |view, cx| {
            loop {
                let source = poll_fn(|cx| {
                    let mut updates = updates.lock().unwrap();
                    if let Some(source) = updates.latest.take() {
                        Poll::Ready(source)
                    } else {
                        updates.waker = Some(cx.waker().clone());
                        Poll::Pending
                    }
                })
                .await;
                let updated = view.update(cx, |view, cx| {
                    if view.source != source {
                        view.apply_status(source);
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            _updates: task,
            _poller: poller,
        })
    }
}

struct StatusWindow {
    opaque: bool,
    source: StatusWindowSource,
    shell: Shell,
    sequence: u64,
    expiry: Option<(Instant, Task<()>)>,
    _polling: Option<StatusPolling>,
}

impl StatusWindow {
    fn apply_status(&mut self, source: StatusWindowSource) {
        self.source = source;
        let StatusWindowSource::Snapshot { input, received_at } = source else {
            self.shell.clear_reviews();
            return;
        };
        let resident = match input.status.state {
            ResidentState::Running => Resident::Running,
            ResidentState::Paused => Resident::Paused,
        };
        self.sequence += 1;
        self.shell.apply(
            Snapshot {
                sequence: self.sequence,
                resident,
                health: Health::UNKNOWN,
                reviews: input.review.as_slice(),
                audit: &[],
                reduced_motion: false,
            },
            received_at,
        );
    }

    fn dismiss(&mut self, intent: DecisionIntent, cx: &mut Context<Self>) {
        let now = Instant::now();
        if self.source.fresh_until(now).is_none() {
            return;
        }
        let timestamp_ms = match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(elapsed) => elapsed.as_millis() as i64,
            Err(before_epoch) => -(before_epoch.duration().as_millis() as i64),
        };
        let Some(submission) = self.shell.begin_dismissal(intent, timestamp_ms, now) else {
            return;
        };
        let call = cx
            .background_executor()
            .spawn(async move { submission.send(crate::resident::dismiss) });
        cx.spawn(async move |view, cx| {
            let completion = call.await;
            let _ = view.update(cx, |view, cx| {
                view.shell.finish_dismissal(completion);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for StatusWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let mut expires_at = self.source.fresh_until(now);
        let view = self.shell.view(now);
        let review = view.as_ref().and_then(|view| {
            expires_at?;
            view.cards.first()
        });
        if let Some(review) = review
            && let ReviewState::Pending(pending) = &review.state
            && let Some(deadline) = now.checked_add(pending.remaining)
        {
            expires_at = expires_at.map(|expiry| expiry.min(deadline));
        }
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
        let [resident, mut confirmation] = StatusWindowCard::project(self.source, now, theme);
        let dismiss_in_flight = view.as_ref().is_some_and(|view| view.dismissal_in_flight);
        let dismiss = review.and_then(|review| {
            let card = ConfirmationCard::project(CardInput::Review {
                review,
                workspace_display_name: None,
            });
            let identity = review.identity;
            confirmation = StatusWindowCard::Confirmation(card);
            (card.affordances.dismiss_enabled && !dismiss_in_flight).then(|| {
                Button::new("dismiss-review")
                    .label("忽略")
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.dismiss(
                            DecisionIntent {
                                identity,
                                decision: Decision::Dismiss,
                            },
                            cx,
                        );
                    }))
            })
        });
        let dismissal_line = if dismiss_in_flight {
            Some("正在提交忽略请求")
        } else {
            view.and_then(|view| view.dismissal_status)
                .map(|status| status.label_zh_cn())
        };

        let mut root = div()
            .flex()
            .flex_col()
            .size_full()
            .p(spacing[6])
            .gap(spacing[4])
            .font_family(tokens.typography.font_family)
            .text_color(color(tokens.colors.text_primary))
            .child(render_card(resident, tokens, None))
            .child(render_card(confirmation, tokens, dismiss))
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

pub fn run(read_status: Option<StatusReader>) {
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
                let polling = read_status.and_then(|read| match StatusPolling::start(read, cx) {
                    Ok(polling) => Some(polling),
                    Err(error) => {
                        eprintln!("Could not start resident status worker: {error}");
                        None
                    }
                });
                StatusWindow {
                    opaque,
                    source: StatusWindowSource::default(),
                    shell: Shell::default(),
                    sequence: 0,
                    expiry: None,
                    _polling: polling,
                }
            })
        })
        .detach_and_log_err(cx);
    });
}
