//! Protocol v2 describes tasks; normalization keeps the marker/sidecar contract v1.
use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SemanticProtocol {
    schema_version: u32,
    id: String,
    name: String,
    description: String,
    presentation_profile: String,
    #[serde(default)]
    preparation_seconds: f64,
    #[serde(default = "fixed")]
    randomization: Randomization,
    trials: Vec<SemanticTrial>,
}
fn fixed() -> Randomization {
    Randomization {
        mode: RandomizationMode::Fixed,
        seed: None,
        avoid_immediate_repeats: false,
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SemanticTrial {
    condition: String,
    task: Task,
    repetitions: u32,
    baseline_seconds: f64,
    cue_seconds: f64,
    task_seconds: f64,
    rest_seconds: f64,
}
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
enum Task {
    MotorImagery { effector: String, action: String },
    Custom { name: String, instruction: String },
}
impl Task {
    fn instruction(self) -> Result<String> {
        match self {
            Self::Custom { name, instruction }
                if !name.trim().is_empty() && !instruction.trim().is_empty() =>
            {
                Ok(instruction)
            }
            Self::MotorImagery { effector, action } => {
                let body = match effector.as_str() {
                    "right-hand" => "правой руки",
                    "left-hand" => "левой руки",
                    "right-wrist" => "правой кисти",
                    "left-wrist" => "левой кисти",
                    "face" => "лицевых мышц",
                    _ => return Err(format!("unknown motor-imagery effector: {effector}")),
                };
                let action = match action.as_str() {
                    "squeeze" if matches!(effector.as_str(), "right-hand" | "left-hand") => {
                        "сжатие"
                    }
                    "move" => "движение",
                    _ => return Err(format!("unsupported action {action} for {effector}")),
                };
                Ok(format!(
                    "Представляйте {action} {body}. Не выполняйте движение физически."
                ))
            }
            _ => Err("custom task requires a name and instruction".into()),
        }
    }
}
pub(super) fn decode(bytes: &[u8]) -> Result<Protocol> {
    let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    if value.get("schema_version").and_then(|v| v.as_u64()) != Some(2) {
        return serde_json::from_value(value).map_err(|e| e.to_string());
    }
    let v: SemanticProtocol = serde_json::from_value(value).map_err(|e| e.to_string())?;
    if v.schema_version != 2
        || !matches!(v.presentation_profile.as_str(), "motor-imagery" | "custom")
        || v.name.trim().is_empty()
    {
        return Err(
            "protocol v2: expected a name and motor-imagery/custom presentation_profile".into(),
        );
    }
    let trials = v
        .trials
        .into_iter()
        .map(|t| {
            Ok(TrialTemplate {
                condition: t.condition,
                label: t.task.instruction()?,
                repetitions: t.repetitions,
                baseline_seconds: t.baseline_seconds,
                cue_seconds: t.cue_seconds,
                task_seconds: t.task_seconds,
                rest_seconds: t.rest_seconds,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(Protocol {
        schema_version: SCHEMA_VERSION,
        id: v.id,
        display_name: v.name,
        description: v.description,
        preparation_seconds: v.preparation_seconds,
        randomization: v.randomization,
        trials,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn semantic_tasks_preserve_conditions_and_sidecar_schema() {
        let protocol =
            decode(include_bytes!("../../../experiments/right-hand.json")).expect("v2 protocol");
        let plan = protocol.resolve().expect("plan");
        assert_eq!(plan.len(), 15);
        assert_eq!(plan[0].condition, "imagined-right-hand-squeeze");
        assert!(plan[0].label.contains("Не выполняйте"));
        let sidecar = ExperimentSidecar::new(&protocol, "sha256:test".into(), plan);
        assert_eq!(sidecar.schema_version, 1);
        let json = serde_json::to_value(sidecar).expect("public sidecar");
        assert_eq!(
            json["resolved_plan"][0]["condition"],
            "imagined-right-hand-squeeze"
        );
    }
    #[test]
    fn unknown_design_fields_and_tasks_are_rejected() {
        let original: serde_json::Value =
            serde_json::from_slice(include_bytes!("../../../experiments/right-hand.json"))
                .expect("fixture");
        let mut v = original.clone();
        v["cue_symbol"] = serde_json::json!("+");
        assert!(decode(&serde_json::to_vec(&v).expect("json")).is_err());
        let mut v = original;
        v["trials"][0]["task"]["effector"] = serde_json::json!("unknown");
        assert!(decode(&serde_json::to_vec(&v).expect("json")).is_err());
    }
}
