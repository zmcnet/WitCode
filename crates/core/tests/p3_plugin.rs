//! P3-C：`plugins/hello` 声明式插件的加载/卸载集成测试。
//!
//! 测试只通过公开 API（`PluginManager` / `ContributionRegistry` / `EventBus`）
//! 观察行为，不触碰核心实现。所有路径都由 `CARGO_MANIFEST_DIR` 推导为绝对
//! 路径，因此测试进程的当前工作目录不影响结果。
//!
//! 契约来源：`data/decisions/0003-p3-plugin-v0-contract.md` §2、§5、§8。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{json, Value};
use tempfile::TempDir;
use witcode_core::events::EventBus;
use witcode_core::plugin::error::PluginError;
use witcode_core::plugin::loader::PluginManager;
use witcode_core::plugin::manifest::host_version;
use witcode_core::plugin::registry::ContributionCounts;

const PLUGIN_ID: &str = "hello";
const TOOL_ID: &str = "hello.echo";
const TOOL_NAME: &str = "hello_echo";
const SLOT_ID: &str = "hello.sidebar";
const HOOK_ID: &str = "hello.audit";

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

/// `crates/core` 的上两级即仓库根；不使用当前工作目录。
fn repo_root() -> PathBuf {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/core must be two levels below the repository root")
        .to_path_buf()
}

fn hello_plugin_dir() -> PathBuf {
    repo_root().join("plugins").join(PLUGIN_ID)
}

fn manager() -> PluginManager {
    PluginManager::new(host_version(), None)
}

fn manager_with_bus(bus: &Arc<EventBus>) -> PluginManager {
    PluginManager::new(host_version(), Some(Arc::clone(bus)))
}

fn counts(manager: &PluginManager) -> ContributionCounts {
    manager.registry().counts()
}

fn assert_counts(manager: &PluginManager, expected: ContributionCounts, context: &str) {
    assert_eq!(counts(manager), expected, "registry counts {context}");
}

fn echo_tool(id: &str, name: &str) -> Value {
    json!({
        "id": id,
        "name": name,
        "description": "Echo the provided text.",
        "input_schema": { "type": "object" },
        "output_safety": "exact",
        "risk_level": "low",
        "side_effect_scope": "none"
    })
}

/// 在临时目录写一个结构合法的 `other` 插件：目录名 = 清单 name。
fn write_other_plugin(root: &Path, tools: Value) -> PathBuf {
    let plugin_dir = root.join("other");
    fs::create_dir_all(&plugin_dir).expect("create other plugin directory");
    let manifest = json!({
        "name": "other",
        "version": "0.1.0",
        "description": "Temporary plugin for rollback tests.",
        "extension": {
            "engines": { "witcode": "^0.1.0" },
            "activationEvents": ["onStartup"],
            "grants": [],
            "contributes": {
                "tools": tools,
                "ui_slots": [{
                    "id": "other.sidebar",
                    "slot": "main.sidebar",
                    "cardinality": "many",
                    "scope": "session"
                }],
                "hooks": [{ "id": "other.audit", "event": "session/created" }]
            }
        }
    });
    fs::write(
        plugin_dir.join("plugin.json"),
        serde_json::to_vec_pretty(&manifest).expect("serialize other manifest"),
    )
    .expect("write other plugin.json");
    plugin_dir
}

// ---------------------------------------------------------------------------
// happy path
// ---------------------------------------------------------------------------

#[test]
fn hello_manifest_loads_exactly_the_declared_contributions() {
    let plugin_dir = hello_plugin_dir();
    assert!(
        plugin_dir.is_absolute(),
        "plugin path must not depend on the current working directory"
    );

    let mut manager = manager();
    let loaded = manager.load(&plugin_dir).expect("load plugins/hello");

    assert_eq!(loaded.id(), PLUGIN_ID);
    assert_eq!(loaded.version, "0.1.0");
    assert_eq!(loaded.counts().total(), 3);
    assert_eq!(manager.loaded_count(), 1);
    assert!(manager.is_loaded(PLUGIN_ID));

    let expected = ContributionCounts {
        tools: 1,
        slots: 1,
        hooks: 1,
    };
    assert_counts(&manager, expected, "after loading hello");

    let tool = manager
        .registry()
        .tool(TOOL_ID)
        .expect("hello.echo must be registered");
    assert_eq!(tool.name, TOOL_NAME);
    assert_eq!(tool.input_schema, json!({ "type": "object" }));
    assert_eq!(tool.output_safety, "exact");
    assert_eq!(tool.risk_level, "low");
    assert_eq!(tool.side_effect_scope, "none");
    assert_eq!(
        manager.registry().tool_by_name(TOOL_NAME),
        Some(tool),
        "model-visible tool name must resolve to hello.echo"
    );

    let slot = manager
        .registry()
        .slot(SLOT_ID)
        .expect("hello.sidebar must be registered");
    assert_eq!(slot.slot, "main.sidebar");
    assert_eq!(slot.cardinality, "many");
    assert_eq!(slot.scope, "session");

    let hook = manager
        .registry()
        .hook(HOOK_ID)
        .expect("hello.audit must be registered");
    assert_eq!(hook.event, "session/created");

    let listed = manager.list();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id(), PLUGIN_ID);
}

// ---------------------------------------------------------------------------
// 10 次装载/卸载无残留
// ---------------------------------------------------------------------------

#[test]
fn ten_load_unload_cycles_leave_no_registry_or_bus_residue() {
    let bus = Arc::new(EventBus::v1());
    let baseline_subscribers = bus.subscriber_count();
    let mut manager = manager_with_bus(&bus);

    let empty = ContributionCounts::default();
    let one_hook = ContributionCounts {
        tools: 1,
        slots: 1,
        hooks: 1,
    };

    for round in 1..=10 {
        let loaded = manager
            .load(&hello_plugin_dir())
            .unwrap_or_else(|error| panic!("load round {round} failed: {error}"));
        assert_eq!(loaded.counts(), one_hook, "round {round}: summary counts");
        assert_counts(&manager, one_hook, &format!("round {round}: after load"));
        assert_eq!(
            bus.subscriber_count(),
            baseline_subscribers + 1,
            "round {round}: hook subscription must be active while loaded"
        );

        manager
            .unload(PLUGIN_ID)
            .unwrap_or_else(|error| panic!("unload round {round} failed: {error}"));

        assert_counts(&manager, empty, &format!("round {round}: after unload"));
        assert_eq!(
            bus.subscriber_count(),
            baseline_subscribers,
            "round {round}: hook subscription must be rolled back"
        );
        assert!(!manager.is_loaded(PLUGIN_ID), "round {round}: still loaded");
        assert!(manager.list().is_empty(), "round {round}: list not empty");
        assert!(
            manager.registry().tool(TOOL_ID).is_none()
                && manager.registry().slot(SLOT_ID).is_none()
                && manager.registry().hook(HOOK_ID).is_none(),
            "round {round}: contribution ids still resolvable"
        );
    }

    assert_eq!(baseline_subscribers, 0, "fixture baseline assumption");
}

// ---------------------------------------------------------------------------
// 重复加载 / 卸载未加载
// ---------------------------------------------------------------------------

#[test]
fn loading_an_already_loaded_plugin_is_rejected_without_side_effects() {
    let mut manager = manager();
    manager.load(&hello_plugin_dir()).expect("first load");

    let error = manager
        .load(&hello_plugin_dir())
        .expect_err("second load must fail");

    assert_eq!(
        error,
        PluginError::AlreadyLoaded {
            plugin_id: PLUGIN_ID.to_owned()
        }
    );
    assert_counts(
        &manager,
        ContributionCounts {
            tools: 1,
            slots: 1,
            hooks: 1,
        },
        "after rejected duplicate load",
    );
    assert_eq!(manager.loaded_count(), 1);
}

#[test]
fn unloading_a_plugin_that_is_not_loaded_is_rejected() {
    let mut manager = manager();

    let error = manager
        .unload(PLUGIN_ID)
        .expect_err("unload before load must fail");
    assert_eq!(
        error,
        PluginError::NotLoaded {
            plugin_id: PLUGIN_ID.to_owned()
        }
    );
    assert_counts(&manager, ContributionCounts::default(), "never loaded");

    manager.load(&hello_plugin_dir()).expect("load");
    manager.unload(PLUGIN_ID).expect("first unload");

    let error = manager
        .unload(PLUGIN_ID)
        .expect_err("second unload must fail");
    assert_eq!(
        error,
        PluginError::NotLoaded {
            plugin_id: PLUGIN_ID.to_owned()
        }
    );
    assert_counts(
        &manager,
        ContributionCounts::default(),
        "after clean unload",
    );
}

// ---------------------------------------------------------------------------
// 贡献冲突：原子回卷，hello 不受影响
// ---------------------------------------------------------------------------

#[test]
fn conflicting_tool_name_rolls_back_second_plugin_and_keeps_hello_intact() {
    let temp = TempDir::new().expect("tempdir");
    let bus = Arc::new(EventBus::v1());
    let baseline_subscribers = bus.subscriber_count();
    let mut manager = manager_with_bus(&bus);

    manager.load(&hello_plugin_dir()).expect("load hello");
    let hello_tool = manager
        .registry()
        .tool(TOOL_ID)
        .expect("hello tool registered");
    let subscribers_after_hello = bus.subscriber_count();
    assert_eq!(subscribers_after_hello, baseline_subscribers + 1);

    // 第一个工具 `other.ok` 合法且唯一；第二个工具复用 hello 的模型可见名，
    // 注册到一半失败，EffectScope 必须把 `other.ok` 一并回卷。
    let other_dir = write_other_plugin(
        temp.path(),
        json!([
            echo_tool("other.ok", "other_ok"),
            echo_tool("other.echo", TOOL_NAME)
        ]),
    );

    let error = manager
        .load(&other_dir)
        .expect_err("tool name conflict must fail the load");

    match &error {
        PluginError::DuplicateContribution { kind, id } => {
            assert_eq!(kind, "tool_name", "conflict kind");
            assert_eq!(id, TOOL_ID, "conflict reports the already-registered tool");
        }
        other => panic!("expected DuplicateContribution, got {other:?}"),
    }

    // 第二个插件整体回卷：其部分注册的第一个工具也不能残留。
    assert!(!manager.is_loaded("other"));
    assert_eq!(manager.loaded_count(), 1);
    assert!(manager.is_loaded(PLUGIN_ID));
    assert_eq!(manager.list().len(), 1);
    assert_eq!(manager.list()[0].id(), PLUGIN_ID);

    // hello 的注册状态与总线订阅保持不变。
    assert_counts(
        &manager,
        ContributionCounts {
            tools: 1,
            slots: 1,
            hooks: 1,
        },
        "after failed conflicting load",
    );
    assert_eq!(manager.registry().tool(TOOL_ID), Some(hello_tool));
    assert!(manager.registry().tool("other.ok").is_none());
    assert!(manager.registry().tool("other.echo").is_none());
    assert!(manager.registry().tool_by_name("other_ok").is_none());
    assert!(manager.registry().slot("other.sidebar").is_none());
    assert!(manager.registry().hook("other.audit").is_none());
    assert_eq!(
        bus.subscriber_count(),
        subscribers_after_hello,
        "failed load must not leak subscriptions"
    );
}

#[test]
fn duplicate_contribution_id_inside_one_plugin_is_rejected_without_residue() {
    let temp = TempDir::new().expect("tempdir");
    let mut manager = manager();

    let other_dir = write_other_plugin(
        temp.path(),
        json!([
            echo_tool("other.echo", "other_echo"),
            echo_tool("other.echo", "other_echo_duplicate")
        ]),
    );

    let error = manager
        .load(&other_dir)
        .expect_err("duplicate tool id must fail the load");
    assert_eq!(
        error,
        PluginError::DuplicateContribution {
            kind: "tool".to_owned(),
            id: "other.echo".to_owned()
        }
    );

    assert_counts(
        &manager,
        ContributionCounts::default(),
        "after rejected duplicate-id manifest",
    );
    assert!(manager.list().is_empty());
    assert!(!manager.is_loaded("other"));
}
