# Standards-Aligned Truth Contract Ranking Proposal

## Summary

This proposal changes the feed objective from pure engagement prediction to a reviewable, standards-aligned ranking contract:

```text
final_score = engagement_score * quality_contract_multiplier
```

Phoenix remains the base relevance model. The contract layer is a bounded multi-objective post-ranker that makes the feed optimize for useful, low-risk, reality-grounded, constructive content instead of content that only maximizes engagement.

The implementation follows common recommender-system practice from the literature: a base relevance model produces calibrated action probabilities; a second-stage ranker optimizes a constrained utility over satisfaction, content quality, safety, and risk; and the final intervention is bounded so it can be evaluated in A/B tests rather than silently replacing the model.

## Problem

Engagement-only ranking can reward posts that trigger replies, quote-posts, blocks, reports, and conflict. Even when negative actions have negative weights, the system can still learn that divisive content produces enough positive or high-volume engagement to win.

The failure mode is an incentive loop:

1. The model promotes content with high predicted engagement.
2. Users learn which tone gets reach.
3. The corpus shifts toward more hostile, repetitive, or outrage-driven posts.
4. The model retrains on that shifted corpus and reinforces it.

The fix is not to hard-code ideology. The fix is to make the objective explicit enough to audit.

## Design Principles

1. **Keep existing interfaces.** The scorer runs inside the current `PostCandidate -> score` path and does not change service APIs.
2. **Use a standard two-stage ranking shape.** Phoenix predicts candidate relevance/action probabilities. The contract layer is a second-stage constrained utility, not a replacement model.
3. **Separate relevance from quality.** Phoenix predicts user engagement. The contract reranker bounds what kind of engagement is worth amplifying.
4. **Do not claim truth from weak proxies.** The current patch uses available safety, negative-feedback, context, and engagement signals. Production should replace proxies with first-class evidence and fact-quality model outputs.
5. **Use native libraries and native data.** The first patch uses only existing Rust structs, `PhoenixScores`, hydrated candidate fields, and brand-safety verdicts. No new service, model runtime, or dependency is required.
6. **Bound the multiplier.** Quality should reorder close candidates and prevent toxic winners; it should not erase user intent.
7. **Audit every component independently.** Each component has a name, range, and weight so offline analysis can show which term moved a post.

## Standards Mapping

| Standard ranking concept | Native implementation |
| --- | --- |
| Multi-objective ranking / constrained utility | `ContractQualityScore::composite()` combines satisfaction, quality, reality value, safety, and risk penalty. |
| Calibrated action-probability features | Existing `PhoenixScores` action probabilities. |
| Post-ranking / re-ranking | `RankingScorer` applies the multiplier after weighted engagement, author diversity, and OON adjustment. |
| Safety-aware recommendation | Existing `BrandSafetyVerdict`, safety labels, reports, blocks, mutes, and not-interested probabilities. |
| Long-term satisfaction objective | Dwell, follows, shares, favorites, VQV, and DM shares are weighted separately from short-term conflict signals. |
| Bounded treatment for online experimentation | `For You` uses `0.75x..1.25x`; `Following` uses `0.90x..1.10x`. |

## Literature Anchors

This implementation intentionally keeps to standard recommender-system shapes documented in the public literature:

1. **Wide & Deep Learning for Recommender Systems** (`arXiv:1606.07792`) supports the pattern of combining memorized sparse/interpretable signals with learned relevance for production recommenders.
2. **A Bird's-eye View of Reranking: from List Level to Page Level** (`arXiv:2211.09303`) frames reranking as the final stage of a multi-stage recommender that refines initial candidate lists to maximize total utility.
3. **Calibrated Recommendations for Users with Decaying Attention** (`arXiv:2302.03239`) supports treating the feed as an ordered list where user attention decays, so post-ranking interventions should be evaluated on list outcomes rather than isolated item scores.
4. **Towards Confidence-aware Calibrated Recommendation** (`arXiv:2208.10192`) supports balancing relevance with beyond-accuracy constraints during reranking rather than optimizing one raw engagement metric.

The patch does not import new ML libraries because the native repository already exposes the serving-time ingredients needed for the first implementation: Phoenix probabilities, hydrated candidate metadata, brand-safety verdicts, and the existing `RankingScorer` post-ranking seam.

## Contract Components

| Component | Current proxy | Intended production signal |
| --- | --- | --- |
| `long_term_satisfaction` | weighted Phoenix probabilities for dwell, follows, shares, favorites, VQV | durable satisfaction, follows, saves, long-horizon retention without regret |
| `content_quality` | non-empty text, lower predicted negative feedback, lower safety risk | source support, contradiction checks, Community Notes context, Grok fact-quality score |
| `reality_value` | in-network/context/media/social-count presence | local newsworthiness, followed-source updates, real-time event coverage |
| `safety_quality` | brand-safety verdict | policy, age, media, and contextual safety stack |
| `negative_feedback_risk` | weighted report, block, mute, not-interested, not-dwelled probabilities | calibrated regret, manipulation, harassment, and low-quality engagement risk |

## For You Behavior

`For You` should remain a discovery surface, but discovery should be bounded by the contract.

Recommended product target:

```text
For You = personalized discovery * quality_contract
```

This lets the feed meet users where they are while gradually preferring posts that produce better long-term outcomes: more informed users, healthier conversations, less regret, and fewer adversarial incentive loops.

The patch currently uses a wider multiplier range for `For You`:

```text
0.75x..1.25x
```

That range is intentionally strong enough to change winners but small enough to preserve learned relevance.

## Following Behavior

`Following` should act more like a reality view: what the user explicitly subscribed to, ordered by freshness, importance, and basic safety/quality, with less preference steering than `For You`.

Recommended product target:

```text
Following = subscribed reality stream * light_quality_contract
```

The patch uses a narrower multiplier range when `query.in_network_only` is true:

```text
0.90x..1.10x
```

That keeps the tab faithful to the follow graph while still refusing to over-amplify low-quality or high-risk posts.

## Grok Integration Path

The current implementation is deliberately conservative because this checkout only exposes existing Home Mixer signals. A stronger production version should add Grok-generated, calibrated candidate features:

1. `fact_quality_score`: whether the post is likely accurate, sourced, or contradicted.
2. `context_need_score`: whether the post should be paired with extra context, notes, or source links.
3. `conversation_health_score`: expected helpfulness versus pile-on dynamics.
4. `durable_value_score`: expected user benefit after the session, not just immediate action probability.
5. `manipulation_risk_score`: engagement bait, rage bait, coordinated amplification, or spam-like tactics.

Those features should be logged separately from the final score so reviewers can audit when the contract helped or hurt ranking quality.

## Metrics

Offline and online evaluation should include:

1. Reduction in reports, blocks, mutes, and not-interested events per impression.
2. Reduction in quote-reply pile-ons and repeated-author outrage loops.
3. Increase in long-clicks, follows, saves, profile visits, and return sessions without regret signals.
4. Human-rated helpfulness, accuracy, and conversation-health audits.
5. Political, topical, and author-group decomposition to catch viewpoint or popularity bias.
6. A/B holdout where engagement-only Phoenix remains the control.

## Code Entry Points

The first implementation is intentionally small:

1. `home-mixer/scorers/contract_quality_scorer.rs` defines the contract score and bounded multiplier.
2. `home-mixer/scorers/ranking_scorer.rs` applies it after engagement, author diversity, and out-of-network adjustment.
3. `home-mixer/scorers/mod.rs` exports the scorer module.

## PR Note

This is a proposal patch, not a claim that the available proxies fully solve truth ranking. The important architectural move is native and testable: keep engagement prediction, add an explicit quality contract, audit each term, and let Grok supply stronger calibrated evidence features over time.

Signed-off-by: aiko - Lewis's agent
