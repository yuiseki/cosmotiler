//! Private scratch storage for feature properties referenced by tile pieces.
use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

use super::{Attributes, Scalar};
use anyhow::{Context, Result, bail};

pub(super) struct AttributeSpool {
    file: BufWriter<File>,
    offsets: Vec<u64>,
    end: u64,
    row: Vec<u8>,
}

impl AttributeSpool {
    pub(super) fn new(cache: &Path) -> Result<Self> {
        std::fs::create_dir_all(cache)?;
        Ok(Self {
            file: BufWriter::with_capacity(1 << 20, tempfile::tempfile_in(cache)?),
            offsets: Vec::new(),
            end: 0,
            row: Vec::new(),
        })
    }

    pub(super) fn append(&mut self, attributes: &Attributes) -> Result<u32> {
        let id = u32::try_from(self.offsets.len()).context("too many input features")?;
        self.row.clear();
        for (key, value) in attributes {
            self.row
                .extend_from_slice(&u32::try_from(*key)?.to_le_bytes());
            match value {
                Scalar::String(value) => {
                    self.row.push(0);
                    self.row
                        .extend_from_slice(&u32::try_from(value.len())?.to_le_bytes());
                    self.row.extend_from_slice(value.as_bytes());
                }
                Scalar::Bool(value) => self.row.push(if *value { 2 } else { 1 }),
                Scalar::Int(value) => {
                    self.row.push(3);
                    self.row.extend_from_slice(&value.to_le_bytes());
                }
                Scalar::Float(value) => {
                    self.row.push(4);
                    self.row.extend_from_slice(&value.to_le_bytes());
                }
            }
        }
        self.file.write_all(&self.row)?;
        self.offsets.push(self.end);
        self.end += self.row.len() as u64;
        Ok(id)
    }

    pub(super) fn finish_writing(&mut self) -> Result<()> {
        Ok(self.file.flush()?)
    }

    pub(super) fn read(&mut self, id: u32) -> Result<Attributes> {
        let index = id as usize;
        let start = self.offsets[index];
        let end = self.offsets.get(index + 1).copied().unwrap_or(self.end);
        self.row.resize(usize::try_from(end - start)?, 0);
        let file = self.file.get_mut();
        file.seek(SeekFrom::Start(start))?;
        file.read_exact(&mut self.row)?;

        let mut row = self.row.as_slice();
        let mut attributes = Vec::new();
        while !row.is_empty() {
            let key = u32::from_le_bytes(take(&mut row)?);
            let [tag] = take(&mut row)?;
            let value = match tag {
                0 => {
                    let len = u32::from_le_bytes(take(&mut row)?) as usize;
                    let (text, remaining) =
                        row.split_at_checked(len).context("truncated string")?;
                    row = remaining;
                    Scalar::String(std::str::from_utf8(text)?.into())
                }
                1 | 2 => Scalar::Bool(tag == 2),
                3 => Scalar::Int(i64::from_le_bytes(take(&mut row)?)),
                4 => Scalar::Float(f64::from_le_bytes(take(&mut row)?)),
                _ => bail!("unknown scratch attribute type {tag}"),
            };
            attributes.push((key as usize, value));
        }
        Ok(attributes)
    }
}

fn take<const N: usize>(bytes: &mut &[u8]) -> Result<[u8; N]> {
    let (value, rest) = bytes
        .split_first_chunk()
        .context("truncated scratch attribute")?;
    *bytes = rest;
    Ok(*value)
}
