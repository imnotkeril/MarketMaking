//! Loads `config/fees/*.yaml` into validated [`FeeSchedule`]s (ADR-P4).

use std::collections::BTreeMap;
use std::path::Path;

use shared_core::fees::FeeSchedule;
use shared_core::types::BotError;

/// Loads one schedule file and validates it.
///
/// # Errors
/// [`BotError::ConfigError`] on read/parse failure or an invalid schedule.
pub fn load_file(path: &Path) -> Result<FeeSchedule, BotError> {
    let schedule: FeeSchedule = config::Config::builder()
        .add_source(config::File::from(path).format(config::FileFormat::Yaml))
        .build()
        .and_then(config::Config::try_deserialize)
        .map_err(|e| BotError::ConfigError(format!("fees {}: {e}", path.display())))?;
    schedule.validate()?;
    Ok(schedule)
}

/// Loads every `*.yaml` in `dir`, keyed by venue id. Two files with the same
/// venue id are an error.
///
/// # Errors
/// [`BotError::ConfigError`] on an unreadable dir, a bad file or a duplicate venue.
pub fn load_dir(dir: &Path) -> Result<BTreeMap<String, FeeSchedule>, BotError> {
    let entries = std::fs::read_dir(dir).map_err(|e| BotError::ConfigError(format!("fees dir {}: {e}", dir.display())))?;
    let mut out = BTreeMap::new();
    for entry in entries {
        let path = entry.map_err(|e| BotError::ConfigError(e.to_string()))?.path();
        if path.extension().and_then(|e| e.to_str()) != Some("yaml") {
            continue;
        }
        let s = load_file(&path)?;
        let venue = s.venue.to_string();
        if out.insert(venue.clone(), s).is_some() {
            return Err(BotError::ConfigError(format!("fees: venue {venue} defined twice")));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use shared_core::fees::Role;

    fn repo_fees() -> BTreeMap<String, FeeSchedule> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/fees");
        load_dir(&dir).unwrap()
    }

    #[test]
    fn should_load_and_validate_every_repo_schedule() {
        let all = repo_fees();
        for v in [
            "binance_spot", "binance_usdm", "bybit_linear", "okx_swap", "gate_spot", "mexc_spot", "hyperliquid",
            "polymarket", "kalshi",
        ] {
            assert!(all.contains_key(v), "missing schedule {v}");
            assert!(all[v].retail("BTCUSDT").is_ok(), "{v} retail must resolve");
        }
    }

    #[test]
    fn should_keep_yaml_rates_exact() {
        let all = repo_fees();
        let bybit = &all["bybit_linear"];
        assert_eq!(bybit.retail("BTCUSDT").unwrap().taker_bps, dec!(5.5));
        assert_eq!(bybit.rates("ETHUSDT", "mm3").unwrap().maker_bps, dec!(-0.50));
        assert_eq!(bybit.rates("PEPEUSDT", "mm3").unwrap().maker_bps, dec!(-0.60));
        assert_eq!(bybit.rates("PEPEUSDT", "pro6").unwrap().taker_bps, dec!(1.5));
        assert!(bybit.tier("mm1").unwrap().what_if);
        assert_eq!(all["mexc_spot"].retail("BTCUSDT").unwrap().maker_bps, dec!(0));
        let kalshi = all["kalshi"].binary.unwrap();
        assert_eq!(kalshi.fee(Role::Taker, dec!(100), dec!(0.5)), dec!(1.75));
        assert_eq!(all["polymarket"].binary.unwrap().fee(Role::Maker, dec!(100), dec!(0.5)), dec!(0));
    }
}
