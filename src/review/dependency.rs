use super::{FindingState, Language};
use crate::authority::{
    CompiledAuthority, DependencyProfileLaw, RuleOperator, profile_law,
};
use crate::model::FactFamilyState;
use tree_sitter::Node;

#[derive(Clone, Debug)]
struct DependencyDeclaration {
    key: String,
    line: usize,
    column: usize,
    start_byte: usize,
    end_byte: usize,
    group_identity: u32,
    preceding_blank_lines: usize,
    wildcard: bool,
    python_modules: Vec<PythonDependencyModule>,
    rust_tree: Option<RustUseTree>,
    module_placement_invalid: bool,
}

/// Python 导入语句的来源模块及其位置
#[derive(Clone, Debug)]
struct PythonDependencyModule {
    key: String,
    line: usize,
    column: usize,
    future_directive: bool,
}

impl PythonDependencyModule {
    /// 确定 Python 导入模块的分类层级
    fn tier(&self, authority: &CompiledAuthority) -> Option<u8> {
        if self.future_directive {
            Some(0)
        } else {
            authority.python_dependency_tier(&self.key)
        }
    }
}

/// 保留源码位置和未知成员的 Rust 导入树
#[derive(Clone, Debug)]
struct RustUseTree {
    path: Vec<String>,
    tail: RustUseTail,
    line: usize,
    column: usize,
}

/// Rust 导入路径末尾的绑定、通配符或列表
#[derive(Clone, Debug)]
enum RustUseTail {
    Name(String),
    Wildcard,
    List(Vec<Option<RustUseTree>>),
}

impl RustUseTree {
    /// 检查 Rust 导入树的成员完整性
    fn is_complete(&self) -> bool {
        match &self.tail {
            RustUseTail::List(members) => members
                .iter()
                .all(|member| member.as_ref().is_some_and(Self::is_complete)),
            _ => true,
        }
    }
}

#[derive(Debug)]
pub(super) struct DependencyFacts {
    declarations: Vec<DependencyDeclaration>,
}

#[derive(Clone, Copy)]
enum CplusplusModuleNode<'tree> {
    GlobalFragment,
    ModuleDeclaration,
    Import(Node<'tree>),
    Other,
}

/// 提取依赖声明的分组、位置和空行数
pub(super) fn observe_dependencies(
    language: Language,
    root: Node<'_>,
    source: &[u8],
) -> DependencyFacts {
    let mut declarations = Vec::new();
    match language {
        Language::Python | Language::Rust => {
            let mut next_group = 0;
            collect_dependency_groups(
                language,
                root,
                source,
                &mut next_group,
                &mut declarations,
            );
        }
        Language::ProceduralSource | Language::Cplusplus => {
            collect_native_dependency_declarations(
                language,
                root,
                source,
                &mut declarations,
            );
        }
    }
    if language == Language::Cplusplus {
        collect_cplusplus_module_declarations(root, source, &mut declarations);
    }
    for index in 1..declarations.len() {
        if declarations[index - 1].group_identity
            == declarations[index].group_identity
        {
            declarations[index].preceding_blank_lines = blank_lines_between(
                source,
                declarations[index - 1].end_byte,
                declarations[index].start_byte,
            );
        }
    }
    DependencyFacts { declarations }
}

/// 划分同一作用域内的连续导入组
fn collect_dependency_groups(
    language: Language,
    scope: Node<'_>,
    source: &[u8],
    next_group: &mut u32,
    output: &mut Vec<DependencyDeclaration>,
) {
    let mut current_group = None;
    let mut cursor = scope.walk();
    for child in scope.named_children(&mut cursor) {
        if language == Language::Python
            && child.kind() == "future_import_statement"
        {
            current_group = None;
            let group = *next_group;
            *next_group += 1;
            push_dependency_declaration(
                language, child, source, group, output,
            );
            continue;
        }
        let is_import = match language {
            Language::Python => matches!(
                child.kind(),
                "import_statement" | "import_from_statement"
            ),
            Language::Rust => child.kind() == "use_declaration",
            _ => false,
        };
        if is_import {
            let group = *current_group.get_or_insert_with(|| {
                let group = *next_group;
                *next_group += 1;
                group
            });
            push_dependency_declaration(
                language, child, source, group, output,
            );
            continue;
        }
        current_group = None;
        collect_dependency_groups(language, child, source, next_group, output);
    }
}

/// 收集 C/C++ 头文件包含语句
fn collect_native_dependency_declarations(
    language: Language,
    node: Node<'_>,
    source: &[u8],
    output: &mut Vec<DependencyDeclaration>,
) {
    if node.kind() == "preproc_include" {
        push_dependency_declaration(language, node, source, 0, output);
        return;
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        collect_native_dependency_declarations(
            language, child, source, output,
        );
    }
}

/// 各预处理分支共有的 C++ 模块导入位置状态
#[derive(Clone, Copy, Default)]
struct CplusplusModulePosition {
    ordinary_declaration_seen: bool,
    placement_invalid: bool,
}

impl CplusplusModulePosition {
    /// 更新 C++ 模块导入的位置状态
    fn observe(
        &mut self,
        node: Node<'_>,
        source: &[u8],
        output: &mut Vec<DependencyDeclaration>,
    ) {
        match cplusplus_module_node(node) {
            CplusplusModuleNode::GlobalFragment => {
                self.placement_invalid = true;
            }
            CplusplusModuleNode::ModuleDeclaration => {
                self.placement_invalid = self.ordinary_declaration_seen;
            }
            CplusplusModuleNode::Import(import) => {
                push_cplusplus_module_import(
                    import,
                    source,
                    self.placement_invalid,
                    output,
                );
            }
            CplusplusModuleNode::Other
                if matches!(node.kind(), "preproc_if" | "preproc_ifdef") =>
            {
                *self = self.observe_branch(node, source, output);
            }
            CplusplusModuleNode::Other
                if node.kind() == "comment"
                    || node.kind().starts_with("preproc_") => {}
            CplusplusModuleNode::Other => {
                collect_nested_cplusplus_imports(node, source, output);
                self.ordinary_declaration_seen = true;
                self.placement_invalid = true;
            }
        }
    }

    /// 合并各预处理分支共有的位置证据
    fn observe_branch(
        self,
        node: Node<'_>,
        source: &[u8],
        output: &mut Vec<DependencyDeclaration>,
    ) -> Self {
        let mut branch = self;
        let condition = node.child_by_field_name("condition");
        let name = node.child_by_field_name("name");
        let alternative = node.child_by_field_name("alternative");
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if Some(child) != condition
                && Some(child) != name
                && Some(child) != alternative
            {
                branch.observe(child, source, output);
            }
        }
        if node.kind() == "preproc_else" {
            return branch;
        }
        // 缺少 `else` 时保留条件不成立的路径
        let other = alternative.map_or(self, |alternative| {
            self.observe_branch(alternative, source, output)
        });
        Self {
            ordinary_declaration_seen: branch.ordinary_declaration_seen
                && other.ordinary_declaration_seen,
            placement_invalid: branch.placement_invalid
                && other.placement_invalid,
        }
    }
}

/// 收集 C++ 模块导入并检查位置
fn collect_cplusplus_module_declarations(
    root: Node<'_>,
    source: &[u8],
    output: &mut Vec<DependencyDeclaration>,
) {
    let mut position = CplusplusModulePosition::default();
    let mut cursor = root.walk();
    for child in root.named_children(&mut cursor) {
        position.observe(child, source, output);
    }
}
/// 区分 C++ 模块声明、导入和其他节点
fn cplusplus_module_node(node: Node<'_>) -> CplusplusModuleNode<'_> {
    match node.kind() {
        "global_module_fragment_declaration" => {
            CplusplusModuleNode::GlobalFragment
        }
        "module_declaration" => CplusplusModuleNode::ModuleDeclaration,
        "import_declaration" => CplusplusModuleNode::Import(node),
        "export_declaration" => {
            let mut cursor = node.walk();
            let Some(child) = node
                .named_children(&mut cursor)
                .find(|child| child.kind() != "comment")
            else {
                return CplusplusModuleNode::Other;
            };
            match child.kind() {
                "module_declaration" => CplusplusModuleNode::ModuleDeclaration,
                "import_declaration" => CplusplusModuleNode::Import(child),
                _ => CplusplusModuleNode::Other,
            }
        }
        _ => CplusplusModuleNode::Other,
    }
}

/// 收集 C++ 局部作用域中的模块导入
fn collect_nested_cplusplus_imports(
    node: Node<'_>,
    source: &[u8],
    output: &mut Vec<DependencyDeclaration>,
) {
    if node.kind() == "import_declaration" {
        push_cplusplus_module_import(node, source, true, output);
        return;
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        collect_nested_cplusplus_imports(child, source, output);
    }
}
/// 记录 C++ 模块导入及位置检查结果
fn push_cplusplus_module_import(
    node: Node<'_>,
    source: &[u8],
    placement_invalid: bool,
    output: &mut Vec<DependencyDeclaration>,
) {
    push_dependency_declaration(Language::Cplusplus, node, source, 0, output);
    output
        .last_mut()
        .expect("import was just recorded")
        .module_placement_invalid = placement_invalid;
}

/// 记录依赖声明的内容、位置和分组
fn push_dependency_declaration(
    language: Language,
    node: Node<'_>,
    source: &[u8],
    group_identity: u32,
    output: &mut Vec<DependencyDeclaration>,
) {
    let key = dependency_key(language, node, source).unwrap_or_default();
    let point = node.start_position();
    let rust_tree = (language == Language::Rust)
        .then(|| {
            node.child_by_field_name("argument")
                .and_then(|argument| observe_rust_use_tree(argument, source))
        })
        .flatten();
    output.push(DependencyDeclaration {
        key,
        line: point.row + 1,
        column: point.column + 1,
        start_byte: node.start_byte(),
        end_byte: node.end_byte(),
        group_identity,
        preceding_blank_lines: 0,
        wildcard: dependency_node_has_token(node, "*"),
        python_modules: if language == Language::Python {
            observe_python_dependency_modules(node, source)
        } else {
            Vec::new()
        },
        rust_tree,
        module_placement_invalid: false,
    });
}

/// 提取 Python 导入语句中的各个来源模块
fn observe_python_dependency_modules(
    node: Node<'_>,
    source: &[u8],
) -> Vec<PythonDependencyModule> {
    if matches!(
        node.kind(),
        "import_from_statement" | "future_import_statement"
    ) {
        let point = node.start_position();
        return vec![PythonDependencyModule {
            key: if node.kind() == "future_import_statement" {
                "__future__".to_owned()
            } else {
                dependency_key(Language::Python, node, source)
                    .unwrap_or_default()
            },
            line: point.row + 1,
            column: point.column + 1,
            future_directive: node.kind() == "future_import_statement",
        }];
    }
    let mut cursor = node.walk();
    node.children_by_field_name("name", &mut cursor)
        .map(|name| {
            let module = name.child_by_field_name("name").unwrap_or(name);
            let point = module.start_position();
            PythonDependencyModule {
                key: python_dependency_path(module, source)
                    .unwrap_or_default(),
                line: point.row + 1,
                column: point.column + 1,
                future_directive: false,
            }
        })
        .collect()
}

/// 解析含未知成员的 Rust 导入树
fn observe_rust_use_tree(
    node: Node<'_>,
    source: &[u8],
) -> Option<RustUseTree> {
    let point = node.start_position();
    let mut tree = RustUseTree {
        path: Vec::new(),
        tail: RustUseTail::Name(String::new()),
        line: point.row + 1,
        column: point.column + 1,
    };
    match node.kind() {
        "use_list" => {
            let mut cursor = node.walk();
            tree.tail = RustUseTail::List(
                node.named_children(&mut cursor)
                    .filter(|child| {
                        !["line_comment", "block_comment"]
                            .contains(&child.kind())
                    })
                    .map(|child| observe_rust_use_tree(child, source))
                    .collect(),
            );
        }
        "scoped_identifier" | "scoped_use_list" => {
            tree.path = match node.child_by_field_name("path") {
                Some(path) => observe_rust_use_tree(path, source)?.path,
                None => vec![String::new()],
            };
            let child = node
                .child_by_field_name("name")
                .or_else(|| node.child_by_field_name("list"))?;
            let child = observe_rust_use_tree(child, source)?;
            tree.path.extend(child.path);
            tree.tail = child.tail;
        }
        "use_as_clause" => {
            tree.path = observe_rust_use_tree(
                node.child_by_field_name("path")?,
                source,
            )?
            .path;
            let alias = node.child_by_field_name("alias")?;
            if alias.kind() != "identifier" {
                return None;
            }
            let alias = alias.utf8_text(source).ok()?;
            tree.tail =
                RustUseTail::Name(alias.trim_start_matches("r#").to_owned());
        }
        "use_wildcard" => {
            tree.tail = RustUseTail::Wildcard;
            let mut cursor = node.walk();
            let path = node.named_children(&mut cursor).find(|child| {
                !matches!(child.kind(), "line_comment" | "block_comment")
            });
            if let Some(path) = path {
                tree.path = observe_rust_use_tree(path, source)?.path;
            }
        }
        "identifier" | "self" | "super" | "crate" => {
            let name = node.utf8_text(source).ok()?;
            tree.path.push(name.trim_start_matches("r#").to_owned());
        }
        _ => return None,
    }
    Some(tree)
}

/// 查找依赖声明中的指定语法词元
fn dependency_node_has_token(node: Node<'_>, token: &str) -> bool {
    if node.kind() == token {
        return true;
    }
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .any(|child| dependency_node_has_token(child, token))
}

/// 提取依赖声明的排序键
fn dependency_key(
    language: Language,
    node: Node<'_>,
    source: &[u8],
) -> Option<String> {
    if language == Language::Python && node.kind() == "future_import_statement"
    {
        return Some("__future__".to_owned());
    }
    let key = match language {
        Language::Python if node.kind() == "import_from_statement" => {
            node.child_by_field_name("module_name")
        }
        Language::Python => node
            .child_by_field_name("name")
            .map(|name| name.child_by_field_name("name").unwrap_or(name)),
        Language::Rust => node.child_by_field_name("argument"),
        Language::ProceduralSource | Language::Cplusplus => Some(node),
    }?;
    if language == Language::Python {
        return python_dependency_path(key, source);
    }
    key.utf8_text(source)
        .ok()
        .map(|text| text.trim().to_owned())
}

/// 重建 Python 导入的模块路径
fn python_dependency_path(node: Node<'_>, source: &[u8]) -> Option<String> {
    match node.kind() {
        "identifier" | "." => node.utf8_text(source).ok().map(str::to_owned),
        "dotted_name" | "relative_import" | "import_prefix" => {
            let mut cursor = node.walk();
            node.children(&mut cursor)
                .map(|child| python_dependency_path(child, source))
                .collect::<Option<Vec<_>>>()
                .map(|parts| parts.concat())
        }
        "line_continuation" | "comment" => Some(String::new()),
        _ => None,
    }
}

/// 统计相邻声明间的空行数
fn blank_lines_between(
    source: &[u8],
    end_byte: usize,
    start_byte: usize,
) -> usize {
    source.get(end_byte..start_byte).map_or(0, |gap| {
        gap.iter()
            .filter(|byte| **byte == b'\n')
            .count()
            .saturating_sub(1)
    })
}

impl FindingState {
    /// 记录依赖声明的问题及位置
    fn dependency(
        &mut self,
        operator: RuleOperator,
        declaration: &DependencyDeclaration,
    ) {
        self.push(
            operator,
            declaration.line,
            declaration.column,
            &declaration.key,
            &format!(
                "observed direct dependency declaration {}",
                declaration.key
            ),
        );
    }
}

/// 检查依赖声明并记录缺失事实
pub(super) fn judge_dependencies(
    authority: &CompiledAuthority,
    language: Language,
    facts: &DependencyFacts,
    findings: &mut FindingState,
) -> FactFamilyState {
    let declarations = &facts.declarations;
    let law = &profile_law(language.key()).dependency;
    for declaration in declarations {
        if declaration.wildcard
            && matches!(
                law,
                DependencyProfileLaw::Python { .. }
                    | DependencyProfileLaw::Rust { .. }
            )
        {
            findings.dependency(RuleOperator::DependencyWildcard, declaration);
        }
        if declaration.module_placement_invalid
            && matches!(law, DependencyProfileLaw::Cplusplus { .. })
        {
            findings.dependency(
                RuleOperator::DependencyModulePlacement,
                declaration,
            );
        }
    }
    let blocked = match law {
        DependencyProfileLaw::Python {
            mixed_class_blocked,
            classification_blocked,
            ..
        } => {
            let mut reasons = Vec::new();
            for declaration in declarations {
                let mut known_tier = None;
                let mut mixed = false;
                for module in &declaration.python_modules {
                    if let Some(tier) = module.tier(authority) {
                        mixed |= known_tier.is_some_and(|known| known != tier);
                        known_tier = Some(tier);
                    } else {
                        reasons.push(format!(
                            "{} at {}:{}: {}",
                            classification_blocked,
                            module.line,
                            module.column,
                            module.key
                        ));
                    }
                }
                if mixed {
                    reasons.push(format!(
                        "{} at {}:{}",
                        mixed_class_blocked,
                        declaration.line,
                        declaration.column
                    ));
                }
            }
            (!reasons.is_empty()).then(|| reasons.join("; "))
        }
        DependencyProfileLaw::Rust {
            unknown_use_blocked,
            ..
        } => {
            let reasons: Vec<_> = declarations
                .iter()
                .filter(|item| {
                    item.rust_tree
                        .as_ref()
                        .is_none_or(|tree| !tree.is_complete())
                })
                .map(|item| {
                    format!(
                        "{} at {}:{}: {}",
                        unknown_use_blocked, item.line, item.column, item.key
                    )
                })
                .collect();
            (!reasons.is_empty()).then(|| reasons.join("; "))
        }
        DependencyProfileLaw::Procedural {
            unavailable_blocked,
        }
        | DependencyProfileLaw::Cplusplus {
            unavailable_blocked,
            ..
        } => {
            let mut positions: Vec<_> = declarations
                .iter()
                .map(|item| (item.line, item.column))
                .collect();
            positions.sort_unstable();
            (!positions.is_empty()).then(|| {
                let positions: Vec<_> = positions
                    .iter()
                    .map(|(line, column)| format!("{line}:{column}"))
                    .collect();
                format!("{} at {}", unavailable_blocked, positions.join(", "))
            })
        }
    };
    if authority.dependency_reorder_safe(law) {
        check_dependency_order(authority, law, declarations, findings);
    }
    blocked.map_or_else(
        || FactFamilyState::Complete(declarations.len() as u32),
        FactFamilyState::Blocked,
    )
}

/// 检查可重排依赖组的顺序和空行
fn check_dependency_order(
    authority: &CompiledAuthority,
    law: &DependencyProfileLaw,
    declarations: &[DependencyDeclaration],
    findings: &mut FindingState,
) {
    for declaration in declarations {
        for pair in declaration.python_modules.windows(2) {
            let left = &pair[0];
            let right = &pair[1];
            let (Some(left_tier), Some(right_tier)) =
                (left.tier(authority), right.tier(authority))
            else {
                continue;
            };
            if left_tier > right_tier
                || (left_tier == right_tier && left.key > right.key)
            {
                findings.push(
                    RuleOperator::DependencyOrder,
                    right.line,
                    right.column,
                    &right.key,
                    &format!(
                        "observed out-of-order Python import member {}",
                        right.key
                    ),
                );
            }
        }
    }
    for tree in declarations
        .iter()
        .filter_map(|item| item.rust_tree.as_ref())
    {
        check_rust_use_members(tree, findings);
    }
    for pair in declarations.windows(2) {
        let left = &pair[0];
        let right = &pair[1];
        if left.group_identity != right.group_identity {
            continue;
        }
        let (out_of_order, blank_lines) = match law {
            DependencyProfileLaw::Python {
                within_tier_blank_lines,
                cross_tier_blank_lines,
                ..
            } => {
                let (Some(left_module), Some(right_module)) =
                    (left.python_modules.last(), right.python_modules.first())
                else {
                    continue;
                };
                let (Some(left_tier), Some(right_tier)) = (
                    left_module.tier(authority),
                    right_module.tier(authority),
                ) else {
                    continue;
                };
                let order = left_tier > right_tier
                    || (left_tier == right_tier
                        && left_module.key > right_module.key);
                let spacing_known =
                    left.python_modules.iter().all(|module| {
                        module.tier(authority) == Some(left_tier)
                    }) && right.python_modules.iter().all(|module| {
                        module.tier(authority) == Some(right_tier)
                    });
                if !spacing_known {
                    if order {
                        findings
                            .dependency(RuleOperator::DependencyOrder, right);
                    }
                    continue;
                }
                let spacing = if left_tier == right_tier {
                    *within_tier_blank_lines
                } else {
                    *cross_tier_blank_lines
                };
                (order, spacing)
            }
            DependencyProfileLaw::Rust {
                within_group_blank_lines,
                ..
            } => {
                let (Some(left), Some(right)) =
                    (&left.rust_tree, &right.rust_tree)
                else {
                    continue;
                };
                if !left.is_complete() || !right.is_complete() {
                    continue;
                }
                (
                    compare_rust_use_trees(left, right).is_gt(),
                    *within_group_blank_lines,
                )
            }
            _ => continue,
        };
        if out_of_order || right.preceding_blank_lines != blank_lines {
            findings.dependency(RuleOperator::DependencyOrder, right);
        }
    }
}

/// 定位 Rust 导入列表中逆序的后一项
fn check_rust_use_members(tree: &RustUseTree, findings: &mut FindingState) {
    let RustUseTail::List(members) = &tree.tail else {
        return;
    };
    for pair in members.windows(2) {
        let (Some(left), Some(right)) = (&pair[0], &pair[1]) else {
            continue;
        };
        if left.is_complete()
            && right.is_complete()
            && compare_rust_use_trees(left, right).is_gt()
        {
            let key = right.path.join("::");
            findings.push(
                RuleOperator::DependencyOrder,
                right.line,
                right.column,
                &key,
                &format!("observed out-of-order Rust use-list member {key}"),
            );
        }
    }
    for member in members.iter().flatten() {
        check_rust_use_members(member, findings);
    }
}

/// 比较两棵完整的 Rust 导入树
fn compare_rust_use_trees(
    left: &RustUseTree,
    right: &RustUseTree,
) -> std::cmp::Ordering {
    for (left, right) in left.path.iter().zip(&right.path) {
        let order = rust_dependency_compare(left, right);
        if !order.is_eq() {
            return order;
        }
    }
    let common = left.path.len().min(right.path.len());
    let rank = |tree: &RustUseTree| {
        if tree.path.len() > common {
            return 1;
        }
        match tree.tail {
            RustUseTail::Name(_) => 0,
            RustUseTail::Wildcard => 2,
            RustUseTail::List(_) => 3,
        }
    };
    let order = rank(left).cmp(&rank(right));
    if !order.is_eq() {
        return order;
    }
    if let (RustUseTail::Name(left), RustUseTail::Name(right)) =
        (&left.tail, &right.tail)
    {
        return version_compare(left, right).then_with(|| left.cmp(right));
    }
    if let (RustUseTail::List(left), RustUseTail::List(right)) =
        (&left.tail, &right.tail)
    {
        for (left, right) in left.iter().zip(right) {
            let left = left
                .as_ref()
                .expect("only complete Rust use trees are compared");
            let right = right
                .as_ref()
                .expect("only complete Rust use trees are compared");
            let order = compare_rust_use_trees(left, right);
            if !order.is_eq() {
                return order;
            }
        }
        return left.len().cmp(&right.len());
    }
    std::cmp::Ordering::Equal
}

/// 比较 Rust 导入路径的来源和数字段
fn rust_dependency_compare(left: &str, right: &str) -> std::cmp::Ordering {
    let rank = |segment: &str| match segment {
        "self" => 0,
        "super" => 1,
        "crate" => 2,
        _ => 3,
    };
    rank(left)
        .cmp(&rank(right))
        .then_with(|| version_compare(left, right))
        .then_with(|| left.cmp(right))
}

/// 逐段比较文本中的字符和数字
fn version_compare(mut left: &str, mut right: &str) -> std::cmp::Ordering {
    while let (Some(first), Some(second)) =
        (left.chars().next(), right.chars().next())
    {
        let (left_end, right_end, order) = if first.is_ascii_digit()
            && second.is_ascii_digit()
        {
            let left_end = left.bytes().take_while(u8::is_ascii_digit).count();
            let right_end =
                right.bytes().take_while(u8::is_ascii_digit).count();
            let left_number = left[..left_end].trim_start_matches('0');
            let right_number = right[..right_end].trim_start_matches('0');
            let order = left_number
                .len()
                .cmp(&right_number.len())
                .then_with(|| left_number.cmp(right_number));
            (left_end, right_end, order)
        } else {
            (first.len_utf8(), second.len_utf8(), first.cmp(&second))
        };
        if !order.is_eq() {
            return order;
        }
        left = &left[left_end..];
        right = &right[right_end..];
    }
    left.len().cmp(&right.len())
}
