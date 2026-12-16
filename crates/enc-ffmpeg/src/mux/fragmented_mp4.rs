pub use super::fragment_metadata::{FragmentMetadata, read_fragment_metadata};
pub use super::fragment_prefix::{FragmentPrefix, read_fragment_prefix};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

pub fn tail_is_complete(path: &Path) -> std::io::Result<bool> {
    const PREFIX_BUFFER_BYTES: usize = 8192;

    let mut file = File::open(path)?;
    let file_size = file.metadata()?.len();
    let mut prefix = [0u8; PREFIX_BUFFER_BYTES];
    let mut prefix_len = 0usize;
    let target = (file_size as usize).min(PREFIX_BUFFER_BYTES);
    while prefix_len < target {
        let count = file.read(&mut prefix[prefix_len..target])?;
        if count == 0 {
            break;
        }
        prefix_len += count;
    }

    let mut offset = 0u64;
    let mut previous_box = None;
    let mut last_box = None;

    while offset < file_size {
        let (box_type, box_size) =
            match read_box_header(&mut file, &prefix[..prefix_len], offset, file_size)? {
                Some(header) => header,
                None => return Ok(false),
            };
        if box_size == 0 {
            return Ok(false);
        }
        previous_box = last_box;
        last_box = Some(box_type);
        offset = box_size;
    }

    Ok(offset == file_size && previous_box == Some(*b"moof") && last_box == Some(*b"mdat"))
}

fn read_box_header(
    file: &mut File,
    prefix: &[u8],
    offset: u64,
    file_size: u64,
) -> std::io::Result<Option<([u8; 4], u64)>> {
    if file_size.saturating_sub(offset) < 8 {
        return Ok(None);
    }

    let mut header = [0u8; 8];
    let in_prefix = usize::try_from(offset)
        .ok()
        .filter(|&start| start.saturating_add(8) <= prefix.len());
    if let Some(start) = in_prefix {
        header.copy_from_slice(&prefix[start..start + 8]);
    } else {
        file.seek(SeekFrom::Start(offset))?;
        file.read_exact(&mut header)?;
    }

    let size32 = u32::from_be_bytes(header[..4].try_into().unwrap()) as u64;
    let box_type = header[4..8].try_into().unwrap();

    let end = match size32 {
        0 => file_size,
        1 => {
            if file_size.saturating_sub(offset) < 16 {
                return Ok(None);
            }
            let mut large_size = [0u8; 8];
            if let Some(start) = usize::try_from(offset)
                .ok()
                .filter(|&start| start.saturating_add(16) <= prefix.len())
            {
                large_size.copy_from_slice(&prefix[start + 8..start + 16]);
            } else {
                file.seek(SeekFrom::Start(offset + 8))?;
                file.read_exact(&mut large_size)?;
            }
            u64::from_be_bytes(large_size)
        }
        size => size,
    };

    let header_size = if size32 == 1 { 16 } else { 8 };
    if end < header_size {
        return Ok(None);
    }

    let next_offset = offset.saturating_add(end);
    if next_offset > file_size {
        return Ok(None);
    }

    Ok(Some((box_type, next_offset)))
}

#[cfg(test)]
mod tests {
    use super::tail_is_complete;
    use std::{fs::OpenOptions, io::Write};

    fn write_box(file: &mut std::fs::File, name: &[u8; 4], payload_len: usize) {
        let size = (payload_len + 8) as u32;
        file.write_all(&size.to_be_bytes()).unwrap();
        file.write_all(name).unwrap();
        file.write_all(&vec![0u8; payload_len]).unwrap();
    }

    #[test]
    fn complete_tail_returns_true() {
        let temp = tempfile::NamedTempFile::new().unwrap();
        let mut file = OpenOptions::new().write(true).open(temp.path()).unwrap();
        write_box(&mut file, b"styp", 4);
        write_box(&mut file, b"moof", 16);
        write_box(&mut file, b"mdat", 64);
        drop(file);

        assert!(tail_is_complete(temp.path()).unwrap());
    }

    #[test]
    fn truncated_mdat_returns_false() {
        let temp = tempfile::NamedTempFile::new().unwrap();
        let mut file = OpenOptions::new().write(true).open(temp.path()).unwrap();
        write_box(&mut file, b"styp", 4);
        write_box(&mut file, b"moof", 16);
        write_box(&mut file, b"mdat", 64);
        drop(file);

        let file = OpenOptions::new().write(true).open(temp.path()).unwrap();
        file.set_len(temp.path().metadata().unwrap().len() - 12)
            .unwrap();

        assert!(!tail_is_complete(temp.path()).unwrap());
    }
}
