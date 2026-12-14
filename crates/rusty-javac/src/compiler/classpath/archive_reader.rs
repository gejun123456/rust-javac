use std::fs::File;
use std::io::{self, BufReader, Cursor, Read, Seek, SeekFrom};
use std::sync::Arc;

pub(super) enum ArchiveReader {
    File {
        reader: BufReader<File>,
        // Logical offset including only bytes delivered to the ZIP parser.
        position: Option<u64>,
    },
    Snapshot(Cursor<Arc<[u8]>>),
}

impl ArchiveReader {
    pub(super) fn file(file: File) -> Self {
        Self::File {
            reader: BufReader::with_capacity(64 * 1024, file),
            position: None,
        }
    }
}

impl Read for ArchiveReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::File { reader, position } => {
                let n = reader.read(buf)?;
                *position = position.and_then(|p| p.checked_add(n as u64));
                Ok(n)
            }
            Self::Snapshot(reader) => reader.read(buf),
        }
    }
}

impl Seek for ArchiveReader {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        match self {
            Self::File { reader, position } => {
                // zip queries the position and seeks back to it for each central
                // directory entry. BufReader::seek would discard all read-ahead.
                if let Some(current) = *position
                    && (pos == SeekFrom::Current(0) || pos == SeekFrom::Start(current))
                {
                    return Ok(current);
                }
                let result = match pos {
                    SeekFrom::Current(0) => reader.stream_position(),
                    _ => reader.seek(pos),
                };
                // A failed seek can leave the underlying position unspecified.
                *position = result.as_ref().ok().copied();
                result
            }
            Self::Snapshot(reader) => reader.seek(pos),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> File {
        File::open(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")).unwrap()
    }

    #[test]
    fn directory_position_queries_preserve_buffered_bytes() {
        let mut file = fixture();
        file.seek(SeekFrom::Start(3)).unwrap();
        let mut archive = ArchiveReader::file(file);
        let buffered = |archive: &ArchiveReader| match archive {
            ArchiveReader::File { reader, .. } => reader.buffer().len(),
            _ => unreachable!(),
        };
        for i in 1..=4 {
            archive.read_exact(&mut [0; 7]).unwrap();
            let remaining = buffered(&archive);
            assert!(remaining > 0);
            let offset = 3 + i * 7;
            assert_eq!(archive.stream_position().unwrap(), offset);
            assert_eq!(archive.seek(SeekFrom::Start(offset)).unwrap(), offset);
            assert_eq!(buffered(&archive), remaining);
        }
    }

    #[test]
    fn archive_offsets_follow_short_reads_real_seeks_and_errors() {
        let mut archive = ArchiveReader::file(fixture());
        let mut expected = Vec::new();
        fixture().read_to_end(&mut expected).unwrap();
        let len = expected.len() as u64;
        let mut buf = [0; 8];
        assert_eq!(archive.seek(SeekFrom::End(-3)).unwrap(), len - 3);
        assert_eq!(archive.read(&mut buf).unwrap(), 3);
        assert_eq!(&buf[..3], &expected[expected.len() - 3..]);
        assert_eq!(archive.read(&mut buf).unwrap(), 0);
        assert_eq!(archive.stream_position().unwrap(), len);
        archive.seek(SeekFrom::Start(2)).unwrap();
        archive.read_exact(&mut buf).unwrap();
        assert_eq!(archive.seek(SeekFrom::Current(-6)).unwrap(), 4);
        archive.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, &expected[4..12]);
        assert!(archive.seek(SeekFrom::Current(-13)).is_err());
        archive.rewind().unwrap();
        archive.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, &expected[..8]);
        assert_eq!(archive.stream_position().unwrap(), 8);
    }
}
