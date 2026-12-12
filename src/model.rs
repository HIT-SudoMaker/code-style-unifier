use crate::authority::ReviewRejection;
use serde::Deserialize;
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::Path;

pub(crate) const REVIEW_SCHEMA_VERSION: u32 = 4;
/// 关联相对路径与原始字节
#[derive(Clone, Copy, Debug)]
pub struct SourceDocument<'source> {
    /// 文档集内的相对路径
    pub relative_path: &'source str,
    /// 原始源码字节
    pub bytes: &'source [u8],
}
/// 要求路径规范化后互不重复
#[derive(Clone, Copy, Debug)]
pub struct DocumentSet<'snapshot> {
    /// 非空版本标识，参与 Seal 计算
    pub revision: &'snapshot str,
    /// 该版本的全部文档
    pub documents: &'snapshot [SourceDocument<'snapshot>],
}
/// 跳过工作区内的非受管文件，拒绝含非受管文件的文档集
#[derive(Clone, Copy, Debug)]
pub enum ReviewInput<'review> {
    /// 扫描工作区
    Workspace(&'review Path),
    /// 审查内存文档集
    Documents(DocumentSet<'review>),
}
/// 仅在检查完整且没有问题时返回 `Clean`
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Disposition {
    /// 检查完整，无问题
    Clean,
    /// 检查完整，有问题
    Findings,
    /// 检查受阻，保留已发现的问题
    Incomplete,
    /// 拒绝无效输入
    Rejected,
    /// 执行失败
    Failed,
}
/// 区分检查完成与检查受阻
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum Completion {
    /// 全部检查完成
    Complete = 0,
    /// 至少一类检查受阻
    Incomplete = 1,
}
/// 区分硬违规和待确认项
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum FindingGrade {
    /// 违反规范，必须修复
    HardViolation = 0,
    /// 需负责人确认
    ReviewRequired = 1,
}
/// 分开记录观察事实和规则说明
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Finding {
    pub(crate) rule: &'static str,
    pub(crate) grade: FindingGrade,
    pub(crate) path: std::sync::Arc<str>,
    pub(crate) line: usize,
    pub(crate) column: usize,
    pub(crate) subject: String,
    pub(crate) observation: String,
    pub(crate) question: Option<&'static str>,
    pub(crate) message: &'static str,
    #[serde(skip)]
    pub(crate) presentation: (u8, &'static str),
}
impl Finding {
    /// 获取规则标识
    ///
    /// # Arguments
    /// - 无
    /// # Returns
    /// - 稳定的规则标识符
    /// # Errors
    /// - 无
    pub fn rule(&self) -> &str {
        self.rule
    }
    /// 读取问题等级
    ///
    /// # Arguments
    /// - 无
    /// # Returns
    /// - 硬违规或待确认项
    /// # Errors
    /// - 无
    pub fn grade(&self) -> FindingGrade {
        self.grade
    }
    /// 定位源文件
    ///
    /// # Arguments
    /// - 无
    /// # Returns
    /// - 规范化相对路径
    /// # Errors
    /// - 无
    pub fn path(&self) -> &str {
        &self.path
    }
    /// 定位源码行
    ///
    /// # Arguments
    /// - 无
    /// # Returns
    /// - 从 1 开始的行号
    /// # Errors
    /// - 无
    pub fn line(&self) -> usize {
        self.line
    }
    /// 读取字节列号
    ///
    /// # Arguments
    /// - 无
    /// # Returns
    /// - 从 1 开始的列号，每个字节占一列
    /// # Errors
    /// - 无
    pub fn column(&self) -> usize {
        self.column
    }
    /// 识别检查对象
    ///
    /// # Arguments
    /// - 无
    /// # Returns
    /// - 名称、声明或位置标记
    /// # Errors
    /// - 无
    pub fn subject(&self) -> &str {
        &self.subject
    }
    /// 提取触发规则的源码事实
    ///
    /// # Arguments
    /// - 无
    /// # Returns
    /// - 该问题的观察记录
    /// # Errors
    /// - 无
    pub fn observation(&self) -> &str {
        &self.observation
    }
    /// 提取待确认问题
    ///
    /// # Arguments
    /// - 无
    /// # Returns
    /// - 负责人需回答的问题，硬违规返回 `None`
    /// # Errors
    /// - 无
    pub fn question(&self) -> Option<&str> {
        self.question
    }
    /// 读取规则说明
    ///
    /// # Arguments
    /// - 无
    /// # Returns
    /// - 规则共用的提示文本
    /// # Errors
    /// - 无
    pub fn message(&self) -> &str {
        self.message
    }
}
/// 按类别记录数量或受阻原因
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum FactFamily {
    /// 捕获源码
    Capture = 0,
    /// 统计物理行
    PhysicalLines = 1,
    /// 解析语法结构
    Structure = 2,
    /// 检查标识符
    Identifier = 3,
    /// 检查文档
    Documentation = 4,
    /// 检查依赖声明
    DependencyDeclaration = 5,
}
/// 区分未发现对象与无法检查
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "state", content = "value", rename_all = "snake_case")]
pub enum FactFamilyState {
    /// 记录事实数量，允许为零
    Complete(u32),
    /// 记录受阻原因
    Blocked(String),
}
/// 汇总单个文件的可用事实
pub(crate) enum FamilyClosure {
    CaptureBlocked(String),
    SourceRejected {
        physical_lines: u32,
        reason: String,
    },
    Observed {
        physical_lines: u32,
        identifier: FactFamilyState,
        documentation: FactFamilyState,
        dependency: FactFamilyState,
    },
}
impl FamilyClosure {
    /// 保留语法损坏文件的捕获和行数记录
    fn state(&self, family: FactFamily) -> FactFamilyState {
        match self {
            Self::CaptureBlocked(reason) => {
                FactFamilyState::Blocked(reason.clone())
            }
            Self::SourceRejected {
                physical_lines,
                reason,
            } => match family {
                FactFamily::Capture => FactFamilyState::Complete(1),
                FactFamily::PhysicalLines => {
                    FactFamilyState::Complete(*physical_lines)
                }
                _ => FactFamilyState::Blocked(reason.clone()),
            },
            Self::Observed {
                physical_lines,
                identifier,
                documentation,
                dependency,
            } => match family {
                FactFamily::Capture | FactFamily::Structure => {
                    FactFamilyState::Complete(1)
                }
                FactFamily::PhysicalLines => {
                    FactFamilyState::Complete(*physical_lines)
                }
                FactFamily::Identifier => identifier.clone(),
                FactFamily::Documentation => documentation.clone(),
                FactFamily::DependencyDeclaration => dependency.clone(),
            },
        }
    }
}
/// 保留读取失败文件的记录
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct CompactCoverage {
    pub(crate) files: Vec<FileCoverage>,
}
impl CompactCoverage {
    /// 读取各文件的覆盖记录
    ///
    /// # Arguments
    /// - 无
    /// # Returns
    /// - 按规范化路径排序的记录
    /// # Errors
    /// - 无
    pub fn files(&self) -> &[FileCoverage] {
        &self.files
    }
    /// 检查是否存在受阻项
    pub(crate) fn completion(&self) -> Completion {
        if self
            .files
            .iter()
            .flat_map(FileCoverage::families)
            .any(|(_, state)| matches!(state, FactFamilyState::Blocked(_)))
        {
            Completion::Incomplete
        } else {
            Completion::Complete
        }
    }
}
/// 记录单个文件的六类检查状态
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct FileCoverage {
    pub(crate) path: String,
    pub(crate) families: [(FactFamily, FactFamilyState); 6],
}
impl FileCoverage {
    /// 按固定顺序汇总六类状态
    pub(crate) fn close(path: String, closure: FamilyClosure) -> Self {
        let families = [
            FactFamily::Capture,
            FactFamily::PhysicalLines,
            FactFamily::Structure,
            FactFamily::Identifier,
            FactFamily::Documentation,
            FactFamily::DependencyDeclaration,
        ]
        .map(|family| (family, closure.state(family)));
        Self { path, families }
    }
    /// 定位受检文件
    ///
    /// # Arguments
    /// - 无
    /// # Returns
    /// - 规范化相对路径
    /// # Errors
    /// - 无
    pub fn path(&self) -> &str {
        &self.path
    }
    /// 读取分类检查结果
    ///
    /// # Arguments
    /// - 无
    /// # Returns
    /// - 按 `FactFamily` 顺序排列的六组类别与状态
    /// # Errors
    /// - 无
    pub fn families(&self) -> &[(FactFamily, FactFamilyState)] {
        &self.families
    }
}
#[cfg(test)]
mod coverage {
    use super::CompactCoverage;
    use super::Completion;
    use super::FactFamilyState;
    use super::FamilyClosure;
    use super::FileCoverage;

    /// 验证读取失败会阻断全部检查
    #[test]
    fn capture_blocked_closes_all_families() {
        let file = FileCoverage::close(
            "src/value.py".to_owned(),
            FamilyClosure::CaptureBlocked("capture failed".to_owned()),
        );
        assert_eq!(file.families().len(), 6);
        assert!(file.families().iter().all(|(_, state)| {
            matches!(state, FactFamilyState::Blocked(reason) if reason == "capture failed")
        }));
        assert_eq!(
            CompactCoverage { files: vec![file] }.completion(),
            Completion::Incomplete
        );
    }
}
/// 记录工作量，计数不参与 Seal 计算
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
pub struct ReviewMetrics {
    /// 成功捕获的文件数，含内存文档
    pub files_read: u64,
    /// 物理行扫描次数，不计哈希和 UTF-8 校验
    pub byte_sweeps: u64,
    /// 结构解析次数，跳过无效 UTF-8
    pub structural_parses: u64,
}
/// 绑定文件清单与根路径或版本标识
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum ReviewedScope {
    /// 内存文档快照
    Documents {
        /// 版本标识
        revision: String,
        /// 规范化相对路径列表
        files: Vec<String>,
    },
    /// 工作区快照
    Workspace {
        /// 规范化绝对路径
        root: String,
        /// 规范化相对路径列表
        files: Vec<String>,
    },
}
/// 核对检查完整性，见 [Self::completion]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SealedReview {
    pub(crate) scope: ReviewedScope,
    pub(crate) coverage: CompactCoverage,
    pub(crate) findings: Vec<Finding>,
    pub(crate) metrics: ReviewMetrics,
    pub(crate) semantic_authority_digest: String,
    pub(crate) snapshot_digest: String,
    pub(crate) seal: String,
    pub(crate) presentation: PresentationPlan,
}
/// 记录语言支持状态
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum PresentationCell {
    Supported { contract: String },
}
/// 关联章节、规则和语言
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct PresentationChapter {
    pub(crate) chapter: String,
    pub(crate) rules: Vec<String>,
    pub(crate) profiles: BTreeMap<String, PresentationCell>,
}
/// 保存展示顺序，不参与摘要计算
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct PresentationPlan {
    pub(crate) chapters: Vec<PresentationChapter>,
}
impl SealedReview {
    /// 获取审查范围
    ///
    /// # Arguments
    /// - 无
    /// # Returns
    /// - 文件清单与根路径或版本标识
    /// # Errors
    /// - 无
    pub fn scope(&self) -> &ReviewedScope {
        &self.scope
    }
    /// 判断检查完整性
    ///
    /// # Arguments
    /// - 无
    /// # Returns
    /// - 有受阻项时返回 `Incomplete`，否则返回 `Complete`
    /// # Errors
    /// - 无
    pub fn completion(&self) -> Completion {
        self.coverage.completion()
    }
    /// 读取覆盖记录
    ///
    /// # Arguments
    /// - 无
    /// # Returns
    /// - 每个文件的检查计数或受阻原因
    /// # Errors
    /// - 无
    pub fn coverage(&self) -> &CompactCoverage {
        &self.coverage
    }
    /// 读取已发现的问题
    ///
    /// # Arguments
    /// - 无
    /// # Returns
    /// - 按等级、路径、行、列、规则和对象排序的问题列表
    /// # Errors
    /// - 无
    pub fn findings(&self) -> &[Finding] {
        &self.findings
    }
    /// 读取工作量计数
    ///
    /// # Arguments
    /// - 无
    /// # Returns
    /// - 捕获、行扫描和解析次数
    /// # Errors
    /// - 无
    pub fn metrics(&self) -> ReviewMetrics {
        self.metrics
    }
    /// 获取封存摘要
    ///
    /// # Arguments
    /// - 无
    /// # Returns
    /// - 十六进制 Seal，不含工作量和展示布局
    /// # Errors
    /// - 无
    pub fn seal(&self) -> &str {
        &self.seal
    }
    /// 序列化封存结果
    ///
    /// # Arguments
    /// - 无
    /// # Returns
    /// - 含完整覆盖记录和工作量的 JSON 字节
    /// # Errors
    /// - 无
    pub fn canonical_bytes(&self) -> Vec<u8> {
        #[derive(Serialize)]
        struct CanonicalReview<'review> {
            schema_version: u32,
            scope: &'review ReviewedScope,
            completion: Completion,
            coverage: &'review CompactCoverage,
            findings: &'review [Finding],
            metrics: ReviewMetrics,
            semantic_authority_digest: &'review str,
            snapshot_digest: &'review str,
            seal: &'review str,
        }
        serde_json::to_vec(&CanonicalReview {
            schema_version: REVIEW_SCHEMA_VERSION,
            scope: &self.scope,
            completion: self.completion(),
            coverage: &self.coverage,
            findings: &self.findings,
            metrics: self.metrics,
            semantic_authority_digest: &self.semantic_authority_digest,
            snapshot_digest: &self.snapshot_digest,
            seal: &self.seal,
        })
        .expect("sealed review is serializable")
    }
}
/// 说明无法封存的原因
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReviewFailure {
    code: String,
    message: String,
}
impl ReviewFailure {
    /// 创建执行错误
    pub(crate) fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_owned(),
            message: message.into(),
        }
    }
    /// 获取失败代码
    ///
    /// # Arguments
    /// - 无
    /// # Returns
    /// - 供程序匹配的错误代码
    /// # Errors
    /// - 无
    pub fn code(&self) -> &str {
        &self.code
    }
    /// 读取失败原因
    ///
    /// # Arguments
    /// - 无
    /// # Returns
    /// - 供排查的错误详情
    /// # Errors
    /// - 无
    pub fn message(&self) -> &str {
        &self.message
    }
}
/// 读取审查结论，见 [Self::disposition]
#[derive(Clone, Debug)]
pub enum ReviewTerminal {
    /// 拒绝项目事实或源码请求
    Rejected(ReviewRejection),
    /// 报告执行错误
    Failed(ReviewFailure),
    /// 保留封存结果，允许部分检查受阻
    Sealed(SealedReview),
}
impl ReviewTerminal {
    /// 判定审查结论
    ///
    /// # Arguments
    /// - 无
    /// # Returns
    /// - 拒绝和失败保留原处置，封存后优先报告检查受阻
    /// # Errors
    /// - 无
    pub fn disposition(&self) -> Disposition {
        match self {
            Self::Rejected(_) => Disposition::Rejected,
            Self::Failed(_) => Disposition::Failed,
            Self::Sealed(review) => match review.completion() {
                Completion::Incomplete => Disposition::Incomplete,
                Completion::Complete if review.findings.is_empty() => {
                    Disposition::Clean
                }
                Completion::Complete => Disposition::Findings,
            },
        }
    }
}
