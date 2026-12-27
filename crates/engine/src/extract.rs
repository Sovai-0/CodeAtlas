use crate::model::{
    AnalysisBuilder, KIND_API_CLIENT, KIND_ASSET, KIND_CALL, KIND_DATABASE, KIND_DATAFLOW,
    KIND_IMPORT, KIND_INHERITS, KIND_REFERENCES,
};
use atlas_contract::DataOperation;
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
use tree_sitter::Node;

#[derive(Clone)]
struct Scope {
    id: String,
    name: String,
    kind: &'static str,
    typed_vars: Rc<RefCell<BTreeMap<String, String>>>,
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
                | "interpreted_string_literal"
        ) {
            continue;
        }
        if node.kind() == "package_clause" && builder.language() == "Go" {
            if let Some(pkg) = node.named_child(0).map(|c| text(c, source).trim()) {
                if !pkg.is_empty() {
                    builder.set_file_metadata("go_package", pkg);
                }
            }
        }
        record_import(builder, node, source, &file);
        if let Some((kind, name)) = declaration(node, source, parent.as_ref()) {
            let go_recv = if builder.language() == "Go" && node.kind() == "method_declaration" {
                go_receiver_info(node, source)
            } else {
                None
            };
            let qualified = if let Some((_, ref recv_ty)) = go_recv {
                format!("{recv_ty}.{name}")
            } else {
                parent.as_ref().map_or_else(
                    || name.to_owned(),
                    |scope| format!("{}.{}", scope.name, name),
                )
            };
            let mut metadata = BTreeMap::new();
            if exported
                || text(node, source).starts_with("pub ")
                || text(node, source).starts_with("public ")
                || (builder.language() == "Go"
                    && parent.is_none()
                    && name.starts_with(char::is_uppercase))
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
                "main"
                    | "_start"
                    | "_ready"
                    | "onCreate"
                    | "Awake"
                    | "Start"
                    | "VSMain"
                    | "PSMain"
                    | "CSMain"
            ) && matches!(kind, "function" | "method")
            {
                builder.add_entry_point(name, Some(&id), span.start_line, span.end_line);
            }
            if kind != "constant" {
                let mut typed_vars = parent
                    .as_ref()
                    .map(|p| p.typed_vars.borrow().clone())
                    .unwrap_or_default();
                if let Some((Some(recv_var), recv_ty)) = go_recv {
                    typed_vars.insert(recv_var.to_string(), recv_ty);
                }
                collect_scope_types(node, source, &mut typed_vars);
                parent = Some(Scope {
                    id,
                    name: qualified,
                    kind,
                    typed_vars: Rc::new(RefCell::new(typed_vars)),
                });
            }
        } else if let Some(scope) = parent.as_ref() {
            collect_local_var_type(node, source, &mut scope.typed_vars.borrow_mut());
        }

        if matches!(builder.language(), "Shell" | "PowerShell") && node.kind() == "command" {
            let owner_id = parent
                .as_ref()
                .map_or(file.as_str(), |scope| scope.id.as_str());
            record_shell_command(builder, node, source, owner_id, &file);
        }

        if let Some(callee) = call_target(node, source) {
            let id = parent
                .as_ref()
                .map_or(file.as_str(), |scope| scope.id.as_str());
            let evidence = location(builder, node);
            builder.add_reference(id, callee.as_str(), KIND_CALL, evidence.clone());
            if let Some(scope) = parent.as_ref() {
                let stripped = callee
                    .strip_prefix("this.")
                    .or_else(|| callee.strip_prefix("self."))
                    .unwrap_or(callee.as_str());
                if let Some((recv, method)) = stripped.split_once('.') {
                    if !method.contains('.') {
                        if let Some(type_name) = scope.typed_vars.borrow().get(recv) {
                            builder.add_reference(
                                id,
                                &format!("{type_name}.{method}"),
                                "typed_call",
                                evidence.clone(),
                            );
                        }
                    }
                }
            }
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
                } else if matches!(
                    callee.as_str(),
                    "fetch"
                        | "axios.get"
                        | "axios.post"
                        | "axios.put"
                        | "axios.delete"
                        | "axios.patch"
                ) {
                    if let Some(pattern) = node
                        .child_by_field_name("arguments")
                        .and_then(|args| args.named_child(0))
                        .and_then(|val| as_api_template_path(text(val, source)))
                    {
                        let method = callee
                            .strip_prefix("axios.")
                            .unwrap_or("any")
                            .to_ascii_uppercase();
                        builder.add_reference(
                            id,
                            &format!("{method} {pattern}"),
                            KIND_API_CLIENT,
                            evidence.clone(),
                        );
                    }
                }
            } else if let Some(args) = node.child_by_field_name("arguments") {
                // Wrapper HTTP helpers (`apiPost('/api/...')`, `request(\`/api/.../${id}\`)`)
                for arg_idx in 0..args.named_child_count().min(2) {
                    if let Some(arg_node) = args.named_child(arg_idx as u32) {
                        if let Some(api_path) = as_api_template_path(text(arg_node, source)) {
                            if is_likely_api_endpoint(&api_path) {
                                let method = infer_http_verb(&callee);
                                builder.add_reference(
                                    id,
                                    &format!("{method} {api_path}"),
                                    KIND_API_CLIENT,
                                    evidence.clone(),
                                );
                                break;
                            }
                        }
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
        | "local_function_statement"
        | "class_method_definition" => "method",
        "class_declaration"
        | "class_definition"
        | "class_specifier"
        | "class_name_statement"
        | "class_statement"
        | "inner_class"
        | "object_declaration" => "class",
        "record_declaration" | "struct_item" | "struct_declaration" | "struct_specifier" => {
            "struct"
        }
        "interface_declaration" => "interface",
        "trait_item" => "trait",
        "enum_item" | "enum_declaration" | "enum_specifier" => "enum",
        "type_spec" | "type_alias" => match node.child_by_field_name("type").map(|t| t.kind()) {
            Some("struct_type") => "struct",
            Some("interface_type") => "interface",
            _ => "type",
        },
        "type_alias_declaration" | "type_item" | "typealias_declaration" => "type",
        "impl_item" => {
            name = field_text(node, "type", source);
            "impl"
        }
        "mod_item"
        | "namespace_definition"
        | "namespace_declaration"
        | "file_scoped_namespace_declaration" => "namespace",
        "const_item" | "static_item" => "constant",
        "const_spec" if parent.is_none() => "constant",
        "property_declaration" if member && text(node, source).contains("=>") => "method",
        "field_declaration"
            if member
                && text(node, source)
                    .split_whitespace()
                    .take(4)
                    .any(|tok| tok == "const") =>
        {
            name = node
                .children(&mut node.walk())
                .find(|c| c.kind() == "variable_declaration")
                .and_then(|vd| {
                    let mut cur = vd.walk();
                    let found = vd
                        .named_children(&mut cur)
                        .find(|c| c.kind() == "variable_declarator");
                    found
                })
                .and_then(|decl| {
                    field_text(decl, "name", source)
                        .or_else(|| decl.named_child(0).map(|c| text(c, source)))
                });
            "constant"
        }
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
        "variable_declarator"
            if parent.is_none()
                && node.parent().is_some_and(|p| {
                    p.kind() == "lexical_declaration"
                        && text(p, source).trim_start().starts_with("const ")
                })
                && node.child_by_field_name("value").is_some_and(|val| {
                    !matches!(
                        val.kind(),
                        "call_expression" | "await_expression" | "new_expression"
                    )
                }) =>
        {
            "constant"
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
                        | "simple_name"
                        | "function_name"
                        | "word"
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
    if builder.language() == "Go" && node.kind() == "type_spec" {
        if let Some(ty) = node.child_by_field_name("type") {
            if matches!(ty.kind(), "struct_type" | "interface_type") {
                let mut cur = ty.walk();
                for list in ty.named_children(&mut cur) {
                    let mut lcur = list.walk();
                    for member in list.named_children(&mut lcur) {
                        if member.kind() == "field_declaration"
                            && member.child_by_field_name("name").is_none()
                        {
                            if let Some(embed_ty) = member.child_by_field_name("type") {
                                emit_base(builder, embed_ty, source, owner);
                            }
                        } else if ty.kind() == "interface_type" && member.kind() != "method_elem" {
                            emit_base(builder, member, source, owner);
                        }
                    }
                }
            }
        }
    }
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
        "use_declaration" if builder.language() == "Rust" => {
            let is_pub = raw.starts_with("pub ") || raw.starts_with("pub(");
            let body = raw
                .trim_end_matches(';')
                .split_once("use ")
                .map_or("", |(_, rest)| rest.trim());
            for (module, orig, alias) in expand_rust_use(body) {
                if !module.is_empty() {
                    builder.add_reference(file, &module, KIND_IMPORT, evidence.clone());
                    binding(builder, file, &module, &orig, &alias, &evidence, is_pub);
                }
            }
        }
        "import_spec" if builder.language() == "Go" => {
            if let Some(module) = field_text(node, "path", source).and_then(as_literal) {
                builder.add_reference(file, module, KIND_IMPORT, evidence.clone());
                let explicit = field_text(node, "name", source).map(str::trim);
                match explicit {
                    Some("_") => {}
                    Some(".") => binding(builder, file, module, "*", "*", &evidence, false),
                    Some(alias) if !alias.is_empty() => {
                        binding(builder, file, module, "*", alias, &evidence, false);
                    }
                    _ => {
                        let alias = default_go_pkg_alias(module);
                        if !alias.is_empty() {
                            binding(builder, file, module, "*", alias, &evidence, false);
                        }
                    }
                }
            }
        }
        "using_directive" | "import_declaration" | "import_header" | "import"
            if builder.language() != "Go" =>
        {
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
                let is_pub = raw.starts_with("pub ") || raw.starts_with("pub(");
                builder.add_reference(file, name, KIND_IMPORT, evidence.clone());
                binding(builder, file, name, "*", name, &evidence, is_pub);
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

fn as_api_template_path(value: &str) -> Option<String> {
    let trimmed = value.trim();
    let quote = trimmed.chars().next()?;
    if !matches!(quote, '\'' | '"' | '\u{60}') {
        return None;
    }
    let inner = trimmed.strip_prefix(quote)?.strip_suffix(quote)?.trim();
    if !inner.starts_with('/') || inner.starts_with("//") || inner.contains(['\n', '\r', ' ']) {
        return None;
    }
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '$' && chars.peek() == Some(&'{') {
            chars.next();
            let mut depth = 1usize;
            for next in chars.by_ref() {
                if next == '{' {
                    depth += 1;
                } else if next == '}' {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
            }
            out.push_str("{param}");
        } else {
            out.push(ch);
        }
    }
    let path_only = out.split(['?', '#']).next().unwrap_or(&out);
    (path_only.len() > 1).then(|| path_only.to_string())
}

fn is_likely_api_endpoint(path: &str) -> bool {
    path.starts_with("/api/")
        || path.starts_with("/v1/")
        || path.starts_with("/v2/")
        || path.starts_with("/trpc/")
        || path.starts_with("/graphql")
}

fn infer_http_verb(callee: &str) -> &'static str {
    let lower = callee.to_ascii_lowercase();
    let tail = lower.rsplit('.').next().unwrap_or(&lower);
    if tail.contains("post") {
        "POST"
    } else if tail.contains("delete") || tail.contains("remove") {
        "DELETE"
    } else if tail.contains("patch") {
        "PATCH"
    } else if tail.contains("put") {
        "PUT"
    } else if tail == "get" || tail.starts_with("get_") || tail.ends_with("get") {
        "GET"
    } else {
        "ANY"
    }
}

fn expand_rust_use(tree: &str) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    expand_rust_use_inner("", tree.trim(), &mut out);
    out
}

fn expand_rust_use_inner(prefix: &str, tree: &str, out: &mut Vec<(String, String, String)>) {
    let tree = tree.trim();
    if tree.is_empty() {
        return;
    }
    if let Some(open) = tree.find('{') {
        if let Some(close) = tree.rfind('}') {
            let head = tree[..open].trim().trim_end_matches("::");
            let combined = if prefix.is_empty() {
                head.to_string()
            } else if head.is_empty() {
                prefix.to_string()
            } else {
                format!("{prefix}::{head}")
            };
            let inner = &tree[open + 1..close];
            let mut depth = 0usize;
            let mut start = 0usize;
            for (idx, ch) in inner.char_indices() {
                match ch {
                    '{' => depth += 1,
                    '}' => depth = depth.saturating_sub(1),
                    ',' if depth == 0 => {
                        expand_rust_use_inner(&combined, &inner[start..idx], out);
                        start = idx + 1;
                    }
                    _ => {}
                }
            }
            expand_rust_use_inner(&combined, &inner[start..], out);
            return;
        }
    }
    let (path_part, alias_opt) = tree
        .split_once(" as ")
        .map_or((tree.trim(), None), |(p, a)| (p.trim(), Some(a.trim())));
    if path_part == "self" {
        if !prefix.is_empty() {
            let name = prefix.rsplit("::").next().unwrap_or(prefix);
            let alias = alias_opt.unwrap_or(name);
            out.push((prefix.to_string(), "*".to_string(), alias.to_string()));
        }
        return;
    }
    let full = if prefix.is_empty() {
        path_part.to_string()
    } else {
        format!("{prefix}::{path_part}")
    };
    if full.ends_with("::*") {
        let module = full.trim_end_matches("::*");
        out.push((module.to_string(), "*".to_string(), "*".to_string()));
    } else if let Some((module, item)) = full.rsplit_once("::") {
        let alias = alias_opt.unwrap_or(item);
        if alias != "_" {
            out.push((module.to_string(), item.to_string(), alias.to_string()));
        }
    } else if !full.is_empty() {
        let alias = alias_opt.unwrap_or(&full);
        out.push((full.clone(), "*".to_string(), alias.to_string()));
    }
}

fn clean_declared_type(raw: &str) -> Option<String> {
    let mut s = raw
        .trim()
        .trim_start_matches(':')
        .trim_start_matches('&')
        .trim_start_matches('*')
        .trim_start_matches("mut ")
        .trim_end_matches('*')
        .trim();
    if let Some((head, _)) = s.split_once('=').or_else(|| s.split_once('|')) {
        s = head.trim();
    }
    // Unwrap common container wrappers (`Arc<T>`, `Box<T>`, `Promise<T>`, `Option<T>`, `Optional[T]`)
    for wrapper in [
        "Arc<",
        "Rc<",
        "Box<",
        "Mutex<",
        "RwLock<",
        "Option<",
        "Promise<",
        "Readonly<",
        "Optional[",
    ] {
        if let Some(inner) = s.strip_prefix(wrapper) {
            s = inner
                .trim_end_matches('>')
                .trim_end_matches(']')
                .trim()
                .trim_start_matches('&')
                .trim_start_matches("mut ")
                .trim();
        }
    }
    let base = s
        .split(['<', '[', ' ', '?', ';', ')'])
        .next()
        .unwrap_or("")
        .rsplit([':', '.'])
        .next()
        .unwrap_or("")
        .trim();
    if base.len() >= 2
        && base.starts_with(char::is_uppercase)
        && !matches!(
            base,
            "String"
                | "Boolean"
                | "Number"
                | "Object"
                | "Array"
                | "Record"
                | "Map"
                | "Set"
                | "Vec"
                | "BTreeMap"
                | "BTreeSet"
                | "HashMap"
                | "HashSet"
                | "Result"
                | "Any"
                | "Unknown"
        )
        && base.chars().all(|c| c.is_alphanumeric() || c == '_')
    {
        Some(base.to_string())
    } else {
        None
    }
}

fn collect_scope_types(node: Node<'_>, source: &str, out: &mut BTreeMap<String, String>) {
    if let Some(params) = node
        .child_by_field_name("parameters")
        .or_else(|| node.child_by_field_name("formal_parameters"))
    {
        let mut cursor = params.walk();
        for param in params.named_children(&mut cursor) {
            let var_opt = param
                .child_by_field_name("pattern")
                .or_else(|| param.child_by_field_name("name"))
                .map(|n| text(n, source).trim().trim_start_matches("mut ").trim());
            let ty_opt = param
                .child_by_field_name("type")
                .and_then(|n| clean_declared_type(text(n, source)));
            if let (Some(var), Some(ty)) = (var_opt, ty_opt) {
                if !var.is_empty() && var.chars().all(|c| c.is_alphanumeric() || c == '_') {
                    out.insert(var.to_string(), ty);
                }
            }
        }
    }
    if let Some(body) = node.child_by_field_name("body") {
        let mut cursor = body.walk();
        for member in body.named_children(&mut cursor) {
            if matches!(
                member.kind(),
                "public_field_definition"
                    | "field_declaration"
                    | "property_declaration"
                    | "field_definition"
            ) {
                let name_opt = member
                    .child_by_field_name("name")
                    .or_else(|| member.child_by_field_name("declarator"))
                    .map(|n| text(n, source).trim());
                let ty_opt = member
                    .child_by_field_name("type")
                    .and_then(|n| clean_declared_type(text(n, source)));
                if let (Some(name), Some(ty)) = (name_opt, ty_opt) {
                    if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                        out.insert(name.to_string(), ty);
                    }
                }
            }
        }
    }
}

fn collect_local_var_type(node: Node<'_>, source: &str, out: &mut BTreeMap<String, String>) {
    if !matches!(
        node.kind(),
        "variable_declarator"
            | "let_declaration"
            | "assignment"
            | "short_var_declaration"
            | "var_spec"
    ) {
        return;
    }
    let Some(mut name_node) = node
        .child_by_field_name("name")
        .or_else(|| node.child_by_field_name("pattern"))
        .or_else(|| node.child_by_field_name("left"))
    else {
        return;
    };
    if name_node.kind() == "expression_list" {
        if let Some(first) = name_node.named_child(0) {
            name_node = first;
        }
    }
    let var = text(name_node, source)
        .trim()
        .trim_start_matches("mut ")
        .trim();
    if var.is_empty() || !var.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return;
    }
    if let Some(ty) = node
        .child_by_field_name("type")
        .and_then(|n| clean_declared_type(text(n, source)))
    {
        out.insert(var.to_string(), ty);
        return;
    }
    if let Some(mut val) = node
        .child_by_field_name("value")
        .or_else(|| node.child_by_field_name("right"))
    {
        if val.kind() == "expression_list" {
            if let Some(first) = val.named_child(0) {
                val = first;
            }
        }
        if val.kind() == "unary_expression" {
            if let Some(inner) = val
                .child_by_field_name("operand")
                .or_else(|| val.named_child(0))
            {
                val = inner;
            }
        }
        let ctor_raw = if val.kind() == "new_expression" {
            val.child_by_field_name("constructor")
                .map(|c| text(c, source))
        } else if val.kind() == "composite_literal" {
            val.child_by_field_name("type").map(|c| text(c, source))
        } else if matches!(val.kind(), "call" | "call_expression") {
            val.child_by_field_name("function").map(|c| {
                let fn_txt = text(c, source);
                let tail = fn_txt.rsplit([':', '.']).next().unwrap_or(fn_txt);
                if let Some(rest) = tail
                    .strip_prefix("New")
                    .filter(|r| r.starts_with(char::is_uppercase))
                {
                    rest
                } else {
                    fn_txt.split("::").next().unwrap_or_default()
                }
            })
        } else {
            None
        };
        if let Some(ty) = ctor_raw.and_then(clean_declared_type) {
            out.insert(var.to_string(), ty);
        }
    }
}

fn go_receiver_info<'a>(node: Node<'_>, source: &'a str) -> Option<(Option<&'a str>, String)> {
    let recv_list = node.child_by_field_name("receiver")?;
    let param = recv_list.named_child(0)?;
    let recv_var = param
        .child_by_field_name("name")
        .map(|n| text(n, source).trim())
        .filter(|v| !v.is_empty() && *v != "_");
    let ty_node = param.child_by_field_name("type").or(Some(param))?;
    let recv_ty = clean_declared_type(text(ty_node, source))?;
    Some((recv_var, recv_ty))
}

fn default_go_pkg_alias(module: &str) -> &str {
    let mut parts = module.rsplit('/');
    let last = parts.next().unwrap_or(module);
    if last.len() >= 2 && last.starts_with('v') && last[1..].chars().all(|c| c.is_ascii_digit()) {
        if let Some(prev) = parts.next() {
            if !prev.is_empty() {
                return prev;
            }
        }
    }
    last.split('.').next().unwrap_or(last)
}

fn clean_shell_script_target(raw: &str) -> Option<String> {
    let mut s = raw.trim().trim_matches(['"', '\'', '`']).replace('\\', "/");
    for prefix in [
        "$(dirname \"$0\")/",
        "$(dirname $0)/",
        "${SCRIPT_DIR}/",
        "$SCRIPT_DIR/",
        "${ROOT_DIR}/",
        "$ROOT_DIR/",
        "${ROOT}/",
        "$ROOT/",
        "${0%/*}/",
        "$PSScriptRoot/",
        "${PSScriptRoot}/",
    ] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.to_string();
        }
    }
    if s.is_empty()
        || s.starts_with('-')
        || s.contains(['$', '*', '?', '|', ';', '&', '>', '<', ' ', '\n'])
    {
        return None;
    }
    Some(s)
}

fn is_shell_builtin(cmd: &str) -> bool {
    matches!(
        cmd,
        "echo"
            | "printf"
            | "cd"
            | "pwd"
            | "ls"
            | "cp"
            | "mv"
            | "rm"
            | "mkdir"
            | "rmdir"
            | "cat"
            | "grep"
            | "rg"
            | "sed"
            | "awk"
            | "find"
            | "xargs"
            | "sort"
            | "uniq"
            | "head"
            | "tail"
            | "wc"
            | "tr"
            | "cut"
            | "chmod"
            | "chown"
            | "ln"
            | "touch"
            | "test"
            | "["
            | "[["
            | "true"
            | "false"
            | "exit"
            | "return"
            | "export"
            | "local"
            | "readonly"
            | "declare"
            | "typeset"
            | "set"
            | "unset"
            | "shift"
            | "trap"
            | "wait"
            | "sleep"
            | "kill"
            | "exec"
            | "eval"
            | "command"
            | "type"
            | "which"
            | "curl"
            | "wget"
            | "tar"
            | "gzip"
            | "unzip"
            | "zip"
            | "git"
            | "docker"
            | "systemctl"
            | "journalctl"
            | "go"
            | "cargo"
            | "npm"
            | "npx"
            | "pip"
    )
}

fn is_powershell_builtin(cmd: &str) -> bool {
    let lower = cmd.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "write-host"
            | "write-output"
            | "write-error"
            | "write-warning"
            | "write-verbose"
            | "set-location"
            | "get-location"
            | "push-location"
            | "pop-location"
            | "get-content"
            | "set-content"
            | "add-content"
            | "out-file"
            | "out-null"
            | "get-item"
            | "get-childitem"
            | "new-item"
            | "remove-item"
            | "copy-item"
            | "move-item"
            | "test-path"
            | "join-path"
            | "split-path"
            | "resolve-path"
            | "select-object"
            | "where-object"
            | "foreach-object"
            | "sort-object"
            | "measure-object"
            | "convertto-json"
            | "convertfrom-json"
            | "invoke-restmethod"
            | "invoke-webrequest"
            | "start-process"
            | "stop-process"
            | "get-process"
            | "start-sleep"
            | "set-strictmode"
    )
}

fn record_shell_command(
    builder: &mut AnalysisBuilder,
    node: Node<'_>,
    source: &str,
    owner_id: &str,
    file: &str,
) {
    let evidence = location(builder, node);
    if builder.language() == "Shell" {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let cmd = text(name_node, source).trim();
        if cmd.is_empty() {
            return;
        }
        let mut cursor = node.walk();
        let args: Vec<&str> = node
            .named_children(&mut cursor)
            .filter(|c| c.id() != name_node.id() && !c.kind().ends_with("redirect"))
            .map(|c| text(c, source).trim())
            .collect();
        if matches!(cmd, "source" | ".") {
            if let Some(target) = args.first().and_then(|a| clean_shell_script_target(a)) {
                builder.add_reference(file, &target, KIND_IMPORT, evidence);
            }
        } else if matches!(
            cmd,
            "sh" | "bash" | "zsh" | "dash" | "python" | "python3" | "pwsh" | "powershell" | "node"
        ) {
            if let Some(target) = args
                .into_iter()
                .find(|a| !a.starts_with('-'))
                .and_then(clean_shell_script_target)
            {
                builder.add_reference(owner_id, &target, KIND_REFERENCES, evidence.clone());
                builder.add_reference(file, &target, KIND_IMPORT, evidence);
            }
        } else if cmd.contains('/')
            || cmd.ends_with(".sh")
            || cmd.ends_with(".py")
            || cmd.ends_with(".ps1")
        {
            if let Some(target) = clean_shell_script_target(cmd) {
                builder.add_reference(owner_id, &target, KIND_REFERENCES, evidence.clone());
                builder.add_reference(file, &target, KIND_IMPORT, evidence);
            }
        } else if !is_shell_builtin(cmd)
            && cmd.len() < 120
            && cmd
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
        {
            builder.add_reference(owner_id, cmd, KIND_CALL, evidence);
        }
    } else if builder.language() == "PowerShell" {
        let mut cursor = node.walk();
        let is_dot_sourced = node
            .named_children(&mut cursor)
            .any(|c| c.kind() == "command_invokation_operator" && text(c, source).trim() == ".");
        let Some(cmd_node) = node.child_by_field_name("command_name") else {
            return;
        };
        let cmd = text(cmd_node, source).trim();
        if cmd.is_empty() {
            return;
        }
        if is_dot_sourced {
            if let Some(target) = clean_shell_script_target(cmd) {
                builder.add_reference(file, &target, KIND_IMPORT, evidence);
            }
            return;
        }
        if cmd.eq_ignore_ascii_case("Import-Module") {
            if let Some(elems) = node.child_by_field_name("command_elements") {
                let mut ecur = elems.walk();
                for el in elems.named_children(&mut ecur) {
                    let raw = text(el, source).trim();
                    if !raw.is_empty() && !raw.starts_with('-') {
                        if let Some(target) = clean_shell_script_target(raw) {
                            builder.add_reference(file, &target, KIND_IMPORT, evidence);
                        }
                        break;
                    }
                }
            }
            return;
        }
        if cmd.contains('/')
            || cmd.contains('\\')
            || cmd.to_ascii_lowercase().ends_with(".ps1")
            || cmd.to_ascii_lowercase().ends_with(".cmd")
            || cmd.to_ascii_lowercase().ends_with(".bat")
        {
            if let Some(target) = clean_shell_script_target(cmd) {
                builder.add_reference(owner_id, &target, KIND_REFERENCES, evidence.clone());
                builder.add_reference(file, &target, KIND_IMPORT, evidence);
            }
        } else if !is_powershell_builtin(cmd)
            && cmd.len() < 120
            && cmd
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
        {
            builder.add_reference(owner_id, cmd, KIND_CALL, evidence);
        }
    }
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
