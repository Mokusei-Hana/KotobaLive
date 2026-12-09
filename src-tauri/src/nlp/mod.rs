pub mod align;
pub mod live_buffer;

pub use live_buffer::{LiveSubtitleSnapshot, LiveSubtitleStore, SubtitleClearEvent};

use std::sync::{Mutex, OnceLock};

use lindera::dictionary::{load_dictionary_from_kind, DictionaryKind};
use lindera::mode::Mode;
use lindera::segmenter::Segmenter;
use lindera::tokenizer::Tokenizer;
use serde::{Deserialize, Serialize};

use crate::asr::{AsrOutputEvent, AsrStage};
use crate::error::{AppError, AppResult};
use align::{align_ruby, is_all_kana, katakana_to_hiragana};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UtteranceStage {
    Partial,
    Final,
    Translated,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SubtitleEvent {
    pub utterance_id: String,
    pub session_id: String,
    pub stage: UtteranceStage,
    pub timestamp_ms: i64,
    pub duration_ms: u32,
    pub text_ja: String,
    pub tokens: Vec<SubtitleToken>,
    pub translation: Option<String>,
    pub translation_streaming: bool,
    pub has_audio_clip: bool,
    #[serde(default)]
    pub live_revision: u64,
    #[serde(default)]
    pub clear_epoch: u64,
    #[serde(default)]
    pub session_utterance_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RubySegment {
    pub text: String,
    pub reading: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SubtitleToken {
    pub surface: String,
    pub lemma: String,
    pub reading: String,
    pub pos: String,
    pub ruby: Vec<RubySegment>,
    pub lookup_able: bool,
}

#[derive(Debug)]
struct RawMorpheme {
    surface: String,
    pos: String,
    sub_pos1: String,
    conj_form: String,
    lemma: String,
    reading_hira: String,
}

pub struct JapaneseAnalyzer {
    tokenizer: Tokenizer,
}

static GLOBAL_ANALYZER: OnceLock<JapaneseAnalyzer> = OnceLock::new();
static GLOBAL_ANALYZER_INIT_LOCK: Mutex<()> = Mutex::new(());

impl JapaneseAnalyzer {
    /// Initializes a new analyzer backed by Lindera's embedded IPADIC dictionary.
    pub fn new() -> AppResult<Self> {
        let dictionary = load_dictionary_from_kind(DictionaryKind::IPADIC)
            .map_err(|err| AppError::Nlp(format!("failed to load embedded IPADIC: {err}")))?;
        let segmenter = Segmenter::new(Mode::Normal, dictionary, None);
        let tokenizer = Tokenizer::new(segmenter);
        Ok(Self { tokenizer })
    }

    /// Analyzes a Japanese text string into structured `SubtitleToken`s with
    /// lemma restoration, POS tagging, lookup classification, and precise ruby alignment.
    pub fn analyze(&self, text: &str) -> AppResult<Vec<SubtitleToken>> {
        if text.is_empty() {
            return Ok(Vec::new());
        }

        let mut lindera_tokens = self
            .tokenizer
            .tokenize(text)
            .map_err(|err| AppError::Nlp(format!("tokenization failed: {err}")))?;

        let mut raw: Vec<RawMorpheme> = Vec::with_capacity(lindera_tokens.len());
        let mut cursor = 0_usize;

        for token in &mut lindera_tokens {
            // Preserve any gap bytes so concatenating surfaces strictly reproduces `text`.
            if token.byte_start > cursor && token.byte_start <= text.len() {
                let gap = &text[cursor..token.byte_start];
                raw.push(make_gap_morpheme(gap));
            }
            let surface = if token.byte_start <= token.byte_end && token.byte_end <= text.len() {
                text[token.byte_start..token.byte_end].to_string()
            } else {
                token.text.to_string()
            };
            cursor = token.byte_end.min(text.len());

            let details = token.details();
            raw.push(extract_morpheme(surface, &details));
        }

        if cursor < text.len() {
            raw.push(make_gap_morpheme(&text[cursor..]));
        }

        let merged = merge_inflection_chains(raw);
        Ok(merged.into_iter().map(into_subtitle_token).collect())
    }
}

/// Returns the process-wide singleton `JapaneseAnalyzer` (initialized once).
pub fn global_analyzer() -> AppResult<&'static JapaneseAnalyzer> {
    if let Some(analyzer) = GLOBAL_ANALYZER.get() {
        return Ok(analyzer);
    }
    let _init_guard = GLOBAL_ANALYZER_INIT_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(analyzer) = GLOBAL_ANALYZER.get() {
        return Ok(analyzer);
    }
    let analyzer = JapaneseAnalyzer::new()?;
    Ok(GLOBAL_ANALYZER.get_or_init(|| analyzer))
}

/// Convenience entry point for downstream ASR / translation pipelines.
pub fn analyze_japanese(text: &str) -> AppResult<Vec<SubtitleToken>> {
    global_analyzer()?.analyze(text)
}

/// Converts an `AsrOutputEvent` into an enriched `SubtitleEvent` with Lindera tokenization
/// and aligned `<ruby>` furigana segments. Falls back to a single plain token if analysis fails.
pub fn build_subtitle_event(session_id: String, output: &AsrOutputEvent) -> SubtitleEvent {
    let tokens = match analyze_japanese(&output.text_ja) {
        Ok(tokens) => tokens,
        Err(_) if output.text_ja.is_empty() => Vec::new(),
        Err(_) => vec![SubtitleToken {
            surface: output.text_ja.clone(),
            lemma: output.text_ja.clone(),
            reading: String::new(),
            pos: "UNK".to_string(),
            ruby: vec![RubySegment {
                text: output.text_ja.clone(),
                reading: None,
            }],
            lookup_able: false,
        }],
    };

    let stage = match output.stage {
        AsrStage::Partial => UtteranceStage::Partial,
        AsrStage::Final => UtteranceStage::Final,
    };

    SubtitleEvent {
        utterance_id: output.utterance_id.clone(),
        session_id,
        stage,
        timestamp_ms: output.timestamp_ms,
        duration_ms: output.duration_ms,
        text_ja: output.text_ja.clone(),
        tokens,
        translation: None,
        translation_streaming: false,
        has_audio_clip: output.has_audio_clip,
        live_revision: 0,
        clear_epoch: 0,
        session_utterance_count: 0,
    }
}

fn make_gap_morpheme(gap: &str) -> RawMorpheme {
    let pos = if gap.chars().all(char::is_whitespace) {
        "記号"
    } else {
        "その他"
    };
    RawMorpheme {
        surface: gap.to_string(),
        pos: pos.to_string(),
        sub_pos1: "空白".to_string(),
        conj_form: "*".to_string(),
        lemma: gap.to_string(),
        reading_hira: String::new(),
    }
}

fn extract_morpheme(surface: String, details: &[&str]) -> RawMorpheme {
    let pos = details
        .first()
        .copied()
        .filter(|s| !s.is_empty() && *s != "*")
        .unwrap_or("UNK")
        .to_string();
    let sub_pos1 = details.get(1).copied().unwrap_or("*").to_string();
    let conj_form = details.get(5).copied().unwrap_or("*").to_string();

    let lemma = details
        .get(6)
        .copied()
        .filter(|s| !s.is_empty() && *s != "*")
        .map(ToString::to_string)
        .unwrap_or_else(|| surface.clone());

    // IPADIC index 7 is 読み (standard kana orthography); index 8 is 発音.
    let reading_raw = details
        .get(7)
        .copied()
        .filter(|s| !s.is_empty() && *s != "*");

    let reading_hira = match reading_raw {
        Some(r) => katakana_to_hiragana(r),
        None if is_all_kana(&surface) => katakana_to_hiragana(&surface),
        None => String::new(),
    };

    RawMorpheme {
        surface,
        pos,
        sub_pos1,
        conj_form,
        lemma,
        reading_hira,
    }
}

/// Merges conjugated verb/i-adjective stems with immediately following pure-kana
/// inflectional suffixes (`動詞,接尾` such as `せる`/`させる`/`れる`/`られる` and `助動詞`
/// such as `ない`/`た`/`ます`/`たい`/`う`/`よう`) so users can look up the full
/// conjugated form (e.g. `食べなかった`, `食べさせられなかった`) directly via its root lemma.
fn merge_inflection_chains(morphemes: Vec<RawMorpheme>) -> Vec<RawMorpheme> {
    let mut result: Vec<RawMorpheme> = Vec::with_capacity(morphemes.len());

    for m in morphemes {
        let should_merge = result.last().is_some_and(|prev| can_attach_suffix(prev, &m));
        if should_merge {
            if let Some(prev) = result.last_mut() {
                prev.surface.push_str(&m.surface);
                prev.reading_hira.push_str(&m.reading_hira);
                prev.conj_form = m.conj_form;
            }
        } else {
            result.push(m);
        }
    }

    result
}

fn can_attach_suffix(prev: &RawMorpheme, next: &RawMorpheme) -> bool {
    let prev_is_pred = prev.pos == "動詞" || prev.pos == "形容詞";
    if !prev_is_pred {
        return false;
    }

    // Only attach when the preceding stem is an incomplete conjugated form
    // (not already a standalone dictionary/imperative/uninflected form).
    if matches!(
        prev.conj_form.as_str(),
        "基本形" | "体言接続" | "*" | "命令ｅ" | "命令ｒｏ" | "命令ｙｏ" | "命令ｉ"
    ) {
        return false;
    }

    if !is_all_kana(&next.surface) {
        return false;
    }

    let is_inflectional_verb_suffix = next.pos == "動詞" && next.sub_pos1 == "接尾";
    let is_auxiliary_verb = next.pos == "助動詞";

    is_inflectional_verb_suffix || is_auxiliary_verb
}

fn into_subtitle_token(m: RawMorpheme) -> SubtitleToken {
    let lookup_able = is_lookup_able(&m);
    let ruby = align_ruby(&m.surface, &m.reading_hira);
    SubtitleToken {
        surface: m.surface,
        lemma: m.lemma,
        reading: m.reading_hira,
        pos: m.pos,
        ruby,
        lookup_able,
    }
}

fn is_lookup_able(m: &RawMorpheme) -> bool {
    if m.surface.trim().is_empty() {
        return false;
    }
    if m.pos == "記号" {
        return false;
    }
    if m.surface.chars().all(is_non_lookup_char) {
        return false;
    }
    true
}

#[inline]
fn is_non_lookup_char(c: char) -> bool {
    if matches!(c, '\u{3005}' | '\u{3006}' | '\u{3007}') {
        return false;
    }
    !c.is_alphanumeric()
        || c.is_ascii_digit()
        || ('０'..='９').contains(&c)
        || ('\u{2150}'..='\u{218F}').contains(&c)
        || ('\u{2460}'..='\u{24FF}').contains(&c)
        || ('\u{2070}'..='\u{209F}').contains(&c)
        || matches!(c, '\u{00B2}' | '\u{00B3}' | '\u{00B9}' | '\u{30FC}' | '\u{FF70}')
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    fn seg(text: &str, reading: Option<&str>) -> RubySegment {
        RubySegment {
            text: text.to_string(),
            reading: reading.map(ToString::to_string),
        }
    }

    fn concat_surfaces(tokens: &[SubtitleToken]) -> String {
        tokens.iter().map(|t| t.surface.as_str()).collect()
    }

    fn assert_fidelity(text: &str, tokens: &[SubtitleToken]) {
        assert_eq!(
            concat_surfaces(tokens),
            text,
            "surface concatenation mismatch for: {text:?}"
        );
        for tok in tokens {
            let ruby_concat: String = tok.ruby.iter().map(|s| s.text.as_str()).collect();
            assert_eq!(
                ruby_concat, tok.surface,
                "ruby concatenation mismatch for token {:?}",
                tok.surface
            );
        }
    }

    #[test]
    fn ruby_alignment_core_examples() {
        assert_eq!(
            align_ruby("食べる", "たべる"),
            vec![seg("食", Some("た")), seg("べる", None)]
        );
        assert_eq!(
            align_ruby("申し込み", "もうしこみ"),
            vec![
                seg("申", Some("もう")),
                seg("し", None),
                seg("込", Some("こ")),
                seg("み", None),
            ]
        );
        assert_eq!(
            align_ruby("追い抜く", "おいぬく"),
            vec![
                seg("追", Some("お")),
                seg("い", None),
                seg("抜", Some("ぬ")),
                seg("く", None),
            ]
        );
        assert_eq!(
            align_ruby("新しい", "あたらしい"),
            vec![seg("新", Some("あたら")), seg("しい", None)]
        );
        assert_eq!(align_ruby("今日", "きょう"), vec![seg("今日", Some("きょう"))]);
        assert_eq!(align_ruby("大人", "おとな"), vec![seg("大人", Some("おとな"))]);
        assert_eq!(
            align_ruby("一生懸命", "いっしょうけんめい"),
            vec![seg("一生懸命", Some("いっしょうけんめい"))]
        );
        assert_eq!(align_ruby("人々", "ひとびと"), vec![seg("人々", Some("ひとびと"))]);
        assert_eq!(align_ruby("時々", "ときどき"), vec![seg("時々", Some("ときどき"))]);
        assert_eq!(align_ruby("日々", "ひび"), vec![seg("日々", Some("ひび"))]);
        assert_eq!(align_ruby("コーヒー", "こーひー"), vec![seg("コーヒー", None)]);
        assert_eq!(align_ruby("ありがとう", "ありがとう"), vec![seg("ありがとう", None)]);
        assert_eq!(
            align_ruby("言い合い", "いいあい"),
            vec![
                seg("言", Some("い")),
                seg("い", None),
                seg("合", Some("あ")),
                seg("い", None),
            ]
        );
        assert_eq!(
            align_ruby("お釣り", "おつり"),
            vec![seg("お", None), seg("釣", Some("つ")), seg("り", None)]
        );
        assert_eq!(
            align_ruby("騒々しい", "そうぞうしい"),
            vec![seg("騒々", Some("そうぞう")), seg("しい", None)]
        );
        assert_eq!(
            align_ruby("一ヶ月", "いっかげつ"),
            vec![seg("一ヶ月", Some("いっかげつ"))]
        );
        // Unalignable irregular reading must fall back cleanly without dropping chars
        assert_eq!(
            align_ruby("奇っ怪", "きかい"),
            vec![seg("奇っ怪", Some("きかい"))]
        );
        // Ambiguous infix kana must not produce wrong partial split like 物(も)・の・怪(のけ)
        assert_eq!(
            align_ruby("物の怪", "もののけ"),
            vec![seg("物の怪", Some("もののけ"))]
        );
        assert_eq!(
            align_ruby("お物の怪", "おもののけ"),
            vec![seg("お", None), seg("物の怪", Some("もののけ"))]
        );
        // Half-width katakana and katakana iteration marks
        assert_eq!(katakana_to_hiragana("ｺｰﾋｰｶﾞｽﾊﾟﾝｳﾞｧ"), "こーひーがすぱんゔぁ");
        assert_eq!(katakana_to_hiragana("ヽヾ"), "ゝゞ");
        assert!(is_all_kana("ｺｰﾋｰ"));
        assert_eq!(
            align_ruby("食ﾍﾞﾙ", "たべる"),
            vec![seg("食", Some("た")), seg("ﾍﾞﾙ", None)]
        );
    }

    #[test]
    fn analyze_single_words_and_alignment() {
        let tokens = analyze_japanese("食べる").unwrap();
        assert_eq!(tokens.len(), 1);
        assert_eq!(tokens[0].lemma, "食べる");
        assert_eq!(tokens[0].reading, "たべる");
        assert_eq!(tokens[0].pos, "動詞");
        assert_eq!(tokens[0].ruby, vec![seg("食", Some("た")), seg("べる", None)]);
        assert!(tokens[0].lookup_able);

        let tokens = analyze_japanese("申し込み").unwrap();
        assert_fidelity("申し込み", &tokens);
        let ruby_all: Vec<&RubySegment> = tokens.iter().flat_map(|t| &t.ruby).collect();
        assert_eq!(
            ruby_all,
            vec![
                &seg("申", Some("もう")),
                &seg("し", None),
                &seg("込", Some("こ")),
                &seg("み", None),
            ]
        );

        let tokens = analyze_japanese("今日").unwrap();
        assert_eq!(tokens.len(), 1);
        assert_eq!(tokens[0].reading, "きょう");
        assert_eq!(tokens[0].ruby, vec![seg("今日", Some("きょう"))]);

        for kana_word in ["コーヒー", "ありがとう"] {
            let tokens = analyze_japanese(kana_word).unwrap();
            assert_fidelity(kana_word, &tokens);
            assert!(
                tokens
                    .iter()
                    .flat_map(|t| &t.ruby)
                    .all(|s| s.reading.is_none()),
                "pure kana word {kana_word} must not have furigana: {tokens:?}"
            );
        }

        for (word, expected_reading) in [
            ("人々", "ひとびと"),
            ("時々", "ときどき"),
            ("日々", "ひび"),
            ("学校", "がっこう"),
        ] {
            let tokens = analyze_japanese(word).unwrap();
            assert_eq!(tokens.len(), 1, "unexpected split for {word}: {tokens:?}");
            assert_eq!(tokens[0].reading, expected_reading);
            assert_eq!(tokens[0].ruby, vec![seg(word, Some(expected_reading))]);
        }
    }

    #[test]
    fn analyze_conjugations_lemmas_and_keigo() {
        // Ichidan negative past & causative-passive negative past
        let t1 = analyze_japanese("食べなかった").unwrap();
        assert_eq!(t1.len(), 1, "expected merged verb chain: {t1:?}");
        assert_eq!(t1[0].surface, "食べなかった");
        assert_eq!(t1[0].lemma, "食べる");
        assert_eq!(t1[0].reading, "たべなかった");
        assert_eq!(t1[0].pos, "動詞");
        assert_eq!(
            t1[0].ruby,
            vec![seg("食", Some("た")), seg("べなかった", None)]
        );

        let t2 = analyze_japanese("食べさせられなかった").unwrap();
        assert_eq!(t2.len(), 1, "expected merged causative-passive chain: {t2:?}");
        assert_eq!(t2[0].surface, "食べさせられなかった");
        assert_eq!(t2[0].lemma, "食べる");
        assert_eq!(t2[0].reading, "たべさせられなかった");
        assert_eq!(
            t2[0].ruby,
            vec![seg("食", Some("た")), seg("べさせられなかった", None)]
        );

        // Godan past
        let t3 = analyze_japanese("走った").unwrap();
        assert_eq!(t3.len(), 1, "expected merged godan past: {t3:?}");
        assert_eq!(t3[0].lemma, "走る");
        assert_eq!(t3[0].reading, "はしった");
        assert_eq!(t3[0].ruby, vec![seg("走", Some("はし")), seg("った", None)]);

        // Godan verb with okurigana (申し込む / 追い抜く)
        let t4 = analyze_japanese("申し込む").unwrap();
        assert_fidelity("申し込む", &t4);
        assert!(t4.iter().any(|t| t.lemma == "申し込む"));

        let t5 = analyze_japanese("追い抜く").unwrap();
        assert_eq!(t5.len(), 1, "{t5:?}");
        assert_eq!(t5[0].lemma, "追い抜く");
        assert_eq!(
            t5[0].ruby,
            vec![
                seg("追", Some("お")),
                seg("い", None),
                seg("抜", Some("ぬ")),
                seg("く", None),
            ]
        );

        // Sahen & Kahen
        let t6 = analyze_japanese("勉強しました").unwrap();
        assert_fidelity("勉強しました", &t6);
        assert!(t6.iter().any(|t| t.surface == "勉強" && t.lemma == "勉強"));
        assert!(t6.iter().any(|t| t.surface == "しました" && t.lemma == "する"));

        let t7 = analyze_japanese("来なかった").unwrap();
        assert_eq!(t7.len(), 1, "{t7:?}");
        assert_eq!(t7[0].lemma, "来る");
        assert_eq!(t7[0].reading, "こなかった");
        assert_eq!(t7[0].ruby, vec![seg("来", Some("こ")), seg("なかった", None)]);

        // i-adjective & na-adjective
        let t8 = analyze_japanese("美しく咲く").unwrap();
        assert_fidelity("美しく咲く", &t8);
        assert_eq!(t8[0].surface, "美しく");
        assert_eq!(t8[0].lemma, "美しい");
        assert_eq!(t8[0].pos, "形容詞");

        let t9 = analyze_japanese("美しかった").unwrap();
        assert_eq!(t9.len(), 1, "{t9:?}");
        assert_eq!(t9[0].lemma, "美しい");
        assert_eq!(t9[0].pos, "形容詞");

        let t10 = analyze_japanese("静かな夜").unwrap();
        assert_fidelity("静かな夜", &t10);
        assert_eq!(t10[0].surface, "静か");
        assert_eq!(t10[0].lemma, "静か");
        assert!(t10[0].lookup_able);

        // Keigo
        let t11 = analyze_japanese("先生がそうおっしゃいました。").unwrap();
        assert_fidelity("先生がそうおっしゃいました。", &t11);
        assert!(
            t11.iter()
                .any(|t| t.surface == "おっしゃいました" && t.lemma == "おっしゃる"),
            "keigo verb not restored: {t11:?}"
        );

        // Additional conjugation forms: godan ん+だ, 行く irregular, 敬語, 申し込み token structure
        let t12 = analyze_japanese("本を読んだ").unwrap();
        assert_fidelity("本を読んだ", &t12);
        assert!(
            t12.iter().any(|t| t.surface == "読んだ"
                && t.lemma == "読む"
                && t.ruby == vec![seg("読", Some("よ")), seg("んだ", None)]),
            "godan んだ mismatch: {t12:?}"
        );

        let t13 = analyze_japanese("学校に行った").unwrap();
        assert_fidelity("学校に行った", &t13);
        assert!(
            t13.iter().any(|t| t.surface == "行った"
                && t.lemma == "行く"
                && t.ruby == vec![seg("行", Some("い")), seg("った", None)]),
            "行く irregular past mismatch: {t13:?}"
        );

        let t14 = analyze_japanese("ありがとうございました").unwrap();
        assert_fidelity("ありがとうございました", &t14);
        assert!(t14
            .iter()
            .flat_map(|t| &t.ruby)
            .all(|s| s.reading.is_none()));

        let t15 = analyze_japanese("申し込み").unwrap();
        assert_eq!(t15.len(), 1, "expected single token for 申し込み: {t15:?}");
        assert_eq!(t15[0].lemma, "申し込み");
        assert_eq!(t15[0].reading, "もうしこみ");

        let t16 = analyze_japanese("一生懸命").unwrap();
        assert_fidelity("一生懸命", &t16);
        assert_eq!(t16.len(), 1, "expected single token for 一生懸命: {t16:?}");
        assert_eq!(t16[0].reading, "いっしょうけんめい");
        assert_eq!(
            t16[0].ruby,
            vec![seg("一生懸命", Some("いっしょうけんめい"))]
        );

        let t17 = analyze_japanese("大人").unwrap();
        assert_eq!(t17.len(), 1, "expected single token for 大人: {t17:?}");
        assert_eq!(t17[0].reading, "おとな");
        assert_eq!(t17[0].ruby, vec![seg("大人", Some("おとな"))]);

        // Edge case: live idol slang / rare words / mixed punctuation & numbers
        let t18 = analyze_japanese("推しメンが最高すぎた！2026年12月5日").unwrap();
        assert_fidelity("推しメンが最高すぎた！2026年12月5日", &t18);
        assert!(
            t18.iter().any(|t| t.surface == "最高" && t.reading == "さいこう"),
            "unexpected tokens: {t18:?}"
        );
    }

    #[test]
    fn concatenation_fidelity_and_lookup_able_flags() {
        let samples = [
            "",
            "   ",
            "今日は会場に来てくれて本当にありがとう！",
            "コーヒーを2杯飲みました。美味しかった〜♪",
            "  ライブ配信（生放送） 2026年 100% 最高！！  ",
            "日々、人々の笑顔を見るために一生懸命頑張っています。",
            "食べさせられなかった理由を時々思い出します。",
            "新しい衣装で次の曲に行きますよー！",
        ];

        for sentence in samples {
            let tokens = analyze_japanese(sentence).unwrap();
            assert_fidelity(sentence, &tokens);

            for tok in &tokens {
                if tok.surface.trim().is_empty()
                    || matches!(
                        tok.surface.as_str(),
                        "。" | "、" | "！" | "？" | "（" | "）" | "♪" | "2" | "2026" | "100" | "%"
                    )
                {
                    assert!(
                        !tok.lookup_able,
                        "token {:?} (pos={}) should not be lookup_able",
                        tok.surface, tok.pos
                    );
                }
            }
        }

        // Unicode emoji, arrows, general punctuation, and enclosed digits must be non-lookupable,
        // while kanji numerals (三/百/万) remain lookupable for Japanese learners.
        let sym_tokens = analyze_japanese("🙂✨—※→○●①Ⅱ三百万円ｺｰﾋｰ").unwrap();
        assert_fidelity("🙂✨—※→○●①Ⅱ三百万円ｺｰﾋｰ", &sym_tokens);
        for tok in &sym_tokens {
            if ["🙂", "✨", "—", "※", "→", "○", "●", "①", "Ⅱ"]
                .iter()
                .any(|s| tok.surface.contains(s))
            {
                assert!(
                    !tok.lookup_able,
                    "symbol token {:?} (pos={}) should not be lookup_able",
                    tok.surface, tok.pos
                );
            }
        }
        assert!(sym_tokens.iter().any(|t| t.surface == "三" && t.lookup_able));
        assert!(sym_tokens.iter().any(|t| t.surface == "百" && t.lookup_able));
        assert!(sym_tokens.iter().any(|t| t.surface == "万" && t.lookup_able));
        assert!(sym_tokens
            .iter()
            .any(|t| t.surface == "ｺｰﾋｰ" && t.reading == "こーひー" && t.lookup_able));
    }

    #[test]
    fn benchmark_sentence_latency() {
        // Warm up singleton dictionary
        let _ = analyze_japanese("ウォームアップ").unwrap();

        let sentences = [
            "今日は渋谷のライブハウスに集まってくれて本当にありがとうございます！",
            "新しい衣装でのパフォーマンス、みんな楽しんでいただけましたか？",
            "時々不安になることもあるけれど、日々の応援が力になっています。",
            "次の曲はみんなでコールをしながら一緒に盛り上がっていきましょう！",
            "配信を見ている方々にもこの熱気が届いていると嬉しいです。",
        ];

        let iterations = 200;
        let start = Instant::now();
        for _ in 0..iterations {
            for s in &sentences {
                let tokens = analyze_japanese(s).unwrap();
                assert!(!tokens.is_empty());
            }
        }
        let elapsed = start.elapsed();
        let total_calls = (iterations * sentences.len()) as f64;
        let avg_ms = elapsed.as_secs_f64() * 1000.0 / total_calls;
        println!(
            "[T06 benchmark] {total_calls:.0} calls in {:?} -> avg {avg_ms:.4} ms/sentence",
            elapsed
        );
        // Generous upper bound even in unoptimized debug builds
        assert!(
            avg_ms < 20.0,
            "unexpectedly slow sentence analysis: {avg_ms:.3} ms"
        );
    }

    #[test]
    fn ipc_command_returns_valid_json_schema() {
        let sentence = "今日は新しい曲を申し込んで、コーヒーを飲みました！";
        let tokens = tauri::async_runtime::block_on(crate::commands::nlp_analyze_japanese(
            sentence.to_string(),
        ))
        .unwrap();
        assert_fidelity(sentence, &tokens);

        let json: serde_json::Value = serde_json::to_value(&tokens).unwrap();
        let arr = json.as_array().expect("expected JSON array of tokens");
        assert!(!arr.is_empty());
        for item in arr {
            assert!(item.get("surface").and_then(|v| v.as_str()).is_some());
            assert!(item.get("lemma").and_then(|v| v.as_str()).is_some());
            assert!(item.get("reading").and_then(|v| v.as_str()).is_some());
            assert!(item.get("pos").and_then(|v| v.as_str()).is_some());
            assert!(item.get("ruby").and_then(|v| v.as_array()).is_some());
            assert!(item.get("lookup_able").and_then(|v| v.as_bool()).is_some());
        }
        println!("[T06 IPC JSON sample] {}", serde_json::to_string(&json).unwrap());
    }

    #[test]
    fn build_subtitle_event_maps_asr_partial_and_final_with_ruby() {
        let partial = AsrOutputEvent {
            utterance_id: "utt-1".to_string(),
            stage: AsrStage::Partial,
            text_ja: "次の曲は".to_string(),
            timestamp_ms: 1000,
            duration_ms: 600,
            has_audio_clip: false,
        };
        let ev_partial = build_subtitle_event("sess-1".to_string(), &partial);
        assert_eq!(ev_partial.stage, UtteranceStage::Partial);
        assert_eq!(ev_partial.utterance_id, "utt-1");
        assert_eq!(ev_partial.session_id, "sess-1");
        assert!(ev_partial
            .tokens
            .iter()
            .any(|t| t.surface == "次" && t.ruby == vec![seg("次", Some("つぎ"))]));

        let final_out = AsrOutputEvent {
            utterance_id: "utt-1".to_string(),
            stage: AsrStage::Final,
            text_ja: "次の曲は盛り上がってね！".to_string(),
            timestamp_ms: 1000,
            duration_ms: 1900,
            has_audio_clip: true,
        };
        let ev_final = build_subtitle_event("sess-1".to_string(), &final_out);
        assert_eq!(ev_final.stage, UtteranceStage::Final);
        assert!(ev_final.has_audio_clip);
        assert_fidelity(&final_out.text_ja, &ev_final.tokens);
    }
}
