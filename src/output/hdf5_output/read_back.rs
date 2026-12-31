//! Reading a finished HDF5 file, to compare it with the plan.

use std::num::TryFromIntError;
use std::path::Path;

use dass_domain::count::ByteCount;
use dass_domain::datatype::DataType;
use dass_domain::shape::Shape;
use hdf5::types::{FixedUnicode, VarLenUnicode};
use hdf5::{
    Conversion, Dataset, File, FileBuilder, Group, H5Type, Hyperslab,
    LocationToken, SliceOrIndex,
};
use ndarray::IxDyn;

use super::{
    CACHE_SLOTS, FINISHED_FIRST, PRIMARY_AXIS, PRIMARY_DATASET,
    TEXT_CONVERSION, index,
};
use crate::output::digest::{
    Element, ValuesDigest, ValuesHasher, append_text,
};
use crate::output::error::WriteError;
use crate::output::inventory::{
    ChunkFacts, CompanionLink, DatasetFacts, Inventory, KnownDataset,
    StoredType,
};
use crate::output::tiles::Tile;
use crate::payload::widen;

/// A finished HDF5 file, opened for reading.
#[derive(Debug)]
pub(in crate::output) struct WrittenArrays {
    file: File,
}

/// A dataset of a finished file, opened for reading.
///
/// The library keeps decompressed chunks as long as the dataset is open, so
/// it should stay open while its sources are read one after the other.
#[derive(Debug)]
pub(in crate::output) struct WrittenDataset {
    dataset: Dataset,
}

impl WrittenArrays {
    /// Open the file at `path`, with this much memory for the decompressed
    /// chunks of a dataset.
    ///
    /// The library ignores the size when the file is still open elsewhere in
    /// this process.
    ///
    /// # Errors
    ///
    /// Returns [`WriteError::Hdf5`] when it is no complete HDF5 file.
    pub(in crate::output) fn open(
        path: &Path,
        chunk_cache: ByteCount,
    ) -> Result<Self, WriteError> {
        let bytes = index("/", chunk_cache.get())?;
        FileBuilder::new()
            .with_fapl(|properties| {
                properties.chunk_cache(
                    CACHE_SLOTS,
                    bytes,
                    FINISHED_FIRST,
                )
            })
            .open(path)
            .map(|file| Self { file })
            .map_err(|error| WriteError::hdf5("/", &error))
    }

    /// List all datasets in the file.
    ///
    /// A changed file can have a group that contains itself, whose paths
    /// have no end. A group is therefore not entered again on the way below
    /// it. Elsewhere it is, because the datasets have to be found under
    /// their own paths, also when the group has a second name.
    ///
    /// # Errors
    ///
    /// Returns [`WriteError::Hdf5`] when the library fails, which includes
    /// types it cannot describe.
    pub(in crate::output) fn inventory(
        &self,
    ) -> Result<Inventory, WriteError> {
        let mut inventory = Inventory::new();
        let root = self
            .file
            .group("/")
            .map_err(|error| WriteError::hdf5("/", &error))?;
        let mut groups: Vec<(Group, Vec<(u64, LocationToken)>)> =
            vec![(root, Vec::new())];
        while let Some((group, mut way)) = groups.pop() {
            let failed = |error: hdf5::Error| {
                WriteError::hdf5(&group.name(), &error)
            };
            let info = group.loc_info().map_err(failed)?;
            let place = (info.fileno, info.token);
            if way.contains(&place) {
                continue;
            }
            way.push(place);
            for dataset in group.datasets().map_err(failed)? {
                inventory.insert(dataset.name(), facts(&dataset)?);
            }
            let inner = group.groups().map_err(failed)?;
            groups.extend(
                inner
                    .into_iter()
                    .map(|group| (group, way.clone())),
            );
        }
        Ok(inventory)
    }

    /// Open the dataset at `path`.
    ///
    /// # Errors
    ///
    /// Returns [`WriteError::Hdf5`] when it does not exist.
    pub(in crate::output) fn dataset(
        &self,
        path: &str,
    ) -> Result<WrittenDataset, WriteError> {
        self.file
            .dataset(path)
            .map(|dataset| WrittenDataset { dataset })
            .map_err(|error| WriteError::hdf5(path, &error))
    }

    /// Return whether the file has the values of `known`, whose dataset must
    /// have the planned type and shape.
    ///
    /// # Errors
    ///
    /// Returns [`WriteError::Hdf5`] when they cannot be read.
    pub(in crate::output) fn holds(
        &self,
        known: &KnownDataset,
    ) -> Result<bool, WriteError> {
        let everything = known
            .shape
            .dimensions()
            .iter()
            .map(|length| 0..*length)
            .collect();
        self.dataset(&known.path)?
            .digest(
                StoredType::Plain(known.cells.kind().datatype()),
                &[everything],
            )
            .map(|digest| {
                digest == ValuesDigest::of_cells(&known.cells)
            })
            .map_err(|error| WriteError::hdf5(&known.path, &error))
    }

    /// Return whether a group of companions names its primary dataset.
    ///
    /// # Errors
    ///
    /// Returns [`WriteError::Hdf5`] when the group or an attribute does not
    /// exist or cannot be read.
    pub(in crate::output) fn holds_link(
        &self,
        link: &CompanionLink,
    ) -> Result<bool, WriteError> {
        let read = || {
            let group = self.file.group(&link.group)?;
            let dataset = group
                .attr(PRIMARY_DATASET)?
                .read_scalar::<VarLenUnicode>()?;
            let axis = group
                .attr(PRIMARY_AXIS)?
                .read_scalar::<u64>()?;
            Ok(dataset.as_bytes() == link.dataset.as_bytes()
                && axis == link.axis)
        };
        read().map_err(|error: hdf5::Error| {
            WriteError::hdf5(&link.group, &error)
        })
    }
}

impl WrittenDataset {
    /// Digest the values of `tiles`, one tile after the other. The dataset
    /// must have the `stored` type.
    ///
    /// # Errors
    ///
    /// Returns the message of the library when a value cannot be read.
    pub(in crate::output) fn digest(
        &self,
        stored: StoredType,
        tiles: &[Tile],
    ) -> Result<ValuesDigest, String> {
        let same = Conversion::NoOp;
        let datatype = match stored {
            StoredType::Plain(datatype) => datatype,
            StoredType::FixedText(length) => {
                return with_fixed_text!(length, Text => {
                    self.read::<Text>(tiles, TEXT_CONVERSION)
                })
                .map_err(|error| error.to_string());
            }
        };
        match datatype {
            // A damaged file can have any byte here, and the binding would
            // make a `bool` of it, which has undefined behavior for all but
            // zero and one.
            DataType::Bool => {
                self.read::<i8>(tiles, Conversion::Soft)
            }
            DataType::I8 => self.read::<i8>(tiles, same),
            DataType::I16 => self.read::<i16>(tiles, same),
            DataType::I32 => self.read::<i32>(tiles, same),
            DataType::I64 => self.read::<i64>(tiles, same),
            DataType::U8 => self.read::<u8>(tiles, same),
            DataType::U16 => self.read::<u16>(tiles, same),
            DataType::U32 => self.read::<u32>(tiles, same),
            DataType::U64 => self.read::<u64>(tiles, same),
            DataType::F32 => self.read::<f32>(tiles, same),
            DataType::F64 => self.read::<f64>(tiles, same),
            DataType::String => {
                self.read::<VarLenUnicode>(tiles, TEXT_CONVERSION)
            }
        }
        .map_err(|error| error.to_string())
    }

    /// Read the values of `tiles` as `T`, of which only one tile is in
    /// memory at a time.
    fn read<T: H5Type + Element>(
        &self,
        tiles: &[Tile],
        conversion: Conversion,
    ) -> hdf5::Result<ValuesDigest> {
        let mut hasher = ValuesHasher::new();
        for tile in tiles {
            let selected = tile
                .iter()
                .map(|range| {
                    let start = usize::try_from(range.start)?;
                    let end = usize::try_from(range.end)?;
                    Ok(SliceOrIndex::from(start..end))
                })
                .collect::<Result<Vec<_>, TryFromIntError>>()
                .map_err(|error| {
                    hdf5::Error::from(error.to_string())
                })?;
            let values = self
                .dataset
                .as_reader()
                .conversion(conversion)
                .read_slice::<T, _, IxDyn>(Hyperslab::from(
                    selected,
                ))?;
            hasher.update(&values);
        }
        Ok(hasher.finish())
    }
}

/// The bytes are not taken for UTF-8, which those of a damaged file may not
/// be.
impl Element for VarLenUnicode {
    fn append_to(&self, bytes: &mut Vec<u8>) {
        append_text(self.as_bytes(), bytes);
    }
}

/// The binding leaves out the null characters that fill up a text.
impl<const N: usize> Element for FixedUnicode<N> {
    fn append_to(&self, bytes: &mut Vec<u8>) {
        append_text(self.as_bytes(), bytes);
    }
}

fn facts(dataset: &Dataset) -> Result<DatasetFacts, WriteError> {
    let failed = |error: hdf5::Error| {
        WriteError::hdf5(&dataset.name(), &error)
    };
    let chunks = match dataset.chunk() {
        None => None,
        Some(chunk) => Some(ChunkFacts {
            shape: shape(chunk),
            filters: dataset
                .dcpl()
                .and_then(|properties| properties.get_filters())
                .map_err(failed)?,
        }),
    };
    Ok(DatasetFacts {
        shape: shape(dataset.get_shape().map_err(failed)?),
        datatype: dataset
            .dtype()
            .and_then(|dtype| dtype.to_descriptor())
            .map_err(failed)?,
        chunks,
    })
}

fn shape(dimensions: Vec<usize>) -> Shape {
    Shape::new(
        dimensions
            .into_iter()
            .map(widen)
            .collect(),
    )
}
