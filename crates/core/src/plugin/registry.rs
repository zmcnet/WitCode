//! 贡献点注册表：工具、UI slot、hook。
//!
//! v0 只保存声明式贡献，不执行插件代码。每次注册都返回一个 [`Effect`]，
//! 调用方把它加入 [`EffectScope`](super::effect::EffectScope)，插件卸载或激活
//! 失败时按逆序回卷。注册表内部使用 `Arc<RwLock<..>>`，因此回卷闭包可以
//! 独立持有注册表句柄，不依赖 `PluginManager` 的可变借用。
//!
//! 冲突策略：任一贡献 id 重复 → 返回
//! [`PluginError::DuplicateContribution`]，不做静默改名。

use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

use witcode_plugin_api::{HookContribution, SlotContribution, ToolContribution};

use super::effect::Rollback;
use super::error::PluginError;

type Result<T> = std::result::Result<T, PluginError>;

/// 注册 effect 的稳定 id（注册表内单调递增）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EffectId(u64);

impl EffectId {
    /// 原始数值。
    pub fn get(self) -> u64 {
        self.0
    }
}

/// 一次注册对应的可回卷 effect。
///
/// Effect 只执行一次回卷；调用 [`Effect::into_rollback`] 可把它交给
/// [`EffectScope`](super::effect::EffectScope) 统一管理。
pub struct Effect {
    id: EffectId,
    rollback: Option<Rollback>,
}

impl Effect {
    fn new(id: EffectId, rollback: Rollback) -> Self {
        Self {
            id,
            rollback: Some(rollback),
        }
    }

    /// 注册时分配的 effect id。
    pub fn id(&self) -> EffectId {
        self.id
    }

    /// 取出回卷动作；之后该 effect 不再可用。
    pub fn into_rollback(mut self) -> Rollback {
        self.rollback
            .take()
            .expect("effect rollback can only be taken once")
    }

    /// 立即执行回卷。
    pub fn rollback(mut self) {
        if let Some(rollback) = self.rollback.take() {
            rollback();
        }
    }
}

impl fmt::Debug for Effect {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Effect")
            .field("id", &self.id)
            .field("armed", &self.rollback.is_some())
            .finish()
    }
}

/// 当前注册的贡献数量。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ContributionCounts {
    /// 工具数量。
    pub tools: usize,
    /// UI slot 数量。
    pub slots: usize,
    /// hook 数量。
    pub hooks: usize,
}

impl ContributionCounts {
    /// 贡献总数。
    pub fn total(self) -> usize {
        self.tools + self.slots + self.hooks
    }
}

#[derive(Debug, Default)]
struct ContributionStore {
    tools: BTreeMap<String, ToolContribution>,
    /// 模型可见工具名 -> 工具贡献 id；工具名全局唯一。
    tool_names: BTreeMap<String, String>,
    slots: BTreeMap<String, SlotContribution>,
    hooks: BTreeMap<String, HookContribution>,
}

/// 工具、UI slot、hook 的贡献点注册表（可克隆句柄，共享同一份存储）。
#[derive(Debug, Clone, Default)]
pub struct ContributionRegistry {
    inner: Arc<RwLock<ContributionStore>>,
    next_effect_id: Arc<AtomicU64>,
}

impl ContributionRegistry {
    /// 创建空注册表。
    pub fn new() -> Self {
        Self::default()
    }

    fn read(&self) -> RwLockReadGuard<'_, ContributionStore> {
        self.inner.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self) -> RwLockWriteGuard<'_, ContributionStore> {
        self.inner.write().unwrap_or_else(PoisonError::into_inner)
    }

    fn next_effect(&self, rollback: Rollback) -> Effect {
        Effect::new(
            EffectId(self.next_effect_id.fetch_add(1, Ordering::Relaxed)),
            rollback,
        )
    }

    /// 注册工具。
    ///
    /// 工具贡献 id 必须唯一；模型可见的 `name` 也全局唯一（SPEC §3.3 /
    /// decision 0003 §4）。任一冲突返回
    /// [`PluginError::DuplicateContribution`]（`kind` 为 `tool` 或
    /// `tool_name`）。
    pub fn register_tool(&self, tool: ToolContribution) -> Result<Effect> {
        let id = tool.id.clone();
        let name = tool.name.clone();
        {
            let mut store = self.write();
            if store.tools.contains_key(&id) {
                return Err(duplicate("tool", id));
            }
            if let Some(existing) = store.tool_names.get(&name) {
                return Err(duplicate("tool_name", existing.clone()));
            }
            store.tool_names.insert(name.clone(), id.clone());
            store.tools.insert(id.clone(), tool);
        }

        let inner = Arc::clone(&self.inner);
        Ok(self.next_effect(Box::new(move || {
            let mut store = inner.write().unwrap_or_else(PoisonError::into_inner);
            if store
                .tool_names
                .get(&name)
                .is_some_and(|mapped| mapped == &id)
            {
                store.tool_names.remove(&name);
            }
            store.tools.remove(&id);
        })))
    }

    /// 注册 UI slot；id 重复返回 [`PluginError::DuplicateContribution`]。
    pub fn register_slot(&self, slot: SlotContribution) -> Result<Effect> {
        let id = slot.id.clone();
        {
            let mut store = self.write();
            if store.slots.contains_key(&id) {
                return Err(duplicate("slot", id));
            }
            store.slots.insert(id.clone(), slot);
        }

        let inner = Arc::clone(&self.inner);
        Ok(self.next_effect(Box::new(move || {
            let mut store = inner.write().unwrap_or_else(PoisonError::into_inner);
            store.slots.remove(&id);
        })))
    }

    /// 注册 hook；id 重复返回 [`PluginError::DuplicateContribution`]。
    pub fn register_hook(&self, hook: HookContribution) -> Result<Effect> {
        let id = hook.id.clone();
        {
            let mut store = self.write();
            if store.hooks.contains_key(&id) {
                return Err(duplicate("hook", id));
            }
            store.hooks.insert(id.clone(), hook);
        }

        let inner = Arc::clone(&self.inner);
        Ok(self.next_effect(Box::new(move || {
            let mut store = inner.write().unwrap_or_else(PoisonError::into_inner);
            store.hooks.remove(&id);
        })))
    }

    /// 按 id 查询工具。
    pub fn tool(&self, id: &str) -> Option<ToolContribution> {
        self.read().tools.get(id).cloned()
    }

    /// 按模型可见工具名查询。
    pub fn tool_by_name(&self, name: &str) -> Option<ToolContribution> {
        let store = self.read();
        store
            .tool_names
            .get(name)
            .and_then(|id| store.tools.get(id))
            .cloned()
    }

    /// 按 id 查询 UI slot。
    pub fn slot(&self, id: &str) -> Option<SlotContribution> {
        self.read().slots.get(id).cloned()
    }

    /// 按 id 查询 hook。
    pub fn hook(&self, id: &str) -> Option<HookContribution> {
        self.read().hooks.get(id).cloned()
    }

    /// 全部工具（按 id 字典序）。
    pub fn tools(&self) -> Vec<ToolContribution> {
        self.read().tools.values().cloned().collect()
    }

    /// 全部 UI slot（按 id 字典序）。
    pub fn slots(&self) -> Vec<SlotContribution> {
        self.read().slots.values().cloned().collect()
    }

    /// 全部 hook（按 id 字典序）。
    pub fn hooks(&self) -> Vec<HookContribution> {
        self.read().hooks.values().cloned().collect()
    }

    /// 工具数量。
    pub fn tool_count(&self) -> usize {
        self.read().tools.len()
    }

    /// UI slot 数量。
    pub fn slot_count(&self) -> usize {
        self.read().slots.len()
    }

    /// hook 数量。
    pub fn hook_count(&self) -> usize {
        self.read().hooks.len()
    }

    /// 三类贡献总数。
    pub fn total_count(&self) -> usize {
        self.tool_count() + self.slot_count() + self.hook_count()
    }

    /// 当前计数的快照。
    pub fn counts(&self) -> ContributionCounts {
        let store = self.read();
        ContributionCounts {
            tools: store.tools.len(),
            slots: store.slots.len(),
            hooks: store.hooks.len(),
        }
    }

    /// 是否没有任何贡献。
    pub fn is_empty(&self) -> bool {
        self.total_count() == 0
    }

    /// 清空全部贡献。仅测试使用；生产路径应通过 effect 回卷逐个移除。
    pub fn clear(&self) {
        let mut store = self.write();
        store.tools.clear();
        store.tool_names.clear();
        store.slots.clear();
        store.hooks.clear();
    }
}

fn duplicate(kind: &str, id: String) -> PluginError {
    PluginError::DuplicateContribution {
        kind: kind.to_owned(),
        id,
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;

    fn tool(id: &str) -> ToolContribution {
        tool_with_name(id, &id.replace(['.', '-'], "_"))
    }

    fn tool_with_name(id: &str, name: &str) -> ToolContribution {
        serde_json::from_value(json!({
            "id": id,
            "name": name,
            "description": "Test tool.",
            "input_schema": { "type": "object" },
            "output_safety": "exact",
            "risk_level": "low",
            "side_effect_scope": "none"
        }))
        .expect("valid tool contribution")
    }

    fn slot(id: &str) -> SlotContribution {
        serde_json::from_value(json!({
            "id": id,
            "slot": "main.sidebar",
            "cardinality": "many",
            "scope": "session"
        }))
        .expect("valid slot contribution")
    }

    fn hook(id: &str) -> HookContribution {
        serde_json::from_value(json!({
            "id": id,
            "event": "session/created"
        }))
        .expect("valid hook contribution")
    }

    #[test]
    fn registers_all_kinds_and_reports_counts() {
        let registry = ContributionRegistry::new();
        assert!(registry.is_empty());

        let tool_effect = registry.register_tool(tool("demo.echo")).expect("tool");
        let slot_effect = registry.register_slot(slot("demo.sidebar")).expect("slot");
        let hook_effect = registry.register_hook(hook("demo.audit")).expect("hook");

        assert_eq!(
            registry.counts(),
            ContributionCounts {
                tools: 1,
                slots: 1,
                hooks: 1
            }
        );
        assert_eq!(registry.total_count(), 3);
        assert_eq!(registry.tool("demo.echo").expect("tool").id, "demo.echo");
        assert_eq!(
            registry.tool_by_name("demo_echo").expect("tool by name").id,
            "demo.echo"
        );
        assert_eq!(
            registry.slot("demo.sidebar").expect("slot").slot,
            "main.sidebar"
        );
        assert_eq!(
            registry.hook("demo.audit").expect("hook").event,
            "session/created"
        );
        assert!(registry.tool("missing").is_none());

        assert!(tool_effect.id() < slot_effect.id());
        assert!(slot_effect.id() < hook_effect.id());

        tool_effect.rollback();
        slot_effect.rollback();
        hook_effect.rollback();
        assert!(registry.is_empty());
    }

    #[test]
    fn duplicate_ids_are_rejected_per_kind() {
        let registry = ContributionRegistry::new();
        let _tool = registry.register_tool(tool("demo.echo")).expect("tool");
        let error = registry
            .register_tool(tool("demo.echo"))
            .expect_err("duplicate tool");
        assert_eq!(
            error,
            PluginError::DuplicateContribution {
                kind: "tool".to_owned(),
                id: "demo.echo".to_owned()
            }
        );

        let _slot = registry.register_slot(slot("demo.sidebar")).expect("slot");
        let error = registry
            .register_slot(slot("demo.sidebar"))
            .expect_err("duplicate slot");
        assert_eq!(
            error,
            PluginError::DuplicateContribution {
                kind: "slot".to_owned(),
                id: "demo.sidebar".to_owned()
            }
        );

        let _hook = registry.register_hook(hook("demo.audit")).expect("hook");
        let error = registry
            .register_hook(hook("demo.audit"))
            .expect_err("duplicate hook");
        assert_eq!(
            error,
            PluginError::DuplicateContribution {
                kind: "hook".to_owned(),
                id: "demo.audit".to_owned()
            }
        );

        assert_eq!(registry.total_count(), 3);
    }

    #[test]
    fn duplicate_tool_names_are_rejected_across_plugins() {
        let registry = ContributionRegistry::new();
        let _first = registry
            .register_tool(tool_with_name("alpha.echo", "shared_name"))
            .expect("first tool");

        let error = registry
            .register_tool(tool_with_name("beta.echo", "shared_name"))
            .expect_err("duplicate model-visible name");
        assert_eq!(
            error,
            PluginError::DuplicateContribution {
                kind: "tool_name".to_owned(),
                id: "alpha.echo".to_owned()
            }
        );
        assert_eq!(registry.tool_count(), 1);
        assert!(registry.tool_by_name("shared_name").is_some());
    }

    #[test]
    fn rollback_of_one_effect_leaves_other_contributions() {
        let registry = ContributionRegistry::new();
        let first = registry.register_tool(tool("demo.one")).expect("first");
        let _second = registry.register_tool(tool("demo.two")).expect("second");

        first.rollback();

        assert!(registry.tool("demo.one").is_none());
        assert!(registry.tool("demo.two").is_some());
        assert_eq!(registry.tool_count(), 1);
    }

    #[test]
    fn clear_removes_everything() {
        let registry = ContributionRegistry::new();
        registry.register_tool(tool("demo.echo")).expect("tool");
        registry.register_slot(slot("demo.sidebar")).expect("slot");
        registry.register_hook(hook("demo.audit")).expect("hook");

        registry.clear();

        assert!(registry.is_empty());
        assert_eq!(registry.counts(), ContributionCounts::default());
    }
}
