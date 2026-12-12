//! Fixtures for workbook records the public writer cannot emit.

use std::{
    fs::File,
    io::{Cursor, Read, Write},
    path::Path,
};

use rust_xlsxwriter::Workbook;
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

pub(crate) fn edit_part(
    mut book: Workbook,
    path: &Path,
    part: &str,
    edit: impl Fn(&str) -> Option<String>,
) {
    let mut input = ZipArchive::new(Cursor::new(book.save_to_buffer().unwrap())).unwrap();
    let mut output = ZipWriter::new(File::create(path).unwrap());
    let selected = input.index_for_name(part).unwrap();
    for index in 0..input.len() {
        let mut file = input.by_index(index).unwrap();
        if index != selected {
            output.raw_copy_file(file).unwrap();
            continue;
        }
        let mut xml = String::new();
        file.read_to_string(&mut xml).unwrap();
        if let Some(updated) = edit(&xml) {
            output
                .start_file(part, SimpleFileOptions::default())
                .unwrap();
            output.write_all(updated.as_bytes()).unwrap();
        }
    }
    output.finish().unwrap();
}
