//! Document-only proofs from the shared native syntax summary. This deliberately
//! uses the same declaration and uncertainty inventory as indexed resolution.
//! Definition identity and reference-domain closure are separate obligations.
use crate::{
    cancellation::CancellationToken,
    local_lexical::{
        LocalAnswer, Location, Metrics, Operation, Position, Range, Snapshot, PARSER_FINGERPRINT,
        PROOF_VERSION,
    },
    syntax::{Declaration, ParsedFile, TypeSource},
};

fn binding(parsed: &ParsedFile, token: usize, allow_module_values: bool) -> Option<&Declaration> {
    let declaration = parsed.local_binding(token)?;
    if declaration.top_level && !allow_module_values {
        return None;
    }
    // Module values can be replaced by a later open, nominal constructor or
    // pattern binding. Locals have precedence over the imported environment.
    if declaration.top_level
        && declaration.token != token
        && !parsed.uncontested_application_binding(token, declaration)
    {
        return None;
    }
    Some(declaration)
}

fn record_member_target(
    snapshot: Snapshot<'_>,
    parsed: &ParsedFile,
    token: usize,
    allow_module_values: bool,
    cancellation: &CancellationToken,
    metrics: &mut Metrics,
) -> anyhow::Result<Option<usize>> {
    if !parsed.binding_supported(token) {
        return Ok(None);
    }
    let Some(member) = parsed.member_accesses.iter().find(|m| m.token == token) else {
        return Ok(None);
    };
    let anonymous_field = |receiver: &Declaration| {
        parsed
            .anonymous_record_annotations
            .iter()
            .find(|a| a.binding == receiver.token)
            .and_then(|a| {
                a.fields
                    .iter()
                    .find(|t| parsed.tokens[**t].text == parsed.tokens[token].text)
            })
            .copied()
    };
    let mut fact = member.source.as_ref();
    if fact.is_none() {
        let Some(receiver) = binding(parsed, member.receiver, allow_module_values) else {
            return Ok(None);
        };
        if let Some(field) = anonymous_field(receiver) {
            return Ok(Some(field));
        }
        fact = parsed
            .binding_types
            .iter()
            .find(|f| f.binding == receiver.token)
            .map(|f| &f.source);
    }
    let Some(fact) = fact else {
        return Ok(None);
    };
    let mut pending = vec![fact.clone()];
    let mut owners = std::collections::BTreeMap::new();
    let mut owner = None;
    let mut record_constraints = Vec::new();
    let mut joined = false;
    let mut copied_record = false;
    let mut steps = 0;
    while let Some(fact) = pending.pop() {
        cancellation.check()?;
        steps += 1;
        if steps > 256 || pending.len() > 256 {
            return Ok(None);
        }
        match fact {
            TypeSource::Alias { token } => {
                let Some(receiver) = binding(parsed, token, allow_module_values) else {
                    return Ok(None);
                };
                if !joined && pending.is_empty() {
                    if let Some(field) = anonymous_field(receiver) {
                        return Ok(Some(field));
                    }
                }
                let Some(fact) = parsed
                    .binding_types
                    .iter()
                    .find(|f| f.binding == receiver.token)
                else {
                    return Ok(None);
                };
                pending.push(fact.source.clone());
            }
            TypeSource::Match { start } => {
                joined = true;
                let Some(matched) = parsed
                    .match_expressions
                    .iter()
                    .find(|m| m.start == start)
                    .filter(|m| m.complete)
                else {
                    return Ok(None);
                };
                for branch in &matched.branches {
                    let Some(tail) = branch.tail.as_ref() else {
                        return Ok(None);
                    };
                    pending.push(tail.clone());
                }
            }
            TypeSource::Record { fields, copy } => {
                if let Some(token) = copy {
                    copied_record = true;
                    pending.push(TypeSource::Alias { token });
                } else {
                    record_constraints.push(fields);
                }
            }
            TypeSource::Named {
                token: type_token, ..
            } => {
                let resolved = if let Some(owner) = owners.get(&type_token) {
                    *owner
                } else {
                    let t = &parsed.tokens[type_token];
                    let mut nominal_metrics = Metrics::default();
                    let answer = crate::local_lexical::query_with_metrics(
                        snapshot,
                        Position {
                            line: t.line,
                            character: t.column,
                        },
                        Operation::Definition,
                        cancellation,
                        &mut nominal_metrics,
                    )?;
                    metrics.parsed_bytes += nominal_metrics.parsed_bytes;
                    metrics.visited_nodes += nominal_metrics.visited_nodes;
                    let Some(answer) = answer else {
                        return Ok(None);
                    };
                    let Some(record) = parsed.record_types.iter().find(|r| {
                        let t = &parsed.tokens[r.token];
                        matches!(r.kind.as_str(), "record" | "class")
                            && t.line == answer.declaration.start.line
                            && t.column == answer.declaration.start.character
                            && t.end_column == answer.declaration.end.character
                    }) else {
                        return Ok(None);
                    };
                    owners.insert(type_token, record.token);
                    record.token
                };
                if owner.is_some_and(|prior| prior != resolved) {
                    return Ok(None);
                }
                owner = Some(resolved);
            }
            TypeSource::FunctionResult { function, .. } => {
                // A call result gets a nominal owner here only when the
                // source definition route identifies the head as the class
                // itself. An ordinary function target cannot match a type head.
                pending.push(TypeSource::Named {
                    token: function,
                    name: parsed.tokens[function].text.clone(),
                });
            }
        }
    }
    let Some(record) = parsed.record_types.iter().find(|r| Some(r.token) == owner) else {
        return Ok(None);
    };
    if record.kind == "class" {
        let name = &parsed.tokens[token].text;
        if copied_record
            || !record_constraints.is_empty()
            || record.base_type.is_some()
            || record.blocked_members.contains(name)
        {
            return Ok(None);
        }
        let fields = record
            .fields
            .iter()
            .filter(|f| &f.name == name)
            .collect::<Vec<_>>();
        return Ok((fields.len() == 1
            && fields[0].kind == "property"
            && fields[0].declared_accessibility == "public"
            && !parsed.method_declarations.iter().any(|m| {
                m.owner == record.name && &m.name == name && m.token != fields[0].token
            }))
        .then(|| fields[0].token));
    }
    // A fresh record branch is constrained by the positively resolved nominal
    // owner from another branch. Require the complete unqualified field set;
    // a unique spelling alone cannot choose an owner.
    let fields = record
        .fields
        .iter()
        .filter(|f| f.kind == "field")
        .collect::<Vec<_>>();
    for labels in record_constraints {
        let names = labels
            .iter()
            .map(|t| &parsed.tokens[*t].text)
            .collect::<std::collections::BTreeSet<_>>();
        if labels.len() != fields.len()
            || names.len() != labels.len()
            || labels.iter().any(|t| parsed.qualifier(*t).is_some())
            || fields.iter().any(|f| !names.contains(&f.name))
        {
            return Ok(None);
        }
    }
    Ok(fields
        .iter()
        .find(|f| f.name == parsed.tokens[token].text)
        .map(|f| f.token))
}

pub(super) fn query_with_metrics(
    snapshot: Snapshot<'_>,
    at: Position,
    operation: Operation,
    cancellation: &CancellationToken,
    metrics: &mut Metrics,
) -> anyhow::Result<Option<LocalAnswer>> {
    cancellation.check()?;
    let _budget = crate::document_budget::Scope::enter();
    if snapshot.source.len() > 256 * 1024
        || snapshot
            .source
            .lines()
            .any(|l| l.trim_start().starts_with('#'))
    {
        return Ok(None);
    }
    let mut parsed = crate::treesitter::parse_document(snapshot.source);
    metrics.parsed_bytes += snapshot.source.len();
    metrics.visited_nodes += parsed.tokens.len();
    cancellation.check()?;
    if crate::document_budget::reason().is_some() {
        return Ok(None);
    }
    if let Some(operator) = parsed.lexical_operators.iter().find(|o| {
        std::iter::once(&o.declaration)
            .chain(o.uses.iter())
            .any(|t| t.line == at.line && t.column <= at.character && at.character < t.end_column)
    }) {
        let range = |t: &crate::syntax::Token| Range {
            start: Position {
                line: t.line,
                character: t.column,
            },
            end: Position {
                line: t.line,
                character: t.end_column,
            },
        };
        let tokens: Vec<_> = match operation {
            Operation::Definition => vec![&operator.declaration],
            Operation::References {
                include_declaration,
            } => std::iter::once(&operator.declaration)
                .filter(|_| include_declaration)
                .chain(operator.uses.iter())
                .collect(),
        };
        return Ok(Some(LocalAnswer {
            locations: tokens
                .into_iter()
                .map(|t| Location {
                    uri: snapshot.uri.into(),
                    range: range(t),
                })
                .collect(),
            declaration: range(&operator.declaration),
            sole_use: None,
            body_start: operator.visible_start,
            body_end: operator.scope_end,
            document_version: snapshot.version,
            source_hash: snapshot.source_hash.into(),
            proof_version: PROOF_VERSION,
            parser_fingerprint: PARSER_FINGERPRINT,
            source_bytes: snapshot.source.len(),
            visited_nodes: parsed.tokens.len(),
        }));
    }
    let Some(token) = parsed.token_at(at.line, at.character) else {
        return Ok(None);
    };
    let allow_module_values = !parsed
        .uncertain
        .iter()
        .any(|s| s.reason == "Recursive modules need forward scope analysis");
    if !allow_module_values {
        // Recursive containers affect module lookup, not the identity of a
        // formal or local binder. Never use this discharge for module values.
        parsed
            .uncertain
            .retain(|s| s.reason != "Recursive modules need forward scope analysis");
    }
    let member = if operation == Operation::Definition {
        record_member_target(
            snapshot,
            &parsed,
            token,
            allow_module_values,
            cancellation,
            metrics,
        )?
    } else {
        None
    };
    parsed.uncertain.retain(|span| {
        !(span.reason == "Computation-expression binding requires builder scope analysis"
            && parsed
                .lexical_computation_scopes
                .contains(&[span.start, span.end]))
    });
    let member_declaration;
    let declaration = if let Some(target) = member {
        member_declaration = Declaration {
            name: parsed.tokens[target].text.clone(),
            token: target,
            kind: "field".into(),
            visible_start: 0,
            scope_end: snapshot.source.len(),
            depth: 0,
            top_level: true,
            accessibility: "public".into(),
        };
        &member_declaration
    } else if let Some(declaration) = binding(&parsed, token, allow_module_values) {
        declaration
    } else {
        return Ok(None);
    };
    let target = declaration.token;
    let tokens = match operation {
        Operation::Definition => vec![target],
        Operation::References {
            include_declaration,
        } => {
            if declaration.top_level
                || !parsed.references_supported(declaration)
                || (declaration.kind == "parameter"
                    && !parsed.signature_independent_formals.contains(&target))
            {
                return Ok(None);
            }
            let mut result = Vec::new();
            for (i, candidate) in parsed.tokens.iter().enumerate() {
                cancellation.check()?;
                if !crate::document_budget::spend(1) {
                    return Ok(None);
                }
                if candidate.text != declaration.name
                    || candidate.start >= declaration.scope_end
                    || (candidate.start < declaration.visible_start && i != target)
                {
                    continue;
                }
                // The left side of an unproven named argument can also be an
                // equality operand. Neither silently omit nor guess its role.
                if parsed.possible_named_argument(i) {
                    return Ok(None);
                }
                if binding(&parsed, i, allow_module_values).is_some_and(|d| d.token == target)
                    && (include_declaration || i != target)
                {
                    result.push(i);
                    if result.len() > 4096
                        || result.len().saturating_mul(snapshot.uri.len()) > 4 * 1024 * 1024
                    {
                        crate::document_budget::stop("document-result-budget");
                        return Ok(None);
                    }
                }
            }
            result
        }
    };
    if crate::document_budget::reason().is_some()
        || tokens.len() > 4096
        || tokens.len().saturating_mul(snapshot.uri.len()) > 4 * 1024 * 1024
    {
        return Ok(None);
    }
    let range = |i: usize| {
        let t = &parsed.tokens[i];
        Range {
            start: Position {
                line: t.line,
                character: t.column,
            },
            end: Position {
                line: t.line,
                character: t.end_column,
            },
        }
    };
    Ok(Some(LocalAnswer {
        locations: tokens
            .into_iter()
            .map(|i| Location {
                uri: snapshot.uri.into(),
                range: range(i),
            })
            .collect(),
        declaration: range(target),
        sole_use: None,
        body_start: declaration.visible_start,
        body_end: declaration.scope_end,
        document_version: snapshot.version,
        source_hash: snapshot.source_hash.into(),
        proof_version: PROOF_VERSION,
        parser_fingerprint: PARSER_FINGERPRINT,
        source_bytes: snapshot.source.len(),
        visited_nodes: parsed.tokens.len(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn document_extraction_rejects_excessive_depth_before_recursive_walks() {
        let source = format!(
            "module M\nlet result = {}1{}\n",
            "(".repeat(200),
            ")".repeat(200)
        );
        let parsed = crate::treesitter::parse_document(&source);
        assert!(
            !parsed.supported,
            "deep shared extraction must stop before recursive walks"
        );
    }

    #[test]
    fn document_reference_lookup_stops_during_work_expansion() {
        let mut source = String::from("module M\ntype Counter() =\n    let mutable value = 0\n");
        for i in 0..1000 {
            source.push_str(&format!("    let unrelated{i} = {i}\n"));
        }
        source.push_str("    member _.Read() =\n");
        for _ in 0..1000 {
            source.push_str("        value <- value + 1\n");
        }
        source.push_str("        value\n");
        let _budget = crate::document_budget::Scope::enter();
        let result = query(
            Snapshot {
                uri: "file:///Main.fs",
                source: &source,
                version: 1,
                source_hash: "test",
            },
            Position {
                line: 2,
                character: 16,
            },
            Operation::References {
                include_declaration: true,
            },
            &CancellationToken::new(),
        )
        .unwrap();
        assert!(result.is_none());
        // Under concurrent test load parsing may reach its earlier 100 ms
        // guard. The deterministic scan-budget test below covers lookup itself.
    }

    #[test]
    fn document_binding_scan_observes_shared_remaining_work() {
        let mut source = String::from("module M\n");
        for i in 0..200 {
            source.push_str(&format!("let value{i} = {i}\n"));
        }
        source.push_str("let result = value199\n");
        // Exercise the shared summary lookup directly, independent of transient
        // process-wide RSS changes from concurrently running parser tests.
        let parsed = crate::syntax::parse(&source);
        let token = parsed.token_at(201, 13).unwrap();
        assert!(parsed.local_binding(token).is_some());
        let _budget = crate::document_budget::Scope::enter();
        assert!(crate::document_budget::spend(499_900));
        assert!(parsed.local_binding(token).is_none());
        assert_eq!(
            crate::document_budget::reason(),
            Some("document-work-budget")
        );
    }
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
    fn definition(source: &str, at: Position, expected: Range) {
        let answer = query(
            Snapshot {
                uri: "file:///Main.fs",
                source,
                version: 1,
                source_hash: "test",
            },
            at,
            Operation::Definition,
            &CancellationToken::new(),
        )
        .unwrap()
        .unwrap_or_else(|| panic!("{}\n{:?}", source, crate::treesitter::parse(source)));
        assert_eq!(
            answer.locations,
            vec![Location {
                uri: "file:///Main.fs".into(),
                range: expected
            }]
        );
    }
    #[test]
    fn document_class_property_does_not_promote_private_or_method_members() {
        for member in [
            "member private _.Count = 1",
            "member _.Count(value:int) = value",
        ] {
            let source=format!("module M\ntype private Box() =\n    {member}\nlet read () =\n    let box = Box()\n    box.Count\n");
            assert!(query(
                Snapshot {
                    uri: "file:///Main.fs",
                    source: &source,
                    version: 1,
                    source_hash: "test"
                },
                Position {
                    line: 5,
                    character: 8
                },
                Operation::Definition,
                &CancellationToken::new()
            )
            .unwrap()
            .is_none());
        }
    }
    #[test]
    fn document_class_property_uses_proven_local_constructor_owner() {
        definition("module M\ntype private Box() =\n    member _.Count = 1\nlet read () =\n    let box = Box()\n    box.Count\n", Position { line:5,character:8 }, Range { start: Position { line:2,character:13 }, end: Position { line:2,character:18 } });
    }
    #[test]
    fn document_match_fresh_record_uses_other_branch_owner_constraint() {
        definition("module M\ntype State = { Value:int }\nlet read choice =\n    let seed:State = { Value=0 }\n    let result =\n        match choice with\n        | First -> seed\n        | Second value ->\n            match value with\n            | Third -> { Value=1 }\n            | Fourth -> seed\n    result.Value\n", Position { line:11,character:11 }, Range { start: Position { line:1,character:15 }, end: Position { line:1,character:20 } });
    }
    #[test]
    fn document_nested_match_record_owner_requires_uniform_branches() {
        definition("module M\ntype State = { Value:int }\nlet read choice =\n    let seed:State = { Value=0 }\n    let result =\n        match choice with\n        | First -> seed\n        | Second value ->\n            match value with\n            | Third -> { seed with Value=1 }\n            | Fourth -> seed\n    result.Value\n", Position { line:11,character:11 }, Range { start: Position { line:1,character:15 }, end: Position { line:1,character:20 } });
    }
    #[test]
    fn document_recursive_module_keeps_lexical_annotation_proof() {
        definition(
            "module rec M\nlet read (options: {| Enabled:bool; Count:int |}) = options.Enabled\n",
            Position {
                line: 1,
                character: 60,
            },
            Range {
                start: Position {
                    line: 1,
                    character: 22,
                },
                end: Position {
                    line: 1,
                    character: 29,
                },
            },
        );
        let source = "module rec M\nlet value = 1\nlet result = value\n";
        assert!(query(
            Snapshot {
                uri: "file:///Main.fs",
                source,
                version: 1,
                source_hash: "test"
            },
            Position {
                line: 2,
                character: 13
            },
            Operation::Definition,
            &CancellationToken::new()
        )
        .unwrap()
        .is_none());
    }
    #[test]
    fn document_match_owner_rejects_unknown_or_conflicting_branch_types() {
        for second in [
            "other",
            "unknown()",
            "(let seed = other in seed)",
            "{ Value=1; Extra=2 }",
        ] {
            let source = format!("module M\ntype State = {{ Value:int }}\ntype Other = {{ Value:int; Extra:int }}\nlet read choice (other:Other) =\n    let seed:State = {{ Value=0 }}\n    let result =\n        match choice with\n        | First -> seed\n        | Second -> {second}\n    result.Value\n");
            assert!(
                query(
                    Snapshot {
                        uri: "file:///Main.fs",
                        source: &source,
                        version: 1,
                        source_hash: "test"
                    },
                    Position {
                        line: 9,
                        character: 11
                    },
                    Operation::Definition,
                    &CancellationToken::new()
                )
                .unwrap()
                .is_none(),
                "{source}"
            );
        }
    }
    #[test]
    fn document_match_record_result_preserves_shared_copy_owner() {
        definition("module M\ntype State = { Value:int }\nlet read choice =\n    let seed:State = { Value=0 }\n    let result =\n        match choice with\n        | First -> seed\n        | Second -> { seed with Value=1 }\n    result.Value\n", Position { line: 8, character: 11 }, Range { start: Position { line: 1, character: 15 }, end: Position { line: 1, character: 20 } });
    }
    #[test]
    fn document_anonymous_record_member_uses_explicit_annotation() {
        definition(
            "module M\nlet read (options: {| Enabled:bool; Count:int |}) = options.Enabled\n",
            Position {
                line: 1,
                character: 60,
            },
            Range {
                start: Position {
                    line: 1,
                    character: 22,
                },
                end: Position {
                    line: 1,
                    character: 29,
                },
            },
        );
    }
    #[test]
    fn document_global_namespace_preserves_nested_lexical_scope() {
        definition(
            "namespace global\nmodule Helpers =\n    let run input = call (fun value -> value)\n",
            Position {
                line: 2,
                character: 39,
            },
            Range {
                start: Position {
                    line: 2,
                    character: 30,
                },
                end: Position {
                    line: 2,
                    character: 35,
                },
            },
        );
    }
    #[test]
    fn document_local_operator_scopes_exclude_rebindings_and_public_domains() {
        for source in [
            "module M\nlet (<*>) = apply\nlet result = a <*> b\n",
            "module M\nlet combine a b =\n    let (<*>) = apply\n    let (<*>) = other\n    a <*> b\n",
            "module M\nlet combine a b =\n    let (<*>) = apply\n    let escaped = ``op_LessMultiplyGreater``\n    a <*> b\n",
            "module M\nlet combine a b =\n    let (<*>) = apply\n    let escaped = Other.(<*>)\n    a <*> b\n",
        ] {
            let parsed = crate::treesitter::parse_document(source);
            let first = source.find("(<*>)").unwrap()+1;
            // A later independently proved local binding is allowed, but the
            // earlier or exported binding must not claim the closed use set.
            assert!(!parsed.lexical_operators.iter().any(|o| o.declaration.start == first), "{source}");
        }
    }
    #[test]
    fn document_local_operator_alias_definition_and_closed_references() {
        let source = "module M\nlet combine f x y =\n    let (<*>) = apply\n    f x <*> y\n";
        let snapshot = Snapshot {
            uri: "file:///Main.fs",
            source,
            version: 1,
            source_hash: "test",
        };
        let expected = Range {
            start: Position {
                line: 2,
                character: 9,
            },
            end: Position {
                line: 2,
                character: 12,
            },
        };
        definition(
            source,
            Position {
                line: 3,
                character: 9,
            },
            expected,
        );
        let answer = query(
            snapshot,
            Position {
                line: 3,
                character: 9,
            },
            Operation::References {
                include_declaration: true,
            },
            &CancellationToken::new(),
        )
        .unwrap()
        .expect("closed local operator references");
        assert_eq!(
            answer.locations.iter().map(|l| l.range).collect::<Vec<_>>(),
            vec![
                expected,
                Range {
                    start: Position {
                        line: 3,
                        character: 8
                    },
                    end: Position {
                        line: 3,
                        character: 11
                    }
                }
            ]
        );
    }
    #[test]
    fn document_class_local_shadows_constructor_parameter_after_initializer() {
        let source = "module M\ntype Counter(value:int) =\n    let mutable value = value\n    member _.Read() = value\n    member _.Write(next:int) = value <- next\n";
        let parameter = Range {
            start: Position {
                line: 1,
                character: 13,
            },
            end: Position {
                line: 1,
                character: 18,
            },
        };
        let local = Range {
            start: Position {
                line: 2,
                character: 16,
            },
            end: Position {
                line: 2,
                character: 21,
            },
        };
        definition(
            source,
            Position {
                line: 2,
                character: 24,
            },
            parameter,
        );
        definition(
            source,
            Position {
                line: 3,
                character: 22,
            },
            local,
        );
        definition(
            source,
            Position {
                line: 4,
                character: 31,
            },
            local,
        );
    }
    #[test]
    fn document_record_field_uses_annotation_owner() {
        let source = "module M\ntype Item = { Value:int }\nlet read (item:Item) = item.Value\n";
        definition(
            source,
            Position {
                line: 2,
                character: 28,
            },
            Range {
                start: Position {
                    line: 1,
                    character: 14,
                },
                end: Position {
                    line: 1,
                    character: 19,
                },
            },
        );
    }
    #[test]
    fn document_shared_scope_record_rhs_and_pattern_definitions() {
        definition(
            "module M\nlet build value = { Value = value }\n",
            Position {
                line: 1,
                character: 28,
            },
            Range {
                start: Position {
                    line: 1,
                    character: 10,
                },
                end: Position {
                    line: 1,
                    character: 15,
                },
            },
        );
        definition("module M\nlet read input =\n    match input with\n    | Some value -> value\n    | None -> 0\n",Position { line:3,character:20 },Range { start:Position { line:3,character:11 },end:Position { line:3,character:16 } });
        definition(
            "module M\nlet build value = value\nlet result = build 1\n",
            Position {
                line: 2,
                character: 13,
            },
            Range {
                start: Position {
                    line: 1,
                    character: 4,
                },
                end: Position {
                    line: 1,
                    character: 9,
                },
            },
        );
    }
    #[test]
    fn document_computation_binding_definition_and_references() {
        let source =
            "module M\nlet result = maybe {\n    let! value = fetch()\n    return value\n}\n";
        definition(
            source,
            Position {
                line: 3,
                character: 11,
            },
            Range {
                start: Position {
                    line: 2,
                    character: 9,
                },
                end: Position {
                    line: 2,
                    character: 14,
                },
            },
        );
        let answer = query(
            Snapshot {
                uri: "file:///Main.fs",
                source,
                version: 1,
                source_hash: "test",
            },
            Position {
                line: 3,
                character: 11,
            },
            Operation::References {
                include_declaration: true,
            },
            &CancellationToken::new(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            answer.locations.iter().map(|l| l.range).collect::<Vec<_>>(),
            vec![
                Range {
                    start: Position {
                        line: 2,
                        character: 9
                    },
                    end: Position {
                        line: 2,
                        character: 14
                    }
                },
                Range {
                    start: Position {
                        line: 3,
                        character: 11
                    },
                    end: Position {
                        line: 3,
                        character: 16
                    }
                },
            ]
        );
    }
    #[test]
    fn document_shared_scope_pattern_references_are_closed() {
        let source = "module M\nlet read input =\n    match input with\n    | Some value -> { Value = value }\n    | None -> { Value = 0 }\n";
        let snapshot = Snapshot {
            uri: "file:///Main.fs",
            source,
            version: 1,
            source_hash: "test",
        };
        let answer = query(
            snapshot,
            Position {
                line: 3,
                character: 30,
            },
            Operation::References {
                include_declaration: true,
            },
            &CancellationToken::new(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            answer.locations.iter().map(|l| l.range).collect::<Vec<_>>(),
            vec![
                Range {
                    start: Position {
                        line: 3,
                        character: 11
                    },
                    end: Position {
                        line: 3,
                        character: 16
                    }
                },
                Range {
                    start: Position {
                        line: 3,
                        character: 30
                    },
                    end: Position {
                        line: 3,
                        character: 35
                    }
                },
            ]
        );
    }
}
