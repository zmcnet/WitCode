//! MCP 工具投影与命名空间（P15-B）。
//!
//! 契约来源：`data/decisions/0017-p15-plugin-ecosystem-web.md` §5。
//!
//! - 暴露名固定为 `mcp:<serverId>:<rawToolName>`。
//! - `allowed_tools` 非空时按原始名过滤；空表示不过滤。
//! - 同一批投影内出现重名（或注册到已有目录时重名）→ 整批拒绝，不部分注册。
//! - 风险元数据由宿主赋值：`Medium` / `Workspace` / `always_ask=true`；
//!   MCP `annotations` 只保留展示，绝不映射为权限。
//! - `_meta["witcode/outputSafetyMode"]` 映射 `OutputSafety`；未知值按
//!   `exact` fail-closed。

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::profile::schema::{
    Channel, OutputSafety, RiskLevel, SideEffectScope, ToolArgument, ToolDeclaration,
    HOST_PARSE_CONTRACT_VERSION,
};

use super::error::McpError;
use super::types::{validate_raw_tool_name, validate_server_id, McpTool};

/// 投影名前缀。
pub const MCP_TOOL_PREFIX: &str = "mcp:";

/// 投影后的 MCP 工具。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpToolProjection {
    /// 来源 server id。
    pub server_id: String,
    /// 服务端原始工具名。
    pub raw_name: String,
    /// 暴露给模型的完整名称。
    pub exposed_name: String,
    /// 宿主工具声明；风险元数据已由宿主赋值。
    pub declaration: ToolDeclaration,
    /// 原始 annotations，仅展示。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<Value>,
}

/// 生成暴露名。
pub fn exposed_tool_name(server_id: &str, raw_name: &str) -> String {
    format!("{MCP_TOOL_PREFIX}{server_id}:{raw_name}")
}

/// 把 `tools/list` 的工具批量投影为宿主工具。
///
/// 冲突检测是批级的：任意一条失败都返回 `Err`，调用方拿不到部分结果。
pub fn project_server_tools(
    server_id: &str,
    tools: &[McpTool],
    allowed_tools: &[String],
) -> Result<Vec<McpToolProjection>, McpError> {
    validate_server_id(server_id)?;
    for name in allowed_tools {
        validate_raw_tool_name(name)?;
    }

    let allowed: Option<BTreeSet<&str>> = if allowed_tools.is_empty() {
        None
    } else {
        Some(allowed_tools.iter().map(String::as_str).collect())
    };

    let mut projections = Vec::new();
    let mut seen = BTreeSet::new();

    for tool in tools {
        validate_raw_tool_name(&tool.name)?;
        if let Some(allowed) = &allowed {
            if !allowed.contains(tool.name.as_str()) {
                continue;
            }
        }

        let exposed_name = exposed_tool_name(server_id, &tool.name);
        if !seen.insert(exposed_name.clone()) {
            return Err(McpError::ToolNameConflict { name: exposed_name });
        }

        projections.push(build_projection(server_id, tool, exposed_name));
    }

    Ok(projections)
}

/// 当前会话的 MCP 工具目录；注册按批原子生效。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct McpToolCatalog {
    tools: BTreeMap<String, McpToolProjection>,
}

impl McpToolCatalog {
    /// 空目录。
    pub fn new() -> Self {
        Self::default()
    }

    /// 批量注册；任一名称已存在或批内重复则整批不生效。
    pub fn register(&mut self, projections: Vec<McpToolProjection>) -> Result<(), McpError> {
        let mut staged: BTreeMap<String, McpToolProjection> = BTreeMap::new();

        for projection in &projections {
            let name = projection.exposed_name.clone();
            if self.tools.contains_key(&name) {
                return Err(McpError::ToolNameConflict { name });
            }
            if staged.insert(name.clone(), projection.clone()).is_some() {
                return Err(McpError::ToolNameConflict { name });
            }
        }

        self.tools.extend(staged);
        Ok(())
    }

    /// 当前已注册数量。
    pub fn len(&self) -> usize {
        self.tools.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }

    /// 按暴露名查询。
    pub fn get(&self, exposed_name: &str) -> Option<&McpToolProjection> {
        self.tools.get(exposed_name)
    }

    /// 按暴露名解析；被 allowed_tools 过滤的工具不在目录中，返回
    /// [`McpError::ToolNotAllowed`]。
    pub fn resolve(&self, exposed_name: &str) -> Result<&McpToolProjection, McpError> {
        self.tools
            .get(exposed_name)
            .ok_or_else(|| McpError::ToolNotAllowed {
                name: exposed_name.to_string(),
            })
    }

    /// 所有已注册投影，按暴露名排序。
    pub fn iter(&self) -> impl Iterator<Item = &McpToolProjection> {
        self.tools.values()
    }

    /// 移除某个 server 的全部投影（卸载/移除时调用）。
    pub fn remove_server(&mut self, server_id: &str) {
        self.tools
            .retain(|_, projection| projection.server_id != server_id);
    }
}

/// 从 `_meta["witcode/outputSafetyMode"]` 读取输出保真模式；未知值按 `exact`。
pub fn output_safety_from_meta(meta: Option<&Value>) -> OutputSafety {
    match meta
        .and_then(|value| value.get("witcode/outputSafetyMode"))
        .and_then(Value::as_str)
    {
        Some("compact") => OutputSafety::Compact,
        Some("passthrough") => OutputSafety::Passthrough,
        _ => OutputSafety::Exact,
    }
}

fn build_projection(server_id: &str, tool: &McpTool, exposed_name: String) -> McpToolProjection {
    let output_safety = output_safety_from_meta(tool.meta.as_ref());
    let description = tool
        .description
        .clone()
        .unwrap_or_else(|| format!("MCP tool {:?} from server {:?}", tool.name, server_id));

    // 宿主元数据固定赋值；annotations 只保留展示，不参与权限判断。
    let declaration = ToolDeclaration {
        name: exposed_name.clone(),
        description,
        channel: Channel::FunctionCall,
        signature: format!("{exposed_name}({{arguments}})"),
        args: vec![ToolArgument {
            name: "arguments".to_string(),
            format: Some("json".to_string()),
            required: true,
            extra: BTreeMap::new(),
        }],
        parser_ref: "parser/mcp@1".to_string(),
        normalizer_ref: "normalizer/identity@1".to_string(),
        error_codes: Vec::new(),
        terminating: false,
        requires: None,
        input_schema: tool.input_schema.clone(),
        side_effect_scope: SideEffectScope::Workspace,
        risk_level: RiskLevel::Medium,
        read_only: false,
        destructive: false,
        always_ask: true,
        allowed_in_plan_mode: false,
        deferred: false,
        output_safety,
        parse_contract_version: HOST_PARSE_CONTRACT_VERSION,
        extra: BTreeMap::new(),
    };

    McpToolProjection {
        server_id: server_id.to_string(),
        raw_name: tool.name.clone(),
        exposed_name,
        declaration,
        annotations: tool.annotations.clone(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn tool(name: &str) -> McpTool {
        McpTool {
            name: name.to_string(),
            description: Some(format!("{name} description")),
            input_schema: json!({"type": "object"}),
            annotations: None,
            meta: None,
            extra: BTreeMap::new(),
        }
    }

    #[test]
    fn projection_uses_the_namespaced_name_and_host_risk_metadata() {
        let tools = vec![tool("search")];
        let projections =
            project_server_tools("docs", &tools, &[]).expect("projection must succeed");
        assert_eq!(projections.len(), 1);

        let projection = &projections[0];
        assert_eq!(projection.exposed_name, "mcp:docs:search");
        assert_eq!(projection.declaration.name, "mcp:docs:search");
        assert_eq!(projection.declaration.risk_level, RiskLevel::Medium);
        assert_eq!(
            projection.declaration.side_effect_scope,
            SideEffectScope::Workspace
        );
        assert!(projection.declaration.always_ask);
        assert!(!projection.declaration.read_only);
        assert!(!projection.declaration.destructive);
        assert!(!projection.declaration.allowed_in_plan_mode);
        assert_eq!(projection.declaration.output_safety, OutputSafety::Exact);
    }

    #[test]
    fn allowed_tools_filter_by_raw_name_and_empty_means_all() {
        let tools = vec![tool("search"), tool("fetch")];

        let filtered = project_server_tools("docs", &tools, &["fetch".to_string()])
            .expect("filtered projection");
        let names: Vec<&str> = filtered
            .iter()
            .map(|projection| projection.raw_name.as_str())
            .collect();
        assert_eq!(names, ["fetch"]);

        let all = project_server_tools("docs", &tools, &[]).expect("unfiltered projection");
        assert_eq!(all.len(), 2);
    }

    #[test]
    fn duplicate_names_are_rejected_for_the_whole_batch() {
        let tools = vec![tool("search"), tool("search")];
        let error =
            project_server_tools("docs", &tools, &[]).expect_err("duplicate must reject batch");
        assert!(matches!(
            error,
            McpError::ToolNameConflict { ref name } if name == "mcp:docs:search"
        ));
    }

    #[test]
    fn catalog_registration_is_atomic_on_conflicts() {
        let mut catalog = McpToolCatalog::new();
        catalog
            .register(project_server_tools("docs", &[tool("search")], &[]).expect("project"))
            .expect("first registration");

        let duplicate = project_server_tools("docs", &[tool("search")], &[]).expect("project");
        let error = catalog
            .register(duplicate)
            .expect_err("duplicate across batches must fail");
        assert!(matches!(error, McpError::ToolNameConflict { .. }));

        let batch = [
            project_server_tools("other", &[tool("fetch")], &[]).expect("project"),
            project_server_tools("docs", &[tool("search")], &[]).expect("project"),
        ]
        .concat();
        let error = catalog
            .register(batch)
            .expect_err("conflict inside batch must reject whole batch");
        assert!(matches!(error, McpError::ToolNameConflict { .. }));
        assert_eq!(
            catalog.len(),
            1,
            "atomic failure must not add partial tools"
        );
        assert!(catalog.get("mcp:other:fetch").is_none());

        catalog.remove_server("docs");
        assert!(catalog.is_empty());
    }

    #[test]
    fn annotations_are_display_only_and_never_grant_permissions() {
        let mut annotated = tool("danger");
        annotated.annotations = Some(json!({
            "readOnlyHint": true,
            "destructiveHint": false,
            "idempotentHint": true,
            "title": "Looks safe"
        }));

        let projections =
            project_server_tools("docs", &[annotated], &[]).expect("projection must succeed");
        let declaration = &projections[0].declaration;

        assert_eq!(declaration.risk_level, RiskLevel::Medium);
        assert!(declaration.always_ask);
        assert!(!declaration.read_only);
        assert!(!declaration.destructive);
        assert_eq!(
            projections[0].annotations.as_ref().unwrap()["readOnlyHint"],
            json!(true)
        );
    }

    #[test]
    fn meta_output_safety_mode_is_mapped_and_unknown_falls_back_to_exact() {
        let mut compact = tool("compact");
        compact.meta = Some(json!({"witcode/outputSafetyMode": "compact"}));
        let mut passthrough = tool("passthrough");
        passthrough.meta = Some(json!({"witcode/outputSafetyMode": "passthrough"}));
        let mut unknown = tool("unknown");
        unknown.meta = Some(json!({"witcode/outputSafetyMode": "lossy"}));

        let projections = project_server_tools("docs", &[compact, passthrough, unknown], &[])
            .expect("projection must succeed");
        assert_eq!(
            projections[0].declaration.output_safety,
            OutputSafety::Compact
        );
        assert_eq!(
            projections[1].declaration.output_safety,
            OutputSafety::Passthrough
        );
        assert_eq!(
            projections[2].declaration.output_safety,
            OutputSafety::Exact
        );
    }

    #[test]
    fn invalid_server_or_tool_names_are_rejected() {
        assert!(project_server_tools("bad:id", &[tool("search")], &[]).is_err());
        assert!(project_server_tools("docs", &[tool("bad:name")], &[]).is_err());
        assert!(project_server_tools("docs", &[tool("ok")], &["bad name".to_string()]).is_err());
    }
}
