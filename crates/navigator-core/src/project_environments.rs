//! Explicit project/variant applicability for independently prepared inventories.
//! No compiler or helper runs here; a child is usable only through its model-bound index.
use crate::{
    builtins::Environment,
    project::{self, Model, ModelOrigin, Project},
    validation::Generation,
};
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Component, Path},
};

const INDEX_LIMIT: u64 = 1024 * 1024;
const LOADED_LIMIT: usize = 8;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ModelBinding {
    path: String,
    sha256: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Row {
    project_path: String,
    target_framework: String,
    configuration: String,
    environment_path: String,
    environment_sha256: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Manifest {
    schema_version: u32,
    kind: String,
    context_version: u32,
    evaluated_model: ModelBinding,
    contexts: Vec<Row>,
}

pub(crate) struct ProjectEnvironments {
    path: String,
    sha256: String,
    model: ModelBinding,
    rows: HashMap<String, Row>,
    generation: Generation,
    loaded: HashMap<String, Environment>,
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn hash_shape(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn child_path(index: &str, relative: &str) -> Result<String> {
    ensure!(
        !relative.is_empty()
            && Path::new(relative)
                .components()
                .all(|c| matches!(c, Component::Normal(_))),
        "Project environment child must be a contained relative path"
    );
    let mut child = Path::new(index)
        .parent()
        .context("Project environment index has no directory")?
        .to_path_buf();
    for component in Path::new(relative).components() {
        child.push(component);
        ensure!(
            !fs::symlink_metadata(&child)?.file_type().is_symlink(),
            "Project environment child cannot traverse symbolic links"
        );
    }
    ensure!(
        crate::prepared::is_prepared_path(child.to_str().context("Invalid child path")?),
        "Project environment child must be a native prepared index"
    );
    Ok(project::normalize(child))
}

impl ProjectEnvironments {
    pub(crate) fn probe(path: &str, model: &Model) -> Result<Option<Self>> {
        if crate::prepared::is_prepared_path(path) || fs::metadata(path)?.len() > INDEX_LIMIT {
            return Ok(None);
        }
        let text = crate::foreground::read_text(Path::new(path), INDEX_LIMIT)?;
        let value: serde_json::Value = serde_json::from_str(&text)?;
        if value["kind"] != "project-import-environments" {
            return Ok(None);
        }
        let manifest: Manifest = serde_json::from_value(value)?;
        ensure!(
            manifest.schema_version == 1
                && manifest.context_version == 1
                && manifest.kind == "project-import-environments",
            "Unsupported project import index version"
        );
        ensure!(
            model.origin == ModelOrigin::Evaluated
                && model.exact
                && model.assembly_ownership_version == Some(1)
                && model.assembly_ownership_complete(),
            "Project import index requires current evaluated compiler ownership"
        );
        ensure!(
            !manifest.contexts.is_empty()
                && manifest.contexts.len() <= 256
                && manifest.contexts.len() == model.projects.len(),
            "Project import index has missing or excess contexts"
        );
        let Some((model_path, model_hash)) = &model.evaluated_artifact else {
            anyhow::bail!("Project import index lacks the adopted evaluated artifact binding");
        };
        ensure!(
            manifest.evaluated_model.path == *model_path
                && manifest.evaluated_model.sha256 == *model_hash
                && hash_shape(model_hash),
            "Project import index belongs to a different evaluated generation"
        );
        let mut rows = HashMap::new();
        for row in manifest.contexts {
            let mut projects = model.projects.iter().filter(|p| p.path == row.project_path);
            let selected = projects.next().context("Unknown project import context")?;
            ensure!(
                projects.next().is_none()
                    && selected.target_framework == row.target_framework
                    && selected.configuration == row.configuration,
                "Ambiguous or mismatched project import variant"
            );
            ensure!(
                hash_shape(&row.environment_sha256),
                "Project import child lacks its exact artifact digest"
            );
            child_path(path, &row.environment_path)?;
            ensure!(
                rows.insert(row.project_path.clone(), row).is_none(),
                "Duplicate project import context"
            );
        }
        let mut result = Self {
            path: project::normalize(path),
            sha256: digest(text.as_bytes()),
            model: manifest.evaluated_model,
            rows,
            generation: Generation::default(),
            loaded: HashMap::new(),
        };
        result.valid(model)?;
        Ok(Some(result))
    }

    pub(crate) fn valid(&mut self, model: &Model) -> Result<bool> {
        if model.origin != ModelOrigin::Evaluated
            || model.evaluated_artifact.as_ref()
                != Some(&(self.model.path.clone(), self.model.sha256.clone()))
        {
            return Ok(false);
        }
        self.generation
            .verify_file(Path::new(&self.path), &self.sha256, false)?;
        self.generation
            .verify_file(Path::new(&self.model.path), &self.model.sha256, false)?;
        for environment in self.loaded.values() {
            if !environment.valid()? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub(crate) fn stats(&self) -> serde_json::Value {
        serde_json::json!({"configuredContexts":self.rows.len(),"loadedContexts":self.loaded.len(),"loadedContextLimit":LOADED_LIMIT,"indexFingerprint":self.sha256,"validation":self.generation.metrics()})
    }

    pub(crate) fn environment(&self, project: &str) -> Option<&Environment> {
        self.loaded.get(project)
    }

    pub(crate) fn ensure(
        &mut self,
        project: &Project,
        model: &Model,
        db: &mut rusqlite::Connection,
        used: &HashSet<String>,
    ) -> Result<bool> {
        if !self.valid(model)? {
            return Ok(false);
        }
        let Some(row) = self.rows.get(&project.path) else {
            return Ok(false);
        };
        if row.target_framework != project.target_framework
            || row.configuration != project.configuration
        {
            return Ok(false);
        }
        let child = child_path(&self.path, &row.environment_path)?;
        self.generation
            .verify_file(Path::new(&child), &row.environment_sha256, false)?;
        if !self.loaded.contains_key(&project.path) {
            if self.loaded.len() >= LOADED_LIMIT {
                let Some(evict) = self.loaded.keys().find(|key| !used.contains(*key)).cloned()
                else {
                    return Ok(false);
                };
                self.loaded.remove(&evict);
            }
            let environment = Environment::load(&child, db)?;
            self.loaded.insert(project.path.clone(), environment);
        }
        let environment = self.loaded.get(&project.path).unwrap();
        let Some(context) = &environment.import_context else {
            return Ok(false);
        };
        if context.requested_reference_paths != project.assembly_references
            || context.source_excluded_assembly_paths != project.workspace_assembly_references
        {
            return Ok(false);
        }
        let exclusions = project
            .workspace_assembly_references
            .iter()
            .collect::<HashSet<_>>();
        if environment
            .workspace_assemblies()
            .iter()
            .collect::<HashSet<_>>()
            != exclusions
        {
            return Ok(false);
        }
        for reference in &project.reference_bindings {
            if reference["isWorkspace"] == true {
                continue;
            }
            let (Some(path), Some(identity)) =
                (reference["path"].as_str(), reference["identity"].as_str())
            else {
                return Ok(false);
            };
            if !environment.covers_reference(path, identity) {
                return Ok(false);
            }
        }
        Ok(environment.valid()?)
    }
}

/// Explicit preparation receipt; ordinary navigation separately revalidates
/// each consulted context and never treats this receipt as a cached proof.
pub fn validate_file(path: &str) -> Result<serde_json::Value> {
    let text = crate::foreground::read_text(Path::new(path), INDEX_LIMIT)?;
    let manifest: Manifest = serde_json::from_str(&text)?;
    let model_text =
        crate::foreground::read_text(Path::new(&manifest.evaluated_model.path), 64 * 1024 * 1024)?;
    let value: serde_json::Value = serde_json::from_str(&model_text)?;
    let root = value["root"]
        .as_str()
        .context("Evaluated model lacks workspace root")?;
    let model = Model::from_evaluated_file(root, &manifest.evaluated_model.path)?;
    let mut contexts =
        ProjectEnvironments::probe(path, &model)?.context("Expected project import index")?;
    let mut db = rusqlite::Connection::open_in_memory()?;
    let mut witnesses = Vec::with_capacity(model.projects.len());
    for project in &model.projects {
        ensure!(
            contexts.ensure(project, &model, &mut db, &HashSet::new())?,
            "Project import applicability is unavailable: {}",
            project.path
        );
        witnesses.push(contexts.environment(&project.path).unwrap().witness());
    }
    // Revalidate every consulted child, including evicted contexts, before the
    // preparation receipt. Detached witnesses retain no inventories/connections.
    for witness in witnesses {
        ensure!(
            witness.valid()?,
            "Project import dependency changed during validation"
        );
    }
    Model::from_evaluated_file(root, &manifest.evaluated_model.path)?;
    ensure!(
        contexts.valid(&model)?,
        "Project import inputs changed during validation"
    );
    for row in contexts.rows.values() {
        let child = child_path(path, &row.environment_path)?;
        contexts
            .generation
            .verify_file(Path::new(&child), &row.environment_sha256, false)?;
    }
    Ok(serde_json::json!({"validated":true,"contexts":model.projects.len()}))
}
