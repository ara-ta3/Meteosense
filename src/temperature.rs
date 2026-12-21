use std::collections::BTreeMap;

use anyhow::{Result, ensure};
use chrono::{DateTime, Utc};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Temperature(f64);

impl Temperature {
    pub(crate) fn from_celsius(value: f64) -> Result<Self> {
        ensure!(value.is_finite(), "気温に不正な値が含まれています");
        Ok(Self(value))
    }

    pub(crate) fn celsius(self) -> f64 {
        self.0
    }
}

pub(crate) type HourlyTemperature = BTreeMap<DateTime<Utc>, Temperature>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_source_celsius_value() {
        assert_eq!(Temperature::from_celsius(-3.25).unwrap().celsius(), -3.25);
        assert_eq!(Temperature::from_celsius(0.0).unwrap().celsius(), 0.0);
    }

    #[test]
    fn rejects_non_finite_temperature() {
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                Temperature::from_celsius(value).unwrap_err().to_string(),
                "気温に不正な値が含まれています"
            );
        }
    }
}
