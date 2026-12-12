use crate::model::FindingGrade;
use crate::model::PresentationCell;
use crate::model::PresentationChapter;
use crate::model::PresentationPlan;
use crate::model::ReviewInput;
use crate::model::ReviewTerminal;
use crate::review;
use serde::Deserialize;
use serde::Serialize;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::path::Path;
/// 指定唯一的 `authority.json` 文档
#[derive(Clone, Copy, Debug)]
pub struct AuthorityDocument<'document> {
    /// 固定路径 `authority.json`
    pub relative_path: &'document str,
    /// 项目事实的 JSON 字节
    pub bytes: &'document [u8],
}
/// 从目录或内存读取 `authority.json`
#[derive(Clone, Copy, Debug)]
pub enum AuthorityInput<'authority> {
    /// 包含 `authority.json` 的目录
    Directory(&'authority Path),
    /// 单份 `authority.json` 文档
    Documents(&'authority [AuthorityDocument<'authority>]),
}
/// 标明未通过校验的输入
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReviewRejection {
    code: &'static str,
    message: String,
}
impl ReviewRejection {
    /// 创建拒绝结果
    pub(crate) fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
    /// 获取拒绝代码
    ///
    /// # Arguments
    /// - 无
    /// # Returns
    /// - `authority` 或 `request` 系列代码
    /// # Errors
    /// - 无
    pub fn code(&self) -> &str {
        self.code
    }
    /// 读取拒绝原因
    ///
    /// # Arguments
    /// - 无
    /// # Returns
    /// - 输入错误详情
    /// # Errors
    /// - 无
    pub fn message(&self) -> &str {
        &self.message
    }
}
impl fmt::Display for ReviewRejection {
    /// 格式化拒绝原因
    ///
    /// # Arguments
    /// - formatter： 输出目标
    /// # Returns
    /// - 写入成功时返回 `Ok`
    /// # Errors
    /// - 写入失败时返回 `fmt::Error`
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}
impl std::error::Error for ReviewRejection {}
/// 复用已编译的项目事实，事实变更后重新编译
///
/// 读取无效 UTF-8 触发的审查问题
///
/// ```rust
/// use csu::{AuthorityDocument, AuthorityInput, Disposition, DocumentSet};
/// use csu::{ReviewInput, SourceDocument, WorkspaceReviewer};
///
/// let facts = AuthorityDocument {
///     relative_path: "authority.json",
///     bytes: br#"{"schema_version":4}"#,
/// };
/// let reviewer = WorkspaceReviewer::compile(AuthorityInput::Documents(&[facts]))?;
/// let source = SourceDocument { relative_path: "sample.py", bytes: b"\xff" };
/// let result = reviewer.review(ReviewInput::Documents(DocumentSet {
///     revision: "draft",
///     documents: &[source],
/// }));
/// assert_eq!(result.disposition(), Disposition::Incomplete);
/// let csu::ReviewTerminal::Sealed(review) = result else { unreachable!() };
/// assert_eq!(review.findings()[0].rule(), "source.parseability");
/// # Ok::<(), csu::ReviewRejection>(())
/// ```
#[derive(Clone, Debug)]
pub struct WorkspaceReviewer {
    pub(crate) authority: CompiledAuthority,
}
impl WorkspaceReviewer {
    /// 编译项目事实
    ///
    /// # Arguments
    /// - input： 项目事实目录或内存文档集
    /// # Returns
    /// - 可复用的审查器
    /// # Errors
    /// - 输入缺失、不可读、格式错误或事实冲突时返回 [ReviewRejection]
    pub fn compile(
        input: AuthorityInput<'_>,
    ) -> Result<Self, ReviewRejection> {
        let bytes = match input {
            AuthorityInput::Documents(documents) => {
                let document = select_authority_document(documents)?;
                document.bytes.to_vec()
            }
            AuthorityInput::Directory(directory) => {
                let path = directory.join("authority.json");
                fs::read(&path).map_err(|error| {
                    let message = if error.kind() == std::io::ErrorKind::NotFound {
                        format!(
                            concat!(
                                "Authority not found at {}. ",
                                "Project orientation / Authority preparation: ",
                                "formal source review has not started. ",
                                "Confirm the selected path; the default project ",
                                "location is .csu/authority/authority.json. ",
                                "Inspect the project read-only and prepare ",
                                "evidence-backed candidate facts and owner ",
                                "questions before creating Authority. ",
                                "Missing facts are not source violations; ",
                                "absence does not prove a first-ever review. ",
                                "Original error: {}",
                            ),
                            path.display(),
                            error,
                        )
                    } else {
                        format!("cannot read {}: {error}", path.display())
                    };
                    ReviewRejection::new(
                        "authority.read",
                        message,
                    )
                })?
            }
        };
        let invalid = |error: serde_json::Error| {
            ReviewRejection::new(
                "authority.syntax",
                format!("authority.json is invalid: {error}"),
            )
        };
        let bundle: AuthorityBundle =
            serde_json::from_slice(&bytes).map_err(&invalid)?;
        let authority = CompiledAuthority::compile(bundle)?;
        Ok(Self { authority })
    }
    /// 审查指定范围
    ///
    /// # Arguments
    /// - input： 工作区根目录或带版本标识的文档集
    /// # Returns
    /// - 拒绝、执行失败或封存结果
    /// # Errors
    /// - 无
    pub fn review(&self, input: ReviewInput<'_>) -> ReviewTerminal {
        review::review(&self.authority, input)
    }
}
/// 核对内存文档的数量和文件名
fn select_authority_document<'document>(
    documents: &'document [AuthorityDocument<'document>],
) -> Result<&'document AuthorityDocument<'document>, ReviewRejection> {
    if documents.len() != 1 || documents[0].relative_path != "authority.json" {
        return Err(ReviewRejection::new(
            "authority.membership",
            "in-memory Authority must contain exactly authority.json",
        ));
    }
    Ok(&documents[0])
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AuthorityBundle {
    schema_version: u32,
    #[serde(default, deserialize_with = "deserialize_unique_key_map")]
    public_callables: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    token_vocabulary: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_unique_key_map")]
    quantity_concepts: BTreeMap<String, Vec<String>>,
    #[serde(default, deserialize_with = "deserialize_unique_key_map")]
    header_languages: BTreeMap<String, String>,
    #[serde(default)]
    external_fixed_identifiers: Vec<ExternalFixedIdentity>,
    #[serde(default)]
    dependency_authority: Option<DependencyAuthorityInput>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub(crate) enum RuleOperator {
    SourceParseability,
    SourceTrailingComment,
    IdentifierCandidate,
    IdentifierReserved,
    IdentifierCanonicalForm,
    IdentifierRepresentationSuffix,
    IdentifierUnknownToken,
    DocumentationCarrier,
    DocumentationSummary,
    DocumentationTerminator,
    DocumentationPublicContract,
    DocumentationSafety,
    DependencyWildcard,
    DependencyModulePlacement,
    DependencyOrder,
    SourceCommentPunctuation,
    SourceCommentParenthesized,
    DocumentationParenthesized,
}
impl RuleOperator {
    /// 查询操作符对应的规则
    pub(crate) fn law(self) -> &'static RuleLaw {
        STANDARD_LAW
            .rules
            .iter()
            .find(|rule| rule.operator == self)
            .expect("Standard Law catalog must contain every Rule operator")
    }
}
#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct RuleLaw {
    operator: RuleOperator,
    pub(crate) identity: &'static str,
    pub(crate) grade: FindingGrade,
    pub(crate) message: &'static str,
    pub(crate) question: Option<&'static str>,
    semantic_revision: u16,
    #[serde(skip)]
    pub(crate) chapter: &'static str,
    #[serde(skip)]
    presentation_contract: &'static str,
    #[serde(skip)]
    pub(crate) rank: u8,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
enum DirectiveArgumentForm {
    Exact,
    BracketedCodes,
    ParenthesizedCodes,
    ColonCodes,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
/// 限定注释边界
struct DirectiveCarrier(&'static str, &'static str);
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
/// 指定指令头与参数格式
struct DirectiveLaw(&'static str, DirectiveArgumentForm);
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
/// 限定指令字符和分隔符
struct DirectiveCodeLaw {
    separator: char,
    allow_ascii_alphanumeric: bool,
    punctuation: &'static str,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub(crate) enum DocumentationRole {
    TemplateParameters,
    Arguments,
    Returns,
    Failures,
    Effect,
    Panics,
    Safety,
    Ownership,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub(crate) enum ReturnShape {
    NoValue,
    Never,
    Value,
    Unknown,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub(crate) enum DocumentationCarrierLaw {
    PythonSuite,
    RustOuter,
    NativeAdjacent,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
enum SummaryLocation {
    FirstLine,
    FirstNonempty,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct HeadingLaw(
    pub(crate) &'static str,
    pub(crate) DocumentationRole,
);
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct StructuredFieldLaw {
    pub(crate) roles: &'static [DocumentationRole],
    pub(crate) prefix: &'static str,
    pub(crate) delimiter: char,
    pub(crate) padding: char,
    pub(crate) alignment_gap: usize,
    pub(crate) exact_identity: bool,
    pub(crate) require_description: bool,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct DocumentationLaw {
    pub(crate) carrier: DocumentationCarrierLaw,
    summary: SummaryLocation,
    pub(crate) headings: &'static [HeadingLaw],
    heading_prefix: Option<&'static str>,
    pub(crate) empty_role: &'static str,
    pub(crate) fields: StructuredFieldLaw,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct ReturnSurfaceLaw {
    pub(crate) no_value: &'static [&'static str],
    pub(crate) never: &'static [&'static str],
    pub(crate) never_attribute: Option<&'static str>,
    pub(crate) unknown_blocks_documentation: bool,
    pub(crate) never_documentation: Option<&'static str>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct NarrativeLaw {
    cjk_ranges: [(char, char); 2],
    pub(crate) minimum_cjk_run: u8,
    pub(crate) blank_lines_after_summary: usize,
    pub(crate) forbidden_terminators: [char; 2],
    pub(crate) review_required_characters: [char; 4],
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub(crate) enum DependencyProfileLaw {
    Python {
        scope_revision: u16,
        order_revision: u16,
        within_tier_blank_lines: usize,
        cross_tier_blank_lines: usize,
        mixed_class_blocked: &'static str,
        classification_blocked: &'static str,
    },
    Rust {
        scope_revision: u16,
        order_revision: u16,
        within_group_blank_lines: usize,
        unknown_use_blocked: &'static str,
    },
    Procedural {
        unavailable_blocked: &'static str,
    },
    Cplusplus {
        scope_revision: u16,
        module_placement_revision: u16,
        unavailable_blocked: &'static str,
    },
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct ProfileLaw {
    identity: &'static str,
    /// 标识语法与事实提取方式
    pub observation_method: &'static str,
    pub(crate) documentation: DocumentationLaw,
    pub(crate) return_surface: ReturnSurfaceLaw,
    pub(crate) dependency: DependencyProfileLaw,
    directive_carriers: &'static [DirectiveCarrier],
    directives: &'static [DirectiveLaw],
}
impl DirectiveLaw {
    /// 匹配指令头与参数
    fn matches(self, body: &str, code_law: DirectiveCodeLaw) -> bool {
        let Self(head, arguments) = self;
        if body == head {
            return true;
        }
        let codes = match arguments {
            DirectiveArgumentForm::Exact => return false,
            DirectiveArgumentForm::BracketedCodes => body
                .strip_prefix(head)
                .and_then(|tail| tail.strip_prefix('['))
                .and_then(|codes| codes.strip_suffix(']')),
            DirectiveArgumentForm::ParenthesizedCodes => body
                .strip_prefix(head)
                .and_then(|tail| tail.strip_prefix('('))
                .and_then(|codes| codes.strip_suffix(')')),
            DirectiveArgumentForm::ColonCodes => body
                .strip_prefix(head)
                .and_then(|tail| tail.strip_prefix(':'))
                .map(str::trim),
        };
        codes.is_some_and(|codes| {
            !codes.is_empty()
                && codes.split(code_law.separator).all(|code| {
                    let code = code.trim();
                    !code.is_empty()
                        && code.chars().all(|character| {
                            code_law.allow_ascii_alphanumeric
                                && character.is_ascii_alphanumeric()
                                || code_law.punctuation.contains(character)
                        })
                })
        })
    }
}
impl ProfileLaw {
    /// 识别允许的行末指令
    pub(crate) fn is_directive(&self, comment: &str) -> bool {
        self.directive_carriers
            .iter()
            .find_map(|carrier| {
                comment
                    .strip_prefix(carrier.0)
                    .and_then(|body| body.strip_suffix(carrier.1))
            })
            .map(str::trim)
            .is_some_and(|body| {
                self.directives.iter().any(|directive| {
                    directive.matches(body, STANDARD_LAW.directive_codes)
                })
            })
    }
    /// 识别文档标题
    pub(crate) fn is_documentation_heading(&self, line: &str) -> bool {
        self.documentation
            .heading_prefix
            .is_some_and(|prefix| line.starts_with(prefix))
            || self
                .documentation
                .headings
                .iter()
                .any(|heading| line == heading.0)
    }
    /// 读取文档摘要
    pub(crate) fn documentation_summary<'line>(
        &self,
        mut lines: impl Iterator<Item = &'line str>,
    ) -> Option<&'line str> {
        match self.documentation.summary {
            SummaryLocation::FirstLine => lines.next(),
            SummaryLocation::FirstNonempty => {
                lines.find(|line| !line.is_empty())
            }
        }
    }
}
impl NarrativeLaw {
    /// 识别中日韩统一表意文字
    pub(crate) fn is_cjk(&self, character: char) -> bool {
        self.cjk_ranges
            .iter()
            .any(|(start, end)| (*start..=*end).contains(&character))
    }
}
/// 检查映射键的唯一性
struct UniqueKeyVisitor<Value>(std::marker::PhantomData<Value>);
impl<'input, Value> serde::de::Visitor<'input> for UniqueKeyVisitor<Value>
where
    Value: Deserialize<'input>,
{
    type Value = BTreeMap<String, Value>;
    /// 描述映射格式
    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a map with unique raw keys")
    }
    /// 拒绝首个重复键
    fn visit_map<Access>(
        self,
        mut access: Access,
    ) -> Result<Self::Value, Access::Error>
    where
        Access: serde::de::MapAccess<'input>,
    {
        let mut map = BTreeMap::new();
        while let Some((key, value)) = access.next_entry::<String, Value>()? {
            if map.insert(key, value).is_some() {
                return Err(serde::de::Error::custom(
                    "duplicate raw key in typed Authority map",
                ));
            }
        }
        Ok(map)
    }
}
/// 校验原始映射键
///
/// 在路径规范化前检查重名，防止同名键覆盖原值
fn deserialize_unique_key_map<'input, Deserializer, Value>(
    deserializer: Deserializer,
) -> Result<BTreeMap<String, Value>, Deserializer::Error>
where
    Deserializer: serde::Deserializer<'input>,
    Value: Deserialize<'input>,
{
    deserializer.deserialize_map(UniqueKeyVisitor(std::marker::PhantomData))
}
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct DependencyAuthorityInput {
    /// Python 标准库根名
    #[serde(default)]
    python_standard_library: Vec<String>,
    /// Python 第三方包根名
    #[serde(default)]
    python_third_party: Vec<String>,
    /// Python 项目包根名
    #[serde(default)]
    python_project_roots: Vec<String>,
    /// Python 组内重排许可
    #[serde(default)]
    python_reorder_safe: bool,
    /// Rust 组内重排许可
    #[serde(default)]
    rust_reorder_safe: bool,
}
/// 限定外部协议名称的适用范围
#[derive(
    Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize,
)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExternalFixedIdentity {
    /// 语言，固定为 `rust`
    profile: String,
    /// 声明角色，固定为 `function`
    role: String,
    /// 声明中的外部归属名称
    owner: String,
    /// 协议规定的拼写
    spelling: String,
}
/// 选择语法和文档规则
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[repr(usize)]
pub(crate) enum SourceProfile {
    /// Python 源码
    #[serde(rename = "python")]
    Python,
    /// Rust 源码
    #[serde(rename = "rust")]
    Rust,
    /// C 源码或头文件
    #[serde(rename = "c")]
    ProceduralSource,
    /// C++ 源码或头文件
    #[serde(rename = "cpp")]
    Cplusplus,
}
impl SourceProfile {
    /// 获取语言标识
    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Python => "python",
            Self::Rust => "rust",
            Self::ProceduralSource => "c",
            Self::Cplusplus => "cpp",
        }
    }
}
/// 记录依赖来源和重排许可
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct DependencyProjectFacts {
    python_standard_library: BTreeSet<String>,
    python_third_party: BTreeSet<String>,
    python_project_roots: BTreeSet<String>,
    python_reorder_safe: bool,
    rust_reorder_safe: bool,
}
/// 汇总项目事实
///
/// 保留字段顺序、枚举拼写和集合顺序，避免改变摘要
#[derive(Clone, Debug, Serialize)]
struct ProjectFacts {
    public_callables: BTreeMap<String, BTreeSet<String>>,
    token_vocabulary: BTreeSet<String>,
    quantity_concepts: BTreeMap<String, BTreeSet<String>>,
    header_languages: BTreeMap<String, SourceProfile>,
    external_fixed: BTreeSet<ExternalFixedIdentity>,
    dependency: DependencyProjectFacts,
}
/// 判定候选词元
#[derive(Serialize)]
struct CandidateLaw {
    matching: &'static str,
    named_tokens: [&'static str; 24],
    single_character: bool,
}
/// 限定语义角色前缀
#[derive(Serialize)]
struct PrefixLaw {
    allowed: [&'static str; 9],
    forbidden: [&'static str; 2],
    allow_compound: bool,
}
#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum QuantitySegmentLaw {
    AsciiLowercase,
    AsciiLowercaseThenDigits,
}
#[derive(Serialize)]
struct AdmissionLaw {
    fixed_source_profiles: [(&'static str, &'static str); 10],
    reserved_callables: [(&'static str, &'static str); 3],
    forbidden_rust_raw_callables: &'static str,
    cplusplus_conversion_types: &'static str,
    external_fixed_profile: &'static str,
    external_fixed_role: &'static str,
    concept_segments: QuantitySegmentLaw,
    suffix_segments: QuantitySegmentLaw,
    require_unique_nonempty_suffixes: bool,
}
/// 定义固定规则与算法版本
#[derive(Serialize)]
struct StandardLaw {
    admission: AdmissionLaw,
    /// 项目事实的接纳与适用范围版本
    project_fact_revision: u16,
    candidate: CandidateLaw,
    prefix: PrefixLaw,
    narrative: NarrativeLaw,
    directive_codes: DirectiveCodeLaw,
    profiles: [ProfileLaw; 4],
    rules: [RuleLaw; 18],
}
/// 绑定固定规则与项目事实
#[derive(Serialize)]
struct SemanticLaw<'facts> {
    standard: &'static StandardLaw,
    project: &'facts ProjectFacts,
}
/// 索引名称前缀和量值拼写
///
/// 索引布局不参与语义摘要计算
#[derive(Clone, Debug)]
struct AuthorityIndexes {
    /// 按长度降序排列的角色前缀
    role_prefixes: Vec<String>,
    /// 按长度降序排列的带下划线后缀
    suffix_markers: Vec<String>,
    /// 量值名称与后缀匹配表
    quantity_names: BTreeMap<String, QuantityNameDisposition>,
}
impl AuthorityIndexes {
    /// 构建名称索引
    ///
    /// 拒绝拆分不唯一的量值拼写
    fn derive(facts: &ProjectFacts) -> Result<Self, ReviewRejection> {
        let representation_suffixes: BTreeSet<_> = facts
            .quantity_concepts
            .values()
            .flatten()
            .cloned()
            .collect();
        let mut quantity_names = BTreeMap::new();
        let mut insert = |spelling: String, disposition| {
            for name in [spelling.to_ascii_uppercase(), spelling] {
                if quantity_names.insert(name, disposition).is_some() {
                    return Err(ReviewRejection::new(
                        "authority.quantity",
                        "quantity spelling has multiple decompositions",
                    ));
                }
            }
            Ok(())
        };
        for (concept, allowed) in &facts.quantity_concepts {
            insert(concept.clone(), QuantityNameDisposition::MissingSuffix)?;
            for suffix in &representation_suffixes {
                let disposition = if allowed.contains(suffix) {
                    QuantityNameDisposition::Valid
                } else {
                    QuantityNameDisposition::InvalidSuffix
                };
                insert(format!("{concept}_{suffix}"), disposition)?;
            }
        }
        Ok(Self {
            role_prefixes: ordered_markers(
                STANDARD_LAW
                    .prefix
                    .allowed
                    .into_iter()
                    .chain(STANDARD_LAW.prefix.forbidden)
                    .flat_map(|marker| {
                        [marker.to_owned(), marker.to_ascii_uppercase()]
                    }),
            ),
            suffix_markers: ordered_markers(
                representation_suffixes.iter().flat_map(|suffix| {
                    [
                        format!("_{suffix}"),
                        format!("_{}", suffix.to_ascii_uppercase()),
                    ]
                }),
            ),
            quantity_names,
        })
    }
}
/// 优先匹配长标记，等长时按字典序排列
fn ordered_markers(markers: impl Iterator<Item = String>) -> Vec<String> {
    let mut markers: Vec<String> = markers.collect();
    markers.sort_by(|left, right| {
        right.len().cmp(&left.len()).then(left.cmp(right))
    });
    markers
}
/// 共享只读的项目事实与索引
#[derive(Clone, Debug)]
pub(crate) struct CompiledAuthority {
    /// 已校验的项目事实
    facts: ProjectFacts,
    /// 名称查询索引
    indexes: AuthorityIndexes,
    /// 展示顺序，不参与摘要计算
    presentation: PresentationPlan,
    /// 规则与项目事实的 BLAKE3 摘要
    semantic_digest: [u8; 32],
}
/// 区分量值后缀的匹配结果
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum QuantityNameDisposition {
    /// 已登记的概念与后缀组合
    Valid,
    /// 缺少表示后缀
    MissingSuffix,
    /// 后缀不适用于该概念
    InvalidSuffix,
}
/// 标记词元类别
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TokenDisposition {
    /// 需负责人确认的候选词元
    Candidate,
    /// 已登记词元
    Vocabulary,
    /// 未登记词元
    Unknown,
}
impl CompiledAuthority {
    /// 编译项目事实与索引
    ///
    /// 显式解构全部字段，防止遗漏项目事实
    fn compile(bundle: AuthorityBundle) -> Result<Self, ReviewRejection> {
        let AuthorityBundle {
            schema_version,
            public_callables: public_callable_rows,
            token_vocabulary,
            quantity_concepts,
            header_languages: header_language_rows,
            external_fixed_identifiers,
            dependency_authority,
        } = bundle;
        if schema_version != 4 {
            return Err(ReviewRejection::new(
                "authority.version",
                "only schema_version 4 is supported",
            ));
        }
        let dependency = compile_dependency_law(dependency_authority)?;
        let external_fixed = compile_external_fixed(
            external_fixed_identifiers,
            &STANDARD_LAW.admission,
        )?;
        let mut header_languages = BTreeMap::new();
        for (path, language) in header_language_rows {
            let profile = match language.as_str() {
                "c" => SourceProfile::ProceduralSource,
                "cpp" => SourceProfile::Cplusplus,
                _ => {
                    return Err(ReviewRejection::new(
                        "authority.header_language",
                        format!(
                            "header {path} has invalid language {language}"
                        ),
                    ));
                }
            };
            let path = normalize_relative_path(&path)?;
            if Path::new(&path)
                .extension()
                .and_then(|value| value.to_str())
                != Some("h")
            {
                return Err(ReviewRejection::new(
                    "authority.header_language",
                    format!("header fact targets a non-header path: {path}"),
                ));
            }
            if header_languages.insert(path, profile).is_some() {
                return Err(ReviewRejection::new(
                    "authority.header_language",
                    "distinct header paths collide after normalization",
                ));
            }
        }
        let mut public_callables = BTreeMap::new();
        for (path, names) in public_callable_rows {
            let path = normalize_relative_path(&path)?;
            let extension = Path::new(&path)
                .extension()
                .and_then(|value| value.to_str());
            let profile = extension
                .and_then(standard_source_profile)
                .and_then(|profile| match profile {
                    "header" => header_languages.get(&path).copied(),
                    "c" => Some(SourceProfile::ProceduralSource),
                    "cpp" => Some(SourceProfile::Cplusplus),
                    _ => None,
                });
            let Some(profile) = profile else {
                return Err(ReviewRejection::new(
                    "authority.public_callable",
                    format!(
                        "public callable fact targets non-native source: {path}"
                    ),
                ));
            };
            let count = names.len();
            let names: BTreeSet<_> = names.into_iter().collect();
            if names.is_empty()
                || names.len() != count
                || names.iter().any(|name| {
                    !native_callable_spelling_is_valid(profile, name)
                })
            {
                return Err(ReviewRejection::new(
                    "authority.public_callable",
                    format!(
                        "public callable identities are invalid for {path}"
                    ),
                ));
            }
            if public_callables.insert(path, names).is_some() {
                return Err(ReviewRejection::new(
                    "authority.public_callable",
                    "distinct public callable paths collide after normalization",
                ));
            }
        }
        let quantity_concepts = compile_quantity_facts(
            quantity_concepts,
            &STANDARD_LAW.admission,
        )?;
        let token_vocabulary = compile_token_facts(token_vocabulary)?;
        let facts = ProjectFacts {
            public_callables,
            token_vocabulary,
            quantity_concepts,
            header_languages,
            external_fixed,
            dependency,
        };
        // 在名称归一化后、索引展开前拒绝拆分冲突；此时尚未访问源码
        let indexes = AuthorityIndexes::derive(&facts)?;
        let presentation = standard_presentation();
        let semantic_digest = law_digest(&facts)?;
        Ok(Self {
            facts,
            indexes,
            presentation,
            semantic_digest,
        })
    }
    /// 查询依赖重排许可
    pub(crate) fn dependency_reorder_safe(
        &self,
        law: &DependencyProfileLaw,
    ) -> bool {
        match law {
            DependencyProfileLaw::Python { .. } => {
                self.facts.dependency.python_reorder_safe
            }
            DependencyProfileLaw::Rust { .. } => {
                self.facts.dependency.rust_reorder_safe
            }
            DependencyProfileLaw::Procedural { .. }
            | DependencyProfileLaw::Cplusplus { .. } => false,
        }
    }
    /// 查询 Python 模块来源
    pub(crate) fn python_dependency_tier(&self, key: &str) -> Option<u8> {
        if key.starts_with('.') {
            return Some(2);
        }
        let root = key.split('.').next().unwrap_or(key);
        [
            (&self.facts.dependency.python_standard_library, 0_u8),
            (&self.facts.dependency.python_third_party, 1),
            (&self.facts.dependency.python_project_roots, 2),
        ]
        .into_iter()
        .find(|(group, _)| group.contains(root))
        .map(|(_, tier)| tier)
    }
    /// 匹配外部协议名称
    ///
    /// 核对语言、角色、归属与拼写
    pub(crate) fn external_fixed_contains(
        &self,
        profile: &str,
        role: &str,
        owner: &str,
        spelling: &str,
    ) -> bool {
        self.facts.external_fixed.iter().any(|identity| {
            identity.profile == profile
                && identity.role == role
                && identity.owner == owner
                && identity.spelling == spelling
        })
    }
    /// 确定源码语言
    pub(crate) fn source_profile(
        &self,
        extension: &str,
        path: &str,
    ) -> Result<Option<SourceProfile>, ReviewRejection> {
        let profile = match standard_source_profile(extension) {
            Some("header") => self
                .facts
                .header_languages
                .get(path)
                .copied()
                .ok_or_else(|| {
                ReviewRejection::new(
                    "request.language",
                    format!("ambiguous header lacks Profile fact: {path}"),
                )
            })?,
            Some("python") => SourceProfile::Python,
            Some("rust") => SourceProfile::Rust,
            Some("c") => SourceProfile::ProceduralSource,
            Some("cpp") => SourceProfile::Cplusplus,
            Some(_) => unreachable!("Standard Law fixed Profile is closed"),
            None => return Ok(None),
        };
        Ok(Some(profile))
    }
    /// 判定词元类别
    ///
    /// 单字符直接列为候选
    /// 其余词元转为小写后先查候选表，再查项目词表
    pub(crate) fn identifier_token_disposition(
        &self,
        token: &str,
    ) -> TokenDisposition {
        if STANDARD_LAW.candidate.single_character
            && token.chars().count() == 1
        {
            return TokenDisposition::Candidate;
        }
        let normalized = lowercase_token(token);
        if STANDARD_LAW
            .candidate
            .named_tokens
            .binary_search(&normalized.as_str())
            .is_ok()
        {
            return TokenDisposition::Candidate;
        }
        if self.facts.token_vocabulary.contains(normalized.as_str()) {
            return TokenDisposition::Vocabulary;
        }
        TokenDisposition::Unknown
    }
    /// 校验名称前缀与量值后缀
    ///
    /// 返回前缀违规标记、量值判定和基础名称
    pub(crate) fn identifier_name_disposition<'name>(
        &self,
        name: &'name str,
    ) -> (bool, Option<QuantityNameDisposition>, &'name str) {
        let match_prefix = |subject: &'name str| {
            self.indexes.role_prefixes.iter().find_map(|prefix| {
                subject
                    .strip_prefix(prefix)
                    .and_then(|rest| rest.strip_prefix('_'))
                    .map(|remainder| (prefix.as_str(), remainder))
            })
        };
        let (invalid_prefix, base_name) = match match_prefix(name) {
            None => (false, name),
            Some((prefix, remainder))
                if STANDARD_LAW.prefix.forbidden.iter().any(|forbidden| {
                    prefix.eq_ignore_ascii_case(forbidden)
                }) =>
            {
                (true, remainder)
            }
            Some((_, remainder)) => match match_prefix(remainder) {
                Some((_, compound)) if !STANDARD_LAW.prefix.allow_compound => {
                    (true, compound)
                }
                _ => (false, remainder),
            },
        };
        let Some(quantity) =
            self.indexes.quantity_names.get(base_name).copied()
        else {
            return (invalid_prefix, None, base_name);
        };
        for marker in &self.indexes.suffix_markers {
            if let Some(remainder) = base_name.strip_suffix(marker.as_str()) {
                return (invalid_prefix, Some(quantity), remainder);
            }
        }
        (invalid_prefix, Some(quantity), base_name)
    }
    /// 查询指定文件的公开函数
    pub(crate) fn public_names(
        &self,
        path: &str,
    ) -> Option<&BTreeSet<String>> {
        self.facts.public_callables.get(path)
    }
    /// 读取规则和事实摘要
    pub(crate) fn semantic_digest(&self) -> [u8; 32] {
        self.semantic_digest
    }
    /// 获取规则展示顺序
    pub(crate) fn presentation(&self) -> &PresentationPlan {
        &self.presentation
    }
}
/// 匹配扩展名对应的语言
fn standard_source_profile(extension: &str) -> Option<&'static str> {
    STANDARD_LAW
        .admission
        .fixed_source_profiles
        .iter()
        .find(|(candidate, _)| *candidate == extension)
        .map(|(_, profile)| *profile)
}
/// 校验并去重词元
fn compile_token_facts(
    tokens: Vec<String>,
) -> Result<BTreeSet<String>, ReviewRejection> {
    let mut compiled = BTreeSet::new();
    for token in tokens {
        let normalized = lowercase_token(&token);
        let mut characters = normalized.chars();
        let valid = characters.next().is_some_and(char::is_alphabetic)
            && characters.clone().next().is_some()
            && characters.all(char::is_alphanumeric)
            && STANDARD_LAW
                .candidate
                .named_tokens
                .binary_search(&normalized.as_str())
                .is_err();
        if !valid || !compiled.insert(normalized) {
            return Err(ReviewRejection::new(
                "authority.token_vocabulary",
                "token registrations must be unique effective complete tokens",
            ));
        }
    }
    Ok(compiled)
}
/// 编译依赖事实
///
/// 省略依赖事实等同于传入空对象
fn compile_dependency_law(
    input: Option<DependencyAuthorityInput>,
) -> Result<DependencyProjectFacts, ReviewRejection> {
    let input = input.unwrap_or_default();
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&tree_sitter_python::LANGUAGE.into())
        .map_err(|error| {
            ReviewRejection::new(
                "authority.dependency",
                format!(
                    "cannot initialize Python dependency grammar: {error}"
                ),
            )
        })?;
    let mut seen = BTreeSet::new();
    for name in input
        .python_standard_library
        .iter()
        .chain(&input.python_third_party)
        .chain(&input.python_project_roots)
    {
        if !python_dependency_root_is_valid(&mut parser, name)
            || !seen.insert(name)
        {
            return Err(ReviewRejection::new(
                "authority.dependency",
                "Python dependency classes must be exact top-level module roots and disjoint",
            ));
        }
    }
    Ok(DependencyProjectFacts {
        python_standard_library: input
            .python_standard_library
            .into_iter()
            .collect(),
        python_third_party: input.python_third_party.into_iter().collect(),
        python_project_roots: input.python_project_roots.into_iter().collect(),
        python_reorder_safe: input.python_reorder_safe,
        rust_reorder_safe: input.rust_reorder_safe,
    })
}

/// 校验 Python 模块根名，排除路径和附加语句
fn python_dependency_root_is_valid(
    parser: &mut tree_sitter::Parser,
    name: &str,
) -> bool {
    let prefix = "import ";
    let source = format!("{prefix}{name}\n");
    let Some(tree) = parser.parse(source.as_bytes(), None) else {
        return false;
    };
    let root = tree.root_node();
    let Some(statement) = root.named_child(0) else {
        return false;
    };
    let Some(path) = statement.child_by_field_name("name") else {
        return false;
    };
    !root.has_error()
        && root.named_child_count() == 1
        && statement.kind() == "import_statement"
        && statement.named_child_count() == 1
        && path.kind() == "dotted_name"
        && path.named_child_count() == 1
        && path.named_child(0).is_some_and(|identifier| {
            identifier.kind() == "identifier"
                && identifier.start_byte() == prefix.len()
                && identifier.end_byte() == prefix.len() + name.len()
        })
}
/// 校验外部协议名称的适用范围与唯一性
fn compile_external_fixed(
    rows: Vec<ExternalFixedIdentity>,
    law: &AdmissionLaw,
) -> Result<BTreeSet<ExternalFixedIdentity>, ReviewRejection> {
    let mut compiled = BTreeSet::new();
    for row in rows {
        let ExternalFixedIdentity {
            profile,
            role,
            owner,
            spelling,
        } = &row;
        if profile != law.external_fixed_profile
            || role != law.external_fixed_role
        {
            return Err(ReviewRejection::new(
                "authority.external_fixed",
                "external fixed row uses an unsupported seam",
            ));
        }
        if !rust_trait_surface_is_valid(owner)
            || !rust_callable_spelling_is_valid(spelling)
        {
            return Err(ReviewRejection::new(
                "authority.external_fixed",
                "external fixed fields must match observable Rust identities",
            ));
        }
        if !compiled.insert(row) {
            return Err(ReviewRejection::new(
                "authority.external_fixed",
                "external fixed rows must be unique",
            ));
        }
    }
    Ok(compiled)
}

/// 检查函数名拼写
fn native_callable_spelling_is_valid(
    profile: SourceProfile,
    spelling: &str,
) -> bool {
    const OPERATORS: &str = "== != < > <= >= <=> + - * / % ^ & | ~ ! = += -= *= /= %= ^= &= |= << >> <<= >>= ++ -- , ->* -> () []";
    let identifier = ascii_identifier_is_valid(spelling)
        && !callable_is_reserved(profile, spelling);
    match profile {
        SourceProfile::ProceduralSource => identifier,
        SourceProfile::Cplusplus => {
            identifier
                || spelling.strip_prefix('~').is_some_and(|name| {
                    ascii_identifier_is_valid(name)
                        && !callable_is_reserved(profile, name)
                })
                || spelling.strip_prefix("operator").is_some_and(|operator| {
                    OPERATORS
                        .split_ascii_whitespace()
                        .any(|item| item == operator)
                        || operator
                            .strip_prefix(' ')
                            .and_then(|item| item.strip_suffix("()"))
                            .is_some_and(cplusplus_conversion_type_is_valid)
                })
        }
        SourceProfile::Python | SourceProfile::Rust => false,
    }
}

/// 校验外部协议中的 Rust 标识符
fn rust_callable_spelling_is_valid(spelling: &str) -> bool {
    let raw = spelling.strip_prefix("r#");
    let semantic = raw.unwrap_or(spelling);
    ascii_identifier_is_valid(semantic)
        && raw.map_or_else(
            || !callable_is_reserved(SourceProfile::Rust, semantic),
            |_| {
                !STANDARD_LAW
                    .admission
                    .forbidden_rust_raw_callables
                    .split_ascii_whitespace()
                    .any(|value| value == semantic)
            },
        )
}

/// 识别无参数或仅带一个生命周期参数的 Rust trait 路径
fn rust_trait_surface_is_valid(surface: &str) -> bool {
    let Some((path, generic)) = surface.split_once('<') else {
        return rust_trait_path_is_valid(surface);
    };
    rust_trait_path_is_valid(path)
        && generic
            .strip_suffix('>')
            .and_then(|item| item.strip_prefix('\''))
            .is_some_and(|lifetime| {
                // 未声明 edition 时保留旧版合法名称及生命周期专用名称
                ascii_identifier_is_valid(lifetime)
                    && (matches!(
                        lifetime,
                        "static" | "union" | "async" | "await" | "dyn" | "try"
                    ) || !callable_is_reserved(
                        SourceProfile::Rust,
                        lifetime,
                    ))
            })
}

/// 校验 Rust trait 路径
fn rust_trait_path_is_valid(path: &str) -> bool {
    let mut segments = path.split("::");
    let Some(first) = segments.next() else {
        return false;
    };
    let first_valid = if matches!(first, "crate" | "self" | "super" | "Self") {
        segments.next().is_some_and(rust_callable_spelling_is_valid)
    } else {
        rust_callable_spelling_is_valid(first)
    };
    first_valid && segments.all(rust_callable_spelling_is_valid)
}

/// 识别支持的 C++ 转换目标类型
fn cplusplus_conversion_type_is_valid(surface: &str) -> bool {
    STANDARD_LAW
        .admission
        .cplusplus_conversion_types
        .split_ascii_whitespace()
        .any(|value| value == surface)
        || surface.split("::").all(|segment| {
            ascii_identifier_is_valid(segment)
                && !callable_is_reserved(SourceProfile::Cplusplus, segment)
        })
}

/// 校验 C、C++ 和 Rust 共用的 ASCII 标识符
fn ascii_identifier_is_valid(spelling: &str) -> bool {
    let mut characters = spelling.chars();
    characters.next().is_some_and(|character| {
        character.is_ascii_alphabetic() || character == '_'
    }) && characters
        .all(|character| character.is_ascii_alphanumeric() || character == '_')
}
/// 识别与关键字重名的函数
pub(crate) fn callable_is_reserved(
    profile: SourceProfile,
    spelling: &str,
) -> bool {
    STANDARD_LAW
        .admission
        .reserved_callables
        .iter()
        .find(|(key, _)| *key == profile.key())
        .is_some_and(|(_, values)| {
            values
                .split_ascii_whitespace()
                .any(|value| value == spelling)
        })
}
/// 构建量值后缀表
fn compile_quantity_facts(
    concepts: BTreeMap<String, Vec<String>>,
    law: &AdmissionLaw,
) -> Result<BTreeMap<String, BTreeSet<String>>, ReviewRejection> {
    if concepts.iter().any(|(concept, suffixes)| {
        let mut seen = BTreeSet::new();
        !quantity_spelling_is_valid(concept, law.concept_segments)
            || law.require_unique_nonempty_suffixes && suffixes.is_empty()
            || suffixes.iter().any(|suffix| {
                !quantity_spelling_is_valid(suffix, law.suffix_segments)
                    || law.require_unique_nonempty_suffixes
                        && !seen.insert(suffix.as_str())
            })
    }) {
        return Err(ReviewRejection::new(
            "authority.quantity",
            "quantity registrations must be unique nonempty lower-snake rows",
        ));
    }
    Ok(concepts
        .into_iter()
        .map(|(concept, suffixes)| (concept, suffixes.into_iter().collect()))
        .collect())
}

/// 校验量值名称与后缀的小写下划线格式
fn quantity_spelling_is_valid(
    spelling: &str,
    law: QuantitySegmentLaw,
) -> bool {
    spelling.split('_').all(|segment| {
        let digits = segment
            .trim_start_matches(|letter: char| letter.is_ascii_lowercase());
        digits.len() < segment.len()
            && (digits.is_empty()
                || matches!(law, QuantitySegmentLaw::AsciiLowercaseThenDigits)
                    && digits.bytes().all(|byte| byte.is_ascii_digit()))
    })
}
const PYTHON_DIRECTIVES: [DirectiveLaw; 5] = [
    DirectiveLaw("pragma: no cover", DirectiveArgumentForm::Exact),
    DirectiveLaw("fmt: skip", DirectiveArgumentForm::Exact),
    DirectiveLaw("type: ignore", DirectiveArgumentForm::BracketedCodes),
    DirectiveLaw("pyright: ignore", DirectiveArgumentForm::BracketedCodes),
    DirectiveLaw("noqa", DirectiveArgumentForm::ColonCodes),
];
const NATIVE_DIRECTIVES: [DirectiveLaw; 2] = [
    DirectiveLaw("IWYU pragma: keep", DirectiveArgumentForm::Exact),
    DirectiveLaw("NOLINT", DirectiveArgumentForm::ParenthesizedCodes),
];
const NATIVE_DIRECTIVE_CARRIERS: [DirectiveCarrier; 2] =
    [DirectiveCarrier("//", ""), DirectiveCarrier("/*", "*/")];
const PYTHON_HEADINGS: [HeadingLaw; 4] = [
    HeadingLaw("Args:", DocumentationRole::Arguments),
    HeadingLaw("Returns:", DocumentationRole::Returns),
    HeadingLaw("Raises:", DocumentationRole::Failures),
    HeadingLaw("Attributes:", DocumentationRole::Ownership),
];
const RUST_HEADINGS: [HeadingLaw; 5] = [
    HeadingLaw("# Arguments", DocumentationRole::Arguments),
    HeadingLaw("# Returns", DocumentationRole::Returns),
    HeadingLaw("# Errors", DocumentationRole::Failures),
    HeadingLaw("# Panics", DocumentationRole::Panics),
    HeadingLaw("# Safety", DocumentationRole::Safety),
];
const NATIVE_HEADINGS: [HeadingLaw; 6] = [
    HeadingLaw("模板参数：", DocumentationRole::TemplateParameters),
    HeadingLaw("参数：", DocumentationRole::Arguments),
    HeadingLaw("返回：", DocumentationRole::Returns),
    HeadingLaw("错误：", DocumentationRole::Failures),
    HeadingLaw("所有权：", DocumentationRole::Ownership),
    HeadingLaw("效果：", DocumentationRole::Effect),
];
const STANDARD_LAW: StandardLaw = StandardLaw {
    admission: AdmissionLaw {
        fixed_source_profiles: [
            ("py", "python"),
            ("rs", "rust"),
            ("c", "c"),
            ("h", "header"),
            ("cc", "cpp"),
            ("cpp", "cpp"),
            ("cxx", "cpp"),
            ("hpp", "cpp"),
            ("hh", "cpp"),
            ("hxx", "cpp"),
        ],
        reserved_callables: [
            (
                "c",
                "__alignof __alignof__ __asm __asm__ __attribute __attribute__ __based __cdecl __clrcall __declspec __except __extension__ __fastcall __finally __forceinline __inline __inline__ __leave __restrict __restrict__ __sptr __stdcall __thiscall __thread __try __unaligned __uptr __vectorcall __volatile__ _Alignas _alignof _Alignof _Atomic _Generic _Nonnull _Noreturn _unaligned alignas alignof asm auto bool break case char char16_t char32_t char64_t char8_t charptr_t const constexpr continue default defined do double else enum extern false FALSE float for goto if inline int int16_t int32_t int64_t int8_t intptr_t long max_align_t noreturn NULL nullptr nullptr_t offsetof ptrdiff_t register restrict return short signed size_t sizeof ssize_t static struct switch thread_local TRUE true typedef uint16_t uint32_t uint64_t uint8_t uintptr_t union unsigned void volatile while",
            ),
            (
                "cpp",
                "__alignof __alignof__ __asm __asm__ __attribute __attribute__ __based __cdecl __clrcall __declspec __except __extension__ __fastcall __finally __forceinline __inline __inline__ __leave __restrict __restrict__ __sptr __stdcall __thiscall __thread __try __unaligned __uptr __vectorcall __volatile__ _Alignas _Alignof _alignof _Atomic _Generic _Nonnull _Noreturn _unaligned alignas alignof and and_eq asm auto bitand bitor bool break case catch char char16_t char32_t char64_t char8_t charptr_t class co_await co_return co_yield compl concept const consteval constexpr constinit continue decltype default defined delete do double else enum explicit export extern FALSE false final float for friend goto if import inline int int16_t int32_t int64_t int8_t intptr_t long max_align_t module mutable namespace new noexcept noreturn not not_eq NULL nullptr nullptr_t offsetof operator or or_eq override private protected ptrdiff_t public register requires restrict return short signed size_t sizeof ssize_t static static_assert struct switch template this thread_local throw true TRUE try typedef typename uint16_t uint32_t uint64_t uint8_t uintptr_t union unsigned using virtual void volatile while xor xor_eq",
            ),
            (
                "rust",
                "as async await break const continue crate dyn else enum extern false fn for if impl in let loop match mod move mut pub ref return self Self static struct super trait true try type union unsafe use where while abstract become box do final macro override priv typeof unsized virtual yield",
            ),
        ],
        forbidden_rust_raw_callables: "_ crate self Self super",
        cplusplus_conversion_types: "bool char char8_t char16_t char32_t char64_t charptr_t double float int int8_t int16_t int32_t int64_t intptr_t long max_align_t nullptr_t ptrdiff_t short signed size_t ssize_t uint8_t uint16_t uint32_t uint64_t uintptr_t unsigned void",
        external_fixed_profile: "rust",
        external_fixed_role: "function",
        concept_segments: QuantitySegmentLaw::AsciiLowercase,
        suffix_segments: QuantitySegmentLaw::AsciiLowercaseThenDigits,
        require_unique_nonempty_suffixes: true,
    },
    project_fact_revision: 2,
    candidate: CandidateLaw {
        matching: "rust_unicode_lowercase_exact_token",
        named_tokens: [
            "alpha", "beta", "chi", "delta", "epsilon", "eta", "gamma",
            "iota", "kappa", "lambda", "mu", "nu", "omega", "omicron", "phi",
            "pi", "psi", "rho", "sigma", "tau", "theta", "upsilon", "xi",
            "zeta",
        ],
        single_character: true,
    },
    prefix: PrefixLaw {
        allowed: [
            "maximum", "minimum", "should", "lower", "needs", "upper", "can",
            "has", "is",
        ],
        forbidden: ["max", "min"],
        allow_compound: false,
    },
    narrative: NarrativeLaw {
        cjk_ranges: [('\u{3400}', '\u{4dbf}'), ('\u{4e00}', '\u{9fff}')],
        minimum_cjk_run: 2,
        blank_lines_after_summary: 1,
        forbidden_terminators: ['。', '.'],
        review_required_characters: ['(', ')', '（', '）'],
    },
    directive_codes: DirectiveCodeLaw {
        separator: ',',
        allow_ascii_alphanumeric: true,
        punctuation: "_-.",
    },
    profiles: [
        ProfileLaw {
            identity: "python",
            observation_method: "tree-sitter-python@0.25.0+direct-source-facts-v3",
            documentation: DocumentationLaw {
                carrier: DocumentationCarrierLaw::PythonSuite,
                summary: SummaryLocation::FirstLine,
                headings: &PYTHON_HEADINGS,
                heading_prefix: None,
                empty_role: "无",
                fields: StructuredFieldLaw {
                    roles: &[
                        DocumentationRole::Arguments,
                        DocumentationRole::Returns,
                        DocumentationRole::Failures,
                    ],
                    prefix: "",
                    delimiter: ':',
                    padding: ' ',
                    alignment_gap: 1,
                    exact_identity: true,
                    require_description: true,
                },
            },
            return_surface: ReturnSurfaceLaw {
                no_value: &["None"],
                never: &[
                    "Never",
                    "NoReturn",
                    "typing.Never",
                    "typing.NoReturn",
                ],
                never_attribute: None,
                unknown_blocks_documentation: true,
                never_documentation: None,
            },
            dependency: DependencyProfileLaw::Python {
                scope_revision: 3,
                order_revision: 5,
                within_tier_blank_lines: 0,
                cross_tier_blank_lines: 1,
                mixed_class_blocked: "Python mixed-class import statement layout is unsupported; Authority classification cannot enable this capability",
                classification_blocked: "Python dependency classification is absent from Authority",
            },
            directive_carriers: &[DirectiveCarrier("#", "")],
            directives: &PYTHON_DIRECTIVES,
        },
        ProfileLaw {
            identity: "rust",
            observation_method: "tree-sitter-rust@0.24.2+direct-source-facts-v3",
            documentation: DocumentationLaw {
                carrier: DocumentationCarrierLaw::RustOuter,
                summary: SummaryLocation::FirstNonempty,
                headings: &RUST_HEADINGS,
                heading_prefix: Some("# "),
                empty_role: "- 无",
                fields: StructuredFieldLaw {
                    roles: &[DocumentationRole::Arguments],
                    prefix: "- ",
                    delimiter: '：',
                    padding: ' ',
                    alignment_gap: 1,
                    exact_identity: true,
                    require_description: true,
                },
            },
            return_surface: ReturnSurfaceLaw {
                no_value: &["()"],
                never: &["!"],
                never_attribute: None,
                unknown_blocks_documentation: true,
                never_documentation: Some("- 不返回"),
            },
            dependency: DependencyProfileLaw::Rust {
                scope_revision: 2,
                order_revision: 4,
                within_group_blank_lines: 0,
                unknown_use_blocked: "Rust use-tree contains unsupported direct syntax",
            },
            directive_carriers: &[],
            directives: &[],
        },
        ProfileLaw {
            identity: "c",
            observation_method: "tree-sitter-c@0.24.2+direct-source-facts-v3",
            documentation: DocumentationLaw {
                carrier: DocumentationCarrierLaw::NativeAdjacent,
                summary: SummaryLocation::FirstNonempty,
                headings: &NATIVE_HEADINGS,
                heading_prefix: None,
                empty_role: "- 无",
                fields: StructuredFieldLaw {
                    roles: &[DocumentationRole::Arguments],
                    prefix: "- ",
                    delimiter: '：',
                    padding: ' ',
                    alignment_gap: 1,
                    exact_identity: true,
                    require_description: true,
                },
            },
            return_surface: ReturnSurfaceLaw {
                no_value: &["void"],
                never: &["_Noreturn"],
                never_attribute: Some("noreturn"),
                unknown_blocks_documentation: true,
                never_documentation: None,
            },
            dependency: DependencyProfileLaw::Procedural {
                unavailable_blocked: "C/C++ dependency target and preprocessing analysis is unsupported; the current Authority schema has no input for this capability",
            },
            directive_carriers: &NATIVE_DIRECTIVE_CARRIERS,
            directives: &NATIVE_DIRECTIVES,
        },
        ProfileLaw {
            identity: "cpp",
            observation_method: "tree-sitter-cpp@8b5b49eb+direct-source-facts-v3",
            documentation: DocumentationLaw {
                carrier: DocumentationCarrierLaw::NativeAdjacent,
                summary: SummaryLocation::FirstNonempty,
                headings: &NATIVE_HEADINGS,
                heading_prefix: None,
                empty_role: "- 无",
                fields: StructuredFieldLaw {
                    roles: &[
                        DocumentationRole::TemplateParameters,
                        DocumentationRole::Arguments,
                    ],
                    prefix: "- ",
                    delimiter: '：',
                    padding: ' ',
                    alignment_gap: 1,
                    exact_identity: true,
                    require_description: true,
                },
            },
            return_surface: ReturnSurfaceLaw {
                no_value: &["void"],
                never: &[],
                never_attribute: Some("noreturn"),
                unknown_blocks_documentation: true,
                never_documentation: None,
            },
            dependency: DependencyProfileLaw::Cplusplus {
                scope_revision: 3,
                module_placement_revision: 3,
                unavailable_blocked: "C/C++ dependency target and preprocessing analysis is unsupported; the current Authority schema has no input for this capability",
            },
            directive_carriers: &NATIVE_DIRECTIVE_CARRIERS,
            directives: &NATIVE_DIRECTIVES,
        },
    ],
    rules: [
        RuleLaw {
            operator: RuleOperator::SourceParseability,
            identity: "source.parseability",
            grade: FindingGrade::HardViolation,
            message: "managed source must satisfy its pinned Profile parseability contract",
            question: None,
            semantic_revision: 1,
            chapter: "Structure",
            presentation_contract: "source_structure",
            rank: 0,
        },
        RuleLaw {
            operator: RuleOperator::SourceTrailingComment,
            identity: "source.trailing_comment",
            grade: FindingGrade::HardViolation,
            message: "ordinary comments must not share a physical line with code",
            question: None,
            semantic_revision: 2,
            chapter: "Structure",
            presentation_contract: "source_structure",
            rank: 1,
        },
        RuleLaw {
            operator: RuleOperator::IdentifierCandidate,
            identity: "identifier.candidate",
            grade: FindingGrade::ReviewRequired,
            message: "candidate symbolic form requires an Authority-backed rename",
            question: Some("该符号对应哪个完整 Canonical Concept？"),
            semantic_revision: 4,
            chapter: "Name",
            presentation_contract: "identifier_declaration",
            rank: 7,
        },
        RuleLaw {
            operator: RuleOperator::IdentifierReserved,
            identity: "identifier.reserved",
            grade: FindingGrade::HardViolation,
            message: "project declaration uses a language-reserved identifier form",
            question: None,
            semantic_revision: 4,
            chapter: "Name",
            presentation_contract: "identifier_declaration",
            rank: 8,
        },
        RuleLaw {
            operator: RuleOperator::IdentifierCanonicalForm,
            identity: "identifier.canonical_form",
            grade: FindingGrade::HardViolation,
            message: "identifier does not satisfy its language-local canonical form",
            question: None,
            semantic_revision: 5,
            chapter: "Name",
            presentation_contract: "identifier_declaration",
            rank: 9,
        },
        RuleLaw {
            operator: RuleOperator::IdentifierRepresentationSuffix,
            identity: "identifier.representation_suffix",
            grade: FindingGrade::HardViolation,
            message: "quantity-bearing value must use its registered representation suffix",
            question: None,
            semantic_revision: 5,
            chapter: "Name",
            presentation_contract: "identifier_declaration",
            rank: 10,
        },
        RuleLaw {
            operator: RuleOperator::IdentifierUnknownToken,
            identity: "identifier.unknown_token",
            grade: FindingGrade::ReviewRequired,
            message: "identifier contains a token absent from the compiled vocabulary",
            question: Some("该 token 是否应先加入 Authority 并重新审查？"),
            semantic_revision: 4,
            chapter: "Name",
            presentation_contract: "identifier_declaration",
            rank: 11,
        },
        RuleLaw {
            operator: RuleOperator::DocumentationCarrier,
            identity: "documentation.carrier",
            grade: FindingGrade::HardViolation,
            message: "documentation subject has a missing or forbidden profile carrier",
            question: None,
            semantic_revision: 3,
            chapter: "Explain",
            presentation_contract: "callable_documentation",
            rank: 12,
        },
        RuleLaw {
            operator: RuleOperator::DocumentationSummary,
            identity: "documentation.summary",
            grade: FindingGrade::HardViolation,
            message: "documentation carrier must contain a non-empty summary",
            question: None,
            semantic_revision: 5,
            chapter: "Explain",
            presentation_contract: "callable_documentation",
            rank: 13,
        },
        RuleLaw {
            operator: RuleOperator::DocumentationTerminator,
            identity: "documentation.punctuation",
            grade: FindingGrade::HardViolation,
            message: "source documentation prose must not contain Chinese full stops or English sentence-ending periods",
            question: None,
            semantic_revision: 5,
            chapter: "Explain",
            presentation_contract: "callable_documentation",
            rank: 14,
        },
        RuleLaw {
            operator: RuleOperator::DocumentationPublicContract,
            identity: "documentation.public_contract",
            grade: FindingGrade::HardViolation,
            message: "callable documentation must satisfy applicable controlled roles in profile order",
            question: None,
            semantic_revision: 8,
            chapter: "Explain",
            presentation_contract: "callable_documentation",
            rank: 15,
        },
        RuleLaw {
            operator: RuleOperator::DocumentationSafety,
            identity: "documentation.safety",
            grade: FindingGrade::HardViolation,
            message: "unsafe Rust subject must provide a non-empty # Safety section",
            question: None,
            semantic_revision: 6,
            chapter: "Explain",
            presentation_contract: "callable_documentation",
            rank: 16,
        },
        RuleLaw {
            operator: RuleOperator::DependencyWildcard,
            identity: "dependency.wildcard",
            grade: FindingGrade::HardViolation,
            message: "wildcard dependency binding is forbidden",
            question: None,
            semantic_revision: 1,
            chapter: "Relate",
            presentation_contract: "dependency_declaration",
            rank: 4,
        },
        RuleLaw {
            operator: RuleOperator::DependencyModulePlacement,
            identity: "dependency.module_placement",
            grade: FindingGrade::HardViolation,
            message: "C++ module import must precede ordinary top-level declarations",
            question: None,
            semantic_revision: 1,
            chapter: "Relate",
            presentation_contract: "dependency_declaration",
            rank: 5,
        },
        RuleLaw {
            operator: RuleOperator::DependencyOrder,
            identity: "dependency.order",
            grade: FindingGrade::HardViolation,
            message: "dependencies must follow the language-local canonical order",
            question: None,
            semantic_revision: 1,
            chapter: "Relate",
            presentation_contract: "dependency_declaration",
            rank: 6,
        },
        RuleLaw {
            operator: RuleOperator::SourceCommentPunctuation,
            identity: "source.comment_punctuation",
            grade: FindingGrade::HardViolation,
            message: "ordinary comment prose must not contain Chinese full stops or English sentence-ending periods",
            question: None,
            semantic_revision: 1,
            chapter: "Structure",
            presentation_contract: "source_structure",
            rank: 2,
        },
        RuleLaw {
            operator: RuleOperator::SourceCommentParenthesized,
            identity: "source.comment_parentheses",
            grade: FindingGrade::ReviewRequired,
            message: "普通注释正文中的中英文圆括号需确认技术必要性",
            question: Some(
                "这些圆括号是否表达必须保留的形状、公式或其他技术信息？请确认必要性；确认本身不清除待确认问题",
            ),
            semantic_revision: 1,
            chapter: "Structure",
            presentation_contract: "source_structure",
            rank: 3,
        },
        RuleLaw {
            operator: RuleOperator::DocumentationParenthesized,
            identity: "documentation.parentheses",
            grade: FindingGrade::ReviewRequired,
            message: "源码文档正文中的中英文圆括号需确认技术必要性",
            question: Some(
                "这些圆括号是否表达必须保留的形状、公式或其他技术信息？请确认必要性；确认本身不清除待确认问题",
            ),
            semantic_revision: 1,
            chapter: "Explain",
            presentation_contract: "callable_documentation",
            rank: 17,
        },
    ],
};
/// 构建固定的章节顺序
fn standard_presentation() -> PresentationPlan {
    let mut rules: Vec<_> = STANDARD_LAW.rules.iter().collect();
    rules.sort_by_key(|rule| rule.rank);
    let chapters = rules
        .chunk_by(|left, right| {
            left.chapter == right.chapter
                && left.presentation_contract == right.presentation_contract
        })
        .map(|rules| {
            let first = rules[0];
            let profiles = ["c", "cpp", "python", "rust"]
                .into_iter()
                .map(|profile| {
                    let cell = PresentationCell::Supported {
                        contract: first.presentation_contract.to_owned(),
                    };
                    (profile.to_owned(), cell)
                })
                .collect();
            PresentationChapter {
                chapter: first.chapter.to_owned(),
                rules: rules
                    .iter()
                    .map(|rule| rule.identity.to_owned())
                    .collect(),
                profiles,
            }
        })
        .collect();
    PresentationPlan { chapters }
}

/// 计算规则与项目事实的语义摘要
///
/// 直接哈希序列化字节，不添加前缀
/// 序列化失败时返回 `authority.identity`
fn law_digest(facts: &ProjectFacts) -> Result<[u8; 32], ReviewRejection> {
    let law = SemanticLaw {
        standard: &STANDARD_LAW,
        project: facts,
    };
    let bytes = serde_json::to_vec(&law).map_err(|error| {
        ReviewRejection::new(
            "authority.identity",
            format!("compiled Authority Law failed to serialize: {error}"),
        )
    })?;
    let mut hasher = blake3::Hasher::new_derive_key(
        "github.com/HIT-SudoMaker/CSU authority law semantic identity",
    );
    hasher.update(&bytes);
    Ok(*hasher.finalize().as_bytes())
}
/// 统一登记和查询时的词元大小写
fn lowercase_token(token: &str) -> String {
    token.to_lowercase()
}
/// 查询语言规则
pub(crate) fn profile_law(language: &str) -> &'static ProfileLaw {
    STANDARD_LAW
        .profiles
        .iter()
        .find(|profile| profile.identity == language)
        .expect("captured source has one supported Profile")
}
/// 获取共用的正文规则
pub(crate) fn narrative_law() -> &'static NarrativeLaw {
    &STANDARD_LAW.narrative
}
/// 校验并规范化相对路径
pub(crate) fn normalize_relative_path(
    path: &str,
) -> Result<String, ReviewRejection> {
    let path = path.replace('\\', "/");
    let bytes = path.as_bytes();
    let has_platform_prefix = bytes.get(1) == Some(&b':')
        && bytes.first().is_some_and(u8::is_ascii_alphabetic);
    if path.is_empty()
        || path.starts_with('/')
        || has_platform_prefix
        || path.split('/').any(|part| matches!(part, "" | "." | ".."))
    {
        return Err(ReviewRejection::new(
            "request.path",
            format!("invalid relative path {path:?}"),
        ));
    }
    Ok(path)
}
