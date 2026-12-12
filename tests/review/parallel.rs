use crate::SourceDocument;

/// 核对并行封存结果与错误顺序
#[test]
fn parallel_review_preserves_order_and_failure() {
    let reviewer = crate::WorkspaceReviewer::compile(
        crate::AuthorityInput::Directory("verification/fixtures".as_ref()),
    )
    .unwrap();
    let source = " ".repeat(140000);
    let names: Vec<_> = (0..135)
        .rev()
        .map(|index| format!("{index:03}.py"))
        .collect();
    let mut documents = Vec::new();
    let files = names.iter().map(|name| (name.as_str(), &b"# note.\n"[..]));
    for (relative_path, bytes) in files.chain([
        ("000.c", source.as_bytes()),
        ("001.cpp", b"int x;"),
        ("002.rs", b"\xff"),
        ("003_invalid.py", b"def ("),
    ]) {
        documents.push(SourceDocument {
            relative_path,
            bytes,
        });
    }
    let set = crate::DocumentSet {
        revision: "r1",
        documents: &documents,
    };
    let run = |set, parallel| {
        let input = crate::ReviewInput::Documents(set);
        let result =
            super::review_in_groups(&reviewer.authority, input, parallel);
        let crate::ReviewTerminal::Sealed(review) = result else {
            panic!()
        };
        review.canonical_bytes()
    };
    let expected = run(set, 1);
    for parallel in [2, 4, 8] {
        assert!(run(set, parallel) == expected);
    }
    let sources: Vec<_> = documents.iter().rev().copied().collect();
    let mut second = set;
    second.documents = &sources;
    assert!(run(second, 4) == expected);
    let input = crate::ReviewInput::Documents(set);
    let (_, mut group, _) =
        super::capture(&reviewer.authority, input).unwrap();
    // 大文件先执行并失败，仍须报告输入顺序中首个小文件的错误
    group.swap(0, 1);
    let error = super::close_parallel(&group[..2], 1, |file| {
        Err(super::ReviewFailure::new("test", &file.path))
    })
    .unwrap_err();
    assert_eq!(error.message(), "000.py");
    assert!(super::close_parallel(&group[..1], 1, |_| panic!()).is_err());
}
