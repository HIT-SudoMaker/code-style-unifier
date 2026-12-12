use super::Language;
use crate::authority::{DocumentationCarrierLaw, narrative_law, profile_law};
use std::collections::BTreeMap;

/// 文档行的正文、相对缩进和代码标记
pub(super) struct DocumentationLine<'carrier> {
    pub(super) text: &'carrier str,
    pub(super) left_padding: &'carrier str,
    pub(super) is_code: bool,
}

/// 分离文档正文和行首缩进
pub(super) fn documentation_line(line: &str) -> Option<DocumentationLine<'_>> {
    let text = line.trim();
    (!matches!(text, "\"\"\"" | "/**" | "*/" | "/")).then_some(
        DocumentationLine {
            text,
            left_padding: &line[..line.len() - line.trim_start().len()],
            is_code: false,
        },
    )
}

/// 提取文档正文并标记代码行
pub(super) fn documentation_lines(
    language: Language,
    carrier: &str,
) -> Vec<DocumentationLine<'_>> {
    let mut lines = match profile_law(language.key()).documentation.carrier {
        DocumentationCarrierLaw::PythonSuite => {
            carrier.lines().filter_map(documentation_line).collect()
        }
        DocumentationCarrierLaw::RustOuter => {
            rust_documentation_lines(carrier)
        }
        DocumentationCarrierLaw::NativeAdjacent => {
            native_family_documentation_lines(carrier)
        }
    };
    let mut fence = None;
    for line in &mut lines {
        line.is_code = documentation_line_is_code(
            line,
            &mut fence,
            language == Language::Rust,
        );
    }
    lines
}
/// 去除 C/C++ 文档行首的星号和可选空格
fn native_family_documentation_lines(
    carrier: &str,
) -> Vec<DocumentationLine<'_>> {
    carrier
        .lines()
        .filter_map(|line| {
            let decoration = line.trim_start();
            let content = decoration.strip_prefix('*').unwrap_or(decoration);
            let content = content.strip_prefix(' ').unwrap_or(content);
            documentation_line(content)
        })
        .collect()
}
/// 去除 Rust 外层文档标记并保留正文缩进
pub(super) fn rust_documentation_lines(
    carrier: &str,
) -> Vec<DocumentationLine<'_>> {
    if let Some(body) = carrier
        .strip_prefix("/**")
        .and_then(|body| body.strip_suffix("*/"))
    {
        let body = body.strip_prefix(' ').unwrap_or(body);
        let body = body.strip_suffix(' ').unwrap_or(body);
        return body
            .lines()
            .filter_map(|line| {
                let decoration = line.trim_start_matches([' ', '\t']);
                let content = decoration
                    .strip_prefix('*')
                    .map(|content| {
                        content.strip_prefix(' ').unwrap_or(content)
                    })
                    .unwrap_or(line);
                documentation_line(content)
            })
            .collect();
    }
    carrier
        .lines()
        .filter_map(|line| {
            let content = line.strip_prefix("///").unwrap_or(line);
            documentation_line(content.strip_prefix(' ').unwrap_or(content))
        })
        .collect()
}
/// 检查 Rust 文档缩进是否达到四列
pub(super) fn rust_markdown_line_is_indented_code(line: &str) -> bool {
    let mut column = 0_usize;
    for byte in line.bytes() {
        match byte {
            b' ' => column += 1,
            b'\t' => column += 4 - column % 4,
            _ => break,
        }
        if column >= 4 {
            return true;
        }
    }
    false
}
/// 识别围栏代码和 Rust 缩进代码
pub(super) fn documentation_line_is_code(
    line: &DocumentationLine<'_>,
    fence: &mut Option<(char, usize)>,
    indented: bool,
) -> bool {
    if indented && rust_markdown_line_is_indented_code(line.left_padding) {
        return true;
    }
    if let Some(marker @ ('`' | '~')) = line.text.chars().next() {
        let count = line
            .text
            .chars()
            .take_while(|value| *value == marker)
            .count();
        if count >= 3 {
            if let Some((open, minimum)) = *fence {
                if marker == open
                    && count >= minimum
                    && line.text[count..].trim().is_empty()
                {
                    *fence = None;
                }
                return true;
            } else if marker != '`' || !line.text[count..].contains('`') {
                *fence = Some((marker, count));
                return true;
            }
        }
    }
    fence.is_some()
}

/// 正文中的违规句号和待确认圆括号
#[derive(Debug, Default)]
pub(super) struct NarrativePunctuation {
    pub(super) punctuation: bool,
    pub(super) parenthesized: bool,
}

/// 定位 Markdown 链接目标的字节区间
///
/// 区间包含链接文字后的右方括号和目标末尾的右圆括号
fn narrative_target_ranges(text: &str) -> BTreeMap<usize, usize> {
    let mut ranges = BTreeMap::new();
    let Some(first) = text.find('[') else {
        return ranges;
    };
    let mut ends = Vec::new();
    for (index, byte) in text.bytes().enumerate().skip(first + 1).rev() {
        if byte == b')' {
            ends.push(index + 1);
        } else if byte == b'('
            && let Some(end) = ends.pop()
            && text.as_bytes()[index - 1] == b']'
        {
            ranges.insert(index - 1, end);
        }
    }
    ranges
}

/// 检查正文与链接文字中的句号和圆括号
///
/// 跳过配对反引号内的代码和括号闭合的链接目标
pub(super) fn narrative_punctuation(text: &str) -> NarrativePunctuation {
    let mut punctuation = NarrativePunctuation::default();
    let mut ranges = None;
    let mut rest = text;
    while !rest.is_empty() {
        if rest.starts_with('`') {
            let marker_count =
                rest.bytes().take_while(|byte| *byte == b'`').count();
            let marker = &rest[..marker_count];
            if let Some((end, _)) = rest[marker_count..]
                .match_indices(marker)
                .find(|(index, _)| {
                    !rest[marker_count..marker_count + index].ends_with('`')
                        && !rest[marker_count + index + marker_count..]
                            .starts_with('`')
                })
            {
                rest = &rest[marker_count + end + marker_count..];
                continue;
            }
            // 反引号未配对时仍检查后文
            rest = &rest[marker_count..];
            continue;
        }
        if rest.starts_with("](")
            && let Some(end) = ranges
                .get_or_insert_with(|| narrative_target_ranges(text))
                .get(&(text.len() - rest.len()))
        {
            rest = &text[*end..];
            continue;
        }
        if rest.starts_with("https://") || rest.starts_with("http://") {
            let end = rest
                .find(|character: char| {
                    character.is_whitespace()
                        || matches!(character, '。' | '>')
                })
                .unwrap_or(rest.len());
            punctuation.punctuation |= rest[..end].ends_with('.');
            rest = &rest[end..];
            continue;
        }
        let character = rest
            .chars()
            .next()
            .expect("nonempty narrative has a character");
        let tail = &rest[character.len_utf8()..];
        punctuation.parenthesized |= narrative_law()
            .review_required_characters
            .contains(&character);
        if narrative_law().forbidden_terminators.contains(&character) {
            let prefix = &text[..text.len() - rest.len()];
            punctuation.punctuation |=
                character != '.' || sentence_terminator(prefix, tail);
        }
        rest = tail;
    }
    punctuation
}

/// 区分句末点号、列表序号和路径末段
fn sentence_terminator(prefix: &str, tail: &str) -> bool {
    let parent = prefix.ends_with("/.") || prefix.ends_with("\\.");
    let path = prefix.strip_suffix(['/', '\\']).is_some_and(|base| {
        base.ends_with(|character: char| !character.is_whitespace())
    });
    let list_marker = tail.starts_with(' ')
        && !prefix.is_empty()
        && prefix.bytes().all(|byte| byte.is_ascii_digit());
    if parent || path || list_marker {
        return false;
    }
    let after = tail
        .strip_prefix("**")
        .or_else(|| tail.strip_prefix("__"))
        .unwrap_or(tail);
    after
        .chars()
        .next()
        .is_none_or(|next| next.is_whitespace() || "\"'”’）)]".contains(next))
}
