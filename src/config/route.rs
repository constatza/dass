//! From the `format` and `output` of a stream to an adapter and a
//! destination.
//!
//! A format gives either tables or arrays, and an output holds only one of
//! the two. Both are therefore converted together, and a pair that cannot
//! work is refused here. The types that leave this module could still be
//! combined wrongly, so nothing else may pair them up.

use dass_domain::accumulate::{both, collect_all};
use dass_domain::compression::{
    ArrayCompression, DeflateLevel, InvalidDeflateLevel,
};
use dass_domain::count::ByteCount;
use dass_domain::output_target::{
    DatasetPath, OutputDestination, TableName,
};
use dass_domain::storage_layout::{ChunkShape, Chunking};
use nonempty::NonEmpty;

use super::convert::{
    Checked, at, choice, item, listed, number, positive, problem,
};
use super::error::ConfigCause;
use super::format::{csv, txt};
use super::raw::{
    RawArrayOutput, RawCompression, RawCompressionSettings,
    RawDelimited, RawFormat, RawFormatSettings, RawHdf5Source,
    RawNumber, RawOutput, RawTableOutput,
};
use crate::adapter::{SourceDatasetPath, SourceFormat};

/// The size of a chunk when none is declared.
///
/// The HDF5 1.x libraries give each open dataset a cache of this size by
/// default, so a reader can keep a whole chunk.
pub(super) const DEFAULT_CHUNK_SIZE: ByteCount =
    ByteCount::new(1024 * 1024);

/// The one declared format of tables or arrays, not converted yet.
enum DeclaredFormat {
    Table(DeclaredTables),
    Array(DeclaredArrays),
}

enum DeclaredTables {
    Csv(RawDelimited),
    Txt(RawDelimited),
}

enum DeclaredArrays {
    Npy,
    Hdf5(RawHdf5Source),
}

/// The one declared output, not converted yet.
enum DeclaredOutput {
    Hdf5(RawArrayOutput),
    Parquet(RawTableOutput),
}

impl DeclaredTables {
    fn name(&self) -> &'static str {
        match self {
            Self::Csv(_) => "csv",
            Self::Txt(_) => "txt",
        }
    }
}

impl DeclaredArrays {
    fn name(&self) -> &'static str {
        match self {
            Self::Npy => "npy",
            Self::Hdf5(_) => "hdf5",
        }
    }
}

/// Convert `format` and `output` of the stream at `key`.
pub(super) fn route(
    key: &str,
    format: RawFormat,
    output: RawOutput,
) -> Checked<(SourceFormat, OutputDestination)> {
    let format_key = format!("{key}.format");
    let output_key = format!("{key}.output");
    let declared = both(
        declared_format(&format_key, format),
        declared_output(&output_key, output),
    )?;
    match declared {
        (
            DeclaredFormat::Table(format),
            DeclaredOutput::Parquet(output),
        ) => both(
            table_format(&format_key, format),
            at(
                format!("{output_key}.parquet.table"),
                TableName::try_new(output.table),
            ),
        )
        .map(|(format, table)| {
            (format, OutputDestination::ParquetFile(table))
        }),
        (
            DeclaredFormat::Array(format),
            DeclaredOutput::Hdf5(output),
        ) => both(
            array_format(&format_key, format),
            array_output(&format!("{output_key}.hdf5"), output),
        ),
        (DeclaredFormat::Table(format), DeclaredOutput::Hdf5(_)) => {
            Err(problem(
                output_key,
                ConfigCause::OutputOfTables {
                    format: format.name(),
                },
            ))
        }
        (
            DeclaredFormat::Array(format),
            DeclaredOutput::Parquet(_),
        ) => Err(problem(
            output_key,
            ConfigCause::OutputOfArrays {
                format: format.name(),
            },
        )),
    }
}

fn declared_format(
    key: &str,
    raw: RawFormat,
) -> Checked<DeclaredFormat> {
    let RawFormatSettings { csv, txt, hdf5 } = match raw {
        RawFormat::Npy => {
            return Ok(DeclaredFormat::Array(DeclaredArrays::Npy));
        }
        RawFormat::Settings(settings) => settings,
    };
    match (csv, txt, hdf5) {
        (Some(raw), None, None) => {
            Ok(DeclaredFormat::Table(DeclaredTables::Csv(raw)))
        }
        (None, Some(raw), None) => {
            Ok(DeclaredFormat::Table(DeclaredTables::Txt(raw)))
        }
        (None, None, Some(raw)) => {
            Ok(DeclaredFormat::Array(DeclaredArrays::Hdf5(raw)))
        }
        (csv, txt, hdf5) => Err(choice(
            key,
            &[
                ("csv", csv.is_some()),
                ("txt", txt.is_some()),
                ("hdf5", hdf5.is_some()),
            ],
        )),
    }
}

fn declared_output(
    key: &str,
    raw: RawOutput,
) -> Checked<DeclaredOutput> {
    match (raw.hdf5, raw.parquet) {
        (Some(raw), None) => Ok(DeclaredOutput::Hdf5(raw)),
        (None, Some(raw)) => Ok(DeclaredOutput::Parquet(raw)),
        (hdf5, parquet) => Err(choice(
            key,
            &[
                ("hdf5", hdf5.is_some()),
                ("parquet", parquet.is_some()),
            ],
        )),
    }
}

fn table_format(
    key: &str,
    declared: DeclaredTables,
) -> Checked<SourceFormat> {
    match declared {
        DeclaredTables::Csv(raw) => {
            csv(&format!("{key}.csv"), raw).map(SourceFormat::Csv)
        }
        DeclaredTables::Txt(raw) => {
            txt(&format!("{key}.txt"), raw).map(SourceFormat::Txt)
        }
    }
}

fn array_format(
    key: &str,
    declared: DeclaredArrays,
) -> Checked<SourceFormat> {
    match declared {
        DeclaredArrays::Npy => Ok(SourceFormat::Npy),
        DeclaredArrays::Hdf5(raw) => at(
            format!("{key}.hdf5.dataset"),
            SourceDatasetPath::try_new(raw.dataset),
        )
        .map(SourceFormat::Hdf5),
    }
}

fn array_output(
    key: &str,
    raw: RawArrayOutput,
) -> Checked<OutputDestination> {
    let dataset = at(
        format!("{key}.dataset"),
        DatasetPath::try_new(&raw.dataset),
    );
    let chunking = chunking(key, raw.chunk_bytes, raw.chunk_shape);
    let compression = array_compression(
        &format!("{key}.compression"),
        raw.compression,
    );
    let ((dataset, chunking), compression) =
        both(both(dataset, chunking), compression)?;
    Ok(OutputDestination::Hdf5Dataset {
        dataset,
        chunking,
        compression,
    })
}

fn chunking(
    key: &str,
    bytes: Option<RawNumber>,
    shape: Option<Vec<RawNumber>>,
) -> Checked<Chunking> {
    match (bytes, shape) {
        (None, None) => Ok(Chunking::TargetSize(DEFAULT_CHUNK_SIZE)),
        (Some(RawNumber(bytes)), None) => {
            positive(&format!("{key}.chunk_bytes"), bytes).map(
                |bytes| {
                    Chunking::TargetSize(ByteCount::new(bytes.get()))
                },
            )
        }
        (None, Some(shape)) => {
            let key = format!("{key}.chunk_shape");
            let lengths: Vec<_> =
                collect_all(shape.into_iter().enumerate().map(
                    |(index, RawNumber(length))| {
                        positive(&item(&key, index), length)
                    },
                ))
                .map_err(NonEmpty::flatten)?;
            listed(&key, "dimension", lengths)
                .map(ChunkShape::new)
                .map(Chunking::Shape)
        }
        (Some(_), Some(_)) => {
            Err(problem(key, ConfigCause::TwoChunkings))
        }
    }
}

fn array_compression(
    key: &str,
    raw: RawCompression,
) -> Checked<ArrayCompression> {
    match raw {
        RawCompression::None => Ok(ArrayCompression::None),
        RawCompression::Settings(RawCompressionSettings {
            deflate: RawNumber(level),
        }) => {
            let key = format!("{key}.deflate");
            let Ok(level) = u8::try_from(level) else {
                return Err(number(
                    &key,
                    level,
                    "a whole number from 1 to 9",
                ));
            };
            let level: Result<_, InvalidDeflateLevel> =
                DeflateLevel::try_new(level);
            at(key, level).map(ArrayCompression::Deflate)
        }
    }
}
