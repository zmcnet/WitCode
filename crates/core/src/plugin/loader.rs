//! 插件发现、加载与卸载。
//!
//! 契约来源：`data/decisions/0003-p3-plugin-v0-contract.md` §5–§7。
//!
//! 加载流程固定为：
//! 1. 读取 `<plugin_dir>/plugin.json`；
//! 2. [`parse_manifest`] 完成 JSON 解析、engines 兼容性与全量校验；
//! 3. 校验目录名等于清单 `name`；
//! 4. 拒绝重复加载；
//! 5. 在 [`EffectScope`] 内注册 tool / slot / hook（有总线时附带 no-op 订阅）；
//! 6. 全部成功才 `commit`，任一步失败由作用域析构逆序回卷。
//!
//! v0 只处理声明式贡献，不执行插件代码。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use witcode_plugin_api::{
    is_compatible, ExtensionManifest, HookContribution, PluginManifest, Version,
};

use crate::events::{DispatchMode, EventBus, Handler, SubscriptionId};

use super::effect::EffectScope;
use super::error::PluginError;
use super::manifest::{parse_manifest, validate_plugin_dir, SUPPORTED_ACTIVATION_EVENTS};
use super::registry::{ContributionCounts, ContributionRegistry};

type Result<T> = std::result::Result<T, PluginError>;

/// 发现阶段得到的候选插件（只确认 `plugin.json` 存在，不解析内容）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginCandidate {
    /// 目录名；加载时仍会与清单 `name` 严格比对。
    pub name: String,
    /// 插件目录。
    pub directory: PathBuf,
    /// `plugin.json` 路径。
    pub manifest_path: PathBuf,
}

/// 已加载插件的摘要信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginSummary {
    /// 插件 id（等于清单 `name` 与目录名）。
    pub name: String,
    /// 插件版本。
    pub version: String,
    /// 清单描述。
    pub description: Option<String>,
    /// 插件目录。
    pub directory: PathBuf,
    /// 注册的工具数量。
    pub tool_count: usize,
    /// 注册的 UI slot 数量。
    pub slot_count: usize,
    /// 注册的 hook 数量。
    pub hook_count: usize,
}

impl PluginSummary {
    fn from_manifest(manifest: &PluginManifest, directory: &Path) -> Self {
        let counts = contribution_counts(manifest);
        Self {
            name: manifest.name.clone(),
            version: manifest.version.clone(),
            description: manifest.description.clone(),
            directory: directory.to_path_buf(),
            tool_count: counts.tools,
            slot_count: counts.slots,
            hook_count: counts.hooks,
        }
    }

    /// 插件 id（`name` 的别名）。
    pub fn id(&self) -> &str {
        &self.name
    }

    /// 三类贡献计数的快照。
    pub fn counts(&self) -> ContributionCounts {
        ContributionCounts {
            tools: self.tool_count,
            slots: self.slot_count,
            hooks: self.hook_count,
        }
    }
}

/// [`PluginSummary`] 的加载返回值别名。
pub type LoadedPlugin = PluginSummary;

struct LoadedEntry {
    summary: PluginSummary,
    effects: EffectScope,
}

/// 插件管理器：持有宿主版本、可选事件总线、贡献点注册表与已加载插件。
pub struct PluginManager {
    host_version: Version,
    bus: Option<Arc<EventBus>>,
    registry: ContributionRegistry,
    loaded: BTreeMap<String, LoadedEntry>,
}

impl PluginManager {
    /// 构造管理器。
    ///
    /// `host_version` 用于加载时的宿主兼容性复核；生产环境应传入
    /// [`super::manifest::host_version`]。
    pub fn new(host_version: Version, bus: Option<Arc<EventBus>>) -> Self {
        Self {
            host_version,
            bus,
            registry: ContributionRegistry::new(),
            loaded: BTreeMap::new(),
        }
    }

    /// 当前宿主版本。
    pub fn host_version(&self) -> Version {
        self.host_version
    }

    /// 扫描 `<plugins_root>/*/plugin.json`，按目录名排序返回候选。
    ///
    /// 根目录不存在时返回空列表；其他 I/O 错误原样返回。
    pub fn discover(&self, plugins_root: &Path) -> Result<Vec<PluginCandidate>> {
        let entries = match fs::read_dir(plugins_root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(PluginError::Io(error)),
        };

        let mut candidates = Vec::new();
        for entry in entries {
            let entry = entry?;
            let directory = entry.path();
            if !directory.is_dir() {
                continue;
            }
            let Some(name) = directory
                .file_name()
                .and_then(|name| name.to_str())
                .map(str::to_owned)
            else {
                continue;
            };
            let manifest_path = directory.join("plugin.json");
            if !manifest_path.is_file() {
                continue;
            }
            candidates.push(PluginCandidate {
                name,
                directory,
                manifest_path,
            });
        }
        candidates.sort_by(|left, right| left.name.cmp(&right.name));
        Ok(candidates)
    }

    /// 加载一个插件目录。
    ///
    /// 任何一步失败（包括贡献点冲突、hook 事件未知）都不会留下部分注册，
    /// 已注册的 effect 会逆序回卷。
    pub fn load(&mut self, plugin_dir: &Path) -> Result<LoadedPlugin> {
        let manifest_path = plugin_dir.join("plugin.json");
        let json = fs::read_to_string(&manifest_path)?;
        let manifest = parse_manifest(&json)?;

        self.check_host_version(&manifest)?;
        validate_plugin_dir(plugin_dir, &manifest)?;
        self.check_activation_events(&manifest)?;

        if self.loaded.contains_key(&manifest.name) {
            return Err(PluginError::AlreadyLoaded {
                plugin_id: manifest.name,
            });
        }

        let mut scope = EffectScope::new();
        if let Some(extension) = &manifest.extension {
            self.stage_contributions(extension, &mut scope)?;
        }
        scope.commit();

        let summary = PluginSummary::from_manifest(&manifest, plugin_dir);
        let plugin_id = manifest.name.clone();
        self.loaded.insert(
            plugin_id.clone(),
            LoadedEntry {
                summary: summary.clone(),
                effects: scope,
            },
        );
        Ok(summary)
    }

    /// 卸载插件：逆序回卷该插件的全部 effect（含总线订阅）。
    pub fn unload(&mut self, plugin_id: &str) -> Result<()> {
        {
            let entry = self
                .loaded
                .get_mut(plugin_id)
                .ok_or_else(|| PluginError::NotLoaded {
                    plugin_id: plugin_id.to_owned(),
                })?;
            entry.effects.rollback();
        }
        self.loaded.remove(plugin_id);
        Ok(())
    }

    /// 已加载插件摘要，按插件 id 排序。
    pub fn list(&self) -> Vec<PluginSummary> {
        self.loaded
            .values()
            .map(|entry| entry.summary.clone())
            .collect()
    }

    /// 只读贡献点注册表。
    pub fn registry(&self) -> &ContributionRegistry {
        &self.registry
    }

    /// 已加载插件数量。
    pub fn loaded_count(&self) -> usize {
        self.loaded.len()
    }

    /// 插件是否已加载。
    pub fn is_loaded(&self, plugin_id: &str) -> bool {
        self.loaded.contains_key(plugin_id)
    }

    /// 用管理器持有的宿主版本复核 engines 声明。
    ///
    /// [`parse_manifest`] 已按 `CARGO_PKG_VERSION` 复核过一次；这里保证
    /// `PluginManager::new` 收到的 `host_version` 同样参与判定。
    fn check_host_version(&self, manifest: &PluginManifest) -> Result<()> {
        let Some(extension) = &manifest.extension else {
            return Ok(());
        };
        let required = extension.engines.witcode.trim();

        match is_compatible(&self.host_version, required) {
            Ok(true) => Ok(()),
            Ok(false) => Err(PluginError::Incompatible {
                required: required.to_owned(),
                host: self.host_version.to_string(),
            }),
            Err(error) => Err(PluginError::Invalid {
                diagnostics: vec![format!(
                    "extension.engines.witcode {required:?} is not a supported version range: {error}"
                )],
            }),
        }
    }

    /// 加载器侧 fail-closed 复核 activationEvents。
    ///
    /// 清单校验已经拒绝未知事件；这里再判一次，避免未来校验器放宽后
    /// 加载器静默接受。
    fn check_activation_events(&self, manifest: &PluginManifest) -> Result<()> {
        let Some(extension) = &manifest.extension else {
            return Ok(());
        };
        for event in &extension.activation_events {
            if !SUPPORTED_ACTIVATION_EVENTS.contains(&event.as_str()) {
                return Err(PluginError::UnsupportedActivationEvent {
                    event: event.clone(),
                });
            }
        }
        Ok(())
    }

    fn stage_contributions(
        &self,
        extension: &ExtensionManifest,
        scope: &mut EffectScope,
    ) -> Result<()> {
        for tool in &extension.contributes.tools {
            let effect = self.registry.register_tool(tool.clone())?;
            scope.add(effect.into_rollback());
        }
        for slot in &extension.contributes.ui_slots {
            let effect = self.registry.register_slot(slot.clone())?;
            scope.add(effect.into_rollback());
        }
        for hook in &extension.contributes.hooks {
            let effect = self.registry.register_hook(hook.clone())?;
            scope.add(effect.into_rollback());

            if let Some(bus) = &self.bus {
                let subscription = subscribe_noop(bus, hook)?;
                let bus = Arc::clone(bus);
                scope.add(Box::new(move || {
                    bus.unsubscribe(subscription);
                }));
            }
        }
        Ok(())
    }
}

fn contribution_counts(manifest: &PluginManifest) -> ContributionCounts {
    manifest
        .extension
        .as_ref()
        .map_or_else(ContributionCounts::default, |extension| {
            ContributionCounts {
                tools: extension.contributes.tools.len(),
                slots: extension.contributes.ui_slots.len(),
                hooks: extension.contributes.hooks.len(),
            }
        })
}

fn subscribe_noop(bus: &EventBus, hook: &HookContribution) -> Result<SubscriptionId> {
    let event = hook.event.as_str();
    let spec = bus
        .registry()
        .spec(event)
        .ok_or_else(|| PluginError::Invalid {
            diagnostics: vec![format!(
                "hook {:?} references unknown event kind {event:?}",
                hook.id
            )],
        })?;
    let mode = spec.mode;
    let handler = match mode {
        DispatchMode::Emit | DispatchMode::Parallel => Handler::observer(|_| Ok(())),
        DispatchMode::Waterfall | DispatchMode::Serial | DispatchMode::Bail => {
            Handler::middleware(|event, next| next.run(event))
        }
    };

    bus.on(event, mode, handler)
        .map_err(|error| PluginError::Invalid {
            diagnostics: vec![format!(
                "hook {:?} could not subscribe to event {event:?}: {error}",
                hook.id
            )],
        })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use pretty_assertions::assert_eq;
    use serde_json::{json, Value};
    use tempfile::TempDir;
    use witcode_plugin_api::ToolContribution;

    use super::*;

    fn plugin_manifest(plugin: &str) -> Value {
        json!({
            "name": plugin,
            "version": "0.1.0",
            "description": format!("{plugin} test plugin"),
            "extension": {
                "engines": { "witcode": "^0.1.0" },
                "activationEvents": ["onStartup"],
                "contributes": {
                    "tools": [{
                        "id": format!("{plugin}.echo"),
                        "name": format!("{plugin}_echo"),
                        "description": "Echo the provided text.",
                        "input_schema": { "type": "object" },
                        "output_safety": "exact",
                        "risk_level": "low",
                        "side_effect_scope": "none"
                    }],
                    "ui_slots": [{
                        "id": format!("{plugin}.sidebar"),
                        "slot": "main.sidebar",
                        "cardinality": "many",
                        "scope": "session"
                    }],
                    "hooks": [{ "id": format!("{plugin}.audit"), "event": "session/created" }]
                }
            }
        })
    }

    fn write_plugin(root: &Path, directory: &str, manifest: &Value) -> PathBuf {
        let plugin_dir = root.join(directory);
        fs::create_dir_all(&plugin_dir).expect("create plugin dir");
        fs::write(
            plugin_dir.join("plugin.json"),
            serde_json::to_string_pretty(manifest).expect("serialize manifest"),
        )
        .expect("write plugin.json");
        plugin_dir
    }

    fn manager_with_bus(bus: &Arc<EventBus>) -> PluginManager {
        PluginManager::new(
            super::super::manifest::host_version(),
            Some(Arc::clone(bus)),
        )
    }

    fn tool_contribution(id: &str, name: &str) -> ToolContribution {
        serde_json::from_value(json!({
            "id": id,
            "name": name,
            "description": "Pre-registered tool.",
            "input_schema": { "type": "object" },
            "output_safety": "exact",
            "risk_level": "low",
            "side_effect_scope": "none"
        }))
        .expect("valid tool contribution")
    }

    #[test]
    fn load_registers_contributions_and_unload_removes_them() {
        let temp = TempDir::new().expect("tempdir");
        let bus = Arc::new(EventBus::v1());
        let mut manager = manager_with_bus(&bus);
        let directory = write_plugin(temp.path(), "hello", &plugin_manifest("hello"));

        assert_eq!(bus.subscriber_count(), 0);
        let loaded = manager.load(&directory).expect("load");

        assert_eq!(loaded.name, "hello");
        assert_eq!(
            loaded.counts(),
            ContributionCounts {
                tools: 1,
                slots: 1,
                hooks: 1
            }
        );
        assert_eq!(
            manager.registry().counts(),
            ContributionCounts {
                tools: 1,
                slots: 1,
                hooks: 1
            }
        );
        assert!(manager.registry().tool("hello.echo").is_some());
        assert!(manager.registry().slot("hello.sidebar").is_some());
        assert!(manager.registry().hook("hello.audit").is_some());
        assert_eq!(bus.subscriber_count(), 1);
        assert_eq!(manager.list().len(), 1);
        assert!(manager.is_loaded("hello"));

        manager.unload("hello").expect("unload");
        assert_eq!(manager.registry().counts(), ContributionCounts::default());
        assert_eq!(bus.subscriber_count(), 0);
        assert!(manager.list().is_empty());
        assert!(!manager.is_loaded("hello"));
    }

    #[test]
    fn ten_load_unload_cycles_return_to_baseline() {
        let temp = TempDir::new().expect("tempdir");
        let bus = Arc::new(EventBus::v1());
        let mut manager = manager_with_bus(&bus);
        let directory = write_plugin(temp.path(), "hello", &plugin_manifest("hello"));

        for round in 0..10 {
            assert_eq!(
                bus.subscriber_count(),
                0,
                "round {round} baseline subscribers"
            );
            assert_eq!(
                manager.registry().counts(),
                ContributionCounts::default(),
                "round {round} baseline contributions"
            );

            manager.load(&directory).expect("load");
            assert_eq!(
                manager.registry().counts(),
                ContributionCounts {
                    tools: 1,
                    slots: 1,
                    hooks: 1
                },
                "round {round} after load"
            );
            assert_eq!(
                bus.subscriber_count(),
                1,
                "round {round} after load subscribers"
            );

            manager.unload("hello").expect("unload");
            assert_eq!(
                manager.registry().counts(),
                ContributionCounts::default(),
                "round {round} after unload"
            );
            assert_eq!(
                bus.subscriber_count(),
                0,
                "round {round} after unload subscribers"
            );
        }
    }

    #[test]
    fn duplicate_registration_rolls_back_second_plugin_only() {
        let temp = TempDir::new().expect("tempdir");
        let bus = Arc::new(EventBus::v1());
        let mut manager = manager_with_bus(&bus);
        let alpha = write_plugin(temp.path(), "alpha", &plugin_manifest("alpha"));

        manager.load(&alpha).expect("load alpha");

        // 预置一个 beta.echo 贡献，模拟另一个已存在的注册（跨插件冲突）。
        let injected = manager
            .registry()
            .register_tool(tool_contribution("beta.echo", "injected_echo"))
            .expect("inject conflicting tool");
        assert_eq!(
            manager.registry().counts(),
            ContributionCounts {
                tools: 2,
                slots: 1,
                hooks: 1
            }
        );

        // beta 先注册一个不冲突的工具，再撞上 beta.echo，验证前者被回卷。
        let mut beta_manifest = plugin_manifest("beta");
        beta_manifest["extension"]["contributes"]["tools"] = json!([
            {
                "id": "beta.fine",
                "name": "beta_fine",
                "description": "Registers before the conflict.",
                "input_schema": { "type": "object" },
                "output_safety": "exact",
                "risk_level": "low",
                "side_effect_scope": "none"
            },
            {
                "id": "beta.echo",
                "name": "beta_echo",
                "description": "Conflicts with the injected tool.",
                "input_schema": { "type": "object" },
                "output_safety": "exact",
                "risk_level": "low",
                "side_effect_scope": "none"
            }
        ]);
        let beta = write_plugin(temp.path(), "beta", &beta_manifest);

        let error = manager
            .load(&beta)
            .expect_err("duplicate tool id must fail");
        assert_eq!(
            error,
            PluginError::DuplicateContribution {
                kind: "tool".to_owned(),
                id: "beta.echo".to_owned()
            }
        );

        // beta 的其余贡献全部回卷；alpha 与预置贡献保持原样。
        assert_eq!(
            manager.registry().counts(),
            ContributionCounts {
                tools: 2,
                slots: 1,
                hooks: 1
            }
        );
        assert!(manager.registry().tool("beta.fine").is_none());
        assert!(manager.registry().tool("beta.echo").is_some());
        assert!(manager.registry().tool("alpha.echo").is_some());
        assert!(!manager.is_loaded("beta"));
        assert!(manager.is_loaded("alpha"));
        assert_eq!(bus.subscriber_count(), 1, "only alpha hook is subscribed");

        injected.rollback();
        manager.unload("alpha").expect("unload alpha");
        assert!(manager.registry().is_empty());
        assert_eq!(bus.subscriber_count(), 0);
    }

    #[test]
    fn load_twice_and_unload_unknown_are_rejected() {
        let temp = TempDir::new().expect("tempdir");
        let mut manager = PluginManager::new(super::super::manifest::host_version(), None);
        let directory = write_plugin(temp.path(), "hello", &plugin_manifest("hello"));

        manager.load(&directory).expect("first load");
        let error = manager.load(&directory).expect_err("second load must fail");
        assert_eq!(
            error,
            PluginError::AlreadyLoaded {
                plugin_id: "hello".to_owned()
            }
        );

        let error = manager
            .unload("missing")
            .expect_err("unloading unknown plugin must fail");
        assert_eq!(
            error,
            PluginError::NotLoaded {
                plugin_id: "missing".to_owned()
            }
        );

        manager.unload("hello").expect("unload");
        let error = manager
            .unload("hello")
            .expect_err("second unload must fail");
        assert_eq!(
            error,
            PluginError::NotLoaded {
                plugin_id: "hello".to_owned()
            }
        );
    }

    #[test]
    fn without_bus_hooks_are_registered_but_not_subscribed() {
        let temp = TempDir::new().expect("tempdir");
        let mut manager = PluginManager::new(super::super::manifest::host_version(), None);
        let directory = write_plugin(temp.path(), "hello", &plugin_manifest("hello"));

        manager.load(&directory).expect("load without bus");
        assert_eq!(
            manager.registry().counts(),
            ContributionCounts {
                tools: 1,
                slots: 1,
                hooks: 1
            }
        );

        manager.unload("hello").expect("unload");
        assert!(manager.registry().is_empty());
    }

    #[test]
    fn unknown_hook_event_rolls_back_whole_plugin() {
        let temp = TempDir::new().expect("tempdir");
        let bus = Arc::new(EventBus::v1());
        let mut manager = manager_with_bus(&bus);
        let mut manifest = plugin_manifest("hello");
        manifest["extension"]["contributes"]["hooks"][0]["event"] = json!("not/registered");
        let directory = write_plugin(temp.path(), "hello", &manifest);

        let error = manager
            .load(&directory)
            .expect_err("unknown hook event must fail");
        assert!(matches!(error, PluginError::Invalid { .. }));
        assert!(
            manager.registry().is_empty(),
            "tool and slot effects rolled back"
        );
        assert_eq!(bus.subscriber_count(), 0);
        assert!(!manager.is_loaded("hello"));
    }

    #[test]
    fn loader_rechecks_activation_events_fail_closed() {
        let manager = PluginManager::new(super::super::manifest::host_version(), None);
        let mut manifest = plugin_manifest("hello");
        manifest["extension"]["activationEvents"] = json!([]);
        let empty: PluginManifest = serde_json::from_value(manifest.clone()).expect("manifest");
        assert!(manager.check_activation_events(&empty).is_ok());

        manifest["extension"]["activationEvents"] = json!(["onStartup"]);
        let startup: PluginManifest = serde_json::from_value(manifest.clone()).expect("manifest");
        assert!(manager.check_activation_events(&startup).is_ok());

        manifest["extension"]["activationEvents"] = json!(["onCommand"]);
        let unsupported: PluginManifest = serde_json::from_value(manifest).expect("manifest");
        assert_eq!(
            manager
                .check_activation_events(&unsupported)
                .expect_err("onCommand must be rejected"),
            PluginError::UnsupportedActivationEvent {
                event: "onCommand".to_owned()
            }
        );
    }

    #[test]
    fn directory_name_must_match_manifest_name() {
        let temp = TempDir::new().expect("tempdir");
        let mut manager = PluginManager::new(super::super::manifest::host_version(), None);
        let directory = write_plugin(temp.path(), "wrong-dir", &plugin_manifest("hello"));

        let error = manager
            .load(&directory)
            .expect_err("directory mismatch must fail");
        assert!(matches!(error, PluginError::Invalid { .. }));
        assert!(manager.registry().is_empty());
    }

    #[test]
    fn discover_finds_only_directories_with_manifest() {
        let temp = TempDir::new().expect("tempdir");
        write_plugin(temp.path(), "zeta", &plugin_manifest("zeta"));
        write_plugin(temp.path(), "alpha", &plugin_manifest("alpha"));
        fs::create_dir_all(temp.path().join("empty-dir")).expect("empty dir");
        fs::write(temp.path().join("README.md"), "not a plugin").expect("readme");

        let manager = PluginManager::new(super::super::manifest::host_version(), None);
        let candidates = manager.discover(temp.path()).expect("discover");
        assert_eq!(
            candidates
                .iter()
                .map(|candidate| candidate.name.as_str())
                .collect::<Vec<_>>(),
            vec!["alpha", "zeta"]
        );
        assert!(candidates
            .iter()
            .all(|candidate| candidate.manifest_path.is_file()));

        let missing = manager
            .discover(&temp.path().join("does-not-exist"))
            .expect("missing root is empty");
        assert!(missing.is_empty());
    }
}
