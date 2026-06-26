use crate::models::brand_safety::BrandSafetyVerdict;
use crate::models::candidate::{PhoenixScores, PostCandidate};
use crate::models::query::ScoredPostsQuery;

const FOR_YOU_MIN_MULTIPLIER: f64 = 0.75;
const FOR_YOU_MULTIPLIER_SPAN: f64 = 0.50;
const FOLLOWING_MIN_MULTIPLIER: f64 = 0.90;
const FOLLOWING_MULTIPLIER_SPAN: f64 = 0.20;

#[derive(Clone, Copy, Debug, Default)]
pub struct ContractQualityScore {
    pub epistemic_quality: f64,
    pub prosocial_quality: f64,
    pub user_fit: f64,
    pub reality_value: f64,
    pub safety_quality: f64,
}

/// Reranks engagement predictions through an explicit quality contract.
///
/// The scorer keeps the existing Phoenix action model as the base relevance signal, then
/// applies a bounded multiplier for content quality. This avoids replacing learned relevance
/// with a hand-authored ideology while making the optimization target reviewable.
pub struct ContractQualityScorer;

impl ContractQualityScorer {
    pub fn rerank_score(
        query: &ScoredPostsQuery,
        candidate: &PostCandidate,
        base_score: f64,
    ) -> f64 {
        if !base_score.is_finite() {
            return base_score;
        }

        let contract = Self::score_contract(candidate);
        let quality = contract.composite();
        let multiplier = if query.in_network_only {
            FOLLOWING_MIN_MULTIPLIER + FOLLOWING_MULTIPLIER_SPAN * quality
        } else {
            FOR_YOU_MIN_MULTIPLIER + FOR_YOU_MULTIPLIER_SPAN * quality
        };

        base_score * multiplier
    }

    pub fn score_contract(candidate: &PostCandidate) -> ContractQualityScore {
        let scores = &candidate.phoenix_scores;
        let negative_feedback = Self::negative_feedback(scores);

        ContractQualityScore {
            epistemic_quality: Self::epistemic_quality(candidate, negative_feedback),
            prosocial_quality: Self::prosocial_quality(scores, negative_feedback),
            user_fit: Self::user_fit(scores),
            reality_value: Self::reality_value(candidate),
            safety_quality: Self::safety_quality(candidate),
        }
    }

    fn epistemic_quality(candidate: &PostCandidate, negative_feedback: f64) -> f64 {
        let mut quality = 1.0 - negative_feedback;

        if candidate.tweet_text.trim().is_empty() {
            quality -= 0.10;
        }
        if matches!(
            candidate.brand_safety_verdict,
            Some(BrandSafetyVerdict::MediumRisk)
        ) {
            quality -= 0.20;
        }
        if !candidate.safety_labels.is_empty() {
            quality -= (candidate.safety_labels.len() as f64 * 0.03).min(0.15);
        }

        clamp01(quality)
    }

    fn prosocial_quality(scores: &PhoenixScores, negative_feedback: f64) -> f64 {
        let constructive_intent = avg(&[
            scores.follow_author_score,
            scores.share_via_dm_score,
            scores.dwell_score,
        ]);
        clamp01(0.70 + 0.30 * constructive_intent - negative_feedback)
    }

    fn user_fit(scores: &PhoenixScores) -> f64 {
        avg(&[
            scores.favorite_score,
            scores.retweet_score,
            scores.share_score,
            scores.dwell_score,
            scores.vqv_score,
            scores.follow_author_score,
        ])
    }

    fn reality_value(candidate: &PostCandidate) -> f64 {
        let mut value = 0.50;

        if candidate.in_network.unwrap_or(false) {
            value += 0.15;
        }
        if candidate.has_media.unwrap_or(false) {
            value += 0.10;
        }
        if candidate.in_reply_to_tweet_id.is_some()
            || candidate.quoted_tweet_id.is_some()
            || candidate.retweeted_tweet_id.is_some()
        {
            value += 0.10;
        }
        if candidate.fav_count.unwrap_or(0)
            + candidate.reply_count.unwrap_or(0)
            + candidate.repost_count.unwrap_or(0)
            + candidate.quote_count.unwrap_or(0)
            > 0
        {
            value += 0.10;
        }

        clamp01(value)
    }

    fn safety_quality(candidate: &PostCandidate) -> f64 {
        match candidate.brand_safety_verdict.unwrap_or_default() {
            BrandSafetyVerdict::Safe => 1.0,
            BrandSafetyVerdict::LowRisk => 0.80,
            BrandSafetyVerdict::MediumRisk => 0.45,
            BrandSafetyVerdict::Unspecified => 0.60,
        }
    }

    fn negative_feedback(scores: &PhoenixScores) -> f64 {
        avg(&[
            scores.not_interested_score,
            scores.block_author_score,
            scores.mute_author_score,
            scores.report_score,
            scores.not_dwelled_score,
        ])
    }
}

impl ContractQualityScore {
    pub fn composite(&self) -> f64 {
        clamp01(
            self.epistemic_quality * 0.30
                + self.prosocial_quality * 0.25
                + self.user_fit * 0.20
                + self.reality_value * 0.15
                + self.safety_quality * 0.10,
        )
    }
}

fn avg(values: &[Option<f64>]) -> f64 {
    let mut total = 0.0;
    let mut count = 0.0;

    for value in values.iter().flatten() {
        total += clamp01(*value);
        count += 1.0;
    }

    if count == 0.0 {
        0.0
    } else {
        total / count
    }
}

fn clamp01(value: f64) -> f64 {
    if !value.is_finite() {
        0.0
    } else {
        value.clamp(0.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contract_score_penalizes_high_negative_feedback() {
        let mut high_quality = PostCandidate::default();
        high_quality.tweet_text = "measured update with source context".to_string();
        high_quality.brand_safety_verdict = Some(BrandSafetyVerdict::Safe);
        high_quality.phoenix_scores.favorite_score = Some(0.8);
        high_quality.phoenix_scores.dwell_score = Some(0.8);

        let mut hostile = high_quality.clone();
        hostile.phoenix_scores.report_score = Some(0.9);
        hostile.phoenix_scores.block_author_score = Some(0.9);

        assert!(
            ContractQualityScorer::score_contract(&high_quality).composite()
                > ContractQualityScorer::score_contract(&hostile).composite()
        );
    }

    #[test]
    fn for_you_rerank_has_stronger_quality_range_than_following() {
        let mut candidate = PostCandidate::default();
        candidate.tweet_text = "field report".to_string();
        candidate.brand_safety_verdict = Some(BrandSafetyVerdict::Safe);
        candidate.phoenix_scores.favorite_score = Some(1.0);
        candidate.phoenix_scores.dwell_score = Some(1.0);

        let for_you = ScoredPostsQuery::default();
        let mut following = ScoredPostsQuery::default();
        following.in_network_only = true;

        let for_you_score = ContractQualityScorer::rerank_score(&for_you, &candidate, 1.0);
        let following_score = ContractQualityScorer::rerank_score(&following, &candidate, 1.0);

        assert!(for_you_score > following_score);
    }
}
