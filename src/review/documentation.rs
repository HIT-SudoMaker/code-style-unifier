use super::narrative::{
    DocumentationLine, NarrativePunctuation, documentation_lines,
    narrative_punctuation, rust_markdown_line_is_indented_code,
};
use super::{Callable, DocumentationVisibility, FindingState, Language};
use crate::authority::{
    CompiledAuthority, DocumentationRole, ReturnShape, RuleOperator,
    narrative_law, profile_law,
};
use crate::model::FactFamilyState;
use std::collections::{BTreeMap, BTreeSet};

/// 核对文档主体并汇总未决归属
pub(super) fn judge_documentation(
    authority: &CompiledAuthority,
    callables: &mut [Callable],
    python_module_docstring: Option<(usize, usize)>,
    findings: &mut FindingState,
) -> FactFamilyState {
    resolve_native_public_visibility(authority, &findings.path, callables);
    reject_ambiguous_public_callable_identities(callables);
    if let Some((line, column)) = python_module_docstring {
        findings.push(
            RuleOperator::DocumentationCarrier,
            line,
            column,
            "<module>",
            concat!(
                "observed a suite-first constant string expression at ",
                "Python module scope"
            ),
        );
    }
    let mut subjects = Vec::new();
    for callable in callables.iter() {
        let categories = missing_categories(callable);
        if !categories.is_empty() {
            subjects.push(format!(
                "{}@{}:{}[{}]",
                callable.name,
                callable.line,
                callable.column,
                categories.join(",")
            ));
        }
        let attached = || {
            format!("observed attached documentation for {}", callable.name)
        };
        let mut report = |operator, observation: &str| {
            findings.push(
                operator,
                callable.line,
                callable.column,
                &callable.name,
                observation,
            );
        };
        if callable.carrier_unresolved {
            continue;
        }
        let Some(carrier) = &callable.carrier else {
            report(
                RuleOperator::DocumentationCarrier,
                concat!(
                    "the declaration has no directly attached ",
                    "profile-recognized carrier"
                ),
            );
            continue;
        };
        let documented_lines = documentation_lines(callable.language, carrier);
        let profile = profile_law(callable.language.key());
        // 同一文档主体的句号和圆括号问题各最多报告一次
        let mut observed = NarrativePunctuation::default();
        for line in documented_lines.iter().filter(|line| !line.is_code) {
            let current = narrative_punctuation(line.text);
            observed.punctuation |= current.punctuation;
            observed.parenthesized |= current.parenthesized;
            if observed.punctuation && observed.parenthesized {
                break;
            }
        }
        if observed.punctuation {
            report(RuleOperator::DocumentationTerminator, &attached());
        }
        if observed.parenthesized {
            report(RuleOperator::DocumentationParenthesized, &attached());
        }
        let summary = profile.documentation_summary(
            documented_lines.iter().map(|line| line.text),
        );
        if summary.is_none_or(|line| {
            profile.is_documentation_heading(line)
                || documented_lines
                    .iter()
                    .find(|item| !item.text.is_empty())
                    .is_some_and(|item| item.is_code)
                || !contains_chinese_phrase(line)
        }) {
            report(RuleOperator::DocumentationSummary, &attached());
            continue;
        }
        let has_public_contract = callable.named
            && callable.visibility == DocumentationVisibility::Public;
        if !has_public_contract && callable.language != Language::Rust {
            continue;
        }
        // 从同一份非代码标题核对章节顺序和安全说明
        let headings: Vec<_> = documented_lines
            .iter()
            .enumerate()
            .filter(|(_, line)| {
                !line.is_code && profile.is_documentation_heading(line.text)
            })
            .map(|(index, _)| index)
            .collect();
        let forbidden_safety = callable.language == Language::Rust
            && callable.named
            && !callable.requires_safety
            && headings
                .iter()
                .any(|&index| documented_lines[index].text == "# Safety");
        if forbidden_safety {
            report(
                RuleOperator::DocumentationPublicContract,
                "observed a Safety section on a safe Rust callable",
            );
        } else if has_public_contract
            && categories.is_empty()
            && let Err(defect) = public_contract_is_complete(
                callable,
                &documented_lines,
                &headings,
            )
        {
            report(
                RuleOperator::DocumentationPublicContract,
                &defect.observation(&callable.name),
            );
        }
        if callable.requires_safety
            && !rust_safety_contract_is_complete(&documented_lines, &headings)
        {
            report(RuleOperator::DocumentationSafety, &attached());
        }
    }
    if subjects.is_empty() {
        return FactFamilyState::Complete(
            callables.len() as u32
                + u32::from(python_module_docstring.is_some()),
        );
    }
    subjects.sort();
    subjects.dedup();
    FactFamilyState::Blocked(format!(
        "unresolved callable documentation facts: {}",
        subjects.join("; ")
    ))
}

/// 核对 C/C++ 函数的公开归属登记
fn resolve_native_public_visibility(
    authority: &CompiledAuthority,
    path: &str,
    callables: &mut [Callable],
) {
    let Some(public_names) = authority.public_names(path) else {
        return;
    };
    for callable in callables {
        if matches!(
            callable.language,
            Language::ProceduralSource | Language::Cplusplus
        ) {
            if public_names.contains(&callable.name) {
                callable.visibility = DocumentationVisibility::Public;
            } else if callable.visibility
                == DocumentationVisibility::Unresolved
            {
                callable.visibility = DocumentationVisibility::Internal;
            }
        }
    }
}

/// 标记归属不明的 C/C++ 同名公开函数
///
/// 类名与构造函数名相同不构成歧义
fn reject_ambiguous_public_callable_identities(callables: &mut [Callable]) {
    let mut counts = BTreeMap::new();
    for callable in callables.iter() {
        if callable.named
            && matches!(
                callable.language,
                Language::ProceduralSource | Language::Cplusplus
            )
            && callable.visibility == DocumentationVisibility::Public
        {
            *counts.entry(callable.name.clone()).or_insert(0_u32) += 1;
        }
    }
    for callable in callables {
        if callable.named
            && matches!(
                callable.language,
                Language::ProceduralSource | Language::Cplusplus
            )
            && counts.get(&callable.name).is_some_and(|count| *count > 1)
        {
            callable.visibility = DocumentationVisibility::Unresolved;
        }
    }
}

/// 汇总文档检查缺少的声明事实
fn missing_categories(callable: &Callable) -> Vec<&'static str> {
    let mut categories = Vec::new();
    if callable.visibility == DocumentationVisibility::IdentityUnresolved {
        categories.push("identity");
    } else if callable.visibility == DocumentationVisibility::Unresolved {
        categories.push("tier");
    }
    if callable.carrier_unresolved {
        categories.push("carrier");
    }
    if callable.named && callable.visibility == DocumentationVisibility::Public
    {
        if !callable.parameters_complete {
            categories.push("parameters");
        }
        if !callable.template_parameters_complete {
            categories.push("template");
        }
        if callable.return_shape == ReturnShape::Unknown
            && profile_law(callable.language.key())
                .return_surface
                .unknown_blocks_documentation
        {
            categories.push("return");
        }
    }
    categories
}

/// 检查连续中文字符
fn contains_chinese_phrase(text: &str) -> bool {
    let mut consecutive = 0_u8;
    let law = narrative_law();
    for character in text.chars() {
        if law.is_cjk(character) {
            consecutive += 1;
            if consecutive >= law.minimum_cjk_run {
                return true;
            }
        } else {
            consecutive = 0;
        }
    }
    false
}
/// 公开文档与声明不符的原因
enum PublicContractDefect {
    /// 摘要后的空行数有误
    Narrative,
    /// 标题缺失、重复、失序或无法归属
    RoleOrder,
    /// 章节内容与声明不符
    RoleContent { role: &'static str },
    /// 字段分隔符或填充有误
    Delimiter { role: &'static str },
    /// 字段名或描述的起始列有误
    Alignment { role: &'static str },
}

impl PublicContractDefect {
    /// 说明公开文档的具体缺陷
    fn observation(&self, subject: &str) -> String {
        match self {
            Self::Narrative => format!(
                "observed documentation for {subject} without the mandatory blank line after Summary"
            ),
            Self::RoleOrder => format!(
                "observed controlled headings for {subject} that are duplicated, out of profile order, or unaccounted"
            ),
            Self::RoleContent { role } => format!(
                "observed {role} content for {subject} that does not close against the declared signature"
            ),
            Self::Delimiter { role } => format!(
                "observed {role} structured fields for {subject} whose delimiter or padding violates the profile grammar"
            ),
            Self::Alignment { role } => format!(
                "observed {role} structured fields for {subject} that do not share the canonical identity and description columns"
            ),
        }
    }
}

/// 结构化字段的名称、填充和描述
struct StructuredField<'text> {
    identity: &'text str,
    padding: &'text str,
    description: &'text str,
}

/// 核对字段名、分隔符和描述起始列
fn structured_field_defect(
    callable: &Callable,
    role: DocumentationRole,
    role_label: &'static str,
    content: &[&DocumentationLine<'_>],
    empty_role: &str,
) -> Option<PublicContractDefect> {
    let law = &profile_law(callable.language.key()).documentation.fields;
    if !law.roles.contains(&role)
        || content.len() == 1 && content[0].text == empty_role
    {
        return None;
    }
    if content
        .windows(2)
        .any(|pair| pair[0].left_padding != pair[1].left_padding)
    {
        return Some(PublicContractDefect::Alignment { role: role_label });
    }
    let delimiter_defect =
        || PublicContractDefect::Delimiter { role: role_label };
    let mut fields = Vec::with_capacity(content.len());
    for line in content {
        let Some((entry, delimiter_index)) =
            line.text.strip_prefix(law.prefix).and_then(|entry| {
                entry.find(law.delimiter).map(|index| (entry, index))
            })
        else {
            return Some(delimiter_defect());
        };
        let identity = &entry[..delimiter_index];
        let tail = &entry[delimiter_index + law.delimiter.len_utf8()..];
        let padding_end = tail
            .find(|character: char| !character.is_whitespace())
            .unwrap_or(tail.len());
        let field = StructuredField {
            identity,
            padding: &tail[..padding_end],
            description: &tail[padding_end..],
        };
        if law.exact_identity
            && (field.identity.is_empty()
                || field.identity.trim() != field.identity)
            || field.padding.is_empty()
            || !field
                .padding
                .chars()
                .all(|character| character == law.padding)
            || law.require_description && field.description.is_empty()
        {
            return Some(delimiter_defect());
        }
        if !contains_chinese_phrase(field.description) {
            return Some(PublicContractDefect::RoleContent {
                role: role_label,
            });
        }
        fields.push(field);
    }
    let expected_names: &[String] = match role {
        DocumentationRole::TemplateParameters => &callable.template_parameters,
        DocumentationRole::Arguments => &callable.parameters,
        _ => &[],
    };
    if !expected_names.is_empty() {
        let observed: BTreeSet<_> =
            fields.iter().map(|field| field.identity).collect();
        if fields.len() != expected_names.len()
            || observed.len() != expected_names.len()
            || expected_names
                .iter()
                .any(|name| !observed.contains(name.as_str()))
        {
            return Some(PublicContractDefect::RoleContent {
                role: role_label,
            });
        }
    }
    let target_width = fields
        .iter()
        .map(|field| field.identity.chars().count())
        .max()?
        + law.alignment_gap;
    fields.into_iter().find_map(|field| {
        let expected = target_width - field.identity.chars().count();
        let observed = field.padding.chars().count();
        (expected != observed)
            .then_some(PublicContractDefect::Alignment { role: role_label })
    })
}

/// 检查公开文档的标题、布局和字段
fn public_contract_is_complete(
    callable: &Callable,
    lines: &[DocumentationLine<'_>],
    headings: &[usize],
) -> Result<(), PublicContractDefect> {
    let profile = profile_law(callable.language.key());
    let contract = &profile.documentation;
    // 可选标题也须遵守规定顺序
    let required = |heading: &&crate::authority::HeadingLaw| match heading.1 {
        DocumentationRole::Arguments
        | DocumentationRole::Returns
        | DocumentationRole::Failures => true,
        DocumentationRole::TemplateParameters => {
            callable.requires_template_parameters
        }
        DocumentationRole::Effect => callable.requires_effect,
        DocumentationRole::Panics | DocumentationRole::Safety => {
            (heading.1 == DocumentationRole::Panics
                || callable.requires_safety)
                && headings.iter().any(|&index| lines[index].text == heading.0)
        }
        DocumentationRole::Ownership => false,
    };
    let empty_role = contract.empty_role;
    let expected = contract.headings.iter().filter(required);
    if !expected
        .clone()
        .map(|heading| heading.0)
        .eq(headings.iter().map(|&index| lines[index].text))
    {
        return Err(PublicContractDefect::RoleOrder);
    }
    let Some(summary) = lines.iter().position(|line| !line.text.is_empty())
    else {
        return Err(PublicContractDefect::RoleContent { role: "Summary" });
    };
    let gap = narrative_law().blank_lines_after_summary;
    let observed_gap = lines[summary + 1..]
        .iter()
        .take_while(|line| line.text.is_empty())
        .count();
    if observed_gap != gap {
        return Err(PublicContractDefect::Narrative);
    }
    for (position, (&start, heading)) in
        headings.iter().zip(expected).enumerate()
    {
        let (label, role) = (heading.0, heading.1);
        let end = headings.get(position + 1).copied().unwrap_or(lines.len());
        let body = &lines[start + 1..end];
        let content: Vec<_> = body
            .iter()
            .filter(|line| !line.is_code && !line.text.is_empty())
            .collect();
        if content.is_empty() {
            return Err(PublicContractDefect::RoleContent { role: label });
        }
        if let Some(defect) = structured_field_defect(
            callable, role, label, &content, empty_role,
        ) {
            return Err(defect);
        }
        if !documentation_role_is_complete(
            callable, role, &content, empty_role,
        ) {
            return Err(PublicContractDefect::RoleContent { role: label });
        }
    }
    Ok(())
}
/// 核对文档章节与声明要求
fn documentation_role_is_complete(
    callable: &Callable,
    role: DocumentationRole,
    content: &[&DocumentationLine<'_>],
    empty_role: &str,
) -> bool {
    let profile = profile_law(callable.language.key());
    let return_law = &profile.return_surface;
    let structured = profile.documentation.fields.roles.contains(&role);
    let is_valid = |line: &str| {
        structured
            || controlled_description(callable.language, line)
                .is_some_and(contains_chinese_phrase)
    };
    let has_empty = content.iter().any(|line| line.text == empty_role);
    let single_empty = content.len() == 1 && content[0].text == empty_role;
    if has_empty && !single_empty {
        return false;
    }
    match role {
        DocumentationRole::Arguments if callable.parameters.is_empty() => {
            single_empty
        }
        DocumentationRole::TemplateParameters
        | DocumentationRole::Arguments => !has_empty,
        DocumentationRole::Returns => match callable.return_shape {
            ReturnShape::NoValue => single_empty,
            ReturnShape::Never => {
                return_law.never_documentation.is_some_and(|expected| {
                    content.len() == 1 && content[0].text == expected
                })
            }
            ReturnShape::Value => {
                !has_empty && content.iter().all(|line| is_valid(line.text))
            }
            ReturnShape::Unknown => !return_law.unknown_blocks_documentation,
        },
        DocumentationRole::Failures => content
            .iter()
            .all(|line| line.text == empty_role || is_valid(line.text)),
        DocumentationRole::Effect
        | DocumentationRole::Panics
        | DocumentationRole::Safety => {
            !has_empty && content.iter().all(|line| is_valid(line.text))
        }
        DocumentationRole::Ownership => false,
    }
}
/// 检查 Rust 安全说明的标题和正文
fn rust_safety_contract_is_complete(
    lines: &[DocumentationLine<'_>],
    headings: &[usize],
) -> bool {
    let profile = profile_law(Language::Rust.key());
    let mut expected = profile.documentation.headings.iter();
    let mut safety = None;
    for &index in headings {
        let Some(heading) =
            expected.find(|heading| lines[index].text == heading.0)
        else {
            return false;
        };
        if heading.1 == DocumentationRole::Safety {
            safety = Some(index);
        }
    }
    let Some(start) = safety else { return false };
    let end = headings
        .iter()
        .copied()
        .find(|index| *index > start)
        .unwrap_or(lines.len());
    let mut body = lines[start + 1..end]
        .iter()
        .filter(|line| !line.text.is_empty());
    body.clone().next().is_some()
        && body.all(|line| {
            !line.is_code
                && controlled_description(Language::Rust, line.text)
                    .is_some_and(contains_chinese_phrase)
        })
}
/// 提取受控描述列表的正文
fn controlled_description(language: Language, line: &str) -> Option<&str> {
    if language == Language::Rust && rust_markdown_line_is_indented_code(line)
    {
        return None;
    }
    let law = &profile_law(language.key()).documentation.fields;
    line.strip_prefix(law.prefix)
        .filter(|description| !description.contains(law.delimiter))
}
