//! Unified deterministic ComfyUI workflow graph validator (`comfy.graph/v1`).
//!
//! Catches unknown node classes, mismatched socket types, missing links, and uninstalled models
//! in pure Rust before ComfyUI ever executes a workflow.
//!
//! [`convert`] turns a workflow as ComfyUI's editor saves it into the form ComfyUI runs, and
//! changes its words, seeds and sizes.

pub mod convert;

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const CONTRACT: &str = "comfy.graph/v1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeSchema {
    pub class_type: String,
    pub inputs: BTreeMap<String, String>,
    pub outputs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum NodeInput {
    Link(String, usize),
    Literal(serde_json::Value),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GraphNode {
    pub class_type: String,
    pub inputs: BTreeMap<String, NodeInput>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkflowGraph {
    pub nodes: BTreeMap<String, GraphNode>,
}

#[derive(Debug, Clone, Default)]
pub struct NodeCatalog {
    pub schemas: BTreeMap<String, NodeSchema>,
    pub installed_models: HashSet<String>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum GraphValidationError {
    #[error("workflow graph has no nodes")]
    EmptyGraph,
    #[error("node '{node_id}' uses unknown class '{class_type}'")]
    UnknownNodeClass { node_id: String, class_type: String },
    #[error("node '{node_id}' input '{input}' links to missing node '{target_node}'")]
    MissingLinkTarget {
        node_id: String,
        input: String,
        target_node: String,
    },
    #[error("node '{node_id}' input '{input}' links to out-of-range slot {slot} on '{target_node}'")]
    InvalidOutputSlot {
        node_id: String,
        input: String,
        target_node: String,
        slot: usize,
    },
    #[error("socket type mismatch on '{node_id}.{input}': expected {expected}, got {actual}")]
    TypeMismatch {
        node_id: String,
        input: String,
        expected: String,
        actual: String,
    },
    #[error("node '{node_id}' references missing model '{model}'")]
    MissingModel { node_id: String, model: String },
}

/// Validates every node, wire, socket type, and referenced checkpoint/LoRA deterministically.
pub fn validate_graph(
    graph: &WorkflowGraph,
    catalog: &NodeCatalog,
) -> Result<(), Vec<GraphValidationError>> {
    if graph.nodes.is_empty() {
        return Err(vec![GraphValidationError::EmptyGraph]);
    }

    let mut errors = Vec::new();
    for (node_id, node) in &graph.nodes {
        let Some(schema) = catalog.schemas.get(&node.class_type) else {
            errors.push(GraphValidationError::UnknownNodeClass {
                node_id: node_id.clone(),
                class_type: node.class_type.clone(),
            });
            continue;
        };

        for (input_name, value) in &node.inputs {
            match value {
                NodeInput::Link(target_id, slot) => {
                    let Some(target_node) = graph.nodes.get(target_id) else {
                        errors.push(GraphValidationError::MissingLinkTarget {
                            node_id: node_id.clone(),
                            input: input_name.clone(),
                            target_node: target_id.clone(),
                        });
                        continue;
                    };
                    if let Some(target_schema) = catalog.schemas.get(&target_node.class_type) {
                        let Some(actual_type) = target_schema.outputs.get(*slot) else {
                            errors.push(GraphValidationError::InvalidOutputSlot {
                                node_id: node_id.clone(),
                                input: input_name.clone(),
                                target_node: target_id.clone(),
                                slot: *slot,
                            });
                            continue;
                        };
                        if let Some(expected_type) = schema.inputs.get(input_name)
                            && expected_type != "*"
                            && actual_type != expected_type
                        {
                            errors.push(GraphValidationError::TypeMismatch {
                                node_id: node_id.clone(),
                                input: input_name.clone(),
                                expected: expected_type.clone(),
                                actual: actual_type.clone(),
                            });
                        }
                    }
                }
                NodeInput::Literal(serde_json::Value::String(model_name))
                    if matches!(input_name.as_str(), "ckpt_name" | "lora_name" | "unet_name") =>
                {
                    if !catalog.installed_models.contains(model_name) {
                        errors.push(GraphValidationError::MissingModel {
                            node_id: node_id.clone(),
                            model: model_name.clone(),
                        });
                    }
                }
                NodeInput::Literal(_) => {}
            }
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_catalog() -> NodeCatalog {
        let mut schemas = BTreeMap::new();
        schemas.insert(
            "CheckpointLoaderSimple".into(),
            NodeSchema {
                class_type: "CheckpointLoaderSimple".into(),
                inputs: BTreeMap::from([("ckpt_name".into(), "STRING".into())]),
                outputs: vec!["MODEL".into(), "CLIP".into(), "VAE".into()],
            },
        );
        schemas.insert(
            "KSampler".into(),
            NodeSchema {
                class_type: "KSampler".into(),
                inputs: BTreeMap::from([("model".into(), "MODEL".into())]),
                outputs: vec!["LATENT".into()],
            },
        );
        NodeCatalog {
            schemas,
            installed_models: HashSet::from(["flux_dev.safetensors".into()]),
        }
    }

    #[test]
    fn catches_socket_type_mismatch_and_missing_model_before_execution() {
        let catalog = sample_catalog();
        let bad_graph = WorkflowGraph {
            nodes: BTreeMap::from([
                (
                    "1".into(),
                    GraphNode {
                        class_type: "CheckpointLoaderSimple".into(),
                        inputs: BTreeMap::from([(
                            "ckpt_name".into(),
                            NodeInput::Literal(serde_json::json!("missing.safetensors")),
                        )]),
                    },
                ),
                (
                    "2".into(),
                    GraphNode {
                        class_type: "KSampler".into(),
                        // Slot 2 is VAE, not MODEL.
                        inputs: BTreeMap::from([("model".into(), NodeInput::Link("1".into(), 2))]),
                    },
                ),
            ]),
        };

        let errs = validate_graph(&bad_graph, &catalog).unwrap_err();
        assert!(errs.contains(&GraphValidationError::MissingModel {
            node_id: "1".into(),
            model: "missing.safetensors".into(),
        }));
        assert!(errs.contains(&GraphValidationError::TypeMismatch {
            node_id: "2".into(),
            input: "model".into(),
            expected: "MODEL".into(),
            actual: "VAE".into(),
        }));
    }
}
