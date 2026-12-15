use std::time::Duration;

use cyberspine_ipc::{
    ControlRejectReason, ControlReply, ControlRequest, ControlState, ControlStatus, TrialReply,
};
use cyberspine_tray::windows::{self as tray, StartupClick, StartupState};
use cyberspine_ui::runtime_log::{Filter, RuntimeLog};
use gpui_kit::component::Selectable as _;

use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Page {
    Overview,
    Today,
    Judgement,
    Pending,
    Log,
    Settings,
    About,
}

impl Page {
    pub(super) const GROUPS: [(&str, &[Self]); 3] = [
        ("工作台", &[Self::Overview, Self::Today]),
        ("智能协助", &[Self::Judgement, Self::Pending]),
        ("管理", &[Self::Log, Self::Settings, Self::About]),
    ];

    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Overview => "今日概览",
            Self::Today => "活动时间线",
            Self::Judgement => "判断",
            Self::Pending => "待确认",
            Self::Log => "日志",
            Self::Settings => "设置",
            Self::About => "关于",
        }
    }
}

#[derive(Default)]
pub(super) struct LogPage {
    filter: Filter,
    log: Option<RuntimeLog>,
    read: Option<Task<()>>,
}

#[derive(Default)]
pub(super) struct SettingsPage {
    control: Option<ControlStatus>,
    startup: Option<StartupState>,
    notice: Option<&'static str>,
    work: Option<Task<()>>,
    refresh_timer: Option<Task<()>>,
}

enum SettingsCommand {
    Refresh,
    Recording(ControlRequest),
    Startup(StartupClick),
}

fn run_settings(
    command: SettingsCommand,
    previous: Option<StartupState>,
) -> (
    Option<ControlStatus>,
    Option<StartupState>,
    Option<&'static str>,
) {
    let client = crate::resident::ui_client()
        .map(|client| client.with_frame_timeout(Duration::from_secs(1)));
    let notice = if let SettingsCommand::Recording(request) = command {
        match client
            .as_ref()
            .and_then(|client| client.set_control_target(request))
        {
            Some(ControlReply::Completed | ControlReply::Waiting) => None,
            Some(ControlReply::Rejected(ControlRejectReason::Stale)) => {
                Some("记录状态已变化，请查看后重试。")
            }
            Some(ControlReply::Rejected(ControlRejectReason::Policy)) => {
                Some("后台程序没有允许这项操作。")
            }
            Some(ControlReply::Rejected(ControlRejectReason::Unavailable)) | None => {
                Some("没有收到操作确认，请查看当前记录状态。")
            }
        }
    } else {
        None
    };
    let control = client.and_then(|client| client.control_status());
    let startup = std::env::current_exe().ok().map(|image| {
        let launcher = crate::sibling_resident(&image);
        let click = match command {
            SettingsCommand::Startup(click) => Some(click),
            _ => None,
        };
        tray::sign_in_startup(&launcher, previous, click)
    });
    (control, startup, notice)
}

impl StatusWindow {
    pub(super) fn select_page(&mut self, page: Page, cx: &mut Context<Self>) {
        if page == self.page {
            return;
        }
        self.settings.refresh_timer = None;
        self.detail = None;
        self.review_interaction
            .track_approval_focus(&self.source, false, Instant::now());
        self.page = page;
        match page {
            Page::Log => self.refresh_log(cx),
            Page::Settings => self.update_settings(SettingsCommand::Refresh, cx),
            _ => {}
        }
        cx.notify();
    }

    fn refresh_log(&mut self, cx: &mut Context<Self>) {
        if self.logs.read.is_some() {
            return;
        }
        self.logs.log = None;
        let read = cx.background_spawn(async { RuntimeLog::read(tray::open_resident_log) });
        self.logs.read = Some(cx.spawn(async move |view, cx| {
            let log = read.await;
            let _ = view.update(cx, |view, cx| {
                view.logs.log = Some(log);
                view.logs.read = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn update_settings(&mut self, command: SettingsCommand, cx: &mut Context<Self>) {
        if self.settings.work.is_some() {
            return;
        }
        self.settings.refresh_timer = None;
        let automatic = matches!(command, SettingsCommand::Refresh);
        let previous = self.settings.startup;
        let work = cx.background_spawn(async move { run_settings(command, previous) });
        self.settings.work = Some(cx.spawn(async move |view, cx| {
            let (control, startup, notice) = work.await;
            let _ = view.update(cx, |view, cx| {
                view.settings.control = control;
                view.settings.startup = startup;
                if !automatic {
                    view.settings.notice = notice;
                }
                view.settings.work = None;
                if view.page == Page::Settings {
                    let interval =
                        if control.is_some_and(|status| status.state == ControlState::Pausing) {
                            Duration::from_millis(300)
                        } else {
                            Duration::from_secs(5)
                        };
                    let timer = cx.background_executor().timer(interval);
                    view.settings.refresh_timer = Some(cx.spawn(async move |view, cx| {
                        timer.await;
                        let _ = view.update(cx, |view, cx| {
                            view.update_settings(SettingsCommand::Refresh, cx);
                        });
                    }));
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn render_today(
        &self,
        now: Instant,
        colors: Astra,
        tokens: FluentTokens,
        cx: &mut Context<Self>,
    ) -> Div {
        let activity = self
            .source
            .overview(now)
            .and_then(|overview| overview.activity.as_ref());
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(self.render_activity_chart(activity, false, colors, tokens, cx))
            .child(self.render_summary(tokens, cx))
    }

    pub(super) fn render_logs(&self, tokens: FluentTokens, cx: &mut Context<Self>) -> Div {
        let filter = self.logs.filter;
        let view = div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(f32::from(tokens.spacing_px[2])))
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .flex_wrap()
                    .gap(px(f32::from(tokens.spacing_px[1])))
                    .children(Filter::OPTIONS.map(|option| {
                        Button::new(option.label())
                            .label(option.label())
                            .toggled(filter == option)
                            .selected(filter == option)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.logs.filter = option;
                                cx.notify();
                            }))
                    }))
                    .child(
                        Button::new("refresh-log")
                            .label("刷新")
                            .disabled(self.logs.read.is_some())
                            .on_click(cx.listener(|view, _, _, cx| view.refresh_log(cx))),
                    ),
            );
        let Some(log) = &self.logs.log else {
            return view.child(
                text(tokens.typography.body, "正在读取日志。")
                    .id("log-status")
                    .role(Role::Status),
            );
        };
        let records = div()
            .id(("log-lines", filter as usize))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .children(log.empty_message(filter).map(|message| {
                text(tokens.typography.body, message)
                    .id("log-status")
                    .role(Role::Status)
            }))
            .children(log.lines(filter).map(|line| {
                text(tokens.typography.body, line.to_owned())
                    .whitespace_normal()
                    .border_b_1()
                    .border_color(color(tokens.colors.stroke))
            }));
        view.children(
            log.limited()
                .then(|| text(tokens.typography.caption, "这里只显示日志末尾的一部分。")),
        )
        .child(records)
    }

    pub(super) fn render_settings(&self, tokens: FluentTokens, cx: &mut Context<Self>) -> Div {
        let busy = self.settings.work.is_some();
        let (label, request) = tray::recording_row(self.settings.control);
        let label = if label == "暂停处理中" {
            "暂停处理中（点击重读）"
        } else {
            label
        };
        let (startup_label, startup_click) =
            self.settings.startup.map(StartupState::row).map_or_else(
                || ("重读开机自启状态".into(), None),
                |(label, click)| (label, Some(click)),
            );
        let row = |title, button: Button| {
            card_surface(tokens)
                .p_3()
                .flex_row()
                .flex_wrap()
                .justify_between()
                .items_center()
                .child(text(tokens.typography.body_strong, title))
                .child(button)
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(row(
                "活动记录",
                Button::new("recording-control")
                    .label(label)
                    .disabled(busy)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.update_settings(
                            request.map_or(SettingsCommand::Refresh, SettingsCommand::Recording),
                            cx,
                        )
                    })),
            ))
            .child(row(
                "登录 Windows 时启动",
                Button::new("startup-control")
                    .label(startup_label)
                    .disabled(busy)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.update_settings(
                            startup_click
                                .map_or(SettingsCommand::Refresh, SettingsCommand::Startup),
                            cx,
                        )
                    })),
            ))
            .children(self.settings.notice.map(|line| {
                text(tokens.typography.body, line)
                    .id("control-status")
                    .role(Role::Status)
            }))
    }

    fn start_confirmation_trial(&mut self, cx: &mut Context<Self>) {
        if self.trial_work.is_some() {
            return;
        }
        self.trial_notice = None;
        let work = cx.background_spawn(async {
            crate::resident::ui_client()
                .and_then(|client| client.start_confirmation_trial())
                .unwrap_or(TrialReply::Unavailable)
        });
        self.trial_work = Some(cx.spawn(async move |view, cx| {
            let reply = work.await;
            let _ = view.update(cx, |view, cx| {
                use TrialReply::*;
                view.trial_work = None;
                view.trial_notice = match reply {
                    Started => {
                        if let Some(polling) = &view.polling {
                            polling.poller.refresh();
                        }
                        if view.page == Page::About {
                            view.select_page(Page::Pending, cx);
                        }
                        None
                    }
                    WorkspaceUnavailable => Some("找不到已登记且可用的工作区文件夹。"),
                    Busy => Some("请先处理待确认的卡片，或稍后再试。"),
                    Unavailable => Some("后台暂时无法弹出确认卡。"),
                };
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn render_about(&self, tokens: FluentTokens, cx: &mut Context<Self>) -> Div {
        card_surface(tokens)
            .child(text(
                tokens.typography.body,
                concat!("窗口版本 ", env!("CARGO_PKG_VERSION")),
            ))
            .child(
                Button::new("start-confirmation-trial")
                    .label("【试用】试用确认卡")
                    .disabled(self.trial_work.is_some())
                    .on_click(cx.listener(|view, _, _, cx| view.start_confirmation_trial(cx))),
            )
            .children(self.trial_notice.map(|line| {
                text(tokens.typography.body, line)
                    .id("confirmation-trial-status")
                    .role(Role::Status)
            }))
            .child(
                Button::new("open-log-directory")
                    .label("打开日志目录")
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.directory_notice = tray::open_log_directory()
                            .err()
                            .map(|_| "无法打开日志目录。");
                        cx.notify();
                    })),
            )
            .children(self.directory_notice.map(|line| {
                text(tokens.typography.body, line)
                    .id("directory-status")
                    .role(Role::Status)
            }))
    }
}
