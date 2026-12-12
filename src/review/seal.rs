use super::FileResult;
use crate::authority::CompiledAuthority;
use crate::model::{
    CompactCoverage, FactFamilyState, Finding, REVIEW_SCHEMA_VERSION,
    ReviewMetrics, ReviewTerminal, ReviewedScope, SealedReview,
};

/// 比较审查问题的封存顺序
fn finding_order(left: &Finding, right: &Finding) -> std::cmp::Ordering {
    (
        left.grade,
        &left.path,
        left.line,
        left.column,
        &left.rule,
        &left.subject,
    )
        .cmp(&(
            right.grade,
            &right.path,
            right.line,
            right.column,
            &right.rule,
            &right.subject,
        ))
}
/// 汇总文件证据并封存审查结果
pub(super) fn seal(
    authority: &CompiledAuthority,
    scope: ReviewedScope,
    results: Vec<FileResult>,
    mut metrics: ReviewMetrics,
) -> ReviewTerminal {
    let mut snapshot_hasher = blake3::Hasher::new();
    let mut findings = Vec::with_capacity(
        results.iter().map(|item| item.findings.len()).sum(),
    );
    let mut files = Vec::with_capacity(results.len());
    for result in results {
        metrics.byte_sweeps += result.byte_sweeps;
        metrics.structural_parses += result.structural_parses;
        snapshot_hasher.update(result.coverage.path.as_bytes());
        snapshot_hasher.update(&[0]);
        snapshot_hasher.update(&result.snapshot_digest);
        findings.extend(result.findings);
        files.push(result.coverage);
    }
    // 排序键相同时保留原始观察顺序
    findings.sort_by(finding_order);
    let snapshot_digest = snapshot_hasher.finalize().to_hex().to_string();
    let semantic_authority_digest =
        blake3::Hash::from_bytes(authority.semantic_digest())
            .to_hex()
            .to_string();
    let coverage = CompactCoverage { files };
    let seal = compute_seal(
        &semantic_authority_digest,
        &snapshot_digest,
        &scope,
        &coverage,
        &findings,
    );
    ReviewTerminal::Sealed(SealedReview {
        scope,
        coverage,
        findings,
        metrics,
        semantic_authority_digest,
        snapshot_digest,
        seal,
        presentation: authority.presentation().clone(),
    })
}
/// 计算审查结果的封存摘要
///
/// 摘要绑定输入身份、范围和证据，排除运行计数与展示布局
fn compute_seal(
    semantic_authority_digest: &str,
    snapshot_digest: &str,
    scope: &ReviewedScope,
    coverage: &CompactCoverage,
    findings: &[Finding],
) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"csu-seal-standard-law\0");
    hasher.update(&REVIEW_SCHEMA_VERSION.to_le_bytes());
    hash_string(&mut hasher, semantic_authority_digest);
    hash_string(&mut hasher, snapshot_digest);
    match scope {
        ReviewedScope::Documents { revision, files } => {
            hasher.update(&[0]);
            hash_string(&mut hasher, revision);
            hash_strings(&mut hasher, files);
        }
        ReviewedScope::Workspace { root, files } => {
            hasher.update(&[1]);
            hash_string(&mut hasher, root);
            hash_strings(&mut hasher, files);
        }
    }
    hasher.update(&[coverage.completion() as u8]);
    hasher.update(&(coverage.files.len() as u64).to_le_bytes());
    for file in &coverage.files {
        hash_string(&mut hasher, &file.path);
        hasher.update(&(file.families.len() as u64).to_le_bytes());
        for (family, state) in &file.families {
            hasher.update(&[*family as u8]);
            match state {
                FactFamilyState::Complete(count) => {
                    hasher.update(&[0]);
                    hasher.update(&count.to_le_bytes());
                }
                FactFamilyState::Blocked(reason) => {
                    hasher.update(&[1]);
                    hash_string(&mut hasher, reason)
                }
            };
        }
    }
    hasher.update(&(findings.len() as u64).to_le_bytes());
    for finding in findings {
        hash_string(&mut hasher, finding.rule);
        hasher.update(&[finding.grade as u8]);
        hash_string(&mut hasher, &finding.path);
        hasher.update(&(finding.line as u64).to_le_bytes());
        hasher.update(&(finding.column as u64).to_le_bytes());
        hash_string(&mut hasher, &finding.subject);
        hash_string(&mut hasher, &finding.observation);
        match &finding.question {
            Some(question) => {
                hasher.update(&[1]);
                hash_string(&mut hasher, question);
            }
            None => {
                hasher.update(&[0]);
            }
        }
        hash_string(&mut hasher, finding.message);
    }
    hasher.finalize().to_hex().to_string()
}
/// 写入字符串数量和各项内容
fn hash_strings(hasher: &mut blake3::Hasher, values: &[String]) {
    hasher.update(&(values.len() as u64).to_le_bytes());
    for value in values {
        hash_string(hasher, value);
    }
}
/// 写入字符串的字节长度和原文
fn hash_string(hasher: &mut blake3::Hasher, value: &str) {
    hasher.update(&(value.len() as u64).to_le_bytes());
    hasher.update(value.as_bytes());
}
