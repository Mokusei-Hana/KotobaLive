use crate::config::LlmProfileConfig;
use crate::translate::ContextTurn;

pub const PLACEHOLDER_TARGET_LANG: &str = "{{target_lang}}";
pub const PLACEHOLDER_GLOSSARY: &str = "{{glossary}}";
pub const PLACEHOLDER_CONTEXT: &str = "{{context}}";

/// Formats a target language code into a clear instruction string while preserving the code.
pub fn format_target_language(code: &str) -> String {
    let trimmed = code.trim();
    if trimmed.is_empty() {
        return "简体中文 (zh-CN)".to_string();
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "zh" | "zh-cn" | "zh-hans" => "简体中文 (zh-CN)".to_string(),
        "zh-tw" | "zh-hant" => "繁體中文 (zh-TW)".to_string(),
        "en" | "en-us" | "en-gb" => "English (en)".to_string(),
        "ko" | "ko-kr" => "한국어 (ko)".to_string(),
        "ja" | "ja-jp" => "日本語 (ja)".to_string(),
        _ => trimmed.to_string(),
    }
}

/// Formats recent finalized utterances into a compact context block for pronoun/subject resolution.
pub fn format_context_turns(context: &[ContextTurn]) -> String {
    let mut lines = Vec::new();
    for turn in context {
        let ja = turn.text_ja.trim();
        if ja.is_empty() {
            continue;
        }
        match turn.translation.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(tr) => lines.push(format!("- 原文：{ja}\n  译文：{tr}")),
            None => lines.push(format!("- 原文：{ja}")),
        }
    }
    lines.join("\n")
}

/// Safely renders `{{target_lang}}`, `{{glossary}}`, and `{{context}}` placeholders in a prompt
/// template.
///
/// - Missing placeholders in custom user prompts never error.
/// - Empty `glossary_block` or `context_block` removes its immediately preceding section title so
///   no dangling headings are sent to the model.
/// - Non-empty `glossary_block` or `context_block` is cleanly appended when a custom template
///   omits the corresponding placeholder.
pub fn render_system_prompt(
    template: &str,
    target_language: &str,
    glossary_block: &str,
    context_block: &str,
) -> String {
    let base_template = if template.trim().is_empty() {
        LlmProfileConfig::default_realtime().system_prompt
    } else {
        template.to_string()
    };

    let has_glossary_placeholder = base_template.contains(PLACEHOLDER_GLOSSARY);
    let has_context_placeholder = base_template.contains(PLACEHOLDER_CONTEXT);

    let target_lang_label = format_target_language(target_language);
    let glossary = glossary_block.trim();
    let context = context_block.trim();

    let with_lang = base_template.replace(PLACEHOLDER_TARGET_LANG, &target_lang_label);
    let mut output_lines: Vec<String> = Vec::new();

    for raw_line in with_lang.lines() {
        let mut line = raw_line.to_string();

        if line.contains(PLACEHOLDER_GLOSSARY) {
            if glossary.is_empty() {
                if handle_empty_placeholder_line(&mut output_lines, &mut line, PLACEHOLDER_GLOSSARY)
                {
                    continue;
                }
            } else {
                line = line.replace(PLACEHOLDER_GLOSSARY, glossary);
            }
        }

        if line.contains(PLACEHOLDER_CONTEXT) {
            if context.is_empty() {
                if handle_empty_placeholder_line(&mut output_lines, &mut line, PLACEHOLDER_CONTEXT)
                {
                    continue;
                }
            } else {
                line = line.replace(PLACEHOLDER_CONTEXT, context);
            }
        }

        output_lines.push(line);
    }

    let mut rendered = collapse_blank_lines(&output_lines);

    if !has_glossary_placeholder && !glossary.is_empty() {
        if !rendered.is_empty() {
            rendered.push_str("\n\n");
        }
        rendered.push_str("专有名词术语表（若出现请严格采用指定译名）：\n");
        rendered.push_str(glossary);
    }

    if !has_context_placeholder && !context.is_empty() {
        if !rendered.is_empty() {
            rendered.push_str("\n\n");
        }
        rendered.push_str("最近上下文：\n");
        rendered.push_str(context);
    }

    rendered.trim().to_string()
}

/// Returns `true` if the current line should be dropped altogether.
fn handle_empty_placeholder_line(
    output_lines: &mut Vec<String>,
    line: &mut String,
    placeholder: &str,
) -> bool {
    let trimmed = line.trim();
    if trimmed == placeholder {
        if let Some(prev) = output_lines.last() {
            if is_section_heading(prev) {
                output_lines.pop();
            }
        }
        return true;
    }

    // Inline heading such as "术语表：{{glossary}}" with nothing meaningful left once removed.
    if let Some((prefix, suffix)) = trimmed.split_once(placeholder) {
        if suffix.trim().is_empty() && is_section_heading(prefix) {
            return true;
        }
    }

    *line = line.replace(placeholder, "");
    false
}

fn is_section_heading(line: &str) -> bool {
    let trimmed = line.trim();
    !trimmed.is_empty() && (trimmed.ends_with(':') || trimmed.ends_with('：'))
}

fn collapse_blank_lines(lines: &[String]) -> String {
    let mut out: Vec<&str> = Vec::with_capacity(lines.len());
    let mut prev_blank = true;

    for line in lines {
        let is_blank = line.trim().is_empty();
        if is_blank {
            if !prev_blank {
                out.push("");
                prev_blank = true;
            }
        } else {
            out.push(line.as_str());
            prev_blank = false;
        }
    }

    while out.last().is_some_and(|l| l.is_empty()) {
        out.pop();
    }

    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_dangling_headings_when_glossary_and_context_are_empty() {
        let tpl = LlmProfileConfig::default_realtime().system_prompt;
        let rendered = render_system_prompt(&tpl, "zh-CN", "", "");
        assert!(rendered.contains("简体中文 (zh-CN)"));
        assert!(!rendered.contains("专有名词术语表"));
        assert!(!rendered.contains("最近上下文"));
        assert!(!rendered.contains("{{"));
    }

    #[test]
    fn renders_glossary_and_context_placeholders_when_present() {
        let tpl = LlmProfileConfig::default_realtime().system_prompt;
        let ctx = format_context_turns(&[ContextTurn {
            text_ja: "昨日はライブだったよ".to_string(),
            translation: Some("昨天有现场演出哦".to_string()),
        }]);
        let rendered = render_system_prompt(&tpl, "zh-TW", "- 推す -> 应援", &ctx);
        assert!(rendered.contains("繁體中文 (zh-TW)"));
        assert!(rendered.contains("专有名词术语表"));
        assert!(rendered.contains("- 推す -> 应援"));
        assert!(rendered.contains("最近上下文"));
        assert!(rendered.contains("昨日はライブだったよ"));
        assert!(rendered.contains("昨天有现场演出哦"));
    }

    #[test]
    fn custom_prompt_without_placeholders_still_works_and_injects_active_glossary() {
        let custom = "请自然口语化翻译偶像舞台 MC。";
        let empty = render_system_prompt(custom, "zh-CN", "", "");
        assert_eq!(empty, custom);

        let with_glossary = render_system_prompt(custom, "zh-CN", "- 星街すいせい -> 星街彗星", "");
        assert!(with_glossary.starts_with(custom));
        assert!(with_glossary.contains("- 星街すいせい -> 星街彗星"));
        assert!(!with_glossary.contains("最近上下文"));
    }
}
