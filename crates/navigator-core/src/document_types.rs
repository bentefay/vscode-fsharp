//! Same-document nominal name proofs. No project, assembly, or inference fallback.
use super::*;

use std::{collections::BTreeMap, rc::Rc};

#[derive(Clone, Default)]
struct Environment<'a> {
    types: BTreeMap<(String, usize), Node<'a>>,
    modules: BTreeMap<String, Rc<Environment<'a>>>,
    values: BTreeMap<String, Node<'a>>,
    active_cases: BTreeMap<String, Node<'a>>,
    constructors: BTreeMap<String, Node<'a>>,
    module_heads: BTreeMap<String, Node<'a>>,
    owners: BTreeMap<String, Rc<Environment<'a>>>,
    fields: BTreeMap<String, Node<'a>>,
    labels: BTreeMap<String, Rc<Environment<'a>>>,
}

#[derive(Clone, Copy, PartialEq)]
enum Role {
    Type,
    Value,
    Pattern,
    Constructor,
    Module,
    Field,
    RecordField,
}

fn ids<'a>(node: Node<'a>, source: &str) -> Option<Vec<String>> {
    let nodes = if node.kind() == "identifier" {
        vec![node]
    } else {
        children(node)
    };
    nodes
        .into_iter()
        .map(|id| {
            (id.kind() == "identifier" && name(raw(id, source))).then(|| raw(id, source).to_owned())
        })
        .collect()
}

fn module<'a>(env: &Environment<'a>, path: &[String]) -> Option<Rc<Environment<'a>>> {
    let mut result = env.modules.get(path.first()?)?.clone();
    for part in &path[1..] {
        result = result.modules.get(part)?.clone();
    }
    Some(result)
}

fn resolve<'a>(
    env: &Environment<'a>,
    path: &[String],
    arity: usize,
    role: Role,
) -> Option<Node<'a>> {
    if role == Role::RecordField {
        let owner = env.labels.get(path.get(1)?)?;
        if path[1..]
            .iter()
            .any(|label| !owner.fields.contains_key(label))
        {
            return None;
        }
        return owner.fields.get(&path[0]).copied();
    }
    let name = path.last()?.clone();
    if path.len() == 1 {
        return match role {
            Role::Type => env.types.get(&(name, arity)).copied(),
            Role::Value => env.values.get(&name).copied(),
            Role::Constructor => env
                .values
                .get(&name)
                .or_else(|| env.constructors.get(&name))
                .copied(),
            Role::Pattern => env
                .active_cases
                .get(&name)
                .or_else(|| env.values.get(&name))
                .copied(),
            Role::Module => env.module_heads.get(&name).copied(),
            Role::Field => env.fields.get(&name).copied(),
            Role::RecordField => unreachable!(),
        };
    }
    // Nested types take precedence over module paths. Their resolution is not
    // covered by this route; a known competing type must withhold the proof.
    if role == Role::Type && env.types.keys().any(|(name, _)| name == &path[0]) {
        return None;
    }
    if role != Role::Type && env.values.contains_key(&path[0]) {
        return None;
    }
    if role == Role::Field {
        let container = if path.len() == 2 {
            Rc::new(env.clone())
        } else {
            module(env, &path[..path.len() - 2])?
        };
        return container
            .owners
            .get(&path[path.len() - 2])?
            .fields
            .get(&name)
            .copied();
    }
    let owner = module(env, &path[..path.len() - 1]).or_else(|| {
        (path.len() == 2)
            .then(|| env.owners.get(&path[0]).cloned())
            .flatten()
    })?;
    resolve(&owner, &path[path.len() - 1..], arity, role)
}

fn value_use(selected: Node<'_>, source: &str) -> Option<(Vec<String>, Role)> {
    let mut parent = selected.parent()?;
    if !matches!(parent.kind(), "long_identifier" | "long_identifier_or_op") {
        return None;
    }
    while let Some(outer) = parent
        .parent()
        .filter(|n| matches!(n.kind(), "long_identifier" | "long_identifier_or_op"))
    {
        parent = outer;
    }
    fn flatten<'a>(node: Node<'a>, result: &mut Vec<Node<'a>>) -> Option<()> {
        match node.kind() {
            "identifier" => result.push(node),
            "long_identifier" | "long_identifier_or_op" => {
                for child in children(node) {
                    flatten(child, result)?;
                }
            }
            _ => return None,
        }
        Some(())
    }
    let mut parts = Vec::new();
    flatten(parent, &mut parts)?;
    let end = parts.iter().position(|n| n.id() == selected.id())?;
    let mut role = if end + 1 < parts.len() {
        Role::Module
    } else {
        Role::Value
    };
    parts.truncate(end + 1);
    let path = parts
        .iter()
        .map(|n| raw(*n, source).to_owned())
        .collect::<Vec<_>>();
    // Types, labels and binders are separate namespaces. Only expression names
    // and constructor heads in patterns enter the value lookup here.
    let owner = parent.parent()?;
    if owner.kind() == "import_decl" {
        if token(owner, "type") {
            return None;
        }
        role = Role::Module;
    }
    if owner.kind() == "field_initializer"
        && owner
            .child_by_field_name("field")
            .is_some_and(|n| n.id() == parent.id())
    {
        if path.len() < 2 {
            let fields = owner.parent()?;
            let literal = fields.parent()?;
            let definition = literal.parent()?;
            // Only an unannotated direct let/function result lacks an expected
            // record type from an argument, update, outer field or annotation.
            if fields.kind() != "field_initializers"
                || literal.kind() != "brace_expression"
                || definition.kind() != "function_or_value_defn"
                || definition
                    .child_by_field_name("body")
                    .is_none_or(|n| n.id() != literal.id())
                || children(definition).len() != 2
            {
                return None;
            }
            let head = children(definition)[0];
            if head.kind() == "value_declaration_left"
                && children(head).iter().any(|n| n.kind() == "typed_pattern")
            {
                return None;
            }
            let mut names = vec![path[0].clone()];
            let mut unique = std::collections::BTreeSet::new();
            for field in children(fields) {
                let name = ids(field.child_by_field_name("field")?, source)?;
                if name.len() != 1 || !unique.insert(name[0].clone()) {
                    return None;
                }
                names.push(name[0].clone());
            }
            return Some((names, Role::RecordField));
        }
        role = Role::Field;
    }
    if role != Role::Module
        && matches!(
            owner.kind(),
            "simple_type"
                | "generic_type"
                | "postfix_type"
                | "type_name"
                | "field_pattern"
                | "module_abbrev"
        )
    {
        return None;
    }
    if owner.kind() == "identifier_pattern" && path.len() == 1 && ordinary_name(&path[0]) {
        return None;
    }
    if owner.kind() == "identifier_pattern" && role == Role::Value {
        role = Role::Pattern;
    }
    if role == Role::Value
        && owner.kind() == "application_expression"
        && children(owner)
            .first()
            .is_some_and(|n| n.id() == parent.id())
    {
        // An explicit `new` has different value/type precedence. This path is
        // only the ordinary source constructor application form.
        if owner
            .parent()
            .is_some_and(|n| n.kind() == "prefixed_expression" && token(n, "new"))
        {
            return None;
        }
        role = Role::Constructor;
    }
    Some((path, role))
}

fn nominal_use(selected: Node<'_>, source: &str) -> Option<(Vec<String>, usize)> {
    let name = selected.parent()?;
    // `type Alias = Existing` is syntactically a singleton union until name
    // resolution proves Existing is a type. An explicit bar/payload is a case.
    if name.kind() == "union_type_case" && children(name).len() == 1 {
        let cases = name.parent()?;
        let declaration = cases.parent()?;
        if cases.kind() == "union_type_cases"
            && children(cases).len() == 1
            && !token(cases, "|")
            && declaration.kind() == "union_type_defn"
            && children(declaration).len() == 2
        {
            return Some((vec![raw(selected, source).to_owned()], 0));
        }
        return None;
    }
    if name.kind() != "long_identifier" || children(name).last()?.id() != selected.id() {
        return None;
    }
    let owner = name.parent()?;
    let arity = match owner.kind() {
        "simple_type" => 0,
        "generic_type" => {
            let arguments = children(owner)
                .into_iter()
                .find(|n| n.kind() == "type_attributes")?;
            children(arguments).len()
        }
        "postfix_type" if children(owner).last()?.id() == name.id() => 1,
        _ => return None,
    };
    Some((ids(name, source)?, arity))
}

fn type_head<'a>(node: Node<'a>, source: &str) -> Option<(String, usize, Node<'a>, bool)> {
    if node.kind() == "type_extension" {
        return None;
    }
    let head = children(node)
        .into_iter()
        .find(|n| n.kind() == "type_name")?;
    let name = head.child_by_field_name("type_name")?;
    let parts = ids(name, source)?;
    if parts.len() != 1 {
        return None;
    }
    let target = if name.kind() == "identifier" {
        name
    } else {
        children(name)[0]
    };
    let mut arity = 0;
    for child in children(head) {
        if child.kind() == "type_argument" {
            arity += 1;
        }
        if child.kind() == "type_arguments" {
            arity += children(child)
                .iter()
                .filter(|n| n.kind() == "type_argument_defn")
                .count();
        }
    }
    let public = !children(head)
        .iter()
        .any(|n| n.kind() == "access_modifier" && raw(*n, source) == "private");
    Some((parts[0].clone(), arity, target, public))
}

fn lexical_root_clear(selected: Node<'_>, target: Node<'_>, work: &mut Work<'_, '_>) -> bool {
    let started = Instant::now();
    let parsed = crate::treesitter::parse_document(work.source);
    work.metrics.parsed_bytes += work.source.len();
    work.metrics.parse_elapsed_micros += started.elapsed().as_micros().min(u64::MAX as u128) as u64;
    work.metrics.visited_nodes += parsed.tokens.len();
    if !work.step(0) {
        return false;
    }
    let Some(mut root) = parsed
        .tokens
        .iter()
        .position(|t| t.start == selected.start_byte())
    else {
        return false;
    };
    while root >= 2 && parsed.tokens[root - 1].text == "." && parsed.tokens[root - 2].ident {
        root -= 2;
    }
    let usage = &parsed.tokens[root];
    let nominal_case = target
        .parent()
        .is_some_and(|n| n.kind() == "union_type_case");
    let active_case = target.kind() == "active_pattern_op_name";
    if active_case {
        let mut pattern = selected.parent();
        while pattern
            .is_some_and(|n| matches!(n.kind(), "long_identifier" | "long_identifier_or_op"))
        {
            pattern = pattern.and_then(|n| n.parent());
        }
        if pattern.is_none_or(|n| n.kind() != "identifier_pattern" || children(n).len() != 2) {
            return false;
        }
    }
    if parsed.uncertain.iter().any(|span| {
        span.start <= usage.start
            && usage.start < span.end
            && span.name.as_ref().is_none_or(|name| name == &usage.text)
            && !(span.reason == "Computation-expression binding requires builder scope analysis"
                && parsed
                    .lexical_computation_scopes
                    .contains(&[span.start, span.end]))
            && !((nominal_case || active_case)
                && span.reason == "Uppercase pattern requires constructor/literal lookup"
                && span.start == usage.start)
            && !(active_case
                && span.reason == "Active pattern declaration requires scoped pattern resolution"
                && parsed.pattern_declarations.iter().any(|d| {
                    parsed.tokens[d.token].start == target.start_byte()
                        && d.scope_start == span.start
                        && d.scope_end == span.end
                }))
            && !(nominal_case
                && span.reason == "Active pattern declaration requires scoped pattern resolution"
                && span.start < target.start_byte())
    }) {
        return false;
    }
    if parsed.potential_bindings.iter().any(|d| {
        d.name == usage.text && d.visible_start <= usage.start && usage.start < d.scope_end
    }) {
        return false;
    }
    parsed
        .local_binding(root)
        .is_none_or(|d| d.top_level && parsed.tokens[d.token].start == target.start_byte())
}

// Walk declarations in source order. Unknown opens invalidate the visible
// tables, never fabricate absence of a matching external name. A subsequent
// local declaration or a fully known local open establishes fresh evidence.
fn scope<'a>(
    node: Node<'a>,
    selected: Node<'a>,
    path: &[String],
    arity: usize,
    role: Role,
    inherited: Environment<'a>,
    work: &mut Work<'_, '_>,
    depth: usize,
) -> Option<(Environment<'a>, Option<Node<'a>>)> {
    if !work.step(depth) || token(node, "rec") {
        return None;
    }
    let mut visible = inherited;
    let mut exported = Environment::default();
    for item in children(node).into_iter().flat_map(|item| {
        if item.kind() == "declaration_expression" && item.child_by_field_name("in").is_none() {
            children(item)
        } else {
            vec![item]
        }
    }) {
        if !work.step(depth + 1) {
            return None;
        }
        let contains =
            item.start_byte() <= selected.start_byte() && selected.end_byte() <= item.end_byte();
        if item.start_byte() > selected.start_byte() {
            break;
        }
        // A recovered declaration/import can introduce any name. Do not infer
        // its exports or continue with an earlier environment across it. An
        // unrelated function body cannot introduce names into this scope.
        if item.is_error()
            || item.is_missing()
            || (item.has_error()
                && !matches!(
                    item.kind(),
                    "function_or_value_defn" | "named_module" | "namespace" | "module_defn"
                ))
        {
            return None;
        }
        match item.kind() {
            "named_module" | "namespace" => {
                if contains {
                    return scope(
                        item,
                        selected,
                        path,
                        arity,
                        role,
                        Environment::default(),
                        work,
                        depth + 1,
                    );
                }
                // Other namespace groups may merge with external sources.
                visible = Environment::default();
            }
            "module_defn" => {
                if children(item).iter().any(|n| n.kind() == "attributes") || token(item, "rec") {
                    // Auto-open/recursive modules may introduce or shadow exported
                    // names too. Withhold the whole module table, not just visibility.
                    return None;
                }
                let head = children(item)
                    .into_iter()
                    .find(|n| n.kind() == "identifier")?;
                let name = raw(head, work.source).to_owned();
                if !self::name(&name) {
                    return None;
                }
                visible.module_heads.insert(name.clone(), head);
                if !children(item)
                    .iter()
                    .any(|n| n.kind() == "access_modifier" && raw(*n, work.source) == "private")
                {
                    exported.module_heads.insert(name.clone(), head);
                }
                let body: Vec<_> = children(item)
                    .into_iter()
                    .filter(|n| n.start_byte() > head.end_byte() && n.kind() != "access_modifier")
                    .collect();
                let alias = body.len() == 1
                    && matches!(
                        body[0].kind(),
                        "identifier" | "long_identifier" | "long_identifier_or_op"
                    );
                if alias {
                    let target = ids(body[0], work.source).and_then(|p| module(&visible, &p));
                    visible.modules.remove(&name);
                    if let Some(target) = target {
                        visible.modules.insert(name, target);
                    }
                    if contains {
                        return Some((exported, None));
                    }
                } else {
                    let (contents, found) = scope(
                        item,
                        selected,
                        path,
                        arity,
                        role,
                        visible.clone(),
                        work,
                        depth + 1,
                    )?;
                    if contains {
                        return Some((exported, found));
                    }
                    let contents = Rc::new(contents);
                    visible.modules.insert(name.clone(), contents.clone());
                    if !children(item)
                        .iter()
                        .any(|n| n.kind() == "access_modifier" && raw(*n, work.source) == "private")
                    {
                        exported.modules.insert(name, contents);
                    }
                }
            }
            "module_abbrev" => {
                let cs = children(item);
                let head = cs.iter().find(|n| n.kind() == "identifier")?;
                let target = cs
                    .iter()
                    .find(|n| n.kind() == "long_identifier")
                    .and_then(|n| ids(*n, work.source))
                    .and_then(|p| module(&visible, &p));
                let name = raw(*head, work.source).to_owned();
                visible.module_heads.insert(name.clone(), *head);
                visible.modules.remove(&name);
                if let Some(target) = target {
                    visible.modules.insert(name, target);
                }
            }
            "import_decl" => {
                if contains {
                    return Some((exported, resolve(&visible, path, arity, role)));
                }
                let target = if token(item, "type") {
                    None
                } else {
                    children(item)
                        .into_iter()
                        .find(|n| n.kind() == "long_identifier")
                        .and_then(|n| ids(n, work.source))
                        .and_then(|p| module(&visible, &p))
                };
                if let Some(target) = target {
                    visible.types.extend(target.types.clone());
                    visible.modules.extend(target.modules.clone());
                    visible.values.extend(target.values.clone());
                    visible.active_cases.extend(target.active_cases.clone());
                    visible.constructors.extend(target.constructors.clone());
                    for name in target.values.keys() {
                        visible.active_cases.remove(name);
                    }
                    for name in target.active_cases.keys() {
                        visible.values.remove(name);
                    }
                    visible.module_heads.extend(target.module_heads.clone());
                    visible.owners.extend(target.owners.clone());
                    visible.labels.extend(target.labels.clone());
                } else {
                    visible = Environment::default();
                }
            }
            "type_definition" => {
                for declaration in children(item)
                    .into_iter()
                    .filter(|n| n.kind() != "attributes")
                {
                    // Unsupported heads (notably escaped names) can shadow an
                    // ordinary spelling. Never retain an outer exact binding
                    // or export a misleadingly empty module in that case.
                    let (name, count, target, public) = type_head(declaration, work.source)?;
                    visible.types.insert((name.clone(), count), target);
                    visible.constructors.remove(&name);
                    exported.constructors.remove(&name);
                    if declaration.kind() == "anon_type_defn"
                        && count == 0
                        && children(declaration)
                            .iter()
                            .any(|n| n.kind() == "primary_constr_args")
                    {
                        visible.constructors.insert(name.clone(), target);
                        if public {
                            exported.constructors.insert(name.clone(), target);
                        }
                    }
                    if public {
                        exported.types.insert((name.clone(), count), target);
                    }
                    let mut owner = Environment::default();
                    if declaration.kind() == "record_type_defn" {
                        for fields in children(declaration)
                            .into_iter()
                            .filter(|n| n.kind() == "record_fields")
                        {
                            for field in children(fields) {
                                let Some(head) = children(field)
                                    .into_iter()
                                    .find(|n| n.kind() == "identifier")
                                else {
                                    return None;
                                };
                                owner.fields.insert(raw(head, work.source).into(), head);
                            }
                        }
                    }
                    if declaration.kind() == "union_type_defn" {
                        for cases in children(declaration)
                            .into_iter()
                            .filter(|n| n.kind() == "union_type_cases")
                        {
                            // A bare singleton RHS can be an abbreviation. It
                            // supplies no constructor identity without a bar or
                            // payload, even if its spelling starts uppercase.
                            if !token(cases, "|")
                                && children(cases)
                                    .iter()
                                    .all(|case| children(*case).len() == 1)
                            {
                                continue;
                            }
                            for case in children(cases) {
                                let Some(head) = children(case)
                                    .into_iter()
                                    .find(|n| n.kind() == "identifier")
                                else {
                                    return None;
                                };
                                owner.values.insert(raw(head, work.source).into(), head);
                            }
                        }
                        // Attributes may request qualification or alter exported
                        // names. Qualified owner lookup remains available only for
                        // ordinary un-attributed declarations in this route.
                        if !children(item).iter().any(|n| n.kind() == "attributes")
                            && !children(declaration).iter().any(|n| {
                                n.kind() == "attributes"
                                    || (n.kind() == "type_name"
                                        && children(*n).iter().any(|n| n.kind() == "attributes"))
                            })
                        {
                            visible.values.extend(owner.values.clone());
                            for name in owner.values.keys() {
                                visible.active_cases.remove(name);
                            }
                            if public {
                                exported.values.extend(owner.values.clone());
                                for name in owner.values.keys() {
                                    exported.active_cases.remove(name);
                                }
                            }
                        } else {
                            // Attribute resolution can change qualification.
                            // Unknown export eligibility is never evidence that
                            // an earlier same-spelled constructor remains visible.
                            for name in owner.values.keys() {
                                visible.values.remove(name);
                                visible.active_cases.remove(name);
                                exported.values.remove(name);
                                exported.active_cases.remove(name);
                            }
                        }
                    }
                    let owner = Rc::new(owner);
                    let attributed = children(item).iter().any(|n| n.kind() == "attributes")
                        || children(declaration).iter().any(|n| {
                            n.kind() == "attributes"
                                || (n.kind() == "type_name"
                                    && children(*n).iter().any(|n| n.kind() == "attributes"))
                        });
                    if !attributed {
                        for label in owner.fields.keys() {
                            visible.labels.insert(label.clone(), owner.clone());
                            if public {
                                exported.labels.insert(label.clone(), owner.clone());
                            }
                        }
                    } else {
                        for label in owner.fields.keys() {
                            visible.labels.remove(label);
                            exported.labels.remove(label);
                        }
                    }
                    visible.owners.insert(name.clone(), owner.clone());
                    if public {
                        exported.owners.insert(name, owner);
                    }
                }
                if contains {
                    let target = resolve(&visible, path, arity, role)?;
                    if role != Role::Type && !lexical_root_clear(selected, target, work) {
                        return None;
                    }
                    return Some((exported, Some(target)));
                }
            }
            "exception_definition" => {
                // An exception constructor participates in the value/pattern
                // namespace in declaration order, including shadowing unions.
                let named = item.child_by_field_name("exception_name")?;
                let names = ids(named, work.source)?;
                if names.len() != 1 {
                    return None;
                }
                let head = if named.kind() == "identifier" {
                    named
                } else {
                    children(named)[0]
                };
                let name = raw(head, work.source).to_owned();
                if !self::name(&name) || children(item).iter().any(|n| n.kind() == "attributes") {
                    return None;
                }
                visible.values.insert(name.clone(), head);
                visible.active_cases.remove(&name);
                exported.active_cases.remove(&name);
                if !children(item)
                    .iter()
                    .any(|n| n.kind() == "access_modifier" && raw(*n, work.source) == "private")
                {
                    exported.values.insert(name, head);
                }
                if contains {
                    return Some((exported, resolve(&visible, path, arity, role)));
                }
            }
            "function_or_value_defn" => {
                let head = children(item).into_iter().find(|n| {
                    matches!(
                        n.kind(),
                        "function_declaration_left" | "value_declaration_left"
                    )
                })?;
                let target = if head.kind() == "function_declaration_left" {
                    children(head)
                        .into_iter()
                        .find(|n| n.kind() == "identifier")
                } else {
                    children(head)
                        .into_iter()
                        .find_map(|n| pattern(n, work.source))
                };
                // Unknown heads can shadow a prior value. Do not export a
                // seemingly empty module or retain a guessed earlier binding.
                let Some(target) = target else {
                    let active = children(head)
                        .into_iter()
                        .find(|n| n.kind() == "active_pattern");
                    if let Some(active) = active.filter(|active| {
                        children(*active).iter().all(|n| {
                            n.kind() == "wildcard_active_pattern_op"
                                || (n.kind() == "active_pattern_op_name"
                                    && name(raw(*n, work.source)))
                        })
                    }) {
                        let cases = children(active);
                        let single_partial = cases
                            .iter()
                            .filter(|n| {
                                n.kind() == "active_pattern_op_name" && raw(**n, work.source) != "_"
                            })
                            .count()
                            == 1
                            && raw(active, work.source).contains("|_|")
                            // Public recognizers retain the existing signature
                            // target policy. Private source cases are local to
                            // this implementation and never exported here.
                            && children(head).iter().any(|n| n.kind()=="access_modifier" && raw(*n,work.source)=="private")
                            && children(head)
                                .iter()
                                .find(|n| n.kind() == "argument_patterns")
                                .is_some_and(|n| children(*n).len() == 1)
                            && !children(item).iter().any(|n| n.kind() == "attributes")
                            && !item.parent().is_some_and(|n| {
                                children(n).iter().any(|n| n.kind() == "attributes")
                            });
                        // A recognizer body may be unsupported, but its explicit
                        // case header cannot bind unrelated module values.
                        for case in children(active) {
                            visible.values.remove(raw(case, work.source));
                            exported.values.remove(raw(case, work.source));
                            visible.active_cases.remove(raw(case, work.source));
                            exported.active_cases.remove(raw(case, work.source));
                            if single_partial && case.kind() == "active_pattern_op_name" {
                                visible
                                    .active_cases
                                    .insert(raw(case, work.source).into(), case);
                                if !children(head).iter().any(|n| {
                                    n.kind() == "access_modifier"
                                        && raw(*n, work.source) == "private"
                                }) {
                                    exported
                                        .active_cases
                                        .insert(raw(case, work.source).into(), case);
                                } else {
                                    exported.active_cases.remove(raw(case, work.source));
                                }
                            }
                        }
                    } else {
                        visible.values.clear();
                        exported.values.clear();
                        visible.active_cases.clear();
                        exported.active_cases.clear();
                    }
                    if contains {
                        return None;
                    }
                    continue;
                };
                if contains {
                    if role == Role::Type {
                        return Some((exported, resolve(&visible, path, arity, role)));
                    }
                    let target = resolve(&visible, path, arity, role)?;
                    if !lexical_root_clear(selected, target, work) {
                        return None;
                    }
                    return Some((exported, Some(target)));
                }
                visible
                    .values
                    .insert(raw(target, work.source).into(), target);
                visible.active_cases.remove(raw(target, work.source));
                exported.active_cases.remove(raw(target, work.source));
                if !children(head)
                    .iter()
                    .any(|n| n.kind() == "access_modifier" && raw(*n, work.source) == "private")
                {
                    exported
                        .values
                        .insert(raw(target, work.source).into(), target);
                }
            }
            "compiler_directive_decl" => return None,
            _ if contains => return Some((exported, resolve(&visible, path, arity, role))),
            _ => {}
        }
    }
    Some((exported, None))
}

pub(super) fn name(s: &str) -> bool {
    s.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'\'')
}

pub(super) fn definition<'a>(
    root: Node<'a>,
    selected: Node<'a>,
    work: &mut Work<'_, '_>,
) -> Option<Node<'a>> {
    let (path, arity, role) = if let Some((path, arity)) = nominal_use(selected, work.source) {
        (path, arity, Role::Type)
    } else {
        let (path, role) = value_use(selected, work.source)?;
        (path, 0, role)
    };
    scope(
        root,
        selected,
        &path,
        arity,
        role,
        Environment::default(),
        work,
        0,
    )?
    .1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(marked: &str, exact: bool) {
        let target = marked.find('«').unwrap();
        let end = marked.find('»').unwrap();
        let name = &marked[target + '«'.len_utf8()..end];
        let source = marked.replace(['«', '»'], "");
        let query = source.find('§').unwrap();
        let source = source.replace('§', "");
        let source_hash = blake3::hash(source.as_bytes()).to_hex().to_string();
        let snapshot = Snapshot {
            uri: "file:///Main.fs",
            source: &source,
            version: 1,
            source_hash: &source_hash,
        };
        let at = position(&source, query);
        let result = query_with_metrics(
            snapshot,
            at,
            Operation::Definition,
            &CancellationToken::default(),
            &mut Metrics::default(),
        )
        .unwrap();
        if exact {
            let target = target - usize::from(marked[..target].contains('§')) * '§'.len_utf8();
            assert_eq!(
                result.expect(marked).locations,
                [Location {
                    uri: snapshot.uri.into(),
                    range: Range {
                        start: position(&source, target),
                        end: position(&source, target + name.len())
                    }
                }],
                "{marked}"
            );
        } else {
            assert!(result.is_none(), "{marked}: {result:?}");
        }
        // Exported nominal types do not have a complete document-local reference domain.
        assert!(query_with_metrics(
            snapshot,
            at,
            Operation::References {
                include_declaration: true
            },
            &CancellationToken::default(),
            &mut Metrics::default()
        )
        .unwrap()
        .is_none());
    }

    #[test]
    fn document_types_positive_matrix() {
        for source in [
            "module M\ntype «Id» = int\nlet f (x:§Id) = x\n",
            "module M\nmodule Types =\n    type «SagaId» = int\nopen Types\nlet eventToSagaId () : Option<§SagaId> = None\n",
            "[<RequireQualifiedAccess>]\nmodule M\nopen External\nmodule Types =\n    type «SagaId» = int\nopen Types\nlet eventToSagaId () : Option<§SagaId> = None\n",
            "module M\nmodule Types =\n    type «Id» = int\nlet f (x:Types.§Id) = x\n",
            "module M\nmodule Types =\n    type «Id» = int\nmodule Alias = Types\nlet f (x:Alias.§Id) = x\n",
            "module M\ntype «Record» = { Value:int }\nlet f (x:§Record) = x\n",
            "module M\ntype «Choice» = A | B\nlet f (x:§Choice) = x\n",
            "module M\ntype «Class»() = member _.Value = 1\nlet f (x:§Class) = x\n",
            "module M\ntype «Box»<'a> = { Value:'a }\nlet f (x:§Box<int>) = x\n",
            "module M\ntype «Id» = int\ntype Next = §Id\n",
            "module M\ntype «Id» = int\ntype Record = { Value:§Id }\n",
            "module M\ntype «Id» = int\nmodule Inner =\n    let f (x:§Id) = x\n",
            "module M\nmodule First =\n    type Id = int\nmodule Second =\n    type «Id» = string\nopen First\nopen Second\nlet f (x:§Id) = x\n",
            "module M\ntype Id = int\nmodule Inner =\n    type «Id» = string\n    let f (x:§Id) = x\n",
        ] { check(source, true); }
    }

    #[test]
    fn document_nominal_value_scope_matrix() {
        for source in [
            "module M\ntype State = | «Ready» | Waiting\nlet state = §Ready\n",
            "module M\nmodule Helpers =\n    let «build» value = value\nlet run value = Helpers.§build value\n",
            "module M\nmodule «Helpers» =\n    let build value = value\nlet run value = §Helpers.build value\n",
            "module M\ntype Helpers = { Value:int }\nmodule Helpers =\n    let «build» value = value\nlet run value = Helpers.§build value\n",
            "module M\nmodule Types =\n    type State = | «Ready» | Waiting\nopen Types\nlet state = §Ready\n",
        ] { check(source,true); }
        for source in [
            "module M\nmodule Helpers =\n    let «build» value = value\nlet run Helpers = Helpers.§build\n",
            "module M\nmodule Helpers =\n    let «build» value = value\nopen External\nlet run value = Helpers.§build value\n",
            "module M\nmodule Helpers =\n    let private «build» value = value\nlet run value = Helpers.§build value\n",
            "module M\nlet «field» = 1\nlet record = { §field = 2 }\n",
            "module M\ntype State = | «Ready» | Waiting\nlet run Ready = §Ready\n",
        ] { check(source,false); }
    }

    #[test]
    fn document_qualified_record_field_definition() {
        check(
            "module M\ntype Item = { «Value»:int }\nlet item = { Item.§Value = 1 }\n",
            true,
        );
    }

    #[test]
    fn document_record_literal_has_a_source_ordered_label_owner() {
        check("module M\nopen External\ntype Item = { «Value»:int; Count:int }\nmodule Item =\n    let build value count = { §Value=value; Count=count }\n",true);
        check("module M\ntype First = { Value:int }\ntype Second = { «Value»:int }\nlet build value = { §Value=value }\n",true);
        check("module M\ntype First = { «Value»:int }\ntype Second = { Value:int }\nlet build value : First = { §Value=value }\n",false);
    }

    #[test]
    fn document_type_attributes_preserve_the_enclosing_module_table() {
        check("module M\nmodule «Types» =\n    [<RequireQualifiedAccess>]\n    type State = | Ready | Waiting\nopen §Types\n",true);
        check("module M\nmodule Types =\n    [<RequireQualifiedAccess>]\n    type State = | Ready | Waiting\n    type «Item» = { Value:int }\nopen Types\nlet useItem (item:§Item) = item\n",true);
    }

    #[test]
    fn document_local_constructor_head_resolves_declared_class() {
        check(
            "module M\ntype «Class»() = class end\nlet x = §Class()\n",
            true,
        );
        check("module M\nopen External\ntype private «Counter»() = class end\nlet create () = §Counter()\n", true);
        check("module M\ntype private «Counter»() = class end\nopen External\nlet create () = §Counter()\n", false);
    }
    #[test]
    fn document_module_alias_qualifier_has_identity_without_export_inventory() {
        check("module M\nmodule «Alias» = External.Service\nlet make (input:§Alias.IClient) = input\n", true);
        check("module M\nmodule «Alias» = External.Service\nopen Unknown\nlet make (input:§Alias.IClient) = input\n", false);
    }
    #[test]
    fn document_active_case_definition_uses_ordered_pattern_scope() {
        check("module M\ntype State = | Ready | Waiting\nlet private (|«Ready»|_|) (state:State) : Option<State> = Some state\nlet read state =\n    match state with\n    | §Ready value -> value\n    | _ -> state\n", true);
        check("module M\nlet (|«Observed»|_|) state = Some state\nopen External\nlet read state = match state with | §Observed value -> value | _ -> state\n", false);
    }
    #[test]
    fn document_active_pattern_headers_only_shadow_their_declared_names() {
        check("module M\ntype State = | «Ready» | Waiting\nlet (|Observed|_|) state = Some state\nlet read state =\n    match state with\n    | §Ready -> 1\n    | _ -> 0\n",true);
        check("module M\ntype State = | «Ready» | Waiting\nlet (|Ready|_|) state = Some state\nlet read state =\n    match state with\n    | §Ready value -> 1\n    | _ -> 0\n",false);
    }

    #[test]
    fn document_types_refuse_unproven_binding_matrix() {
        for source in [
            "module M\ntype «Id» = int\nmodule Inner =\n    type ``Id`` = string\n    let f (x:§Id) = x\n",
            "module M\ntype «Id» = int\nmodule Inner =\n    type ``Id`` = string\nopen Inner\nlet f (x:§Id) = x\n",
            "module M\ntype «Id» = int\nopen External\nlet f (x:§Id) = x\n",
            "module M\nmodule Types =\n    type «Id» = int\nopen External\nopen Types\nlet f (x:§Id) = x\n",
            "module M\nmodule Types =\n    type «Id» = int\nlet f (x:§Id) = x\n",
            "module M\ntype «Box»<'a> = { Value:'a }\nlet f (x:§Box) = x\n",
            "module M\ntype «Id» = int\nlet Id = 1\nlet x = §Id\n",
            "module M\nlet f (x:§Id) = x\ntype «Id» = int\n",
            "module M\nmodule Outer =\n    type «Id» = int\n    [<AutoOpen>]\n    module Inner =\n        type Id = string\nopen Outer\nlet f (x:§Id) = x\n",
            "module M\nmodule Outer =\n    type private «Id» = int\nlet f (x:Outer.§Id) = x\n",
            "module M\n#if DEBUG\ntype «Id» = int\n#endif\nlet f (x:§Id) = x\n",
        ] { check(source, false); }
    }
}
