use serde::Serialize;

use crate::cost::TokenCounts;
use crate::pricing::ModelPricing;

#[derive(Clone, Copy, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheMetrics {
    pub cache_read_ratio: Option<f64>,
    pub cache_net_savings: Option<f64>,
}

pub struct CacheTotals {
    prompt_tokens: u64,
    cached_tokens: u64,
    counts_known: bool,
    savings: Option<f64>,
}

impl Default for CacheTotals {
    fn default() -> Self {
        Self {
            prompt_tokens: 0,
            cached_tokens: 0,
            counts_known: true,
            savings: Some(0.0),
        }
    }
}

impl CacheTotals {
    pub fn add(
        &mut self,
        tokens: TokenCounts,
        counts_known: bool,
        write_tier_known: bool,
        price: Option<&ModelPricing>,
    ) {
        let prompt = tokens.input + tokens.cache_write_5m + tokens.cache_write_1h + tokens.cache_read;
        self.prompt_tokens += prompt;
        self.cached_tokens += tokens.cache_read;
        self.counts_known &= counts_known;
        let savings = net_savings(tokens, counts_known, write_tier_known, price);
        self.savings = self.savings.zip(savings).map(|(total, request)| total + request);
    }

    pub fn finish(&self) -> CacheMetrics {
        CacheMetrics {
            cache_read_ratio: (self.counts_known && self.prompt_tokens > 0)
                .then(|| self.cached_tokens as f64 / self.prompt_tokens as f64),
            cache_net_savings: self.savings,
        }
    }
}

fn net_savings(
    tokens: TokenCounts,
    counts_known: bool,
    write_tier_known: bool,
    price: Option<&ModelPricing>,
) -> Option<f64> {
    if !counts_known || (!write_tier_known && tokens.cache_write_5m > 0) {
        return None;
    }
    if tokens.cache_read == 0 && tokens.cache_write_5m == 0 && tokens.cache_write_1h == 0 {
        return Some(0.0);
    }
    let price = price?;
    let prompt = tokens.input + tokens.cache_write_5m + tokens.cache_write_1h + tokens.cache_read;
    let published = price.published_rates(prompt);
    published.input?;
    if tokens.cache_read > 0 {
        published.cache_read?;
    }
    if tokens.cache_write_5m > 0 {
        published.cache_write_5m?;
    }
    if tokens.cache_write_1h > 0 {
        published.cache_write_1h?;
    }
    let rates = price.effective(prompt);
    Some(
        tokens.cache_read as f64 * (rates.input - rates.cache_read)
            + tokens.cache_write_5m as f64 * (rates.input - rates.cache_write_5m)
            + tokens.cache_write_1h as f64 * (rates.input - rates.cache_write_1h),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pricing::Rates;

    fn price() -> ModelPricing {
        let mut price = ModelPricing::default();
        price.base = Rates {
            input: Some(4e-6),
            output: Some(20e-6),
            cache_read: Some(1e-6),
            cache_write_5m: Some(5e-6),
            cache_write_1h: Some(8e-6),
        };
        price
    }

    #[test]
    fn read_ratio_is_token_weighted_and_cache_writes_are_input() {
        let mut totals = CacheTotals::default();
        totals.add(TokenCounts { input: 60, cache_read: 40, ..Default::default() }, true, true, None);
        assert_eq!(totals.finish().cache_read_ratio, Some(0.4));
        totals.add(TokenCounts { input: 900, ..Default::default() }, true, true, None);
        assert_eq!(totals.finish().cache_read_ratio, Some(0.04));
        let mut anthropic = CacheTotals::default();
        anthropic.add(
            TokenCounts { input: 50, cache_write_5m: 30, cache_read: 20, ..Default::default() },
            true,
            true,
            None,
        );
        assert_eq!(anthropic.finish().cache_read_ratio, Some(0.2));
    }

    #[test]
    fn savings_subtract_writes_and_keep_negative_results() {
        let mut totals = CacheTotals::default();
        let price = price();
        totals.add(TokenCounts { cache_read: 1_000_000, ..Default::default() }, true, true, Some(&price));
        assert!((totals.finish().cache_net_savings.unwrap() - 3.0).abs() < 1e-9);
        totals.add(TokenCounts { cache_write_1h: 1_000_000, ..Default::default() }, true, true, Some(&price));
        assert!((totals.finish().cache_net_savings.unwrap() + 1.0).abs() < 1e-9);
        totals.add(TokenCounts { cache_write_5m: 1_000_000, ..Default::default() }, true, true, Some(&price));
        assert!((totals.finish().cache_net_savings.unwrap() + 2.0).abs() < 1e-9);
    }

    #[test]
    fn missing_counts_and_missing_rates_stay_unknown() {
        let mut totals = CacheTotals::default();
        totals.add(TokenCounts::default(), true, true, None);
        assert!(totals.finish().cache_read_ratio.is_none());
        assert_eq!(totals.finish().cache_net_savings, Some(0.0));
        totals.add(TokenCounts { input: 10, ..Default::default() }, true, true, None);
        assert_eq!(totals.finish().cache_read_ratio, Some(0.0));
        totals.add(TokenCounts { input: 100, ..Default::default() }, false, true, Some(&price()));
        assert!(totals.finish().cache_read_ratio.is_none());
        assert!(totals.finish().cache_net_savings.is_none());
        let mut missing_rate = price();
        missing_rate.base.cache_read = None;
        let mut totals = CacheTotals::default();
        totals.add(TokenCounts { cache_read: 100, ..Default::default() }, true, true, Some(&missing_rate));
        assert_eq!(totals.finish().cache_read_ratio, Some(1.0));
        assert!(totals.finish().cache_net_savings.is_none());
    }

    #[test]
    fn long_context_uses_the_same_complete_prompt_in_both_costs() {
        let mut price = price();
        price.tier_threshold = 100;
        price.above = Rates { input: Some(8e-6), cache_read: Some(2e-6), ..Default::default() };
        let mut totals = CacheTotals::default();
        totals.add(TokenCounts { input: 100, cache_read: 1, ..Default::default() }, true, true, Some(&price));
        assert!((totals.finish().cache_net_savings.unwrap() - 6e-6).abs() < 1e-12);
        price.above.cache_read = None;
        let mut totals = CacheTotals::default();
        totals.add(TokenCounts { input: 100, cache_read: 1, ..Default::default() }, true, true, Some(&price));
        assert!(totals.finish().cache_net_savings.is_none());
    }
}
