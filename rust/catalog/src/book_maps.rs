use std::collections::BTreeMap;
use std::io::{BufWriter, Write};
use std::path::Path;

use serde::{Serialize, Serializer, ser::SerializeSeq};
use tempfile::NamedTempFile;

use crate::Result;

const MULTIPLE: u32 = u32::MAX;

#[derive(Default)]
pub(crate) struct BookIds {
    // 0 = absent (serialized as null), MULTIPLE = multi-valued (serialized as 0), else nonzero ID.
    single: Vec<u32>,
    multiple: BTreeMap<u32, Vec<u32>>,
}

struct SingleIds<'a>(&'a [u32]);

impl Serialize for SingleIds<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.0.len()))?;
        for &entry in self.0 {
            match entry {
                0 => seq.serialize_element(&None::<u32>)?,
                MULTIPLE => seq.serialize_element(&0u32)?,
                id => seq.serialize_element(&id)?,
            }
        }
        seq.end()
    }
}

impl BookIds {
    pub(crate) fn add(&mut self, id: u32, books: &[u32]) -> Result<()> {
        if id == 0 || id == MULTIPLE {
            return Err("book map labels must have nonzero IDs".into());
        }
        for &book in books {
            let at = book as usize;
            if at >= self.single.len() {
                self.single.try_reserve(at + 1 - self.single.len())?;
                self.single.resize(at + 1, 0);
            }
            match self.single[at] {
                0 => self.single[at] = id,
                MULTIPLE => self
                    .multiple
                    .get_mut(&book)
                    .ok_or("missing book map entry")?
                    .push(id),
                previous => {
                    self.single[at] = MULTIPLE;
                    self.multiple.insert(book, vec![previous, id]);
                }
            }
        }
        Ok(())
    }

    pub(crate) fn save(&self, path: &Path) -> Result<()> {
        #[derive(Serialize)]
        struct LegacyMap<'a> {
            arr: SingleIds<'a>,
            map: Vec<(&'a u32, &'a Vec<u32>)>,
        }

        let parent = path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut file = NamedTempFile::new_in(parent)?;
        {
            let mut output = BufWriter::new(file.as_file_mut());
            serde_json::to_writer(
                &mut output,
                &LegacyMap {
                    arr: SingleIds(&self.single),
                    map: self.multiple.iter().collect(),
                },
            )?;
            output.flush()?;
        }
        file.as_file().sync_all()?;
        file.persist_noclobber(path)?;
        Ok(())
    }
}
