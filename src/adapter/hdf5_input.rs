//! Arrays in datasets of HDF5 files.
//!
//! The library opens the file by its path and converts silently: numbers
//! that do not fit are saturated, texts that are too long are cut, and
//! values that are not there read as zeros. Everything that could trigger
//! this is therefore checked before a dataset is read, and refused by name.
//! Two cases stay unnoticed, because the library does not tell them:
//!
//! - Elements that were never written read as the fill value of the file when
//!   other elements of their chunk, or of a dataset without chunks, were.
//! - A text of variable length ends at its first null character. The library
//!   itself writes no text that goes on after one.

mod block;
mod dataset_path;
mod error;
mod footprint;
mod stored_type;
mod text;

use std::path::Path;

use dass_domain::count::{ByteCount, ElementCount};
use dass_domain::payload::Payload;
use hdf5::plist::dataset_create::Layout;
use hdf5::{
    Dataset, File, H5Type, Hyperslab, LocationType, SliceOrIndex,
};
use ndarray::{ArrayD, IxDyn};

use super::error::AdapterError;
use super::{
    Contents, Loaded, element_count, require_memory, require_within,
    shape,
};
use crate::payload::{DenseArray, LoadedArray, LoadedPayload, widen};
use block::Block;
use footprint::{TextSize, loading_size};
use stored_type::StoredType;

pub use dataset_path::SourceDatasetPath;
pub use error::{ForeignStorage, Hdf5Error, SourceDatasetPathError};

/// An open dataset that can be read without a silent change of its values.
struct Checked<'a> {
    path: &'a SourceDatasetPath,
    dataset: Dataset,
    stored: StoredType,
    dimensions: Vec<usize>,
    count: usize,
    /// The size of one decoded chunk; zero without chunks.
    chunk: ByteCount,
}

impl<'a> Checked<'a> {
    /// Open the dataset at `path` and check all that can go wrong unnoticed.
    ///
    /// # Errors
    ///
    /// Returns an [`Hdf5Error`] when there is no such dataset, its values
    /// are not in the file, or they have an unsupported type or encoding.
    fn open(
        file: &Path,
        path: &'a SourceDatasetPath,
    ) -> Result<Self, AdapterError> {
        let library = |error: hdf5::Error| Hdf5Error::Library {
            dataset: path.clone(),
            reason: error.to_string(),
        };
        let file = File::open(file).map_err(|error| {
            Hdf5Error::NotOpened {
                reason: error.to_string(),
            }
        })?;
        require_dataset(&file, path)?;
        let dataset = file
            .dataset(path.as_str())
            .map_err(library)?;
        require_own_values(&file, path, &dataset)?;

        let space = dataset.space().map_err(library)?;
        if space.is_null() {
            return Err(Hdf5Error::NullDataspace {
                dataset: path.clone(),
            }
            .into());
        }
        let dtype = dataset.dtype().map_err(library)?;
        let stored = StoredType::of(&dtype).map_err(|observed| {
            Hdf5Error::UnsupportedType {
                dataset: path.clone(),
                observed,
            }
        })?;
        let dimensions = space.shape();
        let count = element_count(&dimensions)?;
        let chunk = dataset.chunk();
        if count != 0 {
            require_written(
                path,
                &dataset,
                &dimensions,
                chunk.as_deref(),
            )?;
        }
        let chunk = element_count(&chunk.unwrap_or(vec![0]))
            .ok()
            .and_then(|elements| {
                let width = ByteCount::new(widen(dtype.size()));
                let elements = ElementCount::new(widen(elements));
                ByteCount::of_elements(elements, width)
            })
            .ok_or(AdapterError::SizeOverflow)?;
        Ok(Self {
            path,
            dataset,
            stored,
            dimensions,
            count,
            chunk,
        })
    }

    /// Return the most memory that loading the dataset takes when its texts
    /// have this size. It matters only where the type does not limit it.
    fn loading_size(
        &self,
        text: TextSize,
    ) -> Result<ByteCount, AdapterError> {
        let count = ElementCount::new(widen(self.count));
        loading_size(self.stored, count, self.chunk, text)
            .ok_or(AdapterError::SizeOverflow)
    }

    /// Read all elements, and return them with the size of their texts.
    ///
    /// # Errors
    ///
    /// Returns [`AdapterError::TooMuchMemory`] when texts of variable length
    /// turn out to need more than `limit`, and other [`AdapterError`]s when
    /// the elements cannot be read or are invalid.
    fn load(
        &self,
        limit: Option<ByteCount>,
    ) -> Result<(LoadedArray, TextSize), AdapterError> {
        let array = match self.stored {
            StoredType::Bool => LoadedArray::Bool(self.booleans()?),
            StoredType::I8 => LoadedArray::I8(self.numbers()?),
            StoredType::I16 => LoadedArray::I16(self.numbers()?),
            StoredType::I32 => LoadedArray::I32(self.numbers()?),
            StoredType::I64 => LoadedArray::I64(self.numbers()?),
            StoredType::U8 => LoadedArray::U8(self.numbers()?),
            StoredType::U16 => LoadedArray::U16(self.numbers()?),
            StoredType::U32 => LoadedArray::U32(self.numbers()?),
            StoredType::U64 => LoadedArray::U64(self.numbers()?),
            StoredType::F32 => LoadedArray::F32(self.numbers()?),
            StoredType::F64 => LoadedArray::F64(self.numbers()?),
            StoredType::FixedAscii(length) => LoadedArray::String(
                self.dense(self.fixed_ascii(length)?)?,
            ),
            StoredType::FixedUnicode(length) => LoadedArray::String(
                self.dense(self.fixed_unicode(length)?)?,
            ),
            StoredType::VariableAscii
            | StoredType::VariableUnicode => {
                let (texts, size) = self.variable_texts(limit)?;
                let array = self.dense(texts)?;
                return Ok((LoadedArray::String(array), size));
            }
        };
        Ok((array, TextSize::default()))
    }

    fn numbers<T: H5Type + Clone>(
        &self,
    ) -> Result<DenseArray<T>, AdapterError> {
        self.dense(self.elements()?)
    }

    /// Read booleans as numbers. The binding would copy any byte into a
    /// `bool`, which has undefined behavior for all but zero and one.
    fn booleans(&self) -> Result<DenseArray<bool>, AdapterError> {
        let values = self
            .elements::<i8>()?
            .into_iter()
            .enumerate()
            .map(|(index, value)| match value {
                0 => Ok(false),
                1 => Ok(true),
                observed => Err(Hdf5Error::InvalidBoolean {
                    dataset: self.path.clone(),
                    index,
                    observed,
                }),
            })
            .collect::<Result<_, _>>()?;
        self.dense(values)
    }

    /// Read all elements in C order.
    fn elements<T: H5Type>(&self) -> Result<Vec<T>, AdapterError> {
        require_memory::<T>(self.count)?;
        self.dataset
            .read_raw()
            .map_err(|error| {
                self.library_error(&error.to_string())
                    .into()
            })
    }

    /// Read the elements of `block` in C order.
    fn block<T: H5Type>(
        &self,
        block: &Block,
    ) -> Result<Vec<T>, AdapterError> {
        if block.region.is_empty() {
            return self.elements();
        }
        let region: Vec<_> = block
            .region
            .iter()
            .cloned()
            .map(SliceOrIndex::from)
            .collect();
        self.dataset
            .read_slice::<T, _, IxDyn>(Hyperslab::from(region))
            .map(|array| array.into_raw_vec_and_offset().0)
            .map_err(|error| {
                self.library_error(&error.to_string())
                    .into()
            })
    }

    fn dense<T: Clone>(
        &self,
        values: Vec<T>,
    ) -> Result<DenseArray<T>, AdapterError> {
        ArrayD::from_shape_vec(IxDyn(&self.dimensions), values)
            .map(DenseArray::from)
            .map_err(|error| {
                self.library_error(&error.to_string())
                    .into()
            })
    }

    fn library_error(&self, reason: &str) -> Hdf5Error {
        Hdf5Error::Library {
            dataset: self.path.clone(),
            reason: reason.to_owned(),
        }
    }
}

/// Describe the dataset at `path` in `file`.
///
/// Values are only read for texts of variable length, whose size is not
/// known otherwise.
///
/// # Errors
///
/// Returns an [`AdapterError`] when the dataset cannot be read exactly as it
/// is, or needs more than `limit` to be loaded.
pub(super) fn inspect(
    file: &Path,
    path: &SourceDatasetPath,
    limit: Option<ByteCount>,
) -> Result<Contents, AdapterError> {
    let dataset = Checked::open(file, path)?;
    require_within(
        limit,
        dataset.loading_size(TextSize::default())?,
    )?;
    let text = dataset.measure_texts(limit)?;
    Ok(Contents {
        payload: Payload::Array {
            shape: shape(&dataset.dimensions),
            datatype: dataset.stored.datatype(),
        },
        loading_size: dataset.loading_size(text)?,
    })
}

/// Load the dataset at `path` in `file`.
///
/// # Errors
///
/// Returns the errors of [`inspect`], and an [`AdapterError`] when a value
/// is invalid.
pub(super) fn read(
    file: &Path,
    path: &SourceDatasetPath,
    limit: Option<ByteCount>,
) -> Result<Loaded, AdapterError> {
    let dataset = Checked::open(file, path)?;
    require_within(
        limit,
        dataset.loading_size(TextSize::default())?,
    )?;
    let (array, text) = dataset.load(limit)?;
    Ok(Loaded {
        payload: LoadedPayload::Array(array),
        loading_size: dataset.loading_size(text)?,
    })
}

/// Require that `path` leads to a dataset.
fn require_dataset(
    file: &File,
    path: &SourceDatasetPath,
) -> Result<(), Hdf5Error> {
    // Asking for a path whose groups are missing is an error for the
    // library, so every step is asked for on its own.
    if let Some(missing) = path
        .steps()
        .find(|step| !file.link_exists(step))
    {
        return Err(Hdf5Error::Missing {
            dataset: path.clone(),
            missing: missing.to_owned(),
        });
    }
    let observed = match file.loc_type_by_name(path.as_str()) {
        Ok(LocationType::Dataset) => return Ok(()),
        Ok(LocationType::Group) => "group",
        Ok(LocationType::NamedDatatype) => "named datatype",
        Ok(LocationType::TypeMap) => "map",
        // The link exists, but not its target.
        Err(error) => {
            return Err(Hdf5Error::Library {
                dataset: path.clone(),
                reason: error.to_string(),
            });
        }
    };
    Err(Hdf5Error::NotADataset {
        dataset: path.clone(),
        observed,
    })
}

/// Require that the values are in `file` itself and can be decoded.
fn require_own_values(
    file: &File,
    path: &SourceDatasetPath,
    dataset: &Dataset,
) -> Result<(), Hdf5Error> {
    let library = |error: hdf5::Error| Hdf5Error::Library {
        dataset: path.clone(),
        reason: error.to_string(),
    };
    let elsewhere = |place| Hdf5Error::StoredElsewhere {
        dataset: path.clone(),
        place,
    };
    if dataset.filename() != file.filename() {
        return Err(elsewhere(ForeignStorage::ExternalLink));
    }
    let creation = dataset.dcpl().map_err(library)?;
    match creation.get_layout().map_err(library)? {
        Layout::Virtual => {
            return Err(elsewhere(ForeignStorage::VirtualDataset));
        }
        Layout::Compact | Layout::Contiguous | Layout::Chunked => {}
    }
    if !creation
        .get_external()
        .map_err(library)?
        .is_empty()
    {
        return Err(elsewhere(ForeignStorage::ExternalFiles));
    }
    let unavailable = creation
        .get_filters()
        .map_err(library)?
        .into_iter()
        .find(|filter| {
            !(filter.is_available() && filter.decode_enabled())
        });
    match unavailable {
        Some(filter) => Err(Hdf5Error::FilterUnavailable {
            dataset: path.clone(),
            filter: format!("{filter:?}"),
        }),
        None => Ok(()),
    }
}

/// Require that the file has a place for every element of `dataset`, which
/// must have some.
fn require_written(
    path: &SourceDatasetPath,
    dataset: &Dataset,
    dimensions: &[usize],
    chunk: Option<&[usize]>,
) -> Result<(), AdapterError> {
    if dataset.storage_size() == 0 {
        return Err(Hdf5Error::NeverWritten {
            dataset: path.clone(),
        }
        .into());
    }
    let Some(chunk) = chunk else {
        return Ok(());
    };
    let expected = chunk_count(dimensions, chunk)
        .ok_or(AdapterError::SizeOverflow)?;
    let allocated = dataset
        .num_chunks()
        .map(widen)
        .ok_or_else(|| Hdf5Error::Library {
            dataset: path.clone(),
            reason: "the chunks cannot be counted".to_owned(),
        })?;
    if allocated < expected {
        return Err(Hdf5Error::PartlyWritten {
            dataset: path.clone(),
            allocated,
            expected,
        }
        .into());
    }
    Ok(())
}

/// Return how many chunks of the shape `chunk` cover an array with these
/// dimensions, or [`None`] when no `u64` can hold the number.
fn chunk_count(dimensions: &[usize], chunk: &[usize]) -> Option<u64> {
    dimensions
        .iter()
        .zip(chunk)
        .map(|(length, chunk)| {
            // Rounding up without a sum that could overflow.
            let full = length.checked_div(*chunk)?;
            let rest = length.checked_rem(*chunk)?;
            full.checked_add(usize::from(rest > 0))
        })
        .try_fold(1_u64, |count, along| {
            count.checked_mul(widen(along?))
        })
}

#[cfg(test)]
mod tests;
