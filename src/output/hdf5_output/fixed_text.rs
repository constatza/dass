//! Texts of a fixed length in memory.
//!
//! The binding needs the length of such texts at compile time, while that of
//! a dataset follows from the plan. So there are some lengths to choose from,
//! and the library converts between the one in memory and the one in the
//! file. They are multiples of 32 bytes, so that a text never takes more than
//! the memory that the plan counts for it.

/// Run `$action` with `$text` as the type that holds texts of `$length`, a
/// `FixedTextLength`.
///
/// The last type holds the longest text that there can be.
macro_rules! with_fixed_text {
    ($length:expr, $text:ident => $action:expr) => {{
        use hdf5::types::FixedUnicode;
        match $length.get() {
            0..=32 => {
                type $text = FixedUnicode<32>;
                $action
            }
            33..=64 => {
                type $text = FixedUnicode<64>;
                $action
            }
            65..=96 => {
                type $text = FixedUnicode<96>;
                $action
            }
            97..=128 => {
                type $text = FixedUnicode<128>;
                $action
            }
            129..=160 => {
                type $text = FixedUnicode<160>;
                $action
            }
            161..=192 => {
                type $text = FixedUnicode<192>;
                $action
            }
            193..=224 => {
                type $text = FixedUnicode<224>;
                $action
            }
            225.. => {
                type $text = FixedUnicode<256>;
                $action
            }
        }
    }};
}
