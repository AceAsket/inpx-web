use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};

use crate::portable_stamps::Stamps;
use crate::{book_delivery::book_source, book_source::Folder, crypto_support::hex};
use crate::{folder_inventory, isbn, library_sources::Source};

type Location = (String, String, String);

#[derive(Deserialize, Serialize)]
pub(crate) struct IsbnInputs {
    pub(crate) books: String,
    pub(crate) locations: BTreeSet<Location>,
}

#[derive(Default)]
pub(crate) struct IsbnInputBuilder {
    books: Sha256,
    locations: BTreeSet<Location>,
    last_location: Option<Location>,
}

fn hash_bytes(hash: &mut Sha256, value: &[u8]) {
    hash.update((value.len() as u64).to_le_bytes());
    hash.update(value);
}

impl IsbnInputBuilder {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn add(
        &mut self,
        id: u32,
        deleted: bool,
        ext: &str,
        folder: &str,
        file: &str,
        source_id: &str,
        source_lib_dir: &str,
        isbn_raw: Option<&RawValue>,
    ) {
        let isbn = isbn_raw
            .filter(|raw| raw.get().len() > 2 && raw.get().starts_with('"'))
            .and_then(|raw| serde_json::from_str::<String>(raw.get()).ok());
        let numbers = isbn.as_deref().map(isbn::extract).unwrap_or_default();
        self.books.update(id.to_le_bytes());
        self.books.update([u8::from(deleted)]);
        for number in &numbers {
            hash_bytes(&mut self.books, number.as_bytes());
        }
        self.books.update([0xff]);
        if numbers.is_empty()
            && !deleted
            && (ext.eq_ignore_ascii_case("fb2") || ext.eq_ignore_ascii_case("epub"))
        {
            for value in [source_id, source_lib_dir, folder, file, ext] {
                hash_bytes(&mut self.books, value.as_bytes());
            }
            let same_as_last = self
                .last_location
                .as_ref()
                .is_some_and(|(s, d, f)| s == source_id && d == source_lib_dir && f == folder);
            if !same_as_last {
                let loc = (
                    source_id.to_owned(),
                    source_lib_dir.to_owned(),
                    folder.to_owned(),
                );
                self.locations.insert(loc.clone());
                self.last_location = Some(loc);
            }
        }
        self.books.update([0xfe]);
    }

    pub(crate) fn finish(self) -> IsbnInputs {
        IsbnInputs {
            books: hex(&self.books.finalize()),
            locations: self.locations,
        }
    }
}

impl IsbnInputs {
    // None reproduces the pre-portable signature on the original volume.
    pub(crate) fn signature(&self, sources: &[Source], data: Option<&Path>) -> String {
        let mut hash = Sha256::new();
        let mut archives = None;
        hash.update(b"inpx-isbn-inputs-v2\0");
        hash.update(self.books.as_bytes());
        let mut loose = BTreeMap::new();
        for (id, directory, name) in &self.locations {
            let folder = book_source(sources, id, directory).and_then(|source| {
                let folder = Folder::resolve(&source.lib_dir, name).ok()?;
                Some((source, folder))
            });
            match folder {
                Some((source, folder)) => {
                    let label = source
                        .index_dir
                        .as_ref()
                        .filter(|_| data.is_some())
                        .map(|base| base.join(folder.relative_path()));
                    let path = label.as_ref().unwrap_or(&folder.path);
                    hash_bytes(&mut hash, path.as_os_str().as_encoded_bytes());
                    if folder.archived {
                        if let Ok(stamp) = crate::file_stamp::path_stamp(&folder.path) {
                            hash.update([1]);
                            // Preserve RC23's millisecond label when the archive
                            // directory confirms a timestamp-only change.
                            let (inode, time) = if let (Some(label), Some(data)) = (&label, data) {
                                let stamps =
                                    archives.get_or_insert_with(|| Stamps::load(data, None));
                                (0, stamps.archive(label, &folder.path, &stamp))
                            } else {
                                (stamp.inode, stamp.modified_ns)
                            };
                            hash.update(inode.to_le_bytes());
                            hash.update(stamp.len.to_le_bytes());
                            hash.update(time.to_le_bytes());
                        } else {
                            hash.update([2]);
                        }
                    } else {
                        hash.update([3]);
                        // Keep the original label bytes (including a trailing
                        // separator) in the ISBN signature. Share root stamps
                        // with the catalogue, which uses the unjoined label.
                        let stamps = source
                            .index_dir
                            .as_deref()
                            .map(|base| folder.stamp_label(base));
                        loose.insert(path.clone(), (folder.path, stamps));
                    }
                }
                None => hash.update([4]),
            }
        }
        if let Some(archives) = archives {
            archives.save();
        }
        let mut parent = None::<PathBuf>;
        for (label, (directory, stamp_label)) in loose {
            if parent.as_ref().is_some_and(|path| label.starts_with(path)) {
                continue;
            }
            hash_bytes(&mut hash, label.as_os_str().as_encoded_bytes());
            let mut stamps = data
                .zip(stamp_label.as_deref())
                .map(|(d, name)| Stamps::load(d, Some(name)));
            let result = folder_inventory::visit_inventory(&directory, |mut file| {
                if let Some(stamps) = &mut stamps {
                    stamps.loose(&directory, &mut file);
                }
                hash_bytes(&mut hash, file.relative.as_bytes());
                hash.update(file.size.to_le_bytes());
                hash.update(file.modified.to_le_bytes());
                Ok(())
            });
            if let Some(stamps) = stamps
                && result.is_ok()
            {
                stamps.save();
            }
            hash.update([u8::from(result.is_ok())]);
            parent = Some(label);
        }
        hex(&hash.finalize())
    }
}
