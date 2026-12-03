//! Source-local parameter and narrow match-binder proofs. No workspace, project, index or library reads.
//! Unsupported roles return None; this is not the general lexical fallback.
#[path = "document_types.rs"]
mod document_types;
use crate::cancellation::CancellationToken;
use serde::Serialize;
use std::{
    ops::ControlFlow,
    time::{Duration, Instant},
};
use tree_sitter::{Node, ParseOptions, Parser};

pub const PROOF_VERSION: &str = "document-local-lexical-binder-v8";
pub const PARSER_FINGERPRINT: &str = "tree-sitter-fsharp-0.3.13:00943a441bd59446ed9d321f3e0e09402ec3069c623890fc0b1893717d001302:abi15";
const MAX_SOURCE_BYTES: usize = 256 * 1024;
const MAX_NODES: usize = 50_000;
const MAX_DEPTH: usize = 64;
const MAX_REFERENCES: usize = 4096;
// Each wire location repeats its URI. Bound expansion even when a raw protocol
// client supplies a path far longer than a filesystem would accept.
const MAX_LOCATION_URI_BYTES: usize = 4 * 1024 * 1024;
const PARSE_TIME: Duration = Duration::from_millis(100);
const TOTAL_TIME: Duration = Duration::from_millis(150);

#[derive(Clone, Copy, Debug)]
pub struct Snapshot<'a> {
    pub uri: &'a str,
    pub source: &'a str,
    pub version: i64,
    /// Computed by the index from these exact bytes at document acknowledgement.
    pub source_hash: &'a str,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Position {
    pub line: u32,
    pub character: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Range {
    pub start: Position,
    pub end: Position,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Definition,
    References { include_declaration: bool },
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Location {
    pub uri: String,
    pub range: Range,
}
#[derive(Clone, Debug, Serialize)]
pub struct LocalAnswer {
    pub locations: Vec<Location>,
    pub declaration: Range,
    /// A completed definition traversal found exactly one use at the cursor.
    #[serde(skip)]
    pub sole_use: Option<Range>,
    pub body_start: usize,
    pub body_end: usize,
    pub document_version: i64,
    pub source_hash: String,
    pub proof_version: &'static str,
    pub parser_fingerprint: &'static str,
    pub source_bytes: usize,
    pub visited_nodes: usize,
}

fn children(n: Node<'_>) -> Vec<Node<'_>> {
    let mut c = n.walk();
    n.named_children(&mut c)
        .filter(|n| !matches!(n.kind(), "line_comment" | "block_comment" | "xml_doc"))
        .collect()
}
fn raw<'a>(n: Node<'_>, s: &'a str) -> &'a str {
    &s[n.byte_range()]
}
fn ordinary_name(s: &str) -> bool {
    !s.starts_with("op_")
        && s.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'\'')
}
fn token(n: Node<'_>, kind: &str) -> bool {
    let mut c = n.walk();
    let found = n.children(&mut c).any(|n| n.kind() == kind);
    found
}
fn type_annotation(n: Node<'_>) -> bool {
    !n.has_error()
        && matches!(
            n.kind(),
            "simple_type"
                | "generic_type"
                | "postfix_type"
                | "compound_type"
                | "function_type"
                | "paren_type"
                | "list_type"
        )
}
fn pattern<'a>(mut n: Node<'a>, s: &str) -> Option<Node<'a>> {
    for _ in 0..8 {
        if n.has_error() || n.is_missing() {
            return None;
        }
        let cs = children(n);
        match n.kind() {
            "identifier" => return ordinary_name(raw(n, s)).then_some(n),
            "identifier_pattern"
            | "long_identifier_or_op"
            | "long_identifier"
            | "paren_pattern"
                if cs.len() == 1 =>
            {
                n = cs[0]
            }
            "typed_pattern" if cs.len() == 2 && type_annotation(cs[1]) => n = cs[0],
            _ => return None,
        }
    }
    None
}
fn parameters<'a>(n: Node<'a>, s: &str) -> Option<Vec<Node<'a>>> {
    if n.kind() != "argument_patterns" {
        return None;
    }
    let args = children(n);
    if args.len() > 32 {
        return None;
    }
    let mut result = Vec::new();
    for arg in args {
        let id = pattern(arg, s)?;
        if result
            .iter()
            .any(|previous| raw(*previous, s) == raw(id, s))
        {
            return None;
        }
        result.push(id);
    }
    (!result.is_empty()).then_some(result)
}
#[derive(Clone)]
struct Binding<'a> {
    name: &'a str,
    id: usize,
}
#[derive(Clone)]
struct Candidate<'a> {
    node: Node<'a>,
    body: Node<'a>,
    parameters: Vec<Node<'a>>,
    local_refs: bool,
    restricted_body: bool,
}
fn function<'a>(n: Node<'a>, s: &str) -> Option<(Node<'a>, Node<'a>, Vec<Node<'a>>)> {
    if n.kind() != "function_or_value_defn"
        || n.has_error()
        || token(n, "rec")
        || token(n, "let!")
        || token(n, "and")
        || !token(n, "let")
    {
        return None;
    }
    let cs = children(n);
    // Type annotations and access modifiers do not change value-parameter scope.
    // Keep recursive groups, constraints, attributes and unknown headers out.
    if !(cs.len() == 2 || (cs.len() == 3 && type_annotation(cs[1])))
        || cs[0].kind() != "function_declaration_left"
    {
        return None;
    }
    let left: Vec<_> = children(cs[0])
        .into_iter()
        .filter(|n| n.kind() != "access_modifier")
        .collect();
    if left.len() != 2
        || left[0].kind() != "identifier"
        || !ordinary_name(raw(left[0], s))
        || token(cs[0], "inline")
    {
        return None;
    }
    let params = parameters(left[1], s)?;
    let body = n.child_by_field_name("body")?;
    (body.id() == cs.last()?.id()).then_some((left[0], body, params))
}
fn lambda<'a>(n: Node<'a>, s: &str) -> Option<(Node<'a>, Vec<Node<'a>>)> {
    let cs = children(n);
    if n.kind() != "fun_expression" || n.has_error() || cs.len() != 2 {
        return None;
    }
    Some((cs[1], parameters(cs[0], s)?))
}
// One unguarded ordinary match arm, never a generic pattern
// binder or a computation-expression rule. The whole RHS must still pass Work.
fn singleton_array_rule<'a>(n: Node<'a>, s: &str) -> Option<(Node<'a>, Node<'a>)> {
    if n.kind() != "rule" || n.has_error() || n.child_by_field_name("guard").is_some() {
        return None;
    }
    let rules = n.parent()?;
    let owner = rules.parent()?;
    if rules.kind() != "rules" || owner.kind() != "match_expression" || token(owner, "match!") {
        return None;
    }
    let pat = n.child_by_field_name("pattern")?;
    let body = n.child_by_field_name("block")?;
    let cs = children(n);
    if cs.len() != 2
        || cs[0].id() != pat.id()
        || cs[1].id() != body.id()
        || pat.kind() != "array_pattern"
    {
        return None;
    }
    let elements = children(pat);
    if elements.len() != 1 {
        return None;
    }
    let mut binder = elements[0];
    for _ in 0..8 {
        if binder.has_error() || binder.is_missing() {
            return None;
        }
        if binder.kind() == "identifier" {
            return ordinary_name(raw(binder, s)).then_some((body, binder));
        }
        if !matches!(
            binder.kind(),
            "identifier_pattern" | "long_identifier_or_op" | "long_identifier"
        ) {
            return None;
        }
        let nested = children(binder);
        if nested.len() != 1 {
            return None;
        }
        binder = nested[0];
    }
    None
}
// A local value's complete name domain is its explicit continuation, not its
// initializer. Reuse Work only after certifying this narrow nonrecursive shape.
fn local_value_continuation<'a>(n: Node<'a>, s: &str) -> Option<(Node<'a>, Node<'a>)> {
    if n.kind() != "declaration_expression" || n.has_error() || !local_function(n) {
        return None;
    }
    let next = n.child_by_field_name("in")?;
    let cs = children(n);
    if cs.len() != 2 || cs[1].id() != next.id() || cs[0].kind() != "function_or_value_defn" {
        return None;
    }
    let def = cs[0];
    if !token(def, "let")
        || ["rec", "and", "use", "let!", "use!", "inline", "mutable"]
            .iter()
            .any(|k| token(def, k))
    {
        return None;
    }
    let ds = children(def);
    if ds.len() != 2
        || ds[0].kind() != "value_declaration_left"
        || def.child_by_field_name("body")?.id() != ds[1].id()
    {
        return None;
    }
    let left = ds[0];
    if ["mutable", "inline"].iter().any(|k| token(left, k)) {
        return None;
    }
    let parts = children(left);
    if parts.len() != 1 {
        return None;
    }
    let mut binder = parts[0];
    for _ in 0..8 {
        if binder.has_error() || binder.is_missing() {
            return None;
        }
        if binder.kind() == "identifier" {
            return ordinary_name(raw(binder, s)).then_some((next, binder));
        }
        if !matches!(
            binder.kind(),
            "identifier_pattern" | "long_identifier_or_op" | "long_identifier"
        ) {
            return None;
        }
        let nested = children(binder);
        if nested.len() != 1 {
            return None;
        }
        binder = nested[0];
    }
    None
}

fn local_function(n: Node<'_>) -> bool {
    let mut child = n;
    while let Some(parent) = child.parent() {
        if matches!(
            parent.kind(),
            "named_module" | "module_defn" | "namespace" | "file" | "type_extension_elements"
        ) {
            return false;
        }
        if parent.kind() == "fun_expression" {
            return children(parent).last().is_some_and(|body| {
                body.start_byte() <= n.start_byte() && n.end_byte() <= body.end_byte()
            });
        }
        if parent.kind() == "function_or_value_defn" {
            return parent.child_by_field_name("body").is_some_and(|body| {
                body.start_byte() <= n.start_byte() && n.end_byte() <= body.end_byte()
            });
        }
        child = parent;
    }
    false
}
fn argument_lambda(mut n: Node<'_>) -> bool {
    while let Some(parent) = n.parent() {
        if parent.kind() == "paren_expression" && children(parent).len() == 1 {
            n = parent;
            continue;
        }
        if parent.kind() != "application_expression" {
            return false;
        }
        let cs = children(parent);
        return cs.len() == 2 && cs[1].id() == n.id();
    }
    false
}
fn forbidden_context(mut n: Node<'_>) -> bool {
    let mut depth = 0;
    while let Some(p) = n.parent() {
        depth += 1;
        if depth > MAX_DEPTH {
            return true;
        }
        if matches!(
            p.kind(),
            "ce_expression"
                | "literal_expression"
                | "attribute"
                | "attributes"
                | "preproc_if"
                | "const"
                | "format_string"
                | "format_string_eval"
                | "format_triple_quoted_string"
        ) {
            return true;
        }
        n = p;
    }
    false
}
#[derive(Clone, Debug, Default, Serialize)]
pub struct Metrics {
    pub outcome: Option<&'static str>,
    pub parse_started: bool,
    pub parsed_bytes: usize,
    pub visited_nodes: usize,
    pub parse_elapsed_micros: u64,
    pub elapsed_micros: u64,
}
// Shared production decisions take explicit observations so boundary tests need
// neither sleeps nor relaxed budgets. Labels diagnose refusal, never prove a result.
fn parse_stop_reason(
    cancelled: bool,
    elapsed: Duration,
    memory_exhausted: bool,
) -> Option<&'static str> {
    if cancelled {
        Some("cancelled")
    } else if elapsed > PARSE_TIME {
        Some("parse-time-budget")
    } else if memory_exhausted {
        Some("parse-rss-budget")
    } else {
        None
    }
}
fn work_stop_reason(
    depth: usize,
    nodes: usize,
    cancelled: bool,
    elapsed: Duration,
) -> Option<&'static str> {
    if depth > MAX_DEPTH {
        Some("depth-budget")
    } else if nodes > MAX_NODES {
        Some("node-budget")
    } else if cancelled {
        Some("cancelled")
    } else if elapsed > TOTAL_TIME {
        Some("proof-time-budget")
    } else {
        None
    }
}
struct Work<'a, 'm> {
    source: &'a str,
    token: &'a CancellationToken,
    started: Instant,
    metrics: &'m mut Metrics,
    reject_case_separators: bool,
    definition_selection: Option<(usize, usize)>,
}
impl Work<'_, '_> {
    fn step(&mut self, depth: usize) -> bool {
        if !crate::document_budget::spend(1) {
            self.metrics.outcome = crate::document_budget::reason();
            return false;
        }
        self.metrics.visited_nodes += 1;
        let reason = work_stop_reason(
            depth,
            self.metrics.visited_nodes,
            self.token.is_cancelled(),
            self.started.elapsed(),
        );
        if let Some(reason) = reason {
            self.metrics.outcome = Some(reason);
        }
        reason.is_none()
    }
    // Tree-sitter can associate M(x=not x) as an application whose callee
    // contains the equality. Once inside an argument, keep this guard for
    // every visited descendant, regardless of the grouping of its RHS.
    fn expr(
        &mut self,
        n: Node<'_>,
        env: &[Binding<'_>],
        wanted: usize,
        uses: &mut Vec<(usize, usize)>,
        depth: usize,
        in_call_argument: bool,
    ) -> bool {
        if !self.step(depth) || n.has_error() || n.is_missing() {
            return false;
        }
        if self
            .definition_selection
            .is_some_and(|(start, end)| !(n.start_byte() <= start && end <= n.end_byte()))
        {
            return true;
        }
        let cs = children(n);
        match n.kind() {
            "long_identifier_or_op" | "long_identifier" => {
                if cs.first().is_some_and(|n| n.kind() == "long_identifier") {
                    // Multi-segment property paths may split the receiver into
                    // a nested long_identifier plus trailing field labels.
                    // Only the receiver can be a local value use.
                    return cs[1..].iter().all(|n| {
                        n.kind() == "identifier" && !raw(*n, self.source).starts_with("``")
                    }) && self.expr(cs[0], env, wanted, uses, depth + 1, in_call_argument);
                }
                if cs.is_empty() || cs.iter().any(|id| id.kind() != "identifier") {
                    return false;
                }
                // Escaped names can alias ordinary names. Refuse rather than
                // silently omit a reference until their full range contract lands.
                // The grammar can recover a grouped let/and as an application
                // whose head is the keyword `and`. It is not a value use.
                if cs.iter().any(|id| {
                    raw(*id, self.source).starts_with("``") || raw(*id, self.source) == "and"
                }) {
                    return false;
                }
                let first = cs[0];
                if env
                    .iter()
                    .rev()
                    .find(|b| b.name == raw(first, self.source))
                    .is_some_and(|b| b.id == wanted)
                {
                    if uses.len() == MAX_REFERENCES {
                        self.metrics.outcome = Some("reference-budget");
                        return false;
                    }
                    uses.push((first.start_byte(), first.end_byte()));
                }
                true
            }
            "dot_expression" => {
                let (Some(base), Some(field)) = (
                    n.child_by_field_name("base"),
                    n.child_by_field_name("field"),
                ) else {
                    return false;
                };
                if cs.len() != 2
                    || !matches!(field.kind(), "long_identifier_or_op" | "long_identifier")
                    || children(field)
                        .iter()
                        .any(|n| n.kind() != "identifier" || raw(*n, self.source).starts_with("``"))
                {
                    return false;
                }
                self.expr(base, env, wanted, uses, depth + 1, in_call_argument)
            }
            "const" => cs.len() == 1 && children(cs[0]).is_empty(),
            "unit" => cs.is_empty(),
            "paren_expression" => {
                cs.len() == 1 && self.expr(cs[0], env, wanted, uses, depth + 1, in_call_argument)
            }
            "tuple_expression"
            | "list_expression"
            | "array_expression"
            | "if_expression"
            | "elif_expression"
            | "sequential_expression" => cs
                .into_iter()
                .all(|child| self.expr(child, env, wanted, uses, depth + 1, in_call_argument)),
            "application_expression" => {
                cs.len() == 2
                    && cs.into_iter().enumerate().all(|(index, child)| {
                        self.expr(
                            child,
                            env,
                            wanted,
                            uses,
                            depth + 1,
                            in_call_argument || index > 0,
                        )
                    })
            }
            // Definition-only descent: certify the selected lexical path, never
            // infer a complete reference domain from unvisited branches.
            "match_expression" if self.definition_selection.is_some() && !token(n, "match!") => {
                cs.len() == 2
                    && cs[1].kind() == "rules"
                    && cs.into_iter().all(|child| {
                        self.expr(child, env, wanted, uses, depth + 1, in_call_argument)
                    })
            }
            "rules" if self.definition_selection.is_some() => cs
                .into_iter()
                .all(|child| self.expr(child, env, wanted, uses, depth + 1, in_call_argument)),
            "rule" if self.definition_selection.is_some() => {
                // Inline sibling arms can be recovered inside an infix RHS by
                // this grammar. Their binders are not in the current rule.
                self.reject_case_separators = true;
                let (Some(pat), Some(body)) = (
                    n.child_by_field_name("pattern"),
                    n.child_by_field_name("block"),
                ) else {
                    return false;
                };
                let mut nested = env.to_vec();
                if pat.kind() != "wildcard_pattern" {
                    let Some(binder) = pattern(pat, self.source) else {
                        return false;
                    };
                    nested.push(Binding {
                        name: raw(binder, self.source),
                        id: binder.start_byte(),
                    });
                }
                if let Some(guard) = n.child_by_field_name("guard") {
                    if !self.expr(guard, &nested, wanted, uses, depth + 1, in_call_argument) {
                        return false;
                    }
                }
                self.expr(body, &nested, wanted, uses, depth + 1, in_call_argument)
            }
            "infix_expression" => {
                if cs.len() != 3 || cs[1].kind() != "infix_op" {
                    return false;
                }
                let op = raw(cs[1], self.source);
                if op == "?" || op == "?<-" || (in_call_argument && op == "=")
                    // The pinned grammar can fold an inline sibling rule into
                    // this RHS. Never certify its names as this arm's uses.
                    || (self.reject_case_separators && matches!(op, "|" | "->"))
                {
                    return false;
                }
                self.expr(cs[0], env, wanted, uses, depth + 1, in_call_argument)
                    && self.expr(cs[2], env, wanted, uses, depth + 1, in_call_argument)
            }
            "fun_expression" => {
                let Some((body, params)) = lambda(n, self.source) else {
                    return false;
                };
                let mut nested = env.to_vec();
                nested.extend(params.iter().map(|id| Binding {
                    name: raw(*id, self.source),
                    id: id.start_byte(),
                }));
                self.expr(body, &nested, wanted, uses, depth + 1, in_call_argument)
            }
            "declaration_expression" => {
                let Some(next) = n.child_by_field_name("in") else {
                    return false;
                };
                if cs.len() != 2
                    || cs[1].id() != next.id()
                    || cs[0].kind() != "function_or_value_defn"
                {
                    return false;
                }
                let def = cs[0];
                if let Some((name, body, params)) = function(def, self.source) {
                    let mut function_env = env.to_vec();
                    function_env.extend(params.iter().map(|id| Binding {
                        name: raw(*id, self.source),
                        id: id.start_byte(),
                    }));
                    if !self.expr(
                        body,
                        &function_env,
                        wanted,
                        uses,
                        depth + 1,
                        in_call_argument,
                    ) {
                        return false;
                    }
                    let mut next_env = env.to_vec();
                    next_env.push(Binding {
                        name: raw(name, self.source),
                        id: name.start_byte(),
                    });
                    self.expr(next, &next_env, wanted, uses, depth + 1, in_call_argument)
                } else {
                    if token(def, "rec") || token(def, "let!") || !token(def, "let") {
                        return false;
                    }
                    let ds = children(def);
                    if ds.len() != 2 || ds[0].kind() != "value_declaration_left" {
                        return false;
                    }
                    let ls = children(ds[0]);
                    if ls.len() != 1 || token(ds[0], "mutable") || token(ds[0], "inline") {
                        return false;
                    }
                    let Some(name) = pattern(ls[0], self.source) else {
                        return false;
                    };
                    let Some(body) = def.child_by_field_name("body") else {
                        return false;
                    };
                    if ds[1].id() != body.id()
                        || !self.expr(body, env, wanted, uses, depth + 1, in_call_argument)
                    {
                        return false;
                    }
                    let mut next_env = env.to_vec();
                    next_env.push(Binding {
                        name: raw(name, self.source),
                        id: name.start_byte(),
                    });
                    self.expr(next, &next_env, wanted, uses, depth + 1, in_call_argument)
                }
            }
            // No default recursive descent: unknown syntax can contain binders
            // or non-value identifier roles and must not become a complete set.
            _ => false,
        }
    }
}
fn byte_position(source: &str, p: Position) -> Option<usize> {
    let start = if p.line == 0 {
        0
    } else {
        source.match_indices('\n').nth(p.line as usize - 1)?.0 + 1
    };
    let line = source[start..].split('\n').next()?;
    let mut utf16 = 0;
    for (byte, ch) in line.char_indices() {
        if utf16 == p.character {
            return Some(start + byte);
        }
        utf16 += ch.len_utf16() as u32;
        if utf16 > p.character {
            return None;
        }
    }
    (utf16 == p.character).then_some(start + line.len())
}
#[cfg(test)]
fn position(source: &str, byte: usize) -> Position {
    let prefix = &source[..byte];
    let line = prefix.bytes().filter(|b| *b == b'\n').count() as u32;
    let start = prefix.rfind('\n').map_or(0, |i| i + 1);
    Position {
        line,
        character: source[start..byte].encode_utf16().count() as u32,
    }
}
fn ranges(source: &str, spans: &[(usize, usize)], work: &mut Work<'_, '_>) -> Option<Vec<Range>> {
    let mut boundaries: Vec<_> = spans.iter().flat_map(|(s, e)| [*s, *e]).collect();
    boundaries.sort_unstable();
    boundaries.dedup();
    let mut positions = Vec::with_capacity(boundaries.len());
    let mut next = 0;
    let mut current = Position {
        line: 0,
        character: 0,
    };
    for (i, (byte, ch)) in source.char_indices().enumerate() {
        if i % 1024 == 0 && !work.step(0) {
            return None;
        }
        if next < boundaries.len() && boundaries[next] == byte {
            positions.push(current);
            next += 1;
        }
        if ch == '\n' {
            current.line += 1;
            current.character = 0;
        } else {
            current.character += ch.len_utf16() as u32;
        }
    }
    if next < boundaries.len() && boundaries[next] == source.len() {
        positions.push(current);
        next += 1;
    }
    if next != boundaries.len() {
        return None;
    }
    spans
        .iter()
        .map(|(s, e)| {
            Some(Range {
                start: positions[boundaries.binary_search(s).ok()?],
                end: positions[boundaries.binary_search(e).ok()?],
            })
        })
        .collect()
}

#[cfg(test)]
fn query(
    snapshot: Snapshot<'_>,
    at: Position,
    operation: Operation,
    cancellation: &CancellationToken,
) -> anyhow::Result<Option<LocalAnswer>> {
    query_with_metrics(
        snapshot,
        at,
        operation,
        cancellation,
        &mut Metrics::default(),
    )
}
/// Metrics include rejected work; a failed probe is not a zero-cost lookup.
pub fn query_with_metrics(
    snapshot: Snapshot<'_>,
    at: Position,
    operation: Operation,
    cancellation: &CancellationToken,
    metrics: &mut Metrics,
) -> anyhow::Result<Option<LocalAnswer>> {
    *metrics = Metrics::default();
    let started = Instant::now();
    let result = query_impl(snapshot, at, operation, cancellation, metrics);
    metrics.elapsed_micros = started.elapsed().as_micros().min(u64::MAX as u128) as u64;
    metrics.outcome = Some(match &result {
        Ok(Some(_)) => "exact",
        Err(error) if error.is::<crate::cancellation::Cancelled>() => "cancelled",
        Err(_) => "error",
        Ok(None) => metrics.outcome.unwrap_or("unsupported"),
    });
    result
}
fn cursor_name(source: &str, offset: usize) -> Option<&str> {
    let chars = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'\'';
    let bytes = source.as_bytes();
    let at = if bytes.get(offset).is_some_and(|b| chars(*b)) {
        offset
    } else {
        offset.checked_sub(1).filter(|i| chars(bytes[*i]))?
    };
    let mut start = at;
    while start > 0 && chars(bytes[start - 1]) {
        start -= 1;
    }
    let mut end = at + 1;
    while end < bytes.len() && chars(bytes[end]) {
        end += 1;
    }
    let name = source.get(start..end)?;
    document_types::name(name).then_some(name)
}
fn rss_bytes() -> Option<usize> {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/proc/self/status")
            .ok()?
            .lines()
            .find_map(|line| {
                line.strip_prefix("VmRSS:")
                    .and_then(|s| s.split_whitespace().next())
                    .and_then(|s| s.parse::<usize>().ok())
                    .map(|kb| kb * 1024)
            })
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}
fn document_memory_exhausted(initial: Option<usize>, current: usize) -> bool {
    initial.is_some_and(|initial| current.saturating_sub(initial) > 16 * 1024 * 1024)
}
fn query_impl(
    snapshot: Snapshot<'_>,
    at: Position,
    operation: Operation,
    cancellation: &CancellationToken,
    metrics: &mut Metrics,
) -> anyhow::Result<Option<LocalAnswer>> {
    cancellation.check()?;
    let source = snapshot.source;
    if source.len() > MAX_SOURCE_BYTES
        || snapshot.version < 0
        || snapshot.uri.is_empty()
        || !(snapshot.uri.ends_with(".fs") || snapshot.uri.ends_with(".fsx"))
        || source
            .lines()
            .any(|line| line.trim_start().starts_with('#'))
    {
        metrics.outcome = Some("input-guard");
        return Ok(None);
    }
    let Some(offset) = byte_position(source, at) else {
        metrics.outcome = Some("invalid-position");
        return Ok(None);
    };
    if cursor_name(source, offset).is_none() {
        return Ok(None);
    }
    let started = Instant::now();
    let initial_rss = rss_bytes();
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_fsharp::LANGUAGE_FSHARP.into())
        .expect("pinned F# grammar ABI");
    let mut checks = 0usize;
    let mut parse_refusal = None;
    let mut progress = |_: &tree_sitter::ParseState| {
        checks += 1;
        let memory_exhausted = checks % 32 == 0
            && rss_bytes().is_some_and(|rss| document_memory_exhausted(initial_rss, rss));
        if let Some(reason) = parse_stop_reason(
            cancellation.is_cancelled(),
            started.elapsed(),
            memory_exhausted,
        ) {
            parse_refusal = Some(reason);
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    };
    let bytes = source.as_bytes();
    let mut input = |i: usize, _| bytes.get(i..).unwrap_or(&[]);
    metrics.parse_started = true;
    metrics.parsed_bytes = source.len();
    let parse_started = Instant::now();
    let tree = parser.parse_with_options(
        &mut input,
        None,
        Some(ParseOptions::new().progress_callback(&mut progress)),
    );
    metrics.parse_elapsed_micros = parse_started.elapsed().as_micros().min(u64::MAX as u128) as u64;
    metrics.outcome = parse_refusal;
    cancellation.check()?;
    let Some(tree) = tree else {
        metrics.outcome = Some(metrics.outcome.unwrap_or("parser-aborted"));
        return Ok(None);
    };
    let root = tree.root_node();
    if root.has_error() {
        metrics.outcome = Some("syntax-error");
        return Ok(None);
    }
    let mut work = Work {
        source,
        token: cancellation,
        started,
        metrics,
        reject_case_separators: false,
        definition_selection: None,
    };
    let leaf = (offset < source.len())
        .then(|| {
            root.descendant_for_byte_range(
                offset,
                offset + source[offset..].chars().next().unwrap().len_utf8(),
            )
        })
        .flatten();
    let previous = offset
        .checked_sub(1)
        .and_then(|i| root.descendant_for_byte_range(i, offset));
    let selected = leaf
        .filter(|n| n.kind() == "identifier")
        .or_else(|| previous.filter(|n| n.kind() == "identifier" && n.end_byte() == offset));
    let Some(selected) = selected.filter(|n| {
        ordinary_name(raw(*n, source))
            || (operation == Operation::Definition && document_types::name(raw(*n, source)))
    }) else {
        return Ok(None);
    };
    if operation == Operation::Definition {
        if let Some(target) = document_types::definition(root, selected, &mut work) {
            let spans = [(target.start_byte(), target.end_byte())];
            if let Some(mapped) = ranges(source, &spans, &mut work) {
                return Ok(Some(LocalAnswer {
                    locations: vec![Location {
                        uri: snapshot.uri.into(),
                        range: mapped[0],
                    }],
                    declaration: mapped[0],
                    sole_use: None,
                    body_start: 0,
                    body_end: source.len(),
                    document_version: snapshot.version,
                    source_hash: snapshot.source_hash.into(),
                    proof_version: PROOF_VERSION,
                    parser_fingerprint: PARSER_FINGERPRINT,
                    source_bytes: source.len(),
                    visited_nodes: work.metrics.visited_nodes,
                }));
            }
        }
    }
    if !ordinary_name(raw(selected, source)) {
        return Ok(None);
    }
    let mut candidates = Vec::new();
    let mut ancestor = Some(selected);
    let mut depth = 0;
    while let Some(n) = ancestor {
        if !work.step(depth) || n.is_missing() {
            cancellation.check()?;
            return Ok(None);
        }
        if !forbidden_context(n) {
            if let Some((_, body, params)) = function(n, source) {
                candidates.push(Candidate {
                    node: n,
                    body,
                    parameters: params,
                    local_refs: local_function(n),
                    restricted_body: false,
                });
            } else if let Some((body, params)) = lambda(n, source) {
                candidates.push(Candidate {
                    node: n,
                    body,
                    parameters: params,
                    local_refs: argument_lambda(n),
                    restricted_body: false,
                });
            } else {
                let binding =
                    singleton_array_rule(n, source).or_else(|| local_value_continuation(n, source));
                if let Some((body, binder)) = binding {
                    candidates.push(Candidate {
                        node: n,
                        body,
                        parameters: vec![binder],
                        local_refs: true,
                        restricted_body: true,
                    });
                }
            }
        }
        ancestor = n.parent();
        depth += 1;
    }
    candidates.sort_by_key(|c| c.node.end_byte() - c.node.start_byte());
    for candidate in candidates {
        if !candidate.local_refs && matches!(operation, Operation::References { .. }) {
            continue;
        }
        for parameter in &candidate.parameters {
            if raw(*parameter, source) != raw(selected, source)
                || !(selected.id() == parameter.id()
                    || (candidate.body.start_byte() <= selected.start_byte()
                        && selected.end_byte() <= candidate.body.end_byte()))
            {
                continue;
            }
            let env: Vec<_> = candidate
                .parameters
                .iter()
                .map(|id| Binding {
                    name: raw(*id, source),
                    id: id.start_byte(),
                })
                .collect();
            let mut uses = Vec::new();
            work.reject_case_separators = candidate.restricted_body;
            let complete = work.expr(
                candidate.body,
                &env,
                parameter.start_byte(),
                &mut uses,
                0,
                false,
            );
            if !complete {
                cancellation.check()?;
                if operation != Operation::Definition || selected.id() == parameter.id() {
                    continue;
                }
                uses.clear();
                work.definition_selection = Some((selected.start_byte(), selected.end_byte()));
                let proved = work.expr(
                    candidate.body,
                    &env,
                    parameter.start_byte(),
                    &mut uses,
                    0,
                    false,
                );
                work.definition_selection = None;
                if !proved {
                    continue;
                }
            }
            if selected.id() != parameter.id()
                && !uses
                    .iter()
                    .any(|(s, e)| *s == selected.start_byte() && *e == selected.end_byte())
            {
                continue;
            }
            // `ordinary_name` restricts both tokens to single-line ASCII,
            // so byte deltas within the selected token are UTF-16 deltas.
            // The cursor itself has already been checked by byte_position.
            let sole_use = match uses.as_slice() {
                &[(start, end)]
                    if operation == Operation::Definition
                        && complete
                        && candidate.local_refs
                        && !candidate.restricted_body
                        && start == selected.start_byte()
                        && end == selected.end_byte()
                        && start <= offset
                        && offset <= end =>
                {
                    let character = at.character - (offset - start) as u32;
                    Some(Range {
                        start: Position {
                            line: at.line,
                            character,
                        },
                        end: Position {
                            line: at.line,
                            character: character + (end - start) as u32,
                        },
                    })
                }
                _ => None,
            };
            let mut spans = match operation {
                Operation::Definition => vec![(parameter.start_byte(), parameter.end_byte())],
                Operation::References {
                    include_declaration,
                } => {
                    if include_declaration {
                        uses.push((parameter.start_byte(), parameter.end_byte()));
                    }
                    uses.sort_unstable();
                    uses.dedup();
                    uses
                }
            };
            if spans.len().saturating_mul(snapshot.uri.len()) > MAX_LOCATION_URI_BYTES {
                work.metrics.outcome = Some("location-budget");
                return Ok(None);
            }
            spans.push((parameter.start_byte(), parameter.end_byte()));
            let Some(mut mapped) = ranges(source, &spans, &mut work) else {
                cancellation.check()?;
                return Ok(None);
            };
            let declaration = mapped.pop().unwrap();
            cancellation.check()?;
            return Ok(Some(LocalAnswer {
                locations: mapped
                    .into_iter()
                    .map(|range| Location {
                        uri: snapshot.uri.into(),
                        range,
                    })
                    .collect(),
                declaration,
                sole_use,
                body_start: candidate.body.start_byte(),
                body_end: candidate.body.end_byte(),
                document_version: snapshot.version,
                source_hash: snapshot.source_hash.into(),
                proof_version: PROOF_VERSION,
                parser_fingerprint: PARSER_FINGERPRINT,
                source_bytes: source.len(),
                visited_nodes: work.metrics.visited_nodes,
            }));
        }
    }
    cancellation.check()?;
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn document_memory_budget_is_independent_of_index_residency() {
        let baseline = 192 * 1024 * 1024;
        assert!(!document_memory_exhausted(
            Some(baseline),
            baseline + 1024 * 1024
        ));
        assert!(!document_memory_exhausted(
            Some(baseline),
            baseline + 16 * 1024 * 1024
        ));
        assert!(document_memory_exhausted(
            Some(baseline),
            baseline + 16 * 1024 * 1024 + 1
        ));
    }
    #[test]
    fn budget_diagnostics_use_production_boundaries_and_precedence() {
        assert_eq!(parse_stop_reason(false, PARSE_TIME, false), None);
        assert_eq!(
            parse_stop_reason(false, PARSE_TIME + Duration::from_nanos(1), false),
            Some("parse-time-budget")
        );
        assert_eq!(
            parse_stop_reason(false, Duration::ZERO, true),
            Some("parse-rss-budget")
        );
        assert_eq!(
            parse_stop_reason(true, PARSE_TIME + Duration::from_secs(1), true),
            Some("cancelled")
        );
        assert_eq!(
            work_stop_reason(MAX_DEPTH, MAX_NODES, false, TOTAL_TIME),
            None
        );
        assert_eq!(
            work_stop_reason(0, 1, false, TOTAL_TIME + Duration::from_nanos(1)),
            Some("proof-time-budget")
        );
        assert_eq!(
            work_stop_reason(MAX_DEPTH + 1, MAX_NODES + 1, true, TOTAL_TIME),
            Some("depth-budget")
        );
        assert_eq!(
            work_stop_reason(0, MAX_NODES + 1, false, TOTAL_TIME),
            Some("node-budget")
        );
        assert_eq!(work_stop_reason(0, 1, true, TOTAL_TIME), Some("cancelled"));
    }

    const MARK: &str = "(*cursor*)";
    fn ask(marked: &str, operation: Operation) -> Option<LocalAnswer> {
        let offset = marked.find(MARK).expect("cursor marker");
        let source = marked.replacen(MARK, "", 1);
        let hash = blake3::hash(source.as_bytes()).to_hex().to_string();
        let result = query(
            Snapshot {
                uri: "file:///Main.fs",
                source: &source,
                version: 3,
                source_hash: &hash,
            },
            position(&source, offset),
            operation,
            &CancellationToken::new(),
        )
        .unwrap();
        result
    }
    const REFS: Operation = Operation::References {
        include_declaration: true,
    };
    #[test]
    fn document_public_parameter_definition_cannot_seed_complete_references() {
        for source in [
            "module M\nlet f value=(*cursor*)value\n",
            "module M\nlet f=fun value -> (*cursor*)value\n",
        ] {
            let answer = ask(source, Operation::Definition).unwrap();
            assert!(
                answer.sole_use.is_none(),
                "exported parameter has an unproven reference domain"
            );
            assert!(ask(source, REFS).is_none());
        }
    }

    #[test]
    fn document_annotated_parameters_and_match_subject() {
        for (source, character) in [
            ("module M\nlet f (value:int[]) = (*cursor*)value\n", 7),
            ("module M\nlet f (value:int * int) = (*cursor*)value\n", 7),
            (
                "module M\nlet private f (value:int) : int = (*cursor*)value+value\n",
                15,
            ),
            (
                "module M\nlet f (value:int) : int = match (*cursor*)value with | _ -> 0\n",
                7,
            ),
            (
                "module M\nlet f (value:int) : int = match 1 with | _ -> (*cursor*)value\n",
                7,
            ),
            (
                "module M\nlet f (value:int) = (let value=(*cursor*)value in value)\n",
                7,
            ),
        ] {
            let answer = ask(source, Operation::Definition).expect(source);
            assert_eq!(
                answer.declaration,
                Range {
                    start: Position { line: 1, character },
                    end: Position {
                        line: 1,
                        character: character + 5
                    }
                }
            );
        }
    }

    #[test]
    fn document_selected_path_never_crosses_unknown_or_shadowing_binders() {
        for source in [
            "module M\nlet f value = match 1 with | x -> value | value -> (*cursor*)value\n",
            "module M\nlet f value = match 1 with | value -> (*cursor*)value\n",
            "module M\nlet f value = match Some 1 with | Some value -> (*cursor*)value\n",
            "module M\nlet f value = match (1,2) with | (value,_) -> (*cursor*)value\n",
            "module M\nlet f value = let (value,other)=(1,2) in (*cursor*)value\n",
            "module M\nlet f value = let rec value x=x in (*cursor*)value 1\n",
            "module M\nlet f value = call(fun (value,other) -> (*cursor*)value)\n",
            "module M\nlet f value = match 1 with | _ -> other.(*cursor*)value\n",
            "module M\nlet f value = match 1 with | _ -> C.M((*cursor*)value=1)\n",
        ] {
            assert!(ask(source, Operation::Definition).is_none(), "{source}");
        }
        let source = "module M\nlet f = call(fun value -> match 1 with | _ -> (*cursor*)value)\n";
        let answer = ask(source, Operation::Definition).unwrap();
        assert_eq!(
            answer.declaration.start,
            Position {
                line: 1,
                character: 17
            }
        );
        assert!(
            answer.sole_use.is_none(),
            "Selected-path traversal cannot seed complete references"
        );
        assert!(ask(source, REFS).is_none());
    }
    #[test]
    fn document_binding_definition_regressions() {
        for (source, character) in [
            ("module M\nlet f value=(*cursor*)value+value\n", 6),
            ("module M\nlet f=fun value -> (*cursor*)value+value\n", 10),
            (
                "module M\nlet f ()=fun value -> (*cursor*)value+value\n",
                13,
            ),
            ("module M\nlet f x=let value=x+1 in (*cursor*)value\n", 12),
        ] {
            let answer = ask(source, Operation::Definition).expect(source);
            assert_eq!(
                answer.locations,
                [Location {
                    uri: "file:///Main.fs".into(),
                    range: Range {
                        start: Position { line: 1, character },
                        end: Position {
                            line: 1,
                            character: character + 5
                        }
                    }
                }]
            );
        }
    }

    #[test]
    fn document_curried_application_references() {
        let source = "module M\nlet v = call (fun item -> Library.find (*cursor*)item other.Field third.Field)\n";
        let answer =
            ask(source, REFS).expect("all application arguments are in the callback's scope");
        assert_eq!(
            answer
                .locations
                .iter()
                .map(|l| l.range.start.character)
                .collect::<Vec<_>>(),
            [18, 39]
        );
    }

    #[test]
    fn document_multiline_callback_references() {
        let source = "module M\nlet private find\n    (items: Items)\n    (key: Key)\n    : Option<Result>\n    =\n    items.Values\n    |> Library.findKey key\n    |> Option.bind (fun item ->\n        Library.find (*cursor*)item other.Field items.Values.ById)\n";
        let expected = [
            Range {
                start: Position {
                    line: 8,
                    character: 24,
                },
                end: Position {
                    line: 8,
                    character: 28,
                },
            },
            Range {
                start: Position {
                    line: 9,
                    character: 21,
                },
                end: Position {
                    line: 9,
                    character: 25,
                },
            },
        ];
        assert_eq!(
            ask(source, Operation::Definition)
                .expect("multiline callback definition")
                .declaration,
            expected[0]
        );
        assert_eq!(
            ask(source, REFS)
                .expect("multiline callback references")
                .locations
                .iter()
                .map(|l| l.range)
                .collect::<Vec<_>>(),
            expected
        );
    }

    #[test]
    fn document_branch_references_have_complete_authored_sets() {
        for (body, columns) in [
            ("if flag then (*cursor*)x else x", vec![37, 44]),
            ("if x>0 then (*cursor*)x else x", vec![27, 36, 43]),
            ("ignore x; (*cursor*)x", vec![31, 34]),
        ] {
            let source = format!("module M\nlet v=List.map(fun x -> {body}) [1]\n");
            let expected = std::iter::once(19)
                .chain(columns)
                .map(|character| Location {
                    uri: "file:///Main.fs".into(),
                    range: Range {
                        start: Position { line: 1, character },
                        end: Position {
                            line: 1,
                            character: character + 1,
                        },
                    },
                })
                .collect::<Vec<_>>();
            assert_eq!(ask(&source, REFS).expect(&source).locations, expected);
        }
    }
    #[test]
    fn ordinary_local_let_references_close_only_its_continuation() {
        for (source, declaration, usage) in [
            ("module Cases\nlet describe value =\n    let piece = string value\n    (*cursor*)piece\n", (2,8), (3,4)),
            ("module Cases\nlet describe (name: string) =\n    match name.LastIndexOf '.' with\n    | -1 -> []\n    | index ->\n        let piece = name.Substring(index + 1)\n        [(*cursor*)piece]\n", (5,12), (6,9)),
        ] {
            let location = |(line,character)| Location {uri:"file:///Main.fs".into(),range:Range{start:Position{line,character},end:Position{line,character:character+5}}};
            for include_declaration in [true,false] {
                let answer=ask(source,Operation::References{include_declaration}).expect("closed ordinary local-let references");
                assert_eq!(answer.locations, if include_declaration {vec![location(declaration),location(usage)]} else {vec![location(usage)]});
            }
            assert_eq!(ask(source,Operation::Definition).unwrap().locations, vec![location(declaration)]);
        }
    }

    #[test]
    fn ordinary_local_let_references_preserve_shadow_and_initializer_identity() {
        let range = |line, character| Range {
            start: Position { line, character },
            end: Position {
                line,
                character: character + 5,
            },
        };
        for (body, column) in [
            ("(fun piece -> piece) (*cursor*)piece", 25),
            ("(let piece = (*cursor*)piece in piece)", 17),
        ] {
            let source = format!("module M\nlet f value =\n    let piece = value\n    {body}\n");
            let answer = ask(&source, REFS).unwrap();
            let loc = |line, character| Location {
                uri: "file:///Main.fs".into(),
                range: Range {
                    start: Position { line, character },
                    end: Position {
                        line,
                        character: character + 5,
                    },
                },
            };
            assert_eq!(answer.locations, vec![loc(2, 8), loc(3, column)]);
        }
        let source="module M\nlet f value =\n    let piece = value\n    let piece = (*cursor*)piece\n    piece\n";
        let answer = ask(source, REFS).unwrap();
        assert_eq!(
            answer
                .locations
                .iter()
                .map(|l| l.range.clone())
                .collect::<Vec<_>>(),
            vec![range(2, 8), range(3, 16)]
        );
        let inner="module M\nlet f value =\n    let piece = value\n    let piece = piece\n    (*cursor*)piece\n";
        let answer = ask(inner, REFS).unwrap();
        assert_eq!(
            answer
                .locations
                .iter()
                .map(|l| l.range.clone())
                .collect::<Vec<_>>(),
            vec![range(3, 8), range(4, 4)]
        );
        let utf16="module M\r\nlet f value =\r\n    let piece = value\r\n    (\"😀\", (*cursor*)piece)\r\n";
        let answer = ask(utf16, REFS).unwrap();
        assert_eq!(
            answer.locations[1].range.start,
            Position {
                line: 3,
                character: 11
            }
        );
        assert_eq!(
            answer.locations[1].range.end,
            Position {
                line: 3,
                character: 16
            }
        );
    }

    #[test]
    fn ordinary_local_let_references_refuse_unsupported_domains_and_roles() {
        for source in [
            "module M\nlet piece = 1\nlet f () = (*cursor*)piece\n",
            "module M\ntype C() =\n    let piece = 1\n    member _.P = (*cursor*)piece\n",
            "module M\nlet f piece =\n    let piece = (*cursor*)piece\n    piece\n",
            "module M\nlet f value =\n    let piece = value\n    receiver.(*cursor*)piece\n",
            "module M\nlet f value =\n    let piece = value\n    { (*cursor*)piece = value }\n",
            "module M\nlet f value =\n    let piece = value\n    C.M((*cursor*)piece=1)\n",
            "module M\nlet f value = seq { let piece = value in yield (*cursor*)piece }\n",
            "module M\nlet f value = match value with | true -> let piece = value in piece | _ -> (*cursor*)piece\n",
            "module M\nlet f value = match value with | true -> let piece = value in (*cursor*)piece | _ -> piece\n",
            "module M\nlet f value =\n    let piece = value\n    piece\nlet g () = (*cursor*)piece\n",
            "module M\n#if FLAG\nlet f value = let piece = value in (*cursor*)piece\n#endif\n",
        ] { assert!(ask(source,REFS).is_none(),"{source}"); }
        for binding in [
            "let mutable piece = value",
            "let rec piece = value",
            "use piece = value",
            "let! piece = value",
            "let piece: int = value",
            "let (piece) = value",
            "let (piece,other) = value",
            "let [| piece |] = value",
            "let [<Literal>] piece = 1",
            "let inline piece = value",
            "let piece = value and other = value",
        ] {
            let source = format!("module M\nlet f value =\n    {binding}\n    (*cursor*)piece\n");
            assert!(ask(&source, REFS).is_none(), "{binding}");
        }
    }

    #[test]
    fn singleton_array_definition_uses_existing_closed_arm_certificate() {
        for source in [
            "module Cases\nlet read items =\n    match items with\n    | [| part |] -> (*cursor*)part + 1\n    | _ -> 0\n",
            "module Cases\ntype RichText(parts: string[]) =\n    member _.Text =\n        match parts with\n        | [| part |] -> (*cursor*)part.Length\n        | _ -> 0\n",
        ] {
            let answer = ask(source, Operation::Definition).expect("closed arm definition");
            let line = if source.contains("type RichText") { 4 } else { 3 };
            let character = if line == 4 { 13 } else { 9 };
            assert_eq!(answer.locations, vec![Location { uri: "file:///Main.fs".into(), range: Range {
                start: Position { line, character }, end: Position { line, character: character + 4 }
            }}]);
            assert!(answer.sole_use.is_none(), "arm proof must not seed compact references");
        }
    }

    #[test]
    fn singleton_array_references_close_only_the_selected_arm() {
        for (body, use_column) in [
            ("part + 1", 20),
            ("(fun part -> part) part", 39),
            ("(let part = part in part)", 32),
        ] {
            let source = format!("module M\nlet read items =\n    match items with\n    | [| (*cursor*)part |] -> {body}\n    | _ -> let part = 9 in part\n");
            let answer = ask(&source, REFS).unwrap();
            assert_eq!(answer.locations.len(), 2, "{body}");
            assert_eq!(
                answer.declaration,
                Range {
                    start: Position {
                        line: 3,
                        character: 9
                    },
                    end: Position {
                        line: 3,
                        character: 13
                    }
                }
            );
            assert_eq!(
                answer.locations,
                vec![
                    Location {
                        uri: "file:///Main.fs".into(),
                        range: answer.declaration.clone()
                    },
                    Location {
                        uri: "file:///Main.fs".into(),
                        range: Range {
                            start: Position {
                                line: 3,
                                character: use_column
                            },
                            end: Position {
                                line: 3,
                                character: use_column + 4
                            }
                        }
                    },
                ]
            );
            let uses = ask(
                &source,
                Operation::References {
                    include_declaration: false,
                },
            )
            .unwrap();
            assert_eq!(uses.locations, answer.locations[1..]);
            assert_eq!(
                ask(&source, Operation::Definition).unwrap().declaration,
                answer.declaration
            );
        }
        let utf16 = "module M\r\nlet read items =\r\n    match items with\r\n    | [| item |] -> (\"😀\", (*cursor*)item)\r\n    | _ -> (\"\", 0)\r\n";
        let answer = ask(utf16, REFS).unwrap();
        assert_eq!(answer.locations.len(), 2);
        let definition = ask(utf16, Operation::Definition).unwrap();
        assert_eq!(definition.locations[0].range, answer.declaration);
        assert!(definition.sole_use.is_none());
        assert_eq!(
            answer.locations[1].range,
            Range {
                start: Position {
                    line: 3,
                    character: 27
                },
                end: Position {
                    line: 3,
                    character: 31
                }
            }
        );
    }

    #[test]
    fn singleton_array_definition_respects_nested_bindings_and_token_roles() {
        for (body, expected) in [
            ("(fun part -> part) (*cursor*)part", Some(9)),
            ("(let part = (*cursor*)part in part)", Some(9)),
            ("(fun part -> (*cursor*)part) part", Some(25)),
            ("(let part = part in (*cursor*)part)", Some(25)),
            ("receiver.(*cursor*)part", None),
            ("{ (*cursor*)part = 1 }", None),
        ] {
            let source = format!("module M\nlet f items =\n    match items with\n    | [| part |] -> {body}\n    | _ -> 0\n");
            let answer = ask(&source, Operation::Definition);
            if let Some(character) = expected {
                // Nested lambda proof has its own conservative eligibility;
                // refusal is safe, but it must never bind to the outer arm.
                if character == 25 && answer.is_none() {
                    continue;
                }
                let answer = answer.unwrap_or_else(|| panic!("missing outer proof: {body}"));
                assert_eq!(
                    answer.locations[0].range,
                    Range {
                        start: Position { line: 3, character },
                        end: Position {
                            line: 3,
                            character: character + 4
                        }
                    }
                );
            } else {
                assert!(answer.is_none(), "unsupported role must refuse: {body}");
            }
        }
    }

    #[test]
    fn singleton_array_references_refuse_unclosed_patterns_and_bodies() {
        for rule in [
            "[| part |] when part > 0 -> part",
            "[| part |] | [| part; _ |] -> part",
            "[| Some part |] -> part",
            "[| { Label = part } |] -> part",
            "[| (part:int) |] -> part",
            "[| ``part`` |] -> part",
            "[| part; other |] -> part",
            "[| part |] as parts -> part",
            "[| part |] -> match part with Some part -> part | None -> 0",
            "[| part |] -> C.M(part=1)",
            "[| part |] -> <@ part @>",
            "[| part |] -> $\"{part}\"",
            "[| part |] -> seq { yield part }",
            "[| part |] -> part | _ -> part",
        ] {
            let use_at = rule.rfind("part").unwrap();
            let marked = format!("{}(*cursor*){}", &rule[..use_at], &rule[use_at..]);
            let source =
                format!("module M\nlet read items =\n    match items with\n    | {marked}\n");
            for op in [REFS, Operation::Definition] {
                assert!(ask(&source, op).is_none(), "{rule}");
            }
        }
        for marked in [
            "[| (*cursor*)part |] -> part | _ -> part",
            "[| part |] -> (*cursor*)part | _ -> part",
        ] {
            let source = format!("module M\nlet f items = match items with {marked}\n");
            for op in [REFS, Operation::Definition] {
                assert!(ask(&source, op).is_none(), "{marked}");
            }
        }
        for prefix in ["#if FLAG\n", "#nowarn \"40\"\n"] {
            let source = format!(
                "module M\n{prefix}let f items = match items with [| part |] -> (*cursor*)part\n"
            );
            for op in [REFS, Operation::Definition] {
                assert!(ask(&source, op).is_none());
            }
        }
    }

    #[test]
    fn real_grace_and_fable_lambda_bodies_are_local_without_receiver_types() {
        let grace="module M\nlet selected ranges=ranges |> Array.sortBy (fun range -> range.OrdinalStart, (*cursor*)range.PhysicalOffset, range.PhysicalLength)\n";
        let answer = ask(grace, REFS).unwrap();
        assert_eq!(answer.locations.len(), 4);
        assert_eq!(answer.declaration.start.character, 48);
        let fable="module M\nlet selected files extension=files |> Array.filter (fun x -> x.EndsWith(extension)) |> Array.map (fun x -> (*cursor*)x.Replace('\\\\', '/'))\n";
        let answer = ask(fable, REFS).unwrap();
        assert_eq!(answer.locations.len(), 2);
        assert!(answer.declaration.start.character > 90);
    }
    #[test]
    fn nested_let_function_parameter_and_returned_function_stay_local() {
        for source in [
            "module M\nlet outer value=let inner x=(*cursor*)x+x in inner value\n",
            "module M\nlet outer ()=let inner x=(*cursor*)x+x in inner\n",
        ] {
            let answer = ask(source, REFS).unwrap();
            assert_eq!(answer.locations.len(), 3);
        }
    }
    #[test]
    fn public_formal_definitions_are_local_but_references_require_signature_context() {
        for source in [
            "module M\nlet publicFunction x=(*cursor*)x+x\n",
            "module M\nlet publicFunction=fun x -> (*cursor*)x+x\n",
            "module M\nlet publicFunction ()=fun x -> (*cursor*)x+x\n",
        ] {
            assert_eq!(
                ask(source, Operation::Definition).unwrap().locations.len(),
                1
            );
            assert!(ask(source, REFS).is_none());
        }
        let computed = "module M\nlet publicFunction=id (fun x -> (*cursor*)x+x)\n";
        assert_eq!(ask(computed, REFS).unwrap().locations.len(), 3);
    }
    #[test]
    fn shadowing_tracks_nonrecursive_rhs_and_lambda_scopes() {
        let source = "module M\nlet value=call(fun x -> let y=(*cursor*)x in let x=y+1 in x)\n";
        assert_eq!(ask(source, REFS).unwrap().locations.len(), 2);
        let local_value =
            "module M\nlet value=call(fun x -> let y=x in let x=y+1 in (*cursor*)x)\n";
        assert_eq!(
            ask(local_value, Operation::Definition)
                .unwrap()
                .declaration
                .start
                .character,
            39
        );
        let nested = "module M\nlet value=call(fun x -> call(fun x -> x+1) (*cursor*)x + x)\n";
        assert_eq!(ask(nested, REFS).unwrap().locations.len(), 3);
        let captured = "module M\nlet value=call(fun x -> call(fun y -> (*cursor*)x+y)+x)\n";
        assert_eq!(ask(captured, REFS).unwrap().locations.len(), 3);
    }
    #[test]
    fn named_argument_or_comparison_ambiguity_never_creates_a_false_complete_set() {
        for body in [
            "C.M(x=x)",
            "g(x=x)",
            "C.M(x = x, y = 2)",
            "C.M(x=x+1)",
            "C.M (x=x+1)",
            "C.M(1, x=x+1)",
            "C.M(?x=Some x)",
            "C.M(x=not x)",
            "C.M(x=f x)",
            "C.M(x=(f x).Value)",
            "C.M(true, x=f x)",
            "C.M (x=f x || x)",
        ] {
            let source = format!("module M\nlet value=call(fun (*cursor*)x -> {body})\n");
            assert!(ask(&source, REFS).is_none(), "{source}");
        }
        let rhs = "module M\nlet value=call(fun x -> (*cursor*)x=1)\n";
        assert_eq!(ask(rhs, REFS).unwrap().locations.len(), 2);
    }
    #[test]
    fn member_selectors_are_not_parameter_references() {
        let source = "module M\nlet value=call(fun x -> (*cursor*)x.x)\n";
        assert_eq!(ask(source, REFS).unwrap().locations.len(), 2);
        let selector = "module M\nlet value=call(fun x -> x.(*cursor*)x)\n";
        assert!(ask(selector, Operation::Definition).is_none());
    }
    #[test]
    fn unknown_roles_or_binders_fall_through() {
        for body in [
            "{x=x}",
            "{|x=x|}",
            "typeof<x>,x",
            "new x.C()",
            "match x with Some x -> x | None -> 0",
            "seq {yield x}",
            "<@x@>",
            "$\"{x}\"",
            "x?x",
            "let rec f y=x+y in f 1",
            "let ``x``=1 in x",
            "(fun X -> x) 1",
        ] {
            let source = format!("module M\nlet value=call(fun (*cursor*)x -> {body})\n");
            assert!(ask(&source, REFS).is_none(), "{source}");
        }
        for source in [
            "module M\ntype C=static member M(x:int)=(*cursor*)x\n",
            "module M\nlet value=call(fun ``x`` -> (*cursor*)x)\n",
            "module M\nlet value=call(fun op_Addition -> (*cursor*)op_Addition 1 2)\n",
        ] {
            assert!(ask(source, Operation::Definition).is_none());
        }
    }
    #[test]
    fn comments_and_strings_are_not_uses_and_utf16_uses_original_text() {
        let source = "module M\nlet value=call(fun x -> (\"😀 x\",(*cursor*)x, \"x\" (* x *)))\n";
        let answer = ask(source, REFS).unwrap();
        assert_eq!(answer.locations.len(), 2);
        let clean = source.replacen(MARK, "", 1);
        let use_byte = clean.find(",x,").unwrap() + 1;
        assert_eq!(answer.locations[1].range.start, position(&clean, use_byte));
        assert_eq!(
            answer.locations[1].range.end.character,
            answer.locations[1].range.start.character + 1
        );
    }
    #[test]
    fn interpolation_and_quotation_ancestors_do_not_bypass_body_closure() {
        for source in [
            r#"let text = $"{List.map (fun x -> (*cursor*)x+1) [1]}""#,
            r#"let quoted = <@ List.map (fun x -> (*cursor*)x+1) [1] @>"#,
            r#"let value = seq { yield List.map (fun x -> (*cursor*)x+1) [1] }"#,
        ] {
            assert!(ask(source, REFS).is_none());
            assert!(ask(source, Operation::Definition).is_none());
        }
    }
    #[test]
    fn directives_errors_and_deep_bodies_fall_through() {
        for source in [
            "#if DEBUG\nlet value=call(fun x -> (*cursor*)x)\n#endif\n",
            "module M\nlet broken=[1\nlet value=call(fun x -> (*cursor*)x)\n",
            "#nowarn \"1\"\nlet value=call(fun x -> (*cursor*)x)\n",
        ] {
            assert!(ask(source, REFS).is_none());
        }
        let deep = format!(
            "module M\nlet value=call(fun x -> {}(*cursor*)x{})\n",
            "(".repeat(80),
            ")".repeat(80)
        );
        assert!(ask(&deep, REFS).is_none());
    }
    #[test]
    fn exact_source_version_hash_and_cancellation_are_required() {
        let source = "let value=call(fun x -> x)";
        let hash = blake3::hash(source.as_bytes()).to_hex().to_string();
        let token = CancellationToken::new();
        let snap = Snapshot {
            uri: "file:///Main.fs",
            source,
            version: 7,
            source_hash: &hash,
        };
        let at = position(source, source.rfind('x').unwrap());
        let answer = query(snap, at, REFS, &token).unwrap().unwrap();
        assert_eq!(answer.document_version, 7);
        assert_eq!(answer.source_hash, hash);
        assert!(query(
            Snapshot {
                version: -1,
                ..snap
            },
            at,
            REFS,
            &token
        )
        .unwrap()
        .is_none());
        assert!(query(
            Snapshot {
                uri: "file:///Main.fsi",
                ..snap
            },
            at,
            REFS,
            &token
        )
        .unwrap()
        .is_none());
        token.cancel();
        assert!(query(snap, at, REFS, &token)
            .unwrap_err()
            .is::<crate::cancellation::Cancelled>());
    }
    #[test]
    fn edits_recompute_identity_and_reference_sets() {
        let before = ask("let value=call(fun x -> (*cursor*)x+x)", REFS).unwrap();
        let after = ask("let value=call(fun renamed -> (*cursor*)renamed)", REFS).unwrap();
        assert_ne!(before.source_hash, after.source_hash);
        assert_eq!(before.locations.len(), 3);
        assert_eq!(after.locations.len(), 2);
        assert!(ask("let value=fun renamed -> (*cursor*)renamed", REFS).is_none());
        assert!(ask(
            "let value=call(fun renamed -> C.M(renamed=(*cursor*)renamed))",
            REFS
        )
        .is_none());
    }
}

#[cfg(test)]
mod protocol_tests {
    use super::*;
    #[test]
    fn rejected_syntax_work_and_nominal_name_parsing_are_reported() {
        let source = "let value=call(fun x -> C.M(x=x))";
        let hash = blake3::hash(source.as_bytes()).to_hex().to_string();
        let snapshot = Snapshot {
            uri: "file:///Main.fs",
            source,
            version: 1,
            source_hash: &hash,
        };
        let mut metrics = Metrics::default();
        assert!(query_with_metrics(
            snapshot,
            position(source, source.rfind('x').unwrap()),
            Operation::References {
                include_declaration: true
            },
            &CancellationToken::new(),
            &mut metrics
        )
        .unwrap()
        .is_none());
        assert!(metrics.parse_started);
        assert_eq!(metrics.parsed_bytes, source.len());
        assert!(metrics.visited_nodes > 0);
        assert!(query_with_metrics(
            snapshot,
            position(source, source.find("C.M").unwrap()),
            Operation::Definition,
            &CancellationToken::new(),
            &mut metrics
        )
        .unwrap()
        .is_none());
        assert!(metrics.parse_started);
        assert_eq!(metrics.parsed_bytes, source.len());
    }
    #[test]
    fn include_declaration_and_crlf_utf16_are_explicit() {
        let source = "module M\r\nlet value=call(fun x -> (\"😀\",x))\r\n";
        let hash = blake3::hash(source.as_bytes()).to_hex().to_string();
        let snap = Snapshot {
            uri: "file:///Main.fs",
            source,
            version: 1,
            source_hash: &hash,
        };
        let at = position(source, source.rfind('x').unwrap());
        let answer = query(
            snap,
            at,
            Operation::References {
                include_declaration: false,
            },
            &CancellationToken::new(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(answer.locations.len(), 1);
        assert_eq!(answer.locations[0].range.start, at);
        assert_eq!(answer.declaration.start.line, 1);
        let emoji = position(source, source.find('😀').unwrap());
        assert!(query(
            snap,
            Position {
                character: emoji.character + 1,
                ..emoji
            },
            Operation::Definition,
            &CancellationToken::new()
        )
        .unwrap()
        .is_none());
    }
    #[test]
    fn formal_count_is_bounded_before_duplicate_detection() {
        let names = (0..33)
            .map(|i| format!("a{i}"))
            .collect::<Vec<_>>()
            .join(" ");
        let source = format!("let value=call(fun {names} -> a0)");
        let hash = blake3::hash(source.as_bytes()).to_hex().to_string();
        let mut metrics = Metrics::default();
        let answer = query_with_metrics(
            Snapshot {
                uri: "file:///Main.fs",
                source: &source,
                version: 1,
                source_hash: &hash,
            },
            position(&source, source.rfind("a0").unwrap()),
            Operation::References {
                include_declaration: true,
            },
            &CancellationToken::new(),
            &mut metrics,
        )
        .unwrap();
        assert!(answer.is_none());
        assert!(metrics.parse_started);
    }
    #[test]
    fn reference_and_source_budgets_refuse_whole_results() {
        let source = format!(
            "let value=call(fun x -> ({}))",
            std::iter::repeat_n("x", MAX_REFERENCES + 1)
                .collect::<Vec<_>>()
                .join(",")
        );
        let hash = blake3::hash(source.as_bytes()).to_hex().to_string();
        let snapshot = Snapshot {
            uri: "file:///Main.fs",
            source: &source,
            version: 1,
            source_hash: &hash,
        };
        assert!(query(
            snapshot,
            position(&source, source.find("fun x").unwrap() + 4),
            Operation::References {
                include_declaration: true
            },
            &CancellationToken::new()
        )
        .unwrap()
        .is_none());
        let oversized = " ".repeat(MAX_SOURCE_BYTES + 1);
        let hash = blake3::hash(oversized.as_bytes()).to_hex().to_string();
        let mut metrics = Metrics::default();
        assert!(query_with_metrics(
            Snapshot {
                source: &oversized,
                source_hash: &hash,
                ..snapshot
            },
            Position {
                line: 0,
                character: 0
            },
            Operation::Definition,
            &CancellationToken::new(),
            &mut metrics
        )
        .unwrap()
        .is_none());
        assert!(!metrics.parse_started);
    }
}
