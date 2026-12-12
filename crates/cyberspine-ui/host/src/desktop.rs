use cyberspine_ui::{Dashboard, Page};
use gpui_kit::component::{ActiveTheme as _, button::Button, h_flex, v_flex};
use gpui_kit::*;
use windows::UI::ViewManagement::{UIColorType, UISettings};

fn accent_rgb() -> u32 {
    UISettings::new()
        .and_then(|settings| settings.GetColorValue(UIColorType::Accent))
        .map(|color| u32::from_be_bytes([0, color.R, color.G, color.B]))
        .unwrap_or(0x0078d4)
}

struct Preview {
    model: Dashboard,
    focus: FocusHandle,
    accent: u32,
}

impl Render for Preview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut rail = v_flex().w(px(196.)).gap_2().child("CyberSpine · Preview");
        for page in Page::ALL {
            let button = Button::new(page.title())
                .label(page.title())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.model.page = page;
                    cx.notify();
                }));
            let mut marker = div().w(px(3.)).h(px(18.)).rounded_md();
            if page == self.model.page {
                marker = marker.bg(rgb(self.accent));
            }
            rail = rail.child(h_flex().gap_2().items_center().child(marker).child(button));
        }

        let title = self.model.page.title();
        let content = v_flex()
            .flex_1()
            .min_w_0()
            .gap_3()
            .rounded_lg()
            .bg(cx.theme().background)
            .p_4()
            .child(
                div()
                    .id("page")
                    .role(Role::Status)
                    .aria_label(title)
                    .text_lg()
                    .child(title),
            )
            .children(self.model.lines().into_iter().map(|line| div().child(line)));

        let mut frame = h_flex()
            .track_focus(&self.focus)
            .size_full()
            .items_stretch()
            .text_color(cx.theme().foreground)
            .text_sm()
            .p_4()
            .gap_3();
        if self.model.settings.opaque {
            frame = frame.bg(cx.theme().background);
        }
        frame.child(rail).child(content)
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
                    size(px(720.), px(380.)),
                    cx,
                ))),
                window_min_size: Some(size(px(620.), px(320.))),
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
                    let mut model = Dashboard::default();
                    model.settings.opaque = opaque;
                    Preview {
                        model,
                        focus,
                        accent: accent_rgb(),
                    }
                })
            })
            .detach_and_log_err(cx);
        });
}
