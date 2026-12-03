//! Versioned declaration coverage. Observed provider roots are positive evidence,
//! never evidence that a provider cannot export another namespace or AutoOpen.
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::collections::HashSet;

pub const SCOPED_CONTRACT: &str = "scoped-external-declaration-inventory-v1";
pub const DEFAULT_NAMES: [&str; 8] = [
    "Some",
    "None",
    "ValueSome",
    "ValueNone",
    "option",
    "voption",
    "int",
    "string",
];

#[derive(Clone, Debug, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ImportContext {
    pub requested_reference_paths: Vec<String>,
    pub source_excluded_assembly_paths: Vec<String>,
    pub requested_names: Vec<String>,
}

pub(crate) fn import_context(data: &Value) -> Result<Option<ImportContext>> {
    if data["schemaVersion"] != 4 {
        ensure!(
            data.get("importContext").is_none() && data.get("importContextVersion").is_none(),
            "Unversioned import applicability"
        );
        return Ok(None);
    }
    ensure!(
        data["importContextVersion"] == 1,
        "Unsupported project import context version"
    );
    let context: ImportContext = serde_json::from_value(data["importContext"].clone())?;
    ensure!(
        !context.requested_reference_paths.is_empty() && context.requested_names == DEFAULT_NAMES,
        "Project import context lacks the fixed complete request"
    );
    for paths in [
        &context.requested_reference_paths,
        &context.source_excluded_assembly_paths,
    ] {
        ensure!(
            paths.len() <= 4096
                && paths.iter().collect::<HashSet<_>>().len() == paths.len()
                && paths
                    .iter()
                    .all(|p| std::path::Path::new(p).is_absolute()
                        && crate::project::normalize(p) == *p),
            "Invalid project import context paths"
        );
    }
    Ok(Some(context))
}

pub fn validate(data: &Value) -> Result<bool> {
    let contextual = import_context(data)?.is_some();
    if data["schemaVersion"] == 2 || contextual && data["completeness"] == "exact" {
        ensure!(
            data["completeness"] == "exact"
                && data["typeNameInventory"] == "all-external-type-declarations"
                && data["certificateScope"] == "selected-reference-declaration-inventory"
                && data.get("unknownDomains").is_none(),
            "Legacy complete inventory cannot carry unknown domains"
        );
        ensure!(
            !contextual
                || data["scopeNameInventory"] == "all-external-namespace-and-module-declarations"
                    && data["termNameInventory"] == "all-external-expression-bindings",
            "Project import context requires complete scope and term inventories"
        );
        return Ok(true);
    }
    ensure!(
        (data["schemaVersion"] == 3 || contextual)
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
    fn foreign_project_metadata_scoped_child_preserves_complete_and_unknown_domains() {
        let context = json!({"requestedReferencePaths":["/selected/Provider.dll"],"sourceExcludedAssemblyPaths":[],"requestedNames":["Some","None","ValueSome","ValueNone","option","voption","int","string"]});
        let mut partial = scoped();
        partial["schemaVersion"] = json!(4);
        partial["importContextVersion"] = json!(1);
        partial["importContext"] = context.clone();
        assert!(!validate(&partial).unwrap());
        let complete = json!({"schemaVersion":4,"importContextVersion":1,"importContext":context,"completeness":"exact","typeNameInventory":"all-external-type-declarations","scopeNameInventory":"all-external-namespace-and-module-declarations","termNameInventory":"all-external-expression-bindings","certificateScope":"selected-reference-declaration-inventory"});
        assert!(validate(&complete).unwrap());
        for (field, value) in [
            ("requestedReferencePaths", json!([])),
            ("requestedReferencePaths", json!(["relative.dll"])),
            ("requestedReferencePaths", json!(["/A.dll", "/A.dll"])),
            ("sourceExcludedAssemblyPaths", json!(["/A.dll", "/A.dll"])),
            ("requestedNames", json!(["Tag"])),
        ] {
            let mut invalid = complete.clone();
            invalid["importContext"][field] = value;
            assert!(validate(&invalid).is_err(), "{field}: {invalid}");
        }
        for version in [json!(null), json!(2), json!("1")] {
            let mut invalid = complete.clone();
            invalid["importContextVersion"] = version;
            assert!(validate(&invalid).is_err());
        }
        partial["unknownDomains"][0]["coverage"]["namespaceExports"] = json!("absent");
        assert!(validate(&partial).is_err());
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
