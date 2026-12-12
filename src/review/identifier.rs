use super::{
    Declaration, FindingState, IdentifierOwner, IdentifierRole, Language,
    LocalIdentifierForm,
};
use crate::authority::{
    CompiledAuthority, QuantityNameDisposition, RuleOperator,
    TokenDisposition, callable_is_reserved,
};
use crate::model::FactFamilyState;

impl IdentifierRole {
    /// 返回声明角色的 Authority 拼写
    fn key(self) -> &'static str {
        match self {
            Self::Value => "value",
            Self::Function => "function",
            Self::Type => "type",
            Self::Constant => "constant",
            Self::Enumerator => "enumerator",
            Self::Variant => "variant",
            Self::Typedef => "typedef",
            Self::ModuleNamespace => "module_namespace",
            Self::Tag => "tag",
            Self::Lifetime => "lifetime",
            Self::Label => "label",
            Self::Alias => "alias",
            Self::ModuleBinding => "module_binding",
        }
    }
}

/// 核对声明拼写并汇总归属缺口
pub(super) fn judge_identifiers(
    authority: &CompiledAuthority,
    language: Language,
    declarations: &[Declaration],
    findings: &mut FindingState,
) -> FactFamilyState {
    let mut unresolved = Vec::new();
    for declaration in declarations {
        if declaration.owner == IdentifierOwner::Unresolved {
            unresolved.push(format!(
                "{}@{}:{}",
                declaration.name, declaration.line, declaration.column
            ));
        }
        if let Some(operator) =
            judge_identifier(authority, language, declaration)
        {
            findings.push(
                operator,
                declaration.line,
                declaration.column,
                &declaration.name,
                &format!(
                    "observed author-chosen declaration spelling {}",
                    declaration.name
                ),
            );
        }
    }
    if unresolved.is_empty() {
        FactFamilyState::Complete(declarations.len() as u32)
    } else {
        FactFamilyState::Blocked(format!(
            "unresolved identifier roles: {}",
            unresolved.join(", ")
        ))
    }
}

/// 选取优先级最高的标识符问题
fn judge_identifier(
    authority: &CompiledAuthority,
    language: Language,
    declaration: &Declaration,
) -> Option<RuleOperator> {
    match declaration.owner {
        IdentifierOwner::Unresolved
        | IdentifierOwner::LanguageFixed
        | IdentifierOwner::ProfileFixed
        | IdentifierOwner::Discard => return None,
        IdentifierOwner::AuthorChosen => {}
    }
    let semantic_name = strip_language_form(declaration);
    let (invalid_prefix, quantity, remainder) =
        authority.identifier_name_disposition(semantic_name);
    // 候选短名优先于未知词元
    let mut has_candidate = false;
    let mut vocabulary_complete = true;
    for token in split_identifier_tokens(remainder) {
        match authority.identifier_token_disposition(&token) {
            TokenDisposition::Candidate => has_candidate = true,
            TokenDisposition::Vocabulary => {}
            TokenDisposition::Unknown => vocabulary_complete = false,
        }
    }
    if has_candidate {
        return Some(RuleOperator::IdentifierCandidate);
    }
    if identifier_is_reserved(language, declaration) {
        return Some(RuleOperator::IdentifierReserved);
    }
    if invalid_prefix {
        return Some(RuleOperator::IdentifierCanonicalForm);
    }
    if !identifier_role_form_is_valid(declaration, semantic_name) {
        return Some(RuleOperator::IdentifierCanonicalForm);
    }
    // 仅检查已登记量值名称的表示后缀
    if declaration.value_like
        && let Some(disposition) = quantity
        && disposition != QuantityNameDisposition::Valid
    {
        return Some(RuleOperator::IdentifierRepresentationSuffix);
    }
    if !vocabulary_complete
        && !declaration.external_owner.as_deref().is_some_and(|owner| {
            authority.external_fixed_contains(
                language.key(),
                declaration.role.key(),
                owner,
                &declaration.name,
            )
        })
    {
        return Some(RuleOperator::IdentifierUnknownToken);
    }
    None
}

/// 去除标识符的语言专用前后缀
fn strip_language_form(declaration: &Declaration) -> &str {
    match declaration.local_form {
        LocalIdentifierForm::PythonPrivate => declaration
            .name
            .strip_prefix('_')
            .unwrap_or(&declaration.name),
        LocalIdentifierForm::PythonProtocol => declaration
            .name
            .strip_prefix("__")
            .and_then(|name| name.strip_suffix("__"))
            .unwrap_or(&declaration.name),
        LocalIdentifierForm::PythonInvalidReceiver => &declaration.name,
        LocalIdentifierForm::RustRaw => declaration
            .name
            .strip_prefix("r#")
            .unwrap_or(&declaration.name),
        LocalIdentifierForm::RustLifetime => declaration
            .name
            .strip_prefix('\'')
            .unwrap_or(&declaration.name),
        LocalIdentifierForm::TypeDefinitionSuffix => declaration
            .name
            .strip_suffix("_t")
            .unwrap_or(&declaration.name),
        LocalIdentifierForm::CplusplusPrivateMember => declaration
            .name
            .strip_suffix('_')
            .unwrap_or(&declaration.name),
        LocalIdentifierForm::Plain => &declaration.name,
    }
}

/// 检查标识符是否占用语言保留名
fn identifier_is_reserved(
    language: Language,
    declaration: &Declaration,
) -> bool {
    if language == Language::Rust {
        return declaration.local_form == LocalIdentifierForm::RustRaw
            && callable_is_reserved(
                language,
                strip_language_form(declaration),
            );
    }
    if !matches!(language, Language::ProceduralSource | Language::Cplusplus) {
        return false;
    }
    let name = declaration.name.as_str();
    let underscore_upper = name
        .strip_prefix('_')
        .and_then(|suffix| suffix.chars().next())
        .is_some_and(|character| character.is_uppercase());
    let double_underscore = if language == Language::Cplusplus {
        name.contains("__")
    } else {
        name.starts_with("__")
    };
    double_underscore
        || underscore_upper
        || (declaration.reserved_scope && name.starts_with('_'))
}

/// 核对标识符的声明角色与命名形式
fn identifier_role_form_is_valid(
    declaration: &Declaration,
    semantic_name: &str,
) -> bool {
    if declaration.local_form == LocalIdentifierForm::PythonInvalidReceiver {
        return false;
    }
    match declaration.role {
        IdentifierRole::Value | IdentifierRole::Function => {
            let local_form_valid = match declaration.local_form {
                LocalIdentifierForm::CplusplusPrivateMember => {
                    declaration.name.ends_with('_')
                }
                _ => true,
            };
            local_form_valid && matches_snake_case(semantic_name, false)
        }
        IdentifierRole::Type => is_pascal_case(semantic_name),
        IdentifierRole::Constant | IdentifierRole::Enumerator => {
            matches_snake_case(semantic_name, true)
        }
        IdentifierRole::Variant => is_pascal_case(semantic_name),
        IdentifierRole::Typedef => {
            declaration.local_form == LocalIdentifierForm::TypeDefinitionSuffix
                && declaration.name.ends_with("_t")
                && matches_snake_case(semantic_name, false)
        }
        IdentifierRole::ModuleNamespace
        | IdentifierRole::Tag
        | IdentifierRole::Lifetime
        | IdentifierRole::Label => matches_snake_case(semantic_name, false),
        IdentifierRole::Alias => {
            matches_snake_case(semantic_name, false)
                || is_pascal_case(semantic_name)
        }
        IdentifierRole::ModuleBinding => {
            matches_snake_case(semantic_name, false)
                || matches_snake_case(semantic_name, true)
        }
    }
}

/// 检查蛇形名称的大小写和空段
fn matches_snake_case(name: &str, uppercase: bool) -> bool {
    name.split('_').all(|segment| {
        !segment.is_empty()
            && segment.chars().all(|character| {
                character.is_ascii_digit()
                    || if uppercase {
                        character.is_ascii_uppercase()
                    } else {
                        character.is_ascii_lowercase()
                    }
            })
    })
}

/// 检查大驼峰名称的拼写
fn is_pascal_case(name: &str) -> bool {
    name.chars()
        .next()
        .is_some_and(|character| character.is_ascii_uppercase())
        && !name.contains('_')
        && name
            .chars()
            .all(|character| character.is_ascii_alphanumeric())
        && name.chars().any(|character| character.is_ascii_lowercase())
}

/// 拆分标识符中的词元
fn split_identifier_tokens(name: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    for segment in name.split('_').filter(|segment| !segment.is_empty()) {
        if segment.chars().all(|character| {
            !character.is_alphabetic() || character.is_uppercase()
        }) {
            tokens.push(segment.to_owned());
            continue;
        }
        let mut current = String::new();
        for character in segment.chars() {
            if character.is_uppercase() && !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            current.push(character);
        }
        if !current.is_empty() {
            tokens.push(current);
        }
    }
    tokens
}
