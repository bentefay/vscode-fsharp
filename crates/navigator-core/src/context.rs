//! A physical source file may be compiled by several different projects.
//! Conditional projection is byte-preserving and precedes any syntax analysis.
use crate::{
    cancellation::CancellationToken,
    project::{self, Model, Project},
};
use anyhow::{bail, ensure, Result};
use std::{borrow::Cow, collections::HashSet, ops::Deref, sync::Arc};

/// A missing proof context is an incomplete navigation result. Keep this
/// distinct from I/O, stale-buffer and malformed-request failures.
#[derive(Debug)]
pub(crate) struct UnavailableSourceInstance {
    pub path: String,
    pub ambiguous: bool,
}
impl std::fmt::Display for UnavailableSourceInstance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.ambiguous {
            write!(
                f,
                "Select a project context for linked source {}",
                self.path
            )
        } else {
            write!(f, "No applicable project context for source {}", self.path)
        }
    }
}
impl std::error::Error for UnavailableSourceInstance {}

#[derive(Clone, Debug)]
pub struct SourceContext(Arc<SourceContextData>);
#[derive(Debug)]
pub struct SourceContextData {
    pub id: String,
    pub project_path: String,
    pub defines: Vec<String>,
    pub target_framework: String,
    pub configuration: String,
    pub compiler_args: Vec<String>,
    pub defines_known: bool,
    pub supports_elif: bool,
}
impl Deref for SourceContext {
    type Target = SourceContextData;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl SourceContext {
    pub fn new(
        project_path: &str,
        mut defines: Vec<String>,
        target_framework: &str,
        configuration: &str,
        compiler_args: &[String],
        defines_known: bool,
    ) -> Self {
        for arg in compiler_args {
            if let Some(value) = arg
                .strip_prefix("--define:")
                .or_else(|| arg.strip_prefix("-d:"))
            {
                defines.extend(
                    value
                        .split([';', ','])
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned),
                );
            }
        }
        defines.sort();
        defines.dedup();
        let lang = compiler_args
            .iter()
            .rev()
            .find_map(|arg| arg.strip_prefix("--langversion:"));
        let supports_elif =
            lang.is_some_and(|s| s == "preview" || s.parse::<f64>().is_ok_and(|n| n >= 11.0));
        let project_path = project::normalize(project_path);
        let id = blake3::hash(
            serde_json::to_string(&(
                &project_path,
                &defines,
                target_framework,
                configuration,
                compiler_args,
                defines_known,
                supports_elif,
            ))
            .unwrap()
            .as_bytes(),
        )
        .to_hex()
        .to_string();
        Self(Arc::new(SourceContextData {
            id,
            project_path,
            defines,
            target_framework: target_framework.into(),
            configuration: configuration.into(),
            compiler_args: compiler_args.to_vec(),
            defines_known,
            supports_elif,
        }))
    }
    pub fn cache_key(&self) -> String {
        self.id.clone()
    }
}
impl Project {
    /// Effective references preserve Fsc argument order. Normalize paths and
    /// keep the first occurrence of a repeated path, as explicit preparation
    /// does; distinct physical aliases are never merged by assembly spelling.
    pub(crate) fn ordered_compiler_references(&self) -> Vec<String> {
        let directory = std::path::Path::new(&self.path)
            .parent()
            .unwrap_or_else(|| std::path::Path::new(""));
        let mut seen = HashSet::new();
        self.compiler_args
            .iter()
            .filter_map(|arg| {
                arg.strip_prefix("-r:")
                    .or_else(|| arg.strip_prefix("--reference:"))
            })
            .map(|path| project::normalize(directory.join(path.trim().trim_matches('"'))))
            .filter(|path| seen.insert(path.clone()))
            .collect()
    }
    pub fn source_context(&self) -> SourceContext {
        let mut defines = self.defines.clone();
        // Match the foreground F# editor environment, not command-line build.
        defines.extend(["COMPILED".into(), "EDITING".into()]);
        SourceContext::new(
            &self.path,
            defines,
            &self.target_framework,
            &self.configuration,
            &self.compiler_args,
            self.exact
                && self.evaluation == "design-time-fsc-arguments"
                && !self.compiler_args.is_empty(),
        )
    }
}
impl Model {
    pub(crate) fn represented_source_assembly(&self, project: &Project, path: &str) -> bool {
        if self.assembly_ownership_version != Some(1) {
            return false;
        }
        let Some(reachable) = self.source_project_closure(&project.path) else {
            return false;
        };
        let owners = self
            .projects
            .iter()
            .filter(|p| p.source_assembly_paths.iter().any(|s| s == path))
            .collect::<Vec<_>>();
        owners.len() == 1 && reachable.iter().any(|p| p.path == owners[0].path)
    }
    /// Source reachability and external exposure are independent certificates.
    /// Legacy workspace flags cannot close the exports of an unrepresented
    /// project. Versioned ownership uses evaluated outputs and explicit edge
    /// provenance, never assembly names or directory/basename guesses.
    pub(crate) fn assembly_ownership_complete(&self) -> bool {
        // This is shared by legacy and versioned inventories: copied binding
        // rows cannot certify a different compiler selection or its ordering.
        for project in &self.projects {
            if project.ordered_compiler_references() != project.assembly_references {
                return false;
            }
            let mut bound = HashSet::new();
            for binding in &project.reference_bindings {
                let Some(path) = binding["path"].as_str() else {
                    return false;
                };
                if !project.assembly_references.iter().any(|p| p == path) || !bound.insert(path) {
                    return false;
                }
            }
            if bound.len() != project.assembly_references.len() {
                return false;
            }
        }
        let represented = self
            .projects
            .iter()
            .map(|p| p.path.as_str())
            .collect::<HashSet<_>>();
        if self.assembly_ownership_version != Some(1) {
            return self.assembly_ownership_version.is_none()
                && self.projects.iter().all(|p| {
                    p.workspace_assembly_references.is_empty()
                        && !p
                            .reference_bindings
                            .iter()
                            .any(|r| r["isWorkspace"] == true)
                        && p.references
                            .iter()
                            .all(|r| represented.contains(r.as_str()))
                });
        }
        let owners = |path: &str| {
            self.projects
                .iter()
                .filter(|p| p.source_assembly_paths.iter().any(|s| s == path))
                .collect::<Vec<_>>()
        };
        for project in &self.projects {
            if project.source_assembly_paths.is_empty()
                || project.source_assembly_paths.iter().any(|p| {
                    !std::path::Path::new(p).is_absolute() || crate::project::normalize(p) != *p
                })
                || project
                    .workspace_assembly_references
                    .iter()
                    .any(|p| owners(p).len() != 1)
            {
                return false;
            }
            let Some(reachable) = self.source_project_closure(&project.path) else {
                return false;
            };
            let selected = project.assembly_references.iter().collect::<HashSet<_>>();
            let mut bound = HashSet::new();
            for binding in &project.reference_bindings {
                let (Some(path), Some(workspace)) =
                    (binding["path"].as_str(), binding["isWorkspace"].as_bool())
                else {
                    return false;
                };
                if !selected.iter().any(|s| s.as_str() == path) || !bound.insert(path) {
                    return false;
                }
                let source = owners(path);
                if workspace {
                    if source.len() != 1 || !reachable.iter().any(|p| p.path == source[0].path) {
                        return false;
                    }
                } else if !source.is_empty() {
                    return false;
                }
            }
            let mut edges = HashSet::new();
            for binding in &project.project_reference_bindings {
                let source = self
                    .projects
                    .iter()
                    .find(|p| p.path == binding.project_path);
                if !project.references.contains(&binding.project_path)
                    || !edges.insert(&binding.project_path)
                    || binding.assembly_paths.iter().any(|p| !selected.contains(p))
                    || binding.assembly_paths.iter().collect::<HashSet<_>>().len()
                        != binding.assembly_paths.len()
                    || source.is_some_and(|owner| {
                        binding
                            .assembly_paths
                            .iter()
                            .any(|p| !owner.source_assembly_paths.contains(p))
                    })
                {
                    return false;
                }
            }
            for edge in &project.references {
                if represented.contains(edge.as_str()) {
                    continue;
                }
                let Some(binding) = project
                    .project_reference_bindings
                    .iter()
                    .find(|b| b.project_path == *edge)
                else {
                    return false;
                };
                if binding.reference_output_assembly == Some(false)
                    && binding.assembly_paths.is_empty()
                {
                    continue;
                }
                if binding.assembly_paths.is_empty()
                    || binding.assembly_paths.iter().any(|p| {
                        !project
                            .reference_bindings
                            .iter()
                            .any(|r| r["path"] == *p && r["isWorkspace"] == false)
                    })
                {
                    return false;
                }
            }
        }
        true
    }

    /// Dependency provenance proves who owns selected images, but does not
    /// widen a caller's lexical domain. Transitive owners are visible only
    /// when the caller's own effective compiler references select their image.
    pub(crate) fn source_project_closure(&self, root: &str) -> Option<Vec<&Project>> {
        if self.origin == project::ModelOrigin::Unknown
            || self.assembly_ownership_version.is_some()
                && self.origin != project::ModelOrigin::Evaluated
        {
            return None;
        }
        let owners = self.source_dependency_graph(root)?;
        if self.assembly_ownership_version != Some(1) {
            return Some(owners);
        }
        let caller = owners.iter().find(|p| p.path == root)?;
        let directory = std::path::Path::new(root).parent()?;
        let selected = caller
            .compiler_args
            .iter()
            .filter_map(|arg| {
                arg.strip_prefix("-r:")
                    .or_else(|| arg.strip_prefix("--reference:"))
            })
            .map(|p| crate::project::normalize(directory.join(p.trim_matches('"'))))
            .collect::<HashSet<_>>();
        Some(
            owners
                .into_iter()
                .filter(|owner| {
                    owner.path == root
                        || owner
                            .source_assembly_paths
                            .iter()
                            .any(|image| selected.contains(image))
                })
                .collect(),
        )
    }

    /// Build/evaluation graph traversal is kept private so a dependency's
    /// reference vector cannot accidentally become the caller's import scope.
    fn source_dependency_graph(&self, root: &str) -> Option<Vec<&Project>> {
        let mut pending = vec![root.to_owned()];
        let mut seen = HashSet::new();
        let mut result = Vec::new();
        while let Some(name) = pending.pop() {
            if !seen.insert(name.clone()) {
                continue;
            }
            let mut matches = self.projects.iter().filter(|p| p.path == name);
            let Some(project) = matches.next() else {
                if name != root && !name.to_ascii_lowercase().ends_with(".fsproj") {
                    continue;
                }
                return None;
            };
            if matches.next().is_some() {
                return None;
            }
            if self.assembly_ownership_version == Some(1) {
                let mut rows = HashSet::new();
                for edge in &project.project_reference_bindings {
                    if !rows.insert(&edge.project_path)
                        || !project.references.contains(&edge.project_path)
                    {
                        return None;
                    }
                }
                for reference in &project.references {
                    let edge = project
                        .project_reference_bindings
                        .iter()
                        .find(|edge| &edge.project_path == reference)?;
                    // Build-only dependencies do not enter the compiler's
                    // source domain. An empty unknown row is not exclusion.
                    match edge.reference_output_assembly {
                        Some(false) if edge.assembly_paths.is_empty() => continue,
                        Some(true) if !edge.assembly_paths.is_empty() => {}
                        _ => return None,
                    }
                    let owner = self.projects.iter().find(|p| &p.path == reference);
                    for image in &edge.assembly_paths {
                        if !project.assembly_references.contains(image)
                            || !project.compiler_args.iter().any(|a| {
                                a.strip_prefix("-r:")
                                    .or_else(|| a.strip_prefix("--reference:"))
                                    .is_some_and(|p| {
                                        let directory = std::path::Path::new(&project.path)
                                            .parent()
                                            .unwrap_or_else(|| std::path::Path::new(""));
                                        crate::project::normalize(
                                            directory.join(p.trim_matches('"')),
                                        ) == *image
                                    })
                            })
                            || owner.is_some_and(|p| !p.source_assembly_paths.contains(image))
                        {
                            return None;
                        }
                    }
                    pending.push(reference.clone());
                }
            } else {
                if !project.references.is_empty() {
                    // Neither legacy evaluated artifacts nor raw XML certify
                    // compiler reference visibility. Raw project shape cannot
                    // observe arbitrary ambient/imported build properties.
                    return None;
                }
            }
            result.push(project);
        }
        Some(result)
    }

    pub fn source_instance_project(
        &self,
        path: &str,
        preferred_project: Option<&str>,
    ) -> Option<&Project> {
        let unique_project = |name: &str| {
            let mut matches = self.projects.iter().filter(|p| p.path == name);
            let p = matches.next()?;
            if matches.next().is_some() {
                None
            } else {
                Some(p)
            }
        };
        if let Some(preferred) = preferred_project {
            let preferred = project::from_uri(preferred);
            let caller = unique_project(&preferred)?;
            if caller.files.iter().any(|f| f == path) {
                return Some(caller);
            }
            let mut result = None;
            for project in self.source_project_closure(&caller.path)? {
                if project.files.iter().any(|f| f == path) {
                    if result.is_some() {
                        return None;
                    }
                    result = Some(project);
                }
            }
            result
        } else {
            let mut owners = self
                .projects
                .iter()
                .filter(|p| p.files.iter().any(|f| f == path));
            let p = owners.next()?;
            if owners.next().is_some() {
                None
            } else {
                unique_project(&p.path)
            }
        }
    }
    pub fn source_instance(
        &self,
        path: &str,
        preferred_project: Option<&str>,
    ) -> Option<SourceContext> {
        self.source_instance_project(path, preferred_project)
            .map(Project::source_context)
    }
    pub fn source_instances(&self) -> impl Iterator<Item = (&str, &Project)> {
        self.projects
            .iter()
            .flat_map(|p| p.files.iter().map(move |f| (f.as_str(), p)))
    }
}

#[cfg(test)]
mod assembly_ownership_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn foreign_project_metadata_ordered_compiler_references_are_authoritative() {
        let mut model: Model = serde_json::from_value(json!({"root":"/","files":[],"exact":true,"diagnostics":[],"assemblyOwnershipVersion":1,
            "projects":[{"path":"/Caller.fsproj","name":"Caller","files":[],"sourceAssemblyPaths":["/Caller.dll"],"compilerArgs":["-r:/A.dll","--reference:/B.dll"],"assemblyReferences":["/A.dll","/B.dll"],"referenceBindings":[{"path":"/A.dll","identity":"A","isWorkspace":false},{"path":"/B.dll","identity":"B","isWorkspace":false}]}]})).unwrap();
        model.origin = project::ModelOrigin::Evaluated;
        for version in [Some(1), None] {
            model.assembly_ownership_version = version;
            assert!(model.assembly_ownership_complete());
            for fault in ["order", "args-mismatch", "omitted-args", "binding-mismatch"] {
                let mut changed = model.clone();
                match fault {
                    "order" => changed.projects[0].assembly_references.reverse(),
                    "args-mismatch" => {
                        changed.projects[0].compiler_args[1] = "-r:/Unselected.dll".into()
                    }
                    "omitted-args" => changed.projects[0].compiler_args.clear(),
                    "binding-mismatch" => {
                        changed.projects[0].reference_bindings[1]["path"] = json!("/Unselected.dll")
                    }
                    _ => unreachable!(),
                }
                assert!(
                    !changed.assembly_ownership_complete(),
                    "{version:?}: {fault} duplicated fields cannot replace the compiler selection"
                );
            }
            let mut duplicate = model.clone();
            duplicate.projects[0]
                .compiler_args
                .extend(["-r:\"./A.dll\"".into(), "--reference:/B.dll".into()]);
            assert!(
                duplicate.assembly_ownership_complete(),
                "Normalized duplicate arguments retain their first occurrence without reordering"
            );
        }
    }

    #[test]
    fn foreign_project_metadata_source_exclusions_require_unique_reachable_outputs() {
        let mut model: Model = serde_json::from_value(json!({"root":"/","files":[],"exact":true,"diagnostics":[],"assemblyOwnershipVersion":1,
            "projects":[
                {"path":"/Caller.fsproj","name":"Caller","files":[],"references":["/Owner.fsproj"],"projectReferenceBindings":[{"projectPath":"/Owner.fsproj","assemblyPaths":["/Owner.dll"],"referenceOutputAssembly":true}],"sourceAssemblyPaths":["/Caller.dll"],"assemblyReferences":["/Owner.dll"],"workspaceAssemblyReferences":["/Owner.dll"],"compilerArgs":["-r:/Owner.dll"],"referenceBindings":[{"path":"/Owner.dll","isWorkspace":true}]},
                {"path":"/Owner.fsproj","name":"Owner","files":[],"sourceAssemblyPaths":["/Owner.dll"]}
            ]})).unwrap();
        model.origin = project::ModelOrigin::Evaluated;
        assert!(model.assembly_ownership_complete());
        assert!(model.represented_source_assembly(&model.projects[0], "/Owner.dll"));
        for fault in [
            "unreachable",
            "duplicate-output",
            "missing-output",
            "unknown-exclusion",
            "wrong-edge-owner",
            "duplicate-edge-image",
            "legacy",
        ] {
            let mut changed = model.clone();
            match fault {
                "unreachable" => changed.projects[0].references.clear(),
                "duplicate-output" => {
                    let mut duplicate = changed.projects[1].clone();
                    duplicate.path = "/Another.fsproj".into();
                    changed.projects.push(duplicate);
                }
                "missing-output" => changed.projects[1].source_assembly_paths.clear(),
                "unknown-exclusion" => changed.projects[0]
                    .workspace_assembly_references
                    .push("/Foreign.dll".into()),
                "wrong-edge-owner" => {
                    changed.projects[0]
                        .references
                        .push("/Another.fsproj".into());
                    let mut another = changed.projects[1].clone();
                    another.path = "/Another.fsproj".into();
                    another.source_assembly_paths = vec!["/Another.dll".into()];
                    changed.projects.push(another);
                    changed.projects[0].project_reference_bindings =
                        vec![crate::project::ProjectReferenceBinding {
                            reference_output_assembly: Some(true),
                            project_path: "/Another.fsproj".into(),
                            assembly_paths: vec!["/Owner.dll".into()],
                        }];
                }
                "duplicate-edge-image" => {
                    changed.projects[0].project_reference_bindings =
                        vec![crate::project::ProjectReferenceBinding {
                            reference_output_assembly: Some(true),
                            project_path: "/Owner.fsproj".into(),
                            assembly_paths: vec!["/Owner.dll".into(), "/Owner.dll".into()],
                        }]
                }
                "legacy" => changed.assembly_ownership_version = None,
                _ => unreachable!(),
            }
            assert!(!changed.assembly_ownership_complete(), "{fault}");
        }
    }
}

struct Expression<'a> {
    text: &'a str,
    at: usize,
    defines: &'a [String],
    depth: usize,
}
impl<'a> Expression<'a> {
    fn whitespace(&mut self) {
        while self
            .text
            .as_bytes()
            .get(self.at)
            .is_some_and(|c| *c == b' ' || *c == b'\t')
        {
            self.at += 1;
        }
    }
    fn eat(&mut self, s: &str) -> bool {
        self.whitespace();
        if self.text[self.at..].starts_with(s) {
            self.at += s.len();
            true
        } else {
            false
        }
    }
    fn or(&mut self) -> Result<bool> {
        let mut value = self.and()?;
        while self.eat("||") {
            let right = self.and()?;
            value |= right;
        }
        Ok(value)
    }
    fn and(&mut self) -> Result<bool> {
        let mut value = self.unary()?;
        while self.eat("&&") {
            let right = self.unary()?;
            value &= right;
        }
        Ok(value)
    }
    fn unary(&mut self) -> Result<bool> {
        self.depth += 1;
        ensure!(
            self.depth <= 128,
            "Conditional expression exceeds nesting limit"
        );
        let value = if self.eat("!") {
            !self.unary()?
        } else if self.eat("(") {
            let v = self.or()?;
            ensure!(self.eat(")"), "Unclosed conditional expression");
            v
        } else {
            self.whitespace();
            let start = self.at;
            for c in self.text[self.at..].chars() {
                if (self.at == start && (unicode_ident::is_xid_start(c) || c == '_'))
                    || (self.at > start && (unicode_ident::is_xid_continue(c) || c == '\''))
                {
                    self.at += c.len_utf8();
                } else {
                    break;
                }
            }
            ensure!(self.at > start, "Expected conditional symbol");
            self.defines.iter().any(|d| d == &self.text[start..self.at])
        };
        self.depth -= 1;
        Ok(value)
    }
}
fn condition(text: &str, ctx: &SourceContext) -> Result<bool> {
    ensure!(
        ctx.defines_known,
        "Conditional source requires certified effective compiler defines"
    );
    ensure!(
        text.len() <= 65536,
        "Conditional expression exceeds byte budget"
    );
    let mut expression = Expression {
        text,
        at: 0,
        defines: &ctx.defines,
        depth: 0,
    };
    let value = expression.or()?;
    expression.whitespace();
    ensure!(
        expression.at == text.len() || text[expression.at..].starts_with("//"),
        "Unsupported trailing conditional syntax"
    );
    Ok(value)
}
#[derive(Clone, Copy, Debug)]
enum Lex {
    Code {
        hole: usize,
    },
    Comment,
    QuotedIdentifier,
    String {
        verbatim: bool,
        triple: bool,
        interpolated: bool,
    },
}
struct Lexer {
    stack: Vec<Lex>,
}
impl Lexer {
    fn new() -> Self {
        Self {
            stack: vec![Lex::Code { hole: 0 }],
        }
    }
    fn code(&self) -> bool {
        matches!(self.stack.as_slice(), [Lex::Code { hole: 0 }])
    }
    fn line(&mut self, line: &str, token: &CancellationToken) -> Result<()> {
        let bytes = line.as_bytes();
        let mut at = 0;
        while at < bytes.len() {
            if at % 4096 == 0 {
                token.check()?;
            }
            ensure!(
                self.stack.len() <= 1024,
                "Conditional lexical nesting budget exceeded"
            );
            let rest = &bytes[at..];
            match *self.stack.last().unwrap() {
                Lex::QuotedIdentifier => {
                    if rest.starts_with(b"``") {
                        self.stack.pop();
                        at += 2;
                    } else {
                        at += 1;
                    }
                }
                Lex::String {
                    verbatim,
                    triple,
                    interpolated,
                } => {
                    if triple && rest.starts_with(b"\"\"\"") {
                        self.stack.pop();
                        at += 3;
                    } else if !triple && rest[0] == b'"' {
                        if verbatim && rest.starts_with(b"\"\"") {
                            at += 2;
                        } else {
                            self.stack.pop();
                            at += 1;
                        }
                    } else if !verbatim && !triple && rest[0] == b'\\' {
                        at = (at + 2).min(bytes.len());
                    } else if interpolated && rest[0] == b'{' {
                        if rest.starts_with(b"{{") {
                            at += 2;
                        } else {
                            self.stack.push(Lex::Code { hole: 1 });
                            at += 1;
                        }
                    } else {
                        at += 1;
                    }
                }
                state => {
                    let comment = matches!(state, Lex::Comment);
                    if rest.starts_with(b"(*") {
                        self.stack.push(Lex::Comment);
                        at += 2;
                        continue;
                    }
                    if comment && rest.starts_with(b"*)") {
                        self.stack.pop();
                        at += 2;
                        continue;
                    }
                    if !comment && rest.starts_with(b"//") {
                        break;
                    }
                    if !comment && rest.starts_with(b"``") {
                        self.stack.push(Lex::QuotedIdentifier);
                        at += 2;
                        continue;
                    }
                    // Strings within comments protect quoted comment delimiters.
                    let mut n = 0;
                    while rest.get(n) == Some(&b'$') {
                        n += 1;
                    }
                    // Extended raw interpolation uses a different brace grammar;
                    // refuse projection rather than misclassifying directives.
                    if n > 1 && (rest.get(n) == Some(&b'"') || rest.get(n) == Some(&b'@')) {
                        bail!("Extended interpolated strings require conditional lexer support");
                    }
                    let mut verbatim = rest.get(n) == Some(&b'@');
                    if verbatim {
                        n += 1;
                    }
                    let mut interpolated = rest.first() == Some(&b'$');
                    if n == 1 && verbatim && rest.get(n) == Some(&b'$') {
                        interpolated = true;
                        n += 1;
                    }
                    if rest.get(n) == Some(&b'"') {
                        let triple = rest[n..].starts_with(b"\"\"\"");
                        if triple {
                            verbatim = true;
                        }
                        self.stack.push(Lex::String {
                            verbatim,
                            triple,
                            interpolated: interpolated && !comment,
                        });
                        at += n + if triple { 3 } else { 1 };
                        continue;
                    }
                    // Skip a character literal, but not a generic type variable.
                    if rest[0] == b'\'' && rest.len() >= 3 {
                        let end = if rest[1] == b'\\' {
                            rest[2..].iter().position(|c| *c == b'\'').map(|i| i + 2)
                        } else {
                            std::str::from_utf8(&rest[1..])
                                .ok()
                                .and_then(|s| s.chars().next())
                                .map(|c| 1 + c.len_utf8())
                                .filter(|i| rest.get(*i) == Some(&b'\''))
                        };
                        if let Some(end) = end.filter(|end| *end <= 12) {
                            at += end + 1;
                            continue;
                        }
                    }
                    if let Lex::Code { hole } = state {
                        if hole > 0 && rest[0] == b'}' {
                            if hole == 1 {
                                self.stack.pop();
                            } else {
                                *self.stack.last_mut().unwrap() = Lex::Code { hole: hole - 1 };
                            }
                            at += 1;
                            continue;
                        }
                        if hole > 0 && rest[0] == b'{' {
                            *self.stack.last_mut().unwrap() = Lex::Code { hole: hole + 1 };
                            at += 1;
                            continue;
                        }
                    }
                    at += n.max(1);
                }
            }
        }
        Ok(())
    }
}
/// Candidate-only syntax may inspect the unconditional prefix without guessing
/// effective compiler defines. This does not establish binding or visibility.
pub(crate) fn unconditional_prefix<'a>(
    source: &'a str,
    token: &CancellationToken,
) -> Result<&'a str> {
    let mut lexer = Lexer::new();
    let mut offset = 0;
    for line in source.split_inclusive('\n') {
        token.check()?;
        let content = line.trim_end_matches(['\r', '\n']);
        let content = if offset == 0 {
            content.strip_prefix('\u{feff}').unwrap_or(content)
        } else {
            content
        };
        if lexer.code() && content.trim_start_matches([' ', '\t']).starts_with('#') {
            return Ok(&source[..offset]);
        }
        lexer.line(line, token)?;
        offset += line.len();
    }
    ensure!(
        lexer.code(),
        "Unterminated lexical construct in candidate source"
    );
    Ok(source)
}

/// Candidate-only whole physical source validation, without selecting branches.
/// Reject uncertain literal boundaries before interpreting occurrence tokens.
pub(crate) fn validate_candidate_lexical_source(
    source: &str,
    token: &CancellationToken,
) -> Result<()> {
    let mut lexer = Lexer::new();
    for line in source.split_inclusive('\n') {
        token.check()?;
        lexer.line(line, token)?;
    }
    ensure!(
        lexer.code(),
        "Unterminated lexical construct in occurrence source"
    );
    Ok(())
}

#[derive(Clone, Copy)]
struct Branch {
    parent: bool,
    matched: bool,
    active: bool,
    seen_else: bool,
}
/// Mask bytes, never concatenate active lines: token offsets and UTF16 positions
/// in retained code continue to address the original editor document.
pub fn project<'a>(
    source: &'a str,
    ctx: &SourceContext,
    token: &CancellationToken,
) -> Result<Cow<'a, str>> {
    token.check()?;
    if !source.contains('#') {
        return Ok(Cow::Borrowed(source));
    }
    let mut result = None::<Vec<u8>>;
    let mut branches = Vec::<Branch>::new();
    let mut lexer = Lexer::new();
    let mut offset = 0;
    for line in source.split_inclusive('\n') {
        token.check()?;
        let active = branches.last().is_none_or(|b| b.active);
        let content = line.trim_end_matches(['\r', '\n']);
        let trimmed = if offset == 0 {
            content.strip_prefix('\u{feff}').unwrap_or(content)
        } else {
            content
        }
        .trim_start_matches([' ', '\t']);
        let mut directive = false;
        if (!active || lexer.code()) && trimmed.starts_with('#') {
            let body = &trimmed[1..];
            let end = body
                .find(|c: char| c == ' ' || c == '\t')
                .unwrap_or(body.len());
            let keyword = &body[..end];
            let tail = body[end..].trim_start_matches([' ', '\t']);
            match keyword {
                "if" => {
                    ensure!(end < body.len(), "#if requires a condition");
                    let value = condition(tail, ctx)?;
                    ensure!(
                        branches.len() < 1024,
                        "Conditional branch nesting budget exceeded"
                    );
                    branches.push(Branch {
                        parent: active,
                        matched: value,
                        active: active && value,
                        seen_else: false,
                    });
                    directive = true;
                }
                "elif" => {
                    ensure!(
                        ctx.supports_elif,
                        "#elif requires certified F# 11 or preview language version"
                    );
                    let value = condition(tail, ctx)?;
                    let branch = branches
                        .last_mut()
                        .ok_or_else(|| anyhow::anyhow!("Unmatched #elif"))?;
                    ensure!(!branch.seen_else, "#elif after #else");
                    branch.active = branch.parent && !branch.matched && value;
                    branch.matched |= value;
                    directive = true;
                }
                "else" => {
                    ensure!(
                        tail.is_empty() || tail.starts_with("//"),
                        "Unexpected #else suffix"
                    );
                    let branch = branches
                        .last_mut()
                        .ok_or_else(|| anyhow::anyhow!("Unmatched #else"))?;
                    ensure!(!branch.seen_else, "Duplicate #else");
                    branch.active = branch.parent && !branch.matched;
                    branch.seen_else = true;
                    branch.matched = true;
                    directive = true;
                }
                "endif" => {
                    ensure!(
                        tail.is_empty() || tail.starts_with("//"),
                        "Unexpected #endif suffix"
                    );
                    ensure!(branches.pop().is_some(), "Unmatched #endif");
                    directive = true;
                }
                _ => {}
            }
        }
        if directive || !active {
            let output = result.get_or_insert_with(|| source.as_bytes().to_vec());
            for byte in &mut output[offset..offset + line.len()] {
                if *byte != b'\r' && *byte != b'\n' {
                    *byte = b' ';
                }
            }
        } else {
            lexer.line(line, token)?;
        }
        offset += line.len();
    }
    ensure!(branches.is_empty(), "Unclosed #if");
    Ok(match result {
        Some(bytes) => Cow::Owned(String::from_utf8(bytes)?),
        None => Cow::Borrowed(source),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn context(symbols: &[&str]) -> SourceContext {
        SourceContext::new(
            "/p.fsproj",
            symbols.iter().map(|s| s.to_string()).collect(),
            "net10.0",
            "Debug",
            &["--langversion:preview".into()],
            true,
        )
    }
    #[test]
    fn candidate_prefix_ignores_quoted_directives_and_stops_before_actual_directive() {
        let source = "module M\r\n(* #if COMMENT *)\r\nlet text = \"\"\"\n#if STRING\n\"\"\"\nlet before = 1\n#if REAL\nlet after = 2\n#endif\n";
        let prefix = unconditional_prefix(source, &CancellationToken::new()).unwrap();
        assert!(prefix.contains("let before = 1"));
        assert!(!prefix.contains("let after = 2"));
        assert_eq!(prefix.len(), source.find("#if REAL").unwrap());
        assert!(
            unconditional_prefix("let text = \"unterminated", &CancellationToken::new()).is_err()
        );
        assert!(unconditional_prefix(
            "let text = $$\"\"\"extended\"\"\"",
            &CancellationToken::new()
        )
        .is_err());
    }

    #[test]
    fn projection_keeps_offsets_and_ignores_inactive_lexical_garbage() {
        let source="module M\r\n#if A\r\nlet α = \"🦀\"\r\n#else\r\n\"unterminated (*\r\n#if B\r\nbroken\r\n#endif\r\n#endif\r\nlet after = α\r\n";
        let projected = project(source, &context(&["A"]), &CancellationToken::new()).unwrap();
        assert_eq!(projected.len(), source.len());
        assert!(projected.contains("let α = \"🦀\""));
        assert!(!projected.contains("unterminated"));
        assert_eq!(projected.find("let after"), source.find("let after"));
        assert_eq!(
            projected.matches('\r').count(),
            source.matches('\r').count()
        );
    }
    #[test]
    fn active_comments_strings_and_interpolation_do_not_create_directives() {
        let source="(* nested (* x *)\n#if FAKE\n\"*)\"\n*)\nlet s = @\"literal\n#if NOPE\n\"\nlet t = \"\"\"x\n#endif\n\"\"\"\nlet u = $\"{ \"x\" }\"\n#if A\nlet x = 1\n#else\nlet x = 2\n#endif\n";
        let projected = project(source, &context(&["A"]), &CancellationToken::new()).unwrap();
        assert!(projected.contains("#if FAKE"));
        assert!(projected.contains("#if NOPE"));
        assert!(projected.contains("let x = 1"));
        assert!(!projected.contains("let x = 2"));
    }
    #[test]
    fn condition_grammar_provenance_and_language_are_certified() {
        let ctx = context(&["A"]);
        assert!(condition("!B && A || C // comment", &ctx).unwrap());
        assert!(!condition("true", &ctx).unwrap());
        assert!(condition("true", &context(&["true"])).unwrap());
        assert!(condition("A (* comment *)", &ctx).is_err());
        let unknown = SourceContext::new("/p", vec![], "", "", &[], false);
        assert!(project(
            "#if DEBUG\na\n#endif\n",
            &unknown,
            &CancellationToken::new()
        )
        .is_err());
        assert!(project("let a=1", &unknown, &CancellationToken::new()).is_ok());
        let default =
            SourceContext::new("/p", vec![], "", "", &["--langversion:10.0".into()], true);
        assert!(project(
            "#if A\na\n#elif B\nb\n#endif",
            &default,
            &CancellationToken::new()
        )
        .is_err());
    }
    #[test]
    fn malformed_structure_never_certifies() {
        for source in [
            "#else",
            "#endif",
            "#if A",
            "#if A\n#else\n#else\n#endif",
            "#if A\n#else\n#elif B\n#endif",
            "#if A &&\nx\n#endif",
        ] {
            assert!(
                project(source, &context(&[]), &CancellationToken::new()).is_err(),
                "{source}"
            );
        }
    }
    #[test]
    fn source_instance_selection_never_picks_first_owner_or_variant() {
        let p = |path: &str, files: Vec<String>| Project {
            path: path.into(),
            name: path.into(),
            files,
            references: vec![],
            items: vec![],
            assembly_references: vec![],
            workspace_assembly_references: vec![],
            source_assembly_paths: vec![],
            project_reference_bindings: vec![],
            defines: vec![],
            target_framework: String::new(),
            configuration: String::new(),
            compiler_args: vec![],
            evaluation: String::new(),
            source_membership: vec![],
            membership_reusable: None,
            environment_certificate: None,
            membership_diagnostics: vec![],
            reference_bindings: vec![],
            exact: true,
        };
        let mut model = Model {
            origin: project::ModelOrigin::RawDiscovery,
            evaluated_artifact: None,
            assembly_ownership_version: None,
            validation_metrics: Default::default(),
            root: "/".into(),
            projects: vec![
                p("/A", vec!["/shared.fs".into()]),
                p("/B", vec!["/shared.fs".into(), "/B.fs".into()]),
            ],
            files: vec![],
            exact: true,
            diagnostics: vec![],
            inputs: vec![],
        };
        assert!(model.source_instance_project("/shared.fs", None).is_none());
        assert_eq!(
            model
                .source_instance_project("/shared.fs", Some("/B"))
                .unwrap()
                .path,
            "/B"
        );
        assert!(model
            .source_instance_project("/shared.fs", Some("/unknown"))
            .is_none());
        assert_eq!(
            model.source_instance_project("/B.fs", None).unwrap().path,
            "/B"
        );
        model.projects.push(model.projects[1].clone());
        assert!(model.source_instance_project("/B.fs", Some("/B")).is_none());
        assert!(model.source_instance_project("/B.fs", None).is_none());
    }
    #[test]
    fn context_identity_covers_effective_environment() {
        let a = context(&["A"]);
        let b = context(&["B"]);
        assert_ne!(a.id, b.id);
        assert_eq!(a.clone().cache_key(), a.id);
        let unknown = SourceContext::new(
            "/p.fsproj",
            a.defines.clone(),
            "net10.0",
            "Debug",
            &a.compiler_args,
            false,
        );
        assert_ne!(a.id, unknown.id);
    }
}
