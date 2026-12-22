//! What model calls are estimated to cost, from the prices in the config.
//!
//! Amounts are integers in millionths of a US dollar (micro-dollars). A price
//! per million tokens is also a price in micro-units per token, so tokens
//! times price needs no further scaling. Prices are held as millionths too,
//! which keeps the arithmetic exact.

use crate::provider::CallUsage;

/// Millionths in a unit.
const MILLION: u64 = 1_000_000;

/// Prices per million tokens in the provider's currency, in millionths of
/// its unit (1.25 is 1 250 000).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PriceTable {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub cache_write_1h: u64,
}

/// What a model's tokens cost.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelPrices {
    pub base: PriceTable,
    /// Other prices for a call whose whole prompt has more tokens than this.
    pub long: Option<(u32, PriceTable)>,
    /// One unit of the prices in US dollars, in millionths.
    pub usd_rate: u64,
}

/// The tokens of a call by what they are billed as; nothing counts twice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TokenSplit {
    /// Prompt tokens neither read from a cache nor written to one.
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub cache_write_1h: u64,
}

impl TokenSplit {
    /// The cache counts never exceed the prompt, whatever was reported.
    pub fn of(call: &CallUsage) -> TokenSplit {
        let mut input = u64::from(call.prompt_tokens);
        let mut take = |tokens: u32| {
            let taken = u64::from(tokens).min(input);
            input -= taken;
            taken
        };
        let cache_read = take(call.cache_read_tokens);
        let cache_write = take(call.cache_write_tokens);
        let cache_write_1h = take(call.cache_write_1h_tokens);
        TokenSplit {
            input,
            output: u64::from(call.completion_tokens),
            cache_read,
            cache_write,
            cache_write_1h,
        }
    }

    pub fn total(&self) -> u64 {
        [
            self.input,
            self.output,
            self.cache_read,
            self.cache_write,
            self.cache_write_1h,
        ]
        .into_iter()
        .fold(0, u64::saturating_add)
    }

    pub fn add(&mut self, other: &TokenSplit) {
        for (to, from) in [
            (&mut self.input, other.input),
            (&mut self.output, other.output),
            (&mut self.cache_read, other.cache_read),
            (&mut self.cache_write, other.cache_write),
            (&mut self.cache_write_1h, other.cache_write_1h),
        ] {
            *to = to.saturating_add(from);
        }
    }
}

/// An estimated cost in micro-dollars, by what it is for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cost {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    /// Both kinds of cache write.
    pub cache_write: u64,
}

impl Cost {
    pub fn total(&self) -> u64 {
        [self.input, self.output, self.cache_read, self.cache_write]
            .into_iter()
            .fold(0, u64::saturating_add)
    }

    pub fn add(&mut self, other: &Cost) {
        for (to, from) in [
            (&mut self.input, other.input),
            (&mut self.output, other.output),
            (&mut self.cache_read, other.cache_read),
            (&mut self.cache_write, other.cache_write),
        ] {
            *to = to.saturating_add(from);
        }
    }
}

impl ModelPrices {
    /// The cost of one call. The total is rounded half up to a whole
    /// micro-dollar; the parts are rounded so that they add up to it.
    pub fn cost(&self, call: &CallUsage) -> Cost {
        let table = match &self.long {
            Some((above, table)) if call.prompt_tokens > *above => table,
            _ => &self.base,
        };
        let tokens = TokenSplit::of(call);
        // At most 2^32 tokens, 2^40 for a price and 2^40 for the rate.
        let exact = |tokens: u64, price: u64| {
            u128::from(tokens) * u128::from(price) * u128::from(self.usd_rate)
        };
        const UNIT: u128 = (MILLION as u128) * (MILLION as u128);
        let parts = [
            exact(tokens.input, table.input),
            exact(tokens.output, table.output),
            exact(tokens.cache_read, table.cache_read),
            exact(tokens.cache_write, table.cache_write)
                + exact(tokens.cache_write_1h, table.cache_write_1h),
        ];
        let total = (parts.iter().sum::<u128>() + UNIT / 2) / UNIT;
        let mut rounded = parts.map(|part| part / UNIT);
        // What rounding down lost goes to the parts that lost the most.
        let mut order = [0, 1, 2, 3];
        order.sort_by_key(|&index| std::cmp::Reverse(parts[index] % UNIT));
        let lost = (total - rounded.iter().sum::<u128>()) as usize;
        for &index in order.iter().take(lost) {
            rounded[index] += 1;
        }
        let [input, output, cache_read, cache_write] =
            rounded.map(|part| u64::try_from(part).unwrap_or(u64::MAX));
        Cost {
            input,
            output,
            cache_read,
            cache_write,
        }
    }

    /// The input and output price in US dollars per million tokens.
    pub fn usd_per_million(&self) -> (f64, f64) {
        (self.usd(self.base.input), self.usd(self.base.output))
    }

    /// One figure to compare models by: three parts input, one part output,
    /// in US dollars per million tokens.
    pub fn blended(&self) -> f64 {
        let (input, output) = self.usd_per_million();
        0.75 * input + 0.25 * output
    }

    /// The prices as the model picker shows them, those for long prompts
    /// in brackets; "~" for a price list in another currency.
    pub fn describe(&self) -> String {
        let about = if self.usd_rate == MILLION { "" } else { "~" };
        let shown = |price: u64| format!("{about}{}", dollars(self.usd(price)));
        let long = self.long.map(|(above, table)| {
            format!(
                " ({} / {} above {})",
                shown(table.input),
                shown(table.output),
                thousands(above)
            )
        });
        format!(
            "{} in / {} out per 1M tokens{}",
            shown(self.base.input),
            shown(self.base.output),
            long.unwrap_or_default()
        )
    }

    /// A price of the list in US dollars.
    fn usd(&self, price: u64) -> f64 {
        price as f64 * self.usd_rate as f64 / 1e12
    }
}

/// `100k`; a number that is not whole thousands stays as it is.
fn thousands(tokens: u32) -> String {
    if tokens > 0 && tokens % 1000 == 0 {
        format!("{}k", tokens / 1000)
    } else {
        tokens.to_string()
    }
}

/// `$2.00`; an amount under a cent keeps four decimals.
fn dollars(amount: f64) -> String {
    if amount > 0.0 && amount < 0.01 {
        format!("${amount:.4}")
    } else {
        format!("${amount:.2}")
    }
}

#[cfg(test)]
#[path = "cost_tests.rs"]
mod tests;
