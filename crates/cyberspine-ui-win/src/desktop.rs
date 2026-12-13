use std::cell::Cell;
use std::process::ExitCode;
use std::rc::Rc;
use std::time::Instant;

use cyberspine_core::Availability;
use cyberspine_ui::shell::{Health, Resident, Shell, Snapshot};
use gpui_kit::{
    AppContext as _, Bounds, Context, IntoElement, ParentElement as _, Render, Styled as _, Window,
    WindowBounds, WindowOptions, div, px, rgb, size,
};

struct ShellRows([String; 4]);

impl ShellRows {
    fn from_demo_snapshot() -> Self {
        let now = Instant::now();
        let mut shell = Shell::default();
        shell.apply(
            Snapshot {
                sequence: 1,
                resident: Resident::Quiet,
                health: Health {
                    sensing: Availability::TemporarilyUnavailable,
                    audit: Availability::Unavailable,
                },
                reviews: &[],
                audit: &[],
                reduced_motion: true,
            },
            now,
        );
        let view = shell.view(now).expect("demo snapshot was applied");
        Self([
            format!("Resident · {:?}", view.resident),
            format!("Sensing · {}", availability_label(view.health.sensing)),
            format!("Audit · {}", availability_label(view.health.audit)),
            format!("Pending reviews · {}", view.cards.len()),
        ])
    }
}

fn availability_label(availability: Availability) -> &'static str {
    match availability {
        Availability::Observed => "observed",
        Availability::TemporarilyUnavailable => "temporarily unavailable",
        Availability::Unavailable => "unavailable",
    }
}

impl Render for ShellRows {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_4()
            .bg(rgb(0xf5f6f8))
            .text_color(rgb(0x182230))
            .children(self.0.iter().map(|row| div().child(row.clone())))
    }
}

pub fn run(smoke_exit: bool) -> ExitCode {
    let opened = Rc::new(Cell::new(false));
    let window_opened = Rc::clone(&opened);
    gpui_kit::application().run(move |cx| {
        gpui_kit::init(cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(400.), px(200.)),
                cx,
            ))),
            show: !smoke_exit,
            focus: !smoke_exit,
            ..Default::default()
        };
        let window = gpui_kit::open_window(options, cx, |window, cx| {
            window.set_window_title("CyberSpine · Demo snapshot");
            cx.new(|_| ShellRows::from_demo_snapshot())
        });
        cx.spawn(async move |cx| {
            let succeeded = window.await.is_ok();
            window_opened.set(succeeded);
            if smoke_exit || !succeeded {
                cx.update(|app| app.quit());
            }
        })
        .detach();
    });
    if !opened.get() {
        eprintln!("cyberspine-ui-win could not open the demo window");
        return ExitCode::FAILURE;
    }
    if smoke_exit {
        println!("cyberspine-ui-win smoke ok");
    }
    ExitCode::SUCCESS
}
