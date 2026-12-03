//! Demand-driven nominal receiver proofs. These facts describe syntax edges,
//! not a replacement global type inference engine. Every successful edge ends
//! at a concrete accessible source declaration in the current snapshot.
use crate::library_types::{self, Identity as LibraryIdentity, LibraryMember, TypeExpr};
use crate::syntax::{ParsedFile, RecordType, TypeAlias, TypeSource};
use crate::{project, Symbol, Workspace};
use anyhow::Result;

const MAX_PROOF_DEPTH: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
struct TypeIdentity {
    path: String,
    token: usize,
    arguments: Vec<TypeArgument>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct TypeArgument {
    path: String,
    token: usize,
    name: String,
}
// Absence is a successful negative lookup in this lookup's certified domain;
// ambiguity, unsupported syntax and missing certificates are always Unknown.
// External alternative lookup may proceed only after Absent, never Unknown.
pub(crate) enum Lookup<T> {
    Absent,
    Resolved(T),
    Unknown,
}
impl<T> Lookup<T> {
    fn from_proof(value: Option<T>) -> Self {
        value.map(Self::Resolved).unwrap_or(Self::Unknown)
    }
    fn resolved(self) -> Option<T> {
        if let Self::Resolved(value) = self {
            Some(value)
        } else {
            None
        }
    }
}
enum AllowedTerm<'a> {
    External(&'a serde_json::Value),
    DocumentModule(usize),
    /// A previously declared child module may shadow a global namespace
    /// at the first component of a source static receiver.
    StaticMethodOwner(Option<&'a str>),
    /// The existing ordered source module lookup selects the export. Terms
    /// (especially opened values) still have to be excluded at every prefix.
    SourceCallModule,
}
type TypeLookup = Lookup<TypeIdentity>;
type DeclarationLookup = Lookup<Symbol>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AttributeEffect {
    AutoOpen,
    RequireQualifiedAccess,
    Other,
    Unknown,
}

#[derive(Default)]
struct NamespaceRoot {
    name: String,
    checked: std::collections::HashSet<String>,
    blocked: bool,
}

pub(crate) struct ProofState {
    namespace_root: NamespaceRoot,
    active: std::collections::HashSet<(String, usize, bool)>,
    memo: std::collections::HashMap<(String, usize, bool), Option<TypeIdentity>>,
    candidates: std::collections::HashMap<String, Vec<String>>,
    modules: std::collections::HashMap<
        (String, String),
        Vec<(String, crate::syntax::ModuleScope, bool)>,
    >,
    nominal: std::collections::HashMap<(String, String), Vec<String>>,
    attributes: std::collections::HashMap<(String, usize), AttributeEffect>,
    pairs: std::collections::HashMap<(String, usize, String), Option<Symbol>>,
    retained_bytes: usize,
    remaining: usize,
    pub exhausted: bool,
    pub metadata_used: bool,
    pub builtins_used: bool,
    pub import_contexts: std::collections::HashSet<String>,
    pub lookup_blocker: Option<String>,
    pub trace_references: bool,
    pub reference_notes: std::collections::HashMap<(String, usize), String>,
}
impl Default for ProofState {
    fn default() -> Self {
        Self {
            namespace_root: Default::default(),
            active: Default::default(),
            memo: Default::default(),
            candidates: Default::default(),
            modules: Default::default(),
            nominal: Default::default(),
            attributes: Default::default(),
            pairs: Default::default(),
            retained_bytes: 0,
            remaining: 16_384,
            exhausted: false,
            metadata_used: false,
            builtins_used: false,
            import_contexts: Default::default(),
            lookup_blocker: None,
            trace_references: false,
            reference_notes: Default::default(),
        }
    }
}

impl ProofState {
    pub(crate) fn observe_namespace_root(&mut self, path: &str, parsed: &ParsedFile) {
        let certificate = &mut self.namespace_root;
        let root = &certificate.name;
        if root.is_empty() || certificate.blocked || certificate.checked.contains(path) {
            return;
        }
        // Unsupported structural syntax containing the namespace spelling may
        // hide a declaration. A completed RHS cannot export a namespace.
        let root_offsets = parsed
            .tokens
            .iter()
            .filter(|t| t.ident && t.text == *root)
            .map(|t| t.start)
            .take(257)
            .collect::<Vec<_>>();
        let uncertain = parsed.uncertain.iter().any(|u| {
            if u.local_binding_scope.is_some()
                || u.name.as_deref().is_some_and(|n| n != root)
                || u.binding_names
                    .as_ref()
                    .is_some_and(|names| !names.contains(root))
            {
                return false;
            }
            let first = root_offsets.partition_point(|&offset| offset < u.start);
            root_offsets
                .get(first)
                .is_some_and(|&offset| offset < u.end)
        });
        if root_offsets.len() > 256
            || uncertain
            || certificate.checked.len() >= 64
            || parsed.tokens.is_empty() && !parsed.supported
            || parsed.aliases.iter().any(|a| a.name == *root)
            || parsed
                .owned_types
                .iter()
                .any(|t| t.name.rsplit('.').next() == Some(root))
            || parsed
                .modules
                .iter()
                .any(|m| m.name.split('.').skip(1).any(|p| p == root))
        {
            certificate.blocked = true;
        } else {
            certificate.checked.insert(path.to_owned());
        }
    }
    pub(crate) fn clear_context(&mut self) {
        self.namespace_root = Default::default();
        self.active.clear();
        self.memo.clear();
        self.candidates.clear();
        self.modules.clear();
        self.nominal.clear();
        self.attributes.clear();
        self.pairs.clear();
        self.reference_notes.clear();
        self.lookup_blocker = None;
        self.retained_bytes = 0;
    }
}

fn nominal_name(text: &str) -> Option<String> {
    let mut parts = Vec::new();
    for raw in text.trim().split('.') {
        let part = raw.trim();
        if let Some(escaped) = part.strip_prefix("``").and_then(|p| p.strip_suffix("``")) {
            if escaped.is_empty() {
                return None;
            }
            parts.push(escaped.to_string());
        } else if !part.is_empty()
            && part.chars().enumerate().all(|(i, c)| {
                c == '_'
                    || (i == 0 && unicode_ident::is_xid_start(c))
                    || (i > 0 && (unicode_ident::is_xid_continue(c) || c == '\''))
            })
        {
            parts.push(part.to_string());
        } else {
            return None;
        }
    }
    Some(parts.join("."))
}
fn nominal_application(text: &str) -> Option<(String, Vec<String>)> {
    let text = text.trim();
    let Some(open) = text.find('<') else {
        return nominal_name(text).map(|n| (n, Vec::new()));
    };
    let name = nominal_name(&text[..open])?;
    let inner = text[open + 1..].strip_suffix('>')?;
    let mut arguments = Vec::new();
    let mut start = 0;
    let mut nesting = 0usize;
    for (i, c) in inner.char_indices() {
        match c {
            '<' => nesting += 1,
            '>' => nesting = nesting.checked_sub(1)?,
            ',' if nesting == 0 => {
                arguments.push(inner[start..i].trim().to_string());
                start = i + 1;
            }
            _ => {}
        }
    }
    if nesting != 0 {
        return None;
    }
    arguments.push(inner[start..].trim().to_string());
    if arguments.iter().any(|s| s.is_empty()) {
        return None;
    }
    Some((name, arguments))
}

fn supported(parsed: &ParsedFile, token: usize) -> bool {
    parsed.tokens.get(token).is_some_and(|t| {
        !parsed.uncertain.iter().any(|u| {
            u.start <= t.start && t.start < u.end && u.name.as_ref().is_none_or(|n| n == &t.text)
        })
    })
}

// An explicit type header has a source identity even when its container's
// value/import environment requires forward analysis. This only qualifies a
// declaration selected by full owner, arity, visibility and uniqueness; it
// never discharges uncertainty for uses, receivers or reference-domain closure.
fn nominal_declaration_supported(parsed: &ParsedFile, token: usize) -> bool {
    parsed
        .nominal_declarations
        .iter()
        .any(|declaration| declaration.token == token)
        && parsed.tokens.get(token).is_some_and(|t| {
            !parsed.uncertain.iter().any(|u| {
                u.start <= t.start
                    && t.start < u.end
                    && u.name.as_ref().is_none_or(|n| n == &t.text)
                    && u.reason != "Recursive modules need forward scope analysis"
            })
        })
}

// This certificate is only about names escaping a complete ordinary RHS.
// It never makes an uncertain expression supported for type/receiver inference.
fn uncertainty_can_bind_name(
    span: &crate::syntax::UncertainSpan,
    owner_path: &str,
    path: &str,
    offset: usize,
    name: &str,
) -> bool {
    if span
        .binding_names
        .as_ref()
        .is_some_and(|names| !names.iter().any(|n| n == name))
    {
        return false;
    }
    if let Some([start, end]) = span.local_binding_scope {
        if start <= span.start
            && span.end <= end
            && start < end
            && (owner_path != path || offset < start || offset >= end)
        {
            return false;
        }
    }
    true
}

// A completed name-specific pattern ambiguity cannot change the record-label
// environment outside its lexical scope. Structural uncertainty remains a
// barrier even when recovery reports an earlier end byte.
fn label_environment_supported(parsed: &ParsedFile, offset: usize) -> bool {
    !parsed
        .uncertain
        .iter()
        .any(|span| span.start < offset && (span.name.is_none() || offset < span.end))
}

impl Workspace {
    pub(crate) fn attribute_effect(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        attribute: &crate::syntax::AppliedAttribute,
    ) -> Result<AttributeEffect> {
        let key = (path.to_string(), attribute.token);
        if let Some(effect) = self.type_proofs.attributes.get(&key) {
            return Ok(*effect);
        }
        // Insert an in-progress blocker. Recursive abbreviation/import graphs
        // cannot certify their own attribute identity.
        self.type_proofs
            .attributes
            .insert(key.clone(), AttributeEffect::Unknown);
        let suffixed = format!("{}Attribute", attribute.type_name);
        let mut identity = self.library_named_type(path, parsed, attribute.token, &suffixed, 1)?;
        if identity.is_none() {
            let simple = suffixed.rsplit('.').next().unwrap_or(&suffixed);
            let absent = !self.source_name_shadow(path, parsed, attribute.token, simple, false)?
                && self.ensure_builtins(path)?
                && self
                    .import_environment(path)
                    .unwrap()
                    .type_names(&self.index.db, simple)?
                    .is_some_and(|entries| entries.is_empty());
            if absent {
                identity = self.library_named_type(
                    path,
                    parsed,
                    attribute.token,
                    &attribute.type_name,
                    1,
                )?;
            }
        }
        let effect = match identity {
            Some(TypeExpr::Source { .. }) => AttributeEffect::Other,
            Some(TypeExpr::Named { identity, .. }) => match identity.full_name.as_str() {
                "Microsoft.FSharp.Core.AutoOpenAttribute"
                    if identity.assembly_name.split(',').next() == Some("FSharp.Core") =>
                {
                    AttributeEffect::AutoOpen
                }
                "Microsoft.FSharp.Core.RequireQualifiedAccessAttribute"
                    if identity.assembly_name.split(',').next() == Some("FSharp.Core") =>
                {
                    AttributeEffect::RequireQualifiedAccess
                }
                _ => AttributeEffect::Other,
            },
            _ => AttributeEffect::Unknown,
        };
        self.type_proofs.attributes.insert(key, effect);
        Ok(effect)
    }
    pub(crate) fn effective_imports(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
    ) -> Result<Vec<crate::syntax::Import>> {
        self.effective_imports_since(path, parsed, token, 0)
    }
    pub(crate) fn effective_imports_since(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
        after: usize,
    ) -> Result<Vec<crate::syntax::Import>> {
        let offset = parsed.tokens[token].start;
        let current = parsed.module_at(token).unwrap_or("");
        let mut imports = parsed.opens.clone();
        for attribute in parsed.attributes.iter().filter(|a| {
            a.owner_kind == "module"
                && a.owner_end > after
                && a.owner_end <= offset
                && offset < a.scope_end
        }) {
            let parent = attribute.owner.rsplit_once('.').map(|p| p.0).unwrap_or("");
            if !parent.is_empty()
                && current != parent
                && !current.starts_with(&format!("{parent}."))
            {
                continue;
            }
            let name = match self.attribute_effect(path, parsed, attribute)? {
                AttributeEffect::AutoOpen => attribute.owner.clone(),
                AttributeEffect::Unknown => String::new(),
                _ => continue,
            };
            imports.push(crate::syntax::Import {
                name,
                offset: attribute.owner_end,
                scope_end: attribute.scope_end,
            });
        }
        imports.sort_by_key(|o| o.offset);
        Ok(imports)
    }
    fn record_qualification(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        record: &RecordType,
    ) -> Result<Option<bool>> {
        let mut required = record.require_qualified_access;
        for attribute in parsed
            .attributes
            .iter()
            .filter(|a| a.owner_kind == "type" && a.owner == record.name)
        {
            match self.attribute_effect(path, parsed, attribute)? {
                AttributeEffect::RequireQualifiedAccess => required = true,
                AttributeEffect::Unknown => return Ok(None),
                _ => {}
            }
        }
        Ok(Some(required))
    }
    fn proof_step(&mut self, depth: usize) -> bool {
        if self.cancellation.is_cancelled() {
            return false;
        }
        if depth >= MAX_PROOF_DEPTH || self.type_proofs.remaining == 0 {
            self.type_proofs.exhausted = true;
            return false;
        }
        self.type_proofs.remaining -= 1;
        self.index.counters.type_proof_steps += 1;
        true
    }
    fn nominal_candidate_paths(&mut self, name: &str) -> Result<Vec<String>> {
        if let Some(paths) = self.type_proofs.candidates.get(name) {
            return Ok(paths.clone());
        }
        self.ensure_name_coverage(name)?;
        let paths = self.index.candidate_paths(name)?;
        // Store file identities only. Transient syntax summaries are never
        // accumulated to accelerate a repository-wide lookup.
        let bytes = paths.iter().map(|p| p.len() + 32).sum::<usize>() + name.len();
        if self.type_proofs.retained_bytes + bytes <= 4 * 1024 * 1024 {
            self.type_proofs.retained_bytes += bytes;
            self.type_proofs
                .candidates
                .insert(name.into(), paths.clone());
        }
        Ok(paths)
    }
    fn type_candidate_paths(&mut self, origin: &str, name: &str) -> Result<Vec<String>> {
        let key = (origin.to_owned(), name.to_owned());
        if let Some(paths) = self.type_proofs.nominal.get(&key) {
            return Ok(paths.clone());
        }
        // Compiler order applies before materializing summaries. Later files
        // cannot affect this lookup, even when their raw postings share a name.
        // Keep the origin in the memo key: a proof may follow an annotation in
        // another file with a different visible prefix during the same request.
        let visible = self.visible_files(origin);
        let mut found = Vec::new();
        for path in self.nominal_candidate_paths(name)? {
            if !self.query_domain.contains(&path) || !visible.contains(&path) {
                continue;
            }
            self.cancellation.check()?;
            if self.ambiguous_instance(&path) {
                found.push(path);
                continue;
            }
            let parsed = self.parsed(&path)?;
            if (parsed.tokens.is_empty() && !parsed.supported)
                || parsed
                    .owned_types
                    .iter()
                    .any(|r| r.name.rsplit('.').next() == Some(name))
            {
                found.push(path);
            }
        }
        let bytes = found.iter().map(|p| p.len() + 32).sum::<usize>() + name.len() + origin.len();
        if self.type_proofs.retained_bytes + bytes <= 4 * 1024 * 1024 {
            self.type_proofs.retained_bytes += bytes;
            self.type_proofs.nominal.insert(key, found.clone());
        }
        Ok(found)
    }
    fn module_facts(
        &mut self,
        origin: &str,
        name: &str,
    ) -> Result<Vec<(String, crate::syntax::ModuleScope, bool)>> {
        let key = (origin.to_owned(), name.to_owned());
        if let Some(facts) = self.type_proofs.modules.get(&key) {
            return Ok(facts.clone());
        }
        let visible = self.visible_files(origin);
        let mut facts = Vec::new();
        for path in self.nominal_candidate_paths(name)? {
            if !self.query_domain.contains(&path) || !visible.contains(&path) {
                continue;
            }
            if self.ambiguous_instance(&path) {
                facts.push((
                    path,
                    crate::syntax::ModuleScope {
                        name: String::new(),
                        start: 0,
                        end: usize::MAX,
                        kind: crate::syntax::ScopeKind::Unknown,
                    },
                    false,
                ));
                continue;
            }
            let owner = self.parsed(&path)?;
            if owner.tokens.is_empty() && !owner.supported {
                facts.push((
                    path,
                    crate::syntax::ModuleScope {
                        name: String::new(),
                        start: 0,
                        end: usize::MAX,
                        kind: crate::syntax::ScopeKind::Unknown,
                    },
                    false,
                ));
                continue;
            }
            for module in owner
                .modules
                .iter()
                .filter(|m| m.name.rsplit('.').next() == Some(name))
            {
                let valid = !owner
                    .uncertain
                    .iter()
                    .any(|u| u.start <= module.start && module.start < u.end);
                facts.push((path.clone(), module.clone(), valid));
            }
        }
        let bytes = facts
            .iter()
            .map(|(p, m, _)| p.len() + m.name.len() + 64)
            .sum::<usize>()
            + name.len()
            + origin.len();
        if self.type_proofs.retained_bytes + bytes <= 4 * 1024 * 1024 {
            self.type_proofs.retained_bytes += bytes;
            self.type_proofs.modules.insert(key, facts.clone());
        }
        Ok(facts)
    }
    pub(crate) fn has_member_syntax(parsed: &ParsedFile, token: usize) -> bool {
        parsed.method_calls.iter().any(|m| m.member == token)
            || parsed.method_declarations.iter().any(|m| m.token == token)
            || parsed.member_accesses.iter().any(|m| m.token == token)
            || parsed
                .record_types
                .iter()
                .any(|r| r.fields.iter().any(|f| f.token == token))
            || parsed.binding_types.iter().any(
                |f| matches!(&f.source, TypeSource::Record {fields,..} if fields.contains(&token)),
            )
            || parsed
                .record_expressions
                .iter()
                .any(|r| r.fields.contains(&token))
    }

    pub(crate) fn member_binding(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
    ) -> Result<Option<Symbol>> {
        self.member_binding_depth(path, parsed, token, 0)
    }

    fn member_binding_depth(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
        depth: usize,
    ) -> Result<Option<Symbol>> {
        if !self.proof_step(depth) || !supported(parsed, token) {
            return Ok(None);
        }
        let name = &parsed.tokens[token].text;
        if parsed.method_calls.iter().any(|m| m.member == token)
            || (parsed.method_declarations.iter().any(|m| m.token == token)
                && !parsed
                    .record_types
                    .iter()
                    .flat_map(|r| &r.fields)
                    .any(|f| f.token == token))
        {
            return self.method_binding(path, parsed, token, depth + 1);
        }
        let mut static_access = false;
        for record in &parsed.record_types {
            if record.fields.iter().any(|f| f.token == token) {
                return Ok(Some(
                    self.source_symbol(path, parsed, token, name, false, true),
                ));
            }
        }
        let receiver =
            if let Some(record) = parsed
                .record_expressions
                .iter()
                .find(|r| r.fields.contains(&token))
            {
                self.record_receiver_type(path, parsed, record, depth + 1)?
            } else if let Some(access) = parsed.member_accesses.iter().find(|m| m.token == token) {
                let known = if let Some(source) = &access.source {
                    self.source_type(path, parsed, token, source, depth + 1)?
                } else {
                    self.value_type(path, parsed, access.receiver, depth + 1)?
                };
                if known.is_some() {
                    known
                } else if let Some(fresh) =
                    self.fresh_parameter_type(path, parsed, token, access.receiver)
                {
                    Some(fresh)
                } else if access.source.is_none()
                    && self.resolve(path, parsed, access.receiver)?.is_none()
                {
                    if let Some(qualifier) = parsed.qualifier(token) {
                        let identity =
                            self.named_type(path, parsed, access.receiver, &qualifier, depth + 1)?;
                        static_access = identity.is_some();
                        identity
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else if let Some(fact) = parsed.binding_types.iter().find(
                |f| matches!(&f.source,TypeSource::Record {fields,..} if fields.contains(&token)),
            ) {
                self.binding_type(path, parsed, fact.binding, depth + 1)?
            } else {
                None
            };
        let Some(identity) = receiver else {
            return Ok(None);
        };
        self.member_of_type(
            identity,
            path,
            parsed,
            token,
            name,
            static_access,
            depth + 1,
        )
    }

    fn primitive_annotation(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
        name: &str,
    ) -> Result<Option<&'static str>> {
        let name = name.trim();
        if !matches!(name, "int" | "string") {
            return Ok(None);
        }
        if self.source_name_shadow(path, parsed, token, name, false)?
            || !self.ensure_builtins(path)?
        {
            return Ok(None);
        }
        let Some(ty) = self.import_environment(path).unwrap().unique_type(name, 0) else {
            return Ok(None);
        };
        let identity = ty["canonicalType"]["identity"]["fullName"]
            .as_str()
            .unwrap_or("");
        Ok(match identity {
            "System.Int32" => Some("int"),
            "System.String" => Some("string"),
            _ => None,
        })
    }
    /// A direct, single-formal forwarder can select a parameter label or
    /// an ordinary equality operand. Both routes need the caller's complete
    /// term environment, including source and assembly AutoOpen modules.
    pub(crate) fn call_argument_binding(
        &mut self,
        path: &str,
        p: &ParsedFile,
        token: usize,
    ) -> Result<Option<Symbol>> {
        let Ok(i) = p
            .call_argument_name_candidates
            .binary_search_by_key(&token, |c| c.token)
        else {
            return Ok(None);
        };
        let candidate = &p.call_argument_name_candidates[i];
        let Some(head) = candidate.callee.filter(|_| candidate.forwarded) else {
            return Ok(None);
        };
        if self.builtin_path.is_none()
            || self.possible_signature_context(path, false)
            || !p.opens.is_empty()
            || !p.attributes.is_empty()
            || !p.aliases.is_empty()
            || !p.uncertain.is_empty()
            || !p.potential_bindings.is_empty()
        {
            return Ok(None);
        }
        let Some(receiver) = p.qualifier(head) else {
            return Ok(None);
        };
        if receiver.contains('.') {
            return Ok(None);
        }
        if p.modules.len() == 2 && p.owned_types.is_empty() {
            return self.qualified_function_operand(path, p, token, head, &receiver);
        }
        if p.modules.len() != 1 || p.owned_types.len() != 1 || p.record_types.len() != 1 {
            return Ok(None);
        }
        let record = &p.record_types[0];
        let expected = format!("{}.{}", p.modules[0].name, receiver);
        if record.kind != "class"
            || record.name != expected
            || record.token >= head
            || record.base_type.is_some()
            || !record.type_parameters.is_empty()
        {
            return Ok(None);
        }
        let mut methods = p
            .method_declarations
            .iter()
            .filter(|m| m.type_token == record.token && m.name == p.tokens[head].text);
        let Some(m) = methods.next() else {
            return Ok(None);
        };
        if methods.next().is_some() || !m.supported || !m.is_static || m.parameters.len() != 1 {
            return Ok(None);
        }
        let Some(parameter) = m.parameters[0].binding else {
            return Ok(None);
        };
        let Some(d) = p.declaration_at(parameter) else {
            return Ok(None);
        };
        if d.kind != "parameter" || d.name != p.tokens[token].text {
            return Ok(None);
        }
        let receiver_token = head - 2;
        let Lookup::Resolved(TypeExpr::Source {
            path: owner,
            token: ty,
            ..
        }) = self.qualified_nominal_receiver(path, p, receiver_token, &receiver, 0)?
        else {
            return Ok(None);
        };
        if owner != path || ty != record.token {
            return Ok(None);
        }
        let method = self.method_binding(path, p, head, 0)?;
        if method
            .as_ref()
            .is_none_or(|mtd| mtd.path != path || mtd.token != m.token)
        {
            return Ok(None);
        }
        Ok(Some(
            self.source_symbol(path, p, parameter, &d.name, true, false),
        ))
    }

    fn qualified_function_operand(
        &mut self,
        path: &str,
        p: &ParsedFile,
        token: usize,
        head: usize,
        root: &str,
    ) -> Result<Option<Symbol>> {
        let Some(owner) = p.module_at(head) else {
            return Ok(None);
        };
        let qualified = format!("{owner}.{root}");
        let Some(module) = p
            .modules
            .iter()
            .find(|m| m.name == qualified && m.end <= p.tokens[head].start)
        else {
            return Ok(None);
        };
        let mut heads = p.declarations.iter().filter(|d| {
            d.top_level
                && d.name == p.tokens[head].text
                && p.declaration_module(d) == Some(module.name.as_str())
        });
        let Some(function) = heads.next() else {
            return Ok(None);
        };
        if heads.next().is_some()
            || !p.function_value_heads.contains(&function.token)
            || !p.pattern_declarations.is_empty()
        {
            return Ok(None);
        }
        let Some(local) = p
            .lexical_binding(token)
            .filter(|d| d.kind == "parameter" && !d.top_level)
        else {
            return Ok(None);
        };
        let root_token = head - 2;
        if !self.term_qualification_clear_except(
            path,
            p,
            root_token,
            root,
            0,
            Some(AllowedTerm::DocumentModule(module.start)),
        )? || !matches!(
            self.library_named_type_proof(path, p, root_token, root, 0)?,
            Lookup::Absent
        ) {
            return Ok(None);
        }
        let selected = self.resolve(path, p, head)?;
        if selected
            .as_ref()
            .is_none_or(|s| s.path != path || s.token != function.token)
        {
            return Ok(None);
        }
        Ok(Some(self.source_symbol(
            path,
            p,
            local.token,
            &local.name,
            true,
            false,
        )))
    }

    fn local_static_receiver_module<'a>(
        parsed: &ParsedFile,
        token: usize,
        qualifier: &'a str,
        record: &RecordType,
    ) -> Option<&'a str> {
        let (root, name) = qualifier.split_once('.')?;
        let parent = parsed.module_at(token)?;
        let module = format!("{parent}.{root}");
        let offset = parsed.tokens[token].start;
        if name.contains('.') || record.name != format!("{module}.{name}") {
            return None;
        }
        let owner = parsed.modules.iter().find(|m| {
            m.name == module && m.start <= record.start && record.start < m.end && m.end <= offset
        })?;
        let later_import = parsed
            .opens
            .iter()
            .any(|o| owner.end <= o.offset && o.offset < offset && offset < o.scope_end)
            || parsed.attributes.iter().any(|a| {
                a.owner_kind == "module"
                    && owner.end <= a.owner_end
                    && a.owner_end <= offset
                    && offset < a.scope_end
            });
        (!later_import).then_some(root)
    }

    fn method_binding(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
        depth: usize,
    ) -> Result<Option<Symbol>> {
        if !self.proof_step(depth) {
            return Ok(None);
        }
        if let Some(method) = parsed.method_declarations.iter().find(|m| m.token == token) {
            if method.supported {
                return Ok(Some(self.source_symbol(
                    path,
                    parsed,
                    token,
                    &method.name,
                    false,
                    true,
                )));
            }
            return Ok(None);
        }
        let Some(call) = parsed.method_calls.iter().find(|c| c.member == token) else {
            return Ok(None);
        };
        let Some(qualifier) = parsed.qualifier(token) else {
            return Ok(None);
        };
        if self.builtin_path.is_none() {
            return Ok(None);
        }
        // A receiver value and a nominal static owner are separate lookup
        // domains. A bound value may never fall through to a same-spelled type.
        let instance = self.value_type(path, parsed, call.receiver, depth + 1)?;
        let (identity, static_access) = if let Some(identity) = instance {
            (identity, false)
        } else {
            if self.resolve(path, parsed, call.receiver)?.is_some() {
                return Ok(None);
            }
            let Some(identity) =
                self.named_type(path, parsed, call.receiver, &qualifier, depth + 1)?
            else {
                return Ok(None);
            };
            (identity, true)
        };
        let loaded = if identity.path == path {
            None
        } else {
            Some(self.parsed(&identity.path)?)
        };
        let owner = loaded.as_ref().unwrap_or(parsed);
        let Some(record) = owner
            .record_types
            .iter()
            .find(|r| r.token == identity.token)
        else {
            return Ok(None);
        };
        if record.base_type.is_some()
            || !record.type_parameters.is_empty()
            || (!static_access && record.kind != "class")
        {
            return Ok(None);
        }
        let local_root = if identity.path == path {
            Self::local_static_receiver_module(parsed, token, &qualifier, record)
        } else {
            None
        };
        if static_access
            && !self.term_qualification_clear_except(
                path,
                parsed,
                call.receiver,
                &qualifier,
                depth + 1,
                Some(AllowedTerm::StaticMethodOwner(local_root)),
            )?
        {
            return Ok(None);
        }
        let methods = owner
            .method_declarations
            .iter()
            .filter(|m| m.owner == record.name && m.name == parsed.tokens[token].text)
            .collect::<Vec<_>>();
        if methods.is_empty() {
            return Ok(None);
        }
        // With one ordinary static declaration there is no overload choice to
        // infer. Literal classification is needed only for a competing family.
        if static_access && methods.len() == 1 {
            let method = methods[0];
            if method.supported
                && method.is_static
                && method.parameters.len() == call.args.len()
                && self.nominal_accessible(
                    &identity.path,
                    owner,
                    method.token,
                    &method.accessibility,
                    path,
                    parsed,
                    token,
                )
            {
                return Ok(Some(self.source_symbol(
                    &identity.path,
                    owner,
                    method.token,
                    &method.name,
                    false,
                    true,
                )));
            }
            return Ok(None);
        }
        let mut selected = Vec::new();
        for method in methods {
            if !method.supported
                || method.is_static != static_access
                || (!static_access && method.member_accessibility != "public")
                || method.parameters.len() != 1
                || !self.nominal_accessible(
                    &identity.path,
                    owner,
                    method.token,
                    &method.accessibility,
                    path,
                    parsed,
                    token,
                )
            {
                return Ok(None);
            }
            let parameter = &method.parameters[0];
            // An inapplicable instance member can leave extension lookup
            // relevant. Require the argument and parameter identities, including
            // a closed primitive alias environment, even for a sole member.
            let kind = if static_access {
                self.primitive_annotation(
                    &identity.path,
                    owner,
                    parameter.token,
                    &parameter.type_name,
                )?
            } else {
                self.factory_primitive(
                    &identity.path,
                    owner,
                    parameter.token,
                    &parameter.type_name,
                )?
            };
            let Some(kind) = kind else {
                return Ok(None);
            };
            let matches = matches!(call.args.as_slice(),[crate::syntax::ArgumentSource::IntrinsicLiteral(crate::syntax::IntrinsicLiteral::String)] if kind=="string")
                || matches!(call.args.as_slice(),[crate::syntax::ArgumentSource::IntrinsicLiteral(crate::syntax::IntrinsicLiteral::UnsuffixedDecimalInt32)] if kind=="int");
            if matches {
                selected.push(method);
            }
        }
        if selected.len() != 1 {
            return Ok(None);
        }
        Ok(Some(self.source_symbol(
            &identity.path,
            owner,
            selected[0].token,
            &selected[0].name,
            false,
            true,
        )))
    }

    // A deliberately closed source-export envelope. Positive identity is selected
    // by ordered, fully owned scopes, never by global spelling uniqueness. The
    // complete external inventories are negative dependencies; partial provider
    // inventories cannot authorize this route. Unknown syntax/implicit imports
    // remain blockers, including source instances with no usable summary.
    fn ordered_source_export(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
        depth: usize,
    ) -> Result<Option<(Symbol, Option<crate::syntax::PatternDeclaration>)>> {
        let bare_pattern = parsed.uncertain.iter().any(|u| {
            u.start == parsed.tokens[token].start
                && u.name.as_deref() == Some(parsed.tokens[token].text.as_str())
                && u.reason == "Uppercase pattern requires constructor/literal lookup"
        });
        let supported_use = parsed.uncertain.iter().all(|u| {
            !(u.start <= parsed.tokens[token].start
                && parsed.tokens[token].start < u.end
                && u.name
                    .as_deref()
                    .is_none_or(|n| n == parsed.tokens[token].text))
                || bare_pattern
                    && u.start == parsed.tokens[token].start
                    && u.reason == "Uppercase pattern requires constructor/literal lookup"
        });
        // Argument labels belong to the callee's formal-parameter namespace.
        // A declined call-argument proof must never become an ordinary export.
        if !self.proof_step(depth)
            || parsed.possible_named_argument(token)
            || !supported_use
            || !self.context_exact(path)
            || self.ambiguous_instance(path)
            || !parsed.aliases.is_empty()
            || !self.ensure_builtins(path)?
        {
            return Ok(None);
        }
        let pattern = bare_pattern
            || parsed
                .pattern_bindings
                .iter()
                .any(|p| p.constructor == token);
        if (parsed.non_value_tokens.contains(&token) && !pattern)
            || parsed.type_uses.iter().any(|u| u.token == token)
            || parsed.explicit_constructor_heads.contains(&token)
        {
            return Ok(None);
        }
        let offset = parsed.tokens[token].start;
        let leaf = &parsed.tokens[token].text;
        let qualifier = parsed.qualifier(token);
        // Relative multicomponent prefixes and abbreviations need their own
        // captured-prefix proof. Do not infer them from the final component.
        if qualifier.as_ref().is_some_and(|q| q.contains('.')) {
            return Ok(None);
        }
        let root = qualifier.as_deref().unwrap_or(leaf);
        if parsed
            .declarations
            .iter()
            .chain(&parsed.potential_bindings)
            .any(|d| {
                d.name == root
                    && d.visible_start <= offset
                    && offset < d.scope_end
                    && !(bare_pattern && d.token == token)
            })
        {
            return Ok(None);
        }
        let imports = self.effective_imports(path, parsed, token)?;
        let imports = imports
            .iter()
            .filter(|i| i.offset < offset && offset < i.scope_end)
            .collect::<Vec<_>>();
        if imports
            .iter()
            .any(|i| i.name.is_empty() || i.name.starts_with("global."))
        {
            return Ok(None);
        }
        let mut names = std::collections::BTreeSet::from([leaf.clone(), root.to_owned()]);
        for import in &imports {
            names.extend(import.name.split('.').map(str::to_owned));
        }
        // Known assembly opens cannot contribute any of the spellings below:
        // absence is checked across every selected external declaration domain.
        if self
            .import_environment(path)
            .unwrap()
            .assembly_auto_opens()
            .is_none()
        {
            self.record_provider_import_blocker(path, &format!("ordered source lookup of {leaf}"));
            return Ok(None);
        }
        let environment = self.import_environment(path).unwrap();
        for name in &names {
            // Stronger than a path-specific exclusion: this initial envelope
            // admits only spellings absent from all selected external domains.
            if !environment
                .type_names(&self.index.db, name)?
                .is_some_and(|v| v.is_empty())
                || !environment
                    .term_names(&self.index.db, name)?
                    .is_some_and(|v| v.is_empty())
                || !environment
                    .scope_names(&self.index.db, name)?
                    .is_some_and(|v| v.is_empty())
            {
                return Ok(None);
            }
        }
        let visible = self.visible_files(path);
        if visible.iter().any(|f| project::signature(f)) {
            return Ok(None);
        }
        let mut paths = std::collections::BTreeSet::new();
        for name in &names {
            paths.extend(
                self.nominal_candidate_paths(name)?
                    .into_iter()
                    .filter(|f| visible.contains(f)),
            );
        }
        let mut modules = Vec::new();
        let mut types = Vec::new();
        let mut terms = Vec::new();
        let mut exports = Vec::new();
        for file in paths {
            if !self.proof_step(depth + 1) || self.ambiguous_instance(&file) {
                return Ok(None);
            }
            let loaded = if file == path {
                None
            } else {
                Some(self.parsed(&file)?)
            };
            let owner = loaded.as_ref().unwrap_or(parsed);
            // Attributes may contribute implicit names or qualification rules.
            // A future proof may narrow these blockers; spelling cannot do so.
            let local_pattern_uncertainty_only = !owner.uncertain.is_empty()
                && owner.uncertain.iter().all(|u| {
                    u.reason == "Uppercase pattern requires constructor/literal lookup"
                        && owner.potential_bindings.iter().any(|d| {
                            !d.top_level
                                && owner.tokens[d.token].start == u.start
                                && u.name.as_deref() == Some(d.name.as_str())
                        })
                });
            if (!owner.supported && !local_pattern_uncertainty_only)
                || !owner.attributes.is_empty()
                || !owner.aliases.is_empty()
            {
                return Ok(None);
            }
            modules.extend(
                owner
                    .modules
                    .iter()
                    .filter(|m| file != path || m.start < offset)
                    .map(|m| (file.clone(), m.name.clone(), m.start)),
            );
            types.extend(
                owner
                    .owned_types
                    .iter()
                    .filter(|m| file != path || m.start < offset)
                    .map(|m| (file.clone(), m.name.clone(), m.start)),
            );
            for d in owner
                .declarations
                .iter()
                .filter(|d| d.top_level && (file != path || d.visible_start <= offset))
            {
                let Some(scope) = owner.declaration_module(d) else {
                    return Ok(None);
                };
                let full = format!("{scope}.{}", d.name);
                terms.push(full.clone());
                if d.name == *leaf
                    && self.nominal_accessible(
                        &file,
                        owner,
                        d.token,
                        &d.accessibility,
                        path,
                        parsed,
                        token,
                    )
                {
                    exports.push((
                        full,
                        self.source_symbol(&file, owner, d.token, leaf, false, false),
                        None,
                    ));
                }
            }
            for d in owner
                .pattern_declarations
                .iter()
                .filter(|d| d.top_level && (file != path || d.scope_start <= offset))
            {
                // Active patterns/literals also compete with union cases.
                terms.push(format!("{}.{}", d.module, d.name));
                if let Some(owner) = &d.type_owner {
                    terms.push(format!("{owner}.{}", d.name));
                }
                if d.name != *leaf
                    || d.kind != "union-case"
                    || !self.nominal_accessible(
                        &file,
                        owner,
                        d.token,
                        &d.accessibility,
                        path,
                        parsed,
                        token,
                    )
                {
                    continue;
                }
                let Some(type_owner) = &d.type_owner else {
                    return Ok(None);
                };
                if owner.type_aliases.iter().any(|a| a.name == *type_owner) {
                    return Ok(None);
                }
                let declared_type = owner
                    .nominal_declarations
                    .iter()
                    .filter(|n| &n.name == type_owner)
                    .collect::<Vec<_>>();
                if declared_type.len() != 1
                    || !self.nominal_accessible(
                        &file,
                        owner,
                        declared_type[0].token,
                        &declared_type[0].accessibility,
                        path,
                        parsed,
                        token,
                    )
                {
                    continue;
                }
                let symbol = self.source_symbol(&file, owner, d.token, leaf, false, false);
                exports.push((
                    format!("{type_owner}.{leaf}"),
                    symbol.clone(),
                    Some(d.clone()),
                ));
                if !d.qualified_only {
                    exports.push((format!("{}.{leaf}", d.module), symbol, Some(d.clone())));
                }
            }
            if modules.len() + types.len() + terms.len() + exports.len() > 4096 {
                return Ok(None);
            }
        }
        // Absolute ordinary opens are admitted only when their first component
        // cannot itself have been captured through an earlier open or binding.
        // Missing/relative/implicitly supplied open targets remain Unknown.
        for import in &imports {
            let first = import.name.split('.').next().unwrap();
            if modules
                .iter()
                .any(|(_, m, _)| m.rsplit('.').next() == Some(first) && m != first)
                || types
                    .iter()
                    .any(|(_, t, _)| t.rsplit('.').next() == Some(first))
                || terms.iter().any(|t| t.rsplit('.').next() == Some(first))
                || !modules.iter().any(|(_, m, _)| {
                    m == &import.name || m.starts_with(&format!("{}.", import.name))
                })
            {
                return Ok(None);
            }
        }
        // A nearer same-file scope can interleave with opens by declaration
        // order. Leave those existing lexical routes in charge in this envelope.
        if modules
            .iter()
            .chain(types.iter())
            .any(|(file, m, _)| file == path && m.rsplit('.').next() == Some(root))
        {
            return Ok(None);
        }
        let mut scopes = imports
            .iter()
            .rev()
            .map(|i| i.name.clone())
            .collect::<Vec<_>>();
        let mut current = parsed.module_at(token);
        while let Some(scope) = current {
            scopes.push(scope.to_owned());
            current = scope.rsplit_once('.').map(|p| p.0);
        }
        scopes.push(String::new());
        for scope in scopes {
            let qualify = |name: &str| {
                if scope.is_empty() {
                    name.to_owned()
                } else {
                    format!("{scope}.{name}")
                }
            };
            let selected = if let Some(root) = &qualifier {
                let full = qualify(root);
                if terms.iter().any(|t| t == &full) {
                    return Ok(None);
                }
                let ms = modules.iter().filter(|(_, m, _)| m == &full).count();
                let ts = types.iter().filter(|(_, t, _)| t == &full).count();
                if ms == 0 && ts == 0 {
                    continue;
                }
                if ms > 1
                    || ts > 1
                    || (ms == 1
                        && ts == 1
                        && modules.iter().find(|(_, m, _)| m == &full).unwrap().0
                            != types.iter().find(|(_, t, _)| t == &full).unwrap().0)
                {
                    return Ok(None);
                }
                format!("{full}.{leaf}")
            } else {
                qualify(leaf)
            };
            if types.iter().any(|(_, t, _)| t == &selected) {
                return Ok(None);
            }
            let matches = exports
                .iter()
                .filter(|(full, _, _)| full == &selected)
                .collect::<Vec<_>>();
            if matches.len() == 1 {
                let (_, symbol, case) = matches[0];
                // A non-exported competing term still blocks the selected scope.
                let direct_terms = terms.iter().filter(|t| *t == &selected).count();
                if direct_terms > 1 || (pattern && case.is_none()) {
                    return Ok(None);
                }
                return Ok(Some((symbol.clone(), case.clone())));
            }
            if !matches.is_empty() || qualifier.is_some() || terms.iter().any(|t| t == &selected) {
                return Ok(None);
            }
        }
        Ok(None)
    }

    // Resolve a declared source case without treating a qualified spelling as
    // an identity. Values, companion modules and unresolved earlier nominal
    // candidates still block this deliberately local envelope.
    fn qualified_source_case(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        callee: usize,
        depth: usize,
    ) -> Result<Option<crate::syntax::PatternDeclaration>> {
        if !self.proof_step(depth) || !supported(parsed, callee) {
            return Ok(None);
        }
        let Some(qualifier) = parsed.qualifier(callee) else {
            return Ok(None);
        };
        let Some(qualifier) = nominal_name(&qualifier) else {
            return Ok(None);
        };
        let offset = parsed.tokens[callee].start;
        let first = qualifier.split('.').next().unwrap_or("");
        if parsed
            .aliases
            .iter()
            .any(|a| a.name == first && a.offset < offset && offset < a.scope_end)
        {
            return Ok(None);
        }
        if !self.term_qualification_clear(path, parsed, callee, &qualifier, depth + 1)? {
            return Ok(None);
        }
        let choices = if let Some(global) = qualifier.strip_prefix("global.") {
            vec![global.to_string()]
        } else {
            Self::module_choices(parsed, callee, &qualifier, false)
        };
        let mut selected = None;
        for choice in choices {
            if let Some(owner) = parsed
                .owned_types
                .iter()
                .filter(|o| o.name == choice && o.start < offset && offset < o.end)
                .max_by_key(|o| o.start)
            {
                selected = Some(owner);
                break;
            }
            if !matches!(
                self.external_type_candidates(path, &choice, 0)?,
                Lookup::Absent
            ) {
                return Ok(None);
            }
        }
        let Some(owner) = selected else {
            return Ok(None);
        };
        if parsed
            .type_aliases
            .iter()
            .any(|a| a.name == owner.name && a.start <= offset && offset < a.scope_end)
        {
            return Ok(None);
        }
        if self
            .effective_imports_since(path, parsed, callee, owner.start)?
            .iter()
            .any(|o| o.offset > owner.start && o.offset < offset && offset < o.scope_end)
        {
            return Ok(None);
        }
        // .fsi controls externally visible case/payload identity. Until this
        // branch is paired explicitly, it cannot use implementation-only facts.
        if project::has_signature(path, &self.query_domain) {
            return Ok(None);
        }
        let cases = parsed
            .pattern_declarations
            .iter()
            .filter(|d| {
                matches!(d.kind.as_str(), "union-case" | "enum-case")
                    && d.name == parsed.tokens[callee].text
                    && d.type_owner.as_deref() == Some(owner.name.as_str())
                    && d.scope_start >= owner.start
                    && d.scope_start <= offset
                    && offset < d.scope_end
            })
            .collect::<Vec<_>>();
        if cases.len() != 1 {
            return Ok(None);
        }
        let case = cases[0];
        if !self.nominal_accessible(
            path,
            parsed,
            case.token,
            &case.accessibility,
            path,
            parsed,
            callee,
        ) {
            return Ok(None);
        }
        Ok(Some(case.clone()))
    }

    // Capture a simple open of a completed child module in this lexical scope.
    // The local module declaration shadows earlier imports; any later import,
    // abbreviation, replacement or implicit module export remains a blocker.
    // This proves a particular source module, not absence in provider domains.
    fn captured_local_case_open(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        constructor: usize,
        case: &crate::syntax::PatternDeclaration,
    ) -> Result<Option<usize>> {
        let current = parsed.module_at(constructor).unwrap_or("");
        let Some(name) = case.module.strip_prefix(&format!("{current}.")) else {
            return Ok(None);
        };
        if name.is_empty() || name.contains('.') || !case.top_level {
            return Ok(None);
        }
        let offset = parsed.tokens[constructor].start;
        let modules = parsed
            .modules
            .iter()
            .filter(|m| m.name == case.module && m.start < offset)
            .collect::<Vec<_>>();
        let [module] = modules.as_slice() else {
            return Ok(None);
        };
        if module.kind != crate::syntax::ScopeKind::Module {
            return Ok(None);
        }
        if !(module.start <= case.scope_start
            && case.scope_start < module.end
            && module.end <= offset)
        {
            return Ok(None);
        }
        let imports = self.effective_imports_since(path, parsed, constructor, module.start)?;
        let active = imports
            .iter()
            .filter(|o| module.start < o.offset && o.offset < offset && offset < o.scope_end)
            .collect::<Vec<_>>();
        let [open] = active.as_slice() else {
            return Ok(None);
        };
        if open.name != name || open.offset < module.end
            || parsed.aliases.iter().any(|a| a.name == name && a.offset < open.offset && open.offset < a.scope_end)
            || parsed.nominal_declarations.iter().any(|d| d.name == case.module && module.start <= d.start && d.start < offset)
            || parsed.declarations.iter().chain(&parsed.potential_bindings).any(|d| d.name == name && module.start <= d.visible_start && d.visible_start < open.offset && open.offset < d.scope_end)
            || parsed.attributes.iter().any(|a| a.owner_kind == "module" && (a.owner == case.module || a.owner.starts_with(&format!("{}.", case.module))))
            // A module's own later opens/uncertain exports must not silently
            // change the selected case. Nested unrelated lexical imports do
            // not escape, but are conservatively outside this small envelope.
            || parsed.opens.iter().any(|o| case.scope_start < o.offset && o.offset < module.end)
            || parsed.pattern_declarations.iter().any(|d| d.token != case.token && d.module == case.module && d.name == case.name && case.scope_start <= d.scope_start && d.scope_start < module.end)
            || parsed.declarations.iter().chain(&parsed.potential_bindings).any(|d| d.name == case.name && case.scope_start <= d.visible_start && d.visible_start < module.end && parsed.declaration_module(d) == Some(case.module.as_str()))
        {
            return Ok(None);
        }
        Ok(Some(open.offset))
    }

    // A single-component type qualifier can establish a pattern's case without
    // inferring its scrutinee or payload. Only direct lexical type declarations
    // in closed source modules qualify; namespace contributions and imported,
    // aliased or module prefixes still need their full proof.
    fn locally_qualified_pattern_case(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        constructor: usize,
        qualifier: &str,
    ) -> Result<Option<crate::syntax::PatternDeclaration>> {
        if qualifier.contains('.') || !parsed.qualified_pattern_heads.contains(&constructor) {
            return Ok(None);
        }
        let usage = &parsed.tokens[constructor];
        let offset = usage.start;
        // Shared binder identity is irrelevant to a syntactically certified,
        // explicitly qualified case head. Keep every other uncertainty, and
        // never reuse this exception for the alternative's payload or uses.
        let alternative_binders = |u: &crate::syntax::UncertainSpan| {
            u.reason == "Alternative patterns require a shared binding identity"
                && u.start <= offset
                && usage.end <= u.end
        };
        if parsed.uncertain.iter().any(|u| {
            u.start <= offset
                && offset < u.end
                && u.name.as_deref().is_none_or(|n| n == usage.text)
                && !alternative_binders(u)
        }) {
            return Ok(None);
        }
        let choices = Self::module_choices(parsed, constructor, qualifier, true);
        let Some(owner) = choices.iter().find_map(|choice| {
            parsed
                .nominal_declarations
                .iter()
                .filter(|d| d.name == *choice && d.start < offset && offset < d.scope_end)
                .max_by_key(|d| d.start)
        }) else {
            return Ok(None);
        };
        let owner_scope = parsed.module_at(owner.token).unwrap_or("");
        if !parsed.modules.iter().any(|m| {
            m.kind == crate::syntax::ScopeKind::Module
                && m.name == owner_scope
                && m.start <= owner.start
                && owner.start < m.end
                && offset < m.end
        }) {
            return Ok(None);
        }
        let prefixes = choices
            .iter()
            .take_while(|choice| *choice != &owner.name)
            .chain(std::iter::once(&owner.name));
        if owner.generic_arity != 0
            || !nominal_declaration_supported(parsed, owner.token)
            || parsed.type_aliases.iter().any(|a| a.token == owner.token)
            || !self.nominal_accessible(
                path,
                parsed,
                owner.token,
                &owner.accessibility,
                path,
                parsed,
                constructor,
            )
            || parsed
                .aliases
                .iter()
                .any(|a| a.name == qualifier && a.offset < offset && offset < a.scope_end)
            || prefixes.into_iter().any(|choice| {
                parsed
                    .modules
                    .iter()
                    .any(|m| m.name == *choice && m.start < offset)
            })
            || parsed
                .declarations
                .iter()
                .chain(&parsed.potential_bindings)
                .any(|d| d.name == qualifier && d.visible_start <= offset && offset < d.scope_end)
            || self
                .effective_imports_since(path, parsed, constructor, owner.start)?
                .iter()
                .any(|o| owner.start < o.offset && o.offset < offset && offset < o.scope_end)
            || parsed.uncertain.iter().any(|u| {
                u.start < offset
                    && owner.start < u.end
                    && u.name.as_deref().is_none_or(|n| n == qualifier)
                    && uncertainty_can_bind_name(u, path, path, offset, qualifier)
                    && !alternative_binders(u)
            })
        {
            return Ok(None);
        }
        let cases = parsed
            .pattern_declarations
            .iter()
            .filter(|d| {
                d.kind == "union-case"
                    && d.type_owner.as_deref() == Some(owner.name.as_str())
                    && d.scope_start == owner.start
                    && d.name == parsed.tokens[constructor].text
                    && offset < d.scope_end
            })
            .collect::<Vec<_>>();
        let [case] = cases.as_slice() else {
            return Ok(None);
        };
        if !self.nominal_accessible(
            path,
            parsed,
            case.token,
            &case.accessibility,
            path,
            parsed,
            constructor,
        ) {
            return Ok(None);
        }
        Ok(Some((*case).clone()))
    }

    // A typed scrutinee or explicit local qualifier identifies the DU.
    // Admit a directly visible case or one from a captured local module open;
    // the annotation alone cannot rule out a later case/active pattern binding.
    fn locally_constrained_pattern_case(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        constructor: usize,
        depth: usize,
    ) -> Result<Option<crate::syntax::PatternDeclaration>> {
        if !self.proof_step(depth) || project::has_signature(path, &self.query_domain) {
            return Ok(None);
        }
        if let Some(qualifier) = parsed.qualifier(constructor) {
            return self.locally_qualified_pattern_case(path, parsed, constructor, &qualifier);
        }
        let Some(pattern) = parsed
            .pattern_bindings
            .iter()
            .find(|p| p.constructor == constructor)
        else {
            return Ok(None);
        };
        let Some((annotation_path, at, text)) =
            self.explicit_annotation(path, parsed, pattern.scrutinee, depth + 1)?
        else {
            return Ok(None);
        };
        if annotation_path != path || !supported(parsed, at) {
            return Ok(None);
        }
        let Some((name, args)) = nominal_application(&text) else {
            return Ok(None);
        };
        if !args.is_empty() {
            return Ok(None);
        }
        let Some(identity) = self.logical_source_type(path, parsed, at, name, 0)? else {
            return Ok(None);
        };
        if identity.path != path {
            return Ok(None);
        }
        let Some(owner) = parsed
            .nominal_declarations
            .iter()
            .find(|d| d.token == identity.token)
        else {
            return Ok(None);
        };
        let usage = &parsed.tokens[constructor];
        let current = parsed.module_at(constructor).unwrap_or("");
        let Some(case) = parsed.pattern_declarations.iter().find(|d| {
            d.kind == "union-case"
                && d.type_owner.as_deref() == Some(owner.name.as_str())
                && d.scope_start == owner.start
                && d.name == usage.text
                && !d.qualified_only
                && d.scope_start < usage.start
        }) else {
            return Ok(None);
        };
        let direct = usage.start < case.scope_end
            && (case.module == current || current.starts_with(&format!("{}.", case.module)));
        let epoch = if direct {
            case.scope_start
        } else if let Some(open) = self.captured_local_case_open(path, parsed, constructor, case)? {
            open
        } else {
            return Ok(None);
        };
        // Attributes on the DU can change case qualification. Parent-module
        // attributes govern imports of that module, not these direct lexical
        // declarations: no module import boundary is crossed by this route.
        // Later AutoOpen effects still participate in effective_imports_since.
        if parsed.attributes.iter().any(|a| a.owner == owner.name)
            || !self.nominal_accessible(
                path,
                parsed,
                case.token,
                &case.accessibility,
                path,
                parsed,
                constructor,
            )
            || parsed.pattern_declarations.iter().any(|d| {
                d.token != case.token
                    && d.name == case.name
                    && case.scope_start <= d.scope_start
                    && d.scope_start <= usage.start
                    && usage.start < d.scope_end
                    && (d.module == current || current.starts_with(&format!("{}.", d.module)))
            })
            || parsed
                .declarations
                .iter()
                .chain(&parsed.potential_bindings)
                .any(|d| {
                    d.token != constructor
                        && d.name == case.name
                        && d.visible_start <= usage.start
                        && usage.start < d.scope_end
                })
        {
            return Ok(None);
        }
        if self
            .effective_imports_since(path, parsed, constructor, epoch)?
            .iter()
            .any(|o| epoch < o.offset && o.offset < usage.start && usage.start < o.scope_end)
            || parsed.uncertain.iter().any(|u| {
                u.start < usage.end
                    && case.scope_start < u.end
                    && u.name.as_deref().is_none_or(|n| n == case.name)
                    && uncertainty_can_bind_name(u, path, path, usage.start, &case.name)
                    && !(u.start == usage.start
                        && u.name.as_deref() == Some(case.name.as_str())
                        && u.reason == "Uppercase pattern requires constructor/literal lookup")
            })
        {
            return Ok(None);
        }
        Ok(Some(case.clone()))
    }

    // Initial source-DU payload envelope: a nongeneric declaration whose
    // parameter annotation is resolved in the declaration's own environment.
    fn qualified_union_payload(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        callee: usize,
        position: usize,
        arity: Option<usize>,
        depth: usize,
    ) -> Result<Option<TypeIdentity>> {
        let (owner_path, case) = if let Some(case) =
            self.locally_constrained_pattern_case(path, parsed, callee, depth + 1)?
        {
            (path.to_owned(), case)
        } else if let Some(case) = self.qualified_source_case(path, parsed, callee, depth + 1)? {
            (path.to_owned(), case)
        } else if let Some((symbol, Some(case))) =
            self.ordered_source_export(path, parsed, callee, depth + 1)?
        {
            (symbol.path, case)
        } else {
            return Ok(None);
        };
        let loaded = if owner_path == path {
            None
        } else {
            Some(self.parsed(&owner_path)?)
        };
        let owner = loaded.as_ref().unwrap_or(parsed);
        if case.kind != "union-case" {
            return Ok(None);
        }
        let Some(payload) = owner
            .union_case_payloads
            .iter()
            .find(|p| p.case_token == case.token)
        else {
            return Ok(None);
        };
        if !payload.supported
            || !payload.type_parameters.is_empty()
            || arity.is_some_and(|n| n != payload.fields.len())
        {
            return Ok(None);
        }
        let Some(field) = payload.fields.get(position) else {
            return Ok(None);
        };
        self.named_type(&owner_path, owner, field.token, &field.type_name, depth + 1)
    }
    // Check the complete selected type-name inventory as well as the
    // primitive abbreviations. An opened library can itself define `string`.
    fn factory_primitive(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        at: usize,
        name: &str,
    ) -> Result<Option<&'static str>> {
        let Some(primitive) = self.primitive_annotation(path, parsed, at, name)? else {
            return Ok(None);
        };
        let environment = self
            .import_environment(path)
            .expect("validated primitive environment");
        let builtin = environment
            .unique_type(name, 0)
            .expect("validated primitive abbreviation");
        let Some(entries) = environment.type_names(&self.index.db, name)? else {
            return Ok(None);
        };
        let mut zero = entries
            .iter()
            .filter(|e| e["genericArity"].as_u64() == Some(0));
        if !zero
            .next()
            .is_some_and(|e| e["identity"] == builtin["identity"])
            || zero.next().is_some()
        {
            return Ok(None);
        }
        Ok(Some(primitive))
    }

    fn forwarding_factory_proven(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        record: &crate::syntax::RecordExpression,
    ) -> Result<bool> {
        use crate::syntax::{FactoryAtom, IntrinsicLiteral};
        if record.factory_atoms.is_empty() || record.factory_atoms.len() != record.fields.len() {
            return Ok(false);
        }
        let Some(method) = parsed
            .method_declarations
            .iter()
            .find(|m| Some(m.token) == record.method_result && m.is_static && m.supported)
        else {
            return Ok(false);
        };
        let Some(owner) = parsed.record_types.iter().find(|r| {
            r.token == method.type_token && r.kind == "record" && r.type_parameters.is_empty()
        }) else {
            return Ok(false);
        };
        if owner.fields.iter().filter(|f| f.kind == "field").count() != record.fields.len() {
            return Ok(false);
        }
        if method.parameters.len() > 32 {
            return Ok(false);
        }
        let mut formals = std::collections::HashMap::new();
        for parameter in &method.parameters {
            let (Some(binding), Some(ty)) = (
                parameter.binding,
                self.factory_primitive(path, parsed, parameter.token, &parameter.type_name)?,
            ) else {
                return Ok(false);
            };
            formals.insert(binding, ty);
        }
        for (label, atom) in &record.factory_atoms {
            let Some(field) = owner
                .fields
                .iter()
                .find(|f| f.name == parsed.tokens[*label].text && f.kind == "field")
            else {
                return Ok(false);
            };
            let (Some(name), Some(at)) = (&field.type_name, field.type_token) else {
                return Ok(false);
            };
            let Some(expected) = self.factory_primitive(path, parsed, at, name)? else {
                return Ok(false);
            };
            let actual = match atom {
                FactoryAtom::Literal(IntrinsicLiteral::String) => Some("string"),
                FactoryAtom::Literal(IntrinsicLiteral::UnsuffixedDecimalInt32) => Some("int"),
                FactoryAtom::Identifier(use_token) => {
                    let Some(binding) = parsed.local_binding(*use_token) else {
                        return Ok(false);
                    };
                    formals.get(&binding.token).copied()
                }
            };
            if actual != Some(expected) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn fresh_method_result_proven(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        record: &crate::syntax::RecordExpression,
        depth: usize,
    ) -> Result<bool> {
        if !record.method_result_eligible
            || !self.proof_step(depth)
            || self.possible_signature_context(path, false)
        {
            return Ok(false);
        }
        if !record.method_result_literal_group
            && !self.forwarding_factory_proven(path, parsed, record)?
        {
            return Ok(false);
        }
        if record.fresh_method_result {
            return Ok(true);
        }
        let Some(method) = parsed
            .method_declarations
            .iter()
            .find(|m| Some(m.token) == record.method_result)
        else {
            return Ok(false);
        };
        // Every syntactically suspicious occurrence must be a different case
        // identity. In particular, source order alone does not exempt a later
        // method call or erase an earlier result constraint.
        for token in &record.method_result_uses {
            let Some(case) = self.qualified_source_case(path, parsed, *token, depth + 1)? else {
                return Ok(false);
            };
            if case
                .type_owner
                .as_deref()
                .is_none_or(|owner| owner == method.owner)
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn record_receiver_type(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        record: &crate::syntax::RecordExpression,
        depth: usize,
    ) -> Result<Option<TypeIdentity>> {
        if !self.proof_step(depth) {
            return Ok(None);
        }
        if let (Some(name), Some(at)) = (&record.type_name, record.type_token) {
            return self.named_type(path, parsed, at, name, depth + 1);
        }
        if let Some(copy) = record.copy {
            return self.value_type(path, parsed, copy, depth + 1);
        }
        if let Some(parent) = record.parent_field {
            if let Some(symbol) = self.member_binding_depth(path, parsed, parent, depth + 1)? {
                let loaded = if symbol.path == path {
                    None
                } else {
                    Some(self.parsed(&symbol.path)?)
                };
                let owner = loaded.as_ref().unwrap_or(parsed);
                if let Some(field) = owner
                    .record_types
                    .iter()
                    .flat_map(|r| &r.fields)
                    .find(|f| f.token == symbol.token)
                {
                    if let (Some(name), Some(at)) = (&field.type_name, field.type_token) {
                        return self.named_type(&symbol.path, owner, at, name, depth + 1);
                    }
                }
            }
            return Ok(None);
        }
        if let Some(argument) = &record.argument {
            return self.qualified_union_payload(
                path,
                parsed,
                argument.callee,
                argument.position as usize,
                Some(argument.arity as usize),
                depth + 1,
            );
        }
        if let Some(binding) = record.binding {
            if parsed.function_returns.iter().any(|f| f.binding == binding)
                || parsed.function_results.iter().any(|f| f.binding == binding)
            {
                return self.return_type(path, parsed, binding, depth + 1);
            }
            return self.binding_type(path, parsed, binding, depth + 1);
        }
        for field in &record.fields {
            if let Some(qualifier) = parsed.qualifier(*field) {
                return self.named_type(path, parsed, *field, &qualifier, depth + 1);
            }
        }
        if record.method_result_eligible {
            if let Some(binding) = record.method_result {
                return Ok(self.local_record_construction(path, parsed, binding, &record.fields));
            }
        }
        Ok(None)
    }

    // Record only a provider uncertainty actually encountered at an import
    // guard. Retain the first blocker and never turn missing/stale inventories
    // into a provider diagnosis or alter the lookup's refusal semantics.
    fn record_provider_import_blocker(&mut self, path: &str, operation: &str) {
        if self.type_proofs.lookup_blocker.is_none()
            && self
                .import_environment(path)
                .is_some_and(|env| env.has_unknown_provider_domains())
        {
            self.type_proofs.lookup_blocker = Some(format!(
                "Type-provider namespace/AutoOpen exports are unknown; {operation} requires a closed import environment"
            ));
        }
    }

    fn external_type_candidates(
        &mut self,
        path: &str,
        name: &str,
        arity: usize,
    ) -> Result<Lookup<Vec<serde_json::Value>>> {
        if !self.ensure_builtins(path)? {
            return Ok(Lookup::Unknown);
        }
        let simple = name.rsplit('.').next().unwrap_or(name);
        let Some(entries) = self
            .import_environment(path)
            .unwrap()
            .type_names(&self.index.db, simple)?
        else {
            if self
                .import_environment(path)
                .unwrap()
                .has_unknown_provider_domains()
                && self.type_proofs.lookup_blocker.is_none()
            {
                self.type_proofs.lookup_blocker = Some(format!("Type-provider namespace/AutoOpen exports are unknown; cannot rule out a competing type at {name}"));
            }
            return Ok(Lookup::Unknown);
        };
        let matching = entries
            .into_iter()
            .filter(|entry| {
                let full = entry["sourceFullName"]
                    .as_str()
                    .or_else(|| entry["identity"]["fullName"].as_str())
                    .unwrap_or("");
                let full = full
                    .rsplit_once('`')
                    .filter(|(_, a)| a.chars().all(|c| c.is_ascii_digit()))
                    .map(|(n, _)| n)
                    .unwrap_or(full);
                full == name && entry["genericArity"].as_u64() == Some(arity as u64)
            })
            .collect::<Vec<_>>();
        Ok(if matching.is_empty() {
            Lookup::Absent
        } else {
            Lookup::Resolved(matching)
        })
    }
    fn logical_type_choice(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
        name: &str,
        arity: usize,
    ) -> Result<DeclarationLookup> {
        let simple = name.rsplit('.').next().unwrap_or(name);
        let visible = self.visible_files(path);
        let offset = parsed.tokens[token].start;
        let mut found = Vec::new();
        for candidate in self.type_candidate_paths(path, simple)? {
            if !visible.contains(&candidate) {
                continue;
            }
            if candidate != path && project::has_signature(&candidate, &visible) {
                continue;
            }
            let loaded = if candidate == path {
                None
            } else {
                Some(self.parsed(&candidate)?)
            };
            let owner = loaded.as_ref().unwrap_or(parsed);
            if owner.tokens.is_empty() && !owner.supported {
                return Ok(DeclarationLookup::Unknown);
            }
            let declarations = owner
                .nominal_declarations
                .iter()
                .filter(|declaration| {
                    declaration.name == name
                        && declaration.generic_arity == arity
                        && (candidate != path || declaration.start < offset)
                })
                .map(|declaration| (declaration.token, declaration.accessibility.as_str()))
                .collect::<Vec<_>>();
            for (at, access) in declarations {
                if !nominal_declaration_supported(owner, at) {
                    return Ok(DeclarationLookup::Unknown);
                }
                if self.nominal_accessible(&candidate, owner, at, access, path, parsed, token) {
                    found.push(self.source_symbol(
                        &candidate,
                        owner,
                        at,
                        &owner.tokens[at].text,
                        false,
                        false,
                    ));
                }
            }
            if found.is_empty()
                && owner
                    .owned_types
                    .iter()
                    .any(|t| t.name == name && (candidate != path || t.start < offset))
            {
                return Ok(DeclarationLookup::Unknown);
            }
        }
        if found.len() == 1 {
            return Ok(DeclarationLookup::Resolved(found.remove(0)));
        }
        if found.len() > 1 {
            return Ok(DeclarationLookup::Unknown);
        }
        // A source namespace/module contribution does not close the same
        // namespace's external members. Only the current complete inventory
        // can prove that an earlier declaration is not shadowed here.
        Ok(match self.external_type_candidates(path, name, arity)? {
            Lookup::Absent => Lookup::Absent,
            _ => Lookup::Unknown,
        })
    }
    pub(crate) fn type_definition(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
    ) -> Result<Option<Symbol>> {
        // This logical declaration namespace is distinct from canonical runtime
        // types used for receiver proofs. In particular, alias constructor
        // expressions never enter this route merely because names coincide.
        if nominal_declaration_supported(parsed, token) {
            return Ok(Some(self.source_symbol(
                path,
                parsed,
                token,
                &parsed.tokens[token].text,
                false,
                false,
            )));
        }
        if !supported(parsed, token) {
            return Ok(None);
        }
        let text = parsed
            .type_aliases
            .iter()
            .find(|a| a.target_token == token)
            .map(|a| a.target.as_str())
            .or_else(|| {
                parsed.binding_types.iter().find_map(|f| match &f.source {
                    TypeSource::Named { name, token: t } if *t == token => Some(name.as_str()),
                    _ => None,
                })
            })
            .or_else(|| {
                parsed
                    .function_returns
                    .iter()
                    .find(|f| f.type_token == token)
                    .map(|f| f.type_name.as_str())
            })
            .or_else(|| {
                parsed
                    .record_types
                    .iter()
                    .flat_map(|r| &r.fields)
                    .find(|f| f.type_token == Some(token))
                    .and_then(|f| f.type_name.as_deref())
            });
        let (name, arity) = if let Some(usage) = parsed.type_uses.iter().find(|u| u.token == token)
        {
            let (Some(name), Some(arity)) = (nominal_name(&usage.name), usage.generic_arity) else {
                return Ok(None);
            };
            (name, arity as usize)
        } else {
            let Some(text) = text else {
                return Ok(None);
            };
            let Some((name, args)) = nominal_application(text) else {
                return Ok(None);
            };
            (name, args.len())
        };
        self.logical_source_type(path, parsed, token, name, arity)
    }

    fn logical_source_type(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
        mut name: String,
        arity: usize,
    ) -> Result<Option<Symbol>> {
        let global = name.starts_with("global.");
        if global {
            name = name[7..].into();
        }
        let offset = parsed.tokens[token].start;
        let mut choices = if global {
            vec![name.clone()]
        } else {
            Self::module_choices(parsed, token, &name, true)
        };
        let local = choices.iter().find_map(|choice| {
            parsed
                .nominal_declarations
                .iter()
                .filter(|declaration| {
                    declaration.name == *choice
                        && declaration.generic_arity == arity
                        && declaration.start < offset
                        && offset < declaration.scope_end
                })
                .map(|declaration| {
                    (
                        declaration.token,
                        declaration.start,
                        declaration.accessibility.as_str(),
                    )
                })
                .max_by_key(|d| d.1)
        });
        let mut imports = Vec::new();
        if !name.contains('.') && !global {
            imports = self
                .effective_imports_since(path, parsed, token, local.map(|d| d.1).unwrap_or(0))?
                .into_iter()
                .filter(|o| {
                    o.offset < offset
                        && offset < o.scope_end
                        && local.is_none_or(|d| o.offset > d.1)
                })
                .collect();
        }
        if imports.is_empty() {
            if let Some((target, _, access)) = local {
                if self.nominal_accessible(path, parsed, target, access, path, parsed, token) {
                    return Ok(Some(self.source_symbol(
                        path,
                        parsed,
                        target,
                        &parsed.tokens[target].text,
                        false,
                        false,
                    )));
                }
                return Ok(None);
            }
        }
        if !self.context_exact(path) || self.ambiguous_instance(path) {
            return Ok(None);
        }
        let mut ordered = Vec::new();
        for open in imports.iter().rev() {
            if open.name.is_empty() {
                return Ok(None);
            }
            let first = open.name.split('.').next().unwrap_or(&open.name);
            let import_token = open.environment_token(parsed, token);
            let import_offset = parsed.tokens[import_token].start;
            let modules =
                if parsed.aliases.iter().any(|a| {
                    a.name == first && a.offset < import_offset && import_offset < a.scope_end
                }) {
                    self.opened_modules(path, parsed, import_token, &open.name)?
                } else {
                    Self::module_choices(parsed, import_token, &open.name, false)
                };
            if modules.is_empty() {
                return Ok(None);
            }
            ordered.extend(modules.into_iter().map(|module| format!("{module}.{name}")));
        }
        if !global {
            if let Some((qualifier, leaf)) = name.rsplit_once('.') {
                let first = qualifier.split('.').next().unwrap_or(qualifier);
                if parsed
                    .aliases
                    .iter()
                    .any(|a| a.name == first && a.offset < offset && offset < a.scope_end)
                {
                    choices = self
                        .opened_modules(path, parsed, token, qualifier)?
                        .into_iter()
                        .map(|m| format!("{m}.{leaf}"))
                        .collect();
                }
            }
        }
        ordered.extend(choices);
        let mut seen = std::collections::HashSet::new();
        for choice in ordered {
            if !seen.insert(choice.clone()) {
                continue;
            }
            match self.logical_type_choice(path, parsed, token, &choice, arity)? {
                DeclarationLookup::Resolved(symbol) => return Ok(Some(symbol)),
                DeclarationLookup::Unknown => return Ok(None),
                DeclarationLookup::Absent => {}
            }
        }
        Ok(None)
    }

    fn intrinsic_nameof(&mut self, path: &str, parsed: &ParsedFile, token: usize) -> Result<bool> {
        let blocker = if parsed.tokens[token].text != "nameof" || parsed.qualifier(token).is_some()
        {
            Some("intrinsic-nameof-shape")
        } else if !self.ensure_builtins(path)? {
            Some("intrinsic-nameof-environment")
        } else if self.source_name_shadow(path, parsed, token, "nameof", false)? {
            Some("intrinsic-nameof-source-type")
        } else if self.source_name_shadow(path, parsed, token, "nameof", true)? {
            Some("intrinsic-nameof-source-term")
        } else {
            None
        };
        if let Some(reason) = blocker {
            self.reference_note(path, token, reason.into());
            return Ok(false);
        }
        let visible = self.visible_files(path);
        let offset = parsed.tokens[token].start;
        for file in self.nominal_candidate_paths("nameof")? {
            if !visible.contains(&file) {
                continue;
            }
            let loaded = if file == path {
                None
            } else {
                Some(self.parsed(&file)?)
            };
            let owner = loaded.as_ref().unwrap_or(parsed);
            // Exported declarations outlive their module body's local interval.
            // Until precise type/case import ordering is available here, any
            // earlier such spelling remains a conservative intrinsic blocker.
            if owner.owned_types.iter().any(|t| {
                t.name.rsplit('.').next() == Some("nameof") && (file != path || t.start < offset)
            }) || owner.type_aliases.iter().any(|t| {
                t.name.rsplit('.').next() == Some("nameof") && (file != path || t.start < offset)
            }) || owner
                .pattern_declarations
                .iter()
                .any(|d| d.name == "nameof" && (file != path || d.scope_start < offset))
                || owner.uncertain.iter().any(|u| {
                    u.name.is_none() && uncertainty_can_bind_name(u, &file, path, offset, "nameof")
                })
            {
                if let Some(span) = owner.uncertain.iter().find(|u| {
                    u.name.is_none() && uncertainty_can_bind_name(u, &file, path, offset, "nameof")
                }) {
                    self.reference_note(
                        path,
                        token,
                        format!(
                            "intrinsic-nameof-source-uncertainty: {file}: {}:{}:{}",
                            span.start, span.end, span.reason
                        ),
                    );
                } else {
                    self.reference_note(
                        path,
                        token,
                        format!("intrinsic-nameof-source-declaration: {file}"),
                    );
                }
                return Ok(false);
            }
        }
        let env = self.import_environment(path).unwrap();
        let Some(core) = env.unique_type("string", 0).map(|t| t["identity"].clone()) else {
            return Ok(false);
        };
        let (Some(terms), Some(types)) = (
            env.term_names(&self.index.db, "nameof")?,
            env.type_names(&self.index.db, "nameof")?,
        ) else {
            return Ok(false);
        };
        if !types.is_empty() {
            return Ok(false);
        }
        let matching = terms
            .into_iter()
            .filter(|row| {
                row["kind"] == "value"
                    && row["identity"]["assemblyPath"] == core["assemblyPath"]
                    && row["identity"]["assemblyName"] == core["assemblyName"]
                    && row["identity"]["fullName"] == "Microsoft.FSharp.Core.Operators.NameOf"
                    && row["xmlDocId"] == "M:Microsoft.FSharp.Core.Operators.NameOf``1(``0)"
            })
            .collect::<Vec<_>>();
        if matching.len() != 1 {
            return Ok(false);
        }
        self.term_qualification_clear_except(
            path,
            parsed,
            token,
            "nameof",
            1,
            matching.first().map(AllowedTerm::External),
        )
    }

    pub(crate) fn definition_binding(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
    ) -> Result<Option<Symbol>> {
        // A case head and its payload must share the same proved identity.
        // This local target is definition-only: it does not certify all uses
        // of the exported union case or weaken reference-domain closure.
        if let Some(case) = self.locally_constrained_pattern_case(path, parsed, token, 0)? {
            return Ok(Some(self.source_symbol(
                path, parsed, case.token, &case.name, false, false,
            )));
        }
        let symbol = self.reference_binding(path, parsed, token)?;
        let symbol = if symbol.is_none() {
            self.ordered_source_export(path, parsed, token, 0)?
                .map(|(s, _)| s)
        } else {
            symbol
        };
        if let Some(candidate) = parsed
            .expression_type_candidates
            .iter()
            .find(|c| c.token == token)
        {
            if matches!(
                candidate.role,
                crate::syntax::ExpressionTypeRole::ApplicationHead
            ) {
                if let Some(found) = &symbol {
                    let loaded = if found.path == path {
                        None
                    } else {
                        Some(self.parsed(&found.path)?)
                    };
                    let owner = loaded.as_ref().unwrap_or(parsed);
                    if owner.type_aliases.iter().any(|a| a.token == found.token) {
                        // Constructor overload/physical definition routing is
                        // separate from this logical alias occurrence identity.
                        return Ok(None);
                    }
                }
            }
        }
        Ok(symbol)
    }

    // Alias constructor spelling has a logical reference identity even when
    // go-to-definition routes to an external constructor. This route is used
    // only by references, never by constructor definition navigation.
    fn reference_note(&mut self, path: &str, token: usize, reason: String) {
        if self.type_proofs.trace_references && self.type_proofs.reference_notes.len() < 32 {
            self.type_proofs
                .reference_notes
                .insert((path.into(), token), reason);
        }
    }

    // Classify an unresolved occurrence for opt-in diagnostics only. These
    // labels describe its syntax and available context, not a negative binding
    // proof; the occurrence remains in the incomplete reference domain.
    fn unresolved_reference_note(&mut self, path: &str, parsed: &ParsedFile, token: usize) {
        if !self.type_proofs.trace_references
            || self
                .type_proofs
                .reference_notes
                .contains_key(&(path.into(), token))
        {
            return;
        }
        let reason = if !supported(parsed, token) {
            "unresolved-source-syntax"
        } else if let Some(record) = parsed
            .record_expressions
            .iter()
            .find(|r| r.fields.contains(&token))
        {
            if record.copy.is_some() {
                "unresolved-record-copy-receiver"
            } else if record.parent_field.is_some() {
                "unresolved-nested-record-context"
            } else if record.argument.is_some() {
                "unresolved-record-argument-context"
            } else if !record.factory_atoms.is_empty() {
                "unresolved-forwarded-factory-type"
            } else if record.method_result.is_some() && !record.method_result_literal_group {
                "unclosed-factory-constraint-group"
            } else if record.method_result.is_some() && !record.fresh_method_result {
                "unresolved-record-member-result-context"
            } else if record.type_name.is_some() {
                "unresolved-record-annotation"
            } else {
                "unresolved-record-label-environment"
            }
        } else if parsed.member_accesses.iter().any(|m| m.token == token) {
            "unresolved-member-receiver-or-dispatch"
        } else if parsed.non_value_tokens.contains(&token) {
            "unresolved-nonvalue-syntax-role"
        } else {
            "unresolved-source-binding"
        };
        self.reference_note(path, token, reason.into());
    }

    pub(crate) fn reference_binding(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
    ) -> Result<Option<Symbol>> {
        if parsed.possible_named_argument(token) {
            return self.call_argument_binding(path, parsed, token);
        }
        if parsed.explicit_constructor_heads.contains(&token) {
            // Explicit new enters the type namespace even when a local value
            // shares the written qualifier. Physical constructor routing is a
            // separate proof; never fall through to a local member/value here.
            return Ok(None);
        }
        if let Some(symbol) = self.type_definition(path, parsed, token)? {
            return Ok(Some(symbol));
        }
        let resolved = self.resolve(path, parsed, token)?;
        if resolved.as_ref().is_some_and(|symbol| symbol.local) {
            return Ok(resolved);
        }
        let Some(candidate) = parsed
            .expression_type_candidates
            .iter()
            .find(|c| c.token == token)
        else {
            if resolved.is_none() {
                self.unresolved_reference_note(path, parsed, token);
            }
            return Ok(resolved);
        };
        let simple = candidate.name.rsplit('.').next().unwrap_or(&candidate.name);
        let visible = self.visible_files(path);
        let mut alias_exists = false;
        let mut competing_case = false;
        let mut unsupported = false;
        for file in self.nominal_candidate_paths(simple)? {
            if !visible.contains(&file) {
                continue;
            }
            let loaded = if file == path {
                None
            } else {
                Some(self.parsed(&file)?)
            };
            let owner = loaded.as_ref().unwrap_or(parsed);
            let aliases = owner
                .type_aliases
                .iter()
                .filter(|a| a.name.rsplit('.').next() == Some(simple))
                .collect::<Vec<_>>();
            alias_exists |= !aliases.is_empty();
            let unsupported_here = if owner.tokens.is_empty() && !owner.supported {
                Some("missing-summary".to_string())
            } else if let Some(span) = owner.uncertain.iter().find(|u| u.name.is_none()) {
                Some(format!("{}:{}:{}", span.start, span.end, span.reason))
            } else if aliases.iter().any(|a| !a.type_parameters.is_empty()) {
                Some("generic-alias".to_string())
            } else {
                None
            };
            if let Some(reason) = unsupported_here {
                if !unsupported {
                    self.reference_note(
                        path,
                        token,
                        format!("alias-environment-unsupported: {file}: {reason}"),
                    );
                }
                unsupported = true;
            }
            for case in owner
                .pattern_declarations
                .iter()
                .filter(|d| d.name == simple)
            {
                // Singleton-case syntax may instead be an alias RHS. Only an
                // actual declaration-site type proof removes that ambiguity.
                let alias_rhs = owner
                    .type_aliases
                    .iter()
                    .any(|alias| alias.target_token == case.token);
                if !alias_rhs || self.type_definition(&file, owner, case.token)?.is_none() {
                    competing_case = true;
                    self.reference_note(
                        path,
                        token,
                        format!("source-case-competition: {file}:{}", case.token),
                    );
                }
            }
        }
        if !alias_exists {
            if resolved.is_none() {
                self.unresolved_reference_note(path, parsed, token);
            }
            return Ok(resolved);
        }
        // Value/type precedence depends on declaration order. A successful value
        // lookup alone cannot settle an expression when a source alias competes.
        // The initial envelope proves only a closed, nongeneric alias with no
        // competing expression binding; ordered competition stays unavailable.
        let eligible_role = match candidate.role {
            crate::syntax::ExpressionTypeRole::ApplicationHead => true,
            crate::syntax::ExpressionTypeRole::NameofArgument { callee } => {
                let proven = self.intrinsic_nameof(path, parsed, callee)?;
                if !proven {
                    if let Some(reason) = self
                        .type_proofs
                        .reference_notes
                        .get(&(path.into(), callee))
                        .cloned()
                    {
                        self.reference_note(path, token, reason);
                    }
                }
                proven
            }
        };
        let reason = if resolved.is_some() {
            Some("source-value-competition")
        } else if competing_case {
            Some("source-case-competition")
        } else if unsupported {
            Some("alias-environment-unsupported")
        } else if !supported(parsed, token) {
            Some("use-site-syntax-uncertainty")
        } else if !eligible_role {
            Some("intrinsic-nameof-not-proven")
        } else if candidate.name.contains('.') {
            Some("qualified-alias-expression-not-proven")
        } else if candidate.generic_arity.is_some_and(|arity| arity != 0) {
            Some("generic-alias-expression-not-proven")
        } else if !self.term_qualification_clear(path, parsed, token, &candidate.name, 1)? {
            Some("expression-term-absence-not-proven")
        } else {
            None
        };
        if let Some(reason) = reason {
            if self.type_proofs.trace_references
                && !self
                    .type_proofs
                    .reference_notes
                    .contains_key(&(path.into(), token))
            {
                self.reference_note(path, token, reason.into());
            }
            return Ok(None);
        }
        let Some(symbol) =
            self.logical_source_type(path, parsed, token, candidate.name.clone(), 0)?
        else {
            self.reference_note(path, token, "ordered-logical-type-not-proven".into());
            return Ok(None);
        };
        let loaded = if symbol.path == path {
            None
        } else {
            Some(self.parsed(&symbol.path)?)
        };
        let owner = loaded.as_ref().unwrap_or(parsed);
        if owner
            .type_aliases
            .iter()
            .any(|a| a.token == symbol.token && a.type_parameters.is_empty())
        {
            Ok(Some(symbol))
        } else {
            Ok(None)
        }
    }

    pub(crate) fn paired_symbol(&mut self, symbol: &Symbol) -> Result<Option<Symbol>> {
        if symbol.local {
            return Ok(None);
        }
        let key = (symbol.path.clone(), symbol.token, symbol.context.clone());
        if let Some(pair) = self.type_proofs.pairs.get(&key) {
            return Ok(pair.clone());
        }
        let from_signature = project::signature(&symbol.path);
        if !from_signature && !project::implementation(&symbol.path) {
            return Ok(None);
        }
        let Some(project) = self
            .model
            .source_instance_project(&symbol.path, self.active_project.as_deref())
        else {
            return Ok(None);
        };
        if !project.exact {
            return Ok(None);
        }
        let mut peers = project.files.iter().filter(|candidate| {
            project::same_stem(&symbol.path, candidate)
                && if from_signature {
                    project::implementation(candidate)
                } else {
                    project::signature(candidate)
                }
        });
        let Some(peer) = peers.next().cloned() else {
            return Ok(None);
        };
        if peers.next().is_some() {
            anyhow::bail!(
                "Multiple compiled files match the source/signature stem: {}",
                symbol.path
            );
        }
        let signature = if from_signature { &symbol.path } else { &peer };
        let implementation = if from_signature { &peer } else { &symbol.path };
        let Some(si) = project.files.iter().position(|f| f == signature) else {
            return Ok(None);
        };
        let Some(ii) = project.files.iter().position(|f| f == implementation) else {
            return Ok(None);
        };
        if si >= ii {
            return Ok(None);
        }
        let origin = self.parsed(&symbol.path)?;
        let counterpart = self.parsed(&peer)?;
        if counterpart.tokens.is_empty() && !counterpart.supported {
            return Ok(None);
        }
        let mut tokens = Vec::new();
        if let Some(declaration) = origin.declaration_at(symbol.token) {
            if declaration.top_level {
                tokens.extend(
                    counterpart
                        .declarations
                        .iter()
                        .filter(|d| {
                            d.top_level
                                && d.name == symbol.name
                                && counterpart.declaration_module(d).unwrap_or("") == symbol.owner
                                && d.accessibility != "private"
                        })
                        .map(|d| d.token),
                );
            }
        } else if symbol.member {
            if let Some(record) = origin
                .record_types
                .iter()
                .find(|r| r.fields.iter().any(|f| f.token == symbol.token))
            {
                let field = record
                    .fields
                    .iter()
                    .find(|f| f.token == symbol.token)
                    .unwrap();
                tokens.extend(
                    counterpart
                        .record_types
                        .iter()
                        .filter(|r| {
                            r.name == record.name
                                && r.kind == record.kind
                                && r.type_parameters.len() == record.type_parameters.len()
                        })
                        .flat_map(|r| &r.fields)
                        .filter(|f| {
                            f.name == field.name
                                && f.kind == field.kind
                                && f.accessibility != "private"
                        })
                        .map(|f| f.token),
                );
            }
        } else if let Some(record) = origin.record_types.iter().find(|r| r.token == symbol.token) {
            tokens.extend(
                counterpart
                    .record_types
                    .iter()
                    .filter(|r| {
                        r.name == record.name
                            && r.kind == record.kind
                            && r.type_parameters.len() == record.type_parameters.len()
                    })
                    .map(|r| r.token),
            );
        } else if let Some(alias) = origin.type_aliases.iter().find(|a| a.token == symbol.token) {
            tokens.extend(
                counterpart
                    .type_aliases
                    .iter()
                    .filter(|a| {
                        a.name == alias.name
                            && a.type_parameters.len() == alias.type_parameters.len()
                    })
                    .map(|a| a.token),
            );
        }
        let result = if tokens.len() == 1 && supported(&counterpart, tokens[0]) {
            Some(self.source_symbol(
                &peer,
                &counterpart,
                tokens[0],
                &symbol.name,
                false,
                symbol.member,
            ))
        } else {
            None
        };
        if self.type_proofs.pairs.len() < 512 {
            self.type_proofs.pairs.insert(key, result.clone());
        }
        Ok(result)
    }
    pub(crate) fn canonical_symbol(&mut self, symbol: &Symbol) -> Result<Symbol> {
        if project::implementation(&symbol.path) {
            if let Some(pair) = self.paired_symbol(symbol)? {
                return Ok(pair);
            }
        }
        Ok(symbol.clone())
    }
    pub(crate) fn definition_target(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
        symbol: Symbol,
    ) -> Result<Option<Symbol>> {
        if let Some(pair) = self.paired_symbol(&symbol)? {
            if project::implementation(&symbol.path) || symbol.path == path && symbol.token == token
            {
                return Ok(Some(pair));
            }
        }
        if symbol.path != path || symbol.token != token || !symbol.member {
            return Ok(Some(symbol));
        }
        let Some(record) = parsed
            .record_types
            .iter()
            .find(|r| r.fields.iter().any(|f| f.token == token))
        else {
            return Ok(Some(symbol));
        };
        let field = record.fields.iter().find(|f| f.token == token).unwrap();
        if !matches!(
            field.kind.as_str(),
            "default-property" | "override-property"
        ) {
            return Ok(Some(symbol));
        }
        let mut identity = TypeIdentity {
            path: path.into(),
            token: record.token,
            arguments: Vec::new(),
        };
        for _ in 0..32 {
            let loaded = if identity.path == path {
                None
            } else {
                Some(self.parsed(&identity.path)?)
            };
            let owner = loaded.as_ref().unwrap_or(parsed);
            let Some(r) = owner
                .record_types
                .iter()
                .find(|r| r.token == identity.token)
            else {
                return Ok(None);
            };
            if let Some(contract) = r
                .fields
                .iter()
                .find(|f| f.name == field.name && f.kind == "abstract-property")
            {
                return Ok(Some(self.source_symbol(
                    &identity.path,
                    owner,
                    contract.token,
                    &field.name,
                    false,
                    true,
                )));
            }
            let (Some(base), Some(at)) = (&r.base_type, r.base_type_token) else {
                return Ok(None);
            };
            let Some(next) = self.named_type(&identity.path, owner, at, base, 1)? else {
                return Ok(None);
            };
            identity = next;
        }
        Ok(None)
    }

    fn member_of_type(
        &mut self,
        identity: TypeIdentity,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
        name: &str,
        static_access: bool,
        depth: usize,
    ) -> Result<Option<Symbol>> {
        if !self.proof_step(depth) {
            return Ok(None);
        }
        let loaded = if identity.path == path {
            None
        } else {
            Some(self.parsed(&identity.path)?)
        };
        let owner = loaded.as_ref().unwrap_or(parsed);
        let Some(record) = owner
            .record_types
            .iter()
            .find(|r| r.token == identity.token)
        else {
            return Ok(None);
        };
        let mut fields = record
            .fields
            .iter()
            .filter(|f| f.name == name)
            .collect::<Vec<_>>();
        if fields.len() == 2
            && fields.iter().any(|f| f.kind == "default-property")
            && fields.iter().any(|f| f.kind == "abstract-property")
        {
            fields.retain(|f| f.kind == "default-property");
        }
        if fields.len() > 1 {
            return Ok(None);
        }
        if let Some(field) = fields.first() {
            if (field.kind == "static-property") != static_access {
                return Ok(None);
            }
            if !supported(owner, field.token)
                || !self.type_accessible(
                    &identity.path,
                    owner,
                    record,
                    path,
                    parsed,
                    token,
                    &field.accessibility,
                )
            {
                return Ok(None);
            }
            return Ok(Some(self.source_symbol(
                &identity.path,
                owner,
                field.token,
                name,
                false,
                true,
            )));
        }
        if record.blocked_members.iter().any(|n| n == name) {
            return Ok(None);
        }
        if record.kind == "class" {
            if let (Some(base), Some(at)) = (&record.base_type, record.base_type_token) {
                if let Some(base) = self.named_type(&identity.path, owner, at, base, depth + 1)? {
                    return self.member_of_type(
                        base,
                        path,
                        parsed,
                        token,
                        name,
                        static_access,
                        depth + 1,
                    );
                }
            }
        }
        Ok(None)
    }

    fn value_type(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
        depth: usize,
    ) -> Result<Option<TypeIdentity>> {
        if !self.proof_step(depth) || !supported(parsed, token) {
            return Ok(None);
        }
        if let Some(access) = parsed.member_accesses.iter().find(|m| m.token == token) {
            let Some(field) = self.member_binding_depth(path, parsed, token, depth + 1)? else {
                if let Some(member) = self.library_member(path, parsed, token, depth + 1)? {
                    if let TypeExpr::Source {
                        path,
                        token,
                        arguments,
                    } = member.return_type
                    {
                        if arguments.is_empty() {
                            return Ok(Some(TypeIdentity {
                                path,
                                token,
                                arguments: Vec::new(),
                            }));
                        }
                    }
                }
                // A dot may qualify a module value rather than a receiver field.
                if let Some(value) = self.resolve(path, parsed, token)? {
                    if !value.member {
                        let loaded = if value.path == path {
                            None
                        } else {
                            Some(self.parsed(&value.path)?)
                        };
                        return self.binding_type(
                            &value.path,
                            loaded.as_ref().unwrap_or(parsed),
                            value.token,
                            depth + 1,
                        );
                    }
                }
                return Ok(None);
            };
            let receiver = if let Some(source) = &access.source {
                self.source_type(path, parsed, token, source, depth + 1)?
            } else {
                self.value_type(path, parsed, access.receiver, depth + 1)?
            };
            let Some(receiver) = receiver else {
                return Ok(None);
            };
            let loaded = if field.path == path {
                None
            } else {
                Some(self.parsed(&field.path)?)
            };
            let owner = loaded.as_ref().unwrap_or(parsed);
            if let Some(record) = owner
                .record_types
                .iter()
                .find(|r| r.token == receiver.token && field.path == receiver.path)
            {
                if let Some(definition) = record.fields.iter().find(|f| f.token == field.token) {
                    if let (Some(name), Some(at)) = (&definition.type_name, definition.type_token) {
                        if let Some(parameter) =
                            record.type_parameters.iter().position(|p| p == name.trim())
                        {
                            let Some(argument) = receiver.arguments.get(parameter) else {
                                return Ok(None);
                            };
                            let argument_loaded = if argument.path == path {
                                None
                            } else {
                                Some(self.parsed(&argument.path)?)
                            };
                            let argument_owner = argument_loaded.as_ref().unwrap_or(parsed);
                            return self.named_type(
                                &argument.path,
                                argument_owner,
                                argument.token,
                                &argument.name,
                                depth + 1,
                            );
                        }
                        let result = self.named_type(&field.path, &owner, at, name, depth + 1)?;
                        return Ok(result.map(|mut result| {
                            for argument in &mut result.arguments {
                                if let Some(parameter) = record
                                    .type_parameters
                                    .iter()
                                    .position(|p| p == argument.name.trim())
                                {
                                    if let Some(replacement) = receiver.arguments.get(parameter) {
                                        *argument = replacement.clone();
                                    }
                                }
                            }
                            result
                        }));
                    }
                }
            }
            return Ok(None);
        }
        let Some(symbol) = self.resolve(path, parsed, token)? else {
            return Ok(None);
        };
        if symbol.path == path {
            self.binding_type(path, parsed, symbol.token, depth + 1)
        } else {
            let declaration_file = self.parsed(&symbol.path)?;
            self.binding_type(&symbol.path, &declaration_file, symbol.token, depth + 1)
        }
    }

    fn binding_type(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        binding: usize,
        depth: usize,
    ) -> Result<Option<TypeIdentity>> {
        self.memoized_binding_type(path, parsed, binding, depth, false)
    }
    fn return_type(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        binding: usize,
        depth: usize,
    ) -> Result<Option<TypeIdentity>> {
        self.memoized_binding_type(path, parsed, binding, depth, true)
    }
    fn memoized_binding_type(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        binding: usize,
        depth: usize,
        returns: bool,
    ) -> Result<Option<TypeIdentity>> {
        if !self.proof_step(depth) {
            return Ok(None);
        }
        let key = (path.to_string(), binding, returns);
        if let Some(answer) = self.type_proofs.memo.get(&key) {
            return Ok(answer.clone());
        }
        if !self.type_proofs.active.insert(key.clone()) {
            return Ok(None);
        }
        let result = self.binding_type_inner(path, parsed, binding, depth, returns);
        self.type_proofs.active.remove(&key);
        if let Ok(answer) = &result {
            if self.type_proofs.memo.len() < 512 {
                self.type_proofs.memo.insert(key, answer.clone());
            }
        }
        result
    }
    fn binding_type_inner(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        binding: usize,
        depth: usize,
        returns: bool,
    ) -> Result<Option<TypeIdentity>> {
        if returns {
            if let Some(result) = parsed
                .function_returns
                .iter()
                .find(|f| f.binding == binding)
            {
                return self.named_type(
                    path,
                    parsed,
                    result.type_token,
                    &result.type_name,
                    depth + 1,
                );
            }
            if let Some(result) = parsed
                .function_results
                .iter()
                .find(|f| f.binding == binding)
            {
                return self.source_type(path, parsed, binding, &result.source, depth + 1);
            }
            if let Some(result) = parsed
                .record_expressions
                .iter()
                .find(|r| r.method_result == Some(binding))
            {
                if result.method_result_eligible || result.type_name.is_some() {
                    return self.record_receiver_type(path, parsed, result, depth + 1);
                }
            }
            return Ok(None);
        }
        if parsed.function_returns.iter().any(|f| f.binding == binding)
            || parsed.function_results.iter().any(|f| f.binding == binding)
        {
            return Ok(None);
        }
        // An explicit annotation is the strongest constraint. Do not bypass a
        // type we cannot resolve by guessing from the initializer instead.
        if let Some(TypeSource::Named { name, token }) = parsed
            .binding_types
            .iter()
            .filter(|f| f.binding == binding)
            .map(|f| &f.source)
            .find(|s| matches!(s, TypeSource::Named { .. }))
        {
            return self.named_type(path, parsed, *token, name, depth + 1);
        }
        if let Some(pattern) = parsed
            .pattern_bindings
            .iter()
            .find(|p| p.binding == binding)
        {
            return self.qualified_union_payload(
                path,
                parsed,
                pattern.constructor,
                pattern.argument_index as usize,
                None,
                depth + 1,
            );
        }
        if let Some(pattern) = parsed
            .record_pattern_bindings
            .iter()
            .find(|p| p.binding == binding)
        {
            if let Some(field) =
                self.member_binding_depth(path, parsed, pattern.field, depth + 1)?
            {
                let loaded = if field.path == path {
                    None
                } else {
                    Some(self.parsed(&field.path)?)
                };
                let owner = loaded.as_ref().unwrap_or(parsed);
                if let Some(f) = owner
                    .record_types
                    .iter()
                    .flat_map(|r| &r.fields)
                    .find(|f| f.token == field.token)
                {
                    if let (Some(name), Some(at)) = (&f.type_name, f.type_token) {
                        return self.named_type(&field.path, owner, at, name, depth + 1);
                    }
                }
            }
            return Ok(None);
        }
        if parsed.pattern_bindings.iter().any(|p| p.binding == binding) {
            return self.option_payload_type(path, parsed, binding, depth + 1);
        }
        for fact in parsed.binding_types.iter().filter(|f| f.binding == binding) {
            if let Some(found) = self.source_type(path, parsed, binding, &fact.source, depth + 1)? {
                return Ok(Some(found));
            }
        }
        Ok(None)
    }
    fn source_expression(
        &mut self,
        identity: TypeIdentity,
        path: &str,
        parsed: &ParsedFile,
        depth: usize,
    ) -> Result<Option<TypeExpr>> {
        let mut arguments = Vec::new();
        for argument in identity.arguments {
            let loaded = if argument.path == path {
                None
            } else {
                Some(self.parsed(&argument.path)?)
            };
            let Some(value) = self.library_named_type(
                &argument.path,
                loaded.as_ref().unwrap_or(parsed),
                argument.token,
                &argument.name,
                depth + 1,
            )?
            else {
                return Ok(None);
            };
            arguments.push(value);
        }
        Ok(Some(TypeExpr::Source {
            path: identity.path,
            token: identity.token,
            arguments,
        }))
    }
    fn instantiate_library(ty: &TypeExpr, args: &[TypeExpr], depth: usize) -> Option<TypeExpr> {
        if depth > 32 {
            return None;
        }
        library_types::instantiate(ty, args, &[])
    }
    fn library_type_choice(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
        name: &str,
        args: &[String],
        depth: usize,
    ) -> Result<Lookup<TypeExpr>> {
        if !self.proof_step(depth) {
            return Ok(Lookup::Unknown);
        }
        let simple = name.rsplit('.').next().unwrap_or(name);
        let visible = self.visible_files(path);
        for candidate in self.type_candidate_paths(path, simple)? {
            if !visible.contains(&candidate) {
                continue;
            }
            let loaded = if candidate == path {
                None
            } else {
                Some(self.parsed(&candidate)?)
            };
            let owner = loaded.as_ref().unwrap_or(parsed);
            if owner.tokens.is_empty() && !owner.supported {
                return Ok(Lookup::Unknown);
            }
            if candidate != path && project::has_signature(&candidate, &visible) {
                continue;
            }
            if let Some(record) = owner.record_types.iter().find(|r| {
                r.name == name
                    && (candidate != path
                        || r.start <= parsed.tokens[token].start
                            && parsed.tokens[token].start < r.scope_end)
            }) {
                if !self.type_accessible(
                    &candidate,
                    owner,
                    record,
                    path,
                    parsed,
                    token,
                    &record.accessibility,
                ) {
                    continue;
                }
                let identity = self.instantiate_type(
                    TypeIdentity {
                        path: candidate.clone(),
                        token: record.token,
                        arguments: Vec::new(),
                    },
                    path,
                    token,
                    args,
                    parsed,
                )?;
                return Ok(Lookup::from_proof(match identity {
                    Some(i) => self.source_expression(i, path, parsed, depth + 1)?,
                    None => None,
                }));
            }
            if let Some(alias) = owner.type_aliases.iter().find(|a| {
                a.name == name
                    && (candidate != path
                        || a.start <= parsed.tokens[token].start
                            && parsed.tokens[token].start < a.scope_end)
            }) {
                if !self.nominal_accessible(
                    &candidate,
                    owner,
                    alias.token,
                    &alias.accessibility,
                    path,
                    parsed,
                    token,
                ) {
                    continue;
                }
                if !alias.type_parameters.is_empty() || !args.is_empty() {
                    return Ok(Lookup::Unknown);
                }
                return Ok(Lookup::from_proof(self.library_named_type(
                    &candidate,
                    owner,
                    alias.target_token,
                    &alias.target,
                    depth + 1,
                )?));
            }
            if owner.owned_types.iter().any(|t| {
                t.name == name
                    && (candidate != path
                        || t.start <= parsed.tokens[token].start
                            && parsed.tokens[token].start < t.end)
            }) {
                return Ok(Lookup::Unknown);
            }
        }
        let entries = match self.external_type_candidates(path, name, args.len())? {
            Lookup::Resolved(entries) => entries,
            Lookup::Absent => return Ok(Lookup::Absent),
            Lookup::Unknown => return Ok(Lookup::Unknown),
        };
        if entries.len() != 1 {
            return Ok(Lookup::Unknown);
        }
        let identity: LibraryIdentity = match serde_json::from_value(entries[0]["identity"].clone())
        {
            Ok(i) => i,
            Err(_) => return Ok(Lookup::Unknown),
        };
        let mut arguments = Vec::new();
        for arg in args {
            let Some(arg) = self.library_named_type(path, parsed, token, arg, depth + 1)? else {
                return Ok(Lookup::Unknown);
            };
            arguments.push(arg);
        }
        // The complete import inventory can certify a physical nominal owner
        // without loading rendered signatures. F# abbreviations and erased
        // measures lack this guarantee and still require canonical type facts.
        if entries[0]["isNominal"] == true && entries[0]["isAbbreviation"] == false {
            return Ok(Lookup::Resolved(TypeExpr::Named {
                identity,
                arguments,
            }));
        }
        if !self.ensure_metadata()? {
            return Ok(Lookup::Unknown);
        }
        let choices =
            library_types::lookup_type_for_declaration(self.catalog_db(), name, &identity)?;
        if choices.len() != 1 {
            return Ok(Lookup::Unknown);
        }
        Ok(Lookup::from_proof(Self::instantiate_library(
            &choices[0],
            &arguments,
            0,
        )))
    }
    // A type-position proof is insufficient for an expression qualifier: a
    // value or module may bind the same prefix before the nominal type is used.
    // Certify absence only in the applicable complete import environments.
    fn external_scope_is_open(
        &mut self,
        path: &str,
        scope: &str,
        active: &std::collections::HashSet<String>,
        depth: usize,
    ) -> Result<Option<bool>> {
        if active.contains(scope) {
            return Ok(Some(true));
        }
        if scope.is_empty() {
            return Ok(Some(false));
        }
        if !self.proof_step(depth) {
            return Ok(None);
        }
        let simple = scope.rsplit('.').next().unwrap_or(scope);
        let Some(rows) = self
            .import_environment(path)
            .unwrap()
            .scope_names(&self.index.db, simple)?
        else {
            return Ok(None);
        };
        for row in rows
            .iter()
            .filter(|r| r["sourceFullName"].as_str() == Some(scope))
        {
            if row["kind"] == "module" && row["autoOpen"] == true {
                let Some(parent) = row["enclosingScope"].as_str() else {
                    return Ok(None);
                };
                if parent == scope {
                    return Ok(None);
                }
                match self.external_scope_is_open(path, parent, active, depth + 1)? {
                    Some(true) => return Ok(Some(true)),
                    None => return Ok(None),
                    _ => {}
                }
            }
        }
        Ok(Some(false))
    }
    pub(crate) fn module_call_root_clear(
        &mut self,
        path: &str,
        p: &ParsedFile,
        token: usize,
        qualifier: &str,
    ) -> Result<bool> {
        self.term_qualification_clear_except(
            path,
            p,
            token,
            qualifier,
            1,
            Some(AllowedTerm::SourceCallModule),
        )
    }

    fn term_qualification_clear(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
        text: &str,
        depth: usize,
    ) -> Result<bool> {
        self.term_qualification_clear_except(path, parsed, token, text, depth, None)
    }

    fn compiled_with_visible_signature(&self, file: &str, visible: &[String]) -> bool {
        if !project::implementation(file) {
            return false;
        }
        let Some(owner) = self
            .model
            .source_instance_project(file, self.active_project.as_deref())
        else {
            return false;
        };
        if !owner.exact {
            return false;
        }
        let mut peers = owner
            .files
            .iter()
            .filter(|other| project::same_stem(file, other));
        peers
            .next()
            .is_some_and(|sig| project::signature(sig) && visible.contains(sig))
            && peers
                .next()
                .is_some_and(|implementation| implementation == file)
            && peers.next().is_none()
    }

    fn term_qualification_clear_except(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
        text: &str,
        depth: usize,
        allowed: Option<AllowedTerm<'_>>,
    ) -> Result<bool> {
        if !self.proof_step(depth) || !self.ensure_builtins(path)? {
            return Ok(false);
        }
        let Some(mut name) = nominal_name(text) else {
            return Ok(false);
        };
        let global = name.starts_with("global.");
        if global {
            name = name[7..].to_string();
        }
        let parts = name.split('.').collect::<Vec<_>>();
        if parts.is_empty() || parts.len() > 64 {
            return Ok(false);
        }
        let offset = parsed.tokens[token].start;
        if !global
            && parsed
                .potential_bindings
                .iter()
                .any(|d| d.name == parts[0] && d.visible_start <= offset && offset < d.scope_end)
        {
            return Ok(false);
        }
        if !global
            && parsed.uncertain.iter().any(|u| {
                u.start <= offset
                    && offset < u.end
                    && u.name.as_deref().is_none_or(|n| n == parts[0])
                    && !parsed
                        .potential_bindings
                        .iter()
                        .any(|d| parsed.tokens[d.token].start == u.start && d.name == parts[0])
            })
        {
            return Ok(false);
        }
        let mut active = if global {
            std::collections::HashSet::from([String::new()])
        } else {
            let Some(scopes) = self.source_lookup_scopes(path, parsed, token)? else {
                return Ok(false);
            };
            scopes
        };
        if !global {
            // Only the source module resolver follows a module abbreviation in
            // its declaration-time environment. It cannot supply a nominal root.
            if !matches!(allowed, Some(AllowedTerm::SourceCallModule))
                && parsed
                    .aliases
                    .iter()
                    .any(|a| a.name == parts[0] && a.offset < offset && offset < a.scope_end)
            {
                return Ok(false);
            }
            let Some(opens) = self.import_environment(path).unwrap().assembly_auto_opens() else {
                self.record_provider_import_blocker(path, &format!("expression qualifier {text}"));
                return Ok(false);
            };
            for open in opens {
                let Some(scope) = open["modulePath"].as_str() else {
                    return Ok(false);
                };
                active.insert(scope.to_string());
            }
        }
        if active.len() > 2048 {
            return Ok(false);
        }
        let visible = self.visible_files(path);
        if let Some(AllowedTerm::StaticMethodOwner(Some(root))) = allowed {
            // A type can itself supply a static value at the next component.
            // The source module proof does not model that competition.
            if self
                .type_candidate_paths(path, root)?
                .iter()
                .any(|p| visible.contains(p))
                || self
                    .import_environment(path)
                    .unwrap()
                    .type_names(&self.index.db, root)?
                    .is_none_or(|types| !types.is_empty())
            {
                return Ok(false);
            }
        }
        let mut allowed_visible = false;
        let mut prefix = String::new();
        for (position, part) in parts.iter().enumerate() {
            if !self.proof_step(depth + 1) {
                return Ok(false);
            }
            if !prefix.is_empty() {
                prefix.push('.');
            }
            prefix.push_str(part);
            let Some(terms) = self
                .import_environment(path)
                .unwrap()
                .term_names(&self.index.db, part)?
            else {
                return Ok(false);
            };
            let Some(scopes) = self
                .import_environment(path)
                .unwrap()
                .scope_names(&self.index.db, part)?
            else {
                return Ok(false);
            };
            let mut candidates = std::collections::HashSet::new();
            for scope in &active {
                candidates.insert(if scope.is_empty() {
                    prefix.clone()
                } else {
                    format!("{scope}.{prefix}")
                });
            }
            for row in terms {
                let Some(full) = row["sourceFullName"].as_str() else {
                    return Ok(false);
                };
                if matches!(allowed, Some(AllowedTerm::External(allowed)) if allowed == &row) {
                    let declaring = row["declaringScope"].as_str().unwrap_or("");
                    let visible = if candidates.contains(full) {
                        Some(true)
                    } else if position == 0 && !global {
                        self.external_scope_is_open(path, declaring, &active, depth + 1)?
                    } else {
                        Some(false)
                    };
                    match visible {
                        Some(true) => allowed_visible = true,
                        Some(false) => {}
                        None => return Ok(false),
                    }
                    continue;
                }
                if candidates.contains(full) {
                    return Ok(false);
                }
                if position == 0 && !global {
                    let Some(declaring) = row["declaringScope"].as_str() else {
                        return Ok(false);
                    };
                    let scope = if row["kind"] == "unionCase" {
                        row["enclosingScope"].as_str().unwrap_or(declaring)
                    } else {
                        declaring
                    };
                    // Enum/static literal fields are visible only through their
                    // actual declaring type/open type, not its namespace.
                    if self.external_scope_is_open(path, scope, &active, depth + 1)? != Some(false)
                    {
                        return Ok(false);
                    }
                }
            }
            for row in scopes {
                if position == 0
                    && row["kind"] == "namespace"
                    && matches!(allowed, Some(AllowedTerm::StaticMethodOwner(Some(root))) if row["sourceFullName"].as_str() == Some(root))
                {
                    continue;
                }
                if row["kind"] != "module"
                    && matches!(allowed, None | Some(AllowedTerm::External(_)))
                {
                    continue;
                }
                let Some(full) = row["sourceFullName"].as_str() else {
                    return Ok(false);
                };
                if candidates.contains(full) {
                    return Ok(false);
                }
                if position == 0 && !global {
                    let Some(parent) = row["enclosingScope"].as_str() else {
                        return Ok(false);
                    };
                    if self.external_scope_is_open(path, parent, &active, depth + 1)? != Some(false)
                    {
                        return Ok(false);
                    }
                }
            }
            // Source declarations use the same applicable prefix paths. No
            // global spelling scan is treated as a binding proof.
            if position == 0
                && !global
                && parsed
                    .declarations
                    .iter()
                    .any(|d| d.name == *part && d.visible_start <= offset && offset < d.scope_end)
            {
                return Ok(false);
            }
            for candidate in &candidates {
                let (scope, name) = candidate.rsplit_once('.').unwrap_or(("", candidate));
                if !self
                    .visible_exports(scope, name, path, parsed, token, &visible)?
                    .is_some_and(|matches| matches.is_empty())
                {
                    return Ok(false);
                }
            }
            // A closed module can export an unresolved uppercase binding. Its
            // lexical uncertainty span has ended, but opening/qualifying that
            // module does not turn the missing declaration into proven absence.
            for file in self.nominal_candidate_paths(part)? {
                if !visible.contains(&file) {
                    continue;
                }
                if file != path && self.compiled_with_visible_signature(&file, &visible) {
                    continue;
                }
                let loaded = if file == path {
                    None
                } else {
                    Some(self.parsed(&file)?)
                };
                let owner = loaded.as_ref().unwrap_or(parsed);
                for declaration in owner
                    .declarations
                    .iter()
                    .chain(&owner.potential_bindings)
                    .filter(|d| {
                        d.top_level
                            && d.name == *part
                            && (file != path || d.visible_start <= offset)
                    })
                {
                    if !self.nominal_accessible(
                        &file,
                        owner,
                        declaration.token,
                        &declaration.accessibility,
                        path,
                        parsed,
                        token,
                    ) {
                        continue;
                    }
                    let scope = owner.declaration_module(declaration).unwrap_or("");
                    let full = if scope.is_empty() {
                        part.to_string()
                    } else {
                        format!("{scope}.{part}")
                    };
                    if candidates.contains(&full)
                        || position == 0
                            && !global
                            && self.source_scope_is_open(&file, owner, scope, &active, depth + 1)?
                                != Some(false)
                    {
                        return Ok(false);
                    }
                }
                for declaration in owner.pattern_declarations.iter().filter(|d| {
                    d.top_level && d.name == *part && (file != path || d.scope_start <= offset)
                }) {
                    if !self.nominal_accessible(
                        &file,
                        owner,
                        declaration.token,
                        &declaration.accessibility,
                        path,
                        parsed,
                        token,
                    ) {
                        continue;
                    }
                    // The grammar's singleton-case candidate may be an alias
                    // RHS; only declaration-site type proof discharges it.
                    if owner
                        .type_aliases
                        .iter()
                        .any(|a| a.target_token == declaration.token)
                        && self
                            .type_definition(&file, owner, declaration.token)?
                            .is_some()
                    {
                        continue;
                    }
                    let full = format!("{}.{}", declaration.module, part);
                    let qualified = declaration
                        .type_owner
                        .as_ref()
                        .map(|owner| format!("{owner}.{part}"));
                    if (!declaration.qualified_only && candidates.contains(&full))
                        || qualified
                            .as_ref()
                            .is_some_and(|name| candidates.contains(name))
                        || position == 0
                            && !global
                            && !declaration.qualified_only
                            && self.source_scope_is_open(
                                &file,
                                owner,
                                &declaration.module,
                                &active,
                                depth + 1,
                            )? != Some(false)
                    {
                        return Ok(false);
                    }
                }
            }
            let mut saw_source_scope = false;
            for (file, module, valid) in self.module_facts(path, part)? {
                if !visible.contains(&file) {
                    continue;
                }
                if !valid {
                    return Ok(false);
                }
                if matches!(
                    allowed,
                    Some(AllowedTerm::StaticMethodOwner(_) | AllowedTerm::SourceCallModule)
                ) {
                    // Other files see the signature's public module, even
                    // when both signature and implementation contain its name.
                    if file != path && self.compiled_with_visible_signature(&file, &visible) {
                        continue;
                    }
                    if file == path && module.start >= offset {
                        continue;
                    }
                    // A second source scope can supply a different path under
                    // an open. A static receiver also excludes a final module.
                    if saw_source_scope
                        || (matches!(allowed, Some(AllowedTerm::StaticMethodOwner(_)))
                            && position + 1 == parts.len())
                    {
                        return Ok(false);
                    }
                    saw_source_scope = true;
                    continue;
                }
                if let Some(AllowedTerm::DocumentModule(start)) = allowed {
                    // Avoid selecting a sibling by spelling in the presence of another
                    // source module, including one contributed through an AutoOpen.
                    if file == path && start == module.start && candidates.contains(&module.name) {
                        allowed_visible = true;
                        continue;
                    }
                    if module.name.rsplit('.').next() == Some(*part) {
                        return Ok(false);
                    }
                }
                if candidates.contains(&module.name) && (file != path || module.start < offset) {
                    return Ok(false);
                }
            }
        }
        Ok(matches!(
            allowed,
            None | Some(AllowedTerm::SourceCallModule | AllowedTerm::StaticMethodOwner(_))
        ) || allowed_visible)
    }
    /// A root module in the compiler-selected references can supply an expression
    /// qualifier when no source or metadata declaration can shadow that name.
    /// Nested modules, abbreviations and overload selection need separate proofs.
    pub(crate) fn external_root_module_value(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
        root: &str,
    ) -> Result<Option<(LibraryIdentity, String)>> {
        let Some(head) = token.checked_sub(2) else {
            return Ok(None);
        };
        if parsed.tokens[head].text != root
            || !parsed.qualifier_roots.contains(&head)
            || !parsed.binding_supported(head)
            || !self.context_exact(path)
            || !self.ensure_builtins(path)?
        {
            return Ok(None);
        }
        let env = self.import_environment(path).unwrap();
        let db = &self.index.db;
        let Some(scopes) = env.scope_names(db, root)? else {
            return Ok(None);
        };
        let [owner] = scopes.as_slice() else {
            return Ok(None);
        };
        if owner["kind"] != "module"
            || owner["sourceFullName"] != root
            || owner["enclosingScope"] != ""
            || !env
                .type_names(db, root)?
                .is_some_and(|rows| rows.is_empty())
            || !env
                .term_names(db, root)?
                .is_some_and(|rows| rows.is_empty())
        {
            return Ok(None);
        }
        let name = &parsed.tokens[token].text;
        let Some(terms) = env.term_names(db, name)? else {
            return Ok(None);
        };
        let mut matching = terms.iter().filter(|row| row["declaringScope"] == root);
        let Some(term) = matching.next() else {
            return Ok(None);
        };
        let full = format!("{root}.{name}");
        let Ok(identity) = serde_json::from_value::<LibraryIdentity>(term["identity"].clone())
        else {
            return Ok(None);
        };
        let Some(xml) = term["xmlDocId"].as_str().filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        if matching.next().is_some()
            || term["kind"] != "value"
            || term["isStatic"] != true
            || term["sourceFullName"] != full
            || term["displayName"] != name.as_str()
            || owner["identity"]["assemblyPath"] != identity.assembly_path
            || owner["identity"]["assemblyName"] != identity.assembly_name
        {
            return Ok(None);
        }
        let project = self
            .model
            .source_instance_project(path, self.active_project.as_deref())
            .unwrap();
        if !project
            .reference_bindings
            .iter()
            .any(|r| r["path"] == identity.assembly_path && r["isWorkspace"] == false)
            || project
                .reference_bindings
                .iter()
                .any(|r| r["isWorkspace"] == true)
        {
            return Ok(None);
        }

        // A file can create an implicit source module even when the root's
        // spelling never occurs in its text. Check that domain separately.
        let visible = self.visible_files(path);
        if visible.iter().any(|file| {
            std::path::Path::new(file)
                .file_stem()
                .and_then(|s| s.to_str())
                .is_none_or(|stem| stem.split('.').any(|part| part.eq_ignore_ascii_case(root)))
        }) {
            return Ok(None);
        }
        // Be conservative with competing source roles, including aliases and
        // opened values. Multiple plain root uses in this document are fine.
        for file in self.nominal_candidate_paths(root)? {
            if visible.contains(&file) && file != path {
                return Ok(None);
            }
        }
        if !self.index_errors.is_empty()
            || parsed
                .tokens
                .iter()
                .enumerate()
                .any(|(i, t)| t.ident && t.text == root && !parsed.qualifier_roots.contains(&i))
        {
            return Ok(None);
        }
        Ok(Some((identity, xml.to_owned())))
    }
    pub(crate) fn qualified_nominal_receiver(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
        text: &str,
        depth: usize,
    ) -> Result<Lookup<TypeExpr>> {
        if !self.term_qualification_clear(path, parsed, token, text, depth + 1)? {
            return Ok(Lookup::Unknown);
        }
        self.library_named_type_proof(path, parsed, token, text, depth + 1)
    }
    pub(crate) fn library_named_type_proof(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
        text: &str,
        depth: usize,
    ) -> Result<Lookup<TypeExpr>> {
        if !self.proof_step(depth) || !supported(parsed, token) {
            return Ok(Lookup::Unknown);
        }
        // Source names that dominate all later imports need no external work.
        if let Some(identity) = self.named_type(path, parsed, token, text, depth + 1)? {
            return Ok(Lookup::from_proof(self.source_expression(
                identity,
                path,
                parsed,
                depth + 1,
            )?));
        }
        let Some((mut name, args)) = nominal_application(text) else {
            return Ok(Lookup::Unknown);
        };
        let global = name.starts_with("global.");
        if global {
            name = name[7..].into();
        }
        let offset = parsed.tokens[token].start;
        let mut choices = Vec::new();
        let local_start = if !name.contains('.') && !global {
            Self::module_choices(parsed, token, &name, false)
                .into_iter()
                .find_map(|choice| {
                    parsed
                        .owned_types
                        .iter()
                        .filter(|t| t.name == choice && t.start < offset && offset < t.end)
                        .map(|t| t.start)
                        .max()
                })
        } else {
            None
        };
        if !name.contains('.') && !global {
            let imports =
                self.effective_imports_since(path, parsed, token, local_start.unwrap_or(0))?;
            for open in imports.iter().rev().filter(|o| {
                o.offset < offset
                    && offset < o.scope_end
                    && local_start.is_none_or(|s| o.offset > s)
            }) {
                if open.name.is_empty() {
                    return Ok(Lookup::Unknown);
                }
                // Source and external module/namespace environments are merged
                // in order. Missing detailed rows never certify name absence.
                for module in Self::module_choices(
                    parsed,
                    open.environment_token(parsed, token),
                    &open.name,
                    false,
                ) {
                    choices.push(format!("{module}.{name}"));
                }
            }
        }
        choices.extend(if global {
            vec![name.clone()]
        } else {
            Self::module_choices(parsed, token, &name, true)
        });
        if !name.contains('.') && !global {
            choices.push(format!("Microsoft.FSharp.Core.{name}"));
        }
        let mut seen = std::collections::HashSet::new();
        for choice in choices {
            if !seen.insert(choice.clone()) {
                continue;
            }
            match self.library_type_choice(path, parsed, token, &choice, &args, depth + 1)? {
                Lookup::Absent => {}
                outcome => return Ok(outcome),
            }
        }
        Ok(Lookup::Absent)
    }
    pub(crate) fn library_named_type(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
        text: &str,
        depth: usize,
    ) -> Result<Option<TypeExpr>> {
        Ok(self
            .library_named_type_proof(path, parsed, token, text, depth)?
            .resolved())
    }
    fn library_binding_type(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        binding: usize,
        depth: usize,
    ) -> Result<Option<TypeExpr>> {
        if !self.proof_step(depth) {
            return Ok(None);
        }
        for fact in parsed.binding_types.iter().filter(|f| f.binding == binding) {
            if let TypeSource::Named { name, token } = &fact.source {
                return self.library_named_type(path, parsed, *token, name, depth + 1);
            }
        }
        for fact in parsed.binding_types.iter().filter(|f| f.binding == binding) {
            if let Some(ty) =
                self.library_source_type(path, parsed, binding, &fact.source, depth + 1)?
            {
                return Ok(Some(ty));
            }
        }
        Ok(None)
    }
    fn library_source_type(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
        source: &TypeSource,
        depth: usize,
    ) -> Result<Option<TypeExpr>> {
        if !self.proof_step(depth) {
            return Ok(None);
        }
        match source {
            TypeSource::Named { name, token } => {
                self.library_named_type(path, parsed, *token, name, depth + 1)
            }
            TypeSource::Alias { token } => self.library_value_type(path, parsed, *token, depth + 1),
            TypeSource::FunctionResult {
                function,
                arguments,
            } => {
                let Some(callee) = self.resolve(path, parsed, *function)? else {
                    return Ok(None);
                };
                let loaded = if callee.path == path {
                    None
                } else {
                    Some(self.parsed(&callee.path)?)
                };
                let owner = loaded.as_ref().unwrap_or(parsed);
                if let Some(result) = owner
                    .function_returns
                    .iter()
                    .find(|f| f.binding == callee.token && f.arity == *arguments)
                {
                    return self.library_named_type(
                        &callee.path,
                        owner,
                        result.type_token,
                        &result.type_name,
                        depth + 1,
                    );
                }
                Ok(None)
            }
            _ => {
                if let Some(identity) = self.source_type(path, parsed, token, source, depth + 1)? {
                    self.source_expression(identity, path, parsed, depth + 1)
                } else {
                    Ok(None)
                }
            }
        }
    }
    fn library_value_type(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
        depth: usize,
    ) -> Result<Option<TypeExpr>> {
        if !self.proof_step(depth) {
            return Ok(None);
        }
        if parsed.member_accesses.iter().any(|m| m.token == token) {
            if let Some(member) = self.library_member(path, parsed, token, depth + 1)? {
                return Ok(Some(member.return_type));
            }
        }
        let Some(symbol) = self.resolve(path, parsed, token)? else {
            return Ok(None);
        };
        if symbol.member {
            return Ok(None);
        }
        let loaded = if symbol.path == path {
            None
        } else {
            Some(self.parsed(&symbol.path)?)
        };
        self.library_binding_type(
            &symbol.path,
            loaded.as_ref().unwrap_or(parsed),
            symbol.token,
            depth + 1,
        )
    }
    pub(crate) fn display_proven_type(
        &mut self,
        ty: &TypeExpr,
        depth: usize,
    ) -> Result<Option<String>> {
        if depth > 32 {
            return Ok(None);
        }
        let (name, arguments) = match ty {
            TypeExpr::Source {
                path,
                token,
                arguments,
            } => {
                let parsed = self.parsed(path)?;
                let Some(record) = parsed.record_types.iter().find(|r| r.token == *token) else {
                    return Ok(None);
                };
                (
                    record
                        .name
                        .rsplit('.')
                        .next()
                        .unwrap_or(&record.name)
                        .to_string(),
                    arguments,
                )
            }
            TypeExpr::Named {
                identity,
                arguments,
            } => {
                let name = match identity.full_name.as_str() {
                    "System.Int32" => "int",
                    "System.String" => "string",
                    "System.Boolean" => "bool",
                    "System.Int64" => "int64",
                    "System.Double" => "float",
                    "System.Single" => "float32",
                    "System.Object" => "obj",
                    other => other.split('`').next().unwrap_or(other),
                };
                (name.to_string(), arguments)
            }
            _ => return Ok(None),
        };
        if arguments.is_empty() {
            return Ok(Some(name));
        }
        let mut shown = Vec::new();
        for argument in arguments {
            let Some(text) = self.display_proven_type(argument, depth + 1)? else {
                return Ok(None);
            };
            shown.push(text);
        }
        Ok(Some(format!("{}<{}>", name, shown.join(", "))))
    }
    pub(crate) fn library_member(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
        depth: usize,
    ) -> Result<Option<LibraryMember>> {
        if !self.proof_step(depth) {
            return Ok(None);
        }
        let Some(access) = parsed.member_accesses.iter().find(|m| m.token == token) else {
            return Ok(None);
        };
        let mut is_static = false;
        let mut receiver = if let Some(source) = &access.source {
            self.library_source_type(path, parsed, token, source, depth + 1)?
        } else {
            self.library_value_type(path, parsed, access.receiver, depth + 1)?
        };
        if receiver.is_none()
            && access.source.is_none()
            && self.resolve(path, parsed, access.receiver)?.is_none()
        {
            if let Some(qualifier) = parsed.qualifier(token) {
                receiver = self
                    .qualified_nominal_receiver(
                        path,
                        parsed,
                        access.receiver,
                        &qualifier,
                        depth + 1,
                    )?
                    .resolved();
                is_static = receiver.is_some();
            }
        }
        let Some(receiver) = receiver else {
            return Ok(None);
        };
        if matches!(receiver, TypeExpr::Source { .. }) || !self.ensure_metadata()? {
            return Ok(None);
        }
        library_types::lookup_property(
            self.catalog_db(),
            &receiver,
            &parsed.tokens[token].text,
            is_static,
        )
    }

    fn explicit_annotation(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
        depth: usize,
    ) -> Result<Option<(String, usize, String)>> {
        if !self.proof_step(depth) {
            return Ok(None);
        }
        let Some(symbol) = self.resolve(path, parsed, token)? else {
            return Ok(None);
        };
        let loaded = if symbol.path == path {
            None
        } else {
            Some(self.parsed(&symbol.path)?)
        };
        let owner = loaded.as_ref().unwrap_or(parsed);
        // A resolved nongeneric record field carries an explicit annotation in
        // its declaration environment, just as a parameter does. Do not use a
        // caller-local name or an unsubstituted generic field as its type.
        if symbol.member {
            if let Some(field) = owner
                .record_types
                .iter()
                .filter(|record| record.kind == "record" && record.type_parameters.is_empty())
                .flat_map(|record| &record.fields)
                .find(|field| field.token == symbol.token && field.kind == "field")
            {
                if let (Some(name), Some(at)) = (&field.type_name, field.type_token) {
                    return Ok(Some((symbol.path.clone(), at, name.clone())));
                }
            }
            return Ok(None);
        }
        for fact in owner
            .binding_types
            .iter()
            .filter(|f| f.binding == symbol.token)
        {
            match &fact.source {
                TypeSource::Named { name, token } => {
                    return Ok(Some((symbol.path.clone(), *token, name.clone())))
                }
                TypeSource::Alias { token } => {
                    return self.explicit_annotation(&symbol.path, owner, *token, depth + 1)
                }
                _ => {}
            }
        }
        Ok(None)
    }
    // A declaration's lexical interval is not its exported lifetime. Keep the
    // applicable source scopes separate so a closed, opened module can still
    // contribute values, patterns and types, while an unopened sibling cannot.
    fn source_lookup_scopes(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
    ) -> Result<Option<std::collections::HashSet<String>>> {
        let offset = parsed.tokens[token].start;
        let mut scopes = std::collections::HashSet::from([String::new()]);
        let mut current = parsed.module_at(token);
        while let Some(scope) = current {
            scopes.insert(scope.to_string());
            current = scope.rsplit_once('.').map(|p| p.0);
        }
        for import in self.effective_imports(path, parsed, token)? {
            if import.offset >= offset || offset >= import.scope_end {
                continue;
            }
            if import.name.is_empty() {
                return Ok(None);
            }
            let import_token = import.environment_token(parsed, token);
            scopes.extend(Self::module_choices(
                parsed,
                import_token,
                &import.name,
                false,
            ));
            scopes.extend(self.opened_modules(path, parsed, import_token, &import.name)?);
        }
        Ok((scopes.len() <= 2048).then_some(scopes))
    }

    fn source_scope_is_open(
        &mut self,
        owner_path: &str,
        owner: &ParsedFile,
        scope: &str,
        active: &std::collections::HashSet<String>,
        depth: usize,
    ) -> Result<Option<bool>> {
        if !self.proof_step(depth) {
            return Ok(None);
        }
        if active.contains(scope) {
            return Ok(Some(true));
        }
        let parent = scope.rsplit_once('.').map(|p| p.0).unwrap_or("");
        let attributes = owner
            .attributes
            .iter()
            .filter(|a| a.owner_kind == "module" && a.owner == scope)
            .collect::<Vec<_>>();
        if attributes.is_empty() {
            return Ok(Some(false));
        }
        let parent_open =
            self.source_scope_is_open(owner_path, owner, parent, active, depth + 1)?;
        if parent_open == Some(false) {
            return Ok(Some(false));
        }
        let mut unknown = parent_open.is_none();
        for attribute in attributes {
            match self.attribute_effect(owner_path, owner, attribute)? {
                AttributeEffect::AutoOpen if !unknown => return Ok(Some(true)),
                AttributeEffect::Unknown => unknown = true,
                _ => {}
            }
        }
        Ok(if unknown { None } else { Some(false) })
    }

    fn source_name_shadow(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
        name: &str,
        pattern: bool,
    ) -> Result<bool> {
        let Some(active) = self.source_lookup_scopes(path, parsed, token)? else {
            return Ok(true);
        };
        let offset = parsed.tokens[token].start;
        let visible = self.visible_files(path);
        for candidate in self.nominal_candidate_paths(name)? {
            if !visible.contains(&candidate) {
                continue;
            }
            if candidate != path && project::has_signature(&candidate, &visible) {
                continue;
            }
            let loaded = if candidate == path {
                None
            } else {
                Some(self.parsed(&candidate)?)
            };
            let owner = loaded.as_ref().unwrap_or(parsed);
            if owner.tokens.is_empty() && !owner.supported {
                return Ok(true);
            }
            if pattern {
                for declaration in owner
                    .declarations
                    .iter()
                    .chain(&owner.potential_bindings)
                    .filter(|d| d.name == name && (candidate != path || d.visible_start <= offset))
                {
                    if !self.nominal_accessible(
                        &candidate,
                        owner,
                        declaration.token,
                        &declaration.accessibility,
                        path,
                        parsed,
                        token,
                    ) {
                        continue;
                    }
                    if !declaration.top_level {
                        if candidate == path && offset < declaration.scope_end {
                            return Ok(true);
                        }
                    } else {
                        let scope = owner.declaration_module(declaration).unwrap_or("");
                        if self.source_scope_is_open(&candidate, owner, scope, &active, 0)?
                            != Some(false)
                        {
                            return Ok(true);
                        }
                    }
                }

                for declaration in owner.pattern_declarations.iter().filter(|d| d.name == name) {
                    if candidate == path && declaration.scope_start > offset {
                        continue;
                    }
                    if !self.nominal_accessible(
                        &candidate,
                        owner,
                        declaration.token,
                        &declaration.accessibility,
                        path,
                        parsed,
                        token,
                    ) {
                        continue;
                    }
                    if !declaration.top_level {
                        if candidate == path
                            && declaration.scope_start <= offset
                            && offset < declaration.scope_end
                        {
                            return Ok(true);
                        }
                        continue;
                    }
                    if !declaration.qualified_only
                        && self.source_scope_is_open(
                            &candidate,
                            owner,
                            &declaration.module,
                            &active,
                            0,
                        )? != Some(false)
                    {
                        return Ok(true);
                    }
                }
            } else {
                for declaration in owner.owned_types.iter().filter(|t| {
                    t.name.rsplit('.').next() == Some(name)
                        && (candidate != path || t.start <= offset)
                }) {
                    let scope = declaration.name.rsplit_once('.').map(|p| p.0).unwrap_or("");
                    if self.source_scope_is_open(&candidate, owner, scope, &active, 0)?
                        != Some(false)
                    {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }
    fn option_payload_type(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        binding: usize,
        depth: usize,
    ) -> Result<Option<TypeIdentity>> {
        let Some(fact) = parsed
            .pattern_bindings
            .iter()
            .find(|f| f.binding == binding)
        else {
            return Ok(None);
        };
        if fact.argument_index != 0 {
            return Ok(None);
        }
        let case = parsed.tokens[fact.constructor].text.as_str();
        if !matches!(case, "Some" | "ValueSome") || parsed.qualifier(fact.constructor).is_some() {
            return Ok(None);
        }
        let Some((owner_path, at, text)) =
            self.explicit_annotation(path, parsed, fact.scrutinee, depth + 1)?
        else {
            return Ok(None);
        };
        let (container, payload) = if let Some(inner) = text.trim().strip_suffix(" option") {
            ("option".to_string(), inner.trim().to_string())
        } else if let Some(inner) = text.trim().strip_suffix(" voption") {
            ("voption".to_string(), inner.trim().to_string())
        } else if let Some((name, args)) = nominal_application(&text) {
            if args.len() != 1 {
                return Ok(None);
            }
            (name, args[0].clone())
        } else {
            return Ok(None);
        };
        if !matches!(
            (container.as_str(), case),
            ("option", "Some") | ("voption", "ValueSome")
        ) {
            return Ok(None);
        }
        let loaded = if owner_path == path {
            None
        } else {
            Some(self.parsed(&owner_path)?)
        };
        let annotation = loaded.as_ref().unwrap_or(parsed);
        if self.source_name_shadow(&owner_path, annotation, at, &container, false)?
            || self.source_name_shadow(path, parsed, fact.constructor, case, true)?
            || !self.ensure_builtins(&owner_path)?
            || !self.ensure_builtins(path)?
        {
            return Ok(None);
        }
        let env = self.import_environment(path).unwrap();
        let (Some(ty), Some(pattern)) = (
            self.import_environment(&owner_path)
                .unwrap()
                .unique_type(&container, 1),
            env.unique_pattern(case),
        ) else {
            return Ok(None);
        };
        if pattern["payloadCount"] != 1
            || pattern["payloadType"]["kind"] != "typeParameter"
            || pattern["payloadType"]["index"] != 0
            || pattern["declaringType"]["identity"] != ty["canonicalType"]["identity"]
        {
            return Ok(None);
        }
        self.named_type(&owner_path, annotation, at, &payload, depth + 1)
    }

    fn selector_has_value_receiver(parsed: &ParsedFile, token: usize) -> bool {
        let mut current = token;
        for _ in 0..64 {
            let Some(access) = parsed
                .member_accesses
                .iter()
                .find(|access| access.token == current)
            else {
                return false;
            };
            if access.source.is_some() {
                // Parenthesized/annotated expression facts are not used as a
                // negative type-namespace proof until their root is certified.
                return false;
            }
            if parsed
                .local_binding(access.receiver)
                .is_some_and(|binding| !binding.top_level)
                && supported(parsed, access.receiver)
            {
                return true;
            }
            if access.receiver >= current {
                return false;
            }
            current = access.receiver;
        }
        false
    }

    pub(crate) fn type_reference_role_disjoint(parsed: &ParsedFile, token: usize) -> bool {
        // The grammar's singleton union case can also be an alias RHS. Keep
        // these candidate type positions until nominal lookup settles them.
        if parsed.explicit_constructor_heads.contains(&token)
            || parsed.type_uses.iter().any(|usage| usage.token == token)
            || parsed
                .nominal_declarations
                .iter()
                .any(|declaration| declaration.token == token)
            || parsed
                .type_aliases
                .iter()
                .any(|alias| alias.token == token || alias.target_token == token)
            || parsed
                .record_types
                .iter()
                .any(|record| record.token == token)
        {
            return false;
        }
        parsed
            .record_expressions
            .iter()
            .any(|r| r.fields.contains(&token))
            || parsed
                .record_pattern_bindings
                .iter()
                .any(|p| p.field == token)
            || parsed
                .record_types
                .iter()
                .flat_map(|r| &r.fields)
                .any(|f| f.token == token)
            || parsed.pattern_declarations.iter().any(|d| d.token == token)
            || parsed.declaration_at(token).is_some()
            || parsed.potential_bindings.iter().any(|d| d.token == token)
            || parsed.union_payload_labels.contains(&token)
            || parsed.module_name_tokens.contains(&token)
            || Self::selector_has_value_receiver(parsed, token)
    }

    // These are parser-certified occurrences in disjoint namespaces, not
    // failed semantic lookups. Record labels and puns deliberately stay in the
    // candidate domain even when they also introduce a local binding.
    pub(crate) fn record_field_role_disjoint(parsed: &ParsedFile, token: usize) -> bool {
        if parsed
            .record_expressions
            .iter()
            .any(|r| r.fields.contains(&token))
            || parsed
                .record_pattern_bindings
                .iter()
                .any(|p| p.field == token)
            || parsed
                .record_types
                .iter()
                .flat_map(|r| &r.fields)
                .any(|f| f.token == token)
        {
            return false;
        }
        parsed.explicit_constructor_heads.contains(&token)
            || parsed.import_name_tokens.contains(&token)
            || parsed.type_name_tokens.contains(&token)
            || parsed.type_uses.iter().any(|u| u.token == token)
            || parsed
                .type_aliases
                .iter()
                .any(|a| a.token == token || a.target_token == token)
            || parsed.record_types.iter().any(|r| r.token == token)
            || parsed.pattern_declarations.iter().any(|d| d.token == token)
            || parsed.declaration_at(token).is_some()
            || parsed.potential_bindings.iter().any(|d| d.token == token)
            || parsed.module_name_tokens.contains(&token)
            || parsed.union_payload_labels.contains(&token)
            || parsed.qualifier_roots.contains(&token)
    }

    pub(crate) fn member_cannot_reference(
        &mut self,
        symbol: &Symbol,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
    ) -> Result<bool> {
        if !symbol.member {
            return Ok(false);
        }
        if parsed.anonymous_record_labels.contains(&token) {
            return Ok(true);
        }
        if let Some(access) = parsed.member_accesses.iter().find(|m| m.token == token) {
            if parsed
                .local_binding(access.receiver)
                .is_some_and(|d| parsed.anonymous_record_bindings.contains(&d.token))
            {
                return Ok(true);
            }
            let known = if let Some(source) = &access.source {
                self.source_type(path, parsed, token, source, 1)?
            } else {
                self.value_type(path, parsed, access.receiver, 1)?
            };
            if let Some(identity) = known {
                let loaded = if identity.path == path {
                    None
                } else {
                    Some(self.parsed(&identity.path)?)
                };
                let owner = loaded.as_ref().unwrap_or(parsed);
                if let Some(record) = owner
                    .record_types
                    .iter()
                    .find(|r| r.token == identity.token)
                {
                    // Nominal records do not inherit fields from a different
                    // record declaration; an extension cannot change that ID.
                    if record.kind == "record"
                        && (identity.path != symbol.path || record.name != symbol.owner)
                    {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }

    fn source_type(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        binding: usize,
        source: &TypeSource,
        depth: usize,
    ) -> Result<Option<TypeIdentity>> {
        match source {
            TypeSource::Named { name, token } => {
                return self.named_type(path, parsed, *token, name, depth + 1)
            }
            TypeSource::Alias { token } => return self.value_type(path, parsed, *token, depth + 1),
            // The acknowledged-document owner solver can prove some complete
            // branch constraints. Do not turn a syntax join into a contextual
            // type identity without that same evidence contract.
            TypeSource::Match { .. } => return Ok(None),
            TypeSource::Record { fields, copy } => {
                if let Some(receiver) = copy {
                    return self.value_type(path, parsed, *receiver, depth + 1);
                }
                // Qualified record labels supply an actual nominal type;
                // a globally unique spelling by itself supplies no proof.
                for field in fields {
                    if let Some(qualifier) = parsed.qualifier(*field) {
                        return self.named_type(path, parsed, *field, &qualifier, depth + 1);
                    }
                }
                return Ok(self.local_record_construction(path, parsed, binding, fields));
            }
            TypeSource::FunctionResult {
                function,
                arguments,
            } => {
                let Some(callee) = self.resolve(path, parsed, *function)? else {
                    let name = parsed
                        .qualifier(*function)
                        .map(|p| format!("{p}.{}", parsed.tokens[*function].text))
                        .unwrap_or_else(|| parsed.tokens[*function].text.clone());
                    let Some(identity) =
                        self.named_type(path, parsed, *function, &name, depth + 1)?
                    else {
                        return Ok(None);
                    };
                    let loaded = if identity.path == path {
                        None
                    } else {
                        Some(self.parsed(&identity.path)?)
                    };
                    let owner = loaded.as_ref().unwrap_or(parsed);
                    return Ok(owner
                        .record_types
                        .iter()
                        .find(|r| r.token == identity.token && r.kind == "class")
                        .map(|_| identity));
                };
                let owner = if callee.path == path {
                    None
                } else {
                    Some(self.parsed(&callee.path)?)
                };
                let owner = owner.as_ref().unwrap_or(parsed);
                if *arguments == 1
                    && owner
                        .method_declarations
                        .iter()
                        .any(|m| m.token == callee.token && m.supported && m.is_static)
                {
                    return self.return_type(&callee.path, owner, callee.token, depth + 1);
                }
                if owner
                    .function_returns
                    .iter()
                    .any(|r| r.binding == callee.token && r.arity == *arguments)
                    || owner
                        .function_results
                        .iter()
                        .any(|r| r.binding == callee.token && r.arity == *arguments)
                {
                    return self.return_type(&callee.path, owner, callee.token, depth + 1);
                }
            }
        }
        Ok(None)
    }

    // A fresh value initializer has no receiver type to guess. F# intersects
    // the ordered label candidate lists and prefers a complete-field match.
    // A local record introduced after every active import dominates older
    // assembly/import candidates in every label list. We require one such
    // accessible complete local shape, and refuse ambiguous or recursive RHSs.
    fn local_record_construction(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        binding: usize,
        fields: &[usize],
    ) -> Option<TypeIdentity> {
        let first = *fields.first()?;
        let offset = parsed.tokens[first].start;
        let method_result = parsed
            .record_expressions
            .iter()
            .find(|r| r.method_result == Some(binding) && r.fields == fields);
        if method_result.is_some()
            || parsed
                .method_declarations
                .iter()
                .any(|m| m.token == binding)
        {
            if !self
                .fresh_method_result_proven(path, parsed, method_result?, 1)
                .ok()?
            {
                return None;
            }
        } else {
            let declaration = parsed.declaration_at(binding)?;
            if declaration.visible_start <= offset {
                return None;
            }
        }
        if !label_environment_supported(parsed, offset) {
            return None;
        }
        let imports = self.effective_imports(path, parsed, first).ok()?;
        let current = parsed.module_at(first).unwrap_or("");
        let labels = fields
            .iter()
            .map(|i| parsed.tokens[*i].text.as_str())
            .collect::<std::collections::HashSet<_>>();
        if labels.len() != fields.len() {
            return None;
        }
        let mut matches = Vec::new();
        for record in &parsed.record_types {
            let module = parsed.module_at(record.token).unwrap_or("");
            if record.kind != "record"
                || record.accessibility != "public"
                || record.start >= offset
                || offset >= record.scope_end
                || (module != current && !current.starts_with(&format!("{module}.")))
            {
                continue;
            }
            let all = record
                .fields
                .iter()
                .filter(|f| f.kind == "field")
                .collect::<Vec<_>>();
            if all.len() != labels.len()
                || !all
                    .iter()
                    .all(|f| f.accessibility == "public" && labels.contains(f.name.as_str()))
            {
                continue;
            }
            if imports
                .iter()
                .any(|o| o.offset > record.start && o.offset < offset && offset < o.scope_end)
            {
                return None;
            }
            match self.record_qualification(path, parsed, record).ok()? {
                Some(false) => matches.push(record),
                Some(true) => {}
                None => return None,
            }
        }
        let record = matches.into_iter().max_by_key(|r| r.start)?;
        if method_result.is_some_and(|r| !r.factory_atoms.is_empty())
            && !parsed
                .method_declarations
                .iter()
                .any(|m| m.token == binding && m.type_token == record.token)
        {
            return None;
        }
        if !record.type_parameters.is_empty() {
            return None;
        }
        Some(TypeIdentity {
            path: path.into(),
            token: record.token,
            arguments: Vec::new(),
        })
    }

    // Unlike an arbitrary receiver that our engine cannot type, this syntax
    // certificate proves F# reaches the field lookup with a fresh formal's
    // inference variable. A newly declared local label dominates older imports
    // in the compiler's ordered field-label environment.
    fn fresh_parameter_type(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
        receiver: usize,
    ) -> Option<TypeIdentity> {
        let fact = parsed
            .unconstrained_members
            .iter()
            .find(|f| f.token == token)?;
        let binding = parsed.local_binding(receiver)?;
        if binding.token != fact.parameter {
            return None;
        }
        let offset = parsed.tokens[token].start;
        if !label_environment_supported(parsed, offset) {
            return None;
        }
        let current = parsed.module_at(token).unwrap_or("");
        let name = &parsed.tokens[token].text;
        let mut candidates = parsed
            .record_types
            .iter()
            .filter(|r| {
                let owner = parsed.module_at(r.token).unwrap_or("");
                r.kind == "record"
                    && r.accessibility == "public"
                    && r.start < offset
                    && offset < r.scope_end
                    && (owner == current || current.starts_with(&format!("{owner}.")))
                    && r.fields.iter().any(|f| {
                        f.kind == "field" && f.name == *name && f.accessibility == "public"
                    })
            })
            .collect::<Vec<_>>();
        candidates.sort_by_key(|r| std::cmp::Reverse(r.start));
        for record in candidates {
            match self.record_qualification(path, parsed, record).ok()? {
                Some(true) => continue,
                Some(false) => {}
                None => return None,
            }
            if self
                .effective_imports_since(path, parsed, token, record.start)
                .ok()?
                .iter()
                .any(|o| o.offset > record.start && o.offset < offset && offset < o.scope_end)
            {
                return None;
            }
            return Some(TypeIdentity {
                path: path.into(),
                token: record.token,
                arguments: record
                    .type_parameters
                    .iter()
                    .map(|_| TypeArgument {
                        path: path.into(),
                        token,
                        name: "'_".into(),
                    })
                    .collect(),
            });
        }
        None
    }

    // The logical type namespace already merges ordered source and external
    // imports. Reuse that selection for receiver annotations; interpreting a
    // selected source declaration is separate from selecting its name.
    fn imported_source_type(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
        name: &str,
        args: &[String],
        depth: usize,
    ) -> Result<Option<TypeIdentity>> {
        if !self.proof_step(depth)
            || !self.imported_type_domain_closed(
                path,
                parsed,
                token,
                name,
                args.len(),
                depth + 1,
            )?
        {
            return Ok(None);
        }
        let Some(symbol) =
            self.logical_source_type(path, parsed, token, name.to_owned(), args.len())?
        else {
            return Ok(None);
        };
        let loaded = if symbol.path == path {
            None
        } else {
            Some(self.parsed(&symbol.path)?)
        };
        let owner = loaded.as_ref().unwrap_or(parsed);
        if owner.record_types.iter().any(|r| r.token == symbol.token) {
            return self.instantiate_type(
                TypeIdentity {
                    path: symbol.path.clone(),
                    token: symbol.token,
                    arguments: Vec::new(),
                },
                path,
                token,
                args,
                parsed,
            );
        }
        let Some(alias) = owner.type_aliases.iter().find(|a| a.token == symbol.token) else {
            return Ok(None);
        };
        self.expand_alias(
            &symbol.path,
            owner,
            alias,
            path,
            parsed,
            token,
            args,
            depth + 1,
        )
    }

    // This closes only the newly admitted external-import path. Direct name
    // absence is insufficient when opening a namespace can activate nested
    // AutoOpen modules. Until their type precedence is represented, retain
    // Unknown for any applicable implicit contribution instead of skipping it.
    fn imported_type_domain_closed(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
        name: &str,
        arity: usize,
        depth: usize,
    ) -> Result<bool> {
        if name.contains('.') || !self.proof_step(depth) || !self.ensure_builtins(path)? {
            return Ok(false);
        }
        let Some(entries) = self
            .import_environment(path)
            .unwrap()
            .type_names(&self.index.db, name)?
        else {
            return Ok(false);
        };
        let Some(assembly_opens) = self.import_environment(path).unwrap().assembly_auto_opens()
        else {
            return Ok(false);
        };
        let mut implicit = std::collections::HashSet::new();
        for open in assembly_opens {
            let Some(scope) = open["modulePath"].as_str() else {
                return Ok(false);
            };
            implicit.insert(scope.to_owned());
        }
        let offset = parsed.tokens[token].start;
        let mut active = std::collections::HashSet::from([String::new()]);
        let mut current = parsed.module_at(token);
        while let Some(scope) = current {
            active.insert(scope.to_owned());
            current = scope.rsplit_once('.').map(|p| p.0);
        }
        for open in self
            .effective_imports(path, parsed, token)?
            .iter()
            .filter(|o| o.offset < offset && offset < o.scope_end)
        {
            if open.name.is_empty() {
                return Ok(false);
            }
            let first = open.name.split('.').next().unwrap_or(&open.name);
            let import_token = open.environment_token(parsed, token);
            let import_offset = parsed.tokens[import_token].start;
            let source_scopes = self.opened_modules(path, parsed, import_token, &open.name)?;
            if parsed
                .aliases
                .iter()
                .any(|a| a.name == first && a.offset < import_offset && import_offset < a.scope_end)
            {
                if source_scopes.is_empty() {
                    return Ok(false);
                }
                active.extend(source_scopes);
                continue;
            }
            let choices = Self::module_choices(parsed, import_token, &open.name, false);
            let simple = open.name.rsplit('.').next().unwrap_or(&open.name);
            let Some(rows) = self
                .import_environment(path)
                .unwrap()
                .scope_names(&self.index.db, simple)?
            else {
                return Ok(false);
            };
            let external_scopes = rows
                .iter()
                .filter_map(|row| {
                    row["sourceFullName"]
                        .as_str()
                        .filter(|s| choices.iter().any(|c| c == s))
                })
                .map(str::to_owned)
                .collect::<Vec<_>>();
            if source_scopes.is_empty() && external_scopes.is_empty() {
                return Ok(false);
            }
            active.extend(source_scopes);
            active.extend(external_scopes);
            if active.len() + implicit.len() > 2048 {
                return Ok(false);
            }
        }
        for entry in entries
            .iter()
            .filter(|e| e["genericArity"].as_u64() == Some(arity as u64))
        {
            let Some(full) = entry["sourceFullName"].as_str() else {
                return Ok(false);
            };
            let scope = full.rsplit_once('.').map(|p| p.0).unwrap_or("");
            if self.external_scope_is_open(path, scope, &implicit, depth + 1)? != Some(false)
                || (!active.contains(scope)
                    && self.external_scope_is_open(path, scope, &active, depth + 1)? != Some(false))
            {
                return Ok(false);
            }
        }
        let visible = self.visible_files(path);
        for candidate in self.type_candidate_paths(path, name)? {
            if !visible.contains(&candidate)
                || candidate != path && project::has_signature(&candidate, &visible)
            {
                continue;
            }
            let owner = self.parsed(&candidate)?;
            if owner.tokens.is_empty() && !owner.supported {
                return Ok(false);
            }
            for declaration in owner.owned_types.iter().filter(|t| {
                t.name.rsplit('.').next() == Some(name) && (candidate != path || t.start <= offset)
            }) {
                let scope = declaration.name.rsplit_once('.').map(|p| p.0).unwrap_or("");
                if !active.contains(scope)
                    && self.source_scope_is_open(&candidate, &owner, scope, &active, depth + 1)?
                        != Some(false)
                {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    fn named_type(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
        text: &str,
        depth: usize,
    ) -> Result<Option<TypeIdentity>> {
        if !self.proof_step(depth) || !supported(parsed, token) {
            return Ok(None);
        }
        let Some((mut name, args)) = nominal_application(text) else {
            return Ok(None);
        };
        let global = name.starts_with("global.");
        if global {
            name = name[7..].into();
        }
        let first = name.split('.').next().unwrap_or("");
        if !global {
            if parsed.aliases.iter().rev().any(|a| {
                a.name == first
                    && a.offset < parsed.tokens[token].start
                    && parsed.tokens[token].start < a.scope_end
            }) {
                if let Some((qualifier, member)) = name.rsplit_once('.') {
                    for module in self.opened_modules(path, parsed, token, qualifier)? {
                        match self.find_named_type(
                            path,
                            parsed,
                            token,
                            &format!("{module}.{member}"),
                            &args,
                            depth + 1,
                        )? {
                            TypeLookup::Resolved(found) => return Ok(Some(found)),
                            TypeLookup::Unknown => return Ok(None),
                            TypeLookup::Absent => {}
                        }
                    }
                }
                return Ok(None);
            }
        }
        let choices = if global {
            vec![name.clone()]
        } else {
            Self::module_choices(parsed, token, &name, true)
        };
        let local_start = choices
            .iter()
            .find_map(|choice| {
                parsed
                    .owned_types
                    .iter()
                    .filter(|r| {
                        r.name == *choice
                            && r.start <= parsed.tokens[token].start
                            && parsed.tokens[token].start < r.end
                    })
                    .map(|r| r.start)
                    .max()
            })
            .unwrap_or(0);
        let imports = if !name.contains('.') && !global {
            self.effective_imports_since(path, parsed, token, local_start)?
        } else {
            parsed.opens.clone()
        };
        // Same-file declared types make the common annotated-local case require
        // no repository name scan. Later opens remain negative dependencies.
        for choice in &choices {
            if let Some(local) = parsed
                .owned_types
                .iter()
                .filter(|r| {
                    r.name == *choice
                        && r.start <= parsed.tokens[token].start
                        && parsed.tokens[token].start < r.end
                })
                .max_by_key(|r| r.start)
            {
                if !name.contains('.') {
                    for open in imports.iter().rev().filter(|o| {
                        o.offset > local.start
                            && o.offset < parsed.tokens[token].start
                            && parsed.tokens[token].start < o.scope_end
                    }) {
                        if open.name.is_empty() {
                            return Ok(None);
                        }
                        if open.name.is_empty() {
                            return Ok(None);
                        }
                        let opened = self.opened_modules(
                            path,
                            parsed,
                            open.environment_token(parsed, token),
                            &open.name,
                        )?;
                        if opened.is_empty() {
                            return self.imported_source_type(
                                path,
                                parsed,
                                token,
                                &name,
                                &args,
                                depth + 1,
                            );
                        }
                        for module in opened {
                            match self.find_named_type(
                                path,
                                parsed,
                                token,
                                &format!("{module}.{name}"),
                                &args,
                                depth + 1,
                            )? {
                                TypeLookup::Resolved(found) => return Ok(Some(found)),
                                TypeLookup::Unknown => return Ok(None),
                                TypeLookup::Absent => {}
                            }
                        }
                    }
                }
                if let Some(record) = parsed
                    .record_types
                    .iter()
                    .filter(|r| r.name == *choice && r.start <= parsed.tokens[token].start)
                    .max_by_key(|r| r.start)
                {
                    return self.instantiate_type(
                        TypeIdentity {
                            path: path.into(),
                            token: record.token,
                            arguments: Vec::new(),
                        },
                        path,
                        token,
                        &args,
                        parsed,
                    );
                }
                if let Some(alias) = parsed
                    .type_aliases
                    .iter()
                    .filter(|r| r.name == *choice && r.start <= parsed.tokens[token].start)
                    .max_by_key(|r| r.start)
                {
                    if !self.nominal_accessible(
                        path,
                        parsed,
                        alias.token,
                        &alias.accessibility,
                        path,
                        parsed,
                        token,
                    ) {
                        return Ok(None);
                    }
                    return self.expand_alias(
                        path,
                        parsed,
                        alias,
                        path,
                        parsed,
                        token,
                        &args,
                        depth + 1,
                    );
                }
                // A nearer union, generic alias, or otherwise unsupported type
                // shadows outer types even when it has no member summary.
                return Ok(None);
            }
        }
        if !self.context_exact(path) || self.ambiguous_instance(path) {
            return Ok(None);
        }
        if !name.contains('.') && !global {
            // Namespace types from earlier files entered scope before opens in
            // this file. F# merges ordered module/namespace candidates for an
            // open; resolve that ordered environment independently of the type.
            for open in imports.iter().rev().filter(|o| {
                o.offset < parsed.tokens[token].start && parsed.tokens[token].start < o.scope_end
            }) {
                if open.name.is_empty() {
                    return Ok(None);
                }
                let opened = self.opened_modules(
                    path,
                    parsed,
                    open.environment_token(parsed, token),
                    &open.name,
                )?;
                if opened.is_empty() {
                    return self.imported_source_type(path, parsed, token, &name, &args, depth + 1);
                }
                for module in opened {
                    match self.find_named_type(
                        path,
                        parsed,
                        token,
                        &format!("{module}.{name}"),
                        &args,
                        depth + 1,
                    )? {
                        TypeLookup::Resolved(found) => return Ok(Some(found)),
                        TypeLookup::Unknown => return Ok(None),
                        TypeLookup::Absent => {}
                    }
                }
            }
        }
        for choice in choices {
            match self.find_named_type(path, parsed, token, &choice, &args, depth + 1)? {
                TypeLookup::Resolved(found) => return Ok(Some(found)),
                TypeLookup::Unknown => return Ok(None),
                TypeLookup::Absent => {}
            }
        }
        Ok(None)
    }

    pub(crate) fn track_application_namespace(&mut self, parsed: &ParsedFile, token: usize) {
        if self.model.projects.len() == 1
            && self.model.projects[0].files.len() <= 64
            && self.model.projects[0].membership_reusable == Some(true)
            && parsed.aliases.is_empty()
            && Self::ordinary_application(parsed, token)
        {
            if let Some(root) = parsed.module_at(token).and_then(|m| m.split('.').next()) {
                if self.type_proofs.namespace_root.name != root {
                    self.type_proofs.namespace_root = NamespaceRoot {
                        name: root.to_owned(),
                        ..Default::default()
                    };
                }
            }
        }
    }

    /// A public source function can survive later ordered imports only if the
    /// selected binary and source domains contain no other binding. This proof
    /// accepts qualified ordinary opens in one exact compiler input sequence.
    pub(crate) fn unique_imported_application(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
        visible: &[String],
        unknown_opens: &[&str],
    ) -> Result<Option<Symbol>> {
        let name = &parsed.tokens[token].text;
        if self.mode != crate::Mode::Indexed
            || !name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
            || !Self::ordinary_application(parsed, token)
            || self.model.projects.len() != 1
            || self.model.projects[0].evaluation != "design-time-fsc-arguments"
            || self.model.projects[0].membership_reusable != Some(true)
            || self.model.projects[0].compiler_args.is_empty()
            || self.model.projects[0].files.len() > 64
            || self.model.projects[0]
                .files
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len()
                != self.model.projects[0].files.len()
            || !self.model.projects[0].references.is_empty()
            || !self.index_errors.is_empty()
            || !parsed.aliases.is_empty()
            || visible
                .iter()
                .any(|p| project::signature(p) || self.ambiguous_instance(p))
            || !self.ensure_builtins(path)?
        {
            return Ok(None);
        }
        let env = self.import_environment(path).unwrap();
        let db = &self.index.db;
        if !env.term_names(db, name)?.is_some_and(|v| v.is_empty())
            || !env.scope_names(db, name)?.is_some_and(|v| v.is_empty())
            || !env.type_names(db, name)?.is_some_and(|v| v.is_empty())
        {
            return Ok(None);
        }
        for &import in unknown_opens {
            let last = import.rsplit('.').next().unwrap_or(import);
            if !env.scope_names(db, last)?.is_some_and(|scopes| {
                scopes
                    .iter()
                    .any(|row| row["kind"] == "namespace" && row["sourceFullName"] == import)
            }) || !env
                .type_names(db, last)?
                .is_some_and(|types| types.is_empty())
            {
                return Ok(None);
            }
        }
        // Coverage was established by the ordinary resolver before it reached
        // an unknown ordered open. Inspect only files already selected by the
        // exact identifier posting, and never reinterpret a pattern as a use.
        let paths = self.index.candidate_paths(name)?;
        if paths.len() > 16 {
            return Ok(None);
        }
        let mut found = None;
        let mut occurrences = 0;
        for file in paths.iter().filter(|p| visible.contains(p)) {
            if !self.proof_step(1) {
                return Ok(None);
            }
            let owned = self.parsed(file)?;
            if owned.tokens.is_empty() && !owned.supported {
                return Ok(None);
            }
            for (i, t) in owned
                .tokens
                .iter()
                .enumerate()
                .filter(|(_, t)| t.ident && t.text == *name)
            {
                occurrences += 1;
                if occurrences > 128 {
                    return Ok(None);
                }
                if Self::ordinary_application(&owned, i) {
                    continue;
                }
                let Some(d) = owned.declaration_at(i) else {
                    return Ok(None);
                };
                if file == path
                    || !d.top_level
                    || d.accessibility != "public"
                    || !owned.function_value_heads.contains(&i)
                    || !owned.binding_supported(i)
                    || found.is_some()
                {
                    return Ok(None);
                }
                let Some(module) = owned.declaration_module(d) else {
                    return Ok(None);
                };
                if owned.attributes.iter().any(|a| {
                    a.owner_kind == "module"
                        && (a.owner == module
                            || module
                                .strip_prefix(&a.owner)
                                .is_some_and(|tail| tail.starts_with('.')))
                }) {
                    return Ok(None);
                }
                found = Some((
                    module.to_owned(),
                    self.source_symbol(file, &owned, i, &t.text, false, false),
                ));
            }
        }
        let Some((module, symbol)) = found else {
            return Ok(None);
        };
        let Some((root, _)) = module.split_once('.') else {
            return Ok(None);
        };
        let offset = parsed.tokens[token].start;
        let Some(open) = parsed
            .opens
            .iter()
            .find(|o| o.name == module && o.offset < offset && offset < o.scope_end)
        else {
            return Ok(None);
        };
        let open_at = open.environment_token(parsed, token);
        if parsed.module_at(open_at).and_then(|m| m.split('.').next()) != Some(root)
            || parsed.opens.iter().any(|o| {
                o.offset < open.offset
                    && open.offset < o.scope_end
                    && o.name != root
                    && !o
                        .name
                        .strip_prefix(root)
                        .is_some_and(|tail| tail.starts_with('.'))
            })
            || parsed.attributes.iter().any(|a| {
                a.owner_kind == "module" && a.owner_end < open.offset && open.offset < a.scope_end
            })
        {
            return Ok(None);
        }
        let env = self.import_environment(path).unwrap();
        if !env
            .scope_names(&self.index.db, root)?
            .is_some_and(|v| v.is_empty())
            || !env
                .type_names(&self.index.db, root)?
                .is_some_and(|v| v.is_empty())
        {
            return Ok(None);
        }
        // Consume the compact scope checks already made during ordinary name
        // lookup. Only a bounded tail of unvisited files may be consulted,
        // commonly the SDK's generated assembly-attribute sources.
        let checked = &self.type_proofs.namespace_root;
        if checked.name != root || checked.blocked {
            return Ok(None);
        }
        let missing = visible
            .iter()
            .filter(|f| !checked.checked.contains(*f))
            .take(5)
            .cloned()
            .collect::<Vec<_>>();
        if missing.len() > 4 {
            return Ok(None);
        }
        for file in missing {
            self.parsed(&file)?;
            if !self.type_proofs.namespace_root.checked.contains(&file)
                || self.type_proofs.namespace_root.blocked
            {
                return Ok(None);
            }
        }
        if !self.index_errors.is_empty()
            || self.opened_modules(path, parsed, open_at, &module)? != [module]
        {
            return Ok(None);
        }
        Ok(Some(symbol))
    }

    fn ordinary_application(parsed: &ParsedFile, token: usize) -> bool {
        parsed.expression_type_candidates.iter().any(|a| {
            a.token == token && matches!(a.role, crate::syntax::ExpressionTypeRole::ApplicationHead)
        }) && !parsed.explicit_constructor_heads.contains(&token)
            && parsed.binding_supported(token)
    }
    pub(crate) fn opened_modules(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
        name: &str,
    ) -> Result<Vec<String>> {
        self.opened_modules_depth(path, parsed, token, name, 0)
    }
    fn opened_modules_depth(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
        name: &str,
        depth: usize,
    ) -> Result<Vec<String>> {
        if !self.proof_step(depth) {
            return Ok(Vec::new());
        }
        let first = name.split('.').next().unwrap_or(name);
        let offset = parsed.tokens[token].start;
        let aliases = parsed
            .aliases
            .iter()
            .rev()
            .filter(|a| a.name == first && a.offset < offset && offset < a.scope_end)
            .collect::<Vec<_>>();
        if !aliases.is_empty() {
            let mut result = Vec::new();
            // F# captures module identities where an abbreviation is declared.
            // Repeated abbreviations prepend rather than erase old members.
            for alias in aliases {
                let at = parsed
                    .tokens
                    .iter()
                    .position(|t| t.start >= alias.offset)
                    .unwrap_or(token);
                let target = format!("{}{}", alias.target, &name[first.len()..]);
                if at == token && target == name {
                    return Ok(Vec::new());
                }
                for module in self.opened_modules_depth(path, parsed, at, &target, depth + 1)? {
                    if !result.contains(&module) {
                        result.push(module);
                    }
                }
            }
            return Ok(result);
        }
        let simple = name.rsplit('.').next().unwrap_or(name);
        let visible = self.visible_files(path);
        let facts = self.module_facts(path, simple)?;
        let mut result = Vec::new();
        for choice in Self::module_choices(parsed, token, name, false) {
            let mut exists = false;
            for (candidate, module, valid) in &facts {
                self.cancellation.check()?;
                if !visible.contains(candidate) {
                    continue;
                }
                if module.name.is_empty() && !valid {
                    return Ok(Vec::new());
                }
                if module.name != choice || (candidate == path && module.start > offset) {
                    continue;
                }
                if !valid {
                    return Ok(Vec::new());
                }
                exists = true;
            }
            if exists && !result.contains(&choice) {
                result.push(choice);
            }
        }
        Ok(result)
    }

    fn find_named_type(
        &mut self,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
        name: &str,
        args: &[String],
        depth: usize,
    ) -> Result<TypeLookup> {
        if depth >= MAX_PROOF_DEPTH {
            return Ok(TypeLookup::Unknown);
        }
        let simple = name.rsplit('.').next().unwrap_or(name);
        let visible = self.visible_files(path);
        let mut found = Vec::new();
        for candidate in self.type_candidate_paths(path, simple)? {
            self.cancellation.check()?;
            if !visible.contains(&candidate) {
                continue;
            }
            if self.ambiguous_instance(&candidate) {
                return Ok(TypeLookup::Unknown);
            }
            if candidate != path && project::has_signature(&candidate, &visible) {
                continue;
            }
            let owner = self.parsed(&candidate)?;
            if owner.tokens.is_empty() && !owner.supported {
                return Ok(TypeLookup::Unknown);
            }
            let owns = owner.owned_types.iter().any(|t| {
                t.name == name && (candidate != path || t.start <= parsed.tokens[token].start)
            });
            let has_record = owner.record_types.iter().any(|r| r.name == name);
            if owns && !has_record {
                if let Some(alias) = owner.type_aliases.iter().find(|r| r.name == name) {
                    if !self.nominal_accessible(
                        &candidate,
                        &owner,
                        alias.token,
                        &alias.accessibility,
                        path,
                        parsed,
                        token,
                    ) {
                        continue;
                    }
                    if let Some(identity) = self.expand_alias(
                        &candidate,
                        &owner,
                        alias,
                        path,
                        parsed,
                        token,
                        args,
                        depth + 1,
                    )? {
                        found.push(identity);
                    } else {
                        return Ok(TypeLookup::Unknown);
                    }
                } else {
                    return Ok(TypeLookup::Unknown);
                }
            }
            for record in owner.record_types.iter().filter(|r| r.name == name) {
                if candidate == path && record.start > parsed.tokens[token].start {
                    continue;
                }
                if !supported(&owner, record.token) {
                    return Ok(TypeLookup::Unknown);
                }
                if self.type_accessible(
                    &candidate,
                    &owner,
                    record,
                    path,
                    parsed,
                    token,
                    &record.accessibility,
                ) {
                    if let Some(identity) = self.instantiate_type(
                        TypeIdentity {
                            path: candidate.clone(),
                            token: record.token,
                            arguments: Vec::new(),
                        },
                        path,
                        token,
                        args,
                        parsed,
                    )? {
                        found.push(identity);
                    } else {
                        return Ok(TypeLookup::Unknown);
                    }
                }
            }
        }
        if found.len() == 1 {
            return Ok(TypeLookup::Resolved(found.pop().unwrap()));
        }
        if !found.is_empty() {
            return Ok(TypeLookup::Unknown);
        }
        Ok(
            match self.external_type_candidates(path, name, args.len())? {
                Lookup::Absent => TypeLookup::Absent,
                _ => TypeLookup::Unknown,
            },
        )
    }

    fn instantiate_type(
        &mut self,
        mut identity: TypeIdentity,
        path: &str,
        token: usize,
        args: &[String],
        parsed: &ParsedFile,
    ) -> Result<Option<TypeIdentity>> {
        let loaded = if identity.path == path {
            None
        } else {
            Some(self.parsed(&identity.path)?)
        };
        let owner = loaded.as_ref().unwrap_or(parsed);
        let Some(record) = owner
            .record_types
            .iter()
            .find(|r| r.token == identity.token)
        else {
            return Ok(None);
        };
        if record.type_parameters.len() != args.len() {
            return Ok(None);
        }
        identity.arguments = args
            .iter()
            .map(|name| TypeArgument {
                path: path.into(),
                token,
                name: name.clone(),
            })
            .collect();
        Ok(Some(identity))
    }
    fn expand_alias(
        &mut self,
        owner_path: &str,
        owner: &ParsedFile,
        alias: &TypeAlias,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
        args: &[String],
        depth: usize,
    ) -> Result<Option<TypeIdentity>> {
        if alias.type_parameters.len() != args.len() || !self.proof_step(depth) {
            return Ok(None);
        }
        if let Some(parameter) = alias
            .type_parameters
            .iter()
            .position(|p| p == alias.target.trim())
        {
            return self.named_type(path, parsed, token, &args[parameter], depth + 1);
        }
        let Some(mut target) = self.named_type(
            owner_path,
            owner,
            alias.target_token,
            &alias.target,
            depth + 1,
        )?
        else {
            return Ok(None);
        };
        for argument in &mut target.arguments {
            if let Some(parameter) = alias
                .type_parameters
                .iter()
                .position(|p| p == argument.name.trim())
            {
                *argument = TypeArgument {
                    path: path.into(),
                    token,
                    name: args[parameter].clone(),
                };
            }
        }
        Ok(Some(target))
    }

    fn type_accessible(
        &self,
        owner_path: &str,
        owner: &ParsedFile,
        record: &RecordType,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
        access: &str,
    ) -> bool {
        self.nominal_accessible(
            owner_path,
            owner,
            record.token,
            &record.accessibility,
            path,
            parsed,
            token,
        ) && self.nominal_accessible(owner_path, owner, record.token, access, path, parsed, token)
    }
    fn nominal_accessible(
        &self,
        owner_path: &str,
        owner: &ParsedFile,
        owner_token: usize,
        access: &str,
        path: &str,
        parsed: &ParsedFile,
        token: usize,
    ) -> bool {
        if access == "private" {
            let module = owner.module_at(owner_token).unwrap_or("");
            let current = parsed.module_at(token).unwrap_or("");
            if owner_path != path
                || !(module == current || current.starts_with(&format!("{module}.")))
            {
                return false;
            }
        }
        if access == "internal" {
            if !self
                .model
                .project_for(path)
                .zip(self.model.project_for(owner_path))
                .is_some_and(|(a, b)| a.path == b.path)
            {
                return false;
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::{fs, path::PathBuf};

    fn workspace(source: &str) -> (PathBuf, Workspace) {
        let path = std::env::temp_dir().join(format!(
            "navigator-type-proof-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("Main.fs"), source).unwrap();
        fs::write(path.join("Main.fsproj"),r#"<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><TargetFramework>net10.0</TargetFramework></PropertyGroup><ItemGroup><Compile Include="Main.fs"/></ItemGroup></Project>"#).unwrap();
        let ws = Workspace::open(&json!({"root":path})).unwrap();
        (path, ws)
    }
    fn query(
        ws: &mut Workspace,
        path: &PathBuf,
        method: &str,
        line: usize,
        column: usize,
    ) -> Value {
        ws.dispatch(
            method,
            &json!({"path":path.join("Main.fs"),"line":line,"character":column}),
        )
        .unwrap()
    }
    fn certify_type_names(path: &PathBuf, ws: &mut Workspace, names: Value) {
        certify_type_environment(path, ws, names, json!({}));
    }
    fn partial_provider_inventory(path: &PathBuf, ws: &mut Workspace) {
        let inventory = ws.builtin_path.as_ref().unwrap();
        let mut env: Value = serde_json::from_slice(&fs::read(inventory).unwrap()).unwrap();
        env["schemaVersion"] = json!(3);
        env["environmentCoverageVersion"] = json!(1);
        env["certificateScope"] = json!("scoped-external-declaration-inventory-v1");
        env["completeness"] = json!("partial");
        env["typeNameInventory"] = json!("known-external-type-declarations");
        env["scopeNameInventory"] = json!("known-external-namespace-and-module-declarations");
        env["termNameInventory"] = json!("known-external-expression-bindings");
        env["referenceBindings"][0]["assemblyName"] = json!("Certificate");
        env["referenceBindings"][0]["isWorkspace"] = json!(false);
        env["unknownDomains"] = json!([{"assemblyIdentity":{"assemblyPath":path.join("Certificate.dll"),"assemblyName":"Certificate","fullName":"Certificate"},"reason":"type-provider","providerRoot":"External.Provider","observedNamespace":"External","coverage":{"namespaceExports":"unknown","autoOpenExports":"unknown","nestedTypes":"unknown","members":"unknown"}}]);
        fs::write(inventory, env.to_string()).unwrap();
    }
    fn ordered_source_fixture(source: &str, files: &[(&str, &str)]) -> (PathBuf, Workspace) {
        let (path, mut ws) = workspace(source);
        let mut compile = String::new();
        for (name, text) in files {
            fs::write(path.join(name), text).unwrap();
            compile.push_str(&format!("<Compile Include=\"{name}\"/>"));
        }
        compile.push_str("<Compile Include=\"Main.fs\"/>");
        fs::write(
            path.join("Main.fsproj"),
            format!("<Project><ItemGroup>{compile}</ItemGroup></Project>"),
        )
        .unwrap();
        certify_type_names(&path, &mut ws, json!({}));
        (path, ws)
    }
    #[test]
    fn nominal_local_case_definitions_share_payload_owner_proof() {
        let source="[<RequireQualifiedAccess>]\nmodule Consumer\nopen External\nmodule Types =\n    type Leaf = { Value:int }\n    type Detail = | Ended of Leaf\n    type Finished = { Detail:Detail }\n    type State = | Finished of Finished\n    module State =\n        let read (state:State) =\n            match state with\n            | Finished item ->\n                match item.Detail with\n                | Ended payload -> payload.Value\n";
        let (path, mut ws) = workspace(source);
        certify_type_names(&path, &mut ws, json!({}));
        partial_provider_inventory(&path, &mut ws);
        for phase in 0..3 {
            let shift = usize::from(phase == 1);
            if phase == 1 {
                ws.dispatch("document/change",&json!({"path":path.join("Main.fs"),"version":1,"text":format!("// dirty shift\n{source}")})).unwrap();
            } else if phase == 2 {
                drop(ws);
                ws = Workspace::open(&json!({"root":path})).unwrap();
                certify_type_names(&path, &mut ws, json!({}));
                partial_provider_inventory(&path, &mut ws);
            }
            for (line, col, target, start, end) in [(11, 14, 7, 19, 27), (13, 18, 5, 20, 25)] {
                let answer = query(&mut ws, &path, "navigation/definition", line + shift, col);
                assert_eq!(answer["completeness"], "exact", "{phase} {line}: {answer}");
                assert_eq!(
                    answer["locations"],
                    json!([{"uri":project::uri(path.join("Main.fs").to_str().unwrap()),"range":{"start":{"line":target+shift,"character":start},"end":{"line":target+shift,"character":end}}}])
                );
                let refs = query(&mut ws, &path, "navigation/references", line + shift, col);
                assert_ne!(
                    refs["completeness"], "exact",
                    "A local case target does not close its exported reference domain: {refs}"
                );
            }
            // Independently authored complete lexical sets for the two binders.
            for (line, col, usage, from, to) in [(11, 23, 12, 22, 26), (13, 24, 13, 35, 42)] {
                let refs = query(&mut ws, &path, "navigation/references", line + shift, col);
                assert_eq!(refs["completeness"], "exact", "{phase}: {refs}");
                assert_eq!(
                    refs["locations"],
                    json!([{"uri":project::uri(path.join("Main.fs").to_str().unwrap()),"range":{"start":{"line":usage+shift,"character":from},"end":{"line":usage+shift,"character":to}}}])
                );
            }
        }
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn nominal_nested_union_payload_from_record_field_annotation() {
        let source = "[<RequireQualifiedAccess>]\nmodule Consumer\nopen External\nmodule Types =\n    type Leaf = { Value:int }\n    type Detail = | Ended of Leaf\n    type Finished = { Detail:Detail }\n    type State = | Finished of Finished\n    module State =\n        let read (state:State) =\n            match state with\n            | Finished item ->\n                match item.Detail with\n                | Ended payload -> payload.Value\n";
        let (path, mut ws) = workspace(source);
        certify_type_names(&path, &mut ws, json!({}));
        partial_provider_inventory(&path, &mut ws);
        for phase in 0..3 {
            let shift = usize::from(phase == 1);
            if phase == 1 {
                ws.dispatch("document/change", &json!({"path":path.join("Main.fs"),"version":1,"text":format!("// unsaved shift\n{source}")})).unwrap();
            } else if phase == 2 {
                drop(ws);
                ws = Workspace::open(&json!({"root":path})).unwrap();
                certify_type_names(&path, &mut ws, json!({}));
                partial_provider_inventory(&path, &mut ws);
            }
            let answer = query(&mut ws, &path, "navigation/definition", 13 + shift, 43);
            assert_eq!(answer["completeness"], "exact", "phase={phase}: {answer}");
            assert_eq!(
                answer["locations"],
                json!([{"uri":project::uri(path.join("Main.fs").to_str().unwrap()),"range":{"start":{"line":4+shift,"character":18},"end":{"line":4+shift,"character":23}}}])
            );
            let refs = query(&mut ws, &path, "navigation/references", 4 + shift, 18);
            assert_eq!(refs["completeness"], "exact", "{refs}");
            assert_eq!(
                refs["locations"],
                json!([{"uri":project::uri(path.join("Main.fs").to_str().unwrap()),"range":{"start":{"line":13+shift,"character":35},"end":{"line":13+shift,"character":48}}}])
            );
        }
        assert_eq!(ws.index.counters.helper_starts, 0);
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn nominal_nested_payload_saved_rebind_restart_keeps_complete_field_oracle() {
        let source="module Consumer\nopen External\nmodule Types =\n    type First = { Value:int }\n    type Second = { Value:int }\n    type Detail = | Ended of First\n    type Wrapper = { Detail:Detail }\n    let read (wrapper:Wrapper) =\n        match wrapper.Detail with\n        | Ended payload -> payload.Value\n";
        let (path, mut ws) = workspace(source);
        certify_type_names(&path, &mut ws, json!({}));
        partial_provider_inventory(&path, &mut ws);
        for phase in 0..3 {
            if phase == 1 {
                fs::write(
                    path.join("Main.fs"),
                    source.replace("Ended of First", "Ended of Second"),
                )
                .unwrap();
                ws.dispatch(
                    "workspace/filesChanged",
                    &json!({"paths":[path.join("Main.fs")]}),
                )
                .unwrap();
            } else if phase == 2 {
                drop(ws);
                ws = Workspace::open(&json!({"root":path})).unwrap();
                certify_type_names(&path, &mut ws, json!({}));
                partial_provider_inventory(&path, &mut ws);
            }
            let target = if phase == 0 { 3 } else { 4 };
            let answer = query(&mut ws, &path, "navigation/definition", 9, 35);
            assert_eq!(answer["completeness"], "exact", "{phase}: {answer}");
            assert_eq!(
                answer["locations"],
                json!([{"uri":project::uri(path.join("Main.fs").to_str().unwrap()),"range":{"start":{"line":target,"character":if target==3 {19}else{20}},"end":{"line":target,"character":if target==3 {24}else{25}}}}])
            );
            for declaration in [3, 4] {
                let refs = query(
                    &mut ws,
                    &path,
                    "navigation/references",
                    declaration,
                    if declaration == 3 { 19 } else { 20 },
                );
                assert_eq!(refs["completeness"], "exact", "{phase}: {refs}");
                let expected = if declaration == target {
                    json!([{"uri":project::uri(path.join("Main.fs").to_str().unwrap()),"range":{"start":{"line":9,"character":27},"end":{"line":9,"character":40}}}])
                } else {
                    json!([])
                };
                assert_eq!(
                    refs["locations"], expected,
                    "{phase} declaration={declaration}"
                );
            }
        }
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn nominal_nested_payload_field_annotations_keep_origin_and_unknown_guards() {
        let prefix="module Consumer\nopen External\nmodule Types =\n    type Leaf = { Value:int }\n    type Detail = | Ended of Leaf\n    type Wrapper = { Detail:Detail }\n";
        let read="    let read (wrapper:Wrapper) =\n        match wrapper.Detail with\n        | Ended payload -> payload.Value\n";
        let (path, mut ws) = workspace(&format!("{prefix}{read}"));
        certify_type_names(&path, &mut ws, json!({}));
        partial_provider_inventory(&path, &mut ws);
        for (version, (source, exact)) in [
            (format!("{prefix}{read}"), true),
            (
                format!("{prefix}    type Detail = {{ Other:int }}\n{read}"),
                true,
            ),
            (
                format!("{prefix}    type OtherWrapper = {{ Detail:int }}\n{read}"),
                true,
            ),
            (format!("{prefix}    open External\n{read}"), false),
            (
                format!(
                    "{prefix}{}",
                    read.replace("wrapper.Detail", "wrapper.Missing")
                ),
                false,
            ),
            (
                format!("{prefix}{}", read.replace("(wrapper:Wrapper)", "wrapper")),
                false,
            ),
            (
                format!(
                    "{}{}",
                    prefix.replace("type Wrapper =", "type Wrapper<'T> ="),
                    read.replace("wrapper:Wrapper", "wrapper:Wrapper<int>")
                ),
                false,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let line = source.lines().count() - 1;
            let column = source.lines().last().unwrap().rfind("Value").unwrap();
            ws.dispatch(
                "document/change",
                &json!({"path":path.join("Main.fs"),"version":version+1,"text":source}),
            )
            .unwrap();
            let answer = query(&mut ws, &path, "navigation/definition", line, column);
            if exact {
                assert_eq!(answer["completeness"], "exact", "{source}: {answer}");
                assert_eq!(
                    answer["locations"],
                    json!([{"uri":project::uri(path.join("Main.fs").to_str().unwrap()),"range":{"start":{"line":3,"character":18},"end":{"line":3,"character":23}}}])
                );
            } else {
                assert_ne!(answer["completeness"], "exact", "{source}: {answer}");
                assert!(answer["locations"].as_array().unwrap().is_empty());
            }
        }
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn nominal_local_union_payload_inside_attributed_module() {
        let source = "[<RequireQualifiedAccess>]\nmodule Consumer\nopen External\nmodule Types =\n    type Finished = { Detail:int }\n    type State = | Finished of Finished\n    module State =\n        let read (state:State) =\n            match state with\n            | Finished item -> item.Detail\n";
        let (path, mut ws) = workspace(source);
        certify_type_names(&path, &mut ws, json!({}));
        partial_provider_inventory(&path, &mut ws);
        let answer = query(&mut ws, &path, "navigation/definition", 9, 36);
        assert_eq!(answer["completeness"], "exact", "{answer}");
        assert_eq!(
            answer["locations"],
            json!([{"uri":project::uri(path.join("Main.fs").to_str().unwrap()),"range":{"start":{"line":4,"character":22},"end":{"line":4,"character":28}}}])
        );
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn nominal_local_union_pattern_payload_after_partial_open() {
        let source = "module Consumer\nopen External\nmodule Types =\n    type Finished = { Detail:int }\n    type State = | Finished of Finished\n    module State =\n        let read (state:State) =\n            match state with\n            | Finished item -> item.Detail\n";
        let (path, mut ws) = workspace(source);
        certify_type_names(&path, &mut ws, json!({}));
        partial_provider_inventory(&path, &mut ws);
        for phase in 0..3 {
            let shift = usize::from(phase == 1);
            if phase == 1 {
                ws.dispatch("document/change", &json!({"path":path.join("Main.fs"),"version":1,"text":format!("// dirty offset\n{source}")})).unwrap();
            } else if phase == 2 {
                drop(ws);
                ws = Workspace::open(&json!({"root":path})).unwrap();
                certify_type_names(&path, &mut ws, json!({}));
                partial_provider_inventory(&path, &mut ws);
            }
            let answer = query(&mut ws, &path, "navigation/definition", 8 + shift, 36);
            assert_eq!(answer["completeness"], "exact", "phase={phase}: {answer}");
            assert_eq!(
                answer["locations"],
                json!([{"uri":project::uri(path.join("Main.fs").to_str().unwrap()),"range":{"start":{"line":3+shift,"character":22},"end":{"line":3+shift,"character":28}}}])
            );
            // Complete lexical reference oracle authored from this entire fixture.
            let references = query(&mut ws, &path, "navigation/references", 8 + shift, 23);
            assert_eq!(references["completeness"], "exact", "{references}");
            assert_eq!(
                references["locations"],
                json!([{"uri":project::uri(path.join("Main.fs").to_str().unwrap()),"range":{"start":{"line":8+shift,"character":31},"end":{"line":8+shift,"character":35}}}])
            );
            let fields = query(&mut ws, &path, "navigation/references", 3 + shift, 22);
            assert_eq!(fields["completeness"], "exact", "{fields}");
            assert_eq!(
                fields["locations"],
                // The established reference ABI covers the full projection item.Detail.
                json!([{"uri":project::uri(path.join("Main.fs").to_str().unwrap()),"range":{"start":{"line":8+shift,"character":31},"end":{"line":8+shift,"character":42}}}])
            );
        }
        assert_eq!(ws.index.counters.helper_starts, 0);
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn nominal_local_qualified_case_definition_does_not_require_payload_type() {
        let source="module Consumer\nopen External\nmodule Types =\n    [<RequireQualifiedAccess>]\n    type State = | Joined of Missing\n    module Reader =\n        let read value =\n            match value with\n            | State.Joined item -> item\n";
        let (path, mut ws) = workspace(source);
        certify_type_names(&path, &mut ws, json!({}));
        partial_provider_inventory(&path, &mut ws);
        for phase in 0..3 {
            let shift = usize::from(phase == 1);
            if phase == 1 {
                ws.dispatch("document/change",&json!({"path":path.join("Main.fs"),"version":1,"text":format!("// dirty\n{source}")})).unwrap();
            }
            if phase == 2 {
                drop(ws);
                ws = Workspace::open(&json!({"root":path})).unwrap();
                certify_type_names(&path, &mut ws, json!({}));
                partial_provider_inventory(&path, &mut ws);
            }
            let answer = query(&mut ws, &path, "navigation/definition", 8 + shift, 20);
            assert_eq!(answer["completeness"], "exact", "{phase}: {answer}");
            assert_eq!(
                answer["locations"],
                json!([{"uri":project::uri(path.join("Main.fs").to_str().unwrap()),"range":{"start":{"line":4+shift,"character":19},"end":{"line":4+shift,"character":25}}}])
            );
            let refs = query(&mut ws, &path, "navigation/references", 8 + shift, 20);
            assert_ne!(
                refs["completeness"], "exact",
                "Case definition is not public reference closure: {refs}"
            );
        }
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn nominal_qualified_alternative_case_heads_are_independent_of_payload_bindings() {
        let source="module Consumer\nopen External\nmodule Types =\n    [<RequireQualifiedAccess>]\n    type State = | Joined of Missing | Left of Missing\n    module Reader =\n        let read value =\n            match value with\n            | State.Joined item\n            | State.Left item -> item\n";
        let (path, mut ws) = workspace(source);
        certify_type_names(&path, &mut ws, json!({}));
        partial_provider_inventory(&path, &mut ws);
        for (line, start, end) in [(8, 19, 25), (9, 39, 43)] {
            let answer = query(&mut ws, &path, "navigation/definition", line, 20);
            assert_eq!(answer["completeness"], "exact", "{answer}");
            assert_eq!(
                answer["locations"],
                json!([{"uri":project::uri(path.join("Main.fs").to_str().unwrap()),"range":{"start":{"line":4,"character":start},"end":{"line":4,"character":end}}}])
            );
            let refs = query(&mut ws, &path, "navigation/references", line, 20);
            assert_ne!(refs["completeness"], "exact", "{refs}");
        }
        let known = source
            .replace(
                "    [<RequireQualifiedAccess>]",
                "    type Payload = { Value:int }\n    [<RequireQualifiedAccess>]",
            )
            .replace("of Missing", "of Payload")
            .replace("-> item\n", "-> item.Value\n");
        ws.dispatch(
            "document/change",
            &json!({"path":path.join("Main.fs"),"version":1,"text":known}),
        )
        .unwrap();
        let field = query(&mut ws, &path, "navigation/definition", 10, 38);
        assert_ne!(
            field["completeness"], "exact",
            "Case heads do not establish the alternative binder agreement: {field}"
        );
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn nominal_qualified_case_namespace_owner_keeps_import_uncertainty() {
        let source="namespace Consumer\ntype State = | Joined of Missing\ntype Reader =\n    static member Read value =\n        match value with\n        | State.Joined item -> item\n";
        let (path, mut ws) = workspace(source);
        certify_type_names(&path, &mut ws, json!({}));
        partial_provider_inventory(&path, &mut ws);
        let answer = query(&mut ws, &path, "navigation/definition", 5, 16);
        assert_ne!(
            answer["completeness"], "exact",
            "The local-only qualifier envelope must not close a contributing namespace: {answer}"
        );
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn nominal_local_qualified_case_keeps_order_and_prefix_competition() {
        let prefix="module Consumer\nopen External\nmodule Types =\n    type State = | Joined of Missing\n";
        let read="        let read value =\n            match value with\n            | State.Joined item -> item\n";
        let (path, mut ws) = workspace(&format!("{prefix}    module Reader =\n{read}"));
        certify_type_names(&path, &mut ws, json!({}));
        partial_provider_inventory(&path, &mut ws);
        for (version, (outer, inner, expected)) in [
            ("", "", true),
            (
                "",
                "        module Sibling =\n            open External\n",
                true,
            ),
            ("    open External\n", "", false),
            ("    module State = Other\n", "", false),
            ("    module State =\n        let Joined x = x\n", "", false),
            ("    let State = 0\n", "", false),
            (
                "    [<AutoOpen>]\n    module Later =\n        let marker = 0\n",
                "",
                false,
            ),
            (
                "",
                "        module State =\n            let Joined x = x\n",
                false,
            ),
            ("", "        type State<'a> = | Other of 'a\n", false),
            ("", "        type State = | Other\n", false),
            ("", "        let State = 0\n", false),
            ("", "        open External\n", false),
        ]
        .into_iter()
        .enumerate()
        {
            let source = format!("{prefix}{outer}    module Reader =\n{inner}{read}");
            ws.dispatch(
                "document/change",
                &json!({"path":path.join("Main.fs"),"version":version+1,"text":source}),
            )
            .unwrap();
            let answer = query(
                &mut ws,
                &path,
                "navigation/definition",
                source.lines().count() - 1,
                20,
            );
            if expected {
                assert_eq!(answer["completeness"], "exact", "{source}: {answer}");
                assert_eq!(
                    answer["locations"],
                    json!([{"uri":project::uri(path.join("Main.fs").to_str().unwrap()),"range":{"start":{"line":3,"character":19},"end":{"line":3,"character":25}}}])
                );
            } else {
                assert_ne!(answer["completeness"], "exact", "{source}: {answer}");
                assert!(answer["locations"].as_array().unwrap().is_empty());
            }
        }
        for (version, pattern) in ["State.Joined (item"].into_iter().enumerate() {
            let source = format!(
                "{prefix}    module Reader =\n{}",
                read.replace("State.Joined item", pattern)
            );
            ws.dispatch(
                "document/change",
                &json!({"path":path.join("Main.fs"),"version":version+30,"text":source}),
            )
            .unwrap();
            let answer = query(
                &mut ws,
                &path,
                "navigation/definition",
                source.lines().count() - 1,
                20,
            );
            assert_ne!(answer["completeness"], "exact", "{source}: {answer}");
        }
        let rebound=format!("{prefix}    module Reader =\n        type State = | Before | Joined of Missing\n{read}");
        fs::write(path.join("Main.fs"), &rebound).unwrap();
        ws.dispatch(
            "document/change",
            &json!({"path":path.join("Main.fs"),"version":40,"text":rebound}),
        )
        .unwrap();
        for restart in [false, true] {
            if restart {
                drop(ws);
                ws = Workspace::open(&json!({"root":path})).unwrap();
                certify_type_names(&path, &mut ws, json!({}));
                partial_provider_inventory(&path, &mut ws);
            }
            let answer = query(
                &mut ws,
                &path,
                "navigation/definition",
                rebound.lines().count() - 1,
                20,
            );
            assert_eq!(answer["completeness"], "exact", "{answer}");
            assert_eq!(
                answer["locations"],
                json!([{"uri":project::uri(path.join("Main.fs").to_str().unwrap()),"range":{"start":{"line":5,"character":32},"end":{"line":5,"character":38}}}])
            );
        }
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn nominal_namespace_open_does_not_capture_closed_module_exports() {
        let source="namespace Consumer.Types\ntype Payload = { Flag:bool }\ntype State = | Running of Payload\nnamespace Consumer\nopen Types\ntype Reader =\n    static member Read(state:Types.State) =\n        match state with\n        | Running item -> item.Flag\n";
        let (path, mut ws) = workspace(source);
        certify_type_names(&path, &mut ws, json!({}));
        partial_provider_inventory(&path, &mut ws);
        for phase in 0..3 {
            let shift = usize::from(phase == 1);
            if phase == 1 {
                ws.dispatch("document/change",&json!({"path":path.join("Main.fs"),"version":1,"text":format!("// dirty\n{source}")})).unwrap();
            }
            if phase == 2 {
                drop(ws);
                ws = Workspace::open(&json!({"root":path})).unwrap();
                certify_type_names(&path, &mut ws, json!({}));
                partial_provider_inventory(&path, &mut ws);
            }
            for col in [10, 31] {
                let answer = query(&mut ws, &path, "navigation/definition", 8 + shift, col);
                assert_ne!(
                    answer["completeness"], "exact",
                    "Open namespace contributions remain unknown: {phase}: {answer}"
                );
                assert!(answer["locations"].as_array().unwrap().is_empty());
            }
        }
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn nominal_captured_local_open_union_payload() {
        let source = "[<RequireQualifiedAccess>]\nmodule Consumer\nopen External\nmodule Types =\n    type Payload = { Flag:bool }\n    type State = | Running of Payload\nopen Types\nlet read (state:State) =\n    match state with\n    | Running item -> item.Flag\n";
        let (path, mut ws) = workspace(source);
        certify_type_names(&path, &mut ws, json!({}));
        partial_provider_inventory(&path, &mut ws);
        for phase in 0..3 {
            let shift = usize::from(phase == 1);
            if phase == 1 {
                ws.dispatch("document/change", &json!({"path":path.join("Main.fs"),"version":1,"text":format!("// dirty\n{source}")})).unwrap();
            } else if phase == 2 {
                drop(ws);
                ws = Workspace::open(&json!({"root":path})).unwrap();
                certify_type_names(&path, &mut ws, json!({}));
                partial_provider_inventory(&path, &mut ws);
            }
            for (col, target_line, start, end) in [(27, 4, 21, 25), (6, 5, 19, 26)] {
                let answer = query(&mut ws, &path, "navigation/definition", 9 + shift, col);
                assert_eq!(answer["completeness"], "exact", "{phase}: {answer}");
                assert_eq!(
                    answer["locations"],
                    json!([{"uri":project::uri(path.join("Main.fs").to_str().unwrap()),"range":{"start":{"line":target_line+shift,"character":start},"end":{"line":target_line+shift,"character":end}}}])
                );
            }
            let refs = query(&mut ws, &path, "navigation/references", 9 + shift, 14);
            assert_eq!(refs["completeness"], "exact", "{refs}");
            assert_eq!(
                refs["locations"],
                json!([{"uri":project::uri(path.join("Main.fs").to_str().unwrap()),"range":{"start":{"line":9+shift,"character":22},"end":{"line":9+shift,"character":26}}}])
            );
        }
        assert_eq!(ws.index.counters.helper_starts, 0);
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn nominal_captured_local_open_competition_and_payload_origin() {
        let prefix = "module Consumer\nopen External\nmodule Types =\n    type Payload = { Flag:bool }\n    type State = | Running of Payload\n";
        let read =
            "let read (state:State) =\n    match state with\n    | Running item -> item.Flag\n";
        let (path, mut ws) = workspace(&format!("{prefix}open Types\n{read}"));
        certify_type_names(&path, &mut ws, json!({}));
        partial_provider_inventory(&path, &mut ws);
        for (version, (body, before, after, expected)) in [
            ("", "", "", true),
            // The case's payload annotation is captured before both rebindings.
            ("    type Payload = { Other:int }\n", "", "", true),
            ("", "", "type Payload = { Other:int }\n", true),
            ("", "", "module Sibling =\n    open External\n", true),
            ("", "open External\n", "", false),
            ("", "", "open External\n", false),
            ("", "module Types = Other\n", "", false),
            ("", "module Types =\n    let marker = 0\n", "", false),
            ("", "type Types = { Other:int }\n", "", false),
            ("", "let Types = 0\n", "", false),
            ("", "", "let Running = 0\n", false),
            ("", "", "let (|Running|) x = x\n", false),
            ("", "", "type Other = | Running of Types.Payload\n", false),
            ("    type Other = | Running of Payload\n", "", "", false),
            ("    let (|Running|) x = x\n", "", "", false),
            ("    let Running = 0\n", "", "", false),
            ("    open External\n", "", "", false),
            (
                "    [<AutoOpen>]\n    module Hidden =\n        let marker = 0\n",
                "",
                "",
                false,
            ),
            (
                "",
                "",
                "[<AutoOpen>]\nmodule Later =\n    let marker = 0\n",
                false,
            ),
            ("    type State = { Other:int }\n", "", "", false),
        ]
        .into_iter()
        .enumerate()
        {
            let source = format!("{prefix}{body}{before}open Types\n{after}{read}");
            ws.dispatch(
                "document/change",
                &json!({"path":path.join("Main.fs"),"version":version+1,"text":source}),
            )
            .unwrap();
            let line = source.lines().count() - 1;
            for (column, target_line, start, end) in [(27, 3, 21, 25), (6, 4, 19, 26)] {
                let answer = query(&mut ws, &path, "navigation/definition", line, column);
                if expected {
                    assert_eq!(answer["completeness"], "exact", "{source}: {answer}");
                    assert_eq!(
                        answer["locations"],
                        json!([{"uri":project::uri(path.join("Main.fs").to_str().unwrap()),"range":{"start":{"line":target_line,"character":start},"end":{"line":target_line,"character":end}}}])
                    );
                } else {
                    assert_ne!(answer["completeness"], "exact", "{source}: {answer}");
                    assert!(answer["locations"].as_array().unwrap().is_empty());
                }
            }
        }
        // Persist a changed case payload and reopen: old field identity must not
        // survive either overlay invalidation or the stored source summary.
        let rebound = prefix
            .replace("type State", "type Other = { Flag:int }\n    type State")
            .replace("of Payload", "of Other");
        let source = format!("{rebound}open Types\n{read}");
        fs::write(path.join("Main.fs"), &source).unwrap();
        ws.dispatch(
            "document/change",
            &json!({"path":path.join("Main.fs"),"version":100,"text":source}),
        )
        .unwrap();
        for restart in [false, true] {
            if restart {
                drop(ws);
                ws = Workspace::open(&json!({"root":path})).unwrap();
                certify_type_names(&path, &mut ws, json!({}));
                partial_provider_inventory(&path, &mut ws);
            }
            let answer = query(
                &mut ws,
                &path,
                "navigation/definition",
                source.lines().count() - 1,
                27,
            );
            assert_eq!(answer["completeness"], "exact", "{answer}");
            assert_eq!(
                answer["locations"],
                json!([{"uri":project::uri(path.join("Main.fs").to_str().unwrap()),"range":{"start":{"line":4,"character":19},"end":{"line":4,"character":23}}}])
            );
        }
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn nominal_local_union_payload_competition_and_declaration_scope() {
        let prefix = "module Consumer\nopen External\nmodule Types =\n    type Payload = { Detail:int }\n    type State = | Wrapped of Payload\n";
        let read = "    module Reader =\n        let read (state:State) =\n            match state with\n            | Wrapped item -> item.Detail\n";
        let (path, mut ws) = workspace(&format!("{prefix}{read}"));
        certify_type_names(&path, &mut ws, json!({}));
        partial_provider_inventory(&path, &mut ws);
        for (version, (middle, expected)) in [
            ("", true),
            // The payload annotation is resolved at the case, before this type.
            ("    type Payload = { Other:int }\n", true),
            ("    module Sibling =\n        open External\n", true),
            ("    open External\n", false),
            ("    type State = { Other:int }\n", false),
            (
                "    [<AutoOpen>]\n    module Later =\n        let marker = 0\n",
                false,
            ),
            ("    type Later = | Wrapped of Payload\n", false),
            ("    let (|Wrapped|) value = value\n", false),
            ("    let Wrapped = 1\n", false),
        ]
        .into_iter()
        .enumerate()
        {
            let source = format!("{prefix}{middle}{read}");
            let line = source.lines().count() - 1;
            let col = source.lines().last().unwrap().find("Detail").unwrap();
            ws.dispatch(
                "document/change",
                &json!({"path":path.join("Main.fs"),"version":version+1,"text":source}),
            )
            .unwrap();
            let answer = query(&mut ws, &path, "navigation/definition", line, col);
            if expected {
                assert_eq!(answer["completeness"], "exact", "{middle}: {answer}");
                assert_eq!(
                    answer["locations"],
                    json!([{"uri":project::uri(path.join("Main.fs").to_str().unwrap()),"range":{"start":{"line":3,"character":21},"end":{"line":3,"character":27}}}])
                );
            } else {
                assert_ne!(answer["completeness"], "exact", "{middle}: {answer}");
                assert!(answer["locations"].as_array().unwrap().is_empty());
            }
            let case_column = source.lines().last().unwrap().find("Wrapped").unwrap();
            let head = query(&mut ws, &path, "navigation/definition", line, case_column);
            if expected {
                assert_eq!(head["completeness"], "exact", "{middle}: {head}");
                assert_eq!(
                    head["locations"],
                    json!([{"uri":project::uri(path.join("Main.fs").to_str().unwrap()),"range":{"start":{"line":4,"character":19},"end":{"line":4,"character":26}}}])
                );
            } else {
                assert_ne!(
                    head["completeness"], "exact",
                    "Case heads retain the same competition guards: {middle}: {head}"
                );
                assert!(head["locations"].as_array().unwrap().is_empty());
            }
        }
        for (version, source) in [
            format!(
                "{}{}",
                prefix.replace(
                    "    type State",
                    "    [<RequireQualifiedAccess>]\n    type State"
                ),
                read
            ),
            format!("{prefix}{}", read.replace("(state:State)", "state")),
            format!(
                "{prefix}{}",
                read.replace("(state:State)", "(state:Missing)")
            ),
            format!("{prefix}{}", read.replace("Wrapped item", "Unknown item")),
            format!(
                "{}{}",
                prefix.replace("of Payload", "of (Payload * Payload)"),
                read
            ),
            format!(
                "{prefix}{}",
                read.replace("Wrapped item", "Wrapped item | Wrapped item")
            ),
            format!("{prefix}{}", read.replace("Wrapped item", "Wrapped (item")),
        ]
        .into_iter()
        .enumerate()
        {
            let line = source.lines().count() - 1;
            let col = source.lines().last().unwrap().find("Detail").unwrap();
            ws.dispatch(
                "document/change",
                &json!({"path":path.join("Main.fs"),"version":version+20,"text":source}),
            )
            .unwrap();
            let answer = query(&mut ws, &path, "navigation/definition", line, col);
            assert_ne!(answer["completeness"], "exact", "{source}: {answer}");
            assert!(answer["locations"].as_array().unwrap().is_empty());
            let head = query(&mut ws, &path, "navigation/definition", line, 14);
            if version == 4 {
                // Unsupported tuple payload inference does not invalidate the
                // independently proved case definition.
                assert_eq!(head["completeness"], "exact", "{source}: {head}");
                assert_eq!(
                    head["locations"],
                    json!([{"uri":project::uri(path.join("Main.fs").to_str().unwrap()),"range":{"start":{"line":4,"character":19},"end":{"line":4,"character":26}}}])
                );
            } else {
                assert_ne!(head["completeness"], "exact", "{source}: {head}");
                assert!(head["locations"].as_array().unwrap().is_empty());
            }
        }
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn nominal_local_after_partial_open_preserves_later_open_and_sibling_boundaries() {
        let source = "module Consumer\nopen External\nmodule Types =\n    type State = | First | Last\n    module State =\n        let companion (value:State) = value\n    module Child =\n        let child (value:State) = value\n    module Later =\n        open External\n        let later (value:State) = value\n    module Sibling =\n        let sibling (value:State) = value\nopen Types\nlet opened (value:State) = value\nmodule LaterUse =\n    open External\n    let later (value:State) = value\nmodule SiblingUse =\n    let sibling (value:State) = value\n";
        let (path, mut ws) = workspace(source);
        certify_type_names(&path, &mut ws, json!({}));
        partial_provider_inventory(&path, &mut ws);
        for phase in 0..3 {
            let shift = usize::from(phase == 1);
            if phase == 1 {
                ws.dispatch("document/change", &json!({"path":path.join("Main.fs"),"version":2,"text":format!("// unsaved offset\n{source}")})).unwrap();
            } else if phase == 2 {
                drop(ws);
                ws = Workspace::open(&json!({"root":path})).unwrap();
                certify_type_names(&path, &mut ws, json!({}));
                partial_provider_inventory(&path, &mut ws);
            }
            for line in [5, 7, 12, 14, 19] {
                let column = source.lines().nth(line).unwrap().find(":State").unwrap() + 1;
                let answer = query(
                    &mut ws,
                    &path,
                    "navigation/definition",
                    line + shift,
                    column,
                );
                assert_eq!(
                    answer["completeness"], "exact",
                    "phase={phase} line={line}: {answer}"
                );
                assert_eq!(
                    answer["locations"],
                    json!([{"uri":project::uri(path.join("Main.fs").to_str().unwrap()),"range":{"start":{"line":3+shift,"character":9},"end":{"line":3+shift,"character":14}}}])
                );
            }
            for line in [10, 17] {
                let column = source.lines().nth(line).unwrap().find(":State").unwrap() + 1;
                let answer = query(
                    &mut ws,
                    &path,
                    "navigation/definition",
                    line + shift,
                    column,
                );
                assert_ne!(
                    answer["completeness"], "exact",
                    "A later unknown open is a competing environment update: {answer}"
                );
                assert!(answer["locations"].as_array().unwrap().is_empty());
            }
        }
        assert_eq!(ws.index.counters.helper_starts, 0);
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn nominal_force_index_reschedules_ready_transient_refusal_preparation() {
        let (path, mut ws) = ordered_source_fixture(
            "module Consumer\nopen Domain\nlet read (value:Target) = value\n",
            &[("Data.fs", "module Domain\ntype Target = { Value:int }\n")],
        );
        ws.dispatch("workspace/index", &json!({})).unwrap();
        let context = ws.model.projects[0].source_context();
        ws.index
            .parsed_in(path.join("Main.fs").to_str().unwrap(), &context)
            .unwrap();
        ws.background.requested = true;
        for pass in 0..2 {
            if pass == 1 {
                ws.dispatch("workspace/index", &json!({"force":true}))
                    .unwrap();
                assert!(
                    ws.background_pending(),
                    "Force-index must schedule contextual retry even after ready"
                );
            }
            {
                let _budget = crate::document_budget::Scope::indexed(std::time::Duration::ZERO);
                for _ in 0..20 {
                    if !ws.background_pending() {
                        break;
                    }
                    ws.background_step(crate::cancellation::CancellationToken::new())
                        .unwrap();
                }
            }
            assert_eq!(ws.background.phase, "ready");
            assert_eq!(
                ws.background.status()["sourceSummaryPreparation"]["unavailable"],
                1
            );
            let parses = ws.index.counters.files_parsed;
            for _ in 0..2 {
                let answer = query(&mut ws, &path, "navigation/definition", 2, 16);
                assert_eq!(answer["completeness"], "unavailable", "{answer}");
                assert!(answer["locations"].as_array().unwrap().is_empty());
            }
            assert!(ws.index.counters.files_parsed <= parses + 2, "Only the bounded same-source candidate parse may repeat; the contextual refusal must be reused");
        }
        ws.dispatch("workspace/index", &json!({"force":true}))
            .unwrap();
        for _ in 0..20 {
            if !ws.background_pending() {
                break;
            }
            ws.background_step(crate::cancellation::CancellationToken::new())
                .unwrap();
        }
        let answer = query(&mut ws, &path, "navigation/definition", 2, 16);
        assert_eq!(answer["completeness"], "exact", "{answer}");
        assert_eq!(
            answer["locations"],
            json!([{"uri":project::uri(path.join("Data.fs").to_str().unwrap()),"range":{"start":{"line":1,"character":5},"end":{"line":1,"character":11}}}])
        );
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn nominal_background_preparation_disk_revalidation_advances_snapshot() {
        let (path, mut ws) = ordered_source_fixture(
            "module Consumer\nopen Domain\nlet read (value:Target) = value\n",
            &[("Data.fs", "module Domain\ntype Target = { Value:int }\n")],
        );
        ws._watcher = None;
        ws.events = std::sync::mpsc::channel().1;
        ws.background.requested = true;
        while ws.background.status()["filesIndexed"] != 2 {
            ws.background_step(crate::cancellation::CancellationToken::new())
                .unwrap();
        }
        let before = ws.snapshot.clone();
        fs::write(
            path.join("Data.fs"),
            "// changed after raw postings\nmodule Domain\ntype Target = { Value:int }\n",
        )
        .unwrap();
        for _ in 0..10 {
            if !ws.background_pending() {
                break;
            }
            ws.background_step(crate::cancellation::CancellationToken::new())
                .unwrap();
        }
        assert_ne!(
            ws.snapshot, before,
            "Contextual materialization must publish source changes found after the posting pass"
        );
        let answer = query(&mut ws, &path, "navigation/definition", 2, 16);
        assert_eq!(answer["completeness"], "exact", "{answer}");
        assert_eq!(
            answer["locations"],
            json!([{"uri":project::uri(path.join("Data.fs").to_str().unwrap()),"range":{"start":{"line":2,"character":5},"end":{"line":2,"character":11}}}])
        );
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn nominal_background_preparation_closes_cold_parse_work_and_rebinds_dirty_sources() {
        let source = "module Consumer\nopen Domain\nlet read (value: Target) = value.Value\n";
        let (path, mut ws) = workspace(source);
        let data = "module Domain\ntype Target = { Value:int }\n";
        fs::write(path.join("Data.fs"), data).unwrap();
        let mut compile = String::from("<Compile Include=\"Data.fs\"/>");
        for n in 0..80 {
            let name = format!("Noise{n}.fs");
            fs::write(
                path.join(&name),
                format!(
                    "module Noise{n}\n// Target remains only a raw posting\nlet unrelated = 0\n"
                ),
            )
            .unwrap();
            compile.push_str(&format!("<Compile Include=\"{name}\"/>"));
        }
        fs::write(
            path.join("Main.fsproj"),
            format!(
                "<Project><ItemGroup>{compile}<Compile Include=\"Main.fs\"/></ItemGroup></Project>"
            ),
        )
        .unwrap();
        certify_type_names(&path, &mut ws, json!({}));
        for phase in 0..3 {
            if phase == 1 {
                ws.dispatch("document/change",&json!({"path":path.join("Data.fs"),"version":1,"text":format!("// dirty shift\n{data}")})).unwrap();
            } else if phase == 2 {
                drop(ws);
                ws = Workspace::open(&json!({"root":path})).unwrap();
                certify_type_names(&path, &mut ws, json!({}));
            }
            ws.background.requested = true;
            for _ in 0..1000 {
                if !ws.background_pending() {
                    break;
                }
                ws.background_step(crate::cancellation::CancellationToken::new())
                    .unwrap();
            }
            assert_eq!(ws.background.phase, "ready");
            let parses = ws.index.counters.files_parsed;
            let result = query(&mut ws, &path, "navigation/definition", 2, 17);
            assert_eq!(result["completeness"],"exact","{phase}: ready source instances must not spend a fresh 64-parse allowance: {result}");
            assert_eq!(
                result["locations"],
                json!([{"uri":project::uri(path.join("Data.fs").to_str().unwrap()),"range":{"start":{"line":if phase==1 {2}else{1},"character":5},"end":{"line":if phase==1 {2}else{1},"character":11}}}])
            );
            assert!(
                ws.index.counters.files_parsed - parses <= if phase == 1 { 1 } else { 0 },
                "Prepared instances must be reused; dirty text is independently reanalyzed"
            );
        }
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn ordered_source_open_order_selects_owner_not_global_spelling() {
        for reverse in [false, true] {
            let opens = if reverse {
                "open Second\nopen First"
            } else {
                "open First\nopen Second"
            };
            let source=format!("module Consumer\n{opens}\nlet v = State.Done\nlet f = State.check\nlet useState s = match s with | Done -> 1\n");
            let (path, mut ws) = ordered_source_fixture(
                &source,
                &[
                    (
                        "First.fs",
                        "module First\ntype State = | Done\nmodule State =\n    let check = 1\n",
                    ),
                    (
                        "Second.fs",
                        "module Second\ntype State = | Done\nmodule State =\n    let check = 2\n",
                    ),
                ],
            );
            for (line, name, decl, col, end) in [
                (3, "Done", 1, 15, 19),
                (4, "check", 3, 8, 13),
                (5, "Done", 1, 15, 19),
            ] {
                let result = query(
                    &mut ws,
                    &path,
                    "navigation/definition",
                    line,
                    source.lines().nth(line).unwrap().find(name).unwrap(),
                );
                assert_eq!(
                    result["completeness"], "exact",
                    "{reverse} {line} {name}: {result}"
                );
                assert_eq!(
                    result["locations"],
                    json!([{"uri":project::uri(path.join(if reverse {"First.fs"} else {"Second.fs"}).to_str().unwrap()),"range":{"start":{"line":decl,"character":col},"end":{"line":decl,"character":end}}}])
                );
            }
            drop(ws);
            fs::remove_dir_all(path).unwrap();
        }
    }
    #[test]
    fn ordered_source_ambiguity_unknown_and_competing_scopes_refuse() {
        for variant in [
            "duplicate",
            "private-type",
            "private-module",
            "alias-owner",
            "unknown-source",
            "attribute",
            "missing-open",
            "relative-root",
            "companion-term",
            "literal",
        ] {
            let base = "module First\ntype State = | Done\nmodule State =\n    let check = 1\n";
            let data = match variant {
                "private-type" => base.replace("type State", "type private State"),
                "private-module" => base.replace("module First", "module private First"),
                "alias-owner" => "module First\ntype State = Other\n".into(),
                "unknown-source" => base.replace("module First", "module rec First"),
                "attribute" => format!("[<RequireQualifiedAccess>]\n{base}"),
                "companion-term" => format!("{base}    let Done = 2\n"),
                "literal" => format!("{base}    [<Literal>]\n    let Done = 2\n"),
                _ => base.into(),
            };
            let other = match variant {
                "duplicate" => base,
                "relative-root" => "module Second\nmodule First =\n    type State = | Done\n",
                _ => "module Other\nlet unused = 1\n",
            };
            let source = format!(
                "module Consumer\nopen {}\nlet value = State.Done\n",
                if variant == "missing-open" {
                    "Missing"
                } else {
                    "First"
                }
            );
            let (path, mut ws) =
                ordered_source_fixture(&source, &[("Data.fs", &data), ("Other.fs", other)]);
            let answer = query(&mut ws, &path, "navigation/definition", 2, 18);
            assert_ne!(answer["completeness"], "exact", "{variant}: {answer}");
            drop(ws);
            fs::remove_dir_all(path).unwrap();
        }
    }
    #[test]
    fn ordered_source_overlay_rebinds_and_preserves_declaring_payload_scope() {
        let source="module Consumer\nopen First\ntype Payload = { Other:int }\nlet read state = match state with | Active p -> p.Flag\n";
        let data = "module First\ntype Payload = { Flag:int }\ntype State = Active of Payload\n";
        let (path, mut ws) = ordered_source_fixture(source, &[("Data.fs", data)]);
        let column = source.lines().nth(3).unwrap().find("Flag").unwrap();
        for (version, prefix) in [(1, ""), (2, "// shifted\n"), (3, "")] {
            ws.dispatch("document/change",&json!({"path":path.join("Data.fs"),"text":format!("{prefix}{data}"),"version":version})).unwrap();
            let answer = query(&mut ws, &path, "navigation/definition", 3, column);
            assert_eq!(answer["completeness"], "exact", "{answer}");
            assert_eq!(
                answer["locations"],
                json!([{"uri":project::uri(path.join("Data.fs").to_str().unwrap()),"range":{"start":{"line":if prefix.is_empty(){1}else{2},"character":17},"end":{"line":if prefix.is_empty(){1}else{2},"character":21}}}])
            );
        }
        ws.dispatch(
            "document/change",
            &json!({"path":path.join("Data.fs"),"text":data.replace("Flag","Changed"),"version":4}),
        )
        .unwrap();
        let answer = query(&mut ws, &path, "navigation/definition", 3, column);
        assert_ne!(
            answer["completeness"], "exact",
            "Old field target must not survive a source rebind: {answer}"
        );
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn ordered_source_cross_file_cases_modules_and_payloads() {
        let source = "module Consumer\nopen Domain.Types\nlet finish (p: Payload) = State.Done p\nlet empty (p: Payload) = State.isEmpty p\nlet read (state: State) =\n    match state with\n    | Active s -> s.Flag\n    | Done s -> s.Flag\n";
        let (path, mut ws) = workspace(source);
        fs::write(path.join("Data.fs"), "module Domain.Types\ntype Payload = { Flag: int }\ntype State =\n    | Active of Payload\n    | Done of Payload\nmodule State =\n    let isEmpty (s: Payload) = s.Flag\n").unwrap();
        fs::write(path.join("Main.fsproj"), "<Project><ItemGroup><Compile Include=\"Data.fs\"/><Compile Include=\"Main.fs\"/></ItemGroup></Project>").unwrap();
        certify_type_names(&path, &mut ws, json!({}));
        let inventory = ws.builtin_path.as_ref().unwrap();
        let mut env: Value = serde_json::from_slice(&fs::read(inventory).unwrap()).unwrap();
        env["assemblyAutoOpens"] = json!([{"modulePath":"External.Unrelated"}]);
        fs::write(inventory, env.to_string()).unwrap();
        for (line, name, target_line, start, end) in [
            (2, "Done", 4, 6, 10),
            (3, "isEmpty", 6, 8, 15),
            (6, "Active", 3, 6, 12),
            (6, "Flag", 1, 17, 21),
        ] {
            let col = source.lines().nth(line).unwrap().find(name).unwrap();
            let result = query(&mut ws, &path, "navigation/definition", line, col);
            assert_eq!(result["completeness"], "exact", "{name}: {result}");
            assert_eq!(
                result["locations"],
                json!([{"uri":project::uri(path.join("Data.fs").to_str().unwrap()),"range":{"start":{"line":target_line,"character":start},"end":{"line":target_line,"character":end}}}])
            );
        }
        assert_eq!(ws.index.counters.helper_starts, 0);
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn ordered_source_lexical_qualifier_capture_blocks_export_fallback() {
        for source in [
            "module Consumer\nopen First\nlet read State = State.Done\n",
            "module Consumer\nopen First\nlet read arg =\n    let State = arg\n    State.Done\n",
        ] {
            let (path, mut ws) = ordered_source_fixture(
                source,
                &[("Data.fs", "module First\ntype State = | Done\n")],
            );
            let (line, text) = source
                .lines()
                .enumerate()
                .find(|(_, line)| line.contains("State.Done"))
                .unwrap();
            let answer = query(
                &mut ws,
                &path,
                "navigation/definition",
                line,
                text.find("Done").unwrap(),
            );
            assert_ne!(
                answer["completeness"], "exact",
                "An unresolved lexical receiver cannot become a source union qualifier: {answer}"
            );
            drop(ws);
            fs::remove_dir_all(path).unwrap();
        }
    }
    #[test]
    fn ordered_source_lowercase_module_qualifier_cannot_bypass_local_receiver() {
        let source = "module Consumer\nopen First\nlet read owner = owner.value\n";
        let (path, mut ws) = ordered_source_fixture(
            source,
            &[(
                "Data.fs",
                "module First\nmodule owner =\n    let value = 1\n",
            )],
        );
        let answer = query(&mut ws, &path, "navigation/definition", 2, 23);
        assert_ne!(
            answer["completeness"], "exact",
            "A lexical receiver is not a module owner: {answer}"
        );
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn ordered_source_named_argument_role_never_becomes_an_opened_value() {
        let source = "module Consumer\nopen First\ntype C =\n    static member M(value:int) = value\nlet result = C.M(value=1)\n";
        let (path, mut ws) =
            ordered_source_fixture(source, &[("Data.fs", "module First\nlet value = 0\n")]);
        for phase in 0..3 {
            let text = if phase == 1 {
                format!("// dirty shift\n{source}")
            } else {
                source.to_owned()
            };
            if phase == 1 {
                ws.dispatch(
                    "document/change",
                    &json!({"path":path.join("Main.fs"),"version":2,"text":text}),
                )
                .unwrap();
            } else if phase == 2 {
                drop(ws);
                ws = Workspace::open(&json!({"root":path})).unwrap();
                certify_type_names(&path, &mut ws, json!({}));
            }
            let line = if phase == 1 { 5 } else { 4 };
            let answer = query(&mut ws, &path, "navigation/definition", line, 17);
            assert_ne!(
                answer["completeness"], "exact",
                "{phase}: an unresolved argument label is not First.value: {answer}"
            );
            assert!(
                answer["locations"].as_array().unwrap().is_empty(),
                "{answer}"
            );
        }
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn ordered_source_provider_blocker_is_reported_for_calls_and_payload_fields() {
        let source = "module Consumer\nopen Domain.Types\nlet empty p = State.isEmpty p\nlet read state = match state with | Active s -> s.Flag\n";
        let data = "module Domain.Types\ntype Payload = { Flag: int }\ntype State = Active of Payload\nmodule State =\n    let isEmpty (s: Payload) = s.Flag\n";
        let (path, mut ws) = ordered_source_fixture(source, &[("Data.fs", data)]);
        partial_provider_inventory(&path, &mut ws);
        for phase in 0..3 {
            let shift = usize::from(phase == 1);
            if phase == 1 {
                ws.dispatch("document/change", &json!({"path":path.join("Main.fs"),"version":1,"text":format!("// dirty\n{source}")})).unwrap();
            } else if phase == 2 {
                drop(ws);
                ws = Workspace::open(&json!({"root":path})).unwrap();
                certify_type_names(&path, &mut ws, json!({}));
                partial_provider_inventory(&path, &mut ws);
            }
            for (line, name) in [(2, "isEmpty"), (3, "Flag")] {
                let col = source.lines().nth(line).unwrap().find(name).unwrap();
                let answer = query(&mut ws, &path, "navigation/definition", line + shift, col);
                assert_ne!(answer["completeness"], "exact", "{phase} {name}: {answer}");
                assert!(
                    answer["locations"].as_array().unwrap().is_empty(),
                    "{answer}"
                );
                assert!(answer["reason"].as_str().unwrap_or("").contains("Type-provider namespace/AutoOpen exports are unknown"), "The first blocking import proof must not become a generic inference refusal: {phase} {name}: {answer}");
            }
        }
        assert_eq!(ws.index.counters.helper_starts, 0);
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn ordered_source_partial_provider_inventory_cannot_authorize_any_shape() {
        let source = "module Consumer\nopen Domain.Types\nlet finish p = State.Done p\nlet empty p = State.isEmpty p\nlet read state = match state with | Active s -> s.Flag\n";
        let data = "module Domain.Types\ntype Payload = { Flag: int }\ntype State = Active of Payload | Done of Payload\nmodule State =\n    let isEmpty (s: Payload) = s.Flag\n";
        let (path, mut ws) = ordered_source_fixture(source, &[("Data.fs", data)]);
        partial_provider_inventory(&path, &mut ws);
        for (line, name) in [(2, "Done"), (3, "isEmpty"), (4, "Active"), (4, "Flag")] {
            let col = source.lines().nth(line).unwrap().find(name).unwrap();
            for method in ["navigation/definition", "navigation/references"] {
                let answer = query(&mut ws, &path, method, line, col);
                assert_ne!(answer["completeness"], "exact", "{method} {name}: {answer}");
            }
        }
        assert_eq!(ws.index.counters.helper_starts, 0);
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn ordered_source_selected_owner_does_not_fall_through_to_an_older_open() {
        let source = "module Consumer\nopen First\nopen Second\nlet value = State.Done\n";
        let (path, mut ws) = ordered_source_fixture(
            source,
            &[
                ("First.fs", "module First\ntype State = | Done\n"),
                ("Second.fs", "module Second\ntype State = | Other\n"),
            ],
        );
        let answer = query(&mut ws, &path, "navigation/definition", 3, 18);
        assert_ne!(
            answer["completeness"], "exact",
            "An absent member cannot select an older owner: {answer}"
        );
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn ordered_source_later_compile_inputs_cannot_supply_an_owner() {
        let source = "module Consumer\nopen First\nlet value = State.Done\n";
        let (path, mut ws) = workspace(source);
        fs::write(path.join("Later.fs"), "module First\ntype State = | Done\n").unwrap();
        fs::write(path.join("Main.fsproj"),"<Project><ItemGroup><Compile Include=\"Main.fs\"/><Compile Include=\"Later.fs\"/></ItemGroup></Project>").unwrap();
        certify_type_names(&path, &mut ws, json!({}));
        let answer = query(&mut ws, &path, "navigation/definition", 2, 18);
        assert_ne!(
            answer["completeness"], "exact",
            "A later compile input is invisible: {answer}"
        );
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn document_candidate_budget_rejection_is_incomplete_not_name_absence() {
        let (path, mut ws) = workspace("module Consumer\nopen First\nlet result = value\n");
        fs::write(path.join("First.fs"), "module First\nlet value = 1\n").unwrap();
        let second = path.join("Second.fs");
        let deep = format!(
            "module Second\nlet value = {}2{}\n// Consumer.value is only a posting candidate\n",
            "(".repeat(200),
            ")".repeat(200)
        );
        fs::write(&second, &deep).unwrap();
        fs::write(path.join("Main.fsproj"), "<Project><ItemGroup><Compile Include=\"First.fs\"/><Compile Include=\"Second.fs\"/><Compile Include=\"Main.fs\"/></ItemGroup></Project>").unwrap();
        certify_type_names(&path, &mut ws, json!({}));
        for version in 0..=3 {
            let text = if version == 2 {
                "module Second\nlet value = 2\n// Consumer.value is only a posting candidate\n"
            } else {
                &deep
            };
            if version > 0 {
                ws.dispatch(
                    "document/change",
                    &json!({"path":second,"version":version,"text":text}),
                )
                .unwrap();
            }
            let answer = ws
                .dispatch(
                    "navigation/definition",
                    &json!({"path":path.join("Main.fs"),"line":2,"character":13}),
                )
                .expect("a declined candidate parse must be labelled incomplete");
            if version == 2 {
                assert_eq!(answer["completeness"], "exact", "{answer}");
                assert_eq!(
                    answer["locations"],
                    json!([{"uri":project::uri(path.join("First.fs").to_str().unwrap()),"range":{"start":{"line":1,"character":4},"end":{"line":1,"character":9}}}])
                );
            } else {
                assert_ne!(
                    answer["completeness"], "exact",
                    "A declined candidate parse cannot certify export absence: {answer}"
                );
                assert!(
                    answer["reason"]
                        .as_str()
                        .is_some_and(|r| r.contains("depth")),
                    "{answer}"
                );
            }
        }
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn document_metadata_project_edges_explicit_evaluation_replaces_source_contexts() {
        use sha2::{Digest, Sha256};
        let consumer = "module Main\nlet read (value:global.Library.Tag) = value\n";
        let declaration = "module Library\n#if DEBUG\ntype Tag = Debug of int\n#else\ntype Tag = Release of int\n#endif\n";
        let (path, mut ws) = workspace(consumer);
        fs::write(path.join("Library.fs"), declaration).unwrap();
        fs::write(path.join("Main.fsproj"), "<Project><ItemGroup><Compile Include=\"Library.fs\"/><Compile Include=\"Main.fs\"/></ItemGroup></Project>").unwrap();
        fs::write(
            path.join("Added.fs"),
            "module Added\nlet added input = input\n",
        )
        .unwrap();
        ws.ensure_model().unwrap();
        let mut models = json!({});
        for configuration in ["Debug", "Release"] {
            let mut model = serde_json::to_value(&ws.model).unwrap();
            model["completeness"] = json!("exact");
            model["assemblyOwnershipVersion"] = json!(1);
            model["inputHashes"] = json!([{"path":path.join("Main.fsproj"),"sha256":format!("{:x}",Sha256::digest(fs::read(path.join("Main.fsproj")).unwrap()))}]);
            let project = &mut model["projects"][0];
            project["configuration"] = json!(configuration);
            project["compilerArgs"] = json!([format!("--define:{}", configuration.to_uppercase())]);
            project["evaluation"] = json!("design-time-fsc-arguments");
            project["membershipReusable"] = json!(true);
            project["environmentCertificate"] = crate::project::environment::empty_certificate();
            project["sourceMembership"] = json!([]);
            models[configuration] = model;
        }
        models["Expanded"] = models["Debug"].clone();
        models["Expanded"]["projects"][0]["configuration"] = json!("Expanded");
        models["Expanded"]["projects"][0]["files"]
            .as_array_mut()
            .unwrap()
            .push(json!(path.join("Added.fs")));
        models["Broken"] = models["Release"].clone();
        models["Broken"]["inputHashes"][0]["sha256"] = json!("0".repeat(64));
        let manifest = path.join("evaluations.json");
        fs::write(&manifest, models.to_string()).unwrap();
        let helper = path.join("explicit-evaluator.py");
        fs::write(&helper, "import json,sys\nr=json.loads(sys.stdin.readline())\nm=json.load(open(sys.argv[1]))[r['params']['configuration']]\nprint(json.dumps({'id':r['id'],'result':m}),flush=True)\n").unwrap();
        ws.helper_path = Some("python3".into());
        ws.helper_args = vec![
            helper.to_string_lossy().into_owned(),
            manifest.to_string_lossy().into_owned(),
        ];
        let column = consumer.lines().nth(1).unwrap().find("Tag").unwrap();
        let check = |ws: &mut Workspace, line: usize| {
            let starts = ws.index.counters.helper_starts;
            let answer = query(ws, &path, "navigation/definition", 1, column);
            assert_eq!(answer["completeness"], "exact", "{answer}");
            assert_eq!(
                answer["locations"],
                json!([{"uri":project::uri(path.join("Library.fs").to_str().unwrap()),"range":{"start":{"line":line,"character":5},"end":{"line":line,"character":8}}}]),
                "{answer}"
            );
            assert_eq!(
                ws.index.counters.helper_starts, starts,
                "Navigation cannot implicitly evaluate projects"
            );
        };
        for (configuration, line) in [("Debug", 2), ("Release", 4), ("Debug", 2), ("Debug", 2)] {
            ws.dispatch(
                "workspace/evaluate",
                &json!({"configuration":configuration}),
            )
            .unwrap();
            check(&mut ws, line);
        }
        ws.dispatch("document/change", &json!({"path":path.join("Library.fs"),"version":1,"text":format!("// acknowledged overlay\n{declaration}")})).unwrap();
        for (configuration, line) in [("Release", 5), ("Debug", 3)] {
            ws.dispatch(
                "workspace/evaluate",
                &json!({"configuration":configuration}),
            )
            .unwrap();
            check(&mut ws, line);
        }
        assert!(ws
            .dispatch("workspace/evaluate", &json!({"configuration":"Broken"}))
            .is_err());
        check(&mut ws, 3);
        let cancelled = crate::cancellation::CancellationToken::new();
        cancelled.cancel();
        ws.set_cancellation(cancelled);
        assert!(ws
            .dispatch("workspace/evaluate", &json!({"configuration":"Release"}))
            .is_err());
        ws.set_cancellation(crate::cancellation::CancellationToken::new());
        check(&mut ws, 3);
        // Explicit evaluation may change membership after idle indexing has
        // reached ready. Every newly selected source must enter that work queue.
        for _ in 0..20 {
            ws.background_step(crate::cancellation::CancellationToken::new())
                .unwrap();
        }
        assert_eq!(ws.background.phase, "ready");
        for (configuration, count) in [("Expanded", 3), ("Debug", 2)] {
            ws.dispatch(
                "workspace/evaluate",
                &json!({"configuration":configuration}),
            )
            .unwrap();
            for _ in 0..20 {
                ws.background_step(crate::cancellation::CancellationToken::new())
                    .unwrap();
            }
            assert_eq!(ws.background.phase, "ready");
            assert_eq!(
                ws.index.count().unwrap(),
                count,
                "Ready must cover the newly adopted membership"
            );
            if configuration == "Expanded" {
                let answer = ws
                    .dispatch(
                        "navigation/definition",
                        &json!({"path":path.join("Added.fs"),"line":1,"character":18}),
                    )
                    .unwrap();
                assert_eq!(answer["completeness"], "exact", "{answer}");
                assert_eq!(
                    answer["locations"],
                    json!([{"uri":project::uri(path.join("Added.fs").to_str().unwrap()),"range":{"start":{"line":1,"character":10},"end":{"line":1,"character":15}}}])
                );
            }
            check(&mut ws, 3);
        }
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn document_metadata_project_edges_reintroduced_dirty_owner_keeps_postings() {
        use sha2::{Digest, Sha256};
        let consumer = "module Main\nopen First\nopen Later\nlet read (value:Tag) = value\n";
        let (path, mut ws) = workspace(consumer);
        fs::write(
            path.join("First.fs"),
            "module First\ntype Tag = { Value:int }\n",
        )
        .unwrap();
        fs::write(path.join("Later.fs"), "module Later\nlet unrelated = 0\n").unwrap();
        fs::write(path.join("Main.fsproj"), "<Project><ItemGroup><Compile Include=\"First.fs\"/><Compile Include=\"Later.fs\"/><Compile Include=\"Main.fs\"/></ItemGroup></Project>").unwrap();
        certify_type_names(&path, &mut ws, json!({}));
        let mut model = serde_json::to_value(&ws.model).unwrap();
        model["completeness"] = json!("exact");
        model["inputHashes"] = json!(["Main.fsproj","Certificate.dll"].iter().map(|name|json!({"path":path.join(name),"sha256":format!("{:x}",Sha256::digest(fs::read(path.join(name)).unwrap()))})).collect::<Vec<_>>());
        model["projects"][0]["compilerArgs"]
            .as_array_mut()
            .unwrap()
            .push(json!("--define:DEBUG"));
        model["projects"][0]["membershipReusable"] = json!(true);
        model["projects"][0]["sourceMembership"] = json!([]);
        model["projects"][0]["environmentCertificate"] =
            crate::project::environment::empty_certificate();
        let mut excluded = model.clone();
        excluded["projects"][0]["files"] = json!([path.join("First.fs"), path.join("Main.fs")]);
        let mut broken = excluded.clone();
        broken["inputHashes"][0]["sha256"] = json!("0".repeat(64));
        let manifest = path.join("evaluations.json");
        fs::write(
            &manifest,
            json!({"include":model,"exclude":excluded,"broken":broken}).to_string(),
        )
        .unwrap();
        let helper = path.join("explicit-evaluator.py");
        fs::write(&helper, "import json,sys\nr=json.loads(sys.stdin.readline())\nm=json.load(open(sys.argv[1]))[r['params']['configuration']]\nprint(json.dumps({'id':r['id'],'result':m}),flush=True)\n").unwrap();
        ws.helper_path = Some("python3".into());
        ws.helper_args = vec![
            helper.to_string_lossy().into_owned(),
            manifest.to_string_lossy().into_owned(),
        ];
        let dirty =
            "module Later\n// unsaved declaration absent from disk\ntype Tag = { Value:int }\n";
        ws.dispatch(
            "document/open",
            &json!({"path":path.join("Later.fs"),"version":7,"text":dirty}),
        )
        .unwrap();
        let expected = json!([{"uri":project::uri(path.join("Later.fs").to_str().unwrap()),"range":{"start":{"line":2,"character":5},"end":{"line":2,"character":8}}}]);
        for configuration in ["include", "exclude", "include", "broken"] {
            let result = ws.dispatch(
                "workspace/evaluate",
                &json!({"configuration":configuration}),
            );
            if configuration == "broken" {
                assert!(result.is_err());
            } else {
                result.unwrap();
            }
            let overlay = ws
                .overlays
                .get(path.join("Later.fs").to_str().unwrap())
                .unwrap();
            assert_eq!(overlay.version, 7);
            assert_eq!(
                overlay.source_hash,
                blake3::hash(dirty.as_bytes()).to_hex().as_str()
            );
            if configuration != "exclude" {
                let answer = query(&mut ws, &path, "navigation/definition", 3, 16);
                assert_eq!(answer["completeness"], "exact", "{configuration}: {answer}");
                assert_eq!(
                    answer["locations"], expected,
                    "{configuration}: acknowledged Later must shadow First: {answer}"
                );
            }
        }
        assert!(ws
            .dispatch(
                "navigation/definition",
                &json!({"path":path.join("Later.fs"),"line":2,"character":5,"version":6})
            )
            .is_err());
        ws.dispatch("document/close", &json!({"path":path.join("Later.fs")}))
            .unwrap();
        let closed = query(&mut ws, &path, "navigation/definition", 3, 16);
        assert_eq!(closed["completeness"], "exact", "{closed}");
        assert_eq!(
            closed["locations"],
            json!([{"uri":project::uri(path.join("First.fs").to_str().unwrap()),"range":{"start":{"line":1,"character":5},"end":{"line":1,"character":8}}}])
        );
        ws.dispatch(
            "document/open",
            &json!({"path":path.join("Later.fs"),"version":8,"text":dirty}),
        )
        .unwrap();
        fs::write(path.join("Later.fs"), dirty).unwrap();
        // The adapter releases a saved buffer through document/close.
        ws.dispatch("document/close", &json!({"path":path.join("Later.fs")}))
            .unwrap();
        let saved = query(&mut ws, &path, "navigation/definition", 3, 16);
        assert_eq!(saved["completeness"], "exact", "{saved}");
        assert_eq!(saved["locations"], expected);
        ws.dispatch("document/close", &json!({"path":path.join("Later.fs")}))
            .unwrap();
        let saved_closed = query(&mut ws, &path, "navigation/definition", 3, 16);
        assert_eq!(saved_closed["completeness"], "exact", "{saved_closed}");
        assert_eq!(saved_closed["locations"], expected);
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn foreign_project_metadata_legacy_union_cannot_certify_distinct_import_vectors() {
        use sha2::{Digest, Sha256};
        let (path, mut ws) = workspace("module Main\nlet value = 1\n");
        fs::write(
            path.join("Other.fsproj"),
            "<Project><ItemGroup><Compile Include=\"Main.fs\"/></ItemGroup></Project>",
        )
        .unwrap();
        certify_type_names(&path, &mut ws, json!({}));
        assert_eq!(ws.model.projects.len(), 2);
        let extra = path.join("Other.dll");
        fs::write(&extra, b"distinct selected compiler image").unwrap();
        ws.model.projects[1]
            .reference_bindings
            .push(json!({"path":extra,"identity":"Other","isWorkspace":false}));
        ws.model.projects[1]
            .assembly_references
            .push(extra.to_string_lossy().into_owned());
        ws.model.projects[1]
            .compiler_args
            .push(format!("-r:{}", extra.display()));
        let inventory = ws.builtin_path.clone().unwrap();
        let mut env: Value = serde_json::from_slice(&fs::read(&inventory).unwrap()).unwrap();
        env["referenceBindings"]
            .as_array_mut()
            .unwrap()
            .push(json!({"path":extra,"identity":"Other","isWorkspace":false}));
        env["inputHashes"].as_array_mut().unwrap().push(json!({"path":extra,"sha256":format!("{:x}",Sha256::digest(fs::read(&extra).unwrap()))}));
        fs::write(inventory, env.to_string()).unwrap();
        assert!(
            !ws.ensure_builtins(path.join("Main.fs").to_str().unwrap())
                .unwrap(),
            "A legacy union has no per-project applicability for distinct import vectors"
        );
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn foreign_project_metadata_legacy_binding_rows_do_not_define_import_order() {
        use sha2::{Digest, Sha256};
        let (path, mut ws) = workspace("module Main\nlet value = 1\n");
        fs::write(
            path.join("Other.fsproj"),
            "<Project><ItemGroup><Compile Include=\"Main.fs\"/></ItemGroup></Project>",
        )
        .unwrap();
        certify_type_names(&path, &mut ws, json!({}));
        let extra = path.join("Other.dll");
        fs::write(&extra, b"second selected image").unwrap();
        for project in &mut ws.model.projects {
            project
                .assembly_references
                .push(extra.to_string_lossy().into_owned());
            project
                .compiler_args
                .push(format!("-r:{}", extra.display()));
            project
                .reference_bindings
                .push(json!({"path":extra,"identity":"Other","isWorkspace":false}));
        }
        let inventory = ws.builtin_path.clone().unwrap();
        let mut env: Value = serde_json::from_slice(&fs::read(&inventory).unwrap()).unwrap();
        env["referenceBindings"]
            .as_array_mut()
            .unwrap()
            .push(json!({"path":extra,"identity":"Other","isWorkspace":false}));
        env["inputHashes"].as_array_mut().unwrap().push(json!({"path":extra,"sha256":format!("{:x}",Sha256::digest(fs::read(&extra).unwrap()))}));
        fs::write(inventory, env.to_string()).unwrap();
        assert!(
            ws.ensure_builtins(path.join("Main.fs").to_str().unwrap())
                .unwrap(),
            "Identical ordered selections retain legacy applicability"
        );
        ws.type_proofs = Default::default();
        ws.model.projects[1].reference_bindings.reverse();
        assert!(
            ws.ensure_builtins(path.join("Main.fs").to_str().unwrap())
                .unwrap(),
            "Binding row serialization order does not change compiler selection"
        );
        ws.model.projects[1].reference_bindings.reverse();
        ws.type_proofs = Default::default();
        ws.model.projects[1].assembly_references.reverse();
        ws.model.projects[1].compiler_args.reverse();
        assert!(
            ws.model.assembly_ownership_complete(),
            "Each individual compiler/model vector is consistent"
        );
        assert!(
            !ws.ensure_builtins(path.join("Main.fs").to_str().unwrap())
                .unwrap(),
            "Equal binding rows cannot hide different effective compiler order across projects"
        );
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn foreign_project_metadata_project_context_index_keeps_linked_imports_distinct() {
        use sha2::{Digest, Sha256};
        let source = "module Consumer\nopen First\nopen Foreign\nlet readTag (value:Tag) = value\nlet readOther (value:Other) = value\n";
        let (path, mut ws) = workspace(source);
        fs::write(path.join("Source.fs"), "module First\n#if FIRST\ntype Tag = { Value:int }\ntype Other = { Value:int }\n#else\ntype Tag = { Value:int }\ntype Other = { Value:int }\n#endif\n").unwrap();
        for name in ["Main", "Other"] {
            fs::write(path.join(format!("{name}.fsproj")), "<Project><ItemGroup><Compile Include=\"Source.fs\"/><Compile Include=\"Main.fs\"/></ItemGroup></Project>").unwrap();
        }
        ws.ensure_model().unwrap();
        let mut model = serde_json::to_value(&ws.model).unwrap();
        model["completeness"] = json!("exact");
        model["assemblyOwnershipVersion"] = json!(1);
        model["inputHashes"] = json!(ws.model.projects.iter().map(|p| json!({"path":p.path,"sha256":format!("{:x}",Sha256::digest(fs::read(&p.path).unwrap()))})).collect::<Vec<_>>());
        let mut contexts = Vec::new();
        for project in model["projects"].as_array_mut().unwrap() {
            let first = project["path"].as_str().unwrap().ends_with("/Main.fsproj");
            let label = if first { "A" } else { "B" };
            let image = path.join(format!("{label}.dll"));
            fs::write(
                &image,
                format!("same identity, distinct selected {label} exports"),
            )
            .unwrap();
            let output = path.join(format!("{label}-source.dll"));
            project["sourceAssemblyPaths"] = json!([output]);
            project["workspaceAssemblyReferences"] = json!([output]);
            project["assemblyReferences"] = json!([image]);
            project["referenceBindings"] =
                json!([{"path":image,"identity":"Certificate","isWorkspace":false,"exists":true}]);
            project["compilerArgs"] = json!([
                format!("-r:{}", image.display()),
                if first {
                    "--define:FIRST".to_owned()
                } else {
                    "--target:library".to_owned()
                }
            ]);
            project["evaluation"] = json!("design-time-fsc-arguments");
            project["membershipReusable"] = json!(true);
            project["environmentCertificate"] = crate::project::environment::empty_certificate();
            project["sourceMembership"] = json!([]);
            let exported = if first { "Other" } else { "Tag" };
            let child = path.join(format!("{label}.json"));
            let mut data = crate::certified_metadata_fixture(
                json!({"factsVersion":2,"kind":"builtin-environment","completeness":"exact","typeNameInventory":"all-external-type-declarations","scopeNameInventory":"all-external-namespace-and-module-declarations","termNameInventory":"all-external-expression-bindings","certificateScope":"selected-reference-declaration-inventory","inputHashes":[{"path":image,"sha256":format!("{:x}",Sha256::digest(fs::read(&image).unwrap()))}],"referenceBindings":[{"path":image,"identity":"Certificate","isWorkspace":false}],"workspaceAssemblies":[output],"types":{},"patterns":{},"typeNames":{},"scopeNames":{"Foreign":[{"kind":"namespace","sourceFullName":"Foreign"}]},"termNames":{},"assemblyAutoOpens":[]}),
            );
            data["schemaVersion"] = json!(4);
            data["importContextVersion"] = json!(1);
            data["importContext"] = json!({"requestedReferencePaths":[image],"sourceExcludedAssemblyPaths":[output],"requestedNames":["Some","None","ValueSome","ValueNone","option","voption","int","string"]});
            data["typeNames"][exported] = json!([{"sourceFullName":format!("Foreign.{exported}"),"genericArity":0,"identity":{"fullName":format!("Foreign.{exported}"),"assemblyPath":image,"assemblyName":"Certificate"},"isNominal":true}]);
            fs::write(&child, data.to_string()).unwrap();
            let prepared = path.join(format!("{label}.fnmeta"));
            crate::prepared::prepare_file(
                child.to_str().unwrap(),
                prepared.to_str().unwrap(),
                crate::prepared::Kind::Environment,
            )
            .unwrap();
            contexts.push(json!({"projectPath":project["path"],"targetFramework":project["targetFramework"],"configuration":project["configuration"],"environmentPath":format!("{label}.fnmeta"),"environmentSha256":format!("{:x}",Sha256::digest(fs::read(&prepared).unwrap()))}));
        }
        let model_path = path.join("projects.json");
        fs::write(&model_path, model.to_string()).unwrap();
        let adopted = project::Model::from_evaluated_file(
            path.to_str().unwrap(),
            model_path.to_str().unwrap(),
        )
        .unwrap();
        ws.evaluated_model_path = Some(model_path.to_string_lossy().into_owned());
        ws.install_model(adopted).unwrap();
        let index_path = path.join("project-environments.json");
        fs::write(&index_path, json!({"schemaVersion":1,"kind":"project-import-environments","contextVersion":1,"evaluatedModel":{"path":model_path,"sha256":format!("{:x}",Sha256::digest(fs::read(&model_path).unwrap()))},"contexts":contexts}).to_string()).unwrap();
        ws.builtin_path = Some(index_path.to_string_lossy().into_owned());
        ws.refresh_context().unwrap();
        ws.refresh_snapshot().unwrap();
        for (project_name, line, column, expected_line, end) in [
            ("Main", 3, 19, 2, 8),
            ("Other", 4, 21, 6, 10),
            ("Main", 3, 19, 2, 8),
        ] {
            let answer = ws.dispatch("navigation/definition", &json!({"path":path.join("Main.fs"),"projectPath":path.join(format!("{project_name}.fsproj")),"line":line,"character":column})).unwrap();
            assert_eq!(answer["completeness"], "exact", "{project_name}: {answer}");
            assert_eq!(
                answer["locations"],
                json!([{"uri":project::uri(path.join("Source.fs").to_str().unwrap()),"range":{"start":{"line":expected_line,"character":5},"end":{"line":expected_line,"character":end}}}])
            );
            let (other_line, other_column) = if project_name == "Main" {
                (4, 21)
            } else {
                (3, 19)
            };
            let foreign = ws.dispatch("navigation/definition", &json!({"path":path.join("Main.fs"),"projectPath":path.join(format!("{project_name}.fsproj")),"line":other_line,"character":other_column})).unwrap();
            assert_ne!(
                foreign["completeness"], "exact",
                "The later Foreign type has no authored source target in this fixture: {foreign}"
            );
        }
        assert_eq!(
            crate::project_environments::validate_file(index_path.to_str().unwrap()).unwrap(),
            json!({"validated":true,"contexts":2})
        );
        let settings = json!({"root":path,"evaluatedModelPath":model_path,"builtinEnvironmentPath":index_path});
        let request = json!({"path":path.join("Main.fs"),"projectPath":path.join("Main.fsproj"),"line":3,"character":19});
        let check = |ws: &mut Workspace, expected_line| {
            let answer = ws.dispatch("navigation/definition", &request).unwrap();
            assert_eq!(answer["completeness"], "exact", "{answer}");
            assert_eq!(
                answer["locations"],
                json!([{"uri":project::uri(path.join("Source.fs").to_str().unwrap()),"range":{"start":{"line":expected_line,"character":5},"end":{"line":expected_line,"character":8}}}])
            );
        };
        // Acknowledged linked source keeps its selected project in dirty and
        // restored states; a restarted workspace establishes its own proof.
        let original_source = fs::read_to_string(path.join("Source.fs")).unwrap();
        ws.dispatch("document/change", &json!({"path":path.join("Source.fs"),"version":1,"text":format!("// unsaved\n{original_source}")})).unwrap();
        check(&mut ws, 3);
        ws.dispatch("document/close", &json!({"path":path.join("Source.fs")}))
            .unwrap();
        check(&mut ws, 2);
        drop(ws);
        let mut ws = Workspace::open(&settings).unwrap();
        let fresh = ws.dispatch("navigation/definition", &request).unwrap();
        assert_ne!(
            fresh["completeness"], "exact",
            "Unadopted contexts must remain labelled incomplete"
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while ws.background.phase != "ready" && std::time::Instant::now() < deadline {
            ws.background_step(crate::cancellation::CancellationToken::new())
                .unwrap();
            std::thread::yield_now();
        }
        assert_eq!(ws.background.phase, "ready");
        check(&mut ws, 2);
        // A cached proof cannot survive replacement of the consulted child.
        let child = path.join("A.fnmeta");
        let original_child = fs::read(&child).unwrap();
        fs::write(&child, b"{}").unwrap();
        let stale = ws.dispatch("navigation/definition", &request);
        assert!(stale.is_err() || stale.unwrap()["completeness"] != "exact");
        drop(ws);
        fs::write(&child, &original_child).unwrap();
        let mut ws = Workspace::open(&settings).unwrap();
        let fresh = ws.dispatch("navigation/definition", &request).unwrap();
        assert_ne!(
            fresh["completeness"], "exact",
            "Unadopted contexts must remain labelled incomplete"
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while ws.background.phase != "ready" && std::time::Instant::now() < deadline {
            ws.background_step(crate::cancellation::CancellationToken::new())
                .unwrap();
            std::thread::yield_now();
        }
        assert_eq!(ws.background.phase, "ready");
        check(&mut ws, 2);
        // Deleting the selected reference image withdraws both cached and
        // freshly loaded applicability; no sibling project can stand in for it.
        let image = path.join("A.dll");
        let original_image = fs::read(&image).unwrap();
        fs::remove_file(&image).unwrap();
        let stale = ws.dispatch("navigation/definition", &request);
        assert!(stale.is_err() || stale.unwrap()["completeness"] != "exact");
        drop(ws);
        assert!(crate::project_environments::validate_file(index_path.to_str().unwrap()).is_err());
        fs::write(&image, original_image).unwrap();
        let original_index = fs::read(&index_path).unwrap();
        let valid_index: Value = serde_json::from_slice(&original_index).unwrap();
        for fault in [
            "missing",
            "duplicate",
            "unknown",
            "variant",
            "model",
            "swapped",
            "traversal",
        ] {
            let mut invalid = valid_index.clone();
            match fault {
                "missing" => {
                    invalid["contexts"].as_array_mut().unwrap().pop();
                }
                "duplicate" => invalid["contexts"][1] = invalid["contexts"][0].clone(),
                "unknown" => {
                    invalid["contexts"][0]["projectPath"] = json!(path.join("Unknown.fsproj"))
                }
                "variant" => invalid["contexts"][0]["configuration"] = json!("Unselected"),
                "model" => invalid["evaluatedModel"]["sha256"] = json!("0".repeat(64)),
                "swapped" => {
                    invalid["contexts"][0]["environmentPath"] =
                        valid_index["contexts"][1]["environmentPath"].clone();
                    invalid["contexts"][0]["environmentSha256"] =
                        valid_index["contexts"][1]["environmentSha256"].clone();
                }
                "traversal" => invalid["contexts"][0]["environmentPath"] = json!("../A.fnmeta"),
                _ => unreachable!(),
            }
            fs::write(&index_path, invalid.to_string()).unwrap();
            assert!(
                crate::project_environments::validate_file(index_path.to_str().unwrap()).is_err(),
                "{fault} must not receive a preparation receipt"
            );
        }
        // Context row order is irrelevant; there is no first-context fallback.
        let mut reversed = valid_index;
        reversed["contexts"].as_array_mut().unwrap().reverse();
        fs::write(&index_path, reversed.to_string()).unwrap();
        assert_eq!(
            crate::project_environments::validate_file(index_path.to_str().unwrap()).unwrap()
                ["contexts"],
            2
        );
        let mut ws = Workspace::open(&settings).unwrap();
        let fresh = ws.dispatch("navigation/definition", &request).unwrap();
        assert_ne!(
            fresh["completeness"], "exact",
            "Unadopted contexts must remain labelled incomplete"
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while ws.background.phase != "ready" && std::time::Instant::now() < deadline {
            ws.background_step(crate::cancellation::CancellationToken::new())
                .unwrap();
            std::thread::yield_now();
        }
        assert_eq!(ws.background.phase, "ready");
        check(&mut ws, 2);
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn foreign_project_metadata_model_origin_is_loading_evidence_and_cache_identity() {
        let (path, mut ws) = workspace("module Main\nlet value = 1\n");
        ws.ensure_model().unwrap();
        assert_eq!(ws.model.origin, project::ModelOrigin::RawDiscovery);
        let raw_hash = ws.model_hash.clone();
        let mut payload = serde_json::to_value(&ws.model).unwrap();
        payload["origin"] = json!("RawDiscovery");
        let decoded: project::Model = serde_json::from_value(payload).unwrap();
        assert_eq!(decoded.origin, project::ModelOrigin::Unknown);
        assert!(decoded
            .source_project_closure(&decoded.projects[0].path)
            .is_none());
        ws.model.origin = project::ModelOrigin::Evaluated;
        ws.refresh_context().unwrap();
        assert_ne!(ws.model_hash, raw_hash, "Proof caches must bind loader-established origin even for identical serialized project fields");
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn foreign_project_metadata_scoped_child_cannot_authorize_an_unbound_workspace() {
        let (path, mut ws) =
            workspace("module Consumer\nopen First\nopen Foreign\nlet read (value:Tag) = value\n");
        fs::write(
            path.join("Source.fs"),
            "module First\ntype Tag = { Value:int }\n",
        )
        .unwrap();
        fs::write(path.join("Main.fsproj"), "<Project><ItemGroup><Compile Include=\"Source.fs\"/><Compile Include=\"Main.fs\"/></ItemGroup></Project>").unwrap();
        certify_type_names(&path, &mut ws, json!({}));
        let file = ws.builtin_path.clone().unwrap();
        let mut data: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        data["schemaVersion"] = json!(4);
        data["importContextVersion"] = json!(1);
        data["importContext"] = json!({"requestedReferencePaths":[path.join("Certificate.dll")],"sourceExcludedAssemblyPaths":[],"requestedNames":["Some","None","ValueSome","ValueNone","option","voption","int","string"]});
        data["scopeNames"]["Foreign"] = json!([{"kind":"namespace","sourceFullName":"Foreign"}]);
        fs::write(file, data.to_string()).unwrap();
        let answer = query(&mut ws, &path, "navigation/definition", 3, 16);
        assert_ne!(answer["completeness"], "exact", "Schema4 child has no active evaluated-project binding; Source.fs1:5-8 is not certified: {answer}");
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn foreign_project_metadata_omission_cannot_certify_an_earlier_source_type() {
        let (path, mut ws) =
            workspace("module Consumer\nopen First\nopen Foreign\nlet read (value:Tag) = value\n");
        let earlier = path.join("Source.fs");
        fs::write(&earlier, "module First\ntype Tag = { Value:int }\n").unwrap();
        fs::write(
            path.join("Foreign.cs"),
            "namespace Foreign;\npublic class Tag {}\n",
        )
        .unwrap();
        fs::write(path.join("Foreign.csproj"), "<Project/>").unwrap();
        fs::write(
            path.join("Owner.fsproj"),
            "<Project><ItemGroup><Compile Include=\"Source.fs\"/></ItemGroup></Project>",
        )
        .unwrap();
        fs::write(path.join("Main.fsproj"), "<Project><ItemGroup><ProjectReference Include=\"Owner.fsproj\"/><ProjectReference Include=\"Foreign.csproj\"/><Compile Include=\"Main.fs\"/></ItemGroup></Project>").unwrap();
        certify_type_names(&path, &mut ws, json!({}));
        let foreign = path.join("Foreign.dll");
        fs::write(
            &foreign,
            b"fixture Foreign.Tag export omitted by legacy producer",
        )
        .unwrap();
        let caller = ws
            .model
            .projects
            .iter_mut()
            .find(|p| p.path.ends_with("/Main.fsproj"))
            .unwrap();
        caller
            .workspace_assembly_references
            .push(foreign.to_string_lossy().into_owned());
        caller
            .reference_bindings
            .push(json!({"path":foreign,"identity":"Foreign","isWorkspace":true,"exists":true}));
        let environment_path = ws.builtin_path.as_ref().unwrap();
        let mut environment: Value =
            serde_json::from_slice(&fs::read(environment_path).unwrap()).unwrap();
        environment["workspaceAssemblies"] = json!([foreign]);
        fs::write(environment_path, environment.to_string()).unwrap();
        let answer = query(&mut ws, &path, "navigation/definition", 3, 16);
        let forbidden = json!([{"uri":project::uri(earlier.to_str().unwrap()),"range":{"start":{"line":1,"character":5},"end":{"line":1,"character":8}}}]);
        assert!(
            !(answer["completeness"] == "exact" && answer["locations"] == forbidden),
            "Foreign.Tag at Foreign.cs1:13-16 must not resolve to earlier First.Tag: {answer}"
        );
        assert_ne!(answer["completeness"], "exact", "No external source target is available in this deliberately omitted inventory: {answer}");
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn foreign_project_metadata_omission_cannot_certify_intrinsic_method_arguments() {
        let source = "module Main\nopen Foreign\ntype Journal() =\n    member _.Append(value:string) = ()\nlet write (log:Journal) = log.Append \"entry\"\n";
        let (path, mut ws) = workspace(source);
        fs::write(path.join("Foreign.csproj"), "<Project/>").unwrap();
        fs::write(
            path.join("Foreign.cs"),
            "namespace Foreign;\npublic class @string {}\n",
        )
        .unwrap();
        fs::write(path.join("Main.fsproj"), "<Project><ItemGroup><ProjectReference Include=\"Foreign.csproj\"/><Compile Include=\"Main.fs\"/></ItemGroup></Project>").unwrap();
        certify_string_environment(&path, &mut ws);
        let foreign = path.join("Foreign.dll");
        fs::write(&foreign, b"fixture foreign primitive-shadow export").unwrap();
        ws.model.projects[0]
            .workspace_assembly_references
            .push(foreign.to_string_lossy().into_owned());
        ws.model.projects[0]
            .reference_bindings
            .push(json!({"path":foreign,"identity":"Foreign","isWorkspace":true}));
        let environment_path = ws.builtin_path.clone().unwrap();
        let mut environment: Value =
            serde_json::from_slice(&fs::read(&environment_path).unwrap()).unwrap();
        environment["workspaceAssemblies"] = json!([foreign]);
        fs::write(environment_path, environment.to_string()).unwrap();
        let answer = query(&mut ws, &path, "navigation/definition", 4, 30);
        assert_ne!(answer["completeness"], "exact", "An omitted foreign string type cannot prove string-literal applicability at Append3:13-19: {answer}");
        // This is a refusal obligation, not a compiler-validated extension target.
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn foreign_project_metadata_external_coverage_is_live_and_edge_specific() {
        use sha2::{Digest, Sha256};
        for fault in [
            "none",
            "exports",
            "missing-edge",
            "missing-image",
            "workspace-flag",
            "environment-workspace-flag",
            "omitted-compiler-reference",
            "changed-dll",
            "removed-dll",
            "unknown-version",
        ] {
            let source =
                "module Consumer\nopen First\nopen Foreign\nlet read (value:Tag) = value\n";
            let (path, mut ws) = workspace(source);
            let earlier = path.join("Source.fs");
            fs::write(&earlier, "module First\ntype Tag = { Value:int }\n").unwrap();
            let foreign_project = path.join("Foreign.csproj");
            fs::write(&foreign_project, "<Project/>").unwrap();
            fs::write(path.join("Main.fsproj"), "<Project><ItemGroup><Compile Include=\"Source.fs\"/><Compile Include=\"Main.fs\"/><ProjectReference Include=\"Foreign.csproj\"/></ItemGroup></Project>").unwrap();
            certify_type_names(&path, &mut ws, json!({}));
            let foreign = path.join("Foreign.dll");
            fs::write(&foreign, b"certified fixture Foreign.Other").unwrap();
            ws.model.origin = project::ModelOrigin::Evaluated;
            ws.model.assembly_ownership_version = Some(1);
            let caller = &mut ws.model.projects[0];
            caller.source_assembly_paths =
                vec![path.join("Main.dll").to_string_lossy().into_owned()];
            caller.reference_bindings.push(
                json!({"path":foreign,"identity":"Foreign","isWorkspace":false,"exists":true}),
            );
            caller.assembly_references = caller
                .reference_bindings
                .iter()
                .map(|b| b["path"].as_str().unwrap().to_string())
                .collect();
            caller.compiler_args = caller
                .assembly_references
                .iter()
                .map(|p| format!("-r:{p}"))
                .collect();
            caller.project_reference_bindings = vec![project::ProjectReferenceBinding {
                reference_output_assembly: Some(true),
                project_path: foreign_project.to_string_lossy().into_owned(),
                assembly_paths: vec![foreign.to_string_lossy().into_owned()],
            }];
            let environment_path = ws.builtin_path.clone().unwrap();
            let mut environment: Value =
                serde_json::from_slice(&fs::read(&environment_path).unwrap()).unwrap();
            environment["referenceBindings"]
                .as_array_mut()
                .unwrap()
                .push(json!({"path":foreign,"identity":"Foreign","isWorkspace":false}));
            environment["inputHashes"].as_array_mut().unwrap().push(json!({"path":foreign,"sha256":format!("{:x}",Sha256::digest(fs::read(&foreign).unwrap()))}));
            environment["scopeNames"]["Foreign"] =
                json!([{"kind":"namespace","sourceFullName":"Foreign"}]);
            fs::write(&environment_path, environment.to_string()).unwrap();
            let expected = json!([{"uri":project::uri(earlier.to_str().unwrap()),"range":{"start":{"line":1,"character":5},"end":{"line":1,"character":8}}}]);
            let baseline = query(&mut ws, &path, "navigation/definition", 3, 16);
            assert_eq!(
                baseline["completeness"], "exact",
                "{fault} baseline: {baseline}"
            );
            assert_eq!(baseline["locations"], expected);
            match fault {
                "exports" => {
                    environment["typeNames"]["Tag"] = json!([{"sourceFullName":"Foreign.Tag","genericArity":0,"identity":{"fullName":"Foreign.Tag","assemblyPath":foreign,"assemblyName":"Foreign"},"isNominal":true}]);
                    fs::write(&environment_path, environment.to_string()).unwrap();
                }
                "missing-edge" => ws.model.projects[0].project_reference_bindings.clear(),
                "missing-image" => ws.model.projects[0].project_reference_bindings[0]
                    .assembly_paths
                    .clear(),
                "workspace-flag" => {
                    ws.model.projects[0].reference_bindings[1]["isWorkspace"] = json!(true)
                }
                "omitted-compiler-reference" => ws.model.projects[0]
                    .compiler_args
                    .push(format!("-r:{}", path.join("Hidden.dll").display())),
                "environment-workspace-flag" => {
                    environment["referenceBindings"][1]["isWorkspace"] = json!(true);
                    environment["inputHashes"]
                        .as_array_mut()
                        .unwrap()
                        .retain(|input| input["path"] != foreign.to_string_lossy().as_ref());
                    fs::write(&environment_path, environment.to_string()).unwrap();
                }
                "changed-dll" => fs::write(&foreign, b"changed foreign export bytes").unwrap(),
                "removed-dll" => fs::remove_file(&foreign).unwrap(),
                "unknown-version" => ws.model.assembly_ownership_version = Some(2),
                _ => {}
            }
            // Clean repeated, dirty and restarted requests re-establish the domain.
            for epoch in 0..3 {
                let line = if epoch == 1 { 4 } else { 3 };
                match ws.dispatch(
                    "navigation/definition",
                    &json!({"path":path.join("Main.fs"),"line":line,"character":16}),
                ) {
                    Ok(answer) if fault == "none" => {
                        assert_eq!(answer["completeness"], "exact", "{epoch}: {answer}");
                        assert_eq!(answer["locations"], expected);
                    }
                    Ok(answer) => {
                        assert_ne!(answer["completeness"], "exact", "{fault}/{epoch}: {answer}")
                    }
                    Err(error) => {
                        assert!(
                            matches!(fault, "changed-dll" | "removed-dll"),
                            "{fault}/{epoch}: {error:#}"
                        );
                        assert!(
                            error.to_string().contains("Import environment is stale")
                                || error
                                    .downcast_ref::<std::io::Error>()
                                    .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound),
                            "Real stale/missing input diagnostics must survive: {error:#}"
                        );
                    }
                }
                if epoch == 0 {
                    ws.dispatch("document/open", &json!({"path":path.join("Main.fs"),"text":format!("// current\n{source}"),"version":2})).unwrap();
                }
                if epoch == 1 {
                    assert!(ws.dispatch("navigation/definition", &json!({"path":path.join("Main.fs"),"line":4,"character":16,"documentVersion":1})).is_err());
                    let model = ws.model.clone();
                    drop(ws);
                    ws = Workspace::open(&json!({"root":path})).unwrap();
                    ws.ensure_model().unwrap();
                    ws.model = model;
                    ws.builtin_path = Some(environment_path.clone());
                }
            }
            drop(ws);
            fs::remove_dir_all(path).unwrap();
        }
    }

    #[test]
    fn document_metadata_project_edges_raw_build_metadata_cannot_expose_owner() {
        for reference in [
            "<ProjectReference Include=\"Owner.fsproj\" ReferenceOutputAssembly=\"false\"/>",
            "<ProjectReference Include=\"Owner.fsproj\"><ReferenceOutputAssembly>false</ReferenceOutputAssembly></ProjectReference>",
            "<ProjectReference Include=\"Owner.fsproj\" ReferenceOutputAssembly=\"$(IncludeOwner)\"/>",
        ] {
            let (path, mut ws) = workspace("module Consumer\nlet read (value:global.Imported.Tag) = value\n");
            let owner = path.join("Owner.fs");
            fs::write(&owner, "module Imported\ntype Tag = Tag of int\n").unwrap();
            fs::write(path.join("Owner.fsproj"), "<Project><ItemGroup><Compile Include=\"Owner.fs\"/></ItemGroup></Project>").unwrap();
            fs::write(path.join("Main.fsproj"), format!("<Project><ItemGroup>{reference}<Compile Include=\"Main.fs\"/></ItemGroup></Project>")).unwrap();
            ws.dispatch("workspace/index", &json!({})).unwrap();
            let answer = query(&mut ws, &path, "navigation/definition", 1, 33);
            let forbidden = json!([{"uri":project::uri(owner.to_str().unwrap()),"range":{"start":{"line":1,"character":5},"end":{"line":1,"character":8}}}]);
            assert!(!(answer["completeness"] == "exact" && answer["locations"] == forbidden), "Unevaluated project-reference metadata cannot establish source visibility: {reference}: {answer}");
            drop(ws);
            fs::remove_dir_all(path).unwrap();
        }
    }

    #[test]
    fn document_metadata_project_edges_build_only_owner_is_not_visible() {
        let (path, mut ws) =
            workspace("module Consumer\nlet read (value:global.Imported.Tag) = value\n");
        let owner = path.join("Owner.fs");
        fs::write(&owner, "module Imported\ntype Tag = Tag of int\n").unwrap();
        fs::write(
            path.join("Owner.fsproj"),
            "<Project><ItemGroup><Compile Include=\"Owner.fs\"/></ItemGroup></Project>",
        )
        .unwrap();
        fs::write(path.join("Main.fsproj"), "<Project><ItemGroup><ProjectReference Include=\"Owner.fsproj\" ReferenceOutputAssembly=\"false\"/><Compile Include=\"Main.fs\"/></ItemGroup></Project>").unwrap();
        certify_type_names(
            &path,
            &mut ws,
            json!({"Tag":[{"sourceFullName":"Imported.Tag","genericArity":0,"identity":{"fullName":"Imported.Tag","assemblyPath":path.join("Certificate.dll"),"assemblyName":"Certificate"},"isNominal":true}]}),
        );
        ws.model.origin = project::ModelOrigin::Evaluated;
        ws.model.assembly_ownership_version = Some(1);
        ws.model.exact = true;
        for project in &mut ws.model.projects {
            project.exact = true;
            project.source_assembly_paths = vec![std::path::Path::new(&project.path)
                .with_extension("dll")
                .to_string_lossy()
                .into_owned()];
            project.assembly_references = project
                .reference_bindings
                .iter()
                .map(|b| b["path"].as_str().unwrap().to_owned())
                .collect();
            project.compiler_args = project
                .assembly_references
                .iter()
                .map(|p| format!("-r:{p}"))
                .collect();
            if project.path.ends_with("/Main.fsproj") {
                project.project_reference_bindings = vec![project::ProjectReferenceBinding {
                    reference_output_assembly: Some(true),
                    project_path: path.join("Owner.fsproj").to_string_lossy().into_owned(),
                    assembly_paths: vec![],
                }];
            }
        }
        let forbidden = json!([{"uri":project::uri(owner.to_str().unwrap()),"range":{"start":{"line":1,"character":5},"end":{"line":1,"character":8}}}]);
        let environment = ws.builtin_path.clone();
        let base = ws.model.clone();
        let caller_path = path.join("Main.fsproj").to_string_lossy().into_owned();
        for provenance in [
            "unknown",
            "selected-empty",
            "excluded",
            "omitted",
            "excluded-with-image",
            "legacy",
            "legacy-omitted-evaluation",
        ] {
            ws.model = base.clone();
            let caller = ws
                .model
                .projects
                .iter_mut()
                .find(|p| p.path == caller_path)
                .unwrap();
            match provenance {
                "unknown" => caller.project_reference_bindings[0].reference_output_assembly = None,
                "excluded" => {
                    caller.project_reference_bindings[0].reference_output_assembly = Some(false)
                }
                "omitted" => caller.project_reference_bindings.clear(),
                "excluded-with-image" => {
                    caller.project_reference_bindings[0].reference_output_assembly = Some(false);
                    caller.project_reference_bindings[0]
                        .assembly_paths
                        .push(path.join("Owner.dll").to_string_lossy().into_owned());
                }
                _ => {}
            }
            if provenance == "legacy" {
                ws.model.assembly_ownership_version = None;
            }
            if provenance == "legacy-omitted-evaluation" {
                use sha2::{Digest, Sha256};
                let mut value = serde_json::to_value(&ws.model).unwrap();
                value
                    .as_object_mut()
                    .unwrap()
                    .remove("assemblyOwnershipVersion");
                value["completeness"] = json!("exact");
                value["inputHashes"] = json!(ws.model.projects.iter().map(|p| json!({"path":p.path,"sha256":format!("{:x}", Sha256::digest(fs::read(&p.path).unwrap()))})).collect::<Vec<_>>());
                for project in value["projects"].as_array_mut().unwrap() {
                    project.as_object_mut().unwrap().remove("evaluation");
                    project["membershipReusable"] = json!(true);
                    project["environmentCertificate"] =
                        crate::project::environment::empty_certificate();
                    project["sourceMembership"] = json!([]);
                }
                ws.model = project::Model::from_evaluated(path.to_str().unwrap(), &value).unwrap();
            }
            if provenance == "excluded" {
                assert_eq!(
                    ws.model.source_project_closure(&caller_path).unwrap().len(),
                    1
                );
                assert!(ws.model.assembly_ownership_complete());
                assert!(ws
                    .model
                    .source_instance_project(owner.to_str().unwrap(), Some(&caller_path))
                    .is_none());
            } else if !provenance.starts_with("legacy") {
                assert!(ws.model.source_project_closure(&caller_path).is_none());
            }
            ws.refresh_context().unwrap();
            ws.refresh_snapshot().unwrap();
            for state in ["clean", "dirty", "restart"] {
                let line = if state == "dirty" {
                    ws.dispatch("document/open", &json!({"path":path.join("Main.fs"),"text":"// current\nmodule Consumer\nlet read (value:global.Imported.Tag) = value\n","version":2})).unwrap();
                    2
                } else {
                    1
                };
                if state == "restart" {
                    let model = ws.model.clone();
                    drop(ws);
                    ws = Workspace::open(&json!({"root":path})).unwrap();
                    ws.ensure_model().unwrap();
                    ws.model = model;
                    ws.builtin_path = environment.clone();
                }
                let answer = query(&mut ws, &path, "navigation/definition", line, 33);
                assert!(!(answer["completeness"] == "exact" && answer["locations"] == forbidden), "Build-only Owner.fs is not in the compiler reference domain ({provenance}/{state}): {answer}");
                if state == "dirty" {
                    assert!(ws.dispatch("navigation/definition", &json!({"path":path.join("Main.fs"),"line":line,"character":33,"documentVersion":1})).is_err());
                }
            }
        }
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn document_metadata_project_edges_preserve_selected_source_owner() {
        for reverse in [false, true] {
            let (path, mut ws) =
                workspace("module Consumer\nlet read (value: global.Imported.Tag) = value\n");
            let shared = path.join("Shared.fs");
            fs::write(&shared, "module Imported\ntype Tag = Tag of int\n").unwrap();
            fs::write(
                path.join("Owner.fsproj"),
                "<Project><ItemGroup><Compile Include=\"Shared.fs\"/></ItemGroup></Project>",
            )
            .unwrap();
            fs::write(path.join("Metadata.csproj"), "<Project/>").unwrap();
            let references = if reverse {
                ["Metadata.csproj", "Owner.fsproj"]
            } else {
                ["Owner.fsproj", "Metadata.csproj"]
            };
            let references = references
                .iter()
                .map(|name| format!("<ProjectReference Include=\"{name}\"/>"))
                .collect::<String>();
            fs::write(path.join("Main.fsproj"), format!("<Project><ItemGroup>{references}<Compile Include=\"Main.fs\"/></ItemGroup></Project>")).unwrap();
            certify_type_names(&path, &mut ws, json!({}));
            ws.model.origin = project::ModelOrigin::Evaluated;
            ws.model.assembly_ownership_version = Some(1);
            for project in &mut ws.model.projects {
                project.source_assembly_paths = vec![std::path::Path::new(&project.path)
                    .with_extension("dll")
                    .to_string_lossy()
                    .into_owned()];
                project.assembly_references = project
                    .reference_bindings
                    .iter()
                    .map(|b| b["path"].as_str().unwrap().to_string())
                    .collect();
                project.compiler_args = project
                    .assembly_references
                    .iter()
                    .map(|p| format!("-r:{p}"))
                    .collect();
                if project.path.ends_with("/Main.fsproj") {
                    let owner_image = path.join("Owner.dll").to_string_lossy().into_owned();
                    project.assembly_references.push(owner_image.clone());
                    project.compiler_args.push(format!("-r:{owner_image}"));
                    project
                        .reference_bindings
                        .push(json!({"path":owner_image,"isWorkspace":true}));
                    project
                        .workspace_assembly_references
                        .push(owner_image.clone());
                    project.project_reference_bindings = vec![
                        project::ProjectReferenceBinding {
                            reference_output_assembly: Some(true),
                            project_path: path
                                .join("Metadata.csproj")
                                .to_string_lossy()
                                .into_owned(),
                            assembly_paths: vec![path
                                .join("Certificate.dll")
                                .to_string_lossy()
                                .into_owned()],
                        },
                        project::ProjectReferenceBinding {
                            reference_output_assembly: Some(true),
                            project_path: path.join("Owner.fsproj").to_string_lossy().into_owned(),
                            assembly_paths: vec![owner_image],
                        },
                    ];
                }
            }
            let answer = query(&mut ws, &path, "navigation/definition", 1, 33);
            assert_eq!(answer["completeness"], "exact", "{answer}");
            assert_eq!(
                answer["locations"],
                json!([{"uri":project::uri(shared.to_str().unwrap()),"range":{"start":{"line":1,"character":5},"end":{"line":1,"character":8}}}])
            );
            let caller = path.join("Main.fsproj").to_string_lossy().into_owned();
            ws.model
                .projects
                .iter_mut()
                .find(|p| p.path == caller)
                .unwrap()
                .references
                .push(path.join("Missing.fsproj").to_string_lossy().into_owned());
            assert!(
                ws.model
                    .source_instance_project(shared.to_str().unwrap(), Some(&caller))
                    .is_none(),
                "An omitted F# owner graph must still refuse selection"
            );
            drop(ws);
            fs::remove_dir_all(path).unwrap();
        }
    }

    #[test]
    fn document_metadata_project_edges_raw_transitive_property_is_not_visibility() {
        raw_transitive_reference_control("<PropertyGroup><DisableTransitiveProjectReferences>true</DisableTransitiveProjectReferences></PropertyGroup>");
    }

    #[test]
    fn document_metadata_project_edges_raw_ambient_transitive_property_is_not_visibility() {
        if std::env::var_os("FN_TEST_RAW_REFERENCE_CHILD").is_some() {
            raw_transitive_reference_control("");
            return;
        }
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "typeflow::tests::document_metadata_project_edges_raw_ambient_transitive_property_is_not_visibility", "--nocapture"])
            .env("FN_TEST_RAW_REFERENCE_CHILD", "1")
            .env("DisableTransitiveProjectReferences", "true")
            .status().unwrap();
        assert!(
            status.success(),
            "Ambient reference-property control failed in its isolated process"
        );
    }

    fn raw_transitive_reference_control(properties: &str) {
        let (path, mut ws) =
            workspace("module Consumer\nlet read (value:global.Imported.Tag) = value\n");
        fs::write(
            path.join("C.fs"),
            "module Imported\ntype Tag = Tag of int\n",
        )
        .unwrap();
        fs::write(path.join("B.fs"), "module B\nlet identity value = value\n").unwrap();
        fs::write(
            path.join("C.fsproj"),
            "<Project><ItemGroup><Compile Include=\"C.fs\"/></ItemGroup></Project>",
        )
        .unwrap();
        fs::write(path.join("B.fsproj"), "<Project><ItemGroup><ProjectReference Include=\"C.fsproj\"/><Compile Include=\"B.fs\"/></ItemGroup></Project>").unwrap();
        fs::write(path.join("Main.fsproj"), format!("<Project>{properties}<ItemGroup><ProjectReference Include=\"B.fsproj\"/><Compile Include=\"Main.fs\"/><Reference Include=\"External\"/></ItemGroup></Project>")).unwrap();
        fs::write(
            path.join("External.cs"),
            "namespace Imported;\npublic class Tag {}\n",
        )
        .unwrap();
        ws.dispatch("workspace/index", &json!({})).unwrap();
        let answer = query(&mut ws, &path, "navigation/definition", 1, 33);
        let forbidden = json!([{"uri":project::uri(path.join("C.fs").to_str().unwrap()),"range":{"start":{"line":1,"character":5},"end":{"line":1,"character":8}}}]);
        assert!(!(answer["completeness"] == "exact" && answer["locations"] == forbidden), "Raw project parsing has no compiler-visible transitive reference certificate: {answer}");
        ws.dispatch("document/open", &json!({"path":path.join("Main.fs"),"text":"module Consumer\nlet read (value:global.Imported.Tag) = value\n","version":1})).unwrap();
        let local = ws
            .dispatch(
                "navigation/definition",
                &json!({"path":path.join("Main.fs"),"line":1,"character":39,"documentVersion":1}),
            )
            .unwrap();
        let declaration = json!({"uri":project::uri(path.join("Main.fs").to_str().unwrap()),"range":{"start":{"line":1,"character":10},"end":{"line":1,"character":15}}});
        assert_eq!(
            local["completeness"], "exact",
            "Closed local binder remains usable: {local}"
        );
        assert_eq!(local["locations"], json!([declaration]));
        let references = ws.dispatch("navigation/references", &json!({"path":path.join("Main.fs"),"line":1,"character":39,"documentVersion":1,"includeDeclaration":true})).unwrap();
        assert_ne!(
            references["completeness"], "exact",
            "Public parameter signature domain is still unknown: {references}"
        );
        assert_eq!(
            references["locations"],
            json!([declaration,{"uri":project::uri(path.join("Main.fs").to_str().unwrap()),"range":{"start":{"line":1,"character":39},"end":{"line":1,"character":44}}}])
        );
        ws.dispatch("document/change", &json!({"path":path.join("Main.fs"),"version":2,"text":"module Consumer\nlet read (value:global.Imported.Tag) = value\nlet localRead input =\n    let local = input\n    local\n"})).unwrap();
        let local_references = ws.dispatch("navigation/references", &json!({"path":path.join("Main.fs"),"line":4,"character":5,"documentVersion":2,"includeDeclaration":true})).unwrap();
        assert_eq!(
            local_references["completeness"], "exact",
            "Closed local references need no compiler reference graph: {local_references}"
        );
        assert_eq!(
            local_references["locations"],
            json!([
                {"uri":project::uri(path.join("Main.fs").to_str().unwrap()),"range":{"start":{"line":3,"character":8},"end":{"line":3,"character":13}}},
                {"uri":project::uri(path.join("Main.fs").to_str().unwrap()),"range":{"start":{"line":4,"character":4},"end":{"line":4,"character":9}}}
            ])
        );
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn document_metadata_project_edges_transitive_owner_needs_callers_selected_image() {
        for root_selects_c in [false, true] {
            let source = "module Consumer\nlet read (value:global.Imported.Tag) = value\n";
            let (path, mut ws) = workspace(source);
            let target = path.join("C.fs");
            fs::write(&target, "module Imported\ntype Tag = Tag of int\n").unwrap();
            fs::write(
                path.join("B.fs"),
                "module B\nlet read (value:global.Imported.Tag) = value\n",
            )
            .unwrap();
            fs::write(
                path.join("C.fsproj"),
                "<Project><ItemGroup><Compile Include=\"C.fs\"/></ItemGroup></Project>",
            )
            .unwrap();
            fs::write(path.join("B.fsproj"), "<Project><ItemGroup><ProjectReference Include=\"C.fsproj\"/><Compile Include=\"B.fs\"/></ItemGroup></Project>").unwrap();
            fs::write(path.join("Main.fsproj"), "<Project><ItemGroup><ProjectReference Include=\"B.fsproj\"/><Compile Include=\"Main.fs\"/></ItemGroup></Project>").unwrap();
            let names = if root_selects_c {
                json!({})
            } else {
                json!({"Tag":[{"sourceFullName":"Imported.Tag","genericArity":0,"identity":{"fullName":"Imported.Tag","assemblyPath":path.join("Certificate.dll"),"assemblyName":"Certificate"},"isNominal":true}]})
            };
            certify_type_names(&path, &mut ws, names);
            ws.model.origin = project::ModelOrigin::Evaluated;
            ws.model.assembly_ownership_version = Some(1);
            for project in &mut ws.model.projects {
                project.source_assembly_paths = vec![std::path::Path::new(&project.path)
                    .with_extension("dll")
                    .to_string_lossy()
                    .into_owned()];
                for reference in &project.references {
                    let image = std::path::Path::new(reference)
                        .with_extension("dll")
                        .to_string_lossy()
                        .into_owned();
                    project
                        .reference_bindings
                        .push(json!({"path":image,"isWorkspace":true}));
                    project.workspace_assembly_references.push(image.clone());
                    project
                        .project_reference_bindings
                        .push(project::ProjectReferenceBinding {
                            project_path: reference.clone(),
                            assembly_paths: vec![image],
                            reference_output_assembly: Some(true),
                        });
                }
                if root_selects_c && project.path.ends_with("/Main.fsproj") {
                    let image = path.join("C.dll").to_string_lossy().into_owned();
                    project
                        .reference_bindings
                        .push(json!({"path":image,"isWorkspace":true}));
                    project.workspace_assembly_references.push(image);
                }
                project.assembly_references = project
                    .reference_bindings
                    .iter()
                    .map(|b| b["path"].as_str().unwrap().to_owned())
                    .collect();
                project.compiler_args = project
                    .assembly_references
                    .iter()
                    .map(|p| format!("-r:{p}"))
                    .collect();
            }
            let expected = json!([{"uri":project::uri(target.to_str().unwrap()),"range":{"start":{"line":1,"character":5},"end":{"line":1,"character":8}}}]);
            let environment = ws.builtin_path.clone();
            ws.refresh_context().unwrap();
            ws.refresh_snapshot().unwrap();
            for state in ["clean", "dirty", "restart"] {
                if state == "dirty" {
                    ws.dispatch("document/open", &json!({"path":path.join("Main.fs"),"text":format!("// current\n{source}"),"version":2})).unwrap();
                }
                if state == "restart" {
                    let model = ws.model.clone();
                    drop(ws);
                    ws = Workspace::open(&json!({"root":path})).unwrap();
                    ws.ensure_model().unwrap();
                    ws.model = model;
                    ws.builtin_path = environment.clone();
                    ws.refresh_context().unwrap();
                    ws.refresh_snapshot().unwrap();
                }
                let line = if state == "dirty" { 2 } else { 1 };
                let answer = query(&mut ws, &path, "navigation/definition", line, 33);
                if root_selects_c {
                    assert_eq!(answer["completeness"], "exact", "{state}: {answer}");
                    assert_eq!(answer["locations"], expected);
                    let owner_answer = ws
                        .dispatch(
                            "navigation/definition",
                            &json!({"path":path.join("B.fs"),"line":1,"character":33}),
                        )
                        .unwrap();
                    assert_eq!(owner_answer["completeness"], "exact", "{owner_answer}");
                    assert_eq!(owner_answer["locations"], expected);
                } else {
                    assert!(
                        !(answer["completeness"] == "exact" && answer["locations"] == expected),
                        "B references C, but caller does not select C.dll ({state}): {answer}"
                    );
                }
                if state == "dirty" {
                    assert!(ws.dispatch("navigation/definition", &json!({"path":path.join("Main.fs"),"line":line,"character":33,"documentVersion":1})).is_err());
                }
            }
            assert!(
                ws.model
                    .source_instance_project(
                        target.to_str().unwrap(),
                        Some(path.join("B.fsproj").to_str().unwrap())
                    )
                    .is_some(),
                "B's own compiler context includes C"
            );
            drop(ws);
            fs::remove_dir_all(path).unwrap();
        }
    }

    #[test]
    fn document_linked_nominal_owner_requires_a_selected_project_instance() {
        for owners in [vec!["A"], vec!["B"], vec!["A", "B"]] {
            let (path, mut ws) =
                workspace("module Consumer\nlet useTag (x: global.Imported.Tag) = x\n");
            let shared = path.join("Shared.fs");
            fs::write(&shared, "module Imported\n#if FIRST\ntype Tag = First of int\n#else\ntype Tag = Second of int\n#endif\n").unwrap();
            for name in ["A", "B"] {
                fs::write(
                    path.join(format!("{name}.fsproj")),
                    "<Project><ItemGroup><Compile Include=\"Shared.fs\"/></ItemGroup></Project>",
                )
                .unwrap();
            }
            let references = owners
                .iter()
                .map(|name| format!("<ProjectReference Include=\"{name}.fsproj\"/>"))
                .collect::<String>();
            fs::write(path.join("Main.fsproj"), format!("<Project><ItemGroup>{references}<Compile Include=\"Main.fs\"/></ItemGroup></Project>")).unwrap();
            certify_type_names(&path, &mut ws, json!({}));
            ws.model.origin = project::ModelOrigin::Evaluated;
            ws.model.assembly_ownership_version = Some(1);
            for project in &mut ws.model.projects {
                project.compiler_args = vec!["--target:library".into()];
                project.source_assembly_paths = vec![std::path::Path::new(&project.path)
                    .with_extension("dll")
                    .to_string_lossy()
                    .into_owned()];
                for reference in &project.references {
                    let image = std::path::Path::new(reference)
                        .with_extension("dll")
                        .to_string_lossy()
                        .into_owned();
                    assert!(
                        !std::path::Path::new(&image).exists(),
                        "Selected source ownership needs no build output"
                    );
                    project
                        .reference_bindings
                        .push(json!({"path":image,"isWorkspace":true}));
                    project.workspace_assembly_references.push(image.clone());
                    project
                        .project_reference_bindings
                        .push(project::ProjectReferenceBinding {
                            project_path: reference.clone(),
                            assembly_paths: vec![image],
                            reference_output_assembly: Some(true),
                        });
                }
                project.assembly_references = project
                    .reference_bindings
                    .iter()
                    .map(|b| b["path"].as_str().unwrap().to_owned())
                    .collect();
                project.compiler_args.extend(
                    project
                        .assembly_references
                        .iter()
                        .map(|p| format!("-r:{p}")),
                );
                if project.path.ends_with("/A.fsproj") {
                    project.compiler_args.push("--define:FIRST".into());
                }
            }
            let result = ws.dispatch(
                "navigation/definition",
                &json!({"path":path.join("Main.fs"),"line":1,"character":31}),
            );
            let answer = result.unwrap_or_else(|error| panic!("{owners:?}: missing project instance must be labelled incomplete, not a request error: {error}"));
            if owners.len() == 1 {
                let line = if owners[0] == "A" { 2 } else { 4 };
                assert_eq!(answer["completeness"], "exact", "{owners:?}: {answer}");
                assert_eq!(
                    answer["locations"],
                    json!([{"uri":project::uri(shared.to_str().unwrap()),"range":{"start":{"line":line,"character":5},"end":{"line":line,"character":8}}}])
                );
            } else {
                assert_ne!(answer["completeness"], "exact", "{answer}");
                assert!(
                    answer["reason"]
                        .as_str()
                        .is_some_and(|reason| reason.contains("project context")),
                    "{answer}"
                );
                let references = ws.dispatch("navigation/references", &json!({"path":path.join("Main.fs"),"line":1,"character":31,"includeDeclaration":true})).expect("an ambiguous reference domain is incomplete, not a request error");
                assert_ne!(references["completeness"], "exact", "{references}");
            }
            drop(ws);
            fs::remove_dir_all(path).unwrap();
        }
    }
    #[test]
    fn document_crossfile_nominal_heads_share_the_declaration_namespace() {
        let declarations = "module Imported\ntype RecordHead = { Value:int }\ntype UnionHead = UnionHead of int\ntype EnumHead = | Zero = 0 | One = 1\ntype ClassHead() = class end\ntype InterfaceHead = abstract Get: unit -> int\ntype GenericHead<'a> = GenericHead of 'a\ntype AliasHead = RecordHead\n";
        let cases = [
            ("RecordHead", "RecordHead", 1, 15),
            ("UnionHead", "UnionHead", 2, 14),
            ("EnumHead", "EnumHead", 3, 13),
            ("ClassHead", "ClassHead", 4, 14),
            ("InterfaceHead", "InterfaceHead", 5, 18),
            ("GenericHead", "GenericHead<int>", 6, 16),
            ("AliasHead", "AliasHead", 7, 14),
        ];
        let mut source = "module Consumer\nopen Imported\n".to_owned();
        for (index, (_, annotation, _, _)) in cases.iter().enumerate() {
            source.push_str(&format!("let use{index} (x: {annotation}) = x\n"));
        }
        let (path, mut ws) = workspace(&source);
        let imported = path.join("Imported.fs");
        fs::write(&imported, declarations).unwrap();
        let project = path.join("Main.fsproj");
        fs::write(
            &project,
            fs::read_to_string(&project).unwrap().replace(
                "<Compile Include=",
                "<Compile Include=\"Imported.fs\"/><Compile Include=",
            ),
        )
        .unwrap();
        certify_type_names(&path, &mut ws, json!({}));
        let mut failures = Vec::new();
        for shift in 0..=1 {
            // An acknowledged dependency edit replaces identities and ranges in
            // both operations, including the complete reference domain.
            if shift == 1 {
                ws.dispatch("document/open", &json!({"path":imported,"version":1,"text":format!("// shifted dependency\n{declarations}")})).unwrap();
            }
            for (index, (name, _, line, end)) in cases.iter().enumerate() {
                let answer = query(&mut ws, &path, "navigation/definition", index + 2, 13);
                let target = json!([{"uri":project::uri(imported.to_str().unwrap()),"range":{"start":{"line":line+shift,"character":5},"end":{"line":line+shift,"character":end}}}]);
                if answer["completeness"] != "exact" || answer["locations"] != target {
                    failures.push(format!("{name}: {answer}"));
                }
                // The complete fixture domain is the two ordered source files.
                // Case constructors share spelling with some types but not identity.
                let references = ws.dispatch("navigation/references", &json!({"path":path.join("Main.fs"),"line":index+2,"character":13,"includeDeclaration":true})).unwrap();
                let mut expected = target.as_array().unwrap().clone();
                expected.push(json!({"uri":project::uri(path.join("Main.fs").to_str().unwrap()),"range":{"start":{"line":index+2,"character":13},"end":{"line":index+2,"character":13+name.len()}}}));
                if *name == "RecordHead" {
                    expected.push(json!({"uri":project::uri(imported.to_str().unwrap()),"range":{"start":{"line":7+shift,"character":17},"end":{"line":7+shift,"character":27}}}));
                }
                expected.sort_by_key(|location| location.to_string());
                if references["completeness"] != "exact"
                    || references["locations"] != json!(expected)
                {
                    failures.push(format!("references {name}: {references}"));
                }
            }
        }
        drop(ws);
        fs::remove_dir_all(path).unwrap();
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }
    #[test]
    fn document_recursive_container_nominal_head_has_explicit_identity() {
        let source = "module Consumer\nlet consume (x: global.Imported.TokenId) = x\n";
        let (path, mut ws) = workspace(source);
        let imported = path.join("Imported.fs");
        fs::write(&imported, "module rec Imported\ntype TokenId = TokenId of int\nlet forward = later\nlet later = 1\n").unwrap();
        let project = path.join("Main.fsproj");
        fs::write(
            &project,
            fs::read_to_string(&project).unwrap().replace(
                "<Compile Include=",
                "<Compile Include=\"Imported.fs\"/><Compile Include=",
            ),
        )
        .unwrap();
        certify_type_names(&path, &mut ws, json!({}));
        let answer = query(&mut ws, &path, "navigation/definition", 1, 32);
        assert_eq!(answer["completeness"], "exact", "{answer}");
        assert_eq!(
            answer["locations"],
            json!([{"uri":project::uri(imported.to_str().unwrap()),"range":{"start":{"line":1,"character":5},"end":{"line":1,"character":12}}}])
        );
        // Nominal declaration identity alone does not certify forward value
        // bindings or a complete public reference domain in this container.
        let references = query(&mut ws, &path, "navigation/references", 1, 32);
        assert_ne!(references["completeness"], "exact", "{references}");
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn document_nominal_import_precedence_owner_and_signature_visibility() {
        let source = "module Consumer\nopen First\nopen Second\nlet latest (x: Tag) = x\nlet first (x: global.First.Tag) = x\nlet second (x: global.Second.Tag) = x\n";
        let (path, mut ws) = workspace(source);
        let first = path.join("First.fs");
        let second = path.join("Second.fs");
        fs::write(&first, "module First\ntype Tag = Tag of int\n").unwrap();
        fs::write(&second, "module Second\ntype Tag = Tag of int\n").unwrap();
        let project = path.join("Main.fsproj");
        fs::write(
            &project,
            fs::read_to_string(&project).unwrap().replace(
                "<Compile Include=",
                "<Compile Include=\"First.fs\"/><Compile Include=\"Second.fs\"/><Compile Include=",
            ),
        )
        .unwrap();
        certify_type_names(&path, &mut ws, json!({}));
        for (line, character, target) in [(3, 15, &second), (4, 27, &first), (5, 29, &second)] {
            assert_eq!(
                &source.lines().nth(line).unwrap()[character..character + 3],
                "Tag"
            );
            let answer = query(&mut ws, &path, "navigation/definition", line, character);
            assert_eq!(answer["completeness"], "exact", "{answer}");
            assert_eq!(
                answer["locations"],
                json!([{"uri":project::uri(target.to_str().unwrap()),"range":{"start":{"line":1,"character":5},"end":{"line":1,"character":8}}}])
            );
        }
        ws.dispatch("document/open", &json!({"path":second,"version":1,"text":"module Second\ntype Tag = Tag of int\ntype Tag = Tag of string\n"})).unwrap();
        let ambiguous = query(&mut ws, &path, "navigation/definition", 3, 15);
        assert_ne!(ambiguous["completeness"], "exact", "{ambiguous}");
        drop(ws);
        fs::remove_dir_all(path).unwrap();

        let (path, mut ws) =
            workspace("module Consumer\nlet hidden (x: global.First.Hidden) = x\n");
        fs::write(
            path.join("First.fs"),
            "module First\ntype Hidden = Hidden of int\nlet visible = 1\n",
        )
        .unwrap();
        fs::write(path.join("First.fsi"), "module First\nval visible: int\n").unwrap();
        let project = path.join("Main.fsproj");
        fs::write(
            &project,
            fs::read_to_string(&project).unwrap().replace(
                "<Compile Include=",
                "<Compile Include=\"First.fsi\"/><Compile Include=\"First.fs\"/><Compile Include=",
            ),
        )
        .unwrap();
        certify_type_names(&path, &mut ws, json!({}));
        let hidden = query(&mut ws, &path, "navigation/definition", 1, 28);
        assert_ne!(
            hidden["completeness"], "exact",
            "An implementation declaration omitted from its signature is not exported: {hidden}"
        );
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn document_nominal_heads_preserve_arity_accessibility_and_compile_order() {
        let source = "module Consumer\nlet hidden (x: global.Imported.HiddenHead) = x\nlet wrongArity (x: global.Imported.GenericHead) = x\nlet tooEarly (x: global.Later.LaterHead) = x\n";
        let (path, mut ws) = workspace(source);
        fs::write(path.join("Imported.fs"), "module Imported\ntype private HiddenHead = HiddenHead of int\ntype GenericHead<'a> = GenericHead of 'a\n").unwrap();
        fs::write(
            path.join("Later.fs"),
            "module Later\ntype LaterHead = LaterHead of int\n",
        )
        .unwrap();
        let project = path.join("Main.fsproj");
        fs::write(&project, fs::read_to_string(&project).unwrap().replace(
            "<Compile Include=\"Main.fs\"/>", "<Compile Include=\"Imported.fs\"/><Compile Include=\"Main.fs\"/><Compile Include=\"Later.fs\"/>"
        )).unwrap();
        certify_type_names(&path, &mut ws, json!({}));
        for (line, column) in [(1, 31), (2, 35), (3, 32)] {
            let answer = query(&mut ws, &path, "navigation/definition", line, column);
            assert_ne!(answer["completeness"], "exact", "{answer}");
        }
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn document_scoped_provider_inventory_keeps_unknown_imports_distinct_from_source_identity() {
        let source="module M\nmodule Types =\n    type Item = { Value:int }\nopen Types\nopen External\nlet useItem (x: Item) = x\nlet qualified (x:global.M.Types.Item) = x\n";
        let (path, mut ws) = workspace(source);
        certify_type_names(&path, &mut ws, json!({}));
        let inventory = ws.builtin_path.as_ref().unwrap();
        let mut env: Value = serde_json::from_slice(&fs::read(inventory).unwrap()).unwrap();
        env["schemaVersion"] = json!(3);
        env["environmentCoverageVersion"] = json!(1);
        env["certificateScope"] = json!("scoped-external-declaration-inventory-v1");
        env["completeness"] = json!("partial");
        env["typeNameInventory"] = json!("known-external-type-declarations");
        env["scopeNameInventory"] = json!("known-external-namespace-and-module-declarations");
        env["termNameInventory"] = json!("known-external-expression-bindings");
        env["referenceBindings"][0]["assemblyName"] = json!("Certificate");
        env["referenceBindings"][0]["isWorkspace"] = json!(false);
        env["unknownDomains"] = json!([{"assemblyIdentity":{"assemblyPath":path.join("Certificate.dll"),"assemblyName":"Certificate","fullName":"Certificate"},"reason":"type-provider","providerRoot":"External.Provider","observedNamespace":"External","coverage":{"namespaceExports":"unknown","autoOpenExports":"unknown","nestedTypes":"unknown","members":"unknown"}}]);
        fs::write(inventory, env.to_string()).unwrap();
        let unknown = query(&mut ws, &path, "navigation/definition", 5, 16);
        assert_ne!(unknown["completeness"], "exact");
        assert!(
            unknown["reason"].as_str().unwrap().contains("provider"),
            "Unknown provider exposure needs a specific diagnostic: {unknown}"
        );
        let positive = query(&mut ws, &path, "navigation/definition", 6, 32);
        assert_eq!(positive["completeness"], "exact", "{positive}");
        assert_eq!(
            positive["locations"],
            json!([{"uri":project::uri(path.join("Main.fs").to_str().unwrap()),"range":{"start":{"line":2,"character":9},"end":{"line":2,"character":13}}}])
        );
        let references = query(&mut ws, &path, "navigation/references", 6, 32);
        assert_ne!(
            references["completeness"], "exact",
            "source identity does not close public references"
        );
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    fn certify_type_environment(path: &PathBuf, ws: &mut Workspace, names: Value, types: Value) {
        use sha2::{Digest, Sha256};
        ws.ensure_model().unwrap();
        let assembly = path.join("Certificate.dll");
        fs::write(&assembly, b"closed fixture reference domain").unwrap();
        for project in &mut ws.model.projects {
            project.evaluation = "design-time-fsc-arguments".into();
            project.assembly_references = vec![assembly.to_string_lossy().into_owned()];
            project
                .compiler_args
                .retain(|arg| !arg.starts_with("-r:") && !arg.starts_with("--reference:"));
            project
                .compiler_args
                .push(format!("-r:{}", assembly.display()));
            project.reference_bindings =
                vec![json!({"path":assembly,"identity":"Certificate","isWorkspace":false})];
        }
        let environment = path.join("type-inventory.json");
        fs::write(&environment,crate::certified_metadata_fixture(json!({"schemaVersion":1,"factsVersion":2,"kind":"builtin-environment","completeness":"exact","typeNameInventory":"all-external-type-declarations","scopeNameInventory":"all-external-namespace-and-module-declarations","termNameInventory":"all-external-expression-bindings","scopeNames":{},"termNames":{},"assemblyAutoOpens":[],"certificateScope":"selected-reference-declaration-inventory","inputHashes":[{"path":assembly,"sha256":format!("{:x}",Sha256::digest(fs::read(&assembly).unwrap()))}],"referenceBindings":[{"path":assembly,"identity":"Certificate"}],"workspaceAssemblies":[],"types":types,"patterns":{},"typeNames":names})).to_string()).unwrap();
        ws.builtin_path = Some(environment.to_string_lossy().into_owned());
    }
    #[test]
    fn unqualified_application_requires_a_unique_source_function_and_captured_open() {
        let (path, mut ws) = workspace("namespace Domains.Consumer\nopen Domains.Earlier\nopen System.Runtime.Serialization\nmodule Uses =\n    let caller v = probe v\n");
        let values = path.join("Earlier.fs");
        let base = "namespace Domains\nmodule Earlier =\n    let probe v = v+1\n";
        fs::write(&values, base).unwrap();
        let project = path.join("Main.fsproj");
        fs::write(
            &project,
            fs::read_to_string(&project).unwrap().replace(
                "<Compile Include=",
                "<Compile Include=\"Earlier.fs\"/><Compile Include=",
            ),
        )
        .unwrap();
        certify_type_names(&path, &mut ws, json!({}));
        let inventory = ws.builtin_path.as_ref().unwrap();
        let mut env: Value = serde_json::from_slice(&fs::read(inventory).unwrap()).unwrap();
        env["scopeNames"]["Serialization"] =
            json!([{"kind":"namespace","sourceFullName":"System.Runtime.Serialization"}]);
        fs::write(inventory, env.to_string()).unwrap();
        ws.model.projects[0].evaluation = "design-time-fsc-arguments".into();
        ws.model.projects[0]
            .compiler_args
            .extend(["Earlier.fs".into(), "Main.fs".into()]);
        ws.model.projects[0].membership_reusable = Some(true);
        for (version, competitor) in [(1, false), (2, true), (3, false)] {
            let source = if competitor {
                format!("{base}\nnamespace System.Runtime.Serialization\n[<AutoOpen>]\nmodule Hidden =\n    let probe x = x+7\n")
            } else {
                base.to_owned()
            };
            ws.dispatch(
                "document/change",
                &json!({"path":values,"version":version,"text":source}),
            )
            .unwrap();
            let answer = query(&mut ws, &path, "navigation/definition", 4, 19);
            if competitor {
                assert_eq!(answer["completeness"], "unavailable", "{answer}");
            } else {
                assert_eq!(answer["completeness"], "exact", "{answer}");
                assert_eq!(
                    answer["locations"][0]["range"]["start"],
                    json!({"line":2,"character":8})
                );
            }
        }
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn prepared_qualified_function_forwarder_preserves_local_equality() {
        let (path, mut ws) =
            workspace("module Example\nmodule A =\n    let g v=v\nlet caller x = A.g(x=x)\n");
        certify_type_names(&path, &mut ws, json!({}));
        let lhs = query(&mut ws, &path, "navigation/definition", 3, 19);
        assert_eq!(lhs["completeness"], "exact", "{lhs}");
        assert_eq!(
            lhs["locations"][0]["range"]["start"],
            json!({"line":3,"character":11})
        );
        let caller = query(&mut ws, &path, "navigation/references", 3, 11);
        assert_eq!(caller["completeness"], "exact", "{caller}");
        assert_eq!(caller["locations"].as_array().unwrap().len(), 2);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn prepared_single_argument_forwarder_identifies_the_static_parameter() {
        let (path, mut ws) = workspace(
            "module Example\ntype C = static member M(x:bool)=x\nlet caller x = C.M(x=x)\n",
        );
        certify_type_names(&path, &mut ws, json!({}));
        let lhs = query(&mut ws, &path, "navigation/definition", 2, 19);
        assert_eq!(lhs["completeness"], "exact", "{lhs}");
        assert_eq!(
            lhs["locations"][0]["range"]["start"],
            json!({"line":1,"character":25})
        );
        let caller = query(&mut ws, &path, "navigation/references", 2, 21);
        assert_eq!(caller["completeness"], "exact", "{caller}");
        assert_eq!(caller["locations"].as_array().unwrap().len(), 1);
        assert_eq!(
            caller["locations"][0]["range"]["start"],
            json!({"line":2,"character":21})
        );
        for (line, character) in [(1, 25), (1, 33), (2, 19)] {
            for include in [false, true] {
                let callee = ws
                    .dispatch(
                        "navigation/references",
                        &json!({
                            "path": path.join("Main.fs"), "line": line, "character": character,
                            "includeDeclaration": include
                        }),
                    )
                    .unwrap();
                assert_eq!(callee["completeness"], "exact", "{callee}");
                let mut starts = callee["locations"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|loc| {
                        let start = &loc["range"]["start"];
                        (
                            start["line"].as_u64().unwrap(),
                            start["character"].as_u64().unwrap(),
                        )
                    })
                    .collect::<Vec<_>>();
                starts.sort_unstable();
                let expected = if include {
                    vec![(1, 25), (1, 33), (2, 19)]
                } else {
                    vec![(1, 33), (2, 19)]
                };
                assert_eq!(starts, expected);
            }
        }
        let source = fs::read_to_string(path.join("Main.fs")).unwrap();
        // A second, positional call needs a separate proof. A cached clean
        // answer must not survive the new use of the method in this buffer.
        ws.dispatch("document/change", &json!({"path":path.join("Main.fs"),"text":format!("{source}let other = C.M(true)\n"),"version":1})).unwrap();
        let dirty = query(&mut ws, &path, "navigation/references", 2, 19);
        assert_eq!(dirty["completeness"], "unavailable", "{dirty}");
        assert_eq!(ws.index.counters.helper_starts, 0);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn record_projection_and_qualified_construction_have_distinct_reference_ranges() {
        let (path, mut ws) =
            workspace("module Main\ntype C={ P:int }\nlet run(c:C)=c.P\nlet made={ C.P=1 }\n");
        let refs = query(&mut ws, &path, "navigation/references", 1, 9);
        assert_eq!(refs["completeness"], "exact", "{refs}");
        let mut ranges: Vec<_> = refs["locations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| &l["range"])
            .collect();
        ranges.sort_by_key(|range| range["start"]["line"].as_u64());
        assert_eq!(
            ranges,
            vec![
                &json!({"start":{"line":2,"character":13},"end":{"line":2,"character":16}}),
                &json!({"start":{"line":3,"character":13},"end":{"line":3,"character":14}})
            ]
        );
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn annotated_receiver_fields_have_distinct_identities_and_dirty_refs() {
        let source="module Main\ntype Person = { Name: string }\ntype Company = { Name: string }\nlet read (x: Person) = x.Name\nlet other (x: Company) = x.Name\n";
        let (path, mut ws) = workspace(source);
        let field_col = source.lines().nth(3).unwrap().rfind("Name").unwrap();
        let def = query(&mut ws, &path, "navigation/definition", 3, field_col);
        assert_eq!(def["completeness"], "exact", "{def}");
        assert_eq!(def["locations"][0]["range"]["start"]["line"], 1);
        assert_eq!(
            ws.index.counters.files_parsed, 1,
            "Annotated same-file definition should parse only its target file"
        );
        let refs = query(&mut ws, &path, "navigation/references", 1, 16);
        assert_eq!(refs["completeness"], "exact", "{refs}");
        assert_eq!(refs["locations"].as_array().unwrap().len(), 1, "{refs}");
        assert_eq!(refs["locations"][0]["range"]["start"]["line"], 3);
        let edited = source.replace("read (x: Person)", "read (x: Company)");
        ws.dispatch(
            "document/change",
            &json!({"path":path.join("Main.fs"),"text":edited,"version":1}),
        )
        .unwrap();
        let def = query(
            &mut ws,
            &path,
            "navigation/definition",
            3,
            edited.lines().nth(3).unwrap().rfind("Name").unwrap(),
        );
        assert_eq!(def["completeness"], "exact", "{def}");
        assert_eq!(def["locations"][0]["range"]["start"]["line"], 2);
        let refs = query(&mut ws, &path, "navigation/references", 1, 16);
        assert_eq!(refs["completeness"], "exact", "{refs}");
        assert_eq!(refs["locations"].as_array().unwrap().len(), 0, "{refs}");
        let refs = query(&mut ws, &path, "navigation/references", 2, 17);
        assert_eq!(refs["completeness"], "exact", "{refs}");
        assert_eq!(refs["locations"].as_array().unwrap().len(), 2, "{refs}");
        assert_eq!(ws.index.counters.helper_starts, 0);
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn alias_update_qualified_construction_and_declared_return_proofs() {
        let source="module Main\ntype Person = { Name: string }\nlet original : Person = { Name = \"first\" }\nlet alias = original\nlet updated = { alias with Name = \"second\" }\nlet qualified = { Person.Name = \"third\" }\nlet make () : Person = original\nlet returned = make ()\nlet values = alias.Name, updated.Name, qualified.Name, returned.Name\n";
        let (path, mut ws) = workspace(source);
        let line = source.lines().nth(8).unwrap();
        for (column, _) in line.match_indices("Name") {
            let def = query(&mut ws, &path, "navigation/definition", 8, column);
            assert_eq!(def["completeness"], "exact", "column {column}: {def}");
            assert_eq!(def["locations"][0]["range"]["start"]["line"], 1);
        }
        let refs = query(&mut ws, &path, "navigation/references", 1, 16);
        assert_eq!(refs["completeness"], "exact", "{refs}");
        assert_eq!(refs["locations"].as_array().unwrap().len(), 7, "{refs}");
        assert_eq!(ws.index.counters.helper_starts, 0);
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn unique_source_field_does_not_guess_unknown_library_receiver() {
        let source="module Main\ntype Record = { Length: int }\nlet text = System.String.Empty\nlet value = text.Length\n";
        let (path, mut ws) = workspace(source);
        let def = query(&mut ws, &path, "navigation/definition", 3, 17);
        assert_eq!(def["completeness"], "unavailable", "{def}");
        let refs = query(&mut ws, &path, "navigation/references", 1, 16);
        assert_eq!(
            refs["completeness"], "unavailable",
            "Unknown Length receiver must prevent a complete answer: {refs}"
        );
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn function_return_constructor_labels_and_nested_fields_are_references() {
        let source="module Main\ntype Address = { City: string }\ntype Person = { Home: Address }\nlet make () : Person = { Home = { Address.City = \"x\" } }\nlet nested (person: Person) = person.Home.City\n";
        let (path, mut ws) = workspace(source);
        let def = query(
            &mut ws,
            &path,
            "navigation/definition",
            4,
            source.lines().nth(4).unwrap().rfind("City").unwrap(),
        );
        assert_eq!(def["completeness"], "exact", "{def}");
        assert_eq!(def["locations"][0]["range"]["start"]["line"], 1);
        let refs = query(&mut ws, &path, "navigation/references", 2, 16);
        assert_eq!(refs["completeness"], "exact", "{refs}");
        assert_eq!(refs["locations"].as_array().unwrap().len(), 2, "{refs}");
        let refs = query(&mut ws, &path, "navigation/references", 1, 17);
        assert_eq!(refs["completeness"], "exact", "{refs}");
        assert_eq!(refs["locations"].as_array().unwrap().len(), 2, "{refs}");
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn record_field_references_exclude_import_and_type_path_components() {
        let source = "module Main\nmodule Artifact =\n    type ArtifactEvent = Event of int\nopen Artifact\ntype Holder = { Artifact:int }\ntype Envelope = Wrapped of Artifact.ArtifactEvent\nlet read (holder:Holder) = holder.Artifact\nlet label (holder:Holder) = nameof holder.Artifact\n";
        let (path, mut ws) = workspace(source);
        let refs = ws.dispatch("navigation/references", &json!({"path":path.join("Main.fs"),"line":4,"character":16,"includeDeclaration":true,"traceReferences":true})).unwrap();
        assert_eq!(refs["completeness"], "exact", "{refs}");
        let mut lines = refs["locations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|location| location["range"]["start"]["line"].as_u64().unwrap())
            .collect::<Vec<_>>();
        lines.sort();
        assert_eq!(
            lines,
            [4, 6, 7],
            "Import/type namespaces exclude fields; nameof receiver remains a field use: {refs}"
        );
        let parsed = crate::treesitter::parse(source);
        for line in [4, 6, 7] {
            let token = parsed
                .tokens
                .iter()
                .position(|t| t.line == line && t.text == "Artifact")
                .unwrap();
            assert!(!Workspace::record_field_role_disjoint(&parsed, token));
        }
        // FCS can still attach the instance field in this semantically invalid
        // nameof expression. A nominal-looking qualifier is not type syntax.
        let invalid_nameof = crate::treesitter::parse(
            "module Main\ntype Holder={Artifact:int}\nlet name=nameof Holder.Artifact\n",
        );
        let field = invalid_nameof
            .tokens
            .iter()
            .position(|t| t.line == 2 && t.text == "Artifact")
            .unwrap();
        assert!(!Workspace::record_field_role_disjoint(
            &invalid_nameof,
            field
        ));
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn later_open_unsupported_type_blocks_an_earlier_record() {
        let source="module Main\ntype Person = { Name: string }\nmodule Other =\n    type Person = Kind of string\nopen Other\nlet usePerson (person: Person) = person.Name\n";
        let (path, mut ws) = workspace(source);
        let def = query(
            &mut ws,
            &path,
            "navigation/definition",
            5,
            source.lines().nth(5).unwrap().rfind("Name").unwrap(),
        );
        assert_eq!(def["completeness"], "unavailable", "{def}");
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn local_complete_record_shape_and_simple_function_result() {
        let source="module Main\ntype Customer = { Name:string; Home:int }\ntype Supplier = { Name:string; Code:int }\nlet customer = { Name=\"x\"; Home=1 }\nlet make name = { Name=name; Home=2 }\nlet returned = make \"y\"\nlet result = customer.Name, returned.Name\n";
        let (path, mut ws) = workspace(source);
        for (col, _) in source.lines().nth(6).unwrap().match_indices("Name") {
            let def = query(&mut ws, &path, "navigation/definition", 6, col);
            assert_eq!(def["completeness"], "exact", "{def}");
            assert_eq!(def["locations"][0]["range"]["start"]["line"], 1);
        }
        let refs = query(&mut ws, &path, "navigation/references", 1, 18);
        assert_eq!(refs["completeness"], "exact", "{refs}");
        assert_eq!(refs["locations"].as_array().unwrap().len(), 4, "{refs}");
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn logical_alias_definition_preserves_open_order_and_external_negative_dependencies() {
        use sha2::{Digest, Sha256};
        let source="namespace Shared\nmodule Use =\n    open First\n    open Second\n    type Selected = Label\n    let make = Label \"x\"\n";
        let (path, mut ws) = workspace(source);
        fs::write(path.join("Types.fs"),"namespace Shared\nmodule First =\n    type Label = string\nmodule Second =\n    type Label = string\n").unwrap();
        fs::write(path.join("Main.fsproj"),r#"<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><TargetFramework>net10.0</TargetFramework></PropertyGroup><ItemGroup><Compile Include="Types.fs"/><Compile Include="Main.fs"/></ItemGroup></Project>"#).unwrap();
        ws.ensure_model().unwrap();
        let assembly = path.join("External.dll");
        fs::write(&assembly, b"certificate input").unwrap();
        ws.model.projects[0].evaluation = "design-time-fsc-arguments".into();
        ws.model.projects[0].reference_bindings =
            vec![json!({"path":assembly,"identity":"External","isWorkspace":false})];
        ws.model.projects[0].assembly_references = vec![assembly.to_string_lossy().into_owned()];
        ws.model.projects[0].compiler_args = vec![format!("-r:{}", assembly.display())];
        let environment_path = path.join("environment.json");
        let environment = crate::certified_metadata_fixture(
            json!({"schemaVersion":1,"factsVersion":2,"kind":"builtin-environment","completeness":"exact","typeNameInventory":"all-external-type-declarations","certificateScope":"selected-reference-declaration-inventory","inputHashes":[{"path":assembly,"sha256":format!("{:x}",Sha256::digest(fs::read(&assembly).unwrap()))}],"referenceBindings":[{"path":assembly,"identity":"External"}],"workspaceAssemblies":[],"types":{},"patterns":{},"typeNames":{"Label":[{"identity":{"assemblyPath":assembly,"assemblyName":"External","fullName":"External.Label"},"sourceFullName":"External.Label","genericArity":0,"isAbbreviation":true,"isNominal":false}]}}),
        );
        fs::write(&environment_path, environment.to_string()).unwrap();
        ws.builtin_path = Some(environment_path.to_string_lossy().into_owned());
        let result = query(&mut ws, &path, "navigation/definition", 4, 20);
        assert_eq!(result["completeness"], "exact", "{result}");
        assert!(result["locations"][0]["uri"]
            .as_str()
            .unwrap()
            .ends_with("Types.fs"));
        assert_eq!(
            result["locations"][0]["range"]["start"]["line"], 4,
            "Must retain the selected logical alias, not expand it to string: {result}"
        );
        let constructor = query(&mut ws, &path, "navigation/definition", 5, 15);
        assert_eq!(
            constructor["completeness"], "unavailable",
            "A constructor target is not the logical alias declaration: {constructor}"
        );
        let refs = query(&mut ws, &path, "navigation/references", 4, 20);
        assert_eq!(
            refs["completeness"], "unavailable",
            "Constructor occurrence identity is not silently omitted: {refs}"
        );
        let annotated = source.replace(
            "let make = Label \"x\"",
            "let read (value:Label option)=value",
        );
        ws.dispatch(
            "document/change",
            &json!({"path":path.join("Main.fs"),"text":annotated,"version":1}),
        )
        .unwrap();
        let refs=ws.dispatch("navigation/references",&json!({"path":path.join("Main.fs"),"line":4,"character":20,"includeDeclaration":true})).unwrap();
        assert_eq!(refs["completeness"], "exact", "{refs}");
        assert_eq!(
            refs["locations"].as_array().unwrap().len(),
            3,
            "Logical alias uses include postfix type arguments: {refs}"
        );
        let swapped = source.replace("open First\n    open Second", "open Second\n    open First");
        ws.dispatch(
            "document/change",
            &json!({"path":path.join("Main.fs"),"text":swapped,"version":2}),
        )
        .unwrap();
        let result = query(&mut ws, &path, "navigation/definition", 4, 20);
        assert_eq!(result["completeness"], "exact", "{result}");
        assert_eq!(result["locations"][0]["range"]["start"]["line"], 2);
        let external = source.replace("open Second", "open External");
        ws.dispatch(
            "document/change",
            &json!({"path":path.join("Main.fs"),"text":external,"version":3}),
        )
        .unwrap();
        let result = query(&mut ws, &path, "navigation/definition", 4, 20);
        assert_eq!(result["completeness"],"unavailable","A known external declaration blocks the earlier source alias even without its catalog: {result}");
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn alias_constructor_references_keep_logical_identity_without_rewriting_definition() {
        let source = "module Main\ntype Sha=string\nlet typed:Sha=\"x\"\nlet made=Sha \"y\"\n";
        let (path, mut ws) = workspace(source);
        certify_type_names(&path, &mut ws, json!({}));
        for (line, column) in [(1, 5), (3, 9)] {
            let refs = query(&mut ws, &path, "navigation/references", line, column);
            assert_eq!(refs["completeness"], "exact", "{refs}");
            assert_eq!(refs["locations"].as_array().unwrap().len(), 2, "{refs}");
        }
        let definition = query(&mut ws, &path, "navigation/definition", 3, 9);
        assert_eq!(
            definition["completeness"], "unavailable",
            "Constructor goto is not alias-declaration goto: {definition}"
        );
        let changed = source.replace("let made", "let Sha value=value\nlet made");
        ws.dispatch(
            "document/change",
            &json!({"path":path.join("Main.fs"),"text":changed,"version":1}),
        )
        .unwrap();
        let refs = query(&mut ws, &path, "navigation/references", 1, 5);
        assert_eq!(
            refs["completeness"], "unavailable",
            "A competing source value cannot be absorbed into the alias group: {refs}"
        );
        assert_eq!(refs["locations"].as_array().unwrap().len(), 1, "{refs}");
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn intrinsic_nameof_alias_reference_requires_captured_core_identity_and_no_shadow() {
        let source = "module Main\ntype Sha=string\nlet made=Sha \"y\"\nlet name=nameof Sha\n";
        let (path, mut ws) = workspace(source);
        fs::write(
            path.join("Other.fs"),
            "module Other\nlet (>>=) value f = f value\nlet run taskValue =\n    task {\n        let! item = taskValue\n        return item\n    }\nlet name = nameof int\n",
        )
        .unwrap();
        fs::write(path.join("Main.fsproj"), r#"<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><TargetFramework>net10.0</TargetFramework></PropertyGroup><ItemGroup><Compile Include="Other.fs"/><Compile Include="Main.fs"/></ItemGroup></Project>"#).unwrap();
        certify_type_names(&path, &mut ws, json!({}));
        let env_path = path.join("type-inventory.json");
        let mut env: Value = serde_json::from_slice(&fs::read(&env_path).unwrap()).unwrap();
        let assembly = path.join("Certificate.dll");
        env["types"]["string"] = json!([{"identity":{"assemblyPath":assembly,"assemblyName":"Certificate","fullName":"Microsoft.FSharp.Core.string"},"genericArity":0,"isBuiltin":true}]);
        env["termNames"]["nameof"] = json!([{"kind":"value","sourceFullName":"Microsoft.FSharp.Core.Operators.nameof","declaringScope":"Microsoft.FSharp.Core.Operators","enclosingScope":"Microsoft.FSharp.Core","identity":{"assemblyPath":assembly,"assemblyName":"Certificate","fullName":"Microsoft.FSharp.Core.Operators.NameOf"},"xmlDocId":"M:Microsoft.FSharp.Core.Operators.NameOf``1(``0)"}]);
        env["scopeNames"]["Operators"] = json!([{"kind":"module","sourceFullName":"Microsoft.FSharp.Core.Operators","enclosingScope":"Microsoft.FSharp.Core","autoOpen":true,"qualifiedOnly":false}]);
        env["assemblyAutoOpens"] = json!([{"modulePath":"Microsoft.FSharp.Core"}]);
        fs::write(&env_path, env.to_string()).unwrap();
        let refs = query(&mut ws, &path, "navigation/references", 1, 5);
        assert_eq!(refs["completeness"], "exact", "{refs}");
        assert_eq!(refs["locations"].as_array().unwrap().len(), 2, "{refs}");
        let definition = query(&mut ws, &path, "navigation/definition", 3, 16);
        assert_eq!(definition["completeness"], "exact", "{definition}");
        assert_eq!(
            definition["locations"][0]["range"]["start"]["line"], 1,
            "{definition}"
        );
        let changed = source.replace("let name=", "let nameof x=\"custom\"\nlet name=");
        ws.dispatch(
            "document/change",
            &json!({"path":path.join("Main.fs"),"text":changed,"version":1}),
        )
        .unwrap();
        let refs = query(&mut ws, &path, "navigation/references", 1, 5);
        assert_eq!(
            refs["completeness"], "unavailable",
            "Spelling cannot certify a shadowed nameof: {refs}"
        );
        assert_eq!(refs["locations"].as_array().unwrap().len(), 1, "{refs}");
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn body_name_scope_does_not_support_in_body_inference_or_headers() {
        let source = "module Main\nlet work taskValue =\n    task {\n        let! local = taskValue\n        return local\n    }\nlet after = 1\n";
        let parsed = crate::treesitter::parse(source);
        let span = parsed
            .uncertain
            .iter()
            .find(|u| u.reason.contains("Computation-expression"))
            .unwrap();
        let [start, end] = span
            .local_binding_scope
            .expect("Complete function RHS bounds");
        assert!(span.name.is_none(), "General uncertainty remains unnamed");
        assert!(uncertainty_can_bind_name(
            span, "Main.fs", "Main.fs", span.start, "nameof"
        ));
        assert!(!uncertainty_can_bind_name(
            span, "Main.fs", "Main.fs", end, "nameof"
        ));
        assert!(!uncertainty_can_bind_name(
            span, "Main.fs", "Other.fs", start, "nameof"
        ));
        let local = parsed
            .tokens
            .iter()
            .position(|t| t.text == "local")
            .unwrap();
        assert!(
            !supported(&parsed, local),
            "In-body semantic uncertainty remains a barrier"
        );
        for source in [
            source.replace("let work", "let rec work"),
            source.replace("module Main", "module rec Main"),
            source.replace("let work", "[<System.Obsolete>]\nlet work"),
            source.replace("let work taskValue", "let work"),
            source.replace("return local", "return ("),
        ] {
            let p = crate::treesitter::parse(&source);
            assert!(
                p.uncertain.iter().all(|u| u.local_binding_scope.is_none()),
                "Uncertified boundary must remain unknown: {source}"
            );
        }
        let header = source
            .replace("taskValue =", "Unknown =")
            .replace("= taskValue", "= Unknown");
        let p = crate::treesitter::parse(&header);
        assert!(p
            .uncertain
            .iter()
            .any(|u| u.name.as_deref() == Some("Unknown")));
        assert!(
            p.uncertain
                .iter()
                .filter(|u| u.name.as_deref() == Some("Unknown"))
                .all(|u| u.local_binding_scope.is_none()),
            "Pattern-header uncertainty is not a body fact"
        );
    }

    #[test]
    fn instance_selectors_are_disjoint_from_aliases_but_new_and_type_syntax_are_not() {
        let source="module Main\nmodule n=\n    type Alias=System.Text.StringBuilder\ntype Holder={Alias:int}\nlet read (n:Holder)=n.Alias, new n.Alias(), typeof<n.Alias>\n";
        let parsed = crate::treesitter::parse(source);
        let tokens = parsed
            .tokens
            .iter()
            .enumerate()
            .filter(|(_, t)| t.line == 4 && t.text == "Alias")
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
        assert_eq!(tokens.len(), 3);
        assert!(Workspace::type_reference_role_disjoint(&parsed, tokens[0]));
        assert!(
            !Workspace::type_reference_role_disjoint(&parsed, tokens[1]),
            "Explicit new binds its head in the type namespace"
        );
        assert!(
            !Workspace::type_reference_role_disjoint(&parsed, tokens[2]),
            "Type syntax ignores term binders"
        );
        let (path, mut ws) = workspace(source);
        let field_refs = query(&mut ws, &path, "navigation/references", 3, 13);
        assert_eq!(
            field_refs["completeness"], "exact",
            "Explicit type syntax must not join the record field group: {field_refs}"
        );
        assert_eq!(
            field_refs["locations"].as_array().unwrap().len(),
            1,
            "{field_refs}"
        );
        let column = source.lines().nth(4).unwrap().find("new n.Alias").unwrap() + 6;
        let constructor = query(&mut ws, &path, "navigation/definition", 4, column);
        assert_eq!(
            constructor["completeness"], "unavailable",
            "A type constructor cannot fall through to the local receiver member: {constructor}"
        );
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn alias_rhs_candidate_is_not_a_competing_constructor_case() {
        let source = "module Main\ntype Sha=string\ntype Other=Sha\nlet made=Sha \"y\"\n";
        let (path, mut ws) = workspace(source);
        certify_type_names(&path, &mut ws, json!({}));
        let refs = query(&mut ws, &path, "navigation/references", 1, 5);
        assert_eq!(refs["completeness"], "exact", "{refs}");
        assert_eq!(refs["locations"].as_array().unwrap().len(), 2, "{refs}");
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn alias_references_exclude_ordinary_record_label_roles() {
        let source="module Main\ntype Sha=string\ntype Other={Sha:int}\nlet made=Sha \"y\"\nlet ignored=ignore {Sha=1}\n";
        let (path, mut ws) = workspace(source);
        certify_type_names(&path, &mut ws, json!({}));
        let refs = query(&mut ws, &path, "navigation/references", 1, 5);
        assert_eq!(refs["completeness"], "exact", "{refs}");
        assert_eq!(refs["locations"].as_array().unwrap().len(), 1, "{refs}");
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn later_alias_blocks_earlier_value_definition_at_constructor_and_nameof() {
        let source="module Main\nlet Sha (x:string)=x\ntype Sha=string\nlet made:Sha=Sha \"x\"\nlet name=nameof Sha\n";
        let (path, mut ws) = workspace(source);
        for line in [3, 4] {
            let column = source.lines().nth(line).unwrap().rfind("Sha").unwrap();
            let definition = query(&mut ws, &path, "navigation/definition", line, column);
            assert_eq!(
                definition["completeness"], "unavailable",
                "Earlier lexical value is not a proven winner over the later alias: {definition}"
            );
        }
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn record_field_references_exclude_disjoint_type_and_root_roles() {
        let source="module Main\ntype Name=string\ntype Person={Name:string}\nlet typed:Name=\"x\"\nmodule Name=\n    let Empty=\"\"\nlet other=Name.Empty\nlet read (p:Person)=p.Name\n";
        let (path, mut ws) = workspace(source);
        let refs = query(&mut ws, &path, "navigation/references", 2, 13);
        assert_eq!(refs["completeness"], "exact", "{refs}");
        assert_eq!(refs["locations"].as_array().unwrap().len(), 1, "{refs}");
        assert_eq!(refs["locations"][0]["range"]["start"]["line"], 7, "{refs}");
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn distinct_case_identity_does_not_close_an_opaque_factory_body() {
        let source = "module Main\ntype First={Name:string}\ntype Second={Name:string}\ntype Kind=Create=0\ntype Factory =\n    static member Create () =\n        let kind = Kind.Create\n        {Name=\"x\"}\n";
        let (path, mut ws) = workspace(source);
        certify_type_names(&path, &mut ws, json!({}));
        let result = query(&mut ws, &path, "navigation/definition", 7, 9);
        assert_eq!(
            result["completeness"], "unavailable",
            "A distinct case alone does not close all group constraints: {result}"
        );
        for (version, changed) in [
            (
                1,
                source.replace(
                    "type Factory =",
                    "module Kind =\n    let Create=0\ntype Factory =",
                ),
            ),
            (
                2,
                source.replace(
                    "type Factory =",
                    "type Factory =\n    static member Force () : First = Factory.Create()",
                ),
            ),
            (
                3,
                source.replace("let kind = Kind.Create", "let kind = Factory.Create()"),
            ),
        ] {
            ws.dispatch(
                "document/change",
                &json!({"path":path.join("Main.fs"),"text":changed,"version":version}),
            )
            .unwrap();
            let line = changed
                .lines()
                .position(|line| line.contains("{Name="))
                .unwrap();
            let result = query(&mut ws, &path, "navigation/definition", line, 9);
            assert_eq!(
                result["completeness"], "unavailable",
                "Opaque bodies and sibling constraints remain unproved: {result}"
            );
        }
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn factory_signature_absence_requires_the_project_domain_not_a_neighbor_filename() {
        let source = "module Main\ntype First={Name:string}\ntype Second={Name:string}\ntype Factory =\n    static member Empty = {Name=\"x\"}\n";
        let (path, ws) = workspace(source);
        drop(ws);
        fs::write(path.join("Signature.fsi"), "module Main\ntype First={Name:string}\ntype Second={Name:string}\ntype Factory=\n    static member Empty:Second\n").unwrap();
        fs::write(path.join("Main.fsproj"), "<Project Sdk=\"Microsoft.NET.Sdk\"><ItemGroup><Compile Include=\"Signature.fsi\"/><Compile Include=\"Main.fs\"/></ItemGroup></Project>").unwrap();
        let mut ws = Workspace::open(&json!({"root":path})).unwrap();
        let result = query(&mut ws, &path, "navigation/definition", 4, 27);
        assert_eq!(
            result["completeness"], "unavailable",
            "Unmapped included signatures can contribute factory constraints: {result}"
        );
        let explicit = source.replace("Empty =", "Empty : Second =");
        ws.dispatch(
            "document/change",
            &json!({"path":path.join("Main.fs"),"text":explicit,"version":1}),
        )
        .unwrap();
        let result = query(&mut ws, &path, "navigation/definition", 4, 36);
        assert_eq!(
            result["completeness"], "exact",
            "Explicit return evidence is independent of signature absence: {result}"
        );
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn forwarded_factory_fields_require_closed_types_and_a_bound_formal_after_edits() {
        let source = "module Main\ntype Earlier={Name:string; Payload:string}\ntype Target=\n    {Name:string; Payload:string}\n    static member Make(value:string) = {Name=\"a\"; Payload=value}\n";
        let (path, mut ws) = workspace(source);
        let id = json!({"fullName":"Microsoft.FSharp.Core.string", "assemblyName":"FSharp.Core"});
        let entry = json!({"genericArity":0,"identity":id,"sourceFullName":"Microsoft.FSharp.Core.string","isAbbreviation":true});
        let primitive = json!({"genericArity":0,"identity":id,"isBuiltin":true,"canonicalType":{"identity":{"fullName":"System.String"}}});
        certify_type_environment(
            &path,
            &mut ws,
            json!({"string":[entry]}),
            json!({"string":[primitive]}),
        );
        let query_label = |ws: &mut Workspace, text: &str, method: &str| {
            let (line, text) = text
                .lines()
                .enumerate()
                .find(|(_, line)| line.contains("Name=\"a\""))
                .unwrap();
            query(ws, &path, method, line, text.find("Name=").unwrap())
        };
        let definition = query_label(&mut ws, source, "navigation/definition");
        assert_eq!(definition["completeness"], "exact", "{definition}");
        assert_eq!(
            definition["locations"][0]["range"]["start"],
            json!({"line":3,"character":5})
        );
        let refs = query_label(&mut ws, source, "navigation/references");
        assert_eq!(refs["completeness"], "exact", "{refs}");
        assert_eq!(refs["locations"].as_array().unwrap().len(), 1);
        for (i, changed) in [
            source.replace("Payload=value}", "Payload=(id value)}"),
            source
                .replace("type Earlier", "let outside = \"outside\"\ntype Earlier")
                .replace("Payload=value}", "Payload=outside}"),
            source.replace("Make(value:string)", "Make(value:string, unused:obj)"),
            source.replace("type Earlier", "type string=System.String\ntype Earlier"),
            source.replace(
                "    static member Make",
                "    member _.Other=0\n    static member Make",
            ),
            source.replace(
                "{Name:string; Payload:string}\n    static",
                "{Name:string; Payload:string; Item:string}\n    static",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            ws.dispatch(
                "document/change",
                &json!({"path":path.join("Main.fs"),"text":changed,"version":i+1}),
            )
            .unwrap();
            for method in ["navigation/definition", "navigation/references"] {
                let result = query_label(&mut ws, &changed, method);
                assert_eq!(result["completeness"], "unavailable", "{changed}\n{result}");
            }
        }
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn factory_literal_group_gate_blocks_hidden_trait_constraints_and_dirty_cached_answers() {
        let prefix = "module Main\ntype First={Name:string}\nmodule Helpers =\n    let inline force (x:^T) : First = ((^T):(static member Empty:First)())\n    let inline explicit< ^T when ^T:(static member Empty:First)> () = ((^T):(static member Empty:First)())\ntype Second={Name:string}\ntype Factory =\n    {Tag:int}\n";
        let plain = format!("{prefix}    static member Empty =\n        {{Name=\"x\"}}\n");
        let (path, mut ws) = workspace(&plain);
        let result = query(&mut ws, &path, "navigation/definition", 9, 9);
        assert_eq!(result["completeness"], "exact", "{result}");
        assert_eq!(
            result["locations"][0]["range"]["start"]["line"], 5,
            "{result}"
        );
        for (index, body) in [
            "    static member Empty =\n        let ignored = Helpers.explicit<Factory>()\n        {Name=\"x\"}\n",
            "    static member Empty =\n        let ignored = Helpers.force {Tag=0}\n        {Name=\"x\"}\n",
            "    static member Empty =\n        let ignored = fun () -> Helpers.force {Tag=0}\n        {Name=\"x\"}\n",
            "    member this.Force() = Helpers.force this\n    static member Empty =\n        {Name=\"x\"}\n",
            "    static member Empty =\n        let force seed =\n            let ignored = seed.Tag\n            Helpers.force seed\n        let ignored = force (List.head [])\n        {Name=\"x\"}\n",
        ].into_iter().enumerate() {
            let changed = format!("{prefix}{body}");
            ws.dispatch("document/change", &json!({"path":path.join("Main.fs"),"text":changed,"version":index+1})).unwrap();
            let line = changed.lines().position(|line| line.contains("{Name=\"x\"}")).unwrap();
            let result = query(&mut ws, &path, "navigation/definition", line, 9);
            assert_eq!(result["completeness"], "unavailable", "Opaque type-group constraints cannot become a latest-label proof: {result}");
            let refs = query(&mut ws, &path, "navigation/references", 5, 13);
            assert_eq!(refs["completeness"], "unavailable", "The unresolved field is not certified absent: {refs}");
        }
        for (index, body) in [
            "    static member Empty : First =\n        let ignored = Helpers.force {Tag=0}\n        {Name=\"x\"}\n",
            "    static member Empty =\n        let ignored = Helpers.force {Tag=0}\n        {First.Name=\"x\"}\n",
        ].into_iter().enumerate() {
            let changed = format!("{prefix}{body}");
            ws.dispatch("document/change", &json!({"path":path.join("Main.fs"),"text":changed,"version":index+10})).unwrap();
            let line = changed.lines().count()-1;
            let column = changed.lines().nth(line).unwrap().find("Name").unwrap();
            let result = query(&mut ws, &path, "navigation/definition", line, column);
            assert_eq!(result["completeness"], "exact", "Explicit nominal evidence is independent of unannotated freshness: {result}");
            assert_eq!(result["locations"][0]["range"]["start"]["line"], 1, "{result}");
        }
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn qualified_source_union_payload_constrains_record_arguments_and_pattern_binders() {
        let source="module Main\ntype First={Name:string}\ntype Second={Name:string}\ntype Event=Wrap of First\nlet make ()=Event.Wrap {Name=\"x\"}\nlet read value =\n    match value with\n    | Event.Wrap item -> item.Name\n";
        let (path, mut ws) = workspace(source);
        certify_type_names(&path, &mut ws, json!({}));
        for line in [4, 7] {
            let col = source.lines().nth(line).unwrap().rfind("Name").unwrap();
            let result = query(&mut ws, &path, "navigation/definition", line, col);
            assert_eq!(result["completeness"], "exact", "line{line}: {result}");
            assert_eq!(
                result["locations"][0]["range"]["start"]["line"], 1,
                "{result}"
            );
        }
        let refs = query(&mut ws, &path, "navigation/references", 1, 12);
        assert_eq!(refs["completeness"], "exact", "{refs}");
        assert_eq!(refs["locations"].as_array().unwrap().len(), 2, "{refs}");
        let changed = source.replace("Wrap of First", "Wrap of Second");
        ws.dispatch(
            "document/change",
            &json!({"path":path.join("Main.fs"),"text":changed,"version":1}),
        )
        .unwrap();
        let result = query(
            &mut ws,
            &path,
            "navigation/definition",
            4,
            source.lines().nth(4).unwrap().rfind("Name").unwrap(),
        );
        assert_eq!(result["completeness"], "exact", "{result}");
        assert_eq!(result["locations"][0]["range"]["start"]["line"], 2);
        let shadow = source.replace(
            "let make",
            "module Event =\n    let Wrap (x:Second)=x\nlet make",
        );
        ws.dispatch(
            "document/change",
            &json!({"path":path.join("Main.fs"),"text":shadow,"version":2}),
        )
        .unwrap();
        let result = query(
            &mut ws,
            &path,
            "navigation/definition",
            6,
            source.lines().nth(4).unwrap().rfind("Name").unwrap(),
        );
        assert_eq!(
            result["completeness"], "unavailable",
            "A qualified companion function must not be guessed as a DU case: {result}"
        );
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn qualified_union_payload_slots_do_not_flatten_tuple_fields_or_alias_owners() {
        let source="module Main\ntype First={Name:string}\ntype Second={Name:string}\ntype Event=Pair of First * Second\nlet pair=Event.Pair({Name=\"first\"},{Name=\"second\"})\n";
        let (path, mut ws) = workspace(source);
        certify_type_names(&path, &mut ws, json!({}));
        for (i, (col, _)) in source
            .lines()
            .nth(4)
            .unwrap()
            .match_indices("Name")
            .enumerate()
        {
            let result = query(&mut ws, &path, "navigation/definition", 4, col);
            assert_eq!(result["completeness"], "exact", "{result}");
            assert_eq!(result["locations"][0]["range"]["start"]["line"], i + 1);
        }
        for (version, replacement) in [
            (1, "type Event=Pair of (First * Second)"),
            (2, "type Event<'T>=Pair of 'T * Second"),
        ] {
            let changed = source.replace("type Event=Pair of First * Second", replacement);
            ws.dispatch(
                "document/change",
                &json!({"path":path.join("Main.fs"),"text":changed,"version":version}),
            )
            .unwrap();
            let col = source.lines().nth(4).unwrap().find("Name").unwrap();
            let result = query(&mut ws, &path, "navigation/definition", 4, col);
            assert_eq!(result["completeness"],"unavailable","Unsupported tuple payload/generic constraints cannot become a first-field proof: {result}");
        }
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn term_qualifiers_require_complete_scoped_value_and_module_absence() {
        use sha2::{Digest, Sha256};
        let source = "module Main\nopen Shadow\nlet result = System.String.IsNullOrEmpty(\"\")\n";
        let (path, mut ws) = workspace(source);
        ws.ensure_model().unwrap();
        let file = path.join("Main.fs").to_str().unwrap().to_string();
        let parsed = crate::treesitter::parse(source);
        let token = parsed
            .tokens
            .iter()
            .position(|t| t.text == "IsNullOrEmpty")
            .unwrap();
        let assembly = path.join("External.dll");
        fs::write(&assembly, b"selected complete environment fixture").unwrap();
        ws.model.projects[0].evaluation = "design-time-fsc-arguments".into();
        ws.model.projects[0].reference_bindings =
            vec![json!({"path":assembly,"identity":"External","isWorkspace":false})];
        ws.model.projects[0].assembly_references = vec![assembly.to_string_lossy().into_owned()];
        ws.model.projects[0].compiler_args = vec![format!("-r:{}", assembly.display())];
        let base = crate::certified_metadata_fixture(
            json!({"schemaVersion":1,"factsVersion":2,"kind":"builtin-environment","completeness":"exact","typeNameInventory":"all-external-type-declarations","scopeNameInventory":"all-external-namespace-and-module-declarations","termNameInventory":"all-external-expression-bindings","certificateScope":"selected-reference-declaration-inventory","inputHashes":[{"path":assembly,"sha256":format!("{:x}",Sha256::digest(fs::read(&assembly).unwrap()))}],"referenceBindings":[{"path":assembly,"identity":"External"}],"workspaceAssemblies":[],"types":{},"patterns":{},"typeNames":{},"scopeNames":{"String":[{"kind":"module","sourceFullName":"Microsoft.FSharp.Core.String","enclosingScope":"Microsoft.FSharp.Core","autoOpen":false,"qualifiedOnly":true}]},"termNames":{"System":[{"kind":"enumCase","sourceFullName":"Unrelated.Mode.System","declaringScope":"Unrelated.Mode","enclosingScope":"Unrelated","qualifiedOnly":false}]},"assemblyAutoOpens":[{"modulePath":"Microsoft.FSharp.Core"}]}),
        );
        let mut missing = base.clone();
        missing.as_object_mut().unwrap().remove("termNameInventory");
        let mut module = base.clone();
        module["scopeNames"]["System"] = json!([{"kind":"module","sourceFullName":"Shadow.System","enclosingScope":"Shadow","autoOpen":false,"qualifiedOnly":false}]);
        let mut value = base.clone();
        value["scopeNames"]["Values"] = json!([{"kind":"module","sourceFullName":"Shadow.Values","enclosingScope":"Shadow","autoOpen":true,"qualifiedOnly":false}]);
        value["termNames"]["System"] = json!([{"kind":"value","sourceFullName":"Shadow.Values.System","declaringScope":"Shadow.Values","enclosingScope":"Shadow","qualifiedOnly":false}]);
        let mut unopened = value.clone();
        unopened["scopeNames"]["Values"][0]["sourceFullName"] = json!("Unopened.Values");
        unopened["scopeNames"]["Values"][0]["enclosingScope"] = json!("Unopened");
        unopened["termNames"]["System"][0]["sourceFullName"] = json!("Unopened.Values.System");
        unopened["termNames"]["System"][0]["declaringScope"] = json!("Unopened.Values");
        let mut assembly_open = unopened.clone();
        assembly_open["assemblyAutoOpens"] = json!([{"modulePath":"Unopened"}]);
        for (name, data, expected) in [
            ("positive", base, true),
            ("missing", missing, false),
            ("module", module, false),
            ("value", value, false),
            ("unopened", unopened, true),
            ("assembly_open", assembly_open, false),
        ] {
            let environment = path.join(format!("{name}.json"));
            fs::write(&environment, serde_json::to_vec(&data).unwrap()).unwrap();
            ws.builtin_path = Some(environment.to_str().unwrap().into());
            ws.builtin_environment = None;
            ws.type_proofs = Default::default();
            assert_eq!(
                ws.term_qualification_clear(&file, &parsed, token, "System.String", 0)
                    .unwrap(),
                expected,
                "{name}"
            );
            assert!(
                ws.type_proofs.builtins_used,
                "Even negative candidate evidence is a proof dependency"
            );
            if name == "positive" {
                let shadow="module Main\ntype StringProxy={IsNullOrEmpty:string->bool}\ntype SystemProxy={String:StringProxy}\nlet System={String={IsNullOrEmpty=fun _->false}}\nlet result=System.String.IsNullOrEmpty(\"\")\n";
                let shadow = crate::treesitter::parse(shadow);
                let use_token = shadow
                    .tokens
                    .iter()
                    .rposition(|t| t.text == "IsNullOrEmpty")
                    .unwrap();
                assert!(
                    !ws.term_qualification_clear(&file, &shadow, use_token, "System.String", 0)
                        .unwrap(),
                    "An unresolved uppercase source binder cannot certify nominal qualification"
                );
            }
        }
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn closed_module_unknown_uppercase_exports_are_scoped_to_active_imports() {
        let source="module Main\ntype StringProxy={IsNullOrEmpty:string->bool}\ntype SystemProxy={String:StringProxy}\nmodule Closed =\n    let System={String={IsNullOrEmpty=fun _->false}}\nlet result=System.String.IsNullOrEmpty(\"\")\n";
        let (path, mut ws) = workspace(source);
        certify_type_names(&path, &mut ws, json!({}));
        let file = path.join("Main.fs").to_str().unwrap().to_string();
        let parsed = ws.parsed(&file).unwrap();
        let token = parsed
            .tokens
            .iter()
            .rposition(|t| t.text == "IsNullOrEmpty")
            .unwrap();
        assert!(
            ws.term_qualification_clear(&file, &parsed, token, "System.String", 0)
                .unwrap(),
            "Unopened module's private name environment is irrelevant"
        );
        let opened = source.replace("let result=", "open Closed\nlet result=");
        ws.dispatch(
            "document/change",
            &json!({"path":file,"text":opened,"version":1}),
        )
        .unwrap();
        let parsed = ws.parsed(&file).unwrap();
        let token = parsed
            .tokens
            .iter()
            .rposition(|t| t.text == "IsNullOrEmpty")
            .unwrap();
        assert!(!ws.term_qualification_clear(&file,&parsed,token,"System.String",0).unwrap(),"Opening a module with an unresolved uppercase export cannot prove namespace qualification");
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn source_pattern_absence_respects_exported_and_local_lifetimes() {
        let cases = [
            ("module Main\nmodule Closed =\n    let (|Some|_|) x = x\nlet read x = match x with Some item -> item\n", false),
            ("module Main\nmodule Closed =\n    let (|Some|_|) x = x\nopen Closed\nlet read x = match x with Some item -> item\n", true),
            ("module Main\nmodule Closed =\n    let private (|Some|_|) x = x\nopen Closed\nlet read x = match x with Some item -> item\n", false),
            ("module Main\nlet closed () =\n    let (|Some|_|) x = x\n    1\nlet read x = match x with Some item -> item\n", false),
            ("module Main\nlet read x =\n    let (|Some|_|) value = value\n    match x with Some item -> item\n", true),
        ];
        for (source, expected) in cases {
            let (path, mut ws) = workspace(source);
            ws.ensure_model().unwrap();
            let file = path.join("Main.fs").to_string_lossy().into_owned();
            let parsed = ws.parsed(&file).unwrap();
            let token = parsed
                .tokens
                .iter()
                .rposition(|t| t.text == "Some")
                .unwrap();
            assert_eq!(
                ws.source_name_shadow(&file, &parsed, token, "Some", true)
                    .unwrap(),
                expected,
                "{source}"
            );
            drop(ws);
            fs::remove_dir_all(path).unwrap();
        }
    }

    #[test]
    fn source_pattern_exports_follow_cross_file_opens_and_auto_open_owners() {
        let source = "module Main\nopen Shared\nlet read x = match x with Some item -> item\n";
        let (path, mut ws) = workspace(source);
        let other = "module Shared\n[<AutoOpen>]\nmodule Patterns =\n    let (|Some|_|) x = x\n";
        fs::write(path.join("Other.fs"), other).unwrap();
        fs::write(path.join("Main.fsproj"), r#"<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><TargetFramework>net10.0</TargetFramework></PropertyGroup><ItemGroup><Compile Include="Other.fs"/><Compile Include="Main.fs"/></ItemGroup></Project>"#).unwrap();
        ws.ensure_model().unwrap();
        let other_path = path.join("Other.fs").to_string_lossy().into_owned();
        let owner = ws.parsed(&other_path).unwrap();
        // The independent attribute resolver supplies this already-proven
        // identity; this test checks its exported applicability across files.
        ws.type_proofs.attributes.insert(
            (other_path, owner.attributes[0].token),
            AttributeEffect::AutoOpen,
        );
        let file = path.join("Main.fs").to_string_lossy().into_owned();
        let parsed = ws.parsed(&file).unwrap();
        let token = parsed
            .tokens
            .iter()
            .rposition(|t| t.text == "Some")
            .unwrap();
        assert!(ws
            .source_name_shadow(&file, &parsed, token, "Some", true)
            .unwrap());
        let unopened = crate::treesitter::parse(&source.replace("open Shared\n", ""));
        let token = unopened
            .tokens
            .iter()
            .rposition(|t| t.text == "Some")
            .unwrap();
        assert!(!ws
            .source_name_shadow(&file, &unopened, token, "Some", true)
            .unwrap());
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn auto_open_source_module_at_global_scope_remains_applicable() {
        let source = "module Main\nlet read x = match x with Some item -> item\n";
        let (path, mut ws) = workspace(source);
        let owner =
            crate::treesitter::parse("[<AutoOpen>]\nmodule Patterns\nlet (|Some|_|) x = x\n");
        let attribute = owner
            .attributes
            .first()
            .expect("Top-level module attribute fact");
        ws.type_proofs.attributes.insert(
            ("Patterns.fs".into(), attribute.token),
            AttributeEffect::AutoOpen,
        );
        assert_eq!(
            ws.source_scope_is_open(
                "Patterns.fs",
                &owner,
                "Patterns",
                &std::collections::HashSet::from([String::new()]),
                0
            )
            .unwrap(),
            Some(true)
        );
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn a_paired_module_exposes_its_signature_to_qualified_calls() {
        let (path, initial) = workspace("module Consumer\nlet read = Api.exposed 1\n");
        drop(initial);
        fs::write(
            path.join("Api.fsi"),
            "module Api\nval exposed: int -> int\n",
        )
        .unwrap();
        fs::write(path.join("Api.fs"), "module Api\nlet exposed x=x\n").unwrap();
        let project = path.join("Main.fsproj");
        let xml = fs::read_to_string(&project).unwrap().replace(
            "<Compile Include=\"Main.fs\"/>",
            "<Compile Include=\"Api.fsi\"/><Compile Include=\"Api.fs\"/><Compile Include=\"Main.fs\"/>",
        );
        fs::write(project, xml).unwrap();
        let mut ws = Workspace::open(&json!({"root":path})).unwrap();
        certify_type_names(&path, &mut ws, json!({}));
        let answer = query(&mut ws, &path, "navigation/definition", 1, 15);
        assert_eq!(answer["completeness"], "exact", "{answer}");
        assert_eq!(
            answer["locations"][0]["uri"],
            crate::project::uri(path.join("Api.fsi").to_str().unwrap())
        );
        let file = path.join("Api.fs").to_string_lossy().into_owned();
        let visible = ws.visible_files(path.join("Main.fs").to_str().unwrap());
        assert!(ws.compiled_with_visible_signature(&file, &visible));
        ws.model.projects[0].files.swap(0, 1);
        assert!(!ws.compiled_with_visible_signature(&file, &visible));
        fs::remove_dir_all(path).unwrap();
    }

    fn certify_string_environment(path: &PathBuf, ws: &mut Workspace) {
        let id = json!({"fullName":"Microsoft.FSharp.Core.string", "assemblyName":"FSharp.Core"});
        certify_type_environment(
            path,
            ws,
            json!({"string":[{"genericArity":0,"identity":id,"sourceFullName":"Microsoft.FSharp.Core.string","isAbbreviation":true}]}),
            json!({"string":[{"genericArity":0,"identity":id,"isBuiltin":true,"canonicalType":{"identity":{"fullName":"System.String"}}}]}),
        );
    }

    #[test]
    fn instance_method_static_self_qualifier_keeps_imported_module_competition() {
        // Authored source target is the class member at 3:18-22. Even inside
        // that class, an earlier opened Clock module can own Clock.From;
        // nominal type identity alone does not prove expression qualification.
        let source = "namespace Consumer\nopen External\ntype Clock private () =\n    static member From(value:int) = value\n    static member Read() = Clock.From 1\n    static member TypeOnly(value:Clock) = value\n";
        for (data, partial, expected) in [
            ("module External\nlet marker = 0\n", false, true),
            (
                "module External\nmodule Clock =\n    let From value = value\n",
                false,
                false,
            ),
            ("module External\nlet marker = 0\n", true, false),
        ] {
            let (path, mut ws) = ordered_source_fixture(source, &[("Data.fs", data)]);
            if partial {
                partial_provider_inventory(&path, &mut ws);
            }
            for phase in 0..3 {
                let shift = usize::from(phase == 1);
                if phase == 1 {
                    ws.dispatch("document/change", &json!({"path":path.join("Main.fs"),"version":1,"text":format!("// dirty\n{source}")})).unwrap();
                } else if phase == 2 {
                    drop(ws);
                    ws = Workspace::open(&json!({"root":path})).unwrap();
                    certify_type_names(&path, &mut ws, json!({}));
                    if partial {
                        partial_provider_inventory(&path, &mut ws);
                    }
                }
                let nominal = query(&mut ws, &path, "navigation/definition", 5 + shift, 33);
                assert_eq!(
                    nominal["completeness"], "exact",
                    "The local type itself is proven in all three environments: {nominal}"
                );
                assert_eq!(
                    nominal["locations"],
                    json!([{"uri":project::uri(path.join("Main.fs").to_str().unwrap()),"range":{"start":{"line":2+shift,"character":5},"end":{"line":2+shift,"character":10}}}]),
                    "{nominal}"
                );
                let answer = query(&mut ws, &path, "navigation/definition", 4 + shift, 33);
                let class_target = json!({"uri":project::uri(path.join("Main.fs").to_str().unwrap()),"range":{"start":{"line":3+shift,"character":18},"end":{"line":3+shift,"character":22}}});
                if expected {
                    assert_eq!(answer["completeness"], "exact", "{phase}: {answer}");
                    assert_eq!(answer["locations"], json!([class_target]), "{answer}");
                } else {
                    assert_ne!(answer["locations"], json!([class_target]), "An imported module or unknown provider may precede type lookup: {phase}: {answer}");
                    if answer["completeness"] == "exact" {
                        assert!(!partial, "{answer}");
                        assert_eq!(
                            answer["locations"],
                            json!([{"uri":project::uri(path.join("Data.fs").to_str().unwrap()),"range":{"start":{"line":2,"character":8},"end":{"line":2,"character":12}}}]),
                            "Only the independently authored module value is valid here: {answer}"
                        );
                    } else {
                        assert!(
                            answer["locations"].as_array().unwrap().is_empty(),
                            "{answer}"
                        );
                    }
                }
            }
            assert_eq!(ws.index.counters.helper_starts, 0);
            drop(ws);
            fs::remove_dir_all(path).unwrap();
        }
    }

    #[test]
    fn instance_method_public_member_of_private_type_is_accessible_in_its_module() {
        let source = "module Main\ntype private Journal() =\n    member _.Append(value:string) = ()\nlet write (log:Journal) = log.Append \"entry\"\n";
        let (path, mut ws) = workspace(source);
        certify_string_environment(&path, &mut ws);
        let answer = query(&mut ws, &path, "navigation/definition", 3, 30);
        assert_eq!(answer["completeness"], "exact", "{answer}");
        assert_eq!(
            answer["locations"],
            json!([{"uri":project::uri(path.join("Main.fs").to_str().unwrap()),"range":{"start":{"line":2,"character":13},"end":{"line":2,"character":19}}}])
        );
        ws.dispatch("document/open", &json!({"path":path.join("Main.fs"),"text":format!("// current\n{source}"),"version":2})).unwrap();
        let dirty = ws
            .dispatch(
                "navigation/definition",
                &json!({"path":path.join("Main.fs"),"line":4,"character":30,"documentVersion":2}),
            )
            .unwrap();
        assert_eq!(dirty["completeness"], "exact", "{dirty}");
        assert_eq!(
            dirty["locations"][0]["range"],
            json!({"start":{"line":3,"character":13},"end":{"line":3,"character":19}})
        );
        assert!(ws
            .dispatch(
                "navigation/definition",
                &json!({"path":path.join("Main.fs"),"line":4,"character":30,"documentVersion":1})
            )
            .is_err());
        ws.dispatch("document/close", &json!({"path":path.join("Main.fs")}))
            .unwrap();
        assert_eq!(
            query(&mut ws, &path, "navigation/definition", 3, 30)["locations"],
            answer["locations"]
        );
        drop(ws);
        let mut ws = Workspace::open(&json!({"root":path})).unwrap();
        certify_string_environment(&path, &mut ws);
        assert_eq!(
            query(&mut ws, &path, "navigation/definition", 3, 30)["locations"],
            answer["locations"]
        );
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn instance_method_private_member_and_inaccessible_owner_still_refuse() {
        for source in [
            "module Main\ntype Journal() =\n    member private _.Append(value:string) = ()\ntype Other(log:Journal) =\n    member _.Run() = log.Append \"entry\"\n",
            "module Main\ntype private Journal() =\n    member private _.Append(value:string) = ()\nlet write (log:Journal) = log.Append \"entry\"\n",
            "module Main\nmodule Owner =\n    type private Journal() =\n        member _.Append(value:string) = ()\nmodule Consumer =\n    let write (log:Owner.Journal) = log.Append \"entry\"\n",
        ] {
            let (path, mut ws) = workspace(source);
            certify_string_environment(&path, &mut ws);
            let (line, text) = source.lines().enumerate().last().unwrap();
            let answer = query(&mut ws, &path, "navigation/definition", line, text.rfind("Append").unwrap());
            assert_ne!(answer["completeness"], "exact", "{source}\n{answer}");
            drop(ws);
            fs::remove_dir_all(path).unwrap();
        }
    }

    #[test]
    fn instance_method_applicability_uses_receiver_and_parameter_identities() {
        let head = "module Main\ntype Journal() =\n    member _.Append(value:string) = ()\n";
        for tail in [
            "let write (log:Journal) = log.Append \"entry\"\n",
            "type Worker(log:Journal) =\n    member _.Run() = log.Append \"entry\"\n",
            "type Worker(log:Journal) =\n    member _.Run() =\n        task {\n            log.Append \"entry\"\n        }\n",
            "type IWork =\n    abstract Run: unit -> unit\ntype Worker(log:Journal) =\n    interface IWork with\n        member _.Run() = log.Append \"entry\"\n",
        ] {
            let source = format!("{head}{tail}");
            let (path, mut ws) = workspace(&source);
            certify_string_environment(&path, &mut ws);
            let (line, text) = source.lines().enumerate().find(|(_, l)| l.contains("log.Append")).unwrap();
            let answer = query(&mut ws, &path, "navigation/definition", line, text.find("Append").unwrap());
            assert_eq!(answer["completeness"], "exact", "{source}\n{answer}");
            assert_eq!(answer["locations"], json!([{"uri":project::uri(path.join("Main.fs").to_str().unwrap()),"range":{"start":{"line":2,"character":13},"end":{"line":2,"character":19}}}]));
            drop(ws);
            fs::remove_dir_all(path).unwrap();
        }
    }

    #[test]
    fn instance_method_applicability_does_not_guess_unknown_or_shadowed_arguments() {
        let original = "module Main\ntype Journal() =\n    member _.Append(value:string) = ()\nlet write (log:Journal) = log.Append \"entry\"\n";
        for source in [
            original.replace("(log:Journal)", "log"),
            original.replace("\"entry\"", "1"),
            original.replace("log.Append", "(let log = 1 in log).Append"),
            original.replace("type Journal", "type string = int\ntype Journal"),
            original.replace("member _.Append", "member private _.Append"),
            original.replace("Journal() =", "Journal() =\n    inherit Parent()"),
            original.replace("Append(value:string)", "Append<'T>(value:'T)"),
            original.replace(
                "let write",
                "    member _.Append(value:obj) = ()\nlet write",
            ),
        ] {
            let (path, mut ws) = workspace(&source);
            certify_string_environment(&path, &mut ws);
            let (line, text) = source.lines().enumerate().last().unwrap();
            let answer = query(
                &mut ws,
                &path,
                "navigation/definition",
                line,
                text.rfind("Append").unwrap(),
            );
            assert_ne!(answer["completeness"], "exact", "{source}\n{answer}");
            drop(ws);
            fs::remove_dir_all(path).unwrap();
        }
    }

    #[test]
    fn instance_method_applicability_tracks_current_arguments_and_target_ranges() {
        let source = "module Main\ntype Journal() =\n    member _.Append(value:string) = ()\nlet write (log:Journal) = log.Append \"entry\"\n";
        let (path, mut ws) = workspace(source);
        certify_string_environment(&path, &mut ws);
        for (version, prefix, argument, exact) in [
            (1, "", "1", false),
            (2, "// shifted\n", "\"entry\"", true),
            (3, "", "1", false),
        ] {
            let text = format!("{prefix}{}", source.replace("\"entry\"", argument));
            ws.dispatch(
                "document/change",
                &json!({"path":path.join("Main.fs"),"version":version,"text":text}),
            )
            .unwrap();
            let line = if prefix.is_empty() { 3 } else { 4 };
            let col = text.lines().nth(line).unwrap().find("Append").unwrap();
            let params = json!({"path":path.join("Main.fs"),"line":line,"character":col,"documentVersion":version});
            let answer = ws.dispatch("navigation/definition", &params).unwrap();
            assert_eq!(answer["completeness"] == "exact", exact, "{answer}");
            if exact {
                assert_eq!(
                    answer["locations"][0]["range"],
                    json!({"start":{"line":3,"character":13},"end":{"line":3,"character":19}})
                );
            }
            let mut stale = params.clone();
            stale["documentVersion"] = json!(version - 1);
            assert!(ws.dispatch("navigation/definition", &stale).is_err());
        }
        ws.dispatch("document/close", &json!({"path":path.join("Main.fs")}))
            .unwrap();
        let answer = query(&mut ws, &path, "navigation/definition", 3, 30);
        assert_eq!(answer["completeness"], "exact", "{answer}");
        assert_eq!(
            answer["locations"][0]["range"],
            json!({"start":{"line":2,"character":13},"end":{"line":2,"character":19}})
        );
        drop(ws);
        let mut restarted = Workspace::open(&json!({"root":path})).unwrap();
        certify_string_environment(&path, &mut restarted);
        let answer = query(&mut restarted, &path, "navigation/definition", 3, 30);
        assert_eq!(answer["completeness"], "exact", "{answer}");
        assert_eq!(
            answer["locations"][0]["range"],
            json!({"start":{"line":2,"character":13},"end":{"line":2,"character":19}})
        );
        assert_eq!(restarted.index.counters.helper_starts, 0);
        drop(restarted);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn source_qualified_static_member_hover_remains_repository_owned() {
        let source="namespace Main\nmodule LocalSystem =\n    module System =\n        type String =\n            static member IsNullOrEmpty (_value:string) = false\n    let value=System.String.IsNullOrEmpty \"\"\n";
        let (path, mut ws) = workspace(source);
        certify_type_names(&path, &mut ws, json!({}));
        let inventory = path.join("type-inventory.json");
        let mut environment: Value =
            serde_json::from_slice(&fs::read(&inventory).unwrap()).unwrap();
        environment["scopeNames"] =
            json!({"System":[{"sourceFullName":"System","kind":"namespace","enclosingScope":""}]});
        fs::write(inventory, serde_json::to_vec(&environment).unwrap()).unwrap();
        let col = source
            .lines()
            .nth(5)
            .unwrap()
            .find("IsNullOrEmpty")
            .unwrap();
        let result = query(&mut ws, &path, "navigation/hover", 5, col);
        assert_eq!(result["completeness"], "exact", "{result}");
        assert_eq!(result["ownership"], "workspace", "{result}");
        assert!(result["hover"].is_null());
        let refs = query(&mut ws, &path, "navigation/references", 5, col);
        assert_eq!(refs["completeness"], "exact", "{refs}");
        assert_eq!(refs["locations"].as_array().unwrap().len(), 1, "{refs}");
        assert_eq!(
            refs["locations"][0]["range"],
            json!({
                "start":{"line":5,"character":14},
                "end":{"line":5,"character":col + "IsNullOrEmpty".len()}
            })
        );
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn a_source_module_function_can_win_over_a_same_named_static_method() {
        let (path, mut ws) = workspace(
            "module Main\nmodule C =\n    let M b=b\ntype C = static member M(x:int)=x\nlet caller x = C.M(x=x)\n",
        );
        certify_type_names(&path, &mut ws, json!({}));
        let head = query(&mut ws, &path, "navigation/definition", 4, 17);
        assert_eq!(head["completeness"], "exact", "{head}");
        assert_eq!(
            head["locations"][0]["range"]["start"],
            json!({"line":2,"character":8})
        );
        let refs = query(&mut ws, &path, "navigation/references", 3, 23);
        assert_eq!(refs["completeness"], "exact", "{refs}");
        assert_eq!(refs["locations"], json!([]));
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn unique_static_method_propagates_a_proven_record_return() {
        let source="module Main\ntype Input={Text:string}\ntype First={Name:string}\ntype Second={Name:string}\ntype Factory =\n    static member Create(input:Input) : First = {Name=input.Text}\nlet read (input:Input)=\n    let created=Factory.Create input\n    created.Name\n";
        let (path, mut ws) = workspace(source);
        let unprepared = query(&mut ws, &path, "navigation/definition", 7, 24);
        assert_eq!(unprepared["completeness"], "unavailable", "{unprepared}");
        certify_type_names(&path, &mut ws, json!({}));
        let method = query(&mut ws, &path, "navigation/definition", 7, 24);
        assert_eq!(method["completeness"], "exact", "{method}");
        assert_eq!(method["locations"][0]["range"]["start"]["line"], 5);
        let result = query(&mut ws, &path, "navigation/definition", 8, 12);
        assert_eq!(result["completeness"], "exact", "{result}");
        assert_eq!(result["locations"][0]["range"]["start"]["line"], 2);
        let refs = query(&mut ws, &path, "navigation/references", 2, 12);
        assert_eq!(refs["completeness"], "exact", "{refs}");
        assert_eq!(refs["locations"].as_array().unwrap().len(), 2, "{refs}");
        let fresh = source.replace(" : First", "");
        ws.dispatch(
            "document/change",
            &json!({"path":path.join("Main.fs"),"text":fresh,"version":1}),
        )
        .unwrap();
        let result = query(&mut ws, &path, "navigation/definition", 8, 12);
        assert_eq!(
            result["completeness"], "unavailable",
            "A receiver expression is outside the initial literal group envelope: {result}"
        );
        let literal = fresh.replace("input.Text", "\"fixed\"");
        ws.dispatch(
            "document/change",
            &json!({"path":path.join("Main.fs"),"text":literal,"version":2}),
        )
        .unwrap();
        let result = query(&mut ws, &path, "navigation/definition", 8, 12);
        assert_eq!(result["completeness"], "exact", "{result}");
        assert_eq!(result["locations"][0]["range"]["start"]["line"], 3);
        let constrained = fresh.replace(
            "type Factory =",
            "type Factory =\n    static member Force() : First = Factory.Create({Text=\"x\"})",
        );
        ws.dispatch(
            "document/change",
            &json!({"path":path.join("Main.fs"),"text":constrained,"version":3}),
        )
        .unwrap();
        let result = query(&mut ws, &path, "navigation/definition", 9, 12);
        assert_eq!(
            result["completeness"], "unavailable",
            "Earlier constraints cannot be replaced by fresh label inference: {result}"
        );
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn physical_nominal_attribute_identity_needs_no_rendered_catalog() {
        use sha2::{Digest, Sha256};
        let source="module Main\nopen External\n[<Plain>]\ntype Record={Name:string}\nlet value={Name=\"x\"}\nlet read (item:Record)=item.Name\n";
        for nominal in [Some(true), Some(false), None] {
            let (path, mut ws) = workspace(source);
            ws.ensure_model().unwrap();
            let assembly = path.join("External.dll");
            fs::write(&assembly, b"certified fixture assembly").unwrap();
            ws.model.projects[0].evaluation = "design-time-fsc-arguments".into();
            ws.model.projects[0].reference_bindings =
                vec![json!({"path":assembly,"identity":"External","isWorkspace":false})];
            ws.model.projects[0].assembly_references =
                vec![assembly.to_string_lossy().into_owned()];
            ws.model.projects[0].compiler_args = vec![format!("-r:{}", assembly.display())];
            let mut entry = json!({"identity":{"assemblyPath":assembly,"assemblyName":"External","fullName":"External.PlainAttribute"},"sourceFullName":"External.PlainAttribute","genericArity":0,"isAbbreviation":false});
            if let Some(nominal) = nominal {
                entry["isNominal"] = json!(nominal);
            }
            let environment = crate::certified_metadata_fixture(
                json!({"schemaVersion":1,"factsVersion":2,"kind":"builtin-environment","completeness":"exact","typeNameInventory":"all-external-type-declarations","certificateScope":"selected-reference-declaration-inventory","inputHashes":[{"path":assembly,"sha256":format!("{:x}",Sha256::digest(fs::read(&assembly).unwrap()))}],"referenceBindings":[{"path":assembly,"identity":"External"}],"workspaceAssemblies":[],"types":{},"patterns":{},"typeNames":{"PlainAttribute":[entry]}}),
            );
            let environment_path = path.join("environment.json");
            fs::write(&environment_path, serde_json::to_vec(&environment).unwrap()).unwrap();
            ws.builtin_path = Some(environment_path.to_str().unwrap().into());
            let result = query(&mut ws, &path, "navigation/definition", 4, 11);
            assert_eq!(
                result["completeness"],
                if nominal == Some(true) {
                    "exact"
                } else {
                    "unavailable"
                },
                "{result}"
            );
            if nominal == Some(true) {
                assert_eq!(result["locations"][0]["range"]["start"]["line"], 3);
                assert_eq!(result["builtinDependent"], true);
            }
            assert!(
                !ws.catalog_loaded,
                "Nominal identity does not need rendered metadata"
            );
            let typed = query(
                &mut ws,
                &path,
                "navigation/definition",
                5,
                source.lines().nth(5).unwrap().rfind("Name").unwrap(),
            );
            assert_eq!(
                typed["completeness"], "exact",
                "An unknown attribute must not block explicit receiver identity: {typed}"
            );
            drop(ws);
            fs::remove_dir_all(path).unwrap();
        }
    }
    #[test]
    fn closed_name_uncertainty_does_not_hide_later_fresh_record_labels() {
        let source="module Main\nmodule Constants =\n    let Algorithm = \"x\"\ntype First={Name:string}\ntype Second={Name:string}\ntype Factory =\n    static member Create() = {Name=\"value\"}\nlet fresh item = item.Name\n";
        let (path, mut ws) = workspace(source);
        for line in [6, 7] {
            let column = source.lines().nth(line).unwrap().rfind("Name").unwrap();
            let result = query(&mut ws, &path, "navigation/definition", line, column);
            assert_eq!(result["completeness"], "exact", "{result}");
            assert_eq!(
                result["locations"][0]["range"]["start"]["line"], 4,
                "{result}"
            );
        }
        let refs = query(&mut ws, &path, "navigation/references", 4, 13);
        assert_eq!(refs["completeness"], "exact", "{refs}");
        assert_eq!(refs["locations"].as_array().unwrap().len(), 2, "{refs}");
        let active = source.replace("module Constants =\n    let Algorithm", "let Algorithm");
        ws.dispatch(
            "document/change",
            &json!({"path":path.join("Main.fs"),"text":active,"version":1}),
        )
        .unwrap();
        let result = query(
            &mut ws,
            &path,
            "navigation/definition",
            5,
            active.lines().nth(5).unwrap().rfind("Name").unwrap(),
        );
        assert_eq!(
            result["completeness"], "unavailable",
            "Active ambiguity remains a barrier: {result}"
        );
        // An ended parser-recovery span has no such lexical-name guarantee.
        let mut parsed = crate::treesitter::parse(source);
        parsed.uncertain.push(crate::syntax::UncertainSpan {
            start: 0,
            end: 1,
            name: None,
            reason: "unknown recovered declaration".into(),
            binding_names: None,
            local_binding_scope: None,
        });
        let record = parsed
            .record_expressions
            .iter()
            .find(|r| r.fresh_method_result)
            .unwrap();
        assert!(ws
            .local_record_construction(
                path.join("Main.fs").to_str().unwrap(),
                &parsed,
                record.method_result.unwrap(),
                &record.fields
            )
            .is_none());
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn generic_record_field_substitution_keeps_nominal_identity() {
        let source="module Main\ntype Person = { Name:string }\ntype Company = { Name:int }\ntype Box<'T> = { Value:'T }\nlet p (box:Box<Person>) = box.Value.Name\nlet c (box:Box<Company>) = box.Value.Name\n";
        let (path, mut ws) = workspace(source);
        for (line, target) in [(4, 1), (5, 2)] {
            let def = query(
                &mut ws,
                &path,
                "navigation/definition",
                line,
                source.lines().nth(line).unwrap().rfind("Name").unwrap(),
            );
            assert_eq!(def["completeness"], "exact", "{def}");
            assert_eq!(def["locations"][0]["range"]["start"]["line"], target);
        }
        let refs = query(&mut ws, &path, "navigation/references", 1, 16);
        assert_eq!(refs["completeness"], "exact", "{refs}");
        assert_eq!(refs["locations"].as_array().unwrap().len(), 1, "{refs}");
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn long_alias_chain_uses_query_local_memo_without_reparsing() {
        let mut source =
            "module Main\ntype Record={Name:string}\nlet read (x:Record) =\n".to_string();
        let mut previous = "x".to_string();
        for i in 0..32 {
            let next = format!("a{i}");
            source.push_str(&format!("    let {next} = {previous}\n"));
            previous = next;
        }
        source.push_str(&format!("    {previous}.Name\n"));
        let (path, mut ws) = workspace(&source);
        let def = query(
            &mut ws,
            &path,
            "navigation/definition",
            35,
            source.lines().nth(35).unwrap().find("Name").unwrap(),
        );
        assert_eq!(def["completeness"], "exact", "{def}");
        assert_eq!(ws.index.counters.files_parsed, 1);
        assert!(!ws.type_proofs.exhausted);
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn genuinely_fresh_formal_uses_ordered_local_labels_but_prior_constraints_do_not() {
        let source="module Main\ntype R={Length:int}\nlet read value = value.Length\nlet constrained value =\n    System.String.IsNullOrEmpty(value) |> ignore\n    value.Length\n";
        let (path, mut ws) = workspace(source);
        let def = query(
            &mut ws,
            &path,
            "navigation/definition",
            2,
            source.lines().nth(2).unwrap().rfind("Length").unwrap(),
        );
        assert_eq!(def["completeness"], "exact", "{def}");
        assert_eq!(def["locations"][0]["range"]["start"]["line"], 1);
        let def = query(
            &mut ws,
            &path,
            "navigation/definition",
            5,
            source.lines().nth(5).unwrap().rfind("Length").unwrap(),
        );
        assert_eq!(
            def["completeness"], "unavailable",
            "Prior constraints must not guess R: {def}"
        );
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn raw_literal_defines_require_evaluated_cross_project_visibility() {
        let source = "module Main\nopen Library\nlet read (person:Person)=person.Name\n";
        let (path, ws) = workspace(source);
        drop(ws);
        let library = path.join("library");
        fs::create_dir(&library).unwrap();
        fs::write(
            library.join("Library.fs"),
            "module Library\ntype Person={Name:string}\n",
        )
        .unwrap();
        fs::write(library.join("Library.fsproj"),r#"<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><TargetFramework>net10.0</TargetFramework><DefineConstants>FIRST</DefineConstants></PropertyGroup><ItemGroup><Compile Include="Library.fs"/></ItemGroup></Project>"#).unwrap();
        fs::write(path.join("Main.fsproj"),r#"<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><TargetFramework>net10.0</TargetFramework><DefineConstants>SECOND</DefineConstants></PropertyGroup><ItemGroup><ProjectReference Include="library/Library.fsproj"/><Compile Include="Main.fs"/></ItemGroup></Project>"#).unwrap();
        let mut ws = Workspace::open(&json!({"root":path})).unwrap();
        let def = query(
            &mut ws,
            &path,
            "navigation/definition",
            2,
            source.lines().nth(2).unwrap().rfind("Name").unwrap(),
        );
        assert_ne!(
            def["completeness"], "exact",
            "Raw literal properties do not certify compiler reference visibility: {def}"
        );
        // Keep the original positive target under an explicitly evaluated
        // reference model, rather than counting the new raw refusal as a pass.
        use sha2::{Digest, Sha256};
        let mut manifest = serde_json::to_value(&ws.model).unwrap();
        manifest["assemblyOwnershipVersion"] = json!(1);
        manifest["completeness"] = json!("exact");
        manifest["inputHashes"] = json!(ws.model.projects.iter().map(|p| json!({"path":p.path,"sha256":format!("{:x}",Sha256::digest(fs::read(&p.path).unwrap()))})).collect::<Vec<_>>());
        for project in manifest["projects"].as_array_mut().unwrap() {
            project["evaluation"] = json!("design-time-fsc-arguments");
            project["membershipReusable"] = json!(true);
            project["environmentCertificate"] = crate::project::environment::empty_certificate();
            project["sourceMembership"] = json!([]);
            let output =
                std::path::Path::new(project["path"].as_str().unwrap()).with_extension("dll");
            project["sourceAssemblyPaths"] = json!([output]);
            let edges = project["references"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| {
                    let image = std::path::Path::new(p.as_str().unwrap()).with_extension("dll");
                    json!({"projectPath":p,"assemblyPaths":[image],"referenceOutputAssembly":true})
                })
                .collect::<Vec<_>>();
            let images = edges
                .iter()
                .map(|e| e["assemblyPaths"][0].clone())
                .collect::<Vec<_>>();
            project["projectReferenceBindings"] = json!(edges);
            project["assemblyReferences"] = json!(images);
            project["workspaceAssemblyReferences"] = json!(images);
            project["referenceBindings"] = json!(images
                .iter()
                .map(|p| json!({"path":p,"isWorkspace":true}))
                .collect::<Vec<_>>());
            project["compilerArgs"] = json!(images
                .iter()
                .map(|p| format!("-r:{}", p.as_str().unwrap()))
                .collect::<Vec<_>>());
        }
        ws.model = project::Model::from_evaluated(path.to_str().unwrap(), &manifest).unwrap();
        ws.refresh_context().unwrap();
        ws.refresh_snapshot().unwrap();
        let def = query(
            &mut ws,
            &path,
            "navigation/definition",
            2,
            source.lines().nth(2).unwrap().rfind("Name").unwrap(),
        );
        assert_eq!(def["completeness"], "exact", "{def}");
        assert_eq!(
            def["locations"],
            json!([{"uri":project::uri(library.join("Library.fs").to_str().unwrap()),"range":{"start":{"line":1,"character":13},"end":{"line":1,"character":17}}}])
        );
        assert!(def["locations"][0]["uri"]
            .as_str()
            .unwrap()
            .ends_with("/Library.fs"));
        assert!(ws.model.projects.iter().any(|p| p.defines == ["FIRST"]));
        drop(ws);
        fs::write(library.join("Library.fs"),"module Library\n#if FIRST\ntype Person={Name:string}\n#else\ntype Person={Name:int}\n#endif\n").unwrap();
        let mut ws = Workspace::open(&json!({"root":path})).unwrap();
        let def = query(
            &mut ws,
            &path,
            "navigation/definition",
            2,
            source.lines().nth(2).unwrap().rfind("Name").unwrap(),
        );
        assert_eq!(def["completeness"], "unavailable", "{def}");
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn cross_file_opened_type_precedes_namespace_type_and_merges_module_candidates() {
        for nearer_empty in [false, true] {
            let source = if nearer_empty {
                "namespace Shared\nmodule Use=\n    module Other=\n        type Widget={Other:int}\n    open Other\n    let read (p:Person)=p.Name\n"
            } else {
                "namespace Shared\nmodule Use=\n    open Other\n    let read (p:Person)=p.Name\n"
            };
            let (path, ws) = workspace(source);
            drop(ws);
            fs::write(path.join("A.fs"),"namespace Shared\ntype Person={Name:string}\nmodule Other=\n    type Person={Name:int}\n").unwrap();
            fs::write(path.join("Main.fsproj"),r#"<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><TargetFramework>net10.0</TargetFramework></PropertyGroup><ItemGroup><Compile Include="A.fs"/><Compile Include="Main.fs"/></ItemGroup></Project>"#).unwrap();
            let mut ws = Workspace::open(&json!({"root":path})).unwrap();
            let line = source.lines().count() - 1;
            if nearer_empty {
                let unknown = query(
                    &mut ws,
                    &path,
                    "navigation/definition",
                    line,
                    source.lines().nth(line).unwrap().rfind("Name").unwrap(),
                );
                assert_eq!(
                    unknown["completeness"], "unavailable",
                    "An open source module is not a closed external namespace: {unknown}"
                );
                certify_type_names(&path, &mut ws, json!({}));
            }
            let def = query(
                &mut ws,
                &path,
                "navigation/definition",
                line,
                source.lines().nth(line).unwrap().rfind("Name").unwrap(),
            );
            assert_eq!(def["completeness"], "exact", "{def}");
            assert_eq!(def["locations"][0]["range"]["start"]["line"], 3, "{def}");
            drop(ws);
            fs::remove_dir_all(path).unwrap();
        }
    }
    #[test]
    fn merged_external_namespace_blocks_earlier_local_type_without_catalog() {
        let source="namespace Shared\nmodule Other=\n    type Widget={Other:int}\nmodule Use=\n    type Person={Name:string}\n    open Shared.Other\n    let read (p:Person)=p.Name\n";
        for external in [false, true] {
            let (path, mut ws) = workspace(source);
            let entries = if external {
                json!({"Person":[{"identity":{"assemblyPath":"/external/Person.dll","assemblyName":"External","fullName":"Shared.Other.Person"},"sourceFullName":"Shared.Other.Person","genericArity":0,"isAbbreviation":false,"isNominal":true}]})
            } else {
                json!({})
            };
            certify_type_names(&path, &mut ws, entries);
            let column = source.lines().nth(6).unwrap().rfind("Name").unwrap();
            let result = query(&mut ws, &path, "navigation/definition", 6, column);
            assert_eq!(
                result["completeness"],
                if external { "unavailable" } else { "exact" },
                "{result}"
            );
            if !external {
                assert_eq!(result["locations"][0]["range"]["start"]["line"], 4);
            }
            assert_eq!(result["builtinDependent"], true);
            drop(ws);
            fs::remove_dir_all(path).unwrap();
        }
    }
    #[test]
    fn external_open_absence_preserves_nested_field_declaration_origin() {
        let source = "module Main\nmodule First=\n    type Scope={Name:string}\nmodule Second=\n    type Scope={Name:int}\nmodule Definition=\n    open First\n    open External\n    type Alias=Scope\n    type Holder={Value:Alias}\n    type Generic<'T>={Value:'T}\nmodule Caller=\n    open Definition\n    open Second\n    let read (x:Holder)=x.Value.Name\n    let generic (x:Generic<First.Scope>)=x.Value.Name\n";
        for variant in ["absent", "direct", "auto-open", "unknown-scope"] {
            let (path, mut ws) = workspace(source);
            let column = source.lines().nth(14).unwrap().rfind("Name").unwrap();
            let unknown = query(&mut ws, &path, "navigation/definition", 14, column);
            assert_eq!(unknown["completeness"], "unavailable", "{unknown}");
            let types = match variant {
                "direct" => {
                    json!({"Scope":[{"sourceFullName":"External.Scope","genericArity":0,"isNominal":true,"isAbbreviation":false,"identity":{"assemblyPath":"/external/Types.dll","assemblyName":"Types","fullName":"External.Scope"}}]})
                }
                "auto-open" => {
                    json!({"Scope":[{"sourceFullName":"External.Hidden.Scope","genericArity":0,"isNominal":true,"isAbbreviation":false,"identity":{"assemblyPath":"/external/Types.dll","assemblyName":"Types","fullName":"External.Hidden.Scope"}}]})
                }
                _ => json!({}),
            };
            certify_type_names(&path, &mut ws, types);
            let env_path = path.join("type-inventory.json");
            let mut env: Value =
                serde_json::from_str(&fs::read_to_string(&env_path).unwrap()).unwrap();
            env["scopeNames"] = json!({"External":[{"kind":"namespace","sourceFullName":"External","enclosingScope":"","autoOpen":false}],"Hidden":[{"kind":"module","sourceFullName":"External.Hidden","enclosingScope":"External","autoOpen":true}]});
            if variant == "unknown-scope" {
                env.as_object_mut().unwrap().remove("scopeNameInventory");
            }
            fs::write(&env_path, env.to_string()).unwrap();
            let result = query(&mut ws, &path, "navigation/definition", 14, column);
            assert_eq!(
                result["completeness"],
                if variant == "absent" {
                    "exact"
                } else {
                    "unavailable"
                },
                "{variant}: {result}"
            );
            if variant == "absent" {
                assert_eq!(result["locations"][0]["range"]["start"]["line"],2,"The field alias is resolved at its declaration, before Caller opens Second: {result}");
                assert_eq!(
                    result["builtinDependent"], true,
                    "Negative external-name proof must remain a dependency: {result}"
                );
                let generic = query(
                    &mut ws,
                    &path,
                    "navigation/definition",
                    15,
                    source.lines().nth(15).unwrap().rfind("Name").unwrap(),
                );
                assert_eq!(generic["completeness"], "exact", "{generic}");
                assert_eq!(generic["locations"][0]["range"]["start"]["line"], 2);
            }
            drop(ws);
            fs::remove_dir_all(path).unwrap();
        }
    }

    #[test]
    fn module_abbreviations_capture_declaration_scope_and_remain_additive() {
        let source="module Main\nmodule First=\n    let value=1\n    let onlyFirst=11\nmodule Second=\n    let value=2\nmodule Alias=First\nmodule Alias=Second\nlet selected=Alias.value\nlet earlier=Alias.onlyFirst\nmodule Child=\n    module Second=\n        let value=3\n    let captured=Alias.value\n";
        let (path, mut ws) = workspace(source);
        for (line, col, target) in [(8, 19, 5), (9, 18, 3), (13, 23, 5)] {
            let def = query(&mut ws, &path, "navigation/definition", line, col);
            assert_eq!(def["completeness"], "exact", "{def}");
            assert_eq!(
                def["locations"][0]["range"]["start"]["line"], target,
                "{def}"
            );
        }
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn source_type_positions_and_qualified_values_preserve_declaration_identity() {
        let source="module Main\ntype Person={Name:string}\ntype Alias=Person\nmodule Values=\n    let selected:Person={Name=\"x\"}\nlet read=Values.selected.Name\n";
        let (path, mut ws) = workspace(source);
        for (line, col, target) in [(2, 12, 1), (5, 26, 1)] {
            let def = query(&mut ws, &path, "navigation/definition", line, col);
            assert_eq!(def["completeness"], "exact", "{def}");
            assert_eq!(
                def["locations"][0]["range"]["start"]["line"], target,
                "{def}"
            );
        }
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn virtual_declaration_routes_to_slot_while_calls_route_to_implementation() {
        let source="module Main\n[<AbstractClass>]\ntype Base()=\n    abstract Name:string\n    default _.Name=\"base\"\ntype Derived()=\n    inherit Base()\n    override _.Name=\"derived\"\nlet read (x:Derived)=x.Name\n";
        let (path, mut ws) = workspace(source);
        for (line, col, target) in [(4, 14, 3), (7, 15, 3), (8, 23, 7)] {
            let def = query(&mut ws, &path, "navigation/definition", line, col);
            assert_eq!(def["completeness"], "exact", "{def}");
            assert_eq!(
                def["locations"][0]["range"]["start"]["line"], target,
                "{def}"
            );
        }
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn signature_pairs_separate_public_identity_from_definition_toggle() {
        let (path, ws) = workspace(
            "module Consumer\nopen Contracts\nlet created=create \"Ada\"\nlet read=created.Name\n",
        );
        drop(ws);
        fs::write(path.join("Contracts.fsi"),"module Contracts\ntype Person={Name:string;Age:int}\nval create:name:string -> Person\n").unwrap();
        fs::write(path.join("Contracts.fs"),"module Contracts\ntype Person={Name:string;Age:int}\nlet create name={Name=name;Age=1}\n").unwrap();
        fs::write(path.join("Main.fsproj"),r#"<Project Sdk="Microsoft.NET.Sdk"><ItemGroup><Compile Include="Contracts.fsi"/><Compile Include="Contracts.fs"/><Compile Include="Main.fs"/></ItemGroup></Project>"#).unwrap();
        let mut ws = Workspace::open(&json!({"root":path})).unwrap();
        for (file, line, column, target) in [
            ("Contracts.fsi", 1, 13, "Contracts.fs"),
            ("Contracts.fs", 1, 13, "Contracts.fsi"),
            ("Contracts.fs", 2, 18, "Contracts.fsi"),
            ("Main.fs", 3, 17, "Contracts.fsi"),
            ("Contracts.fsi", 2, 5, "Contracts.fs"),
            ("Contracts.fs", 2, 5, "Contracts.fsi"),
        ] {
            let value = ws
                .dispatch(
                    "navigation/definition",
                    &json!({"path":path.join(file),"line":line,"character":column}),
                )
                .unwrap();
            assert_eq!(
                value["completeness"], "exact",
                "{file}:{line}:{column} {value}"
            );
            assert!(
                value["locations"][0]["uri"]
                    .as_str()
                    .unwrap()
                    .ends_with(target),
                "{value}"
            );
        }
        let refs=ws.dispatch("navigation/references",&json!({"path":path.join("Contracts.fsi"),"line":1,"character":13,"includeDeclaration":true})).unwrap();
        assert_eq!(refs["completeness"], "exact", "{refs}");
        assert_eq!(refs["locations"].as_array().unwrap().len(), 4, "{refs}");
        let refs=ws.dispatch("navigation/references",&json!({"path":path.join("Contracts.fsi"),"line":2,"character":5,"includeDeclaration":true})).unwrap();
        assert_eq!(refs["completeness"], "exact", "{refs}");
        assert_eq!(refs["locations"].as_array().unwrap().len(), 3, "{refs}");
        drop(ws);
        fs::remove_dir_all(path).unwrap();
    }
}
