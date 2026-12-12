use crate::model::Completion;
use crate::model::Disposition;
use crate::model::FactFamily;
use crate::model::FactFamilyState;
use crate::model::Finding;
use crate::model::FindingGrade;
use crate::model::PresentationPlan;
use crate::model::REVIEW_SCHEMA_VERSION;
use crate::model::ReviewMetrics;
use crate::model::ReviewTerminal;
use crate::model::ReviewedScope;
use crate::model::SealedReview;
use serde::Serialize;
use std::fmt::Write;
#[derive(Serialize)]
struct SealedProjection<'projection> {
    schema_version: u32,
    terminal: &'static str,
    disposition: Disposition,
    review: SealedBody<'projection>,
}
#[derive(Serialize)]
struct SealedBody<'projection> {
    scope: &'projection ReviewedScope,
    completion: Completion,
    finding_summary: FindingSummary,
    blocked_families: usize,
    findings: Vec<&'projection Finding>,
    blocked_family_details: Vec<BlockedFamilyDetail<'projection>>,
    metrics: ReviewMetrics,
    presentation: &'projection PresentationPlan,
    seal: &'projection str,
}
#[derive(Serialize)]
struct BlockedFamilyDetail<'projection> {
    file: &'projection str,
    family: FactFamily,
    reason: &'projection str,
}
#[derive(Default, Serialize)]
struct FindingSummary {
    total: usize,
    hard_violation: usize,
    review_required: usize,
}
#[derive(Serialize)]
struct ErrorProjection<'projection> {
    schema_version: u32,
    terminal: &'static str,
    disposition: Disposition,
    error: ErrorBody<'projection>,
}
#[derive(Serialize)]
struct ErrorBody<'projection> {
    code: &'projection str,
    message: &'projection str,
}
/// 区分封存结果 `review` 与错误 `error`
///
/// # Arguments
/// - terminal： 审查终态
/// # Returns
/// - UTF-8 JSON 字节，不含末尾换行
/// # Errors
/// - 序列化失败时返回 `serde_json::Error`
pub fn project_javascript_object_notation(
    terminal: &ReviewTerminal,
) -> Result<Vec<u8>, serde_json::Error> {
    match terminal {
        ReviewTerminal::Sealed(review) => {
            let blocked_family_details = blocked_family_details(review);
            let finding_summary = summarize(review);
            serde_json::to_vec(&SealedProjection {
                schema_version: REVIEW_SCHEMA_VERSION,
                terminal: "sealed",
                disposition: terminal.disposition(),
                review: SealedBody {
                    scope: review.scope(),
                    completion: review.completion(),
                    finding_summary,
                    blocked_families: blocked_family_details.len(),
                    findings: presentation_ordered_findings(review),
                    blocked_family_details,
                    metrics: review.metrics(),
                    presentation: &review.presentation,
                    seal: review.seal(),
                },
            })
        }
        ReviewTerminal::Rejected(rejection) => {
            serde_json::to_vec(&ErrorProjection {
                schema_version: REVIEW_SCHEMA_VERSION,
                terminal: "rejected",
                disposition: Disposition::Rejected,
                error: ErrorBody {
                    code: rejection.code(),
                    message: rejection.message(),
                },
            })
        }
        ReviewTerminal::Failed(failure) => {
            serde_json::to_vec(&ErrorProjection {
                schema_version: REVIEW_SCHEMA_VERSION,
                terminal: "failed",
                disposition: Disposition::Failed,
                error: ErrorBody {
                    code: failure.code(),
                    message: failure.message(),
                },
            })
        }
    }
}
/// 统计各等级的问题数
fn summarize(review: &SealedReview) -> FindingSummary {
    let mut summary = FindingSummary {
        total: review.findings().len(),
        ..FindingSummary::default()
    };
    for finding in review.findings() {
        match finding.grade() {
            FindingGrade::HardViolation => summary.hard_violation += 1,
            FindingGrade::ReviewRequired => summary.review_required += 1,
        }
    }
    summary
}
/// 按等级和规则排序，同一规则保留封存顺序
fn presentation_ordered_findings(review: &SealedReview) -> Vec<&Finding> {
    let mut findings: Vec<_> = review.findings().iter().collect();
    findings.sort_by_key(|finding| (finding.grade(), finding.presentation.0));
    findings
}
/// 列出各文件的受阻原因
fn blocked_family_details(
    review: &SealedReview,
) -> Vec<BlockedFamilyDetail<'_>> {
    review
        .coverage()
        .files()
        .iter()
        .flat_map(|file| {
            file.families().iter().filter_map(move |(family, state)| {
                let FactFamilyState::Blocked(reason) = state else {
                    return None;
                };
                Some(BlockedFamilyDetail {
                    file: file.path(),
                    family: *family,
                    reason,
                })
            })
        })
        .collect()
}
/// 列出问题与受阻原因，或报告错误
///
/// # Arguments
/// - terminal： 审查终态
/// # Returns
/// - 按等级和章节分组的报告或错误说明
/// # Errors
/// - 无
pub fn project_human(terminal: &ReviewTerminal) -> String {
    match terminal {
        ReviewTerminal::Rejected(rejection) => format!(
            "Terminal: Rejected\nDisposition: Rejected\nError: {}: {}\n",
            rejection.code().escape_debug(),
            rejection.message().escape_debug()
        ),
        ReviewTerminal::Failed(failure) => format!(
            "Terminal: Failed\nDisposition: Failed\nError: {}: {}\n",
            failure.code().escape_debug(),
            failure.message().escape_debug()
        ),
        ReviewTerminal::Sealed(review) => {
            let blocked = blocked_family_details(review);
            let completion = match review.completion() {
                Completion::Complete => "Complete",
                Completion::Incomplete => "Incomplete",
            };
            let mut output = format!(
                concat!(
                    "Terminal: Sealed\n",
                    "Disposition: {:?}\n",
                    "Scope: {}\n",
                    "Completion: {}\n",
                    "Findings: {}\n",
                    "Blocked families: {}\n",
                    "Seal: {}\n"
                ),
                terminal.disposition(),
                scope_label(review.scope()),
                completion,
                review.findings().len(),
                blocked.len(),
                review.seal(),
            );
            if review.findings().is_empty() {
                output.push_str("Finding evidence: none\n");
            } else {
                output.push_str("Finding evidence:\n");
                let mut chapter = "";
                for finding in presentation_ordered_findings(review) {
                    let finding_chapter = finding.presentation.1;
                    if finding_chapter != chapter {
                        chapter = finding_chapter;
                        let _ = writeln!(output, "Chapter: {chapter}");
                    }
                    let _ = writeln!(
                        output,
                        "- [{:?}] {}:{}:{} {} ({})",
                        finding.grade(),
                        finding.path().escape_debug(),
                        finding.line(),
                        finding.column(),
                        finding.rule(),
                        finding.subject().escape_debug(),
                    );
                    let _ = writeln!(
                        output,
                        "  Observation: {}",
                        finding.observation().escape_debug()
                    );
                    let _ = writeln!(
                        output,
                        "  Message: {}",
                        finding.message().escape_debug()
                    );
                    if let Some(question) = finding.question() {
                        let _ = writeln!(
                            output,
                            "  Question: {}",
                            question.escape_debug()
                        );
                    }
                }
            }
            if blocked.is_empty() {
                output.push_str("Blocked family evidence: none\n");
            } else {
                output.push_str("Blocked family evidence:\n");
                for detail in blocked {
                    let _ = writeln!(
                        output,
                        "- {} {:?}: {}",
                        detail.file.escape_debug(),
                        detail.family,
                        detail.reason.escape_debug(),
                    );
                }
            }
            output
        }
    }
}
/// 标明审查范围和文件数
fn scope_label(scope: &ReviewedScope) -> String {
    match scope {
        ReviewedScope::Documents { revision, files } => {
            format!(
                "documents:{} ({} files)",
                revision.escape_debug(),
                files.len()
            )
        }
        ReviewedScope::Workspace { root, files } => {
            format!(
                "workspace:{} ({} files)",
                root.escape_debug(),
                files.len()
            )
        }
    }
}
