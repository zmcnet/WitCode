//! Profile 切换队列、生效点与失败回滚（P8-C）。
//!
//! 契约来源：`data/decisions/0008-p8-profile-contract.md` §5、
//! `data/SPEC-v2.md` §5.3。
//!
//! 切换是两段的：
//!
//! 1. [`ProfileManager::request_switch`] 在宿主收到用户/UI 意图时调用，
//!    先做完整静态校验，通过后只入队；当前 Profile 不变，执行中的 turn
//!    也不会被打断。
//! 2. [`ProfileManager::apply_before_user_message`] 由宿主在下一个 user
//!    message 发出前的 system prompt 组装时刻调用；它重新校验 pending、
//!    组装新 prompt，成功后原子替换 current，失败则保留旧 Profile。
//!
//! 本模块不持有会话历史、不写 `SessionLog`，也不读取时钟/文件系统：
//! 所有环境事实经 [`PromptContext`] 注入。切换事件以
//! [`ProfileSwitchTrace::events`] 返回，由宿主按顺序落日志：
//! `profile/switching` →（`profile/switched` | `profile/switch_failed`）。

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::prompt::{assemble, AssembledPrompt, PromptContext, RulesSelected};
use super::schema::EngineProfile;
use super::validate::{validate_profile, ProfileError};

/// 切换请求（宿主/UI 意图层的 IPC 形状）。
///
/// P8 只有“应用某个 Profile”一种请求；Agent 不得自行构造或发起。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwitchRequest {
    /// 请求切换到给定 Profile；实际生效点仍是下一个 user message 前。
    Apply(EngineProfile),
}

/// 切换结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SwitchOutcome {
    /// 没有待切换的 Profile。
    None,
    /// 切换已生效；`rules_selected` 供宿主写入 `context/rules-selected`。
    Switched {
        /// 切换前的 Profile id。
        from: String,
        /// 切换后的 Profile id。
        to: String,
        /// 新 Profile 本次组装的规则选择审计。
        rules_selected: RulesSelected,
    },
    /// 切换失败，旧 Profile 保持不变。
    Failed {
        /// 切换前的 Profile id。
        from: String,
        /// 尝试切换到的 Profile id。
        to: String,
        /// 结构化诊断（`field: reason`），按校验/组装顺序排列。
        diagnostics: Vec<String>,
    },
}

impl SwitchOutcome {
    /// 切换成功时返回本次组装的 `rules-selected`。
    pub fn rules_selected(&self) -> Option<&RulesSelected> {
        match self {
            Self::Switched { rules_selected, .. } => Some(rules_selected),
            Self::None | Self::Failed { .. } => None,
        }
    }
}

/// 切换事件 kind（闭集，与 P2 注册表一致）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProfileEventKind {
    /// 即将尝试切换；在组装新 prompt 之前产生。
    #[serde(rename = "profile/switching")]
    Switching,
    /// 切换成功、current 已替换。
    #[serde(rename = "profile/switched")]
    Switched,
    /// 组装/校验失败，current 保持旧值。
    #[serde(rename = "profile/switch_failed")]
    Failed,
}

impl ProfileEventKind {
    /// 事件注册表使用的 `kind` 字符串。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Switching => "profile/switching",
            Self::Switched => "profile/switched",
            Self::Failed => "profile/switch_failed",
        }
    }
}

/// 宿主待落盘的切换事件。
///
/// payload 形状见 decision 0002：`{from, to, diagnostics?}`。本模块只构造
/// 事件，不写日志；写入顺序由 [`ProfileSwitchTrace::events`] 保证。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileEvent {
    /// 事件 kind。
    pub kind: ProfileEventKind,
    /// 切换前的 Profile id。
    pub from: String,
    /// 目标 Profile id。
    pub to: String,
    /// 失败诊断；成功事件为空。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<String>,
}

impl ProfileEvent {
    fn switching(from: String, to: String) -> Self {
        Self {
            kind: ProfileEventKind::Switching,
            from,
            to,
            diagnostics: Vec::new(),
        }
    }

    fn switched(from: String, to: String) -> Self {
        Self {
            kind: ProfileEventKind::Switched,
            from,
            to,
            diagnostics: Vec::new(),
        }
    }

    fn failed(from: String, to: String, diagnostics: Vec<String>) -> Self {
        Self {
            kind: ProfileEventKind::Failed,
            from,
            to,
            diagnostics,
        }
    }

    /// 构造 P2 事件 payload：`{from, to}`，失败时附加 `diagnostics`。
    pub fn payload(&self) -> Value {
        let mut payload = Map::new();
        payload.insert("from".to_owned(), Value::String(self.from.clone()));
        payload.insert("to".to_owned(), Value::String(self.to.clone()));
        if !self.diagnostics.is_empty() {
            payload.insert(
                "diagnostics".to_owned(),
                Value::Array(
                    self.diagnostics
                        .iter()
                        .cloned()
                        .map(Value::String)
                        .collect(),
                ),
            );
        }
        Value::Object(payload)
    }
}

/// 一次生效点调用的完整结果：结果 + 待落盘事件 + 可直接用于本次请求的
/// 组装产物（成功时）。
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileSwitchTrace {
    /// 切换结果。
    pub outcome: SwitchOutcome,
    /// 按顺序待宿主写入日志的事件；无 pending 时为空。
    pub events: Vec<ProfileEvent>,
    /// 成功时的新 prompt；宿主应直接用于下一条 user message 的模型请求，
    /// 避免重复组装产生两份 `rules-selected`。
    pub assembled: Option<AssembledPrompt>,
}

/// Profile 切换队列。
///
/// 只保存 `current` 与 `pending` 两个 Profile；不持有会话历史，因此切换
/// 不可能改写已产生的历史。执行中不可立即切换：`request_switch` 只入队，
/// 宿主在下一个 user message 前调用 [`Self::apply_before_user_message`]。
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileManager {
    current: EngineProfile,
    pending: Option<EngineProfile>,
}

impl ProfileManager {
    /// 用当前生效的 Profile 构造管理器。
    ///
    /// `current` 的校验由挂载方负责；管理器不 panic，也不在构造时读写外部
    /// 状态。
    pub fn new(current: EngineProfile) -> Self {
        Self {
            current,
            pending: None,
        }
    }

    /// 当前生效的 Profile。
    pub fn current(&self) -> &EngineProfile {
        &self.current
    }

    /// 已入队、等待下一个 user message 生效的 Profile。
    pub fn pending(&self) -> Option<&EngineProfile> {
        self.pending.as_ref()
    }

    /// 请求切换到 `next`。
    ///
    /// 先执行完整静态校验；失败返回诊断且**不入队**，当前 Profile 与已有
    /// pending 均不变。校验通过时覆盖旧的 pending（重复请求以最后一次为准）。
    ///
    /// # Errors
    ///
    /// `next` 未通过 decision 0008 §3 的挂载期校验时返回 [`ProfileError`]。
    pub fn request_switch(&mut self, next: EngineProfile) -> Result<(), ProfileError> {
        validate_profile(&next)?;
        self.pending = Some(next);
        Ok(())
    }

    /// 仅供测试：跳过挂载期校验直接写入 pending。
    ///
    /// 用于模拟 pending 队列被篡改/绕过校验的情形。生效点会重新校验并
    /// fail-closed，因此不会把非法 Profile 装入 current。生产宿主必须使用
    /// [`Self::request_switch`]。
    #[doc(hidden)]
    pub fn inject_pending_unchecked(&mut self, next: EngineProfile) {
        self.pending = Some(next);
    }

    /// 在下一个 user message 发出前的 prompt 组装时刻生效。
    ///
    /// 无 pending 时返回 [`SwitchOutcome::None`] 且不产生事件，不组装。
    /// 否则依次：
    ///
    /// 1. 产生 `profile/switching` 事件（尚未落盘）；
    /// 2. 对 pending 重新做静态校验并组装新 prompt；
    /// 3. 成功：替换 current，产生 `profile/switched`，返回组装产物；
    /// 4. 失败：保留 current，产生 `profile/switch_failed` 与诊断。
    ///
    /// pending 是一次性的：无论成功失败都会被消费；需要重试时宿主重新
    /// 发起 `request_switch`，避免每个 user message 重复产生失败事件。
    pub fn apply_before_user_message(&mut self, ctx: &PromptContext) -> ProfileSwitchTrace {
        let Some(next) = self.pending.take() else {
            return ProfileSwitchTrace {
                outcome: SwitchOutcome::None,
                events: Vec::new(),
                assembled: None,
            };
        };

        let from = self.current.id.clone();
        let to = next.id.clone();
        let mut events = vec![ProfileEvent::switching(from.clone(), to.clone())];

        // 生效点重新校验：pending 可能来自持久化恢复或被绕过校验的队列，
        // fail-closed 不能只依赖入队时的校验。
        match validate_profile(&next).and_then(|()| assemble(&next, ctx)) {
            Ok(prompt) => {
                self.current = next;
                events.push(ProfileEvent::switched(from.clone(), to.clone()));
                ProfileSwitchTrace {
                    outcome: SwitchOutcome::Switched {
                        from,
                        to,
                        rules_selected: prompt.rules_selected.clone(),
                    },
                    events,
                    assembled: Some(prompt),
                }
            }
            Err(error) => {
                let diagnostics = diagnostic_lines(&error);
                events.push(ProfileEvent::failed(
                    from.clone(),
                    to.clone(),
                    diagnostics.clone(),
                ));
                ProfileSwitchTrace {
                    outcome: SwitchOutcome::Failed {
                        from,
                        to,
                        diagnostics,
                    },
                    events,
                    assembled: None,
                }
            }
        }
    }
}

fn diagnostic_lines(error: &ProfileError) -> Vec<String> {
    error
        .diagnostics
        .iter()
        .map(|diagnostic| format!("{}: {}", diagnostic.field, diagnostic.reason))
        .collect()
}
