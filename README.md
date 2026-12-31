# dass

`dass` collects many small data files into one dataset. It is made for the
usual result of experiments and simulations: a directory full of files such as
`run-1.csv`, `run-2.csv` and `run-10.csv`, which you want as one table or one
array.

It reads the numbers in the names of the files, and uses them to sort the files
and to find out which ones belong together. Before it writes anything, it checks
every file. Only a few kinds of wrong values in NPY and HDF5 files are found
later, while the files are collected. If a file is missing, damaged, or has
other columns than the rest, you get a message that names the file, and no
dataset. What you do get is complete, in a known order, and says for every row
which file it came from.

| Your files | Become | Open with |
| --- | --- | --- |
| CSV, or other text with columns (TXT) | tables in Parquet files | `polars.read_parquet`, pandas, R, DuckDB |
| NPY, HDF5 | arrays in one HDF5 file | `h5py`, MATLAB, Julia |

Your own files are only read. They are never changed.

## Install

You need [Rust](https://rustup.rs) 1.99 or newer, CMake and a C compiler. In the
directory with this file:

```sh
cargo install --locked --path .
```

The first time this takes several minutes, because the HDF5 library is built
too. Afterwards the command `dass` is available.

## A first run

The directory [`examples/first-run`](examples/first-run) has three measurements
in `data/run-1.csv`, `data/run-2.csv` and `data/run-10.csv`. Each looks like
this:

```text
time,kelvin
0.0,293.1
0.5,293.4
```

The file `dass.toml` beside them says what to do:

```toml
schema_version = 1

[collection]
name = "first-run"
roots = ["data"]              # the directories with your files
output = "collected"          # the directory that is created
match_tags = ["run"]          # what tells one measurement from another

[batch]
max_files = 16                # how many files are in memory at the same time

[order]
tags = [{ tag = "run" }]      # sort by the number of the run

[streams.temperature]
include = ["run-*.csv"]       # which files belong here
pattern = "run-{run}.csv"     # where the tag is in the name of a file
tags = { run = "unsigned" }   # the tag is a number: 2 comes before 10
format = { csv = { header = true, every_column = { type = "f64" } } }
operation = { kind = "concatenate", axis = 0 }     # one file below the other
output = { parquet = { table = "temperature" } }
```

Run it:

```sh
cd examples/first-run
dass plan dass.toml       # shows what would happen, and writes nothing
dass collect dass.toml    # writes the directory `collected`
```

```text
collection "first-run" is complete: streams: 1, records: 3, sources: 3
./collected
```

Then open the table in Python:

```python
import polars

print(polars.read_parquet("collected/tables/temperature.parquet"))
```

It has the rows of run 1, then those of run 2, then those of run 10.

`dass` never overwrites a dataset. To run it again, delete or rename the
directory `collected` first.

## Three words to know

- A **tag** is a part of the path of a file that has a meaning, such as the `10`
  in `run-10.csv`. Tags have a type. As numbers, `7` and `007` are equal, and 2
  comes before 10.
- A **stream** is one kind of files, such as all temperature tables. It becomes
  one table or one array.
- A **record** is everything with the same tags, across all streams. Usually it
  is one experiment.

## Several kinds of files that belong together

Say that every experiment has a file with inputs and one with results, and that
row 7 of one belongs to row 7 of the other. Sorting both lists of files and
hoping that they fit goes wrong as soon as one file is missing. `dass` compares
the tags instead. If the results of one experiment are missing, it says so:

```text
error[record-missing]: Missing tags (sample=2, temperature=0.5) from stream "targets".
```

[`examples/matched-arrays`](examples/matched-arrays/dass.toml) shows this with
two tags, `sample` and `temperature`, which are in the names of the directories.
It also requires that both files of an experiment have equally many rows, and
puts pictures of equal size into one array with a new first axis.

## Configuration

One TOML file describes one dataset. Paths in it start at the directory of that
file, so it does not matter where you call `dass` from. A misspelled setting is
an error and is never ignored.

| Part | Says |
| --- | --- |
| `[collection]` | the name, where the files are, where the result goes, and the tags that a record has in common |
| `[discovery]` | how deep to search, and whether to use hidden files and links (optional) |
| `[batch]` | how many files, or how many bytes, may be in memory at once |
| `[order]` | the order of the records |
| `[alignment]` | which streams need equally many rows in each record (optional) |
| `[streams.NAME]` | one kind of files: which ones, their tags, their format, and what they become |

Three settings of a stream deserve attention:

- `include` selects files and `pattern` finds the tags in their paths. `*` means
  anything within one directory, and `**` any number of directories. A selected
  file that does not fit the pattern is an error. Use `exclude` for files that
  you do not want.
- `operation` says how files are joined, and `dass` never guesses it.
  `concatenate` appends them along an axis that they have already: ten tables of
  5 rows give 50 rows. `stack` adds a new first axis: ten pictures of 64 × 64
  give an array of 10 × 64 × 64.
- `format` states the types of the columns of a text file. A word in a column of
  numbers is an error, and so is an empty field, unless the column is
  `nullable`.

[`examples/all-settings`](examples/all-settings/dass.toml) has every setting
with an explanation.

## Commands

| Command | Does |
| --- | --- |
| `dass plan FILE.toml` | shows the order of the files and the place of each in the result |
| `dass validate FILE.toml` | checks the files and writes nothing, also while the result exists already; `collect` can still find a few wrong values |
| `dass collect FILE.toml` | writes the dataset |
| `dass explain FILE.toml DATA-FILE` | says why one file is used or left out |
| `dass inspect DIRECTORY` | says what a finished dataset contains, and whether anything is missing |
| `dass export plan FILE.toml` | prints the plan as JSON; `export manifest` prints the list of files |

All of them take these options:

- `-q` hides warnings, `-v` shows the steps, and `-vv` shows every file.
- `--format json` prints results and messages for other programs.

`dass help COMMAND` tells more.

### Reading several files at once

```sh
dass collect --workers 8 dass.toml
```

This reads up to 8 files at the same time. Every command except `inspect` has
this option. The result is the same for every number, so you only choose how
long it takes. Without the option, one file is read after the other.

- With 8 workers, many CSV, TXT or NPY files were collected up to about 2 times
  as fast, on a processor with 6 cores. It is not more, because the workers only
  read: writing and checking the result takes as long as before.
- HDF5 files gain nothing, because the HDF5 library does one thing at a time.
  They are always read one after the other.
- `[batch]` still limits the files in memory. With `max_files = 2`, no more than
  2 files are read at once, and the gain is small.
- With `max_bytes` alone, the gain is nearly the same if the limit is at least
  about 200 times the largest CSV or TXT file. Example: 1 GB for files of up to
  5 MB. While planning, dass must assume that such a file needs up to 48 times
  its size in memory. With a limit below 60 to 100 times the size, it therefore
  plans large files one after the other. Collecting them still uses all workers
  that the limit allows.
- The largest number is 64. On the same processor, 12 workers were no faster
  than 8.

### Exit codes

| Code | Meaning |
| ---: | --- |
| 0 | It worked. There may be warnings. |
| 1 | The data files break a rule: one is missing, damaged or of another shape. From `inspect`: the directory has no dataset, or one that is damaged or incomplete. |
| 2 | The command or the configuration is wrong, the result or a part of an earlier run is there already, or the directory in which the result shall appear is missing. |
| 3 | A file could not be read or written. |

### When something is wrong

A message names the file, the place in it, and the tags:

```text
error[text-value-invalid]: Line 2, column "kelvin": "warm" is not a valid f64 for tags (run=3) in stream "temperature":

    data/run-3.csv
```

The word in brackets stays the same between versions, so a script can test for
it. If several files are damaged, all of them are listed. The exception is a few
wrong values in NPY and HDF5 files, such as a 2 where only true (1) and false
(0) are possible. They are found while the files are collected, and the run
stops at the first one.

If a run fails or is stopped while it writes, the result does not appear. What
it wrote stays in a directory named like the result with `.dass-staging` at the
end, and the message says what is in it. Unless it says that the collection was
written and verified, delete that directory before you try again: a run cannot
be continued. With `--format json`, `staging.state` says the same: `verified` is
the complete dataset, `unconfirmed` must not be used, and `unfinished` can be
deleted.

## The result

```text
collected/
  collection.json                  name, date, and the configuration that was used
  arrays.h5                        all arrays, if there are any
  tables/temperature.parquet       one file for each table
  tables/temperature.tags.parquet  the tags of each row, if you asked for them
  index/provenance.parquet         one row for each file that was read
```

To find out where a row came from, look into `index/provenance.parquet`. For each
file it has the tags, the path, and the rows that it became: `output_length`
rows, starting at `output_offset`.

With `tag_output = "companion"`, the tags are also stored for every single row.
For a table they are in the file that ends in `.tags.parquet`, which has the same
number of rows as the table. For an array they are in `arrays.h5` under
`/index/materialized_tags`.

### Reading it from Python

Tables are Parquet files and need `polars`; arrays are in HDF5 and need `h5py`.
This reads the results of the examples `all-settings` and `matched-arrays`:

```python
import polars

table = polars.read_parquet("collected/tables/readings.parquet")
tags = polars.read_parquet("collected/tables/readings.tags.parquet")
print(polars.concat([tags, table], how="horizontal"))

sources = polars.read_parquet("collected/index/provenance.parquet")
print(sources.select("stream", "source_file", "output_offset", "output_length"))
```

```python
import h5py

with h5py.File("collected/arrays.h5") as file:
    features = file["/data/features"][:]        # a NumPy array
    first_image = file["/data/images"][0]       # reads only this part
    sample = file["/index/materialized_tags/features/sample"][:]

print(features[sample == 2])                    # the rows of sample 2
```

Texts come from `h5py` as bytes. Use `file[name].asstr()[:]` to get strings.
Decimal tags such as `0.5` are stored as texts, because a binary number cannot
hold every decimal exactly.

## Limits

- Every file is loaded as a whole. The largest one has to fit into memory, and
  so do as many as `[batch]` allows at the same time. The result can be much
  larger than the memory.
- Text files become Parquet tables, and NPY and HDF5 files become HDF5 arrays.
  There is no other way round, and Parquet files cannot be collected.
- All files of a table need the same columns. All arrays of a stream need the
  same shape, except along the axis on which they are appended.
- The types are booleans, whole numbers of 8 to 64 bits, `f32`, `f64` and texts.
  Texts in NPY files, complex numbers, dates and 16-bit floats are refused.
- A text file that was cut off exactly at the end of a line looks complete, so
  this cannot be noticed. In NPY and HDF5 files it is.
- `dass inspect` notices missing files, tables and rows, but not a value that was
  changed afterwards. Files that do not belong to the dataset are only named in
  a warning.
- If an HDF5 file with texts of variable length is damaged, the HDF5 library may
  take a lot of memory or never finish. Stop `dass` with Ctrl-C then.
- On a desktop computer of 2020 (AMD Ryzen 5 5600X) it collected in one second
  about 15,000 small CSV files, 11,000 small NPY files, 70 MiB of a large CSV
  file, or 550 MiB of a large NPY file. This was with one worker, other programs
  may have been running, and the system had these files in memory already. If they have to come from a slow disk first,
  it takes longer.
- It was tried on Linux. It is written for macOS and Windows as well, but nobody
  has reported a run there yet.

This is version 0.1. The configuration file and the JSON output have a version
number of their own, `schema_version`. The Rust library behind the program can
still change at any time.

## License

GPL-3.0-only. The text is in the file [`LICENSE`](LICENSE).
