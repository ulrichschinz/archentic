//! When a photo was taken: EXIF `DateTimeOriginal`. Plus [`stamp_jpeg`], which writes that date
//! into a JPEG (for tests and the check E7, since no exiftool is installed).

use std::{fs::File, io::BufReader, path::Path};

use chrono::{NaiveDate, NaiveDateTime};

/// `DateTimeOriginal` of a photo (local time of the camera), if it has one.
pub fn date_taken(path: &Path) -> Option<NaiveDateTime> {
    let file = File::open(path).ok()?;
    let exif = exif::Reader::new()
        .read_from_container(&mut BufReader::new(file))
        .ok()?;
    let field = exif.get_field(exif::Tag::DateTimeOriginal, exif::In::PRIMARY)?;
    let exif::Value::Ascii(ref v) = field.value else {
        return None;
    };
    let dt = exif::DateTime::from_ascii(v.first()?).ok()?;
    NaiveDate::from_ymd_opt(dt.year.into(), dt.month.into(), dt.day.into())?.and_hms_opt(
        dt.hour.into(),
        dt.minute.into(),
        dt.second.into(),
    )
}

/// Returns `jpeg` with an EXIF segment that holds only `DateTimeOriginal = taken`, inserted
/// right after SOI; existing EXIF segments are dropped. Fails if `jpeg` is not a JPEG.
pub fn stamp_jpeg(jpeg: &[u8], taken: NaiveDateTime) -> Result<Vec<u8>, String> {
    if jpeg.len() < 4 || jpeg[0] != 0xFF || jpeg[1] != 0xD8 {
        return Err("not a JPEG file (no SOI marker)".into());
    }
    let mut out = Vec::with_capacity(jpeg.len() + 80);
    out.extend_from_slice(&[0xFF, 0xD8]);
    out.extend_from_slice(&exif_segment(taken));

    // Copy the segments up to SOS, leaving out old EXIF segments; then the rest as it is.
    let mut i = 2;
    while i + 4 <= jpeg.len() {
        if jpeg[i] != 0xFF {
            return Err(format!("broken JPEG: no marker at byte {i}"));
        }
        let marker = jpeg[i + 1];
        if marker == 0xDA || marker == 0xD9 {
            break;
        }
        let len = u16::from_be_bytes([jpeg[i + 2], jpeg[i + 3]]) as usize;
        let end = i + 2 + len;
        if len < 2 || end > jpeg.len() {
            return Err(format!("broken JPEG: segment at byte {i} too long"));
        }
        let is_exif = marker == 0xE1 && jpeg[i + 4..end].starts_with(b"Exif\0\0");
        if !is_exif {
            out.extend_from_slice(&jpeg[i..end]);
        }
        i = end;
    }
    out.extend_from_slice(&jpeg[i.min(jpeg.len())..]);
    Ok(out)
}

/// APP1 `Exif\0\0` + a little-endian TIFF: IFD0 → Exif IFD → DateTimeOriginal (ASCII, 20).
fn exif_segment(taken: NaiveDateTime) -> Vec<u8> {
    let date = taken.format("%Y:%m:%d %H:%M:%S").to_string();
    let mut tiff: Vec<u8> = Vec::new();
    tiff.extend_from_slice(b"II\x2A\x00");
    tiff.extend_from_slice(&8u32.to_le_bytes());
    // IFD0 at 8: one entry, ExifIFDPointer (0x8769, LONG) → 26
    tiff.extend_from_slice(&1u16.to_le_bytes());
    tiff.extend_from_slice(&0x8769u16.to_le_bytes());
    tiff.extend_from_slice(&4u16.to_le_bytes());
    tiff.extend_from_slice(&1u32.to_le_bytes());
    tiff.extend_from_slice(&26u32.to_le_bytes());
    tiff.extend_from_slice(&0u32.to_le_bytes());
    // Exif IFD at 26: one entry, DateTimeOriginal (0x9003, ASCII, 20 bytes) → 44
    tiff.extend_from_slice(&1u16.to_le_bytes());
    tiff.extend_from_slice(&0x9003u16.to_le_bytes());
    tiff.extend_from_slice(&2u16.to_le_bytes());
    tiff.extend_from_slice(&20u32.to_le_bytes());
    tiff.extend_from_slice(&44u32.to_le_bytes());
    tiff.extend_from_slice(&0u32.to_le_bytes());
    debug_assert_eq!(tiff.len(), 44);
    tiff.extend_from_slice(date.as_bytes());
    tiff.push(0);

    let mut seg = vec![0xFF, 0xE1];
    seg.extend_from_slice(&((2 + 6 + tiff.len()) as u16).to_be_bytes());
    seg.extend_from_slice(b"Exif\0\0");
    seg.extend_from_slice(&tiff);
    seg
}

/// A tiny JPEG header (SOI, SOF0 with the given size, EOI): enough for size and EXIF readers.
/// Not decodable as a picture; tests only.
pub fn minimal_jpeg(width: u16, height: u16) -> Vec<u8> {
    let mut j = vec![0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x11, 0x08];
    j.extend_from_slice(&height.to_be_bytes());
    j.extend_from_slice(&width.to_be_bytes());
    j.extend_from_slice(&[0x03, 0x01, 0x22, 0x00, 0x02, 0x11, 0x01, 0x03, 0x11, 0x01]);
    j.extend_from_slice(&[0xFF, 0xD9]);
    j
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dt(s: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S").unwrap()
    }

    #[test]
    fn stamped_date_reads_back_and_size_survives() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.jpg");
        let j = stamp_jpeg(&minimal_jpeg(640, 480), dt("2025-12-24 18:30:05")).unwrap();
        std::fs::write(&p, &j).unwrap();
        assert_eq!(date_taken(&p), Some(dt("2025-12-24 18:30:05")));
        let size = imagesize::size(&p).unwrap();
        assert_eq!((size.width, size.height), (640, 480));

        // stamping again replaces the old EXIF segment
        let j2 = stamp_jpeg(&j, dt("2024-01-02 03:04:05")).unwrap();
        assert_eq!(j2.len(), j.len());
        std::fs::write(&p, &j2).unwrap();
        assert_eq!(date_taken(&p), Some(dt("2024-01-02 03:04:05")));
    }

    #[test]
    fn no_exif_and_not_jpeg() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("b.jpg");
        std::fs::write(&p, minimal_jpeg(10, 10)).unwrap();
        assert_eq!(date_taken(&p), None);
        assert!(stamp_jpeg(b"hello", dt("2025-01-01 00:00:00")).is_err());
    }
}
