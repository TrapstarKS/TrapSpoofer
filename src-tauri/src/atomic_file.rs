use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;

/// Publish only a completely encoded file. Each writer owns its staging file,
/// including when two exports target the same directory at the same time.
pub(crate) fn write(
    destination: &Path,
    encode: impl FnOnce(&mut BufWriter<&mut File>) -> crate::error::Result<()>,
) -> crate::error::Result<()> {
    let parent =
        destination.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    let mut staging = tempfile::NamedTempFile::new_in(parent)?;
    {
        let mut writer = BufWriter::new(staging.as_file_mut());
        encode(&mut writer)?;
        writer.flush()?;
    }
    staging.as_file().sync_all()?;
    staging.persist(destination).map_err(io::Error::from)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_encoding_preserves_previous_contents_and_cleans_up() {
        let directory = tempfile::tempdir().expect("temp directory");
        let path = directory.path().join("saved.json");
        std::fs::write(&path, b"previous").expect("saved file");
        let result = write(&path, |writer| {
            writer.write_all(b"partial")?;
            Err("encode failed".into())
        });
        assert!(result.is_err());
        assert_eq!(std::fs::read(path).expect("read previous contents"), b"previous");
        assert_eq!(directory.path().read_dir().expect("read staging directory").count(), 1);
    }
}
