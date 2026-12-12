use std::fs;
use std::path::Path;

/// 核验自检终态、完成记录和扫描计数
fn review_three_zero(path: &str) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let authority = root.join("verification/authorities/self-review");
    let input = csu::AuthorityInput::Directory(&authority);
    let reviewer = csu::WorkspaceReviewer::compile(input)
        .expect("the reviewed CSU project Authority must compile");
    let terminal = if path.ends_with(".py") {
        let bytes = fs::read(root.join(path)).expect(path);
        let document = csu::SourceDocument {
            relative_path: path,
            bytes: &bytes,
        };
        reviewer.review(csu::ReviewInput::Documents(csu::DocumentSet {
            revision: env!("CARGO_PKG_VERSION"),
            documents: &[document],
        }))
    } else {
        reviewer.review(csu::ReviewInput::Workspace(&root.join(path)))
    };
    assert_eq!(terminal.disposition(), csu::Disposition::Clean, "{path}");
    let csu::ReviewTerminal::Sealed(review) = terminal else {
        panic!("CSU self-check must produce a sealed terminal");
    };
    assert_eq!(review.completion(), csu::Completion::Complete);
    assert!(review.findings().is_empty());
    let files = review.coverage().files();
    assert!(!files.is_empty(), "no source files reviewed in {path}");
    for file in files {
        assert_eq!(file.families().len(), 6);
        for (_, state) in file.families() {
            assert!(matches!(state, csu::FactFamilyState::Complete(_)));
        }
    }
    let metrics = review.metrics();
    let count = files.len() as u64;
    assert_eq!(metrics.files_read, count);
    assert_eq!(metrics.byte_sweeps, count);
    assert_eq!(metrics.structural_parses, count);
}

/// 核对产品身份与两端技能包内容
#[test]
fn review_documents_have_product_identity() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for (first, second) in [(".agents", ".claude"), (".claude", ".agents")] {
        let first = root.join(first).join("skills/csu-review");
        let second = root.join(second).join("skills/csu-review");
        let content = fs::read_to_string(first.join("SKILL.md")).unwrap();
        let mut lines = content.lines();
        assert_eq!(lines.next(), Some("---"));
        let mut header = lines.take_while(|line| *line != "---");
        assert!(header.any(|line| line == "name: csu-review"));
        let profile = Path::new("agents/openai.yaml");
        for entry in walkdir::WalkDir::new(&first) {
            let entry = entry.unwrap();
            let path = entry.path().strip_prefix(&first).unwrap();
            if entry.file_type().is_file() && path != profile {
                let bytes = fs::read(entry.path()).unwrap();
                assert_eq!(bytes, fs::read(second.join(path)).unwrap());
            }
        }
    }
    let content = fs::read_to_string(root.join("README.md")).unwrap();
    assert_eq!(content.lines().next(), Some("# CSU"));
    assert_eq!(env!("CARGO_PKG_NAME"), "code-style-unifier");
}

/// 自检产品源码和两端 Python 调用器
#[test]
fn product_source_has_complete_three_zero_self_check() {
    review_three_zero("src");
    review_three_zero(".agents/skills/csu-review/scripts/review.py");
    review_three_zero(".claude/skills/csu-review/scripts/review.py");
}

/// 自检 Rust 与 Python 测试源码
#[test]
fn test_source_has_complete_three_zero_self_check() {
    review_three_zero("tests");
    review_three_zero("verification/test_review_host.py");
}
