use cyberspine_ui::fluent_tokens::{FluentTheme, FluentTokens, Rgba, TypeStyle};
use cyberspine_ui::resident_status::ResidentStatusCard;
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

struct StatusWindow {
    opaque: bool,
}

impl Render for StatusWindow {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let theme = match window.appearance() {
            WindowAppearance::Light | WindowAppearance::VibrantLight => FluentTheme::Light,
            WindowAppearance::Dark | WindowAppearance::VibrantDark => FluentTheme::Dark,
        };
        let tokens = FluentTokens::for_theme(theme);
        let spacing = tokens.spacing_px.map(|value| px(f32::from(value)));
        let typography = tokens.typography;

        // The host has no resident connection yet.
        let card = ResidentStatusCard::project(None, theme);
        let [status, pending, latest] = card.lines;
        let rows = div()
            .flex()
            .flex_col()
            .id("resident-status")
            .role(Role::Status)
            .aria_label(card.title)
            .bg(color(card.colors.surface))
            .border_1()
            .border_color(color(tokens.colors.stroke))
            .rounded(px(f32::from(tokens.corners.overlay_px)))
            .p(spacing[4])
            .gap(spacing[2])
            .child(text(typography.body_strong, status))
            .child(text(typography.caption, pending).text_color(color(card.colors.muted)))
            .child(text(typography.caption, latest).text_color(color(card.colors.muted)));

        let mut root = div()
            .flex()
            .flex_col()
            .size_full()
            .p(spacing[6])
            .gap(spacing[4])
            .font_family(typography.font_family)
            .text_color(color(card.colors.text))
            .child(text(typography.title, card.title))
            .child(rows);
        if self.opaque {
            root = root.bg(color(tokens.mica_solid_fallback()));
        }
        root
    }
}

pub fn run() {
    let force_opaque = std::env::args_os().any(|arg| arg == "--opaque");
    gpui_kit::application().run(move |cx| {
        let opaque = force_opaque || !mica_supported();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(520.), px(320.)),
                cx,
            ))),
            window_min_size: Some(size(px(360.), px(260.))),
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
                StatusWindow { opaque }
            })
        })
        .detach_and_log_err(cx);
    });
}
