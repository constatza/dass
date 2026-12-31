//! Writing arrays into one HDF5 file.
//!
//! What a dataset looks like and which block a source fills is already
//! decided, so this module only applies it. Numbers are written with all
//! conversions of the library turned off, since those saturate silently.
//! Only the dataset that is being filled stays open, because the library
//! keeps a chunk cache for each open one. It is closed with the last source
//! of its stream, and the tags beside it are written with the first one.
//! Otherwise a cache would be in memory together with sources of another
//! stream, which the estimate of the plan does not count.

#[macro_use]
mod fixed_text;
mod read_back;
mod unflushed;

use std::fmt;
use std::ops::Range;
use std::path::Path;
use std::str::FromStr;

use dass_domain::compression::ArrayCompression;
use dass_domain::count::ByteCount;
use dass_domain::plan::PlannedStream;
use dass_domain::shape::Shape;
use hdf5::plist::dataset_create::FillTime;
use hdf5::types::{TypeDescriptor, VarLenUnicode};
use hdf5::{
    Conversion, Dataset, File, FileBuilder, H5Type, Hyperslab,
    SliceOrIndex,
};
use ndarray::{ArrayView1, ArrayViewD, IxDyn};

use super::cells::{Cells, positions};
use super::companion::blocks;
use super::error::WriteError;
use super::inventory::{
    CompanionLink, DatasetFacts, KnownDataset, StoredType,
    companion_link,
};
use super::layout::companion_dataset;
use super::schedule::{ReleasedArray, Turn};
use crate::payload::LoadedArray;

use unflushed::Unflushed;

pub(super) use read_back::WrittenArrays;

/// The attribute with the path of the dataset that companions belong to.
const PRIMARY_DATASET: &str = "primary_dataset";

/// The attribute with the axis of that dataset which companions follow.
const PRIMARY_AXIS: &str = "axis";

/// A suitable [`DraftPlan::chunk_cache`]: the memory for unfinished chunks of
/// a compressed dataset.
///
/// A chunk that one source fills only partly is compressed again for the next
/// one, unless it is still in this cache. It holds 64 chunks of 1 MiB.
///
/// [`DraftPlan::chunk_cache`]: dass_domain::plan::DraftPlan::chunk_cache
pub const CHUNK_CACHE: ByteCount = ByteCount::new(64 * 1024 * 1024);

/// The size of the hash table of the cache, a prime well above the number of
/// chunks in it.
const CACHE_SLOTS: usize = 10_007;

/// How long the cache looks only for finished chunks to give up, as a
/// fraction of its chunks. At one it would never give up others, and grow
/// beyond its size.
const FINISHED_FIRST: f64 = 0.75;

/// The library would read and write the surroundings of every small write in
/// blocks of this size, and nothing here gains from that.
const SIEVE_BUFFER: usize = 0;

/// Texts of variable length are pointers in memory and references in the
/// file, so even equal types need this conversion. Texts of a fixed length can
/// have more space in memory than in the file. The characters stay the same.
const TEXT_CONVERSION: Conversion = Conversion::Soft;

/// An HDF5 file that is being filled.
#[derive(Debug)]
pub(super) struct ArrayFile {
    /// The dataset of the stream that is being written, until its last
    /// source is. It is declared before the file, so that it is given up
    /// first.
    current: Option<Unflushed<Dataset>>,
    file: Unflushed<File>,
    /// The memory for unfinished chunks, as the plan counts it.
    chunk_cache: ByteCount,
}

impl ArrayFile {
    /// Create the file with the `known` datasets. The memory for unfinished
    /// chunks of any other dataset is `chunk_cache`.
    ///
    /// # Errors
    ///
    /// Returns a [`WriteError`] when the file exists or cannot be written, or
    /// when a text cannot be stored.
    pub(super) fn create(
        path: &Path,
        chunk_cache: ByteCount,
        known: &[KnownDataset],
    ) -> Result<Self, WriteError> {
        let file = FileBuilder::new()
            .with_fcpl(|properties| properties.obj_track_times(false))
            .with_fapl(|properties| {
                properties.sieve_buf_size(SIEVE_BUFFER)
            })
            .create_excl(path)
            .map_err(|error| WriteError::hdf5("/", &error))?;
        let created = Self {
            current: None,
            file: Unflushed::new(file),
            chunk_cache,
        };
        for dataset in known {
            let target =
                created.dataset(&dataset.path, &dataset.facts())?;
            replace_cells(&target, dataset)?;
            release(target, &dataset.path)?;
        }
        Ok(created)
    }

    /// Store the values of one source in its block of the output. The tags
    /// of its stream are stored before those of its first source, and its
    /// dataset is given up when the `turn` of the stream ends.
    ///
    /// # Errors
    ///
    /// Returns a [`WriteError`] when the library fails or a text contains a
    /// null character.
    pub(super) fn write(
        &mut self,
        released: &ReleasedArray<'_>,
        turn: Turn,
    ) -> Result<(), WriteError> {
        let array = released.array();
        let object = array.dataset().to_string();
        let region = released
            .region()
            .iter()
            .map(|range| {
                Ok(index(&object, range.offset().get())?
                    ..index(&object, range.end().get())?)
            })
            .collect::<Result<Vec<_>, WriteError>>()?;
        let dataset = if let Some(open) = self.current.take() {
            open
        } else {
            self.write_companions(
                released.stream(),
                array.compression(),
            )?;
            self.dataset(&object, &DatasetFacts::of_array(array))?
        };
        let target = Target {
            dataset: &dataset,
            object: &object,
            region: &region,
        };
        target.store_array(released.values())?;
        match turn {
            Turn::Continues => {
                self.current = Some(dataset);
                Ok(())
            }
            Turn::Ends => release(dataset, &object),
        }
    }

    /// Finish the file, so that it can be opened again.
    ///
    /// # Errors
    ///
    /// Returns a [`WriteError`] when buffered data cannot be written.
    pub(super) fn close(self) -> Result<(), WriteError> {
        close(self.file)
    }

    /// Write one dataset for each tag of a stream, a block at a time, if
    /// they are asked for.
    fn write_companions(
        &self,
        stream: &PlannedStream,
        compression: ArrayCompression,
    ) -> Result<(), WriteError> {
        let (Some(companion), Some(link)) =
            (stream.companion_tags(), companion_link(stream))
        else {
            return Ok(());
        };
        let name = &stream.definition().name;
        for (tag, kind) in companion.fields() {
            let object = companion_dataset(name, tag);
            let stored =
                StoredType::of_companion(&companion, tag, kind);
            let facts = DatasetFacts::of_companion(
                &companion,
                stored,
                compression,
            );
            let dataset = self.dataset(&object, &facts)?;
            for block in blocks(&companion) {
                let cells = block.cells(name, tag, kind)?;
                let start = block.offset();
                let end = start.saturating_add(cells.length());
                let region =
                    index(&object, start)?..index(&object, end)?;
                Target {
                    dataset: &dataset,
                    object: &object,
                    region: &[region],
                }
                .store_cells(&cells, stored)?;
            }
            release(dataset, &object)?;
        }
        self.write_link(&link)
    }

    /// Say in the group of companions which dataset they belong to.
    fn write_link(
        &self,
        link: &CompanionLink,
    ) -> Result<(), WriteError> {
        let failed = |error: hdf5::Error| {
            WriteError::hdf5(&link.group, &error)
        };
        let dataset: VarLenUnicode =
            text(&link.group, 0, &link.dataset)?;
        let group = self
            .file
            .group(&link.group)
            .map_err(failed)?;
        group
            .new_attr::<VarLenUnicode>()
            .create(PRIMARY_DATASET)
            .and_then(|attribute| attribute.write_scalar(&dataset))
            .map_err(failed)?;
        group
            .new_attr::<u64>()
            .create(PRIMARY_AXIS)
            .and_then(|attribute| attribute.write_scalar(&link.axis))
            .map_err(failed)
    }

    /// Create the missing groups on the way to the dataset at `path`.
    ///
    /// The library would create them as well, but with the current time. No
    /// object may store one, because equal collections would then differ.
    fn create_groups(&self, path: &str) -> Result<(), WriteError> {
        let groups = path
            .match_indices('/')
            .filter_map(|(end, _)| path.get(..end))
            .filter(|group| !group.is_empty());
        for group in groups {
            if !self.file.link_exists(group) {
                self.file
                    .create_group_builder()
                    .obj_track_times(false)
                    .create(group)
                    .map_err(|error| {
                        WriteError::hdf5(group, &error)
                    })?;
            }
        }
        Ok(())
    }

    /// Create an empty dataset and the groups that contain it.
    fn dataset(
        &self,
        path: &str,
        facts: &DatasetFacts,
    ) -> Result<Unflushed<Dataset>, WriteError> {
        self.create_groups(path)?;
        let builder = self
            .file
            .new_dataset_builder()
            .obj_track_times(false);
        let builder = match &facts.chunks {
            // Without this the binding would choose chunks by itself.
            None => builder.no_chunk(),
            Some(chunks) => {
                let builder = builder
                    .chunk(extent(path, &chunks.shape)?)
                    .set_filters(&chunks.filters);
                // Every position is written, so filling a chunk first would
                // write it twice, and build it as a whole in memory. Texts
                // are references, which are filled so that none is ever
                // undefined.
                let filled =
                    facts.datatype == TypeDescriptor::VarLenUnicode;
                let builder = builder.fill_time(if filled {
                    FillTime::Alloc
                } else {
                    FillTime::Never
                });
                // Without compression a source is written directly into its
                // part of a chunk. A cache would read and write the whole
                // chunk for it, which is much more when a source fills only
                // a small part of many chunks.
                let (slots, bytes) = if chunks.filters.is_empty() {
                    (0, 0)
                } else {
                    let bytes = index(path, self.chunk_cache.get())?;
                    (CACHE_SLOTS, bytes)
                };
                builder.chunk_cache(slots, bytes, FINISHED_FIRST)
            }
        };
        builder
            .empty_as(&facts.datatype)
            .shape(extent(path, &facts.shape)?)
            .create(path)
            .map(Unflushed::new)
            .map_err(|error| WriteError::hdf5(path, &error))
    }
}

/// A block of a dataset. It has one range per axis, so none for a scalar.
struct Target<'a> {
    dataset: &'a Dataset,
    object: &'a str,
    region: &'a [Range<usize>],
}

impl Target<'_> {
    fn store_array(
        &self,
        values: &LoadedArray,
    ) -> Result<(), WriteError> {
        match values {
            LoadedArray::Bool(array) => self.store(array.view()),
            LoadedArray::I8(array) => self.store(array.view()),
            LoadedArray::I16(array) => self.store(array.view()),
            LoadedArray::I32(array) => self.store(array.view()),
            LoadedArray::I64(array) => self.store(array.view()),
            LoadedArray::U8(array) => self.store(array.view()),
            LoadedArray::U16(array) => self.store(array.view()),
            LoadedArray::U32(array) => self.store(array.view()),
            LoadedArray::U64(array) => self.store(array.view()),
            LoadedArray::F32(array) => self.store(array.view()),
            LoadedArray::F64(array) => self.store(array.view()),
            LoadedArray::String(array) => {
                self.store_texts::<VarLenUnicode>(array.view().iter())
            }
        }
    }

    /// Store one value for each position of a dataset with one axis, or the
    /// only value of a scalar. The dataset must have the `stored` type.
    fn store_cells(
        &self,
        cells: &Cells,
        stored: StoredType,
    ) -> Result<(), WriteError> {
        match cells {
            Cells::Unsigned(runs) => self.store_list(
                &positions(runs)
                    .copied()
                    .collect::<Vec<_>>(),
            ),
            Cells::Signed(runs) => self.store_list(
                &positions(runs)
                    .copied()
                    .collect::<Vec<_>>(),
            ),
            Cells::Text(runs) => {
                let texts = positions(runs);
                match stored {
                    StoredType::Plain(_) => {
                        self.store_texts::<VarLenUnicode>(texts)
                    }
                    StoredType::FixedText(length) => {
                        with_fixed_text!(length, Text => {
                            self.store_texts::<Text>(texts)
                        })
                    }
                }
            }
        }
    }

    /// Store texts that are of type `T` in memory.
    fn store_texts<'t, T: H5Type + FromStr<Err: fmt::Display>>(
        &self,
        texts: impl Iterator<Item = &'t String>,
    ) -> Result<(), WriteError> {
        let texts = texts
            .enumerate()
            .map(|(index, value)| {
                text::<T>(self.object, index, value)
            })
            .collect::<Result<Vec<_>, _>>()?;
        self.convert(
            ArrayView1::from(&texts).into_dyn(),
            TEXT_CONVERSION,
        )
    }

    /// Store numbers that lie in C order.
    fn store_list<T: H5Type>(
        &self,
        values: &[T],
    ) -> Result<(), WriteError> {
        self.store(ArrayView1::from(values).into_dyn())
    }

    /// Store values that are of the type of the dataset.
    fn store<T: H5Type>(
        &self,
        values: ArrayViewD<'_, T>,
    ) -> Result<(), WriteError> {
        self.convert(values, Conversion::NoOp)
    }

    /// Store values, of which the library may change at most the form.
    fn convert<T: H5Type>(
        &self,
        values: ArrayViewD<'_, T>,
        conversion: Conversion,
    ) -> Result<(), WriteError> {
        let failed = |error: hdf5::Error| {
            WriteError::hdf5(self.object, &error)
        };
        // A stacked source lacks the axis along which it is stacked.
        let lengths: Vec<_> = self
            .region
            .iter()
            .map(Range::len)
            .collect();
        let values = values
            .into_shape_with_order(IxDyn(&lengths))
            .map_err(|error| WriteError::hdf5(self.object, &error))?;
        let writer = self
            .dataset
            .as_writer()
            .conversion(conversion);
        if self.region.is_empty() {
            return writer.write(values).map_err(failed);
        }
        let selected: Vec<SliceOrIndex> = self
            .region
            .iter()
            .cloned()
            .map(SliceOrIndex::from)
            .collect();
        writer
            .write_slice(values, Hyperslab::from(selected))
            .map_err(failed)
    }
}

/// Give up a dataset after all its values are in the file.
fn release(
    dataset: Unflushed<Dataset>,
    object: &str,
) -> Result<(), WriteError> {
    dataset
        .release()
        .map_err(|error| WriteError::hdf5(object, &error))
}

/// Close a file after everything is written.
fn close(file: Unflushed<File>) -> Result<(), WriteError> {
    file.close()
        .map_err(|error| WriteError::hdf5("/", &error))
}

/// Replace the values of `replacements` in a finished file.
///
/// # Errors
///
/// Returns a [`WriteError`] when the file lacks one of the datasets or cannot
/// be written.
pub(super) fn replace(
    path: &Path,
    replacements: &[KnownDataset],
) -> Result<(), WriteError> {
    let file = File::open_rw(path)
        .map(Unflushed::new)
        .map_err(|error| WriteError::hdf5("/", &error))?;
    for replacement in replacements {
        let object = &replacement.path;
        let dataset = file
            .dataset(object)
            .map(Unflushed::new)
            .map_err(|error| WriteError::hdf5(object, &error))?;
        replace_cells(&dataset, replacement)?;
        release(dataset, object)?;
    }
    close(file)
}

/// Store all values of a small dataset.
fn replace_cells(
    dataset: &Dataset,
    known: &KnownDataset,
) -> Result<(), WriteError> {
    let region: Vec<_> = extent(&known.path, &known.shape)?
        .into_iter()
        .map(|length| 0..length)
        .collect();
    Target {
        dataset,
        object: &known.path,
        region: &region,
    }
    .store_cells(
        &known.cells,
        StoredType::Plain(known.cells.kind().datatype()),
    )
}

/// Convert a text, which may not contain what ends a text in HDF5.
fn text<T: FromStr<Err: fmt::Display>>(
    object: &str,
    index: usize,
    value: &str,
) -> Result<T, WriteError> {
    if value.contains('\0') {
        return Err(WriteError::NullCharacter {
            object: object.to_owned(),
            index,
        });
    }
    value
        .parse()
        .map_err(|error| WriteError::hdf5(object, &error))
}

/// Return the dimensions as the library takes them.
fn extent(
    object: &str,
    shape: &Shape,
) -> Result<Vec<usize>, WriteError> {
    shape
        .dimensions()
        .iter()
        .map(|length| index(object, *length))
        .collect()
}

/// Convert a position, which may be too large for a 32-bit system.
fn index(object: &str, position: u64) -> Result<usize, WriteError> {
    usize::try_from(position)
        .map_err(|error| WriteError::hdf5(object, &error))
}

#[cfg(test)]
mod tests;
