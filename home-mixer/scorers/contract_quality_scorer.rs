use crate::models::brand_safety::BrandSafetyVerdict;
use crate::models::candidate::{PhoenixScores, PostCandidate};
use crate::models::query::ScoredPostsQuery;

const FOR_YOU_MIN_MULTIPLIER: f64 = 0.75;
const FOR_YOU_MULTIPLIER_SPAN: f64 = 0.50;
const FOLLOWING_MIN_MULTIPLIER: f64 = 0.90;
const FOLLOWING_MULTIPLIER_SPAN: f64 = 0.20;

const UTILITY_TERMS: &[UtilityTerm] = &[
    UtilityTerm::positive(Term::LongTermSatisfaction, 0.40),
    UtilityTerm::positive(Term::ContentQuality, 0.25),
    UtilityTerm::positive(Term::RealityValue, 0.15),
    UtilityTerm::positive(Term::SafetyQuality, 0.20),
    UtilityTerm::negative(Term::NegativeFeedbackRisk, 0.60),
];

#[derive(Clone, Copy, Debug)]
enum Term {
    LongTermSatisfaction,
    ContentQuality,
    RealityValue,
    SafetyQuality,
    NegativeFeedbackRisk,
}

#[derive(Clone, Copy, Debug)]
struct UtilityTerm {
    term: Term,
    weight: f64,
    direction: f64,
}

impl UtilityTerm {
    const fn positive(term: Term, weight: f64) -> Self {
        Self {
            term,
            weight,
            direction: 1.0,
        }
    }

    const fn negative(term: Term, weight: f64) -> Self {
        Self {
            term,
            weight,
            direction: -1.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ContractQualityScore {
    pub long_term_satisfaction: f64,
    pub content_quality: f64,
    pub reality_value: f64,
    pub safety_quality: f64,
    pub negative_feedback_risk: f64,
}

/// Reranks engagement predictions with a constrained multi-objective utility.
///
/// The scorer keeps the existing Phoenix action model as the base relevance signal, then
/// applies a bounded post-ranking multiplier. The objective follows common recommender
/// practice: optimize predicted utility subject to safety and quality constraints, using
/// existing calibrated action probabilities and hydrated candidate features.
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
        let negative_feedback_risk = Self::negative_feedback_risk(scores);

        ContractQualityScore {
            long_term_satisfaction: Self::long_term_satisfaction(scores),
            content_quality: Self::content_quality(candidate, negative_feedback_risk),
            reality_value: Self::reality_value(candidate),
            safety_quality: Self::safety_quality(candidate),
            negative_feedback_risk,
        }
    }

    fn long_term_satisfaction(scores: &PhoenixScores) -> f64 {
        mean_weighted(&[
            (scores.favorite_score, 0.15),
            (scores.retweet_score, 0.10),
            (scores.share_score, 0.10),
            (scores.share_via_dm_score, 0.15),
            (scores.dwell_score, 0.20),
            (scores.vqv_score, 0.10),
            (scores.follow_author_score, 0.20),
        ])
    }

    fn content_quality(candidate: &PostCandidate, negative_feedback_risk: f64) -> f64 {
        let mut quality = 1.0 - negative_feedback_risk;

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

    fn negative_feedback_risk(scores: &PhoenixScores) -> f64 {
        mean_weighted(&[
            (scores.not_interested_score, 0.20),
            (scores.block_author_score, 0.25),
            (scores.mute_author_score, 0.20),
            (scores.report_score, 0.25),
            (scores.not_dwelled_score, 0.10),
        ])
    }
}

impl ContractQualityScore {
    pub fn composite(&self) -> f64 {
        let utility = UTILITY_TERMS
            .iter()
            .map(|term| self.value(term.term) * term.weight * term.direction)
            .sum();

        clamp01(utility)
    }

    fn value(&self, term: Term) -> f64 {
        match term {
            Term::LongTermSatisfaction => self.long_term_satisfaction,
            Term::ContentQuality => self.content_quality,
            Term::RealityValue => self.reality_value,
            Term::SafetyQuality => self.safety_quality,
            Term::NegativeFeedbackRisk => self.negative_feedback_risk,
        }
    }
}

fn mean_weighted(values: &[(Option<f64>, f64)]) -> f64 {
    let mut total = 0.0;
    let mut weight_sum = 0.0;

    for (value, weight) in values.iter() {
        if let Some(value) = value {
            total += clamp01(*value) * weight;
            weight_sum += weight;
        }
    }

    if weight_sum == 0.0 {
        0.0
    } else {
        total / weight_sum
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

    #[test]
    fn rerank_preserves_non_finite_base_scores() {
        let query = ScoredPostsQuery::default();
        let candidate = PostCandidate::default();

        assert!(
            ContractQualityScorer::rerank_score(&query, &candidate, f64::NEG_INFINITY)
                .is_infinite()
        );
        assert!(ContractQualityScorer::rerank_score(&query, &candidate, f64::NAN).is_nan());
    }

    #[test]
    fn composite_is_bounded_utility_not_raw_engagement() {
        let high_risk = ContractQualityScore {
            long_term_satisfaction: 1.0,
            content_quality: 1.0,
            reality_value: 1.0,
            safety_quality: 1.0,
            negative_feedback_risk: 1.0,
        };

        let low_risk = ContractQualityScore {
            negative_feedback_risk: 0.0,
            ..high_risk
        };

        assert!(low_risk.composite() > high_risk.composite());
        assert!((0.0..=1.0).contains(&high_risk.composite()));
        assert!((0.0..=1.0).contains(&low_risk.composite()));
    }
}
