//! 审查 Python、Rust、C 和 C++ 源码
//!
//! 调用 [WorkspaceReviewer::compile] 编译项目事实
//! 调用 [WorkspaceReviewer::review] 审查源码，用 [ReviewTerminal::disposition] 读取结论

mod authority;
mod model;
mod projection;
mod review;

/// 导出项目事实与审查入口
pub use authority::{
    AuthorityDocument, AuthorityInput, ReviewRejection, WorkspaceReviewer,
};
/// 导出审查输入、覆盖记录与终态
pub use model::{
    CompactCoverage, Completion, Disposition, DocumentSet, FactFamily,
    FactFamilyState, Finding, FindingGrade, ReviewFailure, ReviewInput,
    ReviewMetrics, ReviewTerminal, ReviewedScope, SealedReview,
    SourceDocument,
};
/// 导出文本与 JSON 投影
pub use projection::{project_human, project_javascript_object_notation};
