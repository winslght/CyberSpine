//! Versioned plugin management on the authenticated UI channel.
use super::{Connector, ReadClient, Role, Token, VERSION, View, today::PerceptionPlugin};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const MAX_REPLY: usize = 16 * 1024;
pub const LIST: &str = "plugin_list";
pub const USAGE_RECORDING: &str = "usage-recording";
pub const USAGE_WINDOW_TITLES: &str = "usage-window-titles";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    Install,
    Uninstall,
    Enable,
    Disable,
    Upgrade,
    InspectRecording,
    DismissInvitation,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Command {
    pub id: String,
    pub operation: Operation,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Failure {
    Unavailable,
    Busy,
    UnknownPlugin,
    InvalidPackage,
    NotInstalled,
    AlreadyInstalled,
    NoUpgrade,
    Storage,
    PackageCleanup,
}

impl Failure {
    pub fn notice(self) -> &'static str {
        match self {
            Self::Unavailable => "读不到后台的插件状态。",
            Self::Busy => "后台正在切换插件，请稍后查看。",
            Self::UnknownPlugin => "找不到这个插件。",
            Self::InvalidPackage => {
                "检查本地插件包失败。请查看 plugin.json、版本号和包内文件。包内不能有链接。"
            }
            Self::NotInstalled => "请先安装这个插件。",
            Self::AlreadyInstalled => "这个插件已经安装。",
            Self::NoUpgrade => "本地没有更新的版本。",
            Self::Storage => "后台没能更改插件文件或保存设置。",
            Self::PackageCleanup => "插件状态已更新，但旧文件没能删干净。",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginPermissions {
    pub foreground_app: bool,
    pub window_title: bool,
    pub network: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginProcess {
    pub entry: String,
    pub permissions: PluginPermissions,
}

#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Details {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<PluginProcess>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upgrade_process: Option<PluginProcess>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub available_version: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub missing_member: bool,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct UsageRecording {
    pub enabled: bool,
    pub recording: bool,
    pub window_titles: bool,
    pub show_invitation: bool,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    pub plugins: Vec<PerceptionPlugin>,
    /// Effective switches, including when a card's state is UpgradeAvailable.
    pub enabled: Vec<String>,
    pub error: Option<Failure>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub operation_applied: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub details: BTreeMap<String, Details>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_recording: Option<UsageRecording>,
}

impl Reply {
    pub fn failed(error: Failure) -> Self {
        Self {
            plugins: vec![],
            enabled: vec![],
            error: Some(error),
            operation_applied: false,
            details: BTreeMap::new(),
            usage_recording: None,
        }
    }
}

pub trait Handler: Send + Sync {
    fn plugins(&self, command: Option<Command>) -> Reply;
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Frame {
    pub(super) version: u8,
    pub(super) token: Token,
    pub(super) plugin_change: Command,
}

impl<C: Connector> ReadClient<C> {
    pub fn plugins(&self, command: Option<Command>) -> Option<Reply> {
        if self.role != Role::Ui {
            return None;
        }
        let view = match command {
            None => self.request_bounded(LIST, MAX_REPLY)?,
            Some(plugin_change) => self
                .exchange(
                    Frame {
                        version: VERSION,
                        token: self.token,
                        plugin_change,
                    },
                    self.timeout,
                    MAX_REPLY,
                )
                .ok()?,
        };
        match view {
            View::Plugins(reply) => Some(reply),
            _ => None,
        }
    }
}
