use super::dependency::observe_dependencies;
use super::narrative::{
    documentation_line, documentation_line_is_code, narrative_punctuation,
    rust_documentation_lines,
};
use super::{
    Callable, CommentFacts, Declaration, DocumentationVisibility,
    IdentifierOwner, IdentifierRole, Language, LocalFacts,
    LocalIdentifierForm, OwnedDocument, ParseEvidence, StructuralObservation,
    TrailingComment,
};
use crate::authority::{
    DocumentationCarrierLaw, ProfileLaw, ReturnShape, profile_law,
};
use crate::model::ReviewFailure;
use std::collections::BTreeMap;
use tree_sitter::{Language as TreeSitterLanguage, Node, Parser};

/// 提取语法树中的声明、依赖和注释
pub(super) fn observe_structure(
    document: &OwnedDocument,
) -> Result<(StructuralObservation, u64), ReviewFailure> {
    if let Err(error) = std::str::from_utf8(&document.bytes) {
        let (line, column) = document.bytes[..error.valid_up_to()]
            .iter()
            .fold((1, 1), |(line, column), byte| match byte {
                b'\n' => (line + 1, 1),
                _ => (line, column + 1),
            });
        return Ok((
            StructuralObservation::SourceRejected(ParseEvidence {
                line,
                column,
                reason: "source is not valid UTF-8",
            }),
            0,
        ));
    }
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_language(document.language))
        .map_err(|error| {
            ReviewFailure::new("parser.language", error.to_string())
        })?;
    let tree = parser.parse(&document.bytes, None).ok_or_else(|| {
        ReviewFailure::new("parser.cancelled", "parser returned no tree")
    })?;
    if tree.root_node().has_error() {
        let parse_error = first_parse_error(tree.root_node())
            .expect("has_error must contain an ERROR or MISSING node");
        let point = parse_error.start_position();
        return Ok((
            StructuralObservation::SourceRejected(ParseEvidence {
                line: point.row + 1,
                column: point.column + 1,
                reason: if parse_error.is_missing() {
                    "pinned grammar reported a MISSING node"
                } else {
                    "pinned grammar reported an ERROR node"
                },
            }),
            1,
        ));
    }
    let language = document.language;
    let (mut declarations, callables) = DeclarationReview::collect(
        language,
        tree.root_node(),
        &document.bytes,
    );
    declarations.sort_by(|left, right| {
        (left.line, left.column, &left.name).cmp(&(
            right.line,
            right.column,
            &right.name,
        ))
    });
    declarations.dedup_by(|left, right| {
        left.line == right.line
            && left.column == right.column
            && left.name == right.name
    });
    let python_module_docstring = if language == Language::Python {
        python_module_docstring(tree.root_node(), &document.bytes).map(
            |docstring| {
                let point = docstring.start_position();
                (point.row + 1, point.column + 1)
            },
        )
    } else {
        None
    };
    let dependencies =
        observe_dependencies(language, tree.root_node(), &document.bytes);
    let profile = profile_law(language.key());
    let mut comments = CommentFacts {
        documentation: callables
            .iter()
            .filter(|callable| !callable.carrier_unresolved)
            .flat_map(|callable| callable.carrier_comments.iter().copied())
            .collect(),
        ..CommentFacts::default()
    };
    let mut candidate_comments = Vec::new();
    let mut last_code_row = None;
    collect_trailing_comments(
        profile,
        language,
        tree.root_node(),
        &document.bytes,
        &mut last_code_row,
        &mut candidate_comments,
        &mut comments,
    );
    drop(tree);
    Ok((
        StructuralObservation::Complete(LocalFacts {
            callables,
            declarations,
            python_module_docstring,
            dependencies,
            comments,
        }),
        1,
    ))
}

/// 选择语言对应的 Tree-sitter 语法
fn tree_sitter_language(language: Language) -> TreeSitterLanguage {
    match language {
        Language::Python => tree_sitter_python::LANGUAGE.into(),
        Language::Rust => tree_sitter_rust::LANGUAGE.into(),
        Language::ProceduralSource => tree_sitter_c::LANGUAGE.into(),
        Language::Cplusplus => tree_sitter_cpp::LANGUAGE.into(),
    }
}

/// 定位源码中首个错误或缺失节点
fn first_parse_error(root: Node<'_>) -> Option<Node<'_>> {
    let mut children = vec![root];
    while let Some(node) = children.pop() {
        if node.is_error() || node.is_missing() {
            return Some(node);
        }
        for index in (0..node.child_count()).rev() {
            if let Some(child) = node.child(index as u32)
                && (child.has_error()
                    || child.is_error()
                    || child.is_missing())
            {
                children.push(child);
            }
        }
    }
    None
}

/// 检查普通注释的位置和正文标点
fn collect_trailing_comments(
    profile: &ProfileLaw,
    language: Language,
    node: Node<'_>,
    source: &[u8],
    last_code_row: &mut Option<usize>,
    candidate_comments: &mut Vec<TrailingComment>,
    output: &mut CommentFacts,
) {
    let comment = node.kind() == "comment"
        || language == Language::Rust
            && matches!(node.kind(), "line_comment" | "block_comment");
    if comment {
        let point = node.start_position();
        let text =
            std::str::from_utf8(&source[node.start_byte()..node.end_byte()])
                .expect("accepted source is valid UTF-8");
        let end_row = node
            .end_position()
            .row
            .saturating_sub(usize::from(text.ends_with('\n')));
        let documentation = output.documentation.contains(&node.start_byte());
        let directive = profile.is_directive(text);
        if !documentation && !directive {
            if output.previous_row.is_none_or(|row| row + 1 != point.row) {
                output.fence = None;
            }
            let body = text.trim_end().strip_suffix("*/").unwrap_or(text);
            let body = body.strip_prefix("/*").unwrap_or(body);
            for (offset, raw) in body.lines().enumerate() {
                let content = raw.trim_start();
                let content = content
                    .strip_prefix("//")
                    .or_else(|| content.strip_prefix('#'))
                    .or_else(|| content.strip_prefix('*'))
                    .map(|value| value.strip_prefix(' ').unwrap_or(value))
                    .unwrap_or(raw);
                if let Some(line) = documentation_line(content)
                    && !documentation_line_is_code(
                        &line,
                        &mut output.fence,
                        language == Language::Rust,
                    )
                {
                    let punctuation = narrative_punctuation(line.text);
                    if punctuation.punctuation || punctuation.parenthesized {
                        output.narrative.push((
                            point.row + offset + 1,
                            if offset == 0 { point.column + 1 } else { 1 },
                            punctuation,
                        ));
                    }
                }
            }
            output.previous_row = Some(end_row);
        } else {
            output.fence = None;
            output.previous_row = None;
        }
        let observation = TrailingComment {
            line: point.row + 1,
            column: point.column + 1,
            end_row,
        };
        if *last_code_row == Some(point.row) && !directive {
            output.trailing.push(observation);
        } else {
            candidate_comments.push(observation);
        }
        return;
    }
    if node.child_count() == 0 {
        output.fence = None;
        output.previous_row = None;
        let start_row = node.start_position().row;
        output.trailing.extend(
            candidate_comments
                .drain(..)
                .filter(|comment| comment.end_row == start_row),
        );
        *last_code_row = Some(node.end_position().row);
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_trailing_comments(
            profile,
            language,
            child,
            source,
            last_code_row,
            candidate_comments,
            output,
        );
    }
}

/// 声明观察所用的源码、语言和结果
struct DeclarationReview<'source> {
    language: Language,
    source: &'source [u8],
    output: Vec<Declaration>,
    callables: Vec<Callable>,
}

impl<'source> DeclarationReview<'source> {
    /// 提取命名主体和文档主体
    fn collect(
        language: Language,
        root: Node<'_>,
        source: &'source [u8],
    ) -> (Vec<Declaration>, Vec<Callable>) {
        let mut review = Self {
            language,
            source,
            output: Vec::new(),
            callables: Vec::new(),
        };
        review.collect_node(root, false, &PythonScope::default(), false);
        (review.output, review.callables)
    }

    /// 遍历声明并传递作用域和访问级别
    fn collect_node(
        &mut self,
        node: Node<'_>,
        nested: bool,
        scope: &PythonScope<'_>,
        private: bool,
    ) {
        let method = if self.language == Language::Python
            && node.kind() == "function_definition"
        {
            scope.method(node, self.source)
        } else {
            PythonMethod::default()
        };
        let child_nested = observe_callable(
            self.language,
            node,
            self.source,
            nested,
            method,
            &mut self.callables,
        );
        match self.language {
            Language::Python => match node.kind() {
                "function_definition" | "class_definition" => {
                    let role = if node.kind() == "class_definition" {
                        IdentifierRole::Type
                    } else if method.variant == Some(true) {
                        IdentifierRole::Constant
                    } else {
                        IdentifierRole::Function
                    };
                    self.push_named_declaration(
                        node.child_by_field_name("name"),
                        role,
                    );
                    if node.kind() == "function_definition"
                        && method.variant.is_none()
                        && let Some(declaration) = self.output.last_mut()
                    {
                        declaration.owner = IdentifierOwner::Unresolved;
                    }
                    if let Some(parameters) =
                        node.child_by_field_name("type_parameters")
                    {
                        self.push_python_type_parameters(parameters);
                    }
                    if let Some(parameters) =
                        node.child_by_field_name("parameters")
                    {
                        self.push_python_parameter_identifiers(
                            parameters,
                            method.receiver,
                        );
                    }
                }
                "assignment" | "augmented_assignment" => {
                    if let Some(left) = node.child_by_field_name("left") {
                        let (role, unresolved) =
                            scope.assignment_role(node, left, self.source);
                        let before = self.output.len();
                        self.push_python_binding_target(left, role);
                        if unresolved {
                            for declaration in &mut self.output[before..] {
                                declaration.owner =
                                    IdentifierOwner::Unresolved;
                            }
                        }
                        // 固定名称仍计入声明数量
                        if self.output.len() == before + 1
                            && left.kind() == "identifier"
                            && let Some(binding) = self.output.last()
                            && let Some(fixed) = scope.fixed_binding_owner(
                                node,
                                &binding.name,
                                self.source,
                            )
                            && let Some(last) = self.output.last_mut()
                        {
                            last.owner = fixed;
                        }
                    }
                }
                "for_statement" | "for_in_clause" => {
                    if let Some(left) = node.child_by_field_name("left") {
                        self.push_python_binding_target(
                            left,
                            IdentifierRole::Value,
                        );
                    }
                }
                "as_pattern_target" => {
                    let mut cursor = node.walk();
                    let name = node
                        .named_children(&mut cursor)
                        .find(|child| child.kind() == "identifier");
                    self.push_named_declaration(name, IdentifierRole::Value);
                }
                "named_expression" => {
                    self.push_named_declaration(
                        node.child_by_field_name("name"),
                        IdentifierRole::Value,
                    );
                }
                "aliased_import" => {
                    self.push_named_declaration(
                        node.child_by_field_name("alias"),
                        IdentifierRole::Alias,
                    );
                }
                "case_pattern" => self.push_python_case_bindings(node),
                "lambda" => {
                    if let Some(parameters) =
                        node.child_by_field_name("parameters")
                    {
                        self.push_python_parameter_identifiers(
                            parameters, None,
                        );
                    }
                }
                "type_alias_statement" => {
                    if let Some(left) = node.child_by_field_name("left") {
                        self.push_python_type_alias(left);
                    }
                }
                _ => {}
            },
            Language::Rust => match node.kind() {
                "function_item"
                | "struct_item"
                | "enum_item"
                | "trait_item"
                | "type_item"
                | "mod_item"
                | "const_item"
                | "static_item"
                | "union_item"
                | "function_signature_item"
                | "associated_type"
                | "macro_definition" => {
                    let role = match node.kind() {
                        "function_item"
                        | "function_signature_item"
                        | "macro_definition" => IdentifierRole::Function,
                        "struct_item" | "enum_item" | "trait_item"
                        | "type_item" | "union_item" | "associated_type" => {
                            IdentifierRole::Type
                        }
                        "const_item" | "static_item" => {
                            IdentifierRole::Constant
                        }
                        "mod_item" => IdentifierRole::ModuleNamespace,
                        _ => unreachable!("closed Rust item role"),
                    };
                    if matches!(
                        node.kind(),
                        "function_item" | "function_signature_item"
                    ) {
                        let before = self.output.len();
                        self.push_named_declaration(
                            node.child_by_field_name("name"),
                            role,
                        );
                        // 外部归属以 impl 中的 trait 原文为准
                        if self.output.len() != before
                            && let Some(surface) =
                                rust_trait_surface(node, self.source)
                            && let Some(last) = self.output.last_mut()
                        {
                            last.external_owner = Some(surface);
                        }
                    } else {
                        self.push_named_declaration(
                            node.child_by_field_name("name"),
                            role,
                        );
                    }
                    if matches!(
                        node.kind(),
                        "function_item" | "function_signature_item"
                    ) && let Some(parameters) =
                        node.child_by_field_name("parameters")
                    {
                        self.push_rust_parameter_identifiers(parameters);
                    }
                }
                "field_declaration" => {
                    self.push_named_declaration(
                        node.child_by_field_name("name"),
                        IdentifierRole::Value,
                    );
                }
                "enum_variant" => {
                    self.push_named_declaration(
                        node.child_by_field_name("name"),
                        IdentifierRole::Variant,
                    );
                }
                "type_parameter" => {
                    self.push_named_declaration(
                        node.child_by_field_name("name"),
                        IdentifierRole::Type,
                    );
                }
                "const_parameter" => {
                    self.push_named_declaration(
                        node.child_by_field_name("name"),
                        IdentifierRole::Constant,
                    );
                }
                "lifetime_parameter" => {
                    self.push_named_declaration(
                        node.child_by_field_name("name"),
                        IdentifierRole::Lifetime,
                    );
                }
                "use_as_clause" | "extern_crate_declaration" => {
                    let alias = node.child_by_field_name("alias");
                    if let Some(alias) = alias.filter(|alias| {
                        alias.utf8_text(self.source).ok() == Some("_")
                    }) {
                        self.push_rust_discard_declaration(alias);
                    } else {
                        self.push_named_declaration(
                            alias,
                            if node.kind() == "use_as_clause" {
                                IdentifierRole::Alias
                            } else {
                                IdentifierRole::ModuleNamespace
                            },
                        );
                    }
                }
                "label"
                    if node.parent().is_some_and(|parent| {
                        !matches!(
                            parent.kind(),
                            "break_expression" | "continue_expression"
                        )
                    }) =>
                {
                    self.push_named_declaration(
                        Some(node),
                        IdentifierRole::Label,
                    );
                }
                "let_declaration" => {
                    if let Some(pattern) = node.child_by_field_name("pattern")
                    {
                        self.push_rust_binding_pattern(pattern);
                    }
                }
                "let_condition" | "for_expression" => {
                    if let Some(pattern) = node.child_by_field_name("pattern")
                    {
                        self.push_rust_binding_pattern(pattern);
                    }
                }
                "match_arm" => {
                    if let Some(pattern) = node.child_by_field_name("pattern")
                    {
                        self.push_rust_binding_pattern(pattern);
                    }
                }
                "closure_expression" => {
                    if let Some(parameters) =
                        node.child_by_field_name("parameters")
                    {
                        let mut cursor = parameters.walk();
                        for parameter in parameters.named_children(&mut cursor)
                        {
                            let pattern = parameter
                                .child_by_field_name("pattern")
                                .unwrap_or(parameter);
                            self.push_rust_binding_pattern(pattern);
                        }
                    }
                }
                _ => {}
            },
            Language::ProceduralSource | Language::Cplusplus => {
                match node.kind() {
                    "preproc_def" => {
                        self.push_named_declaration(
                            node.child_by_field_name("name"),
                            IdentifierRole::Constant,
                        );
                    }
                    "preproc_function_def" => {
                        self.push_named_declaration(
                            node.child_by_field_name("name"),
                            IdentifierRole::Constant,
                        );
                        if let Some(parameters) =
                            node.child_by_field_name("parameters")
                        {
                            let mut cursor = parameters.walk();
                            for parameter in
                                parameters.named_children(&mut cursor)
                            {
                                if parameter.kind() == "identifier" {
                                    self.push_named_declaration(
                                        Some(parameter),
                                        IdentifierRole::Value,
                                    );
                                }
                            }
                        }
                    }
                    "struct_specifier" | "union_specifier"
                    | "enum_specifier" | "class_specifier" => {
                        let name = node
                            .child_by_field_name("name")
                            .and_then(find_declaration_identifier);
                        let role = if self.language == Language::Cplusplus {
                            IdentifierRole::Type
                        } else {
                            IdentifierRole::Tag
                        };
                        self.push_named_declaration(name, role);
                    }
                    "type_definition" => {
                        self.push_native_family_field_declarators(
                            node,
                            "declarator",
                            if self.language == Language::Cplusplus {
                                IdentifierRole::Type
                            } else {
                                IdentifierRole::Typedef
                            },
                        );
                    }
                    "enumerator" => {
                        self.push_named_declaration(
                            node.child_by_field_name("name"),
                            IdentifierRole::Enumerator,
                        );
                    }
                    "labeled_statement"
                        if self.language == Language::ProceduralSource =>
                    {
                        self.push_named_declaration(
                            node.child_by_field_name("label"),
                            IdentifierRole::Label,
                        );
                    }
                    "namespace_definition"
                        if self.language == Language::Cplusplus =>
                    {
                        if let Some(name) = node.child_by_field_name("name") {
                            self.push_cplusplus_namespace_names(name);
                        }
                    }
                    "namespace_alias_definition"
                        if self.language == Language::Cplusplus =>
                    {
                        self.push_named_declaration(
                            node.child_by_field_name("name"),
                            IdentifierRole::ModuleNamespace,
                        );
                    }
                    "alias_declaration"
                        if self.language == Language::Cplusplus =>
                    {
                        self.push_named_declaration(
                            node.child_by_field_name("name"),
                            IdentifierRole::Type,
                        );
                    }
                    "type_parameter_declaration"
                    | "optional_type_parameter_declaration"
                    | "variadic_type_parameter_declaration"
                        if self.language == Language::Cplusplus =>
                    {
                        let mut cursor = node.walk();
                        let name = node
                            .named_children(&mut cursor)
                            .find(|child| child.kind() == "type_identifier");
                        self.push_named_declaration(
                            name,
                            IdentifierRole::Type,
                        );
                    }
                    "parameter_declaration"
                    | "optional_parameter_declaration"
                    | "variadic_parameter_declaration" => {
                        let name = parameter_binding(self.language, node);
                        let role = if node.parent().is_some_and(|parent| {
                            parent.kind() == "template_parameter_list"
                        }) {
                            IdentifierRole::Constant
                        } else {
                            IdentifierRole::Value
                        };
                        self.push_named_declaration(name, role);
                    }
                    "lambda_capture_initializer"
                        if self.language == Language::Cplusplus =>
                    {
                        self.push_named_declaration(
                            node.child_by_field_name("left"),
                            IdentifierRole::Value,
                        );
                    }
                    "function_definition"
                    | "declaration"
                    | "field_declaration"
                    | "for_range_loop" => {
                        self.push_native_family_value_declarations(
                            node, private,
                        );
                    }
                    _ => {}
                }
            }
        }
        if node.named_child_count() == 0 {
            return;
        }
        let local = (self.language == Language::Python)
            .then(|| scope.nested(node, self.source))
            .flatten();
        let scope = local.as_deref().unwrap_or(scope);
        let mut access = None;
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            // 嵌套类的默认访问级别由自身声明决定
            if self.language == Language::Cplusplus {
                if child.kind() == "access_specifier" {
                    access = Some(
                        child
                            .utf8_text(self.source)
                            .is_ok_and(|value| value.starts_with("private")),
                    );
                } else if child.kind() == "field_declaration"
                    && access.is_none()
                {
                    access = Some(node.parent().is_some_and(|owner| {
                        owner.kind() == "class_specifier"
                    }));
                }
            }
            self.collect_node(
                child,
                child_nested,
                scope,
                access.unwrap_or(false),
            );
        }
    }
}

/// 读取 Rust 方法所属 impl 的 trait 原文
fn rust_trait_surface(node: Node<'_>, source: &[u8]) -> Option<String> {
    let surface = node
        .parent()
        .filter(|body| body.kind() == "declaration_list")
        .and_then(|body| body.parent())
        .filter(|implementation| implementation.kind() == "impl_item")
        .and_then(|implementation| implementation.child_by_field_name("trait"))
        .and_then(|implemented_trait| {
            implemented_trait.utf8_text(source).ok()
        })?;
    Some(surface.split_whitespace().collect::<Vec<_>>().join(" "))
}

impl DeclarationReview<'_> {
    /// 提取 Python 匹配模式中的绑定名
    fn push_python_case_bindings(&mut self, node: Node<'_>) {
        match node.kind() {
            // 匹配模式中的 `_` 只丢弃值
            "case_pattern"
                if node.utf8_text(self.source).ok() == Some("_") =>
            {
                let before = self.output.len();
                self.push_named_declaration(Some(node), IdentifierRole::Value);
                if self.output.len() != before
                    && let Some(last) = self.output.last_mut()
                {
                    last.owner = IdentifierOwner::Discard;
                }
            }
            "dotted_name" => {
                let Ok(name) = node.utf8_text(self.source) else {
                    return;
                };
                if !name.contains('.') {
                    self.push_named_declaration(
                        first_descendant_identifier(node),
                        IdentifierRole::Value,
                    );
                }
            }
            "class_pattern" => {
                let mut cursor = node.walk();
                for child in node.named_children(&mut cursor) {
                    if child.kind() == "case_pattern" {
                        self.push_python_case_bindings(child);
                    }
                }
            }
            "dict_pattern" => {
                for index in 0..node.child_count() {
                    let index = index as u32;
                    let Some(child) = node.child(index) else {
                        continue;
                    };
                    if node.field_name_for_child(index) == Some("value")
                        || child.kind() == "splat_pattern"
                    {
                        self.push_python_case_bindings(child);
                    }
                }
            }
            "keyword_pattern" => {
                let mut cursor = node.walk();
                for child in node.named_children(&mut cursor) {
                    if child.kind() != "identifier" {
                        self.push_python_case_bindings(child);
                    }
                }
            }
            "as_pattern_target" => {
                self.push_named_declaration(
                    first_descendant_identifier(node),
                    IdentifierRole::Value,
                );
            }
            "identifier" => {
                self.push_named_declaration(Some(node), IdentifierRole::Value)
            }
            _ => {
                let mut cursor = node.walk();
                for child in node.named_children(&mut cursor) {
                    self.push_python_case_bindings(child);
                }
            }
        }
    }

    /// 提取 Python 类型别名和类型参数
    fn push_python_type_alias(&mut self, node: Node<'_>) {
        let Some(generic) = descendant_of_kind(node, "generic_type") else {
            self.push_named_declaration(
                first_descendant_identifier(node),
                IdentifierRole::Type,
            );
            return;
        };
        let mut cursor = generic.walk();
        for child in generic.named_children(&mut cursor) {
            match child.kind() {
                "identifier" => self
                    .push_named_declaration(Some(child), IdentifierRole::Type),
                "type_parameter" => self.push_python_type_parameters(child),
                _ => {}
            }
        }
    }

    /// 提取 Python 类型参数名
    fn push_python_type_parameters(&mut self, parameters: Node<'_>) {
        let mut cursor = parameters.walk();
        for parameter in parameters.named_children(&mut cursor) {
            self.push_named_declaration(
                first_descendant_identifier(parameter),
                IdentifierRole::Type,
            );
        }
    }
}

/// 查找节点内的首个标识符
fn first_descendant_identifier(node: Node<'_>) -> Option<Node<'_>> {
    if node.kind() == "identifier" {
        return Some(node);
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if let Some(identifier) = first_descendant_identifier(child) {
            return Some(identifier);
        }
    }
    None
}

impl DeclarationReview<'_> {
    /// 收集 C++ 命名空间各段名称
    fn push_cplusplus_namespace_names(&mut self, node: Node<'_>) {
        if node.kind() == "namespace_identifier" {
            self.push_named_declaration(
                Some(node),
                IdentifierRole::ModuleNamespace,
            );
            return;
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            self.push_cplusplus_namespace_names(child);
        }
    }

    /// 提取 C/C++ 指定语法字段中的声明名
    fn push_native_family_field_declarators(
        &mut self,
        node: Node<'_>,
        field: &str,
        role: IdentifierRole,
    ) {
        for index in 0..node.child_count() {
            let index = index as u32;
            if node.field_name_for_child(index) != Some(field) {
                continue;
            }
            let Some(declarator) = node.child(index) else {
                continue;
            };
            self.push_named_declaration(
                find_declaration_identifier(declarator),
                role,
            );
        }
    }
}

/// 查找变量名、字段名或类型名
fn find_declaration_identifier(node: Node<'_>) -> Option<Node<'_>> {
    if matches!(
        node.kind(),
        "identifier" | "field_identifier" | "type_identifier"
    ) {
        return Some(node);
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if let Some(identifier) = find_declaration_identifier(child) {
            return Some(identifier);
        }
    }
    None
}

/// 识别 Python 模块顶层赋值
fn python_is_module_assignment(node: Node<'_>) -> bool {
    let statement = node
        .parent()
        .filter(|parent| parent.kind() == "expression_statement")
        .unwrap_or(node);
    statement
        .parent()
        .is_some_and(|parent| parent.kind() == "module")
}

/// 定位 Python 赋值直接所属的类
fn python_assignment_class(node: Node<'_>) -> Option<Node<'_>> {
    node.parent()
        .filter(|statement| statement.kind() == "expression_statement")
        .and_then(|statement| statement.parent())
        .filter(|body| body.kind() == "block")
        .and_then(|body| body.parent())
        .filter(|owner| owner.kind() == "class_definition")
}

impl PythonScope<'_> {
    /// 确定方法角色、接收者和文档层级
    fn method(&self, node: Node<'_>, source: &[u8]) -> PythonMethod {
        let variant = self.variant_member_decorator(node, source);
        let receiver = (variant == Some(false))
            .then(|| self.receiver_spelling(node, source))
            .flatten();
        let visibility = node
            .child_by_field_name("name")
            .and_then(|name| name.utf8_text(source).ok())
            .and_then(|name| self.decorated_visibility(node, source, name));
        PythonMethod {
            variant,
            receiver,
            visibility,
        }
    }

    /// 检查枚举类体中的 `_ignore_` 绑定
    ///
    /// 后续的 `_ignore_` 绑定和通配导入也会影响先前声明的成员
    fn has_excluded_names(&self) -> bool {
        self.bindings.contains_key(&("_ignore_", None))
            || self.bindings.contains_key(&("", None))
    }

    /// 核对枚举成员首个装饰器的来源
    fn variant_member_decorator(
        &self,
        node: Node<'_>,
        source: &[u8],
    ) -> Option<bool> {
        if !self.variant || python_direct_class_body(node).is_none() {
            return Some(false);
        }
        if self.has_excluded_names() {
            return None;
        }
        let Some(wrapper) = node
            .parent()
            .filter(|parent| parent.kind() == "decorated_definition")
        else {
            return Some(false);
        };
        let mut cursor = wrapper.walk();
        let reference = wrapper
            .named_children(&mut cursor)
            .filter(|child| child.kind() == "decorator")
            .find_map(|decorator| decorator.named_child(0))?;
        match self.import_identity(reference, source).as_deref() {
            Some("enum.member") => Some(true),
            Some(
                "enum.nonmember"
                | "builtins.staticmethod"
                | "builtins.classmethod"
                | "builtins.property",
            ) => Some(false),
            _ => None,
        }
    }

    /// 确定赋值目标角色并标记存疑的枚举成员
    fn assignment_role(
        &self,
        node: Node<'_>,
        left: Node<'_>,
        source: &[u8],
    ) -> (IdentifierRole, bool) {
        if node.kind() != "assignment" {
            return (IdentifierRole::Value, false);
        }
        let right = node.child_by_field_name("right");
        let identity = right
            .filter(|value| value.kind() == "call")
            .and_then(|value| value.child_by_field_name("function"))
            .and_then(|function| self.import_identity(function, source));
        if self.variant
            && let Some(value) = right
            && python_assignment_class(node).is_some()
        {
            if identity.as_deref() == Some("enum.nonmember") {
                return (IdentifierRole::Value, false);
            }
            let resolved = left.kind() == "identifier"
                && !self.has_excluded_names()
                && match value.kind() {
                    "integer"
                    | "float"
                    | "string"
                    | "concatenated_string"
                    | "true"
                    | "false"
                    | "none"
                    | "tuple"
                    | "list"
                    | "dictionary"
                    | "set" => true,
                    "unary_operator" => {
                        value.named_child(0).is_some_and(|argument| {
                            matches!(argument.kind(), "integer" | "float")
                        })
                    }
                    "call" => matches!(
                        identity.as_deref(),
                        Some("enum.auto" | "enum.member")
                    ),
                    _ => false,
                };
            return (IdentifierRole::Constant, !resolved);
        }
        let role = if left.kind() == "identifier"
            && matches!(
                identity.as_deref(),
                Some(
                    "typing.TypeVar"
                        | "typing.ParamSpec"
                        | "typing.TypeVarTuple"
                )
            ) {
            IdentifierRole::Type
        } else if node
            .child_by_field_name("type")
            .and_then(|carrier| carrier.named_child(0))
            .and_then(|reference| self.import_identity(reference, source))
            .as_deref()
            == Some("typing.TypeAlias")
        {
            IdentifierRole::Alias
        } else if python_is_module_assignment(node) {
            IdentifierRole::ModuleBinding
        } else {
            IdentifierRole::Value
        };
        (role, false)
    }

    /// 核对 Python 类直接继承的原生基类
    fn class_has_native_base(
        &self,
        class: Node<'_>,
        source: &[u8],
        identities: &[&str],
    ) -> bool {
        let Some(base_arguments) = class.child_by_field_name("superclasses")
        else {
            return false;
        };
        let mut cursor = base_arguments.walk();
        base_arguments.named_children(&mut cursor).any(|base| {
            self.import_identity(base, source).is_some_and(|identity| {
                identities.contains(&identity.as_str())
            })
        })
    }
}

/// 模块和类体中的名称与属性绑定索引
///
/// 同名记录按语句起点排列，空名称代表通配导入
type PythonBindings<'source> = BTreeMap<
    (&'source str, Option<&'source str>),
    Vec<(usize, Option<String>)>,
>;

#[derive(Default)]
struct PythonScope<'source> {
    parent: Option<&'source Self>,
    bindings: PythonBindings<'source>,
    getter_counts: BTreeMap<&'source str, usize>,
    variant: bool,
}

#[derive(Clone, Copy, Default)]
struct PythonMethod {
    variant: Option<bool>,
    receiver: Option<&'static str>,
    visibility: Option<DocumentationVisibility>,
}

impl<'source> PythonScope<'source> {
    /// 建立绑定索引并统计同名属性读取方法
    fn nested<'body>(
        &'body self,
        node: Node<'_>,
        source: &'body [u8],
    ) -> Option<Box<PythonScope<'body>>> {
        let mut scope = match node.kind() {
            "module" => Box::<PythonScope>::default(),
            "block" => {
                let class = node
                    .parent()
                    .filter(|owner| owner.kind() == "class_definition")?;
                Box::new(PythonScope {
                    parent: Some(self),
                    variant: self.class_has_native_base(
                        class,
                        source,
                        &[
                            "enum.Enum",
                            "enum.IntEnum",
                            "enum.StrEnum",
                            "enum.Flag",
                            "enum.IntFlag",
                        ],
                    ),
                    ..PythonScope::default()
                })
            }
            _ => return None,
        };
        let mut cursor = node.walk();
        for statement in node.named_children(&mut cursor) {
            if statement.kind() == "decorated_definition"
                && let Some(function) =
                    statement.child_by_field_name("definition")
                && function.kind() == "function_definition"
                && python_decorator_texts(function, source) == ["@property"]
                && let Some(name) = function.child_by_field_name("name")
                && let Ok(name) = name.utf8_text(source)
            {
                *scope.getter_counts.entry(name).or_default() += 1;
            }
            scope.observe_statement(statement, source, None);
        }
        Some(scope)
    }

    /// 记录直接导入和潜在的名称遮蔽
    ///
    /// 分支内的导入只作为遮蔽证据
    fn observe_statement(
        &mut self,
        node: Node<'_>,
        source: &'source [u8],
        outer: Option<usize>,
    ) {
        let start = outer.unwrap_or_else(|| node.start_byte());
        let text =
            |item: Node<'_>| item.utf8_text(source).expect("valid UTF-8");
        let target = match node.kind() {
            "function_definition" | "class_definition" => {
                if let Some(name) = node.child_by_field_name("name") {
                    self.observe_target(name, source, start);
                }
                return;
            }
            "import_statement" | "import_from_statement" => {
                let module = node.child_by_field_name("module_name").map(text);
                let mut cursor = node.walk();
                for declaration in
                    node.children_by_field_name("name", &mut cursor)
                {
                    let name = text(
                        declaration
                            .child_by_field_name("name")
                            .unwrap_or(declaration),
                    );
                    let local = declaration
                        .child_by_field_name("alias")
                        .map(text)
                        .unwrap_or_else(|| {
                            name.split('.').next().unwrap_or(name)
                        });
                    let entries =
                        self.bindings.entry((local, None)).or_default();
                    if entries
                        .last()
                        .is_none_or(|(position, _)| *position != start)
                    {
                        let identity = outer.is_none().then(|| {
                            module.map_or_else(
                                || name.to_owned(),
                                |module| format!("{module}.{name}"),
                            )
                        });
                        entries.push((start, identity));
                    }
                }
                if node
                    .named_children(&mut cursor)
                    .any(|child| child.kind() == "wildcard_import")
                {
                    self.bindings
                        .entry(("", None))
                        .or_default()
                        .push((start, None));
                }
                return;
            }
            "assignment"
            | "augmented_assignment"
            | "for_statement"
            | "for_in_clause"
            | "type_alias_statement" => node.child_by_field_name("left"),
            "named_expression" => node.child_by_field_name("name"),
            "as_pattern_target" | "delete_statement" | "case_pattern" => {
                Some(node)
            }
            _ => None,
        };
        if let Some(target) = target {
            self.observe_target(target, source, start);
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            self.observe_statement(child, source, Some(start));
        }
    }

    /// 记录绑定名称和属性写入
    fn observe_target(
        &mut self,
        node: Node<'_>,
        source: &'source [u8],
        start: usize,
    ) {
        let text =
            |item: Node<'_>| item.utf8_text(source).expect("valid UTF-8");
        let key = match node.kind() {
            "identifier" => (text(node), None),
            "attribute" => {
                let (Some(owner), Some(member)) = (
                    node.child_by_field_name("object"),
                    node.child_by_field_name("attribute"),
                ) else {
                    return;
                };
                (text(owner), Some(text(member)))
            }
            "subscript" => return,
            _ => {
                let mut cursor = node.walk();
                for child in node.named_children(&mut cursor) {
                    self.observe_target(child, source, start);
                }
                return;
            }
        };
        self.bindings.entry(key).or_default().push((start, None));
    }

    /// 逐层查找引用的导入来源
    ///
    /// 每层只检查当前语句之前最近的相关绑定
    fn import_identity(
        &self,
        reference: Node<'_>,
        source: &[u8],
    ) -> Option<String> {
        let (binding, member) = match reference.kind() {
            "identifier" => (reference.utf8_text(source).ok()?, None),
            "attribute" => (
                reference
                    .child_by_field_name("object")?
                    .utf8_text(source)
                    .ok()?,
                Some(
                    reference
                        .child_by_field_name("attribute")?
                        .utf8_text(source)
                        .ok()?,
                ),
            ),
            _ => return None,
        };
        let mut scope = self;
        let mut item = reference;
        while let Some(parent) = item.parent() {
            if matches!(parent.kind(), "function_definition" | "lambda")
                || parent.kind() == "block"
                    && parent
                        .parent()
                        .is_none_or(|owner| owner.kind() != "class_definition")
            {
                return None;
            }
            if matches!(parent.kind(), "module" | "block") {
                let prior = |key| {
                    let entries = scope.bindings.get(&key)?;
                    let end = entries.partition_point(|(start, _)| {
                        *start < item.start_byte()
                    });
                    entries[..end].last()
                };
                if let Some((_, identity)) = [
                    prior(("", None)),
                    prior((binding, None)),
                    member.and_then(|name| prior((binding, Some(name)))),
                ]
                .into_iter()
                .flatten()
                .max_by_key(|(start, _)| *start)
                {
                    return identity.as_ref().map(|identity| {
                        member.map_or_else(
                            || identity.clone(),
                            |name| format!("{identity}.{name}"),
                        )
                    });
                }
                if let Some(outer) = scope.parent {
                    scope = outer;
                }
            }
            item = parent;
        }
        (member.is_none()
            && matches!(binding, "staticmethod" | "classmethod" | "property"))
        .then(|| format!("builtins.{binding}"))
    }

    /// 识别 Python 固定名称的归属
    fn fixed_binding_owner(
        &self,
        node: Node<'_>,
        name: &str,
        source: &[u8],
    ) -> Option<IdentifierOwner> {
        let fixed = match name {
            "__all__" => python_is_module_assignment(node),
            "__slots__" => python_assignment_class(node).is_some(),
            "_ignore_" | "_order_" => {
                self.variant && python_assignment_class(node).is_some()
            }
            "_fields_" => self.parent?.class_has_native_base(
                python_assignment_class(node)?,
                source,
                &["ctypes.Structure", "ctypes.Union"],
            ),
            _ => false,
        };
        fixed.then_some(IdentifierOwner::LanguageFixed)
    }
}

impl DeclarationReview<'_> {
    /// 提取 Python 赋值目标中的绑定名
    fn push_python_binding_target(
        &mut self,
        node: Node<'_>,
        role: IdentifierRole,
    ) {
        match node.kind() {
            "identifier" => self.push_named_declaration(Some(node), role),
            "attribute" => {
                let is_owned_field = node
                    .child_by_field_name("object")
                    .and_then(|object| object.utf8_text(self.source).ok())
                    .is_some_and(|object| matches!(object, "self" | "cls"));
                if is_owned_field {
                    self.push_named_declaration(
                        node.child_by_field_name("attribute"),
                        IdentifierRole::Value,
                    );
                }
            }
            "subscript" => {}
            _ => {
                let mut cursor = node.walk();
                for child in node.named_children(&mut cursor) {
                    self.push_python_binding_target(child, role);
                }
            }
        }
    }

    /// 提取 Python 参数名并校验首位接收者
    fn push_python_parameter_identifiers(
        &mut self,
        parameters: Node<'_>,
        excluded_receiver: Option<&str>,
    ) {
        let mut cursor = parameters.walk();
        let mut receiver = excluded_receiver;
        for parameter in parameters.named_children(&mut cursor) {
            if parameter_is_fixed(parameter) {
                continue;
            }
            let name = parameter_binding(self.language, parameter);
            let before = self.output.len();
            self.push_named_declaration(name, IdentifierRole::Value);
            if let Some(expected) = receiver.take()
                && let Some(binding) = self.output.get_mut(before)
            {
                if binding.name == expected {
                    binding.owner = IdentifierOwner::ProfileFixed;
                } else {
                    binding.local_form =
                        LocalIdentifierForm::PythonInvalidReceiver;
                }
            }
        }
    }
}

/// 提取 Python 普通参数和可变参数名
fn python_parameter_identifier(parameter: Node<'_>) -> Option<Node<'_>> {
    match parameter.kind() {
        "identifier" => Some(parameter),
        "default_parameter" | "typed_default_parameter" => parameter
            .child_by_field_name("name")
            .filter(|name| name.kind() == "identifier"),
        "typed_parameter" => {
            let direct = single_identifier_child(parameter);
            if direct.is_some() {
                return direct;
            }
            let mut cursor = parameter.walk();
            let children: Vec<_> =
                parameter.named_children(&mut cursor).collect();
            children
                .iter()
                .find(|child| {
                    matches!(
                        child.kind(),
                        "list_splat_pattern" | "dictionary_splat_pattern"
                    )
                })
                .and_then(|splat| single_identifier_child(*splat))
        }
        "list_splat_pattern" | "dictionary_splat_pattern" => {
            single_identifier_child(parameter)
        }
        _ => None,
    }
}

impl PythonScope<'_> {
    /// 确定 Python 方法的接收者名称
    fn receiver_spelling(
        &self,
        node: Node<'_>,
        source: &[u8],
    ) -> Option<&'static str> {
        python_direct_class_body(node)?;
        let mut class_method = false;
        let mut static_method = false;
        if let Some(wrapper) = node
            .parent()
            .filter(|parent| parent.kind() == "decorated_definition")
        {
            let mut cursor = wrapper.walk();
            for decorator in wrapper
                .named_children(&mut cursor)
                .filter(|child| child.kind() == "decorator")
            {
                let reference = decorator.named_child(0)?;
                let identity = self.import_identity(reference, source);
                let name = reference.utf8_text(source).ok()?;
                if matches!(name, "staticmethod" | "classmethod" | "property")
                    && identity
                        .as_deref()
                        .and_then(|name| name.strip_prefix("builtins."))
                        != Some(name)
                {
                    return None;
                }
                class_method |=
                    identity.as_deref() == Some("builtins.classmethod");
                static_method |=
                    identity.as_deref() == Some("builtins.staticmethod");
            }
        }
        if class_method {
            Some("cls")
        } else if static_method {
            None
        } else {
            match node.child_by_field_name("name")?.utf8_text(source).ok()? {
                "__init_subclass__" | "__class_getitem__" => Some("cls"),
                _ => Some("self"),
            }
        }
    }
}

impl DeclarationReview<'_> {
    /// 记录声明名称、位置和拼写形式
    fn push_named_declaration(
        &mut self,
        node: Option<Node<'_>>,
        role: IdentifierRole,
    ) {
        let Some(node) = node else {
            return;
        };
        let Ok(name) = node.utf8_text(self.source) else {
            return;
        };
        let point = node.start_position();
        let local_form = match self.language {
            Language::Python
                if role == IdentifierRole::Function
                    && node.parent().is_some_and(|definition| {
                        python_protocol_method(definition, self.source)
                    }) =>
            {
                LocalIdentifierForm::PythonProtocol
            }
            Language::Python if name.starts_with('_') => {
                LocalIdentifierForm::PythonPrivate
            }
            Language::Rust if name.starts_with("r#") => {
                LocalIdentifierForm::RustRaw
            }
            Language::Rust if name.starts_with('\'') => {
                LocalIdentifierForm::RustLifetime
            }
            Language::ProceduralSource
                if role == IdentifierRole::Typedef && name.ends_with("_t") =>
            {
                LocalIdentifierForm::TypeDefinitionSuffix
            }
            _ => LocalIdentifierForm::Plain,
        };
        // `Self` 仅在 Rust 类型位置免检
        let owner = match (self.language, name, role) {
            (Language::Rust, "Self", IdentifierRole::Type) => {
                IdentifierOwner::LanguageFixed
            }
            _ => IdentifierOwner::AuthorChosen,
        };
        self.output.push(Declaration {
            name: name.to_owned(),
            line: point.row + 1,
            column: point.column + 1,
            value_like: matches!(
                role,
                IdentifierRole::Value
                    | IdentifierRole::Constant
                    | IdentifierRole::Enumerator
                    | IdentifierRole::ModuleBinding
            ),
            role,
            local_form,
            reserved_scope: declaration_is_file_or_global_scope(node),
            owner,
            external_owner: None,
        });
    }

    /// 记录 C++ 私有数据成员的命名形式
    fn push_cplusplus_private_member_declaration(
        &mut self,
        node: Option<Node<'_>>,
    ) {
        let before = self.output.len();
        self.push_named_declaration(node, IdentifierRole::Value);
        if self.output.len() != before {
            self.output
                .last_mut()
                .expect("new declaration must be last")
                .local_form = LocalIdentifierForm::CplusplusPrivateMember;
        }
    }
}

/// 识别文件或全局作用域中的声明
fn declaration_is_file_or_global_scope(node: Node<'_>) -> bool {
    let mut ancestor = node.parent();
    while let Some(parent) = ancestor {
        if matches!(
            parent.kind(),
            "function_definition"
                | "compound_statement"
                | "field_declaration_list"
                | "parameter_list"
                | "namespace_definition"
        ) {
            return false;
        }
        ancestor = parent.parent();
    }
    true
}

impl DeclarationReview<'_> {
    /// 收集变量名和字段名
    fn push_identifier_descendants(
        &mut self,
        node: Node<'_>,
        role: IdentifierRole,
    ) {
        if matches!(node.kind(), "identifier" | "field_identifier") {
            self.push_named_declaration(Some(node), role);
            return;
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            self.push_identifier_descendants(child, role);
        }
    }

    /// 提取 Rust 非接收者参数的绑定名
    fn push_rust_parameter_identifiers(&mut self, parameters: Node<'_>) {
        let mut cursor = parameters.walk();
        for parameter in parameters.named_children(&mut cursor) {
            if let Some(pattern) = parameter_binding(self.language, parameter)
            {
                self.push_rust_binding_pattern(pattern);
            }
        }
    }

    /// 提取 Rust 模式的绑定和丢弃位置
    fn push_rust_binding_pattern(&mut self, node: Node<'_>) {
        match node.kind() {
            "identifier" | "shorthand_field_identifier" => {
                if node.kind() == "identifier"
                    && node.utf8_text(self.source).ok() == Some("None")
                {
                    return;
                }
                self.push_named_declaration(Some(node), IdentifierRole::Value);
            }
            "struct_pattern" | "tuple_struct_pattern" => {
                let excluded_type =
                    node.child_by_field_name("type").map(|child| child.id());
                let mut cursor = node.walk();
                for child in node.named_children(&mut cursor) {
                    if Some(child.id()) != excluded_type {
                        self.push_rust_binding_pattern(child);
                    }
                }
            }
            "field_pattern" => {
                if let Some(pattern) = node.child_by_field_name("pattern") {
                    self.push_rust_binding_pattern(pattern);
                } else {
                    self.push_named_declaration(
                        node.child_by_field_name("name"),
                        IdentifierRole::Value,
                    );
                }
            }
            "scoped_identifier"
            | "scoped_type_identifier"
            | "type_identifier"
            | "remaining_field_pattern" => {}
            "_" => self.push_rust_discard_declaration(node),
            // 单独的 `_` 没有具名子节点
            "match_pattern"
                if node.utf8_text(self.source).ok() == Some("_") =>
            {
                self.push_rust_discard_declaration(node);
            }
            // 只从首个具名子节点提取绑定，跳过守卫表达式
            "match_pattern" => {
                let mut cursor = node.walk();
                let pattern = node.named_children(&mut cursor).next();
                if let Some(pattern) = pattern {
                    self.push_rust_binding_pattern(pattern);
                }
            }
            _ => {
                let mut cursor = node.walk();
                for child in node.named_children(&mut cursor) {
                    self.push_rust_binding_pattern(child);
                }
            }
        }
    }

    /// 记录 Rust 通配符 `_` 的丢弃位置
    fn push_rust_discard_declaration(&mut self, node: Node<'_>) {
        let before = self.output.len();
        self.push_named_declaration(Some(node), IdentifierRole::Value);
        if self.output.len() != before
            && let Some(last) = self.output.last_mut()
        {
            last.owner = IdentifierOwner::Discard;
        }
    }
}

/// 区分函数声明与函数指针等对象声明
fn native_family_function_declarator(node: Node<'_>) -> Option<Node<'_>> {
    let declarator = node.child_by_field_name("declarator").unwrap_or(node);
    let mut current = find_declarator_identifier(declarator)?;
    while current.id() != node.id() {
        let parent = current.parent()?;
        match parent.kind() {
            "function_declarator" => return Some(parent),
            "pointer_declarator"
            | "reference_declarator"
            | "array_declarator" => return None,
            _ => {}
        }
        current = parent;
    }
    None
}

/// 识别 C++ 构造、析构和运算符的固定名称
fn cplusplus_fixed_callable_spelling(
    name: Option<Node<'_>>,
    source: &[u8],
) -> bool {
    let Some(name) = name else {
        return false;
    };
    if matches!(
        name.kind(),
        "operator_name" | "operator_cast" | "destructor_name"
    ) {
        return true;
    }
    let Ok(spelling) = name.utf8_text(source) else {
        return false;
    };
    let mut ancestor = name.parent();
    while let Some(node) = ancestor {
        if node.kind() == "class_specifier" {
            return node
                .child_by_field_name("name")
                .and_then(|class_name| class_name.utf8_text(source).ok())
                == Some(spelling);
        }
        if node.kind() == "qualified_identifier" {
            let scope = node
                .child_by_field_name("scope")
                .and_then(|scope| scope.utf8_text(source).ok());
            if scope.is_some_and(|scope| {
                scope.rsplit("::").next() == Some(spelling)
            }) {
                return true;
            }
        }
        ancestor = node.parent();
    }
    false
}

impl DeclarationReview<'_> {
    /// 收集 C/C++ 函数、对象和范围绑定
    fn push_native_family_value_declarations(
        &mut self,
        declaration: Node<'_>,
        private: bool,
    ) {
        for index in 0..declaration.child_count() {
            let index = index as u32;
            let Some(child) = declaration.child(index) else {
                continue;
            };
            let is_declarator = declaration.field_name_for_child(index)
                == Some("declarator")
                || child.kind() == "init_declarator"
                || child.kind().ends_with("declarator");
            if !is_declarator {
                continue;
            }
            if let Some(binding) =
                descendant_of_kind(child, "structured_binding_declarator")
            {
                let constant = native_family_declaration_is_constant(
                    declaration,
                    child,
                    self.source,
                );
                let role = if constant {
                    IdentifierRole::Constant
                } else {
                    IdentifierRole::Value
                };
                let before = self.output.len();
                self.push_identifier_descendants(binding, role);
                if constant
                    && !cplusplus_constant_binding_is_proven(
                        declaration,
                        self.source,
                    )
                {
                    for declaration in &mut self.output[before..] {
                        declaration.owner = IdentifierOwner::Unresolved;
                    }
                }
                continue;
            }
            let name = find_declarator_identifier(child);
            if self.language == Language::Cplusplus
                && cplusplus_fixed_callable_spelling(name, self.source)
            {
                continue;
            }
            if native_family_function_declarator(child).is_some() {
                self.push_named_declaration(name, IdentifierRole::Function);
            } else if private
                && declaration.kind() == "field_declaration"
                && native_family_function_declarator(declaration).is_none()
                && descendant_of_kind(declaration, "storage_class_specifier")
                    .is_none()
            {
                self.push_cplusplus_private_member_declaration(name);
            } else {
                let role = if native_family_declaration_is_constant(
                    declaration,
                    child,
                    self.source,
                ) {
                    IdentifierRole::Constant
                } else {
                    IdentifierRole::Value
                };
                self.push_named_declaration(name, role);
            }
        }
    }
}

/// 核实范围循环中结构化绑定的数组来源
///
/// 仅采信同一作用域内紧邻的基本类型多维数组声明
fn cplusplus_constant_binding_is_proven(
    node: Node<'_>,
    source: &[u8],
) -> bool {
    if node.kind() != "for_range_loop"
        || node.child_by_field_name("initializer").is_some()
        || node
            .parent()
            .is_none_or(|parent| parent.kind() != "compound_statement")
    {
        return false;
    }
    let Some(right) = node
        .child_by_field_name("right")
        .filter(|right| right.kind() == "identifier")
    else {
        return false;
    };
    let mut preceding = node.prev_named_sibling();
    while preceding.is_some_and(|node| node.kind() == "comment") {
        preceding = preceding.and_then(|node| node.prev_named_sibling());
    }
    let Some(declaration) =
        preceding.filter(|node| node.kind() == "declaration")
    else {
        return false;
    };
    if !declaration.child_by_field_name("type").is_some_and(|kind| {
        matches!(kind.kind(), "primitive_type" | "sized_type_specifier")
    }) {
        return false;
    }
    let mut cursor = declaration.walk();
    declaration
        .children_by_field_name("declarator", &mut cursor)
        .any(|declarator| {
            if find_declarator_identifier(declarator)
                .and_then(|name| name.utf8_text(source).ok())
                != right.utf8_text(source).ok()
            {
                return false;
            }
            let mut current = Some(declarator);
            let mut count = 0;
            while let Some(node) = current {
                match node.kind() {
                    "array_declarator" => count += 1,
                    "init_declarator" | "identifier" => {}
                    _ => return false,
                }
                current = node.child_by_field_name("declarator");
            }
            count >= 2
        })
}

/// 检查对象本身的常量限定
fn native_family_declaration_is_constant(
    declaration: Node<'_>,
    declarator: Node<'_>,
    source: &[u8],
) -> bool {
    let matches_type_spelling = |node: Node<'_>, spelling| {
        let mut cursor = node.walk();
        node.named_children(&mut cursor).any(|child| {
            matches!(
                child.kind(),
                "type_qualifier" | "storage_class_specifier"
            ) && child.utf8_text(source).ok() == Some(spelling)
        })
    };
    if matches_type_spelling(declaration, "constexpr") {
        return true;
    }
    let mut current = find_declarator_identifier(declarator);
    while let Some(node) = current {
        match node.kind() {
            "pointer_declarator" => {
                return matches_type_spelling(node, "const");
            }
            "reference_declarator" => return false,
            _ => {}
        }
        if node.id() == declarator.id() {
            break;
        }
        current = node.parent();
    }
    matches_type_spelling(declaration, "const")
}

/// Rust 声明的导出标记和文档属性
struct RustAttributeFacts {
    documentation: Vec<String>,
    comments: Vec<usize>,
    /// 显式 `macro_export` 标记
    is_public: bool,
    nonliteral_documentation: bool,
}

/// 收集需要原生文档的声明
#[allow(clippy::too_many_arguments)]
fn observe_callable(
    language: Language,
    node: Node<'_>,
    source: &[u8],
    nested: bool,
    method: PythonMethod,
    output: &mut Vec<Callable>,
) -> bool {
    if language == Language::Rust
        && node.kind() == "ordered_field_declaration_list"
    {
        observe_rust_tuple_fields(node, source, output);
        return nested;
    }
    if matches!(language, Language::ProceduralSource | Language::Cplusplus)
        && matches!(node.kind(), "declaration" | "field_declaration")
    {
        let mut cursor = node.walk();
        let mut observed = false;
        for declarator in
            node.children_by_field_name("declarator", &mut cursor)
        {
            if native_family_function_declarator(declarator).is_some() {
                observe_callable_declaration(
                    language,
                    node,
                    Some(declarator),
                    source,
                    nested,
                    method,
                    output,
                );
                observed = true;
            }
        }
        if observed {
            return nested;
        }
    }
    observe_callable_declaration(
        language, node, None, source, nested, method, output,
    )
}

/// 按位置收集 Rust 公开元组字段
fn observe_rust_tuple_fields(
    node: Node<'_>,
    source: &[u8],
    output: &mut Vec<Callable>,
) {
    let mut public = false;
    let mut field_index = 0;
    for index in 0..node.child_count() {
        let index = index as u32;
        let Some(child) = node.child(index) else {
            continue;
        };
        if child.kind() == "visibility_modifier" {
            public = child.utf8_text(source).ok() == Some("pub");
        }
        if node.field_name_for_child(index) != Some("type") {
            continue;
        }
        if public {
            let attribute = observe_rust_attribute(child, source);
            let point = child.start_position();
            let mut carrier_comments = Vec::new();
            let carrier = documentation_carrier(
                Language::Rust,
                child,
                source,
                Some(&attribute),
                &mut carrier_comments,
            );
            output.push(Callable {
                language: Language::Rust,
                name: format!("<tuple-field:{field_index}>"),
                line: point.row + 1,
                column: point.column + 1,
                named: false,
                visibility: DocumentationVisibility::Public,
                parameters: Vec::new(),
                parameters_complete: true,
                template_parameters: Vec::new(),
                template_parameters_complete: true,
                requires_template_parameters: false,
                return_shape: ReturnShape::Unknown,
                carrier,
                carrier_comments,
                requires_safety: false,
                requires_effect: false,
                carrier_unresolved: attribute.nonliteral_documentation,
            });
        }
        field_index += 1;
        public = false;
    }
}

/// 提取单个文档主体的声明事实
///
/// 同一条 C/C++ 声明中的多个函数共享紧邻的文档块
fn observe_callable_declaration(
    language: Language,
    node: Node<'_>,
    declarator: Option<Node<'_>>,
    source: &[u8],
    nested: bool,
    method: PythonMethod,
    output: &mut Vec<Callable>,
) -> bool {
    let subject = declarator.unwrap_or(node);
    let is_named_callable = match language {
        Language::Python => node.kind() == "function_definition",
        Language::Rust => {
            matches!(node.kind(), "function_item" | "function_signature_item")
        }
        Language::ProceduralSource | Language::Cplusplus => {
            node.kind() == "function_definition" || declarator.is_some()
        }
    };
    let is_python_class =
        language == Language::Python && node.kind() == "class_definition";
    let mut rust_attribute = (language == Language::Rust
        && node.kind() == "macro_definition")
        .then(|| observe_rust_attribute(node, source));
    let is_rust_public_item = language == Language::Rust
        && rust_public_documentation_item(
            node,
            source,
            rust_attribute.as_ref(),
        );
    let is_native_family_unresolved_item =
        matches!(language, Language::ProceduralSource | Language::Cplusplus)
            && native_family_documentation_capability_needed(node);
    let is_subject = is_named_callable
        || is_python_class
        || is_rust_public_item
        || is_native_family_unresolved_item;
    let child_nested = nested
        || (is_named_callable
            && !matches!(node.kind(), "function_signature_item"));
    if is_subject {
        if language == Language::Rust && rust_attribute.is_none() {
            rust_attribute = Some(observe_rust_attribute(node, source));
        }
        let name = documentation_subject_name(language, subject, source);
        let identity_unresolved = name.is_none();
        let name = name.unwrap_or_else(|| "<unknown>".to_owned());
        let point = subject.start_position();
        let visibility = if identity_unresolved {
            DocumentationVisibility::IdentityUnresolved
        } else if is_native_family_unresolved_item && !is_named_callable {
            DocumentationVisibility::Internal
        } else if is_native_family_unresolved_item {
            DocumentationVisibility::Unresolved
        } else if let Some(decorated_visibility) = method.visibility {
            decorated_visibility
        } else {
            observe_documentation_visibility(
                language,
                node,
                source,
                nested,
                &name,
                rust_attribute.as_ref(),
            )
        };
        let mut carrier_comments = Vec::new();
        let carrier = documentation_carrier(
            language,
            node,
            source,
            rust_attribute.as_ref(),
            &mut carrier_comments,
        );
        let (parameters, parameters_complete) =
            callable_parameters(language, subject, source, method.receiver);
        let (
            template_parameters,
            template_parameters_complete,
            requires_template_parameters,
        ) = cplusplus_template_parameters(language, node, subject, source);
        output.push(Callable {
            language,
            name,
            line: point.row + 1,
            column: point.column + 1,
            named: is_named_callable,
            visibility,
            parameters,
            parameters_complete,
            template_parameters,
            template_parameters_complete,
            requires_template_parameters,
            return_shape: if declarator.is_some() {
                native_family_return_shape(language, node, declarator, source)
            } else {
                callable_return_shape(language, node, source)
            },
            carrier,
            carrier_comments,
            requires_safety: language == Language::Rust
                && rust_requires_safety(node),
            requires_effect: language == Language::Cplusplus
                && cplusplus_requires_effect(subject, source),
            carrier_unresolved: rust_attribute
                .as_ref()
                .is_some_and(|facts| facts.nonliteral_documentation),
        });
    }
    child_nested
}

/// 识别需要文档的 Rust 非函数声明
fn rust_public_documentation_item(
    node: Node<'_>,
    source: &[u8],
    attribute: Option<&RustAttributeFacts>,
) -> bool {
    match node.kind() {
        "mod_item" | "struct_item" | "union_item" | "enum_item"
        | "type_item" | "const_item" | "static_item" | "use_declaration" => {
            rust_has_unrestricted_public_visibility(node, source)
        }
        "trait_item" => {
            rust_has_unrestricted_public_visibility(node, source)
                || rust_requires_safety(node)
        }
        "field_declaration" => {
            rust_has_unrestricted_public_visibility(node, source)
        }
        "enum_variant" => rust_public_ancestor(node, source, "enum_item"),
        "macro_definition" => attribute.is_some_and(|facts| facts.is_public),
        _ => false,
    }
}

/// 识别需要安全说明的 Rust 声明
fn rust_requires_safety(node: Node<'_>) -> bool {
    if !matches!(
        node.kind(),
        "function_item" | "function_signature_item" | "trait_item"
    ) {
        return false;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() == "unsafe" {
            return true;
        }
        if child.kind() == "function_modifiers" {
            let mut modifier_cursor = child.walk();
            if child
                .children(&mut modifier_cursor)
                .any(|modifier| modifier.kind() == "unsafe")
            {
                return true;
            }
        }
    }
    false
}

/// 提取 Rust 导出标记和文档片段
fn observe_rust_attribute(
    node: Node<'_>,
    source: &[u8],
) -> RustAttributeFacts {
    let mut items = Vec::new();
    let mut cursor = node.walk();
    items.extend(
        node.named_children(&mut cursor)
            .filter(|child| child.kind() == "attribute_item"),
    );
    let mut preceding = node.prev_named_sibling();
    let mut attachment_start = node.start_byte();
    while let Some(attribute) = preceding {
        let tuple_visibility = attribute.kind() == "visibility_modifier"
            && node.parent().is_some_and(|parent| {
                parent.kind() == "ordered_field_declaration_list"
            });
        let comment_trivia = attribute.utf8_text(source).is_ok_and(|text| {
            matches!(attribute.kind(), "line_comment" | "block_comment")
                && !text.starts_with("//!")
                && !text.starts_with("/*!")
        });
        if !(attribute.kind() == "attribute_item"
            || tuple_visibility
            || comment_trivia)
            || !source_gap_is_whitespace(
                attribute.end_byte(),
                attachment_start,
                source,
            )
        {
            break;
        }
        attachment_start = attribute.start_byte();
        items.push(attribute);
        preceding = attribute.prev_named_sibling();
    }
    items.sort_unstable_by_key(Node::start_byte);
    let mut facts = RustAttributeFacts {
        documentation: Vec::new(),
        comments: Vec::new(),
        is_public: false,
        nonliteral_documentation: false,
    };
    for item in items {
        if matches!(item.kind(), "line_comment" | "block_comment") {
            if let Ok(text) = item.utf8_text(source)
                && (item.kind() == "line_comment"
                    && text.starts_with("///")
                    && !text.starts_with("////")
                    || item.kind() == "block_comment"
                        && rust_outer_block_documentation_opener_is_exact(
                            text,
                        ))
            {
                facts.comments.push(item.start_byte());
                facts.documentation.extend(
                    rust_documentation_lines(text).iter().map(|line| {
                        format!("/// {}{}", line.left_padding, line.text)
                    }),
                );
            }
            continue;
        }
        if item.kind() != "attribute_item" {
            continue;
        }
        let Some(attribute) = item.named_child(0) else {
            continue;
        };
        let Some(path) = attribute.named_child(0) else {
            continue;
        };
        if path.kind() != "identifier" {
            continue;
        }
        match path.utf8_text(source).ok() {
            Some("macro_export") => facts.is_public = true,
            Some("doc") => {
                let literal = attribute
                    .child_by_field_name("value")
                    .and_then(|value| decode_rust_text_literal(value, source));
                if let Some(text) = literal {
                    facts.documentation.extend(
                        text.split('\n').map(|line| format!("/// {line}")),
                    );
                } else {
                    facts.nonliteral_documentation = true;
                }
            }
            _ => {}
        }
    }
    facts
}

/// 解码 Rust 文本字面量
fn decode_rust_text_literal(node: Node<'_>, source: &[u8]) -> Option<String> {
    let text = node.utf8_text(source).ok()?;
    if node.kind() == "raw_string_literal" && text.starts_with('r') {
        return direct_child_of_kind(node, "string_content")
            .and_then(|content| content.utf8_text(source).ok())
            .map(|content| content.replace("\r\n", "\n"));
    }
    if node.kind() != "string_literal" {
        return None;
    }
    let body = text.strip_prefix('"')?.strip_suffix('"')?;
    let body = body.replace("\r\n", "\n");
    let mut characters = body.chars().peekable();
    let mut decoded = String::new();
    while let Some(character) = characters.next() {
        if character != '\\' {
            decoded.push(character);
            continue;
        }
        match characters.next()? {
            'n' => decoded.push('\n'),
            'r' => decoded.push('\r'),
            't' => decoded.push('\t'),
            '0' => decoded.push('\0'),
            escaped @ ('\\' | '"' | '\'') => decoded.push(escaped),
            'x' => {
                let high = characters.next()?.to_digit(16)?;
                let low = characters.next()?.to_digit(16)?;
                let value = high * 16 + low;
                if value > 0x7f {
                    return None;
                }
                decoded.push(char::from_u32(value)?);
            }
            'u' => {
                if characters.next()? != '{' {
                    return None;
                }
                let mut digits = String::new();
                loop {
                    match characters.next()? {
                        '}' => break,
                        '_' => {}
                        digit if digit.is_ascii_hexdigit() => {
                            digits.push(digit);
                        }
                        _ => return None,
                    }
                }
                if digits.is_empty() || digits.len() > 6 {
                    return None;
                }
                decoded.push(char::from_u32(
                    u32::from_str_radix(&digits, 16).ok()?,
                )?);
            }
            '\n' => {
                while characters.peek().is_some_and(|character| {
                    matches!(character, ' ' | '\t' | '\r' | '\n')
                }) {
                    characters.next();
                }
            }
            _ => return None,
        }
    }
    Some(decoded)
}

/// 识别 Rust 无访问限制的公开声明
fn rust_has_unrestricted_public_visibility(
    node: Node<'_>,
    source: &[u8],
) -> bool {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).any(|child| {
        child.kind() == "visibility_modifier"
            && child
                .utf8_text(source)
                .is_ok_and(|text| text.trim() == "pub")
    })
}

/// 检查指定类型的 Rust 外层声明是否公开
fn rust_public_ancestor(node: Node<'_>, source: &[u8], kind: &str) -> bool {
    let mut ancestor = node.parent();
    while let Some(current) = ancestor {
        if current.kind() == kind {
            return rust_has_unrestricted_public_visibility(current, source);
        }
        ancestor = current.parent();
    }
    false
}

/// 识别需要文档的 C/C++ 非函数声明
fn native_family_documentation_capability_needed(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "struct_specifier"
            | "union_specifier"
            | "enum_specifier"
            | "class_specifier"
            | "enumerator"
            | "preproc_def"
            | "preproc_function_def"
    ) || (node.kind() == "field_declaration"
        && native_family_function_declarator(node).is_none())
}

/// 提取文档所属声明的名称
fn documentation_subject_name(
    language: Language,
    node: Node<'_>,
    source: &[u8],
) -> Option<String> {
    if language == Language::Rust && node.kind() == "use_declaration" {
        return node
            .utf8_text(source)
            .ok()
            .map(str::trim)
            .map(str::to_owned);
    }
    callable_name(language, node, source).or_else(|| {
        node.child_by_field_name("name")
            .and_then(find_declaration_identifier)
            .and_then(|name| name.utf8_text(source).ok())
            .map(str::to_owned)
    })
}

/// 核对参数名的完整性和唯一性
fn callable_parameters(
    language: Language,
    node: Node<'_>,
    source: &[u8],
    receiver: Option<&str>,
) -> (Vec<String>, bool) {
    let parameters = match language {
        Language::Python | Language::Rust => {
            node.child_by_field_name("parameters")
        }
        Language::ProceduralSource | Language::Cplusplus => {
            native_family_function_declarator(node)
                .and_then(|declarator| {
                    declarator.child_by_field_name("parameters")
                })
                .or_else(|| {
                    node.child_by_field_name("declarator")
                        .filter(|declarator| {
                            declarator.kind() == "operator_cast"
                        })
                        .and_then(|declarator| {
                            descendant_of_kind(declarator, "parameter_list")
                        })
                })
        }
    };
    let Some(parameters) = parameters else {
        return (Vec::new(), false);
    };
    let mut names = Vec::new();
    let complete =
        observe_parameter_names(language, parameters, source, &mut names);
    if let Some(receiver) = receiver
        && names.first().is_some_and(|name| name == receiver)
    {
        names.remove(0);
    }
    let original_count = names.len();
    names.sort();
    names.dedup();
    let names_are_unique = original_count == names.len();
    (names, complete && names_are_unique)
}

/// 提取 C++ 函数自身的模板参数
fn cplusplus_template_parameters(
    language: Language,
    node: Node<'_>,
    subject: Node<'_>,
    source: &[u8],
) -> (Vec<String>, bool, bool) {
    if language != Language::Cplusplus {
        return (Vec::new(), true, false);
    }
    let has_abbreviated_parameter =
        cplusplus_has_placeholder_auto_parameter(subject);
    let Some(template) = cplusplus_template_declaration(node) else {
        return (
            Vec::new(),
            !has_abbreviated_parameter,
            has_abbreviated_parameter,
        );
    };
    let Some(parameters) = template.child_by_field_name("parameters") else {
        return (Vec::new(), false, true);
    };
    let mut cursor = parameters.walk();
    let items: Vec<_> = parameters
        .named_children(&mut cursor)
        .filter(|child| child.kind() != "comment")
        .collect();
    if items.is_empty() {
        return (Vec::new(), false, true);
    }
    let mut names = Vec::with_capacity(items.len());
    for parameter in items {
        let Some(name) = cplusplus_template_parameter_name(parameter) else {
            return (Vec::new(), false, true);
        };
        let Ok(name) = name.utf8_text(source) else {
            return (Vec::new(), false, true);
        };
        names.push(name.to_owned());
    }
    let original_count = names.len();
    names.sort();
    names.dedup();
    let names_are_unique = original_count == names.len();
    (names, names_are_unique && !has_abbreviated_parameter, true)
}

/// 识别 C++ 简写函数模板的 `auto` 参数
fn cplusplus_has_placeholder_auto_parameter(node: Node<'_>) -> bool {
    let Some(parameters) = descendant_of_kind(node, "function_declarator")
        .and_then(|declarator| declarator.child_by_field_name("parameters"))
    else {
        return false;
    };
    let mut cursor = parameters.walk();
    parameters.named_children(&mut cursor).any(|parameter| {
        parameter.child_by_field_name("type").is_some_and(|kind| {
            kind.kind() == "placeholder_type_specifier"
                && direct_child_of_kind(kind, "auto").is_some()
        })
    })
}

/// 定位直接包裹函数的模板声明
fn cplusplus_template_declaration(node: Node<'_>) -> Option<Node<'_>> {
    node.parent()
        .filter(|parent| parent.kind() == "template_declaration")
}

/// 提取 C++ 模板参数自身的名称
fn cplusplus_template_parameter_name(parameter: Node<'_>) -> Option<Node<'_>> {
    match parameter.kind() {
        "type_parameter_declaration"
        | "optional_type_parameter_declaration"
        | "variadic_type_parameter_declaration" => {
            if let Some(name) = parameter.child_by_field_name("name") {
                return Some(name);
            }
            let mut cursor = parameter.walk();
            parameter
                .named_children(&mut cursor)
                .find(|child| child.kind() == "type_identifier")
        }
        "parameter_declaration"
        | "optional_parameter_declaration"
        | "variadic_parameter_declaration" => parameter
            .child_by_field_name("declarator")
            .and_then(find_declarator_identifier),
        "template_template_parameter_declaration" => {
            let mut cursor = parameter.walk();
            parameter
                .named_children(&mut cursor)
                .find(|child| {
                    matches!(
                        child.kind(),
                        "type_parameter_declaration"
                            | "optional_type_parameter_declaration"
                            | "variadic_type_parameter_declaration"
                    )
                })
                .and_then(cplusplus_template_parameter_name)
        }
        _ => None,
    }
}

/// 识别不引入自选名称的参数位置
fn parameter_is_fixed(parameter: Node<'_>) -> bool {
    matches!(
        parameter.kind(),
        "keyword_separator"
            | "positional_separator"
            | "self_parameter"
            | "attribute_item"
            | "comment"
            | "line_comment"
            | "block_comment"
    )
}

/// 提取参数的绑定节点或 Rust 解构模式
fn parameter_binding(
    language: Language,
    parameter: Node<'_>,
) -> Option<Node<'_>> {
    match language {
        Language::Python => python_parameter_identifier(parameter),
        Language::Rust => parameter.child_by_field_name("pattern"),
        Language::ProceduralSource | Language::Cplusplus => parameter
            .child_by_field_name("declarator")
            .and_then(find_declarator_identifier),
    }
}

/// 收集文档参数名并核对完整性
fn observe_parameter_names(
    language: Language,
    parameters: Node<'_>,
    source: &[u8],
    names: &mut Vec<String>,
) -> bool {
    let mut cursor = parameters.walk();
    let items: Vec<_> = parameters
        .named_children(&mut cursor)
        .filter(|child| !parameter_is_fixed(*child))
        .collect();
    if items.is_empty() {
        // C 的空参数表不足以证明函数没有参数
        let mut cursor = parameters.walk();
        return language != Language::ProceduralSource
            && !parameters
                .children(&mut cursor)
                .any(|child| child.kind() == "...");
    }
    if items.len() == 1
        && items[0].kind() == "parameter_declaration"
        && items[0].child_by_field_name("declarator").is_none()
        && items[0]
            .child_by_field_name("type")
            .and_then(|kind| kind.utf8_text(source).ok())
            .is_some_and(|kind| kind.trim() == "void")
    {
        return true;
    }
    // 裸 `...` 是直接子节点，具名参数包的省略号位于声明内部
    let mut complete = {
        let mut cursor = parameters.walk();
        !parameters
            .children(&mut cursor)
            .any(|child| child.kind() == "...")
    };
    for parameter in items {
        if let Some(identifier) = parameter_binding(language, parameter)
            .filter(|binding| {
                matches!(binding.kind(), "identifier" | "field_identifier")
            })
            && let Ok(text) = identifier.utf8_text(source)
        {
            names.push(text.to_owned());
        } else {
            complete = false;
        }
    }
    complete
}

/// 查找唯一的直接标识符子节点
fn single_identifier_child(node: Node<'_>) -> Option<Node<'_>> {
    let mut cursor = node.walk();
    let identifiers: Vec<_> = node
        .named_children(&mut cursor)
        .filter(|child| child.kind() == "identifier")
        .collect();
    let [identifier] = identifiers.as_slice() else {
        return None;
    };
    Some(*identifier)
}

/// 确定函数的返回状态
fn callable_return_shape(
    language: Language,
    node: Node<'_>,
    source: &[u8],
) -> ReturnShape {
    match language {
        Language::Python => python_return_shape(node, source),
        Language::Rust => rust_return_shape(node, source),
        Language::ProceduralSource | Language::Cplusplus => {
            native_family_return_shape(
                language,
                node,
                node.child_by_field_name("declarator"),
                source,
            )
        }
    }
}

/// 解析 Python 函数的返回注解
fn python_return_shape(node: Node<'_>, source: &[u8]) -> ReturnShape {
    let Some(kind) = node.child_by_field_name("return_type") else {
        return ReturnShape::Unknown;
    };
    let kind = if kind.kind() == "type" && kind.named_child_count() == 1 {
        kind.named_child(0).unwrap_or(kind)
    } else {
        kind
    };
    direct_return_shape(Language::Python, kind, source)
}

/// 识别 Rust 签名中的返回状态
fn rust_return_shape(node: Node<'_>, source: &[u8]) -> ReturnShape {
    let Some(kind) = node.child_by_field_name("return_type") else {
        return ReturnShape::NoValue;
    };
    match kind.kind() {
        "macro_invocation" | "metavariable" => ReturnShape::Unknown,
        _ => direct_return_shape(Language::Rust, kind, source),
    }
}

/// 归类显式返回类型
fn direct_return_shape(
    language: Language,
    kind: Node<'_>,
    source: &[u8],
) -> ReturnShape {
    let Ok(spelling) = kind.utf8_text(source).map(str::trim) else {
        return ReturnShape::Unknown;
    };
    let law = &profile_law(language.key()).return_surface;
    if law.no_value.contains(&spelling) {
        ReturnShape::NoValue
    } else if law.never.contains(&spelling) {
        ReturnShape::Never
    } else {
        ReturnShape::Value
    }
}

/// 确定 C/C++ 函数的返回状态
fn native_family_return_shape(
    language: Language,
    node: Node<'_>,
    declarator: Option<Node<'_>>,
    source: &[u8],
) -> ReturnShape {
    if native_family_proves_never(language, node, declarator, source) {
        return ReturnShape::Never;
    }
    let subject = declarator.unwrap_or(node);
    let function_declarator = native_family_function_declarator(subject);
    if language == Language::Cplusplus
        && let Some(trailing) = function_declarator.and_then(|declarator| {
            direct_child_of_kind(declarator, "trailing_return_type")
        })
        && let Some(descriptor) = trailing.named_child(0)
        && let Some(kind) = descriptor.child_by_field_name("type")
    {
        return native_family_type_shape(
            language,
            kind,
            descriptor.child_by_field_name("declarator"),
            source,
        );
    }
    if language == Language::Cplusplus
        && let Some(target) = descendant_of_kind(subject, "operator_cast")
        && let Some(kind) = target.child_by_field_name("type")
    {
        return native_family_type_shape(language, kind, None, source);
    }
    let Some(kind) = node.child_by_field_name("type") else {
        return if language == Language::Cplusplus
            && cplusplus_constructor_or_destructor(subject, source)
        {
            ReturnShape::NoValue
        } else {
            ReturnShape::Unknown
        };
    };
    native_family_type_shape(language, kind, declarator, source)
}

/// 识别 C/C++ 函数的不返回标记
///
/// 两种语言都接受无前缀的 `[[noreturn]]`，C 还接受 `_Noreturn`
fn native_family_proves_never(
    language: Language,
    node: Node<'_>,
    declarator: Option<Node<'_>>,
    source: &[u8],
) -> bool {
    let law = &profile_law(language.key()).return_surface;
    let mut surface = Some(node);
    let mut declaration = true;
    while let Some(current) = surface {
        let mut nested = current.walk();
        for candidate in current.named_children(&mut nested) {
            if candidate.kind() == "attribute_declaration"
                && attribute_declaration_is_never(
                    candidate,
                    source,
                    law.never_attribute,
                )
            {
                return true;
            }
            if declaration
                && language == Language::ProceduralSource
                && candidate.kind() == "type_qualifier"
                && candidate
                    .utf8_text(source)
                    .is_ok_and(|text| law.never.contains(&text.trim()))
            {
                return true;
            }
        }
        surface = if declaration {
            declarator
        } else {
            current.child_by_field_name("declarator")
        };
        declaration = false;
    }
    false
}

/// 识别无前缀且无参数的 `noreturn` 属性
fn attribute_declaration_is_never(
    node: Node<'_>,
    source: &[u8],
    expected: Option<&str>,
) -> bool {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .filter(|child| child.kind() == "attribute")
        .any(|attribute| {
            attribute.named_child_count() == 1
                && attribute.child_by_field_name("prefix").is_none()
                && attribute
                    .child_by_field_name("name")
                    .and_then(|name| name.utf8_text(source).ok())
                    .is_some_and(|name| Some(name) == expected)
        })
}

/// 解析 C/C++ 返回类型及其声明符
fn native_family_type_shape(
    language: Language,
    kind: Node<'_>,
    declarator: Option<Node<'_>>,
    source: &[u8],
) -> ReturnShape {
    if declarator.is_some_and(declarator_proves_return_value) {
        return ReturnShape::Value;
    }
    match kind.kind() {
        "primitive_type" => direct_return_shape(language, kind, source),
        "sized_type_specifier"
        | "class_specifier"
        | "enum_specifier"
        | "struct_specifier"
        | "union_specifier" => ReturnShape::Value,
        "type_identifier"
        | "scoped_type_identifier"
        | "qualified_identifier"
        | "template_type" => ReturnShape::Value,
        _ => ReturnShape::Unknown,
    }
}

/// 查找指定类型的直接具名子节点
fn direct_child_of_kind<'tree>(
    node: Node<'tree>,
    kind: &str,
) -> Option<Node<'tree>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .find(|child| child.kind() == kind)
}

/// 识别返回指针或引用的声明符
fn declarator_proves_return_value(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "pointer_declarator"
            | "reference_declarator"
            | "abstract_reference_declarator"
    ) || node
        .child_by_field_name("declarator")
        .is_some_and(declarator_proves_return_value)
}

/// 识别 C++ 构造函数和析构函数
fn cplusplus_constructor_or_destructor(node: Node<'_>, source: &[u8]) -> bool {
    let Some(name) = descendant_of_kind(node, "function_declarator")
        .and_then(|declarator| declarator.child_by_field_name("declarator"))
        .and_then(find_declarator_identifier)
    else {
        return false;
    };
    if name.kind() == "destructor_name" {
        return true;
    }
    let Ok(name) = name.utf8_text(source) else {
        return false;
    };
    let mut ancestor = node.parent();
    while let Some(parent) = ancestor {
        if parent.kind() == "class_specifier" {
            return parent
                .child_by_field_name("name")
                .and_then(|class_name| class_name.utf8_text(source).ok())
                .is_some_and(|class_name| class_name == name);
        }
        ancestor = parent.parent();
    }
    false
}

/// 识别公开文档中需要说明效果的函数
fn cplusplus_requires_effect(node: Node<'_>, source: &[u8]) -> bool {
    if cplusplus_constructor_or_destructor(node, source) {
        return true;
    }
    descendant_of_kind(node, "function_declarator")
        .and_then(|declarator| declarator.child_by_field_name("declarator"))
        .and_then(find_declarator_identifier)
        .is_some_and(|name| {
            matches!(name.kind(), "operator_name" | "operator_cast")
        })
}

/// 读取函数的声明名称
fn callable_name(
    language: Language,
    node: Node<'_>,
    source: &[u8],
) -> Option<String> {
    let name = match language {
        Language::Python | Language::Rust => node.child_by_field_name("name"),
        Language::ProceduralSource | Language::Cplusplus => node
            .child_by_field_name("declarator")
            .and_then(find_declarator_identifier)
            .or_else(|| descendant_of_kind(node, "function_declarator"))
            .and_then(find_declarator_identifier),
    }?;
    name.utf8_text(source).ok().map(str::to_owned)
}

/// 定位声明符中的函数名
fn find_declarator_identifier(node: Node<'_>) -> Option<Node<'_>> {
    if matches!(
        node.kind(),
        "identifier"
            | "field_identifier"
            | "operator_name"
            | "operator_cast"
            | "destructor_name"
    ) {
        return Some(node);
    }
    if let Some(declarator) = node.child_by_field_name("declarator")
        && let Some(identifier) = find_declarator_identifier(declarator)
    {
        return Some(identifier);
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if let Some(identifier) = find_declarator_identifier(child) {
            return Some(identifier);
        }
    }
    None
}

/// 递归查找指定类型的语法节点
fn descendant_of_kind<'tree>(
    node: Node<'tree>,
    kind: &str,
) -> Option<Node<'tree>> {
    if node.kind() == kind {
        return Some(node);
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if let Some(found) = descendant_of_kind(child, kind) {
            return Some(found);
        }
    }
    None
}

/// 确定声明的文档层级
fn observe_documentation_visibility(
    language: Language,
    node: Node<'_>,
    source: &[u8],
    nested: bool,
    name: &str,
    rust_attribute: Option<&RustAttributeFacts>,
) -> DocumentationVisibility {
    match language {
        Language::Python => {
            if !nested
                && (python_protocol_method(node, source)
                    || !name.starts_with('_'))
            {
                DocumentationVisibility::Public
            } else {
                DocumentationVisibility::Internal
            }
        }
        Language::Rust => {
            if (!nested
                && rust_has_unrestricted_public_visibility(node, source))
                || (matches!(
                    node.kind(),
                    "function_item" | "function_signature_item"
                ) && node
                    .parent()
                    .and_then(|body| body.parent())
                    .is_some_and(|owner| {
                        owner.kind() == "trait_item"
                            && rust_has_unrestricted_public_visibility(
                                owner, source,
                            )
                    }))
                || rust_public_documentation_item(node, source, rust_attribute)
            {
                DocumentationVisibility::Public
            } else {
                DocumentationVisibility::Internal
            }
        }
        Language::ProceduralSource | Language::Cplusplus
            if nested
                || native_family_callable_is_proven_internal(node, source) =>
        {
            DocumentationVisibility::Internal
        }
        Language::ProceduralSource | Language::Cplusplus => {
            DocumentationVisibility::Unresolved
        }
    }
}

impl PythonScope<'_> {
    /// 确定 Python 属性访问器的文档层级
    ///
    /// 同一类中必须恰有一个同名读取方法
    fn decorated_visibility(
        &self,
        node: Node<'_>,
        source: &[u8],
        name: &str,
    ) -> Option<DocumentationVisibility> {
        let decorators = python_decorator_texts(node, source);
        if decorators.is_empty() {
            return None;
        }
        let property_decorator = |decorator: &str| {
            decorator == "@property"
                || python_property_accessor(decorator).is_some()
        };
        let [decorator] = decorators.as_slice() else {
            return decorators
                .iter()
                .any(|decorator| property_decorator(decorator))
                .then_some(DocumentationVisibility::Unresolved);
        };
        if !property_decorator(decorator) {
            return None;
        }
        let Some((_, class)) = python_direct_class_body(node) else {
            return Some(DocumentationVisibility::Unresolved);
        };
        let relation_is_valid = self.getter_counts.get(name) == Some(&1)
            && (*decorator == "@property"
                || python_property_accessor(decorator)
                    .is_some_and(|(owner, _)| owner == name));
        if !relation_is_valid {
            return Some(DocumentationVisibility::Unresolved);
        }
        let class_is_public = class
            .child_by_field_name("name")
            .and_then(|item| item.utf8_text(source).ok())
            .is_some_and(|class_name| !class_name.starts_with('_'));
        Some(if class_is_public && !name.starts_with('_') {
            DocumentationVisibility::Public
        } else {
            DocumentationVisibility::Internal
        })
    }
}

/// 依次读取 Python 声明的装饰器原文
fn python_decorator_texts<'source>(
    node: Node<'_>,
    source: &'source [u8],
) -> Vec<&'source str> {
    let Some(wrapper) = node
        .parent()
        .filter(|parent| parent.kind() == "decorated_definition")
    else {
        return Vec::new();
    };
    let mut cursor = wrapper.walk();
    wrapper
        .named_children(&mut cursor)
        .filter(|child| child.kind() == "decorator")
        .filter_map(|child| child.utf8_text(source).ok())
        .map(str::trim)
        .collect()
}

/// 定位 Python 方法直接所属的类体和类
fn python_direct_class_body(node: Node<'_>) -> Option<(Node<'_>, Node<'_>)> {
    let item = node
        .parent()
        .filter(|parent| parent.kind() == "decorated_definition")
        .unwrap_or(node);
    let body = item.parent().filter(|parent| parent.kind() == "block")?;
    let class = body
        .parent()
        .filter(|parent| parent.kind() == "class_definition")?;
    Some((body, class))
}

/// 提取属性名和访问器种类
fn python_property_accessor(decorator: &str) -> Option<(&str, &str)> {
    let (owner, accessor) = decorator.strip_prefix('@')?.split_once('.')?;
    (!owner.is_empty()
        && owner
            .chars()
            .all(|character| character == '_' || character.is_alphanumeric())
        && matches!(accessor, "setter" | "getter" | "deleter"))
    .then_some((owner, accessor))
}

/// 识别 Python 双下划线协议方法
fn python_protocol_method(node: Node<'_>, source: &[u8]) -> bool {
    if node.kind() != "function_definition"
        || python_direct_class_body(node).is_none()
    {
        return false;
    }
    node.child_by_field_name("name")
        .and_then(|name| name.utf8_text(source).ok())
        .is_some_and(|name| {
            name.len() > 4 && name.starts_with("__") && name.ends_with("__")
        })
}

/// 识别带 `static` 或位于匿名命名空间的函数
fn native_family_callable_is_proven_internal(
    node: Node<'_>,
    source: &[u8],
) -> bool {
    let mut ancestor = Some(node);
    while let Some(current) = ancestor {
        if current.kind() == "namespace_definition"
            && current.child_by_field_name("name").is_none()
        {
            return true;
        }
        ancestor = current.parent();
    }
    let mut cursor = node.walk();
    node.named_children(&mut cursor).any(|specifier| {
        specifier.kind() == "storage_class_specifier"
            && specifier
                .utf8_text(source)
                .is_ok_and(|text| text.trim() == "static")
    })
}

/// 读取声明直接附带的原生文档
fn documentation_carrier(
    language: Language,
    node: Node<'_>,
    source: &[u8],
    rust_attribute: Option<&RustAttributeFacts>,
    comments: &mut Vec<usize>,
) -> Option<String> {
    match profile_law(language.key()).documentation.carrier {
        DocumentationCarrierLaw::PythonSuite => python_docstring(node, source),
        DocumentationCarrierLaw::RustOuter => {
            let attribute = rust_attribute?;
            comments.extend_from_slice(&attribute.comments);
            (!attribute.documentation.is_empty())
                .then(|| attribute.documentation.join("\n"))
        }
        DocumentationCarrierLaw::NativeAdjacent => {
            let node = node
                .parent()
                .filter(|parent| {
                    matches!(
                        node.kind(),
                        "struct_specifier"
                            | "union_specifier"
                            | "enum_specifier"
                            | "class_specifier"
                    ) && node.child_by_field_name("body").is_some()
                        && matches!(
                            parent.kind(),
                            "type_definition"
                                | "declaration"
                                | "field_declaration"
                        )
                        && parent.child_by_field_name("type") == Some(node)
                })
                .unwrap_or(node);
            let node = if language == Language::Cplusplus {
                cplusplus_template_declaration(node).unwrap_or(node)
            } else {
                node
            };
            preceding_controlled_block(node, source, comments)
        }
    }
}

/// 读取 Python 函数或类的文档字符串
fn python_docstring(node: Node<'_>, source: &[u8]) -> Option<String> {
    let string = python_suite_first_docstring(node, source)?;
    let text = string.utf8_text(source).ok()?;
    Some(text.to_owned())
}

/// 检查 Python 闭引号后的行尾空白
fn python_string_ends_physical_line(string: Node<'_>, source: &[u8]) -> bool {
    source
        .get(string.end_byte()..)
        .and_then(|tail| tail.split(|byte| *byte == b'\n').next())
        .is_some_and(|tail| tail.iter().all(u8::is_ascii_whitespace))
}

/// 识别 Python 模块文档字符串
fn python_module_docstring<'tree>(
    node: Node<'tree>,
    source: &[u8],
) -> Option<Node<'tree>> {
    if node.kind() != "module" {
        return None;
    }
    let expression = python_suite_first_expression(node)?;
    python_language_string_expression(expression, source).then_some(expression)
}

/// 识别首条语句中的三双引号文档字符串
fn python_suite_first_docstring<'tree>(
    node: Node<'tree>,
    source: &[u8],
) -> Option<Node<'tree>> {
    let expression = python_suite_first_expression(node)?;
    if expression.kind() != "string" {
        return None;
    }
    let text = expression.utf8_text(source).ok()?;
    let lines: Vec<_> = text.lines().collect();
    (lines.len() >= 3
        && lines.first().is_some_and(|line| line.trim() == "\"\"\"")
        && lines.last().is_some_and(|line| line.trim() == "\"\"\"")
        && python_string_ends_physical_line(expression, source))
    .then_some(expression)
}
/// 提取 Python 首条语句中的唯一表达式
fn python_suite_first_expression(node: Node<'_>) -> Option<Node<'_>> {
    let body = if node.kind() == "module" {
        node
    } else {
        node.child_by_field_name("body")?
    };
    let mut body_cursor = body.walk();
    let first = body
        .named_children(&mut body_cursor)
        .find(|child| child.kind() != "comment")?;
    if first.kind() != "expression_statement" {
        return None;
    }
    let mut expression_cursor = first.walk();
    let mut expressions = first.named_children(&mut expression_cursor);
    let expression = expressions.next()?;
    if expressions.next().is_some() {
        return None;
    }
    Some(expression)
}
/// 识别 Python 常量字符串表达式
fn python_language_string_expression(node: Node<'_>, source: &[u8]) -> bool {
    match node.kind() {
        "string" => python_string_literal_is_text(node, source),
        "concatenated_string" => {
            let mut cursor = node.walk();
            let children: Vec<_> = node.named_children(&mut cursor).collect();
            !children.is_empty()
                && children.iter().all(|child| {
                    child.kind() == "string"
                        && python_string_literal_is_text(*child, source)
                })
        }
        "parenthesized_expression" => {
            let mut cursor = node.walk();
            let mut children = node.named_children(&mut cursor);
            let Some(child) = children.next() else {
                return false;
            };
            children.next().is_none()
                && python_language_string_expression(child, source)
        }
        _ => false,
    }
}
/// 排除 Python 字节串和格式化字符串
fn python_string_literal_is_text(node: Node<'_>, source: &[u8]) -> bool {
    let Ok(text) = node.utf8_text(source) else {
        return false;
    };
    let prefix = text
        .trim_start()
        .chars()
        .take_while(|character| !matches!(character, '\'' | '"'))
        .collect::<String>()
        .to_ascii_lowercase();
    !prefix.contains(['b', 'f'])
}
/// 区分 Rust 外层块文档与多星号普通注释
fn rust_outer_block_documentation_opener_is_exact(text: &str) -> bool {
    text.strip_prefix("/**")
        .is_some_and(|body| !body.starts_with(['*', '/']))
}
/// 检查相邻语法节点间的空白
fn source_gap_is_whitespace(start: usize, end: usize, source: &[u8]) -> bool {
    source
        .get(start..end)
        .is_some_and(|gap| gap.iter().all(u8::is_ascii_whitespace))
}
/// 读取紧邻 C/C++ 声明的规范文档块
fn preceding_controlled_block(
    node: Node<'_>,
    source: &[u8],
    comments: &mut Vec<usize>,
) -> Option<String> {
    let candidate = node.prev_named_sibling()?;
    if candidate.kind() != "comment"
        || !source_gap_is_whitespace(
            candidate.end_byte(),
            node.start_byte(),
            source,
        )
    {
        return None;
    }
    let carrier = candidate.utf8_text(source).ok()?;
    let lines: Vec<_> = carrier.lines().collect();
    if lines.len() < 3
        || lines.first().is_none_or(|line| line.trim() != "/**")
        || lines.last().is_none_or(|line| line.trim() != "*/")
    {
        return None;
    }
    comments.push(candidate.start_byte());
    Some(carrier.to_owned())
}
