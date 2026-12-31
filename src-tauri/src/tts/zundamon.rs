//! 読み上げ本文の語尾を、登録済みの規則で変換する。

// (ます形の語幹, 現在・過去・否定の読み上げ語尾)
const VERBS: &[(&str, &str, &str, &str)] = &[
    ("食べ", "食べるのだ", "食べたのだ", "食べないのだ"),
    ("行き", "行くのだ", "行ったのだ", "行かないのだ"),
    ("確認し", "確認するのだ", "確認したのだ", "確認しないのだ"),
];

const I_ADJECTIVES: &[&str] = &[
    "楽しい",
    "嬉しい",
    "おいしい",
    "美味しい",
    "面白い",
    "すごい",
];

pub fn convert(body: &str) -> String {
    if [b"http://".as_slice(), b"https://".as_slice()]
        .iter()
        .any(|scheme| {
            body.as_bytes()
                .windows(scheme.len())
                .any(|part| part.eq_ignore_ascii_case(scheme))
        })
    {
        return body.to_owned();
    }

    let mut result = String::with_capacity(body.len());
    let mut rest = body;
    while let Some(boundary) = rest.find(|ch| is_punctuation(ch) || matches!(ch, '\n' | '\r')) {
        let (sentence, tail) = rest.split_at(boundary);
        let punctuation_len = tail.len() - tail.trim_start_matches(is_punctuation).len();
        // 改行は句読点の並びと分け、次の行にある疑問符をこの文に適用しない。
        let (delimiter, next) = tail.split_at(punctuation_len.max(1));
        push_sentence(&mut result, sentence, delimiter.contains(['？', '?']));
        result.push_str(delimiter);
        rest = next;
    }
    push_sentence(&mut result, rest, false);
    result
}

fn is_punctuation(ch: char) -> bool {
    matches!(ch, '。' | '！' | '？' | '!' | '?')
}

fn push_sentence(result: &mut String, sentence: &str, question: bool) {
    let trimmed = sentence.trim_end();
    let before_laughter = trimmed.trim_end_matches(['w', 'ｗ']);
    let core = if before_laughter.ends_with(|ch: char| {
        ch.is_ascii_alphanumeric() || matches!(ch, 'Ａ'..='Ｚ' | 'ａ'..='ｚ' | '０'..='９')
    }) {
        trimmed
    } else {
        before_laughter.trim_end()
    };

    if let Some((prefix, ending)) = rewrite_ending(core, question) {
        result.push_str(prefix);
        result.push_str(ending);
        result.push_str(&sentence[core.len()..]);
    } else {
        result.push_str(sentence);
    }
}

fn rewrite_ending(sentence: &str, question: bool) -> Option<(&str, &'static str)> {
    if ["のだ", "のだよ", "のだね"]
        .iter()
        .any(|ending| sentence.ends_with(ending))
    {
        return None;
    }

    if question {
        if let Some(prefix) = sentence.strip_suffix("かな") {
            if !prefix.trim().is_empty() {
                return Some((prefix, "なのだろうか"));
            }
        }
    }

    let sentence = if question && (sentence.ends_with("ですか") || sentence.ends_with("ますか"))
    {
        sentence.strip_suffix('か').unwrap_or(sentence)
    } else {
        sentence
    };

    // 「なのです」も末尾の「の」を残し、一般の「です」「でした」より先に扱う。
    if let Some(prefix) = sentence.strip_suffix("のです") {
        return (!prefix.trim().is_empty()).then_some((prefix, "のだ"));
    }
    if let Some(prefix) = sentence.strip_suffix("のでした") {
        if let Some(noun) = prefix.strip_suffix('な') {
            return (!noun.trim().is_empty()).then_some((noun, "だったのだ"));
        }
        // 未登録の動詞は過去形を推測せず、原文を保つ。
        return VERBS.iter().find_map(|(_, plain, past, _)| {
            let verb = plain.strip_suffix("のだ")?;
            prefix.strip_suffix(verb).map(|rest| (rest, *past))
        });
    }

    for (ending, replacement) in [
        ("てください", "てほしいのだ"),
        ("でください", "でほしいのだ"),
        ("でしょう", "かもしれないのだ"),
        ("でした", "だったのだ"),
        ("じゃん", "なのだ"),
        ("かも", "かもしれないのだ"),
    ] {
        if let Some(prefix) = sentence.strip_suffix(ending) {
            return (!prefix.trim().is_empty()).then_some((prefix, replacement));
        }
    }

    for (stem, plain, past, negative) in VERBS {
        for (ending, replacement) in [("ます", *plain), ("ました", *past), ("ません", *negative)]
        {
            if let Some(prefix) = sentence
                .strip_suffix(ending)
                .and_then(|s| s.strip_suffix(stem))
            {
                return Some((prefix, replacement));
            }
        }
    }

    if let Some(prefix) = sentence.strip_suffix("です") {
        if I_ADJECTIVES
            .iter()
            .any(|adjective| prefix.ends_with(adjective))
        {
            return Some((prefix, "のだ"));
        }
        if !prefix.ends_with('い') && !prefix.trim().is_empty() {
            return Some((prefix, "なのだ"));
        }
    }

    // 「読んだ」「泳いだ」などの過去形を「だ」の断定と区別する。
    for (ending, replacement) in [("だよ", "なのだよ"), ("だね", "なのだね"), ("だ", "なのだ")]
    {
        if let Some(prefix) = sentence.strip_suffix(ending) {
            return (!prefix.ends_with(['ん', 'い']) && !prefix.trim().is_empty())
                .then_some((prefix, replacement));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::convert;

    #[test]
    fn converts_explanatory_endings_without_repeating_no() {
        for (input, expected) in [
            ("猫なのです。", "猫なのだ。"),
            ("行くのです。", "行くのだ。"),
            ("猫なのですか？", "猫なのだ？"),
            ("行くのですか？", "行くのだ？"),
            ("猫なのでした。", "猫だったのだ。"),
            ("行くのでした。", "行ったのだ。"),
            ("パンを食べるのでした。", "パンを食べたのだ。"),
            ("確認するのでした。", "確認したのだ。"),
            ("泳ぐのでした。", "泳ぐのでした。"),
        ] {
            assert_eq!(convert(input), expected, "input: {input:?}");
        }
    }

    #[test]
    fn preserves_bodies_with_uppercase_or_embedded_url_schemes() {
        for input in [
            "HTTPS://example.com/猫です",
            "HTTP://example.com/猫です",
            "見てhttps://example.com/猫です",
            "猫です。見てHtTp://example.com/犬です。",
        ] {
            assert_eq!(convert(input), input);
        }
    }

    #[test]
    fn converts_registered_endings_and_preserves_other_text() {
        for (input, expected) in [
            ("", ""),
            (" \t　", " \t　"),
            ("URL省略", "URL省略"),
            ("https://example.com/猫です", "https://example.com/猫です"),
            (
                "猫です。 http://example.com 犬です。",
                "猫です。 http://example.com 犬です。",
            ),
            ("！？。🙂", "！？。🙂"),
            ("草。wｗ！", "草。wｗ！"),
            ("最高ですｗw！？。", "最高なのだｗw！？。"),
            ("初見なのだ！行くのだ。", "初見なのだ！行くのだ。"),
            ("猫なのだよｗ。猫なのだね！", "猫なのだよｗ。猫なのだね！"),
            ("猫です。楽しいです。", "猫なのだ。楽しいのだ。"),
            ("猫でした。", "猫だったのだ。"),
            ("食べます。", "食べるのだ。"),
            ("食べました。", "食べたのだ。"),
            ("食べません。", "食べないのだ。"),
            (
                "行きます。行きました。行きません。",
                "行くのだ。行ったのだ。行かないのだ。",
            ),
            (
                "確認します。確認しました。確認しません。",
                "確認するのだ。確認したのだ。確認しないのだ。",
            ),
            ("晴れるでしょう。", "晴れるかもしれないのだ。"),
            (
                "見てください！ 水をください。",
                "見てほしいのだ！ 水をください。",
            ),
            ("読んでください。", "読んでほしいのだ。"),
            (
                "猫だよ。猫だね。猫だ。",
                "猫なのだよ。猫なのだね。猫なのだ。",
            ),
            ("猫じゃん！猫かも。", "猫なのだ！猫かもしれないのだ。"),
            (
                "猫ですか？食べますか？猫かな？",
                "猫なのだ？食べるのだ？猫なのだろうか？",
            ),
            (
                "猫ですか!? 食べますか。猫かな\n?",
                "猫なのだ!? 食べますか。猫かな\n?",
            ),
            (
                "初見。楽しい！走る。読んだ。泳ぎます。",
                "初見。楽しい！走る。読んだ。泳ぎます。",
            ),
            (
                "泳いだ。珍しいです。泳ぎますか？",
                "泳いだ。珍しいです。泳ぎますか？",
            ),
            ("読んだよ。泳いだね。", "読んだよ。泳いだね。"),
            ("ABC123", "ABC123"),
            ("猫です wow！猫です Ａｗ！", "猫です wow！猫です Ａｗ！"),
            (
                "  猫です \twｗ　!\r\n 犬です\n",
                "  猫なのだ \twｗ　!\r\n 犬なのだ\n",
            ),
            ("読み上げテストです", "読み上げテストなのだ"),
        ] {
            assert_eq!(convert(input), expected, "input: {input:?}");
        }
    }
}
