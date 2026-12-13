use std::future::poll_fn;
use std::sync::{Arc, Mutex};
use std::task::{Poll, Waker};
use std::time::Instant;

use cyberspine_ui::fluent_tokens::{FluentTheme, FluentTokens, Rgba, TypeStyle};
use cyberspine_ui::resident_status::ResidentStatusInput;
use cyberspine_ui::status_poller::StatusPoller;
use cyberspine_ui::status_window::{StatusWindowCard, StatusWindowSource};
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

fn render_card(card: StatusWindowCard, tokens: FluentTokens) -> Div {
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
}

type StatusReader = Box<dyn FnMut() -> Option<ResidentStatusInput> + Send>;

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
                        view.source = source;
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
    expiry: Option<(Instant, Task<()>)>,
    _polling: Option<StatusPolling>,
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

        let mut root = div()
            .flex()
            .flex_col()
            .size_full()
            .p(spacing[6])
            .gap(spacing[4])
            .font_family(tokens.typography.font_family)
            .text_color(color(tokens.colors.text_primary))
            .children(
                StatusWindowCard::project(self.source, now, theme)
                    .into_iter()
                    .map(|card| render_card(card, tokens)),
            );
        if self.opaque {
            root = root.bg(color(tokens.mica_solid_fallback()));
        }
        root
    }
}

pub fn run(read_status: Option<StatusReader>) {
    let force_opaque = std::env::args_os().any(|arg| arg == "--opaque");
    gpui_kit::application().run(move |cx| {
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
                    expiry: None,
                    _polling: polling,
                }
            })
        })
        .detach_and_log_err(cx);
    });
}
