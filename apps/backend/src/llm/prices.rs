//! Estimated cost of model calls: a price table in US dollars per million tokens.
//!
//! The built-in prices are the providers' published list prices on [`PRICES_AS_OF`]
//! (Anthropic and OpenAI first-party rates; OpenRouter models use the price of the same
//! model id after the `vendor/` prefix). They are estimates, not a bill: discounts, batch
//! or priority tiers, long-context surcharges and a model change during a thread are not
//! counted. The `prices` key of the layered settings replaces the price of a model:
//!
//! ```jsonc
//! // ~/.connor/settings.jsonc or .connor/settings.local.jsonc
//! { "prices": { "gpt-5": { "input": 1.25, "output": 10, "cacheRead": 0.125 } } }
//! ```
//!
//! CLI provider instances (`cli:<id>`) report no token counts, so their tokens and cost
//! are "n/a", never a guess.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use super::{ApiAccount, Usage};
use crate::config::LayeredSettings;

/// The day the built-in prices were taken from the providers' price pages.
pub const PRICES_AS_OF: &str = "2026-11-10";

/// The settings key that overrides prices.
pub const PRICES_KEY: &str = "prices";

/// US dollars per million tokens.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelPrice {
    pub input: f64,
    pub output: f64,
    /// Cached input read; absent = the input price.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<f64>,
    /// Input written to the cache; absent = the input price.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<f64>,
}

/// One row of the price table.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PriceRow {
    pub model: String,
    pub price: ModelPrice,
    /// `built-in 2026-11-10`, or the settings file that set it.
    pub source: String,
}

/// The estimated cost of some token use.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CostEstimate {
    /// `false` = the provider reports no token counts (a CLI instance): tokens are n/a.
    pub tokens_reported: bool,
    /// Estimated cost in millionths of a US dollar; `None` = n/a (no token counts, or no
    /// price for the model).
    pub micro_usd: Option<u64>,
    /// Where the price comes from (`built-in 2026-11-10` or a settings file); `None` = no
    /// price.
    pub price_source: Option<String>,
}

impl CostEstimate {
    /// Adds the cost of another thread of the same model.
    pub fn add(&mut self, other: &Self) {
        self.tokens_reported &= other.tokens_reported;
        self.micro_usd = match (self.micro_usd, other.micro_usd) {
            (Some(a), Some(b)) => Some(a + b),
            _ => None,
        };
        if self.price_source.is_none() {
            self.price_source.clone_from(&other.price_source);
        }
    }

    /// `~$0.42 est.`, `<$0.01 est.` or `cost n/a`.
    pub fn label(&self) -> String {
        match self.micro_usd {
            Some(micro) => format!("{} est.", Self::dollars(micro)),
            None => "cost n/a".to_string(),
        }
    }

    /// The `/status` line: the estimate and its price source, or why there is none.
    pub fn detail(&self, model: &str) -> String {
        match (&self.micro_usd, &self.price_source) {
            _ if !self.tokens_reported => "n/a: Connor has no price for a CLI instance; the bottom line shows what its agent tells".to_string(),
            (Some(micro), Some(source)) => format!(
                "{} est. (price: {source}; an estimate, not a bill)",
                Self::dollars(*micro)
            ),
            _ => format!("n/a: no price for `{model}`; set `{PRICES_KEY}.{model}` in the settings"),
        }
    }

    /// `~$0.42`, `~$12`, `<$0.01`.
    pub fn dollars(micro: u64) -> String {
        if micro == 0 {
            return "$0.00".to_string();
        }
        if micro < 10_000 {
            return "<$0.01".to_string();
        }
        let usd = micro as f64 / 1_000_000.0;
        if usd >= 100.0 {
            format!("~${usd:.0}")
        } else {
            format!("~${usd:.2}")
        }
    }
}

struct Priced {
    price: ModelPrice,
    source: String,
}

/// Model id → price.
pub struct PriceTable {
    models: BTreeMap<String, Priced>,
}

static CURRENT: OnceLock<PriceTable> = OnceLock::new();

impl PriceTable {
    /// The built-in prices of the models Connor offers.
    pub fn builtin() -> Self {
        let p = |input, output, cache_read, cache_write| ModelPrice {
            input,
            output,
            cache_read: Some(cache_read),
            cache_write: Some(cache_write),
        };
        let rows = [
            // Anthropic: https://platform.claude.com/docs/en/about-claude/pricing (accessed
            // 2026-11-10); cache writes are the 5-minute rate, Haiku the up-to-100k-token rate.
            // The 5.6 models: the rates OpenRouter lists for them (accessed 2026-12-31).
            ("claude-opus-5-6", p(4.0, 20.0, 0.20, 5.0)),
            ("claude-sonnet-5-6", p(2.0, 10.0, 0.10, 2.50)),
            ("claude-opus-5-5", p(4.0, 20.0, 0.20, 5.0)),
            ("claude-sonnet-5-5", p(2.0, 10.0, 0.10, 2.50)),
            ("claude-haiku-5-5", p(0.10, 0.50, 0.01, 0.125)),
            // OpenAI: https://developers.openai.com/api/docs/pricing (standard tier, accessed
            // 2026-11-10); no cache write fee.
            ("gpt-5", p(1.25, 10.0, 0.125, 1.25)),
            ("gpt-5-mini", p(0.25, 2.0, 0.025, 0.25)),
            ("gpt-5-nano", p(0.05, 0.40, 0.005, 0.05)),
            // Google through OpenRouter: https://aistudio.google.com/docs/pricing (paid tier,
            // prompts up to 200k tokens, accessed 2026-11-10); cache storage is not counted.
            ("gemini-2.5-pro", p(1.25, 10.0, 0.125, 1.25)),
        ];
        let source = format!("built-in {PRICES_AS_OF}");
        let models = rows
            .into_iter()
            .map(|(model, price)| {
                let priced = Priced {
                    price,
                    source: source.clone(),
                };
                (model.to_string(), priced)
            })
            .collect();
        Self { models }
    }

    /// The built-in prices with the `prices` objects of the settings files on top (given
    /// highest first). An entry that is not a valid price is skipped with a warning.
    pub fn with_overrides(
        mut self,
        layers: Vec<(String, serde_json::Map<String, serde_json::Value>)>,
    ) -> Self {
        for (source, map) in layers.into_iter().rev() {
            for (model, value) in map {
                match serde_json::from_value::<ModelPrice>(value) {
                    Ok(price) if Self::valid(&price) => {
                        let priced = Priced {
                            price,
                            source: source.clone(),
                        };
                        self.models.insert(model, priced);
                    }
                    _ => tracing::warn!(
                        "settings: `{PRICES_KEY}.{model}` in {source} is not a price (`input` and `output` in USD per million tokens, optional `cacheRead`, `cacheWrite`)"
                    ),
                }
            }
        }
        self
    }

    /// The table of this process: built-in, with the overrides of the loaded settings.
    pub fn current() -> &'static Self {
        CURRENT.get_or_init(|| {
            let layers = LayeredSettings::global().map_or_default(|s| s.objects(PRICES_KEY));
            Self::builtin().with_overrides(layers)
        })
    }

    fn valid(price: &ModelPrice) -> bool {
        [
            Some(price.input),
            Some(price.output),
            price.cache_read,
            price.cache_write,
        ]
        .into_iter()
        .flatten()
        .all(|v| v.is_finite() && v >= 0.0)
    }

    /// The price of `model`: the exact id, else the id after a `vendor/` prefix
    /// (OpenRouter), also with the version's dot as a dash (`claude-opus-5.6`).
    fn lookup(&self, model: &str) -> Option<&Priced> {
        let bare = model.rsplit_once('/').map_or(model, |(_, bare)| bare);
        self.models
            .get(model)
            .or_else(|| self.models.get(bare))
            .or_else(|| self.models.get(&bare.replace('.', "-")))
    }

    /// The price of `model`, when the table has one.
    pub fn price(&self, model: &str) -> Option<ModelPrice> {
        self.lookup(model).map(|p| p.price)
    }

    /// Every price, by model id.
    pub fn rows(&self) -> Vec<PriceRow> {
        self.models
            .iter()
            .map(|(model, p)| PriceRow {
                model: model.clone(),
                price: p.price,
                source: p.source.clone(),
            })
            .collect()
    }

    /// The estimated cost of `usage` on `provider` (`anthropic`, `openai`, `openrouter`, an
    /// API instance such as `openrouter:work`, or `cli:<id>`) and `model`.
    pub fn estimate(&self, provider: &str, model: &str, usage: Usage) -> CostEstimate {
        let Some(provider) = ApiAccount::parse(provider).map(|a| a.provider) else {
            return CostEstimate::default();
        };
        let Some(priced) = self.lookup(model) else {
            return CostEstimate {
                tokens_reported: true,
                ..CostEstimate::default()
            };
        };
        let price = priced.price;
        let fresh_input = usage.fresh_input(Some(provider));
        let usd_millionths = fresh_input as f64 * price.input
            + usage.output_tokens as f64 * price.output
            + usage.cache_read_tokens as f64 * price.cache_read.unwrap_or(price.input)
            + usage.cache_write_tokens as f64 * price.cache_write.unwrap_or(price.input);
        CostEstimate {
            tokens_reported: true,
            // tokens × USD per million tokens = millionths of a dollar.
            micro_usd: Some(usd_millionths.round() as u64),
            price_source: Some(priced.source.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dotted_openrouter_version_has_the_price_of_the_dashed_id() {
        let table = PriceTable::builtin();
        let price = table.price("claude-opus-5-6");
        assert!(price.is_some());
        for id in ["claude-opus-5.6", "anthropic/claude-opus-5.6"] {
            assert_eq!(table.price(id), price, "{id}");
        }
        assert_eq!(table.price("anthropic/claude-opus-9.9"), None);
    }

    fn usage(input: u64, output: u64, read: u64, write: u64) -> Usage {
        Usage {
            input_tokens: input,
            output_tokens: output,
            cache_read_tokens: read,
            cache_write_tokens: write,
        }
    }

    fn unknown_detail(table: &PriceTable) -> String {
        table
            .estimate("openai", "gpt-unknown", Usage::default())
            .detail("gpt-unknown")
    }

    #[test]
    fn anthropic_counts_cache_apart_and_openai_inside_input() {
        let table = PriceTable::builtin();
        // 1M fresh input at $4 + 100k output at $20 + 1M cache reads at $0.20.
        let cost = table.estimate(
            "anthropic",
            "claude-opus-5-5",
            usage(1_000_000, 100_000, 1_000_000, 0),
        );
        assert_eq!(cost.micro_usd, Some(6_200_000));
        assert_eq!(cost.price_source.as_deref(), Some("built-in 2026-11-10"));
        assert_eq!(cost.label(), "~$6.20 est.");
        // 1M input of which 400k cached: 600k at $1.25 + 400k at $0.125 + 0 output.
        let cost = table.estimate("openai", "gpt-5", usage(1_000_000, 0, 400_000, 0));
        assert_eq!(cost.micro_usd, Some(800_000));
    }

    #[test]
    fn openrouter_ids_use_the_bare_model_price() {
        let table = PriceTable::builtin();
        let cost = table.estimate(
            "openrouter",
            "anthropic/claude-sonnet-5-5",
            usage(0, 1_000_000, 0, 0),
        );
        assert_eq!(cost.micro_usd, Some(10_000_000));
    }

    #[test]
    fn cli_instances_and_unknown_models_are_not_guessed() {
        let table = PriceTable::builtin();
        let cli = table.estimate("cli:claude", "claude-opus-5-5", usage(10, 10, 0, 0));
        assert!(!cli.tokens_reported);
        assert_eq!(cli.micro_usd, None);
        assert_eq!(cli.label(), "cost n/a");
        assert!(cli.detail("m").contains("CLI instance"));
        assert!(unknown_detail(&table).contains("`prices.gpt-unknown`"));
        let unknown = table.estimate("openai", "gpt-unknown", usage(10, 10, 0, 0));
        assert!(unknown.tokens_reported);
        assert_eq!(unknown.micro_usd, None);
        assert_eq!(unknown.price_source, None);
        // A named API instance is priced like its provider.
        let used = usage(1_000_000, 1_000_000, 0, 0);
        assert_eq!(
            table.estimate("openrouter:work", "openai/gpt-5", used),
            table.estimate("openrouter", "openai/gpt-5", used)
        );
    }

    #[test]
    fn settings_override_a_price_highest_layer_first() {
        let home = crate::scope::TestRepo::new("prices-home");
        let repo = crate::scope::TestRepo::new("prices-repo");
        std::fs::create_dir_all(home.join(".connor")).unwrap();
        std::fs::create_dir_all(repo.join(".connor")).unwrap();
        std::fs::write(
            home.join(".connor/settings.jsonc"),
            r#"{ "prices": { "gpt-5": { "input": 9, "output": 9 }, "my-model": { "input": 1, "output": 2 } } }"#,
        )
        .unwrap();
        std::fs::write(
            repo.join(".connor/settings.local.jsonc"),
            r#"{ "prices": { "gpt-5": { "input": 2, "output": 3 }, "bad": { "input": -1, "output": 1 } } }"#,
        )
        .unwrap();
        let settings = LayeredSettings::load(Some(&home), &repo).unwrap();
        let table = PriceTable::builtin().with_overrides(settings.objects(PRICES_KEY));
        let cost = table.estimate("openai", "gpt-5", usage(1_000_000, 1_000_000, 0, 0));
        assert_eq!(cost.micro_usd, Some(5_000_000));
        assert!(cost.price_source.unwrap().ends_with("settings.local.jsonc"));
        // Without cache prices, cached input costs the input price.
        let mine = table.estimate("openai", "my-model", usage(1_000_000, 0, 1_000_000, 0));
        assert_eq!(mine.micro_usd, Some(1_000_000));
        assert!(table.rows().iter().all(|r| r.model != "bad"));
    }

    #[test]
    fn dollar_labels_round_and_mark_tiny_amounts() {
        assert_eq!(CostEstimate::dollars(0), "$0.00");
        assert_eq!(CostEstimate::dollars(4_000), "<$0.01");
        assert_eq!(CostEstimate::dollars(123_456_789), "~$123");
        let mut sum = CostEstimate {
            tokens_reported: true,
            micro_usd: Some(1),
            price_source: None,
        };
        sum.add(&CostEstimate {
            tokens_reported: true,
            micro_usd: Some(2),
            price_source: Some("x".into()),
        });
        assert_eq!(
            (sum.micro_usd, sum.price_source.as_deref()),
            (Some(3), Some("x"))
        );
    }
}
