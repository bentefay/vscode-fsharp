//! Versioned declaration coverage. Observed provider roots are positive evidence,
//! never evidence that a provider cannot export another namespace or AutoOpen.
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::collections::HashSet;

pub const SCOPED_CONTRACT: &str = "scoped-external-declaration-inventory-v1";

pub fn validate(data: &Value) -> Result<bool> {
    if data["schemaVersion"] == 2 {
        ensure!(
            data["completeness"] == "exact"
                && data["typeNameInventory"] == "all-external-type-declarations"
                && data["certificateScope"] == "selected-reference-declaration-inventory"
                && data.get("unknownDomains").is_none(),
            "Legacy complete inventory cannot carry unknown domains"
        );
        return Ok(true);
    }
    ensure!(
        data["schemaVersion"] == 3
            && data["environmentCoverageVersion"] == 1
            && data["certificateScope"] == SCOPED_CONTRACT
            && data["completeness"] == "partial"
            && data["typeNameInventory"] == "known-external-type-declarations"
            && data["scopeNameInventory"] == "known-external-namespace-and-module-declarations"
            && data["termNameInventory"] == "known-external-expression-bindings",
        "Unsupported scoped import-environment contract"
    );
    let domains = data["unknownDomains"]
        .as_array()
        .context("Scoped inventory lacks unknown domains")?;
    ensure!(
        !domains.is_empty() && domains.len() <= 256,
        "Scoped inventory requires 1..256 unknown domains"
    );
    let references = data["referenceBindings"]
        .as_array()
        .context("Scoped inventory lacks selected references")?;
    let mut seen = HashSet::new();
    for domain in domains {
        let identity = &domain["assemblyIdentity"];
        let path = identity["assemblyPath"]
            .as_str()
            .filter(|s| std::path::Path::new(s).is_absolute())
            .context("Unknown provider domain lacks its selected assembly path")?;
        let name = identity["assemblyName"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 1024)
            .context("Unknown provider domain lacks its assembly name")?;
        let full_name = identity["fullName"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 4096)
            .context("Unknown provider domain lacks its assembly identity")?;
        ensure!(
            references.iter().any(|r| r["path"] == path
                && r["assemblyName"] == name
                && r["identity"] == full_name
                && r["isWorkspace"] == false),
            "Unknown provider domain is not a selected external reference"
        );
        let root = domain["providerRoot"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 4096)
            .context("Unknown provider domain lacks its observed root")?;
        ensure!(
            domain["observedNamespace"]
                .as_str()
                .is_some_and(|s| s.len() <= 4096),
            "Unknown provider domain lacks observed namespace provenance"
        );
        ensure!(
            domain["reason"] == "type-provider"
                && [
                    "namespaceExports",
                    "autoOpenExports",
                    "nestedTypes",
                    "members"
                ]
                .iter()
                .all(|field| domain["coverage"][field] == "unknown")
                && domain["coverage"].as_object().is_some_and(|o| o.len() == 4),
            "Unqualified provider exposure cannot certify namespace, AutoOpen or member absence"
        );
        ensure!(
            seen.insert((path, root)),
            "Duplicate unknown provider domain"
        );
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn scoped() -> Value {
        json!({"schemaVersion":3,"environmentCoverageVersion":1,
            "certificateScope":SCOPED_CONTRACT,"completeness":"partial",
            "typeNameInventory":"known-external-type-declarations",
            "scopeNameInventory":"known-external-namespace-and-module-declarations",
            "termNameInventory":"known-external-expression-bindings",
            "referenceBindings":[{"path":"/selected/Provider.dll","assemblyName":"Provider","identity":"Provider, Version=1.0.0.0","isWorkspace":false}],
            "unknownDomains":[{"assemblyIdentity":{"assemblyPath":"/selected/Provider.dll","assemblyName":"Provider","fullName":"Provider, Version=1.0.0.0"},
                "reason":"type-provider","providerRoot":"Example.JsonProvider","observedNamespace":"Example",
                "coverage":{"namespaceExports":"unknown","autoOpenExports":"unknown","nestedTypes":"unknown","members":"unknown"}}]})
    }
    #[test]
    fn provider_namespace_autoopen_and_members_never_certify_absence() {
        let input = scoped();
        assert!(!validate(&input).unwrap());
        for field in [
            "namespaceExports",
            "autoOpenExports",
            "nestedTypes",
            "members",
        ] {
            let mut changed = input.clone();
            changed["unknownDomains"][0]["coverage"][field] = json!("absent");
            assert!(validate(&changed).is_err());
        }
        for (field, value) in [
            ("schemaVersion", json!(2)),
            ("completeness", json!("exact")),
            ("unknownDomains", json!([])),
            ("environmentCoverageVersion", json!(2)),
        ] {
            let mut changed = input.clone();
            changed[field] = value;
            assert!(validate(&changed).is_err());
        }
        for field in ["assemblyPath", "assemblyName", "fullName"] {
            let mut changed = input.clone();
            changed["unknownDomains"][0]["assemblyIdentity"][field] = json!("unknown");
            assert!(validate(&changed).is_err());
        }
    }
}
