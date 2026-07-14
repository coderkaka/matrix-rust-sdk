use std::{fs, path::PathBuf, sync::Arc};

use ruma::OwnedRoomId;
use tantivy::{
    Index, TantivyError,
    directory::{MmapDirectory, error::OpenDirectoryError},
};
use zeroize::Zeroizing;

use crate::{
    encrypted::encrypted_dir::{EncryptedMmapDirectory, PBKDF_COUNT},
    error::IndexError,
    index::RoomIndex,
    schema::{MatrixSearchIndexSchema, RoomMessageSchema},
};

/// Whether an [`IndexError`] means the on-disk index's schema doesn't match the
/// schema the current code expects (e.g. after a tokenizer or field change) -
/// its documents are unreadable as-is, so the only way forward is to discard
/// them and start over, rather than leaving this room's index permanently
/// unopenable.
fn is_schema_mismatch(err: &IndexError) -> bool {
    matches!(err, IndexError::TantivyError(TantivyError::SchemaError(_)))
}

/// Builder for [`RoomIndex`].
pub struct RoomIndexBuilder {}

impl RoomIndexBuilder {
    /// Make an index on disk
    pub fn new_on_disk<R: Into<OwnedRoomId>>(
        path: PathBuf,
        room_id: R,
    ) -> PhysicalRoomIndexBuilder {
        PhysicalRoomIndexBuilder::new(path, room_id.into())
    }

    /// Make an index in memory
    pub fn new_in_memory<R: Into<OwnedRoomId>>(room_id: R) -> MemoryRoomIndexBuilder {
        MemoryRoomIndexBuilder::new(room_id.into())
    }
}

/// Incomplete builder for [`RoomIndex`] on disk.
pub struct PhysicalRoomIndexBuilder {
    path: PathBuf,
    room_id: OwnedRoomId,
}

impl PhysicalRoomIndexBuilder {
    /// Make an new [`PhysicalRoomIndexBuilder`]
    pub(crate) fn new(path: PathBuf, room_id: OwnedRoomId) -> PhysicalRoomIndexBuilder {
        PhysicalRoomIndexBuilder { path, room_id }
    }

    /// Make an unencrypted index
    pub fn unencrypted(&self) -> UnencryptedPhysicalRoomIndexBuilder {
        UnencryptedPhysicalRoomIndexBuilder {
            path: self.path.clone(),
            room_id: self.room_id.clone(),
        }
    }

    /// Make an encrypted index
    pub fn encrypted<P: Into<String>>(&self, password: P) -> EncryptedPhysicalRoomIndexBuilder {
        EncryptedPhysicalRoomIndexBuilder {
            path: self.path.clone(),
            room_id: self.room_id.clone(),
            password: Zeroizing::new(password.into()),
        }
    }
}

/// Complete builder for [`RoomIndex`] on disk.
pub struct UnencryptedPhysicalRoomIndexBuilder {
    path: PathBuf,
    room_id: OwnedRoomId,
}

impl UnencryptedPhysicalRoomIndexBuilder {
    fn open_index(path: &std::path::Path, schema: &RoomMessageSchema) -> Result<Index, IndexError> {
        let mmap_dir = match MmapDirectory::open(path) {
            Ok(dir) => Ok(dir),
            Err(err) => match err {
                OpenDirectoryError::DoesNotExist(path) => {
                    fs::create_dir_all(path.clone()).map_err(|err| {
                        OpenDirectoryError::IoError {
                            io_error: Arc::new(err),
                            directory_path: path.to_path_buf(),
                        }
                    })?;
                    MmapDirectory::open(path)
                }
                _ => Err(err),
            },
        }?;
        Ok(Index::open_or_create(mmap_dir, schema.as_tantivy_schema())?)
    }

    /// Build the [`RoomIndex`]
    pub fn build(&self) -> Result<RoomIndex, IndexError> {
        let path = self.path.join(self.room_id.as_str());
        let schema = RoomMessageSchema::new();

        let index = match Self::open_index(&path, &schema) {
            Err(err) if is_schema_mismatch(&err) => {
                fs::remove_dir_all(&path)?;
                Self::open_index(&path, &schema)?
            }
            other => other?,
        };
        Ok(RoomIndex::new_with(index, schema, &self.room_id))
    }
}

/// Complete builder for [`RoomIndex`] on disk.
pub struct EncryptedPhysicalRoomIndexBuilder {
    path: PathBuf,
    room_id: OwnedRoomId,
    password: Zeroizing<String>,
}

impl EncryptedPhysicalRoomIndexBuilder {
    fn open_index(
        path: &std::path::Path,
        password: &str,
        schema: &RoomMessageSchema,
    ) -> Result<Index, IndexError> {
        let mmap_dir = match EncryptedMmapDirectory::open_or_create(path, password, PBKDF_COUNT) {
            Ok(dir) => Ok(dir),
            Err(err) => match err {
                OpenDirectoryError::DoesNotExist(path) => {
                    fs::create_dir_all(path.clone()).map_err(|err| {
                        OpenDirectoryError::IoError {
                            io_error: Arc::new(err),
                            directory_path: path.to_path_buf(),
                        }
                    })?;
                    EncryptedMmapDirectory::open_or_create(path, password, PBKDF_COUNT)
                }
                _ => Err(err),
            },
        }?;
        Ok(Index::open_or_create(mmap_dir, schema.as_tantivy_schema())?)
    }

    /// Build the [`RoomIndex`]
    pub fn build(&self) -> Result<RoomIndex, IndexError> {
        let path = self.path.join(self.room_id.as_str());
        let schema = RoomMessageSchema::new();

        let index = match Self::open_index(&path, &self.password, &schema) {
            Err(err) if is_schema_mismatch(&err) => {
                fs::remove_dir_all(&path)?;
                Self::open_index(&path, &self.password, &schema)?
            }
            other => other?,
        };
        Ok(RoomIndex::new_with(index, schema, &self.room_id))
    }
}

/// Builder for [`RoomIndex`] in memory
pub struct MemoryRoomIndexBuilder {
    room_id: OwnedRoomId,
}

impl MemoryRoomIndexBuilder {
    /// Make an new [`MemoryIndexBuilder`]
    pub(crate) fn new(room_id: OwnedRoomId) -> MemoryRoomIndexBuilder {
        MemoryRoomIndexBuilder { room_id }
    }

    /// Build the [`RoomIndex`]
    pub fn build(&self) -> RoomIndex {
        let schema = RoomMessageSchema::new();
        let index = Index::create_in_ram(schema.as_tantivy_schema());
        RoomIndex::new_with(index, schema, &self.room_id)
    }
}

#[cfg(test)]
mod tests {
    use ruma::room_id;
    use tantivy::schema::{DateOptions, DateTimePrecision, INDEXED, STORED, STRING, Schema, TEXT};

    use super::*;

    /// Write an index to `path` using an outdated schema (the body field
    /// without the CJK tokenizer), simulating a room indexed before a schema
    /// change - such as the one that added CJK tokenization.
    fn create_old_schema_index(path: &std::path::Path) {
        let mut old_schema_builder = Schema::builder();
        old_schema_builder.add_text_field("event_id", STORED | STRING);
        old_schema_builder.add_text_field("original_event_id", STRING);
        old_schema_builder.add_text_field("body", TEXT);
        let date_options =
            DateOptions::from(INDEXED).set_fast().set_precision(DateTimePrecision::Seconds);
        old_schema_builder.add_date_field("date", date_options);
        old_schema_builder.add_text_field("sender", STRING);

        let mmap_dir = MmapDirectory::open(path).expect("failed to open mmap directory");
        Index::create(mmap_dir, old_schema_builder.build(), tantivy::IndexSettings::default())
            .expect("should create index with the old schema");
    }

    #[test]
    fn reopening_a_room_with_an_outdated_schema_rebuilds_instead_of_failing() {
        let tmp_dir = tempfile::tempdir().expect("failed to create tempdir");
        let room_id = room_id!("!outdated_schema_room:localhost");
        let room_path = tmp_dir.path().join(room_id.as_str());
        fs::create_dir_all(&room_path).expect("failed to create room directory");

        create_old_schema_index(&room_path);

        // Opening this room's index through the builder should silently discard the
        // stale index and rebuild fresh, rather than propagating a schema error.
        let index = RoomIndexBuilder::new_on_disk(tmp_dir.path().to_path_buf(), room_id)
            .unencrypted()
            .build();

        assert!(index.is_ok(), "expected the outdated-schema index to self-heal, got {index:?}");
    }
}
