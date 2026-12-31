//! A directory with sources and a configuration, collected like the program
//! does it.

use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

use dass::adapter::{AdapterError, SourceFormat};
use dass::config::Configuration;
use dass::domain::diagnostic::Diagnostic;
use dass::domain::manifest::InspectedSource;
use dass::orchestration::{
    ExecutionError, PlannedCollection, discover, execute, plan,
    verify,
};
use dass::output::{Complete, CreationTime, OutputInProgress};
use dass::parallel::Workers;
use dass::payload::LoadedPayload;
use hdf5::H5Type;
use ndarray::{Array, ArrayD, Dimension};
use ndarray_npy::{WritableElement, write_npy};
use polars::prelude::{DataFrame, ParquetReader, SerReader};
use tempfile::TempDir;

/// CSV and TXT whose columns all have the type `f64`.
pub(crate) const CSV: &str =
    "{ csv = { header = true, every_column = { type = \"f64\" } } }";
pub(crate) const TSV: &str = "{ txt = { delimiter = \"\\t\", header = true, every_column = { type = \"f64\" } } }";
pub(crate) const NPY: &str = "\"npy\"";

pub(crate) const ROWS: &str =
    "operation = { kind = \"concatenate\", axis = 0 }";
pub(crate) const STACK: &str =
    "operation = { kind = \"stack\", axis = 0 }";

/// The sources are in `data`, the output appears in `out`.
pub(crate) struct Project {
    directory: TempDir,
}

/// Declare a collection of `streams` that is matched by `sample`.
pub(crate) fn collection(batch: &str, streams: &[String]) -> String {
    format!(
        "schema_version = 1\n\
         [collection]\n\
         name = \"test\"\nroots = [\"data\"]\noutput = \"out\"\n\
         match_tags = [\"sample\"]\nsource_check = \"none\"\n\
         [batch]\n{batch}\n\
         [order]\ntags = [{{ tag = \"sample\" }}]\n{}",
        streams.concat()
    )
}

/// Declare the stream of `<name>-<sample>.<extension>` files. The output is
/// a table for CSV and TXT and a dataset otherwise.
pub(crate) fn stream(
    name: &str,
    format: &str,
    settings: &str,
) -> String {
    let output = if format.contains("csv") || format.contains("txt") {
        format!("{{ parquet = {{ table = \"{name}\" }} }}")
    } else {
        format!("{{ hdf5 = {{ dataset = \"/data/{name}\" }} }}")
    };
    format!(
        "[streams.{name}]\n\
         include = [\"{name}-*\"]\npattern = \"{name}-{{sample}}.x\"\n\
         tags = {{ sample = \"unsigned\" }}\n\
         format = {format}\noutput = {output}\n{settings}\n"
    )
}

impl Project {
    pub(crate) fn new() -> Self {
        Self::of(TempDir::new().unwrap())
    }

    /// Make the project below `place`, for files that are too large for the
    /// default place, which is often a part of the main memory.
    pub(crate) fn below(place: &Path) -> Self {
        Self::of(TempDir::new_in(place).unwrap())
    }

    fn of(directory: TempDir) -> Self {
        fs::create_dir(directory.path().join("data")).unwrap();
        Self { directory }
    }

    pub(crate) fn root(&self) -> &Path {
        self.directory.path()
    }

    pub(crate) fn source(&self, name: &str) -> PathBuf {
        self.root().join("data").join(name)
    }

    pub(crate) fn output(&self) -> PathBuf {
        self.root().join("out")
    }

    /// Write a table of numbers that count up from `first`.
    pub(crate) fn table(
        &self,
        name: &str,
        delimiter: &str,
        [rows, columns]: [u32; 2],
        first: u32,
    ) {
        let header: Vec<_> = (0..columns)
            .map(|column| format!("c{column}"))
            .collect();
        let mut text = header.join(delimiter) + "\n";
        let mut numbers = first..;
        for _ in 0..rows {
            let values: Vec<_> = numbers
                .by_ref()
                .take(header.len())
                .map(|number| number.to_string())
                .collect();
            text += &(values.join(delimiter) + "\n");
        }
        fs::write(self.source(name), text).unwrap();
    }

    pub(crate) fn npy<T: WritableElement, D: Dimension>(
        &self,
        name: &str,
        values: &Array<T, D>,
    ) {
        write_npy(self.source(name), values).unwrap();
    }

    pub(crate) fn configuration(&self, text: &str) -> Configuration {
        Configuration::parse(text, self.root()).unwrap()
    }

    /// Run all stages that write nothing.
    pub(crate) fn plan(
        &self,
        text: &str,
    ) -> Result<PlannedCollection, Box<dyn Error>> {
        self.plan_with(text, Workers::SEQUENTIAL)
    }

    /// Run all stages that write nothing with this many workers.
    pub(crate) fn plan_with(
        &self,
        text: &str,
        workers: Workers,
    ) -> Result<PlannedCollection, Box<dyn Error>> {
        Ok(plan(discover(self.configuration(text))?, workers)?)
    }

    /// Run all stages.
    pub(crate) fn collect(
        &self,
        text: &str,
    ) -> Result<Complete, Box<dyn Error>> {
        self.collect_with(text, Workers::SEQUENTIAL)
    }

    /// Run all stages with this many workers.
    pub(crate) fn collect_with(
        &self,
        text: &str,
        workers: Workers,
    ) -> Result<Complete, Box<dyn Error>> {
        let planned = self.plan_with(text, workers)?;
        let output =
            start_with(&planned, workers, SourceFormat::load)?;
        Ok(verify(output)?)
    }

    /// Read a dataset of the output.
    pub(crate) fn dataset<T: H5Type>(&self, path: &str) -> ArrayD<T> {
        hdf5::File::open(self.output().join("arrays.h5"))
            .unwrap()
            .dataset(path)
            .unwrap()
            .read_dyn()
            .unwrap()
    }

    /// Read a Parquet file of the output.
    pub(crate) fn frame(&self, file: &str) -> DataFrame {
        let file = fs::File::open(self.output().join(file)).unwrap();
        ParquetReader::new(file)
            .finish()
            .unwrap()
    }

    /// Return the bytes of every file of the output.
    pub(crate) fn contents(&self) -> BTreeMap<String, Vec<u8>> {
        contents(&self.output())
    }

    /// Require that a run left neither an output nor a part of one.
    pub(crate) fn assert_nothing_written(&self) {
        self.assert_only_sources_and(&[]);
    }

    /// Require that there is nothing beside the sources but `others`.
    pub(crate) fn assert_only_sources_and(&self, others: &[&str]) {
        let mut names: Vec<_> = fs::read_dir(self.root())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .filter(|name| name != "data")
            .collect();
        names.sort();
        assert_eq!(names, others);
    }
}

/// Return the content of every file below `directory`.
fn contents(directory: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut found = BTreeMap::new();
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        let name = path
            .file_name()
            .unwrap()
            .to_str()
            .unwrap();
        if path.is_dir() {
            found.extend(contents(&path).into_iter().map(
                |(inner, bytes)| (format!("{name}/{inner}"), bytes),
            ));
        } else {
            found.insert(name.to_owned(), fs::read(&path).unwrap());
        }
    }
    found
}

pub(crate) fn workers(count: usize) -> Workers {
    Workers::try_new(count.try_into().unwrap()).unwrap()
}

/// Write the output with `load` and one worker, at a fixed time.
pub(crate) fn start<L: Into<LoadedPayload> + Send>(
    planned: &PlannedCollection,
    load: impl Fn(
        &SourceFormat,
        &InspectedSource,
    ) -> Result<L, Diagnostic<AdapterError>>
    + Sync,
) -> Result<OutputInProgress<'_>, ExecutionError> {
    start_with(planned, Workers::SEQUENTIAL, load)
}

/// Write the output with `load`, at a fixed time.
pub(crate) fn start_with<L: Into<LoadedPayload> + Send>(
    planned: &PlannedCollection,
    workers: Workers,
    load: impl Fn(
        &SourceFormat,
        &InspectedSource,
    ) -> Result<L, Diagnostic<AdapterError>>
    + Sync,
) -> Result<OutputInProgress<'_>, ExecutionError> {
    execute(
        planned,
        "test".to_owned(),
        CreationTime::from_unix_seconds(1),
        workers,
        load,
    )
}

/// Return the values of a column as numbers.
pub(crate) fn numbers(frame: &DataFrame, column: &str) -> Vec<f64> {
    frame
        .column(column)
        .unwrap()
        .f64()
        .unwrap()
        .into_no_null_iter()
        .collect()
}
