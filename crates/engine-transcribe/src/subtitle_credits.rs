//! Hex's trailing subtitle-credits & silence-phrase filter (`src/transcription/subtitle_credits.rs`).
//! Strips hallucinated broadcast/community subtitle credits that Whisper & Cohere append at
//! trailing pauses, without removing real speech containing those words in the middle of a sentence.

const CREDITS: &[&str] = &[
    "Sous-titrage Société Radio-Canada",
    "Sous-titrage ST' 501",
    "Sous-titres réalisés par la communauté d'Amara.org",
    "Sous-titres par la communauté d'Amara.org",
    "Subtitles by the Amara.org community",
    "Untertitel der Amara.org-Community",
    "İzlediğiniz için teşekkür ederim",
    "Altyazı M.K.",
    "Altyazı M.",
    "Продолжение следует",
    "Субтитры сделал DimaTorzok",
    "Субтитры делал DimaTorzok",
    "Субтитры создавались сообществом Amara.org",
    "Редактор субтитров А.Семкин Корректор А.Егорова",
    "Редактор субтитров А.Синецкая Корректор А.Егорова",
    "谢谢观看",
    "謝謝觀看",
    "感谢观看",
    "感謝觀看",
    "谢谢大家收看",
    "謝謝大家收看",
    "感谢收看",
    "感謝收看",
    "字幕由 Amara.org 社区提供",
    "字幕由 Amara.org 社群提供",
    "请不吝点赞 订阅 转发 打赏支持明镜与点点栏目",
    "請不吝點讚 訂閱 轉發 打賞支持明鏡與點點欄目",
    "未完待续",
    "未完待續",
    "优优独播剧场",
    "優優獨播劇場",
    "Norsk teksting av Nicolai Winther",
    "Teksting av Nicolai Winther",
    "Tekstet av Nicolai Winther",
    "Undertekster av AI-Media",
    "Takk for at du så på",
];

const SILENCE_PHRASES: &[&str] = &[
    "Thank you",
    "Thank you very much",
    "Thank you so much",
    "Thank you for watching",
    "Thanks for watching",
    "Thanks",
    "Okay",
    "OK",
    "Bye",
    "Bye bye",
    "You",
];

fn is_combining(c: char) -> bool {
    matches!(c, '\u{0300}'..='\u{036F}')
}

fn is_han(c: char) -> bool {
    matches!(c, '\u{4E00}'..='\u{9FFF}' | '\u{3400}'..='\u{4DBF}')
}

fn fold(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter(|c| !is_combining(*c))
        .map(|c| if c == 'ı' { 'i' } else { c })
        .collect()
}

fn tokens(text: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut start = None;
    for (idx, ch) in text.char_indices() {
        if is_han(ch) {
            if let Some(b) = start.take() {
                out.push((b, fold(&text[b..idx])));
            }
            out.push((idx, ch.to_string()));
        } else if ch.is_alphanumeric() {
            start.get_or_insert(idx);
        } else if is_combining(ch) && start.is_some() {
            // Keep combining mark inside token
        } else if let Some(b) = start.take() {
            out.push((b, fold(&text[b..idx])));
        }
    }
    if let Some(b) = start {
        out.push((b, fold(&text[b..])));
    }
    out
}

fn tokens_of(text: &str) -> Vec<String> {
    tokens(text).into_iter().map(|(_, t)| t).collect()
}

pub fn strip_trailing_credits(text: &str) -> Option<(String, usize)> {
    let toks = tokens(text);
    let credits: Vec<Vec<String>> = CREDITS.iter().map(|c| tokens_of(c)).collect();
    let mut end = toks.len();
    'outer: loop {
        for credit in &credits {
            let len = credit.len();
            if len <= end && toks[end - len..end].iter().map(|(_, t)| t).eq(credit.iter()) {
                end -= len;
                continue 'outer;
            }
        }
        break;
    }
    if end == toks.len() {
        return None;
    }
    let kept = text[..toks[end].0].trim_end_matches(|c: char| {
        c.is_whitespace() || matches!(c, ',' | ';' | ':' | '-' | '–' | '—' | '，' | '；' | '：' | '、')
    });
    Some((kept.to_string(), toks.len() - end))
}

pub fn is_silence_phrase(text: &str) -> bool {
    let toks = tokens_of(text);
    if toks.is_empty() {
        return false;
    }
    SILENCE_PHRASES.iter().any(|p| tokens_of(p) == toks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_trailing_credit_only() {
        assert_eq!(
            strip_trailing_credits("会议改到明天。谢谢观看。"),
            Some(("会议改到明天。".into(), 4))
        );
        assert_eq!(strip_trailing_credits("谢谢观看我们的产品演示。"), None);
        assert!(is_silence_phrase("Thank you for watching!"));
        assert!(!is_silence_phrase("Okay, let's start."));
    }
}
