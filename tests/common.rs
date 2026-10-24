//! Shared fixture builders encoding SRS §56 acceptance scenarios as plain
//! data. Later checkpoints' tests should call these instead of duplicating
//! literals inline — see `docs/plans/01-phase-1-pure-domain-backbone.md`, CP0.
//!
//! Everything here is raw (pre-normalization, pre-validation) data: a
//! filename, a tag value as it appears in that filename, and a shape. There is no
//! logic in this file — normalizing, joining, and validating this data is
//! what later checkpoints implement and test against these fixtures.

#![allow(
    dead_code,
    unreachable_pub,
    reason = "each integration-test crate uses a subset of the shared fixtures"
)]

/// One source file's raw (pre-normalization) tags and shape.
#[derive(Debug)]
pub struct RawSource {
    /// Source filename used by the scenario.
    pub filename: &'static str,
    /// Parameter text exactly as captured from the filename.
    pub raw_parameter: &'static str,
    /// Source array dimensions.
    pub shape: &'static [usize],
}

/// Two related streams (e.g. features/targets), matched by the same raw tags.
#[derive(Debug)]
pub struct TwoStreamScenario {
    /// Feature-stream sources.
    pub features: Vec<RawSource>,
    /// Target-stream sources.
    pub targets: Vec<RawSource>,
}

/// SRS §56 Scenario A — ordered CSV shards, exact join, valid.
pub fn scenario_a_ordered_csv_shards() -> TwoStreamScenario {
    TwoStreamScenario {
        features: vec![
            RawSource {
                filename: "features-001.csv",
                raw_parameter: "1",
                shape: &[100, 64],
            },
            RawSource {
                filename: "features-002.csv",
                raw_parameter: "2",
                shape: &[250, 64],
            },
        ],
        targets: vec![
            RawSource {
                filename: "targets-001.csv",
                raw_parameter: "1",
                shape: &[100],
            },
            RawSource {
                filename: "targets-002.csv",
                raw_parameter: "2",
                shape: &[250],
            },
        ],
    }
}

/// SRS §56 Scenario C — missing target: exact join must fail on the record with tag 2.
pub fn scenario_c_missing_target() -> TwoStreamScenario {
    TwoStreamScenario {
        features: vec![
            RawSource {
                filename: "features-001.csv",
                raw_parameter: "1",
                shape: &[100, 64],
            },
            RawSource {
                filename: "features-002.csv",
                raw_parameter: "2",
                shape: &[250, 64],
            },
        ],
        targets: vec![RawSource {
            filename: "targets-001.csv",
            raw_parameter: "1",
            shape: &[100],
        }],
    }
}

/// SRS §56 Scenario D — equal totals (300/300), invalid per-record alignment.
pub fn scenario_d_equal_totals_invalid_alignment() -> TwoStreamScenario
{
    TwoStreamScenario {
        features: vec![
            RawSource {
                filename: "features-001.csv",
                raw_parameter: "1",
                shape: &[100, 64],
            },
            RawSource {
                filename: "features-002.csv",
                raw_parameter: "2",
                shape: &[200, 64],
            },
        ],
        targets: vec![
            RawSource {
                filename: "targets-001.csv",
                raw_parameter: "1",
                shape: &[150],
            },
            RawSource {
                filename: "targets-002.csv",
                raw_parameter: "2",
                shape: &[150],
            },
        ],
    }
}

/// SRS §56 Scenario E — equal shapes, no operation specified: ambiguous.
pub fn scenario_e_equal_shapes() -> (RawSource, RawSource) {
    (
        RawSource {
            filename: "a.npy",
            raw_parameter: "a",
            shape: &[10, 20],
        },
        RawSource {
            filename: "b.npy",
            raw_parameter: "b",
            shape: &[10, 20],
        },
    )
}

/// SRS §56 Scenario H — normalized duplicate: "sample01" and "sample1"
/// both normalize to the same unsigned tag value.
pub fn scenario_h_normalized_duplicate()
-> (&'static str, &'static str) {
    ("sample01.csv", "sample1.csv")
}
