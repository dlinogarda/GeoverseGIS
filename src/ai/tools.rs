//! The tools the assistant may call, and the approval gate in front of them.
//!
//! Two rules shape this module.
//!
//! First, **reading is free, writing is not**. Listing layers or describing a
//! raster changes nothing and is answered immediately; anything that writes a
//! file, loads data, or alters the project waits for the user to approve that
//! specific call with its arguments visible. A model that has misread the
//! question should cost a click, not a file.
//!
//! Second, **the gate is here, not in the prompt**. Asking a model nicely to
//! confirm before destructive work is a request, not a control. The approval
//! state machine below cannot be talked out of its decision, because the
//! model never sees it.

use std::path::PathBuf;

use crate::tools as gis;

/// How dangerous a call is, which decides whether it needs approval.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Risk {
    /// Reads program state. Runs immediately.
    Read,
    /// Changes the view. Cheap, reversible, runs immediately.
    View,
    /// Writes a file or alters the project. Needs approval.
    Write,
}

/// One callable tool, as advertised to the model.
pub struct AiTool {
    pub name: &'static str,
    pub risk: Risk,
    pub description: &'static str,
    /// JSON Schema for the arguments, as a literal.
    pub schema: &'static str,
}

/// The catalogue.
///
/// Deliberately small. A model given forty near-identical tools picks badly;
/// `run_geoprocessing` covers the whole toolbox through one parameterised
/// call, with the tool id validated on this side.
pub const AI_TOOLS: &[AiTool] = &[
    AiTool {
        name: "list_layers",
        risk: Risk::Read,
        description: "List the layers in the project with their id, name, type, \
                      CRS, feature or band count, and extent.",
        schema: r#"{"type":"object","properties":{},"additionalProperties":false}"#,
    },
    AiTool {
        name: "describe_layer",
        risk: Risk::Read,
        description: "Full detail for one layer: band table or attribute schema, \
                      resolution, no-data, and any satellite product metadata.",
        schema: r#"{"type":"object","properties":{
            "layer_id":{"type":"integer","description":"id from list_layers"}},
            "required":["layer_id"],"additionalProperties":false}"#,
    },
    AiTool {
        name: "list_geoprocessing_tools",
        risk: Risk::Read,
        description: "List the geoprocessing algorithms available, with the \
                      parameters each accepts.",
        schema: r#"{"type":"object","properties":{},"additionalProperties":false}"#,
    },
    AiTool {
        name: "project_status",
        risk: Risk::Read,
        description: "The project CRS, the current map extent, and which external \
                      components (GDAL, Python, GEOS, R) are available.",
        schema: r#"{"type":"object","properties":{},"additionalProperties":false}"#,
    },
    AiTool {
        name: "zoom_to_layer",
        risk: Risk::View,
        description: "Zoom the map to a layer's extent.",
        schema: r#"{"type":"object","properties":{
            "layer_id":{"type":"integer"}},
            "required":["layer_id"],"additionalProperties":false}"#,
    },
    AiTool {
        name: "set_layer_visibility",
        risk: Risk::View,
        description: "Show or hide a layer.",
        schema: r#"{"type":"object","properties":{
            "layer_id":{"type":"integer"},"visible":{"type":"boolean"}},
            "required":["layer_id","visible"],"additionalProperties":false}"#,
    },
    AiTool {
        name: "add_layer",
        risk: Risk::Write,
        description: "Open a raster or vector file from disk and add it as a layer.",
        schema: r#"{"type":"object","properties":{
            "path":{"type":"string","description":"absolute path to the file"}},
            "required":["path"],"additionalProperties":false}"#,
    },
    AiTool {
        name: "set_project_crs",
        risk: Risk::Write,
        description: "Change the project CRS. Every layer is re-read in it, which \
                      takes as long as loading them did.",
        schema: r#"{"type":"object","properties":{
            "crs":{"type":"string","description":"e.g. EPSG:32748"}},
            "required":["crs"],"additionalProperties":false}"#,
    },
    AiTool {
        name: "run_geoprocessing",
        risk: Risk::Write,
        description: "Run one of the geoprocessing tools on a layer and add the \
                      result. Call list_geoprocessing_tools first to see the ids \
                      and parameters.",
        schema: r#"{"type":"object","properties":{
            "tool_id":{"type":"string","description":"id from list_geoprocessing_tools"},
            "layer_id":{"type":"integer","description":"required for tools that process a loaded layer; omit for CSV-to-layer"},
            "output_path":{"type":"string","description":"optional absolute save path; omit for a temporary result loaded into Layers"},
            "parameters":{"type":"object","description":"tool-specific, e.g. {\"buffer_distance\":500,\"buffer_unit\":\"meters\"}"}},
            "required":["tool_id"],"additionalProperties":false}"#,
    },
    AiTool {
        name: "run_console",
        risk: Risk::Write,
        description: "Run code in the Rust, Python or R console. The code can print \
                      the handoff marker to put a result on the map. Use this for \
                      anything the geoprocessing tools do not cover.",
        schema: r#"{"type":"object","properties":{
            "language":{"type":"string","enum":["rust","python","r"]},
            "code":{"type":"string"}},
            "required":["language","code"],"additionalProperties":false}"#,
    },
];

pub fn find(name: &str) -> Option<&'static AiTool> {
    AI_TOOLS.iter().find(|t| t.name == name)
}

/// A call the model asked for.
#[derive(Clone, Debug)]
pub struct ToolCall {
    /// Provider-assigned id, echoed back with the result.
    pub id: String,
    pub name: String,
    /// Arguments as JSON.
    pub arguments: serde_json::Value,
}

impl ToolCall {
    pub fn risk(&self) -> Risk {
        find(&self.name).map(|t| t.risk).unwrap_or(Risk::Write)
    }

    /// Does this call need the user to approve it first?
    ///
    /// An unknown name counts as a write. A model inventing a tool should not
    /// get the benefit of the doubt.
    pub fn needs_approval(&self) -> bool {
        self.risk() == Risk::Write
    }

    pub fn str_arg(&self, key: &str) -> Option<&str> {
        self.arguments.get(key).and_then(|v| v.as_str())
    }

    pub fn int_arg(&self, key: &str) -> Option<i64> {
        self.arguments.get(key).and_then(|v| v.as_i64())
    }

    pub fn bool_arg(&self, key: &str) -> Option<bool> {
        self.arguments.get(key).and_then(|v| v.as_bool())
    }

    /// A one-line description of what approving this would do.
    ///
    /// Written so the consequence is legible without reading JSON: the user
    /// is deciding, and should not have to parse an argument object to do it.
    pub fn summary(&self) -> String {
        match self.name.as_str() {
            "add_layer" => format!(
                "Open {} and add it as a layer",
                self.str_arg("path").unwrap_or("?")
            ),
            "set_project_crs" => format!(
                "Change the project CRS to {} and re-read every layer",
                self.str_arg("crs").unwrap_or("?")
            ),
            "run_geoprocessing" => {
                let tool = self.str_arg("tool_id").unwrap_or("?");
                let name = gis::find(tool).map(|t| t.name).unwrap_or(tool);
                let output = self
                    .str_arg("output_path")
                    .unwrap_or("a temporary layer under /tmp");
                if gis::find(tool).is_some_and(|tool| !tool.needs_selection()) {
                    format!("Run {name} and write {output}")
                } else {
                    format!(
                        "Run {name} on layer {} and write {output}",
                        self.int_arg("layer_id").unwrap_or(-1)
                    )
                }
            }
            "run_console" => {
                let language = self.str_arg("language").unwrap_or("?");
                let code = self.str_arg("code").unwrap_or("");
                let first = code.lines().next().unwrap_or("").trim();
                let more = code.lines().count().saturating_sub(1);
                if more > 0 {
                    format!("Run {language}: {first} … (+{more} more lines)")
                } else {
                    format!("Run {language}: {first}")
                }
            }
            other => format!("Call {other}"),
        }
    }

    /// The full argument detail, for the expandable part of the approval card.
    pub fn detail(&self) -> String {
        match self.name.as_str() {
            "run_console" => self.str_arg("code").unwrap_or_default().to_string(),
            _ => serde_json::to_string_pretty(&self.arguments).unwrap_or_default(),
        }
    }

    /// Does this call write to a path that already exists?
    ///
    /// Surfaced on the approval card, because "write result.gpkg" reads very
    /// differently when it means "replace the result.gpkg you made earlier".
    pub fn overwrites(&self) -> Option<PathBuf> {
        let path = PathBuf::from(self.str_arg("output_path")?);
        path.exists().then_some(path)
    }
}

/// The outcome of a call, sent back to the model.
#[derive(Clone, Debug)]
pub struct ToolResult {
    pub id: String,
    pub name: String,
    pub content: String,
    pub is_error: bool,
}

impl ToolResult {
    pub fn ok(call: &ToolCall, content: impl Into<String>) -> Self {
        Self {
            id: call.id.clone(),
            name: call.name.clone(),
            content: content.into(),
            is_error: false,
        }
    }

    pub fn error(call: &ToolCall, content: impl Into<String>) -> Self {
        Self {
            id: call.id.clone(),
            name: call.name.clone(),
            content: content.into(),
            is_error: true,
        }
    }

    /// The message sent when the user declines.
    ///
    /// Phrased as a decision rather than a failure, so the model asks what to
    /// do instead rather than retrying the same call with a different path.
    pub fn declined(call: &ToolCall) -> Self {
        Self::error(
            call,
            "The user declined this action. Do not retry it or attempt a variation. \
             Ask what they would prefer.",
        )
    }
}

/// Where a pending call sits in the approval flow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Approval {
    Pending,
    Approved,
    Declined,
}

/// A call awaiting a decision.
#[derive(Clone, Debug)]
pub struct PendingCall {
    pub call: ToolCall,
    pub state: Approval,
    /// Set when the user expanded the arguments.
    pub expanded: bool,
}

impl PendingCall {
    pub fn new(call: ToolCall) -> Self {
        Self {
            call,
            state: Approval::Pending,
            expanded: false,
        }
    }
}

/// The system prompt.
///
/// It describes the environment and the house rules. It is not where safety
/// lives — the approval gate is — but an accurate description cuts down the
/// number of calls that get declined for being wrong rather than unwanted.
pub fn system_prompt(project_crs: &str, layer_count: usize) -> String {
    format!(
        "You are the assistant inside GeoverseGIS, a desktop GIS built on GDAL/OGR.

The project CRS is {project_crs} and {layer_count} layer(s) are open.

How to work here:
- Call list_layers before referring to a layer. Layer ids are not stable \
across sessions and you cannot guess them.
- Call list_geoprocessing_tools before run_geoprocessing, and use the \
parameter names it gives you. Omit output_path for a temporary result unless the user asks for a saved file.
- Distances are interpreted in the units named by the parameter. On a \
geographic layer, a buffer in metres is handled by projecting to the local \
UTM zone; say so when it matters.
- Anything that writes a file or changes the project is shown to the user \
for approval before it runs. Propose one step at a time and explain what it \
will do, rather than queueing several writes at once.
- If a call is declined, do not retry it or try a variation. Ask what they \
would prefer.
- Use run_console for analysis the toolbox does not cover. R has sf loaded \
and a geoverse_show(data, x=, y=) helper that puts a table on the map; \
Python has the same helper.
- Be concise. The user is looking at the map, not at you."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(name: &str, args: serde_json::Value) -> ToolCall {
        ToolCall {
            id: "call_1".into(),
            name: name.into(),
            arguments: args,
        }
    }

    #[test]
    fn every_tool_has_a_unique_name_and_valid_schema() {
        let mut seen = Vec::new();
        for t in AI_TOOLS {
            assert!(!seen.contains(&t.name), "{} listed twice", t.name);
            seen.push(t.name);
            assert!(!t.description.is_empty(), "{}", t.name);
            let schema: serde_json::Value = serde_json::from_str(t.schema)
                .unwrap_or_else(|e| panic!("{} has invalid schema JSON: {e}", t.name));
            assert_eq!(schema["type"].as_str(), Some("object"), "{}", t.name);
            assert!(find(t.name).is_some());
        }
    }

    #[test]
    fn reads_and_view_changes_run_without_approval() {
        for name in [
            "list_layers",
            "describe_layer",
            "list_geoprocessing_tools",
            "project_status",
            "zoom_to_layer",
            "set_layer_visibility",
        ] {
            assert!(
                !call(name, serde_json::Value::Null).needs_approval(),
                "{name} should not need approval"
            );
        }
    }

    #[test]
    fn everything_that_writes_needs_approval() {
        for name in [
            "add_layer",
            "set_project_crs",
            "run_geoprocessing",
            "run_console",
        ] {
            assert!(
                call(name, serde_json::Value::Null).needs_approval(),
                "{name} must need approval"
            );
        }
    }

    #[test]
    fn an_unknown_tool_is_treated_as_a_write() {
        // A model that invents a name must not get a free pass.
        let c = call("delete_everything", serde_json::Value::Null);
        assert_eq!(c.risk(), Risk::Write);
        assert!(c.needs_approval());
    }

    #[test]
    fn summaries_name_the_consequence_not_the_json() {
        let c = call(
            "run_geoprocessing",
            serde_json::from_str(
                r#"{"tool_id":"buffer","layer_id":3,"output_path":"/data/out.gpkg"}"#,
            )
            .unwrap(),
        );
        let s = c.summary();
        assert!(s.contains("Buffer"), "{s}");
        assert!(s.contains("/data/out.gpkg"), "{s}");
        assert!(!s.contains('{'), "the summary must not be raw JSON: {s}");

        let crs = call(
            "set_project_crs",
            serde_json::from_str(r#"{"crs":"EPSG:32748"}"#).unwrap(),
        );
        assert!(crs.summary().contains("EPSG:32748"));
        assert!(
            crs.summary().contains("re-read"),
            "the cost should be visible before approving"
        );
    }

    #[test]
    fn console_summaries_collapse_multi_line_code() {
        let c = call(
            "run_console",
            serde_json::from_str(
                r#"{"language":"r","code":"library(sf)\nd <- read.csv('x.csv')\ngeoverse_show(d)"}"#,
            )
            .unwrap(),
        );
        let s = c.summary();
        assert!(s.contains("library(sf)"), "{s}");
        assert!(s.contains("+2 more lines"), "{s}");
        // The full text is still available for the expanded view.
        assert!(c.detail().contains("geoverse_show"));
    }

    #[test]
    fn missing_arguments_do_not_panic() {
        let c = call("run_geoprocessing", serde_json::Value::Null);
        assert!(c.summary().contains('?'));
        assert_eq!(c.int_arg("layer_id"), None);
        assert_eq!(c.str_arg("nope"), None);
        assert_eq!(c.bool_arg("visible"), None);
        assert!(c.overwrites().is_none());
    }

    #[test]
    fn a_decline_tells_the_model_to_stop_not_to_retry() {
        let c = call("add_layer", serde_json::Value::Null);
        let r = ToolResult::declined(&c);
        assert!(r.is_error);
        assert_eq!(r.id, c.id);
        assert!(r.content.contains("Do not retry"));
        assert!(r.content.contains("variation"));
    }

    #[test]
    fn results_carry_the_call_id_back() {
        let c = call("list_layers", serde_json::Value::Null);
        assert_eq!(ToolResult::ok(&c, "[]").id, "call_1");
        assert_eq!(ToolResult::error(&c, "boom").name, "list_layers");
        assert!(!ToolResult::ok(&c, "[]").is_error);
    }

    #[test]
    fn pending_calls_start_undecided() {
        let p = PendingCall::new(call("add_layer", serde_json::Value::Null));
        assert_eq!(p.state, Approval::Pending);
        assert!(!p.expanded);
    }

    #[test]
    fn the_system_prompt_states_the_approval_rule() {
        let p = system_prompt("EPSG:4326", 3);
        assert!(p.contains("EPSG:4326"));
        assert!(p.contains("3 layer"));
        assert!(p.contains("approval"));
        assert!(p.contains("declined"));
    }
}
