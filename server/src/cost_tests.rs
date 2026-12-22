use super::*;

fn table(
    input: f64,
    output: f64,
    cache_read: f64,
    cache_write: f64,
    cache_write_1h: f64,
) -> PriceTable {
    let micros = |price: f64| (price * 1e6).round() as u64;
    PriceTable {
        input: micros(input),
        output: micros(output),
        cache_read: micros(cache_read),
        cache_write: micros(cache_write),
        cache_write_1h: micros(cache_write_1h),
    }
}

/// Haiku 5.5 as the sample configuration has it.
fn haiku() -> ModelPrices {
    ModelPrices {
        base: table(0.10, 0.50, 0.01, 0.125, 0.20),
        long: Some((100_000, table(0.50, 2.50, 0.05, 0.625, 1.0))),
        usd_rate: 1_000_000,
    }
}

fn call(prompt: u32, output: u32, read: u32, write: u32, write_1h: u32) -> CallUsage {
    CallUsage {
        prompt_tokens: prompt,
        completion_tokens: output,
        cache_read_tokens: read,
        cache_write_tokens: write,
        cache_write_1h_tokens: write_1h,
    }
}

#[test]
fn the_recorded_haiku_run_costs_what_the_client_said() {
    // 4 input, 360 output, 7541 read, 864 one-hour write: the client's own
    // costUSD was $0.00042861 (0.4 + 180 + 75.41 + 172.8 = 428.61).
    let run = call(4 + 7541 + 864, 360, 7541, 0, 864);
    let cost = haiku().cost(&run);
    assert_eq!(cost.total(), 429);
    // The parts add up to the total.
    assert_eq!(
        cost,
        Cost {
            input: 0,
            output: 180,
            cache_read: 76,
            cache_write: 173
        }
    );
    // A hundred times the prices show the two decimals exactly.
    let mut dear = haiku();
    dear.usd_rate *= 100;
    assert_eq!(dear.cost(&run).total(), 42_861);
}

#[test]
fn the_long_prompt_prices_start_above_the_threshold() {
    assert_eq!(
        haiku().cost(&call(100_000, 1000, 0, 0, 0)).total(),
        10_000 + 500
    );
    assert_eq!(
        haiku().cost(&call(100_001, 1000, 0, 0, 0)).total(),
        50_001 + 2_500
    );
    // The whole prompt counts, cached tokens included.
    assert_eq!(
        haiku().cost(&call(100_001, 0, 100_000, 0, 0)).total(),
        5_001
    );
}

#[test]
fn cached_tokens_are_not_input_a_second_time() {
    let prices = ModelPrices {
        base: table(1.0, 0.0, 0.1, 2.0, 4.0),
        long: None,
        usd_rate: 1_000_000,
    };
    let cost = prices.cost(&call(1000, 0, 500, 200, 100));
    assert_eq!(
        cost,
        Cost {
            input: 200,
            output: 0,
            cache_read: 50,
            cache_write: 400 + 400
        }
    );
    // More cached than sent: no token is billed twice and none goes negative.
    let split = TokenSplit::of(&call(100, 7, 80, 50, 50));
    assert_eq!(
        split,
        TokenSplit {
            input: 0,
            output: 7,
            cache_read: 80,
            cache_write: 20,
            cache_write_1h: 0
        }
    );
    assert_eq!(split.total(), 107);
}

#[test]
fn the_rate_is_applied_once_and_half_a_micro_dollar_rounds_up() {
    let mut prices = ModelPrices {
        base: table(1.0, 3.0, 0.2, 1.0, 1.0),
        long: None,
        usd_rate: 1_070_000,
    };
    // (1000 + 3 * 100) * 1.07
    assert_eq!(prices.cost(&call(1000, 100, 0, 0, 0)).total(), 1391);
    prices.usd_rate = 1_000_000;
    prices.base = table(0.1, 0.0, 0.1, 0.1, 0.1);
    assert_eq!(prices.cost(&call(4, 0, 0, 0, 0)).total(), 0);
    assert_eq!(prices.cost(&call(5, 0, 0, 0, 0)).total(), 1);
    assert_eq!(prices.cost(&call(14, 0, 0, 0, 0)).total(), 1);
    assert_eq!(prices.cost(&call(15, 0, 0, 0, 0)).total(), 2);
}

#[test]
fn the_largest_numbers_accepted_do_not_overflow() {
    let prices = ModelPrices {
        base: table(1e6, 1e6, 1e6, 1e6, 1e6),
        long: None,
        usd_rate: 1_000_000_000_000,
    };
    let mut cost = prices.cost(&call(u32::MAX, u32::MAX, 0, 0, 0));
    assert_eq!(cost.input, u64::MAX);
    cost.add(&cost.clone());
    assert_eq!(cost.total(), u64::MAX);
}

#[test]
fn prices_are_described_in_dollars() {
    assert_eq!(
        haiku().describe(),
        "$0.10 in / $0.50 out per 1M tokens ($0.50 / $2.50 above 100k)"
    );
    let euros = ModelPrices {
        base: table(1.0, 3.0, 0.2, 1.0, 1.0),
        long: None,
        usd_rate: 1_070_000,
    };
    assert_eq!(euros.describe(), "~$1.07 in / ~$3.21 out per 1M tokens");
    let long_euros = ModelPrices {
        long: Some((131_072, table(2.0, 6.0, 0.2, 1.0, 1.0))),
        ..euros
    };
    assert_eq!(
        long_euros.describe(),
        "~$1.07 in / ~$3.21 out per 1M tokens (~$2.14 / ~$6.42 above 131072)"
    );
    let small = ModelPrices {
        base: table(0.005, 0.0, 0.0, 0.0, 0.0),
        long: None,
        usd_rate: 1_000_000,
    };
    assert_eq!(small.describe(), "$0.0050 in / $0.00 out per 1M tokens");
    assert!((haiku().blended() - 0.2).abs() < 1e-9);
}
