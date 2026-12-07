use crate::model::{
    AnalysisBuilder, KIND_API_CLIENT, KIND_ASSET, KIND_CALL, KIND_DATABASE, KIND_DATAFLOW,
    KIND_IMPORT, KIND_INHERITS, KIND_REFERENCES,
};
use atlas_contract::DataOperation;
use std::collections::BTreeMap;
use tree_sitter::Node;

#[derive(Clone)]
struct Scope {
    id: String,
    name: String,
    kind: &'static str,
}

pub fn walk(builder: &mut AnalysisBuilder, root: Node<'_>, source: &str) {
    let lines: Vec<&str> = source.lines().collect();
    let mut stack = vec![(root, None::<Scope>, false, false)];
    let file = builder.file_node_id().to_owned();
    while let Some((node, parent, exported, tauri)) = stack.pop() {
        let mut parent = parent;
        let exported = exported || node.kind() == "export_statement";
        let tauri = tauri
            || (node.kind() == "attribute_item" && text(node, source).contains("tauri::command"));
        if matches!(
            node.kind(),
            "comment"
                | "line_comment"
                | "block_comment"
                | "string"
                | "string_literal"
                | "raw_string_literal"
        ) {
            continue;
        }
        record_import(builder, node, source, &file);
        if let Some((kind, name)) = declaration(node, source, parent.as_ref()) {
            let qualified = parent.as_ref().map_or_else(
                || name.to_owned(),
                |scope| format!("{}.{}", scope.name, name),
            );
            let mut metadata = BTreeMap::new();
            if exported
                || text(node, source).starts_with("pub ")
                || text(node, source).starts_with("public ")
            {
                metadata.insert("exported".into(), "true".into());
            }
            if node.parent().is_some_and(|parent| {
                parent.kind() == "export_statement"
                    && text(parent, source).starts_with("export default")
            }) {
                metadata.insert("default_export".into(), "true".into());
            }
            if tauri
                || node.prev_named_sibling().is_some_and(|sibling| {
                    sibling.kind() == "attribute_item"
                        && text(sibling, source).contains("tauri::command")
                })
            {
                metadata.insert("tauri_command".into(), "true".into());
            }
            let span = location(builder, node);
            let sig = extract_signature(node, source, builder.language());
            if !sig.is_empty() {
                metadata.insert("signature".into(), sig.clone());
            }
            let doc = extract_doc(node, source, &lines, builder.language());
            if !doc.is_empty() {
                metadata.insert("doc".into(), doc);
            }
            metadata.insert(
                "sig_hash".into(),
                fnv1a_hex(&[kind, &qualified, sig.as_str()]),
            );
            metadata.insert("body_hash".into(), normalized_body_hash(text(node, source)));
            let id = builder.add_symbol_node(
                kind,
                name,
                &qualified,
                span.start_line,
                span.end_line,
                parent.as_ref().map(|scope| scope.id.as_str()),
                metadata,
            );
            record_bases(builder, node, source, &id);
            if matches!(
                name,
                "main" | "_start" | "_ready" | "onCreate" | "Awake" | "Start"
            ) && matches!(kind, "function" | "method")
            {
                builder.add_entry_point(name, Some(&id), span.start_line, span.end_line);
            }
            parent = Some(Scope {
                id,
                name: qualified,
                kind,
            });
        }

        if let Some(callee) = call_target(node, source) {
            let id = parent
                .as_ref()
                .map_or(file.as_str(), |scope| scope.id.as_str());
            let evidence = location(builder, node);
            builder.add_reference(id, callee.as_str(), KIND_CALL, evidence.clone());
            if matches!(builder.language(), "JavaScript" | "TypeScript" | "TSX") {
                if let Some((model, operation)) = prisma_operation(node, source) {
                    let line = node.start_position().row as u32 + 1;
                    let span = builder.span(line, line);
                    for kind in [KIND_DATABASE, KIND_DATAFLOW] {
                        builder.add_reference_with_operation(
                            id,
                            model,
                            kind,
                            span.clone(),
                            operation,
                        );
                    }
                }
            }
            if parent.is_some()
                && node.parent().is_some_and(|parent| {
                    matches!(
                        parent.kind(),
                        "return_statement"
                            | "variable_declarator"
                            | "let_declaration"
                            | "assignment"
                    )
                })
            {
                builder.add_reference(id, &callee, "result_flow", evidence.clone());
            }
            if matches!(
                callee.as_str(),
                "require"
                    | "import"
                    | "preload"
                    | "load"
                    | "fetch"
                    | "invoke"
                    | "axios.get"
                    | "axios.post"
                    | "axios.put"
                    | "axios.delete"
                    | "axios.patch"
            ) {
                if let Some(literal) = node
                    .child_by_field_name("arguments")
                    .and_then(|args| args.named_child(0))
                    .and_then(|value| as_literal(text(value, source)))
                {
                    match callee.as_str() {
                        "require" | "import" => {
                            builder.add_reference(&file, literal, KIND_IMPORT, evidence)
                        }
                        "load" | "preload" if literal.starts_with("res://") => {
                            builder.add_reference(id, literal, KIND_ASSET, evidence);
                        }
                        "invoke" => builder.add_reference(
                            id,
                            &format!("tauri:{literal}"),
                            KIND_API_CLIENT,
                            evidence,
                        ),
                        other if literal.starts_with('/') => {
                            let method = other
                                .strip_prefix("axios.")
                                .unwrap_or("any")
                                .to_ascii_uppercase();
                            builder.add_reference(
                                id,
                                &format!("{method} {literal}"),
                                KIND_API_CLIENT,
                                evidence,
                            );
                        }
                        _ => {}
                    }
                }
            }
        }
        if matches!(
            node.kind(),
            "jsx_opening_element" | "jsx_self_closing_element"
        ) {
            if let Some(name) =
                field_text(node, "name", source).filter(|name| name.starts_with(char::is_uppercase))
            {
                let owner = parent
                    .as_ref()
                    .map_or(file.as_str(), |scope| scope.id.as_str());
                builder.add_reference(owner, name, KIND_REFERENCES, location(builder, node));
            }
        }
        for index in (0..node.named_child_count()).rev() {
            if let Some(child) = node.named_child(index as u32) {
                stack.push((child, parent.clone(), exported, tauri));
            }
        }
    }
}

fn declaration<'a>(
    node: Node<'_>,
    source: &'a str,
    parent: Option<&Scope>,
) -> Option<(&'static str, &'a str)> {
    let member = parent.is_some_and(|scope| {
        matches!(
            scope.kind,
            "class" | "struct" | "interface" | "trait" | "impl"
        )
    });
    let mut name = field_text(node, "name", source);
    let kind = match node.kind() {
        "function_definition" | "function_declaration" | "function_item" | "function_statement" => {
            if name.is_none() {
                name = node
                    .child_by_field_name("declarator")
                    .and_then(declarator_name)
                    .map(|node| text(node, source));
            }
            if member {
                "method"
            } else {
                "function"
            }
        }
        "method_definition"
        | "method_declaration"
        | "constructor_declaration"
        | "local_function_statement" => "method",
        "class_declaration"
        | "class_definition"
        | "class_specifier"
        | "class_name_statement"
        | "inner_class"
        | "object_declaration" => "class",
        "record_declaration" | "struct_item" | "struct_declaration" | "struct_specifier" => {
            "struct"
        }
        "interface_declaration" => "interface",
        "trait_item" => "trait",
        "enum_item" | "enum_declaration" | "enum_specifier" => "enum",
        "type_alias_declaration" | "type_item" | "typealias_declaration" => "type",
        "impl_item" => {
            name = field_text(node, "type", source);
            "impl"
        }
        "mod_item"
        | "namespace_definition"
        | "namespace_declaration"
        | "file_scoped_namespace_declaration" => "namespace",
        "variable_declarator"
            if node.child_by_field_name("value").is_some_and(|value| {
                matches!(
                    value.kind(),
                    "arrow_function" | "function_expression" | "generator_function"
                )
            }) =>
        {
            "function"
        }
        "create_table" | "create_view" => {
            if name.is_none() {
                name = node.named_child(0).map(|child| text(child, source));
            }
            "table"
        }
        "model_declaration" | "model_block" | "model" => "model",
        "rule_set" => {
            name = node.named_child(0).map(|child| text(child, source));
            "selector"
        }
        "pair"
            if matches!(
                node.parent()
                    .and_then(|parent| parent.parent())
                    .map(|node| node.kind()),
                Some("document" | "program")
            ) =>
        {
            name = field_text(node, "key", source).map(unquote);
            "config_key"
        }
        _ => return None,
    };
    let name = name.or_else(|| {
        let mut cursor = node.walk();
        let answer = node
            .named_children(&mut cursor)
            .find(|child| {
                matches!(
                    child.kind(),
                    "identifier"
                        | "type_identifier"
                        | "simple_identifier"
                        | "name"
                        | "property_identifier"
                )
            })
            .map(|child| text(child, source));
        answer
    })?;
    (!name.is_empty() && name.len() < 220 && !name.contains('\n')).then_some((kind, name))
}

fn declarator_name(mut node: Node<'_>) -> Option<Node<'_>> {
    for _ in 0..16 {
        if matches!(
            node.kind(),
            "identifier" | "field_identifier" | "qualified_identifier" | "operator_name"
        ) {
            return Some(node);
        }
        node = node
            .child_by_field_name("declarator")
            .or_else(|| node.child_by_field_name("name"))
            .or_else(|| node.named_child(0))?;
    }
    None
}

fn call_target(node: Node<'_>, source: &str) -> Option<String> {
    let target = match node.kind() {
        "call"
        | "call_expression"
        | "invocation_expression"
        | "function_call"
        | "call_statement" => node
            .child_by_field_name("function")
            .or_else(|| node.child_by_field_name("name"))
            .or_else(|| node.named_child(0))?,
        "method_invocation" => {
            let name = field_text(node, "name", source)?;
            let obj = field_text(node, "object", source);
            return normalize_callee(
                &obj.map_or_else(|| name.to_owned(), |obj| format!("{obj}.{name}")),
            );
        }
        _ => return None,
    };
    normalize_callee(text(target, source))
}

fn normalize_callee(text: &str) -> Option<String> {
    let cleaned = text
        .replace("::", ".")
        .replace("->", ".")
        .replace("?.", ".");
    (!cleaned.is_empty()
        && cleaned.len() < 160
        && cleaned
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '$')))
    .then_some(cleaned)
}

fn record_bases(builder: &mut AnalysisBuilder, node: Node<'_>, source: &str, owner: &str) {
    for field in [
        "superclasses",
        "superclass",
        "interfaces",
        "extends",
        "base_list",
        "trait",
    ] {
        if let Some(base) = node.child_by_field_name(field) {
            emit_base(builder, base, source, owner);
        }
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if matches!(
            child.kind(),
            "class_heritage"
                | "base_list"
                | "delegation_specifiers"
                | "superclass"
                | "extends_clause"
        ) {
            emit_base(builder, child, source, owner);
        }
    }
}

fn emit_base(builder: &mut AnalysisBuilder, node: Node<'_>, source: &str, owner: &str) {
    if matches!(
        node.kind(),
        "identifier"
            | "type_identifier"
            | "qualified_name"
            | "generic_name"
            | "member_expression"
            | "scoped_type_identifier"
    ) {
        let value = text(node, source)
            .split('<')
            .next()
            .unwrap_or_default()
            .trim();
        if let Some(name) = normalize_callee(value) {
            builder.add_reference(owner, &name, KIND_INHERITS, location(builder, node));
        }
        return;
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        emit_base(builder, child, source, owner);
    }
}

fn record_import(builder: &mut AnalysisBuilder, node: Node<'_>, source: &str, file: &str) {
    let evidence = location(builder, node);
    let raw = text(node, source).trim();
    match node.kind() {
        "import_statement" | "export_statement" if builder.language() != "Python" => {
            let Some(module) = field_text(node, "source", source).and_then(as_literal) else {
                return;
            };
            let is_reexport = node.kind() == "export_statement";
            builder.add_reference(file, module, KIND_IMPORT, evidence.clone());
            let mut has_clause = false;
            let mut children = node.walk();
            for child in node
                .named_children(&mut children)
                .filter(|child| matches!(child.kind(), "import_clause" | "export_clause"))
            {
                has_clause = true;
                js_bindings(builder, child, source, file, module, &evidence, is_reexport);
            }
            if is_reexport && !has_clause && raw.contains('*') {
                builder.add_reference(file, &format!("{module}|*|*"), "reexport", evidence);
            }
        }
        "import_from_statement" if builder.language() == "Python" => {
            let is_init = builder.path().ends_with("__init__.py");
            if let Some((module, items)) = raw.trim_start_matches("from ").split_once(" import ") {
                let module = module.trim();
                builder.add_reference(file, module, KIND_IMPORT, evidence.clone());
                for item in items
                    .trim_matches(|c: char| c.is_whitespace() || matches!(c, '(' | ')'))
                    .split(',')
                {
                    let (item, alias) = item
                        .trim()
                        .split_once(" as ")
                        .unwrap_or((item.trim(), item.trim()));
                    binding(
                        builder,
                        file,
                        module,
                        item.trim(),
                        alias.trim(),
                        &evidence,
                        is_init,
                    );
                }
            }
        }
        "import_statement" if builder.language() == "Python" => {
            for item in raw.trim_start_matches("import ").split(',') {
                let item = item.trim();
                let (module, alias) = item
                    .split_once(" as ")
                    .unwrap_or((item, item.split('.').next().unwrap_or(item)));
                builder.add_reference(file, module, KIND_IMPORT, evidence.clone());
                binding(builder, file, module, "*", alias, &evidence, false);
            }
        }
        "preproc_include" => {
            if let Some(path) = field_text(node, "path", source) {
                if let Some(quoted) = as_literal(path) {
                    builder.add_reference(file, quoted, KIND_IMPORT, evidence);
                } else if path.starts_with('<') && path.ends_with('>') {
                    builder.add_external_dependency(
                        path.trim_matches(['<', '>']),
                        Some(file),
                        evidence.start_line,
                        BTreeMap::new(),
                        "System include",
                    );
                }
            }
        }
        "use_declaration" | "using_directive" | "import_declaration" | "import_header"
        | "import" => {
            let target = raw
                .trim_end_matches(';')
                .split_once(' ')
                .map_or("", |(_, target)| target.trim());
            if !target.is_empty() && !target.contains(['(', '"', '\'']) {
                builder.add_reference(file, target, KIND_IMPORT, evidence);
            }
        }
        "mod_item" if raw.ends_with(';') => {
            if let Some(name) = field_text(node, "name", source) {
                builder.add_reference(file, name, KIND_IMPORT, evidence);
            }
        }
        _ => {}
    }
}

fn js_bindings(
    builder: &mut AnalysisBuilder,
    node: Node<'_>,
    source: &str,
    file: &str,
    module: &str,
    evidence: &atlas_contract::Span,
    is_reexport: bool,
) {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        match child.kind() {
            "import_specifier" | "export_specifier" => {
                if let Some(name) = field_text(child, "name", source) {
                    binding(
                        builder,
                        file,
                        module,
                        name,
                        field_text(child, "alias", source).unwrap_or(name),
                        evidence,
                        is_reexport,
                    );
                }
            }
            "namespace_import" | "namespace_export" => {
                if let Some(name) = child.named_child(0) {
                    binding(
                        builder,
                        file,
                        module,
                        "*",
                        text(name, source),
                        evidence,
                        is_reexport,
                    );
                }
            }
            "identifier" if node.kind() == "import_clause" => binding(
                builder,
                file,
                module,
                "default",
                text(child, source),
                evidence,
                is_reexport,
            ),
            _ => js_bindings(builder, child, source, file, module, evidence, is_reexport),
        }
    }
}

fn binding(
    builder: &mut AnalysisBuilder,
    file: &str,
    module: &str,
    original: &str,
    alias: &str,
    evidence: &atlas_contract::Span,
    is_reexport: bool,
) {
    if !original.is_empty() && !alias.is_empty() && !module.contains('|') {
        let payload = format!("{module}|{original}|{alias}");
        builder.add_reference(file, &payload, "import_binding", evidence.clone());
        if is_reexport {
            builder.add_reference(file, &payload, "reexport", evidence.clone());
        }
    }
}

pub fn field_text<'a>(node: Node<'_>, field: &str, source: &'a str) -> Option<&'a str> {
    node.child_by_field_name(field)
        .map(|child| text(child, source))
}

fn prisma_operation<'a>(
    call: Node<'_>,
    source: &'a str,
) -> Option<(&'a str, Option<DataOperation>)> {
    let method = call.child_by_field_name("function")?;
    let model = method.child_by_field_name("object")?;
    let receiver = model.child_by_field_name("object")?;
    if receiver.kind() != "identifier" {
        return None;
    }
    let client = text(receiver, source);
    let model = text(model.child_by_field_name("property")?, source);
    let operation = match text(method.child_by_field_name("property")?, source) {
        "findMany" | "findUnique" | "findUniqueOrThrow" | "findFirst" | "findFirstOrThrow"
        | "count" | "aggregate" | "groupBy" => DataOperation::Read,
        "create"
        | "createMany"
        | "createManyAndReturn"
        | "update"
        | "updateMany"
        | "updateManyAndReturn"
        | "upsert"
        | "delete"
        | "deleteMany" => DataOperation::Write,
        _ => return None,
    };
    match prisma_binding(call, source, client) {
        Some(true) => Some((model, Some(operation))),
        // Keep legacy model navigation for conventional global names. It supplies no
        // read/write evidence without a binding; a shadowing non-Prisma local wins.
        None if matches!(client, "prisma" | "db") => Some((model, None)),
        _ => None,
    }
}

fn prisma_binding(mut node: Node<'_>, source: &str, name: &str) -> Option<bool> {
    while let Some(scope) = node.parent() {
        node = scope;
        if let Some(parameters) = scope
            .child_by_field_name("parameters")
            .or_else(|| scope.child_by_field_name("parameter"))
        {
            let mut cursor = parameters.walk();
            let mut children = parameters.named_children(&mut cursor);
            let first = if parameters.kind() == "identifier" {
                Some(parameters)
            } else {
                children.next()
            };
            for param in first.into_iter().chain(children) {
                let pattern = param.child_by_field_name("pattern").unwrap_or(param);
                if text(pattern, source) != name {
                    continue;
                }
                if let Some(ty) = param.child_by_field_name("type") {
                    return Some(prisma_type(ty, source));
                }
                // Prisma supplies the first parameter of its inline transaction callback.
                let transaction = scope
                    .parent()
                    .filter(|p| p.kind() == "arguments")
                    .filter(|p| p.named_child(0) == Some(scope))
                    .and_then(|p| p.parent())
                    .and_then(|p| p.child_by_field_name("function"));
                let is_transaction =
                    matches!(scope.kind(), "arrow_function" | "function_expression")
                        && Some(param) == first
                        && transaction.is_some_and(|method| {
                            method
                                .child_by_field_name("property")
                                .is_some_and(|property| text(property, source) == "$transaction")
                                && method.child_by_field_name("object").is_some_and(|client| {
                                    client.kind() == "identifier"
                                        && prisma_binding(scope, source, text(client, source))
                                            == Some(true)
                                })
                        });
                return Some(is_transaction);
            }
        }
        if !matches!(scope.kind(), "program" | "statement_block") {
            continue;
        }
        let mut cursor = scope.walk();
        for statement in scope.named_children(&mut cursor) {
            let statement = if statement.kind() == "export_statement" {
                statement
                    .child_by_field_name("declaration")
                    .unwrap_or(statement)
            } else {
                statement
            };
            if statement.kind() == "import_statement" {
                let module = statement
                    .child_by_field_name("source")
                    .map(|m| text(m, source).trim_matches(['\'', '"']));
                if module.is_some_and(|m| {
                    m == "@prisma/client" || m.split('/').any(|s| matches!(s, "prisma" | "db"))
                }) {
                    let mut import = statement.walk();
                    let clause = statement
                        .named_children(&mut import)
                        .find(|n| n.kind() == "import_clause");
                    if let Some(clause) = clause {
                        let mut bindings = clause.walk();
                        for binding in clause.named_children(&mut bindings) {
                            if binding.kind() == "identifier"
                                && text(binding, source) == name
                                && name == "prisma"
                            {
                                return Some(true);
                            }
                            let mut names = binding.walk();
                            for specifier in binding.named_children(&mut names) {
                                if specifier.kind() != "import_specifier" {
                                    continue;
                                }
                                let Some(imported) = specifier.child_by_field_name("name") else {
                                    continue;
                                };
                                let bound =
                                    specifier.child_by_field_name("alias").unwrap_or(imported);
                                if text(bound, source) == name && text(imported, source) == "prisma"
                                {
                                    return Some(true);
                                }
                            }
                        }
                    }
                }
            }
            if !matches!(
                statement.kind(),
                "lexical_declaration" | "variable_declaration"
            ) {
                continue;
            }
            let mut declarations = statement.walk();
            for decl in statement.named_children(&mut declarations) {
                if decl.kind() != "variable_declarator"
                    || !decl
                        .child_by_field_name("name")
                        .is_some_and(|n| text(n, source) == name)
                {
                    continue;
                }
                return Some(
                    decl.child_by_field_name("type")
                        .is_some_and(|ty| prisma_type(ty, source))
                        || decl.child_by_field_name("value").is_some_and(|value| {
                            value.kind() == "new_expression"
                                && value
                                    .child_by_field_name("constructor")
                                    .is_some_and(|ctor| {
                                        matches!(
                                            text(ctor, source),
                                            "PrismaClient" | "Prisma.PrismaClient"
                                        )
                                    })
                        }),
                );
            }
        }
    }
    None
}

fn prisma_type(node: Node<'_>, source: &str) -> bool {
    text(node, source).trim().trim_start_matches(':').trim() == "Prisma.TransactionClient"
}

pub fn text<'a>(node: Node<'_>, source: &'a str) -> &'a str {
    node.utf8_text(source.as_bytes()).unwrap_or_default()
}

fn unquote(value: &str) -> &str {
    as_literal(value).unwrap_or(value)
}

pub fn as_literal(value: &str) -> Option<&str> {
    let quote = value.chars().next()?;
    if !matches!(quote, '\'' | '"' | '\u{60}') {
        return None;
    }
    let inner = value.strip_prefix(quote)?.strip_suffix(quote)?;
    (!inner.is_empty() && !inner.contains(['\n', '\\']) && !inner.contains("$\u{7b}"))
        .then_some(inner)
}

fn location(builder: &AnalysisBuilder, node: Node<'_>) -> atlas_contract::Span {
    let start = node.start_position().row as u32 + 1;
    let end = node.end_position();
    builder.span(start, end.row as u32 + u32::from(end.column > 0))
}

fn extract_signature(node: Node<'_>, source: &str, language: &str) -> String {
    let raw = text(node, source).trim();
    if raw.is_empty() {
        return String::new();
    }
    let colon_terminated = matches!(language, "Python" | "GDScript");
    let mut out = String::new();
    let mut paren_depth: i32 = 0;
    let mut bracket_depth: i32 = 0;
    let mut prev_space = false;
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '(' => paren_depth += 1,
            ')' => paren_depth = (paren_depth - 1).max(0),
            '[' => bracket_depth += 1,
            ']' => bracket_depth = (bracket_depth - 1).max(0),
            '{' if paren_depth == 0 && bracket_depth == 0 => break,
            ';' if paren_depth == 0 && bracket_depth == 0 => break,
            ':' if colon_terminated
                && paren_depth == 0
                && bracket_depth == 0
                && chars
                    .peek()
                    .is_none_or(|next| matches!(next, '\n' | '\r' | '#')) =>
            {
                break;
            }
            '\n' | '\r' if paren_depth == 0 && bracket_depth == 0 && out.len() > 24 => {
                if !colon_terminated {
                    break;
                }
            }
            _ => {}
        }
        if ch.is_whitespace() {
            if !prev_space && !out.is_empty() {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
        if out.chars().count() >= 180 {
            break;
        }
    }
    out.trim().trim_end_matches("=>").trim().to_string()
}

fn extract_doc(node: Node<'_>, source: &str, lines: &[&str], language: &str) -> String {
    let start_row = node.start_position().row;
    let mut collected = Vec::new();
    let mut idx = start_row;
    let mut skipped_attrs = 0usize;
    while idx > 0 && collected.len() < 5 {
        idx -= 1;
        let Some(raw_line) = lines.get(idx) else {
            break;
        };
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            break;
        }
        if (trimmed.starts_with("#[") || trimmed.starts_with('@')) && skipped_attrs < 4 {
            skipped_attrs += 1;
            continue;
        }
        let cleaned = if let Some(rest) = trimmed
            .strip_prefix("///")
            .or_else(|| trimmed.strip_prefix("//!"))
            .or_else(|| trimmed.strip_prefix("//"))
        {
            Some(rest.trim())
        } else if let Some(rest) = trimmed.strip_prefix('#') {
            (!rest.starts_with('[')).then_some(rest.trim())
        } else if trimmed.starts_with('*') || trimmed.starts_with("/**") || trimmed.ends_with("*/")
        {
            Some(
                trimmed
                    .trim_start_matches("/**")
                    .trim_start_matches("/*")
                    .trim_end_matches("*/")
                    .trim_start_matches('*')
                    .trim(),
            )
        } else {
            None
        };
        match cleaned {
            Some(text) if !text.is_empty() => collected.push(text),
            Some(_) => continue,
            None => break,
        }
    }
    if !collected.is_empty() {
        collected.reverse();
        let joined = collected.join(" ");
        return joined.chars().take(220).collect();
    }
    if language == "Python" {
        if let Some(body) = node.child_by_field_name("body") {
            if let Some(stmt) = body.named_child(0) {
                let candidate = if stmt.kind() == "expression_statement" {
                    stmt.named_child(0)
                } else {
                    Some(stmt)
                };
                if let Some(str_node) = candidate.filter(|n| {
                    matches!(
                        n.kind(),
                        "string" | "string_literal" | "concatenated_string"
                    )
                }) {
                    let raw = text(str_node, source)
                        .trim()
                        .trim_matches('"')
                        .trim_matches('\'')
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ");
                    return raw.chars().take(220).collect();
                }
            }
        }
    }
    String::new()
}

fn fnv1a_hex(parts: &[&str]) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for part in parts {
        for byte in part.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x100000001b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

fn normalized_body_hash(body: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    let mut prev_ws = true;
    for byte in body.bytes() {
        if byte.is_ascii_whitespace() {
            if !prev_ws {
                hash ^= u64::from(b' ');
                hash = hash.wrapping_mul(0x100000001b3);
                prev_ws = true;
            }
        } else {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x100000001b3);
            prev_ws = false;
        }
    }
    format!("{hash:016x}")
}
