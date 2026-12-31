//! Files that no program should write, or that were damaged afterwards.
//!
//! The unit tests of the adapters include this file as well, so it uses
//! nothing of this crate.

#![allow(
    dead_code,
    reason = "each program uses a part of these test-only helpers"
)]

use std::fs;
use std::path::Path;

/// Return an NPY file of version 1 with exactly this header.
pub(crate) fn npy(header: &str, data: &[u8]) -> Vec<u8> {
    let length = u16::try_from(header.len()).unwrap();
    [
        b"\x93NUMPY\x01\x00",
        length.to_le_bytes().as_slice(),
        header.as_bytes(),
        data,
    ]
    .concat()
}

/// Return an NPY file whose header contains exactly these texts.
pub(crate) fn npy_of(
    descriptor: &str,
    shape: &str,
    data: &[u8],
) -> Vec<u8> {
    npy(
        &format!(
            "{{'descr': {descriptor}, 'fortran_order': False, 'shape': {shape}}}\n"
        ),
        data,
    )
}

/// Create an HDF5 file in the oldest format. It has no checksums, so its
/// bytes can be changed.
pub(crate) fn hdf5(
    path: &Path,
    write: impl FnOnce(&hdf5::Group) -> hdf5::Result<()>,
) {
    let file = hdf5::File::with_options()
        .with_fapl(|options| options.libver_earliest())
        .create(path)
        .unwrap();
    write(&file).unwrap();
    file.close().unwrap();
}

/// Replace the only occurrence of some bytes in a file.
pub(crate) fn patch(path: &Path, old: &[u8], new: &[u8]) {
    let mut bytes = fs::read(path).unwrap();
    let places: Vec<_> = bytes
        .windows(old.len())
        .enumerate()
        .filter(|(_, window)| *window == old)
        .map(|(place, _)| place)
        .collect();
    assert_eq!(places.len(), 1, "{old:?}");
    bytes[places[0]..][..new.len()].copy_from_slice(new);
    fs::write(path, bytes).unwrap();
}
