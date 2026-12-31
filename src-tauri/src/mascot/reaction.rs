use serde::Serialize;

use crate::{
    model::{ChatMessage, Fragment, MessageKind},
    moderation::Verdict,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum MascotReaction {
    Nod,
    Thinking,
    Laugh,
    Happy,
    Surprised,
}

impl MascotReaction {
    pub(super) const PRIORITY: [Self; 5] = [
        Self::Surprised,
        Self::Happy,
        Self::Laugh,
        Self::Thinking,
        Self::Nod,
    ];
}

pub fn classify_reaction(msg: &ChatMessage, verdict: &Verdict) -> Option<MascotReaction> {
    if *verdict == Verdict::Hide || msg.route.uncounted {
        return None;
    }
    match msg.kind {
        MessageKind::SuperChat | MessageKind::Bits => return Some(MascotReaction::Surprised),
        MessageKind::Gift | MessageKind::Membership => return Some(MascotReaction::Happy),
        MessageKind::System => return None,
        MessageKind::Normal => {}
    }

    let text: String = msg
        .fragments
        .iter()
        .map(|part| match part {
            Fragment::Text { text } => text.as_str(),
            Fragment::Emote { .. } => " ",
        })
        .collect();
    let text = text.trim_end();
    if text.ends_with(['?', '？']) {
        return Some(MascotReaction::Thinking);
    }
    let token = text.split_whitespace().next_back().unwrap_or_default();
    let url = token.contains("://")
        || token
            .get(..4)
            .is_some_and(|p| p.eq_ignore_ascii_case("www."))
        || (token.contains('.') && token.contains('/'));
    let suffix = text.trim_end_matches(['w', 'ｗ']);
    let laugh = text.ends_with('草')
        || (suffix.len() < text.len()
            && !suffix.ends_with(|c: char| {
                c.is_ascii_alphanumeric()
                    || matches!(c, 'Ａ'..='Ｚ' | 'ａ'..='ｚ' | '０'..='９' | '_')
            }));
    Some(if !url && laugh {
        MascotReaction::Laugh
    } else {
        MascotReaction::Nod
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::moderation::Moderator;

    #[test]
    fn reactions_follow_kind_text_and_visibility() {
        use MascotReaction::*;
        use MessageKind::*;
        for (kind, text, hidden, uncounted, expected) in [
            (Normal, "草", false, false, Some(Laugh)),
            (Normal, "それは草", false, false, Some(Laugh)),
            (Normal, "www", false, false, Some(Laugh)),
            (Normal, "すごいｗw", false, false, Some(Laugh)),
            (Normal, "new", false, false, Some(Nod)),
            (Normal, "www.new", false, false, Some(Nod)),
            (Normal, "https://example.com/w", false, false, Some(Nod)),
            (Normal, "example.com/w", false, false, Some(Nod)),
            (
                Normal,
                "https://example.com/w 草",
                false,
                false,
                Some(Laugh),
            ),
            (Normal, "本当？ ", false, false, Some(Thinking)),
            (Normal, "really?", false, false, Some(Thinking)),
            (Gift, "really?", false, false, Some(Happy)),
            (Membership, "草", false, false, Some(Happy)),
            (SuperChat, "草", false, false, Some(Surprised)),
            (Bits, "really?", false, false, Some(Surprised)),
            (SuperChat, "NG", true, false, None),
            (Normal, "NG", true, false, None),
            (Gift, "草", false, true, None),
            (System, "event", false, false, None),
        ] {
            let mut msg = crate::system_tts_message("comment".into(), text.into(), 0);
            msg.kind = kind;
            msg.route.uncounted = uncounted;
            let verdict = if hidden { Verdict::Hide } else { Verdict::Show };
            assert_eq!(
                classify_reaction(&msg, &verdict),
                expected,
                "{kind:?} {text}"
            );
        }

        let mut moderator = Moderator::new(&crate::config::ModerationConfig {
            ng_words: vec!["NG".into()],
            ..Default::default()
        });
        let mut msg = crate::system_tts_message("hidden".into(), "草".into(), 0);
        msg.kind = Normal;
        moderator.hide_id(&msg.id);
        assert_eq!(classify_reaction(&msg, &moderator.judge(&msg)), None);
        msg.id = "ng".into();
        msg.fragments = vec![Fragment::text("NG www")];
        assert_eq!(classify_reaction(&msg, &moderator.judge(&msg)), None);
    }
}
