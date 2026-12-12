use csu::{
    AuthorityDocument, AuthorityInput, Disposition, DocumentSet, FactFamily,
    FactFamilyState, ReviewInput, ReviewTerminal, SealedReview,
    SourceDocument, WorkspaceReviewer,
};

#[path = "../review_fixture/mod.rs"]
mod review_fixture;

use review_fixture::{compile_value, review_sources};

const AUTHORITY: &str =
    include_str!("../../verification/fixtures/authority.json");
const VALID_PYTHON: &str = concat!(
    "def _calculate_velocity(distance_m: float, ",
    r#"duration_s: float) -> float:
    """
    计算平均速度
    """
    return distance_m / duration_s
"#,
);

// 共同输入与结果读取

/// 根据测试 Authority 创建审查器
fn reviewer() -> WorkspaceReviewer {
    compile_value(&serde_json::from_str(AUTHORITY).unwrap())
        .expect("frozen Project Authority must compile")
}

/// 断言原始 Authority 输入在访问源码前被拒绝
fn assert_raw_authority_rejected(rows: &[&str]) {
    for raw in rows {
        let documents = [AuthorityDocument {
            relative_path: "authority.json",
            bytes: raw.as_bytes(),
        }];
        assert!(
            WorkspaceReviewer::compile(AuthorityInput::Documents(&documents))
                .is_err(),
            "{raw}"
        );
    }
}

/// 从公共审查结果中取出封存值
fn sealed(terminal: ReviewTerminal) -> SealedReview {
    match terminal {
        ReviewTerminal::Sealed(review) => review,
        _ => panic!("review must seal"),
    }
}

/// 断言无关项目事实不能消除源码已证明的硬违规
fn assert_trailing_hard(authority: &serde_json::Value) {
    let review = sealed(review_sources(
        &compile_value(authority).unwrap(),
        "effect-ceiling",
        &[("src/value.py", "distance_m = 1  # explanation\n")],
    ));
    assert!(
        review
            .findings()
            .iter()
            .any(|finding| finding.rule() == "source.trailing_comment")
    );
}

/// 返回封存结果中的 Authority 语义摘要
fn authority_digest(review: &SealedReview) -> String {
    let value: serde_json::Value =
        serde_json::from_slice(&review.canonical_bytes()).unwrap();
    value["semantic_authority_digest"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// 获取固定源码的项目事实摘要与 Seal
fn authority_identity(authority: &serde_json::Value) -> (String, String) {
    let bytes = serde_json::to_vec(authority).unwrap();
    authority_identity_bytes(&bytes)
}

/// 读取原始 Authority 对应的摘要与 Seal
fn authority_identity_bytes(bytes: &[u8]) -> (String, String) {
    let documents = [AuthorityDocument {
        relative_path: "authority.json",
        bytes,
    }];
    let reviewer =
        WorkspaceReviewer::compile(AuthorityInput::Documents(&documents))
            .expect("Project Authority must compile");
    let review = sealed(review_sources(
        &reviewer,
        "authority-identity",
        &[("src/velocity.py", VALID_PYTHON)],
    ));
    (authority_digest(&review), review.seal().to_owned())
}

// 输入：Authority 事实接纳

/// 检查项目事实的适用边界
#[test]
fn project_authority_has_only_project_owned_facts() {
    let authority: serde_json::Value =
        serde_json::from_str(AUTHORITY).unwrap();
    let fields = authority
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>();
    assert_eq!(
        fields.join(","),
        "dependency_authority,external_fixed_identifiers,header_languages,public_callables,quantity_concepts,schema_version,token_vocabulary"
    );
    let mut previous_schema = authority.clone();
    previous_schema["schema_version"] = serde_json::json!(3);
    let rejection = compile_value(&previous_schema).unwrap_err();
    assert_eq!(rejection.code(), "authority.version");

    let mut invalid = authority;
    invalid["rules"] = serde_json::Value::Null;
    let rejection = compile_value(&invalid).unwrap_err();
    assert_eq!(rejection.code(), "authority.syntax");
}

/// 验证六类项目事实在访问源码前检查格式、位置和重复项
#[test]
fn authority_rows_are_closed_before_source_access() {
    let rows = include_str!("../fixtures/authority-rejections.jsonl")
        .lines()
        .collect::<Vec<_>>();
    assert_raw_authority_rejected(&rows);
    let mut authority: serde_json::Value =
        serde_json::from_str(AUTHORITY).unwrap();
    authority["external_fixed_identifiers"] = serde_json::json!([{
        "profile": "rust",
        "role": "function",
        "owner": "fmt::r#type",
        "spelling": "fmt"
    }]);
    let review = sealed(review_sources(
        &compile_value(&authority).unwrap(),
        "raw-trait-owner",
        &[(
            "src/value.rs",
            "struct Velocity;\nimpl fmt::r#type for Velocity {\n    /// 格式化速度\n    fn fmt(&self) {}\n}\n",
        )],
    ));
    assert!(!review.findings().iter().any(|finding| {
        finding.rule() == "identifier.unknown_token"
            && finding.subject() == "fmt"
    }));
}

/// 验证量值名称在去重和访问源码前完成语法检查
#[test]
fn quantity_admission_closes_raw_grammar_before_review() {
    for (case, quantity) in [
        ("empty concept", r#"{"":["rad"]}"#),
        ("concept whitespace", r#"{"phase offset":["rad"]}"#),
        ("empty family", r#"{"phase":[]}"#),
        ("duplicate suffix", r#"{"phase":["rad","rad"]}"#),
        ("uppercase concept", r#"{"Phase":["rad"]}"#),
        ("uppercase suffix", r#"{"phase":["RAD"]}"#),
        ("suffix whitespace", r#"{"phase":["rad "]}"#),
        ("leading separator", r#"{"_phase":["rad"]}"#),
        ("trailing separator", r#"{"phase_":["rad"]}"#),
        ("repeated separator", r#"{"phase__offset":["rad"]}"#),
        ("suffix leading separator", r#"{"phase":["_rad"]}"#),
        ("suffix trailing separator", r#"{"phase":["rad_"]}"#),
        ("suffix repeated separator", r#"{"phase":["m__s"]}"#),
        ("leading digit", r#"{"phase":["2m"]}"#),
        ("interleaved digit", r#"{"phase":["m2s"]}"#),
        ("decomposition", r#"{"phase":["rad"],"phase_rad":["deg"]}"#),
    ] {
        let mut authority = serde_json::json!({"schema_version": 4});
        authority["quantity_concepts"] =
            serde_json::from_str(quantity).unwrap();
        let code = compile_value(&authority)
            .err()
            .map(|rejection| rejection.code().to_owned());
        assert_eq!(code.as_deref(), Some("authority.quantity"), "{case}");
    }
    let mut valid = serde_json::json!({"schema_version": 4});
    valid["quantity_concepts"] =
        serde_json::json!({"acceleration": ["m_per_s2"]});
    compile_value(&valid).expect("trailing suffix digits must compile");
}

/// 核对外部生命周期的关键字限制
#[test]
fn rust_external_lifetimes_preserve_edition_independence() {
    for (name, accepted) in [
        ("value", true),
        ("static", true),
        ("_", true),
        ("union", true),
        ("async", true),
        ("await", true),
        ("dyn", true),
        ("try", true),
        ("gen", true),
        ("self", false),
        ("Self", false),
        ("crate", false),
        ("super", false),
        ("fn", false),
        ("for", false),
        ("type", false),
    ] {
        let authority = serde_json::json!({
            "schema_version": 4,
            "external_fixed_identifiers": [{
                "profile": "rust", "role": "function",
                "owner": format!("Trait<'{name}>"), "spelling": "format_value"
            }]
        });
        let result = compile_value(&authority);
        if accepted {
            assert!(result.is_ok(), "{name}: {result:?}");
        } else {
            assert_eq!(
                result.unwrap_err().code(),
                "authority.external_fixed",
                "{name}"
            );
        }
    }
}

// 输入：源码身份与入口对应

/// 验证无效文档身份与未知语言在读取源码前被拒绝
#[test]
fn document_identity_validate_before_capture() {
    let reviewer = reviewer();
    let duplicate = [
        ("src/value.py", "distance_m = 1\n"),
        ("src\\value.py", "distance_m = 2\n"),
        ("later.txt", ""),
    ];
    let ReviewTerminal::Rejected(error) =
        review_sources(&reviewer, "duplicate", &duplicate)
    else {
        panic!("expected duplicate path rejection");
    };
    assert_eq!(error.code(), "request.path");
    assert_eq!(error.message(), "duplicate document path src/value.py");
    for path in [
        "",
        "src/./value.py",
        "src/../value.py",
        "src//value.py",
        "/src/value.py",
        r"C:\src\value.py",
        "src/value.h",
        "src/value.txt",
    ] {
        let input = [(path, "distance_m = 1\n")];
        let result = review_sources(&reviewer, "invalid", &input);
        assert_eq!(result.disposition(), Disposition::Rejected, "{path}");
    }
}

/// 核对路径编码和重名限制
#[cfg(unix)]
#[test]
fn workspace_source_identity_is_unique() {
    use std::os::unix::ffi::OsStringExt;

    let assert_workspace_rejected = |path: &std::path::Path| {
        assert_eq!(
            reviewer()
                .review(ReviewInput::Workspace(path))
                .disposition(),
            Disposition::Rejected
        );
    };
    let assert_source_rejected =
        |result: std::io::Result<()>, path: &std::path::Path| {
            match result {
                Ok(()) => assert_workspace_rejected(path),
                Err(error) => {
                    // macOS 文件系统可在创建样例时直接拒绝非法字节
                    assert!(cfg!(target_os = "macos"), "{error}");
                    assert_eq!(error.raw_os_error(), Some(92), "{error}");
                }
            }
        };
    let invalid = tempfile::tempdir().unwrap();
    let name = std::ffi::OsString::from_vec(b"value\xff.py".to_vec());
    assert_source_rejected(
        std::fs::write(invalid.path().join(name), VALID_PYTHON),
        invalid.path(),
    );
    let root = tempfile::tempdir().unwrap();
    let root = root
        .path()
        .join(std::ffi::OsString::from_vec(b"root\xff".to_vec()));
    assert_source_rejected(std::fs::create_dir(&root), &root);

    let collision = tempfile::tempdir().unwrap();
    std::fs::create_dir(collision.path().join("src")).unwrap();
    std::fs::write(collision.path().join("src/value.py"), VALID_PYTHON)
        .unwrap();
    std::fs::write(collision.path().join("src\\value.py"), VALID_PYTHON)
        .unwrap();
    assert_workspace_rejected(collision.path());
}

/// 验证文件与内存输入对六种语言选择情形给出相同证据
#[test]
fn source_inputs_share_profile_admission() {
    let mut authority: serde_json::Value =
        serde_json::from_str(AUTHORITY).unwrap();
    authority["public_callables"] = serde_json::json!({});
    authority["header_languages"] =
        serde_json::json!({"c_header.h": "c", "cpp_header.h": "cpp"});
    let reviewer = compile_value(&authority).unwrap();
    let cases: [(&str, &[u8]); 6] = [
        ("value.py", b"distance_m = 1\n"),
        ("value.rs", b"const DISTANCE_M: i32 = 1;\n"),
        ("value.c", b"int distance_m;\n"),
        ("value.cpp", b"int distance_m;\n"),
        ("c_header.h", b"int distance_m;\n"),
        ("cpp_header.h", b"int distance_m;\n"),
    ];
    let documents = cases.map(|(relative_path, bytes)| SourceDocument {
        relative_path,
        bytes,
    });
    let document_review =
        sealed(reviewer.review(ReviewInput::Documents(DocumentSet {
            revision: "transport-correspondence",
            documents: &documents,
        })));
    let workspace_results: [SealedReview; 2] = std::array::from_fn(|_| {
        let workspace = tempfile::tempdir().unwrap();
        for (relative_path, bytes) in cases {
            std::fs::write(workspace.path().join(relative_path), bytes)
                .unwrap();
        }
        sealed(reviewer.review(ReviewInput::Workspace(workspace.path())))
    });
    let [first, second] = &workspace_results;
    let projections = [&document_review, first, second].map(|review| {
        let mut value: serde_json::Value =
            serde_json::from_slice(&review.canonical_bytes()).unwrap();
        value.as_object_mut().unwrap().remove("scope");
        value.as_object_mut().unwrap().remove("seal");
        value
    });
    assert!(projections.windows(2).all(|pair| pair[0] == pair[1]));
    assert_ne!(first.seal(), second.seal());
}

/// 验证工作区内的旧清单不能改变文件范围或语言
#[test]
fn workspace_inventory_has_no_review_effect() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("velocity.py"), VALID_PYTHON)
        .unwrap();
    let baseline =
        sealed(reviewer().review(ReviewInput::Workspace(workspace.path())));
    std::fs::write(
        workspace.path().join("README.md"),
        "说明文档保留句号。形状说明（B,C,H,W）\n",
    )
    .unwrap();
    for inventory in [
        r#"{"schema_version":1,"entries":[{"path":"velocity.py","language":"rust"}]}"#,
        "{malformed",
        r#"{"entries":[{"path":"../missing.rs","language":"rust"}]}"#,
    ] {
        std::fs::write(
            workspace.path().join(".csu-inventory.json"),
            inventory,
        )
        .unwrap();
        let review = sealed(
            reviewer().review(ReviewInput::Workspace(workspace.path())),
        );
        assert_eq!(review.canonical_bytes(), baseline.canonical_bytes());
    }
}

// 观察与完成：独立事实及六类记录

/// 验证四语言允许的行末指令及相近的非法写法
#[test]
fn profile_directives_and_trailing_comments_are_exact() {
    for row in include_str!("../fixtures/trailing-comments.tsv").lines() {
        let mut fields = row.splitn(3, '\t');
        let path = fields.next().unwrap();
        let expected = fields.next().unwrap().parse::<usize>().unwrap();
        let source = fields.next().unwrap().replace("\\n", "\n");
        let review =
            sealed(review_sources(&reviewer(), path, &[(path, &source)]));
        let count = review
            .findings()
            .iter()
            .filter(|finding| finding.rule() == "source.trailing_comment")
            .count();
        assert_eq!(count, expected, "{path}");
    }
}

const COMMENT_MARKERS: [(&str, &str); 4] = [
    ("value.py", "#"),
    ("value.rs", "//"),
    ("value.c", "//"),
    ("value.cpp", "//"),
];

/// 按语言构造并审查逐行注释
fn review_comment(
    revision: &str,
    path: &str,
    marker: &str,
    body: &str,
) -> SealedReview {
    let source: String = body
        .lines()
        .map(|line| format!("{marker} {line}\n"))
        .collect();
    sealed(review_sources(&reviewer(), revision, &[(path, &source)]))
}

/// 区分句号与圆括号的审查等级
#[test]
fn ordinary_comment_punctuation_and_parenthesized_text_have_distinct_grades() {
    let punctuation = (
        "source.comment_punctuation",
        csu::FindingGrade::HardViolation,
    );
    let parenthesized = (
        "source.comment_parentheses",
        csu::FindingGrade::ReviewRequired,
    );
    for (path, marker) in COMMENT_MARKERS {
        for (body, (rule, grade)) in [
            ("计算距离。", punctuation),
            ("计算距离。再计算时间", punctuation),
            ("Calculate distance.", punctuation),
            ("Calculate distance. Then return", punctuation),
            ("Do not match /.", punctuation),
            ("查看 src/main.rs.", punctuation),
            ("计算距离（附加说明）", parenthesized),
            ("计算距离(additional explanation)", parenthesized),
            ("数组形状(B,C,H,W)", parenthesized),
            ("参见 <https://example.org>（仅限内部）", parenthesized),
        ] {
            let review = review_comment("comment-prose", path, marker, body);
            assert_eq!(review.completion(), csu::Completion::Complete);
            assert_eq!(review.findings().len(), 1, "{path}: {body}");
            let finding = &review.findings()[0];
            assert_eq!(finding.rule(), rule, "{path}: {body}");
            assert_eq!(finding.grade(), grade, "{path}: {body}");
            assert_eq!(finding.path(), path);
            assert_eq!(finding.line(), 1);
            assert_eq!(
                finding
                    .question()
                    .is_some_and(|question| !question.is_empty()),
                grade == csu::FindingGrade::ReviewRequired,
            );
        }
    }
}

/// 保留技术拼写与代码示例中的标点
#[test]
fn ordinary_comment_native_text_and_code_are_allowed() {
    for (path, marker) in COMMENT_MARKERS {
        for body in [
            "计算距离并返回结果",
            "采用 v3.0.0 与 1.25 进行计算",
            "参见 https://example.org/guide 与 src/model.rs",
            "在 src/.. 下查找",
            "在 src/. 和 src\\.. 下查找",
            "使用 `calculate_distance(1.25)` 与 `（。）`",
            "参见 [调用说明](https://example.org/guide)",
            "[甲](a(b。)c)和[乙](d。)",
            "```text\n示例内容。Calculate distance. (B,C,H,W)\n```",
            "~~~~text\n示例内容。（附加说明）\n~~~~",
        ] {
            let review =
                review_comment("comment-technical", path, marker, body);
            assert_eq!(review.completion(), csu::Completion::Complete);
            assert!(
                review.findings().is_empty(),
                "{path}: {body}: {:?}",
                review.findings()
            );
        }
    }
    for path in ["value.rs", "value.c", "value.cpp"] {
        let source =
            "/*\n * ```text\n * 示例内容。（附加说明）\n * ```\n */\n";
        let review = sealed(review_sources(
            &reviewer(),
            "comment-block-code",
            &[(path, source)],
        ));
        assert!(
            review.findings().is_empty(),
            "{path}: {:?}",
            review.findings()
        );
    }
}

/// 检查标记内外的正文句号
#[test]
fn ordinary_comment_code_keeps_narrative_visible() {
    for (path, marker) in COMMENT_MARKERS {
        for (body, expected_line) in [
            ("```text\n示例内容。（附加说明）\n```\n仍需检查。", 4),
            ("`未配对的技术标记。", 1),
            ("``未配对的技术标记。`", 1),
            ("```call()``` 这里是正文。", 1),
            ("**Stop.** Then retry", 1),
            ("[__Stop.__](https://example.org/a(b))", 1),
        ] {
            let review =
                review_comment("comment-code-scope", path, marker, body);
            assert_eq!(review.completion(), csu::Completion::Complete);
            assert_eq!(review.findings().len(), 1, "{path}: {body}");
            let finding = &review.findings()[0];
            assert_eq!(finding.rule(), "source.comment_punctuation");
            assert_eq!(finding.grade(), csu::FindingGrade::HardViolation);
            assert_eq!(finding.line(), expected_line, "{path}: {body}");
        }
    }
}

/// 核对块注释首行与续行的起始列
#[test]
fn block_comment_column_is_line_relative() {
    let review = sealed(review_sources(
        &reviewer(),
        "comment-column",
        &[("value.c", "            /* 示例。\n错。\n*/\n")],
    ));
    assert_eq!(review.completion(), csu::Completion::Complete);
    assert_eq!(review.findings().len(), 2);
    for (finding, position) in review.findings().iter().zip([(1, 13), (2, 1)])
    {
        assert_eq!(finding.rule(), "source.comment_punctuation");
        assert_eq!(finding.grade(), csu::FindingGrade::HardViolation);
        assert_eq!((finding.line(), finding.column()), position);
    }
}

/// 验证精确指令与字符串中的注释标记不触发注释正文规则
#[test]
fn comment_punctuation_ignores_directives_and_string_contents() {
    for (path, source) in [
        ("indented.rs", "/*\n    println!(\"说明。\");\n*/\n"),
        ("literal.py", "distance_m = '# 文本。 (字符串)'\n"),
        (
            "literal.rs",
            "const DISTANCE_M: &str = \"// 文本。 (字符串)\";\n",
        ),
        (
            "literal.c",
            "const char *distance_m = \"// 文本。 (字符串)\";\n",
        ),
        (
            "literal.cpp",
            "const char *distance_m = R\"(// 文本。 (字符串))\";\n",
        ),
        (
            "directive.py",
            "distance_m = 1 # pyright: ignore[report_error.1]\n",
        ),
        (
            "directive.c",
            "double distance_m = 1; // NOLINT(readability.magic)\n",
        ),
        (
            "directive.cpp",
            "double distance_m = 1; /* NOLINT(readability.magic) */\n",
        ),
    ] {
        let review = sealed(review_sources(
            &reviewer(),
            "comment-exclusions",
            &[(path, source)],
        ));
        assert_eq!(review.completion(), csu::Completion::Complete, "{path}");
        assert!(
            !review
                .findings()
                .iter()
                .any(|finding| { finding.rule().starts_with("source.") }),
            "{path}: {:?}",
            review.findings()
        );
    }
}

/// 验证未被文档主体接管的注释仍检查正文
#[test]
fn comment_carrier_without_subject_keeps_punctuation() {
    for (path, source) in [
        ("value.c", "/// 注释。\n"),
        ("value.cpp", "/*! 注释。 */\n"),
        ("value.rs", "//! 注释。\n"),
        ("value.rs", "/**\n * 注释。\n */\n"),
    ] {
        let review = sealed(review_sources(
            &reviewer(),
            "comment-carrier",
            &[(path, source)],
        ));
        assert_eq!(review.findings().len(), 1, "{path}: {source}");
        assert_eq!(review.findings()[0].rule(), "source.comment_punctuation");
    }
}

/// 验证各事实类别均有检查结果且不依赖位掩码
#[test]
fn coverage_closes_all_owned_families_without_mask() {
    let review =
        sealed(reviewer().review(ReviewInput::Documents(DocumentSet {
            revision: "invalid-utf8",
            documents: &[SourceDocument {
                relative_path: "src/velocity.py",
                bytes: b"# \xce\xb1\r\n    \xc3\xa9\xff",
            }],
        })));
    let expected = "observation method tree-sitter-python@0.25.0+direct-source-facts-v3 rejected source at 2:7: source is not valid UTF-8";
    let blocked = FactFamilyState::Blocked(expected.to_owned());

    assert_eq!(review.completion(), csu::Completion::Incomplete);
    assert_eq!(review.findings()[0].rule(), "source.parseability");
    assert_eq!(review.findings()[0].observation(), expected);
    assert_eq!(review.metrics().files_read, 1);
    assert_eq!(review.metrics().byte_sweeps, 1);
    assert_eq!(review.metrics().structural_parses, 0);
    assert_eq!(
        review.coverage().files()[0].families(),
        &[
            (FactFamily::Capture, FactFamilyState::Complete(1)),
            (FactFamily::PhysicalLines, FactFamilyState::Complete(2)),
            (FactFamily::Structure, blocked.clone()),
            (FactFamily::Identifier, blocked.clone()),
            (FactFamily::Documentation, blocked.clone()),
            (FactFamily::DependencyDeclaration, blocked),
        ]
    );
}

// 项目事实如何影响审查结论和封存摘要

/// 验证撤销词元登记后能恢复原结论
#[test]
fn project_registry_changes_new_authority_identity() {
    let mut base: serde_json::Value = serde_json::from_str(AUTHORITY).unwrap();
    base["token_vocabulary"]
        .as_array_mut()
        .unwrap()
        .extend([serde_json::json!("phase"), serde_json::json!("value")]);
    let mut admitted = base.clone();
    admitted["token_vocabulary"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!("mystery"));
    let execute = |authority: &serde_json::Value| {
        sealed(review_sources(
            &compile_value(authority).unwrap(),
            "registration",
            &[
                ("src/registration.py", "mystery_value = 1\nphase_m = 1\n"),
                ("src/registration.c", "int _mystery;\n"),
            ],
        ))
    };
    let first = execute(&base);
    let second = execute(&admitted);
    let third = execute(&base);

    assert_eq!(first.canonical_bytes(), third.canonical_bytes());
    assert_ne!(authority_digest(&first), authority_digest(&second));
    assert!(
        first
            .findings()
            .iter()
            .any(|finding| finding.rule() == "identifier.unknown_token")
    );
    assert!(
        !second
            .findings()
            .iter()
            .any(|finding| finding.rule() == "identifier.unknown_token")
    );
    for rule in ["identifier.reserved", "identifier.representation_suffix"] {
        assert!(
            second
                .findings()
                .iter()
                .any(|finding| finding.rule() == rule)
        );
    }
}

/// 区分项目事实的重排与内容变更
#[test]
fn project_fact_identity_is_canonical_and_changes_with_facts() {
    let base: serde_json::Value = serde_json::from_str(AUTHORITY).unwrap();
    let base_identity = authority_identity(&base);
    let mut explicit_empty_dependency = base.clone();
    explicit_empty_dependency["dependency_authority"] = serde_json::json!({});
    assert_eq!(
        base_identity,
        authority_identity(&explicit_empty_dependency)
    );
    let mut permuted = base.clone();
    permuted["token_vocabulary"]
        .as_array_mut()
        .unwrap()
        .reverse();
    for suffixes in permuted["quantity_concepts"]
        .as_object_mut()
        .unwrap()
        .values_mut()
    {
        suffixes.as_array_mut().unwrap().reverse();
    }
    assert_eq!(base_identity, authority_identity(&permuted));
    for (field, value) in [
        ("public_callables", "{}"),
        ("token_vocabulary", "[]"),
        ("quantity_concepts", "{}"),
        (
            "external_fixed_identifiers",
            r#"[{"profile":"rust","role":"function","owner":"fmt::Display","spelling":"fmt"}]"#,
        ),
        ("dependency_authority", r#"{"python_reorder_safe":true}"#),
    ] {
        let mut changed = base.clone();
        changed[field] = serde_json::from_str(value).unwrap();
        assert_ne!(base_identity, authority_identity(&changed), "{field}");
        assert_trailing_hard(&changed);
    }
    let mut changed_header = base.clone();
    changed_header["header_languages"]["documents/valid/c/calculate_velocity.h"] =
        serde_json::json!("cpp");
    assert_ne!(base_identity, authority_identity(&changed_header));
    assert_trailing_hard(&changed_header);
    let first = br#"{"schema_version":4,"quantity_concepts":{"alpha":["rad"],"beta":["deg"]}}"#;
    let second = br#"{"schema_version":4,"quantity_concepts":{"beta":["deg"],"alpha":["rad"]}}"#;
    assert_eq!(
        authority_identity_bytes(first),
        authority_identity_bytes(second)
    );
}

// 封存：规则身份与规范字节

/// 验证规则目录同时决定问题分类和语义身份
#[test]
fn rule_catalog_finding_and_semantic_identity() {
    let review = sealed(review_sources(
        &reviewer(),
        "rule-catalog",
        &[("src/value.py", "distance_m = 1  # explanation\n")],
    ));
    let finding = review.findings().first().unwrap();

    assert_eq!(finding.rule(), "source.trailing_comment");
    assert_eq!(finding.grade(), csu::FindingGrade::HardViolation);
    assert_eq!(
        finding.message(),
        "ordinary comments must not share a physical line with code"
    );
    assert_eq!(finding.question(), None);
    let fixture = include_str!("../../verification/fixtures/manifest.json");
    let manifest: serde_json::Value = serde_json::from_str(fixture).unwrap();
    let expected = manifest["semantic_authority_digest"].as_str().unwrap();
    assert_eq!(authority_digest(&review), expected);
    assert_eq!(
        review.seal(),
        "4cd2bf8a21849b6b28dc7cc44c4add89c4dba780069a8d7602cb8dd7e5c80238"
    );

    let canonical: serde_json::Value =
        serde_json::from_slice(&review.canonical_bytes()).unwrap();
    assert!(canonical.get("presentation").is_none());
}

/// 验证五类审查输入的规范字节与封存摘要
#[test]
fn review_identity_is_canonical() {
    let cases: [(&str, &str, &[u8], &str, &str); 5] = [
        (
            "clean",
            "src/velocity.py",
            "def _calculate_velocity():\n    \"\"\"\n    计算平均速度\n    \"\"\"\n    return 1\n".as_bytes(),
            "6e7cd4ba1f3e49860ef1f83454217b0e50196c0a633fecaca701d62277059792",
            "8968072a3455e7ca1bb87fa3f885766add95e8707e57a8ee8bb69154b0179acf",
        ),
        ("findings", "src/value.py", b"Q = 1\n", "18c392ed552e494fad48e296169819977482eff3a9d654085bebe5e7bcf0b2e8", "36dc63eb3d4845968b9fa818dc2a2b1133b41717d132f76c87fefe5dc2626780"),
        ("source-rejected", "src/value.py", b"\xff", "ee79cf59629256214468945579daeca9f2996c9d8824cc2bf1dbd8c7529b4274", "19ea679c59f9b14be284793a5a78bc11af4afdf3773273e19c76e87a550eef53"),
        ("documentation-blocked", "src/unowned.c", "/**\n * 计算平均速度\n */\ndouble calculate_velocity(void);\n".as_bytes(), "1628f8151d0bdeea6d11f7f888be192a0bc21623a25f34dc035507f8b405d32a", "2c48ca792ba3cc3db69f34f6c4438cba706a2c6b832befa5acaf16dc67b6d75f"),
        ("dependency-blocked", "src/dependency.py", b"import os\n", "b1b0e8581559ab9bd5fab598fd88f0fabf46d7d00c12743532084cad988ba556", "940c5e9a777986bbefc251f055d209c68d934cccb49d4e811ec673e02185bc9b"),
    ];
    for (identity, path, bytes, canonical, seal) in cases {
        let documents = [SourceDocument {
            relative_path: path,
            bytes,
        }];
        let review =
            sealed(reviewer().review(ReviewInput::Documents(DocumentSet {
                revision: &format!("golden-{identity}"),
                documents: &documents,
            })));
        assert_eq!(
            blake3::hash(&review.canonical_bytes()).to_hex().as_str(),
            canonical
        );
        assert_eq!(review.seal(), seal);
    }
}
