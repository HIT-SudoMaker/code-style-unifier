use self::capture::capture;
use self::dependency::{DependencyFacts, judge_dependencies};
use self::documentation::judge_documentation;
use self::identifier::judge_identifiers;
use self::narrative::NarrativePunctuation;
use self::observe::observe_structure;
use self::seal::seal;
use crate::authority::{
    CompiledAuthority, ReturnShape, RuleOperator, SourceProfile as Language,
    profile_law,
};
use crate::model::{
    FamilyClosure, FileCoverage, Finding, ReviewFailure, ReviewInput,
    ReviewTerminal,
};
use std::collections::BTreeSet;

mod capture;
mod dependency;
mod documentation;
mod identifier;
mod narrative;
mod observe;
mod seal;

#[cfg(test)]
#[path = "../tests/review/parallel.rs"]
mod parallel;

/// 审查指定范围内的源码
pub(crate) fn review(
    authority: &CompiledAuthority,
    input: ReviewInput<'_>,
) -> ReviewTerminal {
    let parallel = std::thread::available_parallelism().map_or(1, usize::from);
    review_in_groups(authority, input, parallel.min(4))
}

/// 分组审查源码并统一封存结果
fn review_in_groups(
    authority: &CompiledAuthority,
    input: ReviewInput<'_>,
    parallel: usize,
) -> ReviewTerminal {
    let (scope, documents, metrics) = match capture(authority, input) {
        Ok(value) => value,
        Err(rejection) => return ReviewTerminal::Rejected(rejection),
    };
    let mut results = Vec::with_capacity(documents.len());
    let close = |item: &OwnedDocument| close_file(authority, item);
    let mut documents = documents.into_iter().peekable();
    while let Some(first) = documents.next() {
        // 超限文件独占一组，分组不限制已捕获的源码总量
        let mut bytes = first.bytes.len();
        let mut group = vec![first];
        while group.len() < 128
            && let Some(next) = documents
                .next_if(|item| bytes + item.bytes.len() <= 1024 * 1024)
        {
            bytes += next.bytes.len();
            group.push(next);
        }
        let closed = if parallel <= 1 || group.len() < 4 || bytes < 128 * 1024
        {
            group.iter().map(close).collect()
        } else {
            close_parallel(&group, parallel, close)
        };
        match closed {
            Ok(files) => results.extend(files),
            Err(error) => return ReviewTerminal::Failed(error),
        }
    }
    seal(authority, scope, results, metrics)
}

/// 优先分派大文件并按路径顺序归并结果
fn close_parallel(
    group: &[OwnedDocument],
    parallel: usize,
    close: impl Fn(&OwnedDocument) -> Result<FileResult, ReviewFailure> + Sync,
) -> Result<Vec<FileResult>, ReviewFailure> {
    // 每个文件独占原序号对应的位置，首个错误以路径顺序为准
    let mut slots: Vec<_> = group.iter().map(|_| None).collect();
    let mut files: Vec<_> = group.iter().zip(&mut slots).collect();
    files.sort_unstable_by_key(|(item, _)| item.bytes.len());
    let files = std::sync::Mutex::new(files);
    std::thread::scope(|scope| {
        let mut parallel_group = Vec::with_capacity(parallel);
        for _ in 0..parallel.min(group.len()) {
            let run = std::thread::Builder::new().spawn_scoped(scope, || {
                loop {
                    let next = files.lock().unwrap().pop();
                    let Some((item, output)) = next else { break };
                    *output = Some(close(item));
                }
            });
            parallel_group.push(run);
        }
        // 部分线程启动失败时仍须等待其余线程退出
        let mut failed = false;
        for run in parallel_group {
            failed |= run.map_or(true, |run| run.join().is_err());
        }
        if failed {
            return Err(ReviewFailure::new(
                "review.parallel",
                "file worker failed",
            ));
        }
        Ok(())
    })?;
    slots
        .into_iter()
        .map(|output| output.expect("all files joined"))
        .collect()
}

#[derive(Debug)]
struct OwnedDocument {
    path: String,
    bytes: Vec<u8>,
    language: Language,
    capture_error: Option<String>,
}

#[derive(Debug)]
struct FileResult {
    coverage: FileCoverage,
    findings: Vec<Finding>,
    snapshot_digest: [u8; 32],
    byte_sweeps: u64,
    structural_parses: u64,
}

/// 汇总单文件摘要、问题和完成记录
fn close_file(
    authority: &CompiledAuthority,
    document: &OwnedDocument,
) -> Result<FileResult, ReviewFailure> {
    let snapshot_digest = *blake3::hash(&document.bytes).as_bytes();
    let (findings, closure, byte_sweeps, structural_parses) =
        if let Some(reason) = &document.capture_error {
            (
                Vec::new(),
                FamilyClosure::CaptureBlocked(reason.clone()),
                0,
                0,
            )
        } else {
            let physical_lines = if document.bytes.is_empty() {
                0
            } else {
                document.bytes.iter().filter(|byte| **byte == b'\n').count()
                    + usize::from(!document.bytes.ends_with(b"\n"))
            } as u32;
            let (observation, structural_parses) =
                observe_structure(document)?;
            let (findings, closure) = match observation {
                StructuralObservation::Complete(facts) => {
                    close_complete_source(
                        authority,
                        document,
                        physical_lines,
                        facts,
                    )
                }
                StructuralObservation::SourceRejected(evidence) => {
                    close_source_rejection(document, physical_lines, evidence)
                }
            };
            (findings, closure, 1, structural_parses)
        };
    Ok(FileResult {
        coverage: FileCoverage::close(document.path.clone(), closure),
        findings,
        snapshot_digest,
        byte_sweeps,
        structural_parses,
    })
}

/// 记录可解析性问题和结构受阻原因
fn close_source_rejection(
    document: &OwnedDocument,
    physical_lines: u32,
    evidence: ParseEvidence,
) -> (Vec<Finding>, FamilyClosure) {
    let method = &profile_law(document.language.key()).observation_method;
    let reason = format!(
        "observation method {method} rejected source at {}:{}: {}",
        evidence.line, evidence.column, evidence.reason
    );
    let mut findings = FindingState::new(&document.path);
    findings.push(
        RuleOperator::SourceParseability,
        evidence.line,
        evidence.column,
        "<source>",
        &reason,
    );
    (
        findings.items,
        FamilyClosure::SourceRejected {
            physical_lines,
            reason,
        },
    )
}

#[derive(Debug)]
struct LocalFacts {
    callables: Vec<Callable>,
    declarations: Vec<Declaration>,
    python_module_docstring: Option<(usize, usize)>,
    dependencies: DependencyFacts,
    comments: CommentFacts,
}

#[derive(Debug)]
struct ParseEvidence {
    line: usize,
    column: usize,
    reason: &'static str,
}

#[derive(Debug)]
enum StructuralObservation {
    Complete(LocalFacts),
    SourceRejected(ParseEvidence),
}

/// 可能与代码同行的注释位置
#[derive(Debug)]
struct TrailingComment {
    line: usize,
    column: usize,
    end_row: usize,
}

/// 文档归属、同行注释与正文标点证据
#[derive(Debug, Default)]
struct CommentFacts {
    documentation: BTreeSet<usize>,
    trailing: Vec<TrailingComment>,
    narrative: Vec<(usize, usize, NarrativePunctuation)>,
    fence: Option<(char, usize)>,
    previous_row: Option<usize>,
}

#[derive(Clone, Debug)]
struct Declaration {
    name: String,
    line: usize,
    column: usize,
    value_like: bool,
    role: IdentifierRole,
    local_form: LocalIdentifierForm,
    reserved_scope: bool,
    owner: IdentifierOwner,
    external_owner: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum IdentifierRole {
    Value,
    Function,
    Type,
    Constant,
    Enumerator,
    Variant,
    Typedef,
    ModuleNamespace,
    Tag,
    Lifetime,
    Label,
    Alias,
    ModuleBinding,
}

/// 标识符的命名归属
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum IdentifierOwner {
    /// 归属未明的声明
    Unresolved,
    /// 语言固定拼写，如 Rust 类型位置的 `Self`
    LanguageFixed,
    /// 声明形式约定的名称，如 Python 方法接收者
    ProfileFixed,
    /// 不绑定名称的丢弃模式
    Discard,
    /// 作者自选名称
    AuthorChosen,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LocalIdentifierForm {
    Plain,
    PythonPrivate,
    PythonProtocol,
    PythonInvalidReceiver,
    RustRaw,
    RustLifetime,
    TypeDefinitionSuffix,
    CplusplusPrivateMember,
}

#[derive(Clone, Debug)]
struct Callable {
    language: Language,
    name: String,
    line: usize,
    column: usize,
    named: bool,
    visibility: DocumentationVisibility,
    parameters: Vec<String>,
    parameters_complete: bool,
    template_parameters: Vec<String>,
    template_parameters_complete: bool,
    requires_template_parameters: bool,
    return_shape: ReturnShape,
    carrier: Option<String>,
    carrier_comments: Vec<usize>,
    requires_safety: bool,
    requires_effect: bool,
    carrier_unresolved: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DocumentationVisibility {
    Public,
    Internal,
    IdentityUnresolved,
    Unresolved,
}

/// 单个源码文件的问题记录
struct FindingState {
    path: std::sync::Arc<str>,
    items: Vec<Finding>,
}

impl FindingState {
    /// 初始化单文件问题列表
    fn new(path: &str) -> Self {
        Self {
            path: path.into(),
            items: Vec::new(),
        }
    }

    /// 追加带有固定规则信息的审查问题
    fn push(
        &mut self,
        operator: RuleOperator,
        line: usize,
        column: usize,
        subject: &str,
        observation: &str,
    ) {
        let rule = operator.law();
        self.items.push(Finding {
            rule: rule.identity,
            grade: rule.grade,
            path: self.path.clone(),
            line,
            column,
            subject: subject.to_owned(),
            observation: observation.to_owned(),
            question: rule.question,
            message: rule.message,
            presentation: (rule.rank, rule.chapter),
        });
    }
}

/// 汇总结构检查结果和受阻原因
fn close_complete_source(
    authority: &CompiledAuthority,
    document: &OwnedDocument,
    physical_lines: u32,
    mut facts: LocalFacts,
) -> (Vec<Finding>, FamilyClosure) {
    let mut findings = FindingState::new(&document.path);
    let documentation = judge_documentation(
        authority,
        &mut facts.callables,
        facts.python_module_docstring,
        &mut findings,
    );
    let identifier = judge_identifiers(
        authority,
        document.language,
        &facts.declarations,
        &mut findings,
    );
    let dependency = judge_dependencies(
        authority,
        document.language,
        &facts.dependencies,
        &mut findings,
    );
    for comment in &facts.comments.trailing {
        findings.push(
            RuleOperator::SourceTrailingComment,
            comment.line,
            comment.column,
            "<comment>",
            "observed an ordinary comment sharing a physical line with code",
        );
    }
    for (line, column, punctuation) in &facts.comments.narrative {
        for (observed, operator) in [
            (
                punctuation.punctuation,
                RuleOperator::SourceCommentPunctuation,
            ),
            (
                punctuation.parenthesized,
                RuleOperator::SourceCommentParenthesized,
            ),
        ] {
            if observed {
                findings.push(
                    operator,
                    *line,
                    *column,
                    "<comment>",
                    "observed punctuation in ordinary comment narrative",
                );
            }
        }
    }
    (
        findings.items,
        FamilyClosure::Observed {
            physical_lines,
            identifier,
            documentation,
            dependency,
        },
    )
}
