use cyberspine_ui::preview::Preview as Model;
use gpui_kit::component::{ActiveTheme as _, v_flex};
use gpui_kit::*;
use std::time::{Duration, Instant};
use windows::UI::ViewManagement::{UIColorType, UISettings};

fn accent_rgb() -> u32 {
    UISettings::new()
        .and_then(|settings| settings.GetColorValue(UIColorType::Accent))
        .map(|color| u32::from_be_bytes([0, color.R, color.G, color.B]))
        .unwrap_or(0x0078d4)
}

struct Preview {
    model: Model,
    focus: FocusHandle,
    accent: u32,
    opaque: bool,
    refresh_pending: bool,
}

impl Preview {
    fn reset_focus(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.model.blur(Instant::now());
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        let mods = &stroke.modifiers;
        if event.is_held
            || event.prefer_character_input
            || mods.alt
            || mods.platform
            || mods.function
            || !window.is_window_active()
            || !self.focus.is_focused(window)
        {
            return;
        }
        if self
            .model
            .key(&stroke.key, mods.control, mods.shift, Instant::now())
        {
            cx.stop_propagation();
            window.prevent_default();
            cx.notify();
        }
    }
}

impl Render for Preview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let frame = self.model.frame(Instant::now());
        if frame.ticking && !self.refresh_pending {
            self.refresh_pending = true;
            let timer = cx.background_executor().timer(Duration::from_secs(1));
            cx.spawn(async move |this, cx| {
                timer.await;
                let _ = this.update(cx, |this, cx| {
                    this.refresh_pending = false;
                    cx.notify();
                });
            })
            .detach();
        }
        let content = v_flex()
            .id("fixture")
            .role(Role::Status)
            .aria_label("Disconnected fixture reviews")
            .bg(cx.theme().background)
            .border_l_4()
            .border_color(rgb(self.accent))
            .p_4()
            .gap_3()
            .children(frame.rows.into_iter().map(|line| div().child(line)));

        let mut root = v_flex()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .size_full()
            .text_color(cx.theme().foreground)
            .text_sm()
            .p_4()
            .gap_3()
            .child(
                div()
                    .text_lg()
                    .child("CyberSpine   /   Offline fixtures   ·   Local intents only"),
            )
            .child(content)
            .child("F6  Next fixture     Tab / Shift+Tab  Navigate     Esc  Dismiss review")
            .child("Enter / Space on Deny     Ctrl+Enter  Approve after 1s of card focus");
        if self.opaque {
            root = root.bg(cx.theme().background);
        }
        root
    }
}

pub fn run() {
    let opaque = std::env::args_os().any(|arg| arg == "--opaque");
    gpui_kit::application()
        .with_assets(assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(760.), px(540.)),
                    cx,
                ))),
                window_min_size: Some(size(px(660.), px(500.))),
                window_background: if opaque {
                    WindowBackgroundAppearance::Opaque
                } else {
                    WindowBackgroundAppearance::MicaBackdrop
                },
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, move |window, cx| {
                window.set_window_title("CyberSpine · Disconnected preview");
                cx.new(|cx| {
                    let focus = cx.focus_handle();
                    focus.focus(window, cx);
                    cx.on_blur(&focus, window, Preview::reset_focus).detach();
                    cx.observe_window_activation(window, Preview::reset_focus)
                        .detach();
                    Preview {
                        model: Model::new(Instant::now()),
                        opaque,
                        refresh_pending: false,
                        focus,
                        accent: accent_rgb(),
                    }
                })
            })
            .detach_and_log_err(cx);
        });
}
