//! TEMPORARY: knobs from the environment while tuning.
use std::sync::OnceLock;
static KNOBS: OnceLock<std::collections::HashMap<String, f64>> = OnceLock::new();
pub fn knob(name: &str, default: f64) -> f64 {
    KNOBS
        .get_or_init(|| {
            std::env::var("KNOBS")
                .unwrap_or_default()
                .split(',')
                .filter_map(|pair| {
                    let (name, value) = pair.split_once('=')?;
                    Some((name.to_string(), value.parse().ok()?))
                })
                .collect()
        })
        .get(name)
        .copied()
        .unwrap_or(default)
}
